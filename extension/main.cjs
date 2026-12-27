const vscode = require("vscode");
const { workspace, languages, Uri } = vscode;

const decoder = new TextDecoder();
const read = async uri => decoder.decode(await workspace.fs.readFile(uri));
const absolute = path => /^(\/|[A-Za-z]:[\\/]|\\\\)/.test(path);

// Crystal's SemanticVersion stores the three numeric components as Int32.
function validVersion(text) {
  if (typeof text !== "string") return false;
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-([\da-zA-Z-]+(?:\.[\da-zA-Z-]+)*))?(?:\+[\da-zA-Z-]+(?:\.[\da-zA-Z-]+)*)?$/.exec(text);
  return !!match &&
    match.slice(1, 4).every(n => !/^0\d/.test(n) && Number(n) <= 2147483647) &&
    !match[4]?.split(".").some(n => /^0\d+$/.test(n));
}

const nonempty = value => typeof value === "string" && value.trim() && !value.includes("\0");

function settingsForProject(config) {
  if (!config || typeof config !== "object" || Array.isArray(config)) throw new Error("Expected a JSON object.");
  if (["entrypoint", "flags", "crystalVersion"].some(key => key in config)) {
    throw new Error("Move entrypoint, flags and crystalVersion into the entrypoints array. Use path for each entrypoint.");
  }
  const settings = {};
  if (config.stdlibPath !== undefined) {
    if (!nonempty(config.stdlibPath)) throw new Error("Expected a standard library path.");
    settings.stdlibPath = config.stdlibPath;
  }
  if (config.entrypoints === undefined && config.activeEntrypoint === undefined) return settings;
  if (!Array.isArray(config.entrypoints) || !config.entrypoints.length) {
    throw new Error("Expected a non-empty entrypoints array.");
  }
  const names = new Set();
  settings.entrypoints = config.entrypoints.map((item, i) => {
    const { path, name = path, flags, crystalVersion, compilerConstants, macroEnv } = item || {};
    const label = "entrypoints[" + i + "]";
    if (!nonempty(path) || /^(?:[\\/]|[a-z]:)/i.test(path) || path.split(/[\\/]/).includes("..")) {
      throw new Error(label + ".path must be a relative file path inside the workspace.");
    }
    if (!nonempty(name) || names.has(name)) throw new Error(label + ".name must be non-empty and unique.");
    names.add(name);
    const entry = { name, path };
    if (flags !== undefined) {
      if (!Array.isArray(flags) || !flags.every(nonempty)) throw new Error(label + ".flags must be an array of flag names.");
      entry.flags = flags;
    }
    if (crystalVersion !== undefined) {
      if (!validVersion(crystalVersion)) throw new Error(label + ".crystalVersion must be a semantic version such as 1.16.0.");
      entry.crystalVersion = crystalVersion;
    }
    if (macroEnv !== undefined) {
      if (!macroEnv || typeof macroEnv !== "object" || Array.isArray(macroEnv)
          || Object.entries(macroEnv).some(([key, value]) => !key || /[=\0]/.test(key)
            || (value !== null && typeof value !== "string"))) {
        throw new Error(label + ".macroEnv must map environment variable names to strings or null.");
      }
      entry.macroEnv = macroEnv;
    }
    if (compilerConstants !== undefined) {
      const keys = /^(BUILD_COMMIT|BUILD_DATE|CACHE_DIR|DEFAULT_PATH|DESCRIPTION|PATH|LIBRARY_PATH|LIBRARY_RPATH|LLVM_VERSION|HOST_TRIPLE|TARGET_TRIPLE)$/;
      if (!compilerConstants || typeof compilerConstants !== "object" || Array.isArray(compilerConstants)
          || Object.entries(compilerConstants).some(([k, v]) => !keys.test(k) ||
            !(typeof v === "string" || k === "BUILD_COMMIT" && v === null) ||
            k.endsWith("_TRIPLE") && v.split("-").filter(Boolean).length < 3)) {
        throw new Error(label + ".compilerConstants must map compiler metadata names to strings.");
      }
      entry.compilerConstants = compilerConstants;
    }
    return entry;
  });
  const { activeEntrypoint = settings.entrypoints[0].name } = config;
  if (!names.has(activeEntrypoint)) throw new Error("activeEntrypoint must name an entry in entrypoints.");
  settings.activeEntrypoint = activeEntrypoint;
  return settings;
}

// A malformed target can still allow editing, but must never silently build a different program.
async function projectSettings(root, strict = false) {
  const file = Uri.joinPath(root, ".microlite.json");
  try {
    return settingsForProject(JSON.parse(await read(file)));
  } catch (error) {
    if (error.code === "FileNotFound") return;
    if (strict) throw error;
    vscode.window.showErrorMessage("Microlite could not load " + file.toString() + ". " + error.message);
    // Tell the worker the target is invalid so automatic discovery stays off.
    return { entrypoints: [] };
  }
}

async function project(folder) {
  const result = { uri: folder.uri.toString(), name: folder.name };
  const settings = await projectSettings(folder.uri);
  if (settings) result.microlite = settings;
  return result;
}

// Only run a compiler from an absolute PATH directory outside every project.
// Check symlinks as well as the spelling in PATH, including the executable.
async function crystalCommand(folders, path) {
  if (!process.env.PATH) return;
  const { realpath } = require("node:fs/promises");
  const canonical = file => realpath(file).catch(() => undefined);
  const projects = folders.map(f => Uri.parse(f.uri).fsPath);
  const roots = projects.concat(await Promise.all(projects.map(canonical))).filter(Boolean);
  const external = file => file && path.isAbsolute(file) && roots.every(root => {
    const relative = path.relative(root, file);
    return relative === ".." || relative.startsWith(".." + path.sep) || path.isAbsolute(relative);
  });
  const dirs = process.env.PATH.split(path.delimiter).filter(external);
  const resolved = await Promise.all(dirs.map(canonical));
  const safe = dirs.filter((_, i) => external(resolved[i]));
  const name = process.platform === "win32" ? "crystal.exe" : "crystal";
  for (const dir of safe) {
    const file = path.join(dir, name);
    if (!external(await canonical(file))) continue;
    const cwd = path.parse(file).root;
    const env = { ...process.env, PWD: cwd, PATH: safe.join(path.delimiter) };
    return { file, options: { cwd, shell: false, windowsHide: true, env } };
  }
}

async function compilerPath(folders, path) {
  const command = await crystalCommand(folders, path);
  if (!command) return "";
  const { execFile } = require("node:child_process");
  return new Promise(resolve => {
    execFile(command.file, ["env", "CRYSTAL_PATH"], {
      ...command.options, timeout: 1000, maxBuffer: 65536
    }, (error, stdout) => resolve(error ? "" : stdout.trim()));
  });
}

// Format only the text the user asked VS Code to format. The compiler
// never opens or writes the source file and cannot apply an outdated edit.
function formatter(folders) {
  return languages.registerDocumentFormattingEditProvider({ language: "crystal", scheme: "file" }, {
    async provideDocumentFormattingEdits(doc, _, token) {
      if (token.isCancellationRequested || doc.isClosed) return [];
      const version = doc.version;
      const command = await crystalCommand(folders, require("node:path"));
      if (!command || token.isCancellationRequested || doc.version !== version) return [];
      const source = doc.getText();
      const result = await new Promise(resolve => {
        const { execFile } = require("node:child_process");
        const child = execFile(command.file, ["tool", "format", "-", "--no-color"], {
          ...command.options, timeout: 10000, maxBuffer: 16 * 1024 * 1024
        }, (error, output) => {
          cancel.dispose();
          resolve(error ? undefined : output);
        });
        const cancel = token.onCancellationRequested(() => child.kill());
        child.stdin.on("error", () => resolve(undefined));
        child.stdin.end(source);
      });
      if (result === undefined || token.isCancellationRequested || doc.isClosed || doc.version !== version) return [];
      const text = doc.eol === vscode.EndOfLine.CRLF ? result.replace(/\r?\n/g, "\r\n") : result;
      if (text === source) return [];
      return [vscode.TextEdit.replace(new vscode.Range(doc.positionAt(0), doc.positionAt(source.length)), text)];
    }
  });
}

