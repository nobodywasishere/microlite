# Benchmark tools

These scripts measure Microlite's accuracy, latency and memory use on real Crystal code. They're for checking a change against an earlier build of Microlite. The release process uses them through the [release gate](phase-baseline.md).

Run every command from the repository root. Use **trusted checkouts and binaries only**: the Crystal compiler executes compile-time code while preparing the corpus. The scripts work on a temporary export and never modify the original checkout.

| Tool | Purpose |
| --- | --- |
| [snapshot.py](snapshot.py) | Pinned editor responses on four projects. Run it before every commit that changes behavior. See [snapshot/README.md](snapshot/README.md). |
| [prepare.sh](prepare.sh) | Export a pinned Crystal compiler checkout and trace its call targets |
| [definitions.mjs](definitions.mjs), [compare.mjs](compare.mjs) | Score Go to Definition against compiler-traced targets and compare two runs |
| [phase-gate.mjs](phase-gate.mjs), [phase-baseline.sh](phase-baseline.sh) | Paired timing and accuracy comparison of two builds for a release |
| [stress.mjs](stress.mjs) | Long edit and save loop that checks for stale answers and tracks memory |
| [latency.mjs](latency.mjs), [paired.mjs](paired.mjs) | Request latency while an external `crystal build` runs |
| [diagnostics.mjs](diagnostics.mjs) | Replay Crystal's parser spec examples to count missed errors and false alarms |
| [editor.sh](editor.sh) | Drive a real VS Code instance through save checks or unsaved typing |
| [receivers.mjs](receivers.mjs), [references.mjs](references.mjs), [reflect.mjs](reflect.mjs), [unreached.mjs](unreached.mjs) | Narrower investigations: unanswered receivers, reference coverage, macro-generated methods and uncalled code |

The LSP client in [lsp.mjs](lsp.mjs) speaks plain stdio and works with any language server. Pass the server command and its arguments where the examples below use `target/release/microlite --stdio`.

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

One server receives seeded random edits built from the project's own source: copied and deleted lines, typed words, renamed methods, early returns that change a method's result and copies of cross-file calls into new locals. After each step a freshly started server opens the same buffers, and both answer the same inlay hint, symbol, diagnostic, hover, definition and completion requests. Any difference is a stale or history-dependent answer. The run prints the seed, step and recent edits for each one and exits nonzero. It never writes to disk. A fifth argument compares only every Nth step.

Run several seeds before and after a change to caching or invalidation. A build that skips the program-wide invalidation on edits fails within 30 steps on ameba.

## VS Code

```sh
sh bench/editor.sh "$project"                    # build checks on save
sh bench/editor.sh "$project" 30 \
  src/compiler/crystal/command.cr:380:16 src/path.cr:278:24   # unsaved typing
```

The script creates an isolated project and VS Code profile under `target/`. Set `MICROLITE_EXTENSION` to an extracted VSIX's `extension` directory to test a packaged build. Timings include the editor command and the WASM worker, but not UI painting.
