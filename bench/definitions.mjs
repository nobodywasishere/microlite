import { scorer } from "./score.mjs";
import { connect } from "./lsp.mjs";
import { readFileSync, realpathSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [, , folder, probes, program, ...args] = process.argv;
if (!program) throw Error("usage: node bench/definitions.mjs ROOT PROBES SERVER [ARGS...]");
const root = realpathSync(folder);
const score = scorer(root, process.env.SDK_COPY && realpathSync(process.env.SDK_COPY));
const files = new Map();
function read(file) {
  if (!files.has(file)) files.set(file, readFileSync(join(root, file), "utf8").split("\n"));
  return files.get(file);
}
const seen = new Set();
const queries = readFileSync(probes, "utf8").trim().split(/\r?\n/).map(row => {
  const [source, name, expected, kind] = row.split(" ");
  const [file, line, col] = source.split(":");
  const [target, at] = expected.split(":");
  const word = read(file)[line - 1]?.slice(col - 1).match(/^\w+[?!]?/)?.[0];
  const declaration = read(target)[at - 1]?.match(/\bdef\s+(?:[\w:.]+\.)?(\w+[?!]?)/)?.[1];
  if (word !== name || declaration !== name || seen.has(source)) throw Error("stale or duplicate probe: " + row);
  seen.add(source);
  return { source, name, expected, kind, file, position: { line: line - 1, character: col - 1 } };
});

const client = await connect(root, program, args, {
  waitMs: process.env.WAIT_MS && +process.env.WAIT_MS
});
try {
  if (!client.info.capabilities.definitionProvider) throw Error("server lacks definition support");
  console.error(client.info.serverInfo || program, client.ready || "fixed wait", seen.size, "queries");
  let active;
  const totals = Object.create(null);
  const times = [];
  for (const { file, position, source, name, expected, kind } of queries) {
    const uri = pathToFileURL(join(root, file)).href;
    if (active !== uri) {
      if (active) client.notify("textDocument/didClose", { textDocument: { uri: active } });
      const textDocument = { uri, languageId: "crystal", version: 1, text: read(file).join("\n") };
      client.notify("textDocument/didOpen", { textDocument });
      active = uri;
    }
    const start = performance.now();
    const reply = await client.request("textDocument/definition", { textDocument: { uri }, position });
    const ms = performance.now() - start;
    times.push(ms);
    const { status, actual } = score(expected, reply);
    console.log(JSON.stringify({ source, name, kind, expected, actual, status, ms }));
    for (const group of ["all", kind, expected.startsWith(file + ":") ? "same" : "cross"].filter(Boolean)) {
      const tally = totals[group] ??= { correct: 0, incorrect: 0, unanswered: 0, includesExpected: 0 };
      tally[status]++;
      if (actual.includes(expected)) tally.includesExpected++;
    }
  }
  times.sort((a, b) => a - b);
  const percentile = p => times[Math.ceil(times.length * p) - 1].toFixed(2);
  console.error(totals, "ms p50", percentile(.5), "p95", percentile(.95));
} finally {
  await client.close();
}
