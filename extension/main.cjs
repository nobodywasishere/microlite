const vscode = require("vscode");
const { workspace, languages, Uri } = vscode;

async function connect(context) {
  const resource = name => Uri.joinPath(context.extensionUri, name);
  const bytes = await workspace.fs.readFile(resource("uvite.wasm"));
  const pending = new Map();
  let worker, url, failure, id = 0, revision = 0;

  function fail(error) {
    if (failure) return;
    failure = error;
    for (const entry of pending.values()) entry.reject(error);
    pending.clear();
    worker.terminate();
  }

  function receive(message) {
    if (message.fatal) return fail(new Error(message.fatal));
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
    worker.on("exit", code => fail(new Error("Uvite worker exited with code " + code)));
  }
  const hints = new vscode.EventEmitter();
  context.subscriptions.push(hints, { dispose: () => fail(new Error("Uvite stopped")) });

  // A reply may refer to a different document than the one under the cursor.
  // Don't invalidate requests merely because the initial scan is progressing.
  function notify(method, params, indexing = false) {
    if (failure) return;
    worker.postMessage({ jsonrpc: "2.0", method, params });
    if (!indexing) {
      revision++;
      hints.fire();
    }
  }

  function request(method, params, token) {
    if (failure) return Promise.reject(failure);
    const message = { jsonrpc: "2.0", id: ++id, method, params };
    const response = new Promise((resolve, reject) => {
      pending.set(message.id, { resolve, reject });
      if (method === "initialize") worker.postMessage({ request: message, bytes, url });
      else worker.postMessage(message);
    });
    const cancellation = token?.onCancellationRequested?.(() => {
      pending.get(message.id)?.resolve(undefined);
      pending.delete(message.id);
    });
    return response.finally(() => {
      pending.delete(message.id);
      cancellation?.dispose();
    });
  }

  try {
    const workspaceFolders = workspace.workspaceFolders?.map(f => ({
      uri: f.uri.toString(), name: f.name
    }));
    await request("initialize", { processId: null, capabilities: {}, workspaceFolders });
    notify("initialized", {});
  } finally {
    if (browser) URL.revokeObjectURL(url);
  }
  return { notify, request, hints, get revision() { return revision; } };
}

function syncFiles(context, client) {
  const pattern = "**/*.cr";
  const watcher = workspace.createFileSystemWatcher(pattern);
  const reading = new Map();
  const decoder = new TextDecoder();
  let stopped = false;

  async function refresh(uri, deleted = false, indexing = false) {
    const key = uri.toString();
    const ticket = {};
    reading.set(key, ticket);
    let text = null;
    if (!deleted) {
      try {
        text = decoder.decode(await workspace.fs.readFile(uri));
      } catch (error) {
        if (error.code !== "FileNotFound") console.warn("Uvite:", key, error);
      }
    }
    if (stopped || reading.get(key) !== ticket) return;
    reading.delete(key);
    client.notify("uvite/file", { uri: key, text }, indexing);
  }

  context.subscriptions.push(watcher,
    { dispose: () => { stopped = true; } },
    workspace.onDidSaveTextDocument(doc => {
      if (doc.languageId !== "crystal") return;
      if (doc.isDirty) return refresh(doc.uri);
      const uri = doc.uri.toString();
      // A close can arrive before the disk watcher's change event.
      reading.delete(uri);
      client.notify("uvite/file", { uri, text: doc.getText() });
    }),
    watcher.onDidCreate(uri => refresh(uri)),
    watcher.onDidChange(uri => refresh(uri)),
    watcher.onDidDelete(uri => refresh(uri, true))
  );

  async function index() {
    const limit = 10000;
    const files = await workspace.findFiles(pattern, "**/{.git,node_modules}/**", limit + 1);
    if (files.length > limit) console.warn("Uvite: indexing the first " + limit + " files");
    for (let i = 0; i < Math.min(limit, files.length) && !stopped; i += 8) {
      await Promise.all(files.slice(i, i + 8).map(uri => refresh(uri, false, true)));
      await client.request("uvite/barrier");
    }
    if (!stopped && files.length) client.hints.fire();
  }
  index().catch(error => { if (!stopped) console.error(error); });
}

