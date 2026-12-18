# Work limits in Microlite

Run `python3 bench/snapshot.py --trace-types` from the repository root. Alongside response hashes and type spellings, the driver writes per-project hit counts to `target/snapshot/limits.json`. It starts a fresh server for each project. The 122 positions produce 610 editor responses.

A hit is a guard firing, including repeated work. The same SDK files are indexed in several projects. These totals include indexing and live expansion, so dividing by the number of editor responses would give a misleading error rate. The trace covers the thread replaying the editor requests. Normal builds omit the counters.

## Live diagnostics

A report can check up to 256 eligible calls and return up to 64 diagnostics. The server checks the edited expression first when it can identify one. Proving that a local still has its original value has a separate budget of 128 visits. A check for an earlier exit such as `raise` gets 64 flow visits and skips nested declarations with their own scope. These limits apply to analysis work, regardless of the file’s byte length. An incomplete check can leave a call unreported.

In a Linux replay with the pinned SDK, appending a missing method to each of the 187 Ameba source files exposed 15 misses. The exit check was walking unrelated declarations. The regression tests in [missing_methods.rs](../tests/missing_methods.rs) exercise edits after large declarations, an actual unreachable call and a paste after 350 calls.

## Demand-driven indexing on December 17

The comparison starts at `2d08cc6` and ends at `f05c3e2`. Replay the four projects with `python3 bench/snapshot.py --trace-types`. All 605 responses matched byte for byte. Index limit hits fell from 1,510 to 1,224 (19%). The two structural query hits were unchanged.

| Index limit | Before | After |
| --- | ---: | ---: |
| Argument count | 82 | 0 |
| Reaching writes | 119 | 57 |
| Distinct alternatives | 195 | 53 |
| Method flow | 778 | 778 |
| Other index limits | 336 | 336 |

Factory dispatch keeps argument slots and labels. It can skip a local write search when only one shape fits or no overload restricts that slot. Branch joins charge the eight-arm budget for distinct symbolic results. The first walk still stops at 64 flow steps. A read of a limited return or block input can reparse the method once with up to 256 flow steps. The index keeps up to 32 KiB of source per intact limited method. The retry caches symbolic evidence with the declaration, including failed attempts. Overload selection and type substitution stay in the query.

### Retention and first use

A separate instrumented release build counted live method fragments on creation, clone and drop. The snapshot measurement is just before dropping the server. The compiler measurement is at the first ready signal from [the edit harness](stress.mjs). Counts include live overlay copies. Bytes measure the method text alone, excluding metadata, deferred argument slots and cached results. The last column counts retries that still returned incomplete evidence.

| Workload | Live fragments | Live bytes | Retries | Incomplete |
| --- | ---: | ---: | ---: | ---: |
| Crystal snapshot | 252 | 789,874 | 0 | 0 |
| Kemal snapshot | 276 | 865,592 | 0 | 0 |
| Ameba snapshot | 274 | 832,448 | 0 | 0 |
| Lucky snapshot | 278 | 871,869 | 0 | 0 |
| Compiler, 24 edit cycles | 262 | 813,111 | 7 | 0 |
| Additional SDK probes | 269 | 823,724 | 5 | 1 |

The compiler peaked at 637 simultaneous fragments (2,015,401 bytes) during edits. The slowest retry, including parsing, took 1.17 ms for `Crystal::Command#create_compiler`. The slowest in the SDK probes was 0.19 ms for `String#index`. These were individual observations from an instrumented run. The end-to-end timings below use normal release builds.

None of the original 605 snapshot requests needed a retry. In a separate SDK replay the hover for `String#index` improved from `_` to `~Int32?`, `Time::Format::Parser#time_zone_offset` to `Time::Location`, and the block form of `String#split` to `String?`. The result for `String#index` keeps an unknown arm for the unrestricted offset. The [native and WASM test](../extension/test/parity.mjs) checks cold and warm reads. The SDK replay also requested block inputs. `Fiber::List#each` still hit the input-depth limit on a loop-carried cursor.

### End-to-end timings

We ran five alternating pairs of release builds through `node bench/stress.mjs ROOT BINARY 240 REPORT.json` on the prepared Crystal 1.22.3 checkout. Each of the ten sessions matched 24/24 definitions and passed all stale-result checks. The table shows the medians of per-session percentiles. Each session had 240 samples per operation except references, which had 20. Median peak RSS from `wait4` rose from 210.7 to 212.3 MiB.

