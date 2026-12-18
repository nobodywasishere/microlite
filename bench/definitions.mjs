import { scorer } from "./score.mjs";
import { connect } from "./lsp.mjs";
import { probes } from "./probes.mjs";
import { pathToFileURL } from "node:url";
import { realpathSync, readFileSync } from "node:fs";

const [, , folder, path, program, ...args] = process.argv;
if (!program) throw Error("usage: node bench/definitions.mjs ROOT PROBES SERVER [ARGS...]");
const root = realpathSync(folder);
const score = scorer(root, process.env.SDK_COPY && realpathSync(process.env.SDK_COPY));
const { queries, open } = probes(root, path);
const started = performance.now();
const client = await connect(root, program, args, {
  waitMs: process.env.WAIT_MS && +process.env.WAIT_MS
});
const ready = performance.now();
try {
  if (!client.info.capabilities.definitionProvider) throw Error("server lacks definition support");
  console.error(client.info.serverInfo || program, client.ready || "fixed wait", queries.length, "queries");
  // Offline replay keeps both runs on the same compiler input. No server
  // needs to execute code from the benchmark project during a lookup.
  if (process.env.MICROLITE_EXPANSIONS) {
    const rootUri = pathToFileURL(root).href;
    const records = JSON.parse(readFileSync(process.env.MICROLITE_EXPANSIONS, "utf8"));
    const ticket = await client.request("microlite/beginExpansions", { rootUri });
    const accepted = await client.request("microlite/expansions", { rootUri, ticket, records });
    if (!accepted) throw Error("stale expansion snapshot");
  }
  const totals = Object.create(null);
  const times = [];
  for (const { file, position, source, name, expected, kind } of queries) {
    const textDocument = open(client, file);
    const start = performance.now();
    const reply = await client.request("textDocument/definition", { textDocument, position });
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
  const finished = performance.now();
  console.error({
    startupMs: ready - started,
    requestMs: times.reduce((sum, ms) => sum + ms, 0),
    elapsedMs: finished - started
  });
  times.sort((a, b) => a - b);
  const percentile = p => times[Math.ceil(times.length * p) - 1].toFixed(2);
  console.error(totals, "ms p50", percentile(.5), "p95", percentile(.95));
} finally {
  await client.close();
}
