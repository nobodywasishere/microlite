const completionLabel = item => item.label.label ?? item.label;
import { test } from "node:test";
import assert from "node:assert/strict";
import { resolveObjectURL } from "node:buffer";
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { delimiter, parse, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

// A retried read starts in a microtask. Background work then yields a turn
// to let the worker service interactive queries before running that read.
const workerTurn = () => new Promise(resolve => setImmediate(() => setImmediate(resolve)));
const root = new URL("../", import.meta.url);
const main = await readFile(new URL("main.cjs", root), "utf8");
const worker = await readFile(new URL("worker.js", root), "utf8");
const workspaceUri = "memfs://editor/project%20files";
const sourceUri = workspaceUri + "/main.cr";
const userUri = workspaceUri + "/user.cr";
const caller = 'require "./user"\r\ndef greet(user : User)\r\n  user.ready?\r\nend\r\n';
const user = "class User\n  @name : String\n  def ready?\n    true\n  end\n  def debug\n    @na\n  end\nend\n";
const other = user.replace("ready?", "other?");
const doc = (uri, text, languageId = "crystal") => ({ uri, languageId, version: 1, getText: () => text, validateRange: range => range });
const pos = (line, character) => ({ line, character });
const span = (line, a, b) => ({ start: pos(line, a), end: pos(line, b) });
const args = (...names) => function (...values) {
  for (const [i, name] of names.entries()) this[name] = values[i];
};

function uri(value) {
  const url = new URL(value);
  url.scheme = url.protocol.slice(0, -1);
  url.path = url.pathname;
  if (url.scheme === "file") url.fsPath = fileURLToPath(url.href);
  url.with = ({ path }) => {
    const copy = new URL(url);
    copy.pathname = path;
    return uri(copy);
  };
  return url;
}

const Uri = {
  parse: uri, file: path => uri(pathToFileURL(path)),
  joinPath: (base, name) => uri(new URL(name, base.toString().replace(/\/?$/, "/")))
};

// Exercise the actual activation module, worker and WebAssembly. Substitute
// VS Code's event/registration surface so we can control read and reply order.
async function activate(t, {
  browser = true, documents = [], files = new Map(), globalStorageUri, storageUri, wasm, folders = [workspaceUri],
  trusted = false, manifest = [], tree = new Map(), env = {}, remoteName,
  links = new Map(), compilerOutput = "", compilerError, onFormat, onWrite
} = {}) {
  const reads = [], probes = [], directories = [], executions = [];
  const missing = () => Object.assign(new Error("missing"), { code: "FileNotFound" });
  const events = new Map(), providers = new Map(), sent = [], replies = [];
  const watch = key => handler => {
    events.set(key, handler);
    return { dispose: () => events.delete(key) };
  };
  const register = key => (selector, provider, ...triggers) => {
    assert.deepEqual(selector, ["crystal", "html.ecr", "ecr", { pattern: "**/*.ecr" }]);
    if (key === "completion") assert.deepEqual(triggers, [".", ":", '"', "/", "@"]);
    if (key === "signature") assert.deepEqual(triggers, [{
      triggerCharacters: ["(", ",", ":"], retriggerCharacters: [")"]
    }]);
    if (key === "hints") provider.onDidChangeInlayHints(() => host.refreshes++);
    assert.ok(!providers.has(key));
    providers.set(key, Object.entries(provider).find(([name]) => name.startsWith("provide"))[1]);
    return { dispose: () => providers.delete(key) };
  };
  const settings = new Map();
  const ws = {
    getConfiguration(section, resource) {
      assert.equal(section, "microlite");
      const folder = folders.find(root => String(resource).startsWith(root + "/"));
      return { get: (key, fallback) => settings.get(folder)?.[key] ?? settings.get("")?.[key] ?? fallback };
    },
    onDidChangeConfiguration: watch("settings"),
    isTrusted: trusted,
    workspaceFolders: folders.map((folder, i) => ({ uri: Uri.parse(folder), name: "files" + i })),
    textDocuments: documents,
    fs: {
      async createDirectory(resource) { assert.ok(resource === globalStorageUri || resource === storageUri); },
      async writeFile(resource, data) {
        if (onWrite) await onWrite(resource.toString(), data);
        files.set(resource.toString(), data);
      },
      async stat(resource) {
        probes.push(resource.toString());
        if (!files.has(resource.toString())) throw missing();
        return { type: 1 };
      },
      async readDirectory(resource) {
        const key = resource.toString();
        directories.push(key);
        return tree.get(key) || [];
      },
      async readFile(resource) {
        const key = resource.toString();
        reads.push(key);
        if (wasm && key === new URL("microlite.wasm", root).href) return wasm;
        // Synthetic fixtures have an empty manifest. Pass null to use the actual bundle.
        if (manifest && key === new URL("stdlib/index.txt", root).href) {
          return new TextEncoder().encode(manifest.join("\n"));
        }
        if (key.startsWith(root.href) && !files.has(key)) return readFile(new URL(key));
        const value = await files.get(key);
        if (value === undefined) throw missing();
        return value instanceof Uint8Array ? value : new TextEncoder().encode(value);
      }
    },
    async findFiles(pattern) {
      return [...files.keys()].filter(f =>
        (pattern === "**/shard.yml" ? f.endsWith("/shard.yml") : /\.(cr|ecr)$/.test(f)) &&
        folders.some(dir => f.startsWith(dir + "/")));
    },
    createFileSystemWatcher(pattern) {
      const key = pattern === "**/.microlite.json" ? "config:" : "";
      return {
        onDidCreate: watch(key + "create"), onDidChange: watch(key + "disk"), onDidDelete: watch(key + "delete"),
        dispose() {}
      };
    },
    onDidOpenTextDocument: watch("open"),
    onDidChangeTextDocument: watch("change"),
    onDidCloseTextDocument: watch("close"),
    onDidSaveTextDocument: watch("save")
  };
  const vscode = {
    workspace: ws,
    commands: {
      registerCommand(name, action) { return watch(name)(action); },
      executeCommand(name, params) {
        host.commands.push(name);
        if (name === "type") host.onType?.(params);
      }
    },
    StatusBarAlignment: { Left: 1 },
    window: {
      showErrorMessage(message) { host.errors.push(message); },
      async showWarningMessage(message) { host.warnings.push(message); return host.action; },
      async showInformationMessage(message) { host.info = message; },
      async showQuickPick(choices) { host.choices = choices; return choices[host.pick]; },
      setStatusBarMessage(message) {
        const entry = { message };
        host.activity.push(entry);
        host.shown++;
        return { dispose() {
          const i = host.activity.indexOf(entry);
          assert.ok(i >= 0, "disposed status twice");
          host.activity.splice(i, 1);
        } };
      },
      createStatusBarItem(id, alignment) {
        assert.equal(id, "microlite.indexing");
        assert.equal(alignment, vscode.StatusBarAlignment.Left);
        assert.equal(host.indexing, undefined);
        return host.indexing = {
          counted: Promise.withResolvers(), closed: Promise.withResolvers(),
          set text(value) {
            assert.ok(!this.disposed);
            this.label = value;
            if (/ files?$/.test(value)) this.counted.resolve();
          },
          get text() { return this.label; },
          show() { this.visible = true; },
          dispose() {
            assert.ok(!this.disposed);
            this.disposed = true;
            this.visible = false;
            this.closed.resolve();
          }
        };
      }
    },
    languages: {
      registerDocumentFormattingEditProvider(selector, provider) {
        assert.ok(trusted && !browser && !remoteName && folders.every(uri => uri.startsWith("file:")));
        assert.deepEqual(selector, { language: "crystal", scheme: "file" });
        host.format = provider.provideDocumentFormattingEdits;
        return { dispose() { delete host.format; } };
      },
      createDiagnosticCollection(name) {
        assert.equal(name, "microlite");
        const entries = host.diagnostics = new Map();
        return {
          set(uri, items) { entries.set(String(uri), items); },
          delete(uri) { entries.delete(String(uri)); },
          dispose() { entries.clear(); }
        };
      },
      registerCodeActionsProvider: register("actions"),
      registerRenameProvider(selector, provider) {
        host.prepare = provider.prepareRename;
        return register("rename")(selector, provider);
      },
      registerDocumentHighlightProvider: register("highlights"),
      registerReferenceProvider: register("references"),
      registerDefinitionProvider: register("definition"),
      registerTypeDefinitionProvider: register("typeDefinition"),
      registerImplementationProvider: register("implementation"),
      registerHoverProvider: register("hover"),
      registerDocumentLinkProvider: register("links"),
      registerFoldingRangeProvider: register("folding"),
      registerSelectionRangeProvider: register("selection"),
      registerWorkspaceSymbolProvider(provider) {
        providers.set("workspace", provider.provideWorkspaceSymbols);
        return { dispose: () => providers.delete("workspace") };
      },
      registerDocumentSymbolProvider: register("symbols"),
      registerCompletionItemProvider: register("completion"),
      registerSignatureHelpProvider: register("signature"),
      registerInlayHintsProvider: register("hints")
    },
    DocumentLink: args("range", "target"),
    DocumentHighlight: args("range", "kind"),
    Diagnostic: args("range", "message", "severity"),
    CodeAction: args("title", "kind"), CodeActionKind: { QuickFix: "quickfix" },
    WorkspaceEdit: class {
      edits = [];
      replace(uri, range, text) { this.edits.push({ uri: String(uri), range, text }); }
    },
    EndOfLine: { LF: 1, CRLF: 2 }, TextEdit: { replace: (range, newText) => ({ range, newText }) },
    Uri, FileType: { File: 1, Directory: 2, SymbolicLink: 64 }, env: { remoteName },
    Location: args("uri", "range"), Position: args("line", "character"), Range: args("start", "end"),
    EventEmitter: class {
      listeners = new Set();
      event = listener => {
        this.listeners.add(listener);
        return { dispose: () => this.listeners.delete(listener) };
      };
      fire(value) { for (const listener of this.listeners) listener(value); }
      dispose() { this.listeners.clear(); }
    },
    MarkdownString: class {
      constructor(value) { this.value = value; }
      appendCodeblock(value, language) { return { value, language }; }
    },
    SignatureHelp: class {}, SignatureInformation: args("label", "documentation"),
    ParameterInformation: args("label", "documentation"), InlayHint: args("position", "label", "kind"),
    CompletionList: args("items", "isIncomplete"),
    Hover: args("contents", "range"), CompletionItem: args("label", "kind"),
    FoldingRange: args("start", "end", "kind"), FoldingRangeKind: { Comment: "comment", Imports: "imports" },
    Selection: args("anchor", "active"), SelectionRange: args("range", "parent"),
    SymbolInformation: args("name", "kind", "containerName", "location"),
    DocumentSymbol: args("name", "detail", "kind", "range", "selectionRange")
  };
  const context = { globalStorageUri, storageUri, extensionUri: root, asAbsolutePath: name => fileURLToPath(new URL(name, root)), subscriptions: [] };
  const host = {
    window: vscode.window, files, events, providers, sent, replies, probes, reads, directories, executions,
    activity: [], shown: 0, errors: [], warnings: [], commands: [], cleared: [], delay: false, stopped: false, refreshes: 0,
    configure(key, value, folder = "") {
      settings.set(folder, { ...settings.get(folder), [key]: value });
      events.get("settings")({ affectsConfiguration: name => name === "microlite." + key });
    },
    edit(document, text) {
      document.version++;
      document.getText = () => text;
      events.get("change")({ document, contentChanges: [{ text }] });
    },
    async labels(d, p = pos(2, 7)) {
      const list = await providers.get("completion")(d, p, {});
      return (list.items ?? list).map(completionLabel);
    },
    dispose() { context.subscriptions.splice(0).forEach(d => d.dispose()); }
  };
  // Exercise the classic worker script with a browser-style self and MessagePort.
  // Node can create Blob URLs but import() needs their contents as a data URL.
  class BrowserWorker {
    constructor(url) {
      assert.equal(url, new URL("worker.js", root).href);
      host.failWorker = () => this.onerror({ message: "worker failed" });
      this.port = { postMessage: data => {
        const deliver = result => this.onmessage({
          data: result === undefined ? data : { id: data.id, result }
        });
        if (host.delay) replies.push(deliver);
        else deliver();
      } };
      new Function("self", worker)(this.port);
    }
    async postMessage(data) {
      assert.ok(!host.stopped);
      if (data.bytes) {
        host.url = data.url;
        const source = await resolveObjectURL(data.url).text();
        data = { ...data, url: "data:text/javascript," + encodeURIComponent(source) };
      }
      sent.push(data.request || data);
      this.port.onmessage({ data });
    }
    terminate() { host.stopped = true; }
  }
  const nodeRequire = createRequire(import.meta.url);
  function hostRequire(name) {
    if (name === "vscode") return vscode;
    if (name === "./checks.cjs") {
      assert.ok(trusted && !browser && !remoteName && folders.every(uri => uri.startsWith("file:")));
      return { register(_, api, settingsFor, compiler, _run, client) {
        assert.equal(api, vscode);
        host.checks = { settingsFor, compiler, client };
        return { clear(rootUri) { host.cleared.push(rootUri); } };
      } };
    }
    if (name === "node:fs/promises") return { realpath: async path => links.get(path) ?? path };
    if (name === "node:child_process") return {
      execFile(file, args, options, done) {
        executions.push({ file, args, options });
        if (args[0] === "tool") return onFormat(done);
        done(compilerError, compilerOutput);
      }
    };
    return nodeRequire(name);
  }
  const extension = {};
  new Function("exports", "require", "Worker", "process", main)(
    extension, hostRequire,
    browser ? BrowserWorker : undefined, browser ? undefined : { env, platform: process.platform }
  );
  t.after(() => host.dispose());
  try {
    await extension.activate(context);
  } catch (error) {
    if (!wasm) throw error;
    assert.ok(host.stopped);
    assert.equal(providers.size, 0);
    assert.equal(events.size, 0);
    throw error;
  } finally {
    if (browser) assert.equal(resolveObjectURL(host.url), undefined, "engine blob still retained");
  }
  assert.deepEqual([...providers.keys()].sort(), [
    "actions", "completion", "definition", "folding", "highlights", "hints", "hover", "implementation", "links",
    "references", "rename", "selection", "signature", "symbols", "typeDefinition", "workspace"
  ]);
  return host;
}

for (const browser of [true, false]) {
  test(`${browser ? "web" : "desktop"} follows nominal and structural implementations across unsaved imports`, async t => {
    const lines = [
      'require "./user"', "def greet(p : Animal)", "  p.speak", "end",
      "def free(p)", "  p.walk", '  "🌒"; p.speak', "end"
    ];
    const library = [
      "abstract class Animal", "  abstract def speak : String", "end",
      "class Dog < Animal", '  def speak; "woof"; end', "  def walk; end", "end",
      "class Cat < Animal", '  def speak; "meow"; end', "end",
      "class Robot", '  def speak; "beep"; end', "  def walk; end", "end"
    ].join("\r\n");
    const a = doc(sourceUri, lines.join("\r\n")), b = doc(userUri, library);
    const host = await activate(t, { browser, documents: [a, b] });
    const implementations = async line => {
      const items = await host.providers.get("implementation")(a, pos(line, lines[line].indexOf("speak") + 1), {});
      for (const item of items) {
        assert.equal(String(item.uri), userUri);
        assert.deepEqual(structuredClone(item.range), span(item.range.start.line, 6, 11));
      }
      return items.map(i => i.range.start.line).sort((x, y) => x - y);
    };
    assert.deepEqual(await implementations(2), [4, 8]);
    assert.deepEqual(await implementations(6), [4, 11]);
    host.edit(b, library.replace("def walk", "def sit"));
    assert.deepEqual(await implementations(6), [11]);
    assert.deepEqual(await implementations(2), [4, 8]);
    host.edit(b, library);
    assert.deepEqual(await implementations(6), [4, 11]);
  });

  test(`${browser ? "web" : "desktop"} requests more matches only for unknown receivers`, async t => {
    const a = doc(sourceUri, "class Object\n  def inspect; end\nend\nclass User\n  def ready?; end\nend\ndef greet(x)\n  x.re\nend\n");
    const host = await activate(t, { browser, documents: [a] });
    const complete = host.providers.get("completion");
    const initial = await complete(a, pos(7, 4), {});
    assert.equal(initial.isIncomplete, true);
    assert.ok(initial.items.some(item => completionLabel(item) === "inspect"));
    assert.ok(!initial.items.some(item => completionLabel(item) === "ready?"));
    const typed = await complete(a, pos(7, 6), {});
    assert.equal(typed.isIncomplete, true);
    assert.ok(typed.items.some(item => completionLabel(item) === "ready?"));
  });

  test(`${browser ? "web" : "desktop"} binds navigation and completion to already-open unsaved virtual files`, async t => {
    const a = doc(sourceUri, caller), b = doc(userUri, user);
    const host = await activate(t, { browser, documents: [a, b] });
    const { providers } = host;
    const targets = await providers.get("definition")(a, pos(2, 9), {});
    assert.equal(targets.length, 1);
    assert.equal(targets[0].uri.toString(), userUri);
    assert.deepEqual(structuredClone(targets[0].range), span(2, 6, 12));
    const hover = await providers.get("hover")(a, pos(2, 9), {});
    assert.deepEqual(hover.contents, { value: "def ready? : Bool", language: "crystal" });
    assert.deepEqual(structuredClone(hover.range), span(2, 7, 13));
    const completions = await providers.get("completion")(a, pos(2, 7), {});
    const method = completions.find(item => completionLabel(item) === "ready?");
    assert.equal(method.label.description, "User");
    assert.equal(method.kind, 1);
    assert.equal(method.detail, "User#ready?");
    const symbols = await providers.get("symbols")(b, {});
    assert.deepEqual(symbols.map(i => i.name), ["User"]);
    assert.equal(symbols[0].kind, 4);
    assert.deepEqual(symbols[0].children.map(i => i.name), ["@name", "ready?", "debug"]);
    const [type] = await providers.get("typeDefinition")(a, pos(2, 4), {});
    assert.equal(String(type.uri), userUri);
    assert.deepEqual(structuredClone(type.range), span(0, 6, 10));
    const [link] = await providers.get("links")(a, {});
    assert.equal(String(link.target), userUri);
    assert.deepEqual(structuredClone(link.range), span(0, 9, 15));
    const hits = await providers.get("highlights")(a, pos(2, 4), {});
    assert.deepEqual(structuredClone(hits), [
      { range: span(1, 10, 14), kind: 2 }, { range: span(2, 2, 6), kind: 1 }
    ]);
    const folds = await providers.get("folding")(b, {}, {});
    assert.deepEqual(folds.map(f => [f.start, f.end]), [[0, 8], [2, 4], [5, 7]]);
    const [methodName, receiver] = await providers.get("selection")(a, [pos(2, 10), pos(2, 3)], {});
    assert.deepEqual(structuredClone(methodName.range), span(2, 7, 13));
    assert.deepEqual(structuredClone(methodName.parent.range), span(2, 2, 13));
    assert.deepEqual(structuredClone(receiver.range), span(2, 2, 6));
    const search = providers.get("workspace");
    const [ready] = await search("User#rdy", {});
    assert.equal(ready.name, "ready?");
    assert.equal(ready.kind, 5);
    assert.equal(ready.containerName, "User");
    assert.equal(String(ready.location.uri), userUri);
    assert.deepEqual(structuredClone(ready.location.range), span(2, 6, 12));
    assert.equal(await search("User", { isCancellationRequested: true }), undefined);
    const field = symbols[0].children[0];
    assert.equal(field.kind, 7);
    assert.deepEqual(structuredClone(field.selectionRange), span(1, 2, 7));
    host.edit(a, caller.replace("user.ready?", '"🌒"; user.ready?'));
    const moved = await providers.get("hover")(a, pos(2, 15), {});
    assert.deepEqual(structuredClone(moved.range), span(2, 13, 19));
    host.edit(a, caller.replace("ready?", ""));
    host.edit(b, other);
    assert.deepEqual(await search("User#ready", {}), []);
    assert.ok((await host.labels(a)).includes("other?"));
    host.events.get("close")(b);
    assert.ok(!(await host.labels(a)).includes("other?"));
    host.dispose();
    assert.equal(host.events.size, 0);
    assert.equal(host.providers.size, 0);
  });
}

for (const browser of [true, false]) {
  test(`${browser ? "web" : "desktop"} shows docs, the current parameter and visible argument labels`, async t => {
    const a = doc(sourceUri, caller.replace("ready?", 'search("🔍", 7)'));
    const b = doc(userUri, "class User\n  # Search records in **order**.\n  def search(q : String, limit : Int32)\n  end\nend\n");
    const host = await activate(t, { browser, documents: [a, b] });
    const { providers } = host;
    const hover = await providers.get("hover")(a, pos(2, 9), {});
    assert.match(hover.contents.value, /def search/);
    assert.match(hover.contents.value, /Search records/);
    assert.ok(!hover.contents.isTrusted);
    const items = await providers.get("completion")(a, pos(2, 10), {});
    const docs = items.find(item => completionLabel(item) === "search").documentation;
    assert.match(docs.value ?? docs, /Search records/);
    for (const [column, expected] of [[14, 0], [20, 1]]) {
      const help = await providers.get("signature")(a, pos(2, column), {});
      assert.equal(help.activeParameter, expected);
      const selected = help.signatures[help.activeSignature];
      assert.match(selected.label, /search\(q : String, limit : Int32\)/);
      assert.match(selected.documentation.value ?? selected.documentation, /Search records/);
      assert.deepEqual(selected.parameters.map(p => p.label), ["q : String", "limit : Int32"]);
    }
    host.configure("inlayHints.enabled", true);
    const hints = await providers.get("hints")(a, span(2, 0, 22), {});
    assert.deepEqual(hints.map(h => [h.position.character, h.label, h.kind, h.paddingRight]),
      [[14, "q:", 2, true], [20, "limit:", 2, true]]);
    const visible = await providers.get("hints")(a, span(2, 18, 22), {});
    assert.deepEqual(visible.map(h => h.label), ["limit:"]);
    const before = host.refreshes;
    host.edit(b, b.getText().replace("limit", "count"));
    assert.ok(host.refreshes > before);
    assert.equal((await providers.get("hints")(a, span(2, 18, 22), {}))[0].label, "count:");
    host.edit(a, caller.replace("ready?", 'search("🔍", '));
    assert.equal((await providers.get("signature")(a, pos(2, 20), {}))?.activeParameter, 1, "unfinished call");
    host.edit(a, caller.replace("user.ready?", "unknown."));
    assert.equal(await providers.get("signature")(a, pos(2, 10), {}), undefined);
    assert.deepEqual(await providers.get("hints")(a, span(2, 0, 10), {}), []);
    assert.deepEqual(await host.labels(a, pos(2, 10)), []);
  });

  test((browser ? "web" : "desktop") + " hovers only the selected overload with hints off", async t => {
    const main = doc(sourceUri, [
      "# Numeric input.", "def describe(value : Int32); true; end",
      "# Boolean input.", "def describe(value : Bool)", '  value ? "ready" : missing', "end"
    ].join("\n"));
    const host = await activate(t, { browser, documents: [main] });
    for (const [compact, label] of [[true, "~String"], [false, "String | _"]]) {
      host.configure("compactUnknowns", compact);
      const hover = await host.providers.get("hover")(main, pos(3, 6), {});
      assert.equal(hover.contents.value,
        "```crystal\ndef describe(value : Bool) : " + label + "\n```\n\nBoolean input.");
      assert.deepEqual(structuredClone(hover.range), span(3, 4, 12));
    }
    assert.deepEqual(await host.providers.get("hints")(main, span(3, 0, 26), {}), []);
    if (browser) assert.ok(!host.sent.some(m => m.method === "textDocument/inlayHint"));
  });

  test((browser ? "web" : "desktop") + " refreshes visible type and argument hints without saving", async t => {
    const lines = [
      "def describe(item)", '  title = "new"', "  rank(1)", "  title", "end",
      "def rank(score : Int32) : Int32", "  explicit : Int32 = score", "  explicit", "end", ""
    ];
    const main = doc(sourceUri, lines.join("\n"));
    const host = await activate(t, { browser, documents: [main] });
    host.configure("inlayHints.enabled", true);
    const visible = async (start = pos(0, 0), end = pos(9, 0)) => {
      const hints = await host.providers.get("hints")(main, { start, end }, {});
      return hints.map(h => [h.position.line, h.position.character, h.label, h.kind, !!h.paddingLeft, !!h.paddingRight]);
    };
    const expected = [
      [0, lines[0].indexOf(")"), ": _", 1, true, false],
      [0, lines[0].length, ": String", 1, true, false],
      [1, lines[1].indexOf(" ="), ": String", 1, true, false],
      [2, lines[2].indexOf("1"), "score:", 2, false, true]
    ];
    assert.deepEqual(await visible(), expected);
    assert.deepEqual(await visible(pos(1, 7), pos(2, 7)), expected.slice(2, 3));
    const before = host.refreshes;
    host.edit(main, main.getText().replace('"new"', "false"));
    assert.ok(host.refreshes > before);
    assert.deepEqual(await visible(), expected.map(([line, character, label, ...rest]) =>
      [line, character, label === ": String" ? ": Bool" : label, ...rest]));
    host.edit(main, main.getText().replace("(item)", "(item : Int32) : Bool").replace("title =", "title : Bool ="));
    assert.deepEqual(await visible(), expected.slice(3));
  });
}

test("inlay hints stay pending through edits until the latest range is ready", async t => {
  const main = doc(sourceUri, 'value = "old"\nnext_line = 1');
  const host = await activate(t, { documents: [main] });
  host.configure("inlayHints.enabled", true);
  const visible = { start: pos(0, 0), end: pos(1, 13) };
  const hints = () => host.providers.get("hints")(main, visible, {});
  const tick = () => new Promise(resolve => setImmediate(resolve));
  assert.deepEqual((await hints()).map(h => h.label), [": String", ": Int32"]);

  host.delay = true;
  let settled = false;
  const pending = hints().finally(() => { settled = true; });
  await tick();
  const active = host.sent.at(-1);
  assert.equal(active.method, "textDocument/inlayHint");
  host.edit(main, "value = 2");
  assert.equal(Atomics.load(active.cancellation, 0), 1);
  host.edit(main, "value = false");
  main.validateRange = () => span(0, 0, 13);
  host.replies.shift()();
  await workerTurn();
  assert.equal(settled, false, "a stale reply must not clear the editor");
  assert.equal(host.replies.length, 0, "wait until the burst ends");
  for (let i = 0; i < 100 && !host.replies.length; i++) {
    await new Promise(resolve => setTimeout(resolve, 5));
  }
  assert.equal(host.replies.length, 1);
  host.replies.shift()();
  assert.deepEqual((await pending).map(h => h.label), [": Bool"]);

  // A current empty response must still remove obsolete hints.
  host.delay = false;
  host.edit(main, "value : Bool = false");
  assert.deepEqual(await host.providers.get("hints")(main, span(0, 0, 20), {}), []);
});

test("inlay refresh follows dependency edits but stops after cancellation or close", async t => {
  const main = doc(sourceUri, 'require "./user"\nlog(1)');
  const lib = doc(userUri, "def log(count : Int32); end");
  const host = await activate(t, { documents: [main, lib] });
  host.configure("inlayHints.enabled", true);
  const hints = token => host.providers.get("hints")(main, span(1, 0, 6), token);
  assert.equal((await hints({}))[0].label, "count:");
  for (const action of ["retry", "cancel", "close"]) {
    host.delay = true;
    const token = {};
    const pending = hints(token);
    await new Promise(resolve => setImmediate(resolve));
    host.edit(lib, "def log(size : Int32); end");
    if (action === "cancel") token.isCancellationRequested = true;
    if (action === "close") main.isClosed = true;
    host.delay = false;
    host.replies.shift()();
    const items = await pending;
    if (action === "retry") assert.equal(items[0].label, "size:");
    else assert.equal(items, undefined);
  }
});

test("hints are opt-in and live settings discard replies with stale type displays", async t => {
  const manifest = JSON.parse(await readFile(new URL("package.json", root), "utf8"));
  for (const [name, value] of [["inlayHints.enabled", false], ["compactUnknowns", true]]) {
    const setting = manifest.contributes.configuration.properties["microlite." + name];
    assert.equal(setting.type, "boolean");
    assert.equal(setting.scope, "resource");
    assert.equal(setting.default, value);
  }

  const main = doc(sourceUri, 'def log(n : Int32); end\nvalue = log(1)');
  const host = await activate(t, { documents: [main] });
  const hints = () => host.providers.get("hints")(main, span(1, 0, 14), {});
  const hover = () => host.providers.get("hover")(main, pos(1, 9), {});
  const sent = () => host.sent.filter(m => m.method === "textDocument/inlayHint").length;
  assert.deepEqual(await hints(), []);
  assert.equal(sent(), 0);
  assert.ok(await hover());
  let refreshes = host.refreshes;
  host.configure("checkOnSave", false);
  assert.equal(host.refreshes, refreshes);
  host.configure("inlayHints.enabled", true);
  assert.equal(host.refreshes, ++refreshes);
  assert.deepEqual((await hints()).map(h => h.kind), [1, 2]);

  host.delay = true;
  const pending = [hints(), hover()];
  await new Promise(resolve => setImmediate(resolve));
  host.configure("compactUnknowns", false);
  assert.equal(host.refreshes, ++refreshes);
  host.replies.shift()();
  host.replies.shift()();
  assert.deepEqual(await Promise.all(pending), [undefined, undefined]);
  const late = hints();
  await new Promise(resolve => setImmediate(resolve));
  host.configure("inlayHints.enabled", false);
  assert.equal(host.refreshes, ++refreshes);
  host.replies.shift()();
  assert.equal(await late, undefined);
  host.delay = false;
  assert.deepEqual(await hints(), []);
  assert.equal(sent(), 3);
  assert.ok(await hover());
});

test("VS Code settings control partial types per folder and override obsolete project keys", async t => {
  const source = [
    "def report(flag : Bool, pair : Int32 | String, maybe : Int32?) : Nil",
    "  partial = flag ? 1 : missing",
    "  many = flag ? pair : missing",
    "  some = flag ? maybe : missing",
    "  items = [1, missing]",
    "  unknown = missing",
    "  nullable = maybe",
    "  partial",
    "end", ""
  ].join("\n");
  const folders = ["default", "compact", "verbose"].map(name => "memfs://editor/" + name);
  const documents = folders.map(folder => doc(folder + "/main.cr", source));
  const files = new Map([
    [folders[0] + "/.microlite.json", '{"compactUnknowns":false,"inlayHints":{"enabled":true}}'],
    [folders[1] + "/.microlite.json", '{"compactUnknowns":"obsolete","entrypoints":[{"path":"main.cr"}]}'],
    [folders[2] + "/.microlite.json", '{"compactUnknowns":true}']
  ]);
  const host = await activate(t, { folders, files, documents });
  const sent = host.sent[0].params.workspaceFolders;
  assert.deepEqual(host.errors, []);
  assert.deepEqual(sent.map(folder => folder.microlite), [
    {}, { entrypoints: [{ name: "main.cr", path: "main.cr" }], activeEntrypoint: "main.cr" }, {}
  ]);
  for (const folder of folders.slice(1)) host.configure("inlayHints.enabled", true, folder);
  host.configure("compactUnknowns", true, folders[1]);
  host.configure("compactUnknowns", false, folders[2]);
  for (const [i, document] of documents.entries()) {
    const expected = i === 2
      ? ["Int32 | _", "Int32 | String | _", "Int32 | Nil | _", "Array(Int32 | _)"]
      : ["~Int32", "~(Int32 | String)", "~Int32?", "Array(~Int32)"];
    const hints = await host.providers.get("hints")(document, { start: pos(0, 0), end: pos(9, 0) }, {});
    const labels = [...expected, "_", "Int32?"].map(type => ": " + type);
    assert.deepEqual(hints.map(h => h.label), i === 0 ? [] : labels);
    const hover = await host.providers.get("hover")(document, pos(7, 4), {});
    assert.equal(hover.contents.value, "partial : " + expected[0]);
    const requests = host.sent.filter(m => m.params?.textDocument?.uri === document.uri &&
      ["textDocument/inlayHint", "textDocument/hover"].includes(m.method));
    assert.deepEqual(requests.map(m => m.params.compactUnknowns), i === 0 ? [true] : [i !== 2, i !== 2]);
  }
});

test("plain documentation stays literal and signature offsets survive conversion", async t => {
  const a = doc(sourceUri, caller);
  const host = await activate(t, { documents: [a] });
  host.delay = true;
  const items = host.providers.get("completion")(a, pos(2, 7), {});
  await new Promise(resolve => setImmediate(resolve));
  const literal = "[link](command:run)";
  host.replies.shift()([
    { label: "a", kind: 2, documentation: literal },
    { label: "b", kind: 2, documentation: { kind: "plaintext", value: literal } },
    { label: "c", kind: 2, documentation: { kind: "markdown", value: literal } }
  ]);
  const [first, second, third] = await items;
  assert.equal(first.documentation, literal);
  assert.equal(second.documentation, literal);
  assert.equal(third.documentation.value, literal);
  assert.ok(!third.documentation.isTrusted);
  const signature = host.providers.get("signature")(a, pos(2, 7), {});
  await new Promise(resolve => setImmediate(resolve));
  host.replies.shift()({
    activeSignature: 1, activeParameter: 0,
    signatures: [{ label: "f()" }, {
      label: "f(a, b)", activeParameter: 1, parameters: [{ label: [2, 3], documentation: literal }, { label: "b" }]
    }]
  });
  const help = await signature;
  assert.equal(help.activeSignature, 1);
  assert.equal(help.signatures[1].activeParameter, 1);
  assert.deepEqual(help.signatures[1].parameters[0].label, [2, 3]);
  assert.equal(help.signatures[1].parameters[0].documentation, literal);
});

test("applying completion edits cannot duplicate Crystal @ or ? punctuation", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const { providers, indexing } = await activate(t, { documents: [a, b] });
  await indexing.closed.promise;
  for (const [document, cursor, label, expected] of [
    [a, pos(2, 12), "ready?", "  user.ready?"], [b, pos(6, 7), "@name", "    @name"]
  ]) {
    const items = await providers.get("completion")(document, cursor, {});
    const item = items.find(item => completionLabel(item) === label);
    const line = document.getText().split(/\r?\n/)[cursor.line];
    assert.equal(item.range.start.line, cursor.line);
    assert.equal(item.range.end.line, cursor.line);
    assert.equal(line.slice(0, item.range.start.character) + item.insertText +
      line.slice(item.range.end.character), expected);
  }
});

