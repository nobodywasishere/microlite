// Compare native servers with identical SDK sources and independent caches.
// The first build is the uncached release. Rotate launch order each round.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { connect } from "./lsp.mjs";
import { startupRegressions } from "./phase-stats.mjs";
import { memory } from "./memory.mjs";

const paired = process.argv[2] === "--paired";
const [sdk, project, file, anchor, token, first, ...builds] = process.argv.slice(paired ? 3 : 2);
if (builds.length < 2 || !["references", "definition"].includes(first)) {
  throw Error("usage: node bench/release-compare.mjs [--paired] SDK ROOT FILE ANCHOR TOKEN definition|references RELEASE [BEFORE] CURRENT");
}
const root = realpathSync(project);
const source = join(root, file);
const text = readFileSync(source, "utf8");
const lines = text.split("\n");
const line = lines.findIndex(s => s.includes(anchor));
assert.ok(line >= 0 && lines[line].includes(token), "missing probe");
const textDocument = { uri: pathToFileURL(source).href };
const position = { line, character: lines[line].indexOf(token) + 1 };
const requests = { first, hover: "hover", repeat: "definition" };
if (first === "definition" && process.env.WITH_REFERENCES) requests.refs = "references";
Object.assign(requests, { edited: "definition", diagnostic: "diagnostic" });

async function measure(binary, cache) {
  let rss, client;
  try {
    const launch = performance.now();
    client = await connect(root, resolve(binary), ["--stdio"], {
      onSpawn(pid) { rss = memory(pid, 25); },
      env: { XDG_CACHE_HOME: cache },
      initializationOptions: { stdlibPath: realpathSync(sdk) },
      capabilities: { textDocument: { diagnostic: {} } }
    });
    const ms = { indexed: performance.now() - launch };
    const hashes = {}, hits = {};
    for (const [name, method] of Object.entries(requests)) {
      const start = performance.now();
      if (name === "first") {
        client.notify("textDocument/didOpen", {
          textDocument: { ...textDocument, version: 1, languageId: "crystal", text }
        });
      } else if (name === "edited") {
        client.notify("textDocument/didChange", {
          textDocument: { ...textDocument, version: 2 }, contentChanges: [{ text: text + "\n# edit" }]
        });
      }
      const params = { textDocument };
      if (method !== "diagnostic") params.position = position;
      if (method === "references") params.context = { includeDeclaration: true };
      const response = await client.request("textDocument/" + method, params);
      ms[name] = performance.now() - start;
      if (name === "first") {
        ms.ready = performance.now() - launch;
        await rss.sample();
      }
      hits[name] = response?.items?.length ?? response?.length ?? !!response;
      hashes[name] = createHash("sha256").update(JSON.stringify(response)).digest("hex").slice(0, 16);
    }
    await rss.sample();
    const mem = rss.stop();
    assert.ok(mem, "ps could not sample server RSS");
    const graph = readdirSync(cache, { recursive: true }).find(f => f.endsWith("graph.bin"));
    const bytes = graph && statSync(join(cache, graph)).size;
    return { ms, hashes, hits, mem, bytes };
  } finally {
    rss?.stop();
    await client?.close();
  }
}

const runs = builds.map(() => []);
for (let round = 0; round < 3; round++) {
  for (let i = 0; i < builds.length; i++) {
    const build = (round + i) % builds.length;
    const cache = mkdtempSync(join(tmpdir(), "microlite-release-"));
    try {
      for (const state of paired || build ? ["empty", "cold", "warm"] : ["stock"]) {
        if (state === "cold") rmSync(join(cache, "microlite", "projects"), { recursive: true, force: true });
        const result = await measure(builds[build], cache);
        runs[build].push({ state, ...result });
        console.log(JSON.stringify({ project, file, first, round, binary: builds[build], state, ...result }));
      }
    } finally {
      rmSync(cache, { recursive: true, force: true });
    }
  }
}

for (const failure of startupRegressions(runs[0], runs.at(-1))) {
  console.error("Startup regression", failure);
  process.exitCode = 1;
}
