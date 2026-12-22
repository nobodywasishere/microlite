// Optional read-only integration checks against real checkouts. The paths and
// source anchors are deliberately specific so a missing result fails the test.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createEngine } from "../extension/engine.js";

const bytes = readFileSync(new URL("../extension/microlite.wasm", import.meta.url));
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
      run({ op: "file", params: { uri, text } });
      open(uri, text);
      assert.deepEqual(query(uri, "diagnostic").items, [], uri);
      symbols += checkOutline(uri, lines, query(uri, "documentSymbol"), {
        start: { line: 0, character: 0 }, end: { line: lines.length - 1, character: lines.at(-1).length }
      });
      close(uri);
      files++;
    }
    t.diagnostic(files + " files checked for diagnostics, " + symbols + " symbols checked");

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
    const find = name => {
      const owner = root === ameba ? "Ameba::Runner#" : "Crystal::Command.";
      const reply = run({ id: 1, method: "workspace/symbol", params: { query: owner + name } });
      assert.ifError(reply.error);
      return reply.result.filter(item => item.name === name && item.location.uri === file(target).href);
    };
    assert.ok(find("run").some(item => item.location.range.start.line === initial[0].range.start.line));
    assert.ok(ask("documentHighlight").some(item =>
      item.range.start.line === line && selected(lines, item.range) === "run"));
    if (root === ameba) {
      const types = ask("typeDefinition");
      assert.ok(types.some(loc => loc.uri === file(target).href), JSON.stringify(types));
    }
    const source = readFileSync(file(target), "utf8");
    const targetLines = source.split(/\r?\n/);
    assert.equal(selected(targetLines, initial[0].range), "run");
    assert.equal(targetLines[initial[0].range.start.line].trim(), signature);
    const hover = ask("hover");
    if (root === ameba) {
      assert.equal(hover.contents.kind, "markdown");
      assert.ok(hover.contents.value.startsWith("```crystal\n" + signature + " : Ameba::Runner\n```\n\nPerforms the inspection."));
    } else {
      assert.deepEqual(hover.contents, { kind: "plaintext", value: signature + " : ~Nil" });
    }
    assert.equal(selected(lines, hover.range), "run");
    const labels = () => ask("completion").map(i => i.label);
    assert.ok(labels().includes("run"));

    const { start } = initial[0].range;
    const original = targetLines[start.line];
    targetLines[start.line] = original.slice(0, start.character) + "renamed_run" + original.slice(start.character + 3);
    open(file(target).href, targetLines.join("\n"));
    assert.ok(find("renamed_run").some(item => item.location.range.start.line === start.line));
    assert.ok(!find("run").some(item => item.location.range.start.line === start.line));
    assert.deepEqual(ask("definition"), []);
    assert.equal(ask("hover"), null);
    const after = labels();
    assert.ok(after.includes("renamed_run") && !after.includes("run"));
    close(file(target).href);
    assert.deepEqual(ask("definition"), initial);
    assert.deepEqual(ask("hover"), hover);
  });
}

test("Crystal AST implementations agree with the source for an uncalled structural method", async () => {
  const run = await createEngine(bytes);
  const file = pathToFileURL(join(crystal, "src/compiler/crystal/syntax/ast.cr"));
  const text = readFileSync(file, "utf8") + "\ndef preview(node)\n  node.clone_without_location\n  node.single_expression?\nend\n";
  const lines = text.split(/\r?\n/);
  const textDocument = { uri: file.href };
  run({ method: "textDocument/didOpen", params: { textDocument: { ...textDocument, version: 1, text } } });
  function implementations(anchor, name) {
    const line = lines.findLastIndex(row => row.trim() === anchor);
    assert.ok(line >= 0, anchor);
    const position = { line, character: lines[line].indexOf(name) + 1 };
    const reply = run({ id: 1, method: "textDocument/implementation", params: { textDocument, position } });
    assert.ifError(reply.error);
    return reply.result.map(hit => {
      assert.equal(hit.uri, file.href);
      return [hit.range.start.line, selected(lines, hit.range)];
    });
  }
  const types = implementations("abstract class ASTNode", "ASTNode").map(([, name]) => name);
  for (const name of ["Nop", "Expressions", "StringLiteral"]) assert.ok(types.includes(name), name);
  assert.ok(!types.includes("ASTNode"));
  const methods = lines.flatMap((line, i) => /^    def clone_without_location\b/.test(line) ? [[i, "clone_without_location"]] : []);
  assert.ok(methods.length > 50);
  assert.deepEqual(implementations("node.clone_without_location", "clone_without_location"), methods);
});

