# Unsaved edit sessions

On December 18, 2026, the [native replay](edit-session.mjs) measured two reasons an edit inside a macro block could stall completion. In the Crystal compiler, losing a single invocation during parser recovery used to invalidate 704 SDK files. In a search application, a controller edit still ran 3,903 macro jobs even after the first 356 project files could be reused.

## Paired checks

Each pair ran nine cycles at one location with both servers warm after the first definition. The builds alternated which answered first. All 45 replies per pair matched, including order, ranges and empty results. The table gives median milliseconds from sending an unsaved change through receiving completion.

| Edit | Change isolated | Dot | Partial name | Restored line |
| --- | --- | ---: | ---: | ---: |
| Crystal compiler | Reuse earlier expansions | 678.21 → 38.68 | 687.08 → 47.96 | 682.35 → 44.51 |
| Search controller | Resume reuse after an equivalent expansion | 541.74 → 25.64 | 551.41 → 27.11 | 536.89 → 29.72 |

The compiler comparison used `0551f89` (SHA-256 prefix `f2113bf30e9e`) and build A. The file containing probe 5 comes 683rd in the 704-file SDK expansion order. The search comparison used build B and its predecessor without the downstream reuse check (SHA-256 prefix `44014bcc7b25`). Both replayed the files with final hooks. Both also missed the expected name after the bare dot at that site. Faster responses alone do not establish a correct result.

## Session design

The sessions rotate between three sites in an open workspace. Each cycle requests a definition, truncates the line after the dot, types all but the last character of the method name, restores the original file and requests a hover. Each of the three edits includes a completion request. The runner checks each response against the first one for that same site and operation. Misses stay in the timings. The session excludes startup, saves, compiler builds and editor rendering.

* **A** used `0551f89` plus the macro changes in `7845c7e`. The executable SHA-256 begins `62d228ff56f3`.
* **B** used `7845c7e` plus the downstream replay change in `22ad408`, before the final helper cleanup and additional tests. Its SHA-256 begins `78b40093d1fb`. It includes unrelated intervening work such as shard indexing. Use the paired checks above to isolate the cache changes.
* **C** used the combined native build at `6ef8098`, SHA-256 prefix `a2ba3719eb1c`.
* **D** used `6c1b74c`, SHA-256 prefix `7877c9be20da`. It also renews a watched macro input when another file consumes it through a constant. The [regression test](../tests/macro_inputs.rs) verifies that the original ticket still works after an unrelated edit and expires when the read is removed.

