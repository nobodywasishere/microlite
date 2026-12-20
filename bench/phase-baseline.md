# Release gate

Releases that change the language server are compared with the previous release before tagging. Add each new record at the end of this file. Remove old records once they stop being useful. Older records are in the git history.

## Running the gate

Use [the same compiler export](README.md#prepare-the-compiler-corpus) on Apple Silicon. Keep both builds available in separate directories, each containing `target/release/microlite` and `extension/microlite.wasm`. Choose a fresh output directory.

```sh
node bench/phase-gate.mjs "$stage" "$before" "$after" "$stage/comparison"
```

The gate runs at least three paired rounds. An optional final argument increases the round count. Each round measures both definition samples (the 1,024-call sample and the additional 4,096-call sample) in fresh native and WASM servers. The two builds answer the same query back to back. They alternate which goes first at every position and start in reverse order the next round. A different response, including a different target range, fails the run.

The edit comparison runs one server at a time and reverses build order after each round. Comparisons use at least five edit rounds. The `sessions` list in `summary.json` records wall time in milliseconds and the 1, 5 and 15 minute system load averages at the start of each session. Each run uses [240 cycles](stress.mjs), ten passes over the 24 checked edits. This gives 240 timings each for open, incomplete completion, save, reopen and revert, plus 20 reference timings. The [2,000-cycle check](phase-baseline.sh) remains the longer memory and invalidation test.

For every host and definition sample, and for each edit operation, compute nearest-rank p50 and p95 in each run. Compare the median of each percentile across the rounds. **The candidate fails if either median exceeds 115% of the corresponding baseline median.** Faster responses pass. The runner rejects changed samples, incomplete timings, build changes and failed requests. Review `summary.json` and the raw per-round files in the output directory. When machine load changes sharply, repeat the whole comparison and retain both results.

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
