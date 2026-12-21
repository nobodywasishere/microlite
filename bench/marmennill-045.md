# Microlite 0.45.0 follow-up

The candidate at `d9d7571` gained 32 hits over `cd01de7`. It passed the published lightweight total by four hits and trailed compiled by 46. The 516-hit release target remains 59 hits away.

## Method

Thanks to Olle Marmenlind for [marmennill-lsp-bench and its published comparison](https://github.com/marmenlind/marmennill-lsp-bench/blob/b8bf7b40961a9c6e40eec440c594de98b490a8e1/benchmarks/RESULTS.md). The local runs used that revision, Crystal 1.22.3, v1 probes, seed 20261217, macOS arm64 and the release binary built with `cargo build --release --locked --bin microlite`. Source, fixture and probe hashes matched the published 0.21.0 JSON for the three shared projects. The fourth project was unavailable in the handoff. Marmennill scores are published Linux results.

The two isolated candidate runs and two earlier runs agreed on every status. No baseline hit was lost, including all 13 exclusive steady hits. Each session shut down with exit code zero, with no forced exits, failures, timeouts or crashes. The macOS sampler uses ps at 25 ms intervals. Its inherited non-Linux cleanup counts the original PID even after wait, so its orphan counter alone cannot identify a surviving process.

| Measure | 0.45.0 | Candidate | Lightweight | Compiled |
|---|---:|---:|---:|---:|
| Definition / 105 | 94 | 98 | 95 | 102 |
| Type definition / 75 | 59 | 66 | 62 | 69 |
| Hover / 105 | 65 | 77 | 78 | 89 |
| References / 60 | 45 | 46 | 47 | 49 |
| Completion / 75 | 67 | 69 | 65 | 71 |
| Rename / 45 | 31 | 31 | 32 | 32 |
| Inlay hints / 45 | 21 | 21 | 24 | 33 |
| Steady / 510 | 382 | 408 | 403 | 445 |
| Unsaved / 60 | 43 | 49 | 50 | 58 |
| Combined / 570 | 425 | 457 | 453 | 503 |
| Opening / 60, repeated queries | 45 | 52 | 48 | 48 |

## Changed probes

IDs are one-based within each project. The explicit crystal-db src/db.cr control matched default in the four candidate runs and is excluded from totals.

| Project | Opening gains | Steady gains | Unsaved gains |
|---|---|---|---|
| LavinMQ | 47 | 47, 59, 63, 64, 70, 72, 85, 116, 118, 135, 168 | 181 |
| Kemal | 36, 37, 50 | 36, 37, 50 | None |
| crystal-db | 16, 23, 30 | 16, 23, 30, 40, 46, 57, 61, 64, 74, 112, 115, 147 | 172, 175, 184, 186, 190 |

LavinMQ 72 lost its receiver before completion. The Set factory delegates to a constructor and chains a method returning self. Following that chain restored Set(String) and empty?. LavinMQ 91, Kemal 17 and crystal-db 104 still miss. The generic declaration remains symbolic in hover. For example, a field of type DB::Pool(DB::Connection) supplies a separately labeled example for Set(T). Some hover gains reflect these examples or qualified call results. A score hit does not imply all internal inference or hints are concrete.

The original 17 edit misses reproduced with identical edited text in fresh processes. All original answers returned on undo. For crystal-db 175, both paths selected the abstract contract in session_methods.cr before the change. Definition now includes database.cr as well. Reference searches and rename use declaration identity separately. On the candidate, LavinMQ 181 showed a partial Message during fresh startup and agreed with the edited buffer after indexing.

## Cost

Each cell gives the two isolated runs in order. Latencies are p50/p95 in milliseconds. RSS is peak process-tree memory in decimal MB. Short spikes may escape sampling.

| Project | Opening | Steady | Unsaved | RSS |
|---|---|---|---|---|
| LavinMQ | 1116/1197, 1186/1263 | 0.53/49.81, 0.63/48.15 | 5.25/15.14, 5.03/15.60 | 254.7, 255.6 |
| Kemal | 171/272, 207/310 | 0.32/3.48, 0.34/3.55 | 0.97/1.45, 1.08/1.69 | 183.8, 183.8 |
| crystal-db | 176/280, 175/276 | 0.27/2.92, 0.29/2.92 | 0.95/8.27, 0.85/7.52 | 171.1, 171.3 |
| crystal-db control | 185/291, 176/279 | 0.37/2.35, 0.31/1.72 | 1.22/9.58, 0.89/8.12 | 153.7, 153.7 |

Mean peak RSS fell from 208.1 to 203.4 MB, still 43.4 MB above target. A separate experiment disabling snapshot construction averaged 167.6 MB. That experiment also changes expansion sharing, so the difference cannot be attributed to snapshot bytes alone. The candidate keeps snapshots enabled. Switching allocators increased LavinMQ peak and was discarded.

Separate malloc_zone_statistics samples tracked live bytes and allocator capacity. At the 30th edit and undo of the final dirty probe, live MB changed from 158.1 to 149.3 on LavinMQ, 87.6 to 83.8 on Kemal and 81.3 to 75.1 on crystal-db. Candidate live MB stayed within 0.1 from cycles 10 to 30. Allocator capacity at cycle 30 was 250.5, 179.2 and 166.6 MB respectively. The gap includes unused allocator space. This experiment does not establish the absence of leaks in other workloads or apportion live bytes among individual caches.

## Safety and remaining work

* The independent lsp-conformance check reported the same totals on baseline and candidate. Both had 789 passes, 25 wrong, 18 missing, 90 unsupported and 8 unobserved. The timing check had 82/82 within budget and zero stale first answers. Both behavior runs missed block_return and left its history unobserved.
* Of 14 rename misses, seven were ambiguous and four had unresolved references. The other three included 28 valid Envelope annotations, six Kemal.config.error_handlers calls and twelve DB::Transaction annotations or inheritance sites beyond the expected sets. Applying the 41, 9 and 15 workspace edits respectively in temporary copies preserved definitions and reference locations after accounting for shifted columns. Undo restored all three sets. Removing these edits would leave real uses behind.
* The compiler driver db_example.cr requires spec/spec_helper and chooses the dummy URI. The server gets the repository including the dummy driver spec, without that selection. Nine expectations explicitly require DummyDriver types (19, 33, 35, 49, 94, 102, 157, 164, 188). All remain in the denominator. A driver-specific result cannot be inferred from the generic library alone.
* Hints and rename totals are unchanged. Remaining work includes resolving untyped public parameters, preserving partial information in block results, distinguishing concrete driver types from library contracts and reducing allocation during indexing. The current results do not meet the proposed release thresholds.
