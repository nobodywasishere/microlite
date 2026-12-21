import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { definitions, definitionMisses } from "./phase-definitions.mjs";
import { test } from "node:test";
import { compareTimings, editRegressions, measureEdits, startupRegressions } from "./phase-stats.mjs";

test("edit sessions alternate builds, record wall time and load, and keep every round", () => {
  const builds = [{ name: "before" }, { name: "after" }];
  const replay = (round, build) => ({ exact: 24, timings: { save: [round, build.name] } });
  const { edits, sessions } = measureEdits(builds, 3, replay);
  assert.equal(edits.length, 5);
  assert.deepEqual(edits[4].after.save, [5, "after"]);
  assert.deepEqual(sessions.map(s => s.build), [
    "before", "after", "after", "before", "before", "after", "after", "before", "before", "after"
  ]);
  for (const [i, s] of sessions.entries()) {
    assert.equal(s.round, Math.floor(i / 2) + 1);
    assert.ok(Number.isFinite(s.wallMs) && s.wallMs >= 0);
    assert.equal(s.load.length, 3);
    assert.ok(s.load.every(Number.isFinite));
  }
  assert.equal(measureEdits(builds, 6, replay).edits.length, 6);
  assert.throws(() => measureEdits(builds, 3, () => ({ exact: 23 })), /24 exact/);
});

function pair(typical, slow = typical) {
  return {
    before: [...Array(18).fill(10), 100, 1000],
    after: [...Array(18).fill(typical), slow, 5000]
  };
}

test("an isolated stall and a borderline round do not mask a sustained regression", () => {
  const noisy = [pair(900, 900), pair(11.6, 116), pair(10, 100)];
  assert.equal(compareTimings(noisy, 20).pass, false);
  assert.equal(compareTimings([...noisy, pair(10, 100), pair(10, 100)], 20).pass, true);
  assert.equal(compareTimings([...noisy, pair(10, 100), pair(12, 120)], 20).pass, false);
});

test("median of separate nearest-rank p50 and p95 values tolerates one slow round", () => {
  const result = compareTimings([pair(900), pair(11.5, 115), pair(10, 110)], 20);
  assert.deepEqual(result.before, { p50: 10, p95: 100 });
  assert.deepEqual(result.after, { p50: 11.5, p95: 115 });
  assert.ok(result.pass);
});

test("the threshold applies independently to p50 and p95 and never penalizes a speedup", () => {
  for (const slow of [pair(12, 90), pair(5, 116)])
    assert.equal(compareTimings([slow, pair(2), slow], 20).pass, false);
  const result = compareTimings([pair(3), pair(2), pair(1), pair(4)], 20);
  assert.equal(result.after.p50, 2.5);
  assert.equal(result.pass, true);
});

test("too few rounds, mismatched counts and invalid measurements cannot pass", () => {
  assert.throws(() => compareTimings([pair(1), pair(2)], 20), /incomplete/);
  for (const bad of [NaN, Infinity, -1])
    assert.throws(() => compareTimings([pair(1), pair(bad), pair(1)], 20), /invalid timing/);
  const partial = pair(1);
  partial.after.pop();
  assert.throws(() => compareTimings([partial, pair(2), pair(3)], 20), /sample size/);
});

test("both clients see the same anchors in alternating order and disagreements fail", async t => {
  const root = mkdtempSync(join(tmpdir(), "microlite-gate-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = join(root, "main.cr"), path = join(root, "probes.txt");
  writeFileSync(file, "def x; end\nx\nx\n");
  writeFileSync(path, "main.cr:2:1 x main.cr:1\nmain.cr:3:1 x main.cr:1\n");
  const builds = [{ name: "before" }, { name: "after" }];
  const order = [];
  let offset = 0;
  const client = ({ name }) => ({
    notify() {},
    request() {
      order.push(name);
      const character = name === "before" ? 4 : 4 + offset;
      return [{ uri: pathToFileURL(file).href, range: { start: { line: 0, character } } }];
    },
    close() {}
  });
  const rows = await definitions(root, path, builds, 2, client);
  assert.deepEqual(order, ["before", "after", "after", "before"]);
  assert.deepEqual(rows.map(r => r.status), ["correct", "correct"]);
  await assert.rejects(definitions(root, path, builds, 1, client), /wrong compiler sample/);
  offset++;
  await assert.rejects(definitions(root, path, builds, 2, client), /disagreement at main.cr:2:1/);
});

test("definition reports distinguish ambiguity from missing targets and preserve sites", () => {
  const row = { source: "app.cr:3:1", name: "run", kind: "receiver", expected: "a.cr:2" };
  const groups = definitionMisses([
    { ...row, status: "correct", actual: ["a.cr:2"] },
    { ...row, status: "incorrect", actual: ["a.cr:2", "b.cr:3"] },
    { ...row, status: "incorrect", actual: ["b.cr:3"] },
    { ...row, status: "incorrect", actual: ["b.cr:3", "c.cr:7"] },
    { ...row, status: "unanswered", actual: [], kind: "implicit", origin: "4" }
  ]);
  assert.equal(Object.values(groups).flat().length, 4);
  assert.equal(groups["extra targets / receiver / declaration"][0].source, row.source);
  assert.equal(groups["unanswered / implicit / macro"][0].origin, "4");
  assert.deepEqual(groups["wrong target / receiver / declaration"][0].actual, ["b.cr:3"]);
  assert.equal(groups["multiple wrong targets / receiver / declaration"][0].name, "run");
});

test("a recurring edit stall below the top five percent is detected by source", () => {
  const sources = Array.from({ length: 24 }, (_, i) => "file:" + i);
  const before = Array(120).fill(30);
  const after = before.map((v, i) => i % 24 === 4 ? 950 : v + 1);
  after[0] = 1000;
  const pairs = [{ before, after }, { before, after }, { before, after: before }];
  assert.ok(compareTimings(pairs, 120).pass);
  assert.deepEqual(editRegressions(pairs, sources), [{ source: "file:4", before: 30, after: 950 }]);
});

test("startup compares like caches or stock, rejects missing and inconsistent results", () => {
  const runs = (state, ready, peakMiB) => Array.from({ length: 3 }, () =>
    ({ state, ms: { ready }, mem: { peakMiB }, hits: { first: 1, repeat: 1, edited: 1 }, hashes: { first: "a" } }));
  const stock = runs("stock", 100, 100);
  const candidate = [...runs("empty", 116, 110), ...runs("cold", 115, 111), ...runs("warm", 10, 50)];
  const previous = structuredClone(candidate);
  candidate[0].ms.ready = 400;
  assert.deepEqual(startupRegressions(previous, candidate), []);
  assert.deepEqual(startupRegressions(stock, candidate), [
    { state: "empty", metric: "readyMs", before: 100, after: 116 },
    { state: "cold", metric: "peakMiB", before: 100, after: 111 }
  ]);
  assert.throws(() => startupRegressions(stock, candidate.slice(1)), /incomplete/);
  candidate[0].hits.first = 0;
  assert.throws(() => startupRegressions(stock, candidate), /empty navigation/);
  previous[0].hashes.first = "b";
  assert.throws(() => startupRegressions(stock, previous), /responses changed/);
});
