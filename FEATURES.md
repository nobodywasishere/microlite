# Microlite feature inventory

**Microlite 0.26.0 · December 17, 2026**

Microlite handles the everyday loop of completing a call, inspecting its type, finding its definition and editing its uses. The biggest missing navigation feature is **workspace symbol search**. All four other general-purpose servers in this comparison advertise it. Microlite can already populate the outline of the current file, but users cannot search the project for a class or method by name through LSP.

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
| Go to type definition | — | — | Yes | Yes | — | — |
| Go to implementation | — | — | Yes | — | — | — |
| Find references | Yes | — | Yes | Yes | Yes | — |
| Highlight uses in the file | — | Yes | Yes | — | — | — |
| File outline | Yes | Yes | Yes | Yes | Yes | — |
| Workspace symbol search | — | Yes | Yes | Yes | Yes | — |
| Document links | — | — | Yes | — | — | — |
| Call hierarchy | — | — | Yes | Yes | — | — |
| Type hierarchy | — | — | Yes | — | — | — |
| Rename | Yes | — | Yes | Yes | Yes | — |
| Linked editing | — | — | Yes | — | — | — |
| Code actions | Yes | — | Yes | Yes | — | Yes |
| Pull diagnostics | Yes | — | Yes | — | — | — |
| Format document | — | Yes | Yes | Yes | — | — |
| Format selection | — | Yes | Yes | Yes | — | — |
| Format as you type | — | — | Yes | — | — | — |
| Folding ranges | — | Yes | Yes | Yes | — | — |
| Expand selection | — | Yes | Yes | — | — | — |
| CodeLens | — | — | Yes | — | — | — |
| Execute server commands | — | — | Yes | — | — | — |
| Semantic tokens | — | Yes | Yes | Yes | — | — |
| Color picker and presentations | — | — | Yes | — | — | — |
| Inline debugger values | — | — | — | — | — | — |
| Cross-project symbol identities | — | — | — | — | — | — |
| **Advertised providers** | **10** | **12** | **28** | **16** | **8** | **1** |

