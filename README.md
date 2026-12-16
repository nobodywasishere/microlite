# Uvite

A small Crystal language server in Rust. The native executable and the VS Code extension use the same parser, declaration index and type queries. Both run without an installed Crystal compiler.

## Use it

In VS Code, choose **Extensions → Install from VSIX…** and select `extension/uvite-0.12.0.vsix`. Open a folder with Crystal files. Try the [two-file example](extension/README.md) to see unsaved changes and completion in an uncalled method.

In another editor, configure `uvite --stdio` as the language server for Crystal. The server accepts full document synchronization and UTF-16 positions. For a single lookup from the shell, pass a file and a 1-based line and UTF-16 column.

```sh
uvite inspect src/main.cr:12:5
```

`inspect` returns definition and hover as JSON. It scans the nearest directory containing `shard.yml` and falls back to a parent with `.uvite.json` or the source file's directory.

## Coding agents

Run `uvite --mcp [ROOT]` over stdio. The root defaults to the working directory. For example, use this configuration with a client that reads `mcpServers`.

```json
{
  "mcpServers": {
    "uvite": { "command": "uvite", "args": ["--mcp", "/absolute/path/to/project"] }
  }
}
```

The eight read-only tools are `definition`, `hover`, `completion`, `references`, `signature_help`, `symbols`, `inlay_hints` and `diagnostics`. Pass a project-relative `.cr` or `.ecr` path. Cursor tools also take a one-based line and UTF-16 column. Responses use zero-based LSP coordinates. Tools read saved files, reject symlink paths and never start a build.

## Live diagnostics and quick fixes

While you edit Crystal or ECR, Uvite checks the current buffer for syntax errors, incomplete expressions, unclosed tags and duplicate names. In VS Code these appear in **Problems** after a short pause. Try typing `foo(1` and open **Quick Fix** to insert the missing delimiter. Uvite checks the proposed edit against the current buffer before offering it. Compiler diagnostics from saved files are tracked separately.

## References and rename

Use **Shift+F12** to find uses across workspace files, including embedded Crystal in ECR. Uvite resolves each occurrence against its declaration and prefers unsaved text. Results can be partial where types or macro expansions are unknown.

After indexing, use **F2** on a local variable, parameter, method or constant. Renaming a method parameter preserves its external named-argument label. Uvite refuses edits when it detects ambiguous uses, unsafe overrides, conflicts, generated declarations or targets outside the workspace. Review the preview before applying a project-wide change. Dynamic references and generated code can escape static analysis.

## Highlighting and formatting

