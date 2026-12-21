// From the repository root after bench/prepare.sh. Each build directory must
// contain target/release/microlite and extension/microlite.wasm.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { connect } from "./lsp.mjs";
import { connectWasm } from "./wasm-client.mjs";
import { definitions, definitionMisses } from "./phase-definitions.mjs";
import { compareTimings, editRegressions, measureEdits } from "./phase-stats.mjs";

const [, , stage, before, after, out, count = "3"] = process.argv;
const rounds = Number(count);
if (!out || !Number.isSafeInteger(rounds) || rounds < 3)
  throw Error("usage: node bench/phase-gate.mjs STAGE BEFORE AFTER NEW_OUTPUT [ROUNDS>=3]");
const root = realpathSync(join(stage, "crystal"));
process.env.CRYSTAL_PATH = "lib:" + root + "/src";
for (const key of ["WAIT_MS", "SDK_COPY", "MICROLITE_EXPANSIONS"]) delete process.env[key];
mkdirSync(out);
const hash = file => createHash("sha256").update(readFileSync(file)).digest("hex");
const builds = [before, after].map((dir, i) => ({
  name: i ? "after" : "before",
  native: realpathSync(join(dir, "target/release/microlite")),
  wasm: realpathSync(join(dir, "extension/microlite.wasm"))
}));
const digests = () => builds.map(b => ({ native: hash(b.native), wasm: hash(b.wasm) }));
const initial = digests();
writeFileSync(join(out, "builds.json"), JSON.stringify({ builds, initial, rounds }, null, 2));

const base = readFileSync(join(stage, "probes.txt"), "utf8").trimEnd().split("\n");
const all = execFileSync(process.execPath, ["bench/sample.mjs", root, join(stage, "calls.jsonl"), "5120"],
  { encoding: "utf8" }).trimEnd().split("\n");
const seen = new Set(base);
const samples = [
  ["probes", base, 1024, 1020, "023a599b38d46cc08ff2f83868f5c19ad66b02d4dd7367f0648af227f214f660"],
  ["additional", all.filter(s => !seen.has(s)), 4096, 4072, "28e291fe893198c0bdd290b07a4927d46e8e5d82626150bae32c130ed079c621"]
];
for (const [sample, lines, , , digest] of samples) {
  const path = join(out, sample + ".txt");
  writeFileSync(path, lines.join("\n") + "\n");
  assert.equal(hash(path), digest, "compiler sample changed");
  writeFileSync(join(out, sample + "-native.txt"),
    lines.filter(s => /^[^:]+\.(cr|ecr):/.test(s)).join("\n") + "\n");
}

for (let round = 1; round <= rounds; round++) {
  const order = round % 2 ? builds : builds.toReversed();
  for (const [sample, , wasm, native] of samples) {
    for (const host of ["native", "wasm"]) {
      const path = join(out, sample + (host === "native" ? "-native.txt" : ".txt"));
      const rows = await definitions(root, path, order, host === "native" ? native : wasm,
        build => host === "native"
          ? connect(root, build.native, ["--stdio"])
          : connectWasm(root, build.wasm));
      const label = [round, host, sample].join("-");
      writeFileSync(join(out, label + ".jsonl"), rows.map(row => JSON.stringify(row)).join("\n") + "\n");
      console.log(label, rows.length, "identical responses");
    }
  }
}
assert.deepEqual(digests(), initial, "build changed during replay");

// Run edit sessions one at a time so their writes and reference searches never compete.
const cycles = 240;
const { edits, sessions } = measureEdits(builds, rounds, (round, build) => {
  const label = round + "-" + build.name;
  const path = join(out, label + ".json");
  console.log("edit cycles", cycles, label);
  execFileSync(process.execPath, ["bench/stress.mjs", root, build.native, String(cycles), path],
    { stdio: "inherit" });
  return JSON.parse(readFileSync(path));
});
assert.deepEqual(digests(), initial, "build changed during replay");

const sequence = Array.from({ length: rounds }, (_, i) => i + 1);
const timings = {}, accuracy = {};
for (const [sample, , wasm, native] of samples) {
  for (const host of ["native", "wasm"]) {
    const label = host + "-" + sample;
    const counts = { correct: 0, incorrect: 0, unanswered: 0 };
    let reference;
    const pairs = sequence.map(round => {
      const path = join(out, round + "-" + label + ".jsonl");
      const rows = readFileSync(path, "utf8").trimEnd().split("\n").map(line => JSON.parse(line));
      const answers = rows.map(({ ms, ...answer }) => answer);
      if (round === 1) {
        reference = answers;
        const misses = definitionMisses(answers);
        writeFileSync(join(out, label + "-misses.json"), JSON.stringify(misses, null, 2));
        for (const row of rows) counts[row.status]++;
      } else assert.deepEqual(answers, reference, label + " changed between rounds");
      return { before: rows.map(row => row.ms.before), after: rows.map(row => row.ms.after) };
    });
    accuracy[label] = counts;
    timings[label] = compareTimings(pairs, host === "native" ? native : wasm);
  }
}
const sources = readFileSync("bench/crystal-1.22.3.txt", "utf8").trim().split(/\r?\n/)
  .map(row => row.split(" ")[0]);
const slowEdits = [];
for (const key of ["open", "references", "incomplete", "save", "reopen", "revert"]) {
  const pairs = edits.map(({ before, after }) => ({ before: before[key], after: after[key] }));
  timings[key] = compareTimings(pairs, key === "references" ? 2 * Math.ceil(cycles / 25) : cycles);
  // References run only before and after every 25th change.
  if (key !== "references")
    for (const row of editRegressions(pairs, sources)) slowEdits.push({ key, ...row });
}
const summary = JSON.stringify({ rounds, editRounds: edits.length, sessions, accuracy, timings, slowEdits }, null, 2);
writeFileSync(join(out, "summary.json"), summary);
console.log(summary);
if (slowEdits.length) throw Error("Repeated edit regression at " + slowEdits[0].source);
for (const [name, row] of Object.entries(timings))
  if (!row.pass) throw Error(name + " regressed by more than 15%");
