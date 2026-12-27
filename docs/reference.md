# Microlite reference

[Installation](../README.md) · [Other editors](editors.md) · [Project settings](#project-settings) · [Coding agents](#coding-agents) · [Feature inventory](../FEATURES.md) · [Development](development.md)

## Use it

Try the [VS Code walkthrough](vscode.md) to see unsaved changes and completion in an uncalled method.

In VS Code, hovering a method declaration shows that overload’s documentation and inferred types. Inline type and argument hints are off by default. Set `"microlite.inlayHints.enabled": true` in VS Code settings to enable them. A type hint shows only `:` when the initializer already shows the type, as in `job = Job.new`, and named tuples appear as `NamedTuple`. Hover shows the full type. Set `"microlite.compactUnknowns": false` there to expand `~String` to `String | _` in hints and hovers. The old `compactUnknowns` field in `.microlite.json` is ignored. Native clients can set `initializationOptions.compactUnknowns` or pass `compactUnknowns` on individual hover and inlay hint requests.

For a single lookup from the shell, pass a file and a 1-based line and UTF-16 column.

```sh
microlite inspect src/main.cr:12:5
```

`inspect` returns definition and hover as JSON. It scans the nearest directory containing `shard.yml` and falls back to a parent with `.microlite.json` or the source file's directory.

## Navigation and editing

Use **Go to Definition** anywhere inside a backtick-delimited reference in a Crystal comment, such as `Array`, `JSON::Any`, `Array#sort_by` or `Array.new`. Within a type, `#empty?` and `.build` refer to its instance and class methods. Operators such as `Comparable#<=>` and signatures such as `Indexable::Mutable#sort_by!(&block : T -> _)` work too. Navigation uses the method name and returns all matching overloads.

Run **Go to Implementation** on a class or module to find concrete descendants and includers in the active program. On a method declaration it finds overrides. On a call it finds applicable bodies, including an inherited body when several types share it. The native server and the VS Code worker both handle `textDocument/implementation`.

Search project symbols by name or by owner, such as `HTTP::Client#get`. Use **Go to Type Definition** to jump from a value to its inferred type. The server also highlights reads and writes in the current buffer, links resolved imports and supplies folding and selection ranges for Crystal and ECR.

Set `"microlite.autoEnd": true` in VS Code to close unfinished Crystal blocks on Enter. This is off by default. Other clients can use the advertised `textDocument/onTypeFormatting` provider with a newline trigger. It replaces the former `microlite/autoEnd` request and returns an array of edits or `null`. See the [editor guide](vscode.md#navigation-and-editing) for behavior and limits.

## Live macro expansion
Inside `{{ ... }}` and `{% ... %}`, Microlite uses the active SDK's `compiler/crystal/macros.cr` for completion, hover, F12, references, signature help and argument hints. VS Code includes this file in its bundled SDK. SDK declarations are read-only for rename.

- A parameter in `macro name(foo)` starts as an `ASTNode`. Type `foo.` for methods such as `id` and `stringify`, or `foo.id.` for `MacroId` methods.
- In `foo.is_a?(StringLiteral | SymbolLiteral)`, completion and F12 use the macro node types. Inside the positive branch, Microlite offers methods shared by both kinds.
- In `@type.methods.map { |m| m.name }`, hover on `m` shows `Def`. F12 on `name` also works in `@type.methods.map(&.name)`. A variable assigned from `@type.methods.first` keeps the type `Def | NilLiteral`.

For optional macro values, completion includes the methods available when a value is present. Check for `nil` before relying on those methods. Microlite cannot always infer the concrete node passed by a caller.

The [Rust interpreter](../crates/macros/src/lib.rs) runs in the native server and the VS Code WASM worker. Edit a macro definition, its arguments or the surrounding code and query the result immediately, including across open files and inside uncalled methods. No compiler, save, entrypoint or feature switch is required. Normal require resolution and configured flags still determine which declarations are visible. See the [editor example](vscode.md#macros-and-blocks).

Tree-sitter parses the template and arguments. The interpreter binds syntax values, evaluates control flow and reflects on the current declaration index. Macro ranges work as slices, including `name[1..-1]`, and are enumerated on demand. The normal parser reads the emitted Crystal fragment. Verbatim declarations in a selected guard retain their source locations. Other generated declarations point back to the invocation. Expressions use the caller’s locals. Generated definitions support navigation, signatures and completion. Rename declines edits to generated declarations.

A `method_added` hook sees the name, signature, visibility and annotations of each newly indexed instance method. It can generate additional methods, including after an unsaved edit. Microlite limits hook dispatch and skips recursive notifications. A hook can read a method body when its source is available. When a file interleaves declarations and imports, hook order across files can differ from Crystal’s.

Microlite follows `super`, including implicit argument forwarding, and can infer results and block inputs through methods that forward their arguments unchanged. This includes many uses of Crystal’s `delegate`. When ordinary lookup fails, a `method_missing` macro can inspect the call and emit a body or a matching definition. Go to Definition opens the responsible hook or its generating invocation, including `forward_missing_to`. Chained calls use the inferred result. Microlite keeps dynamic calls out of rename and does not invent a completion list for arbitrary names.

The worker evaluates against a read-only snapshot supplied by its host. Integer ranges produce rows on demand. Each invocation has an 8 MiB work allowance covering evaluation, intermediate values and generated text, with separate recursion and regex limits. Expensive or incomplete expansions can remain unresolved. The [macro API audit](macro-api.md) lists compiler operations and known limitations.

When a macro guard is undecided, Microlite tracks the types each branch might change. An unknown library version can suppress a missing-method error on an affected type while leaving unrelated typos visible. Missing imports and macros that can inject arbitrary source can still suppress these checks across the program.

### Files used by macros

`read_file`, `read_file?` and `file_exists?` resolve relative paths from the project root. The editor buffer takes precedence over the saved file. VS Code reads additional files in trusted folders and watches the requested paths, including missing files. The native language server also checks those paths every 500 ms. Unsaved data files are visible when the editor synchronizes their contents. A missing optional file yields `nil`. A pending or denied read leaves the choice of branch unknown.

Microlite tracks up to 512 auxiliary paths and caches up to 16 MiB of text per session, with a 4 MiB limit per file. Files outside the workspace folder are excluded. A literal `require` can be selected by a file guard. Text injected by a macro cannot add arbitrary imports.

### Running generators

The Rust engine processes the SDK's `run("ecr/process", filename, buffer)` directly from the live template, including when editing offline. A project generator with the same name follows the normal generator rules.

Rendering a [Jbuilder](https://github.com/shootingfly/jbuilder) template also runs a generator. Microlite only reads the template's filename from `Jbuilder.embed` to find the action that renders it, so navigation in `.jbuilder` files needs no permission.

Other generators require a local Crystal compiler and permission to execute arbitrary project code. On desktop VS Code use **Microlite: Allow Macro Generators for This Session** in a trusted folder. Native users opt in with `microlite --stdio --macros`. The VS Code permission is per folder and independent of checks on save. Use these options only for code you trust. A generator may execute both during analysis and during compiler checks. The web extension cannot launch programs.

Microlite resolves the generator from the macro definition, builds it in a private temporary directory and passes arguments directly. It caches successful output before the surrounding macro transforms it. Dirty buffers, failed builds, pinned targets and unavailable compilers leave external results unresolved. Saves and observed file changes invalidate results. Changes to Crystal sources also invalidate compiled generators. A generator can depend on the environment, time or unobserved files, so its result can become stale. Reload the window or restart the server to clear the session.

## Optional compiler reflection

For an unpinned entrypoint in a **trusted** project, run `microlite --stdio --macros` to include declarations generated by the installed Crystal compiler. This executes project macros after indexing and on save, and enables on-demand generators. The plain `microlite --stdio`, `inspect` and MCP commands never run a project build. VS Code uses the existing trusted local save check. See the [example and limitations](vscode.md#macros-and-blocks).

The host feeds the saved entrypoint and a [reflection hook](../extension/expansions.cr) to Crystal on stdin. The real entrypoint path, configured flags and SDK are preserved. The hook reads generated methods and literal constants from the compiler after top-level expansion. The shared [Rust index](../crates/index/src/expansions.rs) parses those declarations as Crystal and anchors them in the file that invoked the macro. Queries can use the reflection snapshot while a new build runs. A new build supersedes previous results for that workspace. Disk changes invalidate the snapshot. Microlite can reuse a saved declaration while the text through the end of the invocation is unchanged. Editing a file that supplies macro definitions suspends the project’s saved overlay while the buffer differs from disk. Live Rust expansion continues.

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

Use a separate process with an explicit root for each worktree. All tools read saved files, reject symlink paths and never start a build. Pass project-relative `.cr` or `.ecr` paths and one-based lines and UTF-16 columns.

The original `definition`, `hover`, `completion`, `references`, `signature_help`, `symbols`, `inlay_hints` and `diagnostics` tools return LSP results with zero-based coordinates. For `definition`, `hover`, `references` and the investigation tools below, you can replace a cursor with a Crystal symbol. Use `A::B#read` for an instance method or `A::B.build` for a class method. Add a path to narrow the search. Ambiguous names return candidates with locations.

### Investigating code

Inspection results and compact locations use one-based positions and workspace-relative paths. External SDK locations retain their URIs.

| Tool | Example arguments | Result |
| --- | --- | --- |
| `workspace_status` | `{"path":"src/app.cr"}` | Root, index readiness and entrypoints. Discovery lists the workspace-relative path of every file that no other file requires, including standalone examples and benchmarks. It leaves out spec suites, so a workspace containing only specs has an empty list and `program_root` is `spec`. Explicit mode lists the configured paths. An optional file checks program membership. A missing membership result means the graph could not establish it. |
| `inspect_symbol` | `{"symbol":"App::Item#price"}` | Owner, declaration, documentation, hover, type evidence and direct reference count. Invalid cursors and unresolved names include a suggested lookup. |
| `references` | `{"path":"src/item.cr","symbol":"price","compact":true,"snippets":true}` | Definitions and direct uses grouped by file. Omit snippets to save space. |
| `call_hierarchy` | `{"symbol":"App::Item#price","direction":"incoming","depth":2}` | Resolved call sites. Defaults to outgoing and one level. Traversal stops at depth three, 32 methods or 200 edges. |
| `type_impact` | `{"symbol":"App::Item#price","proposed_type":"Decimal"}` | Up to 200 direct consumers, operations and available restrictions. A mismatch with a current restriction merits checking overloads and conversions. |
| `batch` | `{"requests":[{"id":"a","operation":"hover","symbol":"App::Item#price"},{"id":"b","operation":"workspace_status"}]}` | Up to 32 non-nested requests on one refreshed snapshot. Each result includes the supplied ID or its zero-based request index. |

When a generated declaration has an identifiable origin, definition includes the invocation and the macro. Use a qualified method name to find references and incoming calls for a generated method. When a name has several overloads, inspect a call site with enough argument information to select one. Generated methods can share a source range, so the invocation position alone can be ambiguous. A tilde marks a partial inferred type.

`inspect_symbol` reports the source of the displayed type in `type_source`. The values are `declared`, `inferred`, `macro`, `specialization` and `unknown`. The separate `declared` flag describes the declaration. For example, a method with a declared generic return type may have a more specific inferred type at a call site.

`inspect_symbol` includes `macro_origin` when available. A `provisional` member comes from the index, `live` means Microlite confirmed it during expansion, and `compiler` means the member came from a compiler expansion record. When inference relies on a unique generic instantiation, `specialization` identifies it. For example, a field may appear as `Array(User)` inside `Pool(User)`. If another specialization is in scope, the result may stay at `Array(T)`. An optional `incomplete_reason` describes why inference stopped.

For fields, inspection and compact references separate backing storage, constructor parameters and resolved named arguments from direct reads. Rename warnings list annotations and mixins to review for external names, including serialization keys and template attributes. They cannot prove how a macro maps the field or whether an explicit key preserves it. These queries never edit code.

MCP checks for saved changes before each request or batch. On macOS and Linux it polls kqueue or inotify and checks changed files. Directory changes, lost events or incomplete watch coverage trigger a workspace scan. Other platforms scan on every refresh. Set `MICROLITE_PROFILE=1` to see refresh and query timings on stderr.

## Live diagnostics and quick fixes

Microlite checks unsaved Crystal and ECR buffers without running Crystal. Syntax checks stay active during indexing. They catch unfinished expressions, unclosed tags, duplicate names, invalid signatures and out-of-range integer literals.

After indexing, Microlite checks calls against the active program, even in methods nobody calls. It can flag missing or extra arguments, invalid labels, missing or unexpected blocks, and incompatible argument types. For a union, the message can show a combination of types that no overload accepts. It also checks literal initializers and returns against explicit types.

A warning with code `unresolved-type` marks a named parameter, return or variable type such as `node : NamedTupleLiteral` when every known entrypoint containing that file fails to resolve it. Microlite checks additional programs only for names missing in the preferred one. It skips this warning when imports or macro effects leave the answer uncertain, or when configured targets need different flags. It checks direct annotations and skips names inside generic arguments and inferred expressions.

For a complete call like `"tea".szie`, Microlite underlines `szie` when it can rule out every provider of that name. It checks scalar literals, initialized locals, type names and verified constructors. Both `foo = 1` and `foo : Int32 = 1` give Microlite enough evidence to flag `foo.meow`. A type annotation alone is insufficient. For example, when a local can hold a string or `nil`, `value.size` can report an undefined method on `Nil`. The guard in `value.size if value` rules out that case.

This check needs a known platform, an indexed prelude and a complete set of imports. Standalone scripts need no configuration. An unresolved import or macro that could reopen any type can silence it across the program. Uncertain effects confined to one type only affect lookups that depend on it. Microlite also leaves uncertain receivers, custom factories, `method_missing` hooks and ECR template calls out of this check. It checks the latest edit first and limits work in large files.

In VS Code, type `foo(1` and open **Quick Fix** to insert the closing parenthesis. Microlite checks the proposed edit against the current buffer before offering it.

**Problems** labels live errors as **Microlite**. Errors from a build on save appear under **Crystal**. Editing a file clears its saved errors immediately. Use a build to verify the full program, including macro expansions and cases that live analysis leaves undecided.

## References and rename

Native clients can supply a `workDoneToken` on reference requests to show progress, including the initial program analysis. The VS Code extension shows a status bar message when a search takes more than 150 ms.

Use **Shift+F12** to find uses across workspace files, including embedded Crystal in ECR. For a declaration like `class Catalog::Book`, a rename on `Book` preserves the namespace and refuses to split a reopened type. Microlite resolves each occurrence against its declaration and prefers unsaved text. Results can be partial where types or macro expansions are unknown.

After indexing, use **F2** on a local variable, parameter, method or constant. Renaming a method parameter preserves its external named-argument label. Microlite refuses edits when it detects ambiguous uses, unsafe overrides, conflicts, generated declarations or targets outside the workspace. Review the preview before applying a project-wide change. Dynamic references and generated code can escape static analysis.

## Highlighting and formatting

The VS Code extension includes Crystal, ECR, Slang and Markdown fence grammars. Highlighting uses modified copies of the TextMate grammars from [vscode-crystal-lang 0.10.0-alpha15](../extension/THIRD_PARTY_NOTICES.md#crystal-textmate-grammar). The [extension guide](vscode.md#formatting) covers optional format on save.

## Build checks on save

With Crystal on PATH, VS Code checks files saved inside an open, trusted local workspace folder using `crystal build --no-codegen`. Checks use the active entrypoint and its custom flags. Crystal supplies platform flags such as `unix` and `darwin` itself. The compiler can **run compile-time macros**. Set `"microlite.checkOnSave": false` to opt out. See [target selection and diagnostics](vscode.md#build-checks-on-save).

## Project settings

Without configured entrypoints, Microlite follows indexed `require` edges backwards from each open file to find programs that load it. It then follows each program's imports forwards, so a view can see a model loaded by the same binary. Opening another binary leaves the first file's selection intact. Unsaved imports count. While indexing, navigation gives provisional results from the preferred program. A direct source hit can arrive before macro expansion. A standalone file gets its own imports and prelude.

For live analysis, each shard gets one suite containing its `spec/**/*_spec.cr` files. Helpers and fixtures enter through actual requires. A sibling spec can supply a dependency that would be missing when running one file alone. To check a spec in isolation, configure it as an entrypoint. Discovery leaves build checks on save unchanged.

Production roots are discovered separately from examples, tools, benchmarks, specs and installed dependencies. A cycle without an incoming edge starts at its first path. The preferred program favors the file's own shard and purpose. Among production candidates Microlite favors `src/entrypoint.cr`, `src/main.cr`, `src/<folder-name>.cr`, `main.cr`, then a simple root manifest's `src/<shard-name>.cr` when there is no `targets` section. Other ties use path order. A helper under `src/**/spec/` prefers the suite. Unusual tool layouts and targets imported by other binaries may need explicit configuration. Microlite does not parse YAML target definitions.

The suite uses stable URI order. Crystal 1.22.3 visits directory entries in filesystem order, so order-sensitive macros or reopenings can differ. No synthetic file is written. Nested manifests separate suites, and imports can cross their boundaries.

Hover, completion, signature help, hints and most diagnostics use the preferred program. Unresolved type warnings also check other entrypoints. Definition, type definition and implementation also check other programs of the same purpose in the shard and return distinct locations, preferred first. References search consumers including specs for the selected binding. Rename checks shared uses for consistent edits and refuses uncertain imports or conflicts. Secondary expansions do not request new generator executions and may miss generator-dependent answers. See the [discovery measurements](program-discovery.md) for coverage, timing and known tradeoffs.

To configure targets, add `.microlite.json` to the workspace folder. Give each entrypoint a unique name to analyze the same source under different Crystal versions. The [Ameba example](../examples/ameba/.microlite.json) covers its CLI and schema builder. For just the two CLI versions on either side of the `1.23.0-dev` guard, use the following settings.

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
* `flags` accepts names or `name=value` strings without `-D`. A valued flag returns its string, so `flag?(:mode) == "fast"` works in a guard. `host_flag?` uses only the compiler host platform. `Crystal::USER_FLAGS` excludes platform selectors, while `Crystal::ALL_FLAGS` includes platform and debug flags. The selected Crystal version controls which constants exist. Literal imports and declarations use the same guards.
* Optional per-entrypoint `compilerConstants` supplies build metadata for analysis, for example `{"LLVM_VERSION":"18.1.8","BUILD_COMMIT":null,"TARGET_TRIPLE":"x86_64-unknown-linux-musl"}`. Other names include `BUILD_DATE`, `CACHE_DIR`, `DEFAULT_PATH`, `DESCRIPTION`, `PATH`, `LIBRARY_PATH`, legacy `LIBRARY_RPATH` and `HOST_TRIPLE`. Values are strings. Only `BUILD_COMMIT` accepts `null` for a known nil. Missing build metadata stays unresolved. Microlite derives canonical target and host triples from platform information when available. Supply exact triples to preserve vendor or OS version details. These settings never change the build command or grant file access.
* Use `"macroEnv": {"MODE": "fast", "DISABLED": null}` in an entrypoint to model `env("MODE")` and `env("DISABLED")` during analysis. A string is a known value, `null` means absent and an omitted key stays unknown. Microlite never consults the host environment for these lookups or forwards these values to a build.
* `stdlibPath` stays at the top level. It can point to a Crystal source directory containing `string.cr` using an absolute or folder-relative path. One source tree serves the session. The first configured folder wins.

A pin controls analysis only. It does not install or switch compilers or change the SDK sources. Save checks use the installed Crystal compiler with the selected path and custom flags. Pinned programs skip compiler reflection so a different installed version cannot add declarations from the wrong branch.

The only custom LSP method is `microlite/selectEntrypoint`. Native clients can set `initializationOptions.activeEntrypoint` or send the request `microlite/selectEntrypoint` with `{"rootUri":"file:///project","name":"next"}`. A successful request returns `true`. An unknown name leaves the previous selection intact. `inspect` and MCP start from the folder’s configured selection.

The native server and trusted local VS Code sessions use an explicit `stdlibPath` or `MICROLITE_STDLIB_PATH` first. For automatic discovery they check absolute `CRYSTAL_PATH` entries, the active compiler's `crystal env CRYSTAL_PATH` result and common installation directories. The environment query is time-limited and skips project executables. It does not compile the project. Web, remote and untrusted extension sessions never spawn a compiler.

## Standard library

VS Code shows **Microlite · Indexing…** in the status bar during the initial scan. Hover for separate workspace and standard library counts. Once both file totals are known, the status bar shows a percentage. Native clients that support LSP work progress receive file counts as Microlite discovers files.

Microlite indexes every `.cr` source in the selected Crystal installation, including nested modules, platform bindings and compiler sources. VS Code falls back to a bundled copy of Crystal 1.22.3 with 1,646 sources. Untrusted workspaces always use that copy.

VS Code ships a prebuilt declaration index for the bundled SDK. VS Code keeps separate snapshots for bundled and installed SDKs in extension global storage. The native language server and `microlite inspect` share `microlite/stdlib.bin` under `XDG_CACHE_HOME` or the platform cache directory. You can delete the snapshot at any time.

Each scan still reads the SDK sources. Unchanged files reuse declarations by content, even if the installation moved. Microlite also caches the compiler macro API. Files with conditional imports or `skip_file` require matching compiler settings for all configured entrypoints. It rebuilds missing or incompatible snapshots automatically.

Hover, completion, navigation, references and searches work during the scan. They use the files indexed so far, so answers can be incomplete until the workspace and standard library scans finish. Afterwards, VS Code and native clients that support `workspace/inlayHint/refresh` request type hints again, and diagnostics are checked again. Rename waits for a complete index, and semantic diagnostics start after the scan.

The prelude supplies types such as `String` and `Deque`. Add `require "http/client"` or `require "json"` to bring optional APIs into scope. Completion inside a require string searches the whole index. F12 opens the matching source in that same installation. Local shards take precedence.

For paths such as `c/string`, Microlite uses the project's architecture and platform flags, falling back to the desktop host. Specify `musl` for a musl target on a GNU/Linux host. This lookup leaves the configured analysis flags and compiler arguments unchanged.

## Workspace index cache

On startup Microlite reads saved Crystal and ECR files and reuses declarations and reference offsets when their contents match the previous scan. The snapshot also covers dependencies inside the workspace. Files containing compile-time guards are checked against the active target. A complete scan replaces the snapshot when files change. Files saved later in the session are checked on the next startup.

The native language server and `microlite inspect` share `microlite/projects/<workspace-hash>/index.bin` under the same cache directory as the SDK. VS Code uses its per-workspace storage for trusted workspaces. The read-only MCP adapter can load validated native snapshots outside its workspace. It keeps updates in memory and never publishes cache files.

The first analysis after a complete scan can save a second file, `graph.bin`, next to the workspace index. It stores the expanded SDK and project declarations separately. Later requests can extend the same snapshot with up to four additional programs. For example, a definition lookup can save the production programs and a subsequent references search can add the spec suite. Microlite stops extending the snapshot when sources, targets or macro inputs change. A cache miss still runs the full search. Reuse requires the same source contents, paths, import order and target settings. Editing a project file can still leave the SDK reusable. Microlite skips project snapshots of expansions that consult the macro host for files, generators or method bodies.

Snapshots can contain documentation, signatures, macro bodies, generated declarations and other fragments of saved code. Unsaved edits and inferred types stay in memory. You can remove the snapshot to force a fresh scan. Missing, damaged and incompatible snapshots fall back to normal indexing.

## Cancellation

Hover, completion and navigation can pass queued searches, inlay hints and diagnostic requests. Microlite preserves edit order and processes small batches so searches still make progress.

Native clients can send `$/cancelRequest` or cancel the request’s work progress token. The stdin reader signals the running query as soon as it reads the cancellation. The input queue holds up to 128 messages, including up to eight larger than 64 KiB. Hitting either limit can delay that signal. Searches, type inference and macro expansion check for cancellation between steps. An interrupted expansion never publishes a partial graph. A new hover alone does not stop a running search.

VS Code cancels superseded inlay hints and semantic diagnostics. It waits for an 80 ms pause after edits before requesting hints for that document. Completion and navigation can still run immediately.

The VS Code worker shares a cancellation flag on desktop and in isolated web hosts. Browsers without shared memory can cancel queued requests and discard stale replies, but a running synchronous WASM call must finish first.

## Requires and templates

* Inside `require "..."`, completion and F12 use the same resolver. Local files use `./` or `../`. A file at `lib/widgets/src/parser.cr` can be imported as `widgets/parser`. Microlite suggests files it can resolve from indexed buffers, the project's `lib` directory and the selected standard library. It does not index every directory on a custom compiler search path.
* Completion suggests `# :nodoc:` declarations only in their own shard. Microlite uses the nearest `shard.yml`, falling back to the workspace folder, and treats each installed `lib/<name>` dependency and the standard library as separate shards. Reopening a dependency's type lets you complete members you define or override there. Hover and F12 still work on explicitly written internal names.
* Open a `.ecr` or `.html.ecr` file to use completion, hover, F12, signatures, type and argument hints and symbols in embedded Crystal. Control and output tags share scope, including across markup on the same line. HTML, escaped tags and ECR comments are ignored.
* Microlite follows `ECR.render`, `ECR.embed`, `ECR.def_to_s` and macro wrappers in the selected program. Templates inherit the receiver and variables visible at the insertion point, including block parameters and narrowing. F12 can show several callers. Member completion keeps only names shared by those callers. In layouts, `yield` uses the declared block result or infers it from matching blocks in the active program, including unsaved callers in other files. F12 jumps to those blocks. If the search exceeds 64 candidate files or 64 block calls, only an explicit result type remains available.
* Paths relative to the project root or `#{__DIR__}` take precedence. When there is no precise match, Microlite can still use an unresolved render helper or a matching path suffix. For other template extensions, set `"files.associations": {"**/views/*.html": "html.ecr"}` in VS Code.
* If a macro inserts generated Crystal with `{{ read_file(path).id }}`, Microlite can follow balanced Crystal location markers in an already indexed file back to the original template. Hover, completion, hints and navigation use the unsaved template. A leading `~` marks partial type information because a generator may rewrite the code. Microlite does not rerun an external preprocessor that produced the file. Missing markers, dynamic paths and unsupported macro operations can leave the caller unknown.
* When several templates contribute to one generated file, Microlite identifies each contributor but marks custom results as partial. Paths that a wrapper builds entirely from a non-path argument can remain unresolved.

## Type inference

Microlite infers each method from its declaration and body first. When neither says what an untyped parameter accepts, it reads calls to that method in the same file. If the file calls `identity(1)` and `identity("abc")`, the parameter shows `~(Int32 | String)`. The `~` stays because other files can pass something else, and Microlite doesn't read them for this. It checks up to 64 places where the method's name appears. It skips recursive calls and arguments that depend on another untyped parameter. Callers also extend a default, so `size = 1` called with `"large"` shows `~(Int32 | String)`. A splat combines the arguments of each call, so `run(1, "a")` gives `*values` the type `~{Int32, String}`. Find References and Rename ignore these caller types.

Each call still binds its own arguments, so `identity(1)` returns `Int32` and `identity("abc")` returns `String`. A parameter passed unconditionally to a method that requires a `Writer` can get a partial hint of `: ~Writer` even if nobody calls the enclosing method.

Microlite also collects the operations required by an untyped receiver. For example, `json.object { json.field("id", 1) }` requires the same value to support a block-taking `object` and a two-argument `field`. When `JSON::Builder` is the only visible match, Microlite suggests `~JSON::Builder`. The `~` leaves room for implementations outside the indexed program.

The search uses public instance methods, protected methods accessible from the call, inherited methods and mixins from the current imports. A direct copy keeps the requirements of the original value until reassignment. Conflicting uses, unrelated matches and large searches can leave the receiver unknown. If several receivers share the same method, navigation can still reach its declaration. Readers that return different applications of the same generic can preserve those alternatives, including uncertainty about the element type. Rename always rechecks the code without these guesses.

Go to Implementation can return several [structural matches](../tests/structural_implementation.rs) even when Go to Definition has no unique answer. The search uses operations on the same binding, typed arguments it flows into and branch guards. It works in uncalled methods, and callers never remove a match. Results are limited to visible declarations and can be incomplete when an operation exceeds the analysis budget or a macro cannot be expanded.

The solver follows one unambiguous call to a helper in the same file. It checks operations on individual block parameters, including destructured pairs and nested blocks. For example, `table.each { |key, value| value.changed? }` constrains the second input. An unrelated implementation of `each` can still make the table type ambiguous.

Hover, navigation and hints request expression types on demand. Microlite keeps a bounded cache for the active Crystal tree and clears it when documents or project inputs change. Indexed method summaries live with their source files. Recursive summaries use reachable exits to refine the result within a work limit.

For union arguments, [CrabSAT](https://crates.io/crates/crabsat) checks which overloads can win and whether any argument combination is uncovered. Microlite computes Crystal restrictions and precedence in Rust, then queries one formula per call under different assumptions. This avoids enumerating the product of all union members. Simple concrete calls skip the SAT solver. A missing alternative contributes `_`, preserving the known results. Complex calls can still exceed the analysis budget.

## How it works

* The pinned [Crystal grammar](../grammar/README.md) generates a C parser in Cargo's build directory. Each open file retains a tree. A text update becomes one UTF-8 edit and an incremental parse. Microlite rebuilds the changed file's index and discards closed files' trees. It retains workspace source text for references and rename, using indexed token positions to find candidate files. References can skip unrelated methods in closed Crystal files and rule out unrelated class calls using the current imports. For at least 24 candidate files, native reference searches can use up to four threads. WASM and rename stay single-threaded. When inference needs a skipped body, Microlite reparses the full source. Rename always uses full trees. Calls resolving to the same targets can share reference results until a workspace change. Up to 32 entries share a 2 MiB budget. Rename rechecks the workspace.
* Requests walk relative requires in the selected program, including `/*` and `/**`. Open documents override disk entries. Background discovery stops at 10,000 Crystal files. If a scan hits that limit or a read fails, navigation uses the available files, rename stays disabled and diagnostics cover syntax only. Each request reuses resolved paths and inheritance chains. For repeated lookups in a large scope, Microlite records which files contribute to each type, preserving require order. The next request starts with the current documents.
* Definition, hover, documented completion, signature help, type and argument hints and document symbols use declarations and lexical scope. Simple type queries follow annotations, assignments, constructor calls, literals, includes, inheritance and methods returning a parameter or `self`. When compatible ancestor signatures agree on a type for an untyped parameter, Microlite can show it in a partial type such as `~String`. Factory methods can delegate to `new` and retain the receiving subclass or generic arguments. Overload selection uses the types of literals and variables, generic restrictions, block presence and the assigned value of an indexed write. For overloaded methods, literal symbols can match enum members after direct matches. Microlite recognizes core getter, setter and property macros, including their predicate and bang variants. Ambiguous results can remain unknown. A syntax error can retain usable parameters and statements.
* Microlite follows typed parameters and return types in Crystal `fun` declarations. Unnamed foreign arguments retain their positions in signature help. The expressions `sizeof`, `instance_sizeof`, `alignof`, `instance_alignof` and `offsetof` return `Int32`.
* Type hints appear at unannotated method returns, method and block parameters, and the first binding of variables, fields and constants. The first assignment to a variable shows every type assigned later, so `count = 1` followed by `count = "many"` shows `: Int32 | String`. Reads show only the types that can reach them. A field shows the types assigned in every method, plus `Nil` when `initialize` never sets it. A variable assigned inside a proc keeps every type the proc can give it. Inference follows defaults, local expressions and indexed declarations, including inherited helpers in other files. A standalone `: _` means that Microlite could not infer a type. Call-site argument names remain a separate hint kind.
* Rendered ECR keeps generic arguments and nilability. An integer index on `Array(String?)` yields `String?`, while a range yields `Array(String?)`. Generic aliases retain their type arguments. The shorthand types `T*` and `T[N]` resolve through `Pointer(T)` and `StaticArray(T, N)`. Microlite handles standard `record` fields, scoped `forall` variables across arguments, blocks and results, mapped getters such as `rows.map(&.size)`, explicit blocks and tuple destructuring. Captured parameters can use defaults and narrow inside nil guards. It leaves more complex generic calls unresolved.
* Enum predicates such as `status.not_found?` navigate to the matching member. An explicit implementation takes precedence. Enum values and their types inherit methods from `Enum` even with an explicit integer backing type. Numeric lookup follows Crystal's built-in integer and float inheritance. Argument types distinguish `n.round` from `n.round(2)`. For conversions and binary operators generated from literal loops, F12 selects the SDK table key or the original operator declaration.
* Microlite combines reachable returns, fallthrough values, rescue arms and local writes across branches. A method that returns `1` on one path and `""` on another shows `: Int32 | String`, even with no callers. If one path returns `1` and another is unresolved, the default hint is `: ~Int32`. A suffix like `Int32?` means that the value can be nil.
* When a value’s type is completely unknown (`_`), typing a dot offers public `Object` methods. Start typing a method name to see up to 100 suggestions, including public instance methods from the indexed program. These extra suggestions are marked “Possible match” and don’t affect type inference. For a partial type such as `String | _`, completion stays limited to methods supported by the known alternatives.
* Truthiness, `nil?`, `is_a?`, `responds_to?`, `case`, loop conditions and early exits can narrow a union. A `case {a, b}` narrows each value by the pattern in its position. Positive type guards can also refine an unknown local or a base type. Microlite follows lazy field assignments such as `@value ||= build` and simple calls on fields in closed files. Completion offers methods shared by the known members. Navigation retains distinct definitions and chained calls combine their results. Large methods, complex generic constraints and incomplete code can still produce partial results.
* Mixed literals keep their type arguments. For example, `[1, "x"]` gives `Array(Int32 | String)`, while choosing between `[1]` and `["x"]` gives `Array(Int32) | Array(String)`. Block parameters use the selected method's restriction or values passed to `yield`, including assignments reaching a yielded local. Tuple elements retain separate types even if one is unknown. Microlite can unpack tuples, track variadic arguments through `yield *args`, infer `Enumerable#zip` and `zip?` with or without a block, infer results from `next` and `break`, and follow the standard String and JSON builders.
* The interpreter supports positional and named arguments, defaults, splats, block syntax, yields, compile-time branches, loops, collection operations, type and annotation reflection, and nested declarations. It handles `included`, `extended`, `inherited` and `finished` hooks. Direct indexing retains precise source locations for accessors, records and simple literal loops. Block wrappers can expose local types and forwarded block parameters when the evidence agrees.
* The extension reads files through VS Code and sends text to a dedicated WASM worker. The native host reads files and speaks JSON-RPC over stdio. Interactive analysis can run project generators only with the separate opt-in described above.

This is an early preview. General macro expansion, type inference and overload resolution remain partial.
