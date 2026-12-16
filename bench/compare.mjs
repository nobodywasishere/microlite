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
  const exact = new Set();
  let empty = 0, includes = 0;
  replies.forEach(({ source, name, expected, actual }, i) => {
    assert.deepEqual([source, name, expected], anchors[i].slice(0, 3), path + " probe mismatch");
    assert.ok(Array.isArray(actual));
    if (!actual.length) empty++;
    if (actual.includes(expected)) {
      includes++;
      if (actual.length === 1) exact.add(source);
    }
  });
  console.log(path, { exact: exact.size, incorrect: replies.length - exact.size - empty, empty, includes });
  return exact;
}

const a = score(before), b = score(after);
const retained = [...a].filter(site => b.has(site)).length;
console.log({ total: anchors.length, retained, gained: b.size - retained, lost: a.size - retained });