| Compiler edits | Before p50 / p95, ms | After p50 / p95, ms |
| --- | ---: | ---: |
| Open to definition | 3.19 / 9.38 | 3.30 / 9.56 |
| References | 19.28 / 52.26 | 13.87 / 55.22 |
| Incomplete completion | 2.09 / 30.60 | 2.15 / 30.91 |
| Save to definition | 2.73 / 26.82 | 2.89 / 27.65 |
| Reopen to hover | 2.62 / 13.54 | 2.73 / 13.39 |
| Revert to definition | 2.09 / 10.64 | 2.14 / 11.92 |

The largest p95 increase was 12% on revert. The cycle checkpoints showed no progressive slowdown. The per-request timings show two spikes that p95 misses in both builds.

* The first open at [site 1](crystal-1.22.3.txt) took a median 465 ms before and 477 ms after. Later opens at that site took 0.53 ms in both builds.
* Completing the unfinished `compiler.` at site 5 was slow on every pass. Its median after the first pass went from 458 to 464 ms. The worst request went from 535 to 564 ms. See the SDK expansion analysis below.

Five alternating pairs of fresh Node processes replayed the pinned Crystal SDK in WASM, opened an uncalled method and queried the three SDK hovers above. Indexing through document open took a median 1,379 ms before and 1,378 ms after. The first hover took 321 and 324 ms. The other two first reads rose from 0.39 and 0.37 ms to 0.90 and 0.96 ms. Over 100 repeats of each hover, median latency fell from 0.24 to 0.19 ms. The module grew by 10,337 bytes.

## Earlier measurements on Microlite 0.36.0

| Limit | Crystal | Kemal | Ameba | Lucky | Total |
| --- | ---: | ---: | ---: | ---: | ---: |
| `INDEX_FLOW_STEPS` | 203 | 191 | 194 | 190 | 778 |
| `INDEX_ALTERNATIVES` | 44 | 47 | 57 | 47 | 195 |
| `INDEX_VALUE_DEPTH` | 20 | 20 | 20 | 20 | 80 |
| `INDEX_GUARD_LOOKBACK` | 15 | 15 | 15 | 15 | 60 |
| `INDEX_INPUT_STEPS` | 15 | 15 | 15 | 15 | 60 |
| `INDEX_BODY_BYTES` | 15 | 15 | 14 | 15 | 59 |
| `INDEX_WRITE_STEPS` | 17 | 9 | 10 | 9 | 45 |
| `INDEX_FORWARD_ARGS` | 6 | 6 | 7 | 6 | 25 |
| `INDEX_INPUT_DEPTH` | 6 | 6 | 6 | 6 | 24 |
| `INDEX_EXPRESSION_STEPS` | 5 | 5 | 5 | 5 | 20 |
| `LITERAL_ITEMS` | 4 | 4 | 4 | 5 | 17 |
| `INDEX_YIELD_SITES` | 4 | 4 | 4 | 4 | 16 |
| `STRUCTURAL_MATCHES` | 0 | 0 | 2 | 0 | 2 |

The other named guards recorded zero hits. Flow traversal and return alternatives account for 973 of 1,381 hits. Start by investigating complex method bodies in the index. Neither SAT decisions nor conflicts ran out in this sample. Keep the compiler input, recursion and solver safeguards for pathological inputs. No threshold has been raised to improve these counts.

[Limits](../crates/types/src/limits.rs) defines the budgets for [indexing](../crates/types/src/limits/index.rs) and [queries](../crates/types/src/limits/semantic.rs). A summary and its block inputs can be truncated independently. When a query consumes incomplete evidence it keeps the useful result and its [reason](../crates/semantics/src/analysis/outcome.rs). A partial diagnostic report cannot populate the cache. Separate limits on host input sizes, generated output, cache capacity and published results have their own policies.

## Two compiler edits on Microlite 0.36.0

A separate instrumented native replay alternated [probes 1 and 5](crystal-1.22.3.txt) ten times each using the edits in [the stress harness](stress.mjs). Every completion contained the expected method. Concurrent builds affected wall time, so these figures describe how the server spent its time. See the [release comparison](phase-baseline.md) for latency measurements.

* `Crystal::Command.` reused the SDK and project expansions. No limit fired. Median server completion took 0.73 ms.
* While recovering `compiler.`, the index lost the enclosing `record CompilerConfig` invocation. Rebuilding 704 SDK files took a median 95.2% of the time observed by the client. Indexing hit the alternatives limit once, the body size limit once and the flow limit twice. SDK expansion hit the alternatives limit five times, the flow limit once and the write limit once. No limit fired in the completion query itself.

In three control edits `compiler.compil` parsed cleanly and retained the invocation. Both graphs still rebuilt because [macro input comparison](../crates/index/src/sites.rs) includes the whole block. The [later replay](edit-sessions.md) shows how retaining earlier expansions reduced the median for the incomplete line from 678 to 39 ms. It also checks downstream reuse when a changed block emits equivalent declarations.
