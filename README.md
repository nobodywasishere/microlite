# Uvite

A small Crystal language server in Rust. The native executable and the VS Code extension use the same parser, declaration index and type queries. Both run without an installed Crystal compiler.

## Use it

In VS Code, choose **Extensions → Install from VSIX…** and select `extension/uvite-0.1.0.vsix`. Open a folder with Crystal files. Try the [two-file example](extension/README.md) to see unsaved changes and completion in an uncalled method.

In another editor, configure `uvite --stdio` as the language server for Crystal. The server accepts full document synchronization and UTF-16 positions. For a single lookup from the shell, pass a file and a 1-based line and UTF-16 column.

```sh
uvite inspect src/main.cr:12:5
```

`inspect` returns definition and hover as JSON. It scans the nearest directory containing `shard.yml` or the source file's directory.

## How it works

* The pinned [Crystal grammar](grammar/README.md) generates a C parser in Cargo's build directory. Each open file retains a tree. A text update becomes one UTF-8 edit and an incremental parse. Uvite rebuilds the changed file's index and discards closed files' trees.
* Requests walk the current file's relative requires, including `/*` and `/**`. Open documents override disk entries. Background discovery stops at 10,000 Crystal files. Results can be partial while indexing.
* Definition, hover, completion and document symbols use declarations and lexical scope. Simple type queries follow annotations, assignments, constructor calls, literals and methods returning a parameter or `self`. Ambiguous results can remain unknown. A syntax error can retain usable parameters and statements.
* The extension reads files through VS Code and sends text to a dedicated WASM worker. The native host reads files and speaks JSON-RPC over stdio. Neither host executes project code.

This is an early preview. There is no implicit standard library, shard search path, macro expansion, complete constraint solver, full overload resolution, diagnostics, references or rename yet.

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
UVITE="$PWD/target/release/uvite" node --test extension/test/*.mjs
sh extension/test/editor.sh
```

The Node tests replay edits over native stdio and WASM, compare an incremental result with a fresh parse and exercise the worker. The editor test runs `code` in an isolated profile under `target/`. Set `CODE` to the VS Code CLI path if needed.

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
| [Document symbols](tests/symbols.rs) | Wrong owner, kind, signature, ordering, name selection or enclosing range. Includes FFI, macros, generics and broken declarations. |
| [Native process](tests/stdio.rs) | Divergence between inspect and stdio, stale files or overlays, workspace leakage, protocol and lifecycle errors. |
| [Host parity](extension/test/parity.mjs) and [worker](extension/test/worker.mjs) | Disagreement across native stdio and WASM, including a real worker, the four providers, Unicode and unsaved edits. Set `UVITE` as above to enable the native comparisons. |
| [Provider bridge](extension/test/providers.mjs) | Late, cancelled or misrouted responses, out-of-order disk reads, save and close races, worker failure, or broken browser messaging under a Node shim. |
| [VS Code](extension/test/editor.cjs) | Wrong results in an isolated desktop extension host, including completion replacement ranges and changes to unsaved files. Set `UVITE_EXTENSION` to the extracted VSIX's `extension` directory to test the packaged files. |

For a read-only check against local Crystal and Ameba checkouts, build the WASM module and run the command below. The two paths are repository roots. The test verifies the names and ranges of every emitted symbol and follows a known call in each repository through an in-memory rename and discard. If an upstream anchor moves, check the new declaration before changing the expectation.

```sh
node tests/projects.mjs ../crystal ../ameba
```

## Measure

`bench.mjs` indexes a directory and times three queries at one position in the WASM module. Give it the first character of a method name. These examples assume sibling checkouts of Ameba and Crystal. Check the source positions if the files have changed.

```sh
node bench.mjs ../ameba src/ameba.cr:36:24
node bench.mjs ../crystal/src compiler/crystal.cr:15:18
```

Each figure covers 100 warm calls after 10 warmups, including JSON transport into WASM. Inspect the printed sample answers alongside timings. These measurements exclude worker scheduling and editor overhead. The indexed file count includes files outside the require graph.
