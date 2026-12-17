// Run a single lookup repeatedly in the extension's WASM engine, outside VS Code.
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createEngine } from "./extension/engine.js";

const [, , root, location] = process.argv;
const match = /^(.*):(\d+):(\d+)$/.exec(location);
if (!match) throw new Error("usage: node bench.mjs ROOT RELATIVE_PATH:LINE:COLUMN");
const [, path, line, column] = match;
const run = await createEngine(readFileSync(new URL("./extension/microlite.wasm", import.meta.url)));
const start = performance.now();
let files = 0;
function scan(dir) {
  for (const item of readdirSync(dir, { withFileTypes: true })) {
    const file = join(dir, item.name);
    if (item.isDirectory() && !["node_modules", ".git"].includes(item.name)) scan(file);
    if (!item.isFile() || !file.endsWith(".cr")) continue;
    const uri = pathToFileURL(file).href;
    run({ method: "microlite/file", params: { uri, text: readFileSync(file, "utf8") } });
    files++;
  }
}
scan(root);
console.log(files, "files indexed in", Math.round(performance.now() - start), "ms");

const uri = pathToFileURL(join(root, path));
const textDocument = { uri: uri.href, text: readFileSync(uri, "utf8"), version: 1 };
run({ method: "textDocument/didOpen", params: { textDocument } });
const position = { line: line - 1, character: column - 1 };
const params = { textDocument: { uri: uri.href }, position };
for (const method of ["definition", "hover", "completion"]) {
  const request = { id: 1, method: "textDocument/" + method, params };
  const times = [];
  let reply;
  for (let i = 0; i < 110; i++) {
    const before = performance.now();
    reply = run(request);
    if (i >= 10) times.push(performance.now() - before);
  }
  if (reply.error) throw new Error(reply.error.message);
  const result = reply.result;
  const sample = result?.[0]?.uri ?? result?.contents?.value ?? result?.[0]?.label;
  times.sort((a, b) => a - b);
  console.log(method, "p50", times[49].toFixed(2), "p95", times[94].toFixed(2), "ms", sample ?? "(no result)");
}
