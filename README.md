# Microlite

A small Crystal language server in Rust. The native executable and the VS Code extension use the same parser, declaration index and type queries. Both run without an installed Crystal compiler.

See the [feature inventory](FEATURES.md) to compare Microlite with other Crystal language servers.

## Upgrading to Microlite

Rename `.uvite.json` to `.microlite.json`. The entries, versions and flags keep their existing format. Change editor and MCP launch commands to `microlite`. If you set a custom SDK environment variable, use `MICROLITE_STDLIB_PATH`. Earlier benchmark reports describe builds made under the previous name.

VS Code treats Microlite as a separate extension. [Migrate your settings](extension/README.md#upgrading) before saving files in a trusted project.

## Use it

In VS Code, choose **Extensions → Install from VSIX…** and select `extension/microlite-0.28.0.vsix`. Open a folder with Crystal files. Try the [two-file example](extension/README.md) to see unsaved changes and completion in an uncalled method.

In VS Code, hovering a method declaration shows that overload’s documentation and inferred types. Inline type and argument hints are off by default. Set `"microlite.inlayHints.enabled": true` in VS Code settings to enable them. Set `"microlite.compactUnknowns": false` there to expand `~String` to `String | _` in hints and hovers. The old `compactUnknowns` field in `.microlite.json` is ignored. Native clients can set `initializationOptions.compactUnknowns` or pass `compactUnknowns` on individual hover and inlay hint requests.

In another editor, configure `microlite --stdio` as the language server for Crystal. The server accepts full document synchronization and UTF-16 positions. For a single lookup from the shell, pass a file and a 1-based line and UTF-16 column.

```sh
microlite inspect src/main.cr:12:5
```

`inspect` returns definition and hover as JSON. It scans the nearest directory containing `shard.yml` and falls back to a parent with `.microlite.json` or the source file's directory.

## Navigation and editing

Run **Go to Implementation** on a class or module to find concrete descendants and includers in the active program. On a method declaration it finds overrides. On a call it finds applicable bodies, including an inherited body when several types share it. The native server and the VS Code worker both handle `textDocument/implementation`.

Search project symbols by name or by owner, such as `HTTP::Client#get`. Use **Go to Type Definition** to jump from a value to its inferred type. The server also highlights reads and writes in the current buffer, links resolved imports and supplies folding and selection ranges for Crystal and ECR.

Set `"microlite.autoEnd": true` in VS Code to close unfinished Crystal blocks on Enter. This is off by default. See the [editor guide](extension/README.md#navigation-and-editing) for behavior and limits.

## Live macro expansion
Inside `{{ ... }}` and `{% ... %}`, Microlite uses the active SDK's `compiler/crystal/macros.cr` for completion, hover, F12, references, signature help and argument hints. VS Code includes this file in its bundled SDK. SDK declarations are read-only for rename.

- A parameter in `macro name(foo)` starts as an `ASTNode`. Type `foo.` for methods such as `id` and `stringify`, or `foo.id.` for `MacroId` methods.
- In `foo.is_a?(StringLiteral | SymbolLiteral)`, completion and F12 use the macro node types. Inside the positive branch, Microlite offers methods shared by both kinds.
- In `@type.methods.map { |m| m.name }`, hover on `m` shows `Def`. F12 on `name` also works in `@type.methods.map(&.name)`. A variable assigned from `@type.methods.first` keeps the type `Def | NilLiteral`.

For optional macro values, completion includes the methods available when a value is present. Check for `nil` before relying on those methods. Microlite cannot always infer the concrete node passed by a caller.

The [Rust interpreter](src/macros/mod.rs) runs in the native server and the VS Code WASM worker. Edit a macro definition, its arguments or the surrounding code and query the result immediately, including across open files and inside uncalled methods. No compiler, save, entrypoint or feature switch is required. Normal require resolution and configured flags still determine which declarations are visible. See the [editor example](extension/README.md#macros-and-blocks).

Tree-sitter parses the template and arguments. The interpreter binds syntax values, evaluates control flow and reflects on the current declaration index. Macro ranges work as slices, including `name[1..-1]`, and are enumerated on demand. The normal parser reads the emitted Crystal fragment. Verbatim declarations in a selected guard retain their source locations. Other generated declarations point back to the invocation. Expressions use the caller’s locals. Generated definitions support navigation, signatures and completion. Rename declines edits to generated declarations.

A `method_added` hook sees the name, signature, visibility and annotations of each newly indexed instance method. It can generate additional methods, including after an unsaved edit. Microlite limits hook dispatch and skips recursive notifications. Hooks cannot inspect arbitrary method bodies. When a file interleaves declarations and imports, hook order across files can differ from Crystal’s.

Microlite follows `super`, including implicit argument forwarding, and can infer results and block inputs through methods that forward their arguments unchanged. This includes many uses of Crystal’s `delegate`. When ordinary lookup fails, a `method_missing` macro can inspect the call and emit a body or a matching definition. Go to Definition opens the responsible hook or its generating invocation, including `forward_missing_to`. Chained calls use the inferred result. Microlite keeps dynamic calls out of rename and does not invent a completion list for arbitrary names.

The worker has no filesystem, process or environment access. Unsupported operations such as `run`, shell commands and file reads leave the expansion unknown. Macro evaluation is bounded to 8,192 steps and 64 KiB of output per invocation, with limits on recursion, collection sizes, regex patterns and total program output. This is a subset of Crystal’s macro language. Examples of gaps include compiler-only type specializations, PCRE lookaround, and arbitrary assignment effects on the caller’s locals. No generated fragment can add a project import.

## Optional compiler reflection

For an unpinned entrypoint in a **trusted** project, run `microlite --stdio --macros` to include declarations generated by the installed Crystal compiler. This executes project macros after indexing and on save. The plain `microlite --stdio`, `inspect` and MCP commands never run a project build. VS Code uses the existing trusted local save check. See the [example and limitations](extension/README.md#macros-and-blocks).

The host feeds the saved entrypoint and a [reflection hook](extension/expansions.cr) to Crystal on stdin. The real entrypoint path, configured flags and SDK are preserved. The hook reads generated methods and literal constants from the compiler after top-level expansion. The shared [Rust index](src/index/expansions.rs) parses those declarations as Crystal and anchors them in the file that invoked the macro. No queries need to invoke Crystal. A new build supersedes previous results for that workspace. Disk changes invalidate the snapshot. Microlite can reuse a saved declaration while the text through the end of the invocation is unchanged. Editing a file that supplies macro definitions suspends the project’s saved overlay while the buffer differs from disk. Live Rust expansion continues.

Compiler output is bounded to 4 MiB and 32,768 records. The collector traverses up to 16 namespace levels. Native reflection times out after 60 seconds. VS Code retries an ordinary check if the reflection code itself produces diagnostics. Missing compiler results leave live Rust expansion available.

## Coding agents

Run `microlite --mcp [ROOT]` over stdio. The root defaults to the working directory. For example, use this configuration with a client that reads `mcpServers`.

```json
{
  "mcpServers": {
    "microlite": { "command": "microlite", "args": ["--mcp", "/absolute/path/to/project"] }
  }
}
```

The eight read-only tools are `definition`, `hover`, `completion`, `references`, `signature_help`, `symbols`, `inlay_hints` and `diagnostics`. Pass a project-relative `.cr` or `.ecr` path. Cursor tools also take a one-based line and UTF-16 column. Responses use zero-based LSP coordinates. Tools read saved files, reject symlink paths and never start a build.

## Live diagnostics and quick fixes

While you edit Crystal or ECR, Microlite checks the current buffer for syntax errors, incomplete expressions, unclosed tags and duplicate names. In VS Code these appear in **Problems** after a short pause. Try typing `foo(1` and open **Quick Fix** to insert the missing delimiter. Microlite checks the proposed edit against the current buffer before offering it. Compiler diagnostics from saved files are tracked separately.

## References and rename

Native clients can supply a `workDoneToken` on reference requests to show progress, including the initial program analysis. The VS Code extension shows a status bar message when a search takes more than 150 ms.

Use **Shift+F12** to find uses across workspace files, including embedded Crystal in ECR. For a declaration like `class Catalog::Book`, a rename on `Book` preserves the namespace and refuses to split a reopened type. Microlite resolves each occurrence against its declaration and prefers unsaved text. Results can be partial where types or macro expansions are unknown.

After indexing, use **F2** on a local variable, parameter, method or constant. Renaming a method parameter preserves its external named-argument label. Microlite refuses edits when it detects ambiguous uses, unsafe overrides, conflicts, generated declarations or targets outside the workspace. Review the preview before applying a project-wide change. Dynamic references and generated code can escape static analysis.

## Highlighting and formatting

The VS Code extension includes Crystal, ECR, Slang and Markdown fence grammars. Crystal syntax highlighting uses the unmodified TextMate grammar from [vscode-crystal-lang 0.10.0-alpha15](extension/THIRD_PARTY_NOTICES.md#crystal-textmate-grammar). The [extension guide](extension/README.md#formatting) covers optional format on save.

## Build checks on save

With Crystal on PATH, trusted local VS Code workspaces check saved Crystal and ECR files using `crystal build --no-codegen`. Checks use the active entrypoint and its custom flags. Crystal supplies platform flags such as `unix` and `darwin` itself. The compiler can **run compile-time macros**. Set `"microlite.checkOnSave": false` to opt out. See [target selection and diagnostics](extension/README.md#build-checks-on-save).

## Project settings

Open the project root. For navigation, Microlite tries `src/entrypoint.cr`, `src/main.cr`, `src/<folder-name>.cr` and `main.cr` in order. It uses the first program whose relative requires reach the open file. Otherwise it follows the file's own requires. Files from unrelated programs and specs stay separate.

Put `.microlite.json` in each workspace folder. Give each entrypoint a unique name to analyze the same source under different Crystal versions. The [Ameba example](examples/ameba/.microlite.json) covers its CLI and schema builder. For just the two CLI versions on either side of the `1.23.0-dev` guard, use the following settings.

```json
{
  "entrypoints": [
    { "name": "stable", "path": "src/cli.cr", "crystalVersion": "1.22.3", "flags": [] },
    { "name": "next", "path": "src/cli.cr", "crystalVersion": "1.23.0-dev", "flags": ["preview"] }
  ],
  "activeEntrypoint": "stable"
}
```

Run **Microlite: Select Entrypoint** in VS Code to switch programs without saving your buffers. The choice lasts for the current window and leaves the JSON file unchanged. Editing the JSON itself requires a window reload or server restart. VS Code pauses build checks for that folder until reload.

* `entrypoints` replaces the old top-level `entrypoint`, `flags` and `crystalVersion` settings. Each entry needs a workspace-relative `path`. Its `name` defaults to that path. Without `activeEntrypoint`, the first entry is active. Omit the entire list for automatic discovery.
* `crystalVersion` sets `Crystal::VERSION` in the live interpreter. Use a full semantic version, including a prerelease suffix if needed. The default is `1.22.3`, matching the bundled SDK. For example, `compare_versions(Crystal::VERSION, "1.23.0-dev") >= 0` selects only the `next` entry’s newer code in this example.
* `flags` accepts names or `name=value` strings without `-D`. Missing flags are false, including platform flags. Conditions can combine literal version comparisons and `flag?` checks with `!`, `&&`, `||` and parentheses. Microlite follows literal requires in the selected arm and resolves calls inside ordinary guarded Crystal code. Dynamic imports and mixed template splices can remain unresolved.
* `stdlibPath` stays at the top level. It can point to a Crystal source directory containing `string.cr` using an absolute or folder-relative path. One source tree serves the session. The first configured folder wins.

A pin controls analysis only. It does not install or switch compilers or change the SDK sources. Save checks use the installed Crystal compiler with the selected path and custom flags. Pinned programs skip compiler reflection so a different installed version cannot add declarations from the wrong branch.

Native clients can set `initializationOptions.activeEntrypoint` or send the request `microlite/selectEntrypoint` with `{"rootUri":"file:///project","name":"next"}`. A successful request returns `true`. An unknown name leaves the previous selection intact. `inspect` and MCP start from the folder’s configured selection.

The native server and trusted local VS Code sessions use an explicit `stdlibPath` or `MICROLITE_STDLIB_PATH` first. For automatic discovery they check absolute `CRYSTAL_PATH` entries, the active compiler's `crystal env CRYSTAL_PATH` result and common installation directories. The environment query is time-limited and skips project executables. It does not compile the project. Web, remote and untrusted extension sessions never spawn a compiler.

## Standard library

VS Code shows **Microlite · Indexing…** in the status bar during the initial scan. Hover for separate workspace and standard library counts. Once both file totals are known, the status bar shows a percentage. Native clients that support LSP work progress receive file counts as Microlite discovers files.

Microlite indexes every `.cr` source in the selected Crystal installation, including nested modules, platform bindings and compiler sources. VS Code falls back to a bundled copy of Crystal 1.22.3 with 1,646 sources. Untrusted workspaces always use that copy. The prelude and common types load first. Other results become available as background indexing progresses.

The prelude supplies types such as `String` and `Deque`. Add `require "http/client"` or `require "json"` to bring optional APIs into scope. Completion inside a require string searches the whole index. F12 opens the matching source in that same installation. Local shards take precedence.

For paths such as `c/string`, Microlite uses the project's architecture and platform flags, falling back to the desktop host. Specify `musl` for a musl target on a GNU/Linux host. This lookup leaves the configured analysis flags and compiler arguments unchanged.

## Requires and templates

* Inside `require "..."`, completion and F12 use the same resolver. Local files use `./` or `../`. A file at `lib/widgets/src/parser.cr` can be imported as `widgets/parser`. Microlite suggests files it can resolve from indexed buffers, the project's `lib` directory and the selected standard library. It does not index every directory on a custom compiler search path.
* Open a `.ecr` or `.html.ecr` file to use completion, hover, F12, signatures, type and argument hints and symbols in embedded Crystal. Control and output tags share scope, including across markup on the same line. HTML, escaped tags and ECR comments are ignored.
* Microlite follows `ECR.render`, `ECR.embed`, `ECR.def_to_s` and macro wrappers in the selected program. Templates inherit the receiver and variables visible at the insertion point, including block parameters and narrowing. F12 can show several callers. Member completion keeps only names shared by those callers. In layouts, `yield` uses the declared block result or infers it from matching blocks in the active program, including unsaved callers in other files. F12 jumps to those blocks. If the search exceeds 64 candidate files or 64 block calls, only an explicit result type remains available.
* Paths relative to the project root or `#{__DIR__}` take precedence. When there is no precise match, Microlite can still use an unresolved render helper or a matching path suffix. For other template extensions, set `"files.associations": {"**/views/*.html": "html.ecr"}` in VS Code.
* If a macro inserts generated Crystal with `{{ read_file(path).id }}`, Microlite can follow balanced Crystal location markers in an already indexed file back to the original template. Hover, completion, hints and navigation use the unsaved template. A leading `~` marks partial type information because a generator may rewrite the code. Microlite never reads a file on a macro’s behalf or runs a generator while editing. Missing markers, dynamic paths and unsupported macro operations can leave the caller unknown.

## Type inference

Microlite infers each method from its declaration and body. Adding or deleting callers does not change the types inside it. For example, an untyped `identity(x)` that returns `x` keeps `x` open. Each call binds its own arguments, so `identity(1)` returns `Int32` and `identity("abc")` returns `String`. A parameter passed unconditionally to a method that requires a `Writer` can get a partial hint of `: ~Writer` even if nobody calls the enclosing method.

Microlite also collects the operations required by an untyped receiver. For example, `json.object { json.field("id", 1) }` requires the same value to support a block-taking `object` and a two-argument `field`. When `JSON::Builder` is the only visible match, Microlite suggests `~JSON::Builder`. The `~` leaves room for implementations outside the indexed program.

The search uses public instance methods, inherited methods and mixins from the current imports. A direct copy keeps the requirements of the original value until reassignment. Conflicting uses, unrelated matches and large searches can leave the receiver unknown. If several receivers share the same method, navigation can still reach its declaration. Readers that return different applications of the same generic can preserve those alternatives, including uncertainty about the element type. Rename always rechecks the code without these guesses.

Go to Implementation can return several [structural matches](tests/structural_implementation.rs) even when Go to Definition has no unique answer. The search uses operations on the same binding, typed arguments it flows into and branch guards. It works in uncalled methods and never samples callers. Results are limited to visible declarations and can be incomplete when an operation exceeds the analysis budget or a macro cannot be expanded.

The solver follows one unambiguous call to a helper in the same file. It checks operations on individual block parameters, including destructured pairs and nested blocks. For example, `table.each { |key, value| value.changed? }` constrains the second input. An unrelated implementation of `each` can still make the table type ambiguous. See the [navigation and latency measurements](bench/structural.md) for real examples and remaining limits.

Hover, navigation and hints request expression types on demand. Microlite keeps a bounded cache for the active Crystal tree and clears it when documents or project inputs change. Indexed method summaries live with their source files. Recursive summaries use reachable exits to refine the result within a work limit.

For union arguments, [CrabSAT](https://crates.io/crates/crabsat) checks which overloads can win and whether any argument combination is uncovered. Microlite computes Crystal restrictions and precedence in Rust, then queries one formula per call under different assumptions. This avoids enumerating the product of all union members. Simple concrete calls skip the SAT solver. A missing alternative contributes `_`, preserving the known results. Complex calls can still exceed the analysis budget.

## How it works

* The pinned [Crystal grammar](grammar/README.md) generates a C parser in Cargo's build directory. Each open file retains a tree. A text update becomes one UTF-8 edit and an incremental parse. Microlite rebuilds the changed file's index and discards closed files' trees. It retains workspace source text for references and rename, using indexed token positions to find candidate files. References can skip unrelated methods in closed Crystal files and rule out unrelated class calls using the current imports. For at least 24 candidate files, native reference searches can use up to four threads. WASM and rename stay single-threaded. When inference needs a skipped body, Microlite reparses the full source. Rename always uses full trees. Calls resolving to the same targets can share reference results until a workspace change. Up to 32 entries share a 2 MiB budget. Rename rechecks the workspace.
* Requests walk relative requires in the selected program, including `/*` and `/**`. Open documents override disk entries. Background discovery stops at 10,000 Crystal files. Results can be partial while indexing. Each request reuses resolved paths and inheritance chains. For repeated lookups in a large scope, Microlite records which files contribute to each type, preserving require order. The next request starts with the current documents.
* Definition, hover, documented completion, signature help, type and argument hints and document symbols use declarations and lexical scope. Simple type queries follow annotations, assignments, constructor calls, literals, includes, inheritance and methods returning a parameter or `self`. When compatible ancestor signatures agree on a type for an untyped parameter, Microlite can show it in a partial type such as `~String`. Factory methods can delegate to `new` and retain the receiving subclass or generic arguments. Overload selection uses the types of literals and variables, generic restrictions, block presence and the assigned value of an indexed write. For overloaded methods, literal symbols can match enum members after direct matches. Microlite recognizes core getter, setter and property macros, including their predicate and bang variants. Ambiguous results can remain unknown. A syntax error can retain usable parameters and statements.
* Microlite follows typed parameters and return types in Crystal `fun` declarations. Unnamed foreign arguments retain their positions in signature help. The expressions `sizeof`, `instance_sizeof`, `alignof`, `instance_alignof` and `offsetof` return `Int32`.
* Type hints appear at unannotated method returns, method and block parameters, and the first binding of variables, fields and constants. Inference follows defaults, local expressions and indexed declarations, including inherited helpers in other files. A standalone `: _` means that Microlite could not infer a type. Call-site argument names remain a separate hint kind.
* Rendered ECR keeps generic arguments and nilability. An integer index on `Array(String?)` yields `String?`, while a range yields `Array(String?)`. Generic aliases retain their type arguments. The shorthand types `T*` and `T[N]` resolve through `Pointer(T)` and `StaticArray(T, N)`. Microlite handles standard `record` fields, scoped `forall` variables across arguments, blocks and results, mapped getters such as `rows.map(&.size)`, explicit blocks and tuple destructuring. Captured parameters can use defaults and narrow inside nil guards. It leaves more complex generic calls unresolved.
* Enum predicates such as `status.not_found?` navigate to the matching member. An explicit implementation takes precedence. Enum values and their types inherit methods from `Enum` even with an explicit integer backing type. Numeric lookup follows Crystal's built-in integer and float inheritance. Argument types distinguish `n.round` from `n.round(2)`. For conversions and binary operators generated from literal loops, F12 selects the SDK table key or the original operator declaration.
* Microlite combines reachable returns, fallthrough values, rescue arms and local writes across branches. A method that returns `1` on one path and `""` on another shows `: Int32 | String`, even with no callers. If one path returns `1` and another is unresolved, the default hint is `: ~Int32`. A suffix like `Int32?` means that the value can be nil.
* Truthiness, `nil?`, `is_a?`, `responds_to?`, `case`, loop conditions and early exits can narrow a union. Positive type guards can also refine an unknown local or a base type. Microlite follows lazy field assignments such as `@value ||= build` and simple calls on fields in closed files. Completion offers methods shared by the known members. Navigation retains distinct definitions and chained calls combine their results. Large methods, complex generic constraints and incomplete code can still produce partial results.
* Mixed literals keep their type arguments. For example, `[1, "x"]` gives `Array(Int32 | String)`, while choosing between `[1]` and `["x"]` gives `Array(Int32) | Array(String)`. Block parameters use the selected method's restriction or values passed to `yield`, including assignments reaching a yielded local. Tuple elements retain separate types even if one is unknown. Microlite can unpack tuples, track variadic arguments through `yield *args`, infer `Enumerable#zip` and `zip?` with or without a block, infer results from `next` and `break`, and follow the standard String and JSON builders.
* The interpreter supports positional and named arguments, defaults, splats, block syntax, yields, compile-time branches, loops, collection operations, type and annotation reflection, and nested declarations. It handles `included`, `extended`, `inherited` and `finished` hooks. Direct indexing retains precise source locations for accessors, records and simple literal loops. Block wrappers can expose local types and forwarded block parameters when the evidence agrees.
* The extension reads files through VS Code and sends text to a dedicated WASM worker. The native host reads files and speaks JSON-RPC over stdio. Interactive analysis runs without executing project code.

This is an early preview. General macro expansion, type inference and overload resolution remain partial.

## Build

Use Rust with edition 2024 support, a C compiler, Node.js and tree-sitter CLI 0.27.2. The Rust dependencies are locked in `Cargo.lock`.

```sh
cargo build --locked --release --bin microlite
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

For the extension, use LLVM with WebAssembly support (`clang` and `llvm-ar`) and a [WASI SDK](https://github.com/WebAssembly/wasi-sdk/releases/tag/wasi-sdk-35) sysroot. Set `WASI_SYSROOT` to the directory containing `include` and `lib`. The build script accepts `CC_wasm32_wasip1` and `AR_wasm32_wasip1` for toolchain overrides.

```sh
rustup target add wasm32-wasip1
WASI_SYSROOT=/path/to/wasi-sdk/share/wasi-sysroot ./wasm.sh
node bundle-stdlib.mjs /path/to/crystal-1.22.3
MICROLITE="$PWD/target/release/microlite" node --test extension/test/*.mjs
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
| [Requires](tests/requires.rs) | A suggested path fails to resolve, a link targets the wrong shard or branch, or its range includes the quotes. |
| [ECR](tests/ecr.rs) | Coordinate drift, treating markup as code, stale renderer bindings and ambiguous template callers. |
| [Call sites](tests/parameters.rs) | Wrong overload, parameter label, active argument, documentation, or placement around nested calls and incomplete argument lists. |
| [Bindings](tests/type_hints.rs), [parameters](tests/param_types.rs) and [returns](tests/return_hints.rs) | Missing or duplicate labels, an inferred annotation over an explicit one, wrong UTF-16 offsets, or an unresolved path shown as a certain type. |
| [Generic methods](tests/forall.rs) and [records](tests/records.rs) | Lost or unbound type parameters, wrong generated member signatures or navigation away from the original field. |
| [Enum predicates](tests/enum_predicates.rs), [numbers](tests/numbers.rs) and [conversions](tests/conversions.rs) | Incorrect predicate spellings or locations, inherited overload selection, missing numeric types after arithmetic, or invented conversion targets. |
| [Blocks](tests/blocks.rs), [macros](tests/macros.rs), [unconditional declarations](tests/macro_begin.rs) and [literal loops](tests/macro_loops.rs) | Wrong block parameter type, leaked locals, cycles in macro forwarding, generated type names and incorrect source positions. |
| [Method contracts](tests/contracts.rs), [generic bindings](tests/forall_contracts.rs) and [flow constraints](tests/flow_constraints.rs) | Caller-dependent declarations, stale types after edits, leaking free variables and lost guard information. |
| [Union dispatch](tests/sat_dispatch.rs) and [solver checks](src/parameters/coverage.rs) | Impossible winners, missing combinations, lost fallback bindings and disagreement with exhaustive selection on small inputs. |
| [Union returns](tests/union_returns.rs), [guards](tests/union_guards.rs) and [collections](tests/union_collections.rs) | Lost alternatives, accidental widening after a guard, or discarded generic arguments and unknowns. |
| [Conditions](tests/conditions.rs), [collections](tests/collections.rs) and [returns](tests/returns.rs) | Short-circuit visibility, nullable locals, hash defaults, indexed reads, inherited return types and ambiguous branches. |
| [Project configuration](tests/project.rs) and [entrypoints](tests/entrypoints.rs) | Wrong version or flag guard, stale results after switching targets or treating dynamic macro bodies as literal imports. |
| [Workspace search](tests/workspace_symbols.rs) | Missing overloads, stale disk results, incorrect spelling or an exact match lost to the result limit. |
| [Type definition](tests/type_definition.rs) | Jumping to the binding instead of its type, losing known union members or selecting an unrelated overload. |
| [Folding and selection](tests/ranges.rs) | Crossing folds, broken parent chains, invalid UTF-16 positions or exposed ECR separators. |
| [Automatic end](tests/auto_end.rs) | Closing an incomplete header, moving a sibling into the block or duplicating a closer. |
| [Document symbols](tests/symbols.rs) | Wrong owner, kind, signature, ordering, name selection or enclosing range. Includes FFI, macros, generics and broken declarations. |
| [Live declarations](tests/live_macros.rs), [expression macros](tests/macro_expressions.rs) and [WASM edits](extension/test/worker.mjs) | Unsaved cross-file edits, block syntax, reflective hooks, stale generated names, unsupported operations and target isolation. |
| [Method hooks](tests/macro_hooks.rs), [dynamic calls](tests/method_missing.rs) and [forwarders](tests/forwarding.rs) | Wrong trigger order, recursion, leaked caller bindings, overload selection, unsaved edits and block forwarding. |
| [Ancestor lookup](tests/super_calls.rs) and [parameter evidence](tests/parameter_evidence.rs) | Implicit or explicit arguments to `super`, inherited union restrictions and distinct overloads in uncalled code. |
| [Compiler expansions](tests/expansions.rs) | Wrong source or owner, stale compiler output, duplicate types, unsafe generated rename and losing completion while typing after a macro call. |
| [References](tests/references.rs) and [rename](tests/rename_safety.rs) | Shadowing, cross-file edits, changed overlays, conflicting declarations and unsafe overrides. |
| [Live analysis](tests/diagnostics.rs) and [MCP](tests/mcp.rs) | Invalid edit ranges, incomplete documents, read-only tools and workspace boundaries. |
| [Native process](tests/stdio.rs) | Divergence between inspect and stdio, stale files or overlays, workspace leakage, protocol and lifecycle errors. |
| [Host parity](extension/test/parity.mjs) and [worker](extension/test/worker.mjs) | Disagreement across native stdio and WASM, including a real worker, Unicode, unsaved edits and full standard library navigation. Set `MICROLITE` as above to enable the native comparisons. |
| [TextMate highlighting](extension/test/syntax.mjs) | Tests check the upstream file digest, representative scopes and embedded languages, then scan every bundled Crystal file for changes in end-of-file scopes. Install the optional test dependencies described in the test file. |
| [Provider bridge](extension/test/providers.mjs) | Late, cancelled or misrouted responses, out-of-order disk reads, save and close races, worker failure, or broken browser messaging under a Node shim. |
| [Save checks](extension/test/checks.mjs) and [compiler process](extension/test/build-process.mjs) | Wrong target or flags, stale diagnostics, misplaced errors in ECR or Unicode text, or runaway child processes. |
| [VS Code](extension/test/editor.cjs) | Wrong results in an isolated desktop extension host, including completion ranges, unsaved edits and compiler errors that should appear and clear on save. Set `MICROLITE_EXTENSION` to the extracted VSIX's `extension` directory to test the packaged files. |

For a read-only check against local Crystal and Ameba checkouts, build the WASM module and run the command below. The two paths are repository roots. The test verifies the names and ranges of every emitted symbol and follows a known call in each repository through an in-memory rename and discard. If an upstream anchor moves, check the new declaration before changing the expectation.

```sh
node tests/projects.mjs ../crystal ../ameba
```

## Measure

See the [0.22.0 checks](bench/0.22.0.md) and the [0.21.1 goals and comparison](bench/0.21.1.md) for definition coverage, unsaved edits and remaining gaps. The [comparison guide](bench/README.md) covers compiler-derived definition targets, uncalled code, paired requests during builds and repeated edit/save cycles.

`bench.mjs` indexes a directory and times three queries at one position in the WASM module. Give it the first character of a method name. These examples assume sibling checkouts of Ameba and Crystal. Check the source positions if the files have changed.

```sh
node bench.mjs ../ameba src/ameba.cr:36:24
node bench.mjs ../crystal/src compiler/crystal.cr:15:18
```

Each figure covers 100 warm calls after 10 warmups, including JSON transport into WASM. Inspect the printed sample answers alongside timings. These measurements exclude worker scheduling and editor overhead. The indexed file count includes files outside the require graph.
