# Phase 0 baseline

Microlite 0.29.1 (`72edcac`) on arm64 macOS 27.0.1, December 17, 2026. Clean release builds used Rust 1.93.1 with default features, Node 26.14.0, Crystal 1.22.3 and LLVM 23.1.7. The compiled WASM was **12,148,923 bytes**, identical to the packaged module (SHA-256 `4f2b324ba46d396a4ec0b7dfd8fff54b151be51de6a7735c5e0c20eb8b311b27`). A 5% allowance gives 12,756,369 bytes.

## Definition accuracy and latency

The [compiler trace](README.md#prepare-one-shared-corpus) produced 25,441 eligible calls with one visible target. Both sample hashes match [the original measurements](RESULTS.md#additional-sample). Exact answers contain only the expected file and line. Extra declarations count as incorrect. Timings are p50 / p95 milliseconds across all replies, including empty replies, using nearest-rank percentiles. Each sample starts with a fresh indexed server. Discard failed or incomplete runs.

| Host | Sample | Exact | Incorrect | Empty | Run 1 | Run 2 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| WASM engine | 1,024 | 929 | 24 | 71 | 1.68 / 9.64 | 1.43 / 5.22 |
| WASM engine | 4,096 | 3,730 | 98 | 268 | 1.59 / 5.53 | 1.62 / 6.42 |
| Native stdio | 1,020 | 926 | 24 | 70 | 0.57 / 6.71 | 0.50 / 6.35 |
| Native stdio | 4,072 | 3,706 | 98 | 268 | 0.72 / 6.55 | 1.22 / 10.16 |

Direct WASM replay through the extension engine returned 4,659 exact answers across 5,120 calls (91.0%), 122 incorrect answers and 339 empty replies. Native stdio handles `.html` as macro data. The original stdio run failed at site 569 with `-32602` after opening `_macros_inherited.html`. The native samples therefore contain all 5,092 `.cr` and `.ecr` callers, with the 28 HTML positions scored only through WASM. Of those 28, 27 were exact and one was empty. Both hosts returned identical ordered file-and-line targets for every common call. Every result matched across the two runs.

The native timings include stdio and any queued editor notifications. The WASM timings cover synchronous engine calls. Local workloads varied. Run 1 overlapped the WASM replay with part of the native edit run. Run 2 ran the final wrapper sequentially. Repeat timings on the same host before attributing changes to a refactor.

## Edits and saves

Each native [stress run](stress.mjs) indexed 4,034 files, completed 2,000 cycles and verified 24/24 initial definitions. Both passed the checks for stale definitions and references across 4,000 disk writes each. Wall time includes startup. Memory covers the language server process sampled after indexing.

| Run | Startup | Wall time | RSS samples | Initial MiB | Peak MiB | Final MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 4.58 s | 207.15 s | 425 | 154.31 | 215.42 | 141.59 |
| 2 | 7.15 s | 407.26 s | 815 | 155.20 | 211.34 | 156.02 |

| Operation | Requests per run | Run 1 p50 / p95 ms | Run 2 p50 / p95 ms |
| --- | ---: | ---: | ---: |
| Open to definition | 2,000 | 4.15 / 25.41 | 10.86 / 60.73 |
| References | 160 | 33.21 / 75.57 | 61.11 / 189.86 |
| Incomplete line completion | 2,000 | 5.90 / 485.38 | 13.50 / 753.89 |
| Save to definition | 2,000 | 13.23 / 56.12 | 21.42 / 108.22 |
| Reopen to hover | 2,000 | 4.24 / 22.27 | 11.06 / 59.80 |
| Revert to definition | 2,000 | 5.47 / 37.94 | 14.67 / 97.63 |

Both runs used the same executable. The variation makes isolated timing comparisons unreliable. For a release decision, measure the baseline and candidate back to back under comparable load.

## Phase release gate

Use [the same compiler export](README.md#prepare-one-shared-corpus) on Apple Silicon. Keep both builds available in separate directories, each containing `target/release/microlite` and `extension/microlite.wasm`. Choose a fresh output directory.

```sh
node bench/phase-gate.mjs "$stage" "$before" "$after" "$stage/comparison"
```

The gate runs at least three paired rounds. An optional final argument increases the round count. Each round measures each definition sample in the table above in fresh native and WASM servers. The two builds answer the same query back to back. They alternate which goes first at every position and start in reverse order the next round. A different response, including a different target range, fails the run.

The edit comparison runs one server at a time and reverses build order after each round. Following the [three-build replay](#isolating-the-0370-edit-timings), new comparisons use at least five edit rounds. Earlier measurements through 0.37.0 used three. The `sessions` list in `summary.json` records wall time in milliseconds and the 1, 5 and 15 minute system load averages at the start of each session. Each run uses [240 cycles](stress.mjs), ten passes over the 24 checked edits. This gives 240 timings each for open, incomplete completion, save, reopen and revert, plus 20 reference timings. The [2,000-cycle check](phase-baseline.sh) remains the longer memory and invalidation test.

For every host and definition sample, and for each edit operation, compute nearest-rank p50 and p95 in each run. Compare the median of each percentile across the rounds. **The candidate fails if either median exceeds 115% of the corresponding baseline median.** Faster responses pass. The runner rejects changed samples, incomplete timings, build changes and failed requests. Review `summary.json` and the raw per-round files in the output directory. When machine load changes sharply, repeat the whole comparison and retain both results.

## 0.30.0 to 0.31.0

The December 17, 2026 comparison used three alternating rounds per build on the same Apple Silicon host. All 30,636 paired definition responses matched, including target order and ranges. Per round, native stdio returned 4,632 exact answers, 122 incorrect and 338 empty. The WASM engine returned 4,659 exact, 122 incorrect and 339 empty.

Each entry shows the median of three run p50 values followed by the median of three run p95 values in milliseconds.

| Workload | Per build per round | 0.30.0 | 0.31.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.683 / 7.670 | 0.685 / 8.677 |
| Native definitions, additional | 4,072 | 0.600 / 4.907 | 0.590 / 4.959 |
| WASM definitions, initial | 1,024 | 1.734 / 5.924 | 1.719 / 5.778 |
| WASM definitions, additional | 4,096 | 1.630 / 4.657 | 1.636 / 4.576 |
| Open to definition | 240 | 3.492 / 10.284 | 3.364 / 9.756 |
| References | 20 | 20.026 / 63.883 | 19.878 / 57.373 |
| Incomplete line completion | 240 | 2.481 / 461.484 | 2.397 / 459.342 |
| Save to definition | 240 | 6.036 / 32.544 | 5.380 / 32.818 |
| Reopen to hover | 240 | 2.985 / 13.753 | 2.909 / 13.415 |
| Revert to definition | 240 | 4.261 / 16.012 | 4.200 / 15.922 |

All 20 latency comparisons passed. The largest increase was 13.1% in the initial native definition p95. All six serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 211.92 MiB for 0.30.0 and 210.08 MiB for 0.31.0.

## Phase 2 edit measurements

On December 17, 2026 we ran the same three-round comparison twice on Apple Silicon.
Each comparison matched all 30,636 paired definition responses in order, including
ranges. All six edit sessions per comparison completed 240 cycles, with 24/24
exact initial jumps and no stale definitions or references. Values are median p50 / p95 in ms.

### 0.31.0 to `c851202`

| Workload | Per build per round | 0.31.0 | `c851202` |
| --- | ---: | ---: | ---: |
| Open to definition | 240 | 3.503 / 10.306 | 3.633 / 10.507 |
| References | 20 | 21.855 / 65.027 | 21.773 / 64.221 |
| Incomplete line completion | 240 | 3.548 / 478.426 | 5.752 / 494.910 |
| Save to definition | 240 | 6.841 / 32.917 | 7.844 / 33.403 |
| Reopen to hover | 240 | 3.097 / 13.752 | 3.309 / 14.784 |
| Revert to definition | 240 | 4.385 / 16.747 | 4.706 / 16.962 |

19 of 20 latency checks passed. The incomplete completion p50 increased 62.1%.
In the three baseline runs the 120th fastest response took 3.91, 3.55 and 2.39 ms.
The 121st took 5.72, 5.77 and 5.61 ms. A few slower responses could move
the median between these groups. Calculating each of the 24 sites separately
gave a median relative increase of 2.1%. The aggregate check still failed.
The two slowest locations, `src/compiler/crystal.cr:15:18` and
`src/compiler/crystal/command.cr:380:16`, each took about half a second.
Median sampled peak RSS was 210.36 MiB before and 208.86 MiB after.

### Document revision tables from `f5c9f62` to `d990707`

This isolates the lifetime change for unsaved and replaced files, before
the separate macro overlay and subsequent lookup optimization.

| Workload | Per build per round | `f5c9f62` | `d990707` |
| --- | ---: | ---: | ---: |
| Open to definition | 240 | 3.410 / 11.546 | 3.362 / 9.624 |
| References | 20 | 19.389 / 65.332 | 20.618 / 58.316 |
| Incomplete line completion | 240 | 3.144 / 462.906 | 2.877 / 473.039 |
| Save to definition | 240 | 6.325 / 30.896 | 6.348 / 31.722 |
| Reopen to hover | 240 | 2.884 / 13.789 | 3.014 / 13.799 |
| Revert to definition | 240 | 4.070 / 18.093 | 4.054 / 15.792 |

All 20 latency checks passed. The largest increase was 7.0% in p95 on the
additional WASM definition sample. The median sampled peak RSS across
the three compiler edit runs rose from 198.98 to 207.86 MiB. One candidate
run was slower across all operations. All runs are included. The
[unique-name replay](RESULTS.md#typing-new-names) measures retained entries
as the same file changes over time.

The revision tables cost 8.88 MiB (+4.5%) at peak in this comparison.
They stopped the retained name and type counts from growing on successive
edits. The 4.5 MiB saved over 10,000 cycles in one small document measures
a different workload. For a lower peak on large projects, we could reuse
already interned names from the server and keep only new names in the
revision table. That would add a lookup on each miss. Revisit it if peak
memory becomes a problem.

## 0.31.0 to 0.32.0

The December 17, 2026 comparison of 0.31.0 and 0.32.0 (`5e5561d`) used three alternating rounds per build on the same Apple Silicon host. All 30,636 paired definition responses matched, including target order and ranges. Per round, native stdio returned 4,632 exact, 122 incorrect and 338 empty. The WASM engine returned 4,659 exact, 122 incorrect and 339 empty.

Each entry shows the median of three run p50 values followed by the median of three run p95 values in milliseconds.

| Workload | Per build per round | 0.31.0 | 0.32.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.560 / 6.894 | 0.567 / 7.000 |
| Native definitions, additional | 4,072 | 0.451 / 3.782 | 0.454 / 3.852 |
| WASM definitions, initial | 1,024 | 1.430 / 5.034 | 1.454 / 5.310 |
| WASM definitions, additional | 4,096 | 1.397 / 3.915 | 1.426 / 4.011 |
| Open to definition | 240 | 3.195 / 8.877 | 3.183 / 8.588 |
| References | 20 | 18.720 / 53.809 | 18.831 / 52.775 |
| Incomplete line completion | 240 | 2.099 / 434.882 | 2.033 / 27.972 |
| Save to definition | 240 | 4.990 / 29.627 | 4.312 / 29.202 |
| Reopen to hover | 240 | 2.571 / 12.716 | 2.560 / 12.263 |
| Revert to definition | 240 | 3.727 / 13.975 | 3.727 / 13.643 |

All 20 latency checks passed the 15% threshold. The largest increase was 5.5% in p95 on the initial WASM definition sample. All six serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 209.83 MiB for 0.31.0 and 210.33 MiB for 0.32.0.

Incomplete completion p95 fell 93.6%. Each round had 20 responses above 400 ms on 0.31.0 and 10 on 0.32.0. The improvement comes from `src/compiler/crystal.cr:15:18`, where the median of three per-site p50s fell from 433.82 to 0.70 ms. At `src/compiler/crystal/command.cr:380:16` it rose from 438.05 to 446.80 ms. That site still accounts for 10 of the 240 requests, enough to keep completion p99 high (441.96 to 448.32 ms). This replay measures completion timing. See [the individual probes](../TODO.md) for the next investigation.

- 0.31.0 used native SHA-256 `2f1339bd25db0329153425f89b3b1b808b3d132627ffde4fcddff9070cd41b75` and WASM SHA-256 `8be546f15bd99119b8b97c5192a2dda4e1efbbb5c37805a1d9744f530eebaa04`.
- 0.32.0 used native SHA-256 `216f16d5d8e9b88dbb692b97a45389a3486c68f9d711c13960f30dc18db6528f` and WASM SHA-256 `a0ad810950d522ef8c9594ae6c709e1cb7fef2f30ece2a44689b3e21d159cca6`.

### Completion correctness on the 24 compiler edit sites

A separate 24-cycle replay of the same native builds recorded every completion response. All 24 arrays matched, including the order, documentation, signatures and edits of 3,798 items. At 22 sites both versions offered the original method with the correct insertion range. On `Crystal::Command.` the server returned `run` first of 62. On `compiler.` it returned `compile` at position 62 of 96.

Both versions returned empty arrays on the two trailing-dot edits to `src/uri.cr:208`, inside `def self.unwrap_ipv6(host)`. Here is what happened when we changed only the in-memory document.

| Request context | Probe 22, `starts_with?` | Probe 23, `ends_with?` |
| --- | ---: | ---: |
| Cursor after the dot in the intact line | 165 items | 165 items |
| Line truncated after the dot | 0 | 0 |
| First letter typed after truncation | 12 items | 12 items |
| Condition parenthesized, cursor between the dot and closing parenthesis | 165 items | 165 items |
| Line truncated after the dot with `host : String` | 165 items | 165 items |

Every nonempty list in this table contained the original method. Both intact calls jumped to the expected definitions in `string.cr` (lines 5352 and 5392). Receiver hover showed `host : ~String` for the intact calls, disappeared after truncation and returned as soon as we typed `s` or `e`. This isolates an existing incomplete-code issue with the untyped receiver.

## 0.32.0 to 0.33.0

The December 17, 2026 comparison of 0.32.0 and 0.33.0 used three alternating rounds per build on the same Apple Silicon host. All 30,636 paired definition responses matched, including target order and ranges. Per round, native stdio returned 4,632 exact, 122 incorrect and 338 empty. The WASM engine returned 4,659 exact, 122 incorrect and 339 empty.

The one-minute load average reached 201 during the definition rounds and fell below 9 by the end of the edits. The same 0.32.0 binary recorded higher absolute definition timings here than in the previous comparison. Compare the two builds within this table. All rounds are included.

Each entry shows the median of three run p50 values followed by the median of three run p95 values in milliseconds.

| Workload | Per build per round | 0.32.0 | 0.33.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 2.215 / 14.045 | 2.242 / 14.966 |
| Native definitions, additional | 4,072 | 2.143 / 10.845 | 2.131 / 10.881 |
| WASM definitions, initial | 1,024 | 3.216 / 12.002 | 3.384 / 12.039 |
| WASM definitions, additional | 4,096 | 3.560 / 9.301 | 3.394 / 9.660 |
| Open to definition | 240 | 3.262 / 8.729 | 3.295 / 9.150 |
| References | 20 | 21.231 / 55.033 | 19.810 / 56.903 |
| Incomplete line completion | 240 | 2.117 / 29.235 | 2.130 / 29.449 |
| Save to definition | 240 | 4.466 / 30.117 | 4.521 / 30.678 |
| Reopen to hover | 240 | 2.641 / 12.904 | 2.657 / 12.865 |
| Revert to definition | 240 | 3.831 / 14.628 | 4.005 / 14.634 |

All 20 latency comparisons passed the 15% limit. The largest increase was 6.6% in p95 on the initial native definition sample. All six serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 209.69 MiB for 0.32.0 and 210.55 MiB for 0.33.0.

A separate 24-cycle replay captured all completion responses. Both native builds returned identical ordered lists across all sites, including signatures, documentation and text edits (3,798 items total). Both offered the original method with the correct insertion at 22 of 24 sites. The two edits ending in `host.` at `src/uri.cr:208` still returned empty lists.

On `Crystal::Command.` the first item of 62 was `run`. On `compiler.` item 62 of 96 was `compile`. The latter site at `src/compiler/crystal/command.cr:380:16` remains slow, with a median of its three per-round p50 values of 453.67 ms on 0.32.0 and 465.12 ms on 0.33.0. It accounted for all ten completion requests above 400 ms in each 240-cycle session. Overall completion p99 rose from 461.73 to 471.63 ms.

- 0.32.0 used native SHA-256 `216f16d5d8e9b88dbb692b97a45389a3486c68f9d711c13960f30dc18db6528f` and WASM SHA-256 `a0ad810950d522ef8c9594ae6c709e1cb7fef2f30ece2a44689b3e21d159cca6`.
- 0.33.0 used native SHA-256 `191352b0c13199149cca0a30c0f7a1fd6eb55d36a5ffc3837d3fe8a98390e183` and WASM SHA-256 `1ef022f217be4efe74226807ebd8a70115c3ac309c7d30ff469d7c767210fa76`.

## 0.33.0 to 0.34.0

The December 17, 2026 comparison used three alternating rounds per build on the same Apple Silicon host. All 30,636 paired definition responses matched, including target order and ranges. Per round, native stdio returned 4,632 exact, 122 incorrect and 338 empty. The WASM engine returned 4,659 exact, 122 incorrect and 339 empty.

The host was quieter than during the previous phase comparison. The same 0.33.0 binary ran as the baseline here. Compare the two columns within this table. Each entry shows the median of three run p50 values followed by the median of three run p95 values in milliseconds.

| Workload | Per build per round | 0.33.0 | 0.34.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.525 / 6.591 | 0.521 / 6.650 |
| Native definitions, additional | 4,072 | 0.457 / 3.788 | 0.455 / 3.802 |
| WASM definitions, initial | 1,024 | 1.445 / 5.138 | 1.444 / 5.162 |
| WASM definitions, additional | 4,096 | 1.400 / 4.116 | 1.392 / 4.078 |
| Open to definition | 240 | 3.214 / 9.025 | 3.177 / 8.291 |
| References | 20 | 19.084 / 53.976 | 19.423 / 52.624 |
| Incomplete line completion | 240 | 2.129 / 28.918 | 2.055 / 28.273 |
| Save to definition | 240 | 4.489 / 31.204 | 4.362 / 29.628 |
| Reopen to hover | 240 | 2.665 / 12.500 | 2.552 / 12.173 |
| Revert to definition | 240 | 3.786 / 14.627 | 3.703 / 14.300 |

All 20 latency comparisons passed the 15% limit. The largest increase was 1.8% for references p50. All six serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 209.89 MiB for 0.33.0 and 208.56 MiB for 0.34.0.

A separate 24-cycle replay recorded identical ordered completion lists across all 24 sites (3,798 items including signatures, documentation and text edits). Each build proposed the expected method with the correct edit at 22 sites. The same two trailing-dot edits on `src/uri.cr:208` produced empty lists.

On `Crystal::Command.` both builds offered `run` first of 62. On `compiler.` they offered `compile` at position 62 of 96. That site at `src/compiler/crystal/command.cr:380:16` still accounted for all ten completion requests above 400 ms per run. Completion p99 went from 459.45 to 447.60 ms.

- 0.33.0 used native SHA-256 `191352b0c13199149cca0a30c0f7a1fd6eb55d36a5ffc3837d3fe8a98390e183` and WASM SHA-256 `1ef022f217be4efe74226807ebd8a70115c3ac309c7d30ff469d7c767210fa76`.
- 0.34.0 used native SHA-256 `5c168cb23ef133dc241f07ef240b7d00fefa3814ba28972b4857271445d015e0` and WASM SHA-256 `b6e0a6805782d72ea339a6340cdb30e3e5df6420f5f61c81c1e6efad850f730d`.

## 0.34.0 to 0.35.0

The December 17, 2026 comparison used three alternating rounds per build on the same Apple Silicon host. All 30,636 paired definition responses matched, including target order and ranges. Per round, native stdio returned 4,632 exact, 122 incorrect and 338 empty. The WASM engine returned 4,659 exact, 122 incorrect and 339 empty.

Each entry shows the median of three run p50 values followed by the median of three run p95 values in milliseconds.

| Workload | Per build per round | 0.34.0 | 0.35.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.572 / 6.960 | 0.572 / 7.007 |
| Native definitions, additional | 4,072 | 0.545 / 4.414 | 0.548 / 4.396 |
| WASM definitions, initial | 1,024 | 1.504 / 5.454 | 1.501 / 5.406 |
| WASM definitions, additional | 4,096 | 1.489 / 4.533 | 1.492 / 4.587 |
| Open to definition | 240 | 3.218 / 9.593 | 3.233 / 9.354 |
| References | 20 | 19.777 / 54.101 | 19.698 / 52.816 |
| Incomplete line completion | 240 | 2.153 / 29.840 | 2.176 / 30.106 |
| Save to definition | 240 | 4.528 / 30.748 | 4.606 / 31.213 |
| Reopen to hover | 240 | 2.692 / 12.702 | 2.691 / 12.773 |
| Revert to definition | 240 | 3.889 / 15.294 | 3.953 / 14.691 |

All 20 latency comparisons passed the 15% limit. The largest increase was 1.7% in p50 from save to definition. All six serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 208.17 MiB for 0.34.0 and 211.52 MiB for 0.35.0.

In a separate 24-cycle replay both native builds returned identical completion responses. All 3,798 items matched in order, detail, documentation and edits. Both suggested the expected method with the correct insertion at 22 of the 24 sites. The same two trailing-dot edits at `src/uri.cr:208` produced empty lists.

The `compiler.` edit at `src/compiler/crystal/command.cr:380:16` still accounted for all ten completion requests above 400 ms in each 240-cycle session. Completion p99 fell from 476.64 to 464.65 ms.

The [2,000-cycle replays](RESULTS.md#0340-to-0350-over-2000-cycles) checked memory and invalidation over longer sessions.

- 0.34.0 used native SHA-256 `5c168cb23ef133dc241f07ef240b7d00fefa3814ba28972b4857271445d015e0` and WASM SHA-256 `b6e0a6805782d72ea339a6340cdb30e3e5df6420f5f61c81c1e6efad850f730d`.
- 0.35.0 used native SHA-256 `c3b6f7f8af18de3bb445f36c30197e90b73047601cf9470a8b9525c13e7f403e` and WASM SHA-256 `10e1c5d9506d6c61b7d05e500d3fcfc028c205b2dd765cb529245c7da7560458`.

### Cache counts during the 0.35.0 replay

A separate native release build of `49fc9e8` recorded cache sizes after the final close of every cycle, after all 160 reference searches and after each operation in the 24-site sequences ending at cycles 100, 500 and 2,000. The replay used the same 2,000-cycle workload and passed all definition and reference checks. The table shows counts after close.

| Retained entries | 100 | 500 | 2,000 |
| --- | ---: | ---: | ---: |
| Disk indexes / revision keys | 2,388 / 2,388 | 2,388 / 2,388 | 2,388 / 2,388 |
| Import graphs / paths | 2 / 781 | 2 / 781 | 2 / 781 |
| Live / SDK / displaced SDK indexes | 15 / 318 / 0 | 15 / 318 / 0 | 15 / 318 / 0 |
| All interned paths / type nodes | 56,152 / 25,472 | 56,152 / 25,472 | 56,152 / 25,472 |
| Cached type slots / reference answers | 0 / 0 | 0 / 0 | 0 / 0 |
| Expansion snapshots / macro input watches | 0 / 0 | 0 / 0 | 0 / 0 |
| Lazy method offsets / reserved slots | 5,778 / 9,424 | 6,185 / 10,052 | 6,185 / 10,052 |
| File occurrences / reserved slots | 235,283 / 437,064 | 235,283 / 437,304 | 235,283 / 437,312 |

During the sampled operations we saw up to 30 cached type slots, 1 reference answer (23,671 bytes including its key) and 1 displaced SDK. All three cleared by the end of every cycle. The revision map held one key per distinct disk URI, with capacity for 3,584 entries and 290,843 bytes reserved for key strings throughout. The 4,034 indexing operations include the compiler source tree both as project files and as the SDK. One edited-provider marker remained at all three checkpoints, with no pending expansions or outputs.

Only the lazy reverse method index added retained rows between cycles 100 and 500. Its offset count rose on cycles 426 and 476, both of which searched for references. The method and spelling indexes reserved room for 628 additional offsets and 240 additional file references across their vectors, about 8.7 KiB combined on this host. The measured cache growth does not explain the [4.47 MiB difference in peak RSS](RESULTS.md#0340-to-0350-over-2000-cycles). This replay counted live entries and reserved slots. It cannot attribute the remaining RSS difference. No measured cache retained one entry per edit.

## 0.35.0 to 0.36.0

The December 17, 2026 comparison used three alternating rounds per build on the same Apple Silicon host. All 30,636 paired definition responses matched, including target order and ranges. Per round, native stdio returned 4,632 exact, 122 incorrect and 338 empty. The WASM engine returned 4,659 exact, 122 incorrect and 339 empty.

An earlier run at `83c6875` was interrupted when a review found an issue with incomplete evidence. All measurements here come from a fresh three-round run with the fixes through `d50da8b`.

Each entry shows the median of three run p50 values followed by the median of three run p95 values in milliseconds.

| Workload | Per build per round | 0.35.0 | 0.36.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.525 / 6.676 | 0.525 / 6.624 |
| Native definitions, additional | 4,072 | 0.459 / 3.740 | 0.465 / 3.891 |
| WASM definitions, initial | 1,024 | 1.526 / 5.421 | 1.513 / 5.569 |
| WASM definitions, additional | 4,096 | 1.432 / 4.331 | 1.437 / 4.454 |
| Open to definition | 240 | 3.226 / 8.952 | 3.276 / 9.674 |
| References | 20 | 19.273 / 53.473 | 19.359 / 54.019 |
| Incomplete line completion | 240 | 2.124 / 29.271 | 2.276 / 29.812 |
| Save to definition | 240 | 4.419 / 31.159 | 4.788 / 31.584 |
| Reopen to hover | 240 | 2.636 / 12.737 | 2.860 / 13.435 |
| Revert to definition | 240 | 3.809 / 14.458 | 4.077 / 16.317 |

All 20 latency comparisons passed the 15% limit. The largest increase was 12.9% in p95 from revert to definition. All six serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 211.16 MiB for 0.35.0 and 210.67 MiB for 0.36.0.

A separate 24-cycle completion replay returned the same 3,798 suggestions in order, including detail, documentation and insertion edits. Both builds offered the expected method at 22 sites. Both returned empty lists for the two trailing-dot edits at `src/uri.cr:208`.

The `compiler.` edit at `src/compiler/crystal/command.cr:380:16` accounted for all ten completion requests above 400 ms per run. Completion p99 went from 464.21 to 482.69 ms.

- 0.35.0 used native SHA-256 `c3b6f7f8af18de3bb445f36c30197e90b73047601cf9470a8b9525c13e7f403e` and WASM SHA-256 `10e1c5d9506d6c61b7d05e500d3fcfc028c205b2dd765cb529245c7da7560458`.
- 0.36.0 used native SHA-256 `d1dd672e3e72ce753a29cbb518596dff096f717de454e3f622c716a40c652c40` and WASM SHA-256 `a09974aaa8b52c514bd9c12e0d5671eb7a5641cfce520aa94d6936def48af8e8`.

### Where revert time went

The 12.9% increase in revert p95 came from a different site in each candidate run. Splitting each build's 720 reverts by site gives 30 measurements per site. The median fell at 16 of the 24 sites. The largest rise at any one site was 5.3%. The same breakdown for incomplete-line completion shows a maximum rise of 3.0%. The aggregate changes warranted profiling without assuming that the new checks caused them.

A separate native profile of `8d6790c` ran 480 serial cycles of `bench/stress.mjs` in one release LTO process. Each mode ran four sweeps of the 24 sites, alternating forward and reverse mode order. The switches applied only from the final `didChange` through definition. All 24 initial jumps were exact and all stale-result checks passed. These nearest-rank timings include instrumentation and are separate from the release gate.

| Revert path | Client p50 / p95 (ms) | Disk parse and index p50 (ms) |
| --- | ---: | ---: |
| Full checks | 4.289 / 15.692 | 1.637 |
| Skip index limit capture | 4.557 / 17.346 | 1.692 |
| Skip completeness propagation for paths and ancestors | 4.275 / 15.439 | 1.636 |
| Skip both plus dependency and limit propagation | 4.412 / 20.949 | 1.705 |
| Full checks, reuse matching open document and index | 2.673 / 12.272 | 0.011 |

Server timers put the original edit at 0.058 ms for the document update and 0.515 ms for indexing at p50. Name and ancestor lookups took 0.046 ms at p50 including the lookup itself, counting nested calls once. In the full run's p95 sample at `src/path.cr:278`, confirming the save spent 3.808 ms parsing and indexing the same bytes again and 5.253 ms rebuilding occurrences and spellings. Name lookups took 0.028 ms.

Bypassing checks was a measurement control. Each bypass saved at most 0.032 ms by the median of the 24 differences in site medians. Reusing the clean open tree and index when bytes and template mode matched improved every site's median, with a median saving of 1.739 ms. The profile identifies duplicate save work and does not isolate the cause of the version-to-version change.

## 0.36.0 to 0.37.0 before save reuse

The December 17, 2026 comparison of the candidate through `bc9df54` used three alternating rounds per build on the same Apple Silicon host. All 30,636 paired definition responses matched, including target order and ranges. Per round, native stdio returned 4,632 exact, 122 incorrect and 338 empty. The WASM engine returned 4,659 exact, 122 incorrect and 339 empty.

Each entry shows the median of three run p50 values followed by the median of three run p95 values in milliseconds.

| Workload | Per build per round | 0.36.0 | 0.37.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.551 / 6.858 | 0.552 / 6.831 |
| Native definitions, additional | 4,072 | 0.469 / 3.984 | 0.469 / 3.958 |
| WASM definitions, initial | 1,024 | 1.497 / 5.584 | 1.516 / 5.604 |
| WASM definitions, additional | 4,096 | 1.533 / 5.160 | 1.539 / 5.294 |
| Open to definition | 240 | 3.256 / 9.181 | 3.448 / 10.808 |
| References | 20 | 22.177 / 54.305 | 22.452 / 54.778 |
| Incomplete line completion | 240 | 2.153 / 29.406 | 2.331 / 31.580 |
| Save to definition | 240 | 4.496 / 31.351 | 5.191 / 34.014 |
| Reopen to hover | 240 | 2.655 / 12.726 | 3.122 / 14.591 |
| Revert to definition | 240 | 3.838 / 15.303 | 4.554 / 19.900 |

15 of 20 latency comparisons passed. Open to definition p95 rose 17.7%. Save to definition p50 rose 15.5%. Reopen to hover p50 rose 17.6%. Revert to definition p50 rose 18.7%. Revert to definition p95 rose 30.0%. All six serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 211.27 MiB for 0.36.0 and 211.06 MiB for 0.37.0.

Edit sessions on 0.37.0 took 25.46, 20.09 and 19.01 s, compared with 20.01, 18.48 and 18.47 s on 0.36.0. All six are included.

A separate 24-cycle completion replay returned the same 3,798 suggestions in order, including detail, documentation and insertion edits. Both builds offered the expected method at 22 sites. Both returned empty lists for the two trailing-dot edits at `src/uri.cr:208`.

The `compiler.` edit at `src/compiler/crystal/command.cr:380:16` accounted for all ten completion requests above 400 ms per run. Completion p99 went from 462.60 to 484.16 ms.

- 0.36.0 used native SHA-256 `d1dd672e3e72ce753a29cbb518596dff096f717de454e3f622c716a40c652c40` and WASM SHA-256 `a09974aaa8b52c514bd9c12e0d5671eb7a5641cfce520aa94d6936def48af8e8`.
- 0.37.0 used native SHA-256 `dfcde5ff3532a0851f9e1ee5daf674ff2f885549a376f6f501062067feb33e42` and WASM SHA-256 `7103d426ec6e296e039b429bb2046fb406b746f4197989c9b2afd085f76504f9`.

### Isolating the 0.37.0 edit timings

We replayed the edit workload alone on three native release binaries for 240 cycles per session in the orders ABC, BCA and CAB, one server at a time. A was 0.36.0 (`8d6790c`), B was a release build of `62bb82f` and C was the first 0.37.0 candidate with the runtime code at `bc9df54`. The second runtime change was the macro rendering refactor in `6a7b27b`. All nine sessions matched 24/24 initial definitions and passed the stale-result checks.

Values show the median of three per-run p50s and the median of three per-run p95s in milliseconds. Each session had 20 reference requests and 240 requests for each other operation.

| Workload | A | B | C |
| --- | ---: | ---: | ---: |
| Open to definition | 3.221 / 8.926 | 3.193 / 8.884 | 3.217 / 9.044 |
| References | 19.372 / 53.988 | 19.219 / 56.092 | 19.970 / 53.702 |
| Incomplete completion | 2.118 / 29.274 | 2.126 / 29.397 | 2.130 / 29.874 |
| Save to definition | 4.451 / 30.213 | 4.366 / 30.176 | 4.467 / 31.431 |
| Reopen to hover | 2.678 / 13.187 | 2.644 / 12.540 | 2.625 / 12.763 |
| Revert to definition | 3.856 / 14.578 | 3.773 / 14.283 | 3.819 / 14.837 |

| Comparison | Within 15% | Largest increase |
| --- | ---: | ---: |
| A to B | 12/12 | References p95, +3.9% |
| B to C | 12/12 | Save to definition p95, +4.2% |
| A to C | 12/12 | Save to definition p95, +4.0% |

Median sampled peak RSS was 211.59 MiB for A, 211.64 MiB for B and 210.91 MiB for C.

The five failed edit checks from the first comparison did not recur, even with the original candidate binary. Revert p95 rose 1.8% from A to C here, compared with 30.0% in the first run. The balanced comparison does not isolate a regression to either runtime commit. All three builds used the original save path, so these results cannot establish a benefit from later save reuse.

## 0.36.0 to 0.37.0 with save reuse

The December 17, 2026 comparison of 0.36.0 and the revised 0.37.0 candidate used three alternating rounds per build on the same Apple Silicon host. All 30,636 paired definition responses matched, including target order and ranges. Per round, native stdio returned 4,632 exact, 122 incorrect and 338 empty. The WASM engine returned 4,659 exact, 122 incorrect and 339 empty.

Each entry shows the median of three run p50 values followed by the median of three run p95 values in milliseconds.

| Workload | Per build per round | 0.36.0 | 0.37.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.547 / 6.559 | 0.555 / 6.747 |
| Native definitions, additional | 4,072 | 0.481 / 3.975 | 0.480 / 3.920 |
| WASM definitions, initial | 1,024 | 1.527 / 5.659 | 1.529 / 5.639 |
| WASM definitions, additional | 4,096 | 1.529 / 5.065 | 1.534 / 4.989 |
| Open to definition | 240 | 3.201 / 11.006 | 3.235 / 9.686 |
| References | 20 | 19.854 / 52.951 | 20.099 / 55.445 |
| Incomplete line completion | 240 | 2.095 / 28.778 | 2.171 / 29.939 |
| Save to definition | 240 | 4.382 / 30.577 | 2.815 / 27.398 |
| Reopen to hover | 240 | 2.585 / 12.582 | 2.667 / 12.988 |
| Revert to definition | 240 | 3.758 / 14.570 | 2.144 / 11.211 |

All 20 latency comparisons passed the 15% limit. Save to definition fell 35.8% at p50 and 10.4% at p95. Revert to definition fell 43.0% at p50 and 23.1% at p95. The largest increase was 4.7% in references p95. All six serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 211.38 MiB for 0.36.0 and 208.69 MiB for 0.37.0.

A separate 24-cycle completion replay returned the same 3,798 suggestions in order, including detail, documentation and insertion edits. Both builds offered the expected method at 22 sites. Both returned empty lists for the two trailing-dot edits at `src/uri.cr:208`.

The `compiler.` edit at `src/compiler/crystal/command.cr:380:16` accounted for all ten completion requests above 400 ms per run. Completion p99 went from 459.85 to 483.04 ms.

- 0.36.0 used native SHA-256 `d1dd672e3e72ce753a29cbb518596dff096f717de454e3f622c716a40c652c40` and WASM SHA-256 `a09974aaa8b52c514bd9c12e0d5671eb7a5641cfce520aa94d6936def48af8e8`.
- 0.37.0 used native SHA-256 `af09a037b069571c29c7348d1ec1a2f667b88462ac68fd1c901111a04d7c7fe6` and WASM SHA-256 `8377645b87407a2c9acc20407fb59fb3b48aa3dbf264d7f071bf552abaf16c25`.

## 0.37.0 to 0.38.0

On December 17, 2026, we compared `78bfe0a` and `e5bc692` on the same Apple Silicon host. The strict gate rejects any definition change. For this comparison we used a temporary copy that recorded both replies at each disagreement and continued with the same samples, edit checks and 15% timing limit.

Of 30,636 paired definition responses, 30,456 matched exactly. The same 30 sites improved on both hosts in all three rounds. We checked the target file, line and method name of every changed result. All 30 now resolve to the compiler’s single target. No exact answers were lost.

- 28 previously empty results gained definitions. Half were implicit `when .` calls.
- `context.response.puts` with a heredoc and `LibC::SizeT.new(OUT_BUFFER_SIZE)` each stopped returning two extra overloads.

| Host | Version | Exact | Incorrect | Empty |
| --- | --- | ---: | ---: | ---: |
| Native | 0.37.0 | 4,632 | 122 | 338 |
| Native | 0.38.0 | 4,662 | 120 | 310 |
| WASM | 0.37.0 | 4,659 | 122 | 339 |
| WASM | 0.38.0 | 4,689 | 120 | 311 |

Timings show median p50 / p95 in milliseconds across three definition rounds and five edit rounds.

| Workload | Per build per round | 0.37.0 | 0.38.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.543 / 6.752 | 0.552 / 6.854 |
| WASM definitions, initial | 1,024 | 1.427 / 5.213 | 1.439 / 5.323 |
| Native definitions, additional | 4,072 | 0.484 / 4.236 | 0.483 / 4.312 |
| WASM definitions, additional | 4,096 | 1.452 / 4.626 | 1.466 / 4.585 |
| Open to definition | 240 | 3.232 / 8.778 | 3.372 / 11.487 |
| References | 20 | 19.305 / 56.674 | 19.642 / 59.055 |
| Incomplete line completion | 240 | 2.125 / 29.328 | 2.288 / 29.837 |
| Save to definition | 240 | 2.725 / 26.533 | 2.867 / 26.968 |
| Reopen to hover | 240 | 2.674 / 12.628 | 2.827 / 13.085 |
| Revert to definition | 240 | 2.127 / 10.616 | 2.232 / 13.491 |

**The timing gate failed.** Open to definition rose 30.9% at p95 and revert to definition rose 27.1% at p95. The other 18 comparisons passed. Median edit session wall time went from 17.85 to 18.88 seconds.

All ten serial edit sessions completed 240 cycles with 24/24 exact initial jumps and no stale definitions or references. Median sampled peak server RSS was 209.98 MiB for 0.37.0 and 212.20 MiB for 0.38.0.

A separate 24-site completion replay returned the same 3,798 suggestions in the same order, including documentation and insertion edits. Both builds offered the expected method at 22 sites and returned empty lists for the two trailing-dot edits at `src/uri.cr:208`.

- 0.37.0 used native SHA-256 `af09a037b069571c29c7348d1ec1a2f667b88462ac68fd1c901111a04d7c7fe6` and WASM SHA-256 `8377645b87407a2c9acc20407fb59fb3b48aa3dbf264d7f071bf552abaf16c25`.
- 0.38.0 used native SHA-256 `c2b1a52ae73d952dbdffdc7959e42a10493d6b0c07a752a60280860a341c61ff` and WASM SHA-256 `5705a4ee3712b8c97db06064e9a8f162e45f818e02b4043396ae3f143fe6d07c`.

### Revisiting the 0.38.0 edit timings

In the original run, each site had 50 timings per build. Across 24 sites, the median increase in each site’s median time was 2.03% for open and 1.33% for revert. The largest increases were 5.18% and 5.57%. In every session, the ten edits at `src/compiler/crystal/syntax/parser.cr:85:7` accounted for the ten slowest reverts and ten of the eleven slowest opens. The first open was always slowest. The p95 cutoff falls at the 13th slowest request, so a few slower edits elsewhere can move it.

We repeated only the native edit workload with the same 0.37.0 (A) and 0.38.0 (B) binaries and `bd01c48` (C). Five rounds ran in order ABC, BCA, CAB, ACB and CBA. All 15 serial sessions completed 240 cycles, matched 24/24 initial definitions and passed the stale-result checks. We retained C’s 24.9 s second session, with open and revert p95s of 18.668 and 22.265 ms. The table shows the median p50 / p95 in milliseconds across all five rounds.

| Workload | A | B | C |
| --- | ---: | ---: | ---: |
| Open to definition | 3.335 / 9.479 | 3.395 / 9.433 | 3.342 / 9.222 |
| References | 20.705 / 58.992 | 20.972 / 61.883 | 20.562 / 58.961 |
| Incomplete completion | 2.247 / 30.387 | 2.204 / 30.410 | 2.257 / 30.309 |
| Save to definition | 2.862 / 27.423 | 3.005 / 27.676 | 2.872 / 28.625 |
| Reopen to hover | 2.749 / 13.158 | 2.905 / 13.267 | 2.830 / 13.236 |
| Revert to definition | 2.217 / 11.966 | 2.337 / 11.415 | 2.223 / 11.932 |

All 12 comparisons passed the unchanged 15% limit for each pair. The original misses did not recur with B. Its open p95 fell 0.5% and revert p95 fell 4.6% relative to A. The replay does not isolate a responsible commit.

We also checked how sensitive the A to B comparison was to the slow parser site. The first open took a median 475.57 ms for A and 478.65 ms for B. Excluding that open, we took each site's p95 per session, then the median across five sessions per build. The table shows percentage changes from A to B. References had only 20 samples per session across all sites.

| Workload | Median change across 24 sites | `syntax/parser.cr:85:7` | Sites above +15% |
| --- | ---: | ---: | ---: |
| Open to definition | +0.3% | −1.4% | 2 |
| Incomplete completion | −1.4% | +3.0% | 2 |
| Save to definition | −2.1% | +4.8% | 5 |
| Reopen to hover | −0.6% | −0.7% | 3 |
| Revert to definition | +0.7% | −12.5% | 1 |

With nine or ten samples per site each session, nearest-rank p95 is the maximum. A single slow request can move that statistic, while the median across sites can hide a slowdown affecting several sites. We use these figures to investigate outliers and retain the aggregate timing check.

C includes several inference changes and `92348d2`, which skips trailing-dot recovery for periods in comments. A separate parsing benchmark for that change measured median `Document::new` time falling from 2.404 to 2.271 ms for `path.cr` and 1.186 to 1.089 ms for `uri.cr`. Those measurements cover parsing alone.

C used native SHA-256 `a927b89d30b8250ea4fd37e5f7b0a03e6e12c5d27a4924a06095de8fe2b573c6`.

## 0.38.0 to 0.39.0

On December 17, 2026, we compared `e5bc692` and `9c56895` on the same Apple Silicon host. A temporary copy of the runner recorded both replies on disagreement so we could finish the comparison. Sample hashes, edit checks and the 15% timing limit were unchanged.

**Definition equality failed.** Of 30,636 paired responses, 30,522 matched exactly. The same 19 sites changed on both hosts in all three rounds. Ten became exact and nine lost their exact answer. Each host gained one exact answer overall.

| Host | Version | Exact | Incorrect | Empty |
| --- | --- | ---: | ---: | ---: |
| Native | 0.38.0 | 4,662 | 120 | 310 |
| Native | 0.39.0 | 4,663 | 120 | 309 |
| WASM | 0.38.0 | 4,689 | 120 | 311 |
| WASM | 0.39.0 | 4,690 | 120 | 310 |

### Changed definitions

We checked the call, compiler target and returned name ranges at all 19 sites. Paths omit `src/compiler/crystal/` unless they start with `src/`. The table shows the compiler target and the change relative to it.

| Call site | Method | Compiler target | 0.38.0 → 0.39.0 |
| --- | --- | --- | --- |
| `semantic/call_error.cr:353:13` | `puts` | `src/io.cr:247` | Exact → empty |
| `semantic/main_visitor.cr:923:11` | `bind_to` | `semantic/bindings.cr:179` | Exact → empty |
| `semantic/main_visitor.cr:3493:31` | `each` | `src/hash.cr:1412` | Exact → empty |
| `semantic/main_visitor.cr:3495:21` | `type` | `semantic/bindings.cr:81` | Exact → empty |
| `tools/print_hierarchy.cr:280:31` | `empty?` | `src/hash.cr:1392` | Exact → `src/llvm/phi_table.cr:15` |
| `tools/print_hierarchy.cr:282:37` | `values` | `src/hash.cr:1520` | Exact → `src/llvm/phi_table.cr:3` |
| `tools/print_hierarchy.cr:285:29` | `type?` | `semantic/bindings.cr:85` | Exact → empty |
| `tools/print_hierarchy.cr:405:25` | `each` | `src/indexable.cr:493` | Exact → empty |
| `tools/print_hierarchy.cr:408:55` | `to_s` | `src/string.cr:5608` | Exact → empty |
| `codegen/codegen.cr:788:18` | `set_type` | `semantic/bindings.cr:111` | Dropped extra `semantic/bindings.cr:119` |
| `codegen/codegen.cr:1210:13` | `type?` | `semantic/bindings.cr:85` | Empty → exact |
| `codegen/codegen.cr:1633:7` | `set_current_debug_location` | `codegen/debug.cr:507` | Dropped extra `codegen/debug.cr:472` |
| `macros/macros.cr:27:18` | `to_s` | `macros/interpreter.cr:757` | Empty → exact |
| `semantic/exhaustiveness_checker.cr:398:53` | `each` | `src/indexable.cr:493` | Empty → exact |
| `semantic/exhaustiveness_checker.cr:529:55` | `each` | `src/indexable.cr:493` | Empty → exact |
| `semantic/semantic_visitor.cr:403:19` | `map` | `src/array.cr:1115` | Empty → exact |
| `semantic/top_level_visitor.cr:791:76` | `sign` | `src/number.cr:206` | Empty → exact |
| `tools/playground/server.cr:194:27` | `empty?` | `src/string.cr:3017` | Empty → exact |
| `src/io/argf.cr:78:19` | `zero?` | `src/number.cr:373` | Empty → exact |

Five losses occur in two methods that reassign `instance_vars` from a hash to its values. Two calls now jump to unrelated members of `LLVM::PhiTable`. The other seven regressions return no location. They include three calls in those two methods, `owner.all_instance_vars.each` and its yielded variable’s `type`, a conditional local’s `bind_to` and `str.puts` inside a forwarded block. The replay does not identify the commit responsible.

### Timings

Values are median p50 / p95 in milliseconds over three definition rounds and five edit rounds.

| Workload | Per build per round | 0.38.0 | 0.39.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.566 / 6.959 | 0.554 / 7.732 |
| WASM definitions, initial | 1,024 | 1.559 / 5.716 | 1.566 / 6.244 |
| Native definitions, additional | 4,072 | 0.480 / 4.098 | 0.479 / 4.394 |
| WASM definitions, additional | 4,096 | 1.469 / 4.739 | 1.464 / 4.996 |
| Open to definition | 240 | 3.345 / 10.157 | 3.256 / 9.306 |
| References | 20 | 19.848 / 57.673 | 14.964 / 57.498 |
| Incomplete line completion | 240 | 2.188 / 29.807 | 2.174 / 30.568 |
| Save to definition | 240 | 2.839 / 27.181 | 2.840 / 28.515 |
| Reopen to hover | 240 | 2.785 / 13.221 | 2.864 / 13.902 |
| Revert to definition | 240 | 2.185 / 11.576 | 2.178 / 11.563 |

**The timing gate passed.** All 20 comparisons stayed within the 15% limit. The largest increase was 11.1% at p95 for the initial native definition sample.

All ten serial edit sessions completed 240 cycles each with 24/24 exact initial jumps and no stale definitions or references. Median session wall time went from 18.46 to 18.35 seconds. Median sampled peak server RSS went from 210.73 to 213.19 MiB.

- 0.38.0 used native SHA-256 `c2b1a52ae73d952dbdffdc7959e42a10493d6b0c07a752a60280860a341c61ff` and WASM SHA-256 `5705a4ee3712b8c97db06064e9a8f162e45f818e02b4043396ae3f143fe6d07c`.
- 0.39.0 used native SHA-256 `0874822c0f7817bb0a3fed39e4e56793b295a360941146bf286da2ad568cf901` and WASM SHA-256 `46276604a285b332b71f19bd36c7c28a5aa37dae533b44b2511793b80e0e8828`.

## 0.39.0 to 0.40.0

On December 18, 2026, we ran the strict phase gate on Apple Silicon against the 0.39.0 release (`9c56895`). The 0.40.0 build includes the inherited hook fix and regression tests through `74fea15`.

All 30,636 paired definition responses matched exactly across three rounds. Both versions returned the compiler’s single target at 4,663 of 5,092 native sites and 4,690 of 5,120 WASM sites. The nine regressions in the [0.39.0 comparison](#changed-definitions) remain.

The table shows median p50 / p95 in milliseconds across three definition rounds and five edit rounds.

| Workload | Per build per round | 0.39.0 | 0.40.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.519 / 7.251 | 0.524 / 7.307 |
| WASM definitions, initial | 1,024 | 1.500 / 6.116 | 1.502 / 6.194 |
| Native definitions, additional | 4,072 | 0.467 / 4.258 | 0.469 / 4.380 |
| WASM definitions, additional | 4,096 | 1.403 / 4.630 | 1.405 / 4.745 |
| Open to definition | 240 | 3.128 / 8.272 | 3.065 / 8.630 |
| References | 20 | 14.164 / 53.697 | 13.934 / 53.648 |
| Incomplete line completion | 240 | 2.053 / 28.652 | 2.031 / 28.572 |
| Save to definition | 240 | 2.558 / 26.151 | 2.576 / 25.845 |
| Reopen to hover | 240 | 2.526 / 12.639 | 2.518 / 12.552 |
| Revert to definition | 240 | 1.998 / 10.259 | 1.948 / 10.073 |

**The timing gate passed.** All 20 comparisons stayed within the 15% limit.

All ten sessions completed 240 edit cycles each with 24/24 exact initial jumps and no stale definitions or references. Median session wall time went from 17.44 to 17.30 seconds. Median sampled peak server RSS went from 212.19 to 211.72 MiB.

- 0.39.0 used native SHA-256 `0874822c0f7817bb0a3fed39e4e56793b295a360941146bf286da2ad568cf901` and WASM SHA-256 `46276604a285b332b71f19bd36c7c28a5aa37dae533b44b2511793b80e0e8828`.
- 0.40.0 used native SHA-256 `ee9f51b413895c0b015c8503c6874825b0e6796e9cb53d4e48953878cb8b60df` and WASM SHA-256 `220bbf0bcf4d23c30217f56488c539e52f2ba6eaf04860bfaec29e4f4518c91b`.

## 0.40.0 to 0.41.0

On December 18, 2026, we compared a native rebuild of 0.40.0 (`c3c15af`) and its packaged WASM with the 0.41.0 release built from `c948e51` plus the version changes on Apple Silicon. The native rebuild has a different digest from the previous record. Its definition results match the baseline. As in the 0.39.0 comparison, a temporary runner saved both replies on disagreement so we could review the accuracy changes and measure the same workloads. Sample hashes, edit checks and the 15% timing limit stayed unchanged.

**Definition equality failed.** Of 30,636 paired responses, 30,024 were identical. The same 102 sites changed on both hosts in all three rounds. Native and WASM agreed at every shared site. The 28 HTML sites are only in the WASM sample.

| Host | Version | Exact | Incorrect or extra | Empty |
| --- | --- | ---: | ---: | ---: |
| Native | 0.40.0 | 4,663 | 120 | 309 |
| Native | 0.41.0 | 4,757 | 91 | 244 |
| WASM | 0.40.0 | 4,690 | 120 | 310 |
| WASM | 0.41.0 | 4,784 | 91 | 245 |

Of the 102 changed calls, 96 now resolve exactly, including the nine earlier regressions. Three now include the expected target alongside another viable destination (`bind_to`, `try` and `new`). One incorrect jump from the interpreter to XML became empty. Two previously exact answers became empty at `http/headers.cr:120:21` and `:122:29`. The untyped helper accepts both strings and character arrays. See the [follow-up audit](audit-followup.md) and [site ledger](audit-followup.tsv) for the evidence and remaining gaps.

The table shows median p50 / p95 in milliseconds across three definition rounds and five edit rounds.

| Workload | Per build per round | 0.40.0 | 0.41.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.566 / 7.752 | 0.587 / 7.737 |
| WASM definitions, initial | 1,024 | 1.569 / 6.278 | 1.574 / 6.413 |
| Native definitions, additional | 4,072 | 0.473 / 4.273 | 0.491 / 4.497 |
| WASM definitions, additional | 4,096 | 1.509 / 5.120 | 1.539 / 5.527 |
| Open to definition | 240 | 3.666 / 16.302 | 3.351 / 19.286 |
| References | 20 | 14.732 / 58.648 | 18.418 / 70.915 |
| Incomplete line completion | 240 | 2.761 / 32.209 | 3.940 / 28.944 |
| Save to definition | 240 | 3.154 / 31.058 | 2.977 / 36.057 |
| Reopen to hover | 240 | 3.209 / 17.672 | 2.921 / 20.639 |
| Revert to definition | 240 | 2.631 / 19.992 | 2.335 / 14.516 |

**The timing gate failed.** Open to definition rose 18.3% at p95. References rose 25.0% at p50. References rose 20.9% at p95. Incomplete line completion rose 42.7% at p50. Save to definition rose 16.1% at p95. Reopen to hover rose 16.8% at p95. The other 14 comparisons passed.

All ten sessions completed 240 edit cycles each with 24/24 exact initial jumps and no stale definitions or references. Median session wall time went from 20.69 to 15.49 seconds. Median sampled peak server RSS went from 214.67 to 197.86 MiB.

- 0.40.0 used native SHA-256 `855b30292d59684f930ab72021515c9d3763d71a58343c8ee2e61eaa69a8cb7c` and WASM SHA-256 `220bbf0bcf4d23c30217f56488c539e52f2ba6eaf04860bfaec29e4f4518c91b`.
- 0.41.0 used native SHA-256 `7f20be07a872a594132841e12baf690bc0fea65766d2b802f0565e1832ed9cb0` and WASM SHA-256 `4559100b158cb67719eb06f57a7dbfd888e3bd2d80637c4c6d1d05341dc9c774`.

## 0.41.0 to 0.42.0

On December 18, 2026, we compared the recorded 0.41.0 binaries (`66e128f`) with 0.42.0 built from `1b52009` plus the version changes on Apple Silicon. All 30,636 paired definition responses matched, including destination order and ranges. The two hosts agreed at all 5,092 shared sites.

| Host | Exact | Incorrect or extra | Empty |
| --- | ---: | ---: | ---: |
| Native | 4,757 | 91 | 244 |
| WASM | 4,784 | 91 | 245 |

Times are median p50 / p95 in milliseconds across three definition rounds and five edit rounds.

| Workload | Per build per round | 0.41.0 | 0.42.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.700 / 9.170 | 0.703 / 7.629 |
| WASM definitions, initial | 1,024 | 1.825 / 8.516 | 1.852 / 6.437 |
| Native definitions, additional | 4,072 | 0.593 / 5.684 | 0.590 / 4.965 |
| WASM definitions, additional | 4,096 | 1.769 / 6.837 | 1.765 / 6.020 |
| Open to definition | 240 | 3.483 / 13.437 | 3.435 / 12.267 |
| References | 20 | 20.206 / 64.069 | 19.296 / 59.732 |
| Incomplete line completion | 240 | 4.117 / 29.125 | 3.908 / 30.459 |
| Save to definition | 240 | 3.100 / 36.329 | 3.135 / 39.405 |
| Reopen to hover | 240 | 3.034 / 14.303 | 3.004 / 15.379 |
| Revert to definition | 240 | 2.369 / 12.630 | 2.386 / 11.228 |

**The timing gate passed.** All 20 comparisons stayed within the 15% limit.

All ten sessions completed 240 edit cycles each with 24/24 exact initial jumps and no stale definitions or references. Median session wall time went from 14.84 to 15.07 seconds. Median sampled peak server RSS went from 196.22 to 197.27 MiB.

In a separate replay on a private Crystal application, we loaded both packaged workers and alternated which one received each unsaved edit first. Both returned identical hover and rename preparation responses across 26 edits in the same large method. For the 22 signature changes, median time from the edit through `prepareRename` fell from 953.58 to 6.67 ms. On the eight edits that left the parameter untyped, median time for the subsequent hover fell from 123.38 to 21.38 ms. These measurements exclude applying the rename and are outside the timing gate.

- 0.41.0 used native SHA-256 `7f20be07a872a594132841e12baf690bc0fea65766d2b802f0565e1832ed9cb0` and WASM SHA-256 `4559100b158cb67719eb06f57a7dbfd888e3bd2d80637c4c6d1d05341dc9c774`.
- 0.42.0 used native SHA-256 `1f8fcfc8b6e57198942002dd930c4acdcc0f105995e2ec0c636506427536ccf7` and WASM SHA-256 `625c8c5aac5cd8d339eaa41342e578ab66333739aaca4d5f7170b48c13bdf10f`.

## Reproduce

Use the [build prerequisites](../docs/development.md#build) and [benchmark setup](README.md#prepare-one-shared-corpus) on a trusted checkout with matching shards. The runner checks the Apple Silicon probe hashes. Other compiler targets can instantiate different calls. Keep the prepared export at the same path for candidate runs since the trace stores absolute paths. Store results outside the checkout.

```sh
stage=$(mktemp -d)
bash bench/prepare.sh ../crystal "$stage"
cargo build --locked --release --bin microlite
./wasm.sh
bash bench/phase-baseline.sh "$stage" "$stage/before"
# After rebuilding the native binary and WASM on the candidate revision
bash bench/phase-baseline.sh "$stage" "$stage/after"
for sample in probes additional; do
  node bench/compare.mjs "$stage/before/$sample.txt" "$stage/before/$sample-wasm.jsonl" "$stage/after/$sample-wasm.jsonl"
  node bench/compare.mjs "$stage/before/$sample-native.txt" "$stage/before/$sample.jsonl" "$stage/after/$sample.jsonl"
done
```

Read each `summary.log` for timings and peak RSS. Check the per-cycle trend in `stress.jsonl`. Inspect any lost exact sites even when total accuracy improves.