async function libraryCandidates(folders) {
  if (!workspace.isTrusted) return [];
  const configured = folders.find(f => f.microlite?.stdlibPath);
  if (configured) {
    const folder = Uri.parse(configured.uri);
    const path = configured.microlite.stdlibPath;
    if (!absolute(path)) return [Uri.joinPath(folder, path)];
    return [folder.scheme === "file" ? Uri.file(path) : folder.with({ path })];
  }
  if (typeof Worker !== "undefined" || vscode.env.remoteName ||
      folders.some(f => Uri.parse(f.uri).scheme !== "file")) return [];

  const path = require("node:path");
  const { CRYSTAL_PATH = "", HOMEBREW_PREFIX, MICROLITE_STDLIB_PATH } = process.env;
  if (MICROLITE_STDLIB_PATH) return path.isAbsolute(MICROLITE_STDLIB_PATH) ? [Uri.file(MICROLITE_STDLIB_PATH)] : [];
  const detected = process.env.PATH ? await compilerPath(folders, path).catch(() => "") : "";
  const roots = [...CRYSTAL_PATH.split(path.delimiter), ...detected.split(path.delimiter)];
  if (HOMEBREW_PREFIX) roots.push(HOMEBREW_PREFIX + "/share/crystal/src", HOMEBREW_PREFIX + "/opt/crystal/share/crystal/src");
  if (process.platform === "win32") roots.push("C:\\Program Files\\Crystal\\src");
  else roots.push(
    "/opt/homebrew/share/crystal/src", "/opt/homebrew/opt/crystal/share/crystal/src",
    "/usr/local/share/crystal/src", "/usr/local/opt/crystal/share/crystal/src",
    "/usr/share/crystal/src", "/usr/lib/crystal/lib", "/usr/lib/crystal/src", "/usr/lib/crystal",
    "/opt/crystal/share/crystal/src", "/opt/crystal/src"
  );
  return [...new Set(roots.filter(path.isAbsolute))].map(root => Uri.file(root));
}

// A local SDK can contain files that are absent from the bundled version.
// Traverse it lazily. Exact file types exclude symlinked files and directories.
async function* installedFiles(root, client) {
  const directories = [""];
  for (const dir of directories) {
    if (client.stopped) return;
    const uri = dir ? Uri.joinPath(root, dir) : root;
    let entries;
    try {
      entries = await workspace.fs.readDirectory(uri);
    } catch (error) {
      client.scanFailed = true;
      if (!client.stopped) console.warn("Microlite:", uri.toString(), error);
      continue;
    }
    for (const [name, type] of entries) {
      if (client.stopped) return;
      const path = dir ? dir + "/" + name : name;
      if (type === vscode.FileType.Directory) directories.push(path);
      else if (type === vscode.FileType.File && name.endsWith(".cr")) yield path;
    }
  }
}

// The two scans run concurrently. A local SDK is discovered lazily, so
// show a count until both totals are known instead of revising a percentage.
function indexingStatus() {
  let item = vscode.window.createStatusBarItem("microlite.indexing", vscode.StatusBarAlignment.Left);
  item.name = "Microlite indexing";
  const title = "$(loading~spin) Microlite · Indexing…";
  item.text = title;
  item.tooltip = "Discovering workspace and Crystal standard library files";
  item.show();

  const workspace = { done: 0 }, library = { done: 0 };
  const describe = ({ done, total }) => total === undefined ? String(done) : done + " / " + total;
  function report(scan, done, total) {
    if (!item) return;
    scan.done = done;
    scan.total = total;
    const count = workspace.done + library.done;
    const known = workspace.total !== undefined && library.total !== undefined;
    const files = known ? workspace.total + library.total : 0;
    const suffix = files ? Math.floor(count * 100 / files) + "%" :
      count ? count + (count === 1 ? " file" : " files") : "";
    const text = suffix ? title + " " + suffix : title;
    if (item.text === text) return;
    item.text = text;
    item.tooltip = "Workspace · " + describe(workspace) + "\nStandard library · " + describe(library);
  }

  return {
    workspace: (done, total) => report(workspace, done, total),
    library: (done, total) => report(library, done, total),
    dispose() {
      item?.dispose();
      item = undefined;
    }
  };
}

async function loadLibrary(context, client) {
  const bundled = Uri.joinPath(context.extensionUri, "stdlib");
  const manifest = await read(Uri.joinPath(bundled, "index.txt"));
  const [first, rest = ""] = manifest.split(/\r?\n\r?\n/);
  const priority = [...new Set(first.split(/\r?\n/).filter(Boolean))];
  let root = bundled;
  for (const candidate of await libraryCandidates(client.workspaceFolders)) {
    try {
      const stat = await workspace.fs.stat(Uri.joinPath(candidate, "string.cr"));
      if (stat.type & vscode.FileType.File) {
        root = candidate;
        break;
      }
    } catch { /* Installation not present. */ }
  }

  // Installed SDKs often share most sources with the bundle. Seed the
  // first scan from it and retain one local snapshot for later launches.
  const storage = context.globalStorageUri;
  const local = storage && Uri.joinPath(storage, root === bundled ? "bundled.bin" : "stdlib.bin");
  const snapshot = async uri => {
    try { return await workspace.fs.readFile(uri); }
    catch { return undefined; }
  };
  const cache = manifest && ((local && await snapshot(local)) ?? await snapshot(Uri.joinPath(bundled, "index.bin")));
  const caching = !!(local || cache);
  if (caching) await client.requestHost("loadSdkCache", cache || new Uint8Array());

  const rootUri = root.toString();
  let loaded = 0;
  async function load(name) {
    const uri = Uri.joinPath(root, name);
    try {
      const text = await read(uri);
      return { rootUri, uri: uri.toString(), text };
    } catch (error) {
      // An installed version need not contain every priority file from
      // the bundle. A file discovered by the scan should always load.
      if (root !== bundled && priority.includes(name) && error.code === "FileNotFound") return;
      client.scanFailed = true;
      if (!client.stopped) console.warn("Microlite:", uri.toString(), error);
    }
  }
  function send(batch) {
    for (const file of batch) {
      if (!file || client.stopped) continue;
      client.notifyHost("stdlib", file, true);
      loaded++;
    }
  }
  for (let i = 0; i < priority.length && !client.stopped; i += 8) {
    send(await Promise.all(priority.slice(i, i + 8).map(load)));
  }

  // Yield between batches so edits and syntax queries can pass through.
  async function index() {
    const bundledFiles = root === bundled ? rest.split(/\r?\n/).filter(Boolean) : undefined;
    const files = bundledFiles ?? installedFiles(root, client);
    const total = bundledFiles && new Set([...priority, ...bundledFiles]).size;
    client.indexing.library(0, total);
    async function* batches() {
      const seen = new Set(priority);
      let batch = [];
      for await (const name of files) {
        if (client.stopped) return;
        if (!name || seen.has(name)) continue;
        seen.add(name);
        batch.push(load(name));
        if (batch.length === 8) {
          yield Promise.all(batch);
          batch = [];
        }
      }
      if (batch.length) yield Promise.all(batch);
    }
    // Read one batch ahead while the worker indexes the current one.
    // Keep only one batch in its queue so interactive requests can pass.
    const queue = batches();
    let next = await queue.next();
    if (next.done && loaded && !client.stopped) await client.requestHost("barrier");
    while (!next.done && !client.stopped) {
      send(next.value);
      const [, following] = await Promise.all([client.requestHost("barrier"), queue.next()]);
      if (client.stopped) return;
      client.indexing.library(loaded, total);
      next = following;
    }
    if (caching && !client.stopped) {
      const bytes = await client.requestHost("finishSdkCache");
      if (bytes && local && !client.scanFailed) {
        try {
          await workspace.fs.createDirectory(storage);
          await workspace.fs.writeFile(local, bytes);
        } catch (error) {
          console.warn("Microlite: could not save the SDK index", error);
        }
      }
    }
    client.indexing.library(loaded, loaded);
  }
  return { rootUri, index };
}

