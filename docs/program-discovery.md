# Measuring program discovery

Run `cargo run --release --locked --example programs -- ../ameba` for a JSON report. The example indexes tracked Crystal sources and shard manifests from the checkout with the native target. It uses the server's resolver. There is no implicit SDK or dependency install in this experiment. The file keys are relative paths. A directory key ending in `spec/` identifies a virtual suite. The membership list is ordered by preference. The first real file loaded by a suite can differ from its virtual root.

## Workspace measurements

The following runs used Apple Silicon macOS, Crystal 1.22.3 and the default native target. Crystal includes its tracked libraries. None of the runs loaded untracked installed shards. Missing imports include standard library paths, so these are measurements of workspace topology only.

| Checkout | Revision | Eligible files | Raw | Programs | Cycles | Missing imports | Shared production sources | Most memberships |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Ameba | `7df23dba` | 362 | 177 | 7 | 0 | 16 | 176 / 182 | 5 |
| crystal-db | `358bd4a5` | 44 | 18 | 4 | 0 | 14 | 0 / 24 | 2 |
| Kemal | `bf249fe5` | 52 | 4 | 5 | 1 | 16 | 0 / 29 | 2 |
| LavinMQ | `4c21fb2d` | 467 | 184 | 9 | 6 | 256 | 45 / 257 | 6 |
| Crystal | `e7b5bc1c` | 2,410 | 777 | 720 | 16 | 1,196 | 144 / 1,610 | 16 |
| Lucky | `ef466470` | 253 | 109 | 14 | 1 | 74 | 123 / 125 | 4 |

Raw counts real files without incoming edges, ignoring the virtual suites. Programs include suite consolidation, source components and conventional anchors. Cycles count nontrivial components and self-requires within each discovery partition. Shared production sources count production paths under `src/` reached by at least two production roots. The last column includes all purposes for these paths. LavinMQ and crystal-db were in directories named after their commit hashes. The initial Crystal checkout had two modified tuple files. Replaying a clean archive yielded byte-identical graph output.

* Ameba's 172 specs collapse to one suite of 357 files. That leaves six raw candidates. Keeping `src/ameba.cr` as an anchor adds a seventh. The CLI reaches 178 files and the schema builder reaches 179. A shared core file also belongs to the benchmark and suite. The helper `src/ameba/spec/support.cr` moved from standalone analysis to the suite. The macro tool `src/contrib/read_type_doc.cr` stayed isolated. The non-relative import in `bin/ameba.cr` did not resolve in this run.
* In crystal-db, tests and manual scripts consumed `src/db.cr`. Its production program still reached 22 files, separate from the 40-file suite. Manual files under `spec/` outside the suite fall back to standalone analysis.
* Both declared Ameba binaries and all three LavinMQ binaries surfaced without parsing target YAML. An imported target with an unconventional filename can still need an explicit entrypoint. The sample did not justify another YAML dependency.
* The Crystal source checkout has many platform and optional components. Opening it as a compiler project with explicit flags and an SDK is a different workload from scanning the sources as an ordinary folder.

## Comparing answers

For each of three shared files, the sampler requested hover and definition at the start of the final whitespace-delimited token on each nonblank, non-comment line among the first 55 lines. Each binary ran independently as a configured entrypoint in a fresh server. These small samples include empty replies and do not estimate overall correctness.

* Ameba's CLI and schema builder agreed on 186 of 186 replies for `source.cr`, `reportable.cr` and `config.cr` under `src/ameba/`. There were 86 nonempty replies.
* LavinMQ's server and CLI differed on 15 of 232 replies for `auth/base_user.cr`, `auth/user.cr` and `mqtt/topic_filter.cr` under `src/lavinmq/`. Seven differences concerned definition locations, including additional module reopenings. Eight involved documentation or available type information. For example, a local appeared as `~LavinMQ::ParameterStore(_)` in the server and `_` in the CLI. The missing SDK limits conclusions about types such as `Regex`.

The data favors keeping a preferred program for display. Navigation can return distinct locations directly. A common completion set, labeled hover disagreements, hint consensus and context-specific diagnostics need separate UI and performance evaluation. The current implementation does not combine types across programs.

## Native timing

These are local observations on the same Mac, using release stdio builds of `c248bf0` and the updated server. They are independent of the published benchmark probes. I could not locate a Marmennill v1 checkout. The pinned response corpus uses its own Linux target and a separate SDK fixture.

