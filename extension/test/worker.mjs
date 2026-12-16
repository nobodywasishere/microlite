import assert from "node:assert/strict";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { Worker } from "node:worker_threads";

test("the packaged worker answers against unsaved Crystal files", { timeout: 10000 }, async t => {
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

  const main = "file:///workspace/main.cr";
  const user = "file:///workspace/user.cr";
  const text = 'class User\n  def name : String\n    "hello"\n  end\nend\n';
  const at = character => ({ textDocument: { uri: main }, position: { line: 2, character } });
  const names = async () => (await query("textDocument/completion", at(5))).map(i => i.label);

  await query("initialize", { capabilities: {}, workspaceFolders: [
    { uri: "file:///workspace", name: "workspace" }
  ] });
  notify("initialized", {});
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
