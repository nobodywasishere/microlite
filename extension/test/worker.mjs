import assert from "node:assert/strict";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { Worker } from "node:worker_threads";

async function workspace(t) {
  const worker = new Worker(new URL("../worker.js", import.meta.url));
  t.after(() => worker.terminate());

  const bytes = await readFile(new URL("../uvite.wasm", import.meta.url));
  const url = new URL("../engine.js", import.meta.url).href;
  let id = 0;
  const notify = (method, params) => worker.postMessage({ jsonrpc: "2.0", method, params });
  async function query(method, params) {
    const request = { jsonrpc: "2.0", id: ++id, method, params };
    worker.postMessage(id === 1 ? { bytes, url, request } : request);
    const [response] = await once(worker, "message");
    assert.ifError(response.fatal);
    assert.ifError(response.error);
    assert.equal(response.id, id);
    return response.result;
  }

  await query("initialize", { capabilities: {}, workspaceFolders: [
    { uri: "file:///workspace", name: "workspace" }
  ] });
  notify("initialized", {});
  return { query, notify };
}

test("the packaged worker answers against unsaved Crystal files", { timeout: 10000 }, async t => {
  const { query, notify } = await workspace(t);
  const main = "file:///workspace/main.cr";
  const user = "file:///workspace/user.cr";
  const text = 'class User\n  def name : String\n    "hello"\n  end\nend\n';
  const at = character => ({ textDocument: { uri: main }, position: { line: 2, character } });
  const names = async () => (await query("textDocument/completion", at(5))).map(i => i.label);
  notify("uvite/file", { uri: user, text });
  notify("textDocument/didOpen", { textDocument: {
    uri: main, version: 1, languageId: "crystal",
    text: 'require "./user"\nuser = User.new\nuser.name\n'
  } });
  const result = await query("textDocument/definition", at(6));
  assert.equal(result[0].uri, user);
  assert.equal(result[0].range.start.line, 1);
  assert.ok((await names()).includes("name"));

  notify("textDocument/didOpen", { textDocument: { uri: user, version: 1, languageId: "crystal", text } });
  notify("textDocument/didChange", {
    textDocument: { uri: user, version: 2 },
    contentChanges: [{ text: text.replace("name", "nickname") }]
  });
  await query("uvite/barrier");
  const changed = await names();
  assert.ok(changed.includes("nickname"));
  assert.ok(!changed.includes("name"));
  notify("textDocument/didClose", { textDocument: { uri: user } });
  assert.ok((await names()).includes("name"));
});

test("the worker updates generated definitions across unsaved files", { timeout: 10000 }, async t => {
  const { query, notify } = await workspace(t);
  const scores = "file:///workspace/scores.cr";
  const report = "file:///workspace/report.cr";
  const source = `macro expose(*names)
  {% for name in names %}
    def self.{{ name.id }}_score : Int32
      1
    end
  {% end %}
end
class Scores
  expose :first, :second
end`;
  const caller = `require "./scores"
def report
  Scores.first_score
  Scores.second_score
  Scores.next_score
end`;
  for (const [uri, text] of [[scores, source], [report, caller]]) {
    notify("textDocument/didOpen", { textDocument: { uri, text, version: 1, languageId: "crystal" } });
  }
  const definition = line => query("textDocument/definition", {
    textDocument: { uri: report }, position: { line, character: 10 }
  });
  const targets = async line => (await definition(line)).map(hit => [hit.uri, hit.range.start.line]);
  const invocation = [[scores, 8]];
  assert.deepEqual(await targets(2), invocation);
  assert.deepEqual(await targets(3), invocation);
  assert.deepEqual(await targets(4), []);

  notify("textDocument/didChange", {
    textDocument: { uri: scores, version: 2 },
    contentChanges: [{ text: source.replace(":first", ":next") }]
  });
  assert.deepEqual(await targets(2), []);
  assert.deepEqual(await targets(3), invocation);
  assert.deepEqual(await targets(4), invocation);
});
