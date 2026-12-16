const assert = require("node:assert/strict");
const vscode = require("vscode");

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri;
  const main = vscode.Uri.joinPath(root, "main.cr");
  const user = vscode.Uri.joinPath(root, "user.cr");
  const doc = await vscode.workspace.openTextDocument(main);
  await vscode.window.showTextDocument(doc);
  await vscode.extensions.getExtension("nobodywasishere.uvite").activate();

  const at = (cmd, col) => vscode.commands.executeCommand(
    "vscode.execute" + cmd + "Provider", main, new vscode.Position(2, col)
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
  const targets = await at("Definition", 9);
  assert.equal(targets[0].uri.toString(), user.toString());
  assert.equal(targets[0].range.start.line, 1);
  const hover = await at("Hover", 9);
  assert.match(hover[0].contents[0].value, /def name : String/);
  const symbols = await vscode.commands.executeCommand("vscode.executeDocumentSymbolProvider", main);
  assert.ok(symbols.some(symbol => symbol.name === "greet"));

  const other = await vscode.workspace.openTextDocument(user);
  await edit(user, new vscode.Range(1, 6, 1, 10), "nickname");
  assert.ok(other.isDirty);
  await edit(main, new vscode.Range(2, 7, 2, 11), "");
  const changed = await labels();
  assert.ok(changed.includes("nickname") && !changed.includes("name"));
  await edit(main, new vscode.Range(2, 7, 2, 7), "nickname");
  assert.equal((await at("Definition", 9))[0].uri.toString(), user.toString());

  require("node:fs").writeFileSync(vscode.Uri.joinPath(root, "passed").fsPath, "Editor checks passed\n");
};