test("Crystal Expressions.from hovers follow the selected overload during unsaved edits", async () => {
  const run = await createEngine(bytes);
  const file = pathToFileURL(join(crystal, "src/compiler/crystal/syntax/ast.cr"));
  const text = readFileSync(file, "utf8");
  const lines = text.split(/\r?\n/);
  const textDocument = { uri: file.href };
  run({ method: "textDocument/didOpen", params: { textDocument: { ...textDocument, version: 1, text } } });
  const hover = (param, result, compactUnknowns = true) => {
    const signature = "def self.from(obj : " + param + ")";
    const line = lines.findIndex(s => s.trim() === signature);
    assert.ok(line >= 0, signature);
    const position = { line, character: lines[line].indexOf("from") + 1 };
    const reply = run({ id: 1, method: "textDocument/hover", params: { textDocument, position, compactUnknowns } });
    assert.ifError(reply.error);
    assert.equal(selected(lines, reply.result.range), "from");
    assert.equal(reply.result.contents.value, signature + " : " + result);
    return line;
  };
  hover("Nil", "Crystal::Nop");
  const partial = "~(Crystal::Expressions | Crystal::Nop)";
  const start = hover("Array", partial);
  hover("Array", "Crystal::Expressions | Crystal::Nop | _", false);
  const end = hover("ASTNode", "Crystal::ASTNode");

  const row = lines.findIndex((s, i) => i > start && i < end && s.trim() === "obj.first");
  assert.ok(row > start);
  const edit = (version, text) => run({ method: "textDocument/didChange", params: {
    textDocument: { ...textDocument, version }, contentChanges: [{ text }]
  } });
  lines[row] = lines[row].replace("obj.first", "Nop.new");
  edit(2, lines.join("\n"));
  hover("Array", "Crystal::Expressions | Crystal::Nop");
  hover("ASTNode", "Crystal::ASTNode");
  edit(3, text);
  hover("Array", partial);
});

test("Ameba properties follow edits to Crystal syntax in WASM alone", async t => {
  const run = await createEngine(bytes);
  const app = pathToFileURL(ameba).href;
  const sdk = new URL("../extension/stdlib/", import.meta.url);
  run({ id: 1, method: "initialize", params: {
    capabilities: { textDocument: { documentSymbol: { hierarchicalDocumentSymbolSupport: true } } },
    workspaceFolders: [{ uri: app, microlite: {
      entrypoints: [
        { name: "next", path: "src/ameba.cr", crystalVersion: "1.23.0-dev", flags: ["preview"] },
        { name: "stable", path: "src/ameba.cr", crystalVersion: "1.22.3", flags: [] }
      ],
      activeEntrypoint: "stable"
    } }]
  } });
  for (const url of sources(fileURLToPath(sdk))) {
    run({ op: "stdlib", params: {
      rootUri: sdk.href, uri: url.href, text: readFileSync(url, "utf8")
    } });
  }
  for (const url of sources(join(ameba, "src"))) {
    run({ op: "file", params: { uri: url.href, text: readFileSync(url, "utf8") } });
  }
  const file = pathToFileURL(join(ameba, "src/ameba/rule/naming/binary_operator_parameter_name.cr"));
  const uri = file.href;
  const source = readFileSync(file, "utf8");
  function definition(lines, name, call) {
    const line = lines.findIndex(call);
    assert.ok(line >= 0, name);
    const position = { line, character: lines[line].indexOf(name) + 2 };
    const start = performance.now();
    const answer = run({ id: 2, method: "textDocument/definition", params: {
      textDocument: { uri }, position
    } });
    t.diagnostic(name + " in " + (performance.now() - start).toFixed(1) + " ms");
    assert.ifError(answer.error);
    return answer.result;
  }
  // A single properties block includes a continued string, %w literals
  // and implicit defaults. Search the unsaved use as well as the declaration.
  function check(text, name) {
    const lines = text.split(/\r?\n/);
    const targets = definition(lines, name, l => l.includes("name.in?(" + name + ")"));
    assert.equal(targets.length, 1, JSON.stringify(targets));
    assert.equal(targets[0].uri, uri);
    assert.equal(selected(lines, targets[0].range), "properties");
  }
  run({ method: "textDocument/didOpen", params: { textDocument: { uri, text: source, version: 1 } } });
  check(source, "allowed_names");
  const edited = source.replaceAll("allowed_names", "custom_names");
  run({ method: "textDocument/didChange", params: {
    textDocument: { uri, version: 2 }, contentChanges: [{ text: edited }]
  } });
  check(edited, "custom_names");
  const body = edited.replace("return unless node.args", "return unless  node.args");
  assert.notEqual(body, edited);
  run({ method: "textDocument/didChange", params: {
    textDocument: { uri, version: 3 }, contentChanges: [{ text: body }]
  } });
  check(body, "custom_names");

  await t.test("switching targets on the same path preserves edits and refreshes macro guards", () => {
    // Mirror Ameba's UnusedArgument guard even after upstream drops its compatibility shim.
    const text = body + `
class Ameba::GuardedRule
  {% unless compare_versions(Crystal::VERSION, "1.23.0-dev") >= 0 %}
    private def legacy_argument?(node)
      true
    end
  {% end %}
  {% if flag?(:preview) %}
    private def preview_argument?(node)
      true
    end
  {% end %}
  def check_argument(node)
    legacy_argument?(node)
    preview_argument?(node)
    {% if compare_versions(Crystal::VERSION, "1.23.0-dev") >= 0 %}
      return preview_argument?(node)
    {% else %}
      return legacy_argument?(node)
    {% end %}
  end
end
`;
    const lines = text.split(/\r?\n/);
    run({ method: "textDocument/didChange", params: {
      textDocument: { uri, version: 4 }, contentChanges: [{ text }]
    } });
    function select(name) {
      const reply = run({ id: 3, method: "microlite/selectEntrypoint", params: { rootUri: app, name } });
      assert.ifError(reply.error);
      assert.equal(reply.result, true);
    }
    const lookup = (name, prefix = "") =>
      definition(lines, name, l => l.trim() === prefix + name + "(node)");
    function expectGuards(active, inactive) {
      const targets = lookup(active);
      assert.equal(targets.length, 1, active);
      assert.equal(targets[0].uri, uri);
      assert.equal(selected(lines, targets[0].range), active);
      assert.ok(lines[targets[0].range.start.line].includes("private def " + active));
      assert.deepEqual(lookup(active, "return "), targets);
      assert.deepEqual(lookup(inactive), []);
      assert.deepEqual(lookup(inactive, "return "), []);
      check(text, "custom_names");
    }
    expectGuards("legacy_argument?", "preview_argument?");
    select("next");
    expectGuards("preview_argument?", "legacy_argument?");
    select("stable");
    expectGuards("legacy_argument?", "preview_argument?");
  });
});

