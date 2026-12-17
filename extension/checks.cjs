// Node extension host only. The compiler sees the saved project on disk.
// Its diagnostics never block a save or enter the interactive WASM worker.
const path = require("node:path");
const { readFile, stat } = require("node:fs/promises");
const { runBuild } = require("./build-process.cjs");
const { reflection, declarations } = require("./expansions.cjs");

// These names can describe the target to Microlite's static analysis. Passing
// them as -D would force foreign platform branches on a different machine.
// Crystal::Program#flags_for_target already supplies them to the compiler.
const targetFlags = new Set([
  "unix", "darwin", "linux", "win32", "windows", "android", "solaris",
  "bsd", "freebsd", "netbsd", "openbsd", "dragonfly", "wasm", "wasi", "wasip1", "wasip2",
  "x86_64", "i386", "aarch64", "arm", "armhf", "wasm32", "avr", "bits16", "bits32", "bits64",
  "msvc", "gnu", "musl", "apple"
]);

function inside(root, file) {
  const relative = path.relative(root, file);
  return !path.isAbsolute(relative) && relative !== ".." && !relative.startsWith(".." + path.sep);
}

async function exists(file) {
  try { return (await stat(file)).isFile(); }
  catch (error) {
    if (error.code !== "ENOENT" && error.code !== "ENOTDIR") throw error;
    return false;
  }
}

// Both the save check and a run generator build target the local host.
async function configureBuild(command, args, cwd, flags, stdlibPath) {
  for (const flag of flags || []) {
    if (!targetFlags.has(flag)) args.push("-D", flag);
  }
  if (stdlibPath) {
    const sdk = path.resolve(cwd, stdlibPath);
    if (await exists(path.join(sdk, "prelude.cr"))) {
      const env = command.options.env;
      env.CRYSTAL_PATH = ["lib", sdk, env.CRYSTAL_PATH].filter(Boolean).join(path.delimiter);
    }
  }
}

async function target(root, saved, entrypoint) {
  if (entrypoint) {
    const file = path.resolve(root, entrypoint.replaceAll("\\", "/"));
    if (!inside(root, file) || !await exists(file)) {
      throw new Error("Cannot find a Crystal entrypoint inside this folder at " + entrypoint);
    }
    return file;
  }
  if (saved.endsWith("_spec.cr")) return saved;
  for (const name of ["src/entrypoint.cr", "src/main.cr", "src/" + path.basename(root) + ".cr", "main.cr"]) {
    const file = path.join(root, name);
    if (await exists(file)) return file;
  }
  // A template needs a host program. Never compile HTML as a Crystal file.
  if (saved.endsWith(".cr")) return saved;
}

// Crystal writes one JSON array per exception, outer frame first. Warnings,
// macro output and linker messages can precede it even with --format json.
function trace(result) {
  for (const output of [result.stderr, result.stdout]) {
    for (const line of output.split(/\r?\n/).reverse()) {
      if (!line.trimStart().startsWith("[")) continue;
      try {
        const data = JSON.parse(line);
        if (Array.isArray(data) && data.some(entry => typeof entry?.message === "string")) {
          return data.filter(entry => typeof entry?.message === "string" && entry.message);
        }
      } catch { /* unrelated output */ }
    }
  }
  return [];
}

function issue(vscode, file, message, range = new vscode.Range(0, 0, 0, 0)) {
  const diagnostic = new vscode.Diagnostic(range, message, vscode.DiagnosticSeverity.Error);
  diagnostic.source = "Crystal";
  return [vscode.Uri.file(file), [diagnostic]];
}

