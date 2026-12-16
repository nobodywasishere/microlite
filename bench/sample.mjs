// Convert an offline compiler trace into deterministic, single-target definition probes.
import { createHash } from "node:crypto";
import { createReadStream, readFileSync, realpathSync } from "node:fs";
import { relative } from "node:path";
import { createInterface } from "node:readline";

const [, , directory, trace, count = "1024", mode] = process.argv;
const generated = mode === "--generated";
if (!directory || !trace || (mode && !generated) || !/^[1-9]\d*$/.test(count))
  throw Error("usage: node bench/sample.mjs ROOT TRACE [COUNT] [--generated]");
const root = realpathSync(directory);
const files = new Map();
function token(file, row, col, name, declaration) {
  if (!file || !relative(root, file).replaceAll("\\", "/").startsWith("src/")) return;
  if (!files.has(file)) files.set(file, readFileSync(file, "utf8").split("\n"));
  const line = files.get(file)[row - 1];
  if (!line) return;
  // Crystal locations count code points. LSP counts UTF-16 units.
  const prefix = [...line].slice(0, col - 1).join("");
  if (!name) return /\S/.test(line[prefix.length] ?? "") ? prefix.length + 1 : undefined;
  if (declaration && !/\bdef\s+(?:[\w:.]+\.)?$/.test(prefix)) return;
  if (line.slice(prefix.length).match(/^[\w]+[?!]?/)?.[0] !== name) return;
  return prefix.length + 1;
}

const calls = new Map();
for await (const row of createInterface({ input: createReadStream(trace) })) {
  const fields = JSON.parse(row);
  const [file, line, col, name, kind] = fields;
  const [target, at, start] = fields.slice(generated ? 8 : 5);
  const utf16 = token(file, line, col, name, false);
  if (!utf16) continue;
  const source = `${relative(root, file).replaceAll("\\", "/")}:${line}:${utf16}`;
  const anchor = token(target, at, start, generated ? null : name, true);
  const expected = anchor
    ? `${relative(root, target).replaceAll("\\", "/")}:${at}` : null;
  // Repeated generic instantiations should count once. Skip positions where
  // the compiler dispatches to different targets or mixes target kinds.
  const probe = expected && `${source} ${name} ${expected} ${kind}` + (generated ? " macro:" + anchor : "");
  if (!calls.has(source)) calls.set(source, probe);
  else if (calls.get(source) !== probe) calls.set(source, null);
}
const probes = [...calls.values()].filter(Boolean).map(row => [
  createHash("sha256").update(row).digest("hex"), row
]).sort();
console.error(`${probes.length} eligible sites, ${calls.size - probes.length} excluded`);
if (probes.length < +count) throw Error("insufficient eligible sites");
for (const row of probes.slice(0, +count).map(pair => pair[1]).sort()) console.log(row);
