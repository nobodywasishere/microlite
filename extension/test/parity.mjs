import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { createEngine } from "../engine.js";

function native(messages) {
  const input = messages.map(message => {
    const body = JSON.stringify(message);
    return `Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`;
  }).join("");
  const { status, error, stderr, stdout } = spawnSync(process.env.UVITE, ["--stdio"], { input, timeout: 10000 });
  assert.ifError(error);
  assert.equal(status, 0, stderr.toString());
  const replies = [];
  for (let rest = stdout; rest.length;) {
    const split = rest.indexOf("\r\n\r\n");
    assert.ok(split > 0, "invalid LSP header");
    const length = Number(/Content-Length: (\d+)/i.exec(rest.toString("ascii", 0, split))[1]);
    replies.push(JSON.parse(rest.subarray(split + 4, split + 4 + length)));
    rest = rest.subarray(split + 4 + length);
  }
  return replies;
}

test("native and WASM agree through unsaved edits and undo", { skip: !process.env.UVITE }, async () => {
  const bytes = await readFile(new URL("../uvite.wasm", import.meta.url));
  const run = await createEngine(bytes);
  const main = "file:///workspace/main.cr", user = "file:///workspace/user.cr";
  const caller = 'require "./user"\ndef unused(person : User)\n  person.name\nend\n';
  const source = 'class User\n  def name : String\n    "世界"\n  end\nend\n';
  const messages = [];
  const send = (method, params, id) => messages.push({ jsonrpc: "2.0", method, params, id });
  const open = (uri, text) => send("textDocument/didOpen", {
    textDocument: { uri, text, version: 1, languageId: "crystal" }
  });
  const change = (uri, text, version) => send("textDocument/didChange", {
    textDocument: { uri, version }, contentChanges: [{ text }]
  });
  const query = (id, method, character = 10) => send("textDocument/" + method, {
    textDocument: { uri: main }, position: { line: 2, character }
  }, id);

  send("initialize", { capabilities: {} }, 0);
  send("initialized", {});
  open(main, caller);
  open(user, source);
  query(1, "definition");
  query(2, "hover");
  const edited = source.replace("name", "nickname");
  const broken = caller + "def broken(\n";
  change(user, edited, 2);
  query(3, "definition");
  query(4, "completion", 9);
  change(main, broken, 2);
  query(5, "completion", 9);
  change(main, caller, 3);
  change(user, source, 3);
  query(6, "definition");
  query(7, "hover");
  send("shutdown", null, 8);
  send("exit");

  const replies = messages.map(run).filter(Boolean);
  assert.deepEqual(native(messages), replies);
  const results = replies.map((reply, i) => {
    assert.equal(reply.id, i);
    assert.ifError(reply.error);
    return reply.result;
  });
  assert.equal(results[1][0].uri, user);
  assert.match(results[2].contents.value, /name.*String/);
  assert.deepEqual(results[3], []);
  assert.deepEqual(results[4].map(item => item.label), ["nickname"]);
  assert.deepEqual(results[5], results[4]);
  assert.deepEqual(results.slice(6, 8), results.slice(1, 3));

  // A fresh parse of the incomplete source should agree with the edit sequence.
  messages.length = 0;
  send("initialize", { capabilities: {} }, 0);
  send("initialized", {});
  open(main, broken);
  open(user, edited);
  query(5, "completion", 9);
  const fresh = await createEngine(bytes);
  assert.deepEqual(messages.map(fresh).at(-1), replies[5]);
});
