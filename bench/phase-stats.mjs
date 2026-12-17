import assert from "node:assert/strict";
import { loadavg } from "node:os";

// A whole edit session shares the same machine load. Give each build at
// least five sessions and alternate which one runs first.
export function measureEdits(builds, rounds, run) {
  const edits = [], sessions = [];
  for (let round = 1; round <= Math.max(5, rounds); round++) {
    const pair = {};
    for (const build of round % 2 ? builds : builds.toReversed()) {
      const load = loadavg();
      const start = performance.now();
      const report = run(round, build);
      sessions.push({ round, build: build.name, load, wallMs: performance.now() - start });
      assert.equal(report.exact, 24, "edit probes require 24 exact definitions");
      pair[build.name] = report.timings;
    }
    edits.push(pair);
  }
  return { edits, sessions };
}


function median(values) {
  values.sort((a, b) => a - b);
  const middle = Math.floor(values.length / 2);
  return values.length % 2 ? values[middle] : (values[middle - 1] + values[middle]) / 2;
}

// Keep one p50 and p95 per build per round. Pooling raw timings would
// let a single noisy run dominate the tail across all rounds.
export function compareTimings(pairs, size) {
  assert.ok(pairs.length >= 3 && size > 0, "incomplete comparison");
  function summarize(key) {
    const times = pairs.map(pair => {
      const sample = pair[key];
      assert.equal(sample.length, size, "wrong timing sample size");
      assert.ok(sample.every(n => Number.isFinite(n) && n >= 0), "invalid timing");
      return sample.toSorted((a, b) => a - b);
    });
    const typical = p => median(times.map(row => row[Math.ceil(p * size) - 1]));
    return { p50: typical(.50), p95: typical(.95) };
  }
  const before = summarize("before"), after = summarize("after");
  const pass = ["p50", "p95"].every(p => after[p] * 100 <= before[p] * 115);
  return { size, before, after, pass };
}
