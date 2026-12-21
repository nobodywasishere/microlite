# Using Microlite in VS Code

This guide covers everything the [Microlite extension](https://marketplace.visualstudio.com/items?itemName=nobodywasishere.microlite) does in VS Code. Microlite runs its language server as a WebAssembly worker and bundles the Crystal 1.22.3 standard library, so highlighting, navigation, completion and live diagnostics work without an installed compiler. With Crystal on PATH, it can also format files and check them with the compiler on save.

The **Microlite · Indexing…** status bar item shows a file count while Microlite discovers files and a percentage once both totals are known. Hover to see the workspace and standard library counts separately. You can keep editing while Microlite indexes files in the background.

Hover, completion, navigation and workspace searches work during indexing. They use the files indexed so far, so answers can be incomplete until both scans finish, and visible type hints refresh when they do. Rename waits for a complete index. If a search, rename or type query takes more than 150 ms, the status bar shows the current operation until it finishes or you cancel it.

If another Crystal extension is enabled, disable it to avoid duplicate results, conflicting colors and duplicate build checks.

## Highlighting

Open a Crystal, ECR or Slang file, or use a Markdown fence marked `crystal` or `cr`. Your theme colors the TextMate scopes, including Crystal expressions inside ECR tags. Disable other Crystal extensions if they provide conflicting colors or duplicate completions.

Microlite ships modified copies of the [Crystal extension’s TextMate grammars](https://github.com/crystal-lang-tools/vscode-crystal-lang/tree/a1c667147fdb818181df34f0ecaf6e5a716f2a2b/syntaxes) from version 0.10.0-alpha15. The [third-party notices](../extension/THIRD_PARTY_NOTICES.md#crystal-textmate-grammar) list their licenses. The changes follow Crystal’s own parsers. `pointerof`, `sizeof`, `typeof` and `yield` stay keywords inside call arguments. `T.class` highlights as a metaclass. A heredoc body starts on the next line and ends only at a terminator alone on its line. ECR tags end at the first `%>`, as the ECR lexer does, and `<%%` is a literal escape. TextMate grammars still approximate Crystal, so some macros inside comments and strings highlight as plain text.

## Navigation and editing

- Run **Go to Symbol in Workspace** to search up to 256 matching declarations. Try `User`, `API::User`, `User#save` or `User.find`. Search includes unsaved buffers and excludes the bundled standard library.
- Run **Go to Type Definition** on a variable or call to open its inferred type. A union can lead to several declarations. Unknown alternatives contribute no target.
- Run **Go to Implementation** on a class or module for concrete descendants and includers, on a method declaration for overrides, or on a call for matching method bodies.
- Place the caret on a name to highlight reads and writes of the same binding in this file. Use **Expand Selection** to grow from a name to a call or enclosing block. Folding uses Crystal syntax and groups adjacent imports and comment lines.
- Follow a resolved `require` path with Ctrl+click or Cmd+click. Use F12 for a wildcard that matches several files.

For example, run **Go to Implementation** on `speak` in this uncalled method.

```crystal
def greet(pet)
  pet.wag
  pet.speak
end
```

Microlite looks for types in the active program that support both calls. A type with only `speak` drops out. Remove `pet.wag` and the list can grow. Adding calls to `greet` does not change the list. An inherited method shared by several matches appears once. Incomplete indexing and unresolved macros can leave gaps.

VS Code pairs brackets and quotes as you type. Select text and type `|` to wrap a Crystal block parameter. Double-clicking selects names such as `@@pool`, `empty?`, `save!` and `:symbol` in full. Since VS Code uses one list of word separators for the language, this also selects `Foo::Bar` as a unit. **Toggle Line Comment** uses `#` in Crystal and `/` in Slang. In ECR it wraps plain template text in `<%# … %>`. ECR tags cannot nest. Typing `<%` inserts the matching `%>`.

With VS Code’s **Editor: Auto Indent** set to `full`, Enter indents Crystal block bodies and typing a branch or `end` moves it back one level. This works independently of automatic block closing.

To insert `end` on Enter, enable `microlite.autoEnd` in Settings. It defaults to off. After a complete header such as `def total`, `class Invoice`, `if ready?` or `items.each do |item|`, the caret goes on the indented body line. Undo removes the newline and closer together. The command skips existing closers, uncertain matches, paste, multiple cursors and ECR. The manual quick fix is still available.

## Macros and blocks
Inside `{{ ... }}` and `{% ... %}`, Microlite uses the active SDK's `compiler/crystal/macros.cr` for completion, hover, F12, references, signature help and argument hints. VS Code includes this file in its bundled SDK. SDK declarations are read-only for rename.

- A parameter in `macro name(foo)` starts as an `ASTNode`. Type `foo.` for methods such as `id` and `stringify`, or `foo.id.` for `MacroId` methods.
- In `foo.is_a?(StringLiteral | SymbolLiteral)`, completion and F12 use the macro node types. Inside the positive branch, Microlite offers methods shared by both kinds.
- In `@type.methods.map { |m| m.name }`, hover on `m` shows `Def`. F12 on `name` also works in `@type.methods.map(&.name)`. A variable assigned from `@type.methods.first` keeps the type `Def | NilLiteral`.

For optional macro values, completion includes the methods available when a value is present. Check for `nil` before relying on those methods. Microlite cannot always infer the concrete node passed by a caller.

Microlite keeps the fields of a splat parameter separate. For example, `[1].zip?(["x"])` produces `Array({Int32, String?})`. In the block form, hover on the second block parameter shows `String?`. A dynamic spread with an unknown number of values can still leave later parameters unresolved.

Hover, Go to Definition and completion follow namespace aliases, typed block parameters and values passed to untyped blocks through simple yields. This includes common array and hash blocks and the standard `String.build` and `JSON.build` builders. For macros that wrap a caller's block, Microlite can trace typed proc parameters and simple assignments through a single unconditional `{{ yield }}` or `{{ block.body }}`. Go to Definition on those variables opens the macro source. When a macro forwards the entire block to a literal method call, Microlite can infer its parameters if the candidate signatures agree.

Microlite infers a method from its declaration and body, even if nobody calls it. For example, if `identity(x)` returns `x`, the parameter stays open while `identity(1)` returns `Int32` and `identity("abc")` returns `String`. If the body passes an untyped parameter directly to a method requiring a `Writer`, Microlite can suggest `: ~Writer`. For union arguments, it combines the results of reachable overloads and keeps a partial type when some combinations are unresolved.

For an untyped receiver, Microlite looks for visible types that support the operations used in the body. For example, `json.object { json.field("id", 1) }` can suggest `~JSON::Builder` without a single call to the enclosing method. This partial match can guide hover, completion and Go to Definition. Rename requires independent evidence.

Microlite can infer block parameters from assignments a macro generates before inserting `{{ block.body }}`. If the macro inserts the body more than once, the parameter may have a different type each time and Microlite leaves it unresolved.

Microlite also follows block parameters through shorthand calls such as `items.try &.each do |item|`, resolves lazy accessor bodies in the reader’s scope and shows positional arguments for `lib` functions.

Microlite follows chained assignments such as `cache[key] = item = build` and nested shorthand calls such as `items.try &.[0]?.try &.name`. If a wrapper yields an inner block parameter to its caller, Microlite can trace it through one call with an explicit receiver and no arguments, such as `value.tap { |instance| yield instance }`.

Even in an uncalled method, Microlite follows a single expression through forwarded positional or named arguments, a yielded block result, literals, tuples, zero-argument calls and simple fallbacks. For example, `{{ item }}.title` calls `title` on the argument at runtime. The compile-time operation `{{ item.title }}` can remain unknown. Bare calls inside instance methods also find macros on the surrounding class, included modules and parent classes.

The WASM worker evaluates user-defined macros as you type, including in other open files. It uses the current declaration index for type, method and annotation reflection. There’s no need to install Crystal, save the file or configure a target to try the following example.

```crystal
class Catalog
  macro expose(*keys)
    {% for key in keys %}
      def self.{{key.id}}_score(value : Int32) : Int32
        value + 1
      end
    {% end %}
  end
  expose :book, :journal
end

def preview
  Catalog.journal_score(4)
end
```

Before saving, hover over `journal_score` in the uncalled method or press F12 to reach `expose :book, :journal`. Change `:journal` to `:news` and request completion after `Catalog.`. The list should now contain `news_score` and `book_score`. Rename is disabled for generated declarations.

Go to Definition on `super` opens the ancestor method. Microlite follows implicit forwarding and can infer return types and block arguments through simple wrappers such as `delegate fetch, to: @reader`. If a call resolves through `method_missing`, Go to Definition opens the macro or the call that generated it, such as `forward_missing_to @reader`. A following call like `proxy.fetch(1).title` can still navigate to the concrete `title` method. Dynamic calls cannot be renamed safely.

A `method_added` hook can inspect a new instance method’s signature, annotations, visibility and body when its source is available. It can emit more definitions as you type. Microlite suppresses recursive notifications and leaves unsupported reflection unresolved.

Live expansion supports nested calls, arguments, splats, block syntax, conditionals, loops, collections, common string and regex operations and several hooks. It has work and output limits. Incomplete syntax, unsupported operations and missing type information can leave an invocation unresolved.

### Macro files and generators

In trusted folders, `read_file`, `read_file?` and `file_exists?` follow workspace files as you edit them. A macro can depend on a text or data file even when it is missing. Creating it, editing it without saving or discarding your edits updates the expansion. The standard ECR processor runs in Rust, including in the web extension.

For other `run` generators, use **Microlite: Allow Macro Generators for This Session** in the Command Palette. Choose a trusted local folder and confirm. This grants permission to **compile and execute project code with your account’s permissions** during analysis. It lasts for this window session. Generators require Crystal on PATH, an unpinned entrypoint and saved files. A generator may also run during a compiler check on save.

**Microlite · Partial** explains when a generator or compiler check is unavailable. The remaining editor features stay active. Generated declarations may disappear while you edit because external generators only see saved files.

For unpinned entrypoints in trusted local workspaces with Crystal installed, the optional [build check](#build-checks-on-save) can supplement these results with compiler-generated methods and selected constants. Use `"microlite.checkOnSave": false` to disable it. The live interpreter keeps working.

## Live diagnostics and quick fixes

Microlite checks unsaved Crystal and ECR buffers without running Crystal. Syntax checks stay active during indexing. They catch unfinished expressions, unclosed tags, duplicate names, invalid signatures and out-of-range integer literals.

After indexing, Microlite checks calls against the active program, even in methods nobody calls. It can flag missing or extra arguments, invalid labels, missing or unexpected blocks, and incompatible argument types. For a union, the message can show a combination of types that no overload accepts. It also checks literal initializers and returns against explicit types.

An unknown receiver, dynamic splat or missing definition can leave a call undecided. Microlite keeps those calls quiet. It checks the latest edit first and limits work in large files.

When a macro guard is undecided, Microlite tracks the types each branch might change. An unknown library version can suppress a missing-method error on an affected type while leaving unrelated typos visible. Missing imports and macros that can inject arbitrary source can still suppress these checks across the program.

In VS Code, type `foo(1` and open **Quick Fix** to insert the closing parenthesis. Microlite checks the proposed edit against the current buffer before offering it.

**Problems** labels live errors as **Microlite**. Errors from a build on save appear under **Crystal**. Editing a file clears its saved errors immediately. Use a build to verify the full program, including macro expansions and cases that live analysis leaves undecided.

## References and rename

Use **Shift+F12** to find uses across workspace files, including embedded Crystal in ECR. Microlite resolves each occurrence against its declaration and prefers unsaved text. Results can be partial where types or macro expansions are unknown.

After indexing, use **F2** on a local variable, parameter, method or constant. Renaming a method parameter preserves its external named-argument label. Microlite refuses edits when it detects ambiguous uses, unsafe overrides, conflicts, generated declarations or targets outside the workspace. Review the preview before applying a project-wide change. Dynamic references and generated code can escape static analysis.

## Formatting

With Crystal on PATH in a trusted local desktop workspace, use **Format Document** on a `.cr` file. Microlite sends the current buffer to `crystal tool format -`. If parsing fails or you edit the document during formatting, Microlite leaves the buffer alone.

To format Crystal files on save, merge this into VS Code's settings.

```json
{
  "[crystal]": {
    "editor.defaultFormatter": "nobodywasishere.microlite",
    "editor.formatOnSave": true
  }
}
```

## Build checks on save

Only files inside an open, trusted workspace folder trigger compiler checks. Standalone files still get live diagnostics.

In a trusted local VS Code workspace with `crystal` on PATH, saving a `.cr` or `.ecr` file runs `crystal build --no-codegen` in the background by default. Errors appear in **Problems** with links to the call chain. A successful check clears them. Saves within 300 ms are grouped per folder, and a newer save cancels the previous check. Microlite uses files on disk and leaves unsaved tabs alone.

Click **Microlite · Building…** in the status bar to cancel the running check. Hover to see the entrypoint. In a multi-folder workspace, each build shows its folder name and can be cancelled independently. The next save starts a fresh check.

The active entrypoint in the folder’s `.microlite.json` wins, even for specs and templates. Without one, a saved `_spec.cr` checks itself. Otherwise Microlite tries `src/entrypoint.cr`, `src/main.cr`, `src/<folder-name>.cr` and `main.cr` in order, then the saved Crystal file. ECR needs a host program that renders the template.

Custom flags such as `preview` and `mode=dev` go to Crystal as `-D` arguments. Platform flags such as `unix`, `darwin` and `win32` guide Microlite's static analysis only. Crystal determines its own target. If `stdlibPath` contains `prelude.cr`, Microlite adds it to the compiler's search path after `lib`.

The compiler checks code reachable from the target and can **run compile-time macros**. It skips code generation and linking, so those errors still require a full build. To disable checks, set `"microlite.checkOnSave": false` in VS Code.

## Try it

Save this in `user.cr`.

```crystal
class User
  def name : String
    "Ari"
  end
end
```

In the same folder, create `main.cr`.

```crystal
require "./user"

def greet(user : User)
  user.name
end
```

Press F12 on `name` to jump to its definition. Rename it to `nickname` in the definition, leave that tab unsaved and return to `main.cr`. Delete `name` after the dot and invoke completion. Microlite should suggest `nickname` even though nothing calls `greet`.

## While typing

Use `::` for names inside a module or type and `.` for methods on a receiver. Suggestions show signatures and available documentation. Microlite switches off VS Code's word suggestions by default for Crystal. Override `editor.wordBasedSuggestions` under `[crystal]` to restore them.

Hover over a method declaration to see that overload’s documentation, inferred parameter types and return type. Hover over a call to see the selected signature and its inferred result when available. Type `greet(` for signature help.

Inlay hints are off by default. Enable `microlite.inlayHints.enabled` in VS Code to see inferred types and argument names inline. VS Code’s `editor.inlayHints.enabled` must also allow hints. Hover works with hints off.

Both settings apply immediately. For example, put this in your user or workspace `settings.json` to enable hints and expand partial types in hovers and hints.

```json
{
  "microlite.inlayHints.enabled": true,
  "microlite.compactUnknowns": false
}
```

* In the original example, `greet` shows `: String` after the closing parenthesis. Microlite also labels untyped method and block parameters, variables, fields and constants. It skips explicit types and repeated assignments.
* A method returning `1` or `""` shows `: Int32 | String`. If the second path is unfinished, Microlite shows `: ~Int32`, short for `: Int32 | _`. A standalone `: _` means there is no known type. A suffix like `: String?` means `String` or `nil`.
* Completion offers methods shared by the known types. Inside `if value.is_a?(String)`, Microlite can suggest string methods and follow them to their definitions. Guards and early returns also narrow the types visible on later lines.
* At a call site, `greet(User.new)` shows `user:` before the argument. Microlite skips named arguments, matching names, splats and ambiguous argument names.

A `~` prefix means Microlite knows some possible types and could not infer the rest. Its position shows which part of the type is incomplete.

| Default display | With `"microlite.compactUnknowns": false` |
| --- | --- |
| `~Int32` | `Int32 \| _` |
| `~(Int32 \| String)` | `Int32 \| String \| _` |
| `~Int32?` | `Int32 \| Nil \| _` |
| `Array(~Int32)` | `Array(Int32 \| _)` |

## Project settings

Without configured entrypoints, Microlite follows indexed `require` edges backwards from each open file to find programs that load it. It then follows each program's imports forwards, so a view can see a model loaded by the same binary. Opening another binary leaves the first file's selection intact. Unsaved imports count. Results during indexing are provisional. A standalone file gets its own imports and prelude.

For live analysis, each shard gets one suite containing its `spec/**/*_spec.cr` files. Helpers and fixtures enter through actual requires. A sibling spec can supply a dependency that would be missing when running one file alone. To check a spec in isolation, configure it as an entrypoint. Discovery leaves build checks on save unchanged.

Hover, completion, hints and diagnostics use one preferred program. Go to Definition, Type Definition and Implementation can show several destinations for shared code. Find References includes consumers such as specs. Rename can refuse an edit when programs disagree. See [program selection](reference.md#project-settings) for precedence and limitations.

To configure targets, add `.microlite.json` to the workspace folder. Give each entrypoint a unique name to analyze the same source under different Crystal versions. For example, this configuration covers Ameba’s CLI and schema builder.

```json
{
  "entrypoints": [
    { "name": "oldest", "path": "src/cli.cr", "crystalVersion": "1.19.0", "flags": [] },
    { "name": "stable", "path": "src/cli.cr", "crystalVersion": "1.22.3", "flags": [] },
    { "name": "next", "path": "src/cli.cr", "crystalVersion": "1.23.0-dev", "flags": ["preview"] },
    { "name": "schema", "path": "src/json-schema-builder.cr", "crystalVersion": "1.22.3" }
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

The native server and trusted local VS Code sessions use an explicit `stdlibPath` or `MICROLITE_STDLIB_PATH` first. For automatic discovery they check absolute `CRYSTAL_PATH` entries, the active compiler's `crystal env CRYSTAL_PATH` result and common installation directories. The environment query is time-limited and skips project executables. It does not compile the project. Web, remote and untrusted extension sessions never spawn a compiler.

## Standard library

Microlite indexes every `.cr` source in the selected Crystal installation, including nested modules, platform bindings and compiler sources. VS Code falls back to a bundled copy of Crystal 1.22.3 with 1,646 sources. Untrusted workspaces always use that copy.

The prelude supplies types such as `String` and `Deque`. Add `require "http/client"` or `require "json"` to bring optional APIs into scope. Completion inside a require string searches the whole index. F12 opens the matching source in that same installation. Local shards take precedence.

For paths such as `c/string`, Microlite uses the project's architecture and platform flags, falling back to the desktop host. Specify `musl` for a musl target on a GNU/Linux host. This lookup leaves the configured analysis flags and compiler arguments unchanged.

## Requires and templates

* Inside `require "..."`, completion and F12 use the same resolver. Local files use `./` or `../`. A file at `lib/widgets/src/parser.cr` can be imported as `widgets/parser`. Microlite suggests files it can resolve from indexed buffers, the project's `lib` directory and the selected standard library. It does not index every directory on a custom compiler search path.
* Open a `.ecr` or `.html.ecr` file to use completion, hover, F12, signatures, type and argument hints and symbols in embedded Crystal. Control and output tags share scope, including across markup on the same line. HTML, escaped tags and ECR comments are ignored.
* Microlite follows `ECR.render`, `ECR.embed`, `ECR.def_to_s` and macro wrappers in the selected program. Templates inherit the receiver and variables visible at the insertion point, including block parameters and narrowing. F12 can show several callers. Member completion keeps only names shared by those callers. In layouts, `yield` uses the declared block result or infers it from matching blocks in the active program, including unsaved callers in other files. F12 jumps to those blocks. If the search exceeds 64 candidate files or 64 block calls, only an explicit result type remains available.
* Paths relative to the project root or `#{__DIR__}` take precedence. When there is no precise match, Microlite can still use an unresolved render helper or a matching path suffix. For other template extensions, set `"files.associations": {"**/views/*.html": "html.ecr"}` in VS Code.
* If a macro inserts generated Crystal with `{{ read_file(path).id }}`, Microlite can follow balanced Crystal location markers in an already indexed file back to the original template. Hover, completion, hints and navigation use the unsaved template. A leading `~` marks partial type information because a generator may rewrite the code. Microlite does not rerun an external preprocessor that produced the file. Missing markers, dynamic paths and unsupported macro operations can leave the caller unknown.

## Scope

This preview provides highlighting, formatting, compiler checks on save, live diagnostics, quick fixes, references, guarded rename, definition, hover, completion, signature help, type and argument hints and document and workspace symbols. It follows relative requires, including `/*` and `/**`, and uses open buffers in preference to disk. Background discovery covers up to 10,000 Crystal files. If a scan hits that limit or a read fails, navigation can be incomplete and rename stays disabled.

Type inference and overload selection are partial. Compiler reflection needs trusted local save checks. Running other generators during analysis requires separate session permission. Other installed Crystal language servers can supply additional or duplicate results.
