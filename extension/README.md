# Uvite

Crystal navigation for VS Code. Open a folder containing `.cr` files. The extension starts a bundled WebAssembly worker. No Crystal installation or build step is needed.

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

Press F12 on `name` to jump to its definition. Rename it to `nickname` in the definition, leave that tab unsaved and return to `main.cr`. Delete `name` after the dot and invoke completion. Uvite should suggest `nickname` even though nothing calls `greet`.

## While typing

Use `::` for names inside a module or type and `.` for methods on a receiver. Suggestions show signatures and available documentation. Uvite switches off VS Code's word suggestions by default for Crystal. Override `editor.wordBasedSuggestions` under `[crystal]` to restore them.

Type `greet(` for signature help. With `editor.inlayHints.enabled` set to `on`, `greet(User.new)` shows a `user:` hint. Named arguments, matching names, splats and ambiguous labels are skipped. Hints do not edit the file.

## Project settings

Open the project root. Uvite tries `src/entrypoint.cr`, `src/main.cr`, `src/<folder-name>.cr` and `main.cr` in order. It uses the first program whose relative requires reach the open file. Otherwise it follows the file's own requires. Files from unrelated programs and specs stay separate.

For a different target, put an optional `.uvite.json` in the workspace folder and reload the VS Code window or restart the server. All fields are optional.

```json
{
  "entrypoint": "src/web.cr",
  "flags": ["unix", "preview"]
}
```

* `entrypoint` is a path relative to that folder. An explicit entrypoint replaces automatic selection.
* `flags` lists names or `name=value` strings without `-D`. Uvite can select top-level `if`, `unless`, `elsif` and `else` macro branches containing literal requires and comments. It recognizes a single `flag?(:name)` or `flag?("name")` with optional `!`. Missing flags are false, including platform flags. Compound conditions and general macro expansion are unsupported.
* `stdlibPath` can point to a Crystal source directory containing `string.cr`, using an absolute or folder-relative path. One source tree serves the session. The first configured folder wins.

VS Code looks for local Crystal sources on trusted desktop workspaces. It falls back to 39 bundled core files, including `String`, `Bool`, `Array` and `Hash`. Untrusted workspaces always use the bundle.

## Scope

This preview provides definition, hover, completion, signature help, parameter inlays and document symbols. It follows relative requires, including `/*` and `/**`, and uses open buffers in preference to disk. Background discovery covers up to 10,000 Crystal files. Results can be incomplete during indexing.

Type inference and overload selection are partial. Shard discovery, general macro expansion, diagnostics and rename are still ahead. Uvite never runs project code. Other installed Crystal language servers can supply additional or duplicate results.
