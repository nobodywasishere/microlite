# Microlite 0.10.0 preview measurements

Measured locally on 2026-12-16 on arm64 macOS 27.0.1, Rust 1.93.1, Node 26.14.0 and Crystal 1.22.3. Microlite revision `340b6e5` used the default release profile. See the [reproduction instructions](README.md). No numbers below establish a general speed or accuracy multiplier.

## Go to Definition

[Crystal 1.22.3](https://github.com/crystal-lang/crystal/tree/3462c0774d5353a76c5f95cf51cea597ba7b8f29) supplied 1,646 source files and 662 spec files, plus locked dependencies. The offline compiler trace contained 25,441 eligible calls. Only named calls with a single visible target were eligible. This excludes many difficult dispatches.

The first 1,024 sampled positions span 248 caller files. Exact answers contain just the expected declaration file and line. Extra targets count as incorrect. The last column includes exact answers and lists that contain the right target among others.

| Native server | Exact | Incorrect | Empty | Contains target |
| --- | ---: | ---: | ---: | ---: |
| Microlite 0.9.0 (`7c1acc8`) | 656 | 95 | 273 | 743 |
| Microlite 0.10.0 | 766 | 51 | 207 | 810 |
| Crystalline 0.20.0 | 730 | 260 | 34 | 969 |
| Lattice 0.8.3 | 360 | 658 | 6 | 360 |

Microlite kept all 656 previously correct answers and added 110. At 74.8% vs 71.3%, its exact hit rate was 1.05× Crystalline's. Even a perfect score could only reach 1.40× on this measure. Crystalline returned the expected target somewhere more often. Microlite missed 142 calls that Crystalline got exactly right. Remaining errors include abstract dispatch, specialized overrides and methods on untyped receivers.

The 24 manually reviewed probes scored 24/24 for Microlite and 16/24 for Crystalline. They were used during development. The larger sample above gives a more representative picture.

### Additional sample

The next 4,096 positions by hash span 377 caller files and have no overlap with the first sample. Microlite answered 3,197 exactly before the root-qualified call fix and 3,200 (78.1%) after it. The final version returned 169 incorrect answers and 727 empty answers. Crystalline exited with SIGILL after 3,601 responses in the single-process comparison. The partial run was discarded.

We retried the affected quarter in fresh processes. Crystalline exited with the same signal after the same last successful site, 529 responses into this batch. The whole 4,096-site comparison is excluded. No sites were removed to produce a competing score.

```sh
node bench/sample.mjs "$project" "$stage/calls.jsonl" 5120 > "$stage/expanded.txt"
grep -Fvx -f "$stage/probes.txt" "$stage/expanded.txt" > "$stage/additional.txt"
```

| Probe file | SHA-256 |
| --- | --- |
| Initial | `023a599b38d46cc08ff2f83868f5c19ad66b02d4dd7367f0648af227f214f660` |
| Additional | `28e291fe893198c0bdd290b07a4927d46e8e5d82626150bae32c130ed079c621` |

### Uncalled code

Removing `Crystal::Command.run` dropped 120 sampled calls from the compiler trace. Microlite kept all 88 of its previously exact answers, with 7 incorrect and 25 empty. Crystalline retained 60 of 77. This compares against the old dispatch targets. It does not prove an unreachable method has a unique type. The editor test separately verified `: Int32 | String` hints on an uncalled method and its local variable.

## First pass during a build

The native stdio harness used `REBUILD_FIRST=1 ROUNDS=1` after indexing, with a concurrent `crystal build --no-codegen`. Each row compares only the positions where both servers returned a hit. Values are p50 / p95 in milliseconds. Crystalline lacks references. Lattice 0.8.3 used a 12-second readiness wait.

| Request | Compared with | Paired hits | Microlite | Other server |
| --- | --- | ---: | ---: | ---: |
| Definition | Crystalline | 16/24 | 1.17 / 17.60 | 23.33 / 1257.74 |
| Hover | Crystalline | 24/24 | 1.01 / 3.57 | 17.95 / 60.15 |
| Completion | Crystalline | 18/19 | 1.55 / 10.59 | 16.77 / 156.46 |
| Definition | Lattice | 9/24 | 1.22 / 17.60 | 4.61 / 719.85 |
| Hover | Lattice | 24/24 | 1.01 / 3.57 | 13.52 / 144.81 |
| Completion | Lattice | 14/19 | 1.93 / 10.59 | 188.06 / 301.40 |
| References | Lattice | 16/24 | 53.28 / 247.66 | 1.76 / 11.85 |

Microlite answered all 91 queries before the concurrent build finished. One Lattice hover outlasted a build and remained in the sample. A successful hover or reference query here only means a nonempty answer. The comparison does not check those answers for completeness. The samples are small, and some p95 values represent the single slowest observation.

First-pass references remain expensive. Across all 24 positions Microlite took 100.95 / 414.87 ms. The subsequent warm pass on the 16 shared hits took 0.07 / 0.18 ms for Microlite and 1.78 / 4.84 ms for Lattice. Microlite caches repeated queries until a workspace change. A new search may reparse many closed files and resolve every matching use.

## Repeated edits and saves

The final native binary ran 2,000 edit cycles against a disposable copy, including 4,000 disk writes and 10,160 requests. All 24 initial definitions were exact. No stale definition or reference ranges were detected. The first save in each cycle took 5.00 / 8.87 ms from save notification to definition, and the revert took 4.57 / 6.54 ms. Completion on the incomplete line took 1.91 / 3.02 ms. These are native server timings with the editor and compiler excluded.

Server RSS across 147 samples after indexing started at 112.44 MiB, peaked at 115.91 MiB and ended at 115.72 MiB. The run covered about 66 seconds. Longer sessions, other repositories and extension memory need separate measurements.

The extracted VSIX ran in a separate VS Code profile against a disposable compiler project. The two save promises resolved in 25.7 ms and 21.9 ms. The real error appeared after 11.26 s and cleared after 6.99 s. All 414 Go to Definition calls issued while waiting returned the correct file and line, with a 1.78 ms median, 6.65 ms p95 and 37.45 ms maximum. These waits include the debounce. This measures one repeated editor command and leaves UI frame time unmeasured.

### 0.34.0 to 0.35.0 over 2,000 cycles

On December 17, 2026, each native release ran `bench/stress.mjs` once, in sequence, against a fresh copy of the same 4,034-file compiler project. Each completed 2,000 cycles, 4,000 disk writes and 10,160 timed requests. Both found all 24 initial definitions and passed the checks for stale definitions and references.

| Latency in ms, p50 / p95 | Requests per build | 0.34.0 | 0.35.0 |
| --- | ---: | ---: | ---: |
| Open to definition | 2,000 | 3.21 / 9.03 | 3.23 / 9.56 |
| References | 160 | 28.65 / 55.00 | 28.48 / 54.43 |
| Incomplete line completion | 2,000 | 2.14 / 29.55 | 2.16 / 29.92 |
| Save to definition | 2,000 | 4.57 / 30.60 | 4.54 / 31.06 |
| Reopen to hover | 2,000 | 2.69 / 12.90 | 2.70 / 13.08 |
| Revert to definition | 2,000 | 3.88 / 14.64 | 3.93 / 15.41 |

| Session measurement | 0.34.0 | 0.35.0 |
| --- | ---: | ---: |
| Elapsed seconds including startup | 122.70 | 123.78 |
| Server RSS samples | 258 | 260 |
| RSS after indexing (MiB) | 155.02 | 155.75 |
| RSS at cycle 100 (MiB) | 206.25 | 207.52 |
| RSS at cycle 500 (MiB) | 207.06 | 211.27 |
| RSS at cycle 1,000 (MiB) | 208.00 | 212.28 |
| RSS at cycle 1,500 (MiB) | 208.11 | 212.34 |
| RSS at cycle 2,000 (MiB) | 208.17 | 212.59 |
| Peak sampled RSS (MiB) | 208.30 | 212.77 |

The 0.35.0 run took 0.9% longer and peaked 4.47 MiB higher. In the last 1,000 cycles the sampled RSS rose by 0.17 MiB on 0.34.0 and 0.31 MiB on 0.35.0.

The timings include native stdio and queued notifications. The compiler and editor were outside the replay. This run checks repeated edits and memory over time. The [three-round comparison](phase-baseline.md) measures latency across repeated runs. The [unique-name replay](#typing-new-names) checks retained entries as names change.

## Typing new names

Run `cargo run --locked --release --features trace-types --example churn -- 10000`.
Each cycle renames a struct and a parameter, then types a new `Array(ItemN)`
restriction one character at a time. The test checks the parameter hover on
every completed restriction and drains the spelling log. The counts cover
all live tables in the process. RSS comes from `ps` where available.

On macOS, one open document received 148,894 full-text changes. The original
shared table at `013ae25` retained about two spellings and two type nodes per
cycle. In this run RSS grew by 4.5 MiB after warmup. With a separate table
for each document revision, the same interval added 32 KiB.

| Cycles | Shared paths | Shared nodes | RSS (KiB) | Revision paths | Revision nodes | RSS (KiB) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 214 | 213 | 5,152 | 3 | 2 | 5,248 |
| 2,000 | 4,014 | 4,013 | 6,256 | 3 | 2 | 5,264 |
| 5,000 | 10,014 | 10,013 | 7,520 | 3 | 2 | 5,280 |
| 10,000 | 20,014 | 20,013 | 9,760 | 3 | 2 | 5,280 |

This isolates retention from changing type spellings. Use the project edit
and save benchmark above to measure the full workspace.

## Limits

Interactive inference still approximates macros, generic restrictions and dynamic dispatch. Guarded rename refuses uncertain cases but cannot prove safety in generated code. The native Windows workflow needs a real Windows run. No comparable gopls process was measured.
