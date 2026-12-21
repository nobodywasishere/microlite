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

// A single slow site out of 24 falls beyond the pooled p95. Compare each
// site's typical cost across sessions, ignoring small absolute differences.
export function editRegressions(pairs, sources) {
  const failures = [];
  for (const [i, source] of sources.entries()) {
    const typical = key => median(pairs.map(pair =>
      median(pair[key].filter((_, j) => j % sources.length === i))));
    const before = typical("before"), after = typical("after");
    if (after > before + 10 && after * 100 > before * 115)
      failures.push({ source, before, after });
  }
  return failures;
}

export function startupRegressions(baseline, candidate) {
  for (const rows of [baseline, candidate]) {
    for (const row of rows) {
      assert.ok(row.hits.first && row.hits.repeat && row.hits.edited && (row.hits.refs ?? true),
        "empty navigation result");
      assert.deepEqual(row.hashes, rows[0].hashes, "responses changed between launches");
    }
  }
  const stock = baseline.every(r => r.state === "stock");
  const failures = [];
  for (const [metric, tolerance, value] of [
    ["readyMs", 15, r => r.ms.ready],
    ["peakMiB", 10, r => r.mem.peakMiB]
  ]) {
    const typical = (rows, state) => {
      const samples = rows.filter(r => r.state === state).map(value);
      assert.equal(samples.length, 3, "incomplete startup comparison");
      assert.ok(samples.every(n => Number.isFinite(n) && n > 0), "invalid startup sample");
      return median(samples);
    };
    for (const state of ["empty", "cold", "warm"]) {
      const before = typical(baseline, stock ? "stock" : state);
      const after = typical(candidate, state);
      if (after * 100 > before * (100 + tolerance))
        failures.push({ state, metric, before, after });
    }
  }
  return failures;
}
