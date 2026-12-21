import assert from "node:assert/strict";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { Worker } from "node:worker_threads";

async function workspace(t) {
  const worker = new Worker(new URL("../worker.js", import.meta.url));
  t.after(() => worker.terminate());

  const bytes = await readFile(new URL("../microlite.wasm", import.meta.url));
  const url = new URL("../engine.js", import.meta.url).href;
  let id = 0;
  const message = (operation, params) => typeof operation === "string"
    ? { jsonrpc: "2.0", method: operation, params }
    : { ...operation, params };
  const notify = (operation, params) => worker.postMessage(message(operation, params));
  async function query(operation, params) {
    const request = { ...message(operation, params), id: ++id };
    worker.postMessage(id === 1 ? { bytes, url, request } : request);
    const [response] = await once(worker, "message");
    assert.ifError(response.fatal);
    assert.ifError(response.error);
    assert.equal(response.id, id);
    return response.result;
  }

  const init = await query("initialize", { capabilities: {}, workspaceFolders: [
    { uri: "file:///workspace", name: "workspace" }
  ] });
  const manifest = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
  assert.equal(init.serverInfo.version, manifest.version);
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
  notify({ op: "file" }, { uri: user, text });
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
  await query({ op: "barrier" });
  const changed = await names();
  assert.ok(changed.includes("nickname"));
  assert.ok(!changed.includes("name"));
  notify("textDocument/didClose", { textDocument: { uri: user } });
  assert.ok((await names()).includes("name"));
});

test("mapped return types survive unrelated SDK constructors and follow unsaved edits", async t => {
  const { notify, query } = await workspace(t);
  const sdk = new URL("../stdlib/", import.meta.url);
  for (const path of ["array.cr", "slice.cr", "string.cr", "yaml/from_yaml.cr"]) {
    const file = new URL(path, sdk);
    notify({ op: "stdlib" }, { rootUri: sdk.href, uri: file.href, text: await readFile(file, "utf8") });
  }
  const uri = "file:///workspace/app.cr";
  const dependency = "file:///workspace/chunk.cr";
  const library = `struct Chunk
  def initialize(@data : Bytes); end
  def decode
    String.new(@data)
  end
end`;
  notify({ op: "file" }, { uri: dependency, text: library });
  const text = `require "./chunk"
require "yaml/from_yaml"
def read(chunks : Array(Chunk), flag : Bool)
  buffers = flag ? chunks : missing
  direct = chunks.map(&.decode)
  mapped = buffers.map(&.decode)
  mapped
end`;
  notify("textDocument/didOpen", { textDocument: { uri, text, version: 1, languageId: "crystal" } });
  async function check(element) {
    const hover = async line => (await query("textDocument/hover", {
      textDocument: { uri }, position: { line, character: 3 }
    })).contents.value;
    assert.equal(await hover(4), `direct : Array(${element})`);
    assert.equal(await hover(5), `mapped : ~Array(${element})`);
    assert.equal(await hover(6), `mapped : ~Array(${element})`);
  }
  await check("String");
  notify("textDocument/didOpen", { textDocument: {
    uri: dependency, version: 1, languageId: "crystal", text: library.replace("String.new(@data)", "42")
  } });
  await check("Int32");
  notify("textDocument/didChange", { textDocument: { uri: dependency, version: 2 }, contentChanges: [{ text: library }] });
  await check("String");
});

