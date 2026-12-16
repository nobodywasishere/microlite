// Compare declaration-excluded reference lists against eligible compiler dispatches.
import assert from "node:assert/strict";
import { createReadStream, readFileSync, realpathSync } from "node:fs";
import { relative } from "node:path";
import { createInterface } from "node:readline";
import { probes } from "./probes.mjs";
import { scorer } from "./score.mjs";

const [, , directory, path, trace, replies] = process.argv;
if (!replies) throw Error("usage: node bench/reference-coverage.mjs ROOT PROBES TRACE REFERENCES.jsonl");
const root = realpathSync(directory);
const { queries } = probes(root, path);
const locate = scorer(root, process.env.SDK_COPY && realpathSync(process.env.SDK_COPY));
const rows = readFileSync(replies, "utf8").trim().split(/\r?\n/).map(line => JSON.parse(line))
  .filter(row => row.includeDeclaration === false);
assert.equal(rows.length, queries.length, "incomplete or extra declaration-excluded replies");

// Same eligibility as sample.mjs, before hash sampling. Convert Crystal code point
// columns to one-based UTF-16 positions and check the physical source tokens.
const files = new Map();
function token(file, line, column, name, declaration) {
  if (!file) return;
  const local = relative(root, file).replaceAll("\\", "/");
  if (!local.startsWith("src/")) return;
  if (!files.has(file)) files.set(file, readFileSync(file, "utf8").split("\n"));
  const text = files.get(file)[line - 1];
  if (!text || !Number.isSafeInteger(column) || column < 1) return;
  const prefix = [...text].slice(0, column - 1).join("");
  if (declaration && !/\bdef\s+(?:[\w:.]+\.)?$/.test(prefix)) return;
  if (text.slice(prefix.length).match(/^\w+[?!]?/)?.[0] !== name) return;
  return declaration ? `${local}:${line}` : `${local}:${line}:${prefix.length + 1}`;
}

const sites = new Map();
for await (const row of createInterface({ input: createReadStream(trace) })) {
  const [file, line, col, name, kind, target, at, start] = JSON.parse(row);
  const source = token(file, line, col, name, false);
  if (!source) continue;
  const expected = token(target, at, start, name, true);
  const key = expected ? name + " " + expected : null;
  // Different specializations or a synthetic target make this site unscorable.
  if (!sites.has(source)) sites.set(source, key && { name, kind, key });
  else if (sites.get(source)?.key !== key || sites.get(source)?.kind !== kind) sites.set(source, null);
}
const callers = new Map();
for (const [source, site] of sites) {
  if (!site) continue;
  if (!callers.has(site.key)) callers.set(site.key, new Set());
  callers.get(site.key).add(source);
}
assert.ok(callers.size, "no eligible calls in this trace and root");

const eligible = new Set(), covered = new Set();
const totals = { eligible: 0, covered: 0, conflicts: 0, unscored: 0, duplicates: 0 };
const results = queries.map(({ source, name, expected }, i) => {
  const row = rows[i];
  assert.deepEqual([row.source, row.name, row.expected], [source, name, expected], "probe mismatch");
  assert.ok(row.locations === null || Array.isArray(row.locations), "invalid references reply");
  const key = name + " " + expected;
  if (sites.get(source)) assert.equal(sites.get(source).key, key, "probe disagrees with traced target");
  const wanted = callers.get(key) ?? new Set();
  for (const site of wanted) eligible.add(site);
  const seen = new Set(), missing = new Set(wanted), conflicts = [];
  let unscored = 0, duplicates = 0;
  for (const location of row.locations ?? []) {
    const { uri, range: { start, end } } = location;
    const coords = [start.line, start.character, end.line, end.character];
    assert.ok(coords.every(n => Number.isSafeInteger(n) && n >= 0), "invalid LSP coordinates");
    const line = uri.startsWith("file:") ? locate("", location).actual[0] : uri;
    const at = line + ":" + (start.character + 1);
    const id = JSON.stringify([line, ...coords]);
    if (seen.has(id)) { duplicates++; continue; }
    seen.add(id);
    const site = uri.startsWith("file:") && sites.get(at);
    if (!site || end.line !== start.line || end.character !== start.character + site.name.length) unscored++;
    else if (site.key !== key) conflicts.push({ at, actual: site.key });
    else { missing.delete(at); covered.add(at); }
  }
  const counts = { eligible: wanted.size, covered: wanted.size - missing.size, conflicts: conflicts.length, unscored, duplicates };
  for (const field in totals) totals[field] += counts[field];
  return { source, name, expected, ...counts, missing: [...missing], wrongTargets: conflicts };
});
const distinct = { targets: new Set(results.map(r => r.name + " " + r.expected)).size, eligible: eligible.size, covered: covered.size };
console.log(JSON.stringify({ totals, distinct, results }, null, 2));
