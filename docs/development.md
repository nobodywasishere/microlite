# Developing Microlite

Run these commands from the repository root. See the [editor guide](editors.md) to install the native server.

## Build

Use Rust with edition 2024 support, a C compiler, Node.js and tree-sitter CLI 0.27.2. The Rust dependencies are locked in `Cargo.lock`.

```sh
cargo build --locked --release --bin microlite
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

The native host calls the Rust indexing and macro APIs directly. The VS Code worker sends private operations through the [host bridge](../crates/server/src/server/host.rs) and transfers cache bytes separately. Only editor requests go through [LSP dispatch](../crates/server/src/server/dispatch.rs).

For offline definition benchmarks, set `MICROLITE_EXPANSIONS` to a JSON file containing compiler records. `bench/definitions.mjs` passes it to `--replay-expansions PATH`. Replay requires one workspace and loads the records after indexing without running the compiler.

Native release builds use Rust optimization level 3. The extension build script keeps the WASM module small with optimization level `s`.

For the extension, use LLVM with WebAssembly support (`clang` and `llvm-ar`) and a [WASI SDK](https://github.com/WebAssembly/wasi-sdk/releases/tag/wasi-sdk-35) sysroot. Set `WASI_SYSROOT` to the directory containing `include` and `lib`. The build script accepts `CC_wasm32_wasip1` and `AR_wasm32_wasip1` for toolchain overrides.

```sh
rustup target add wasm32-wasip1
WASI_SYSROOT=/path/to/wasi-sdk/share/wasi-sysroot ./wasm.sh
node bundle-stdlib.mjs /path/to/crystal-1.22.3
node scripts/cache-stdlib.mjs
MICROLITE="$PWD/target/release/microlite" node --test extension/test/*.mjs
sh extension/test/editor.sh
```

The bundle script copies regular `.cr` files and notices from a Crystal distribution or source checkout. The paths in `stdlib.txt` set the initial load order. Regenerate the bundle after changing SDK versions. The cache script uses the built WASM engine to produce `extension/stdlib/index.bin`. Regenerate it after changing the bundle or index format.

The Node tests replay edits over native stdio and WASM, compare an incremental result with a fresh parse and exercise the worker. The editor test uses `crystal tool format` and `crystal build` from PATH and runs `code` in an isolated profile under `target/`. Set `CODE` to the VS Code CLI path if needed.

Package locally with `@vscode/vsce` on a compatible Node LTS release. The extension has no npm runtime dependencies. See [third-party notices](../extension/THIRD_PARTY_NOTICES.md).

```sh
cd extension
vsce package --no-dependencies
python3 ../scripts/test-vsix.py "microlite-$(node -p "require('./package.json').version").vsix"
```

The smoke test runs the worker suite against the actual archive in an isolated directory. It needs Node.js and Python 3, and leaves your installed extensions unchanged.

Run **Extensions: Install from VSIX…** in VS Code and choose the resulting `extension/microlite-*.vsix`.

## Rust workspace

Both hosts use the same [server](../crates/server). Its `Server` handles client preferences and wire messages. The [analysis crate](../crates/analysis) owns the workspace and can also be embedded directly. [Editor features](../crates/ide) work with typed results from [semantic queries](../crates/semantics). Queries borrow a [snapshot](../crates/world) of the selected program. The [macro evaluator](../crates/macros) can inspect [indexed declarations](../crates/index). Syntax, types, target settings and literal macro values sit below the index.

Run `cargo tree --workspace --depth 1` to see direct dependencies or `cargo test --locked -p microlite-types` to test one crate. The workspace root includes every member in a default test run. The native binary and integration tests use the root library's re-exports. Only [the WASM host](../crates/wasm) builds a `cdylib`.

### Following a request

The native scheduler and the WASM worker share [read ordering examples](../tests/read-order.json). Each host applies pending document changes before serving a dependent read. The [analysis host](../crates/analysis/src/engine.rs) groups persistent state into four components. A cancellable request installs a callback for the duration of the read.

| Component | Responsibility |
|---|---|
| `Workspace` | Parse open buffers and retain the disk indexes restored on close. |
| `Programs` | Select entrypoints and targets, cache import graphs and keep a pool of expanded programs that aren't active. |
| `ExpansionState` | Track macro inputs, live expansions, compiler records and reusable SDK data. |
| `AnalysisCache` | Track revisions and reuse expression types and reference results. |

On an edit, incremental indexing and type reuse share the same check for a change confined to a method body. When replacing an open index, `ExpansionState::replace_index` compares the old and new indexes once to produce an `EditImpact`. Graph invalidation and analysis eviction use that classification. A safe local reparse alone cannot guarantee that a cached answer is still valid.

### Reading without a protocol session

Use `AnalysisHost::index_source` for saved files and `apply_change` for open, replace and close notifications. `view_at` prepares the preferred program and returns a [borrowed view](../crates/analysis/src/engine/view.rs) for a zero-based UTF-16 position. Inactive code and template markup yield no view. The borrow keeps the program fixed across multiple related queries. Release it before applying another change.

```rust
use microlite::{AnalysisHost, Answer, DocumentChange, Editor, Query, document::Position};

let mut host = AnalysisHost::default();
let uri = "file:///main.cr";
host.apply_change(DocumentChange::Open {
    uri, language: None, version: 1,
    text: "def answer : Int32; 42; end\nanswer",
}).unwrap();
let position = Position { line: 1, character: 2 };
let mut view = host.view_at(uri, position).unwrap().unwrap();
assert_eq!(view.definitions()[0].range.start.line, 0);
assert!(view.hover().unwrap().content.contains("Int32"));

let request = Editor::at(uri, position, Query::Definition);
let Answer::Locations(locations) = host.query(request).unwrap() else {
    panic!("expected definition locations")
};
assert_eq!(locations[0].range.start.line, 0);
```

Use `AnalysisHost::query` for navigation across alternate programs or recovery for an unfinished expression. The server decodes requests, sets client preferences and renders typed answers. The [analysis integration tests](../crates/analysis/tests/queries.rs) exercise these calls without a protocol session across saved files, unsaved overlays and restored indexes.

The [index](../crates/index/src/lib.rs) uses `DeclarationKind` for Crystal declarations. Translate it to LSP symbol numbers only when [rendering the outline or search results](../crates/server/src/server/symbols.rs). Generated fragments must parse without recovery. A [source map](../crates/index/src/expansions.rs) projects each live or compiler declaration onto its invocation or a verbatim source arm. The workspace keeps the resulting spans and can discard the generated tree.

### Sharing semantic decisions

Keep dispatch decisions in semantic analysis. For example, an indexed call like `obj.transform(&.[0])` records the outer send. Analysis selects the overload and determines the block input before looking up the subscript. For macros, check each provisional member against the rendered declarations. Several generated members can share one invocation span.

A [resolved call](../crates/semantics/src/parameters.rs) pairs the selected targets with their bindings, coverage and incompatibility evidence. Navigation can show candidates for an invalid call. Inference checks that the evidence supports a result. Diagnostics use the same argument mapping and block checks, then require a contradiction before reporting a problem. Compare all four features in [the overload tests](../tests/overload_shapes.rs).

Generic substitution shares a parsed instantiation across nested slots. Compare repeated variable bindings in the same type arena and preserve source spellings for presentation. [Provisional macro indexing](../crates/index/src/provisional.rs) supplies members until live evaluation or compiler records provide stronger evidence.

The [IDE call queries](../crates/ide/src/calls.rs) own traversal, cycle detection and consumer analysis. The adapter checks workspace access and renders results. Call hierarchy checks dispatch in both directions. A declaration offered for navigation after argument matching failed cannot establish a call edge. Treat [`SymbolId`](../crates/index/src/identity.rs) as local to one program revision. It includes the declaration signature and qualified name because a single macro invocation can generate multiple overloads.

Native inspection uses the server's typed symbol, definition and reference APIs. Keep locations and type evidence intact until rendering a protocol response. For changes to indexed inference, run `cargo test --locked --test compiler_conformance -- --ignored` with Crystal on PATH. The test checks small programs with `crystal build --no-codegen` and compares Microlite's answers for declarations in the same buffer, on disk and in another open buffer.

## Prepare a release

Keep the version bump and release notes in one commit.

1. Change `workspace.package.version` in `Cargo.toml` and the version in `extension/package.json`. Update `Cargo.lock` with `cargo metadata --offline --format-version 1 > /dev/null`.
2. When a release changes the language server, build both hosts and run the [release gate](../bench/phase-baseline.md#running-the-gate) against the previous release. Record the versions, digests, native and WASM results, edit timings and timing verdict there. Review every changed definition and flag regressions before tagging.
3. Update the banner and add the newest changes first in [FEATURES.md](../FEATURES.md). Run `cargo test --locked --test release` to check the version and release notes. Native LSP, MCP and the packaged worker also check the version during initialization.
4. Push the commit and wait for CI to pass. Then tag that commit and push the tag, for example `git tag v0.42.2 && git push origin v0.42.2`.

The [release workflow](../.github/workflows/release.yml) checks that the tag matches both versions and a `Changes in` section. It bundles the Crystal 1.22.3 standard library, builds the WASM worker and the VSIX, and runs the worker suite against the package. Then it publishes to the Visual Studio Marketplace and creates a GitHub release with the VSIX and that section of the notes. Publishing needs a Marketplace Personal Access Token for the `nobodywasishere` publisher in the `VSCE_PAT` repository secret.

## Reusing query results

[AnalysisHost::invalidate](../crates/analysis/src/engine/revisions.rs) is the single writer. Each accepted change advances the revision. Replacing a tree expires its node IDs even when the text matches. A save confirming the buffer only changes the disk fallback unless it also retires a compiler snapshot.

* Import graphs record the files they visited. Editing imports invalidates graphs that read those edges. Changes to workspace membership, skipped files, target selection or macro inputs can also change negative lookups and globs, so they invalidate all graphs.
* References, diagnostics, ECR host captures and expression types depend on the selected program. They can read outside the import graph. A program revision covers those reads. Request-local semantic tables borrow one snapshot and expire with it.
* Host tickets and saved compiler records are inputs. Keep subscriptions until the host drains the request queue, so a second consumer can reuse an existing watch. Live expansion can survive an edit only after comparing declarations and source anchors. At most one displaced SDK can be revalidated.

When `MICROLITE_PROFILE=1` is set, `TYPES` lines report which member, owner, qualified path or name caused eviction during a selective update. A disjoint read set can survive an edit that inserts or removes one ordinary overload of an existing method. Changes to ownership or the program graph still require broader invalidation. Record negative lookups too. A structural receiver can gain a constraint when a previously absent method appears on any owner.

WASM executes one request at a time. Native reference searches can borrow the snapshot on up to four scoped workers. They share the import graph cache and macro input registry, so those two locks stay in place. All workers join before the next change.

The edit replay defaults to 80 steps from the fixed seed 53ec741b. Linux release CI starts 64 seeds of 400 steps at the first eight hexadecimal digits of the commit SHA. Reproduce a failing seed with `EDIT_SEED_BASE=53ec741b EDIT_STEPS=400 cargo test -p microlite-server --test edit_sequence`. Use the printed seed in place of 53ec741b. Set EDIT_SEEDS to search consecutive seeds. A mismatch also prints the step and a reduced list of edits. The client sends full text after each range edit, as required by the advertised sync mode. The server computes a minimal edit for tree-sitter.

## Feature specs

| Check | What fails the test |
|---|---|
| [Cursor queries](../tests/features.rs) | Wrong declaration, hover content or span, leaked names, missing or duplicate completions, or an edit that leaves punctuation behind. Fixtures use `¦` for the cursor and `«…»` for the destination. |
| [Workspace](../tests/workspace.rs) and [navigation](../tests/navigation.rs) | Stale answers after imports change, wrong URI encoding, duplicate targets through cycles or globs, and mixing different callers' types. |
| [Workspace edits](../crates/server/tests/edit_sequence.rs) | A warm server diverges from a fresh one across overlays, disk changes, input watches or target switches. |
| [Program switches](../crates/server/tests/program_switches.rs) | A warm server diverges from a fresh one after moving between files of different programs, with edits, saves and macro input changes in between. |
| [Edit replay](../tests/replay.rs) | Any difference between incremental and fresh answers at each character boundary during typing, incomplete expressions, newline changes and undo. |
| [Requires](../tests/requires.rs) | A suggested path fails to resolve, a link targets the wrong shard or branch, or its range includes the quotes. |
| [ECR](../tests/ecr.rs) | Coordinate drift, treating markup as code, stale renderer bindings and ambiguous template callers. |
| [Call sites](../tests/parameters.rs) | Wrong overload, parameter label, active argument, documentation, or placement around nested calls and incomplete argument lists. |
| [Bindings](../tests/type_hints.rs), [parameters](../tests/param_types.rs) and [returns](../tests/return_hints.rs) | Missing or duplicate labels, an inferred annotation over an explicit one, wrong UTF-16 offsets, or an unresolved path shown as a certain type. |
| [Generic methods](../tests/forall.rs) and [records](../tests/records.rs) | Lost or unbound type parameters, wrong generated member signatures or navigation away from the original field. |
| [Enum predicates](../tests/enum_predicates.rs), [numbers](../tests/numbers.rs) and [conversions](../tests/conversions.rs) | Incorrect predicate spellings or locations, inherited overload selection, missing numeric types after arithmetic, or invented conversion targets. |
| [Blocks](../tests/blocks.rs), [macros](../tests/macros.rs), [unconditional declarations](../tests/macro_begin.rs) and [literal loops](../tests/macro_loops.rs) | Wrong block parameter type, leaked locals, cycles in macro forwarding, generated type names and incorrect source positions. |
| [Method contracts](../tests/contracts.rs), [generic bindings](../tests/forall_contracts.rs) and [flow constraints](../tests/flow_constraints.rs) | Caller-dependent declarations, stale types after edits, leaking free variables and lost guard information. |
| [Union dispatch](../tests/sat_dispatch.rs) and [solver checks](../crates/semantics/src/parameters/coverage.rs) | Impossible winners, missing combinations, lost fallback bindings and disagreement with exhaustive selection on small inputs. |
| [Union returns](../tests/union_returns.rs), [guards](../tests/union_guards.rs) and [collections](../tests/union_collections.rs) | Lost alternatives, accidental widening after a guard, or discarded generic arguments and unknowns. |
| [Conditions](../tests/conditions.rs), [collections](../tests/collections.rs) and [returns](../tests/returns.rs) | Short-circuit visibility, nullable locals, hash defaults, indexed reads, inherited return types and ambiguous branches. |
| [Project configuration](../tests/project.rs) and [entrypoints](../tests/entrypoints.rs) | Wrong version or flag guard, stale results after switching targets or treating dynamic macro bodies as literal imports. |
| [Workspace search](../tests/workspace_symbols.rs) | Missing overloads, stale disk results, incorrect spelling or an exact match lost to the result limit. |
| [Type definition](../tests/type_definition.rs) | Jumping to the binding instead of its type, losing known union members or selecting an unrelated overload. |
| [Go to Implementation](../tests/implementation.rs) and [structural constraints](../tests/structural_implementation.rs) | Missing inherited methods, wrong generic bindings, caller-dependent answers, stale target switches and incorrect locations in ECR or generated code. |
| [Folding and selection](../tests/ranges.rs) | Crossing folds, broken parent chains, invalid UTF-16 positions or exposed ECR separators. |
| [Automatic end](../tests/auto_end.rs) | Closing an incomplete header, moving a sibling into the block or duplicating a closer. |
| [Document symbols](../tests/symbols.rs) | Wrong owner, kind, signature, ordering, name selection or enclosing range. Includes FFI, macros, generics and broken declarations. |
| [Live declarations](../tests/live_macros.rs), [expression macros](../tests/macro_expressions.rs) and [WASM edits](../extension/test/worker.mjs) | Unsaved cross-file edits, block syntax, reflective hooks, stale generated names, unsupported operations and target isolation. |
| [Method hooks](../tests/macro_hooks.rs), [dynamic calls](../tests/method_missing.rs) and [forwarders](../tests/forwarding.rs) | Wrong trigger order, recursion, leaked caller bindings, overload selection, unsaved edits and block forwarding. |
| [Ancestor lookup](../tests/super_calls.rs) and [parameter evidence](../tests/parameter_evidence.rs) | Implicit or explicit arguments to `super`, inherited union restrictions and distinct overloads in uncalled code. |
| [Compiler expansions](../tests/expansions.rs) | Wrong source or owner, stale compiler output, duplicate types, unsafe generated rename and losing completion while typing after a macro call. |
| [References](../tests/references.rs) and [rename](../tests/rename_safety.rs) | Shadowing, cross-file edits, changed overlays, conflicting declarations and unsafe overrides. |
| [Semantic diagnostics](../tests/diagnostic_calls.rs), [declarations](../tests/diagnostic_types.rs) and [lookup](../tests/diagnostic_lookup.rs) | Incorrect argument mapping, uncovered union combinations, type mismatches and false alarms in uncalled or incomplete code. |
| [Live analysis](../tests/diagnostics.rs) and [MCP](../tests/mcp.rs) | Invalid edit ranges, incomplete documents, read-only tools and workspace boundaries. |
| [Native process](../tests/stdio.rs) | Divergence between inspect and stdio, stale files or overlays, workspace leakage, protocol and lifecycle errors. |
| [Host parity](../extension/test/parity.mjs) and [worker](../extension/test/worker.mjs) | Disagreement across native stdio and WASM, including a real worker, Unicode, unsaved edits and full standard library navigation. Set `MICROLITE` as above to enable the native comparisons. |
| [TextMate highlighting](../extension/test/syntax.mjs) | Tests check the upstream file digest, representative scopes and embedded languages, then scan every bundled Crystal file for changes in end-of-file scopes. Install the optional test dependencies described in the test file. |
| [Provider bridge](../extension/test/providers.mjs) | Late, cancelled or misrouted responses, out-of-order disk reads, save and close races, worker failure, or broken browser messaging under a Node shim. |
| [Save checks](../extension/test/checks.mjs) and [compiler process](../extension/test/build-process.mjs) | Wrong target or flags, stale diagnostics, misplaced errors in ECR or Unicode text, or runaway child processes. |
| [VS Code](../extension/test/editor.cjs) | Wrong results in an isolated desktop extension host, including completion ranges, unsaved edits and compiler errors that should appear and clear on save. Set `MICROLITE_EXTENSION` to the extracted VSIX's `extension` directory to test the packaged files. |

For a read-only check against local Crystal and Ameba checkouts, build the WASM module and run the command below. The two paths are repository roots. The test verifies the names and ranges of every emitted symbol and follows a known call in each repository through an in-memory rename and discard. It also compares the results of Go to Implementation in an uncalled method against the compiler’s `clone_without_location` definitions. If an upstream anchor moves, check the new declaration before changing the expectation.

```sh
node tests/projects.mjs ../crystal ../ameba
```

To exercise the native server in a real editor, put `microlite` on `PATH` and run the [Neovim test](../tests/neovim.lua) from the repository root. It creates a temporary Crystal project, checks definition and implementation, edits a method without saving and follows an ECR capture.

```sh
nvim --clean --headless -l tests/neovim.lua
```

## Project-specific behavior

Keep project names, path conventions and custom rewrites out of the server. Template resolution, for example, should work from what the Crystal program itself says, not from knowledge of a particular framework's layout. An opt-in external preprocessor is worth considering only if real projects need exact regeneration. Reading project files and executing project code are separate permissions. Changing either needs its own decision.

## Measure

Before committing changes to editor behavior, run `python3 bench/snapshot.py --trace-types --diagnose-all` to compare pinned responses and record work limits. [Review any differences](../bench/snapshot/README.md#reviewing-changes) and commit intentional snapshot updates with the change that caused them. The per-project counters are in `target/snapshot/limits.json`.

The [call fixtures](../tests/fixtures/semantic_calls.json) contain isolated programs checked with Crystal 1.22.3. Run `cargo test --locked --test diagnostic_calls` to exercise them through the server without a compiler. A null code expects silence, including the missing-method case. The compiler can skip uncalled bodies, so test those separately from instantiated calls. When adding a diagnostic, include a valid near miss and check that correcting the error clears it without a save.

[Replay the Crystal parser examples](../bench/README.md#live-diagnostics) to track missed errors and false alarms in the WASM build.

The [benchmark tools](../bench/README.md) cover compiler-derived definition targets, uncalled code, latency during builds and repeated edit and save cycles.

`bench.mjs` indexes a directory and times three queries at one position in the WASM module. Give it the first character of a method name. These examples assume sibling checkouts of Ameba and Crystal. Check the source positions if the files have changed.

```sh
node bench.mjs ../ameba src/ameba.cr:36:24
node bench.mjs ../crystal/src compiler/crystal.cr:15:18
```

Each figure covers 100 warm calls after 10 warmups, including JSON transport into WASM. Inspect the printed sample answers alongside timings. These measurements exclude worker scheduling and editor overhead. The indexed file count includes files outside the require graph.
