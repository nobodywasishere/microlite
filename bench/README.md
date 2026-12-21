# Benchmark tools

These scripts measure Microlite's accuracy, latency and memory use on real Crystal code. They're for checking a change against an earlier build of Microlite. The release process uses them through the [release gate](phase-baseline.md).

Run every command from the repository root. Use **trusted checkouts and binaries only**: the Crystal compiler executes compile-time code while preparing the corpus. The scripts work on a temporary export and never modify the original checkout.

| Tool | Purpose |
| --- | --- |
| [snapshot.py](snapshot.py) | Pinned editor responses on four projects. Run it before every commit that changes behavior. See [snapshot/README.md](snapshot/README.md). |
| [prepare.sh](prepare.sh) | Export a pinned Crystal compiler checkout and trace its call targets |
| [definitions.mjs](definitions.mjs), [compare.mjs](compare.mjs) | Score Go to Definition against compiler-traced targets and compare two runs |
| [phase-gate.mjs](phase-gate.mjs), [phase-baseline.sh](phase-baseline.sh) | Paired timing and accuracy comparison of two builds for a release |
| [release-compare.mjs](release-compare.mjs) | Compare startup, query latency and peak RSS across cache states |
| [memory-compare.mjs](memory-compare.mjs) | Compare cold and warm server memory on Ameba |
| [stress.mjs](stress.mjs) | Long edit and save loop that checks for stale answers and tracks memory |
| [latency.mjs](latency.mjs), [paired.mjs](paired.mjs) | Request latency while an external `crystal build` runs |
| [diagnostics.mjs](diagnostics.mjs) | Replay Crystal's parser spec examples to count missed errors and false alarms |
| [editor.sh](editor.sh) | Drive a real VS Code instance through save checks or unsaved typing |
| [receivers.mjs](receivers.mjs), [references.mjs](references.mjs), [reflect.mjs](reflect.mjs), [unreached.mjs](unreached.mjs) | Narrower investigations: unanswered receivers, reference coverage, macro-generated methods and uncalled code |

The LSP client in [lsp.mjs](lsp.mjs) speaks plain stdio and works with any language server. Pass the server command and its arguments where the examples below use `target/release/microlite --stdio`.

## Compare server memory

Use the Ameba checkout pinned in [snapshot.py](snapshot.py), the same Crystal standard library and two release binaries. The script needs access to `ps`.

```sh
node bench/memory-compare.mjs ../ameba "$(crystal env CRYSTAL_PATH | tr ':' '\n' | tail -1)" /path/to/before target/release/microlite
```

Each build gets three fresh caches and three restarts with those caches. The script alternates build order, waits for indexing, then checks rename preparation, navigation and 20 in-memory edits. It requests rename first so all consumers can populate the initial graph snapshot.

The table reports median server RSS in MiB. Sampling starts after indexing and runs every 25 ms and at each checkpoint. The peak excludes startup and child processes. A median increase above 10% at any checkpoint exits with status 1. Repeat on an idle machine before attributing a regression to the change.

## References across shared programs

Run `node bench/program-references.mjs /path/to/before target/release/microlite` with two release builds. Eight roots each require the same 32 callers. Each caller uses one shared class. The script verifies the declaration and all 32 references, including identical ranges and order across runs. It reports median time for the first reference request after indexing over seven paired cold and warm launches. The fixture excludes the SDK to isolate repeated program expansion.

Set `MICROLITE_PROFILE=1` for a separate run to inspect alternate cache hits, misses and restored snapshots on stderr. Timing includes logging overhead in that mode.

## Live diagnostics