The VS Code extension includes Crystal, ECR, Slang and Markdown fence grammars. Crystal syntax highlighting uses the unmodified TextMate grammar from [vscode-crystal-lang 0.10.0-alpha15](extension/THIRD_PARTY_NOTICES.md#crystal-textmate-grammar). Optional semantic tokens distinguish roles such as a parameter and a property in Crystal and embedded Crystal in ECR. The [extension guide](extension/README.md#formatting) covers optional format on save.

## Build checks on save

With Crystal on PATH, trusted local VS Code workspaces check saved Crystal and ECR files using `crystal build --no-codegen`. Checks use the folder's `.uvite.json` entrypoint and custom flags. Crystal supplies platform flags such as `unix` and `darwin` itself. The compiler can **run compile-time macros**. Set `"uvite.checkOnSave": false` to opt out. See [target selection and diagnostics](extension/README.md#build-checks-on-save).

## Project settings

Open the project root. For navigation, Uvite tries `src/entrypoint.cr`, `src/main.cr`, `src/<folder-name>.cr` and `main.cr` in order. It uses the first program whose relative requires reach the open file. Otherwise it follows the file's own requires. Files from unrelated programs and specs stay separate.

Put `.uvite.json` in the workspace folder. Reload the VS Code window or restart the server to update navigation. Build checks pick up changes on the next source save. All fields are optional.

```json
{
  "entrypoint": "src/web.cr",
  "flags": ["unix", "preview"]
}
```

* `entrypoint` is a path relative to that folder. An explicit entrypoint replaces automatic selection.
* `flags` lists names or `name=value` strings without `-D`. Uvite follows literal requires in nested `if`, `unless`, `elsif` and `else` macro branches. Conditions can combine `flag?(:name)` and `flag?("name")` using `!`, `&&`, `||` and parentheses. Missing flags are false, including platform flags. Unsupported selected branches contribute no imports.
* `stdlibPath` can point to a Crystal source directory containing `string.cr`, using an absolute or folder-relative path. One source tree serves the session. The first configured folder wins.

The native server and trusted local VS Code sessions use an explicit `stdlibPath` or `UVITE_STDLIB_PATH` first. For automatic discovery they check absolute `CRYSTAL_PATH` entries, the active compiler's `crystal env CRYSTAL_PATH` result and common installation directories. The environment query is time-limited and skips project executables. It does not compile the project. Web, remote and untrusted extension sessions never spawn a compiler.

## Standard library

VS Code shows **Uvite · Indexing…** in the status bar during the initial scan. Hover for separate workspace and standard library counts. Once both file totals are known, the status bar shows a percentage. Native clients that support LSP work progress receive file counts as Uvite discovers files.

Uvite indexes every `.cr` source in the selected Crystal installation, including nested modules, platform bindings and compiler sources. VS Code falls back to a bundled copy of Crystal 1.22.3 with 1,646 sources. Untrusted workspaces always use that copy. The prelude and common types load first. Other results become available as background indexing progresses.

The prelude supplies types such as `String` and `Deque`. Add `require "http/client"` or `require "json"` to bring optional APIs into scope. Completion inside a require string searches the whole index. F12 opens the matching source in that same installation. Local shards take precedence.

For paths such as `c/string`, Uvite uses the project's architecture and platform flags, falling back to the desktop host. Specify `musl` for a musl target on a GNU/Linux host. This lookup leaves the configured analysis flags and compiler arguments unchanged.

## Requires and templates

* Inside `require "..."`, completion and F12 use the same resolver. Local files use `./` or `../`. A file at `lib/widgets/src/parser.cr` can be imported as `widgets/parser`. Uvite suggests files it can resolve from indexed buffers, the project's `lib` directory and the selected standard library. It does not index every directory on a custom compiler search path.
* Open a `.ecr` or `.html.ecr` file to use completion, hover, F12, signatures, type and argument hints and symbols in embedded Crystal. Control and output tags share scope, including across markup on the same line. HTML, escaped tags and ECR comments are ignored.
* For templates, Uvite uses the selected program and the template's own relative requires. It matches literal render paths by the longest matching suffix. It can follow parameters and simple locals from calls such as `ECR.render("views/show.ecr")` and `render("show.ecr")`. Shared templates can have multiple valid F12 targets. Dynamic filenames and arbitrary macro-generated locals may remain unresolved.

## How it works

* The pinned [Crystal grammar](grammar/README.md) generates a C parser in Cargo's build directory. Each open file retains a tree. A text update becomes one UTF-8 edit and an incremental parse. Uvite rebuilds the changed file's index and discards closed files' trees. It retains workspace source text for references and rename, using indexed token positions to find candidate files. References can skip unrelated methods in closed Crystal files and rule out unrelated class calls using the current imports. For at least 24 candidate files, native reference searches can use up to four threads. WASM and rename stay single-threaded. When inference needs a skipped body or callers elsewhere in the file, Uvite reparses the full source. Rename always uses full trees. Calls resolving to the same targets can share reference results until a workspace change. Up to 32 entries share a 2 MiB budget. Rename rechecks the workspace.
* Requests walk relative requires in the selected program, including `/*` and `/**`. Open documents override disk entries. Background discovery stops at 10,000 Crystal files. Results can be partial while indexing.
* Definition, hover, documented completion, signature help, type and argument hints and document symbols use declarations and lexical scope. Simple type queries follow annotations, assignments, constructor calls, literals, includes, inheritance and methods returning a parameter or `self`. Parameters combine types from same-file callers, including forwarded arguments and defaults. When compatible ancestor signatures agree on a type for an untyped parameter, Uvite can show it alongside `?`. Factory methods can delegate to `new` and retain the receiving subclass or generic arguments. Overload selection uses the types of literals and variables, generic restrictions, block presence and the assigned value of an indexed write. For overloaded methods, literal symbols can match enum members after direct matches. Uvite recognizes core getter, setter and property macros, including their predicate and bang variants. Ambiguous results can remain unknown. A syntax error can retain usable parameters and statements.
* Type hints appear at unannotated method returns, method and block parameters, and the first binding of variables, fields and constants. Inference uses defaults, local expressions, indexed declarations and a bounded set of same-file calls. A standalone `: ?` means that Uvite could not infer a type. Call-site argument names remain a separate hint kind.
* Rendered ECR keeps generic arguments and nilability. An integer index on `Array(String?)` yields `String?`, while a range yields `Array(String?)`. Generic aliases retain their type arguments. The shorthand types `T*` and `T[N]` resolve through `Pointer(T)` and `StaticArray(T, N)`. Uvite handles standard `record` fields, simple `forall` restrictions, mapped getters such as `rows.map(&.size)`, explicit blocks and tuple destructuring. Captured parameters can use defaults and narrow inside nil guards. It leaves more complex generic calls unresolved.
* Enum predicates such as `status.not_found?` navigate to the matching member. An explicit implementation takes precedence. Numeric lookup follows Crystal's built-in integer and float inheritance. Argument types distinguish `n.round` from `n.round(2)`. For conversions and binary operators generated from literal loops, F12 selects the SDK table key or the original operator declaration.
* Uvite combines reachable returns, fallthrough values, rescue arms and local writes across branches. A method that returns `1` on one path and `""` on another shows `: Int32 | String`, even with no callers. An unresolved path stays visible as `: Int32 | ?`. The standalone `?` is a display convention. A suffix like `Int32?` means that the value can be nil.
* Truthiness, `nil?`, `is_a?`, `case` and early exits can narrow a union. Positive type guards can also refine an unknown local or a base type. Uvite follows lazy field assignments such as `@value ||= build` and simple calls on fields in closed files. Completion offers methods shared by the known members. Navigation retains distinct definitions and chained calls combine their results. Uvite limits overload matching to 64 argument combinations. Large methods, complex generic constraints and incomplete code can still produce partial results.
* Mixed literals keep their type arguments. For example, `[1, "x"]` gives `Array(Int32 | String)`, while choosing between `[1]` and `["x"]` gives `Array(Int32) | Array(String)`. Block parameters use the selected method's restriction or values passed to `yield`, including assignments reaching a yielded local. Tuple elements retain separate types even if one is unknown. Uvite can unpack tuple pairs, infer results from `next` and `break`, and follow the standard String and JSON builders.
* Uvite follows namespace aliases, indexes macros as callable declarations and recognizes literal declarations in unconditional `{% begin %}` blocks. A `{% for %}` loop over a literal array, tuple, hash or named tuple can generate declarations, including through simple local aliases. Uvite limits each loop to 128 entries and 256 KiB of generated source. F12 opens the template and rename declines generated definitions. A local type macro can supply a name from its first literal argument. For a single unconditional `{{ yield }}` or `{{ block.body }}`, Uvite can follow wrappers and collect typed proc parameters and simple assignments before the splice. It preserves source locations in the macro definition. When a macro forwards the entire block to a literal method call, Uvite can infer its parameters if the candidate signatures agree. Conditional splices, generated member names and arbitrary compile-time expressions can remain unknown.
* The extension reads files through VS Code and sends text to a dedicated WASM worker. The native host reads files and speaks JSON-RPC over stdio. Interactive analysis runs without executing project code.

This is an early preview. General macro expansion, type inference and overload resolution remain partial.

## Build

Use Rust with edition 2024 support, a C compiler, Node.js and tree-sitter CLI 0.27.2. The Rust dependencies are locked in `Cargo.lock`.

```sh
cargo build --locked --release --bin uvite
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

For the extension, use LLVM with WebAssembly support (`clang` and `llvm-ar`) and a [WASI SDK](https://github.com/WebAssembly/wasi-sdk/releases/tag/wasi-sdk-35) sysroot. Set `WASI_SYSROOT` to the directory containing `include` and `lib`. The build script accepts `CC_wasm32_wasip1` and `AR_wasm32_wasip1` for toolchain overrides.

```sh
rustup target add wasm32-wasip1
WASI_SYSROOT=/path/to/wasi-sdk/share/wasi-sysroot ./wasm.sh
node bundle-stdlib.mjs /path/to/crystal-1.22.3
UVITE="$PWD/target/release/uvite" node --test extension/test/*.mjs
sh extension/test/editor.sh
```

The bundle script copies regular `.cr` files and notices from a Crystal distribution or source checkout. The paths in `stdlib.txt` set the initial load order. Regenerate the bundle after changing SDK versions.

The Node tests replay edits over native stdio and WASM, compare an incremental result with a fresh parse and exercise the worker. The editor test uses `crystal tool format` and `crystal build` from PATH and runs `code` in an isolated profile under `target/`. Set `CODE` to the VS Code CLI path if needed.

Package locally with `@vscode/vsce` on a compatible Node LTS release. The extension has no npm runtime dependencies. See [third-party notices](extension/THIRD_PARTY_NOTICES.md).

```sh
cd extension
vsce package --no-dependencies --allow-missing-repository --skip-license
```

## Feature specs

| Check | What fails the test |
|---|---|
| [Cursor queries](tests/features.rs) | Wrong declaration, hover content or span, leaked names, missing or duplicate completions, or an edit that leaves punctuation behind. Fixtures use `¦` for the cursor and `«…»` for the destination. |
| [Workspace](tests/workspace.rs) and [navigation](tests/navigation.rs) | Stale answers after imports change, wrong URI encoding, duplicate targets through cycles or globs, and mixing different callers' types. |
| [Edit replay](tests/replay.rs) | Any difference between incremental and fresh answers at each character boundary during typing, incomplete expressions, newline changes and undo. |
| [Requires](tests/requires.rs) | A suggested path fails to resolve, uses the wrong shard name, shadows another import or overwrites the surrounding quotes. |
| [ECR](tests/ecr.rs) | Coordinate drift, treating markup as code, stale renderer bindings and ambiguous template callers. |
| [Call sites](tests/parameters.rs) | Wrong overload, parameter label, active argument, documentation, or placement around nested calls and incomplete argument lists. |
| [Bindings](tests/type_hints.rs), [parameters](tests/param_types.rs) and [returns](tests/return_hints.rs) | Missing or duplicate labels, an inferred annotation over an explicit one, wrong UTF-16 offsets, or an unresolved path shown as a certain type. |
| [Generic methods](tests/forall.rs) and [records](tests/records.rs) | Lost or unbound type parameters, wrong generated member signatures or navigation away from the original field. |
| [Enum predicates](tests/enum_predicates.rs), [numbers](tests/numbers.rs) and [conversions](tests/conversions.rs) | Incorrect predicate spellings or locations, inherited overload selection, missing numeric types after arithmetic, or invented conversion targets. |
| [Blocks](tests/blocks.rs), [macros](tests/macros.rs), [unconditional declarations](tests/macro_begin.rs) and [literal loops](tests/macro_loops.rs) | Wrong block parameter type, leaked locals, cycles in macro forwarding, generated type names and incorrect source positions. |
| [Union returns](tests/union_returns.rs), [guards](tests/union_guards.rs) and [collections](tests/union_collections.rs) | Lost alternatives, accidental widening after a guard, or discarded generic arguments and unknowns. |
| [Conditions](tests/conditions.rs), [collections](tests/collections.rs) and [returns](tests/returns.rs) | Short-circuit visibility, nullable locals, hash defaults, indexed reads, inherited return types and ambiguous branches. |
| [Project configuration](tests/project.rs) | Wrong import branch for a configured flag, or treating dynamic macro bodies as literal imports. |
| [Document symbols](tests/symbols.rs) | Wrong owner, kind, signature, ordering, name selection or enclosing range. Includes FFI, macros, generics and broken declarations. |
| [References](tests/references.rs) and [rename](tests/rename_safety.rs) | Shadowing, cross-file edits, changed overlays, conflicting declarations and unsafe overrides. |
| [Live analysis](tests/diagnostics.rs) and [MCP](tests/mcp.rs) | Invalid edit ranges, incomplete documents, read-only tools and workspace boundaries. |
| [Native process](tests/stdio.rs) | Divergence between inspect and stdio, stale files or overlays, workspace leakage, protocol and lifecycle errors. |
| [Host parity](extension/test/parity.mjs) and [worker](extension/test/worker.mjs) | Disagreement across native stdio and WASM, including a real worker, Unicode, unsaved edits and full standard library navigation. Set `UVITE` as above to enable the native comparisons. |
| [Highlighting](tests/syntax.rs) and [grammars](extension/test/syntax.mjs) | Token kinds, UTF-16 positions, overlaps, edits and embedded language boundaries. TextMate tests check the upstream file digest, representative scopes and embedded languages, then scan every bundled Crystal file for changes in end-of-file scopes. Install the optional test dependencies described in the test file. |
| [Provider bridge](extension/test/providers.mjs) | Late, cancelled or misrouted responses, out-of-order disk reads, save and close races, worker failure, or broken browser messaging under a Node shim. |
| [Save checks](extension/test/checks.mjs) and [compiler process](extension/test/build-process.mjs) | Wrong target or flags, stale diagnostics, misplaced errors in ECR or Unicode text, or runaway child processes. |
| [VS Code](extension/test/editor.cjs) | Wrong results in an isolated desktop extension host, including completion ranges, unsaved edits and compiler errors that should appear and clear on save. Set `UVITE_EXTENSION` to the extracted VSIX's `extension` directory to test the packaged files. |

For a read-only check against local Crystal and Ameba checkouts, build the WASM module and run the command below. The two paths are repository roots. The test verifies the names and ranges of every emitted symbol and follows a known call in each repository through an in-memory rename and discard. If an upstream anchor moves, check the new declaration before changing the expectation.

```sh
node tests/projects.mjs ../crystal ../ameba
```

## Measure

Read the [0.11.0 results](bench/0.11.0.md) for accuracy, timing, memory and outstanding limits. The [comparison guide](bench/README.md) covers compiler-derived definition targets, uncalled code, paired requests during builds and repeated edit/save cycles.

`bench.mjs` indexes a directory and times three queries at one position in the WASM module. Give it the first character of a method name. These examples assume sibling checkouts of Ameba and Crystal. Check the source positions if the files have changed.

```sh
node bench.mjs ../ameba src/ameba.cr:36:24
node bench.mjs ../crystal/src compiler/crystal.cr:15:18
```

Each figure covers 100 warm calls after 10 warmups, including JSON transport into WASM. Inspect the printed sample answers alongside timings. These measurements exclude worker scheduling and editor overhead. The indexed file count includes files outside the require graph.
