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

## Scope

This preview provides definition, hover, completion and document symbols. It follows relative requires, including `/*` and `/**`, and uses open buffers in preference to disk. Background discovery covers up to 10,000 Crystal files. Results can be incomplete during indexing.

Type information is partial. Shard and standard library discovery, macro expansion, full overload resolution, diagnostics and rename are still ahead. Uvite never runs project code. Other installed Crystal language servers can supply additional or duplicate results.
