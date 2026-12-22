<p align="center">
  <img src="extension/icon.png" alt="Microlite icon" width="96">
</p>

# Microlite

A language server for [Crystal](https://crystal-lang.org) that works as you type. You get completion, hover with inferred types, diagnostics, navigation, and rename in unsaved files, in methods nothing calls yet, and inside ECR templates.

Microlite is a preview, so expect rough edges. [Bug reports](https://github.com/nobodywasishere/microlite/issues) with a small example are very welcome.

## Install

**VS Code:** install [Microlite from the Marketplace](https://marketplace.visualstudio.com/items?itemName=nobodywasishere.microlite), then open your project folder and a `.cr` file. You don't need Crystal installed. **Releases** also has a VSIX for manual installation.

**Zed:** enable Microlite in the Crystal extension, version 0.0.9 or later. See the [Zed setup](docs/editors.md#zed).

**Neovim, Helix, Vim, and other editors:** download the `microlite` archive for your platform from [Releases](https://github.com/nobodywasishere/microlite/releases) and follow the [editor guide](docs/editors.md).

Outside VS Code, Microlite needs Crystal's standard library, which comes with Crystal.

## What to expect

Microlite reads your code without running the compiler, so it can't see everything the compiler sees. Some types stay partly unknown, especially when they depend on callers or complex macros. Rename refuses edits it can't prove safe. The [feature overview](FEATURES.md#feature-overview) lists the limits.

With Crystal installed, the VS Code extension can also format files and check them with the compiler when you save.

## Documentation

- [VS Code guide](docs/vscode.md)
- [Other editors](docs/editors.md)
- [Reference](docs/reference.md), including project settings and the MCP server for coding agents
- [Features and release notes](FEATURES.md)
- [Development](docs/development.md)

## How this was built

Most of Microlite's code and documentation was written by AI coding agents, under human direction and review. Automated tests check its answers, including comparisons with the Crystal compiler. See [Development](docs/development.md) for how it works and how it's tested.

## Other Crystal tooling

Microlite builds on the work of the Crystal tooling community. It uses the syntax highlighting from [vscode-crystal-lang](https://github.com/crystal-lang-tools/vscode-crystal-lang) and the parser from [tree-sitter-crystal](https://github.com/crystal-lang-tools/tree-sitter-crystal), both with changes. Other Crystal language tools include:

- [Crystalline](https://github.com/elbywan/crystalline)
- [Lattice](https://codeberg.org/DaZhi-the-Revelator/lattice)
- [crystal_lsp](https://github.com/skuznetsov/crystal_lsp)
- [Liger](https://github.com/nobodywasishere/liger)
- [ameba-ls](https://github.com/crystal-lang-tools/ameba-ls), for [Ameba](https://github.com/crystal-ameba/ameba) lint results
