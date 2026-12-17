import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

// Exercise the actual host bridge without preloading a workspace or an SDK.
const main = await readFile(new URL("../main.cjs", import.meta.url), "utf8");
const worker = await readFile(new URL("../worker.js", import.meta.url), "utf8");

const rootUri = "memfs://editor/my%20project/";
const uri = rootUri + "schema%20%5B1%5D.json";
const request = { kind: "read", rootUri, uri, ticket: 1 };
const parse = value => {
  const url = new URL(value);
  return {
    scheme: url.protocol.slice(0, -1), authority: url.host, path: decodeURIComponent(url.pathname),
    query: url.search, fragment: url.hash, toString: () => url.href
  };
};

function host(t, send) {
  const files = new Map(), watches = [], responses = [], reads = [], probes = [];
  function lookup(resource) {
    const key = resource.toString();
    if (!files.has(key)) throw Object.assign(new Error("missing"), { code: "FileNotFound" });
    return files.get(key);
  }
  const workspace = {
    isTrusted: true, workspaceFolders: [{ uri: parse(rootUri.slice(0, -1)) }], textDocuments: [],
    fs: {
      async stat(resource) {
        probes.push(resource.toString());
        const item = lookup(resource);
        return item.type ? item : { type: 1, size: item.length };
      },
      async readFile(resource) {
        reads.push(resource.toString());
        const item = await lookup(resource);
        return typeof item === "string" ? new TextEncoder().encode(item) : item;
      }
    },
    createFileSystemWatcher(pattern) {
      const watcher = {
        pattern, dispose() { this.disposed = true; },
        onDidCreate(fn) { this.create = fn; },
        onDidChange(fn) { this.change = fn; },
        onDidDelete(fn) { this.delete = fn; }
      };
      watches.push(watcher);
      return watcher;
    }
  };
  const vscode = {
    workspace, FileType: { File: 1, Directory: 2, SymbolicLink: 64 },
    RelativePattern: class { constructor(base, pattern) { Object.assign(this, { base, pattern }); } },
    Uri: { parse, joinPath: (base, name) => parse(base + "/" + encodeURIComponent(name)) }
  };
  const context = { subscriptions: [] };
  const client = { notify(method, result) {
    assert.equal(method, "microlite/macroInput");
    responses.push(result);
    send?.({ method, params: result });
  } };
  const create = new Function("require", "exports", main + "\nreturn macroInputs;")(() => vscode, {});
  const inputs = create(context, client);
  const dispose = () => context.subscriptions.splice(0).forEach(d => d.dispose());
  t.after(dispose);
  return { ...inputs, files, watches, responses, reads, probes, workspace, dispose,
    last: () => responses.at(-1) };
}

test("watch a missing input before its first read and follow create, change, delete and release", async t => {
  const h = host(t), resource = parse(uri);
  await h.accept(request);
  assert.deepEqual(h.last(), { ticket: 1, state: "missing" });
  const [watch] = h.watches;
  assert.equal(watch.pattern.base.toString(), rootUri.slice(0, -1));
  assert.equal(watch.pattern.pattern, "schema [[]1[]].json");
  h.files.set(uri, "");
  await watch.create(resource);
  assert.deepEqual(h.last(), { ticket: 1, state: "file", text: "" });
  h.files.set(uri, " \uFEFF🌻\r\n\n");
  await watch.change(resource);
  assert.deepEqual(h.last(), { ticket: 1, state: "file", text: " \uFEFF🌻\r\n\n" });
  assert.equal(h.responses.at(-2).state, "pending");
  h.files.delete(uri);
  await watch.delete(resource);
  assert.equal(h.last().state, "missing");
  await h.accept({ ...request, kind: "drop" });
  assert.ok(watch.disposed);
  const count = h.responses.length;
  await h.changed(resource);
  assert.equal(h.responses.length, count);
});

