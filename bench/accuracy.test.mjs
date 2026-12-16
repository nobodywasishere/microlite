import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { scorer } from "./score.mjs";

function fixture(t) {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "uvite-bench-"));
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
