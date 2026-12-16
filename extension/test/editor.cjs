const assert = require("node:assert/strict");
const vscode = require("vscode");

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri;
  const doc = await vscode.workspace.openTextDocument(vscode.Uri.joinPath(root, "main.cr"));
  await vscode.window.showTextDocument(doc);
  const ext = vscode.extensions.getExtension("nobodywasishere.uvite");
  await ext.activate();
  const at = (cmd, col) => vscode.commands.executeCommand("vscode.execute" + cmd + "Provider",doc.uri,new vscode.Position(2,col));
  const labels = async () => (await at("CompletionItem",5)).items.map(i=>i.label);
  for(let i=0;i<50 && !(await labels()).includes("name");i++) await new Promise(r=>setTimeout(r,100));
  assert.ok((await labels()).includes("name"),"no name completion");
  const targets = await at("Definition",7);
  const user = vscode.Uri.joinPath(root,"user.cr");
  assert.equal(targets[0].uri.toString(),user.toString());
  assert.equal(targets[0].range.start.line,1);
  const hover = await at("Hover",7);
  assert.match(hover[0].contents[0].value, /def name : String/);
  const edit = new vscode.WorkspaceEdit();
  edit.replace(user,new vscode.Range(1,6,1,10),"nickname");
  await vscode.workspace.openTextDocument(user);
  assert.ok(await vscode.workspace.applyEdit(edit));
  const changed = await labels();
  assert.ok(changed.includes("nickname") && !changed.includes("name"));
  require("node:fs").writeFileSync(vscode.Uri.joinPath(root, "passed").fsPath,"Editor checks passed\n");
};
