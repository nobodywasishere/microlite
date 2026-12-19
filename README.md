<p align="center">
  <img src="extension/icon.png" alt="Microlite icon" width="96">
</p>

# Microlite

A language server for [Crystal](https://crystal-lang.org) that works as you type, with no compiler run needed. Microlite provides completion, hover with inferred types, diagnostics, Go to Definition, Go to Implementation, Find References, and rename. These work on unsaved buffers, in methods nothing calls yet, and inside ECR templates.

It ships as a [VS Code extension](https://marketplace.visualstudio.com/items?itemName=nobodywasishere.microlite) and as a native `microlite --stdio` server for [Neovim, Helix, Vim, Zed, and other editors](docs/editors.md).

## How it works

Microlite is written in Rust. It parses Crystal with [tree-sitter](https://tree-sitter.github.io), indexes the declarations reachable from your entrypoint's `require` graph and infers types from method bodies and declarations, without needing callers. A built-in macro interpreter expands most Crystal macros live, including `{{ }}` and `{% %}` code, `method_added` hooks and the standard ECR generator. The same engine runs natively and as a WebAssembly worker inside VS Code, so the extension needs no installed compiler. If Crystal is installed, VS Code can also format files and run `crystal build --no-codegen` on save.

Static analysis can't see everything the compiler sees. Results can be partial when a type depends on callers or an unresolved macro. Rename refuses edits it can't prove safe. See the [feature overview](FEATURES.md#feature-overview) for specific limits.

## How this was built

Most of Microlite's code and documentation was written by AI coding agents, under human direction and review. We rely on testing rather than line-by-line authorship to keep it correct:

- More than 1,300 Rust tests through the public request API, plus Node tests that compare the native and WebAssembly hosts
- Seeded random edit replays that compare incremental and fresh answers at every step
- A [snapshot corpus](bench/snapshot/README.md) of pinned editor responses on the Crystal standard library, Kemal, Ameba and Lucky
- Go to Definition results checked against call targets traced by the Crystal compiler, with a [timing and accuracy gate](bench/phase-baseline.md) for every release

Expect rough edges. Bug reports with a small reproduction are very welcome.

## Install

**VS Code**

- **Marketplace:** search Extensions for `@id:nobodywasishere.microlite` and select **Install**.
- **VSIX:** download `microlite-*.vsix` from **Releases**, then run **Extensions: Install from VSIX…** in the Command Palette.

Open your project folder and a `.cr` file. The extension bundles the language server and the Crystal standard library.

**Other editors:** download a `microlite-<target>` archive from **Releases**, or build the native server with `cargo install --path . --bin microlite --locked`. Then follow the [editor guide](docs/editors.md). In [Zed](docs/editors.md#zed), enable Microlite in the Crystal extension (0.0.9 or later) to download the server automatically on supported platforms.

## Documentation

- [VS Code guide](docs/vscode.md)
- [Other editors](docs/editors.md)
- [Reference](docs/reference.md), which covers project settings, macros, diagnostics, rename and the MCP server for coding agents
- [Features and release notes](FEATURES.md)
- [Development](docs/development.md) and [benchmark tools](bench/README.md)
- [Macro API coverage](docs/macro-api.md)

## Other Crystal tooling

Microlite builds on the work of the Crystal tooling community. It bundles the TextMate grammar from [vscode-crystal-lang](https://github.com/crystal-lang-tools/vscode-crystal-lang) and a modified [tree-sitter-crystal](https://github.com/crystal-lang-tools/tree-sitter-crystal). Other Crystal language tools include:

- [Crystalline](https://github.com/elbywan/crystalline)
- [Lattice](https://codeberg.org/DaZhi-the-Revelator/lattice)
- [crystal_lsp](https://github.com/skuznetsov/crystal_lsp)
- [Liger](https://github.com/nobodywasishere/liger)
- [ameba-ls](https://github.com/crystal-lang-tools/ameba-ls), for [Ameba](https://github.com/crystal-ameba/ameba) lint results