test("an old disk read cannot replace a newer read or resurrect a deleted file", async t => {
  const a = doc(sourceUri, caller);
  const { events, files, labels } = await activate(t, { documents: [a] });
  for (const deleted of [false, true]) {
    const slow = Promise.withResolvers();
    files.set(userUri, slow.promise);
    const first = events.get("create")(userUri);
    files.set(userUri, other);
    await events.get(deleted ? "delete" : "disk")(userUri);
    slow.resolve(user);
    await first;
    const after = await labels(a);
    assert.equal(after.includes("other?"), !deleted);
    assert.ok(!after.includes("ready?"));
  }
});

test("open overlays win over indexing, save before close updates disk, deletion is deferred until close", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, other);
  const host = await activate(t, { documents: [a, b], files: new Map([[userUri, user]]) });
  await new Promise(resolve => setImmediate(resolve));
  assert.ok((await host.labels(a)).includes("other?"));
  const slow = Promise.withResolvers();
  host.files.set(userUri, slow.promise);
  const reading = host.events.get("disk")(userUri);
  host.events.get("save")(b);
  slow.resolve(user);
  await reading;
  host.events.get("close")(b);
  assert.ok((await host.labels(a)).includes("other?"));
  host.events.get("open")(b);
  await host.events.get("delete")(userUri);
  assert.ok((await host.labels(a)).includes("other?"));
  host.events.get("close")(b);
  assert.ok(!(await host.labels(a)).includes("other?"));
});

