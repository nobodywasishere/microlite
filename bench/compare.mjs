// Compare exact definition targets. Never count a failed or truncated run as misses.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const [probes, before, after] = process.argv.slice(2);
if (!after) throw Error("usage: node bench/compare.mjs PROBES BEFORE.jsonl AFTER.jsonl");
const lines = path => readFileSync(path, "utf8").trim().split(/\r?\n/);
const anchors = lines(probes).map(line => line.split(" "));
assert.equal(new Set(anchors.map(([source]) => source)).size, anchors.length, "duplicate source");

function score(path) {
  const replies = lines(path).map(line => JSON.parse(line));
  assert.equal(replies.length, anchors.length, path + " incomplete or extra replies");
  const exact = new Map();
  let empty = 0, includes = 0;
  replies.forEach(({ source, name, expected, actual, ms }, i) => {
    assert.deepEqual([source, name, expected], anchors[i].slice(0, 3), path + " probe mismatch");
    assert.ok(Array.isArray(actual));
    if (!actual.length) empty++;
    if (actual.includes(expected)) {
      includes++;
      if (actual.length === 1) exact.set(source, ms);
    }
  });
  console.log(path, { exact: exact.size, incorrect: replies.length - exact.size - empty, empty, includes });
  return exact;
}

const a = score(before), b = score(after);
const shared = [...a.keys()].filter(site => b.has(site));
const retained = shared.length;
console.log({ total: anchors.length, retained, gained: b.size - retained, lost: a.size - retained });
// Older recordings omit timing. Never mix missing measurements into a pair.
const pairs = [a, b].map(rows => shared.map(site => rows.get(site)));
if (retained && pairs.every(times => times.every(ms => Number.isFinite(ms) && ms >= 0))) {
  for (const [i, times] of pairs.entries()) {
    times.sort((x, y) => x - y);
    const p = q => times[Math.ceil(q * retained) - 1].toFixed(2);
    console.log([before, after][i], "shared exact ms", {
      total: times.reduce((sum, ms) => sum + ms, 0).toFixed(2), p50: p(.5), p95: p(.95)
    });
  }
}
