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