test("a non-Crystal document already open wins over disk through edits, deletion and discard", async t => {
  const h = host(t), resource = parse(uri);
  const doc = { uri: resource, getText: () => "open" };
  h.workspace.textDocuments.push(doc);
  h.files.set(uri, "disk");
  await h.accept(request);
  assert.equal(h.last().text, "open");
  doc.getText = () => "new";
  await h.changed(resource);
  assert.equal(h.last().text, "new");
  h.files.delete(uri);
  await h.watches[0].delete(resource);
  assert.equal(h.last().text, "new");
  assert.deepEqual(h.reads, []);
  h.files.set(uri, "replacement");
  doc.isClosed = true;
  await h.changed(resource);
  assert.equal(h.last().text, "replacement");
  await h.changed(parse(rootUri + "other.json"));
  assert.deepEqual(h.reads, [uri]);
});

test("a pending disk read cannot resurrect after an edit, ticket replacement or disposal", async t => {
  for (const reason of ["edit", "replace", "dispose"]) {
    const h = host(t);
    const disk = Promise.withResolvers();
    h.files.set(uri, disk.promise);
    const reading = h.accept(request);
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(h.reads, [uri]);
    if (reason === "edit") {
      h.workspace.textDocuments.push({ uri: parse(uri), getText: () => "current" });
      await h.changed(parse(uri));
    } else if (reason === "replace") {
      h.files.set(uri, "current");
      await h.accept({ ...request, ticket: 2 });
      await h.accept({ ...request, kind: "drop" });
      assert.ok(h.watches[0].disposed && !h.watches[1].disposed);
      assert.equal(h.last().ticket, 2);
    } else h.dispose();
    disk.resolve("stale");
    await reading;
    if (reason === "dispose") assert.deepEqual(h.responses, []);
    else assert.equal(h.last().text, "current");
  }
});

test("workspace roots, provider authority and trust limit what a project can request", async t => {
  const h = host(t);
  for (const other of [
    { uri: rootUri + "../other" }, { uri: rootUri + "%2e%2e%2foutside" },
    { uri: rootUri.replace("editor", "different") + "other" }, { uri: "file:///tmp/data" },
    { rootUri: "memfs://editor/" }, { uri: uri + "?query" }, { uri: uri + "#fragment" }
  ]) {
    await h.accept({ ...request, ...other });
    assert.equal(h.last().state, "unavailable");
  }
  h.workspace.isTrusted = false;
  h.workspace.textDocuments.push({ uri: parse(uri), getText: () => "secret" });
  await h.accept(request);
  assert.equal(h.last().state, "unavailable");
  assert.deepEqual(h.watches, []);
  assert.deepEqual(h.probes, []);
  assert.deepEqual(h.reads, []);
});

test("reject symlinked files and parents even when a missing path later appears", async t => {
  const h = host(t), nested = rootUri + "inner/text.txt";
  await h.accept({ ...request, uri: nested });
  assert.equal(h.last().state, "missing");
  h.files.set(rootUri + "inner", { type: 2 | 64 });
  h.files.set(nested, "secret");
  await h.watches[0].create(parse(nested));
  assert.equal(h.last().state, "unavailable");
  h.files.set(rootUri + "inner", { type: 2 });
  h.files.set(nested, { type: 1 | 64 });
  await h.watches[0].change(parse(nested));
  assert.equal(h.last().state, "unavailable");
  assert.deepEqual(h.reads, []);
});

test("folders, invalid UTF-8 and oversized inputs remain distinct from missing files", async t => {
  const h = host(t);
  h.files.set(uri, { type: 2 });
  await h.accept(request);
  assert.equal(h.last().state, "directory");
  h.files.set(uri, { type: 1, size: 4 * 1024 * 1024 + 1 });
  await h.changed(parse(uri));
  assert.deepEqual(h.last(), { ticket: 1, state: "file" });
  assert.deepEqual(h.reads, []);
  h.files.set(uri, Uint8Array.of(0xff));
  await h.changed(parse(uri));
  assert.deepEqual(h.last(), { ticket: 1, state: "file" });
  h.workspace.textDocuments.push({ uri: parse(uri), getText: () => "🌒".repeat(1024 * 1024 + 1) });
  await h.changed(parse(uri));
  assert.deepEqual(h.last(), { ticket: 1, state: "file" });
});

