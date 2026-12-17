import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { definitions } from "./phase-definitions.mjs";
import { test } from "node:test";
import { compareTimings } from "./phase-stats.mjs";

function pair(typical, slow = typical) {
  return {
    before: [...Array(18).fill(10), 100, 1000],
    after: [...Array(18).fill(typical), slow, 5000]
  };
}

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
