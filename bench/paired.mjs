// Compare the same method at the same positions. A fast miss is not a hit.
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

function load(path) {
  const rows = readFileSync(path, "utf8").trim().split("\n").map(line => JSON.parse(line));
  const groups = new Map();
  for (const row of rows) {
    if (row.phase === "first") continue;
    const key = row.phase + " " + row.method;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(row);
  }
  return groups;
}
function percentiles(set) {
  const values = set.map(r => r.ms).sort((a, b) => a - b);
  if (!values.length) return "-";
  const p = q => values[Math.ceil(q * values.length) - 1].toFixed(2);
  return p(.5) + "/" + p(.95);
}

const [first, second] = process.argv.slice(2).map(load);
if (!second) throw Error("usage: node bench/paired.mjs A.jsonl B.jsonl");
const order = groups => [...new Set([...groups.keys()].map(key => key.split(" ")[0]))];
assert.deepEqual(order(first), order(second), "workload order mismatch");
console.log("phase method, paired hits, A p50/p95 ms, B p50/p95 ms");
for (const key of new Set([...first.keys(), ...second.keys()])) {
  const a = first.get(key), b = second.get(key);
  if (!a || !b) {
    console.log(key, "missing from", a ? "B" : "A");
    continue;
  }
  assert.deepEqual(a.map(r => r.source), b.map(r => r.source), key + " probe mismatch");
  const both = (_, i) => a[i].answered && b[i].answered;
  const left = a.filter(both);
  console.log(key, left.length + "/" + a.length, percentiles(left), percentiles(b.filter(both)));
}
