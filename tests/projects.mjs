// Optional read-only integration checks against real checkouts. The paths and
// source anchors are deliberately specific so a missing result fails the test.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { createEngine } from "../extension/engine.js";

const bytes = readFileSync(new URL("../extension/uvite.wasm", import.meta.url));
const [crystal = "../crystal", ameba = "../ameba"] = process.argv.slice(2);

function* sources(root) {
  for (const item of readdirSync(root, { withFileTypes: true })) {
    const path = join(root, item.name);
    if (item.isDirectory()) yield* sources(path);
    if (item.isFile() && path.endsWith(".cr")) yield pathToFileURL(path);
  }
}

function selected(lines, { start, end }) {
  assert.equal(start.line, end.line);
  return lines[start.line].slice(start.character, end.character);
}

function checkOutline(uri, lines, items, parent) {
  const before = (a, b) => a.line < b.line || (a.line === b.line && a.character <= b.character);
  let count = 0;
  for (const { name, range, selectionRange, children = [] } of items) {
    assert.ok(name && before(parent.start, range.start) && before(range.end, parent.end), uri);
    assert.ok(before(range.start, selectionRange.start) && before(selectionRange.end, range.end), uri);
    assert.equal(selected(lines, selectionRange), name, uri);
    count += 1 + checkOutline(uri, lines, children, range);
  }
  return count;
}

for (const [root, entry, anchor, target, signature] of [
  [crystal, "compiler/crystal.cr", "Crystal::Command.run", "compiler/crystal/command.cr", "def self.run(options = ARGV)"],
  [ameba, "ameba.cr", "Runner.new(config).run", "ameba/runner.cr", "def run"],
]) {
  test(root + " outline, dispatch and unsaved dependency edits", async t => {
    const run = await createEngine(bytes);
    const file = name => pathToFileURL(join(root, "src", name));
    const open = (uri, text) => run({ method: "textDocument/didOpen", params: {
      textDocument: { uri, text, version: 1 }
    } });
    const close = uri => run({ method: "textDocument/didClose", params: { textDocument: { uri } } });
    const query = (uri, feature, position) => {
      const reply = run({ id: 1, method: "textDocument/" + feature, params: { textDocument: { uri }, position } });
      assert.ifError(reply.error);
      return reply.result;
    };

    let files = 0, symbols = 0;
    for (const url of sources(join(root, "src"))) {
      const uri = url.href, text = readFileSync(url, "utf8");
      const lines = text.split(/\r?\n/);
      run({ method: "uvite/file", params: { uri, text } });
      open(uri, text);
      symbols += checkOutline(uri, lines, query(uri, "documentSymbol"), {
        start: { line: 0, character: 0 }, end: { line: lines.length - 1, character: lines.at(-1).length }
      });
      close(uri);
      files++;
    }
    t.diagnostic(files + " files, " + symbols + " symbols checked");

    const caller = readFileSync(file(entry), "utf8");
    const lines = caller.split(/\r?\n/);
    const line = lines.findIndex(s => s.trim() === anchor);
    assert.ok(line >= 0, "missing call " + anchor);
    const character = lines[line].lastIndexOf("run");
    const ask = method => query(file(entry).href, method, { line, character });
    open(file(entry).href, caller);
    const initial = ask("definition");
    assert.equal(initial.length, 1);
    assert.equal(initial[0].uri, file(target).href);
    const source = readFileSync(file(target), "utf8");
    const targetLines = source.split(/\r?\n/);
    assert.equal(selected(targetLines, initial[0].range), "run");
    assert.equal(targetLines[initial[0].range.start.line].trim(), signature);
    const hover = ask("hover");
    if (root === ameba) {
      assert.equal(hover.contents.kind, "markdown");
      assert.ok(hover.contents.value.startsWith("```crystal\n" + signature + "\n```\n\nPerforms the inspection."));
    } else {
      assert.equal(hover.contents.value, signature);
    }
    assert.equal(selected(lines, hover.range), "run");
    const labels = () => ask("completion").map(i => i.label);
    assert.ok(labels().includes("run"));

    const { start } = initial[0].range;
    const original = targetLines[start.line];
    targetLines[start.line] = original.slice(0, start.character) + "renamed_run" + original.slice(start.character + 3);
    open(file(target).href, targetLines.join("\n"));
    assert.deepEqual(ask("definition"), []);
    assert.equal(ask("hover"), null);
    const after = labels();
    assert.ok(after.includes("renamed_run") && !after.includes("run"));
    close(file(target).href);
    assert.deepEqual(ask("definition"), initial);
    assert.deepEqual(ask("hover"), hover);
  });
}
