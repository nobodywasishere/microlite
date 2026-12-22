import { once } from "node:events";
import { Worker } from "node:worker_threads";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { createEngine } from "../engine.js";

// Supply identical library inputs, independent of Crystal on the test machine.
const isolated = { capabilities: { textDocument: { documentSymbol: { hierarchicalDocumentSymbolSupport: true } } },
  initializationOptions: { stdlibPath: false } };

async function native(messages) {
  const frames = messages.map(message => {
    const body = JSON.stringify(message);
    return `Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`;
  });
  const child = spawn(process.env.MICROLITE, ["--stdio"], { timeout: 15000 });
  const chunks = [];
  let stderr = "";
  child.stdout.on("data", data => chunks.push(data));
  child.stderr.on("data", data => {
    stderr += data;
    if (!child.stdin.writableEnded && stderr.includes("complete=true")) {
      child.stdin.end(frames.slice(2).join(""));
    }
  });
  // The native server reads the SDK itself. Wait for the complete scan
  // before replaying queries that depend on non-priority sources.
  if (messages[0].params.initializationOptions?.stdlibPath) {
    child.stdin.write(frames.slice(0, 2).join(""));
  } else {
    child.stdin.end(frames.join(""));
  }
  const [status] = await once(child, "close");
  assert.equal(status, 0, stderr);
  const stdout = Buffer.concat(chunks);
  const replies = [];
  for (let rest = stdout; rest.length;) {
    const split = rest.indexOf("\r\n\r\n");
    assert.ok(split > 0, "invalid LSP header");
    const length = Number(/Content-Length: (\d+)/i.exec(rest.toString("ascii", 0, split))[1]);
    replies.push(JSON.parse(rest.subarray(split + 4, split + 4 + length)));
    rest = rest.subarray(split + 4 + length);
  }
  // Native stdio reports work-done tokens. VS Code tracks the time a
  // request spends in the WASM worker in the extension host instead.
  const capabilities = replies[0].result.capabilities;
  assert.deepEqual(capabilities.referencesProvider, { workDoneProgress: true });
  capabilities.referencesProvider = true;
  // Interactive reads can overtake pending searches. Match JSON-RPC
  // responses by request order without dropping duplicates or extra frames.
  const order = new Map(messages.map(({ id }, index) => [id, index]));
  return replies.sort((a, b) => order.get(a.id) - order.get(b.id));
}

test("native and WASM agree through unsaved edits and undo", { skip: !process.env.MICROLITE }, async () => {
  const bytes = await readFile(new URL("../microlite.wasm", import.meta.url));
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

  send("initialize", isolated, 0);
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
  const textDocument = { uri: main };
  send("workspace/symbol", { query: "User#name" }, 8);
  query(9, "typeDefinition", 4);
  query(10, "documentHighlight", 4);
  send("textDocument/foldingRange", { textDocument }, 11);
  send("textDocument/selectionRange", { textDocument, positions: [{ line: 2, character: 4 }] }, 12);
  send("textDocument/documentLink", { textDocument }, 13);
  change(main, "class Test\n  def foo\n  \nend", 4);
  send("textDocument/onTypeFormatting", { ch: "\n",
    textDocument, position: { line: 2, character: 2 }, options: { tabSize: 2, insertSpaces: true }
  }, 14);
  send("shutdown", null, 15);
  send("exit");

  const replies = messages.map(run).filter(Boolean);
  assert.deepEqual(await native(messages), replies);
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
  assert.equal(results[8][0].location.uri, user);
  assert.equal(results[9][0].uri, user);
  assert.deepEqual(results[10].map(h => h.kind), [3, 2]);
  assert.deepEqual(results[11], [{ startLine: 1, endLine: 3 }]);
  assert.equal(results[12][0].range.start.character, 2);
  assert.equal(results[13][0].target, user);
  assert.equal(results[14][0].newText, "    \n  end");

  // A fresh parse of the incomplete source should agree with the edit sequence.
  messages.length = 0;
  send("initialize", isolated, 0);
  send("initialized", {});
  open(main, broken);
  open(user, edited);
  query(5, "completion", 9);
  const fresh = await createEngine(bytes);
  assert.deepEqual(messages.map(fresh).at(-1), replies[5]);
});

