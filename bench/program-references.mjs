// Measure one uncached search in a fresh process, after indexing has settled.
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { connect } from "./lsp.mjs";

const [, , before, after] = process.argv;
if (!after) throw Error("usage: node bench/program-references.mjs BEFORE AFTER");
const dir = realpathSync(mkdtempSync(join(tmpdir(), "microlite-references-")));
const root = join(dir, "app");
const document = name => ({ uri: pathToFileURL(join(root, name + ".cr")).href });
const text = "class Shared; end\n";
const callers = Array.from({ length: 32 }, (_, i) => "f" + i);
const results = { cold: { before: [], after: [] }, warm: { before: [], after: [] } };
let baseline;

async function measure(binary, cache) {
  const client = await connect(root, binary, ["--stdio"], {
    env: { XDG_CACHE_HOME: cache }, initializationOptions: { stdlibPath: false },
    capabilities: { textDocument: { diagnostic: {} } },
    serverStderr: process.env.MICROLITE_PROFILE ? "inherit" : "ignore"
  });
  try {
    const textDocument = document("base");
    client.notify("textDocument/didOpen", {
      textDocument: { ...textDocument, version: 1, languageId: "crystal", text }
    });
    const start = performance.now();
    const hits = await client.request("textDocument/references", {
      textDocument, position: { line: 0, character: 7 }, context: { includeDeclaration: true }
    });
    const elapsed = performance.now() - start;
    assert.deepEqual(hits.map(hit => hit.uri).sort(), ["base", ...callers].map(name => document(name).uri).sort());
    baseline ??= hits;
    assert.deepEqual(hits, baseline);
    return elapsed;
  } finally {
    await client.close();
  }
}

try {
  mkdirSync(root);
  const write = (name, source) => writeFileSync(join(root, name + ".cr"), source);
  write("base", text);
  for (const file of callers) write(file, 'require "./base"\nShared.new\n');
  const imports = callers.map(name => 'require "./' + name + '"\n').join("");
  for (let i = 0; i < 8; i++) write("root" + i, imports);
  for (let round = 0; round < 7; round++) {
    const builds = Object.entries({ before, after });
    if (round % 2) builds.reverse();
    for (const [name, binary] of builds) {
      const cache = join(dir, name + round);
      for (const runs of Object.values(results)) runs[name].push(await measure(binary, cache));
    }
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}

for (const [state, runs] of Object.entries(results)) {
  const median = values => values.sort((a, b) => a - b)[Math.floor(values.length / 2)];
  const a = median(runs.before), b = median(runs.after);
  console.log(state, a.toFixed(2), "->", b.toFixed(2), "ms", (100 * (b / a - 1)).toFixed(1) + "%");
}
