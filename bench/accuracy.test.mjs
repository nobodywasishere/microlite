import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { scorer } from "./score.mjs";

function fixture(t) {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "microlite-bench-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "src"));
  return root;
}

test("score the exact declaration line set, including location links and installed SDK copies", t => {
  const root = fixture(t);
  const sdk = fixture(t);
  for (const dir of [root, sdk]) writeFileSync(join(dir, "src/a.cr"), "def name\nend\n");
  writeFileSync(join(root, "src/b.cr"), "def name\nend\n");
  writeFileSync(join(sdk, "src/b.cr"), "def name\n  1\nend\n");
  const score = scorer(root, join(sdk, "src"));
  const uri = pathToFileURL(join(root, "src/a.cr")).href;
  const targetUri = pathToFileURL(join(sdk, "src/a.cr")).href;
  const range = { start: { line: 0, character: 4 } };
  const here = { uri, range };
  const copy = { targetUri, targetSelectionRange: range };
  const expected = "src/a.cr:1";
  assert.equal(score(expected, null).status, "unanswered");
  assert.equal(score(expected, []).status, "unanswered");
  assert.equal(score(expected, here).status, "correct");
  assert.equal(score(expected, [here, copy]).status, "correct");
  assert.equal(score(expected, [{ uri, range: { start: { line: 1 } } }, here]).status, "incorrect");
  assert.equal(score("src/b.cr:1", { uri: targetUri.replace("a.cr", "b.cr"), range }).status, "incorrect");
});

test("the compiler sample deduplicates calls, skips ambiguous and virtual targets, and uses UTF-16", t => {
  const root = fixture(t);
  const source = join(root, "src/main.cr");
  const target = join(root, "src/other.cr");
  writeFileSync(source, '"🔍".run\nx.run\ny.run\nz.run\n');
  writeFileSync(target, 'def run\nend\ndef run(arg)\nend\n');
  const row = (line, at) => [source, line, line === 1 ? 5 : 3, "run", "receiver", at && target, at, 5];
  const rows = [row(1, 1), row(1, 1), row(2, 1), row(2, 3), row(3, 1), row(3, null), row(4, 3)];
  const trace = join(root, "trace");
  const sample = fileURLToPath(new URL("./sample.mjs", import.meta.url));
  for (const order of [rows, [...rows].reverse()]) {
    writeFileSync(trace, order.map(row => JSON.stringify(row)).join("\n"));
    const output = execFileSync(process.execPath, [sample, root, trace, "2"], { encoding: "utf8" });
    assert.equal(output, "src/main.cr:1:6 run src/other.cr:1 receiver\nsrc/main.cr:4:3 run src/other.cr:3 receiver\n");
  }
});

test("compare only shared hits at identical sites in matching workload order", t => {
  const root = fixture(t);
  const a = join(root, "a.jsonl"), b = join(root, "b.jsonl");
  const paired = fileURLToPath(new URL("./paired.mjs", import.meta.url));
  const compare = () => execFileSync(process.execPath, [paired, a, b], { encoding: "utf8", stdio: "pipe" });
  const write = (path, rows) => writeFileSync(path, rows.map(row => JSON.stringify(row)).join("\n"));
  const first = { phase: "warm", method: "hover", source: "a.cr:1:1", ms: 3, answered: true };
  const second = { ...first, source: "b.cr:2:2", ms: 1000 };
  const building = { ...first, phase: "rebuilding" };
  write(a, [first, second, building]);
  write(b, [{ ...first, ms: 6 }, { ...second, answered: false }, building]);
  assert.match(compare(), /warm hover 1\/2 3\.00\/3\.00 6\.00\/6\.00/);
  write(b, [building, first, second]);
  assert.throws(compare, /workload order mismatch/);
  write(b, [second, first, building]);
  assert.throws(compare, /probe mismatch/);
});

test("definition comparisons require complete runs and matching source and target anchors", t => {
  const dir = fixture(t);
  const probes = join(dir, "probes.txt"), a = join(dir, "a.jsonl"), b = join(dir, "b.jsonl");
  const compare = () => execFileSync(process.execPath,
    [fileURLToPath(new URL("./compare.mjs", import.meta.url)), probes, a, b],
    { encoding: "utf8", stdio: "pipe" });
  const first = { source: "a.cr:1:1", name: "go", expected: "b.cr:1", actual: ["b.cr:1"] };
  const second = { ...first, source: "a.cr:2:1", actual: [] };
  const write = (path, rows) => writeFileSync(path, rows.map(row => JSON.stringify(row)).join("\n"));
  writeFileSync(probes, "a.cr:1:1 go b.cr:1 implicit\na.cr:2:1 go b.cr:1 receiver\n");
  write(a, [first, second]);
  write(b, [{ ...first, actual: ["b.cr:1", "c.cr:3"] }, { ...second, actual: ["b.cr:1"] }]);
  const output = compare();
  assert.match(output, /exact: 1, incorrect: 1, empty: 0, includes: 2/);
  assert.match(output, /total: 2, retained: 0, gained: 1, lost: 1/);
  assert.doesNotMatch(output, /shared exact ms/);
  write(a, [{ ...first, ms: 10 }, { ...second, ms: 0.01 }]);
  write(b, [{ ...first, ms: 20 }, { ...second, ms: 999, actual: ["b.cr:1"] }]);
  const timings = compare();
  assert.match(timings, /shared exact ms .*total: '10.00', p50: '10.00', p95: '10.00'/);
  assert.match(timings, /shared exact ms .*total: '20.00', p50: '20.00', p95: '20.00'/);
  write(b, [first, second]);
  assert.doesNotMatch(compare(), /shared exact ms/);
  write(b, [first]);
  assert.throws(compare, /incomplete/);
  write(b, [first, { ...second, expected: "c.cr:3" }]);
  assert.throws(compare, /probe mismatch/);
  write(b, [second, first]);
  assert.throws(compare, /probe mismatch/);
});

test("macro targets use expansion anchors and reject mixed dispatch or ordinary declarations", async t => {
  const root = fixture(t);
  const source = join(root, "src/a.cr");
  writeFileSync(source, '"💎".work\nx.work\ny.work\n"💎"; delegate\ndef work; end\n');
  const row = line => [source, line, line === 1 ? 5 : 3, "work", "receiver"];
  const macro = [null, 1, 4, source, 4, 6];
  const direct = [source, 5, 5, null, null, null];
  const rows = [[...row(1), ...macro], [...row(1), ...macro], [...row(2), ...macro],
    [...row(2), ...direct], [...row(3), ...direct]];
  const trace = join(root, "trace");
  writeFileSync(trace, rows.map(row => JSON.stringify(row)).join("\n"));
  const sample = fileURLToPath(new URL("./sample.mjs", import.meta.url));
  const output = execFileSync(process.execPath, [sample, root, trace, "1", "--generated"], { encoding: "utf8" });
  assert.equal(output, "src/a.cr:1:6 work src/a.cr:4 receiver macro:7\n");
  const { probes } = await import("./probes.mjs");
  writeFileSync(trace, output);
  assert.equal(probes(root, trace).queries[0].expected, "src/a.cr:4");
  writeFileSync(source, '"💎".work\nx.work\ny.work\n\ndef work; end\n');
  assert.throws(() => probes(root, trace), /stale/);
});