Versions were Microlite 0.26.0, [Crystalline 0.20.0](https://github.com/elbywan/crystalline/tree/v0.20.0), [Lattice 0.8.3](https://codeberg.org/DaZhi-the-Revelator/lattice/src/commit/1a3eb105e1b59f0c7c6227737b4a9dcfea489b47), the local [Crystal V2](https://github.com/skuznetsov/crystal_lsp/tree/5bc7b0c8a1028a568592f36aed07385dd0e48e93) binary, [Liger 0.1.2](https://github.com/nobodywasishere/liger/tree/60aecaa60d00b59dc8809d1bf5f006f9fd56fa8f) and [Ameba-LS 0.2.1-dev](https://github.com/crystal-lang-tools/ameba-ls/tree/ab815324490a8f002a42b5af6cb27c4663e28365). Crystal V2 supplied no version in its reply. Ameba-LS is a companion linter.

To reproduce this comparison, use `connect(root, program, args, {waitMs: 0})` from [bench/lsp.mjs](bench/lsp.mjs) with a fresh directory for each binary. Pass `["--stdio"]` for Microlite and `[]` for the others. Read `client.info.capabilities` before calling `await client.close()`. This captures the initial response. Clients with different capabilities or dynamic registrations may see a different set.

- **Diagnostics.** The table counts pull diagnostics. Crystalline checks on save, Crystal V2 publishes diagnostics and Ameba-LS publishes lint findings. Microlite checks the current buffer for syntax and local errors, including incomplete calls and duplicate names. Its quick fixes cover selected syntax problems. Lattice advertises workspace diagnostics and additional rewrite and source actions.
- **Rename.** All four servers that advertise rename support `prepareRename` to validate the target before editing. Microlite can preserve external parameter labels and refuse ambiguous, conflicting or generated targets. References can still be incomplete when a receiver or macro expansion is unresolved. [Rename tests](tests/rename_safety.rs)
- **Granularity.** Lattice routes declaration to its definition handler. Its [on-type formatter](https://codeberg.org/DaZhi-the-Revelator/lattice/src/commit/1a3eb105e1b59f0c7c6227737b4a9dcfea489b47/src/lsp/server/formatting.cr) reindents existing closers. Crystal V2's [range formatter](https://github.com/skuznetsov/crystal_lsp/blob/5bc7b0c8a1028a568592f36aed07385dd0e48e93/src/compiler/lsp/server.cr#L10283-L10299) delegates to whole-document formatting.
- **Other protocol options.** Microlite returns documentation and edits directly. It has no separate item resolution, partial-result streaming, notebook sync or file rename edits for imports. The comparison excludes proposals in this model such as inline completion and multi-range formatting.

## What Microlite users get

| Area | Available | Limits |
| --- | --- | --- |
| Type information | Hover shows signatures, docs and inferred types. Completion follows receivers, paths, literals and `require` targets. Signature help and hints show parameters. | VS Code hints are opt-in. `_` means unknown and `~T` preserves a known alternative. For union receivers, completion offers methods shared by every known member. |
| Live analysis | The native server and WASM worker infer from declarations and bodies, including uncalled methods. They handle unsaved source, macro expressions and Crystal inside ECR. | Macro evaluation is bounded. Live analysis cannot execute shell commands, `run` or file reads. Computed template paths and multiple insertion contexts can remain ambiguous. [ECR limits](TODO.md) |
| Highlighting | VS Code uses the bundled TextMate grammars for Crystal, ECR, Slang and Crystal fences in Markdown. | Semantic tokens were deliberately removed in 0.26.0. Only Crystal and ECR receive language providers. The extension ships no snippets or custom Enter rules. |
| Local desktop | In a trusted folder with Crystal installed, VS Code can format a whole `.cr` buffer, format on save and run cancellable `crystal build --no-codegen` checks for saved Crystal and ECR files. | These are [extension features](extension/README.md#build-checks-on-save). Compiler checks can execute project macros. Native `--macros` enables optional compiler reflection for unpinned programs. |
| Project selection | [Multiple entrypoints](README.md#project-settings), flags and Crystal version guards per folder. VS Code can switch entrypoints without saving. | A version pin controls analysis only. One active entrypoint per folder, one SDK per server. Reload after project configuration changes. |
| Sync and indexing | Full-text synchronization uses UTF-16 positions and incremental Tree-sitter edits. VS Code watches project files. Native stdio consumes client file events. Both support multiple initial roots. | No ranged document sync or live root reconfiguration in the engine. Workspace discovery caps at 10,000 files. An incomplete index blocks rename. |
| Responsiveness | Indexing progress, native reference progress and a VS Code status indicator on slow operations. A newer save supersedes the previous build in that folder. | Build cancellation stops the compiler process tree. Cancelling an interactive VS Code request drops the reply. It does not interrupt a running WASM query. |
| Agents | [Eight read-only MCP tools](README.md#coding-agents) and a native `inspect` command. | Separate from the LSP provider count. |

## How well do results hold up?

The [saved comparison](bench/structural.md#definition-accuracy) used 1,024 calls traced by Crystal 1.22.3. These are historical results for Microlite revision `fd222c3`. The 0.26.0 survey above covers capabilities only.

| Definition result | Microlite | Crystalline | Lattice |
| --- | ---: | ---: | ---: |
| Traced target alone | **922** | 730 | 360 |
| Traced target anywhere in the reply | 938 | **969** | 360 |
| No answer | 78 | 34 | 6 |

Microlite more often jumped straight to the traced method. Crystalline more often included it among the choices. This distinction matters for overloads, where several targets can be legitimate. The same [native timing study](bench/structural.md#while-a-compiler-was-running) found faster median hover and completion in Microlite on shared hits during a build. Lattice won the first reference search, 1.94 ms versus 11.21 ms median. That test counted any nonempty reference list as a hit, so it cannot tell us which server found more uses.

## Should Enter insert `end`?

**Yes, as an opt-in editor feature.** Pressing Enter after a finished `def`, `class`, `module` or `struct` header should leave the caret on the indented body line and place an aligned `end` beneath it. Today Microlite offers a manual [missing-`end` quick fix](src/diagnostics.rs#L224-L272). Its temporary parser repairs never change the buffer.

Use the current syntax tree to identify the opener and its enclosing blocks. If the apparent closer belongs to the enclosing class, keep it there. If a matching closer is already present or ownership is unclear, leave the file alone. The [IntelliJ Crystal Enter handler](https://github.com/asedunov/intellij-crystal-lang/blob/2e255da6c56a33109b8c58a0aa1a692abf977da2/src/main/kotlin/org/crystal/intellij/ide/editor/CrystalEnterHandler.kt#L45-L96) is a useful precedent. The [standard VS Code Crystal configuration](https://github.com/crystal-lang-tools/vscode-crystal-lang/blob/7e9f5dcd2aa4f77eba1f8ccaf951d8ce9146a497/config/crystal-language-configuration.json) handles punctuation and indentation.

Keep the decision in the syntax layer and the actual edit in VS Code. Reuse the quick fix’s indentation and line ending logic. A missing closer can be reported at the end of the file, so compute the insertion point from the caret. Discard a late response if the document version or selection changes. Skip paste, multiple cursors, comments, strings, postfix conditionals, abstract methods, foreign declarations and template tags. Test nested blocks, existing closers, incomplete signatures, tabs, CRLF, EOF, cursor placement and a single undo. Add control flow and `do` blocks once the same rules hold. Other editors could use newline on-type formatting where their cursor behavior permits it.

## What to add next

1. **Workspace symbols.** Search the existing [declarations](src/index.rs) by qualified name, prefer open documents and cap results. Start with project code so SDK matches do not bury project symbols.
2. **Document highlights, selection ranges and folding.** Reuse [binding identity](src/analysis/references.rs) for highlights and the open parse tree for the two range providers. Avoid a workspace scan on cursor movement.
3. **Go to type definition and clickable imports.** Reuse inferred receiver types and [require resolution](src/requires.rs). Return distinct known targets for unions and multiple imports.
4. **Go to implementation and hierarchies.** Start with overrides and included modules. Measure ambiguous dispatch and cold reference latency before building incoming call trees.

Automatic `end` is independent of those navigation features. It can ship as a small editor experiment without waiting on new inference work.
