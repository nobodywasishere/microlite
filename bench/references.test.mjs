import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const script = fileURLToPath(new URL("./references.mjs", import.meta.url));
function run(...args) {
  return execFileSync(process.execPath, [script, ...args], { encoding: "utf8", stdio: "pipe" });
}

function fixture(t) {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "microlite-refs-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const probes = join(root, "probes.txt");
  writeFileSync(probes, "main.cr:2:1 ping model.cr:1 implicit\n");
  return { root, probes };
}

test("first pass opens the source in both fresh servers and records exact ranges", { skip: !process.env.MICROLITE }, t => {
  const { root, probes } = fixture(t);
  writeFileSync(join(root, "main.cr"), 'require "./model"\nping\n');
  writeFileSync(join(root, "model.cr"), "def ping; end\n");
  writeFileSync(join(root, ".microlite.json"), '{"stdlibPath":"missing"}');
  const rows = run(root, probes, process.env.MICROLITE, "--stdio").trim().split("\n").map(line => JSON.parse(line));
  assert.deepEqual(rows.map(row => row.includeDeclaration), [true, false]);
  const call = {
    uri: pathToFileURL(join(root, "main.cr")).href,
    range: { start: { line: 1, character: 0 }, end: { line: 1, character: 4 } }
  };
  const declaration = {
    uri: pathToFileURL(join(root, "model.cr")).href,
    range: { start: { line: 0, character: 4 }, end: { line: 0, character: 8 } }
  };
  const callers = JSON.parse(execFileSync(process.execPath, [script, root, probes, process.env.MICROLITE, "--stdio"], {
    env: { ...process.env, CALLERS_ONLY: "1" }, encoding: "utf8", stdio: "pipe"
  }));
  assert.equal(callers.includeDeclaration, false);
  assert.deepEqual(callers.locations, [call]);
  assert.deepEqual(rows[1].locations, [call]);
  assert.deepEqual(rows[0].locations.sort((a, b) => a.uri.localeCompare(b.uri)), [call, declaration]);
  assert.ok(rows.every(row => row.ms >= 0));
});

test("only location order and timing may change", t => {
  const { root, probes } = fixture(t);
  const loc = (line, end = 4, uri = "file:///main.cr") => ({
    uri, range: { start: { line, character: 0 }, end: { line, character: end } }
  });
  const row = { source: "main.cr:2:1", name: "ping", expected: "model.cr:1", ms: 1 };
  const first = { ...row, includeDeclaration: true, locations: [loc(0), loc(1), loc(1)] };
  const second = { ...row, includeDeclaration: false, locations: [] };
  const write = (name, rows) => {
    const path = join(root, name);
    writeFileSync(path, rows.map(r => JSON.stringify(r)).join("\n"));
    return path;
  };
  const before = write("before", [first, second]);
  const compare = (...rows) => run("--compare", probes, before, write("after", rows));
  assert.match(compare({ ...first, locations: [...first.locations].reverse(), ms: 10 }, second), /2 identical/);
  for (const replacement of [loc(0), loc(2), loc(1, 3), loc(1, 4, "file:///other.cr")]) {
    assert.throws(() => compare({ ...first, locations: [loc(0), loc(1), replacement] }, second),
      /main.cr:2:1 ping includeDeclaration true.*\n[\s\S]*removed 1 \["file:\/\/\/main.cr",1,0,1,4\]/);
  }
  assert.throws(() => compare(first, { ...second, locations: null }), /replies changed/);
  assert.throws(() => compare(first), /incomplete/);
  assert.throws(() => compare(second, first), /declaration mode mismatch/);
  assert.throws(() => compare({ ...first, expected: "model.cr:2" }, second), /probe mismatch/);
  assert.throws(() => compare({ ...first, ms: -1 }, second), /invalid timing/);
});