// The worker can still be preparing the active program after the file scan.
// VS Code stacks these messages and restores the previous one on disposal.
const activity = {
  "textDocument/references": "Finding references",
  "textDocument/definition": "Finding definition",
  "textDocument/implementation": "Finding implementations",
  "textDocument/prepareRename": "Checking rename",
  "textDocument/rename": "Preparing rename",
  "textDocument/completion": "Finding completions",
  "textDocument/hover": "Analyzing",
  "textDocument/signatureHelp": "Analyzing",
  "textDocument/inlayHint": "Inferring types"
};

// Browsers and remote hosts can still evaluate pure macros and reads.
// A trusted local folder needs separate session consent to start generators.
function generatorHost(context, client) {
  const projects = new Map(), missing = new Set();
  const command = "microlite.allowMacroGenerators";
  const local = () => workspace.isTrusted && typeof Worker === "undefined" && !vscode.env.remoteName &&
    client.workspaceFolders.every(f => Uri.parse(f.uri).scheme === "file");
  let status;

  const dirty = key => workspace.textDocuments.some(d =>
    !d.isClosed && d.isDirty && workspace.getWorkspaceFolder(d.uri)?.uri.toString() === key);

  function project(folder) {
    const key = folder.uri.toString();
    if (!projects.has(key)) projects.set(key, { folder, key, dirty: dirty(key), generation: 0 });
    return projects.get(key);
  }

  function show() {
    const partial = [...projects.values()].filter(p => p.reason);
    if (!partial.length && !missing.size) {
      status?.dispose();
      status = undefined;
      return;
    }
    status ??= vscode.window.createStatusBarItem("microlite.partial", vscode.StatusBarAlignment.Left);
    status.name = "Microlite analysis";
    status.text = "$(info) Microlite · Partial";
    const reasons = partial.map(p => p.folder.name + " — " + p.reason);
    if (missing.size) reasons.push("Build diagnostics are unavailable because Crystal was not found on PATH.");
    status.tooltip = reasons.join("\n");
    const blocked = partial.find(p => p.blocked);
    status.command = blocked && { command, title: "Allow Macro Generators", arguments: [blocked.key] };
    status.show();
  }

  function reset(p, rebuild, revoke = false) {
    if (!p) return;
    p.generation++;
    p.runner?.reset(rebuild);
    p.reason = undefined;
    if (revoke) projects.delete(p.key);
    show();
    client.notifyHost("invalidateRuns", { rootUri: p.key });
  }

  async function allow(key) {
    if (!local()) {
      return vscode.window.showInformationMessage("Macro generators require a trusted local desktop workspace.");
    }
    const folders = workspace.workspaceFolders || [];
    const folder = key ? folders.find(f => f.uri.toString() === key) :
      folders.length === 1 ? folders[0] : await vscode.window.showWorkspaceFolderPick();
    if (!folder) return;
    const p = project(folder);
    const config = client.workspaceFolders.find(f => f.uri === p.key);
    if (!config || p.runner || client.stale.has(p.key)) return;
    const action = "Allow for This Session";
    const answer = await vscode.window.showWarningMessage(
      "Allow Microlite to run Crystal macro generators in " + folder.name + "?",
      { modal: true, detail: folder.uri.fsPath + "\n\nGenerators run arbitrary project code with your permissions during analysis. Only allow this if you trust the code." },
      action);
    if (answer !== action || !local() || projects.get(p.key) !== p || client.stale.has(p.key) || p.runner) return;
    p.runner = require("./generators.cjs").generators(folder.uri.fsPath,
      () => crystalCommand(client.workspaceFolders, require("node:path")), config.microlite?.stdlibPath);
    reset(p, true);
  }

  async function accept(request) {
    const { rootUri, ticket } = request;
    const folder = workspace.workspaceFolders?.find(f => f.uri.toString().replace(/\/?$/, "/") === rootUri);
    const reply = (state, text) => client.notifyHost("macroInput", { ticket, state, text });
    if (!folder) return reply("unavailable");
    const p = project(folder);
    const generation = p.generation;
    function partial(reason, blocked = false, state = "unavailable") {
      p.reason = reason;
      p.blocked = blocked;
      show();
      reply(state);
    }
    if (!local()) return partial("Macro generators require a trusted local desktop workspace.");
    if (request.crystalVersion) return partial("Macro generators are disabled for pinned Crystal versions.");
    if (client.stale.has(p.key)) return partial("Reload the window to apply updated project settings.");
    if (!p.runner) return partial("Click to allow Crystal macro generators for this session.", true);
    const uri = Uri.parse(request.uri);
    if (uri.scheme !== "file" || workspace.getWorkspaceFolder(uri)?.uri.toString() !== p.key) {
      return partial("A macro generator is outside this workspace folder.");
    }
    if (dirty(p.key)) {
      return partial("Macro generators are waiting for unsaved changes.");
    }
    try {
      const text = await p.runner.run(uri.fsPath, request);
      if (generation !== p.generation) return;
      if (text === undefined) return partial("No Crystal compiler was found on PATH.");
      reply("file", text);
    } catch {
      if (generation === p.generation) partial("A Crystal macro generator failed.", false, "error");
    }
  }

  function changed(uri, saved) {
    if (!projects.size) return;
    const key = workspace.getWorkspaceFolder(uri)?.uri.toString();
    const p = projects.get(key);
    if (!p) return;
    // Ignore clean tabs opening and repeated keystrokes while dirty.
    const pending = dirty(key);
    if (!saved && p.dirty === pending) return;
    p.dirty = pending;
    reset(p, saved && uri.path.endsWith(".cr"));
  }

  context.subscriptions.push(vscode.commands.registerCommand(command, allow), { dispose() {
    for (const p of projects.values()) {
      p.generation++;
      p.runner?.reset(true);
    }
    projects.clear();
    missing.clear();
    show();
  } });
  if (workspace.onDidChangeWorkspaceFolders) context.subscriptions.push(
    workspace.onDidChangeWorkspaceFolders(({ removed }) => {
      for (const { uri } of removed) reset(projects.get(uri.toString()), true, true);
    })
  );
  return {
    accept, changed,
    clear(key) { reset(projects.get(key), true); },
    compilerMissing(key, absent) {
      if (absent) missing.add(key);
      else missing.delete(key);
      show();
    }
  };
}