Each process got a workspace root and an immediate open and definition request. The synthetic project had a script requiring two siblings, `leaf.cr` containing `User.new` and `user.cr` defining the class. The real project was the Ameba checkout above, querying `Reportable` in `src/ameba/source.cr`. The harness checked the expected destination URI. It sent prepareRename to wait for indexing, repeated the definition four times, appended a trailing comment and undid it, querying after each change. No compiler checks or generators ran.

Each row uses one empty Microlite cache followed by fresh processes sharing that cache. OS file caches were uncontrolled. The machine was also running validation builds. Times are milliseconds from process launch for opening, then round-trip milliseconds for queries. The SDK runs used the installed Crystal 1.22.3 source tree and five warm launches. The runs without an SDK used eleven warm launches. Warm p95 is the largest observation at these sample sizes. The last four columns give warm medians and peak child RSS for the run.

| Case | Build | Cold opening | Warm p50 / p95 | Correct under 200 ms | Settled | Edit | Undo | Peak MiB |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Synthetic, SDK | Base | 155 miss | 102 / 117 | 0/6 | 0.093 | 0.138 | 0.105 | 163 |
| Synthetic, SDK | Updated | 52 | 13 / 20 | 6/6 | 0.109 | 0.141 | 0.102 | 166 |
| Synthetic, no SDK | Base | 42 miss | 3.5 / 3.9 | 0/12 | 0.025 | 0.066 | 0.053 | 5 |
| Synthetic, no SDK | Updated | 196 | 3.3 / 4.1 | 12/12 | 0.030 | 0.068 | 0.058 | 5 |
| Ameba, SDK | Base | 156 miss | 124 / 127 | 5/6 | 0.156 | 0.653 | 0.567 | 189 |
| Ameba, SDK | Updated | 160 miss | 127 / 152 | 5/6 | 0.365 | 1.031 | 0.868 | 309 |
| Ameba, no SDK | Base | 235 | 23 / 26 | 11/12 | 0.059 | 0.495 | 0.432 | 32 |
| Ameba, no SDK | Updated | 134 | 27 / 178 | 12/12 | 0.111 | 0.529 | 0.491 | 36 |

The synthetic baseline also missed after indexing. Both SDK runs on Ameba found the destination once settled. A cold SDK opening can return before the necessary import arrives. The 200 ms goal is still open for that case.

On Ameba, display uses one context, settled definition checks three production roots, and checking the declaration for rename can visit five consumers including the suite and benchmark. The time from launch through the first prepareRename reply with the SDK rose from 1.88 to 4.06 seconds cold and from 127 to 235 ms at the warm median. This includes indexing and is not a measure of rename alone. The on-disk expansion snapshot grew from about 5 to 23 MiB. Expanding several programs has a real memory and startup cost, even when the eventual locations agree.

The server keeps at most 32 forward closures, 64 recent reverse lookups per workspace and up to 32 additional expanded programs within an estimated 32 MiB. Switching to a file in another program keeps the previous one there, so switching back doesn't expand it again. A cache miss recomputes the answer. These bounds do not truncate the search. A body edit can retain the import topology and independently revalidate each live expansion. A changed require can invalidate the reverse graph, and a change in file availability also invalidates negative lookups and globs. No separate persistent graph format is required.

## Native comparison with 0.44.1

