// Only run inside the disposable workspace created by editor.sh.
const assert = require("node:assert/strict");
const { join } = require("node:path");
const { writeFileSync } = require("node:fs");
const { setTimeout: delay } = require("node:timers/promises");
const vscode = require("vscode");

exports.run = async () => {
  const root = vscode.workspace.workspaceFolders[0].uri;
  const main = vscode.Uri.joinPath(root, "main.cr");
  const entry = vscode.Uri.joinPath(root, "src", "compiler", "crystal.cr");
  const doc = await vscode.workspace.openTextDocument(main);
  assert.match(doc.getText(), /^require "\.\/src\/compiler\/crystal"\n\ndef microlite_editor_probe/);
  const editor = await vscode.window.showTextDocument(doc);
  await vscode.workspace.openTextDocument(entry);
  const run = vscode.commands.executeCommand;
  const start = performance.now();
  // A successful rename proposal is a barrier for workspace and SDK indexing.
  for (;;) {
    assert.ok(performance.now() - start < 120000, "indexing timed out");
    try {
      const plan = await run("vscode.executeDocumentRenameProvider", main,
        new vscode.Position(2, 7), "microlite_editor_probe_renamed");
      if (plan?.size === 1) break;
    } catch (error) {
      if (!String(error).includes("complete workspace index")) throw error;
    }
    await delay(100);
  }
  const hints = await run("vscode.executeInlayHintProvider", main, new vscode.Range(2, 0, 5, 0));
  for (const line of [2, 3]) {
    assert.ok(hints.some(h => h.position.line === line && h.label === ": Int32 | String"),
      "missing uncalled union on line " + (line + 1));
  }
  const samples = [], saves = [];
  const errorName = "microlite_deliberately_missing";
  // Editing a file immediately clears errors attached to it. Keep the
  // diagnostic in another file so only the next build can clear it.
  const fault = vscode.Uri.joinPath(root, "fault.cr");
  const errors = () => vscode.languages.getDiagnostics(fault).filter(d => d.source === "Crystal");
  for (const broken of [true, false]) {
    assert.ok(await editor.edit(edit => edit.replace(doc.lineAt(6).range, broken ? 'require "./fault"' : "")));
    if (!broken) assert.ok(errors().some(d => d.message.includes(errorName)));
    const before = performance.now();
    assert.ok(await doc.save());
    const saveMs = performance.now() - before;
    let count = 0;
    while (Boolean(errors().length) !== broken) {
      assert.ok(performance.now() - before < 90000, "compiler diagnostic transition timed out");
      const request = performance.now();
      const hits = await run("vscode.executeDefinitionProvider", entry, new vscode.Position(14, 17));
      samples.push(performance.now() - request);
      assert.equal(hits.length, 1);
      assert.equal(hits[0].uri.fsPath, join(root.fsPath, "src/compiler/crystal/command.cr"));
      assert.equal(hits[0].range.start.line, 71);
      count++;
      await delay(40);
    }
    if (broken) assert.ok(errors().some(d => d.message.includes(errorName)), JSON.stringify(errors()));
    else assert.ok(!vscode.languages.getDiagnostics().some(([, items]) => items.some(d => d.source === "Crystal")));
    assert.ok(count > 0);
    saves.push({ broken, saveMs, diagnosticsMs: performance.now() - before, queries: count });
  }
  samples.sort((a, b) => a - b);
  const p = n => samples[Math.ceil(samples.length * n) - 1];
  const report = { saves, definitionMs: { p50: p(.5), p95: p(.95), max: p(1) } };
  writeFileSync(join(root.fsPath, "..", "report.json"), JSON.stringify(report) + "\n");
};
