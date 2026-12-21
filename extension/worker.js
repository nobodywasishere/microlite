// VS Code's web extension host creates classic workers. Use dynamic imports in
// both hosts so this worker can also run as an ES module in Node.
function listen(port) {
  let engine, macroInputs, cachingGraph = false;
  const waiting = [];
  const background = ["textDocument/diagnostic", "textDocument/inlayHint", "textDocument/documentLink"];
  const searches = ["workspace/symbol", "textDocument/references", "textDocument/rename"];
  const defer = typeof setImmediate === "function" ? setImmediate : setTimeout;
  let scheduled = false;

  function flush() {
    // Stable order within each priority. Never delay a write or move a read
    // across an edit, entrypoint switch, or indexing barrier.
    for (const item of waiting.splice(0).sort((a, b) => a.priority - b.priority)) {
      run(item.data);
    }
  }

  port.onmessage = ({ data }) => {
    const { method, id } = data;
    // Non-isolated browsers cannot share a flag. Remove queued work by ID.
    if (method === "$/cancelRequest") {
      const index = waiting.findIndex(item => item.data.id === data.params.id);
      if (index >= 0) {
        const [item] = waiting.splice(index, 1);
        port.postMessage({ jsonrpc: "2.0", id: item.data.id,
          error: { code: -32800, message: "Request cancelled" } });
      }
      return;
    }
    if (id != null && (method === "workspace/symbol" || method === "microlite/autoEnd" ||
        (method.startsWith("textDocument/") && !method.startsWith("textDocument/did")))) {
      const priority = background.includes(method) ? 2 : searches.includes(method) ? 1 : 0;
      if (priority) {
        waiting.push({ priority, data });
        if (waiting.length === 8) flush();
        else if (!scheduled) {
          scheduled = true;
          defer(() => { scheduled = false; flush(); });
        }
        return;
      }
    } else {
      flush();
    }
    return run(data);
  };

  async function run(data) {
    try {
      if (data.bytes) {
        const { url, bytes } = data;
        macroInputs = data.macroInputs;
        engine = import(url).then(({ createEngine }) => createEngine(bytes));
        data = data.request;
      }
      const dispatch = await engine;
      if (data.method === "microlite/barrier") {
        // Backpressure for the background indexer. Earlier notifications are done.
        port.postMessage({ jsonrpc: "2.0", id: data.id, result: null });
        return;
      }
      const { cancellation, ...request } = data;
      if (request.method === "microlite/loadGraphCache") cachingGraph = true;
      const response = dispatch(request, cancellation);
      if (response) port.postMessage(response);
      // Typing and indexing notifications never wait for host I/O. Drain
      // requests after the query that actually evaluated the macro.
      if (macroInputs && response && data.method !== "initialize") {
        const { result } = dispatch({ id: 0, method: "microlite/macroRequests", params: {} });
        if (result?.length) port.postMessage({ macroRequests: result });
      }
      if (cachingGraph && response) {
        const { result: graphCache } = dispatch({ id: 0, method: "microlite/finishGraphCache" });
        if (graphCache) {
          cachingGraph = false;
          port.postMessage({ graphCache });
        }
      }
    } catch (error) {
      port.postMessage({ fatal: error.message });
    }
  }
}

if (typeof self === "undefined") {
  import("node:worker_threads").then(({ parentPort }) => listen(parentPort));
} else {
  listen(self);
}
