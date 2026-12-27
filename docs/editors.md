# Microlite in other editors

Use the native `microlite --stdio` server for [Neovim](#neovim), [Helix](#helix), [Vim](#vim), [Zed](#zed) and [other LSP clients](#other-clients). The [VS Code extension](vscode.md) runs its own WebAssembly copy.

## Install the server

Starting with 0.42.3, **Releases** includes prebuilt `microlite-<target>` archives for macOS, Linux (glibc 2.28 or newer) and Windows. Extract `microlite` somewhere on `PATH`.

To build it yourself from a Microlite checkout, with stable Rust, a C compiler, Node.js and the [Tree-sitter CLI](https://github.com/tree-sitter/tree-sitter/releases/tag/v0.27.2) 0.27.2 on `PATH`, run

```sh
cargo install --path . --bin microlite --locked
microlite --help
```

Cargo normally installs to `~/.cargo/bin`. If the editor cannot find `microlite`, use the full executable path in the configuration below. On Windows the executable is `microlite.exe`.

Open the project folder containing `shard.yml` or [`.microlite.json`](reference.md#project-settings). Start with the defaults. Microlite follows `require` paths and uses the selected entrypoint when it reaches your file. Restart the server after changing project settings.

## Neovim

Add this to `init.lua`. It uses Neovim’s built-in LSP client and the configuration API introduced in 0.11.

```lua
vim.filetype.add({ extension = { ecr = 'ecr' } })
vim.lsp.config('microlite', {
  cmd = { 'microlite', '--stdio' },
  filetypes = { 'crystal', 'ecr' },
  root_markers = { '.microlite.json', 'shard.yml', '.git' },
})
vim.lsp.enable('microlite')
```

Open a `.cr` file, check `:checkhealth vim.lsp` and press `gri` on a method name for implementations. Use `K` for hover. If you already have an ECR filetype, keep it and use its name in `filetypes`.

The [headless test](../tests/neovim.lua) ran on Neovim 0.13.0. It checks cross-file definition and implementation, an unsaved edit and an ECR template.

## Helix

Merge this into `~/.config/helix/languages.toml` or the project’s `.helix/languages.toml`. Update any existing Crystal entry in place. The explicit server list replaces the default Crystal language servers.

```toml
[language-server.microlite]
command = "microlite"
args = ["--stdio"]

[[language]]
name = "crystal"
language-servers = ["microlite"]
```

For ECR navigation, add a second language entry.

```toml
[[language]]
name = "ecr"
scope = "text.html.ecr"
file-types = ["ecr"]
roots = ["shard.yml", ".microlite.json"]
grammar = "embedded-template"
language-servers = ["microlite"]
```

Run `hx --health crystal` from the project root. After the server starts, use `gd` for definition and `gi` for implementation. Both worked in Crystal and ECR on Helix 25.07.1. To check live diagnostics, type `foo(1` and then close the parenthesis. The error clears before you save. Helix receives diagnostics from Microlite on open and edit. Clients that support pulling diagnostics can request them directly. The ECR entry enables navigation. Highlighting and indentation depend on Helix’s grammar queries.

## Vim

Install [yegappan/lsp](https://github.com/yegappan/lsp) and add the following to `.vimrc` after the plugin configuration.

```vim
filetype plugin on
autocmd BufRead,BufNewFile *.cr setfiletype crystal
autocmd BufRead,BufNewFile *.ecr setfiletype ecr
autocmd User LspSetup call LspAddServer([#{
      \ name: 'microlite',
      \ filetype: ['crystal', 'ecr'],
      \ path: exepath('microlite'),
      \ args: ['--stdio'],
      \ rootSearch: ['.microlite.json', 'shard.yml']
      \ }])
```

Use `:LspGotoDefinition` and `:LspGotoImpl`. Vim 9.1.1752 with [plugin revision c6bf81c9](https://github.com/yegappan/lsp/tree/c6bf81c9e28c47fd8b16a358376db447ed4577ae) passed definition checks in Crystal and ECR and implementation lookup on an untyped Crystal parameter.

## Try it

In a Crystal project, save these two files.

**`src/animals.cr`**

```crystal
abstract class Animal
  abstract def speak : String
end

class Dog < Animal
  def wag; end
  def speak; "woof"; end
end

class Cat < Animal
  def speak; "meow"; end
end
```

**`src/main.cr`**

```crystal
require "./animals"

def greet(pet)
  pet.wag
  pet.speak
end

def show(pet : Animal)
  pet.speak
end
```

1. On `speak` in `show`, Go to Definition opens the abstract method. Go to Implementation finds both `Dog#speak` and `Cat#speak`.
2. On `speak` in `greet`, Go to Implementation finds only `Dog#speak`. Only `Dog` also has `wag`.
3. Delete `pet.wag` without saving and try again. Both methods now match. Neither method needs a caller.

## Other clients

Launch `microlite` with the argument `--stdio` for `.cr` and optionally `.ecr` files. The server uses full-document synchronization and UTF-16 positions. Send the project folder in `workspaceFolders` or `rootUri` during initialization. Disable any competing Crystal server if results appear twice.

The examples below were checked against the editors’ configuration files. They have not been tested in a running editor.

### Sublime Text

Install [LSP](https://github.com/sublimelsp/LSP) and the [Crystal syntax](https://github.com/crystal-lang-tools/sublime-crystal). Run **Preferences: LSP Server Configurations** and merge this entry into [LanguageServers.sublime-settings](https://github.com/sublimelsp/LSP/blob/main/LanguageServers.sublime-settings).

```json
{
  "microlite": {
    "enabled": true,
    "command": ["microlite", "--stdio"],
    "selector": "source.crystal"
  }
}
```

### Kate

Enable **LSP Client** in **Settings → Configure Kate → Plugins**. Under **LSP Client → User Server Settings**, merge this into the existing configuration for [Kate 26.12](https://github.com/KDE/kate/blob/v26.12.0/addons/lspclient/settings.json).

```json
{
  "servers": {
    "crystal": {
      "highlightingModeRegex": "^Crystal$",
      "servers": {
        "microlite": {
          "command": ["microlite", "--stdio"],
          "rootIndicationFileNames": [".microlite.json", "shard.yml", ".git"]
        }
      }
    }
  }
}
```

For [Kate 26.08 and earlier](https://github.com/KDE/kate/blob/v26.08.0/addons/lspclient/settings.json), move `command` and `rootIndicationFileNames` alongside `highlightingModeRegex` and remove the inner `servers` object.

### Zed

Install the [Crystal extension](https://github.com/crystal-lang-tools/zed-crystal) (0.0.9 or later) from **zed: extensions**. Crystalline is the default server for Crystal.

Microlite is opt-in for both Crystal and ECR. To try it, merge this example into your Zed settings. Omit either language to leave its settings unchanged.

```json
{
  "languages": {
    "Crystal": { "language_servers": ["microlite"] },
    "ECR": { "language_servers": ["microlite"] }
  }
}
```

For `.jbuilder` templates, add `"file_types": { "Crystal": ["jbuilder"] }`.

This replaces the default servers for each language. If you use ameba-ls for linting, list it alongside Microlite with `["microlite", "ameba-ls"]`.

The extension looks for `microlite` on `$PATH` and runs it with `--stdio`. If it can't find the executable, it downloads the latest release on Apple silicon Macs, Linux (x64 and arm64), and Windows (x64). If you're offline, it can reuse a cached release.

To show inlay hints in Crystal files and display partially known types as `String | _` instead of `~String`, use these settings.

```json
{
  "languages": {
    "Crystal": {
      "language_servers": ["microlite"],
      "inlay_hints": { "enabled": true }
    }
  },
  "lsp": {
    "microlite": {
      "initialization_options": { "compactUnknowns": false }
    }
  }
}
```

Restart the language server after changing initialization options. If your project has a specific entrypoint, define it in [`.microlite.json`](reference.md#project-settings) at the project root. Microlite uses the first entry unless you set `activeEntrypoint` in that file.

To use a local build, set `lsp.microlite.binary.path` to the executable in your user settings.

#### Macros

Microlite interprets macros as you type, including in unsaved files. These operations work without the Crystal compiler or `--macros`.

- `read_file`, `read_file?` and `file_exists?` resolve relative paths from the project root. The interpreter only reads files inside the workspace and prefers unsaved text when Zed supplies it. For a missing file, `read_file?` returns `nil` and `read_file` stays unresolved. A denied read stays unresolved even with `read_file?`.
- Microlite handles `run("ecr/process", filename, buffer)` internally when it resolves to Crystal’s standard ECR processor. A project generator with the same name counts as an external generator.

**Only use `--macros` in projects you trust.** It lets Microlite run project code through the installed Crystal compiler in two ways.

- After indexing and when you save a Crystal or ECR file, Microlite can run `crystal build --no-codegen` to discover generated methods and constants.
- During analysis, it can compile and run external generators called by `run(...)` macros.

To opt in, add the following to the project’s `.zed/settings.json`. Zed replaces the default arguments, so the example includes `--stdio`.

```json
{
  "lsp": {
    "microlite": {
      "binary": { "arguments": ["--stdio", "--macros"] }
    }
  }
}
```

Setting `"macros": true` in `.microlite.json` or `initialization_options` doesn’t grant permission. If the active entrypoint pins `crystalVersion`, Microlite skips both [compiler reflection](reference.md#optional-compiler-reflection) and external generators. Live interpretation still works.

## Troubleshooting

The native server logs startup and indexing status to stderr. To inspect individual requests in Zed, open **dev: open language server logs** and select Microlite.

- **No standard library results** — Native Microlite looks for Crystal sources using `CRYSTAL_PATH`, `crystal env CRYSTAL_PATH` and common install directories. Set `MICROLITE_STDLIB_PATH` to the absolute directory containing `string.cr` if discovery fails. A Crystal executable is optional.
- **Missing project methods** — Check the project root, active entrypoint, flags and required files. See [project settings](reference.md#project-settings). If the editor does not send file watcher events, restart after changing files outside it.
- **No build or formatting on save** — These are VS Code extension features. Native Microlite provides live analysis on unsaved buffers. The optional [`--macros` mode](reference.md#optional-compiler-reflection) executes project macros after indexing and on save, and runs generators on demand. Enable it only in trusted workspaces. Direct file reads and the SDK ECR processor work without this option.
