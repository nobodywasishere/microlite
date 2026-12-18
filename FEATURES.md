# Microlite feature inventory

**Microlite 0.42.0 · December 18, 2026**

Microlite advertises 17 standard LSP providers. Version 0.28.0 added Go to Implementation for types, method declarations and calls, including calls on untyped parameters. The VS Code extension also offers [automatic block closing](extension/README.md#navigation-and-editing) on Enter.

## Changes in 0.42.0

- VS Code pairs brackets and quotes, indents Crystal blocks and aligns branches such as `else` and `rescue`. Automatic insertion of `end` remains optional.
- Double-clicking selects the whole name in `@user`, `empty?`, `save!` and `Foo::Bar`. [Toggle Line Comment](extension/README.md#navigation-and-editing) uses the appropriate syntax in Crystal, ECR and Slang.
- Rename Symbol and Find References narrow the search for local variables and parameters to the relevant scopes and templates. Rename still checks for shadowing and conflicts in captured variables.
- Editing a method signature reuses macro expansions that did not inspect the changed information. Macros that inspect method names, arguments or block support still update as you type.
- Hover responds faster on untyped parameters in large methods. Microlite reuses earlier checks within each request and still infers types without relying on callers.

The [release benchmark](bench/phase-baseline.md#0410-to-0420) matched all 30,636 definition responses from 0.41.0 and passed all 20 timing checks. The largest slowdown was the 95th percentile for Go to Definition after saving, from 36.3 to 39.4 ms.

## Changes in 0.41.0

- When you type `if q.` above an existing statement, Microlite flags the missing method name and offers completions for `q`. Choosing a method clears the error. Valid multiline calls still work.
- Go to Definition follows more field initializers, generic blocks, splat parameters and class guards involving modules. All [nine previous regressions](bench/audit-0.40.0.md) are fixed.
- Find References uses the same overload selection as Go to Definition. The [compiler replay](bench/audit-followup.md) found 355 more uses of generated methods. Rename still declines ambiguous edits.
- Missing-method diagnostics now cover more parameters with explicit struct or enum types and variadic arguments. They stay quiet if a reassignment or incomplete program leaves the receiver uncertain.
- Inlay hints stay visible while Microlite computes replacements.
- Completion hides file-private helpers from other files and internal `# :nodoc:` members from other shards. A shard reopening a type still sees its own definitions and overrides.
- [Editing a macro block](bench/edit-sessions.md) can reuse earlier expansions and skip downstream work when the regenerated declarations agree.
- Interactive queries take priority over queued searches and diagnostics. Long searches can stop on cancellation.
- VS Code retries navigation once when a dependency or compiler expansion changes during the lookup. It skips stale destinations while a file reloads from disk.

**Measured tradeoffs.** In the [0.41.0 replay](bench/phase-baseline.md#0400-to-0410), exact definitions rose from 4,690 to 4,784 out of 5,120 WASM calls. Two previously exact jumps in an untyped HTTP helper became unknown. Median peak server memory fell from 215 to 198 MiB. Six of 20 latency comparisons exceeded the 15% limit, including median completion on incomplete lines (2.76 to 3.94 ms) and median references (14.73 to 18.42 ms).

## Changes in 0.40.0

- Microlite reuses inherited macro expansions when you type `.` inside a method. In three paired replays on a large Crystal project, the WASM engine’s median time to process the edit and return completions fell from 824 to 9.5 ms after the dot and from 828 to 8.2 ms after the first letter.
- Editing a superclass or its macro still updates generated methods. An incomplete superclass no longer supplies stale suggestions.

## Changes in 0.39.0

- Standalone scripts, library files and specs outside the active program use their own imports and the prelude. With complete imports, Microlite can flag `foo.meow` after either `foo = 1` or `foo : Int32 = 1`.
- Reassignments, nested writes and `out` arguments invalidate stale type evidence. After an indented paste, live diagnostics prioritize the first pasted token.
- Hover infers more unannotated returns, including `group_by : Hash(U, Array(T))`. More standard library results resolve on the first query, including `String#index` and `String#split` with a block.
- Hovering over an operator such as `||` or `..` shows the expression’s result. Inference also follows compound assignments such as `+=`.

**Known tradeoffs.** In three alternating runs on Kemal with the full standard library, median startup time stayed at 1.55 seconds. Startup memory rose from 104.9 to 107.8 MiB (+2.8%). The [compiler comparison](bench/phase-baseline.md#0380-to-0390) found ten newly correct Go to Definition results and nine regressions, including two jumps to unrelated LLVM declarations.

## Changes in 0.38.0

- Hover shows inferred types on constants such as `VERSION : Int32 = 1`. When Microlite knows the binding but cannot infer its type, hover shows `name : _`.
- In a `case` expression, hover and Go to Definition resolve calls such as `when .foo?` against the subject. Typing `when .` offers its members.
- Type inference follows the return type of `Proc#call`, including calls on unions of procs.
- Project queries wait for the initial workspace and standard library scans. An unreadable file no longer leaves navigation waiting indefinitely.

## Changes in 0.37.0

- Saving a file reuses the open buffer’s syntax tree and declaration index when its contents match the disk. In the [compiler benchmark](bench/phase-baseline.md#0360-to-0370-with-save-reuse), median time to Go to Definition fell 36% after a save and 43% after a revert.

## Changes in 0.36.0

- Fixed a false “Too many positional arguments” error on repeated calls through a deep inheritance chain. When Microlite reaches its lookup limit, it now remembers that an inherited overload may still match.

## Changes in 0.32.0

- Hover keeps a nilable proc grouped. For example, `(Entry -> Int32)?` inside `Data` displays as `(Data::Entry -> Int32)?`. A nilable return still displays as `Data::Entry -> Int32?`.

## What the servers advertise

The survey queried six local servers over stdio in empty workspaces with the same [initialize request](bench/lsp.mjs). The table covers the 30 non-proposed fields ending in `Provider` in the [LSP 3.17 model](https://github.com/microsoft/lsprotocol/blob/53a0c4910dd052fb6c9b1e35e7aaa170f270ce1b/generator/lsp.json). **Yes** means the server returned `true` or a provider object. A dash means absent or disabled. A provider can cover only part of a feature. The counts measure breadth and give a color picker the same weight as completion.

| LSP feature | Microlite | Crystalline | Lattice | Crystal V2 | Liger | Ameba-LS |
| --- | :---: | :---: | :---: | :---: | :---: | :---: |
| Completion | Yes | Yes | Yes | Yes | Yes | — |
| Hover | Yes | Yes | Yes | Yes | Yes | — |
| Signature help | Yes | Yes | Yes | Yes | Yes | — |
| Inlay hints | Yes | — | Yes | Yes | — | — |
| Go to definition | Yes | Yes | Yes | Yes | Yes | — |
| Go to declaration | — | — | Yes | — | — | — |
| Go to type definition | Yes | — | Yes | Yes | — | — |
| Go to implementation | Yes | — | Yes | — | — | — |
| Find references | Yes | — | Yes | Yes | Yes | — |
| Highlight uses in the file | Yes | Yes | Yes | — | — | — |
| File outline | Yes | Yes | Yes | Yes | Yes | — |
| Workspace symbol search | Yes | Yes | Yes | Yes | Yes | — |
| Document links | Yes | — | Yes | — | — | — |
| Call hierarchy | — | — | Yes | Yes | — | — |
| Type hierarchy | — | — | Yes | — | — | — |
| Rename | Yes | — | Yes | Yes | Yes | — |
| Linked editing | — | — | Yes | — | — | — |
| Code actions | Yes | — | Yes | Yes | — | Yes |
| Pull diagnostics | Yes | — | Yes | — | — | — |
| Format document | — | Yes | Yes | Yes | — | — |
| Format selection | — | Yes | Yes | Yes | — | — |
| Format as you type | — | — | Yes | — | — | — |
| Folding ranges | Yes | Yes | Yes | Yes | — | — |
| Expand selection | Yes | Yes | Yes | — | — | — |
| CodeLens | — | — | Yes | — | — | — |
| Execute server commands | — | — | Yes | — | — | — |
| Semantic tokens | — | Yes | Yes | Yes | — | — |
| Color picker and presentations | — | — | Yes | — | — | — |
| Inline debugger values | — | — | — | — | — | — |
| Cross-project symbol identities | — | — | — | — | — | — |
| **Advertised providers** | **17** | **12** | **28** | **16** | **8** | **1** |

Versions were Microlite 0.28.0, [Crystalline 0.20.0](https://github.com/elbywan/crystalline/tree/v0.20.0), [Lattice 0.8.3](https://codeberg.org/DaZhi-the-Revelator/lattice/src/commit/1a3eb105e1b59f0c7c6227737b4a9dcfea489b47), the local [Crystal V2](https://github.com/skuznetsov/crystal_lsp/tree/5bc7b0c8a1028a568592f36aed07385dd0e48e93) binary, [Liger 0.1.2](https://github.com/nobodywasishere/liger/tree/60aecaa60d00b59dc8809d1bf5f006f9fd56fa8f) and [Ameba-LS 0.2.1-dev](https://github.com/crystal-lang-tools/ameba-ls/tree/ab815324490a8f002a42b5af6cb27c4663e28365). Crystal V2 supplied no version in its reply. Ameba-LS is a companion linter.

To reproduce this comparison, use `connect(root, program, args, {waitMs: 0})` from [bench/lsp.mjs](bench/lsp.mjs) with a fresh directory for each binary. Pass `["--stdio"]` for Microlite and `[]` for the others. Read `client.info.capabilities` before calling `await client.close()`. This captures the initial response. Clients with different capabilities or dynamic registrations may see a different set.

- **Diagnostics.** The table counts pull diagnostics. Crystalline checks on save, Crystal V2 publishes diagnostics and Ameba-LS publishes lint findings. Microlite checks [syntax and local errors](docs/reference.md#live-diagnostics-and-quick-fixes) on unsaved edits. Starting with 0.28.1, the native server publishes diagnostics when a client advertises push support alone. Its quick fixes cover selected syntax problems. Lattice advertises workspace diagnostics and additional rewrite and source actions.
- **Rename.** All four servers that advertise rename support `prepareRename` to validate the target before editing. Microlite can preserve external parameter labels and refuse ambiguous, conflicting or generated targets. References can still be incomplete when a receiver or macro expansion is unresolved. [Rename tests](tests/rename_safety.rs)
- **Granularity.** Lattice routes declaration to its definition handler. Its [on-type formatter](https://codeberg.org/DaZhi-the-Revelator/lattice/src/commit/1a3eb105e1b59f0c7c6227737b4a9dcfea489b47/src/lsp/server/formatting.cr) reindents existing closers. Crystal V2's [range formatter](https://github.com/skuznetsov/crystal_lsp/blob/5bc7b0c8a1028a568592f36aed07385dd0e48e93/src/compiler/lsp/server.cr#L10283-L10299) delegates to whole-document formatting.
- **Other protocol options.** Microlite returns documentation and edits directly. It has no separate item resolution, partial-result streaming, notebook sync or file rename edits for imports. The comparison excludes proposals in this model such as inline completion and multi-range formatting.

## What Microlite users get

| Area | Available | Limits |
| --- | --- | --- |
| Type information | Hover shows signatures, docs and inferred types. Completion follows receivers, paths, literals and `require` targets. Signature help and hints show parameters. | VS Code hints are opt-in. `_` means unknown and `~T` preserves a known alternative. For union receivers, completion offers methods shared by every known member. |
| Live analysis | The native server and WASM worker infer from declarations and bodies, including uncalled methods. They handle unsaved source, macro expressions and Crystal inside ECR. | The live interpreter handles file reads and the SDK ECR generator. Other generators require an authorized local host and Crystal. Shell commands stay unresolved. Computed template paths and multiple insertion contexts can remain ambiguous. [ECR limits](TODO.md) |
| Highlighting | VS Code uses the bundled TextMate grammars for Crystal, ECR, Slang and Crystal fences in Markdown. | Semantic tokens were deliberately removed in 0.26.0. Only Crystal and ECR receive language providers. Automatic block closing is opt-in for Crystal. The extension ships no snippets. |
| Local desktop | In a trusted folder with Crystal installed, VS Code can format a whole `.cr` buffer, format on save and run cancellable `crystal build --no-codegen` checks for saved Crystal and ECR files. | These are [extension features](extension/README.md#build-checks-on-save). Compiler checks can execute project macros. Native `--macros` enables compiler reflection and on-demand generators for unpinned programs. |
| Project selection | [Multiple entrypoints](docs/reference.md#project-settings), flags and Crystal version guards per folder. VS Code can switch entrypoints without saving. | A version pin controls analysis only. One active entrypoint per folder, one SDK per server. Reload after project configuration changes. |
| Sync and indexing | Full-text synchronization uses UTF-16 positions and incremental Tree-sitter edits. VS Code watches project files. Native stdio consumes client file events. Both support multiple initial roots. | No ranged document sync or live root reconfiguration in the engine. Workspace discovery caps at 10,000 files. An incomplete index blocks rename. |
| Responsiveness | Indexing progress, native reference progress and a VS Code status indicator on slow operations. A newer save supersedes the previous build in that folder. | Build cancellation stops the compiler process tree. The native server and hosts with shared memory support [cooperative cancellation](docs/reference.md#cancellation). Other browsers can drop queued work and discard replies. |
| Agents | [Eight read-only MCP tools](docs/reference.md#coding-agents) and a native `inspect` command. | Separate from the LSP provider count. |

## How well do results hold up?

The [saved comparison](bench/structural.md#definition-accuracy) used 1,024 calls traced by Crystal 1.22.3. These are historical results for Microlite revision `fd222c3`. The provider table above covers capabilities only.

| Definition result | Microlite | Crystalline | Lattice |
| --- | ---: | ---: | ---: |
| Traced target alone | **922** | 730 | 360 |
| Traced target anywhere in the reply | 938 | **969** | 360 |
| No answer | 78 | 34 | 6 |

Microlite more often jumped straight to the traced method. Crystalline more often included it among the choices. This distinction matters for overloads, where several targets can be legitimate. The same [native timing study](bench/structural.md#while-a-compiler-was-running) found faster median hover and completion in Microlite on shared hits during a build. Lattice won the first reference search, 1.94 ms versus 11.21 ms median. That test counted any nonempty reference list as a hit, so it cannot tell us which server found more uses.

## How the new features work

- [Workspace search](crates/server/src/server/symbols.rs) ranks exact, prefix, substring and subsequence matches. Unsaved files replace disk results. It returns up to 256 declarations and excludes generated members and the bundled SDK.
- [Occurrence highlights](crates/ide/src/navigation.rs) use the same binding identity as references and inspect only the current buffer. Unresolved names have no highlights.
- [Folding and selection](crates/syntax/src/ranges.rs) use the open syntax tree even while indexing. Selection expands from the smallest useful node to its parents, with a line fallback in markup.
- [Go to Type Definition](tests/type_definition.rs) follows inferred and declared types, including known members of partial unions. Ordinary definition still goes to the binding or method.
- [Go to Implementation](tests/implementation.rs) finds concrete descendants, types that include a module, overrides and applicable method bodies. For an [untyped receiver](tests/structural_implementation.rs), it checks operations on the same value, typed destinations and guards at the cursor. Several types can lead to one inherited body.
- [Import links](crates/index/src/requires.rs) share the project resolver with completion and definition. A link needs a single destination. F12 offers all matches for wildcard imports.
- [Automatic block closing](crates/syntax/src/auto_end.rs) tries a temporary closing token against the current syntax tree. VS Code applies the edit only if the document and caret still match. Other editors can send `microlite/autoEnd` after Enter with `textDocument`, `position` and `options` containing `tabSize` and `insertSpaces`. The response is a single text edit or `null`.

## What to add next

Measure ambiguous dispatch and cold navigation latency on large projects before adding call and type hierarchies.