// Macro inputs share one watch per file. A negative lookup is a dependency
// too. The worker owns the ticket until the last consumer releases it.
function macroInputs(context, client) {
  const files = new Map();
  const limit = 4 * 1024 * 1024;
  const utf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  const unavailable = { state: "unavailable" };
  // There is still positive existence evidence when we cannot use the contents.
  const present = { state: "file" };

  // Check every component on each read. A parent can become a symlink
  // between two events, including while a previously missing file appears.
  async function snapshot({ root, relative, uri, key }) {
    if (!workspace.isTrusted || !folder(root)) return unavailable;
    let stat, current = root;
    try {
      for (const part of relative.split("/")) {
        current = Uri.joinPath(current, part);
        stat = await workspace.fs.stat(current);
        if (stat.type & vscode.FileType.SymbolicLink) return unavailable;
      }
    } catch (error) {
      if (error.code !== "FileNotFound") throw error;
      stat = undefined;
    }
    const open = workspace.textDocuments.find(d => !d.isClosed && d.uri.toString() === key);
    if (open) {
      const text = open.getText();
      if (text.length > limit || new TextEncoder().encode(text).length > limit) return present;
      return { state: "file", text };
    }
    if (!stat) return { state: "missing" };
    if (stat.type === vscode.FileType.Directory) return { state: "directory" };
    if (stat.type !== vscode.FileType.File) return unavailable;
    if (stat.size > limit) return present;
    const bytes = await workspace.fs.readFile(uri);
    if (bytes.byteLength > limit) return present;
    try { return { state: "file", text: utf8.decode(bytes) }; }
    catch { return present; }
  }

  function folder(uri) {
    const key = uri.toString().replace(/\/?$/, "/");
    return workspace.workspaceFolders?.find(f => f.uri.toString().replace(/\/?$/, "/") === key)?.uri;
  }

  function send(ticket, result) {
    client.notifyHost("macroInput", { ticket, ...result });
  }

  async function update(file) {
    const revision = ++file.revision;
    if (revision > 1) send(file.ticket, { state: "pending" });
    const result = await snapshot(file).catch(error =>
      error.code === "FileNotFound" ? { state: "missing" } : unavailable);
    if (files.get(file.key) !== file || revision !== file.revision) return;
    send(file.ticket, workspace.isTrusted && folder(file.root) ? result : unavailable);
  }

  function changed(uri, saved = false) {
    if (!uri) return;
    client.generators?.changed(uri, saved);
    if (!files.size) return;
    const file = files.get(uri.toString());
    if (file) return update(file);
  }

  function accept(request) {
    if (request.kind === "run") return client.generators.accept(request);
    const { kind, rootUri, uri: raw, ticket } = request;
    const uri = Uri.parse(raw), key = uri.toString();
    const previous = files.get(key);
    if (kind === "drop" && previous?.ticket !== ticket) return;
    if (previous) {
      previous.watcher?.dispose();
      files.delete(key);
    }
    if (kind === "drop") return;
    const root = folder(Uri.parse(rootUri));
    if (kind !== "read" || !root || !workspace.isTrusted || files.size >= 512 ||
        root.scheme !== uri.scheme || root.authority !== uri.authority || uri.query || uri.fragment) {
      return send(ticket, unavailable);
    }
    const prefix = root.path.replace(/\/?$/, "/");
    const relative = uri.path.slice(prefix.length);
    if (!uri.path.startsWith(prefix) || /[\0\\:]/.test(relative) ||
        relative.split("/").some(p => !p || p === "." || p === "..")) return send(ticket, unavailable);

    const file = { key, root, relative, uri, ticket, revision: 0 };
    // Crystal, ECR and Jbuilder already have a workspace watcher in syncFiles.
    if (!/\.(cr|ecr|jbuilder)$/.test(relative)) {
      const literal = relative.replace(/[\[\]*?{}]/g, "[$&]");
      const pattern = new vscode.RelativePattern(root, literal);
      const watcher = file.watcher = workspace.createFileSystemWatcher(pattern);
      const disk = uri => changed(uri, true);
      watcher.onDidCreate(disk);
      watcher.onDidChange(disk);
      watcher.onDidDelete(disk);
    }
    files.set(key, file);
    return update(file);
  }

  context.subscriptions.push({ dispose() {
    for (const file of files.values()) file.watcher?.dispose();
    files.clear();
  } });
  return { accept, changed };
}

async function connect(context) {
  const resource = name => Uri.joinPath(context.extensionUri, name);
  const bytes = await workspace.fs.readFile(resource("microlite.wasm"));
  const pending = new Map();
  let worker, url, failure, indexing, inputs, id = 0, revision = 0;
  let graphWrites = Promise.resolve();

  function fail(error) {
    if (failure) return;
    failure = error;
    indexing?.dispose();
    changed.fire();
    for (const entry of pending.values()) entry.reject(error);
    pending.clear();
    worker.terminate();
  }

  function receive(message) {
    if (message.fatal) return fail(new Error(message.fatal));
    if (message.graphCache) {
      const storage = workspace.isTrusted && context.storageUri;
      // A slower initial write must never replace a later, fuller snapshot.
      if (storage) graphWrites = graphWrites
        .then(() => workspace.fs.createDirectory(storage))
        .then(() => workspace.fs.writeFile(Uri.joinPath(storage, "graph.bin"), message.graphCache))
        .catch(error => console.warn("Microlite: could not save macro graph", error));
      return;
    }
    if (message.macroRequests) {
      for (const item of message.macroRequests) inputs.accept(item);
      return;
    }
    const entry = pending.get(message.id);
    if (!entry) return;
    pending.delete(message.id);
    if (message.error) entry.reject(new Error(message.error.message));
    else entry.resolve(message.result);
  }

  const browser = typeof Worker !== "undefined";
  if (browser) {
    const engine = await workspace.fs.readFile(resource("engine.js"));
    url = URL.createObjectURL(new Blob([engine], { type: "text/javascript" }));
    worker = new Worker(resource("worker.js").toString(true));
    worker.onmessage = event => receive(event.data);
    worker.onerror = event => fail(new Error(event.message));
  } else {
    const { Worker } = require("node:worker_threads");
    url = require("node:url").pathToFileURL(context.asAbsolutePath("engine.js")).href;
    worker = new Worker(context.asAbsolutePath("worker.js"));
    worker.on("message", receive);
    worker.on("error", fail);
    worker.on("exit", code => fail(new Error("Microlite worker exited with code " + code)));
  }
  const hints = new vscode.EventEmitter(), changed = new vscode.EventEmitter();
  context.subscriptions.push(hints, { dispose() {
    fail(new Error("Microlite stopped"));
    changed.dispose();
  } });

  // A reply may refer to a different document than the one under the cursor.
  // Background indexing and disk updates hidden by open buffers don't
  // invalidate an in-flight response.
  function refresh(uri, notification) {
    revision++;
    // Cancel before sending the edit. A write flushes the worker's read
    // queue even in browsers that cannot share a cancellation flag.
    for (const entry of pending.values()) entry.supersede?.();
    if (notification) worker.postMessage(notification);
    hints.fire();
    changed.fire(uri);
  }

  function notify(method, params, background) {
    send({ jsonrpc: "2.0", method, params }, background);
  }

  function notifyHost(op, params, background) {
    send({ op, params }, background);
  }

  function send(message, background) {
    if (failure) return;
    const { params } = message;
    if (background) worker.postMessage(message);
    else refresh(params.textDocument?.uri ?? params.uri ?? params.rootUri, message);
  }

  function request(method, params, token) {
    return call({ jsonrpc: "2.0", id: ++id, method, params }, token);
  }

  function requestHost(op, params) {
    return call({ op, id: ++id, params });
  }

  function call(message, token) {
    if (failure) return Promise.reject(failure);
    const { method, params } = message;
    // A synchronous WASM call cannot receive another worker message. On
    // desktop and isolated web hosts it can still read this request's flag.
    const background = method === "textDocument/inlayHint" ||
      (method === "textDocument/diagnostic" && !params.syntaxOnly);
    if ((background || token?.onCancellationRequested) && typeof SharedArrayBuffer !== "undefined" &&
        globalThis.crossOriginIsolated !== false) {
      message.cancellation = new Int32Array(new SharedArrayBuffer(4));
    }
    const response = new Promise((resolve, reject) => {
      pending.set(message.id, { resolve, reject, supersede: background ? cancel : undefined });
      if (method === "initialize") worker.postMessage({ request: message, bytes, url, macroInputs: true });
      else worker.postMessage(message);
    });
    // Starting reflection removes the previous compiler snapshot, even if
    // the new build is later cancelled or cannot produce any records.
    if (message.op === "beginExpansions") refresh(params.rootUri);
    function cancel() {
      const entry = pending.get(message.id);
      if (!entry) return;
      if (message.cancellation) Atomics.store(message.cancellation, 0, 1);
      else worker.postMessage({ jsonrpc: "2.0", method: "$/cancelRequest", params: { id: message.id } });
      entry.resolve(undefined);
      pending.delete(message.id);
    }
    const cancellation = token?.onCancellationRequested?.(cancel);
    const label = activity[method];
    let status;
    const timer = label && setTimeout(() => {
      status = vscode.window.setStatusBarMessage("$(loading~spin) Microlite · " + label + "…");
    }, 150);
    return response.finally(() => {
      clearTimeout(timer);
      status?.dispose();
      pending.delete(message.id);
      cancellation?.dispose();
    });
  }

  const workspaceFolders = await Promise.all((workspace.workspaceFolders || []).map(project));
  try {
    const microliteHost = browser ? undefined : { arch: process.arch, platform: process.platform };
    const capabilities = { textDocument: {
      completion: { completionItem: { labelDetailsSupport: true } },
      documentSymbol: { hierarchicalDocumentSymbolSupport: true }
    } };
    await request("initialize", { processId: null, capabilities, workspaceFolders, microliteHost });
    notify("initialized", {});
    notifyHost("indexing", { active: true }, true);
    indexing = indexingStatus();
  } finally {
    if (browser) URL.revokeObjectURL(url);
  }
  const client = {
    notify, request, notifyHost, requestHost, refresh, hints, changed, workspaceFolders, indexing, stale: new Set(),
    get revision() { return revision; },
    get stopped() { return !!failure; }
  };
  client.generators = generatorHost(context, client);
  client.inputs = inputs = macroInputs(context, client);
  return client;
}