test("discard results invalidated by edits, dependency changes or a closed document", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const host = await activate(t, { documents: [a, b] });
  host.delay = true;
  for (const [name, invalidate] of [
    ["hover", () => host.edit(a, caller + "\n")],
    ["definition", () => host.edit(a, caller)],
    ["implementation", () => host.edit(a, caller + "\n")],
    ["hover", () => host.edit(b, other)],
    ["completion", () => { a.isClosed = true; host.events.get("close")(a); }]
  ]) {
    const pending = host.providers.get(name)(a, pos(2, 7), {});
    await new Promise(resolve => setImmediate(resolve));
    invalidate();
    host.replies.shift()();
    assert.equal(await pending, undefined);
  }
});

test("navigation follows updated declarations once and never returns stale locations", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const host = await activate(t, { documents: [a, b] });
  await host.indexing.closed.promise;
  for (const [name, col, targetLine] of [
    ["definition", 7, 2], ["typeDefinition", 4, 0], ["implementation", 7, 2]
  ]) {
    host.delay = true;
    const pending = host.providers.get(name)(a, pos(2, col), {});
    await workerTurn();
    host.edit(b, "\n" + user);
    host.delay = false;
    host.replies.shift()();
    const [target] = await pending;
    assert.equal(target.uri.toString(), userUri);
    assert.equal(target.range.start.line, targetLine + 1);
    host.edit(b, user);
  }

  const find = host.providers.get("definition");
  for (const cancel of [false, true]) {
    const sent = host.sent.length;
    host.delay = true;
    const token = {};
    const pending = find(a, pos(2, 7), token);
    await workerTurn();
    host.edit(b, "\n" + user);
    token.isCancellationRequested = cancel;
    host.replies.shift()();
    await workerTurn();
    if (!cancel) {
      host.edit(b, other);
      host.replies.shift()();
    }
    assert.equal(await pending, undefined);
    assert.equal(host.sent.slice(sent).filter(m => m.method === "textDocument/definition").length, cancel ? 1 : 2);
  }
});

test("navigation omits locations being reread from disk unless an open buffer wins", async t => {
  for (const overlay of [false, true]) {
    const a = doc(sourceUri, caller), b = doc(userUri, user);
    const host = await activate(t, {
      documents: overlay ? [a, b] : [a], files: new Map([[userUri, user]])
    });
    await host.indexing.closed.promise;
    const lines = async () => (await host.providers.get("definition")(a, pos(2, 7), {}))
      .map(item => item.range.start.line);
    assert.deepEqual(await lines(), [2]);
    const slow = Promise.withResolvers();
    host.files.set(userUri, slow.promise);
    const read = host.events.get("disk")(userUri);
    assert.deepEqual(await lines(), overlay ? [2] : []);
    slow.resolve("\n" + user);
    await read;
    assert.deepEqual(await lines(), overlay ? [2] : [3]);
  }
});

test("starting compiler reflection cannot drop an in-flight definition", async t => {
  const rootUri = Uri.file(resolve("/ws")).href;
  const a = doc(rootUri + "/main.cr", caller), b = doc(rootUri + "/user.cr", user);
  const host = await activate(t, { browser: false, trusted: true, folders: [rootUri], documents: [a, b] });
  await host.indexing.closed.promise;
  // The build removes the old expansion snapshot while F12 is in flight.
  const pending = host.providers.get("definition")(a, pos(2, 7), {});
  const ticket = host.checks.client.requestHost("beginExpansions", { rootUri });
  assert.equal((await pending)?.[0]?.uri.toString(), b.uri.toString());
  await ticket;
});

test("outlines survive unrelated edits but never changes to their own buffer", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const host = await activate(t, { documents: [a, b] });
  host.delay = true;
  const during = async action => {
    const pending = host.providers.get("symbols")(a, {});
    await new Promise(resolve => setImmediate(resolve));
    action();
    host.replies.shift()();
    return pending;
  };
  const outline = await during(() => host.edit(b, other));
  assert.equal(outline?.[0]?.name, "greet");
  assert.equal(await during(() => host.edit(a, caller + "\n")), undefined);
  assert.equal(await during(() => { a.isClosed = true; host.events.get("close")(a); }), undefined);
});

