// Direct Server::request replay, including compiler templates with .html names.
// Run on the pinned Crystal export produced by bench/prepare.sh.
import assert from "node:assert/strict";
import { readFileSync, readdirSync, realpathSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createEngine } from "../extension/engine.js";
import { probes } from "./probes.mjs";
import { scorer } from "./score.mjs";

const [, , folder, path] = process.argv;
if (!path) throw Error("usage: node bench/wasm-definitions.mjs ROOT PROBES");
const root = realpathSync(folder);
const { queries, open } = probes(root, path);
const score = scorer(root);
const uri = file => pathToFileURL(file).href;
const run = await createEngine(readFileSync(new URL("../extension/microlite.wasm", import.meta.url)));
const notify = (method, params) => run({ jsonrpc: "2.0", method, params });
let id = 0;
function request(method, params) {
  const reply = run({ jsonrpc: "2.0", id: ++id, method, params });
  assert.equal(reply.id, id);
  if (!("result" in reply)) throw Error(JSON.stringify(reply.error));
  return reply.result;
}

const microlite = JSON.parse(readFileSync(join(root, ".microlite.json"), "utf8"));
const sdk = join(root, microlite.stdlibPath);
request("initialize", {
  workspaceFolders: [{ uri: uri(root), microlite }],
  microliteHost: { platform: process.platform, arch: process.arch }
});
notify("initialized", {});
notify("microlite/indexing", { active: true });
function index(dir, stdlib) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const file = join(dir, entry.name);
    if (entry.isDirectory()) index(file, stdlib);
    if (!entry.isFile() || !(file.endsWith(".cr") || (!stdlib && file.endsWith(".ecr")))) continue;
    const params = { uri: uri(file), text: readFileSync(file, "utf8") };
    if (stdlib) notify("microlite/stdlib", { rootUri: uri(sdk), ...params });
    else notify("microlite/file", params);
  }
}
index(sdk, true);
index(root, false);
notify("microlite/indexing", { active: false });

const totals = { correct: 0, incorrect: 0, unanswered: 0 };
const times = [];
for (const { file, position, source, name, expected, kind } of queries) {
  const textDocument = open({ notify }, file);
  const start = performance.now();
  const reply = request("textDocument/definition", { textDocument, position });
  const ms = performance.now() - start;
  const { status, actual } = score(expected, reply);
  console.log(JSON.stringify({ source, name, kind, expected, actual, status, ms }));
  totals[status]++;
  times.push(ms);
}
times.sort((a, b) => a - b);
const p = n => times[Math.ceil(times.length * n) - 1].toFixed(2);
console.error("WASM", totals, "ms p50", p(.5), "p95", p(.95));
