const { spawn, execFile } = require("node:child_process");
const { win32 } = require("node:path");

const maxOutput = 4 * 1024 * 1024;
const windows = process.platform === "win32";

// The compiler can have children of its own (macros and linkers). On POSIX
// spawn gives the build its own process group. On Windows use the system
// executable directly, never a taskkill found in the project or on PATH.
function killTree(child, done) {
  const { pid } = child;
  if (!Number.isSafeInteger(pid) || pid <= 1) return done();
  function fallback() {
    if (child.exitCode == null && child.signalCode == null) {
      try { child.kill("SIGKILL"); } catch { /* already gone */ }
    }
    done();
  }
  if (!windows) {
    try { process.kill(-pid, "SIGKILL"); } catch { return fallback(); }
    return done();
  }
  if (child.exitCode != null || child.signalCode != null) return done();
  const root = process.env.SystemRoot || "C:\\Windows";
  if (!/^[a-z]:[\\/]/i.test(root)) return fallback();
  const cwd = win32.join(root, "System32");
  try {
    execFile(win32.join(cwd, "taskkill.exe"), ["/PID", String(pid), "/T", "/F"], {
      cwd, windowsHide: true, shell: false, timeout: 5000
    }, error => error ? fallback() : done());
  } catch { fallback(); }
}

function runBuild(command, args, cwd, signal, timeout = 300000) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return resolve();
    const child = spawn(command.file, args, {
      cwd, env: { ...command.options.env, PWD: cwd },
      detached: !windows, windowsHide: true, shell: false,
      stdio: [command.input == null ? "ignore" : "pipe", "pipe", "pipe"]
    });
    const stdout = [], stderr = [];
    let bytes = 0, finished = false;
    const abort = () => stop();
    const timer = setTimeout(() => stop(new Error("Crystal build timed out after " + timeout + " ms")), timeout);
    function finish() {
      if (finished) return false;
      finished = true;
      clearTimeout(timer);
      signal?.removeEventListener("abort", abort);
      return true;
    }
    function stop(error) {
      if (!finish()) return;
      // Keep draining until taskkill has identified descendants. Breaking
      // the compiler's pipe first can make it exit before the tree lookup.
      killTree(child, () => {
        child.stdout.destroy();
        child.stderr.destroy();
        if (error) reject(error);
        else resolve();
      });
    }
    function collect(stream, chunks) {
      stream.on("error", stop);
      stream.on("data", chunk => {
        if (finished) return;
        bytes += chunk.length;
        if (bytes > maxOutput) return stop(new Error("Crystal build output exceeded 4 MiB"));
        chunks.push(chunk);
      });
    }
    collect(child.stdout, stdout);
    collect(child.stderr, stderr);
    child.on("error", stop);
    if (child.stdin) {
      child.stdin.on("error", error => {
        // A compiler rejecting its arguments can exit before reading stdin.
        if (error.code !== "EPIPE") stop(error);
      });
      child.stdin.end(command.input);
    }
    child.once("exit", (_, reason) => {
      if (reason) stop(new Error("Crystal build terminated by " + reason));
    });
    child.once("close", (code, reason) => {
      if (code == null) return stop(new Error("Crystal build terminated by " + reason));
      if (!finish()) return;
      const output = Buffer.concat(stdout);
      resolve({ code, stdout: command.rawOutput ? output : output.toString(), stderr: Buffer.concat(stderr).toString() });
    });
    signal?.addEventListener("abort", abort, { once: true });
  });
}

module.exports = { runBuild };
