# Comparing Crystal language servers

Start with the [0.40.0 comparison with Crystalline and Lattice](0.40.0.md), the [430-call audit](audit-0.40.0.md) and [follow-up](audit-followup.md), [edit sessions and memory](edit-sessions.md) and [reference and rename coverage](references.md#generated-methods-and-unrestricted-parameters).

See the [structural inference and latency comparison](structural.md), [caller-independent inference replay](inference.md), [0.22.0 checks](0.22.0.md), [0.21.1 goals and comparison](0.21.1.md), [0.21.0 editor and navigation results](0.21.0.md), [0.14.0 version guard and navigation results](0.14.0.md), [0.13.0 live macro results](0.13.0.md), [0.12.0 semantic baseline](0.12.0.md) and [reference coverage guide](references.md). Run these commands from Microlite's root. Use **trusted checkouts and binaries only**. The compiler executes compile-time code and some servers compile during initialization. The benchmark works on a temporary export. It leaves the original checkout alone.

## Live diagnostics

After [building the WASM module](../docs/development.md#build), run the parser sample from the repository root.

```sh
git -C ../crystal show 1.22.3:spec/compiler/parser/parser_spec.cr | node bench/diagnostics.mjs
```

The script opens each distinct, non-interpolated, JSON-compatible double-quoted first argument to `it_parses` and `assert_syntax_error` in an independent buffer. It prints disagreements by source line and counts any diagnostic as detection. To compare another build, pass its `microlite.wasm` path as the script's first argument.

| WASM version | Invalid examples detected | Valid examples flagged |
| --- | ---: | ---: |
| 0.28.0 | 256 / 388 | 71 / 1,266 |
| 0.28.1 | 349 / 388 | 12 / 1,266 |

This sample measures parser acceptance only. It excludes computed fixtures and does not score messages, ranges, edits or project-wide type checking. Remaining misses include unterminated heredocs and invalid indexed assignments. Valid examples that still trigger errors include `a = 1; a /b` and some nested block calls. For a separate check on full source files, run `node tests/projects.mjs ../crystal ../ameba`.

## Prepare one shared corpus

Use Crystal 1.22.3, a matching LLVM development installation, Node 22+ and a local Crystal repository with the 1.22.3 commit and its locked shards installed. Set `LLVM_CONFIG` to the path to `llvm-config` if needed.

```sh
cargo build --release
node --test bench/accuracy.test.mjs
stage=$(mktemp -d)
bash bench/prepare.sh ../crystal "$stage"
project=$(cd "$stage/crystal" && pwd -P)
export CRYSTAL_PATH="lib:$project/src"
```

The export contains 1,646 Crystal files under `src/` and 662 under `spec/`, plus dependencies. Both Microlite and Crystalline receive the same compiler entrypoint and build flag. The script requires a matching `shard.lock` and runs `shards check` before building the offline trace tool.

* [24 reviewed probes](crystal-1.22.3.txt) cover class and instance methods, inherited and included methods, overloads, nested receivers and calls inside blocks. Each line contains a source location with a one-based UTF-16 column, the method name, and its expected declaration file and line. The runner verifies both source anchors before starting the server.
* [The compiler visitor](targets.cr) records typed call targets using the same traversal as `crystal tool implementations`. This happens offline, before any LSP runs. [The sampler](sample.mjs) keeps named calls with a single visible declaration in `src/`, combining repeated specializations. It excludes ambiguous dispatch, operators, synthetic targets, and calls or declarations that cannot be matched to a physical token. This measures navigation in reachable code. Uncalled code and general inference need separate checks.
* The default sample takes the 1,024 lowest SHA-256 hashes of eligible rows, then sorts by source to group document opens. It contained 248 caller files on Apple Silicon with Crystal 1.22.3. Platform and toolchain differences can change which methods the compiler instantiates. Share the same generated probe file across servers. Check the hash before comparing runs across machines.

## Accuracy

```sh
# Optional when an LSP resolves into a second installation of this same SDK.
# export SDK_COPY=/opt/homebrew/share/crystal/src
# Native stdio treats HTML as macro data. Use one common input for all servers.
grep -E '^[^:]+\.(cr|ecr):' "$stage/probes.txt" > "$stage/native.txt"
for probes in bench/crystal-1.22.3.txt "$stage/native.txt"; do
  name=$(basename "$probes")
  node bench/definitions.mjs "$project" "$probes" target/release/microlite --stdio > "$stage/microlite-$name.jsonl"
  node bench/definitions.mjs "$project" "$probes" crystalline > "$stage/crystalline-$name.jsonl"
done
```

The score is the number of exact declaration file and line matches divided by **all** probes. Returning extra targets counts as incorrect. Null or empty replies count as unanswered. `includesExpected` separately counts every reply that contains the expected target. With `SDK_COPY` set, two SDK paths count as identical only if their relative paths and file contents agree. The client aborts on timeout, failed RPCs and invalid messages. Discard partial output if a command fails.

Compare complete runs with the same anchors in the same order. The comparison reports retained, gained and lost matches. When both runs include timings, it also compares elapsed request time for the calls both got exactly right. It rejects partial runs and mismatched expected targets.

```sh
node bench/compare.mjs "$stage/native.txt" "$stage/crystalline-native.txt.jsonl" "$stage/microlite-native.txt.jsonl"
```

Each JSONL record preserves the query, expected and returned targets, verdict and elapsed milliseconds. Summaries on stderr separate same-file and cross-file calls. Compiler traces additionally distinguish implicit and explicit receivers. To change the sample size, run `node bench/sample.mjs "$project" "$stage/calls.jsonl" 4096` and save its stdout.

### Diagnose unanswered receiver calls

Replay the saved cross-file misses from one or more disjoint compiler samples in a fresh, untimed server. Pass each probe file followed by its complete definition results. Use the same export and server settings as the original run. Keep the saved inputs fixed to check a newer executable.

```sh
node bench/receivers.mjs "$project" "$stage/native.txt" "$stage/microlite-native.txt.jsonl" \
  -- target/release/microlite --stdio > "$stage/receivers.jsonl"
MICROLITE=target/release/microlite node --test bench/receivers.test.mjs
```

Each row records the call line and current verdict. When a name immediately precedes the dot, the row also includes its UTF-16 position, first hover line and definition locations. The summary on stderr groups still-unanswered calls by receiver shape, available evidence and frequent targets. Binding labels use the source line at an exact same-file definition. These are diagnostic clues. A method signature can omit the result type and a missing hover alone cannot establish why inference failed. Shorthand, closing delimiters and other receivers without an adjacent name stay in the counts without a hover request.

## Generated methods

Prepare the export above with the current [visitor](targets.cr). It records three extra fields for the physical location of a virtual method's expansion. The default sampler still scores ordinary declarations. With `--generated` it verifies the caller token and a nonblank invocation anchor in `src/`, merges repeated instantiations and drops ambiguous calls, including mixed physical and generated targets.

Run only on a trusted export. The [capture script](reflect.mjs) executes project macros with the save check's reflection hook. The output contains absolute file URIs and generated source. Keep it local and replay it only on the same unchanged export. Use ordinary stdio for both runs so the second receives exactly the captured declarations.

```sh
node bench/sample.mjs "$project" "$stage/calls.jsonl" 12669 --generated > "$stage/generated-all.txt"
grep -E '^[^:]+\.(cr|ecr):' "$stage/generated-all.txt" > "$stage/generated.txt"
node bench/reflect.mjs "$project" src/compiler/crystal.cr i_know_what_im_doing > "$stage/expansions.json"
node bench/definitions.mjs "$project" "$stage/generated.txt" target/release/microlite --stdio > "$stage/static.jsonl"
MICROLITE_EXPANSIONS="$stage/expansions.json" node bench/definitions.mjs "$project" "$stage/generated.txt" target/release/microlite --stdio > "$stage/reflected.jsonl"
node bench/compare.mjs "$stage/generated.txt" "$stage/static.jsonl" "$stage/reflected.jsonl"
```

For [Ameba](ameba.md), use its export, environment and trace instead. Pass `547` to the sampler and `src/cli.cr` without flags to the capture script. If the eligible count differs, use the reported count to collect all positions and check the [probe hashes](0.12.0.md#macro-generated-methods) before comparing results.

## Navigation after removing the call from the entrypoint

This optional comparison drops the final `Crystal::Command.run` invocation in a second copy. It keeps original probes whose method name disappears from that source line in the new compiler trace, excluding the modified entrypoint itself. The old targets measure how much information survives when dispatch evidence disappears. They cannot prove a particular dynamic specialization is still correct.

```sh
mkdir "$stage/reduced"
cp -R "$project"/. "$stage/reduced"
sed '$d' "$project/src/compiler/crystal.cr" > "$stage/reduced/src/compiler/crystal.cr"
reduced=$(cd "$stage/reduced" && pwd -P)
(cd "$reduced" && CRYSTAL_PATH="lib:$reduced/src" ../targets src/compiler/crystal.cr i_know_what_im_doing > ../reduced.jsonl)
node bench/unreached.mjs "$reduced" "$stage/reduced.jsonl" "$stage/native.txt" > "$stage/reduced.txt"
for root in "$project" "$reduced"; do
  CRYSTAL_PATH="lib:$root/src" node bench/definitions.mjs "$root" "$stage/reduced.txt" target/release/microlite --stdio \
    > "$stage/retention-$(basename "$root").jsonl"
done
```

## Latency during a build

```sh
export ROUNDS=3
node bench/latency.mjs "$project" bench/crystal-1.22.3.txt target/release/microlite --stdio \
  -- src/compiler/crystal.cr -D i_know_what_im_doing > "$stage/microlite.jsonl"
node bench/latency.mjs "$project" bench/crystal-1.22.3.txt crystalline \
  -- src/compiler/crystal.cr -D i_know_what_im_doing > "$stage/crystalline.jsonl"
node bench/paired.mjs "$stage/microlite.jsonl" "$stage/crystalline.jsonl"
```

Replace the server and its arguments to test other stdio LSPs. By default the client waits for the initial work progress end. For servers without that signal set `WAIT_MS` explicitly and verify readiness in their logs. Crystalline 0.20.0 lacks references. Lattice 0.8.3 supports references and requires a fixed wait.

The harness reports startup separately, then the first request for each supported method at the first probe, warm passes, and passes during an external `crystal build --no-codegen`. It waits for the compiler's first semantic stage, starts a fresh build when necessary, and records whether each reply also arrived before that build exited. Slow requests that outlast the compiler remain in the sample. Each build must succeed. The default is one round per phase.

A warm pass can populate a server's result cache. Repeat the comparison in fresh processes with `REBUILD_FIRST=1 ROUNDS=1` for **both** servers to put the build phase first and omit the startup query. This measures the first pass over those positions under load. The workspace is still indexed and subsequent calls can reuse shared data. Compare the two orders separately.

Times include native stdio and any queued document processing, excluding editor UI and WASM worker costs. Completion runs only after a dot. A hit means an exact definition, nonempty hover, nonempty reference list with declaration requested, or completion containing the method name. A hit alone cannot establish hover accuracy or reference completeness. The individual summaries include misses. The paired comparison uses common hits at identical positions and reports sample sizes alongside nearest-rank p50/p95. Inspect both before making performance claims.

When available, `ps` samples server RSS every 500 ms after initialization. These snapshots exclude the external compiler, descendants and startup peak. They cannot establish long-term memory stability or save responsiveness. For timing comparisons use an idle machine, repeat with server order reversed, and keep the raw outputs.

## Long edit and save run

```sh
node bench/stress.mjs "$project" target/release/microlite 2000 > "$stage/stress.jsonl"
```

This runs one native Microlite process against its own disposable copy of the prepared project. Each cycle opens a file, asks for a definition, removes the rest of the call line, requests completion, saves a valid buffer with shifted line numbers, checks definition locations, closes and reopens, requests hover, saves the original text, verifies the original definition result and closes again. The 24 reviewed locations rotate across six files. Every 25 cycles it also verifies that reference ranges move with the edited lines. Both saves write to the temporary copy and send save and file watcher notifications. The script rejects stale answers, including changed or missing results after reverting, and reports how many initial targets were correct.

The JSONL stream records RSS every 100 cycles when available. Stderr includes the executable SHA-256, peak sampled RSS, and timing distributions. Save and revert latency run from the save notification through the definition response, including queued edit and file processing. This measures native service responsiveness in isolation. VS Code, the extension's compiler subprocess and editor UI timing are outside this run.

## VS Code during actual save checks

Use a **trusted** prepared compiler export. The script creates a new project and VS Code profile under `target/`. Set `MICROLITE_EXTENSION` to an extracted VSIX's `extension` directory to exercise a package. The default uses the local extension and its current WASM build.

```sh
sh bench/editor.sh "$project"
```

The test waits for a rename proposal to establish that indexing finished and checks inferred union hints on an uncalled method and its local variable. It adds a require for a file containing an invalid call and waits for a Crystal build diagnostic there. It then removes the require and waits for the next build to clear that diagnostic. Keeping the error in another file avoids counting the immediate removal of stale errors in the edited document. While waiting, it asks VS Code for a definition in the compiler source and verifies the exact destination on every reply.

Save time runs through the editor's save promise. Diagnostic time includes the debounce, compilation and polling. The definition sample includes the whole wait, including time before the compiler starts. It measures VS Code command latency. UI frame rate is outside the test. Each invocation leaves an isolated profile with logs and a report in `target/editor-bench.*/`.

## Unsaved typing in VS Code

Use a trusted export. Pass a cycle count and one or more call sites after the project directory. The following command uses the same compiler locations as the [native edit sessions](edit-sessions.md).

```sh
sh bench/editor.sh "$project" 30 \
  src/compiler/crystal/command.cr:380:16 src/path.cr:278:24 src/uri.cr:208:13
```

The script copies Crystal and ECR sources, manifests and Microlite configuration to a temporary project. It disables autosave and build checks. A site identifies the first character of a method after a dot with a one-based UTF-16 column. Choose a first site that resolves. Its initial definition request waits for indexing before the timed cycles start.

The [runner](editor-session.cjs) opens documents in the editor, rotates through sites, types a dot and a partial method name, restores the line and checks the buffers against disk. It reports counts of missing answers by zero-based site and operation, without logging source text. Timing includes the editor command, document updates and the WASM worker. It excludes switching tabs and measuring when the UI paints.