test("a watched Crystal file shares syncFiles' source watcher", async t => {
  const h = host(t);
  const source = rootUri + "schema.cr";
  await h.accept({ ...request, uri: source });
  assert.deepEqual(h.watches, []);
  h.files.set(source, "class C; end");
  await h.changed(parse(source));
  assert.equal(h.last().text, "class C; end");
});

test("worker only drains after a query, with a separate message for requested host inputs", async () => {
  const messages = [];
  const port = { postMessage: reply => messages.push(reply) };
  new Function("self", worker)(port);
  const fake = `export function createEngine() {
    const changes = [];
    return msg => {
      if (msg.method === "microlite/macroRequests") return { result: changes.splice(0) };
      if (!msg.id) { changes.push(msg.params); return; }
      return { id: msg.id, result: [] };
    };
  }`;
  const send = data => port.onmessage({ data });
  await send({ request: { method: "initialize", id: 1 }, bytes: [],
    url: "data:text/javascript," + encodeURIComponent(fake), macroInputs: true });
  await send({ method: "microlite/file", params: request });
  assert.equal(messages.length, 1);
  await send({ method: "textDocument/hover", id: 2 });
  assert.deepEqual(messages.slice(1), [{ id: 2, result: [] }, { macroRequests: [request] }]);
  await send({ method: "textDocument/hover", id: 3 });
  assert.equal(messages.length, 4);
});

test("the packaged worker follows a watched data file through unsaved edits without Crystal", async t => {
  const replies = [], pending = [];
  const port = { postMessage(message) {
    if (message.macroRequests) {
      for (const request of message.macroRequests) pending.push(h.accept(request));
    } else replies.push(message);
  } };
  new Function("self", worker)(port);
  const send = data => port.onmessage({ data });
  const h = host(t, send);
  const text = [
    "class Box", '  {% if read_file?("name.txt") %}',
    '    def self.{{read_file("name.txt").strip.id}}; 42; end',
    "  {% else %}", "    def self.fallback; end", "  {% end %}", "end",
    "Box.count", "Box.size", "Box.fallback"
  ].join("\n");
  const main = rootUri + "main.cr", resource = parse(rootUri + "name.txt");
  await send({ macroInputs: true, bytes: await readFile(new URL("../microlite.wasm", import.meta.url)),
    url: new URL("../engine.js", import.meta.url).href, request: {
      id: 1, method: "initialize", params: { workspaceFolders: [{ uri: rootUri.slice(0, -1) }] }
    } });
  await send({ method: "textDocument/didOpen", params: { textDocument: { uri: main, text, version: 1 } } });
  async function resolves(line) {
    await send({ id: 2, method: "textDocument/definition",
      params: { textDocument: { uri: main }, position: { line, character: 6 } } });
    await Promise.all(pending.splice(0));
    const reply = replies.at(-1);
    assert.ifError(reply.fatal ?? reply.error);
    return !!reply.result?.length;
  }
  assert.equal(await resolves(9), false);
  assert.equal(await resolves(9), true);
  h.files.set(String(resource), "count\n");
  await h.watches[0].create(resource);
  assert.equal(await resolves(7), true);
  assert.equal(await resolves(9), false);
  h.workspace.textDocuments.push({ uri: resource, getText: () => "size" });
  await h.changed(resource);
  assert.equal(await resolves(7), false);
  assert.equal(await resolves(8), true);
  h.workspace.textDocuments = [];
  await h.changed(resource);
  assert.equal(await resolves(7), true);
  assert.equal(await resolves(8), false);
  assert.equal(h.watches.length, 1);
});