test("cancellation releases a request immediately, even with no worker reply", async t => {
  const a = doc(sourceUri, caller);
  const host = await activate(t, { documents: [a] });
  await host.indexing.closed.promise;
  const symbols = host.providers.get("symbols");
  const before = host.sent.length;
  assert.equal(await symbols(a, { isCancellationRequested: true }), undefined);
  assert.equal(host.sent.length, before);
  host.delay = true;
  let cancel, disposed = false;
  const token = { onCancellationRequested(f) {
    cancel = f;
    return { dispose() { disposed = true; } };
  } };
  const pending = symbols(a, token);
  token.isCancellationRequested = true;
  cancel?.();
  const wait = new Promise(resolve => setImmediate(() => resolve("waiting")));
  assert.equal(await Promise.race([pending, wait]), undefined);
  assert.ok(disposed);
  const signal = host.sent.at(-1).cancellation;
  assert.equal(Atomics.load(signal, 0), 1);
  host.replies.shift()();
  host.delay = false;
  assert.equal((await symbols(a, {}))[0].name, "greet");
});

test("non-Crystal documents, empty changes and reads after disposal have no side effects", async t => {
  const slow = Promise.withResolvers();
  const host = await activate(t, { files: new Map([[userUri, slow.promise]]) });
  const bad = { languageId: "other", getText: () => assert.fail("non-Crystal read") };
  host.events.get("open")(bad);
  host.events.get("change")({ document: bad, contentChanges: [{}] });
  host.events.get("close")(bad);
  host.events.get("save")(bad);
  host.events.get("change")({ document: doc(sourceUri, caller), contentChanges: [] });
  host.dispose();
  slow.resolve(user);
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(host.stopped);
  assert.deepEqual(host.sent.map(m => m.method ?? m.op), ["initialize", "initialized", "indexing"]);
  // Without this the server sends a flat list, which the outline can't show.
  const { documentSymbol } = host.sent[0].params.capabilities.textDocument;
  assert.equal(documentSymbol.hierarchicalDocumentSymbolSupport, true);
});

test("documents outside the workspace schemes, such as git: copies, are never synced", async t => {
  const host = await activate(t);
  await host.indexing.closed.promise;
  const before = host.sent.length;
  const copy = doc(sourceUri.replace(/^memfs:/, "git:") + "?ref=HEAD", caller);
  host.events.get("open")(copy);
  host.events.get("change")({ document: copy, contentChanges: [{ text: caller + "\n" }] });
  assert.equal(await host.providers.get("hover")(copy, pos(2, 9), {}), undefined);
  await host.providers.get("hints")(copy, span(0, 0, 0), {});
  host.events.get("close")(copy);
  await new Promise(resolve => setTimeout(resolve, 200));
  assert.deepEqual(host.sent.slice(before).map(m => m.method), []);
});

test("a failed WASM boot releases the worker and registers no providers", async t => {
  await assert.rejects(activate(t, { wasm: Uint8Array.of(0) }), /WebAssembly/);
});

test("concurrent replies are matched by ID, and disposal releases outstanding requests", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const host = await activate(t, { documents: [a, b] });
  await host.indexing.closed.promise;
  host.delay = true;
  const targets = host.providers.get("definition")(a, pos(2, 8), {});
  const hover = host.providers.get("hover")(a, pos(2, 8), {});
  const symbols = host.providers.get("symbols")(b, {});
  await new Promise(resolve => setImmediate(resolve));
  host.replies[1]();
  assert.equal((await hover).contents.value, "def ready? : Bool");
  host.replies[0]();
  assert.equal((await targets)[0].uri.toString(), userUri);
  host.dispose();
  await assert.rejects(symbols, /Microlite stopped/);
  host.replies[2]();
});

test("fast queries stay quiet and slow reference searches clear on completion or cancellation", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const host = await activate(t, { documents: [a, b] });
  await host.indexing.closed.promise;
  const search = (token = {}) => host.providers.get("references")(a, pos(2, 9), { includeDeclaration: true }, token);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  assert.equal((await search()).length, 2);
  t.mock.timers.tick(1000);
  assert.equal(host.shown, 0);

  host.delay = true;
  const slow = search();
  let cancel;
  const other = search({ onCancellationRequested(fn) { cancel = fn; } });
  await new Promise(resolve => setImmediate(resolve));
  t.mock.timers.tick(90);
  assert.equal(host.shown, 0);
  t.mock.timers.tick(100);
  assert.match(host.activity.at(-1).message, /~spin.*Microlite.*Finding references/);
  cancel();
  assert.equal(await other, undefined);
  assert.match(host.activity.at(-1).message, /Finding references/);
  host.replies[0]();
  assert.equal((await slow).length, 2);
  assert.equal(host.activity.length, 0);
  host.replies[1]();
  t.mock.timers.tick(1000);
  assert.equal(host.activity.length, 0);
});

test("cancelling a slow implementation lookup dismisses progress and discards its late reply", async t => {
  const a = doc(sourceUri, caller);
  const host = await activate(t, { documents: [a] });
  await host.indexing.closed.promise;
  t.mock.timers.enable({ apis: ["setTimeout"] });
  host.delay = true;
  let cancel;
  const jump = host.providers.get("implementation")(a, pos(2, 9), {
    onCancellationRequested(fn) { cancel = fn; }
  });
  await new Promise(resolve => setImmediate(resolve));
  t.mock.timers.tick(200);
  assert.match(host.activity.at(-1).message, /Finding implementations/);
  cancel();
  assert.equal(await jump, undefined);
  host.replies.shift()();
  assert.equal(host.activity.length, 0);
});

test("slow initial analysis shows after indexing and clears if the worker fails", async t => {
  const a = doc(sourceUri, caller);
  const host = await activate(t, { documents: [a] });
  await host.indexing.closed.promise;
  t.mock.timers.enable({ apis: ["setTimeout"] });
  host.delay = true;
  const jump = host.providers.get("definition")(a, pos(2, 9), {});
  t.mock.timers.tick(200);
  assert.match(host.activity.at(-1).message, /~spin.*Microlite.*Finding definition/);
  host.failWorker();
  await assert.rejects(jump, /worker failed/);
  assert.equal(host.activity.length, 0);
});

test("one status item combines both scans and advances only after worker replies", async t => {
  const project = Promise.withResolvers(), sdk = Promise.withResolvers();
  const files = new Map(Array.from({ length: 8 }, (_, i) => [workspaceUri + "/" + i + ".cr", project.promise]));
  const names = Array.from({ length: 8 }, (_, i) => "file" + i + ".cr");
  for (const name of names) files.set(new URL("stdlib/" + name, root).href, sdk.promise);
  const host = await activate(t, { files, manifest: ["", "", ...names] });
  const status = host.indexing;
  // Searches are answered from what is indexed so far.
  assert.ok(Array.isArray(await host.providers.get("workspace")("User", {})));
  assert.equal(status.visible, true);
  assert.match(status.text, /~spin.*Microlite.*Indexing… 0%$/);
  host.delay = true;
  project.resolve(user);
  await new Promise(resolve => setImmediate(resolve));
  assert.match(status.text, /0%$/);
  host.replies.shift()();
  await new Promise(resolve => setImmediate(resolve));
  assert.match(status.text, /50%$/);
  assert.equal(status.visible, true);
  assert.equal(status.tooltip, "Workspace · 8 / 8\nStandard library · 0 / 8");
  sdk.resolve(user);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(status.visible, true);
  assert.match(status.text, /50%$/);
  host.delay = false;
  host.replies.shift()();
  await status.closed.promise;
  assert.equal(status.visible, false);
  assert.match(status.text, /100%$/);
  assert.equal(status.disposed, true);
});

test("desktop reports counts while discovering the SDK and closes after the workspace finishes", { timeout: 5000 }, async t => {
  const sdk = workspaceUri + "/sdk", pending = Promise.withResolvers();
  const files = new Map([
    [workspaceUri + "/.microlite.json", '{"stdlibPath":"sdk"}'],
    [sdk + "/string.cr", "class String; end"],
    [userUri, user]
  ]);
  const host = await activate(t, {
    browser: false, trusted: true, files, manifest: ["string.cr"], tree: new Map([[sdk, pending.promise]])
  });
  const status = host.indexing;
  await status.counted.promise;
  assert.equal(status.visible, true);
  assert.match(status.text, /Indexing… 1 file$/);
  pending.resolve([["string.cr", 1]]);
  await status.closed.promise;
  assert.equal(status.visible, false);
  assert.match(status.text, /100%$/);
});

test("worker failure clears the indicator even during an outstanding read", async t => {
  const slow = Promise.withResolvers();
  const host = await activate(t, { files: new Map([[userUri, slow.promise]]) });
  assert.equal(host.indexing.visible, true);
  const query = host.providers.get("workspace")("User", {});
  host.failWorker();
  assert.equal(host.indexing.disposed, true);
  await assert.rejects(query, /worker failed/);
  slow.resolve(user);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.indexing.visible, false);
});

test("no work leaves no spinner, and later edits never restart the initial scan", async t => {
  const host = await activate(t);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.indexing.disposed, true);
  host.files.set(userUri, user);
  await host.events.get("create")(userUri);
  assert.equal(host.indexing.visible, false);
});

test("project queries are answered during indexing and inlay hints refresh after it", async t => {
  const a = doc(sourceUri, caller);
  const slow = Promise.withResolvers();
  const files = new Map(Array.from({ length: 8 }, (_, i) => [workspaceUri + "/lib/" + i + ".cr", slow.promise]));
  files.set(userUri, user);
  const host = await activate(t, { documents: [a], files });
  const { providers } = host;
  host.configure("inlayHints.enabled", true);
  assert.equal(host.indexing.visible, true);
  // Everything is sent at once and answered from what is indexed so far.
  const results = await Promise.all([
    ...["hover", "definition", "typeDefinition", "implementation", "completion", "signature", "highlights"]
      .map(key => providers.get(key)(a, pos(2, 8), {})),
    providers.get("references")(a, pos(2, 8), { includeDeclaration: true }, {}),
    providers.get("hints")(a, span(2, 0, 13), {}),
    providers.get("links")(a, {}),
    providers.get("workspace")("User", {})
  ]);
  assert.equal(host.indexing.visible, true);
  for (const method of ["hover", "definition", "references", "inlayHint", "documentLink"]) {
    assert.ok(host.sent.some(m => m.method === "textDocument/" + method), method);
  }
  assert.ok(host.sent.some(m => m.method === "workspace/symbol"));
  assert.equal(results.length, 11);
  assert.equal(results[4].isIncomplete, true);
  // When indexing finishes, visible hints are requested again.
  const before = host.refreshes;
  slow.resolve("class Dependency\nend");
  await host.indexing.closed.promise;
  assert.ok(host.refreshes > before);
  assert.equal((await providers.get("hover")(a, pos(2, 8), {})).contents.value, "def ready? : Bool");
  assert.ok((await providers.get("workspace")("User", {})).some(s => s.name === "User"));
});

test("a save during indexing releases queries without waiting for the old disk read", async t => {
  const scan = Promise.withResolvers();
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const host = await activate(t, { documents: [a, b], files: new Map([[userUri, scan.promise]]) });
  const query = host.providers.get("hover")(a, pos(2, 8), {});
  host.events.get("save")(b);
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(host.indexing.disposed);
  assert.equal((await query).contents.value, "def ready? : Bool");
  scan.resolve(other);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.sent.filter(m => m.op === "file").length, 1);
});

test("cancelled requests are not sent and edits or closes discard pending answers", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const host = await activate(t, { documents: [a, b] });
  host.delay = true;
  const before = host.sent.length;
  assert.equal(await host.providers.get("hover")(a, pos(2, 8), { isCancellationRequested: true }), undefined);
  assert.ok(!host.sent.slice(before).some(m => m.method === "textDocument/hover"));
  const changed = host.providers.get("definition")(a, pos(2, 8), {});
  const closed = host.providers.get("links")(b, {});
  await new Promise(resolve => setImmediate(resolve));
  host.edit(a, caller.replace("ready?", "other?"));
  b.isClosed = true;
  host.events.get("close")(b);
  host.delay = false;
  while (host.replies.length) host.replies.shift()();
  assert.deepEqual(await Promise.all([changed, closed]), [undefined, undefined]);
  // A request made after the edit is still sent.
  await host.providers.get("hover")(a, pos(2, 8), {});
  assert.ok(host.sent.some(m => m.method === "textDocument/hover"));
});

test("only .microlite.json in each workspace root supplies entrypoint and build flags", async t => {
  const otherRoot = "memfs://editor/alternate";
  const macroEnv = { MODE: "fast", MISSING: null };
  const compilerConstants = { LLVM_VERSION: "18.1.8", BUILD_COMMIT: null };
  const config = { entrypoints: [{ path: "boot/custom.cr", flags: ["editor"], compilerConstants, macroEnv }] };
  const files = new Map([
    [workspaceUri + "/.microlite.json", JSON.stringify({ ...config, ignored: true })],
    [workspaceUri + "/microlite.json", '{"entrypoints":[{"path":"wrong.cr"}]}'],
    [otherRoot + "/.microlite.json", '{"entrypoints":[{"name":"other","path":"other.cr","crystalVersion":"1.16.0-dev.1+abc"}]}']
  ]);
  const main = doc(sourceUri, "def greet(user : User)\n  user.ready?\nend\n");
  const entry = doc(workspaceUri + "/boot/custom.cr",
    '{% if flag?(:editor) %}\n  require "../user"\n{% end %}\nrequire "../main"\n');
  const host = await activate(t, {
    folders: [workspaceUri, otherRoot], files, documents: [main, entry, doc(userUri, user)]
  });
  assert.deepEqual(host.sent[0].params.workspaceFolders, [
    { name: "files0", uri: workspaceUri, microlite: {
      entrypoints: [{ name: "boot/custom.cr", path: "boot/custom.cr", flags: ["editor"], compilerConstants, macroEnv }],
      activeEntrypoint: "boot/custom.cr"
    } },
    { name: "files1", uri: otherRoot, microlite: {
      entrypoints: [{ name: "other", path: "other.cr", crystalVersion: "1.16.0-dev.1+abc" }],
      activeEntrypoint: "other"
    } }
  ]);
  assert.ok(!host.reads.includes(workspaceUri + "/microlite.json"));
  const [definition] = await host.providers.get("definition")(main, pos(1, 9), {});
  assert.equal(definition.uri.toString(), userUri);
});

