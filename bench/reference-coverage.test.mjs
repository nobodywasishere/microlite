import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

test("reference coverage scores exact UTF-16 spans, accounts for duplicates and ignores ambiguous dispatch", t => {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "microlite-coverage-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "src"));
  const main = join(root, "src/main.cr"), model = join(root, "src/model.cr");
  writeFileSync(main, '"💎".ping\nping\nping(1)\nping(unknown)\nping\nping\nping\n');
  writeFileSync(model, "def ping\nend\ndef ping(n)\nend\n");
  const path = join(root, "probes.txt"), trace = join(root, "trace"), replies = join(root, "replies");
  const write = (path, rows) => writeFileSync(path, rows.map(r => JSON.stringify(r)).join("\n"));
  const call = (line, at = 1) => [main, line, line === 1 ? 5 : 1, "ping", "receiver", at && model, at, 5];
  write(trace, [call(1), call(1), call(2), call(3, 3), call(4), call(4, 3), call(5), call(5, null), call(6)]);
  const loc = (line, character = 0) => ({ uri: pathToFileURL(main).href, range: {
    start: { line, character }, end: { line, character: character + 4 }
  } });
  const short = loc(5);
  short.range.end.character--;
  const first = { source: "src/main.cr:1:6", name: "ping", expected: "src/model.cr:1",
    includeDeclaration: false, locations: [loc(0, 5), loc(0, 5), loc(0, 4), loc(2), loc(3), loc(4), short, loc(6)] };
  const second = { ...first, source: "src/main.cr:2:1", locations: [loc(1)] };
  const script = fileURLToPath(new URL("./reference-coverage.mjs", import.meta.url));
  const run = () => JSON.parse(execFileSync(process.execPath, [script, root, path, trace, replies],
    { encoding: "utf8", stdio: "pipe" }));
  const probes = "src/main.cr:1:6 ping src/model.cr:1\nsrc/main.cr:2:1 ping src/model.cr:1\n";
  writeFileSync(path, probes);
  write(replies, [{ ...first, includeDeclaration: true, locations: [loc(5)] }, first, second]);
  const { totals, distinct, results } = run();
  assert.deepEqual(totals, { eligible: 6, covered: 2, conflicts: 1, unscored: 5, duplicates: 1 });
  assert.deepEqual(distinct, { targets: 1, eligible: 3, covered: 2 });
  assert.deepEqual(results[0].missing, ["src/main.cr:2:1", "src/main.cr:6:1"]);
  assert.deepEqual(results[0].wrongTargets, [{ at: "src/main.cr:3:1", actual: "ping src/model.cr:3" }]);
  write(replies, [first]);
  assert.throws(run, /incomplete/);
  write(replies, [first, { ...second, name: "wrong" }]);
  assert.throws(run, /probe mismatch/);
  write(replies, [first, { ...second, locations: null }]);
  assert.equal(run().totals.covered, 1);
  writeFileSync(path, probes.replace("src/model.cr:1", "src/model.cr:3"));
  write(replies, [{ ...first, expected: "src/model.cr:3" }, second]);
  assert.throws(run, /probe disagrees with traced target/);
  writeFileSync(path, probes.replace("1:6", "1:5"));
  assert.throws(run, /stale or duplicate probe/);
});

test("generated targets retain invocation columns and restricted coverage excludes other callers", t => {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "microlite-origin-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "src"));
  const main = join(root, "src/main.cr");
  writeFileSync(main, '"💎"; a; b\nping\nping\nping\nping\nping\n');
  const probes = join(root, "probes"), trace = join(root, "trace"), replies = join(root, "replies");
  const caller = join(root, "caller");
  const call = (line, origin) => [main, line, 1, "ping", "implicit", null, 10, 11, main, 1, origin];
  const rows = [call(2, 6), call(3, 6), call(4, 9), call(5, 6), call(5, 9), call(6, 6)];
  writeFileSync(trace, rows.map(row => JSON.stringify(row)).join("\n"));
  const source = "src/main.cr:2:1", expected = "src/main.cr:1";
  const probe = line => "src/main.cr:" + line + ":1 ping " + expected + " implicit macro:7\n";
  writeFileSync(probes, probe(2));
  writeFileSync(caller, probe(3) + probe(6));
  const locations = [1, 2, 3, 4].map(line => ({ uri: pathToFileURL(main).href, range: {
    start: { line, character: 0 }, end: { line, character: 4 }
  } }));
  const reply = { source, expected, name: "ping", includeDeclaration: false, locations };
  writeFileSync(replies, JSON.stringify(reply));
  const script = fileURLToPath(new URL("./reference-coverage.mjs", import.meta.url));
  const run = (scope = "") => JSON.parse(execFileSync(process.execPath, [script, root, probes, trace, replies],
    { env: { ...process.env, CALLER_PROBES: scope }, encoding: "utf8", stdio: "pipe" }));
  assert.deepEqual(run().totals, { eligible: 3, covered: 2, conflicts: 1, unscored: 1, duplicates: 0 });
  assert.deepEqual(run(caller).distinct, { targets: 1, eligible: 2, covered: 1 });
  assert.deepEqual(run(caller).results[0].missing, ["src/main.cr:6:1"]);
  writeFileSync(caller, probe(4));
  assert.throws(() => run(caller), /caller disagrees/);
  writeFileSync(replies, JSON.stringify({ ...reply, locations: null, renameRefused: "generated" }));
  assert.equal(run().totals.refused, 1);
  assert.deepEqual(run().distinct, { targets: 0, eligible: 0, covered: 0 });
});