After [building the WASM module](../docs/development.md#build), replay the parser examples from a Crystal checkout.

```sh
git -C ../crystal show 1.22.3:spec/compiler/parser/parser_spec.cr | node bench/diagnostics.mjs
```

The script opens each simple string argument to `it_parses` and `assert_syntax_error` in a separate buffer and prints the disagreements. Any diagnostic counts as detection. Messages, ranges and project-wide type checks aren't scored. To test another build, pass its `microlite.wasm` path as the first argument.

## Prepare the compiler corpus

Install Crystal 1.22.3, a matching LLVM development installation and Node 22 or later. You also need a local Crystal repository with its locked shards installed. Set `LLVM_CONFIG` if `llvm-config` isn't on `PATH`.

```sh
cargo build --release
node --test bench/accuracy.test.mjs
stage=$(mktemp -d)
bash bench/prepare.sh ../crystal "$stage"
project=$(cd "$stage/crystal" && pwd -P)
export CRYSTAL_PATH="lib:$project/src"
```

- [The compiler visitor](targets.cr) records typed call targets offline, using the same traversal as `crystal tool implementations`.
- [The sampler](sample.mjs) keeps named calls with a single visible declaration. It excludes ambiguous dispatch, operators and synthetic targets.
- The default sample takes the 1,024 lowest SHA-256 hashes, so every machine gets the same sample. Platform and toolchain differences can change which methods the compiler instantiates, so check the probe hashes before comparing runs from different machines.
- [crystal-1.22.3.txt](crystal-1.22.3.txt) lists 24 hand-reviewed probes. Each line holds a source location with a one-based UTF-16 column, the method name and the expected declaration.

This measures navigation in code the compiler reaches. Uncalled code and general inference need separate checks.

## Definition accuracy

```sh
grep -E '^[^:]+\.(cr|ecr):' "$stage/probes.txt" > "$stage/native.txt"
node bench/definitions.mjs "$project" "$stage/native.txt" target/release/microlite --stdio > "$stage/after.jsonl"
node bench/compare.mjs "$stage/native.txt" "$stage/before.jsonl" "$stage/after.jsonl"
```

A reply counts as exact only when the expected file and line is the only destination. Extra targets count as incorrect, and null or empty replies count as unanswered. `includesExpected` separately counts replies that contain the target anywhere. The comparison lists retained, gained and lost matches, plus timings for calls that both runs got right. It rejects partial runs.

To change the sample size, run `node bench/sample.mjs "$project" "$stage/calls.jsonl" 4096` and save its output. Add `--generated` to sample calls to macro-generated methods instead, and use [reflect.mjs](reflect.mjs) to capture the compiler's expansions for comparison.

## Latency during a build

```sh
ROUNDS=3 node bench/latency.mjs "$project" bench/crystal-1.22.3.txt target/release/microlite --stdio \
  -- src/compiler/crystal.cr -D i_know_what_im_doing > "$stage/after.jsonl"
node bench/paired.mjs "$stage/before.jsonl" "$stage/after.jsonl"
```

The harness reports startup, the first request of each kind, warm passes and passes during an external `crystal build --no-codegen`. A hit means an exact definition, a nonempty hover or reference list, or a completion containing the method. A hit doesn't measure hover accuracy or reference completeness. The paired comparison only uses positions where both runs got a hit.

Set `REBUILD_FIRST=1 ROUNDS=1` to run the build phase first, so caches from warm passes don't affect it. Without a work-done progress signal from the server, set `WAIT_MS` and check the server's logs to confirm it's ready. Use an idle machine, repeat with the run order reversed and keep the raw output.

## Long edit and save run

```sh
node bench/stress.mjs "$project" target/release/microlite 2000 > "$stage/stress.jsonl"
```

Each cycle opens a file, edits and saves it, reopens it and reverts the change. Requests between those steps check that every answer is current. The run fails on any stale answer. It records server RSS every 100 cycles and prints timing distributions and the executable's SHA-256.

## Incremental against fresh answers

```sh
node bench/differential.mjs "$project" target/release/microlite 40 7   # steps, seed
```

One server receives seeded random edits built from the project's own source: copied and deleted lines, typed words, new instance variables, renamed methods, method bodies replaced by literals and copies of cross-file calls into new locals. It also links pairs of open files: a small module in one, a local in the other that depends on its result, and later edits that change that result. Most edits keep the file's structure, so the questions test stale state rather than error recovery. After each step a freshly started server opens the same buffers, and both answer the same inlay hint, symbol, diagnostic, hover, definition and completion requests. Any difference is a stale or history-dependent answer. The run prints the seed, step and recent edits for each one and exits nonzero. It never writes to disk. A fifth argument compares only every Nth step.

Run several seeds before and after a change to caching or invalidation. A build that skips the program-wide invalidation on edits fails within 30 steps on ameba. A build that keeps other files' types after an observable change fails on about half of the 40-step seeds.

## Where typing time goes

```sh
MICROLITE_PROFILE=1 node bench/typing.mjs "$project" target/release/microlite src/file.cr 8 2> profile.log
node bench/typing.mjs --summary profile.log
```

With `MICROLITE_PROFILE` set, the server logs one line per message with the time spent in each phase: `parse`, `index`, `macros` (live macro graph), `sdk` (standard library macro graph), `graph` (import graphs), `setup`, `evidence` and `answer` (inference and the response). The script types copies of real statement lines into a file one character at a time and sends what VS Code sends for each keystroke: the change, inlay hints for the visible lines, completion after a dot and diagnostics at each word boundary. The summary skips the first message of each kind, which includes startup.

Release build at 97911fb, milliseconds per keystroke, median / 95th percentile:

| Phase | ameba `ast/liveness_analyzer.cr`, 632 lines | invidious `yt_backend/extractors.cr`, 1,297 lines | Crystal compiler `semantic/main_visitor.cr`, 3,673 lines |
|---|---|---|---|
| Parse | 0.12 / 0.67 | 0.25 / 3.4 | 0.39 / 9.1 |
| Index the whole file | 0.70 / 0.76 | 1.06 / 1.24 | 5.3 / 5.6 |
| Live macro graph, during hints | 0 / 278 | 0 / 54 | 12.8 / 13.3 |
| Standard library macro graph | 0 / 0.1 | 0 / 0.1 | 8.4 / 456 |
| Inference for 60 lines of hints | 3.9 / 7.1 | 15.9 / 29.9 | 4.3 / 10.8 |
| Diagnostics | 2.4 / 6.8 | 4.3 / 4.6 | 14 / 14.6 |

Macro graph rebuilds cause the slow keystrokes. On ameba they take 14.2 of the 15.6 seconds spent on inlay hints, although the edits only touch method bodies. Inference sets the typical cost on invidious, because every edit discards the file's cached types. Parsing is incremental and re-indexing a whole file costs at most a few milliseconds. The compiler corpus uses its own `src` as the standard library, so editing it also rebuilds the standard library graph.

Most of the ameba rebuilds came from typing an instance variable assignment in `initialize`: every keystroke on the name declared a new field. Since fields only matter to macros that list a type's instance or class variables, such edits now keep the graph unless one does. That cut macro rebuild time on ameba from 14.2 to 7.7 seconds. The rest come from `include` lines, which can run hooks, and from unfinished calls whose parse errors briefly change the file's declarations.

## VS Code

```sh
sh bench/editor.sh "$project"                    # build checks on save
sh bench/editor.sh "$project" 30 \
  src/compiler/crystal/command.cr:380:16 src/path.cr:278:24   # unsaved typing
```

The script creates an isolated project and VS Code profile under `target/`. Set `MICROLITE_EXTENSION` to an extracted VSIX's `extension` directory to test a packaged build. Timings include the editor command and the WASM worker, but not UI painting.

## Native release comparison

Run from the repository root with the published 0.44.1 binary first. You can insert an intermediate build between the release and the candidate. This example checks the Ameba revision in `snapshot.py`.

```sh
WITH_REFERENCES=1 node bench/release-compare.mjs extension/stdlib ../ameba \
  src/ameba/source.cr 'include Reportable' Reportable definition \
  path/to/0.44.1 target/release/microlite > definition.jsonl
node bench/release-compare.mjs extension/stdlib ../ameba \
  src/ameba/source.cr 'include Reportable' Reportable references \
  path/to/0.44.1 target/release/microlite > references.jsonl
```

The script rotates build order over three rounds. Each process waits for indexing to finish before opening the file. The release runs once per round with an empty cache. Each newer build runs with empty caches, then keeps only the SDK cache for a cold project, then keeps both caches for a warm project. The OS filesystem cache stays in place.

For two cache-aware builds put `--paired` immediately after `bench/release-compare.mjs`. Both builds then run all three states. Run timing jobs serially. The script keeps the raw JSONL and exits unsuccessfully for inconsistent replies across launches of one build or empty navigation results. It compares the final build with the first, using medians per state against the matching state in paired mode or the stock release otherwise. An increase above 15% in time to first reply or 10% in sampled peak RSS fails the comparison. Intermediate builds are informational.

Each JSON line includes the time from launch to indexing (`indexed`) and to the first reply (`ready`), plus individual round trips in milliseconds. The first request includes opening the file. After hover and definition, `WITH_REFERENCES=1` adds a references search to a definition-first run. The edited lookup includes an unsaved comment appended to the file. The last request checks diagnostics. Review response counts and hashes alongside timings. A faster empty result can hide a regression.

`mem.peakMiB` samples the server process with `ps` every 25 ms and after the first and last replies. Short peaks can be missed. `bytes` counts the saved graph alone. Its contents depend on which operation ran first.

## MCP and paired agent runs

Run `python3 bench/mcp.py probes.jsonl --root /absolute/project --binary target/release/microlite` for each pinned checkout. Each invocation starts one process. The first measurement includes startup and the handshake in `startup_ms`. All queries report elapsed milliseconds, response bytes and success against independently checked expectations. Objects match the supplied fields and lists must match exactly. A wrong result or partial index fails the run.

```json
{"id":"price","tool":"inspect_symbol","arguments":{"symbol":"App::Item#price"},"expect":{"status":"ok","type":"Float64","references":2}}
```

To compare agent sessions, alternate baseline and MCP runs on the same task, revision and model. Use fresh conversations and identical instructions. Record model usage from the provider, inclusive source line ranges from read tools, and a boolean per semantic query checked against source or compiler evidence. Grade each final answer independently. Repeat across repositories and models with a separate repeat number for each pair.

Run `python3 bench/mcp.py sessions.jsonl` with one record per run. The following example shows the input format. The comparator rejects duplicate modes and incomplete pairs. It counts unique paths and includes repeated reads in the line total. A run without semantic requests has no success rate.

```json
{"repo":"example","revision":"abc","task":"trace","model":"example","repeat":1,"mode":"baseline","input_tokens":100,"cached_input_tokens":10,"reads":[{"path":"src/item.cr","start":1,"end":40}],"queries":[],"verified_correct":true}
{"repo":"example","revision":"abc","task":"trace","model":"example","repeat":1,"mode":"mcp","input_tokens":90,"cached_input_tokens":20,"reads":[],"queries":[true,false],"verified_correct":true}
```
