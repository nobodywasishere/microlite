import { execFile } from "node:child_process";
import { promisify } from "node:util";

// Resident size of the language server process only. A denied or unsupported
// ps reports null, never zero. Sampling is asynchronous to avoid stalling IPC.
const execute = promisify(execFile);
export function memory(pid, intervalMs = 500) {
  const samples = [];
  let pending, failed = false;
  async function sample() {
    if (failed) return;
    if (pending) return pending;
    pending = (async () => {
      try {
        const { stdout } = await execute("ps", ["-o", "rss=", "-p", String(pid)]);
        const kib = Number(stdout.trim());
        if (kib > 0) samples.push(kib / 1024);
        else failed = true;
      } catch {
        failed = true;
      }
    })();
    await pending;
    pending = undefined;
  }
  const timer = setInterval(sample, intervalMs);
  return {
    sample,
    latest: () => failed ? null : samples.at(-1) ?? null,
    stop() {
      clearInterval(timer);
      return samples.length ? { samples: samples.length, firstMiB: samples[0], peakMiB: Math.max(...samples), lastMiB: samples.at(-1) } : null;
    }
  };
}