const selector = ["crystal", "html.ecr", "ecr", { pattern: "**/*.ecr" }];

// Sync only workspace files and new buffers. Other schemes, such as the git:
// copy that VS Code opens for change markers, never match a file on disk.
function synced(uri) {
  const text = String(uri);
  const scheme = text.slice(0, text.indexOf(":"));
  return scheme === "file" || scheme === "untitled" ||
    (workspace.workspaceFolders || []).some(folder => String(folder.uri).startsWith(scheme + ":"));
}

function languageId(doc) {
  if (!synced(doc.uri)) return;
  if (doc.languageId === "html.ecr" || doc.languageId === "ecr" || doc.uri?.path?.endsWith(".ecr")) {
    return "html.ecr";
  }
  if (doc.languageId === "crystal") return "crystal";
}

function syncFiles(context, client, library) {
  const excluded = new Set([".git", ".cache", "node_modules"]);
  const roots = client.workspaceFolders.map(f => f.uri.replace(/\/?$/, "/")).sort((a, b) => b.length - a.length);
  function skipped(key) {
    const root = roots.find(folder => key.startsWith(folder));
    return root && key.slice(root.length).split("/").some(part => excluded.has(part));
  }
  const pattern = "**/{*.cr,*.ecr,*.jbuilder,shard.yml}";
  const watcher = workspace.createFileSystemWatcher(pattern);
  const reading = new Map();
  client.reading = reading;
  let stopped = false;
  const overlaid = key => workspace.textDocuments.some(doc =>
    !doc.isClosed && languageId(doc) && doc.uri.toString() === key);

  client.rereading = key => reading.has(key) && !overlaid(key);

  function refresh(uri, deleted = false, indexing = false) {
    const key = uri.toString();
    if (!indexing) client.inputs.changed(uri, true);
    if (skipped(key)) return;
    // A watcher can supersede an initial read. Make the scan wait for
    // the replacement, even if the original read finishes first or stalls.
    const previous = reading.get(key);
    const current = new Promise((resolve, reject) => {
      reading.set(key, resolve);
      publish(uri, key, resolve, deleted, indexing).then(resolve, reject);
    });
    previous?.(current);
    return current;
  }

  async function publish(uri, key, ticket, deleted, indexing) {
    if (!indexing && !overlaid(key)) client.changed.fire(key);
    let text = null;
    if (!deleted) {
      try {
        // Only a workspace root manifest can supply a library entrypoint.
        if (/\/shard\.yml$/i.test(key)) {
          if ((await workspace.fs.stat(uri)).type === vscode.FileType.File) {
            const root = key.slice(0, key.lastIndexOf("/"));
            text = client.workspaceFolders.some(f => f.uri.replace(/\/$/, "") === root) ? await read(uri) : "";
          }
        } else text = await read(uri);
      } catch (error) {
        if (reading.get(key) === ticket && error.code !== "FileNotFound") {
          client.scanFailed = true;
          console.warn("Microlite:", key, error);
        }
      }
    }
    if (stopped || reading.get(key) !== ticket) return;
    reading.delete(key);
    // An open buffer wins until didClose. Its watcher event can arrive
    // in the middle of a request for another file, long after the save.
    client.notifyHost("file", { uri: key, text }, indexing || overlaid(key));
  }

  context.subscriptions.push(watcher,
    { dispose: () => { stopped = true; } },
    workspace.onDidSaveTextDocument(doc => {
      client.inputs.changed(doc.uri, true);
      if (!languageId(doc) || skipped(doc.uri.toString())) return;
      if (doc.isDirty) return refresh(doc.uri);
      const uri = doc.uri.toString();
      // A close can arrive before the disk watcher's change event.
      reading.get(uri)?.();
      reading.delete(uri);
      client.notifyHost("file", { uri, text: doc.getText(), languageId: languageId(doc) }, true);
    }),
    watcher.onDidCreate(uri => refresh(uri)),
    watcher.onDidChange(uri => refresh(uri)),
    watcher.onDidDelete(uri => refresh(uri, true))
  );

  async function index() {
    // VS Code scopes storageUri to this workspace, including multi-root
    // workspaces. Untrusted folders and untitled windows stay in memory.
    const storage = workspace.isTrusted && context.storageUri;
    const cache = storage && Uri.joinPath(storage, "index.bin");
    if (cache) {
      const [bytes, graph] = await Promise.all([cache, Uri.joinPath(storage, "graph.bin")]
        .map(uri => workspace.fs.readFile(uri).catch(() => new Uint8Array())));
      if (stopped || client.stopped) return;
      await client.requestHost("loadProjectCache", bytes);
      await client.requestHost("loadGraphCache", graph);
    }
    const limit = 10000;
    const exclude = `**/{${[...excluded].join(",")}}/**`;
    // Keep the existing source budget independent of the dependency count.
    const [found, manifests] = await Promise.all([
      workspace.findFiles("**/*.{cr,ecr,jbuilder}", exclude, limit + 1),
      workspace.findFiles("**/shard.yml", exclude)
    ]);
    const sources = library ? found.filter(f => !f.toString().startsWith(library.rootUri + "/")) : found;
    const files = manifests.concat(sources.slice(0, limit));
    if (found.length > limit) {
      client.scanFailed = true;
      console.warn("Microlite: indexing the first " + limit + " files. Rename is disabled.");
    }
    const total = files.length;
    client.indexing.workspace(0, total);
    for (let i = 0; i < total && !stopped && !client.stopped; i += 8) {
      const end = Math.min(i + 8, total);
      await Promise.all(files.slice(i, end).map(uri => refresh(uri, false, true)));
      await client.requestHost("barrier");
      client.indexing.workspace(end, total);
    }
    if (cache && !stopped && !client.stopped) {
      const bytes = await client.requestHost("finishProjectCache");
      if (bytes && !client.scanFailed) {
        try {
          await workspace.fs.createDirectory(storage);
          await workspace.fs.writeFile(cache, bytes);
        } catch (error) {
          console.warn("Microlite: could not save the workspace index", error);
        }
      }
    }
  }
  return index();
}

