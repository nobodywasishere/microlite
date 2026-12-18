# Microlite

Crystal language support that works as you type, with no compiler run needed. Completion, hover, navigation and diagnostics work on unsaved files, in methods nothing calls yet and inside ECR templates.

Microlite is a preview. Its language server runs inside VS Code as a WebAssembly worker and bundles the Crystal 1.22.3 standard library, so you don't need Crystal installed to start.

## Features

- **Completion and hover with inferred types.** Microlite infers types from method bodies without needing callers, so `def greet(user)` gets useful results before anything calls it.
- **Navigation.** Go to Definition, Type Definition and Implementation, Find References, workspace symbol search and links on `require` paths.
- **Safe rename.** Renames locals, parameters, methods and constants across files, and refuses edits it can't prove safe.
- **Live diagnostics.** Flags syntax errors, wrong argument counts or types, missing blocks and misspelled methods as you type, with quick fixes for some syntax errors.
- **Macros as you type.** Expands most Crystal macros live, including `{% for %}` loops, `method_added` hooks and `record`, so generated methods appear in completion without saving.
- **ECR templates.** Completion, hover and navigation inside `<% %>` tags, using the variables of the code that renders the template.
- **Highlighting** for Crystal, ECR, Slang and Crystal code blocks in Markdown.
- **With Crystal installed:** format documents with `crystal tool format`, and check saved files with `crystal build --no-codegen` in trusted folders.

## Getting started

1. Open a folder containing `shard.yml`, then open a `.cr` file. The status bar shows **Microlite · Indexing…** until the project and standard library are scanned.
2. Disable any other Crystal extension to avoid duplicate results.
3. Optionally, install Crystal for formatting and build checks on save. To format on save, add this to your settings.

   ```json
   "[crystal]": {
     "editor.defaultFormatter": "nobodywasishere.microlite",
     "editor.formatOnSave": true
   }
   ```

Microlite finds your program's entrypoint automatically. For projects with several programs, Crystal versions or `-D` flags, add a [`.microlite.json`](https://github.com/nobodywasishere/microlite/blob/main/docs/reference.md#project-settings) and switch between them with **Microlite: Select Entrypoint**.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `microlite.inlayHints.enabled` | `false` | Show inferred types and argument names inline. |
| `microlite.compactUnknowns` | `true` | Write partially known types as `~String` instead of `String \| _`. |
| `microlite.checkOnSave` | `true` | Check saved files with the Crystal compiler in trusted local folders. |
| `microlite.autoEnd` | `false` | Insert a missing `end` when you press Enter after a block header. |

In types, `_` means unknown and a leading `~` means some possible types are unknown.

## Things to know

- Microlite approximates Crystal's type system without the compiler. Results can be partial where types depend on callers or on macros it can't expand. Run a build to check the whole program.
- Build checks on save run the Crystal compiler, which can **execute compile-time macros** in your project. They only run in trusted folders. Set `microlite.checkOnSave` to `false` to turn them off.
- Macros that use `run` to call external generators stay unresolved unless you run **Microlite: Allow Macro Generators for This Session**, which compiles and runs project code.

## About

Microlite's code and documentation were written mostly by AI coding agents, under human direction and review, and are checked by more than 1,300 tests. [Bug reports](https://github.com/nobodywasishere/microlite/issues) with a small example are very welcome.

[Full VS Code guide](https://github.com/nobodywasishere/microlite/blob/main/docs/vscode.md) · [Reference](https://github.com/nobodywasishere/microlite/blob/main/docs/reference.md) · [Other editors](https://github.com/nobodywasishere/microlite/blob/main/docs/editors.md) · [Release notes](https://github.com/nobodywasishere/microlite/blob/main/FEATURES.md) · [Source](https://github.com/nobodywasishere/microlite) · [MIT license](https://github.com/nobodywasishere/microlite/blob/main/LICENSE)
