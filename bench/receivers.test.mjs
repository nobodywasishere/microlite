import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./receivers.mjs", import.meta.url));
function fixture(t, source) {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "microlite-receivers-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  writeFileSync(join(root, "model.cr"), "class User\n def ping; end\nend");
  writeFileSync(join(root, "main.cr"), source);
  writeFileSync(join(root, ".microlite.json"), '{"stdlibPath":"missing"}');
  function call(line, overrides = {}) {
    const col = source.split("\n")[line - 1].indexOf("ping") + 1;
    return { source: `main.cr:${line}:${col}`, name: "ping", kind: "receiver",
      expected: "model.cr:2", status: "unanswered", actual: [], ...overrides };
  }
  function pair(id, rows, results = rows) {
    const probes = join(root, id + ".txt"), replies = join(root, id + ".jsonl");
    writeFileSync(probes, rows.map(r => [r.source, r.name, r.expected, r.kind].join(" ")).join("\n"));
    writeFileSync(replies, results.map(r => JSON.stringify(r)).join("\n"));
    return [probes, replies];
  }
  function run(pairs, program = "should-not-start", args = ["--stdio"]) {
    return spawnSync(process.execPath, [script, root, ...pairs, "--", program, ...args], { encoding: "utf8" });
  }
  return { call, pair, run };
}

test("only unanswered cross-file receiver probes trigger an LSP connection", t => {
  const { call, pair, run } = fixture(t, "x.ping\nping\nx.ping\ny.ping\ndef ping; end");
  const first = pair("one", [call(1, { expected: "main.cr:5" }), call(2, { kind: "implicit" })]);
  const second = pair("two", [call(3, { status: "correct", actual: ["model.cr:2"] }),
    call(4, { status: "incorrect", actual: ["main.cr:5"] })]);
  const result = run([...first, ...second]);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "");
  assert.deepEqual(JSON.parse(result.stderr), { probes: 4, selected: 0 });
});

test("stale, duplicate, inconsistent and incomplete replies fail before starting a server", t => {
  const { call, pair, run } = fixture(t, "x.ping\ny.ping");
  const a = call(1), b = call(2);
  for (const [probes, results, error] of [
    [[a, b], [a], /incomplete/], [[a], [b], /probe mismatch/],
    [[a], [{ ...a, status: "correct" }], /inconsistent/],
    [[a], [{ ...a, actual: null }], /invalid targets/],
    [[{ ...a, source: "main.cr:1:1" }], [a], /stale/],
  ]) {
    const result = run(pair("case", probes, results));
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, error);
  }
  assert.match(run([...pair("one", [a]), ...pair("two", [a])]).stderr, /duplicate/);
});

test("server logs cannot corrupt the JSON summary on stderr", t => {
  const { call, pair, run } = fixture(t, "load().ping");
  const server = String.raw`
    console.error("Indexing workspace");
    function send(message) {
      const body = JSON.stringify({ jsonrpc: "2.0", ...message });
      process.stdout.write("Content-Length: " + Buffer.byteLength(body) + "\r\n\r\n" + body);
    }
    let input = Buffer.alloc(0);
    process.stdin.on("data", chunk => {
      input = Buffer.concat([input, chunk]);
      for (;;) {
        const split = input.indexOf("\r\n\r\n");
        if (split < 0) return;
        const end = split + 4 + Number(input.toString("ascii", 0, split).split(":")[1]);
        if (input.length < end) return;
        const { id, method } = JSON.parse(input.toString("utf8", split + 4, end));
        input = input.subarray(end);
        if (method === "initialize")
          send({ id, result: { capabilities: { hoverProvider: true, definitionProvider: true } } });
        else if (method === "initialized")
          send({ method: "$/progress", params: { value: { kind: "end" } } });
        else if (id != null) send({ id, result: null });
      }
    });`;
  const result = run(pair("logged", [call(1)]), process.execPath, ["-e", server]);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(JSON.parse(result.stdout).status, "unanswered");
  assert.deepEqual(JSON.parse(result.stderr).current, { unanswered: 1 });
});

test("fresh replay separates binding origins, unprobeable receivers and fixed calls",
  { skip: !process.env.MICROLITE }, t => {
    const source = `require "./model"
def dispatch(x)
  "💎"; x.ping
  obj = missing
  obj.ping
  values.each { |p| p.ping }
  values.try &.ping
  values[0].ping
  load().ping
end
def working(user : User)
  user.ping
end
class Other; def ping; end; end
class User; def ready; end; end
def inferred(input)
  input.ready
  input.ping
end`;
    const { call, pair, run } = fixture(t, source);
    const result = run([...pair("one", [call(3), call(5), call(6)]),
      ...pair("two", [call(7), call(8), call(9), call(12), call(18)])], process.env.MICROLITE);
    assert.equal(result.status, 0, result.stderr);
    const rows = result.stdout.trim().split("\n").map(line => JSON.parse(line));
    assert.deepEqual(rows[0].receiver.position, { line: 2, character: 8 });
    assert.deepEqual(rows.slice(0, 3).map(r => r.receiver.origin.kind),
      ["method parameter", "assignment", "block parameter"]);
    assert.deepEqual(rows.slice(3, 6).map(r => r.receiver),
      [{ shape: "shorthand" }, { shape: "indexed" }, { shape: "parenthesized" }]);
    assert.equal(rows[6].receiver.hover, "user : User");
    assert.equal(rows[6].status, "correct");
    assert.equal(rows[7].receiver.hover, "input : ~User");
    assert.equal(rows[7].status, "correct");
    const summary = JSON.parse(result.stderr);
    assert.deepEqual(summary.current, { unanswered: 6, correct: 2 });
    assert.deepEqual(summary.remaining.targets, { "ping model.cr:2": 6 });
    assert.deepEqual(rows.slice(0, 3).map(r => r.receiver.hover), ["x : _", "obj : _", "p : _"]);
    assert.equal(summary.remaining.groups["bare / unknown binding"], 3);
  });
