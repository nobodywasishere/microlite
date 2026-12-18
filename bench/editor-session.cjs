// Run via editor.sh. Only a temporary copy of the project enters VS Code.
const assert = require("node:assert/strict");
const { cpSync, lstatSync, readFileSync, writeFileSync } = require("node:fs");
const { basename, join, relative } = require("node:path");

if (require.main === module) {
  const [, , project, root, count, ...sites] = process.argv;
  assert.ok(/^[1-9]\d*$/.test(count) && sites.length, "expected CYCLES FILE:LINE:COLUMN [...]");
  cpSync(project, root, {
    recursive: true,
    filter(path) {
      const stat = lstatSync(path);
      if (stat.isDirectory()) return path === project || ![".git", ".vscode", "target"].includes(basename(path));
      return stat.isFile() && /^(?:.*\.(?:cr|ecr)|\.microlite\.json|shard\.(?:yml|lock))$/.test(basename(path));
    }
  });
  writeFileSync(join(root, "../sites.json"), JSON.stringify({ count: Number(count), sites }));
}

exports.run = async () => {
  const vscode = require("vscode");
  const root = vscode.workspace.workspaceFolders[0].uri;
  const { count, sites } = JSON.parse(readFileSync(join(root.fsPath, "../sites.json"), "utf8"));
  const command = vscode.commands.executeCommand;
  const start = performance.now();
  await vscode.extensions.getExtension("nobodywasishere.microlite").activate();
  const probes = [];
  for (const site of sites) {
    const [, path, row, col] = site.match(/^(.+):([1-9]\d*):([1-9]\d*)$/) ?? [];
    assert.ok(path, "expected one-based FILE:LINE:COLUMN");
    const uri = vscode.Uri.joinPath(root, path);
    assert.ok(!relative(root.fsPath, uri.fsPath).startsWith(".."));
    const doc = await vscode.workspace.openTextDocument(uri);
    const at = new vscode.Position(row - 1, col - 1);
    const line = doc.lineAt(at.line).text;
    const name = line.slice(at.character).match(/^\w+[?!]?/)?.[0];
    assert.ok(line[at.character - 1] === "." && name?.length > 1, "expected a dotted method");
    probes.push({ uri, doc, at, line, name });
  }
  const first = probes[0];
  const ready = await command("vscode.executeDefinitionProvider", first.uri, first.at);
  assert.ok(ready?.length, "choose a resolvable call as the first probe");
  const firstMs = performance.now() - start;
  const samples = {}, misses = {};
  for (let i = 0; i < count; i++) {
    const index = i % probes.length;
    const { uri, doc, at, line, name } = probes[index];
    const editor = await vscode.window.showTextDocument(doc, { preview: false });
    async function time(key, action) {
      const before = performance.now();
      const hit = await action();
      (samples[key] ??= []).push(performance.now() - before);
      if (!hit) {
        const id = index + "/" + key;
        misses[id] = (misses[id] ?? 0) + 1;
      }
    }
    await time("definition", async () => (await command("vscode.executeDefinitionProvider", uri, at))?.length);
    const end = () => doc.lineAt(at.line).range.end;
    async function complete(pos) {
      const list = await command("vscode.executeCompletionItemProvider", uri, pos);
      return list?.items.some(item => (item.label.label ?? item.label) === name);
    }
    const prefix = name.slice(0, -1);
    editor.selection = new vscode.Selection(at.translate(0, -1), end());
    for (const [key, text] of [["dot", "."], ["partial", prefix]]) {
      await time(key, async () => {
        await command("type", { text });
        const length = at.character + (key === "dot" ? 0 : prefix.length);
        assert.equal(doc.lineAt(at.line).text, line.slice(0, length));
        return complete(end());
      });
    }
    await time("restore", async () => {
      assert.ok(await editor.edit(edit => edit.replace(doc.lineAt(at.line).range, line)));
      return complete(at);
    });
    await time("hover", async () => (await command("vscode.executeHoverProvider", uri, at))?.length);
    assert.equal(doc.lineAt(at.line).text, line);
  }
  for (const { doc } of probes) assert.equal(doc.getText(), readFileSync(doc.uri.fsPath, "utf8"));
  const timings = {};
  for (const [key, values] of Object.entries(samples)) {
    values.sort((a, b) => a - b);
    const p = n => +values[Math.ceil(values.length * n) - 1].toFixed(2);
    timings[key] = { p50: p(.5), p95: p(.95), max: p(1) };
  }
  const report = { vscode: vscode.version, count, firstMs, timings, misses };
  writeFileSync(join(root.fsPath, "../report.json"), JSON.stringify(report) + "\n");
};
