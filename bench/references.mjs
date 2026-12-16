// Record the first reference pass in a fresh process for each declaration mode.
import assert from "node:assert/strict";
import { readFileSync, realpathSync } from "node:fs";
import { connect } from "./lsp.mjs";
import { probes } from "./probes.mjs";

const modes = process.env.CALLERS_ONLY === "1" ? [false] : [true, false];
function summarize(label, rows) {
  const times = rows.map(row => row.ms).sort((a, b) => a - b);
  const p = q => times[Math.ceil(times.length * q) - 1].toFixed(2);
  const hits = rows.filter(row => row.locations?.length).length;
  console.error(label, "includeDeclaration", rows[0].includeDeclaration,
    "nonempty", hits + "/" + rows.length, "ms p50", p(.5), "p95", p(.95));
}

async function record(root, path, program, args) {
  for (const includeDeclaration of modes) {
    const { queries, open } = probes(root, path);
    const started = performance.now();
    const client = await connect(root, program, args, { waitMs: process.env.WAIT_MS && +process.env.WAIT_MS });
    try {
      assert.ok(client.info.capabilities.referencesProvider, "server lacks references");
      console.error(client.info.serverInfo || program, { ready: client.ready, startupMs: performance.now() - started });
      const rows = [];
      for (const { file, position, source, name, expected } of queries) {
        const params = { textDocument: open(client, file), position, context: { includeDeclaration } };
        const start = performance.now();
        const locations = await client.request("textDocument/references", params);
        const ms = performance.now() - start;
        const row = { source, name, expected, includeDeclaration, locations, ms };
        rows.push(row);
        console.log(JSON.stringify(row));
      }
      summarize(program, rows);
    } finally {
      await client.close();
    }
  }
}

// Preserve duplicates and distinguish a null response from an empty array.
function keys(locations) {
  if (locations === null) return ["null"];
  return locations.map(({ uri, range: { start, end } }) => {
    const coords = [start.line, start.character, end.line, end.character];
    assert.ok(typeof uri === "string" && uri && coords.every(n => Number.isSafeInteger(n) && n >= 0));
    return JSON.stringify([uri, ...coords]);
  });
}

function compare(path, before, after) {
  const lines = file => readFileSync(file, "utf8").trim().split(/\r?\n/);
  const anchors = lines(path).map(line => line.split(" ").slice(0, 3));
  assert.equal(new Set(anchors.map(([source]) => source)).size, anchors.length, "duplicate probe");
  function load(file) {
    const rows = lines(file).map(line => JSON.parse(line));
    assert.equal(rows.length, anchors.length * modes.length, file + " incomplete or extra replies");
    rows.forEach(({ source, name, expected, includeDeclaration, ms }, i) => {
      assert.deepEqual([source, name, expected], anchors[i % anchors.length], file + " probe mismatch");
      assert.equal(includeDeclaration, modes[Math.floor(i / anchors.length)], file + " declaration mode mismatch");
      assert.ok(Number.isFinite(ms) && ms >= 0, "invalid timing");
    });
    return rows;
  }

  const a = load(before), b = load(after);
  let mismatches = 0;
  a.forEach((row, i) => {
    const counts = new Map();
    for (const key of keys(row.locations)) counts.set(key, (counts.get(key) ?? 0) - 1);
    for (const key of keys(b[i].locations)) counts.set(key, (counts.get(key) ?? 0) + 1);
    const changes = [...counts].filter(([, count]) => count);
    if (changes.length) {
      mismatches++;
      console.error(row.source, row.name, "includeDeclaration", row.includeDeclaration, "changed locations", changes.length);
      for (const [key, n] of changes.slice(0, 5)) console.error(n > 0 ? "added" : "removed", Math.abs(n), key);
    }
  });
  if (mismatches) throw Error(mismatches + " reference replies changed");
  console.log(a.length, "identical reference replies");
  for (const mode of modes) {
    summarize(before, a.filter(row => row.includeDeclaration === mode));
    summarize(after, b.filter(row => row.includeDeclaration === mode));
  }
}

const [root, path, program, ...args] = process.argv.slice(2);
if (root === "--compare" && program && args.length === 1) compare(path, program, args[0]);
else if (root !== "--compare" && program) await record(realpathSync(root), path, program, args);
else throw Error("usage: node bench/references.mjs ROOT PROBES SERVER [ARGS...] or --compare PROBES BEFORE.jsonl AFTER.jsonl");