The inputs were private copies of a search application, [Ameba](ameba.md) at `7df23dba2` and the [Crystal 1.22.3 export](README.md#prepare-one-shared-corpus). The host was Apple Silicon macOS with native release builds. Other builds and measurements ran on the machine, particularly during A and C. The sessions exercise actual source with scripted edits. They do not model think time or a full day of changes.

### Latency

Each latency cell gives nearest-rank p50 / p95 in milliseconds. Index and edit times are in seconds. Index time includes process startup.

| Session | Cycles | Files | Index | Edit | Definition | Dot | Partial | Restore | Hover |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Search A | 600 | 3140 | 7.87 | 467.38 | 1.91 / 15.04 | 12.71 / 886.73 | 11.48 / 891.42 | 12.53 / 946.12 | 1.51 / 6.87 |
| Ameba A | 600 | 2006 | 1.75 | 8.29 | 0.36 / 0.51 | 1.56 / 11.17 | 0.62 / 10.00 | 1.33 / 10.76 | 0.32 / 0.49 |
| Crystal A | 600 | 4034 | 4.61 | 37.75 | 1.33 / 4.49 | 10.24 / 55.90 | 8.40 / 57.93 | 9.25 / 57.41 | 0.93 / 2.70 |
| Search B | 120 | 3172 | 3.42 | 5.54 | 0.80 / 6.53 | 8.71 / 24.14 | 7.70 / 23.64 | 8.57 / 24.32 | 0.75 / 1.18 |
| Ameba B | 120 | 2007 | 1.52 | 1.59 | 0.35 / 0.50 | 1.45 / 6.24 | 0.55 / 5.11 | 1.24 / 5.75 | 0.30 / 0.41 |
| Crystal B | 120 | 4038 | 4.80 | 5.76 | 0.74 / 2.24 | 7.78 / 33.66 | 6.28 / 35.65 | 6.76 / 33.11 | 0.62 / 1.13 |
| Search B | 600 | 3172 | 3.55 | 31.14 | 1.59 / 12.21 | 11.12 / 36.58 | 9.87 / 36.80 | 10.86 / 36.51 | 1.09 / 2.27 |
| Ameba B | 600 | 2007 | 2.05 | 7.65 | 0.47 / 0.94 | 1.90 / 10.48 | 1.10 / 9.12 | 1.61 / 9.98 | 0.43 / 0.89 |
| Crystal B | 600 | 4038 | 4.56 | 46.76 | 1.58 / 7.53 | 12.79 / 74.48 | 11.09 / 70.88 | 12.73 / 73.02 | 1.37 / 7.45 |
| Search C | 120 | 3172 | 8.19 | 12.02 | 3.50 / 26.62 | 16.79 / 56.68 | 14.19 / 54.35 | 15.09 / 63.66 | 2.21 / 7.99 |
| Ameba C | 120 | 2007 | 3.04 | 3.32 | 0.93 / 2.67 | 3.38 / 15.07 | 1.58 / 14.20 | 3.10 / 16.24 | 0.81 / 3.41 |
| Crystal C | 120 | 4038 | 9.19 | 11.98 | 1.89 / 6.40 | 13.12 / 78.46 | 11.51 / 85.92 | 11.93 / 86.60 | 1.21 / 6.68 |
| Search D | 600 | 3172 | 3.22 | 24.38 | 0.83 / 7.36 | 8.74 / 27.46 | 7.71 / 26.41 | 8.56 / 27.32 | 0.76 / 1.46 |
| Ameba D | 600 | 2007 | 1.65 | 6.57 | 0.39 / 0.84 | 1.62 / 8.39 | 0.77 / 6.92 | 1.43 / 8.04 | 0.37 / 0.81 |
| Crystal D | 600 | 4038 | 4.59 | 24.68 | 0.64 / 1.50 | 7.32 / 30.82 | 5.90 / 32.18 | 6.31 / 30.01 | 0.52 / 0.82 |

The slowest definition in each D session occurred in the first 60 cycles. Those requests took 1,070 ms in Search, 607 ms in Ameba and 506 ms in Crystal. Over the remaining 540 cycles per project the maxima were 11.53, 3.38 and 2.61 ms respectively.

All repeated replies were stable within their sessions. Search and Crystal each missed `starts_with?` after one of the three bare dots. Ameba's second site, `name.starts_with?` in `Argument#ignored?`, missed all five checks. A nonempty definition or hover counts as answered here. Compiler-backed target accuracy is measured separately.

### Resident memory

The runner samples only the server process using `ps` after indexing, every 500 ms, and at each tenth of the session. Warm RSS is the median of the last five checkpoints. The two half-session medians help distinguish a warm-up allocation from continuing growth. The operating system can reclaim or compress pages. A drop in RSS does not measure freed Rust allocations.

| Session | Cycles | Samples | Initial MiB | Sampled peak MiB | First half median MiB | Warm MiB | Final MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Search A | 600 | 942 | 150.59 | 200.41 | 117.88 | 113.92 | 116.89 |
| Ameba A | 600 | 27 | 99.05 | 122.45 | 122.42 | 122.45 | 122.45 |
| Crystal A | 600 | 86 | 157.72 | 186.25 | 185.84 | 88.25 | 88.25 |
| Search B | 120 | 21 | 151.12 | 201.59 | 201.58 | 201.59 | 201.59 |
| Ameba B | 120 | 13 | 99.67 | 123.19 | 122.95 | 122.95 | 123.19 |
| Crystal B | 120 | 22 | 158.14 | 187.69 | 187.64 | 187.69 | 186.20 |
| Search B | 600 | 72 | 151.98 | 204.20 | 204.20 | 204.20 | 204.20 |
| Ameba B | 600 | 26 | 99.19 | 123.80 | 123.80 | 123.80 | 123.80 |
| Crystal B | 600 | 104 | 158.61 | 186.92 | 186.42 | 119.98 | 120.00 |
| Search C | 120 | 34 | 150.41 | 202.05 | 200.59 | 200.59 | 200.59 |
| Ameba C | 120 | 17 | 99.64 | 124.17 | 124.16 | 124.16 | 124.17 |
| Crystal C | 120 | 34 | 160.23 | 187.28 | 160.88 | 139.97 | 140.27 |
| Search D | 600 | 59 | 151.45 | 204.61 | 204.02 | 204.03 | 204.61 |
| Ameba D | 600 | 24 | 99.38 | 123.91 | 123.38 | 123.91 | 123.91 |
| Crystal D | 600 | 60 | 158.31 | 187.17 | 186.78 | 187.17 | 187.17 |

### Checkpoints

The two series show each 60-cycle window in order, through cycle 600. Shorter validation runs are summarized above.

| Session | End-of-window RSS, MiB | Dot completion p95, ms |
| --- | --- | --- |
| Search A | 113.4, 114.1, 117.9, 117.9, 117.9, 113.9, 113.9, 114.0, 113.7, 116.9 | 2264.4, 1239.2, 836.3, 766.0, 712.8, 740.4, 560.7, 689.9, 742.2, 567.4 |
| Ameba A | 122.4, 122.4, 122.4, 122.5, 122.5, 122.5, 122.5, 122.5, 122.5, 122.5 | 11.4, 11.2, 11.2, 11.3, 10.9, 10.5, 10.1, 11.2, 10.4, 10.6 |
| Crystal A | 184.6, 185.8, 186.0, 186.2, 177.0, 88.2, 88.2, 88.2, 88.2, 88.2 | 31.1, 40.1, 43.1, 58.2, 59.2, 59.6, 73.9, 51.2, 45.1, 49.4 |
| Search B | 202.8, 204.2, 204.2, 204.2, 204.2, 204.2, 204.2, 204.2, 204.2, 204.2 | 30.3, 42.6, 36.5, 41.9, 43.4, 28.5, 37.2, 33.0, 29.6, 26.9 |
| Ameba B | 123.5, 123.8, 123.8, 123.8, 123.8, 123.8, 123.8, 123.8, 123.8, 123.8 | 8.2, 10.5, 9.3, 9.8, 11.6, 9.9, 11.4, 9.2, 11.8, 10.4 |
| Crystal B | 186.9, 185.4, 186.0, 186.4, 186.5, 186.7, 120.0, 120.0, 120.0, 120.0 | 37.0, 36.1, 38.0, 56.4, 45.9, 71.3, 95.8, 92.2, 71.4, 62.3 |
| Search D | 201.5, 204.0, 204.0, 204.0, 204.0, 204.0, 204.0, 204.0, 204.0, 204.6 | 23.0, 22.2, 22.5, 25.6, 30.2, 28.2, 25.6, 22.1, 31.6, 29.6 |
| Ameba D | 122.5, 122.9, 123.4, 123.4, 123.5, 123.5, 123.5, 123.9, 123.9, 123.9 | 6.2, 6.7, 6.2, 6.2, 8.7, 8.6, 9.7, 9.6, 7.4, 7.2 |
| Crystal D | 186.6, 186.7, 186.8, 186.8, 186.8, 186.8, 186.8, 187.2, 187.2, 187.2 | 29.8, 31.6, 31.1, 29.6, 29.2, 29.6, 28.6, 33.8, 30.5, 32.7 |

## Saves and cache consistency

The [disk replay](README.md#long-edit-and-save-run) on D took 97.17 seconds for 2,000 cycles. All 24 initial definitions were exact. No stale range or target appeared after saving, reopening and reverting the edits. The 160 reference requests include each sampled search before and after shifting the source by one line. Median / p95 save-to-definition time was 3.89 / 46.51 ms, excluding compiler builds. Process RSS reached 167.64 MiB at cycle 500, peaked at 176.58 MiB across 203 samples and finished at 167.67 MiB.

A separate [randomized test](../crates/server/tests/edit_sequence.rs) compared each step with a fresh workspace. All 25,600 steps matched with `EDIT_SEED_BASE=6c1b74c0 EDIT_SEEDS=64 EDIT_STEPS=400 cargo test --locked --release -p microlite-server --test edit_sequence`.

## Desktop VS Code

The [editor replay](README.md#unsaved-typing-in-vs-code) ran on December 18 in VS Code 1.150.0 on Apple Silicon macOS. It used the extension at `11d5e7f` and a fresh WASM build (SHA-256 prefix `c759f372ec84`). Each project had its own profile and disposable working copy. The runner typed in the editor and called the registered providers, with no think time between actions. It confirmed the final contents of every open test buffer against disk.

Each row covers 120 cycles across the same three sites as the native replay. The first time runs from requesting activation through opening the test documents and getting the first definition. All other times are p50 / p95 in milliseconds, including misses. Typing and restoring include the edit and completion request. Tab switches and screen painting are excluded.

| Project | First, s | Definition | Dot | Partial name | Restore | Hover |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Search | 4.97 | 27.56 / 30.12 | 24.99 / 38.12 | 37.10 / 64.28 | 16.06 / 39.46 | 3.56 / 5.67 |
| Ameba | 3.06 | 24.83 / 29.25 | 16.13 / 26.82 | 13.82 / 22.13 | 9.72 / 18.33 | 2.05 / 6.10 |
| Crystal | 4.64 | 28.79 / 38.42 | 24.61 / 56.11 | 23.51 / 65.33 | 15.67 / 46.82 | 3.24 / 5.93 |

The same misses recurred on all 40 visits to each affected site. In Search and Crystal, one site each missed the expected `starts_with?` after typing just a dot. The partial name restored it. Ameba's `Argument#ignored?` missed all five checks at one site. The other six sites answered every check. A nonempty definition or hover qualifies here. The [compiler audit](audit-0.40.0.md) checks destination accuracy separately.

### Navigation during compiler checks

The [save replay](README.md#vs-code-during-actual-save-checks) exposed an intermittent empty F12 reply when a build retired the previous macro snapshot. The extension now retries navigation once when the source is unchanged. The [provider tests](../extension/test/providers.mjs) force the timing, move declarations mid-request and check cancellation and pending disk reads.

Both final runs added a require for a broken source file and removed it again. The runner waited for the compiler diagnostic in the separate file to appear and clear. All 692 definition requests during those waits reached the expected compiler file and line. The waits include debounce and polling. Some tests ran concurrently, so these samples include host contention.

| Run | Saves, ms | Diagnostic appears / clears, s | Exact jumps | Definition p50 / p95, ms | Max, ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 17.92 / 15.12 | 9.52 / 5.94 | 344 | 2.91 / 5.20 | 71.54 |
| 2 | 17.71 / 12.75 | 10.41 / 6.06 | 348 | 3.03 / 10.34 | 324.48 |

## Reproduce

Use trusted native executables and prepared workspaces. Locations are one-based UTF-16 coordinates at the first letter after a dot. The script opens unsaved buffers and leaves source files untouched. Its JSON lines use zero-based site indices for misses. If RSS sampling is unavailable, memory fields are null.

```sh
node bench/edit-session.mjs "$crystal" "$server" 600 \
  src/compiler/crystal/command.cr:380:16 src/path.cr:278:24 src/uri.cr:208:13
node bench/edit-session.mjs "$ameba" "$server" 600 \
  src/ameba/source.cr:197:21 src/ameba/ast/variabling/argument.cr:40:12 src/ameba/inline_comments.cr:84:19
MICROLITE_COMPARE="$after" node bench/edit-session.mjs "$crystal" "$before" 9 \
  src/compiler/crystal/command.cr:380:16
```