const point = p => ({ line: p.line, character: p.character });
const position = p => new vscode.Position(p.line, p.character);
const range = r => new vscode.Range(position(r.start), position(r.end));

function documentation(doc) {
  if (typeof doc === "string") return doc;
  return doc?.kind === "markdown" ? new vscode.MarkdownString(doc.value) : doc?.value;
}

function symbol(item) {
  const result = new vscode.DocumentSymbol(
    item.name, item.detail || "", item.kind - 1, range(item.range), range(item.selectionRange)
  );
  result.children = (item.children || []).map(symbol);
  return result;
}

exports.activate = async context => {
  const client = await connect(context);
  const language = "crystal";
  const documentId = doc => ({ uri: doc.uri.toString() });
  const opened = doc => {
    if (doc.languageId === language) client.notify("textDocument/didOpen", {
      textDocument: { ...documentId(doc), languageId: language, version: doc.version, text: doc.getText() }
    });
  };
  const request = async (method, doc, token, params) => {
    if (token.isCancellationRequested) return;
    const revision = client.revision, version = doc.version;
    const result = await client.request("textDocument/" + method, {
      textDocument: documentId(doc), ...params
    }, token);
    if (token.isCancellationRequested || doc.isClosed || version !== doc.version) return;
    if (revision === client.revision) return result;
  };

  context.subscriptions.push(
    workspace.onDidOpenTextDocument(opened),
    workspace.onDidChangeTextDocument(({ document: doc, contentChanges }) => {
      if (doc.languageId === language && contentChanges.length) {
        client.notify("textDocument/didChange", {
          textDocument: { ...documentId(doc), version: doc.version },
          contentChanges: [{ text: doc.getText() }]
        });
      }
    }),
    workspace.onDidCloseTextDocument(doc => {
      if (doc.languageId === language) {
        client.notify("textDocument/didClose", { textDocument: documentId(doc) });
      }
    }),
    languages.registerDefinitionProvider(language, {
      async provideDefinition(doc, pos, token) {
        const items = await request("definition", doc, token, { position: point(pos) });
        return items?.map(item => new vscode.Location(Uri.parse(item.uri), range(item.range)));
      }
    }),
    languages.registerHoverProvider(language, {
      async provideHover(doc, pos, token) {
        const hover = await request("hover", doc, token, { position: point(pos) });
        if (!hover) return;
        const content = hover.contents.kind === "markdown"
          ? documentation(hover.contents)
          : new vscode.MarkdownString().appendCodeblock(hover.contents.value, "crystal");
        return new vscode.Hover(content, hover.range && range(hover.range));
      }
    }),
    languages.registerCompletionItemProvider(language, {
      async provideCompletionItems(doc, pos, token) {
        const items = await request("completion", doc, token, { position: point(pos) });
        return items?.map(item => {
          const result = new vscode.CompletionItem(item.label, item.kind - 1);
          result.detail = item.detail;
          result.documentation = documentation(item.documentation);
          if (item.textEdit) {
            result.range = range(item.textEdit.range);
            result.insertText = item.textEdit.newText;
          }
          return result;
        });
      }
    }, ".", ":"),
    languages.registerSignatureHelpProvider(language, {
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
    languages.registerInlayHintsProvider(language, {
      onDidChangeInlayHints: client.hints.event,
      async provideInlayHints(doc, visible, token) {
        const items = await request("inlayHint", doc, token, {
          range: { start: point(visible.start), end: point(visible.end) }
        });
        return items?.map(item => {
          const hint = new vscode.InlayHint(position(item.position), item.label, item.kind);
          hint.paddingLeft = item.paddingLeft;
          hint.paddingRight = item.paddingRight;
          hint.tooltip = documentation(item.tooltip);
          return hint;
        });
      }
    }),
    languages.registerDocumentSymbolProvider(language, {
      async provideDocumentSymbols(doc, token) {
        return (await request("documentSymbol", doc, token))?.map(symbol);
      }
    })
  );
  workspace.textDocuments.forEach(opened);
  syncFiles(context, client);
};