test("type and argument hints agree on UTF-16 positions and unsaved changes across WASM and native", async () => {
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const textDocument = { uri: "file:///workspace/hints.cr" };
  const lines = [
    "def stamp(code : Int32) : Int32", "  typed : Int32 = code", "  typed", "end",
    "def render(q : String)", '  "🔍"; label = "ready"', "  stamp(7)", "  label", "end",
    "def active?", "  true", "end",
    "def unresolved(term)", "  copy = term", "  copy", "end",
    "def choose(flag : Bool)", '  picked = flag ? 1 : "x"', "  picked", "end", ""
  ];
  const text = lines.join("\r\n");
  const range = { start: { line: 0, character: 0 }, end: { line: lines.length - 1, character: 0 } };
  const query = id => ({ jsonrpc: "2.0", id, method: "textDocument/inlayHint", params: { textDocument, range } });
  const messages = [
    { jsonrpc: "2.0", id: 0, method: "initialize", params: isolated },
    { jsonrpc: "2.0", method: "initialized", params: {} },
    { jsonrpc: "2.0", method: "textDocument/didOpen", params: {
      textDocument: { ...textDocument, version: 1, languageId: "crystal", text }
    } },
    query(1),
    { jsonrpc: "2.0", method: "textDocument/didChange", params: {
      textDocument: { ...textDocument, version: 2 }, contentChanges: [{ text: text.replace('"ready"', "42") }]
    } },
    query(2),
    { jsonrpc: "2.0", id: 3, method: "shutdown", params: null },
    { jsonrpc: "2.0", method: "exit" }
  ];
  const replies = messages.map(run).filter(Boolean);
  if (process.env.MICROLITE) assert.deepEqual(await native(messages), replies);
  const type = (line, character, name) => ({
    position: { line, character }, kind: 1, label: ": " + name, paddingLeft: true
  });
  for (const [id, inferred] of [[1, "String"], [2, "Int32"]]) {
    assert.ifError(replies[id].error);
    assert.deepEqual(replies[id].result, [
      type(4, lines[4].length, inferred),
      type(5, lines[5].indexOf(" ="), inferred),
      { position: { line: 6, character: lines[6].indexOf("7") }, kind: 2, label: "code:", paddingRight: true },
      type(9, lines[9].length, "Bool"),
      type(12, lines[12].indexOf(")"), "_"),
      type(12, lines[12].length, "_"),
      type(13, lines[13].indexOf(" ="), "_"),
      type(16, lines[16].length, "Int32 | String"),
      type(17, lines[17].indexOf(" ="), "Int32 | String")
    ]);
  }
});

test("navigation and editing agree across native stdio and the WASM worker as the cursor moves", {
  skip: !process.env.MICROLITE, timeout: 15000,
}, async t => {
  const worker = new Worker(new URL("../worker.js", import.meta.url));
  t.after(() => worker.terminate());
  const bytes = await readFile(new URL("../microlite.wasm", import.meta.url));
  const url = new URL("../engine.js", import.meta.url).href;
  const messages = [], replies = [];
  const main = "file:///workspace/caller.cr";
  const model = "file:///workspace/records%20%F0%9F%92%8E.cr";
  let id = 0;
  async function send(method, params, query = false) {
    const message = { jsonrpc: "2.0", method, params };
    if (query) message.id = ++id;
    messages.push(message);
    worker.postMessage(method === "initialize" ? { bytes, url, request: message } : message);
    if (!query) return;
    const [reply] = await once(worker, "message");
    assert.ifError(reply.fatal);
    assert.ifError(reply.error);
    assert.equal(reply.id, id);
    replies.push(reply);
    return reply.result;
  }
  const open = (uri, text) => send("textDocument/didOpen", {
    textDocument: { uri, text, version: 1, languageId: "crystal" }
  });
  const at = (method, line, character) => send("textDocument/" + method, {
    textDocument: { uri: main }, position: { line, character }
  }, true);

  const init = await send("initialize", isolated, true);
  assert.equal(init.capabilities.semanticTokensProvider, undefined);
  for (const provider of ["definition", "hover", "completion", "documentSymbol", "signatureHelp", "inlayHint",
    "workspaceSymbol", "documentHighlight", "selectionRange", "foldingRange", "typeDefinition", "documentLink",
    "implementation"]) {
    assert.ok(init.capabilities[provider + "Provider"]);
  }
  await send("initialized", {});
  await open(model, "module Data\n  class User\n    def ready? : Bool\n      true\n    end\n  end\nend\n");
  await open(main, "");
  let version = 1;
  for (const expr of [
    "user.ready?", "user.", "user.re", "puts user.ready?", "puts user.",
    "Data::User.new.ready?", "(user).ready?", 'puts "💎 #{user.ready?}"',
    'puts "💎 #{user.}"', "if true; copy = user; copy.ready?; end",
    "items.map { |x| user.ready? }", "user.ready?",
  ]) {
    const text = ['require "./records 💎"', "def draft(user : Data::User)", "  " + expr,
      "end", "def after", "end", ""].join(version % 2 ? "\r\n" : "\n");
    await send("textDocument/didChange", {
      textDocument: { uri: main, version: ++version }, contentChanges: [{ text }]
    });
    const names = await at("documentSymbol", 0, 0);
    assert.deepEqual(names.map(s => s.name), ["draft", "after"], expr);
    const start = 2 + expr.lastIndexOf(".") + 1;
    const end = start + (expr.includes("ready?") ? 6 : expr.endsWith(".re") ? 2 : 0);
    const items = await at("completion", 2, Math.min(start + 2, end));
    assert.deepEqual(items.map(i => i.label), ["ready?"], expr);
    assert.deepEqual(items[0].textEdit, { newText: "ready?", range: {
      start: { line: 2, character: start }, end: { line: 2, character: end }
    } }, expr);
    if (expr.includes("ready?")) {
      const def = await at("definition", 2, start + 1);
      assert.equal(def.length, 1, expr);
      assert.equal(def[0].uri, model);
      assert.deepEqual(def[0].range.start, { line: 2, character: 8 });
      const hover = await at("hover", 2, start + 1);
      assert.equal(hover.contents.value, "def ready? : Bool");
      assert.deepEqual(hover.range, items[0].textEdit.range);
    }
  }
  // An unsaved edit introduces a documented method with a named argument.
  await send("textDocument/didChange", {
    textDocument: { uri: model, version: 2 }, contentChanges: [{
      text: "module Data\n  class User\n    # Find a record.\n    def find(id : Int32, *, key : String)\n    end\n  end\nend\n"
    }]
  });
  const call = '  user.find(42, key: "🔍")';
  await send("textDocument/didChange", {
    textDocument: { uri: main, version: ++version }, contentChanges: [{
      text: ['require "./records 💎"', "def draft(user : Data::User)", call, "end", ""].join("\n")
    }]
  });
  const help = await at("signatureHelp", 2, call.indexOf("🔍"));
  assert.equal(help.activeParameter, 1);
  assert.equal(help.signatures[help.activeSignature].documentation.value, "Find a record.");
  const hints = await send("textDocument/inlayHint", {
    textDocument: { uri: main },
    range: { start: { line: 2, character: 0 }, end: { line: 2, character: call.length } }
  }, true);
  assert.deepEqual(hints.map(h => [h.label, h.position.character]), [["id:", call.indexOf("42")]]);

  // The abstract contract constrains a typed call. An open parameter can
  // also accept unrelated implementers, independent of incoming calls.
  await send("textDocument/didChange", {
    textDocument: { uri: model, version: 3 }, contentChanges: [{ text: [
      "abstract class Report", "  abstract def render", "end",
      "class Header < Report", "  def render; end", "end",
      "class Row", "  def render; end", "end",
      "class Column", "  def render(id); end", "end"
    ].join("\n") }]
  });
  const implementations = async line => {
    const hits = await at("implementation", line, 10);
    for (const hit of hits) assert.equal(hit.uri, model);
    return hits.map(hit => hit.range.start.line).sort((a, b) => a - b);
  };
  for (const invocation of ["", "draft(Header.new)", "draft(Row.new)", ""]) {
    const text = ['require "./records 💎"', "def show(item : Report)", "  item.render", "end",
      "def draft(item)", "  item.render", "end", invocation].join("\n");
    await send("textDocument/didChange", {
      textDocument: { uri: main, version: ++version }, contentChanges: [{ text }]
    });
    assert.deepEqual(await implementations(2), [4], invocation);
    assert.deepEqual(await implementations(5), [4, 7], invocation);
  }
  await send("shutdown", null, true);
  await send("exit");
  assert.deepEqual(await native(messages), replies);
});

