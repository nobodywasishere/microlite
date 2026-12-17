// Local, explicitly authorized workspaces only. Rust caches invocations. This
// host serializes child processes and reuses binaries until a source changes.
const fs = require("node:fs/promises");
const os = require("node:os");
const path = require("node:path");
const { runBuild } = require("./build-process.cjs");
const { configureBuild } = require("./checks.cjs");

function generators(cwd, compiler, stdlibPath, build = runBuild) {
  let controller = new AbortController(), queue = Promise.resolve(), dir;
  const binaries = new Map();

  async function invoke(file, { argv, flags }, signal) {
    if (signal.aborted) return;
    const relative = path.relative(cwd, file);
    if (!relative.endsWith(".cr") || path.isAbsolute(relative) || relative.startsWith(".." + path.sep)) {
      throw new Error("Invalid generator path");
    }
    // Recheck on every invocation. Even a cached executable can outlive
    // a path component's replacement with a symlink.
    let current = cwd;
    for (const part of relative.split(path.sep)) {
      current = path.join(current, part);
      if ((await fs.lstat(current)).isSymbolicLink()) throw new Error("Symlinked generator path");
    }
    const command = await compiler();
    if (!command || signal.aborted) return;
    const args = ["build", "--no-debug", "--no-color"];
    await configureBuild(command, args, cwd, flags, stdlibPath);
    const key = JSON.stringify([command.file, command.options.env.CRYSTAL_PATH, file, args]);
    let binary = binaries.get(key);
    if (!binary) {
      dir ??= await fs.mkdtemp(path.join(os.tmpdir(), "microlite-generators-"));
      binary = path.join(dir, String(binaries.size) + (process.platform === "win32" ? ".exe" : ""));
      const result = await build(command, [...args, file, "-o", binary], cwd, signal, 60000);
      if (signal.aborted) return;
      if (result?.code !== 0) throw new Error("Generator build failed");
      binaries.set(key, binary);
    }
    const output = await build({ ...command, file: binary, rawOutput: true }, argv, cwd, signal, 15000);
    if (signal.aborted) return;
    if (output?.code !== 0) throw new Error("Generator failed");
    // Match the interpreter's generated source budget before crossing WASM.
    if (output.stdout.byteLength > 64 * 1024) throw new Error("Generator output too large");
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(output.stdout);
  }

  function run(file, request) {
    const { signal } = controller;
    const result = queue.then(() => invoke(file, request, signal));
    queue = result.catch(() => {});
    return result;
  }

  function reset(rebuild) {
    controller.abort();
    controller = new AbortController();
    if (rebuild) queue = queue.then(async () => {
      binaries.clear();
      const old = dir;
      dir = undefined;
      if (old) await fs.rm(old, { recursive: true, force: true }).catch(() => {});
    });
    return queue;
  }
  return { run, reset };
}

module.exports = { generators };
