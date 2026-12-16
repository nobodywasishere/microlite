const assert = require("node:assert/strict");
const vscode = require("vscode");

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri;
  const main = vscode.Uri.joinPath(root, "main.cr");
  const user = vscode.Uri.joinPath(root, "user.cr");
  const original = await Promise.all([main, user].map(uri => vscode.workspace.fs.readFile(uri)));
  const doc = await vscode.workspace.openTextDocument(main);
  assert.equal(doc.languageId, "crystal");
  await vscode.window.showTextDocument(doc);
  await vscode.extensions.getExtension("nobodywasishere.uvite").activate();

  const at = (cmd, col, line = 2) => vscode.commands.executeCommand(
    "vscode.execute" + cmd + "Provider", main, new vscode.Position(line, col)
  );
  const labels = async () => (await at("CompletionItem", 7)).items.map(i => i.label);
  const edit = async (uri, range, text) => {
    const edits = new vscode.WorkspaceEdit();
    edits.replace(uri, range, text);
    assert.ok(await vscode.workspace.applyEdit(edits));
  };

  // The workspace scan runs independently of activation.
  for (let i = 0; i < 50 && !(await labels()).includes("name"); i++) {
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert.ok((await labels()).includes("name"), "no name completion");
  const [required] = await vscode.commands.executeCommand(
    "vscode.executeDefinitionProvider", main, new vscode.Position(0, 13)
  );
  assert.equal(required.uri.toString(), user.toString());
  assert.equal(required.range.start.line, 0);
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
  const docs = matches.find(i => i.label === "search").documentation;
  assert.match(docs.value ?? docs, /Search records/);
  for (const [column, active] of [[14, 0], [20, 1]]) {
    const help = await at("SignatureHelp", column, 8);
    const signature = help.signatures[help.activeSignature];
    assert.match(signature.label, /search\(q : String, limit : Int32\)/);
    assert.match(signature.documentation.value ?? signature.documentation, /Search records/);
    assert.equal(help.activeParameter, active);
  }
  const hints = await vscode.commands.executeCommand(
    "vscode.executeInlayHintProvider", main, doc.lineAt(8).range
  );
  assert.deepEqual(hints.map(h => [h.position.character, h.label, h.kind, h.paddingRight]),
    [[14, "q:", vscode.InlayHintKind.Parameter, true], [20, "limit:", vscode.InlayHintKind.Parameter, true]]);
  await edit(main, new vscode.Range(8, 20, 8, 22), "");
  assert.equal((await at("SignatureHelp", 20, 8))?.activeParameter, 1, "unfinished call");
  await edit(main, new vscode.Range(8, 20, 8, 20), "7)");

  const checkEdit = async (document, line, column, label, before) => {
    const list = await vscode.commands.executeCommand(
      "vscode.executeCompletionItemProvider", document.uri, new vscode.Position(line, column)
    );
    const item = list.items.find(i => i.label === label);
    assert.ok(item, "missing " + label);
    const range = item.range.replacing || item.range;
    assert.equal(document.getText(range), before);
    assert.equal(item.insertText, label);
  };
  await checkEdit(other, 9, 8, "@status", "@sta");
  await edit(main, new vscode.Range(2, 7, 2, 11), "ready?");
  await checkEdit(doc, 2, 12, "ready?", "ready?");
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
  assert.ok(doc.isDirty && other.isDirty);
  assert.deepEqual(await Promise.all([main, user].map(uri => vscode.workspace.fs.readFile(uri))), original);
  require("node:fs").writeFileSync(vscode.Uri.joinPath(root, "passed").fsPath, "Editor checks passed\n");
};
