import assert from "node:assert/strict";
import { mkdtemp, mkdir, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { setTimeout as wait } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { register } from "../checks.cjs";

const uri = fsPath => ({ fsPath, scheme: "file", toString: () => pathToFileURL(fsPath).href });
const success = { code: 0, stdout: "", stderr: "" };
const failure = (...frames) => ({
  code: 1, stdout: "", stderr: "ld: warning: output before JSON\r\n" + JSON.stringify(frames) + "\r\n"
});
const frame = (file, message, column = 1, size = null) => ({ file, message, line: 1, column, size });

async function until(read) {
  const end = Date.now() + 4000;
  while (!read()) {
    if (Date.now() >= end) assert.fail("No build or editor response");
    await wait(10);
  }
}

async function host(t, client) {
  const root = await realpath(await mkdtemp(path.join(tmpdir(), "UV test 💎 ")));
  const a = path.join(root, "app"), b = path.join(root, "other");
  const context = { subscriptions: [] };
  const commands = new Map();
  const h = { a, b, items: [], enabled: true, settings: {}, calls: [], errors: new Map(),
    compiler: { file: "crystal", options: { env: {} } },
    async write(folder, name, text) {
      const file = path.join(folder, name);
      await mkdir(path.dirname(file), { recursive: true });
      await writeFile(file, text);
      return file;
    },
    dispose() { context.subscriptions.splice(0).forEach(d => d.dispose()); }
  };
  t.after(async () => { h.dispose(); await rm(root, { recursive: true, force: true }); });
  const disposable = { dispose() {} };
  const workspace = h.workspace = {
    isTrusted: true, textDocuments: [], workspaceFolders: [a, b].map((dir, index) => ({
      uri: uri(dir), name: path.basename(dir), index
    })),
    getWorkspaceFolder: u => workspace.workspaceFolders?.find(f =>
      u.fsPath === f.uri.fsPath || u.fsPath.startsWith(f.uri.fsPath + path.sep)),
    getConfiguration: () => ({ get: name => { assert.equal(name, "checkOnSave"); return h.enabled; } }),
    onDidSaveTextDocument(fn) { h.save = file => fn({ uri: uri(file) }); h.saveDoc = fn; return disposable; },
    onDidChangeTextDocument(fn) { h.change = fn; return disposable; },
    onDidChangeWorkspaceFolders(fn) { h.remove = folder => fn({ removed: [{ uri: uri(folder) }] }); return disposable; },
    onDidChangeConfiguration(fn) { h.configure = () => fn({ affectsConfiguration: () => true }); return disposable; }
  };
  const vscode = {
    workspace, Uri: { file: uri },
    StatusBarAlignment: { Left: 1 },
    commands: { registerCommand(name, handler) {
      assert.ok(!commands.has(name));
      commands.set(name, handler);
      return { dispose: () => commands.delete(name) };
    } },
    window: {
      createOutputChannel: () => ({ ...disposable, appendLine(text) { h.log = text; } }),
      createStatusBarItem(id, alignment) {
        assert.equal(alignment, vscode.StatusBarAlignment.Left);
        const item = {
          id, visible: false,
          show() { this.visible = true; },
          dispose() { this.visible = false; },
          click() { commands.get(this.command.command)(...this.command.arguments); }
        };
        h.items.push(item);
        return item;
      }
    },
    languages: { createDiagnosticCollection() {
      const files = new Set();
      const clear = () => { for (const file of files) h.errors.delete(file); files.clear(); };
      return {
        clear, dispose: clear,
        has(u) { return files.has(u.fsPath); },
        delete(u) { if (files.delete(u.fsPath)) h.errors.delete(u.fsPath); },
        set(u, list) { files.add(u.fsPath); h.errors.set(u.fsPath, list); }
      };
    } },
    DiagnosticSeverity: { Error: 0 },
    Diagnostic: class { constructor(range, message, severity) { Object.assign(this, { range, message, severity }); } },
    Range: class { constructor(...args) { this.args = args; } },
    Location: class { constructor(uri, range) { Object.assign(this, { uri, range }); } },
    DiagnosticRelatedInformation: class { constructor(location, message) { Object.assign(this, { location, message }); } }
  };
  h.checks = register(context, vscode, async folder => h.settings[folder.fsPath] || {}, async () => h.compiler,
    async (command, args, cwd, signal) => {
      const pending = Promise.withResolvers();
      h.calls.push({ command, args, cwd, signal, ...pending });
      return pending.promise;
    }, client);
  h.next = async file => {
    h.save(file);
    const i = h.calls.length;
    await until(() => h.calls[i]);
    return h.calls[i];
  };
  return h;
}

test("compiler target flags stay out of builds, including when saving a required file or ECR", async t => {
  const h = await host(t);
  const app = await h.write(h.a, "apps/my app.cr", "render");
  const view = await h.write(h.a, "views/home.ecr", "🌗<%= text.foo %>\r\n");
  const other = await h.write(h.a, "src/main.cr", "");
  await h.write(h.a, "sdk/prelude.cr", "");
  const flags = ["unix", "darwin", "linux", "win32", "windows", "msvc", "wasip2", "bits64", "x86_64", "aarch64",
    "preview", "name=with spaces & dots", "unix_socket", "darwin_preview"];
  h.settings[h.a] = { entrypoints: [{ name: "app", path: "apps\\my app.cr", flags }],
    activeEntrypoint: "app", stdlibPath: "sdk" };
  h.save(other);
  const call = await h.next(view);
  assert.equal(h.calls.length, 1);
  assert.equal(call.cwd, h.a);
  assert.equal(h.items.length, 1);
  assert.ok(h.items[0].visible);
  assert.ok(h.items[0].tooltip.includes(app));
  assert.deepEqual(call.args, ["build", "--no-codegen", "--no-debug", "--no-color", "--error-trace",
    "--format", "json", "-D", "preview", "-D", "name=with spaces & dots", "-D", "unix_socket",
    "-D", "darwin_preview", app]);
  assert.deepEqual(call.command.options.env.CRYSTAL_PATH.split(path.delimiter), ["lib", path.join(h.a, "sdk")]);
  assert.deepEqual(flags.slice(0, 2), ["unix", "darwin"]);
  call.resolve(failure(frame(app, "expanding macro"), frame("views/home.ecr", "unknown method", 11, 3)));
  await until(() => h.errors.has(view));
  assert.equal(h.items[0].visible, false);
  const [error] = h.errors.get(view);
  assert.equal(error.message, "unknown method");
  assert.equal(error.source, "Crystal");
  assert.deepEqual(error.range.args, [0, 11, 0, 14]);
  assert.equal(error.relatedInformation[0].location.uri.fsPath, app);
  assert.equal(h.errors.size, 1);
});

test("latest save wins even if a cancelled compiler responds late, independently in each folder", async t => {
  const h = await host(t);
  const a = await h.write(h.a, "src/app.cr", "old");
  const b = await h.write(h.b, "src/main.cr", "other");
  const old = await h.next(a);
  h.save(b);
  const latest = await h.next(a);
  await until(() => h.calls.length === 3);
  assert.equal(old.signal.aborted, true);
  assert.equal(h.items[0].visible, false);
  h.items[0].click(); // A queued click for the previous save must not cancel its replacement.
  const current = h.calls.slice(1).find(c => c.cwd === h.a);
  assert.equal(current.signal.aborted, false);
  const other = h.calls.find(c => c.cwd === h.b);
  assert.ok(latest === current || latest === other);
  current.resolve(failure(frame(a, "new")));
  other.resolve(failure(frame(b, "second")));
  await until(() => h.errors.size === 2);
  old.resolve(failure(frame(a, "stale")));
  await wait(30);
  assert.equal(h.errors.get(a)[0].message, "new");
  const fixed = await h.next(a);
  fixed.resolve(success);
  await until(() => !h.errors.has(a));
  assert.equal(h.errors.get(b)[0].message, "second");
  h.remove(h.b);
  assert.equal(h.errors.size, 0);
});

test("standalone saves never inspect or build a neighboring project", async t => {
  const h = await host(t);
  const note = await h.write(h.a, "note.cr", "1");
  const view = await h.write(h.a, "page.ecr", "<%= 1 %>");
  await h.write(h.a, "main.cr", "puts 1");
  let reads = 0;
  Object.defineProperty(h.settings, h.a, { get() { reads++; return {}; } });

  h.workspace.workspaceFolders = [h.workspace.workspaceFolders[1]];
  h.save(note); // Another folder is open.
  h.workspace.workspaceFolders = [];
  h.save(view);
  h.workspace.workspaceFolders = undefined;
  h.save(note);
  await wait(360);
  assert.equal(reads, 0);
  assert.equal(h.calls.length, 0);
  assert.equal(h.items.length, 0);
  assert.equal(h.errors.size, 0);
});

test("a removed folder cancels pending and running checks including later standalone saves", async t => {
  const h = await host(t);
  const running = await h.write(h.a, "main.cr", "1");
  const pending = await h.write(h.b, "main.cr", "2");
  const call = await h.next(running);
  h.save(pending);
  h.workspace.workspaceFolders = [];
  h.remove(h.a);
  h.remove(h.b);
  assert.ok(call.signal.aborted);
  call.resolve(failure(frame(running, "old")));
  h.save(running);
  await wait(360);
  assert.equal(h.calls.length, 1);
  assert.equal(h.errors.size, 0);
  assert.equal(h.items[0].visible, false);
});

test("checks honor the opt-out, workspace trust, file scheme and cancellation on disposal", async t => {
  const h = await host(t);
  const a = await h.write(h.a, "src/main.cr", "");
  h.workspace.isTrusted = false;
  h.save(a);
  h.workspace.isTrusted = true;
  h.saveDoc({ uri: { ...uri(a), scheme: "untitled" } });
  h.save(path.join(h.b, "README.md"));
  h.enabled = false;
  h.save(a);
  await wait(360);
  assert.equal(h.calls.length, 0);
  assert.equal(h.items.length, 0);
  h.enabled = true;
  const call = await h.next(a);
  h.enabled = false;
  h.configure();
  assert.ok(call.signal.aborted);
  assert.equal(h.items[0].visible, false);
  h.enabled = true;
  const next = await h.next(a);
  h.dispose();
  assert.ok(next.signal.aborted);
  assert.equal(h.items[1].visible, false);
  next.resolve(failure(frame(a, "too late")));
  await wait(20);
  assert.equal(h.errors.size, 0);
});

test("a bad target never builds an unrelated file; specs and ordinary files use sensible fallbacks", async t => {
  const h = await host(t);
  const spec = await h.write(h.a, "spec/leaf_spec.cr", "");
  const saved = await h.write(h.a, "src/leaf.cr", "");
  await h.write(h.a, "main.cr", "");
  const entry = await h.write(h.a, "src/entrypoint.cr", "");
  h.settings[h.a] = { entrypoints: [{ name: "bad", path: "../outside.cr" }], activeEntrypoint: "bad" };
  h.save(saved);
  await until(() => h.errors.size);
  assert.ok(h.errors.has(path.join(h.a, ".microlite.json")));
  assert.equal(h.calls.length, 0);
  assert.equal(h.items.length, 0);
  h.settings[h.a] = {};
  const app = await h.next(saved);
  assert.equal(app.args.at(-1), entry);
  app.resolve(success);
  await until(() => h.errors.size === 0);
  const test = await h.next(spec);
  assert.equal(test.args.at(-1), spec);
  test.resolve({ code: 1, stderr: "compiler failed before producing JSON", stdout: "" });
  await until(() => h.errors.has(spec));
  assert.match(h.errors.get(spec)[0].message, /compiler failed/);
});

test("unsaved edits clear only the affected compiler error and a late build cannot restore it", async t => {
  const h = await host(t);
  const app = await h.write(h.a, "src/main.cr", "render");
  const view = await h.write(h.a, "card.ecr", "<%= bad %>");
  const other = await h.write(h.b, "src/main.cr", "broken");
  const first = await h.next(app);
  first.resolve(failure(frame(view, "bad value")));
  const second = await h.next(other);
  second.resolve(failure(frame(other, "other error")));
  await until(() => h.errors.size === 2);

  const document = { uri: uri(view), isDirty: false };
  h.workspace.textDocuments.push(document);
  h.change({ document, contentChanges: [] });
  const contentChanges = [{ text: "fixed" }];
  h.change({ document: { uri: uri(app) }, contentChanges });
  assert.equal(h.errors.size, 2);

  const pending = await h.next(app);
  document.isDirty = true;
  h.change({ document, contentChanges });
  assert.ok(!h.errors.has(view));
  assert.equal(h.errors.get(other)[0].message, "other error");
  assert.equal(pending.signal.aborted, false);
  pending.resolve(failure(frame(view, "stale")));
  await until(() => !h.items.at(-1).visible);
  assert.ok(!h.errors.has(view));
  assert.equal(h.errors.get(other)[0].message, "other error");

  document.isDirty = false;
  const next = await h.next(view);
  next.resolve(failure(frame(view, "new error")));
  await until(() => h.errors.has(view));
  assert.equal(h.errors.get(view)[0].message, "new error");
});

test("generated locations and edited buffers do not receive misleading ranges", async t => {
  const h = await host(t);
  const source = await h.write(h.a, "main.cr", "  generate\nother\n");
  const call = await h.next(source);
  call.resolve(failure(frame(source, "expanding macro", 3, 8),
    { ...frame(source, "unknown macro method", 2, 2), line: 2 }));
  await until(() => h.errors.size);
  assert.deepEqual(h.errors.get(source)[0].range.args, [0, 2, 0, 10]);
  assert.equal(h.errors.get(source)[0].message, "unknown macro method");
  const dirty = await h.next(source);
  h.workspace.textDocuments.push({ uri: uri(source), isDirty: true });
  dirty.resolve(failure(frame(source, "stale")));
  await until(() => h.errors.size === 0);
});

test("missing compilers and templates without a host clear earlier errors", async t => {
  const client = snapshotClient(), availability = [];
  client.generators = { compilerMissing(key, missing) { availability.push({ key, missing }); } };
  const h = await host(t, client);
  const source = await h.write(h.a, "leaf.cr", "broken");
  const view = await h.write(h.a, "view.ecr", "<%= text %>");
  const first = await h.next(source);
  first.resolve(failure(frame(source, "previous")));
  await until(() => h.errors.has(source));
  h.save(view);
  await until(() => h.errors.size === 0);
  const second = await h.next(source);
  second.resolve(failure(frame(source, "second")));
  await until(() => h.errors.has(source));
  h.compiler = undefined;
  h.save(source);
  await until(() => h.errors.size === 0);
  assert.match(h.log, /compiler on PATH/);
  assert.deepEqual(availability.at(-1), { key: uri(h.a).toString(), missing: true });
  h.enabled = false;
  h.configure();
  assert.equal(availability.at(-1).missing, false);
  assert.equal(h.calls.length, 2);
  assert.equal(h.items.length, 2);
  assert.ok(h.items.every(item => !item.visible));
});

function snapshotClient() {
  const messages = [];
  let ticket = 0;
  return { messages,
    async request(method, { rootUri }) {
      assert.equal(method, "microlite/beginExpansions");
      assert.match(rootUri, /^file:/);
      return ++ticket;
    },
    notify(method, params) { messages.push({ method, ...params }); }
  };
}

test("a trusted compiler check imports only its own valid macro records even if type checking fails", async t => {
  const client = snapshotClient();
  const h = await host(t, client);
  const app = await h.write(h.a, "src/main.cr", "make_methods :hello\n");
  const other = await h.write(h.b, "other.cr", "");
  h.settings[h.a] = { entrypoints: [{ name: "app", path: "src/main.cr", flags: ["unix", "custom"] }], activeEntrypoint: "app" };
  const check = await h.next(app);
  assert.deepEqual(check.args.slice(-4), ["-D", "custom", "--stdin-filename", app]);
  assert.ok(check.command.input.startsWith("make_methods :hello\n\n"));
  const marker = check.command.input.match(/marker = "(MICROLITE_[a-f0-9-]+)"/)[1];
  const record = [app, 1, 1, "", "def hello; 42; end"];
  const encode = row => marker + JSON.stringify(row);
  const stdout = ["noise", encode([other, ...record.slice(1)]), "wrong" + encode(record),
    marker + "INVALID", encode([app, -1, 4, "", "x"]), encode(record)].join("\r\n");
  check.resolve({ ...failure(frame(app, "real error")), stdout });
  await until(() => h.errors.has(app));
  assert.deepEqual(client.messages, [{ method: "microlite/expansions", rootUri: uri(h.a).toString(),
    ticket: 1, records: [[uri(app).toString(), ...record.slice(1)]] }]);
  assert.equal(h.errors.get(app)[0].message, "real error");
  assert.equal(h.calls.length, 1);
  h.enabled = false;
  h.configure();
  assert.equal(client.messages.at(-1).method, "microlite/beginExpansions");
});

test("a pinned target checks the selected entry with its flags and skips compiler reflection", async t => {
  const client = snapshotClient();
  client.request = () => { assert.fail("pinned entry took an expansion ticket"); };
  const h = await host(t, client);
  const app = await h.write(h.a, "src/main.cr", "1");
  const cli = await h.write(h.a, "src/cli.cr", "2");
  h.settings[h.a] = { entrypoints: [
    { name: "app", path: "src/main.cr", flags: ["web"] },
    { name: "cli", path: "src/cli.cr", flags: ["unix", "preview"], crystalVersion: "1.16.0" }
  ], activeEntrypoint: "cli" };
  const check = await h.next(app);
  assert.deepEqual(check.args.slice(7), ["-D", "preview", cli]);
  assert.equal(check.command.input, undefined);
  check.resolve(failure(frame(cli, "real error")));
  await until(() => h.errors.has(cli));
  assert.equal(h.errors.get(cli)[0].message, "real error");
  assert.deepEqual(client.messages, []);
  assert.equal(h.log, undefined);
});

test("a syntax error inside the appended hook falls back to the unmodified entrypoint", async t => {
  const client = snapshotClient();
  const h = await host(t, client);
  const entry = await h.write(h.a, "main.cr", "def broken\n");
  const check = await h.next(entry);
  check.resolve(failure({ ...frame(entry, "inside hook"), line: 8 }));
  await until(() => h.calls.length === 2);
  assert.equal(h.calls[1].args.at(-1), entry);
  assert.ok(!h.calls[1].args.includes("--stdin-filename"));
  assert.equal(h.calls[1].command.input, undefined);
  assert.equal(h.items.length, 1);
  assert.ok(h.items[0].visible);
  h.calls[1].resolve(failure(frame(entry, "missing end")));
  await until(() => h.errors.has(entry));
  assert.equal(h.errors.get(entry)[0].message, "missing end");
  assert.equal(h.items[0].visible, false);
  assert.deepEqual(client.messages, []);
});

test("a late compiler cannot publish declarations for a superseded save", async t => {
  const client = snapshotClient();
  const h = await host(t, client);
  const entry = await h.write(h.a, "main.cr", "1");
  const old = await h.next(entry);
  const current = await h.next(entry);
  old.resolve(success);
  current.resolve(success);
  await until(() => client.messages.length);
  assert.deepEqual(client.messages.map(m => m.ticket), [2]);
});

test("changing targets clears diagnostics and cancels pending checks before a late result can publish", async t => {
  const client = snapshotClient();
  const h = await host(t, client);
  const app = await h.write(h.a, "main.cr", "1");
  const cli = await h.write(h.a, "cli.cr", "2");
  h.settings[h.a] = { entrypoints: [
    { name: "app", path: "main.cr" },
    { name: "cli", path: "cli.cr", crystalVersion: "1.16.0" }
  ], activeEntrypoint: "app" };
  const first = await h.next(app);
  first.resolve(failure(frame(app, "old error")));
  await until(() => h.errors.has(app));
  const old = await h.next(app);
  h.settings[h.a].activeEntrypoint = "cli";
  h.checks.clear(uri(h.a).toString());
  assert.equal(h.errors.size, 0);
  assert.equal(old.signal.aborted, true);
  old.resolve(failure(frame(app, "late error")));
  const current = await h.next(app);
  assert.equal(current.args.at(-1), cli);
  assert.equal(h.errors.size, 0);
  assert.deepEqual(client.messages.map(m => m.ticket), [1]);
  current.resolve(success);
});

test("clicking a build cancels only that folder and leaves the next save running", async t => {
  const h = await host(t);
  const a = await h.write(h.a, "src/main.cr", "old");
  const b = await h.write(h.b, "src/main.cr", "other");
  const old = await h.next(a);
  const other = await h.next(b);
  const [item, second] = h.items;
  assert.ok(item.visible && second.visible);
  assert.match(item.text, /loading~spin.*Building.*app/);
  assert.match(second.text, /Building.*other/);
  assert.match(item.tooltip, /cancel/i);
  assert.ok(item.tooltip.includes(a));
  item.click();
  assert.ok(old.signal.aborted);
  assert.equal(item.visible, false);
  assert.equal(other.signal.aborted, false);
  assert.ok(second.visible);
  const current = await h.next(a);
  old.resolve(failure(frame(a, "stale")));
  other.resolve(success);
  await until(() => !second.visible);
  assert.equal(h.errors.size, 0);
  assert.ok(h.items[2].visible);
  assert.equal(current.signal.aborted, false);
  current.resolve(success);
  await until(() => !h.items[2].visible);
});

test("cancelling compiler reflection skips fallback and ignores late errors and expansions", async t => {
  const client = snapshotClient();
  const h = await host(t, client);
  const entry = await h.write(h.a, "main.cr", "1");
  const probe = await h.next(entry);
  h.items[0].click();
  assert.ok(probe.signal.aborted);
  probe.resolve(failure({ ...frame(entry, "inside hook"), line: 8 }));
  await wait(30);
  assert.equal(h.calls.length, 1);
  const next = await h.next(entry);
  h.items[1].click();
  next.resolve(failure(frame(entry, "late")));
  await wait(30);
  assert.deepEqual(client.messages, []);
  assert.equal(h.errors.size, 0);
  assert.equal(h.log, undefined);
  assert.ok(h.items.every(item => !item.visible));
});

test("a retry shares the same cancel button and late rejection cannot clear prior diagnostics", async t => {
  const h = await host(t, snapshotClient());
  const entry = await h.write(h.a, "main.cr", "1");
  const previous = await h.next(entry);
  previous.resolve(failure(frame(entry, "previous")));
  await until(() => h.errors.has(entry));
  const probe = await h.next(entry);
  probe.resolve(failure({ ...frame(entry, "inside hook"), line: 8 }));
  await until(() => h.calls.length === 3);
  assert.equal(h.items.length, 2);
  h.items[1].click();
  assert.ok(h.calls[2].signal.aborted);
  assert.equal(h.items[1].visible, false);
  h.calls[2].reject(new Error("cancelled"));
  await wait(30);
  assert.equal(h.log, undefined);
  assert.equal(h.errors.get(entry)[0].message, "previous");
});

test("a failed compiler launch dismisses the build indicator", async t => {
  const h = await host(t);
  h.workspace.workspaceFolders.length = 1;
  const entry = await h.write(h.a, "main.cr", "1");
  const call = await h.next(entry);
  assert.ok(h.items[0].visible);
  call.reject(new Error("spawn failed"));
  await until(() => h.errors.has(entry));
  assert.equal(h.items[0].visible, false);
  assert.match(h.errors.get(entry)[0].message, /spawn failed/);
});