test("real macro members resolve before and after deleting the method in an unsaved buffer", async () => {
  const run = await createEngine(bytes);
  function send(method, params) {
    const reply = run({ id: 1, method, params });
    assert.ifError(reply.error);
    return reply.result;
  }
  const sdk = new URL("../extension/stdlib/", import.meta.url);
  const api = new URL("compiler/crystal/macros.cr", sdk);
  const lines = readFileSync(api, "utf8").split(/\r?\n/);
  send("initialize", { workspaceFolders: [crystal, ameba].map(root => ({ uri: pathToFileURL(root).href })) });
  run({ op: "stdlib", params: { rootUri: sdk.href, uri: api.href, text: lines.join("\n") } });

  for (const [root, file, anchor, method, owner] of [
    [crystal, "reference.cr", "@type.instance_vars.map(&.name).sort", "name", "MetaVar"],
    [crystal, "struct.cr", "@type.instance_vars.map(&.name).sort", "name", "MetaVar"],
    [crystal, "xml/builder.cr", "{{@def.name.stringify}}", "name", "Def"],
    [crystal, "json/serialization.cr", "ivar.type.nilable?", "nilable?", "TypeNode"],
    [crystal, "yaml/serialization.cr", "ivar.type.nilable?", "nilable?", "TypeNode"],
    [ameba, "ameba/config/rule_config.cr", "ivar.annotation(::Ameba::Config::RuleConfig::Property)", "annotation", "MetaVar"],
    [ameba, "ameba/json_schema/rule.cr", "@type.instance_vars.select(&.annotation", "annotation", "MetaVar"],
    [ameba, "ameba/json_schema/rule.cr", "properties.reject(&.annotation", "annotation", "MetaVar"],
    [ameba, "ameba/json_schema/rule.cr", "ivar.annotation(::Ameba::Config::RuleConfig::Property)", "annotation", "MetaVar"]
  ]) {
    const source = pathToFileURL(join(root, "src", file));
    const text = readFileSync(source, "utf8");
    const at = text.indexOf(anchor);
    assert.ok(at >= 0, file + " " + anchor);
    const offset = at + anchor.indexOf(method);
    const prefix = text.slice(0, offset).split("\n");
    const line = prefix.length - 1;
    const character = prefix.at(-1).length;
    const uri = source.href;
    const query = (feature, delta = 1) => send("textDocument/" + feature, {
      textDocument: { uri }, position: { line, character: character + delta }
    });
    send("textDocument/didOpen", { textDocument: { uri, text, version: 1 } });
    const hits = query("definition");
    assert.equal(hits.length, 1, file + " " + anchor);
    assert.equal(hits[0].uri, api.href);
    assert.equal(selected(lines, hits[0].range), method);
    const { start } = hits[0].range;
    const signature = lines[start.line].slice(start.character);
    const header = lines.slice(0, start.line).findLast(line => /^  (abstract )?class /.test(line));
    assert.ok(header.includes("class " + owner + " "), header);
    assert.ok(query("hover").contents.value.includes("def " + method));
    send("textDocument/didChange", { textDocument: { uri, version: 2 }, contentChanges: [
      { text: text.slice(0, offset) + text.slice(offset + method.length) }
    ] });
    const item = query("completion", 0).find(item => item.label === method);
    assert.equal(item?.detail, `Crystal::Macros::${owner}#${signature}`, file + " " + anchor);
    assert.equal(item.textEdit.newText, method);
    assert.deepEqual(item.textEdit.range, { start: { line, character }, end: { line, character } });
    send("textDocument/didClose", { textDocument: { uri } });
  }
});
