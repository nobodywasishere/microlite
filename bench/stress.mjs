// Repeated edits and actual disk saves in a disposable copy of the prepared
// project. No compiler builds. The editor's on-save compiler runs separately.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { cpSync, lstatSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { connect } from "./lsp.mjs";
import { memory } from "./memory.mjs";
import { probes } from "./probes.mjs";
import { scorer } from "./score.mjs";

const [, , folder, program, count = "1000", report] = process.argv;
if (!program || !/^[1-9]\d*$/.test(count)) throw Error("usage: node bench/stress.mjs PREPARED_ROOT MICROLITE [CYCLES] [REPORT.json]");
const binary = realpathSync(program);
const sha256 = createHash("sha256").update(readFileSync(binary)).digest("hex");
const root = mkdtempSync(join(realpathSync(tmpdir()), "microlite-stress-"));
const times = new Map();
let client, rss;
try {
  for (const part of ["src", "spec", "lib", "shard.yml", "shard.lock", ".microlite.json"]) {
    cpSync(join(folder, part), join(root, part), {
      recursive: true, filter: path => !lstatSync(path).isSymbolicLink()
    });
  }
  const { queries } = probes(root, new URL("./crystal-1.22.3.txt", import.meta.url));
  const score = scorer(root);
  const start = performance.now();
  client = await connect(root, binary, ["--stdio"]);
  console.error({ sha256, ready: client.ready, startupMs: performance.now() - start, cycles: +count });
  rss = memory(client.pid);
  await rss.sample();
  console.log(JSON.stringify({ cycle: 0, rssMiB: rss.latest() }));

  const notify = (method, params) => client.notify("textDocument/" + method, params);
  async function measure(key, method, params, before = performance.now()) {
    const result = await client.request("textDocument/" + method, params);
    const elapsed = performance.now() - before;
    if (!times.has(key)) times.set(key, []);
    times.get(key).push(elapsed);
    return result;
  }

  let version = 0;
  const baseline = new Map();
  for (let cycle = 1; cycle <= +count; cycle++) {
    const { file, source, expected, position, dotted } = queries[(cycle - 1) % queries.length];
    const path = join(root, file);
    const uri = pathToFileURL(path).href;
    const textDocument = { uri };
    const original = readFileSync(path, "utf8");
    const open = text => notify("didOpen", { textDocument: { uri, text, version: ++version, languageId: "crystal" } });
    const close = () => notify("didClose", { textDocument });
    const change = text => notify("didChange", {
      textDocument: { uri, version: ++version }, contentChanges: [{ text }]
    });
    async function save(text, key, position) {
      writeFileSync(path, text);
      const before = performance.now();
      notify("didSave", { textDocument });
      client.notify("workspace/didChangeWatchedFiles", { changes: [{ uri, type: 2 }] });
      return measure(key, "definition", { textDocument, position }, before);
    }

    open(original);
    const initial = await measure("open", "definition", { textDocument, position });
    if (!baseline.has(source)) baseline.set(source, initial);
    assert.deepEqual(initial, baseline.get(source), "stale after reopen: " + source);
    const references = position => measure("references", "references", {
      textDocument, position, context: { includeDeclaration: true }
    });
    const beforeRefs = cycle % 25 === 1 ? await references(position) : null;

    const lines = original.split("\n");
    const prefix = lines[position.line].slice(0, position.character);
    lines[position.line] = prefix + (dotted ? "" : "self.");
    change(lines.join("\n"));
    await measure("incomplete", "completion", {
      textDocument, position: { line: position.line, character: lines[position.line].length }
    });

    // Shift the call and any declarations in this file by one line.
    const shifted = { line: position.line + 1, character: position.character };
    const changed = "# working copy " + cycle + " 🔎\n" + original;
    change(changed);
    const result = await save(changed, "save", shifted);
    const was = score(expected, initial);
    const moved = was.actual.map(location => location.startsWith(file + ":")
      ? file + ":" + (Number(location.split(":").at(-1)) + 1) : location);
    assert.deepEqual(score(expected, result).actual, moved, "stale after save: " + source);
    if (beforeRefs) {
      for (const hit of beforeRefs) {
        if (hit.uri === uri) {
          hit.range.start.line++;
          hit.range.end.line++;
        }
      }
      assert.deepEqual(await references(shifted), beforeRefs, "stale references: " + source);
    }
    close();

    open(readFileSync(path, "utf8"));
    await measure("reopen", "hover", { textDocument, position: shifted });
    change(original);
    const restored = await save(original, "revert", position);
    assert.deepEqual(restored, initial, "stale after revert: " + source);
    close();
    if (cycle % 100 === 0 || cycle === +count) {
      await rss.sample();
      console.log(JSON.stringify({ cycle, elapsedMs: performance.now() - start, rssMiB: rss.latest() }));
    }
  }
  const exact = queries.filter(q => baseline.has(q.source)
    && score(q.expected, baseline.get(q.source)).status === "correct").length;
  console.error("baseline exact definitions", exact + "/" + baseline.size);
  assert.ok(exact > 0, "no correct definitions to validate");
  if (report) writeFileSync(report, JSON.stringify({ exact, timings: Object.fromEntries(times) }));
  for (const [method, values] of times) {
    values.sort((a, b) => a - b);
    const p = n => values[Math.ceil(values.length * n) - 1].toFixed(2);
    console.error(method, values.length, "ms p50", p(.5), "p95", p(.95), "p99", p(.99), "max", p(1));
  }
} finally {
  console.error({ serverRSS: rss?.stop() });
  try { await client?.close(); }
  finally { rmSync(root, { recursive: true, force: true }); }
}