async function failure(vscode, root, entry, result) {
  const frames = trace(result);
  const last = frames.at(-1);
  if (!last) {
    const text = result.stderr.trim() || result.stdout.trim() || "Crystal exited with code " + result.code;
    return issue(vscode, entry, text.slice(-4096));
  }

  const sources = new Map(), locations = [];
  let macro;
  for (const frame of frames) {
    if (!frame.file || typeof frame.file !== "string" || !Number.isInteger(frame.line)) continue;
    const file = path.resolve(root, frame.file);
    // Expanded macro source can carry its caller's filename but virtual line
    // numbers. Keep the actual invocation unless Crystal identifies a new file.
    if (!inside(root, file) || file === macro) continue;
    if (!sources.has(file)) {
      const source = await readFile(file, "utf8").catch(() => undefined);
      sources.set(file, source?.split(/\r?\n/));
    }
    const row = frame.line - 1;
    const line = sources.get(file)?.[row];
    if (line === undefined) continue;
    const column = Math.max(0, (frame.column || 1) - 1);
    // Crystal counts Unicode characters and VS Code counts UTF-16 code units.
    const chars = Array.from(line);
    const offset = n => chars.slice(0, n).join("").length;
    const range = new vscode.Range(row, offset(column), row, offset(column + Math.max(1, frame.size || 1)));
    locations.push({ file, range, message: frame.message });
    if (frame.message.startsWith("expanding macro")) macro = file;
  }
  const primary = locations.pop();
  if (!primary) return issue(vscode, entry, last.message);
  const report = issue(vscode, primary.file, last.message, primary.range);
  const diagnostic = report[1][0];
  diagnostic.relatedInformation = locations.map(item => new vscode.DiagnosticRelatedInformation(
    new vscode.Location(vscode.Uri.file(item.file), item.range), item.message
  ));
  return report;
}