const point = p => ({ line: p.line, character: p.character });
const position = p => new vscode.Position(p.line, p.character);
const range = r => new vscode.Range(position(r.start), position(r.end));
const location = item => new vscode.Location(Uri.parse(item.uri), range(item.range));

function documentation(doc) {
  if (typeof doc === "string") return doc;
  return doc?.kind === "markdown" ? new vscode.MarkdownString(doc.value) : doc?.value;
}

function selectionRange(item) {
  return new vscode.SelectionRange(range(item.range), item.parent && selectionRange(item.parent));
}

function symbol(item) {
  const result = new vscode.DocumentSymbol(
    item.name, item.detail || "", item.kind - 1, range(item.range), range(item.selectionRange)
  );
  result.children = (item.children || []).map(symbol);
  return result;
}

// Keep parser errors live during indexing. Semantic answers also depend on
// the selected program, other buffers, disk reads and compiler snapshots.
function liveDiagnostics(context, client) {
  const collection = languages.createDiagnosticCollection("microlite");
  const pending = new Map(), open = new Map();
  let background = Promise.resolve();
  const roots = client.workspaceFolders.map(f => f.uri).sort((a, b) => b.length - a.length);
  const root = uri => roots.find(r => uri === r || uri.startsWith(r + "/"));
  function syntaxOnly(uri) {
    if (!client.indexed || client.scanFailed || client.stale.has(root(uri))) return true;
    for (const key of client.reading.keys()) {
      if (!open.has(key) && root(key) === root(uri)) return true;
    }
    return false;
  }
  function clear(doc) {
    const key = doc.uri.toString();
    clearTimeout(pending.get(key));
    pending.delete(key);
    open.delete(key);
    collection.delete(doc.uri);
  }
  function schedule(doc, dependent = false) {
    clear(doc);
    const uri = doc.uri.toString();
    open.set(uri, doc);
    const check = async () => {
      if (pending.get(uri) !== timer || doc.isClosed) return;
      const revision = client.revision, version = doc.version, local = syntaxOnly(uri);
      try {
        const report = await client.request("textDocument/diagnostic", {
          textDocument: { uri }, syntaxOnly: local
        });
        if (pending.get(uri) !== timer || doc.isClosed || doc.version !== version) return;
        if (local !== syntaxOnly(uri) || (!local && revision !== client.revision)) return schedule(doc);
        if (report) collection.set(doc.uri, report.items.map(diagnostic));
      } catch (error) {
        if (!client.stopped) console.warn("Microlite:", error);
      } finally {
        if (pending.get(uri) === timer) pending.delete(uri);
      }
    };
    const timer = setTimeout(() => {
      // Keep at most one background check queued in the worker. Edits
      // can supersede unstarted checks and interactive requests go first.
      if (dependent) background = background.then(check);
      else void check();
    }, dependent ? 250 : 150);
    pending.set(uri, timer);
  }
  function refresh(changed) {
    if (!client.indexed || client.stopped) return;
    // A buffer edit already schedules its own check. Debounce its siblings
    // separately so the worker can check the active document first.
    const folder = changed && root(changed);
    for (const [uri, doc] of [...open]) {
      if (uri === changed || (folder && root(uri) !== folder)) continue;
      if (!changed && pending.has(uri)) continue;
      schedule(doc, true);
    }
  }
  context.subscriptions.push(collection, client.changed.event(refresh), { dispose() {
    for (const timer of pending.values()) clearTimeout(timer);
    pending.clear();
    open.clear();
  } });
  return { schedule, clear };
}

function diagnostic(item) {
  const result = new vscode.Diagnostic(range(item.range), item.message, (item.severity ?? 1) - 1);
  result.source = item.source;
  result.code = item.code;
  return result;
}

function workspaceEdit(edit) {
  const result = new vscode.WorkspaceEdit();
  for (const { textDocument: { uri, version }, edits } of edit.documentChanges) {
    const current = workspace.textDocuments.find(doc => !doc.isClosed && doc.uri.toString() === uri);
    if (version != null && version !== current?.version) return;
    if (version == null && current?.isDirty) return;
    for (const change of edits) result.replace(Uri.parse(uri), range(change.range), change.newText);
  }
  return result;
}

// Keep the initialized settings immutable. An entrypoint selection lasts only
// for this window, and each workspace folder has its own active program.
function configureProjects(context, client) {
  const { stale, workspaceFolders: folders } = client;
  const selected = new Map();
  let checks;

  function changed(uri) {
    const folder = folders.find(f => Uri.joinPath(Uri.parse(f.uri), ".microlite.json").toString() === uri.toString());
    if (!folder || stale.has(folder.uri)) return;
    stale.add(folder.uri);
    client.generators.clear(folder.uri);
    if (checks) {
      checks.clear(folder.uri);
      client.notifyHost("beginExpansions", { rootUri: folder.uri });
    } else client.refresh(folder.uri);
    vscode.window.showWarningMessage(
      "Microlite: .microlite.json changed in " + folder.name + ". Reload the window to update analysis and resume build checks.",
      "Reload Window"
    ).then(action => {
      if (action === "Reload Window") vscode.commands.executeCommand("workbench.action.reloadWindow");
    });
  }

  async function settingsFor(root) {
    const key = root.toString();
    if (stale.has(key)) return;
    const settings = await projectSettings(root, true);
    // A save can reach us before its config watcher event.
    const folder = folders.find(f => f.uri === key);
    if (folder && JSON.stringify(settings) !== JSON.stringify(folder.microlite)) {
      changed(Uri.joinPath(root, ".microlite.json"));
      return;
    }
    if (stale.has(key)) return;
    if (selected.has(key)) settings.activeEntrypoint = selected.get(key);
    return settings || {};
  }

  async function select() {
    const choices = [];
    for (const folder of folders) {
      if (stale.has(folder.uri)) continue;
      for (const entry of folder.microlite?.entrypoints || []) {
        const current = selected.get(folder.uri) ?? folder.microlite.activeEntrypoint;
        const description = [
          folders.length > 1 && folder.name, entry.name !== entry.path && entry.path,
          entry.crystalVersion && "Crystal " + entry.crystalVersion, current === entry.name && "active"
        ].filter(Boolean).join(" · ");
        choices.push({ label: entry.name, description, rootUri: folder.uri, current });
      }
    }
    if (!choices.length) return vscode.window.showInformationMessage(stale.size
      ? "Reload the window to use the updated .microlite.json."
      : "Add entrypoints to .microlite.json to select a Crystal program.");
    const choice = await vscode.window.showQuickPick(choices, {
      title: "Microlite: Select Entrypoint", matchOnDescription: true
    });
    if (!choice || choice.label === choice.current || stale.has(choice.rootUri)) return;
    const { rootUri, label: name } = choice;
    if (await client.request("microlite/selectEntrypoint", { rootUri, name }) !== true) {
      throw new Error("Microlite could not select " + name + ".");
    }
    selected.set(rootUri, name);
    client.generators.clear(rootUri);
    checks?.clear(rootUri);
    client.refresh(rootUri);
  }

  const watcher = workspace.createFileSystemWatcher("**/.microlite.json");
  context.subscriptions.push(watcher,
    watcher.onDidCreate(changed), watcher.onDidChange(changed), watcher.onDidDelete(changed),
    vscode.commands.registerCommand("microlite.selectEntrypoint", select)
  );
  if (workspace.isTrusted && typeof Worker === "undefined" && !vscode.env.remoteName &&
      client.workspaceFolders.every(folder => Uri.parse(folder.uri).scheme === "file")) {
    context.subscriptions.push(formatter(client.workspaceFolders));
    checks = require("./checks.cjs").register(context, vscode, settingsFor,
      () => crystalCommand(client.workspaceFolders, require("node:path")), undefined, client);
  }
}

