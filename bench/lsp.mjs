// Serial stdio LSP client. Timeouts, malformed replies and server errors abort
// the benchmark so they cannot inflate the unanswered count or lower latency.
import { spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { basename, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

export async function connect(folder, program, args = [], options = {}) {
  const { waitMs, timeoutMs = 120_000, env, capabilities, serverStderr = "inherit" } = options;
  const root = realpathSync(folder);
  const rootUri = pathToFileURL(root).href;
  const server = spawn(/[\\/]/.test(program) ? resolve(program) : program, args, {
    cwd: root, stdio: ["pipe", "pipe", serverStderr], env: { ...process.env, ...env }
  });

  options.onSpawn?.(server.pid);
  let nextId = 0, pending, failure;
  function settle(error, value) {
    if (!pending) return;
    clearTimeout(pending.timer);
    if (error) pending.reject(error);
    else pending.resolve(value);
    pending = undefined;
  }
  function fail(error) {
    failure = error;
    settle(error);
  }
  server.on("error", fail);
  server.stdin.on("error", fail);
  server.on("exit", (code, signal) => fail(Error(`server stopped: ${signal || code}`)));
  function wait(id, label) {
    if (failure) throw failure;
    if (pending) throw Error("only one outstanding request supported");
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => fail(Error("timeout: " + label)), timeoutMs);
      pending = { id, resolve, reject, timer };
    });
  }
  function send(message) {
    if (failure) throw failure;
    const body = JSON.stringify({ jsonrpc: "2.0", ...message });
    server.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
  }
  function request(method, params) {
    const id = ++nextId;
    const result = wait(id, method);
    send({ id, method, params });
    return result;
  }
  const notify = (method, params) => send({ method, params });

  let buffer = Buffer.alloc(0);
  server.stdout.on("data", chunk => {
    try {
      buffer = Buffer.concat([buffer, chunk]);
      while (true) {
        const split = buffer.indexOf("\r\n\r\n");
        if (split < 0) return;
        const length = Number(buffer.toString("ascii", 0, split).match(/Content-Length:\s*(\d+)/i)?.[1]);
        if (!length) throw Error("missing LSP frame length");
        const end = split + 4 + length;
        if (end > buffer.length) return;
        const msg = JSON.parse(buffer.subarray(split + 4, end));
        buffer = buffer.subarray(end);
        if (msg.method && msg.id != null) {
          send({ id: msg.id, result: msg.method === "workspace/configuration" ? msg.params.items.map(() => null) : null });
        } else if (msg.method === "$/progress" && msg.params.value.kind === "end" && pending?.id === "progress") {
          settle(null, msg.params.value.message);
        } else if (!msg.method && pending && msg.id === pending.id) {
          if (!("result" in msg)) settle(Error(JSON.stringify(msg.error ?? msg)));
          else settle(null, msg.result);
        }
      }
    } catch (error) {
      fail(error);
    }
  });

  try {
    const info = await request("initialize", {
      rootUri, rootPath: root, processId: process.pid, initializationOptions: options.initializationOptions,
      capabilities: { window: { workDoneProgress: true }, textDocument: {
        definition: { linkSupport: true }, documentSymbol: { hierarchicalDocumentSymbolSupport: true }
      }, ...capabilities },
      workspaceFolders: [{ uri: rootUri, name: basename(root) }]
    });
    notify("initialized", {});
    const ready = waitMs == null ? await wait("progress", "initial progress end") : await delay(waitMs);
    if (failure) throw failure;
    return {
      pid: server.pid, info, ready, request, notify,
      async close() {
        try {
          if (!failure) {
            await request("shutdown", null);
            notify("exit");
            server.stdin.end();
          }
        } finally {
          if (!server.stdin.writableEnded) server.kill();
          else setTimeout(() => server.kill(), 2_000).unref();
        }
      }
    };
  } catch (error) {
    server.kill();
    throw error;
  }
}
