# Microlite features and release notes

**Microlite 0.45.0 · December 21, 2026**

This page lists recent changes, newest first, followed by an [overview of features and limits](#feature-overview). See the [reference](docs/reference.md) for how to use each feature.

## Changes in 0.45.0

- Go to Definition follows backtick references in Crystal comments, including `Array#sort_by`, `Comparable#<=>` and `#unstable_sort_by(&block : T -> _)`. Place the cursor anywhere inside the reference to see matching overloads.
- Without configured entrypoints, Microlite follows `require` statements to find the programs that load each file. Navigation can find definitions in several programs. Find References checks callers across programs, and Rename checks that shared uses agree. Each shard’s specs form one suite for live analysis.
- Reopening a workspace reuses saved declarations, reference locations and macro expansions. Microlite checks the files on disk and updates changed entries. VS Code ships a prebuilt standard library index and saves project snapshots in trusted workspaces. [Cache locations and contents](https://github.com/nobodywasishere/microlite/blob/v0.45.0/docs/reference.md#workspace-index-cache)
- A new `unresolved-type` warning flags a named parameter, return or variable type when no known entrypoint can resolve it. Microlite skips the warning when imports, macro effects or different target flags leave the answer uncertain.
- Hover and navigation resolve types inherited from superclasses and included modules. Inference follows array element types through block results, lazy field initialization and assignments interrupted by exceptions. Arrow types such as `Int32 -> String` offer `Proc` methods.
- Automatic block closing on Enter now uses the standard LSP `textDocument/onTypeFormatting` request. Clients using `microlite/autoEnd` should switch to it. The VS Code setting remains `microlite.autoEnd`.
- The updated Crystal parser handles more incomplete method signatures and calls while typing. Superseded requests can stop macro expansion, and VS Code waits for a pause in typing before requesting inlay hints.

## Changes in 0.44.1

- Go to Definition retries forwarded calls when an earlier request hit the inference limit. A partial result from that request could previously hide a valid destination.
- Hover and navigation can infer the element type when a local helper iterates over a property such as `node.elements`. They also follow casts in shorthand blocks. For example, `location.try(&.filename.as?(String))` keeps its `String?` result even when the file defining the method is closed.
- Editor requests reuse the import graph they checked at the start of the query. Editing a method body skips repeated checks for macros that read unchanged fields.

## Changes in 0.44.0

- Hover, navigation and completion can answer while the workspace and standard library are still loading. Completion lists stay marked incomplete during indexing. Rename waits for the initial scan so it can find references in other files.
- Editing a method body can now reuse declarations and query results elsewhere in the project. When Microlite cannot determine which declarations a change affects, it rebuilds the index or discards the affected results. Switching between files that require different parts of the standard library avoids repeated indexing.
- Incremental parsing follows heredoc continuations and repeated delimiters. Diagnostics for unfinished arrays, hashes and proc literals now use the parsed tokens, so comments and strings no longer trigger those checks.
- Hover and inlay hints infer more types from generic constructors, splats, tuple destructuring, method pointers and captured blocks. A forwarded block keeps its declared result type. Callable aliases such as `Int32 -> String` match the equivalent `Proc(Int32, String)`.
- Microlite infers `String` for `__FILE__` and `__DIR__`, and `Int32` for `__LINE__` and the `__END_LINE__` parameter default.
- Calls to Crystal `lib` functions check argument conversions, including `to_unsafe`, callbacks and `out` pointers. Hover also follows C struct and union fields and external variables.

## Changes in 0.43.0

- Each release includes prebuilt `microlite` executables for Apple silicon macOS, Linux on x64 and arm64 (glibc 2.28 or newer) and Windows on x64. The Crystal extension for Zed can download them. The [editor guide](docs/editors.md) explains how to enable Microlite in Zed, lists the Zed equivalents of the VS Code settings and shows how to allow trusted generators.
- The native server watches `.cr`, `.ecr` and `shard.yml` files, so installing, upgrading or removing a shard updates the index without reopening files. It logs startup and indexing status to stderr.
- Method completions show the declaring type in the format the API docs use, such as `App::Actions#execute(job : Job) : Bool` and `Store.open(path : String) : Store`. Constructors appear as `Store.new(…)`. VS Code also shows the declaring type to the right of each suggestion.
- When a value's type is completely unknown, typing a dot offers public `Object` methods. As you type a name, up to 100 methods from the indexed program appear, marked "Possible match". They don't affect type inference.
- Methods brought in by a top-level `include`, such as spec helpers, work with completion, hover and Go to Definition.
- A type hint shows only `:` when the initializer already shows the type, as in `job = Job.new`, `names = [] of String`, `user = User.from_json(text)` or `opts = {retries: 3}`. This applies to locals, instance and class variables and constants.
- Named tuples appear as `NamedTuple` in hints, including inside other types, such as `Array(NamedTuple)` or `NamedTuple?`. Hover still shows every key.
- `initialize` methods no longer get a return type hint. A single string that labels a block, as in `task "build" do`, no longer gets a parameter hint.
- A `forall` method that returns `value.as(P)`, such as `def [](key : String, kind : P.class) forall P`, returns the type passed at each call.
- A factory in an extended module that calls `new` returns the receiving subclass. With `class Config < Base` and `Base` extending the module, `Config.load` is a `Config`.
- In macros, a splice ending in `stringify` has type `String` even when the command output is unknown, as in ``VERSION = {{ `shards version`.chomp.stringify }}``. Collection blocks destructure nested parameters, as in `reject { |(key, _)| … }`. A nilable type argument such as `as: String?` expands to `::Union(String, ::Nil)`, as in Crystal.

## Changes in 0.42.3

- The Marketplace page is a short overview with getting started steps, settings and caveats. The full guide moved to [docs/vscode.md](docs/vscode.md).

## Changes in 0.42.2

- Template text with combining accents, such as `é` written as `e` plus U+0301, expands exactly as Crystal's ECR processor writes it. Before, a server built with Rust 1.100 or later escaped the accent.
- Building from source on Windows finds the tree-sitter CLI installed with npm.
- The Marketplace listing has an icon, a preview badge and links to the repository and issue tracker.

## Changes in 0.42.1

- Crystal inside ECR and Slang templates is highlighted even when no `.cr` file has been opened in the window yet.
- ECR highlighting follows Crystal's ECR lexer. A tag ends at the first `%>`, `<%%` and `<%-%` are literal escapes, and `<%-=` trims and outputs. Multi-line tags keep their Crystal highlighting.
- Slang and Markdown fences use the grammars from the Crystal extension for VS Code, so Slang files get its filters and attribute syntax.
- In Crystal, `pointerof`, `sizeof`, `typeof`, `alignof` and `yield` stay keywords inside call arguments, and `T.class` highlights as a metaclass. Code after a heredoc marker on the same line, such as `query(<<-SQL, as: Int64)`, highlights as Crystal, and a heredoc ends only at a terminator alone on its line.

## Changes in 0.42.0

- VS Code pairs brackets and quotes, indents Crystal blocks and aligns branches such as `else` and `rescue`. Automatic insertion of `end` remains optional.
- Double-clicking selects the whole name in `@user`, `empty?`, `save!` and `Foo::Bar`. [Toggle Line Comment](docs/vscode.md#navigation-and-editing) uses the appropriate syntax in Crystal, ECR and Slang.
- Rename Symbol and Find References narrow the search for local variables and parameters to the relevant scopes and templates. Rename still checks for shadowing and conflicts in captured variables.
- Editing a method signature reuses macro expansions that did not inspect the changed information. Macros that inspect method names, arguments or block support still update as you type.
- Hover responds faster on untyped parameters in large methods. Microlite reuses earlier checks within each request and still infers types without relying on callers.

The [release benchmark](bench/phase-baseline.md#0410-to-0420) matched all 30,636 definition responses from 0.41.0 and passed all 20 timing checks. The largest slowdown was the 95th percentile for Go to Definition after saving, from 36.3 to 39.4 ms.

## Changes in 0.41.0

- When you type `if q.` above an existing statement, Microlite flags the missing method name and offers completions for `q`. Choosing a method clears the error. Valid multiline calls still work.
- Go to Definition follows more field initializers, generic blocks, splat parameters and class guards involving modules. All nine previous regressions are fixed.
- Find References uses the same overload selection as Go to Definition. The compiler replay found 355 more uses of generated methods. Rename still declines ambiguous edits.
- Missing-method diagnostics now cover more parameters with explicit struct or enum types and variadic arguments. They stay quiet if a reassignment or incomplete program leaves the receiver uncertain.
- Inlay hints stay visible while Microlite computes replacements.
- Completion hides file-private helpers from other files and internal `# :nodoc:` members from other shards. A shard reopening a type still sees its own definitions and overrides.
- Editing a macro block can reuse earlier expansions and skip downstream work when the regenerated declarations agree.
- Interactive queries take priority over queued searches and diagnostics. Long searches can stop on cancellation.
- VS Code retries navigation once when a dependency or compiler expansion changes during the lookup. It skips stale destinations while a file reloads from disk.

**Measured tradeoffs.** In the 0.41.0 replay, exact definitions rose from 4,690 to 4,784 out of 5,120 WASM calls. Two previously exact jumps in an untyped HTTP helper became unknown. Median peak server memory fell from 215 to 198 MiB. Six of 20 latency comparisons exceeded the 15% limit, including median completion on incomplete lines (2.76 to 3.94 ms) and median references (14.73 to 18.42 ms).

## Changes in 0.40.0

- Microlite reuses inherited macro expansions when you type `.` inside a method. In three paired replays on a large Crystal project, the WASM engine’s median time to process the edit and return completions fell from 824 to 9.5 ms after the dot and from 828 to 8.2 ms after the first letter.
- Editing a superclass or its macro still updates generated methods. An incomplete superclass no longer supplies stale suggestions.

## Changes in 0.39.0

- Standalone scripts, library files and specs outside the active program use their own imports and the prelude. With complete imports, Microlite can flag `foo.meow` after either `foo = 1` or `foo : Int32 = 1`.
- Reassignments, nested writes and `out` arguments invalidate stale type evidence. After an indented paste, live diagnostics prioritize the first pasted token.
- Hover infers more unannotated returns, including `group_by : Hash(U, Array(T))`. More standard library results resolve on the first query, including `String#index` and `String#split` with a block.
- Hovering over an operator such as `||` or `..` shows the expression’s result. Inference also follows compound assignments such as `+=`.

**Known tradeoffs.** In three alternating runs on Kemal with the full standard library, median startup time stayed at 1.55 seconds. Startup memory rose from 104.9 to 107.8 MiB (+2.8%). The compiler comparison found ten newly correct Go to Definition results and nine regressions, including two jumps to unrelated LLVM declarations.

## Changes in 0.38.0

- Hover shows inferred types on constants such as `VERSION : Int32 = 1`. When Microlite knows the binding but cannot infer its type, hover shows `name : _`.
- In a `case` expression, hover and Go to Definition resolve calls such as `when .foo?` against the subject. Typing `when .` offers its members.
- Type inference follows the return type of `Proc#call`, including calls on unions of procs.
- Project queries wait for the initial workspace and standard library scans. An unreadable file no longer leaves navigation waiting indefinitely.

## Changes in 0.37.0

- Saving a file reuses the open buffer’s syntax tree and declaration index when its contents match the disk. In the compiler benchmark, median time to Go to Definition fell 36% after a save and 43% after a revert.

## Changes in 0.36.0

- Fixed a false “Too many positional arguments” error on repeated calls through a deep inheritance chain. When Microlite reaches its lookup limit, it now remembers that an inherited overload may still match.

## Changes in 0.32.0

- Hover keeps a nilable proc grouped. For example, `(Entry -> Int32)?` inside `Data` displays as `(Data::Entry -> Int32)?`. A nilable return still displays as `Data::Entry -> Int32?`.

## Feature overview

| Area | Available | Limits |
| --- | --- | --- |
| Type information | Hover shows signatures, docs and inferred types. Completion follows receivers, paths, literals and `require` targets. Signature help and hints show parameters. | VS Code hints are opt-in. `_` means unknown and `~T` preserves a known alternative. For union receivers, completion offers methods shared by every known member. |
| Live analysis | The native server and WASM worker infer from declarations and bodies, including uncalled methods. They handle unsaved source, macro expressions and Crystal inside ECR. | The live interpreter handles file reads and the SDK ECR generator. Other generators require an authorized local host and Crystal. Shell commands stay unresolved. Computed template paths and multiple insertion contexts can remain ambiguous. [ECR limits](docs/reference.md#requires-and-templates) |
| Highlighting | VS Code uses the bundled TextMate grammars for Crystal, ECR, Slang and Crystal fences in Markdown. | Semantic tokens were deliberately removed in 0.26.0. Only Crystal and ECR receive language providers. Automatic block closing is opt-in for Crystal. The extension ships no snippets. |
| Local desktop | In a trusted folder with Crystal installed, VS Code can format a whole `.cr` buffer, format on save and run cancellable `crystal build --no-codegen` checks for saved Crystal and ECR files. | These are [extension features](docs/vscode.md#build-checks-on-save). Compiler checks can execute project macros. Native `--macros` enables compiler reflection and on-demand generators for unpinned programs. |
| Project selection | [Multiple entrypoints](docs/reference.md#project-settings), flags and Crystal version guards per folder. VS Code can switch entrypoints without saving. | A version pin controls analysis only. Explicit configuration selects one active entrypoint per folder. Each server uses one SDK. Reload after project configuration changes. |
| Sync and indexing | Full-text synchronization uses UTF-16 positions and incremental Tree-sitter edits. VS Code watches project files. Native stdio consumes client file events. Both support multiple initial roots. | No ranged document sync or live root reconfiguration in the engine. Workspace discovery caps at 10,000 files. An incomplete index blocks rename. |
| Responsiveness | Indexing progress, native reference progress and a VS Code status indicator on slow operations. A newer save supersedes the previous build in that folder. | Build cancellation stops the compiler process tree. The native server and hosts with shared memory support [cooperative cancellation](docs/reference.md#cancellation). Other browsers can drop queued work and discard replies. |
| Agents | [Eight read-only MCP tools](docs/reference.md#coding-agents) and a native `inspect` command. | Separate from the LSP provider count. |

## How some features work

- [Workspace search](crates/analysis/src/engine/search.rs) ranks exact, prefix, substring and subsequence matches. Unsaved files replace disk results. It returns up to 256 declarations and excludes generated members and the bundled SDK.
- [Occurrence highlights](crates/ide/src/navigation.rs) use the same binding identity as references and inspect only the current buffer. Unresolved names have no highlights.
- [Folding and selection](crates/syntax/src/ranges.rs) use the open syntax tree even while indexing. Selection expands from the smallest useful node to its parents, with a line fallback in markup.
- [Go to Type Definition](tests/type_definition.rs) follows inferred and declared types, including known members of partial unions. Ordinary definition still goes to the binding or method.
- [Go to Implementation](tests/implementation.rs) finds concrete descendants, types that include a module, overrides and applicable method bodies. For an [untyped receiver](tests/structural_implementation.rs), it checks operations on the same value, typed destinations and guards at the cursor. Several types can lead to one inherited body.
- [Import links](crates/index/src/requires.rs) share the project resolver with completion and definition. A link needs a single destination. F12 offers all matches for wildcard imports.
- [Automatic block closing](crates/syntax/src/auto_end.rs) tries a temporary closing token against the current syntax tree. VS Code applies the edit only if the document and caret still match. Other editors can send `textDocument/onTypeFormatting` after Enter with `ch` set to `"\n"`, the current `textDocument` and `position`, and `options` containing `tabSize` and `insertSpaces`. The response is an array containing one text edit or `null` when no edit applies.