// A scoped Enter binding distinguishes typing from paste, undo and programmatic
// changes. Let VS Code handle the newline immediately, even if the worker is busy.
async function enter(client) {
  const editor = vscode.window.activeTextEditor;
  const doc = editor?.document;
  const enabled = () => workspace.getConfiguration("microlite", doc.uri).get("autoEnd", false);
  const single = () => editor.selections.length === 1 && editor.selection.isEmpty;
  const before = editor && languageId(doc) === "crystal" && single() && enabled()
    ? editor.selection.active : undefined;
  await vscode.commands.executeCommand("type", { text: "\n" });
  if (!before || editor !== vscode.window.activeTextEditor || !single()) return;
  const caret = editor.selection.active;
  const version = doc.version;
  if (caret.line !== before.line + 1 || !doc.lineAt(caret.line).isEmptyOrWhitespace) return;
  const { tabSize, insertSpaces } = editor.options;
  const edits = await client.request("textDocument/onTypeFormatting", {
    ch: "\n",
    textDocument: { uri: doc.uri.toString() }, position: point(caret), options: { tabSize, insertSpaces }
  });
  const edit = edits?.[0];
  if (!edit || editor !== vscode.window.activeTextEditor || doc.isClosed || version !== doc.version ||
      !single() || !caret.isEqual(editor.selection.active) || !enabled()) return;
  const applied = await editor.edit(builder => builder.replace(range(edit.range), edit.newText),
    { undoStopBefore: false, undoStopAfter: true });
  if (applied && editor === vscode.window.activeTextEditor && doc.version === version + 1) {
    const body = doc.lineAt(caret.line).range.end;
    editor.selection = new vscode.Selection(body, body);
  }
}

// Hold renames on the host until both initial scans settle. Other queries
// can continue, and an edit, cancellation or worker failure ends the wait.
async function waitForIndex(client, token, stale) {
  let changed, cancellation;
  await new Promise(resolve => {
    changed = client.changed.event(() => {
      if (client.indexed !== undefined || client.stopped || stale()) resolve();
    });
    cancellation = token.onCancellationRequested?.(resolve);
  });
  changed.dispose();
  cancellation?.dispose();
}