test("the worker keeps hover and predicate completion while editing a case arm", async t => {
  const { query, notify } = await workspace(t);
  const uri = "file:///workspace/example.cr";
  const rows = Array(128).fill('{"key", "value"}').join(", ");
  const text = [
    "enum Kind; Foo; Bar; Baz; end",
    "TABLE = begin",
    `  rows = [${rows}]`,
    "  rows",
    "end",
    "def show(raw); raw; end",
    "name = Kind::Foo",
    "case name",
    "when .foo?",
    "when .",
    "end"
  ].join("\n");
  notify("textDocument/didOpen", { textDocument: { uri, version: 1, languageId: "crystal", text } });
  const at = (line, character) => ({ textDocument: { uri }, position: { line, character } });
  const hover = async (line, col) => (await query("textDocument/hover", at(line, col))).contents.value;
  assert.equal(await hover(1, 0), "TABLE : Array({String, String})");
  assert.equal(await hover(3, 2), "rows : Array({String, String})");
  assert.equal(await hover(5, 15), "raw : _");
  assert.equal(await hover(8, 6), "def foo? : Bool");
  const labels = (await query("textDocument/completion", at(9, 6))).map(item => item.label);
  for (const name of ["foo?", "bar?", "baz?"]) assert.ok(labels.includes(name), name);
  notify("textDocument/didChange", {
    textDocument: { uri, version: 2 },
    contentChanges: [{ text: text.replace(rows, "1, 2").replace("when .\n", "when .bar?\n") }]
  });
  assert.equal(await hover(1, 0), "TABLE : Array(Int32)");
  assert.equal(await hover(9, 6), "def bar? : Bool");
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

test("the SDK forwards a missing call through a generated method after edits", { timeout: 10000 }, async t => {
  const { query, notify } = await workspace(t);
  const sdk = new URL("../stdlib/", import.meta.url);
  const object = new URL("object.cr", sdk);
  notify({ op: "stdlib" }, { rootUri: sdk.href, uri: object.href, text: await readFile(object, "utf8") });
  const uri = "file:///workspace/reader.cr";
  const source = `require "object"
class Row
  def title : String; "title"; end
end
class Reader
  macro method_added(method)
    def load_{{method.name}}(key : Int32) : Row
      {{method.name}}(key)
    end
  end
  def record(key : Int32) : Row; Row.new; end
end
class Proxy
  def initialize(@reader : Reader); end
  forward_missing_to @reader
end
def preview(proxy : Proxy)
  proxy.load_record(1).title
end`;
  const lines = source.split("\n");
  const line = lines.findIndex(l => l.includes("proxy.load_record"));
  const definition = name => query("textDocument/definition", {
    textDocument: { uri }, position: { line, character: lines[line].indexOf(name) + 2 }
  });
  notify("textDocument/didOpen", { textDocument: { uri, version: 1, text: source } });
  const hook = await definition("load_record");
  assert.equal(hook.length, 1);
  assert.equal(lines[hook[0].range.start.line].trim(), "forward_missing_to @reader");
  const target = await definition("title");
  assert.equal(target.length, 1);
  assert.equal(target[0].uri, uri);
  assert.equal(lines[target[0].range.start.line].trim(), 'def title : String; "title"; end');

  notify("textDocument/didChange", {
    textDocument: { uri, version: 2 },
    contentChanges: [{ text: source.replace("def record(", "def page(") }]
  });
  assert.deepEqual(await definition("title"), []);
  notify("textDocument/didChange", {
    textDocument: { uri, version: 3 },
    contentChanges: [{ text: source }]
  });
  assert.deepEqual(await definition("title"), target);
});

test("Crystal's delegate preserves the receiver type through a splat and block", async t => {
  const { query, notify } = await workspace(t);
  const sdk = new URL("../stdlib/", import.meta.url);
  const object = new URL("object.cr", sdk);
  notify({ op: "stdlib" }, { rootUri: sdk.href, uri: object.href, text: await readFile(object, "utf8") });
  const uri = "file:///workspace/books.cr";
  const text = `require "object"
class Book
  def title : String; "title"; end
end
class Reader(T)
  def fetch(id : Int32) : T; raise "missing"; end
  def fetch(id : String) : Bool; false; end
  def fetch(id : Int32, & : T -> R) : R forall R; yield fetch(id); end
end
class Shelf
  def initialize(@reader : Reader(Book)); end
  delegate fetch, to: @reader
end
def preview(shelf : Shelf)
  book = shelf.fetch(1)
  found = shelf.fetch("id")
  text = shelf.fetch(1) { |item| item.title }
  title = shelf.fetch(1, &.title)
  {book, found, text, title}
end`;
  notify("textDocument/didOpen", { textDocument: { uri, version: 1, text } });
  const lines = text.split("\n");
  const line = lines.findIndex(l => l.includes("{book,"));
  for (const [name, type] of [["book", "Book"], ["found", "Bool"], ["text", "String"], ["title", "String"]]) {
    const hover = await query("textDocument/hover", {
      textDocument: { uri }, position: { line, character: lines[line].indexOf(name) + 1 }
    });
    assert.equal(hover?.contents.value, name + " : " + type);
  }
});

test("macro editing follows the bundled SDK through incomplete and unsaved expressions", async t => {
  const { query, notify } = await workspace(t);
  const sdk = new URL("../stdlib/", import.meta.url);
  const file = new URL("compiler/crystal/macros.cr", sdk);
  const text = await readFile(file, "utf8");
  notify({ op: "stdlib" }, { rootUri: sdk.href, uri: file.href, text });
  const uri = "file:///workspace/macros.cr";
  let version = 0;
  async function at(method, source) {
    const [left, right] = source.split("¦");
    const text = "macro name(foo)\n  " + left + right + "\nend\n";
    if (!version) {
      notify("textDocument/didOpen", { textDocument: { uri, version: ++version, text } });
    } else {
      notify("textDocument/didChange", { textDocument: { uri, version: ++version }, contentChanges: [{ text }] });
    }
    return query("textDocument/" + method, {
      textDocument: { uri }, position: { line: 1, character: 2 + left.length }
    });
  }
  const items = await at("completion", "{{ foo.¦ }}");
  const id = items.find(i => i.label === "id");
  assert.equal(id.detail, "Crystal::Macros::ASTNode#id : MacroId");
  assert.match(id.documentation.value, /identifier/);
  assert.ok(items.some(i => i.label === "stringify"));
  assert.ok(!items.some(i => i.label === "camelcase"));
  const hover = await at("hover", "{{ foo.i¦d }}");
  assert.match(hover.contents.value, /def id : MacroId/);
  assert.match(hover.contents.value, /identifier/);
  for (const [code, method] of [
    ["{{ foo.i¦d }}", "id"], ["{{ foo.id.cam¦elcase }}", "camelcase"],
    ["{{ @type.methods.map(&.na¦me) }}", "name"],
    ["{{ @type.methods.map { |m| m.ar¦gs } }}", "args"],
    ["{% if foo.is_a?(Stri¦ngLiteral) %} ok {% end %}", "StringLiteral"],
    ["{{ @type.met¦hods }}", "methods"], ["{{ foo.str¦ingify }}", "stringify"]
  ]) {
    const hits = await at("definition", code);
    assert.equal(hits.length, 1, code);
    assert.equal(hits[0].uri, file.href);
    const { start, end } = hits[0].range;
    assert.equal(text.split("\n")[start.line].slice(start.character, end.character), method);
  }
  const seen = await at("completion", "{% for method in @type.methods %}{{ method.¦ }}{% end %}");
  assert.ok(seen.some(i => i.label === "args"));

  for (const [source, label] of [
    ["{{ @¦ }}", "@type"],
    ["{{ @type.methods.map { |m| m.¦ } }}", "args"],
    ["{{ @type.methods.map { |m| m.¦", "args"],
    ["{{ @type.instance_vars.map(&.¦) }}", "type"],
    ["{{ @type.methods.map(&.name).first.¦ }}", "camelcase"],
    ["{{ @type.methods.select(&.name).first.args.last.¦ }}", "restriction"],
    ["{{ @caller.first.¦ }}", "args"],
    ["{% if foo.is_a?(Str¦ingLiteral) %} ok {% end %}", "StringLiteral"]
  ]) {
    const items = await at("completion", source);
    assert.ok(items.some(i => i.label === label), source);
  }
  const yielded = await at("hover", "{{ @type.methods.map { |m| m¦.args } }}");
  assert.equal(yielded.contents.value, "m : Def");
  const signature = await at("signatureHelp", "{{ foo.id.camelcase(¦) }}");
  assert.match(signature.signatures[0].label, /camelcase\(\*, lower : BoolLiteral = false\) : MacroId/);
  const assign = await at("hover", "{% a = @type.methods.first %} {{ a¦ }}");
  assert.equal(assign.contents.value, "a : Def | NilLiteral");
  const changed = await at("completion", "{{ foo.id.¦ }}");
  assert.ok(changed.some(i => i.label === "camelcase"));
});

test("the worker traces generated ECR into edited templates without a compiler", async t => {
  const { query, notify } = await workspace(t);
  const uri = "file:///workspace/views/show.ecr";
  const main = "file:///workspace/main.cr";
  const generated = "file:///workspace/cache/output.cr";
  const caller = `class Entry
  def title : String; end
end
macro embed(path)
  current = item
  {{read_file(path).id}}
end
def show(item : Entry)
  embed("cache/output.cr")
end`;
  notify({ op: "file" }, { uri: main, text: caller });
  notify({ op: "file" }, { uri: generated, text:
    '#<loc:push>(#<loc:"views/show.ecr",1,4> old.name )#<loc:pop>.to_s io' });
  notify("textDocument/didOpen", { textDocument: {
    uri, version: 1, languageId: "html.ecr", text: "<%= old.name %>"
  } });
  const at = character => ({ textDocument: { uri }, position: { line: 1, character } });
  const change = (version, text) => notify("textDocument/didChange", {
    textDocument: { uri, version }, contentChanges: [{ text }]
  });
  change(2, "\n💡<%= current.title %>");
  assert.equal((await query("textDocument/hover", at(8))).contents.value, "current : ~Entry");
  const [declaration] = await query("textDocument/definition", at(16));
  assert.equal(declaration.uri, main);
  assert.deepEqual(declaration.range.start, { line: 1, character: 6 });
  change(3, "\n💡<%= current. %>");
  const items = await query("textDocument/completion", at(14));
  assert.ok(items.some(i => i.label === "title"));
  notify({ op: "file" }, { uri: generated, text: null });
  assert.deepEqual(await query("textDocument/definition", at(8)), []);
});

test("run results update the WASM index and expire across saves", async t => {
  const {query, notify} = await workspace(t);
  const uri = "file:///workspace/main.cr";
  const tool = "file:///workspace/gen.cr";
  const target = line => query("textDocument/definition", {textDocument: {uri}, position: {line, character: 6}});
  notify({ op: "file" }, {uri: tool, text: "puts ARGV.first"});
  notify("textDocument/didOpen", {textDocument: {uri, version: 1,
    text: 'class Box\n  {{ run("./gen", "a b", "") }}\nend\nBox.count\nBox.size'}});
  assert.deepEqual(await target(3), []);
  const [job] = await query({ op: "macroRequests" }, {});
  assert.deepEqual(job.argv, ["a b", ""]);
  assert.equal(job.uri, tool);
  notify({ op: "macroInput" }, {ticket: job.ticket, state: "file", text: "def self.count; 42; end\n"});
  assert.equal((await target(3))[0].uri, uri);
  assert.deepEqual(await query({ op: "macroRequests" }, {}), []);
  notify({ op: "invalidateRuns" }, {rootUri: "file:///workspace"});
  notify({ op: "macroInput" }, {ticket: job.ticket, state: "file", text: "def self.count; 42; end\n"});
  assert.deepEqual(await target(3), []);
  const [retry] = await query({ op: "macroRequests" }, {});
  assert.notEqual(retry.ticket, job.ticket);
  notify({ op: "macroInput" }, {ticket: retry.ticket, state: "file", text: "def self.size; 42; end\n"});
  assert.equal((await target(4))[0].uri, uri);
  assert.deepEqual(await target(3), []);
});

test("the WASM worker expands SDK ECR from live buffers without launching a generator", async t => {
  const {query, notify} = await workspace(t);
  const uri = "file:///workspace/main.cr", view = "file:///workspace/view.ecr";
  const target = line => query("textDocument/definition", {textDocument: {uri}, position: {line, character: 6}});
  notify({ op: "stdlib" }, {rootUri: "file:///sdk", uri: "file:///sdk/ecr/process.cr", text: "# SDK"});
  notify("textDocument/didOpen", {textDocument: {uri, version: 1,
    text: 'class Box\n  {{ run("ecr/process", "view.ecr", "io") }}\nend\nBox.count\nBox.size'}});
  notify("textDocument/didOpen", {textDocument: {uri: view, version: 1, text: "<% def self.count; end %>"}});
  assert.equal((await target(3))[0].uri, uri);
  notify("textDocument/didChange", {textDocument: {uri: view, version: 2},
    contentChanges: [{text: "<% def self.size; end %>"}]});
  assert.deepEqual(await target(3), []);
  assert.equal((await target(4))[0].uri, uri);
  assert.deepEqual(await query({ op: "macroRequests" }, {}), []);
});

test("interactive reads pass queued searches and reports without crossing changes or barriers", async () => {
  const worker = await readFile(new URL("../worker.js", import.meta.url), "utf8");
  const messages = [];
  const port = { postMessage: response => messages.push(response) };
  new Function("self", worker)(port);
  const send = data => port.onmessage({ data });
  // Record the actual dispatch order, including notifications. A cancelled
  // request must never enter the interpreter on a non-isolated web host.
  const engine = `export function createEngine() {
    let version = 0;
    return msg => {
      if (msg.id == null) { version++; return; }
      return { id: msg.id, result: version };
    };
  }`;
  await send({ bytes: [], url: "data:text/javascript," + encodeURIComponent(engine),
    request: { id: 0, method: "initialize" } });
  send({ id: 1, method: "textDocument/diagnostic" });
  send({ id: 2, method: "textDocument/references" });
  send({ id: 3, method: "textDocument/completion" });
  send({ id: 4, method: "textDocument/hover" });
  send({ method: "textDocument/didChange" });
  send({ id: 5, method: "textDocument/inlayHint" });
  send({ id: 6, method: "workspace/symbol" });
  send({ method: "$/cancelRequest", params: { id: 6 } });
  send({ id: 7, op: "barrier" });
  await send({ id: 8, method: "textDocument/signatureHelp" });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(messages.filter(m => !m.error).map(m => [m.id, m.result]), [
    [0, 0], [3, 0], [4, 0], [2, 0], [1, 0], [5, 1], [7, null], [8, 1]
  ]);
  assert.deepEqual(messages.filter(m => m.error).map(m => [m.id, m.error.code]), [[6, -32800]]);

  const cases = JSON.parse(await readFile(new URL("../../tests/read-order.json", import.meta.url)));
  for (const { queue, order } of cases) {
    messages.length = 0;
    queue.forEach((method, id) => send({ id, method }));
    await send({ id: "flush", op: "barrier" });
    assert.deepEqual(messages.map(m => m.id), [...order, "flush"]);
  }
});

test("WASM observes cancellation during a reference search and retries the same query cleanly", async t => {
  const { createEngine } = await import("../engine.js");
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const doc = { uri: "file:///main.cr" };
  const text = "value = 1\n" + "value\n".repeat(128);
  run({ method: "textDocument/didOpen", params: { textDocument: { ...doc, text, version: 1 } } });
  const query = { id: "refs", method: "textDocument/references", params: {
    textDocument: doc, position: { line: 0, character: 2 }, context: { includeDeclaration: true }
  } };
  const flag = new Int32Array(new SharedArrayBuffer(4));
  // Trigger the flag at a known checkpoint, independent of machine speed.
  const load = Atomics.load;
  let reads = 0;
  t.mock.method(Atomics, "load", (view, index) => {
    if (view === flag && ++reads === 12) Atomics.store(flag, 0, 1);
    return load(view, index);
  });
  assert.equal(run(query, flag).error.code, -32800);
  assert.ok(reads < 32, "stopped partway through the scan");
  assert.equal(run(query).result.length, 129);
  // Array.map passes the numeric index as the callback's second argument.
  assert.deepEqual([query, query].map(run).map(reply => reply.result.length), [129, 129]);
});

test("SDK snapshots follow source contents across roots and leave project files out", async t => {
  async function scan(cache, rootUri, method) {
    const { query, notify } = await workspace(t);
    await query({ op: "loadSdkCache" }, cache);
    const uri = rootUri + "/prelude.cr";
    notify({ op: "stdlib" }, { rootUri, uri, text: "class Item\n  def " + method + "; end\nend" });
    const main = "file:///workspace/main.cr";
    notify({ op: "file" }, { uri: main, text: "class ProjectOnly; end" });
    const bytes = await query({ op: "finishSdkCache" });
    notify("textDocument/didOpen", { textDocument: {
      uri: main, version: 1, text: "# See `Item#" + method + "`"
    } });
    const [hit] = await query("textDocument/definition", {
      textDocument: { uri: main }, position: { line: 0, character: 13 }
    });
    assert.equal(hit.uri, uri);
    assert.equal(hit.range.start.line, 1);
    return bytes;
  }
  const initial = await scan(new Uint8Array(), "file:///sdk", "first");
  assert.ok(initial.length);
  assert.ok(!new TextDecoder().decode(initial).includes("ProjectOnly"));
  assert.equal(await scan(initial, "file:///other", "first"), null);
  const changed = await scan(initial, "file:///sdk", "second");
  assert.ok(changed.length);
  assert.equal(await scan(changed, "file:///sdk", "second"), null);
});

test("private host operations cannot be invoked through JSON-RPC", async t => {
  const { query } = await workspace(t);
  const file = { uri: "file:///workspace/private.cr", text: "class PrivateInput; end" };
  for (const op of ["file", "loadSdkCache", "barrier"]) {
    await assert.rejects(query({ jsonrpc: "2.0", method: "microlite/" + op, op }, file), /Unknown method/);
  }
  assert.deepEqual(await query("workspace/symbol", { query: "PrivateInput" }), []);
  await query({ op: "file" }, file);
  assert.equal((await query("workspace/symbol", { query: "PrivateInput" }))[0].name, "PrivateInput");
});

test("automatic roots isolate production from the workspace spec suite", async t => {
  const { query, notify } = await workspace(t);
  const root = "file:///workspace/";
  const file = (name, text) => notify({ op: "file" }, { uri: root + name, text });
  const open = name => notify("textDocument/didOpen", { textDocument: {
    uri: root + name, version: 1, languageId: "crystal", text: "Model.new"
  } });
  const definition = name => query("textDocument/definition", {
    textDocument: { uri: root + name }, position: { line: 0, character: 2 }
  });
  file("run.cr", 'require "./leaf"\nrequire "./production"');
  file("production.cr", "class Model; end");
  file("spec/support_spec.cr", 'require "./mock"');
  file("spec/mock.cr", "class Model; end");
  open("leaf.cr");
  open("spec/view_spec.cr");
  assert.equal((await definition("leaf.cr"))[0].uri, root + "production.cr");
  assert.equal((await definition("spec/view_spec.cr"))[0].uri, root + "spec/mock.cr");
  assert.equal((await definition("leaf.cr"))[0].uri, root + "production.cr");
});