const checkString = 'def check(q : String)\n  q.starts_with?("abc")\nend\n';

test("a trusted workspace walks one configured SDK including compiler and platform sources", async t => {
  const sdk = workspaceUri + "/crystal%20sdk/src";
  const tree = new Map([
    [sdk, [["string.cr", 1], ["string", 2], ["compiler", 2], ["lib_c", 2], ["new.cr", 1],
      ["loop", 66], ["link.cr", 65], ["ignored.md", 1]]],
    [sdk + "/string", [["builder.cr", 1]]],
    [sdk + "/compiler", [["ast.cr", 1]]],
    [sdk + "/lib_c", [["windows", 2]]],
    [sdk + "/lib_c/windows", [["sys.cr", 1]]]
  ]);
  const files = new Map([
    [workspaceUri + "/.microlite.json", '{"stdlibPath":"crystal sdk/src"}'],
    ["memfs://editor/second/.microlite.json", '{"stdlibPath":"/other"}'],
    [sdk + "/string.cr", "class String\n  def starts_with?(value); end\nend\n"],
    [sdk + "/string/builder.cr", "class String::Builder\nend\n"],
    [sdk + "/compiler/ast.cr", "class AST\nend\n"],
    [sdk + "/lib_c/windows/sys.cr", "lib LibC\nend\n"],
    [sdk + "/new.cr", "class New\nend\n"]
  ]);
  const main = doc(sourceUri, checkString);
  const host = await activate(t, {
    folders: [workspaceUri, "memfs://editor/second"], trusted: true, files, tree, documents: [main],
    manifest: ["string.cr", "missing.cr", "string/builder.cr", "", "bundle-only.cr"]
  });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(host.probes, [sdk + "/string.cr"]);
  assert.deepEqual(host.directories.sort(), [...tree.keys()].sort());
  const sources = host.sent.filter(m => m.op === "stdlib");
  assert.ok(sources.every(m => m.params.rootUri === sdk));
  assert.deepEqual(sources.map(m => m.params.uri).sort(), [...files.keys()].filter(f => f.endsWith(".cr")).sort());
  assert.ok(!host.reads.some(f => /link\.cr|ignored\.md|bundle-only\.cr/.test(f)));
  assert.ok(!host.sent.some(m => m.op === "file"), "duplicate workspace scan of SDK");
  const [definition] = await host.providers.get("definition")(main, pos(1, 6), {});
  assert.equal(definition.uri.toString(), sdk + "/string.cr");
});

test("workspace snapshots reuse saved declarations and respect unsaved buffers", async t => {
  const storageUri = uri("memfs://editor/workspaceStorage");
  const path = Uri.joinPath(storageUri, "index.bin").toString();
  const graph = Uri.joinPath(storageUri, "graph.bin").toString();
  const files = new Map([[sourceUri, caller], [userUri, user]]);
  const main = doc(sourceUri, caller);
  async function open(trusted, ...documents) {
    const host = await activate(t, { trusted, files, storageUri, documents: [main, ...documents] });
    await host.indexing.closed.promise;
    const hits = await host.providers.get("definition")(main, pos(2, 8), {});
    // Graph snapshots are delivered after the query response.
    await host.providers.get("definition")(main, pos(2, 8), {});
    host.dispose();
    return hits.map(hit => hit.uri.toString());
  }
  assert.deepEqual(await open(false), [userUri]);
  assert.ok(!files.has(path));
  assert.ok(!files.has(graph));
  assert.deepEqual(await open(true, doc(userUri, other)), []);
  const snapshot = files.get(path);
  assert.ok(snapshot instanceof Uint8Array && snapshot.length);
  assert.deepEqual(await open(true), [userUri]);
  assert.equal(files.get(path), snapshot);
  const saved = files.get(graph);
  assert.ok(saved instanceof Uint8Array && saved.length);
  assert.deepEqual(await open(true), [userUri]);
  assert.equal(files.get(graph), saved);
  files.set(userUri, other);
  assert.deepEqual(await open(true), []);
  assert.notDeepEqual(files.get(path), snapshot);
  files.delete(userUri);
  assert.deepEqual(await open(true), []);
});

test("later references extend the saved graph even when the first write is delayed", async t => {
  const storageUri = uri("memfs://editor/workspaceStorage");
  const graph = Uri.joinPath(storageUri, "graph.bin").toString();
  const files = new Map([
    [userUri, user], [sourceUri, caller],
    [workspaceUri + "/spec/user_spec.cr", 'require "../user"\nUser.new.ready?']
  ]);
  const main = doc(userUri, user);
  const gate = Promise.withResolvers(), writes = [];
  const host = await activate(t, {
    trusted: true, files, storageUri, documents: [main],
    onWrite(path, bytes) {
      if (path !== graph) return;
      writes.push(bytes);
      if (writes.length === 1) return gate.promise;
    }
  });
  await host.indexing.closed.promise;
  await host.providers.get("definition")(main, pos(2, 8), {});
  const hits = await host.providers.get("references")(main, pos(2, 8), { includeDeclaration: true }, {});
  assert.ok(hits.some(hit => hit.uri.toString().endsWith("user_spec.cr")));
  await workerTurn();
  assert.equal(writes.length, 1);
  gate.resolve();
  await workerTurn();
  assert.ok(writes.length >= 2);
  assert.ok(writes.at(-1).length > writes[0].length);
  assert.equal(files.get(graph), writes.at(-1));
});

test("installed SDK indexes persist across activations and refresh changed sources", async t => {
  const sdk = workspaceUri + "/sdk";
  const globalStorageUri = uri("memfs://editor/storage");
  const path = Uri.joinPath(globalStorageUri, "stdlib.bin").toString();
  const files = new Map([
    [workspaceUri + "/.microlite.json", '{"stdlibPath":"sdk"}'],
    [sdk + "/string.cr", "class String; def starts_with?(value); end; end"]
  ]);
  const main = doc(sourceUri, checkString);
  async function open() {
    const host = await activate(t, {
      trusted: true, files, globalStorageUri, documents: [main], manifest: ["string.cr"]
    });
    await host.indexing.closed.promise;
    const hits = await host.providers.get("definition")(main, pos(1, 6), {});
    host.dispose();
    return hits.map(hit => hit.uri.toString());
  }
  assert.deepEqual(await open(), [sdk + "/string.cr"]);
  const snapshot = files.get(path);
  assert.ok(snapshot instanceof Uint8Array && snapshot.length);
  assert.deepEqual(await open(), [sdk + "/string.cr"]);
  assert.equal(files.get(path), snapshot, "a cache hit should not rewrite the file");
  files.set(sdk + "/string.cr", "class String; end");
  assert.deepEqual(await open(), []);
  assert.notDeepEqual(files.get(path), snapshot);
});

test("the bundle reads one batch ahead while the worker indexes the current batch", async t => {
  const sdk = new URL("stdlib", root).href;
  const slow = Promise.withResolvers();
  const rest = Array.from({ length: 17 }, (_, i) => "lib/" + i + ".cr");
  const files = new Map(rest.map(name => [sdk + "/" + name, slow.promise]));
  files.set(sdk + "/core.cr", "class Core\nend\n");
  const a = doc(sourceUri, caller);
  const host = await activate(t, {
    files, manifest: ["core.cr", "", ...rest], documents: [a, doc(userUri, user)]
  });
  const indexed = () => host.sent.filter(m => m.op === "stdlib");
  assert.deepEqual(indexed().map(m => m.params.uri), [sdk + "/core.cr"]);
  assert.ok(host.sent.indexOf(indexed()[0]) < host.sent.findIndex(m => m.method === "textDocument/didOpen"));
  // Queries don't wait for the background batches.
  assert.equal((await host.providers.get("hover")(a, pos(2, 8), {})).contents.value, "def ready? : Bool");
  host.delay = true;
  slow.resolve("class Lib\nend\n");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(indexed().length, 9);
  assert.equal(host.reads.filter(f => f.startsWith(sdk + "/lib/")).length, 16);
  assert.equal(host.sent.at(-1).op, "barrier");
  host.delay = false;
  host.replies.shift()();
  await host.indexing.closed.promise;
  assert.equal(indexed().length, 18);
  assert.ok(indexed().every(m => m.params.rootUri === sdk));
  assert.equal(host.sent.filter(m => m.op === "barrier").length, 3);
  assert.deepEqual(host.directories, []);
});

test("disposal cancels SDK traversal even with a directory read outstanding", async t => {
  const sdk = workspaceUri + "/sdk";
  const slow = Promise.withResolvers();
  const files = new Map([
    [workspaceUri + "/.microlite.json", '{"stdlibPath":"sdk"}'],
    [sdk + "/string.cr", "class String\nend\n"]
  ]);
  const host = await activate(t, {
    trusted: true, files, manifest: ["string.cr"], tree: new Map([[sdk, slow.promise]])
  });
  assert.deepEqual(host.directories, [sdk]);
  const count = host.sent.length;
  assert.equal(host.indexing.visible, true);
  host.dispose();
  assert.equal(host.indexing.disposed, true);
  slow.resolve([["late.cr", 1], ["nested", 2]]);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(host.directories, [sdk]);
  assert.ok(!host.reads.includes(sdk + "/late.cr"));
  assert.equal(host.sent.length, count);
});

test("only a trusted local desktop host probes installed Crystal paths", async t => {
  const directory = resolve("/local/crystal/src");
  const sdk = pathToFileURL(resolve(directory, "string.cr")).href;
  const options = {
    browser: false, trusted: true, folders: ["file:///workspace"],
    env: { CRYSTAL_PATH: "./lib" + delimiter + directory }, manifest: ["string.cr"],
    files: new Map([[sdk, "class String\n  def starts_with?(str); end\nend\n"]])
  };
  const main = doc("file:///workspace/main.cr", checkString);
  const host = await activate(t, { ...options, documents: [main] });
  assert.deepEqual(host.probes, [sdk]);
  const [definition] = await host.providers.get("definition")(main, pos(1, 6), {});
  assert.equal(definition.uri.toString(), sdk);
  for (const overrides of [{ trusted: false }, { browser: true }, { remoteName: "ssh-remote" }]) {
    const isolated = await activate(t, { ...options, ...overrides, manifest: [] });
    assert.deepEqual(isolated.probes, []);
  }
});

for (const browser of [true, false]) {
  test((browser ? "untrusted web" : "desktop with a missing SDK") + " navigates to packaged String", async t => {
    const folder = browser ? workspaceUri : "file:///workspace";
    const main = doc(folder + "/main.cr", checkString);
    const files = new Map([[folder + "/.microlite.json", '{"stdlibPath":"/missing-sdk"}']]);
    const host = await activate(t, {
      browser, trusted: !browser, folders: [folder], documents: [main], files, manifest: null
    });
    assert.deepEqual(host.probes, browser ? [] : [pathToFileURL("/missing-sdk/string.cr").href]);
    const location = new URL("stdlib/string.cr", root).href;
    assert.ok(host.reads.includes(location));
    const defs = await host.providers.get("definition")(main, pos(1, 7), {});
    assert.equal(defs.length, 1);
    const lines = (await readFile(new URL(location), "utf8")).split("\n");
    for (const d of defs) {
      assert.equal(d.uri.toString(), location);
      const { start, end } = d.range;
      assert.equal(lines[start.line].slice(start.character, end.character), "starts_with?");
    }
    assert.ok((await host.labels(main, pos(1, 8))).includes("starts_with?"));
  });
}

test("compiler discovery uses a trusted absolute executable and a neutral cwd", async t => {
  const project = resolve("/project"), bin = resolve("/opt/secure/bin");
  const linked = resolve("/aliased"), redirected = resolve("/linked-bin");
  const name = process.platform === "win32" ? "crystal.exe" : "crystal";
  const sdk = resolve("/sdk/src");
  const location = Uri.file(resolve(sdk, "string.cr")).href;
  const host = await activate(t, {
    browser: false, trusted: true, folders: [Uri.file(project).href],
    env: { PATH: [".", "bin", project, resolve(project, "bin"), linked, redirected, bin].join(delimiter) },
    links: new Map([[linked, project], [resolve(redirected, name), resolve(project, name)]]),
    compilerOutput: ["lib", resolve("/not-a-crystal-sdk"), sdk].join(delimiter) + "\n",
    files: new Map([[location, "class String\nend\n"]]), manifest: ["string.cr"]
  });
  assert.equal(host.executions.length, 1);
  const [{ file, args, options }] = host.executions;
  assert.equal(file, resolve(bin, name));
  assert.deepEqual(args, ["env", "CRYSTAL_PATH"]);
  assert.equal(options.shell, false);
  assert.equal(options.cwd, parse(bin).root);
  assert.ok(options.timeout > 0 && options.timeout <= 1500);
  assert.ok(!options.env.PATH.split(delimiter).includes(project));
  assert.deepEqual(host.probes, [Uri.file(resolve("/not-a-crystal-sdk/string.cr")).href, location]);
  assert.ok(host.reads.includes(location));
});

