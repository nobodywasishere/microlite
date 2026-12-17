import assert from "node:assert/strict";
import { EventEmitter, getEventListeners } from "node:events";
import { mkdtemp, readFile, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { runBuild } from "../build-process.cjs";

// Exercise child processes only in disposable directories, using Node as a
// stand-in for the compiler. No Crystal installation or workspace required.
async function fixture(t) {
  const cwd = await realpath(await mkdtemp(join(tmpdir(), "microlite build 💎 ")));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const options = { cwd: tmpdir(), shell: false, windowsHide: true,
    env: { ...process.env, PWD: tmpdir(), MICROLITE_TEST: "compiler environment" } };
  return { command: { file: process.execPath, options }, cwd };
}

test("preserves argv, the project working directory, UTF-8 and the compiler's exit code", async t => {
  const { command, cwd } = await fixture(t);
  const args = ["build", "src/user name & $(echo nope).cr", "--define", "KEY=\"quoted\"", "Ü"];
  for (const code of [0, 19]) {
    const signal = new AbortController().signal;
    const result = await runBuild(command, ["-e", [
      "console.log(JSON.stringify([process.cwd(),process.env.PWD,process.env.MICROLITE_TEST,...process.argv.slice(1)]));",
      "const data=Buffer.from('error 💎');",
      "process.stderr.write(data.subarray(0,7),()=>setTimeout(()=>process.stderr.write(data.subarray(7)),10));",
      "process.exitCode=" + code
    ].join("\n"), "--", ...args], cwd, signal);
    assert.equal(result.code, code);
    assert.deepEqual(JSON.parse(result.stdout), [cwd, cwd, "compiler environment", ...args]);
    assert.equal(result.stderr, "error 💎");
    assert.equal(getEventListeners(signal, "abort").length, 0);
  }
  assert.equal(command.options.env.PWD, tmpdir());
});

test("pre-cancelled builds never launch, failed launches reject", async t => {
  const { command, cwd } = await fixture(t);
  command.file = join(cwd, "missing.exe");
  assert.equal(await runBuild(command, [], cwd, AbortSignal.abort()), undefined);
  await assert.rejects(runBuild(command, [], cwd, new AbortController().signal), { code: "ENOENT" });
});

test("timeouts and aggregate output overflow reject instead of returning truncated diagnostics", async t => {
  const { command, cwd } = await fixture(t);
  const signal = new AbortController().signal;
  await assert.rejects(runBuild(command, ["-e", "setInterval(()=>{}, 1000)"], cwd, signal, 100), /timed out/);
  const flood = "const b=Buffer.alloc(2*1024*1024+1); process.stdout.write(b,()=>process.stderr.write(b));";
  await assert.rejects(runBuild(command, ["-e", flood], cwd, signal, 5000), /output exceeded/);
  assert.equal(getEventListeners(signal, "abort").length, 0);
});

test("a signal crash is distinct from a nonzero build", { skip: process.platform === "win32" }, async t => {
  const { command, cwd } = await fixture(t);
  await assert.rejects(runBuild(command, ["-e", "process.kill(process.pid,'SIGTERM')"], cwd,
    new AbortController().signal, 5000), /SIGTERM/);
});

async function until(predicate) {
  const deadline = Date.now() + 4000;
  do {
    const result = await predicate();
    if (result) return result;
    await delay(20);
  } while (Date.now() < deadline);
  assert.fail("timed out waiting for fixture child processes");
}

async function stopped(pid) {
  try {
    process.kill(pid, 0);
    // Container init may not yet have reaped an exited descendant.
    if (process.platform === "linux") return (await readFile("/proc/" + pid + "/stat", "utf8")).includes(") Z ");
    return false;
  } catch (error) {
    if (error.code === "ESRCH" || error.code === "ENOENT") return true;
    throw error;
  }
}

test("cancelling a running build stops the compiler and its inherited macro process", async t => {
  const { command, cwd } = await fixture(t);
  const controller = new AbortController();
  t.after(() => controller.abort());
  const macro = [
    "require('node:fs').writeFileSync('ready', JSON.stringify([process.ppid, process.pid]));",
    "setTimeout(()=>{}, 10000);"
  ].join("\n");
  const build = "require('node:child_process').spawn(process.execPath, ['-e'," +
    JSON.stringify(macro) + "], {stdio:'inherit',windowsHide:true});";
  const running = runBuild(command, ["-e", build], cwd, controller.signal, 8000);
  const [parent, grandchild] = await until(async () => {
    const data = await readFile(join(cwd, "ready"), "utf8").catch(() => "");
    if (data.endsWith("]")) return JSON.parse(data);
  });
  controller.abort();
  assert.equal(await running, undefined);
  await until(async () => await stopped(parent) && await stopped(grandchild));
  assert.equal(getEventListeners(controller.signal, "abort").length, 0);
});

test("Windows launches with literal arguments and cancels through the system taskkill", async () => {
  const source = await readFile(new URL("../build-process.cjs", import.meta.url), "utf8");
  for (const fail of [false, true]) {
    const module = { exports: {} };
    const child = Object.assign(new EventEmitter(), {
      pid: 321, stdout: new PassThrough(), stderr: new PassThrough(),
      kill(signal) { this.fallback = signal; }
    });
    const launches = [];
    const processes = {
      spawn(...argv) { launches.push(argv); return child; },
      execFile(file, args, options, done) {
        launches.push([file, args, options]);
        assert.equal(child.stdout.destroyed, false);
        queueMicrotask(() => done(fail ? new Error("taskkill failed") : null));
      }
    };
    const root = "D:\\Windows";
    const cwd = "C:\\app %PATH% & hello";
    const file = "D:\\Crystal SDK\\bin\\crystal.exe";
    const env = { PATH: "D:\\Crystal SDK\\bin" };
    const args = ["build", "src\\a b.cr", "--flag", "A&B", "100%"];
    const path = await import("node:path");
    new Function("module", "require", "process", source)(
      module, id => id === "node:child_process" ? processes : path,
      { platform: "win32", env: { SystemRoot: root } }
    );
    const controller = new AbortController();
    const pending = module.exports.runBuild({ file, options: { cwd: "D:\\", env } }, args, cwd, controller.signal);
    controller.abort();
    child.emit("close", 1);
    assert.equal(await pending, undefined);
    assert.deepEqual(launches[0], [file, args, {
      cwd, env: { ...env, PWD: cwd }, shell: false, windowsHide: true,
      detached: false, stdio: ["ignore", "pipe", "pipe"]
    }]);
    assert.deepEqual(launches[1], [root + "\\System32\\taskkill.exe", ["/PID", "321", "/T", "/F"], {
      cwd: root + "\\System32", windowsHide: true, shell: false, timeout: 5000
    }]);
    assert.equal(child.fallback, fail ? "SIGKILL" : undefined);
  }
});
