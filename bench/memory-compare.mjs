// Paired runs against the Ameba revision pinned in snapshot.py.
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { connect } from "./lsp.mjs";
import { memory } from "./memory.mjs";

const [, , folder, sdk, before, after] = process.argv;
if (!after) throw Error("usage: node bench/memory-compare.mjs AMEBA SDK_SRC BEFORE AFTER");
const root = realpathSync(folder);
const stdlibPath = realpathSync(sdk);
const source = join(root, "src/ameba/source.cr");
const text = readFileSync(source, "utf8");
const textDocument = { uri: pathToFileURL(source).href };
const at = { textDocument, position: { line: 5, character: 14 } };
assert.match(text.split("\n")[5], /include Reportable/);

async function measure(binary, cache) {
  const client = await connect(root, binary, ["--stdio"], {
    env: { XDG_CACHE_HOME: cache }, initializationOptions: { stdlibPath },
    capabilities: { textDocument: { diagnostic: {} } }
  });
  const rss = memory(client.pid, 25);
  const result = {};
  async function checkpoint(name) {
    await rss.sample();
    assert.ok(rss.latest(), "cannot sample server RSS with ps");
    result[name] = rss.latest();
  }
  async function definition() {
    const hits = await client.request("textDocument/definition", at);
    assert.ok(hits.some(hit => hit.uri.endsWith("/reportable.cr")));
  }
  try {
    await checkpoint("idle");
    client.notify("textDocument/didOpen", {
      textDocument: { ...textDocument, version: 1, languageId: "crystal", text }
    });
    // Request rename first so the startup snapshot includes all consumers.
    const reply = await client.request("textDocument/prepareRename", at);
    assert.equal(reply.placeholder, "Reportable");
    await checkpoint("rename");
    await definition();
    await checkpoint("navigation");
    for (let version = 2; version < 22; version++) {
      client.notify("textDocument/didChange", {
        textDocument: { ...textDocument, version },
        contentChanges: [{ text: version % 2 ? text : text + "\n# edit" }]
      });
      await definition();
    }
    await checkpoint("edited");
  } finally {
    result.peak = rss.stop()?.peakMiB;
    await client.close();
  }
  return result;
}

const runs = { before: [], after: [] };
for (let round = 0; round < 3; round++) {
  const builds = Object.entries({ before, after });
  for (const [name, binary] of round % 2 ? builds.reverse() : builds) {
    const cache = mkdtempSync(join(tmpdir(), "microlite-memory-"));
    try {
      for (const state of ["cold", "warm"]) {
        const values = await measure(binary, cache);
        console.error({ round, name, state, values });
        runs[name].push({ state, values });
      }
    } finally {
      rmSync(cache, { recursive: true, force: true });
    }
  }
}
for (const state of ["cold", "warm"]) {
  for (const key of Object.keys(runs.before[0].values)) {
    const median = rows => rows.filter(r => r.state === state).map(r => r.values[key]).sort((a, b) => a - b)[1];
    const baseline = median(runs.before), candidate = median(runs.after);
    const growth = (candidate / baseline - 1) * 100;
    console.log(state, key, baseline.toFixed(1), "->", candidate.toFixed(1), "MiB", growth.toFixed(1) + "%");
    if (growth > 10) process.exitCode = 1;
  }
}