test("explicit SDKs, web, remote and untrusted workspaces never launch a compiler", async t => {
  const folder = Uri.file(resolve("/workspace")).href;
  const env = { PATH: resolve("/vendor/bin") };
  const options = { browser: false, trusted: true, folders: [folder], env };
  for (const override of [
    { trusted: false }, { browser: true }, { remoteName: "ssh-remote" }, { folders: [workspaceUri] },
    { env: { ...env, MICROLITE_STDLIB_PATH: resolve("/opt/custom") } },
    { files: new Map([[folder + "/.microlite.json", '{"stdlibPath":"custom"}']]) }
  ]) {
    const host = await activate(t, { ...options, ...override });
    assert.deepEqual(host.executions, []);
  }
  const host = await activate(t, {
    ...options, env: { ...env, MICROLITE_STDLIB_PATH: resolve("/opt/custom") },
    files: new Map([[folder + "/.microlite.json", '{"stdlibPath":"custom"}']])
  });
  assert.deepEqual(host.probes, [folder + "/custom/string.cr"]);
});

test("a timed-out compiler falls back to packaged sources without using partial output", async t => {
  const host = await activate(t, {
    browser: false, trusted: true, folders: [Uri.file(resolve("/workspace")).href],
    env: { PATH: resolve("/vendor/bin") }, compilerError: new Error("timed out"),
    compilerOutput: resolve("/partial"), manifest: ["string.cr"]
  });
  assert.equal(host.executions.length, 1);
  assert.ok(!host.probes.includes(Uri.file(resolve("/partial/string.cr")).href));
  assert.ok(host.reads.includes(new URL("stdlib/string.cr", root).href));
});

test("ECR activation and syntax share the existing Crystal and HTML grammar scopes", async () => {
  const manifest = JSON.parse(await readFile(new URL("package.json", root), "utf8"));
  assert.ok(manifest.activationEvents.includes("onLanguage:html.ecr"));
  assert.ok(manifest.activationEvents.includes("onLanguage:ecr"));
  const language = manifest.contributes.languages.find(l => l.id === "html.ecr");
  assert.ok(language.extensions.includes(".ecr"));
  const syntax = manifest.contributes.grammars.find(g => g.language === language.id);
  const grammar = JSON.parse(await readFile(new URL(syntax.path, root), "utf8"));
  assert.equal(syntax.scopeName, grammar.scopeName);
  assert.equal(grammar.patterns[0].include, "text.html.basic");
  assert.ok(Object.values(grammar.injections)[0].patterns.some(p => p.include === "#tags"));
  for (const tag of grammar.repository.tags.patterns) {
    assert.equal(syntax.embeddedLanguages[tag.contentName], "crystal");
    // Crystal is retokenized up to the delimiter, and a pattern include lets VS Code load it.
    assert.ok(tag.patterns.some(p => p.captures?.[1]?.patterns?.some(q => q.include === "source.crystal")));
    assert.ok(tag.patterns.some(p => p.patterns?.some(q => q.include === "source.crystal")));
  }
});

test("ECR.render preserves generic and nilable array types through indexed template expressions", async t => {
  const entry = workspaceUri + "/src/entrypoint.cr";
  const source = [
    'require "ecr"', "module Weather", "  struct Hour", "    def time : Time", "      Time.utc",
    "    end", "  end", "end",
    "def show(hours : Array(Weather::Hour), hour_attrs : Array(String?), i : Int32)",
    '  ECR.render("views/forecast.ecr")', "end"
  ];
  const lines = [
    "🌗 <% hour_attributes = hour_attrs[i] %>",
    "<span><%= hour_attributes %></span>",
    "<time><%= hours[i].time %></time>"
  ];
  const view = doc(Uri.parse(workspaceUri + "/views/forecast.ecr"), lines.join("\r\n"), "html.ecr");
  const host = await activate(t, { documents: [doc(entry, source.join("\n")), view], manifest: null });
  assert.ok(host.reads.includes(new URL("stdlib/array.cr", root).href));
  const at = (provider, line, column) => host.providers.get(provider)(view, pos(line, column), {});
  for (const [line, name, signature] of [
    [2, "hours", "hours : Array(Weather::Hour)"],
    [0, "hour_attrs", "hour_attrs : Array(String?)"],
    [0, "i", "i : Int32"],
    [1, "hour_attributes", "hour_attributes : String?"],
    [2, "time", "def time : Time"]
  ]) {
    const start = name === "i" ? lines[line].indexOf("[i]") + 1 : lines[line].lastIndexOf(name, lines[line].indexOf("%>"));
    const hover = await at("hover", line, start);
    assert.equal(hover?.contents.value, signature, name);
    assert.deepEqual(structuredClone(hover.range), span(line, start, start + name.length));
  }
  const [method] = await at("definition", 2, lines[2].indexOf(".time") + 1);
  assert.equal(method.uri.toString(), entry);
  assert.deepEqual(structuredClone(method.range), span(3, 8, 12));
  const [binding] = await at("definition", 1, lines[1].indexOf("hour_attributes"));
  assert.equal(binding.uri.toString(), view.uri.toString());
  assert.deepEqual(structuredClone(binding.range), span(0, lines[0].indexOf("hour_attributes"), lines[0].indexOf(" =")));
  host.configure("inlayHints.enabled", true);
  const hints = await host.providers.get("hints")(view, span(0, 0, lines[0].length), {});
  assert.deepEqual(hints.map(h => [h.position.character, h.label, h.kind]), [[lines[0].indexOf(" ="), ": String?", 1]]);
});

test("ECR.render resolves enum predicates and Float64 rounding on indexed getters", async t => {
  const entry = workspaceUri + "/src/entrypoint.cr";
  const source = [
    'require "ecr"', "module Weather", "  struct Hour", "    getter wind_direction : Float64", "  end", "end",
    "enum MeasurementSystem", "  Metric = 1", "  Imperial = 2", "end",
    "def show(hours : Array(Weather::Hour), i : Int32, measurement_system : MeasurementSystem)",
    '  ECR.render("src/svg/weather.ecr")', "end"
  ];
  const lines = [
    "🌗 <% if measurement_system.imperial? %>",
    '<g data-angle="<%= hours[i].wind_direction.round.to_i %>"></g>',
    "<%= (Math.max(hours[i].wind_direction - 1.0, 1.0) * 1.5).round(1) %>",
    "<% end %>"
  ];
  const view = doc(Uri.parse(workspaceUri + "/src/svg/weather.ecr"), lines.join("\r\n"), "html.ecr");
  const host = await activate(t, { documents: [doc(entry, source.join("\n")), view], manifest: null });
  await host.indexing.closed.promise;
  const number = new URL("stdlib/number.cr", root);
  const sdk = (await readFile(number, "utf8")).split("\n");
  const round = "def round(mode : RoundingMode = :ties_even) : self";
  const overload = sdk.findIndex(s => s.trim() === round);
  const digits = sdk.findIndex(s => s.trim().startsWith("def round(digits : Number"));
  const primitives = new URL("stdlib/primitives.cr", root);
  const conversions = (await readFile(primitives, "utf8")).split("\n");
  const key = conversions.findIndex(s => s.includes("to_i: Int32"));
  assert.ok(overload >= 0 && digits >= 0 && key >= 0);
  const col = conversions[key].indexOf("to_i:");
  for (const [line, name, signature, uri, range] of [
    [0, "imperial?", "def imperial? : Bool", entry, span(8, 2, 10)],
    [1, "wind_direction", "def wind_direction : Float64", entry, span(3, 11, 25)],
    [1, "round", round, number.href, span(overload, 6, 11)],
    [1, "to_i", "def to_i : Int32", primitives.href, span(key, col, col + 4)],
    [2, "round", sdk[digits].trim() + " : Float64", number.href, span(digits, 6, 11)]
  ]) {
    await t.test(signature, async () => {
      const column = lines[line].indexOf(name);
      const at = provider => host.providers.get(provider)(view, pos(line, column + 1), {});
      const targets = await at("definition");
      assert.deepEqual(targets.map(d => [d.uri.toString(), structuredClone(d.range)]), [[uri, range]]);
      const hover = await at("hover");
      const value = hover.contents.value;
      assert.equal(/^```crystal\n([\s\S]+?)\n```/.exec(value)?.[1] ?? value, signature);
      const token = span(line, column, column + name.length);
      assert.deepEqual(structuredClone(hover.range), token);
      const items = await host.providers.get("completion")(view, pos(line, column + name.length - 1), {});
      const matches = items.filter(item => completionLabel(item) === name);
      assert.deepEqual(matches.map(item => [item.insertText, structuredClone(item.range)]), [[name, token]]);
    });
  }
});

for (const [file, language, browser] of [
  [workspaceUri + "/show.ecr", "html.ecr", true],
  [workspaceUri + "/show.html", "html.ecr", true],
  [workspaceUri + "/show.html.ecr", "html", false],
  ["untitled:Template", "ecr", true]
]) {
  test("Crystal providers keep ECR positions and ignore markup for " + language, async t => {
    const lines = [
      "<% module Store; class User; def search(q : String); true; end; end; end %>",
      "<% person = Store::User.new %>",
      '🌗 <b><%= person.search("🔍") %></b> person.search("x")',
      '<%% person.search("x") %> <%# person.search("x") %>'
    ];
    const template = doc(Uri.parse(file), lines.join("\r\n"), language);
    const host = await activate(t, { browser, documents: [template] });
    const { providers } = host;
    if (browser) {
      const opened = host.sent.find(m => m.method === "textDocument/didOpen").params.textDocument;
      assert.equal(opened.languageId, "html.ecr");
      assert.equal(opened.text, template.getText());
    }
    const name = lines[2].indexOf("search"), quote = lines[2].indexOf('"');
    const [decl] = await providers.get("definition")(template, pos(2, name + 2), {});
    assert.equal(decl.uri.toString(), file);
    assert.equal(decl.range.start.line, 0);
    assert.equal(decl.range.start.character, lines[0].indexOf("search"));
    const hover = await providers.get("hover")(template, pos(2, name), {});
    assert.deepEqual(structuredClone(hover.range), span(2, name, name + 6));
    const help = await providers.get("signature")(template, pos(2, quote), {});
    assert.equal(help.signatures[0].parameters[0].label, "q : String");
    host.configure("inlayHints.enabled", true);
    const hints = await providers.get("hints")(template, span(2, 0, lines[2].length), {});
    assert.deepEqual(hints.map(h => [h.position.character, h.label]), [[quote, "q:"]]);
    const symbols = await providers.get("symbols")(template, {});
    assert.deepEqual(symbols.map(s => s.name), ["Store"]);
    for (const [line, col] of [
      [2, lines[2].lastIndexOf("search")], [3, lines[3].indexOf("search")], [3, lines[3].lastIndexOf("search")]
    ]) {
      assert.deepEqual(await host.labels(template, pos(line, col)), []);
      assert.deepEqual(await providers.get("definition")(template, pos(line, col), {}), []);
      assert.equal(await providers.get("hover")(template, pos(line, col), {}), undefined);
      assert.equal(await providers.get("signature")(template, pos(line, col + 7), {}), undefined);
    }
    const overlay = '🌗 <% title = "entry" %> title = 1 <%# hidden = 2 %>';
    host.edit(template, overlay);
    const types = await providers.get("hints")(template, span(0, 0, overlay.length), {});
    assert.deepEqual(types.map(h => [h.position.character, h.label, h.kind]), [[overlay.indexOf(" ="), ": String", 1]]);
    for (const [expr, label] of [["person.", "search"], ["Store::", "User"]]) {
      const left = "💡 <%-= " + expr;
      host.edit(template, lines.slice(0, 2).concat(left + " -%>").join("\r\n"));
      const items = await providers.get("completion")(template, pos(2, left.length), {});
      const item = items.find(item => completionLabel(item) === label);
      assert.ok(item, expr);
      assert.deepEqual(structuredClone(item.range), span(2, left.length, left.length));
    }
    host.events.get("save")(template);
    host.events.get("close")(template);
    if (browser) {
      const saved = host.sent.find(m => m.op === "file").params;
      assert.equal(saved.text, template.getText());
      assert.equal(saved.languageId, "html.ecr");
      assert.equal(host.sent.at(-1).method, "textDocument/didClose");
    }
  });
}

test("nodoc completion respects nested shards and unsaved overrides in the WASM worker", async t => {
  const shard = workspaceUri + "/packages/account";
  const manifest = shard + "/shard.yml";
  const model = shard + "/src/user.cr";
  const library = [
    "class User", "  # :nodoc:", "  def ready?; end", "  # :nodoc:", "  def hidden; end",
    "  def visible; end", "end"
  ].join("\n");
  const source = caller.replace("./user", "./packages/account/src/user");
  const a = doc(sourceUri, source);
  const spec = doc(shard + "/spec/main.cr", caller.replace("./user", "../src/user"));
  const files = new Map([[manifest, "name: account"], [model, library]]);
  const host = await activate(t, { documents: [a, spec], files });
  await host.indexing.closed.promise;
  assert.deepEqual(await host.labels(a), ["visible"]);
  assert.deepEqual((await host.labels(spec)).sort(), ["hidden", "ready?", "visible"]);
  assert.ok(!host.reads.includes(manifest));
  assert.equal((await host.providers.get("definition")(a, pos(2, 9), {}))[0].uri.toString(), model);
  host.edit(a, source + "class User\n  # :nodoc:\n  def ready?; end\n  # :nodoc:\n  def own; end\nend\n");
  assert.deepEqual((await host.labels(a)).sort(), ["own", "ready?", "visible"]);
  host.edit(a, source);
  await host.events.get("delete")(manifest);
  assert.deepEqual((await host.labels(a)).sort(), ["hidden", "ready?", "visible"]);
  await host.events.get("create")(manifest);
  assert.deepEqual(await host.labels(a), ["visible"]);
});

