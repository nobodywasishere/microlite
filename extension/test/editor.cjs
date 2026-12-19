const completionLabel = item => item.label.label ?? item.label;
const assert = require("node:assert/strict");
const vscode = require("vscode");

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri;
  const main = vscode.Uri.joinPath(root, "main.cr");
  const user = vscode.Uri.joinPath(root, "user.cr");
  const view = vscode.Uri.joinPath(root, "show.html.ecr");
  const fromDisk = () => Promise.all([main, user, view].map(uri => vscode.workspace.fs.readFile(uri)));
  const original = await fromDisk();
  // Open a template before any .cr file. It must activate the extension itself.
  const template = await vscode.workspace.openTextDocument(view);
  assert.equal(template.languageId, "html.ecr");
  await vscode.window.showTextDocument(template, { preview: false });
  const extension = vscode.extensions.getExtension("nobodywasishere.microlite");
  for (let i = 0; i < 100 && !extension.isActive; i++) {
    await new Promise(resolve => setTimeout(resolve, 50));
  }
  assert.ok(extension.isActive, "opening an ECR file did not activate Microlite");
  const doc = await vscode.workspace.openTextDocument(main);
  assert.equal(doc.languageId, "crystal");
  await vscode.window.showTextDocument(doc);
  assert.equal(vscode.workspace.getConfiguration("editor", doc).get("wordBasedSuggestions"), "off");

  assert.ok(!vscode.extensions.getExtension("crystal-lang-tools.crystal-lang"), "companion extension present");
  assert.equal(extension.packageJSON.contributes.snippets, undefined);
  const run = vscode.commands.executeCommand;
  const commands = await vscode.commands.getCommands(true);
  assert.ok(commands.includes("microlite.selectEntrypoint"));
  assert.ok(commands.includes("microlite.allowMacroGenerators"));
  assert.ok(commands.includes("microlite.cancelBuild"));
  const slang = await vscode.workspace.openTextDocument(vscode.Uri.joinPath(root, "view.slang"));
  assert.equal(slang.languageId, "slang");

  const at = (cmd, col, line = 2) => vscode.commands.executeCommand(
    "vscode.execute" + cmd + "Provider", main, new vscode.Position(line, col)
  );
  const labels = async () => (await at("CompletionItem", 7)).items.map(completionLabel);
  const edit = async (uri, range, text) => {
    const edits = new vscode.WorkspaceEdit();
    edits.replace(uri, range, text);
    assert.ok(await vscode.workspace.applyEdit(edits));
  };

  const waitFor = async (read, message) => {
    for (let i = 0; i < 200; i++) {
      const result = await read();
      if (result) return result;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    assert.fail(message + " " + JSON.stringify(vscode.languages.getDiagnostics()));
  };
  // Use VS Code's actual typing path, including token-aware pairing.
  const typing = async (language, content, offset = content.length) => {
    const document = await vscode.workspace.openTextDocument({ language, content });
    const editor = await vscode.window.showTextDocument(document);
    const caret = document.positionAt(offset);
    editor.selection = new vscode.Selection(caret, caret);
    await run("workbench.action.focusActiveEditorGroup");
    await waitFor(() => vscode.window.state.focused && vscode.window.activeTextEditor === editor,
      "Typing requires the VS Code test window to have focus");
    return editor;
  };
  const typeText = text => run("type", { text });
  const caller = await typing("crystal", "total");
  await typeText("(");
  await waitFor(() => caller.document.getText().includes("("), "Opening parenthesis was not typed");
  assert.equal(caller.document.getText(), "total()");
  await typeText("1");
  await typeText(")");
  await waitFor(() => caller.selection.active.character === 8, "Caret should skip the closing parenthesis");
  assert.equal(caller.document.getText(), "total(1)");

  for (const [language, expected] of [
    ["crystal", "# text"], ["html.ecr", "<%# text %>"], ["slang", "/ text"]
  ]) {
    const { document } = await typing(language, "text");
    await run("editor.action.commentLine");
    assert.equal(document.getText(), expected, language);
    await run("editor.action.commentLine");
    assert.equal(document.getText(), "text", language);
  }

  const names = "@@pool.empty? save! :symbol Foo::Bar";
  const words = await typing("crystal", names);
  for (const word of ["@@pool", "empty?", "save!", ":symbol", "Foo::Bar"]) {
    const column = names.indexOf(word) + 2;
    const position = new vscode.Position(0, column);
    const range = words.document.getWordRangeAtPosition(position);
    assert.equal(words.document.getText(range), word.split("::")[0]);
    // The mouse word selection command uses editor.wordSeparators.
    await run("_wordSelect", { position: { lineNumber: 1, column: column + 1 } });
    await waitFor(() => words.selection.contains(position), "No word selection");
    assert.equal(words.document.getText(words.selection), word);
  }
  const block = await typing("crystal", "item");
  await run("editor.action.selectAll");
  await typeText("|");
  assert.equal(block.document.getText(), "|item|");

  for (const [prefix, quote, expected] of [
    ["s = ", '"', 's = ""'], ["ch = ", "'", "ch = ''"],
    ["# ", '"', '# "'], ['s = "a ', "'", `s = "a '`]
  ]) {
    const { document } = await typing("crystal", prefix);
    await typeText(quote);
    assert.equal(document.getText(), expected);
  }

  const tag = await typing("html.ecr", "<p></p>", 3);
  await typeText("<");
  await typeText("%");
  assert.equal(tag.document.getText(), "<p><%%></p>");
  await typeText("=");
  assert.equal(tag.document.getText(), "<p><%=%></p>");

  const config = vscode.workspace.getConfiguration("microlite");
  assert.equal(config.get("autoEnd"), false);
  // With autoEnd off, indentation and outdent are native VS Code edits.
  for (const [opener, body, branch] of [
    ["if ready?", "index", "else"],
    ["case value", "when .red?", "when .green?"],
    ["case value", "in String", "in Int32"],
    ["begin", "work", "rescue"]
  ]) {
    const editor = await typing("crystal", opener);
    editor.options = { tabSize: 2, insertSpaces: true };
    const typeLine = async text => {
      await typeText("\n");
      // VS Code skips on-type outdent while tokenization is behind the caret.
      // Pace input like keystrokes instead of sending a whole block at once.
      for (const char of text) {
        await new Promise(resolve => setTimeout(resolve, 40));
        await typeText(char);
      }
    };
    await typeLine(body);
    if (opener.startsWith("case")) await typeLine("first");
    await typeLine(branch);
    await typeLine("other");
    await typeLine("end");
    const first = opener.startsWith("case") ? body + "\n  first" : "  " + body;
    assert.equal(editor.document.getText(), [opener, first, branch, "  other", "end"].join("\n"));
  }

  // With autoEnd on, the newline and closer are a single undoable edit.
  const draft = await vscode.workspace.openTextDocument({ language: "crystal", content: "class Item\n  def total\nend" });
  const draftEditor = await vscode.window.showTextDocument(draft);
  draftEditor.options = { tabSize: 2, insertSpaces: true };
  const header = draft.lineAt(1).range.end;
  draftEditor.selection = new vscode.Selection(header, header);
  await config.update("autoEnd", true, vscode.ConfigurationTarget.Workspace);
  // VS Code's type command ignores input in a background window.
  await waitFor(() => vscode.window.state.focused && vscode.window.activeTextEditor === draftEditor,
    "Enter requires the VS Code test window to have focus");
  await run("microlite.enter");
  assert.equal(draft.getText(), "class Item\n  def total\n    \n  end\nend");
  await waitFor(() => draftEditor.selection.active.isEqual(new vscode.Position(2, 4)), "Wrong body position");
  await run("undo");
  assert.equal(draft.getText(), "class Item\n  def total\nend");
  await config.update("autoEnd", undefined, vscode.ConfigurationTarget.Workspace);
  await run("microlite.enter");
  assert.equal(draft.getText().trimEnd().split("\n").length, 4);
  await vscode.window.showTextDocument(doc);
  const scratch = vscode.Uri.joinPath(root, "format.cr");
  const formatting = await vscode.workspace.openTextDocument(scratch);
  await edit(scratch, new vscode.Range(0, 0, 0, 0), "def number;42;end");
  const formatted = await run("vscode.executeFormatDocumentProvider", scratch, { tabSize: 2, insertSpaces: true });
  const applied = new vscode.WorkspaceEdit();
  applied.set(scratch, formatted);
  assert.ok(await vscode.workspace.applyEdit(applied));
  assert.equal(formatting.getText(), "def number\n  42\nend\n");
  assert.ok(formatting.isDirty);
  await vscode.window.showTextDocument(formatting, { preview: false });
  await edit(scratch, new vscode.Range(0, 0, 3, 0), "answer=42\n");
  assert.ok(await formatting.save());
  assert.equal(formatting.getText(), "answer = 42\n");
  assert.equal(new TextDecoder().decode(await vscode.workspace.fs.readFile(scratch)), formatting.getText());
  await vscode.window.showTextDocument(doc);

  // The workspace scan runs independently of activation.
  let selected;
  for (let i = 0; i < 50; i++) {
    [selected] = await at("Definition", 10, 11);
    if (selected && (await labels()).includes("name")) break;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert.ok((await labels()).includes("name"), "no name completion");
  assert.ok(selected, "configured entrypoint did not import model.cr");
  assert.equal(selected.uri.toString(), vscode.Uri.joinPath(root, "model.cr").toString());
  // Both programs start at boot.cr and define the same method in different
  // files. Only the selected program has the preview flag and language level.
  const edition = await waitFor(async () => {
    const definitions = await at("Definition", 10, 17);
    return definitions.length && definitions;
  }, "No definition for Edition#label");
  assert.deepEqual(edition.map(d => d.uri.toString()), [vscode.Uri.joinPath(root, "preview.cr").toString()]);
  const sdk = process.env.MICROLITE_TEST_SDK ? vscode.Uri.file(process.env.MICROLITE_TEST_SDK)
    : vscode.Uri.joinPath(extension.extensionUri, "stdlib");
  const library = vscode.Uri.joinPath(sdk, "string.cr");
  const overloads = await at("Definition", 7, 14);
  assert.equal(overloads.length, 1, "select the matching String#starts_with? overload");
  const source = new TextDecoder().decode(await vscode.workspace.fs.readFile(library)).split("\n");
  for (const target of overloads) {
    assert.equal(target.uri.toString(), library.toString());
    const { start, end } = target.range;
    assert.equal(source[start.line].slice(start.character, end.character), "starts_with?");
    assert.match(source[start.line], /str : String/);
  }
  assert.ok((await at("CompletionItem", 8, 14)).items.some(item => completionLabel(item) === "starts_with?"));
  const [required] = await vscode.commands.executeCommand(
    "vscode.executeDefinitionProvider", main, new vscode.Position(0, 13)
  );
  assert.equal(required.uri.toString(), user.toString());
  assert.equal(required.range.start.line, 0);
  const links = await run("vscode.executeLinkProvider", main);
  const link = links.find(item => doc.getText(item.range) === "./user");
  assert.equal(link?.target?.toString(), user.toString());
  const found = await run("vscode.executeWorkspaceSymbolProvider", "greet");
  assert.ok(found.some(item => item.name === "greet" && item.location.uri.toString() === main.toString()));
  const [type] = await at("TypeDefinition", 4);
  assert.equal(type.uri.toString(), user.toString());
  assert.equal(type.range.start.line, 0);
  const here = new vscode.Position(2, 4);
  const highlights = await run("vscode.executeDocumentHighlights", main, here);
  assert.deepEqual(highlights.map(h => [h.range.start.line, h.kind]), [
    [1, vscode.DocumentHighlightKind.Write], [2, vscode.DocumentHighlightKind.Read]
  ]);
  const folds = await run("vscode.executeFoldingRangeProvider", main);
  assert.ok(folds.some(f => f.start === 1 && f.end === 3));
  const [selection] = await run("vscode.executeSelectionRangeProvider", main, [here]);
  assert.equal(doc.getText(selection.range), "user");
  assert.equal(doc.getText(selection.parent.range), "user.name");
  const [parameter] = await at("Definition", 4);
  assert.equal(parameter.uri.toString(), main.toString());
  assert.equal(doc.getText(parameter.range), "user");
  assert.equal(parameter.range.start.line, 1);

  const targets = await at("Definition", 9);
  assert.equal(targets[0].uri.toString(), user.toString());
  assert.equal(targets[0].range.start.line, 1);
  const hover = await at("Hover", 9);
  assert.match(hover[0].contents[0].value, /def name : String/);
  const symbols = await vscode.commands.executeCommand("vscode.executeDocumentSymbolProvider", main);
  assert.ok(symbols.some(symbol => symbol.name === "greet"));

  const other = await vscode.workspace.openTextDocument(user);
  assert.equal(other.getText(targets[0].range), "name");
  assert.equal(doc.getText(hover[0].range), "name");
  const [search] = await at("Hover", 9, 8);
  assert.equal(doc.getText(search.range), "search");
  assert.match(search.contents[0].value, /Search records/);
  const matches = (await at("CompletionItem", 10, 8)).items;
  const docs = matches.find(item => completionLabel(item) === "search").documentation;
  assert.match(docs.value ?? docs, /Search records/);
  for (const [column, active] of [[14, 0], [20, 1]]) {
    const help = await at("SignatureHelp", column, 8);
    const signature = help.signatures[help.activeSignature];
    assert.match(signature.label, /search\(q : String, limit : Int32\)/);
    assert.match(signature.documentation.value ?? signature.documentation, /Search records/);
    assert.equal(help.activeParameter, active);
  }
  const preferences = () => vscode.workspace.getConfiguration("microlite", main);
  const configure = async (key, value) => {
    await preferences().update(key, value, vscode.ConfigurationTarget.Workspace);
    const expected = value ?? preferences().inspect(key).defaultValue;
    await waitFor(() => preferences().get(key) === expected, "Setting did not update: " + key);
  };
  const argumentHints = () => run("vscode.executeInlayHintProvider", main, doc.lineAt(8).range);
  assert.equal(preferences().get("inlayHints.enabled"), false);
  assert.equal(preferences().get("compactUnknowns"), true);
  assert.deepEqual(await argumentHints(), []);
  await configure("inlayHints.enabled", true);
  const hints = await argumentHints();
  assert.deepEqual(hints.map(h => [h.position.character, h.label, h.kind, h.paddingRight]),
    [[14, "q:", vscode.InlayHintKind.Parameter, true], [20, "limit:", vscode.InlayHintKind.Parameter, true]]);

  // The editor, worker and disk index must agree on the declaration before
  // applying a refactoring. Keep all edits unsaved, including the undo.
  const references = await at("Reference", 9);
  assert.ok(references.some(r => r.uri.toString() === main.toString() && r.range.start.line === 2));
  assert.ok(references.some(r => r.uri.toString() === user.toString() && r.range.start.line === 1));
  const rename = newName => run("vscode.executeDocumentRenameProvider", main, new vscode.Position(2, 9), newName);
  const proposed = await waitFor(async () => {
    try { return await rename("display_name"); }
    catch (error) {
      if (!String(error).includes("complete workspace index")) throw error;
    }
  }, "Rename stayed disabled");
  assert.equal(proposed.size, 2);
  assert.ok(await vscode.workspace.applyEdit(proposed));
  assert.equal(doc.lineAt(2).text, "  user.display_name");
  assert.equal(other.lineAt(1).text, "  def display_name : String");
  assert.equal((await at("Definition", 10))[0].uri.toString(), user.toString());
  assert.ok(await vscode.workspace.applyEdit(await rename("name")));
  assert.equal(doc.lineAt(2).text, "  user.name");
  assert.deepEqual(await fromDisk(), original);

  const broken = await vscode.workspace.openTextDocument({ language: "crystal", content: "foo(1" });
  const live = () => vscode.languages.getDiagnostics(broken.uri).filter(d => d.source === "Microlite");
  const issue = await waitFor(() => live()[0], "No live diagnostics on an unsaved buffer");
  const fixes = await run("vscode.executeCodeActionProvider", broken.uri, issue.range, "quickfix", 1);
  const close = fixes.find(fix => fix.edit);
  assert.ok(close, "Missing closing delimiter fix");
  assert.ok(await vscode.workspace.applyEdit(close.edit));
  assert.equal(broken.getText(), "foo(1)");
  await waitFor(() => live().length === 0, "Live diagnostics survived a correction");

  // No saved file, caller or build. A compatible overload clears the
  // error without editing the failing expression.
  await edit(broken.uri, broken.lineAt(0).range, [
    "def accept(x : Int32); end", "def unused", '  accept("🌗")', "end", ""
  ].join("\n"));
  const mismatch = await waitFor(() => live().find(d => d.code === "argument-type"),
    "No semantic diagnostic for an unsaved, uncalled method");
  assert.equal(broken.getText(mismatch.range), '"🌗"');
  assert.match(mismatch.message, /Int32.*String/);
  await edit(broken.uri, broken.lineAt(4).range, "def accept(x : String); end\n");
  await waitFor(() => live().length === 0, "An overload did not clear the argument diagnostic");

  const sample = [
    "def label_for(item)", '  title = "ready"', "  mark(7)", "  title", "end",
    "def mark(code : Int32) : Int32", "  count : Int32 = code", "  count", "end",
    "def enabled?", "  true", "end",
    "def unused(a : Bool)", "  if a", "    return 1", "  end", "", '  ""', "end", ""
  ];
  const hinted = await vscode.workspace.openTextDocument({ language: "crystal", content: sample.join("\n") });
  const checkHints = async (type, union = ": Int32 | String") => {
    const result = await run("vscode.executeInlayHintProvider", hinted.uri, new vscode.Range(0, 0, sample.length - 1, 0));
    const { Type, Parameter } = vscode.InlayHintKind;
    assert.deepEqual(result.map(h => [
      h.position.line, h.position.character, h.label, h.kind, !!h.paddingLeft, !!h.paddingRight
    ]), [
      [0, sample[0].indexOf(")"), ": _", Type, true, false],
      [0, sample[0].length, type, Type, true, false],
      [1, sample[1].indexOf(" ="), type, Type, true, false],
      [2, sample[2].indexOf("7"), "code:", Parameter, false, true],
      [9, sample[9].length, ": Bool", Type, true, false],
      [12, sample[12].length, union, Type, true, false]
    ]);
  };
  await checkHints(": String");
  await edit(hinted.uri, hinted.lineAt(1).range, "  title = 42");
  assert.ok(hinted.isDirty);
  await checkHints(": Int32");
  await edit(hinted.uri, hinted.lineAt(17).range, "  item.");
  await checkHints(": Int32", ": ~Int32");
  await configure("compactUnknowns", false);
  await checkHints(": Int32", ": Int32 | _");
  await configure("compactUnknowns", undefined);
  await checkHints(": Int32", ": ~Int32");
  await edit(hinted.uri, hinted.lineAt(17).range, "  nil");
  await checkHints(": Int32", ": Int32?");
  await configure("inlayHints.enabled", undefined);
  assert.deepEqual(await argumentHints(), []);

  await edit(main, new vscode.Range(8, 20, 8, 22), "");
  assert.equal((await at("SignatureHelp", 20, 8))?.activeParameter, 1, "unfinished call");
  await edit(main, new vscode.Range(8, 20, 8, 20), "7)");

  const checkEdit = async (document, line, column, label, before) => {
    const list = await vscode.commands.executeCommand(
      "vscode.executeCompletionItemProvider", document.uri, new vscode.Position(line, column)
    );
    const item = list.items.find(item => completionLabel(item) === label);
    assert.ok(item, "missing " + label);
    const range = item.range.replacing || item.range;
    assert.equal(document.getText(range), before);
    assert.equal(item.insertText, label);
  };
  await edit(main, new vscode.Range(0, 13, 0, 15), "");
  await checkEdit(doc, 0, 13, "./user", "./us");
  await edit(main, new vscode.Range(0, 13, 0, 13), "er");

  const inView = (cmd, line, column) => vscode.commands.executeCommand(
    "vscode.execute" + cmd + "Provider", view, new vscode.Position(line, column)
  );
  const markup = template.lineAt(1).text;
  const start = markup.indexOf("starts_with?");
  const [target] = await inView("Definition", 1, start + 2);
  assert.equal(target.uri.toString(), library.toString());
  const [viewHover] = await inView("Hover", 1, start + 2);
  assert.equal(template.getText(viewHover.range), "starts_with?");
  assert.equal(viewHover.range.start.character, start);
  for (const line of [1, 4, 5]) {
    const offset = template.lineAt(line).text.lastIndexOf("starts_with?");
    assert.equal((await inView("Definition", line, offset + 1)).length, 0);
    assert.ok(!(await inView("CompletionItem", line, offset)).items.some(item => completionLabel(item) === "starts_with?"));
  }
  await edit(view, new vscode.Range(1, start, 1, markup.indexOf(" %>")), "");
  await checkEdit(template, 1, start, "starts_with?", "");
  const book = template.lineAt(3).text.indexOf("Book");
  await edit(view, new vscode.Range(3, book, 3, book + 4), "");
  await checkEdit(template, 3, book, "Book", "");

  await checkEdit(other, 9, 8, "@status", "@sta");
  await edit(main, new vscode.Range(2, 7, 2, 11), "ready?");
  await checkEdit(doc, 2, 12, "ready?", "ready?");
  const [inferred] = await at("Hover", 9);
  assert.match(inferred.contents[0].value, /def ready\? : Bool/);
  await edit(main, new vscode.Range(2, 2, 2, 13), '"🌒"; user.name');
  const [moved] = await at("Hover", 15);
  assert.equal(doc.getText(moved.range), "name");
  assert.equal(moved.range.start.character, 13);
  await edit(main, new vscode.Range(2, 2, 2, 8), "");

  await edit(user, new vscode.Range(1, 6, 1, 10), "nickname");
  assert.ok(other.isDirty);
  await edit(main, new vscode.Range(2, 7, 2, 11), "");
  const changed = await labels();
  assert.ok(changed.includes("nickname") && !changed.includes("name"));
  await edit(main, new vscode.Range(2, 7, 2, 7), "nickname");
  assert.equal((await at("Definition", 9))[0].uri.toString(), user.toString());

  const [updated] = await at("Hover", 9);
  assert.match(updated.contents[0].value, /def nickname : String/);
  assert.equal(doc.getText(updated.range), "nickname");
  // Exercise actual unsaved punctuation and literal edits, including the
  // empty prefix immediately after a trigger character.
  const cursor = doc.positionAt(doc.getText().length);
  const line = cursor.line + 1;
  await edit(main, new vscode.Range(cursor, cursor), [
    "", "module Sample", "  class Item; end", "end",
    "def example(q : String)", "  lucky = fal", "  lucky.",
    "  if q.starts_with?('x')", "    Sample::", "  end", "end", ""
  ].join("\n"));
  await checkEdit(doc, line + 4, 13, "false", "fal");
  await edit(main, new vscode.Range(line + 4, 13, line + 4, 13), "se");
  await checkEdit(doc, line + 5, 8, "to_s", "");
  await edit(main, new vscode.Range(line + 5, 8, line + 5, 8), "a");
  await checkEdit(doc, line + 5, 9, "as?", "a");
  await checkEdit(doc, line + 7, 12, "Item", "");
  const [char] = await at("Definition", 11, line + 6);
  assert.equal(char.uri.toString(), library.toString());
  assert.match(source[char.range.start.line], /char : Char/);
  assert.ok(doc.isDirty && other.isDirty && template.isDirty);
  assert.deepEqual(await fromDisk(), original);

  // Only boot.cr with -Deditor calls this method. The helper builds on its own.
  const saved = vscode.Uri.joinPath(root, "saved.cr");
  const helper = await vscode.workspace.openTextDocument(saved);
  assert.equal(vscode.workspace.getConfiguration("microlite", helper).get("checkOnSave"), true);
  const errors = uri => vscode.languages.getDiagnostics(uri).filter(d =>
    d.source === "Crystal" && d.severity === vscode.DiagnosticSeverity.Error);
  await edit(saved, new vscode.Range(1, 7, 1, 11), "missing_for_check");
  assert.ok(await helper.save());
  const error = await waitFor(() => errors(saved).find(d => d.message.includes("missing_for_check")),
    "No compiler error on saved.cr");
  assert.match(error.message, /undefined method/);
  assert.equal(error.range.start.line, 1);
  assert.equal(error.range.start.character, 7, "the emoji occupies two UTF-16 code units");
  assert.equal(helper.getText(error.range), "missing_for_check");
  assert.deepEqual(await fromDisk(), original);
  await edit(saved, error.range, "size");
  await waitFor(() => !errors(saved).length, "Saved Crystal error survived an unsaved edit");
  assert.ok(helper.isDirty);
  assert.ok(await helper.save());
  const boot = vscode.Uri.joinPath(root, "boot.cr");
  await waitFor(() => !errors(saved).length && !errors(boot).length, "Compiler errors survived a fix");

  // A user-defined macro with a computed name, in a required file and
  // called only from a method the compiler never instantiates.
  const model = await vscode.workspace.openTextDocument(vscode.Uri.joinPath(root, "model.cr"));
  const call = model.positionAt(model.getText().indexOf("journal_score") + 3);
  const generated = await waitFor(async () => {
    const items = await run("vscode.executeDefinitionProvider", model.uri, call);
    return items.find(item => item.uri.toString() === model.uri.toString() && model.getText(item.range) === "expose");
  }, "Missing macro-generated method");
  assert.match(model.lineAt(generated.range.start.line).text, /expose :book, :journal/);
  const [generatedHover] = await run("vscode.executeHoverProvider", model.uri, call);
  assert.match(generatedHover.contents[0].value, /journal_score\(value : Int32\) : Int32/);

  const forwarded = model.positionAt(model.getText().indexOf(".selected") + 2);
  const [viaMacro] = await run("vscode.executeDefinitionProvider", model.uri, forwarded);
  assert.equal(viaMacro.uri.toString(), model.uri.toString());
  assert.match(model.lineAt(viaMacro.range.start.line).text, /def selected/);

  const constant = model.positionAt(model.getText().indexOf("JOURNAL_LABEL") + 2);
  const [label] = await run("vscode.executeDefinitionProvider", model.uri, constant);
  assert.equal(model.getText(label.range), "expose");
  const originalModel = model.getText();
  const methodStart = model.positionAt(originalModel.indexOf("journal_score(4)"));
  const methodInput = new vscode.Range(methodStart, model.lineAt(methodStart.line).range.end);
  const methodTail = model.getText(methodInput);
  await edit(model.uri, methodInput, "");
  const expectGenerated = (present, absent) => waitFor(async () => {
    const list = await run("vscode.executeCompletionItemProvider", model.uri, methodStart);
    const names = list.items.map(completionLabel);
    return names.includes(present) && !names.includes(absent);
  }, `Expected Imported. to offer ${present} without ${absent}`);
  await expectGenerated("journal_score", "journal_rating");

  // Only the live template changes. The invocation, saved file and
  // completion cursor stay untouched.
  const suffix = originalModel.indexOf("_score(value");
  assert.ok(suffix >= 0);
  const suffixRange = text => new vscode.Range(model.positionAt(suffix), model.positionAt(suffix + text.length));
  await edit(model.uri, suffixRange("_score"), "_rating");
  assert.ok(model.isDirty);
  await expectGenerated("journal_rating", "journal_score");
  await edit(model.uri, suffixRange("_rating"), "_score");
  await expectGenerated("journal_score", "journal_rating");
  await edit(model.uri, new vscode.Range(methodStart, methodStart), methodTail);
  assert.equal(model.getText(), originalModel);

  // A save inside an ECR file checks its host and maps macro output back into the tag.
  const ecr = vscode.Uri.joinPath(root, "saved.ecr");
  const rendered = await vscode.workspace.openTextDocument(ecr);
  await edit(ecr, new vscode.Range(0, 15, 0, 19), "missing_in_ecr");
  assert.ok(await rendered.save());
  const templateError = await waitFor(() => errors(ecr).find(d => d.message.includes("missing_in_ecr")),
    "No compiler error on saved.ecr");
  assert.equal(rendered.getText(templateError.range), "missing_in_ecr");
  await edit(ecr, templateError.range, "size");
  await waitFor(() => !errors(ecr).length, "Saved ECR error survived an unsaved edit");
  assert.ok(rendered.isDirty);
  assert.ok(await rendered.save());
  await waitFor(() => !errors(ecr).length && !errors(boot).length, "ECR errors survived a fix");
  assert.ok(doc.isDirty && other.isDirty && template.isDirty);
  assert.deepEqual(await fromDisk(), original);

  const macroDoc = await vscode.workspace.openTextDocument({
    language: "crystal", content: "macro name(foo)\n  {{ foo. }}\nend\n"
  });
  await checkEdit(macroDoc, 1, 9, "id", "");
  await checkEdit(macroDoc, 1, 9, "stringify", "");
  await edit(macroDoc.uri, new vscode.Range(1, 9, 1, 9), "id");
  const member = new vscode.Position(1, 10);
  const [macroHelp] = await run("vscode.executeHoverProvider", macroDoc.uri, member);
  assert.match(macroHelp.contents[0].value, /def id : MacroId/);
  const [apiTarget] = await run("vscode.executeDefinitionProvider", macroDoc.uri, member);
  assert.equal(apiTarget.uri.toString(), vscode.Uri.joinPath(sdk, "compiler/crystal/macros.cr").toString());
  const apiDoc = await vscode.workspace.openTextDocument(apiTarget.uri);
  assert.equal(apiDoc.getText(apiTarget.range), "id");
  const [param] = await run("vscode.executeDefinitionProvider", macroDoc.uri, new vscode.Position(1, 6));
  assert.equal(param.uri.toString(), macroDoc.uri.toString());
  assert.equal(macroDoc.getText(param.range), "foo");
  assert.equal(param.range.start.line, 0);
  await edit(macroDoc.uri, new vscode.Range(1, 11, 1, 11), ".");
  await checkEdit(macroDoc, 1, 12, "camelcase", "");


  const macroAt = async code => {
    const col = code.indexOf("¦");
    await edit(macroDoc.uri, macroDoc.lineAt(1).range, code.replace("¦", ""));
    return new vscode.Position(1, col);
  };
  const inside = await macroAt("  {{ @type.methods.map { |m| m.¦ } }}");
  await checkEdit(macroDoc, 1, inside.character, "args", "");
  const shorthand = await macroAt("  {{ @type.instance_vars.map(&.ty¦pe) }}");
  const [typeTarget] = await run("vscode.executeDefinitionProvider", macroDoc.uri, shorthand);
  assert.equal(typeTarget.uri.toString(), apiDoc.uri.toString());
  assert.equal(apiDoc.getText(typeTarget.range), "type");
  const guard = await macroAt("  {% if foo.is_a?(Str¦ingLiteral) %}ok{% end %}");
  await checkEdit(macroDoc, 1, guard.character, "StringLiteral", "StringLiteral");
  const [guardTarget] = await run("vscode.executeDefinitionProvider", macroDoc.uri, guard);
  assert.equal(guardTarget.uri.toString(), apiDoc.uri.toString());
  assert.equal(apiDoc.getText(guardTarget.range), "StringLiteral");
  const macroArgs = await macroAt("  {{ foo.id.camelcase(¦) }}");
  const macroSignature = await run("vscode.executeSignatureHelpProvider", macroDoc.uri, macroArgs);
  assert.match(macroSignature.signatures[0].label, /lower : BoolLiteral/);
  assert.ok(macroDoc.isDirty);

  const contracts = await vscode.workspace.openTextDocument({
    language: "crystal", content: [
      "abstract class Transport", "  abstract def collect_ticket", "end",
      "class Bus < Transport", "  def collect_ticket; end", "end",
      "class Kiosk", "  def collect_ticket; end", "end",
      "def board(target)", "  target.collect_ticket", "end"
    ].join("\n")
  });
  const implementations = async line => {
    const hits = await run("vscode.executeImplementationProvider", contracts.uri,
      new vscode.Position(line, contracts.lineAt(line).text.indexOf("collect_ticket") + 1));
    for (const hit of hits) {
      assert.equal(hit.uri.toString(), contracts.uri.toString());
      assert.equal(contracts.getText(hit.range), "collect_ticket");
    }
    return hits.map(hit => hit.range.start.line).sort((x, y) => x - y);
  };
  assert.deepEqual(await implementations(1), [4]);
  assert.deepEqual(await implementations(10), [4, 7]);

  // YAML is outside the activation set and near the end of the portable SDK.
  const yaml = await vscode.workspace.openTextDocument({
    language: "crystal", content: 'require "yaml"\nYAML.parse("[]")\n'
  });
  const expected = vscode.Uri.joinPath(sdk, "yaml.cr");
  const yamlDefinition = await waitFor(async () => {
    const items = await run("vscode.executeDefinitionProvider", yaml.uri, new vscode.Position(1, 7));
    return items.find(item => item.uri.toString() === expected.toString());
  }, "The packaged SDK did not resolve YAML.parse");
  const yamlSource = await vscode.workspace.openTextDocument(expected);
  assert.equal(yamlSource.getText(yamlDefinition.range), "parse");

  // An auxiliary text file never needs to be associated with Crystal.
  const settings = await vscode.workspace.openTextDocument(vscode.Uri.joinPath(root, "inputs.cr"));
  const path = vscode.Uri.joinPath(root, "method.txt");
  const resolves = async line => (await run("vscode.executeDefinitionProvider", settings.uri,
    new vscode.Position(line, 11))).some(hit => hit.uri.toString() === settings.uri.toString());
  await waitFor(() => resolves(5), "Initial macro file read");
  await vscode.workspace.fs.writeFile(path, Buffer.from("second\n"));
  await waitFor(() => resolves(6), "External macro file edit");
  assert.equal(await resolves(5), false);
  const data = await vscode.workspace.openTextDocument(path);
  await edit(path, data.lineAt(0).range, "third");
  await waitFor(() => resolves(7), "Unsaved macro file edit");
  assert.equal(await resolves(6), false);
  assert.equal(Buffer.from(await vscode.workspace.fs.readFile(path)).toString(), "second\n");

  require("node:fs").writeFileSync(vscode.Uri.joinPath(root, "passed").fsPath, "Editor checks passed\n");
};