async function session() {
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const messages = [], replies = [];
  function send(method, params, query = false) {
    const message = { jsonrpc: "2.0", method, params };
    if (query) message.id = replies.length;
    messages.push(message);
    const reply = run(message);
    if (!query) return;
    assert.ifError(reply.error);
    replies.push(reply);
    return reply.result;
  }
  return { send, messages, replies, run };
}

test("bundled standard library imports and navigation agree across WASM and native", async () => {
  const { send, messages, replies, run } = await session();
  const library = new URL("../stdlib/", import.meta.url);
  const rootUri = library.href.slice(0, -1);
  // Only the inputs sent over the protocol should participate in these programs.
  const root = "memfs:///cases";
  const entrypoints = [
    { path: "src/main.cr", name: "default" },
    { path: "src/main.cr", name: "feature", flags: ["feature"] }
  ];
  send("initialize", {
    ...isolated, initializationOptions: { stdlibPath: fileURLToPath(library) },
    workspaceFolders: [{ uri: "memfs:///reports" }, { uri: root, microlite: { entrypoints } }],
    microliteHost: { platform: "darwin", arch: "arm64" }
  }, true);
  send("initialized", {});
  const index = await readFile(new URL("index.txt", library), "utf8");
  const files = new Map();
  for (const name of index.split(/\r?\n/).filter(Boolean)) {
    const url = new URL(name, library);
    const source = { uri: url.href, text: await readFile(url, "utf8") };
    files.set(name, source);
    run({ op: "stdlib", params: { ...source, rootUri } });
  }
  const file = name => files.get(name + ".cr");
  const textDocument = { uri: "file:///workspace/client.cr" };
  const open = source => send("textDocument/didOpen", { textDocument: { ...source, version: 1 } });
  const at = (method, line, character) => send("textDocument/" + method, {
    textDocument, position: { line, character }
  }, true);
  open({ ...textDocument, text: [
    "def search(q : String, queue : Deque(Int32))", "  lucky = false", "  lucky.a",
    "  q.starts_with?('x')", "  queue.rotate!", '  JSON.parse("{}")', "end", ""
  ].join("\n") });
  assert.deepEqual(at("completion", 2, 9).map(i => i.label), ["as", "as?"]);
  assert.ok(at("completion", 3, 7).find(i => i.label === "starts_with?").documentation.value);
  assert.deepEqual(at("definition", 3, 7).map(d => d.uri), [file("string").uri]);
  assert.match(at("hover", 3, 7).contents.value, /char : Char/);
  const help = at("signatureHelp", 3, 18);
  assert.match(help.signatures[help.activeSignature].label, /char : Char/);
  const hints = send("textDocument/inlayHint", { textDocument, range: {
    start: { line: 3, character: 0 }, end: { line: 4, character: 0 }
  } }, true);
  assert.deepEqual(hints.map(h => h.label), ["char:"]);
  // Deque is pulled in by the prelude. Indexed optional libraries still need a require.
  assert.deepEqual(at("definition", 4, 10).map(d => d.uri), [file("deque").uri]);
  assert.deepEqual(at("definition", 5, 9), []);

  // These closed SDK methods exceed the first return walk. Warm reads
  // must reuse symbolic exits, including the unknown offset path of index.
  const large = { uri: "file:///workspace/large.cr" };
  open({ ...large, text: [
    "def examine(text : String, pattern : Regex, parser : Time::Format::Parser)",
    '  position = text.index("abc")',
    "  zone = parser.time_zone_offset",
    "  piece = text.split(pattern) { |part| part }",
    "end"
  ].join("\n") });
  for (const [line, expected] of [[1, "position : ~Int32?"], [2, "zone : Time::Location"], [3, "piece : String?"]]) {
    const params = { textDocument: large, position: { line, character: 3 }, compactUnknowns: true };
    assert.equal(send("textDocument/hover", params, true).contents.value, expected);
    assert.equal(send("textDocument/hover", params, true).contents.value, expected);
  }
  send("textDocument/didClose", { textDocument: large });

  // Outside both workspace folders, with only the SDK and unsaved text.
  const script = { uri: "file:///workspace/test.cr" };
  open({ ...script, text: "foo = 1\nfoo.meow" });
  const missingInScript = () => send("textDocument/diagnostic", { textDocument: script }, true)
    .items.map(item => item.message);
  assert.deepEqual(missingInScript(), ["Undefined method 'meow' for Int32"]);
  send("textDocument/didChange", { textDocument: { ...script, version: 2 },
    contentChanges: [{ text: "foo : Int32 = 1\nfoo.meow" }] });
  assert.deepEqual(missingInScript(), ["Undefined method 'meow' for Int32"]);
  send("textDocument/didClose", { textDocument: script });

  const mixed = { uri: "file:///workspace/mixed.cr" };
  open({ ...mixed, text: [
    "def report(flag : Bool) : Nil", '  values = [1, "ok"]',
    "  short = values.map(&.to_s)", "  long = values.map { |v| v.to_s }",
    "  partial = flag ? 1 : unknown", "  text = partial.to_s",
    "  item = values[0]", "  size = item.is_a?(String) ? item.size : item", "end", ""
  ].join("\n") });
  const joined = send("textDocument/inlayHint", { textDocument: mixed, range: {
    start: { line: 0, character: 0 }, end: { line: 9, character: 0 }
  } }, true);
  assert.deepEqual(joined.filter(h => h.kind === 1).map(h => h.label), [
    ": Array(Int32 | String)", ": Array(String)", ": Array(String)", ": Int32 | String",
    ": ~Int32", ": ~String", ": Int32 | String", ": Int32"
  ]);

  const c = { uri: "file:///workspace/binding.cr", text: 'require "c/string"\n' };
  open(c);
  const binding = send("textDocument/definition", {
    textDocument: { uri: c.uri }, position: { line: 0, character: 12 }
  }, true);
  assert.deepEqual(binding.map(d => d.uri), [file("lib_c/aarch64-darwin/c/string").uri]);

  const clock = { uri: "file:///workspace/clock.cr",
    text: 'require "crystal/system/time"\nCrystal::System::Time.monotonic' };
  open(clock);
  const monotonic = send("textDocument/definition", {
    textDocument: { uri: clock.uri }, position: { line: 1, character: 24 }
  }, true);
  assert.deepEqual(monotonic.map(d => d.uri), [file("crystal/system/unix/time").uri]);

  const examples = [
    ["http/client", "HTTP::Client", 'client.basic_auth("u", "p")', /def basic_auth\(username, password\)/],
    ["json", "JSON", 'JSON.parse("{}")', /def self.parse\(input : String \| IO\)/],
    ["xml", "XML", 'XML.parse("<a/>")', /def self.parse\(string : String/],
    ["digest/sha256", "Digest::SHA256", "sha.dup", /def dup/],
    ["spec", "Spec", "Spec.to_human(1.second)", /def self.to_human\(span : Time::Span\)/, "spec/dsl", false],
    ["spec", "Spec", "Spec.before_suite { }", /def self.before_suite\(&block\)/, "spec/dsl"],
    ["compress/gzip/reader", "Compress::Gzip::Reader", "reader.unbuffered_rewind", /def unbuffered_rewind : Nil/],
  ];
  const text = [
    ...examples.map(([name]) => 'require "' + name + '"'),
    "def check(client : HTTP::Client, sha : Digest::SHA256, reader : Compress::Gzip::Reader)",
    ...examples.map(([, , call]) => call), "end", ""
  ].join("\n");
  send("textDocument/didChange", { textDocument: { ...textDocument, version: 2 }, contentChanges: [{ text }] });
  for (const [i, [name, owner, call, signature, target = name, suggested = true]] of examples.entries()) {
    const cursor = 'require "'.length + name.length - 1;
    const path = at("completion", i, cursor).find(item => item.label === name);
    assert.equal(path?.textEdit.newText, name);
    assert.deepEqual(at("definition", i, cursor).map(d => d.uri), [file(name).uri]);

    const member = call.split(".")[1].split(/[ (]/)[0];
    const line = examples.length + 1 + i, character = call.indexOf(".") + 3;
    // A :nodoc: method stays navigable when explicitly written.
    assert.equal(at("completion", line, character).some(item => item.label === member), suggested, call);
    assert.match(at("hover", line, character).contents.value, signature);
    const locations = at("definition", line, character);
    const source = file(target);
    assert.deepEqual(locations.map(d => d.uri), [source.uri], call);

    // Follow F12 into the shipped file and check that the outline selects the same method.
    open(source);
    const symbols = send("textDocument/documentSymbol", { textDocument: { uri: source.uri } }, true);
    const type = symbols.find(symbol => symbol.name === owner);
    const method = type?.children.find(child => child.name === member &&
      child.selectionRange.start.line === locations[0].range.start.line);
    assert.deepEqual(method?.selectionRange, locations[0].range, call);
    send("textDocument/didClose", { textDocument: { uri: source.uri } });
  }
  // The SDK generates these overloads from literal loops. Navigate to the
  // correct declaration template and show the instantiated signature.
  const generated = [
    ['HTTP::Client.get("https://example.org")', "http/client", /def self.get\(url : String \| URI/, /def self\.\{\{method\.id\}\}\(url .* : HTTP::Client::Response$/],
    ['client.get("/")', "http/client", /def get\(path, headers/, /def \{\{method\.id\}\}\(path, headers .* : HTTP::Client::Response$/],
    ['client.post("/") { |response| response }', "http/client", /def post\(path, headers/, /def \{\{method\.id\}\}\(path, headers .*body : BodyType = nil\)$/],
    ['Log.info { "starting" }', "log/main", /def self.info\(\*, exception : Exception\? = nil\)/, /def self\.\{\{method\.id\}\}/],
    ['logger.warn { "retry" }', "log/log", /def warn\(\*, exception : Exception\? = nil\)/, /def \{\{method\.id\}\}/],
  ];
  const generatedText = [
    'require "http/client"', 'require "log"', "def report(client : HTTP::Client, logger : Log)",
    ...generated.map(([call]) => call), "end", ""
  ].join("\n");
  send("textDocument/didChange", { textDocument: { ...textDocument, version: 3 }, contentChanges: [{ text: generatedText }] });
  for (const [i, [call, target, signature, template]] of generated.entries()) {
    const cursor = call.indexOf(".") + 2;
    const method = call.slice(call.indexOf(".") + 1).split(/[ (]/)[0];
    assert.ok(at("completion", 3 + i, cursor).some(item => item.label === method), call);
    assert.match(at("hover", 3 + i, cursor).contents.value, signature, call);
    const locations = at("definition", 3 + i, cursor);
    const source = file(target);
    assert.deepEqual(locations.map(d => d.uri), [source.uri], call);
    const { start, end } = locations[0].range;
    const line = source.text.split("\n")[start.line];
    assert.match(line, template, call);
    assert.equal(line.slice(start.character, end.character), "{{method.id}}", call);
  }
  // Exercise the real prelude, inherited block restrictions and optional
  // overloads together, with the arguments captured from a render site.
  const renderer = "memfs:///reports/src/main.cr";
  open({ uri: renderer, text: [
    'require "big"', 'require "ecr"', "class Sample", "  getter reading : Float64", "end",
    "def report(rows : Array(Sample), stamp : Time, fmt : String, name : String?, height = 160)",
    '  ECR.render("views/chart.ecr")', "end"
  ].join("\n") });
  const chart = { uri: "memfs:///reports/views/chart.ecr" };
  const lines = [
    "<% readings = rows.map(&.reading) %>",
    "<% values = rows.map { |row| row.reading } %>",
    '<%= readings.map_with_index { |n, i| "#{i},#{n.round(1)}" }.join(" ") %>',
    "<%= values[0] / 2.0 * 1.5 %>",
    "<%= stamp.to_s(fmt) %>",
    "<% if name %><%= name.upcase %><% end %>",
    "<%= height %>"
  ];
  open({ ...chart, languageId: "html.ecr", text: lines.join("\r\n") });
  for (const [line, token, target, signature] of [
    [0, "reading)", renderer, /def reading : Float64/],
    [1, "reading", renderer, /def reading : Float64/],
    [2, "join", file("indexable").uri, /def join\(separator .*\) : String/],
    [3, "/", file("primitives").uri, /def \/\(other : Float64\)/],
    [3, "*", file("primitives").uri, /def \*\(other : Float64\)/],
    [4, "to_s", file("time").uri, /def to_s\(format : String\) : String/],
    [5, "upcase", file("string").uri, /def upcase\(/],
    [6, "height", renderer, /^height : Int32$/]
  ]) {
    const position = { line, character: lines[line].indexOf(token) };
    const query = op => send("textDocument/" + op, { textDocument: chart, position }, true);
    assert.deepEqual(query("definition").map(d => d.uri), [target], token);
    assert.match(query("hover").contents.value, signature, token);
  }
  const types = send("textDocument/inlayHint", { textDocument: chart, range: {
    start: { line: 0, character: 0 }, end: { line: 2, character: 0 }
  } }, true);
  assert.deepEqual(types.filter(h => h.kind === 1).map(h => h.label),
    [": Array(Float64)", ": Array(Float64)", ": Sample"]);
  // Replay the protocol fixtures with the complete SDK, including open
  // buffers and the same target facts on both hosts.
  const cases = JSON.parse(await readFile(new URL("../../tests/fixtures/missing_methods.json", import.meta.url), "utf8"));
  const main = { uri: root + "/src/main.cr" };
  const other = { uri: root + "/src/other.cr" };
  for (const { id, files, undefined: missing } of cases) {
    const text = files["src/main.cr"];
    const dependency = files["src/other.cr"];
    if (dependency) open({ ...other, text: dependency });
    open({ ...main, text });
    const { items } = send("textDocument/diagnostic", { textDocument: main }, true);
    const names = items.filter(d => d.code === "undefined-method").map(({ range: { start, end } }) =>
      text.split("\n")[start.line].slice(start.character, end.character));
    assert.deepEqual(names, missing ? [missing] : [], id);
    send("textDocument/didClose", { textDocument: main });
    if (dependency) send("textDocument/didClose", { textDocument: other });
  }
  // External versions affect these bindings. No host process or local
  // installation should be needed to diagnose unrelated calls.
  open({ ...main, text: [
    'require "http/client"', 'require "xml"', 'require "llvm"',
    "class Example; end", "Example.new.oops", '"test".szie', "1.wrong"
  ].join("\n") });
  const { items } = send("textDocument/diagnostic", { textDocument: main }, true);
  assert.deepEqual(items.filter(d => d.code === "undefined-method").map(d => d.message), [
    "Undefined method 'oops' for Example", "Undefined method 'szie' for String",
    "Undefined method 'wrong' for Int32"
  ]);
  send("textDocument/didClose", { textDocument: main });
  open({ ...main, text: 'require "./other"\n"tea".drink' });
  const missing = () => send("textDocument/diagnostic", { textDocument: main }, true)
    .items.some(d => d.code === "undefined-method");
  assert.equal(missing(), false); // unresolved require
  open({ ...other, text: "" });
  assert.equal(missing(), true);
  // Simulate a partial scan only on the worker, outside the LSP transcript.
  run({ op: "indexing", params: { active: true } });
  const partial = run({ id: "partial", method: "textDocument/diagnostic", params: { textDocument: main } });
  assert.ok(!partial.result.items.some(d => d.code === "undefined-method"));
  run({ op: "indexing", params: { active: false } });
  assert.equal(missing(), true);
  const edit = (version, text) => send("textDocument/didChange", {
    textDocument: { ...other, version }, contentChanges: [{ text }]
  });
  const definition = "class String; def drink; end; end";
  edit(2, definition);
  assert.equal(missing(), false);
  edit(3, "");
  assert.equal(missing(), true);
  edit(4, "class String; def dr");
  assert.equal(missing(), false);
  edit(5, "{% if flag?(:feature) %}\n" + definition + "\n{% end %}");
  assert.equal(missing(), true);
  for (const name of ["feature", "default"]) {
    send("microlite/selectEntrypoint", { rootUri: root, name }, true);
    assert.equal(missing(), name === "default");
  }
  send("textDocument/didClose", { textDocument: other });
  assert.equal(missing(), false);
  send("shutdown", null, true);
  send("exit");
  if (process.env.MICROLITE) assert.deepEqual(await native(messages), replies);
});

test("platform guards in the full prelude keep missing-method diagnostics active", async () => {
  const wasm = await readFile(new URL("../microlite.wasm", import.meta.url));
  const library = new URL("../stdlib/", import.meta.url);
  const index = await readFile(new URL("index.txt", library), "utf8");
  const files = await Promise.all(index.split(/\r?\n/).filter(Boolean).map(async name => ({
    uri: "file:///sdk/" + name, text: await readFile(new URL(name, library), "utf8")
  })));
  for (const platform of ["linux", "win32"]) {
    const run = await createEngine(wasm);
    const send = (method, params) => run({ jsonrpc: "2.0", method, params, id: 1 }).result;
    send("initialize", { ...isolated, microliteHost: { platform, arch: "x64" },
      workspaceFolders: [{ uri: "memfs:///demo" }] });
    for (const file of files) run({ op: "stdlib", params: { rootUri: "file:///sdk", ...file } });
    const textDocument = { uri: "memfs:///demo/main.cr" };
    send("textDocument/didOpen", { textDocument: { ...textDocument, version: 1,
      text: 'class Cup; end\nCup.new.pour\n"tea".szie\n"tea".size' } });
    const { items } = send("textDocument/diagnostic", { textDocument });
    assert.deepEqual(items.map(d => d.message), [
      "Undefined method 'pour' for Cup", "Undefined method 'szie' for String"
    ], platform);
    const script = { uri: "memfs:///demo/test.cr" };
    send("textDocument/didOpen", { textDocument: { ...script, version: 1,
      text: "foo : Int32 = 1\nfoo.meow\nbar = 2\nbar.purr" } });
    const result = send("textDocument/diagnostic", { textDocument: script });
    assert.deepEqual(result.items.map(d => d.message), [
      "Undefined method 'meow' for Int32", "Undefined method 'purr' for Int32"
    ], platform);
  }
});

test("Path.each_parent chooses the non-block String overload and Tuple's Enumerable method", async () => {
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const root = new URL("../stdlib/", import.meta.url);
  const lines = new Map();
  for (const name of ["path", "string", "tuple", "indexable", "enumerable"]) {
    const uri = new URL(name + ".cr", root).href;
    const text = await readFile(new URL(uri), "utf8");
    lines.set(uri, text.split("\n"));
    run({ op: "stdlib", params: { uri, rootUri: root.href.slice(0, -1), text } });
  }
  const uri = new URL("path.cr", root).href;
  const text = lines.get(uri).join("\n");
  run({ method: "textDocument/didOpen", params: { textDocument: { uri, text, version: 1 } } });
  for (const [anchor, method, target, signature] of [
    ["@name.char_at(0)", "char_at", "string", "def char_at(index : Int) : Char"],
    ["separators.includes?(first_char)", "includes?", "enumerable", "def includes?(obj) : Bool"],
  ]) {
    const line = lines.get(uri).findIndex(l => l.includes(anchor));
    assert.ok(line >= 0, anchor);
    const character = lines.get(uri)[line].indexOf(method) + 2;
    const reply = run({ id: 1, method: "textDocument/definition", params: {
      textDocument: { uri }, position: { line, character }
    } });
    assert.equal(reply.result.length, 1, method);
    const [location] = reply.result;
    assert.equal(location.uri, new URL(target + ".cr", root).href);
    assert.equal(lines.get(location.uri)[location.range.start.line].trim(), signature);
  }
});

test("macro block bindings follow unsaved library edits and undo in native and WASM", { skip: !process.env.MICROLITE }, async () => {
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const main = "file:///macro-client.cr", lib = "file:///builder.cr";
  const source = [
    "module Builder", "  class Row", "    def render : String; end", "  end",
    "  macro wrap", "    %fn = ->(row : Builder::Row) do", "      {{ yield }}", "    end", "  end",
    "  macro view(&block)", "    Builder.wrap do", "      {{ block.body }}", "    end", "  end",
    "end", "alias UI = Builder", ""
  ].join("\n");
  const caller = 'require "./builder"\nUI.view do\n  row.render\nend\n';
  const messages = [{ id: 0, method: "initialize", params: isolated }];
  for (const [uri, text] of [[lib, source], [main, caller]]) {
    messages.push({ method: "textDocument/didOpen", params: { textDocument: { uri, version: 1, text } } });
  }
  for (const version of [1, 2, 3]) {
    if (version > 1) {
      const text = version === 2 ? source.replace("row :", "other :") : source;
      messages.push({ method: "textDocument/didChange", params: {
        textDocument: { uri: lib, version }, contentChanges: [{ text }]
      } });
    }
    for (const [method, character] of [["definition", 7], ["hover", 3], ["completion", 6]]) {
      messages.push({ id: messages.length, method: "textDocument/" + method, params: {
        textDocument: { uri: main }, position: { line: 2, character }
      } });
    }
  }
  const frames = messages.map(m => ({ jsonrpc: "2.0", ...m }));
  const replies = frames.map(m => run(m)).filter(Boolean);
  assert.deepEqual(replies, await native(frames));
  const results = replies.slice(1).map(r => r.result);
  assert.equal(results[0][0].uri, lib);
  assert.equal(results[0][0].range.start.line, 2);
  assert.equal(results[1].contents.value, "row : Builder::Row");
  assert.equal(results[2][0].label, "render");
  assert.deepEqual(results.slice(3, 6), [[], null, []]);
  assert.deepEqual(results.slice(6), results.slice(0, 3));
});

test("early return unions keep known paths through edits and undo", async () => {
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const uri = "file:///workspace/unused.cr";
  const messages = [];
  const send = (method, params, id) => messages.push({ jsonrpc: "2.0", method, params, id });
  send("initialize", isolated, 0);
  send("initialized", {});
  const edits = [
    ['""', "Int32 | String"], ["pending", "~Int32"], ["nil", "Int32?"],
    ["2", "Int32"], ["item.", "~Int32"], ["foo(", "~Int32"], ['""', "Int32 | String"]
  ];
  for (const [i, [last]] of edits.entries()) {
    const text = ["def unused(a : Bool)", "  if a", "    return 1", "  end", "", "  " + last, "end", ""].join("\n");
    const textDocument = { uri, version: i + 1 };
    if (i === 0) send("textDocument/didOpen", { textDocument: { ...textDocument, text, languageId: "crystal" } });
    else send("textDocument/didChange", { textDocument, contentChanges: [{ text }] });
    send("textDocument/inlayHint", {
      textDocument: { uri }, range: { start: { line: 0, character: 0 }, end: { line: 1, character: 0 } }
    }, i + 1);
  }
  send("shutdown", null, edits.length + 1);
  send("exit", {});
  const replies = messages.map(run).filter(Boolean);
  if (process.env.MICROLITE) assert.deepEqual(await native(messages), replies);
  for (const [i, [last, expected]] of edits.entries()) {
    assert.deepEqual(replies[i + 1].result.map(h => [h.position.line, h.position.character, h.label]),
      [[0, "def unused(a : Bool)".length, ": " + expected]], last);
  }
});

test("union coverage above 64 combinations follows overload edits and undo in WASM", async () => {
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const uri = "file:///workspace/coverage.cr";
  const messages = [];
  const send = (method, params, id) => messages.push({ jsonrpc: "2.0", method, params, id });
  send("initialize", isolated, 0);
  send("initialized", {});
  const args = Array.from({length: 12}, (_, i) => "x" + i);
  const rest = args.slice(1).join(", ");
  const main = [
    "def choose(x0 : Int32, " + rest + "); 1; end",
    "def choose(x0 : Bool, " + rest + "); true; end",
    "def unused(" + args.map(x => x + " : Int32 | String").join(", ") + ")",
    "  result = choose(" + args.join(", ") + ")",
    "  result",
    "end",
    ""
  ].join("\n");
  const fallback = "def choose(x0, " + rest + "); x0; end";
  const edits = [fallback, "", fallback];
  for (const [i, suffix] of edits.entries()) {
    const textDocument = { uri, version: i + 1 };
    const text = main + suffix;
    if (i === 0) send("textDocument/didOpen", { textDocument: { ...textDocument, text, languageId: "crystal" } });
    else send("textDocument/didChange", { textDocument, contentChanges: [{ text }] });
    send("textDocument/hover", { textDocument: { uri }, position: { line: 4, character: 3 } }, i + 1);
  }
  send("shutdown", null, 4);
  send("exit", {});
  const replies = messages.map(run).filter(Boolean);
  if (process.env.MICROLITE) assert.deepEqual(await native(messages), replies);
  assert.deepEqual(replies.slice(1, 4).map(r => r.result.contents.value),
    ["result : Int32 | String", "result : ~Int32", "result : Int32 | String"]);
});

test("structural constraints follow unsaved provider edits and undo without callers", async () => {
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const uri = "file:///workspace/main.cr", lib = "file:///workspace/sinks.cr";
  const messages = [];
  const send = (method, params, id) => messages.push({ jsonrpc: "2.0", method, params, id });
  send("initialize", isolated, 0);
  send("initialized", {});
  const text = 'require "./sinks"\ndef render(sink)\n  sink.flush\n  sink.write(1)\nend\n';
  const providers = [
    "class FileSink", "  def flush; end", "  def write(x : Int32); end", "end",
    "class Other", "  def write(x : Int32); end", "end", ""
  ].join("\n");
  const open = (uri, text) => send("textDocument/didOpen", {
    textDocument: { uri, text, version: 1, languageId: "crystal" }
  });
  open(uri, text);
  open(lib, providers);
  const probe = id => {
    send("textDocument/definition", { textDocument: { uri }, position: { line: 3, character: 8 } }, id);
    send("textDocument/hover", { textDocument: { uri }, position: { line: 3, character: 3 } }, id + 1);
  };
  probe(1);
  const change = (version, text) => send("textDocument/didChange", {
    textDocument: { uri: lib, version }, contentChanges: [{ text }]
  });
  change(2, providers + "class Other; def flush; end; end\n");
  probe(3);
  change(3, providers);
  probe(5);
  send("shutdown", null, 7);
  send("exit", {});
  const replies = messages.map(run).filter(Boolean);
  if (process.env.MICROLITE) assert.deepEqual(await native(messages), replies);
  const results = replies.map(r => r.result);
  assert.deepEqual(results[1].map(d => [d.uri, d.range.start.line]), [[lib, 2]]);
  assert.equal(results[2].contents.value, "sink : ~FileSink");
  assert.deepEqual(results[3], []);
  assert.equal(results[4].contents.value, "sink : _");
  assert.deepEqual(results.slice(5, 7), results.slice(1, 3));
});

test("member completion survives typing, closing and reopening a condition above an assignment", async () => {
  const run = await createEngine(await readFile(new URL("../microlite.wasm", import.meta.url)));
  const uri = "file:///workspace/condition.cr";
  const messages = [];
  const send = (method, params, id) => messages.push({ jsonrpc: "2.0", method, params, id });
  send("initialize", isolated, 0);
  send("initialized", {});
  const edits = ["", "t", "ti", "title\n  end", "\n  end", "", "t"];
  for (const [i, fragment] of edits.entries()) {
    const text = ["class User", "  def title : String; end", "end", "def draft(q : User?)",
      "  return unless q", "  if q." + fragment, "", "  foo = 1", "end", ""].join("\n");
    const textDocument = { uri, version: i + 1 };
    if (!i) send("textDocument/didOpen", { textDocument: { ...textDocument, text } });
    else send("textDocument/didChange", { textDocument, contentChanges: [{ text }] });
    send("textDocument/completion", {
      textDocument: { uri }, position: { line: 5, character: 7 + fragment.split("\n")[0].length }
    }, i + 1);
  }
  send("shutdown", null, edits.length + 1);
  send("exit", {});
  const replies = messages.map(run).filter(Boolean);
  if (process.env.MICROLITE) assert.deepEqual(await native(messages), replies);
  for (const [i, fragment] of edits.entries()) {
    const items = replies[i + 1].result;
    assert.deepEqual(items.map(item => item.label), ["title"], JSON.stringify(fragment));
    assert.deepEqual(items[0].textEdit.range, {
      start: { line: 5, character: 7 }, end: { line: 5, character: 7 + fragment.split("\n")[0].length }
    });
  }
});

test("a method missing before a condition body stays diagnosable during completion", async () => {
  const { send, messages, replies } = await session();
  const textDocument = { uri: "file:///workspace/boundary.cr" };
  send("initialize", isolated, true);
  send("initialized", {});
  const source = suffix => [
    "class Sequence", "  def head?; true; end", "  def cut; self; end", "end",
    "def run(seq)", "  if seq" + suffix, "    seq = seq.cut", "  end", "end"
  ].join("\r\n");
  send("textDocument/didOpen", { textDocument: { ...textDocument, version: 1, text: source("") } });
  const change = (version, suffix) => send("textDocument/didChange", {
    textDocument: { ...textDocument, version }, contentChanges: [{ text: source(suffix) }]
  });
  const diagnostics = () => send("textDocument/diagnostic", { textDocument }, true).items;
  const position = { line: 5, character: 9 };
  for (const version of [2, 4]) {
    change(version, ".");
    const before = diagnostics();
    assert.deepEqual(before.map(d => d.code), ["missing-method"]);
    assert.deepEqual(before[0].range, { start: { line: 5, character: 8 }, end: position });
    const items = send("textDocument/completion", { textDocument, position }, true);
    assert.ok(items.some(item => item.label === "head?"));
    assert.ok(items.every(item => item.label !== "x"));
    assert.deepEqual(diagnostics(), before);
    change(version + 1, ".head?");
    assert.deepEqual(diagnostics(), []);
  }
  send("shutdown", null, true);
  send("exit", {});
  if (process.env.MICROLITE) assert.deepEqual(await native(messages), replies);
});