test("require completion replaces the path and leaves exactly one closing quote", async t => {
  const main = doc(sourceUri, "");
  const host = await activate(t, { documents: [main, doc(userUri, user)] });
  await host.indexing.closed.promise;
  for (const suffix of ['"', ""]) {
    const before = 'require "./us';
    const line = before + suffix;
    host.edit(main, line);
    const items = await host.providers.get("completion")(main, pos(0, before.length), {});
    const choice = items.find(item => completionLabel(item) === "./user");
    assert.ok(choice, line);
    assert.equal(choice.kind, 16);
    assert.deepEqual(structuredClone(choice.range), span(0, 9, before.length));
    assert.equal(line.slice(0, 9) + choice.insertText + suffix, 'require "./user"');
  }
});

test("formatting preserves CRLF, respects cancellation and ignores stale or failed output", async t => {
  const folder = Uri.file(resolve("/ws")).href;
  const file = doc(folder + "/format.cr", "answer=42\r\n");
  file.eol = 2;
  file.positionAt = i => i ? pos(1, 0) : pos(0, 0);
  let cancel, input, callback, killed;
  const token = { onCancellationRequested(f) {
    cancel = f;
    return { dispose() { cancel = undefined; } };
  } };
  const host = await activate(t, {
    browser: false, trusted: true, documents: [file], folders: [folder],
    env: { PATH: resolve("/bin") },
    onFormat(done) {
      callback = done;
      return {
        stdin: { on() {}, end(source) { input = source; } },
        kill() { killed = true; done(Error("cancelled")); }
      };
    }
  });
  for (const mode of ["apply", "cancel", "error", "stale"]) {
    const pending = host.format(file, {}, token);
    await new Promise(resolve => setImmediate(resolve));
    const { args, options } = host.executions.at(-1);
    assert.deepEqual(args, ["tool", "format", "-", "--no-color"]);
    assert.equal(input, file.getText());
    assert.equal(options.shell, false);
    assert.ok(options.timeout > 0);
    if (mode === "cancel") {
      cancel();
      assert.ok(killed);
    } else {
      if (mode === "stale") host.edit(file, "answer=43\r\n");
      callback(mode === "error" ? Error("parse error") : null, "answer = 42\n");
    }
    const edits = await pending;
    assert.equal(cancel, undefined);
    if (mode === "apply") {
      assert.equal(edits[0].newText, "answer = 42\r\n");
      assert.deepEqual(structuredClone(edits[0].range), { start: pos(0, 0), end: pos(1, 0) });
    } else assert.deepEqual(edits, []);
  }
});

test("save checks share navigation's active entrypoint, flags and compiler discovery", async t => {
  const root = Uri.file(resolve("/ws")), bin = resolve("/opt/bin");
  const config = root + "/.microlite.json";
  const microlite = { entrypoints: [
    { name: "app", path: "app.cr" },
    { name: "cli", path: "my target.cr", flags: ["unix", "darwin", "one", "id=two"], crystalVersion: "1.16.0" }
  ], activeEntrypoint: "cli" };
  const files = new Map([[config, JSON.stringify(microlite)]]);
  const checked = await activate(t, {
    folders: [root.href], trusted: true, browser: false, env: { PATH: bin }, files
  });
  assert.deepEqual(await checked.checks.settingsFor(root), microlite);
  const command = await checked.checks.compiler();
  assert.equal(command.file, resolve(bin, process.platform === "win32" ? "crystal.exe" : "crystal"));
  for (const overrides of [{ trusted: false }, { browser: true }, { remoteName: "ssh-remote" }]) {
    const host = await activate(t, { folders: [root.href], trusted: true, browser: false, ...overrides });
    assert.equal(host.checks, undefined);
  }
});

test("Select Entrypoint switches the running worker, preserving open unsaved files", async t => {
  const manifest = JSON.parse(await readFile(new URL("package.json", root), "utf8"));
  assert.ok(manifest.contributes.commands.some(c =>
    c.command === "microlite.selectEntrypoint" && c.category === "Microlite" && c.title === "Select Entrypoint"));
  const entries = [
    { name: "web", path: "boot.cr", flags: ["web"] },
    { name: "cli", path: "boot.cr", crystalVersion: "1.16.0" }
  ];
  const config = JSON.stringify({ entrypoints: entries });
  const main = doc(sourceUri, "def greet(user : User)\n  user.ready?\nend\n");
  const entry = doc(workspaceUri + "/boot.cr",
    '{% if flag?(:web) %}\n  require "./user"\n{% else %}\n  require "./other"\n{% end %}\nrequire "./main"\n');
  const otherUri = workspaceUri + "/other.cr";
  const host = await activate(t, {
    files: new Map([[workspaceUri + "/.microlite.json", config]]),
    documents: [main, entry, doc(userUri, user), doc(otherUri, user)]
  });
  const select = host.events.get("microlite.selectEntrypoint");
  const definition = async () => (await host.providers.get("definition")(main, pos(1, 9), {}))[0].uri.toString();
  assert.equal(await definition(), userUri);
  await select(); // cancelled
  assert.match(host.choices[0].description, /active/);
  assert.match(host.choices[1].description, /1\.16\.0/);
  host.pick = 0;
  await select(); // unchanged
  assert.ok(!host.sent.some(m => m.method === "microlite/selectEntrypoint"));
  host.edit(main, main.getText() + "# unsaved\n");
  const before = host.refreshes;
  host.pick = 1;
  await select();
  assert.ok(host.refreshes > before);
  assert.deepEqual(host.sent.find(m => m.method === "microlite/selectEntrypoint").params,
    { rootUri: workspaceUri, name: "cli" });
  assert.equal(await definition(), otherUri);
  host.pick = 0;
  await select();
  assert.match(host.choices[1].description, /active/);
  assert.equal(await definition(), userUri);
  assert.equal(host.sent.filter(m => m.method === "initialize").length, 1);
  assert.equal(host.sent.filter(m => m.method === "textDocument/didOpen").length, 4);
  assert.equal(host.files.get(workspaceUri + "/.microlite.json"), config);
});

test("desktop selections affect builds only in the selected folder and reset on reload", async t => {
  const roots = ["first", "second"].map(name => Uri.file(resolve("/ws", name)));
  const config = JSON.stringify({ entrypoints: [
    { path: "main.cr" }, { name: "other", path: "other.cr", flags: ["two"], crystalVersion: "1.16.0" }
  ] });
  const files = new Map(roots.map(root => [root + "/.microlite.json", config]));
  const options = { files, browser: false, trusted: true, folders: roots.map(r => r.href) };
  const host = await activate(t, options);
  host.pick = 3;
  await host.events.get("microlite.selectEntrypoint")();
  assert.match(host.choices[3].description, /files1/);
  const active = async (host, root) => (await host.checks.settingsFor(root)).activeEntrypoint;
  assert.equal(await active(host, roots[0]), "main.cr");
  assert.equal(await active(host, roots[1]), "other");
  assert.deepEqual(host.cleared, [roots[1].href]);
  host.dispose();
  const reloaded = await activate(t, options);
  assert.equal(await active(reloaded, roots[1]), "main.cr");
});

test("config changes pause stale checks and offer a reload only for workspace settings", async t => {
  const roots = ["first", "second"].map(name => Uri.file(resolve("/ws", name)));
  const config = Uri.joinPath(roots[0], ".microlite.json");
  const files = new Map();
  const host = await activate(t, { files, browser: false, trusted: true, folders: roots.map(r => r.href) });
  const settings = host.checks.settingsFor;
  await host.events.get("microlite.selectEntrypoint")();
  assert.match(host.info, /entrypoints/);
  assert.deepEqual(await settings(roots[0]), {});
  host.events.get("config:disk")(Uri.joinPath(roots[0], "sub/.microlite.json"));
  assert.deepEqual(host.warnings, []);
  files.set(config.href, JSON.stringify({ entrypoints: [{ path: "cli.cr" }] }));
  assert.equal(await settings(roots[0]), undefined); // ahead of watcher
  host.events.get("config:create")(config);
  assert.equal(host.warnings.length, 1);
  assert.match(host.warnings[0], /files0.*Reload/);
  assert.deepEqual(host.cleared, [roots[0].href]);
  assert.deepEqual(host.commands, []);
  assert.deepEqual(await settings(roots[1]), {});
  host.action = "Reload Window";
  host.events.get("config:delete")(Uri.joinPath(roots[1], ".microlite.json"));
  assert.equal(await settings(roots[1]), undefined);
  assert.deepEqual(host.commands, ["workbench.action.reloadWindow"]);
});

test("invalid configuration disables discovery and builds and reports the offending setting", async t => {
  const cases = [
    ["{", /JSON|property name/],
    ...[{ entrypoint: "old.cr" }, { flags: [] }, { crystalVersion: "1.16.0", entrypoints: [{ path: "app.cr" }] }]
      .map(value => [JSON.stringify(value), /Move .*entrypoints/]),
    ...[{ entrypoints: [] }, { entrypoints: {} }, { activeEntrypoint: "missing" }]
      .map(value => [JSON.stringify(value), /entrypoints/]),
    [JSON.stringify({ entrypoints: [{ path: "cli.cr" }], activeEntrypoint: "missing" }), /activeEntrypoint/],
    [JSON.stringify({ entrypoints: [{ path: "main.cr" }, { name: "main.cr", path: "other.cr" }] }), /unique/],
    ...["", " ", "/tmp/main.cr", "D:\\main.cr", "\\main.cr", "src/../outside.cr", "..\\main.cr", null]
      .map(path => [JSON.stringify({ entrypoints: [{ path }] }), /path/]),
    ...["", "  ", 9, null].map(name => [JSON.stringify({ entrypoints: [{ name, path: "app.cr" }] }), /name/]),
    ...["flag", [1], [""], [" "], null].map(flags => [JSON.stringify({ entrypoints: [{ path: "a.cr", flags }] }), /flags/]),
    ...[null, [], {"": "x"}, {MODE: 16}, {"A=B": null}]
      .map(macroEnv => [JSON.stringify({ entrypoints: [{ path: "a.cr", macroEnv }] }), /macroEnv/]),
    ...[null, [], {VERSION: "1.2.3"}, {LLVM_VERSION: 16}, {PATH: null}, {HOST_TRIPLE: "invalid"}]
      .map(compilerConstants => [JSON.stringify({ entrypoints: [{ path: "a.cr", compilerConstants }] }), /compilerConstants/]),
    ...["1.2", "1.2.03", "v1.2.3", "1.2.3 ", "1.2.3-01", "1.2.3+build.", "1.2.3-a_b", "2147483648.0.0", null]
      .map(crystalVersion => [JSON.stringify({ entrypoints: [{ path: "a.cr", crystalVersion }] }), /crystalVersion/])
  ];
  const folders = cases.map((_, i) => Uri.file(resolve("/test" + i)).href);
  const files = new Map(folders.map((folder, i) => [folder + "/.microlite.json", cases[i][0]]));
  const host = await activate(t, { folders, files, browser: false, trusted: true });
  assert.equal(host.errors.length, cases.length);
  for (const [i, folder] of folders.entries()) {
    const error = host.errors.find(message => message.includes(folder + "/.microlite.json"));
    assert.match(error, cases[i][1]);
    await assert.rejects(host.checks.settingsFor(uri(folder)), cases[i][1]);
  }
});

test("a save and its delayed watcher event cannot drop F12 while the buffer is open", async t => {
  const a = doc(sourceUri, caller), b = doc(userUri, user);
  const host = await activate(t, { documents: [a, b] });
  host.delay = true;
  const pending = host.providers.get("definition")(a, pos(2, 7), {});
  await new Promise(resolve => setImmediate(resolve));
  host.events.get("save")(b);
  host.files.set(userUri, other);
  await host.events.get("disk")(userUri);
  host.replies.shift()();
  assert.equal((await pending)[0].uri.toString(), userUri);
  host.delay = false;
  host.events.get("close")(b);
  assert.ok((await host.labels(a)).includes("other?"));
});

for (const browser of [true, false]) {
  test((browser ? "web" : "desktop") + " checks unsaved source and fixes missing delimiters", async t => {
    const a = doc(sourceUri, "foo(1");
    const host = await activate(t, { browser, documents: [a] });
    const checked = async () => {
      for (let i = 0; i < 100 && !host.diagnostics.has(sourceUri); ++i) {
        await new Promise(resolve => setTimeout(resolve, 20));
      }
      return host.diagnostics.get(sourceUri);
    };
    const issues = await checked();
    assert.equal(issues.length, 1);
    assert.equal(issues[0].source, "Microlite");
    assert.equal(issues[0].severity, 0);
    const actions = host.providers.get("actions");
    const [fix] = await actions(a, span(0, 0, 5), {}, {});
    assert.deepEqual(fix.diagnostics, issues);
    assert.equal(fix.kind, "quickfix");
    assert.deepEqual(structuredClone(fix.edit.edits), [{ uri: sourceUri, range: span(0, 5, 5), text: ")" }]);
    assert.deepEqual(await actions(a, span(0, 0, 5), { only: { contains: () => false } }, {}), []);
    host.edit(a, "foo(1)");
    assert.deepEqual(await checked(), []);
    host.edit(a, "foo.");
    assert.equal((await checked())[0].code, "missing-method");
    host.events.get("close")(a);
    assert.equal(host.diagnostics.size, 0);
  });
}

