import assert from "node:assert/strict";
import { access, mkdir, mkdtemp, readFile, realpath, rm, stat, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { generators } from "../generators.cjs";

const main = await readFile(new URL("../main.cjs", import.meta.url), "utf8");
const argv = ["", "a b", "$(echo no)", "x\ny", "💫"];
const output = "  module 👋\nend\n\n";

async function fixture(t, build) {
  const cwd = await realpath(await mkdtemp(join(tmpdir(), "microlite generator 🐦 ")));
  const source = join(cwd, "generator.cr");
  await writeFile(source, "# test fixture");
  await mkdir(join(cwd, "sdk"));
  await writeFile(join(cwd, "sdk", "prelude.cr"), "");
  const calls = [];
  const compiler = async () => ({ file: "fake", options: { env: {} } });
  const runner = generators(cwd, compiler, "sdk", async (cmd, args, root, signal, timeout) => {
    const call = { cmd, args, root, signal, timeout };
    calls.push(call);
    return build ? build(call) : { code: 0, stdout: Buffer.from(output) };
  });
  t.after(async () => {
    await runner.reset(true);
    await rm(cwd, { recursive: true, force: true });
  });
  const run = (flags = ["unix", "darwin", "custom"]) => runner.run(source, { argv, flags });
  return { cwd, source, runner, calls, run };
}

test("serialize generators, compile once per target, preserve exact argv and stdout", async t => {
  const { calls, run, source, cwd, runner } = await fixture(t);
  assert.deepEqual(await Promise.all([run(), run()]), [output, output]);
  assert.equal(calls.length, 3);
  const [build, a, b] = calls;
  const binary = build.args.at(-1);
  assert.equal(build.cmd.file, "fake");
  assert.deepEqual(build.args, ["build", "--no-debug", "--no-color", "-D", "custom", source, "-o", binary]);
  assert.ok(build.cmd.options.env.CRYSTAL_PATH.endsWith(join(cwd, "sdk")));
  if (process.platform !== "win32") assert.equal((await stat(dirname(binary))).mode & 0o077, 0);
  for (const call of [a, b]) {
    assert.equal(call.cmd.file, binary);
    assert.equal(call.cmd.rawOutput, true);
    assert.ok(call.cmd.options.env.CRYSTAL_PATH.endsWith(join(cwd, "sdk")));
    assert.deepEqual(call.args, argv);
    assert.equal(call.root, cwd);
    assert.ok(call.timeout < build.timeout);
  }
  await runner.reset(false);
  await run();
  assert.equal(calls.length, 4);
  await run(["different"]);
  assert.equal(calls.length, 6);
  assert.notEqual(calls.at(-1).cmd.file, binary);
  await runner.reset(true);
  await assert.rejects(access(dirname(binary)), { code: "ENOENT" });
  await run();
  assert.equal(calls.length, 8);
  assert.notEqual(calls.at(-1).cmd.file, binary);
});

test("reject invalid or symlinked generators without launching a compiler", async t => {
  const { runner, cwd, calls } = await fixture(t);
  await assert.rejects(runner.run(join(cwd, "script"), { argv }));
  await assert.rejects(runner.run(join(cwd, "..", "other.cr"), { argv }));
  if (process.platform !== "win32") {
    await symlink(cwd, join(cwd, "link"));
    await assert.rejects(runner.run(join(cwd, "link", "generator.cr"), { argv }));
  }
  assert.deepEqual(calls, []);
});

test("failed builds and generator exits cannot publish partial stdout or poison the queue", async t => {
  let attempt = 0;
  const { run, calls } = await fixture(t, () => ({ code: ++attempt % 2, stdout: Buffer.from("partial") }));
  await assert.rejects(run(), /build failed/);
  await assert.rejects(run(), /Generator failed/);
  assert.equal(calls.at(1).cmd.file, "fake");
  assert.equal(await run(), "partial");
  assert.equal(calls.length, 4);
});

test("invalidation aborts in-flight compilation and cancels queued jobs", async t => {
  const started = Promise.withResolvers();
  const { runner, run, calls } = await fixture(t, ({ signal }) => {
    started.resolve();
    return new Promise(resolve => signal.addEventListener("abort", () => resolve({ code: 0 })));
  });
  const pending = Promise.all([run(), run()]);
  await started.promise;
  await runner.reset(true);
  assert.deepEqual(await pending, [undefined, undefined]);
  assert.equal(calls.length, 1);
});

const asUri = raw => {
  const url = new URL(raw);
  return { scheme: url.protocol.slice(0, -1), path: url.pathname, fsPath: fileURLToPath(url), toString: () => url.href };
};
const folder = name => ({ name, uri: asUri(pathToFileURL(join(tmpdir(), name))) });
const a = folder("a"), b = folder("b");
const request = (f = a, extra = {}) => ({
  kind: "run", ticket: 1, rootUri: f.uri + "/", uri: f.uri + "/generator.cr", flags: [], argv, ...extra
});

function host(t, { trusted = true, browser = false, remoteName } = {}) {
  const calls = [], messages = [], resets = [], items = [], prompts = [];
  const host = { calls, messages, resets, items, prompts, result: () => output };
  const workspace = {
    isTrusted: trusted, workspaceFolders: [a, b], textDocuments: [],
    getWorkspaceFolder: uri => workspace.workspaceFolders.find(f => String(uri).startsWith(f.uri + "/")),
    onDidChangeWorkspaceFolders(fn) { host.remove = fn; return { dispose() {} }; }
  };
  const vscode = {
    workspace, env: { remoteName }, Uri: { parse: asUri }, StatusBarAlignment: { Left: 1 },
    commands: {
      registerCommand(command, allow) {
        assert.equal(command, "microlite.allowMacroGenerators");
        host.allow = allow;
        return { dispose() {} };
      }
    },
    window: {
      async showWarningMessage(message, options, choice) {
        assert.equal(options.modal, true);
        prompts.push({ message, detail: options.detail });
        return host.approved && choice;
      },
      showInformationMessage() { host.informed = true; },
      createStatusBarItem(name) {
        assert.equal(name, "microlite.partial");
        const item = { show() { this.visible = true; }, dispose() { this.visible = false; } };
        items.push(item);
        return item;
      }
    }
  };
  const context = { subscriptions: [] };
  const client = {
    workspaceFolders: [a, b].map(f => ({ uri: String(f.uri) })), stale: new Set(),
    notify(method, params) { messages.push({ method, ...params }); }
  };
  const load = name => {
    if (name === "vscode") return vscode;
    assert.equal(name, "./generators.cjs");
    return { generators(cwd) {
      return {
        reset(rebuild) { resets.push({ cwd, rebuild }); },
        run(file, req) { calls.push({ cwd, file, req }); return host.result(); }
      };
    } };
  };
  const create = new Function("require", "exports", "Worker", main + "\nreturn generatorHost;")(
    load, {}, browser ? class {} : undefined
  );
  const api = create(context, client);
  t.after(() => context.subscriptions.splice(0).forEach(d => d.dispose()));
  return Object.assign(host, api, { workspace, client,
    async consent() { host.approved = true; await host.allow(String(a.uri)); } });
}

test("session authorization is affirmative, per folder, revocable and independent of build checks", async t => {
  const h = host(t);
  await h.accept(request());
  assert.equal(h.messages.at(-1).state, "unavailable");
  assert.ok(h.items[0].visible);
  assert.deepEqual(h.items[0].command.arguments, [String(a.uri)]);
  assert.deepEqual(h.prompts, []);
  await h.allow(String(a.uri));
  assert.ok(h.prompts[0].detail.includes(a.uri.fsPath));
  await h.accept(request());
  assert.equal(h.calls.length, 0);
  await h.consent();
  assert.equal(h.items[0].visible, false);
  assert.deepEqual(h.messages.at(-1), { method: "microlite/invalidateRuns", rootUri: String(a.uri) });
  await h.accept(request());
  assert.equal(h.messages.at(-1).text, output);
  assert.equal(h.calls.length, 1);
  await h.accept(request(b));
  assert.equal(h.messages.at(-1).state, "unavailable");
  assert.equal(h.calls.length, 1);
  h.remove({ removed: [a] });
  await h.accept(request());
  assert.equal(h.calls.length, 1);
});

test("web, remote and untrusted folders neither prompt nor invoke generators", async t => {
  for (const mode of [{ trusted: false }, { remoteName: "ssh" }, { browser: true }]) {
    const h = host(t, mode);
    await h.consent();
    assert.ok(h.informed);
    await h.accept(request());
    assert.equal(h.items[0].command, undefined);
    assert.equal(h.messages.at(-1).state, "unavailable");
    assert.deepEqual(h.prompts, []);
    assert.deepEqual(h.calls, []);
  }
});

test("pinned versions, stale configuration, foreign folders and dirty documents block execution", async t => {
  const h = host(t);
  await h.consent();
  await h.accept(request(a, { crystalVersion: "1.16.0" }));
  assert.match(h.items.at(-1).tooltip, /pinned/);
  await h.accept(request(a, { uri: b.uri + "/generator.cr" }));
  assert.match(h.items.at(-1).tooltip, /outside/);
  const uri = asUri(a.uri + "/data.json");
  h.workspace.textDocuments.push({ uri, isDirty: true });
  await h.accept(request());
  assert.match(h.items.at(-1).tooltip, /unsaved/);
  h.workspace.textDocuments = [];
  h.client.stale.add(String(a.uri));
  await h.accept(request());
  assert.match(h.items.at(-1).tooltip, /Reload/);
  assert.deepEqual(h.calls, []);
});

test("stale output cannot reappear across edits, saves and entrypoint switches", async t => {
  const h = host(t);
  await h.consent();
  const pending = Promise.withResolvers();
  h.result = () => pending.promise;
  const result = h.accept(request());
  h.changed(asUri(a.uri + "/data.txt"), true);
  assert.equal(h.resets.at(-1).rebuild, false);
  pending.resolve("old");
  await result;
  assert.ok(!h.messages.some(m => m.text === "old"));
  h.changed(asUri(a.uri + "/required.cr"), true);
  assert.equal(h.resets.at(-1).rebuild, true);
  h.clear(String(a.uri));
  assert.equal(h.resets.at(-1).rebuild, true);
});

test("missing compiler and errors leave a single partial analysis indicator with no stderr", async t => {
  const h = host(t);
  await h.consent();
  h.result = () => undefined;
  await h.accept(request());
  assert.match(h.items.at(-1).tooltip, /compiler/);
  h.result = () => { throw new Error("secret"); };
  await h.accept(request());
  assert.equal(h.messages.at(-1).state, "error");
  assert.equal(h.items.length, 1);
  assert.doesNotMatch(h.items.at(-1).tooltip, /secret/);
});

test("invalidate on a dirty transition and on discard, without rerunning on every keystroke", async t => {
  const h = host(t);
  await h.consent();
  h.messages.length = 0;
  const uri = asUri(a.uri + "/input.json");
  const doc = { uri, isDirty: false };
  h.workspace.textDocuments.push(doc);
  h.changed(uri);
  assert.equal(h.messages.length, 0);
  doc.isDirty = true;
  h.changed(uri);
  h.changed(uri);
  assert.equal(h.messages.length, 1);
  await h.accept(request());
  assert.deepEqual(h.calls, []);
  h.workspace.textDocuments = [];
  h.changed(uri);
  assert.equal(h.messages.at(-1).method, "microlite/invalidateRuns");
  await h.accept(request());
  assert.equal(h.messages.at(-1).text, output);
});

test("an unavailable compiler on save reports partial diagnostics without asking to run generators", t => {
  const h = host(t);
  h.compilerMissing(String(a.uri), true);
  h.compilerMissing(String(b.uri), true);
  assert.equal(h.items.length, 1);
  assert.match(h.items[0].tooltip, /Build diagnostics/);
  assert.equal(h.items[0].command, undefined);
  assert.deepEqual(h.prompts, []);
  h.compilerMissing(String(a.uri), false);
  assert.equal(h.items[0].visible, true);
  h.compilerMissing(String(b.uri), false);
  assert.equal(h.items[0].visible, false);
});

test("invalid generator output cannot turn replacement characters into synthetic declarations", async t => {
  const { run } = await fixture(t, () => ({ code: 0, stdout: Buffer.from([0xff]) }));
  await assert.rejects(run(), /utf-8/i);
});

test("reject generator output above the interpreter's byte budget", async t => {
  const { run } = await fixture(t, () => ({ code: 0, stdout: Buffer.alloc(64 * 1024 + 1) }));
  await assert.rejects(run(), /too large/);
});
