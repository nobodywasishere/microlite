// Reuse targets recorded while the calls were reachable. Reject an entire
// line/name pair if any such call remains in the reduced compiler trace.
import { createReadStream, readFileSync, realpathSync } from "node:fs";
import { relative } from "node:path";
import { createInterface } from "node:readline";

const [, , folder, trace, probes] = process.argv;
if (!probes) throw Error("usage: node bench/unreached.mjs REDUCED_ROOT REDUCED_TRACE ORIGINAL_PROBES");
const root = realpathSync(folder);
const seen = new Set();
for await (const row of createInterface({ input: createReadStream(trace) })) {
  const [file, line, , name] = JSON.parse(row);
  seen.add(`${relative(root, file).replaceAll("\\", "/")}:${line} ${name}`);
}
if (!seen.size) throw Error("empty trace");
for (const probe of readFileSync(probes, "utf8").trim().split(/\r?\n/)) {
  const [source, name] = probe.split(" ");
  const [file, line] = source.split(":");
  if (file !== "src/compiler/crystal.cr" && !seen.has(`${file}:${line} ${name}`)) console.log(probe);
}