function register(context, vscode, settingsFor, compiler, build = runBuild, client) {
  const { workspace, languages, Uri } = vscode;
  const projects = new Map();
  const log = vscode.window.createOutputChannel("Microlite Build");
  const enabled = uri => workspace.isTrusted && workspace.getConfiguration("microlite", uri).get("checkOnSave", true);

  let nextBuildId = 0;
  function showBuild(state, entry) {
    const folder = workspace.workspaceFolders?.length > 1 && workspace.getWorkspaceFolder(state.root);
    const id = folder ? "microlite.build." + folder.index : "microlite.build";
    const item = vscode.window.createStatusBarItem(id, vscode.StatusBarAlignment.Left);
    item.name = "Microlite Crystal build";
    item.text = "$(loading~spin) Microlite · Building" + (folder ? " " + folder.name : "") + "… $(close)";
    item.tooltip = "Click to cancel Crystal build\n" + entry;
    state.buildId = ++nextBuildId;
    item.command = { command: "microlite.cancelBuild", title: "Cancel Crystal build",
      arguments: [state.root.toString(), state.buildId] };
    item.show();
    return item;
  }

  function hideBuild(state) {
    state.status?.dispose();
    state.status = undefined;
  }

  function cancel(state) {
    clearTimeout(state.timer);
    state.abort?.abort();
    hideBuild(state);
  }

  async function check(state, root, saved, signal) {
    const cwd = root.fsPath;
    let anchor = path.join(cwd, ".microlite.json");
    let report;
    try {
      const settings = await settingsFor(root);
      if (!settings || signal.aborted) return;
      const selected = settings.entrypoints?.find(e => e.name === settings.activeEntrypoint);
      const entry = await target(cwd, saved, selected?.path);
      if (signal.aborted) return;
      if (!entry) return state.diagnostics.clear();
      anchor = entry;
      const command = await compiler();
      if (signal.aborted) return;
      client?.generators?.compilerMissing(root.toString(), !command);
      if (!command) {
        state.diagnostics.clear();
        log.appendLine("No Crystal compiler on PATH. Skipping build in " + cwd);
        return;
      }
      const args = ["build", "--no-codegen", "--no-debug", "--no-color", "--error-trace", "--format", "json"];
      await configureBuild(command, args, cwd, selected?.flags, settings.stdlibPath);
      args.push(entry);
      if (signal.aborted || !enabled(root)) return;
      // Show one indicator across reflection and any retry, only once Crystal runs.
      const run = (cmd, argv) => {
        state.status ??= showBuild(state, entry);
        return build(cmd, argv, cwd, signal);
      };
      let result;
      // A configured language level can differ from the installed compiler.
      // Keep its diagnostics, but never merge its expansions into that index.
      if (!selected?.crystalVersion && client && workspace.workspaceFolders?.some(f => f.uri.toString() === root.toString())) {
        // Wait for the disk index before taking a ticket. A later file event
        // invalidates this build even when it came from outside the editor.
        const rootUri = root.toString();
        try {
          await client.filesReady;
          if (signal.aborted || !enabled(root)) return;
          const ticket = await client.request("microlite/beginExpansions", { rootUri });
          const probe = await reflection(entry, cwd);
          if (signal.aborted || !enabled(root)) return;
          const instrumented = [...args.slice(0, -1), "--stdin-filename", entry];
          result = await run({ ...command, input: probe.input }, instrumented);
          if (signal.aborted || !enabled(root) || !result) return;
          const frames = trace(result);
          if (result.code !== 0 && (!frames.length || frames.some(frame =>
            frame.file && path.resolve(cwd, frame.file) === entry && frame.line > probe.lines))) {
            // An unsupported compiler or a failure inside the probe must
            // never surface as an error in the project.
            result = undefined;
          } else {
            const records = declarations(result.stdout, probe.marker, cwd, Uri);
            client.notify("microlite/expansions", { rootUri, ticket, records });
          }
        } catch (error) {
          if (signal.aborted) return;
          log.appendLine("Macro reflection skipped: " + error.message);
          result = undefined;
        }
      }
      if (signal.aborted || !enabled(root)) return;
      result ??= await run(command, args);
      if (signal.aborted || !result) return;
      if (result.code !== 0) report = await failure(vscode, cwd, entry, result);
    } catch (error) {
      if (signal.aborted) return;
      log.appendLine(cwd + " — " + error.message);
      report = issue(vscode, anchor, error.message);
    } finally {
      // A cancelled check may finish after its replacement has started.
      if (!signal.aborted) hideBuild(state);
    }
    if (signal.aborted || !enabled(root)) return;
    state.diagnostics.clear();
    // Do not put disk coordinates on top of a newer, unsaved buffer.
    if (report && !workspace.textDocuments.some(doc => doc.isDirty && doc.uri.fsPath === report[0].fsPath)) {
      state.diagnostics.set(...report);
    }
  }

  function save(doc) {
    if (doc.uri.scheme !== "file") return;
    const file = doc.uri.fsPath;
    if (!file.endsWith(".cr") && !file.endsWith(".ecr")) return;
    // Empty windows can be trusted. Saving a loose file must never opt its
    // parent directory into project discovery or compile-time macro execution.
    const root = workspace.getWorkspaceFolder(doc.uri)?.uri;
    if (root?.scheme !== "file" || !enabled(doc.uri)) return;
    const key = root.toString();
    let state = projects.get(key);
    if (!state) {
      state = { root, diagnostics: languages.createDiagnosticCollection() };
      projects.set(key, state);
    }
    cancel(state);
    const controller = state.abort = new AbortController();
    state.timer = setTimeout(() => check(state, root, file, controller.signal), 300);
  }

  function remove(key, state) {
    client?.generators?.compilerMissing(key, false);
    client?.notify("microlite/beginExpansions", { rootUri: key });
    cancel(state);
    state.diagnostics.dispose();
    projects.delete(key);
  }

  context.subscriptions.push(log, workspace.onDidSaveTextDocument(save),
    workspace.onDidChangeTextDocument(({ document, contentChanges }) => {
      if (!contentChanges.length || document.uri.scheme !== "file") return;
      // The compiler can point into an imported file or a template shared by
      // several projects. Only that file's saved ranges are now stale.
      for (const { diagnostics } of projects.values()) {
        if (diagnostics.has(document.uri)) diagnostics.delete(document.uri);
      }
    }),
    vscode.commands.registerCommand("microlite.cancelBuild", (key, id) => {
      const state = projects.get(key);
      if (state?.status && state.buildId === id) cancel(state);
    }),
    workspace.onDidChangeConfiguration(change => {
      if (!change.affectsConfiguration("microlite.checkOnSave")) return;
      for (const [key, state] of projects) if (!enabled(state.root)) remove(key, state);
    }),
    workspace.onDidChangeWorkspaceFolders(({ removed }) => {
      for (const { uri } of removed) {
        const state = projects.get(uri.toString());
        if (state) remove(uri.toString(), state);
      }
    }),
    { dispose() { for (const [key, state] of projects) remove(key, state); } }
  );
  return { clear(key) {
    client?.generators?.compilerMissing(key, false);
    const state = projects.get(key);
    if (!state) return;
    cancel(state);
    state.diagnostics.clear();
  } };
}

module.exports = { register, configureBuild };
