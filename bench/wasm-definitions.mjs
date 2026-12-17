// Direct Server::request replay, including compiler templates with .html names.
// Run on the pinned Crystal export produced by bench/prepare.sh.
import { realpathSync } from "node:fs";
import { connectWasm } from "./wasm-client.mjs";
import { probes } from "./probes.mjs";
import { scorer } from "./score.mjs";

const [, , folder, path] = process.argv;
if (!path) throw Error("usage: node bench/wasm-definitions.mjs ROOT PROBES");
const root = realpathSync(folder);
const { queries, open } = probes(root, path);
const score = scorer(root);
const { notify, request } = await connectWasm(root, new URL("../extension/microlite.wasm", import.meta.url));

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