test("live diagnostics recheck the active project after indexing, disk reads and unsaved dependency edits", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const waiting = Promise.withResolvers();
  const lib = "def probe(x : Int32); end", fixed = "def probe; end";
  const a = doc(sourceUri, 'require "./user"\nprobe()');
  const sibling = "memfs://editor/project%20files-old";
  const foreign = doc(sibling + "/input.cr", "foo.");
  const host = await activate(t, {
    documents: [a, foreign], files: new Map([[userUri, waiting.promise]]), folders: [workspaceUri, sibling]
  });
  const checks = key => host.sent.filter(m =>
    m.method === "textDocument/diagnostic" && m.params.textDocument.uri === key);
  const check = async () => {
    t.mock.timers.tick(500);
    await workerTurn();
    return host.diagnostics.get(sourceUri)?.map(d => d.code);
  };
  assert.deepEqual(await check(), []);
  assert.equal(checks(sourceUri).at(-1).params.syntaxOnly, true);
  assert.equal(host.diagnostics.get(foreign.uri)[0].code, "missing-method");
  waiting.resolve(lib);
  await host.indexing.closed.promise;
  assert.deepEqual(await check(), ["argument-count"]);
  const others = checks(foreign.uri).length;

  const pending = Promise.withResolvers();
  host.files.set(userUri, pending.promise);
  const read = host.events.get("disk")(userUri);
  assert.deepEqual(await check(), []);
  assert.equal(checks(sourceUri).at(-1).params.syntaxOnly, true);
  pending.resolve(fixed);
  await read;
  assert.deepEqual(await check(), []);
  assert.equal(checks(sourceUri).at(-1).params.syntaxOnly, false);

  const b = doc(userUri, lib);
  host.events.get("open")(b);
  assert.deepEqual(await check(), ["argument-count"]);
  const before = checks(sourceUri).length;
  host.edit(b, fixed);
  host.edit(b, lib);
  host.edit(b, fixed);
  assert.deepEqual(await check(), []);
  assert.equal(checks(sourceUri).length, before + 1);
  host.edit(b, lib);
  assert.deepEqual(await check(), ["argument-count"]);
  host.events.get("close")(b);
  assert.deepEqual(await check(), []);
  assert.equal(checks(foreign.uri).length, others);
});

test("a target switch invalidates an in-flight report and a changed config falls back to local checks", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const config = workspaceUri + "/.microlite.json";
  const files = new Map([
    [config, JSON.stringify({ entrypoints: [
      { name: "one", path: "one.cr" }, { name: "two", path: "two.cr" }
    ] })],
    [workspaceUri + "/one.cr", 'require "./main"\ndef probe(x : Int32); end'],
    [workspaceUri + "/two.cr", 'require "./main"\ndef probe; end']
  ]);
  const a = doc(sourceUri, "probe()");
  const host = await activate(t, { documents: [a], files });
  await host.indexing.closed.promise;
  const check = async () => {
    t.mock.timers.tick(500);
    await workerTurn();
    return host.diagnostics.get(sourceUri)?.map(d => d.code);
  };
  host.delay = true;
  assert.equal(await check(), undefined);
  const first = host.replies.shift();
  host.delay = false;
  host.pick = 1;
  await host.events.get("microlite.selectEntrypoint")();
  first();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.diagnostics.has(sourceUri), false);
  assert.deepEqual(await check(), []);
  host.pick = 0;
  await host.events.get("microlite.selectEntrypoint")();
  assert.deepEqual(await check(), ["argument-count"]);
  host.events.get("config:disk")(config);
  assert.deepEqual(await check(), []);
  assert.equal(host.sent.at(-1).params.syntaxOnly, true);
});

test("desktop rechecks unchanged callers when compiler macro overloads arrive or expire", async t => {
  const rootUri = Uri.file(resolve("/ws")).href;
  const lib = rootUri + "/lib.cr", main = rootUri + "/main.cr";
  const host = await activate(t, {
    browser: false, trusted: true, folders: [rootUri],
    files: new Map([[lib, "declare_overloads\ndef probe(x : Int32); end\n"]]),
    documents: [doc(main, 'require "./lib"\nprobe()')]
  });
  await host.indexing.closed.promise;
  const { client } = host.checks;
  async function check(expected) {
    for (let i = 0; i < 100 && !host.diagnostics.has(main); i++) {
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    assert.deepEqual(host.diagnostics.get(main)?.map(d => d.code), expected);
  }
  await check(["argument-count"]);
  const ticket = await client.requestHost("beginExpansions", { rootUri });
  client.notifyHost("expansions", { rootUri, ticket, records: [[lib, 1, 1, "", "def probe; end"]] });
  await check([]);
  await client.requestHost("beginExpansions", { rootUri });
  await check(["argument-count"]);
});

test("stale diagnostics cannot reappear after an edit or close", async t => {
  const a = doc(sourceUri, "foo.");
  const host = await activate(t, { documents: [a] });
  host.delay = true;
  async function waitForReport() {
    for (let i = 0; i < 100 && !host.replies.length; ++i) {
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    assert.equal(host.sent.at(-1).method, "textDocument/diagnostic");
    return host.replies.shift();
  }
  const first = await waitForReport();
  host.edit(a, "foo.bar");
  first();
  const second = await waitForReport();
  assert.equal(host.diagnostics.size, 0);
  host.events.get("close")(a);
  second();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.diagnostics.size, 0);
});

for (const browser of [true, false]) {
  test((browser ? "web" : "desktop") + " finds callers in closed Crystal and ECR files", async t => {
    const model = doc(userUri, user);
    const template = workspaceUri + "/row.ecr";
    const files = new Map([
      [sourceUri, caller.replace("  user.ready?", '  user.ready?\n  ECR.render("row.ecr")')],
      [template, "💎 <%= user.ready? %>"]
    ]);
    const host = await activate(t, { browser, files, documents: [model] });
    await host.indexing.closed.promise;
    const references = includeDeclaration => host.providers.get("references")(
      model, pos(2, 9), { includeDeclaration }, {}
    ).then(items => items.map(i => [String(i.uri), structuredClone(i.range)]));
    assert.deepEqual(await references(true), [
      [sourceUri, span(2, 7, 13)], [template, span(0, 12, 18)], [userUri, span(2, 6, 12)]
    ]);
    await host.events.get("delete")(template);
    assert.deepEqual(await references(false), [[sourceUri, span(2, 7, 13)]]);
  });
}

for (const browser of [true, false]) {
  test((browser ? "web" : "desktop") + " prepares and returns cross-file rename edits after indexing", async t => {
    const a = doc(sourceUri, caller);
    const slow = Promise.withResolvers();
    const host = await activate(t, { browser, documents: [a], files: new Map([[userUri, slow.promise]]) });
    const where = pos(2, 10);
    const rename = name => host.providers.get("rename")(a, where, name, {});
    const preparing = host.prepare(a, where, {});
    const renaming = rename("active?");
    await workerTurn();
    assert.ok(!host.sent.some(m => /rename$/i.test(m.method)));
    slow.resolve(user);
    await host.indexing.closed.promise;
    assert.deepEqual(structuredClone(await preparing),
      { placeholder: "ready?", range: span(2, 7, 13) });
    const change = await renaming;
    assert.deepEqual(structuredClone(change.edits), [
      { uri: sourceUri, range: span(2, 7, 13), text: "active?" },
      { uri: userUri, range: span(2, 6, 12), text: "active?" }
    ]);
    await assert.rejects(rename("debug"), /conflict/);
    const replaced = rename("active?");
    host.edit(a, caller.replace("ready?", "debug"));
    assert.equal(await replaced, undefined);
    assert.equal(a.getText(), caller.replace("ready?", "debug"));
  });
}

test("held renames stop on cancellation, edit, close or worker failure", { timeout: 5000 }, async t => {
  const a = doc(sourceUri, caller);
  const slow = Promise.withResolvers();
  const host = await activate(t, { documents: [a], files: new Map([[userUri, slow.promise]]) });
  const prepare = token => host.prepare(a, pos(2, 10), token);
  let cancel, disposed = false;
  const token = { onCancellationRequested(fn) {
    cancel = fn;
    return { dispose() { disposed = true; } };
  } };
  const cancelled = prepare(token);
  token.isCancellationRequested = true;
  cancel();
  assert.equal(await cancelled, undefined);
  assert.ok(disposed);
  const edited = prepare({});
  host.edit(a, caller + "\n");
  assert.equal(await edited, undefined);
  const closed = prepare({});
  a.isClosed = true;
  host.events.get("close")(a);
  assert.equal(await closed, undefined);
  a.isClosed = false;
  host.events.get("open")(a);
  const stopped = prepare({});
  host.failWorker();
  assert.equal(await stopped, undefined);
  slow.resolve(user);
  assert.ok(!host.sent.some(m => /rename$/i.test(m.method)));
});

test("a failed initial read rejects a held rename without sending partial edits", async t => {
  const a = doc(sourceUri, caller);
  const slow = Promise.withResolvers();
  const host = await activate(t, { documents: [a], files: new Map([[userUri, slow.promise]]) });
  const rename = host.providers.get("rename")(a, pos(2, 10), "active?", {});
  slow.reject(new Error("unreadable file"));
  await assert.rejects(rename, /complete workspace index/);
  assert.ok(!host.sent.some(m => /rename$/i.test(m.method)));
});

test("automatic end ignores stale worker replies and never intercepts other document edits", async t => {
  const file = doc(sourceUri, "def run");
  file.lineAt = line => ({ isEmptyOrWhitespace: !file.getText().split("\n")[line].trim() });
  const host = await activate(t, { documents: [file] });
  await host.indexing.closed.promise;
  const enter = host.events.get("microlite.enter");
  const caret = { ...pos(1, 0), isEqual(other) { return this === other; } };
  const editor = {
    document: file, selections: [{}], selection: { isEmpty: true, active: pos(0, 7) },
    options: { insertSpaces: true, tabSize: 2 }, edit() { assert.fail("stale edit"); }
  };
  host.window.activeTextEditor = editor;
  host.onType = ({ text }) => {
    assert.equal(text, "\n");
    host.edit(file, "def run\n");
    editor.selection.active = caret;
  };
  const requests = () => host.sent.filter(m => m.method === "textDocument/onTypeFormatting");
  await enter();
  host.configure("autoEnd", true);
  host.edit(file, "def run\n");
  editor.selections.push({});
  await enter();
  editor.selections.pop();
  assert.equal(requests().length, 0);

  for (const invalidate of [
    () => { editor.selection.active = pos(0, 1); },
    () => { host.edit(file, "def run\n  1"); },
    () => { host.window.activeTextEditor = undefined; },
    () => { host.configure("autoEnd", false); }
  ]) {
    editor.selection.active = pos(0, 7);
    host.window.activeTextEditor = editor;
    host.delay = true;
    const pending = enter();
    await new Promise(resolve => setImmediate(resolve));
    host.delay = false;
    invalidate();
    host.replies.shift()();
    await pending;
  }
  assert.equal(requests().length, 4);

  host.configure("autoEnd", true);
  editor.selection.active = pos(0, 7);
  file.lineAt = line => {
    const text = file.getText().split("\n")[line];
    return { isEmptyOrWhitespace: !text.trim(), range: { end: pos(line, text.length) } };
  };
  editor.edit = (build, options) => {
    assert.deepEqual(options, { undoStopBefore: false, undoStopAfter: true });
    build({ replace(range, text) {
      assert.deepEqual(JSON.parse(JSON.stringify(range)), span(1, 0, 0));
      host.edit(file, file.getText() + text);
    } });
    return true;
  };
  await enter();
  assert.equal(requests().at(-1).params.ch, "\n");
  assert.equal(file.getText(), "def run\n  \nend");
  assert.deepEqual(editor.selection.active, pos(1, 2));
});

test("a missing file discovered while walking the SDK keeps diagnostics syntax-only", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const sdk = workspaceUri + "/sdk";
  const host = await activate(t, {
    trusted: true, documents: [doc(sourceUri, "foo.")], manifest: ["string.cr"],
    files: new Map([
      [workspaceUri + "/.microlite.json", '{"stdlibPath":"sdk"}'],
      [sdk + "/string.cr", "class String; end"]
    ]),
    tree: new Map([[sdk, [["string.cr", 1], ["extension.cr", 1]]]])
  });
  await host.indexing.closed.promise;
  t.mock.timers.tick(500);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.sent.findLast(m => m.method === "textDocument/diagnostic").params.syntaxOnly, true);
  assert.equal(host.diagnostics.get(sourceUri)[0].code, "missing-method");
});

test("a root shard name discovers a library in a differently named workspace", async t => {
  const manifest = workspaceUri + "/shard.yml";
  const library = workspaceUri + "/src/accounts.cr";
  const view = doc(workspaceUri + "/view.cr", caller.replace('require "./user"', ""));
  const files = new Map([[manifest, "name: accounts"], [library, 'require "../user"\nrequire "../view"'], [userUri, user]]);
  files.set(workspaceUri + "/aaa.cr", 'require "./view"');
  const host = await activate(t, { documents: [view], files });
  await host.indexing.closed.promise;
  const definition = () => host.providers.get("definition")(view, pos(2, 9), {});
  assert.equal((await definition())[0].uri.toString(), userUri);
  const hover = () => host.providers.get("hover")(view, pos(2, 9), {});
  assert.ok(await hover());
  await host.events.get("delete")(manifest);
  // The library loses priority but remains reachable for navigation.
  assert.equal(await hover(), undefined);
  assert.equal((await definition())[0].uri.toString(), userUri);
});

test("source watchers honor scan exclusions relative to the workspace", async t => {
  const folder = workspaceUri + "/.cache/project";
  const host = await activate(t, { folders: [folder] });
  const search = host.providers.get("workspace");
  for (const dir of [".cache", "src/.git", "node_modules"]) {
    const key = folder + "/" + dir + "/saved.cr";
    host.files.set(key, "class WatcherItem; end");
    for (const event of ["create", "disk"]) {
      await host.events.get(event)(key);
      assert.deepEqual(await search("WatcherItem", {}), []);
      assert.ok(!host.reads.includes(key));
    }
  }
  const visible = folder + "/src/.cacheable/saved.cr";
  host.files.set(visible, "class WatcherItem; end");
  await host.events.get("create")(visible);
  assert.equal((await search("WatcherItem", {}))[0].name, "WatcherItem");
});
