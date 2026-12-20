// Diagnose saved definition misses in an independent, untimed process.
import assert from "node:assert/strict";
import { readFileSync, realpathSync } from "node:fs";
import { connect } from "./lsp.mjs";
import { probes } from "./probes.mjs";
import { receiver, heading, origin } from "./receiver.mjs";
import { scorer } from "./score.mjs";

const [directory, ...args] = process.argv.slice(2);
const split = args.indexOf("--");
if (split < 2 || split % 2 || !args[split + 1])
  throw Error("usage: node bench/receivers.mjs ROOT PROBES RESULTS.jsonl [PROBES RESULTS.jsonl ...] -- SERVER [ARGS...]");
const root = realpathSync(directory);
const pairs = args.slice(0, split);
const { queries, open, read } = probes(root, pairs.filter((_, i) => i % 2 === 0));
const saved = pairs.filter((_, i) => i % 2).flatMap(path =>
  readFileSync(path, "utf8").trim().split(/\r?\n/).map(line => JSON.parse(line)));
assert.equal(saved.length, queries.length, "incomplete or extra definition replies");
const selected = queries.filter(({ source, name, expected, file, kind }, i) => {
  const row = saved[i];
  assert.deepEqual([row.source, row.name, row.expected, row.kind], [source, name, expected, kind], "probe mismatch");
  assert.ok(kind === "implicit" || kind === "receiver", "expected compiler-traced probes");
  assert.ok(Array.isArray(row.actual) && row.actual.every(v => typeof v === "string"), "invalid targets");
  const status = !row.actual.length ? "unanswered"
    : row.actual.length === 1 && row.actual[0] === expected ? "correct" : "incorrect";
  assert.equal(row.status, status, "inconsistent verdict");
  return kind === "receiver" && status === "unanswered" && !expected.startsWith(file + ":");
});

function evidence({ token, hover, definitions, origin }) {
  if (!token) return "no token";
  if (!hover) return !definitions.length ? "no definition or hover" : "no hover / " + (origin?.kind ?? "definition");
  if (!hover.startsWith(token + " : ")) return "signature or other";
  const type = hover.slice(token.length + 3);
  return type === "_" ? "unknown binding" : /~|\b_\b/.test(type) ? "partial binding" : "typed binding";
}

function counts(rows, key, limit = Infinity) {
  const totals = new Map();
  for (const row of rows) {
    const label = key(row);
    totals.set(label, (totals.get(label) ?? 0) + 1);
  }
  return Object.fromEntries([...totals].sort((a, b) => b[1] - a[1]).slice(0, limit));
}

async function run(program, ...argv) {
  const score = scorer(root, process.env.SDK_COPY && realpathSync(process.env.SDK_COPY));
  // stdout carries one JSON row per probe. stderr is the single JSON summary.
  const client = await connect(root, program, argv, {
    waitMs: process.env.WAIT_MS && +process.env.WAIT_MS, serverStderr: "ignore"
  });
  const rows = [];
  try {
    const caps = client.info.capabilities;
    assert.ok(caps.hoverProvider && caps.definitionProvider, "server needs hover and definition");
    for (const { source, name, expected, file, position } of selected) {
      const textDocument = open(client, file);
      const request = (method, position) => client.request("textDocument/" + method, { textDocument, position });
      const current = score(expected, await request("definition", position));
      const code = read(file)[position.line];
      const recv = receiver(code, position);
      if (recv.position) {
        recv.hover = heading(await request("hover", recv.position));
        const reply = await request("definition", recv.position);
        recv.definitions = score("", reply).actual;
        recv.origin = origin(reply, textDocument.uri, read(file), recv.token);
      }
      const row = { source, name, expected, ...current, code: code.trim(), receiver: recv, evidence: evidence(recv) };
      rows.push(row);
      console.log(JSON.stringify(row));
    }
  } finally {
    await client.close();
  }
  const missing = rows.filter(row => row.status === "unanswered");
  console.error(JSON.stringify({
    server: client.info.serverInfo || program, probes: queries.length, selected: rows.length,
    files: new Set(selected.map(q => q.file)).size, current: counts(rows, row => row.status),
    remaining: {
      groups: counts(missing, row => row.receiver.shape + " / " + row.evidence),
      targets: counts(missing, row => row.name + " " + row.expected, 10),
      receiverDefinitions: counts(missing.filter(row => row.receiver.definitions?.length === 1),
        row => row.receiver.definitions[0], 10)
    }
  }, null, 2));
}

if (selected.length) await run(...args.slice(split + 1));
else console.error(JSON.stringify({ probes: queries.length, selected: 0 }));