The [release comparison](../bench/README.md#native-release-comparison) used the published macOS arm64 binary for v0.44.1 (`d09f1a5`), the build before sharing (`eebb352`) and a build with shared indexes and unresolved annotation checks. The last build preceded a correction for files outside explicitly configured entrypoints. These runs used automatic discovery throughout. Each cell gives the median of three fresh processes. All 105 launches completed indexing with the bundled SDK sources. The OS file cache stayed in place.

**Launch through first definition, milliseconds.** The client waited for indexing before opening the file. Empty starts with no Microlite cache. Cold project reuses only the SDK index. Warm reuses the SDK, project and startup graph. The release had no persistent cache.

| Project and symbol | 0.44.1 | Empty | Cold project | Warm | Warm time saved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ameba `7df23dba2` Reportable | 1,990 | 2,790 | 1,663 | 144 | 93% |
| Lucky `ef466470` Action | 1,605 | 1,893 | 854 | 116 | 93% |
| LavinMQ `4c21fb2` BaseUser | 2,287 | 2,520 | 1,452 | 147 | 94% |
| Crystal `e7b5bc1c3` ASTNode | 4,592 | 4,530 | 3,473 | 311 | 93% |

**Sampled peak server RSS, MiB.** Each session also ran hover, a repeat definition, an unsaved edit, another definition and diagnostics. Ameba additionally ran references before the edit. Sampling with `ps` every 25 ms can miss short peaks.

| Project | 0.44.1 | Empty | Cold project | Warm before sharing | Warm |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ameba | 134 | 185 | 164 | 208 | 165 |
| Lucky | 125 | 172 | 148 | 141 | 118 |
| LavinMQ | 136 | 200 | 175 | 163 | 146 |
| Crystal | 237 | 325 | 320 | 291 | 289 |

**Individual requests, milliseconds.** Each pair compares 0.44.1 with a warm process. First includes opening the file after indexing. Edited includes appending a comment and requesting definition.

| Project | First | Hover | Repeat definition | Edited | Diagnostics |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ameba | 574 → 25 | 0.29 → 0.27 | 0.22 → 1.86 | 0.71 → 2.59 | 4.32 → 4.15 |
| Lucky | 334 → 20 | 0.28 → 0.32 | 0.24 → 1.12 | 0.35 → 1.30 | 0.40 → 0.44 |
| LavinMQ | 269 → 24 | 0.24 → 0.36 | 0.16 → 0.40 | 0.36 → 0.57 | 3.03 → 0.69 |
| Crystal | 304 → 55 | 0.36 → 0.45 | 0.16 → 0.32 | 20.20 → 21.64 | 14.46 → 20.37 |

Results matched by response hash across the two development builds. Against 0.44.1 only the Crystal definition and hover responses changed. The release returned three ASTNode locations and both development builds returned 18. These timings include that difference in work.

### Request order before incremental graph saves

On Ameba, a warm definition-first launch took 144 ms, but references later took 1,198 ms versus 3.82 ms in 0.44.1. The startup snapshot covered the production roots. References needed additional consumers. All three builds returned the same three locations.

Running references first instead populated a larger graph. The warm references request took 35 ms, or 159 ms including startup, versus 1,949 ms including startup on the release. With empty caches it took 3,900 ms including startup. Sharing identical expanded file indexes reduced that graph from 22.93 to 8.43 MiB. Peak RSS fell from 271 to 190 MiB with empty caches and from 216 to 147 MiB warm. The release used 134 MiB.

Shared indexes keep separate file order and macro effects for each program. An edit detaches a shared index before mutation. Sharing reduces storage and restoration work, but cold expansion still runs for each distinct program.

### Saving additional consumers after navigation

With incremental saves, a definition lookup can populate the production graphs and a later references search can add the spec and benchmark consumers. Both native and VS Code hosts can save the extended snapshot. The startup cache accepts up to four alternate expansions, independently of eviction from the live program cache. Editing a source file stops the server extending that startup snapshot. A full search remains available on a miss.

A fresh three-round comparison used the same Ameba probe with `WITH_REFERENCES=1`. The client opened the file, requested definition, hover, definition and references, then edited the buffer and requested definition and diagnostics. Response hashes matched across all 21 launches. Times are medians in milliseconds.

| Build and cache | Launch to first definition | References | Next edit and definition | Peak RSS (MiB) | Graph (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| 0.44.1 | 2,048 | 3.73 | 0.65 | 134 | — |
| Before (`63a7eaf`), cold project | 1,741 | 1,208 | 2.69 | 164 | 6.57 |
| After (`90f1c9c`), cold project | 1,673 | 1,256 | 9.81 | 168 | 8.43 |
| Before, warm | 130 | 1,206 | 2.58 | 167 | 6.57 |
| After, warm | 132 | 13.22 | 2.48 | 148 | 8.43 |

Warm references took 99% less time. Cold references still have to expand the additional programs. The native server writes the extended graph after sending the references response, so a request sent immediately afterward can include that work. With empty caches the next edit and definition went from 2.91 to 9.26 ms. A fully restored graph requires no rewrite.

Lucky served as a control without a references request. Its warm time to first definition went from 117 to 118 ms. Peak RSS remained at 119 MiB and the graph stayed at 4.99 MiB. All 21 launches returned matching responses.
