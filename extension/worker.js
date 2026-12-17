// VS Code's web extension host creates classic workers. Use dynamic imports in
// both hosts so this worker can also run as an ES module in Node.
function listen(port) {
  let engine;
  port.onmessage = async ({ data }) => {
    try {
      if (data.bytes) {
        const { url, bytes } = data;
        engine = import(url).then(({ createEngine }) => createEngine(bytes));
        data = data.request;
      }
      const dispatch = await engine;
      if (data.method === "microlite/barrier") {
        // Backpressure for the background indexer. Earlier notifications are done.
        port.postMessage({ jsonrpc: "2.0", id: data.id, result: null });
        return;
      }
      const response = dispatch(data);
      if (response) port.postMessage(response);
    } catch (error) {
      port.postMessage({ fatal: error.message });
    }
  };
}

if (typeof self === "undefined") {
  import("node:worker_threads").then(({ parentPort }) => listen(parentPort));
} else {
  listen(self);
}
