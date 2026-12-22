# Release gate

Releases that change the language server are compared with the previous release before tagging. Add each new record at the end of this file. Remove old records once they stop being useful. Older records are in the git history.

## Running the gate

Use [the same compiler export](README.md#prepare-the-compiler-corpus) on Apple Silicon. Keep both builds available in separate directories, each containing `target/release/microlite` and `extension/microlite.wasm`. Choose a fresh output directory.

```sh
node bench/phase-gate.mjs "$stage" "$before" "$after" "$stage/comparison"
```

Each `HOST-SAMPLE-misses.json` groups the first round’s compiler disagreements by observed result, receiver kind and macro origin. Each entry keeps the call site, name, expected declaration and actual targets. An extra target means the expected declaration was present alongside other candidates. These categories describe the result without inferring a cause. The per-round JSONL files also retain the compiler’s call kind for [receiver analysis](receivers.mjs).

The gate runs at least three paired rounds. An optional final argument increases the round count. Each round measures both definition samples (the 1,024-call sample and the additional 4,096-call sample) in fresh native and WASM servers. The two builds answer the same query back to back. They alternate which goes first at every position and start in reverse order the next round. A different response, including a different target range, fails the run.

The edit comparison runs one server at a time and reverses build order after each round. Comparisons use at least five edit rounds. The `sessions` list in `summary.json` records wall time in milliseconds and the 1, 5 and 15 minute system load averages at the start of each session. Each run uses [240 cycles](stress.mjs), ten passes over the 24 checked edits. This gives 240 timings each for open, incomplete completion, save, reopen and revert, plus 20 reference timings. The [2,000-cycle check](phase-baseline.sh) remains the longer memory and invalidation test.

For every host and definition sample, and for each edit operation, compute nearest-rank p50 and p95 in each run. Compare the median of each percentile across the rounds. **The candidate fails if either median exceeds 115% of the corresponding baseline median.** Faster responses pass. The runner rejects changed samples, incomplete timings, build changes and failed requests. Review `summary.json` and the raw per-round files in the output directory. When machine load changes sharply, repeat the whole comparison and retain both results.

The gate also checks each edit site separately for operations measured every cycle. It takes each site’s median within each session, then compares medians across sessions. Increases exceeding both 15% and 10 ms fail the gate and appear in `slowEdits`. References are sampled less often and retain the aggregate check. Run the [native startup and peak memory comparison](README.md#native-release-comparison) separately on an idle machine.

## Reproduce

Use the [build prerequisites](../docs/development.md#build) and [benchmark setup](README.md#prepare-the-compiler-corpus) on a trusted checkout with matching shards. The runner checks the Apple Silicon probe hashes. Other compiler targets can instantiate different calls. Keep the prepared export at the same path for candidate runs since the trace stores absolute paths. Store results outside the checkout.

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


- 0.41.0 used native SHA-256 `7f20be07a872a594132841e12baf690bc0fea65766d2b802f0565e1832ed9cb0` and WASM SHA-256 `4559100b158cb67719eb06f57a7dbfd888e3bd2d80637c4c6d1d05341dc9c774`.
- 0.42.0 used native SHA-256 `1f8fcfc8b6e57198942002dd930c4acdcc0f105995e2ec0c636506427536ccf7` and WASM SHA-256 `625c8c5aac5cd8d339eaa41342e578ab66333739aaca4d5f7170b48c13bdf10f`.

## 0.44.0 to 0.44.1

We compared the tagged 0.44.0 build with 0.44.1 on Apple Silicon using the pinned Crystal compiler corpus. The strict equality check stopped at `itself`, where 0.44.0 returned no definition. A separate replay kept the same samples, alternating order and timing thresholds. It recorded both replies at every site and checked every difference against Crystal.

| Host | Sites | Exact in 0.44.0 | Exact in 0.44.1 | Incorrect or extra in 0.44.1 | Empty in 0.44.1 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native | 5,092 | 4,770 | 4,773 | 88 | 231 |
| WASM | 5,120 | 4,798 | 4,801 | 88 | 231 |

Both hosts agreed at all 5,092 shared sites. Each recovered the same three missing definitions and preserved every other answer, including destination order and ranges.

| Call | Source | Recovered definition |
| --- | --- | --- |
| `itself` | `src/compiler/crystal/macros/interpreter.cr:279:61` | `src/object.cr:443` |
| `proc_of` | `src/compiler/crystal/semantic/type_lookup.cr:357:15` | `src/compiler/crystal/program.cr:521` |
| `starts_with?` | `src/compiler/crystal/warnings.cr:77:33` | `src/string.cr:5341` |

Times are median p50 / p95 in milliseconds across three definition rounds and five edit rounds.

| Workload | Per build per round | 0.44.0 | 0.44.1 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.548 / 6.627 | 0.400 / 6.513 |
| WASM definitions, initial | 1,024 | 1.452 / 5.432 | 0.858 / 4.851 |
| Native definitions, additional | 4,072 | 0.479 / 4.167 | 0.332 / 4.042 |
| WASM definitions, additional | 4,096 | 1.418 / 4.612 | 0.813 / 4.061 |
| Open to definition | 240 | 3.169 / 8.189 | 3.028 / 8.119 |
| References | 20 | 18.853 / 53.992 | 18.709 / 53.937 |
| Incomplete line completion | 240 | 3.465 / 28.692 | 2.980 / 28.374 |
| Save to definition | 240 | 2.971 / 33.265 | 2.358 / 33.160 |
| Reopen to hover | 240 | 2.532 / 13.312 | 2.416 / 13.151 |
| Revert to definition | 240 | 2.384 / 9.587 | 1.874 / 9.525 |

All 20 timing comparisons stayed within the 15% limit in the separate replay. All ten sessions completed 240 edit cycles each with 24/24 exact initial jumps and no stale definitions or references.

- 0.44.0 used native SHA-256 `e8316e7b85aeb6a8c26e1e53189d33c4dcad8f952522dd916ef0c508140e67e5` and WASM SHA-256 `96749b7aad30485dae0f1e4238283998e63eba6a2158f1417e1a6017326b92c1`.
- 0.44.1 used native SHA-256 `24ba7f2a2ddbdb1b570a29441cb48d37a8b75681b6265bee79b6f6d543f220d8` and WASM SHA-256 `07643fa9edb25f1447e52202c7ed83a6de2543bdf62c33eb935ca4223159399a`.

## 0.44.1 to 0.45.0

On December 21, 2026, we compared the published 0.44.1 Apple Silicon executable and VSIX worker with local 0.45.0 builds from `2f377a0` plus the release version changes. The pinned Crystal 1.22.3 export passed both sample hash checks. The WASM clients used the indexing bridge from their respective versions because 0.45.0 moved private host operations out of JSON-RPC.

**Definition gate failed.** The strict comparison stopped at `clone` in the additional native sample. A separate replay kept both replies at every site with the same probes, alternating order, three rounds and timing thresholds. The 30,636 paired requests reproduced the same answers for each build across rounds. Native and WASM agreed on all 5,092 shared calls. We checked all seven changed answers against the compiler trace.

| Host | Sites | Exact in 0.44.1 | Exact in 0.45.0 | Incorrect or extra in 0.45.0 | Empty in 0.45.0 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native | 5,092 | 4,773 | 4,779 | 88 | 225 |
| WASM | 5,120 | 4,801 | 4,807 | 88 | 225 |

Six calls became exact. No previously exact jump was lost. The first candidate lost `func.params` and `char.downcase`. Restoring the original arguments for unresolved forwarded yields recovered both targets on both hosts.

At `remove_subclass_observer(observer)`, 0.45.0 finds the traced `same?(Reference)` and also offers `same?(Nil)`. The parameter is untyped. [Caller-independent inference](../docs/reference.md#type-inference) cannot rule out `Nil` from the method body. The trace only includes the reference case, so we still count this as an extra result. Removing the extra overload for `type_merge` leaves the total unchanged at 88 per host.

| Call in the pinned Crystal sources | Compiler target | Change from 0.44.1 |
| --- | --- | --- |
| `src/compiler/crystal/codegen/fun.cr:147:48` · `clone` | `src/compiler/crystal/codegen/context.cr:40` | Empty → exact |
| `src/compiler/crystal/codegen/phi.cr:101:46` · `first` | `src/enumerable.cr:599` | Empty → exact |
| `src/compiler/crystal/semantic/restrictions.cr:1421:17` · `type_merge` | `src/compiler/crystal/semantic/type_merge.cr:5` | Dropped the extra overload at line 20 |
| `src/compiler/crystal/tools/unreachable.cr:104:19` · `row` | `src/csv/builder.cr:56` | Empty → exact |
| `src/compiler/crystal/types.cr:1070:43` · `same?` | `src/reference.cr:71` | Empty → correct target plus the `Nil` overload at line 76 |
| `src/compiler/crystal/types.cr:1074:44` · `on_new_subclass` | `src/compiler/crystal/semantic/call.cr:747` | Empty → exact |
| `src/wait_group.cr:99:20` · `enqueue` | `src/fiber/pointer_linked_list_node.cr:11` | Empty → exact |

Times are median p50 / p95 in milliseconds across three definition rounds and five edit rounds. Each build completed five sessions of 240 edit cycles with 24/24 exact initial jumps per session. The edit checks found no stale definitions or references.

| Workload | Per build per round | 0.44.1 | 0.45.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.415 / 6.667 | 0.416 / 6.394 |
| WASM definitions, initial | 1,024 | 0.916 / 5.557 | 0.901 / 5.205 |
| Native definitions, additional | 4,072 | 0.352 / 4.274 | 0.345 / 4.238 |
| WASM definitions, additional | 4,096 | 0.861 / 4.531 | 0.833 / 4.366 |
| Open to definition | 240 | 3.093 / 8.931 | 3.058 / 9.155 |
| References | 20 | 19.309 / 56.123 | 18.540 / 60.829 |
| Incomplete line completion | 240 | 3.061 / 28.689 | 2.990 / 28.147 |
| Save to definition | 240 | 2.602 / 33.961 | 2.627 / 34.928 |
| Reopen to hover | 240 | 2.487 / 13.837 | 2.530 / 13.845 |
| Revert to definition | 240 | 1.910 / 10.260 | 1.923 / 9.671 |

**Timing gate passed.** All 20 comparisons stayed within the 15% limit.

- 0.44.1 used native SHA-256 `ef37a812e15ba37920684b551f6ed31b7908df615c389353c1387eacbaa76e05` and WASM SHA-256 `e6e41b70266120ce0e40ff5523f99255b659ec1cbb71d1cac6050899f81cb183`.
- 0.45.0 used native SHA-256 `95a49129da6239d48ae7b8984530104ccfbc91f8caa38a0b6bba7d24bbe5dd12` and WASM SHA-256 `f04269af1b30e6ac19f78cfa0f745e9f691533d3e265b1ef7107eeeac74b0489`.

## 0.44.1 to 0.46.0

On December 21, 2026, we compared the published 0.44.1 Apple Silicon binary and VSIX worker with local 0.46.0 builds of `74f283e`. The [alternating conformance run](0.46.0.md) measures a different workload.

**Strict definition parity failed.** We used each worker’s matching indexing bridge and kept both replies in a temporary copy of the gate so that changed definitions could be reviewed. Both pinned Crystal 1.22.3 sample hashes matched. All three rounds gave consistent results. Native and WASM agreed on all 5,092 shared calls.

| Host | Sites | Exact in 0.44.1 | Exact in 0.46.0 | Incorrect or extra in 0.46.0 | Empty in 0.46.0 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native | 5,092 | 4,773 | 4,787 | 88 | 217 |
| WASM | 5,120 | 4,801 | 4,815 | 88 | 217 |

Of 23 changed calls per host, 14 became exact and none lost an exact result. The other nine gained the compiler target alongside other candidates.

Go to Definition lists at most four implementations after an abstract method. An earlier candidate had no limit and returned up to 21 locations. With the limit, `src/csv/builder.cr:143:14`, `src/io.cr:1229:11`, `src/iterable.cr:30:5`, and `src/time/location/loader.cr:98:13` return only the abstract method, as in 0.44.1.

| Changed call in the pinned Crystal sources | Method | Compiler target | 0.46.0 result |
| --- | --- | --- | --- |
| `src/compiler/crystal/codegen/dump_type_info.cr:110:11` | `sort_by!` | `src/array.cr:1764` | Exact |
| `src/compiler/crystal/codegen/dump_type_info.cr:4:35` | `to_a` | `src/hash.cr:2155` | Exact |
| `src/compiler/crystal/codegen/dump_type_info.cr:5:11` | `sort_by!` | `src/array.cr:1764` | Exact |
| `src/compiler/crystal/codegen/fun.cr:147:48` | `clone` | `src/compiler/crystal/codegen/context.cr:40` | Exact |
| `src/compiler/crystal/codegen/phi.cr:101:46` | `first` | `src/enumerable.cr:599` | Exact |
| `src/compiler/crystal/semantic/restrictions.cr:1421:17` | `type_merge` | `src/compiler/crystal/semantic/type_merge.cr:5` | Exact |
| `src/compiler/crystal/tools/unreachable.cr:104:19` | `row` | `src/csv/builder.cr:56` | Exact |
| `src/compiler/crystal/types.cr:1070:43` | `same?` | `src/reference.cr:71` | Includes target (2 locations) |
| `src/compiler/crystal/types.cr:1074:44` | `on_new_subclass` | `src/compiler/crystal/semantic/call.cr:747` | Exact |
| `src/crystal/event_loop/polling/poll_descriptor.cr:36:19` | `system_del` | `src/crystal/event_loop/kqueue.cr:134` | Includes target (2 locations) |
| `src/crystal/system/file_descriptor.cr:40:16` | `pread` | `src/crystal/event_loop/polling.cr:194` | Includes target (2 locations) |
| `src/digest/digest.cr:122:5` | `update_impl` | `src/crystal/digest/md5.cr:29` | Includes target (5 locations) |
| `src/digest/digest.cr:132:21` | `digest_size` | `src/crystal/digest/md5.cr:249` | Includes target (5 locations) |
| `src/fiber/execution_context/monitor.cr:126:52` | `empty?` | `src/fiber/execution_context/runnables.cr:229` | Exact |
| `src/fiber/execution_context/parallel/scheduler.cr:150:23` | `lock?` | `src/crystal/event_loop/lock.cr:5` | Includes target (2 locations) |
| `src/fiber/execution_context/parallel/scheduler.cr:327:38` | `sub` | `src/atomic.cr:144` | Exact |
| `src/float/fast_float/digit_comparison.cr:277:61` | `unsafe_fetch` | `src/slice.cr:326` | Exact |
| `src/float/fast_float/float_common.cr:301:21` | `unsafe_fetch` | `src/slice.cr:326` | Exact |
| `src/log/setup.cr:24:11` | `bind` | `src/log/builder.cr:22` | Includes target (2 locations) |
| `src/path.cr:1011:31` | `next` | `src/path.cr:595` | Includes target (2 locations) |
| `src/path.cr:1018:33` | `next` | `src/path.cr:595` | Includes target (2 locations) |
| `src/string.cr:679:61` | `to_unsafe` | `src/slice.cr:911` | Exact |
| `src/wait_group.cr:99:20` | `enqueue` | `src/fiber/pointer_linked_list_node.cr:11` | Exact |

**Timing gate passed.** All 20 comparisons stayed within the 15% limit and no individual edit site exceeded both thresholds. The table shows median p50 / p95 in milliseconds across three paired definition rounds and five paired edit rounds. Each build completed 240 cycles per edit session with 24/24 exact initial jumps.

| Workload | Per build per round | 0.44.1 | 0.46.0 |
| --- | ---: | ---: | ---: |
| Native definitions, initial | 1,020 | 0.454 / 6.838 | 0.467 / 5.597 |
| WASM definitions, initial | 1,024 | 1.035 / 5.606 | 1.047 / 5.583 |
| Native definitions, additional | 4,072 | 0.388 / 4.464 | 0.393 / 4.298 |
| WASM definitions, additional | 4,096 | 0.999 / 4.754 | 0.993 / 4.889 |
| Open to definition | 240 | 3.166 / 9.837 | 2.561 / 8.113 |
| References | 20 | 19.550 / 64.617 | 19.881 / 67.052 |
| Incomplete line completion | 240 | 3.163 / 29.609 | 3.014 / 28.763 |
| Save to definition | 240 | 2.655 / 37.620 | 2.592 / 35.310 |
| Reopen to hover | 240 | 2.566 / 14.060 | 2.169 / 12.383 |
| Revert to definition | 240 | 2.008 / 11.738 | 1.968 / 11.001 |

- 0.44.1 used native SHA-256 `ef37a812e15ba37920684b551f6ed31b7908df615c389353c1387eacbaa76e05` and WASM SHA-256 `e6e41b70266120ce0e40ff5523f99255b659ec1cbb71d1cac6050899f81cb183`.
- 0.46.0 used native SHA-256 `afc71cae66c698d8e6011f2ab646c9ab35197afbc1f5ab550d7ffaaf58747826` and WASM SHA-256 `8056da52fdd90bb4ed250e25c232c4f9e32c67e24b7e2f883ed7b5ccf4421dcd`.