exports.activate = async context => {
  const client = await connect(context);
  const library = await loadLibrary(context, client).catch(error => {
    client.scanFailed = true;
    console.warn("Microlite:", error);
  });
  if (client.stopped) return;
  const live = liveDiagnostics(context, client);
  const hintReady = new WeakMap();
  const documentId = doc => ({ uri: doc.uri.toString() });
  const opened = doc => {
    client.inputs.changed(doc.uri);
    const id = languageId(doc);
    if (!id) return;
    client.notify("textDocument/didOpen", {
      textDocument: { ...documentId(doc), languageId: id, version: doc.version, text: doc.getText() }
    });
    live.schedule(doc);
  };
  const request = async (method, doc, token, params, retryNavigation = false) => {
    if (token.isCancellationRequested || !languageId(doc)) return;
    const renaming = method === "rename" || method === "prepareRename";
    const incomplete = () => !client.indexed || client.scanFailed || client.reading.size;
    const local = ["documentSymbol", "foldingRange", "selectionRange", "codeAction"].includes(method);
    const version = doc.version;
    const stale = () => token.isCancellationRequested || doc.isClosed || version !== doc.version;
    if (renaming) {
      if (client.indexed === undefined && !client.stopped && !stale()) {
        await waitForIndex(client, token, stale);
      }
      if (stale() || client.stopped) return;
      if (incomplete()) throw new Error("Rename requires a complete workspace index.");
    }
    const revision = client.revision;
    const result = await client.request("textDocument/" + method, {
      textDocument: documentId(doc), ...params
    }, token);
    if (stale()) return;
    if (renaming && incomplete()) return;
    if (local || revision === client.revision) return result;
    // A save can refresh compiler expansions while F12 is in flight.
    // Requery once at the unchanged cursor. Never reuse the old locations.
    if (retryNavigation && !client.stopped) return request(method, doc, token, params);
  };

  const goTo = method => async (doc, pos, token) => {
    const items = await request(method, doc, token, { position: point(pos) }, true);
    // A watch can be ahead of the last published revision.
    return items?.filter(item => !client.rereading(item.uri)).map(location);
  };

  const typeRequest = async (method, doc, token, params) => {
    const preference = () => {
      const config = workspace.getConfiguration("microlite", doc.uri);
      if (method === "inlayHint" && config.get("inlayHints.enabled", false) !== true) return;
      return config.get("compactUnknowns", true) !== false;
    };
    const compactUnknowns = preference();
    if (compactUnknowns === undefined) return [];
    const result = await request(method, doc, token, { ...params, compactUnknowns });
    // A folder's settings can change while the worker is answering.
    if (compactUnknowns === preference()) return result;
  };

  context.subscriptions.push(
    vscode.commands.registerCommand("microlite.enter", () => enter(client)),
    workspace.onDidChangeConfiguration(change => {
      if (change.affectsConfiguration("microlite.inlayHints.enabled") ||
          change.affectsConfiguration("microlite.compactUnknowns")) client.hints.fire();
    }),
    workspace.onDidOpenTextDocument(opened),
    workspace.onDidChangeTextDocument(({ document: doc, contentChanges }) => {
      if (contentChanges.length) client.inputs.changed(doc.uri);
      if (languageId(doc) && contentChanges.length) {
        hintReady.set(doc, performance.now() + 80);
        client.notify("textDocument/didChange", {
          textDocument: { ...documentId(doc), version: doc.version },
          contentChanges: [{ text: doc.getText() }]
        });
        live.schedule(doc);
      }
    }),
    workspace.onDidCloseTextDocument(doc => {
      client.inputs.changed(doc.uri);
      if (languageId(doc)) {
        live.clear(doc);
        client.notify("textDocument/didClose", { textDocument: documentId(doc) });
      }
    }),
    languages.registerCodeActionsProvider(selector, {
      async provideCodeActions(doc, selection, context, token) {
        if (context.only && !context.only.contains(vscode.CodeActionKind.QuickFix)) return [];
        const items = await request("codeAction", doc, token, {
          range: { start: point(selection.start), end: point(selection.end) },
          context: { only: ["quickfix"], diagnostics: [] }
        });
        return items?.flatMap(item => {
          const action = new vscode.CodeAction(item.title, vscode.CodeActionKind.QuickFix);
          action.edit = workspaceEdit(item.edit);
          action.diagnostics = item.diagnostics.map(diagnostic);
          action.isPreferred = item.isPreferred;
          return action.edit ? [action] : [];
        });
      }
    }, { providedCodeActionKinds: [vscode.CodeActionKind.QuickFix] }),
    languages.registerRenameProvider(selector, {
      async prepareRename(doc, pos, token) {
        const item = await request("prepareRename", doc, token, { position: point(pos) });
        if (item) return { range: range(item.range), placeholder: item.placeholder };
      },
      async provideRenameEdits(doc, pos, newName, token) {
        const edit = await request("rename", doc, token, { position: point(pos), newName });
        if (edit) return workspaceEdit(edit);
      }
    }),
    languages.registerDocumentHighlightProvider(selector, {
      async provideDocumentHighlights(doc, pos, token) {
        const items = await request("documentHighlight", doc, token, { position: point(pos) });
        return items?.map(item => new vscode.DocumentHighlight(range(item.range), item.kind - 1));
      }
    }),
    languages.registerReferenceProvider(selector, {
      async provideReferences(doc, pos, context, token) {
        const items = await request("references", doc, token, {
          position: point(pos), context: { includeDeclaration: context.includeDeclaration }
        });
        return items?.map(location);
      }
    }),
    languages.registerDefinitionProvider(selector, { provideDefinition: goTo("definition") }),
    languages.registerTypeDefinitionProvider(selector, { provideTypeDefinition: goTo("typeDefinition") }),
    languages.registerImplementationProvider(selector, { provideImplementation: goTo("implementation") }),
    languages.registerHoverProvider(selector, {
      async provideHover(doc, pos, token) {
        const hover = await typeRequest("hover", doc, token, { position: point(pos) });
        if (!hover) return;
        const content = hover.contents.kind === "markdown"
          ? documentation(hover.contents)
          : new vscode.MarkdownString().appendCodeblock(hover.contents.value, "crystal");
        return new vscode.Hover(content, hover.range && range(hover.range));
      }
    }),
    languages.registerCompletionItemProvider(selector, {
      async provideCompletionItems(doc, pos, token) {
        const list = await request("completion", doc, token, { position: point(pos) });
        if (!list) return;
        const items = (Array.isArray(list) ? list : list.items).map(item => {
          const label = item.labelDetails ? { label: item.label, ...item.labelDetails } : item.label;
          const result = new vscode.CompletionItem(label, item.kind - 1);
          result.detail = item.detail;
          result.documentation = documentation(item.documentation);
          if (item.textEdit) {
            result.range = range(item.textEdit.range);
            result.insertText = item.textEdit.newText;
          }
          return result;
        });
        return list.isIncomplete ? new vscode.CompletionList(items, true) : items;
      }
    }, ".", ":", '"', "/", "@"),
    languages.registerSignatureHelpProvider(selector, {
      async provideSignatureHelp(doc, pos, token) {
        const help = await request("signatureHelp", doc, token, { position: point(pos) });
        if (!help?.signatures.length) return;
        const result = new vscode.SignatureHelp();
        result.activeSignature = help.activeSignature ?? 0;
        result.activeParameter = help.activeParameter ?? 0;
        result.signatures = help.signatures.map(item => {
          const signature = new vscode.SignatureInformation(item.label, documentation(item.documentation));
          signature.activeParameter = item.activeParameter;
          signature.parameters = (item.parameters || []).map(p =>
            new vscode.ParameterInformation(p.label, documentation(p.documentation)));
          return signature;
        });
        return result;
      }
    }, { triggerCharacters: ["(", ",", ":"], retriggerCharacters: [")"] }),
    languages.registerInlayHintsProvider(selector, {
      onDidChangeInlayHints: client.hints.event,
      async provideInlayHints(doc, visible, token) {
        // VS Code keeps the old decorations while this promise is pending.
        // Returning a discarded reply would clear them just as the user types.
        let items;
        while (!token.isCancellationRequested && !doc.isClosed && !client.stopped) {
          // Wait for a pause in typing before expanding a transient program.
          // Edits, completion and navigation still go straight to the worker.
          const wait = (hintReady.get(doc) ?? 0) - performance.now();
          if (wait > 0) {
            await new Promise(resolve => setTimeout(resolve, wait));
            continue;
          }
          const revision = client.revision;
          const range = doc.validateRange(visible);
          items = await typeRequest("inlayHint", doc, token, {
            range: { start: point(range.start), end: point(range.end) }
          });
          if (items !== undefined || revision === client.revision) break;
        }
        return items?.map(item => {
          const hint = new vscode.InlayHint(position(item.position), item.label, item.kind);
          hint.paddingLeft = item.paddingLeft;
          hint.paddingRight = item.paddingRight;
          hint.tooltip = documentation(item.tooltip);
          return hint;
        });
      }
    }),
    languages.registerDocumentLinkProvider(selector, {
      async provideDocumentLinks(doc, token) {
        const items = await request("documentLink", doc, token);
        return items?.map(item => new vscode.DocumentLink(range(item.range), Uri.parse(item.target)));
      }
    }),
    languages.registerFoldingRangeProvider(selector, {
      async provideFoldingRanges(doc, context, token) {
        const items = await request("foldingRange", doc, token);
        return items?.map(item => new vscode.FoldingRange(item.startLine, item.endLine,
          item.kind === "comment" ? vscode.FoldingRangeKind.Comment :
          item.kind === "imports" ? vscode.FoldingRangeKind.Imports : undefined));
      }
    }),
    languages.registerSelectionRangeProvider(selector, {
      async provideSelectionRanges(doc, positions, token) {
        const items = await request("selectionRange", doc, token, { positions: positions.map(point) });
        return items?.map(selectionRange);
      }
    }),
    languages.registerWorkspaceSymbolProvider({
      async provideWorkspaceSymbols(query, token) {
        if (token.isCancellationRequested) return;
        const revision = client.revision;
        const items = await client.request("workspace/symbol", { query }, token);
        if (token.isCancellationRequested || revision !== client.revision) return;
        return items?.map(item => new vscode.SymbolInformation(
          item.name, item.kind - 1, item.containerName, location(item.location)
        ));
      }
    }),
    languages.registerDocumentSymbolProvider(selector, {
      async provideDocumentSymbols(doc, token) {
        return (await request("documentSymbol", doc, token))?.map(symbol);
      }
    })
  );
  workspace.textDocuments.forEach(opened);
  if (!library) client.indexing.library(0, 0);
  client.filesReady = syncFiles(context, client, library);
  Promise.allSettled([client.filesReady, library?.index()]).then(results => {
    client.indexed = results.every(result => result.status === "fulfilled");
    client.notifyHost("indexing", { active: false, complete: client.indexed && !client.scanFailed }, true);
    client.indexing.dispose();
    // Answers given during indexing used a partial index. Ask again.
    client.hints.fire();
    client.changed.fire();
    for (const result of results) {
      if (result.status === "rejected" && !client.stopped) console.error(result.reason);
    }
  });
  configureProjects(context, client);
};
