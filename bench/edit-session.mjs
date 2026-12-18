// Unsaved edits against a real project. Run one native binary for an RSS
// trace, or set MICROLITE_COMPARE to check every reply against another release.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, realpathSync } from "node:fs";
import { isAbsolute, relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { connect } from "./lsp.mjs";
import { memory } from "./memory.mjs";

const [, , folder, binary, count, ...sites] = process.argv;
if (!sites.length || !/^[1-9]\d*$/.test(count)) {
  throw Error("usage: node bench/edit-session.mjs ROOT MICROLITE CYCLES FILE:LINE:COLUMN [...]");
}
const root = realpathSync(folder);
const documents = new Map();
const probes = sites.map(site => {
  const [, file, row, col] = site.match(/^(.+):([1-9]\d*):([1-9]\d*)$/) ?? [];
  assert.ok(file, "expected one-based UTF-16 coordinates");
  const path = realpathSync(resolve(root, file));
  const local = relative(root, path);
  assert.ok(!isAbsolute(local) && !local.startsWith(".."), "source must be inside the workspace");
  const uri = pathToFileURL(path).href;
  if (!documents.has(uri)) documents.set(uri, readFileSync(path, "utf8"));
  const lines = documents.get(uri).split("\n");
  const line = row - 1, character = col - 1;
  assert.equal(lines[line]?.[character - 1], ".", "expected a dotted method");
  const name = lines[line].slice(character).match(/^\w+[?!]?/)?.[0];
  assert.ok(name?.length > 1, "expected a method name");
  return { uri, lines, line, character, name };
});

function stats(values) {
  const sorted = values.toSorted((a, b) => a - b);
  const p = q => +sorted[Math.ceil(q * sorted.length) - 1].toFixed(2);
  return { p50: p(.50), p95: p(.95), max: p(1) };
}

const servers = [];
try {
  for (const program of [binary, process.env.MICROLITE_COMPARE].filter(Boolean)) {
    const start = performance.now();
    const client = await connect(root, program, ["--stdio"]);
    const rss = memory(client.pid);
    const id = servers.length;
    servers.push({ client, rss, id, times: {}, baseline: new Map(), misses: new Set() });
    await rss.sample();
    console.log(JSON.stringify({ id, ready: client.ready, startMs: performance.now() - start, rssMiB: rss.latest() }));
    for (const [uri, text] of documents) {
      client.notify("textDocument/didOpen", { textDocument: { uri, text, version: 1, languageId: "crystal" } });
    }
  }
  const start = performance.now();
  let version = 1, checkpoint = 0;
  for (let i = 0; i < +count; i++) {
    const index = i % probes.length;
    const { uri, lines, line, character, name } = probes[index];
    const textDocument = { uri };
    const sequence = i % 2 ? servers.toReversed() : servers;
    async function query(label, method, suffix) {
      let text;
      if (suffix !== undefined) {
        version++;
        text = suffix === null ? documents.get(uri)
          : lines.with(line, lines[line].slice(0, character) + suffix).join("\n");
      }
      const position = { line, character: character + (suffix?.length ?? 0) };
      let paired;
      for (const { client, times, baseline, misses } of sequence) {
        const before = performance.now();
        if (text !== undefined) client.notify("textDocument/didChange", {
          textDocument: { uri, version }, contentChanges: [{ text }]
        });
        const result = await client.request("textDocument/" + method, { textDocument, position });
        (times[label] ??= []).push(performance.now() - before);
        const key = index + "/" + label;
        const answered = method === "completion" ? (result?.items ?? result ?? []).some(item => item.label === name)
          : method === "definition" ? result?.length > 0 : !!result?.contents;
        if (!answered) misses.add(key);
        // Retain digests only. Never print source, target locations or hover text.
        const hash = createHash("sha256").update(JSON.stringify(result)).digest("hex");
        if (!baseline.has(key)) baseline.set(key, hash);
        assert.equal(hash, baseline.get(key), "changed reply at " + key);
        paired ??= hash;
        assert.equal(hash, paired, "builds differ at " + key);
      }
    }
    await query("definition", "definition");
    await query("dot", "completion", "");
    await query("partial", "completion", name.slice(0, -1));
    await query("restore", "completion", null);
    await query("hover", "hover");
    const cycle = i + 1;
    if (cycle % Math.ceil(count / 10) !== 0 && cycle !== +count) continue;
    for (const { id, rss, times, misses } of servers) {
      await rss.sample();
      const summary = from => Object.fromEntries(Object.entries(times).map(([k,v]) => [k, stats(v.slice(from))]));
      console.log(JSON.stringify({ id, cycle, elapsedMs: performance.now() - start, rssMiB: rss.latest(),
        misses: [...misses], windowMs: summary(checkpoint), ...(cycle === +count ? { allMs: summary(0), memory: rss.stop() } : {}) }));
    }
    checkpoint = cycle;
  }
} finally {
  for (const { client, rss } of servers) {
    rss.stop();
    await client.close();
  }
}
