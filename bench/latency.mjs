// Trusted workspaces only. The concurrent compiler can execute project macros.
import { execFile, spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { promisify } from "node:util";
import { connect } from "./lsp.mjs";
import { probes } from "./probes.mjs";
import { scorer } from "./score.mjs";

const [, , folder, path, program, ...args] = process.argv;
const split = args.indexOf("--");
if (!program || split < 0 || split + 1 === args.length)
  throw Error("usage: node bench/latency.mjs ROOT PROBES SERVER [ARGS...] -- ENTRYPOINT [CRYSTAL_FLAGS...]");
const root = realpathSync(folder);
const buildArgs = ["build", "--no-codegen", "--no-debug", "--no-color", "--stats", ...args.slice(split + 1)];
const { queries, open } = probes(root, path);
const score = scorer(root, process.env.SDK_COPY && realpathSync(process.env.SDK_COPY));
const rounds = Number(process.env.ROUNDS ?? 1);
if (!Number.isInteger(rounds) || rounds < 1) throw Error("ROUNDS must be a positive integer");

async function startBuild() {
  const child = spawn("crystal", buildArgs, {
    cwd: root, stdio: ["ignore", "pipe", "inherit"], timeout: 120_000
  });
  let output = "";
  let ready;
  const started = new Promise(resolve => ready = resolve);
  const done = new Promise((resolve, reject) => {
    child.on("error", reject);
    child.on("close", code => {
      if (code !== 0 || !output.includes("Semantic (main)")) reject(Error("compiler failed or emitted no semantic progress: " + output));
      else resolve();
    });
  });
  child.stdout.on("data", chunk => {
    output += chunk;
    // --progress can buffer until exit on a pipe. --stats writes a line
    // after each completed stage. Begin after the first semantic stage.
    if (output.includes("Semantic (top level)") && !output.includes("Semantic (main)")) ready();
  });
  await Promise.race([started, done]);
  if (child.exitCode !== null) throw Error("compiler exited before measurement could start");
  return { child, done };
}

// Resident size of the language server process only. A denied or unsupported
// ps reports null, never zero. Sampling is asynchronous to avoid stalling IPC.
const execute = promisify(execFile);
function memory(pid) {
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
      } catch {
        failed = true;
      }
    })();
    await pending;
    pending = undefined;
  }
  const timer = setInterval(sample, 500);
  return {
    sample,
    stop() {
      clearInterval(timer);
      return samples.length ? { samples: samples.length, firstMiB: samples[0], peakMiB: Math.max(...samples), lastMiB: samples.at(-1) } : null;
    }
  };
}

function answered(method, reply, name, expected) {
  switch (method) {
    case "definition": return score(expected, reply).status === "correct";
    case "hover": return !!(reply?.contents?.value ?? reply?.contents)?.length;
    case "references": return !!reply?.length;
    case "completion": return (reply?.items ?? reply ?? []).some(item =>
      [item.filterText, item.insertText, item.label, item.textEdit?.newText].includes(name));
  }
}

const started = performance.now();
const client = await connect(root, program, args.slice(0, split), { waitMs: process.env.WAIT_MS && +process.env.WAIT_MS });
const startupMs = performance.now() - started;
const rss = memory(client.pid);
let build, builds = 0;
try {
  const methods = ["definition", "hover", "references", "completion"];
  const supported = methods.filter(method => client.info.capabilities[method + "Provider"]);
  console.error(client.info.serverInfo || program, { startupMs, ready: client.ready, buildArgs,
    skipped: methods.filter(m => !supported.includes(m)), rounds });
  if (!supported.length) throw Error("no supported methods");
  await rss.sample();
  for (const phase of ["first", "warm", "rebuilding"]) {
    const rows = [];
    for (let i = 0; i < (phase === "first" ? 1 : rounds); i++) {
      for (const probe of phase === "first" ? [queries[0]] : queries) {
        const { file, position, source, name, expected, dotted } = probe;
        const textDocument = open(client, file);
        for (const method of supported) {
          if (method === "completion" && !dotted) continue;
          const params = { textDocument, position };
          if (method === "references") params.context = { includeDeclaration: true };
          if (method === "completion") params.context = { triggerKind: 2, triggerCharacter: "." };
          if (phase === "rebuilding" && (!build || build.child.exitCode !== null)) {
            await build?.done;
            build = await startBuild();
            builds++;
          }
          const start = performance.now();
          const reply = await client.request("textDocument/" + method, params);
          const ms = performance.now() - start;
          const overlapped = build && build.child.exitCode === null;
          const row = { phase, source, method, ms, answered: answered(method, reply, name, expected), overlapped };
          rows.push(row);
          console.log(JSON.stringify(row));
        }
      }
    }
    for (const method of supported) {
      const set = rows.filter(row => row.method === method).sort((a, b) => a.ms - b.ms);
      if (!set.length) continue;
      const p = quantile => set[Math.ceil(set.length * quantile) - 1].ms.toFixed(2);
      console.error(phase, method, "hits", set.filter(r => r.answered).length + "/" + set.length,
        "ms p50", p(.5), "p95", p(.95), build ? "throughout build " + set.filter(r => r.overlapped).length : "");
    }
  }
  await build?.done;
  await rss.sample();
} finally {
  console.error({ builds, serverRSS: rss.stop() });
  if (build && build.child.exitCode === null) build.child.kill();
  await client.close();
}
