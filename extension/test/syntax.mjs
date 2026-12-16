import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import test from "node:test";

const root = new URL("../", import.meta.url);
const json = path => JSON.parse(readFileSync(new URL(path, root), "utf8"));
const { contributes } = json("package.json");

test("language grammars are self-contained", () => {
  for (const { id } of contributes.languages) {
    const syntax = contributes.grammars.find(g => g.language === id);
    assert.equal(json(syntax.path).scopeName, syntax.scopeName);
  }
  assert.equal(contributes.snippets, undefined);
  assert.equal(contributes.commands, undefined);
});

// Optional test dependencies only. From the project root:
// npm install --prefix target/grammar-tests --no-save vscode-textmate vscode-oniguruma
// NODE_PATH="$PWD/target/grammar-tests/node_modules" node --test extension/test/syntax.mjs
// VSCODE_APP may point to the installed resources/app directory for real host grammars.
const require = createRequire(import.meta.url);
let registry;
try {
  const tm = require("vscode-textmate");
  const onig = require("vscode-oniguruma");
  await onig.loadWASM(readFileSync(require.resolve("vscode-oniguruma/release/onig.wasm")));
  const hosts = {
    "text.html.basic": "html/syntaxes/html.tmLanguage.json",
    "text.html.markdown": "markdown-basics/syntaxes/markdown.tmLanguage.json",
    "source.js": "javascript/syntaxes/JavaScript.tmLanguage.json",
    "source.css": "css/syntaxes/css.tmLanguage.json"
  };
  registry = new tm.Registry({
    onigLib: Promise.resolve({
      createOnigScanner: patterns => new onig.OnigScanner(patterns),
      createOnigString: text => new onig.OnigString(text)
    }),
    getInjections: id => contributes.grammars.filter(g => g.injectTo?.includes(id)).map(g => g.scopeName),
    async loadGrammar(id) {
      const entry = contributes.grammars.find(g => g.scopeName === id);
      if (entry) return json(entry.path);
      if (!hosts[id]) return null;
      if (!process.env.VSCODE_APP) return { scopeName: id, patterns: [] };
      const file = join(process.env.VSCODE_APP, "extensions", hosts[id]);
      return tm.parseRawGrammar(readFileSync(file, "utf8"), file);
    }
  });
} catch (error) {
  if (error.code !== "MODULE_NOT_FOUND") throw error;
}

const options = { skip: !registry && "Install optional syntax test dependencies as described in this file" };

async function tokenize(id, lines) {
  const grammar = await registry.loadGrammar(id);
  let state = null;
  const stamps = lines.map(line => {
    const result = grammar.tokenizeLine(line, state);
    state = result.ruleStack;
    return result.tokens;
  });
  return (line, word, expected, present = true) => {
    const column = lines[line].indexOf(word);
    const token = stamps[line].find(t => column >= t.startIndex && column < t.endIndex);
    assert.ok(token, word + " on " + lines[line]);
    assert.equal(token.scopes.includes(expected), present, word + " in " + token.scopes.join(" "));
  };
}

test("Crystal tokenizes definitions, macros, annotations and numeric suffixes", options, async () => {
  const check = await tokenize("source.crystal", [
    "@[Deprecated(\"old\")]", "class Box(T)", "  def self.found?(key : String)",
    "    @store[key] = 0xFF_u8 # retained", "  end", "end",
    "macro emit(name)", "{% if flag?(:debug) %}", "{{ @type.name }}", "{% end %}", "end"
  ]);
  check(0, "Deprecated", "meta.annotation.crystal");
  check(1, "Box", "entity.name.type.crystal");
  check(2, "found", "entity.name.function.crystal");
  check(2, "key", "variable.parameter.crystal");
  check(3, "@store", "variable.other.instance.crystal");
  check(3, "u8", "constant.numeric.crystal");
  check(3, "retained", "comment.line.number-sign.crystal");
  check(6, "emit", "entity.name.function.crystal");
  check(7, "flag?", "meta.macro.control.crystal");
  check(7, ":debug", "constant.other.symbol.crystal");
  check(8, "@type", "meta.macro.expression.crystal");
  check(8, "name", "entity.name.function.call.crystal");
});

test("Crystal distinguishes interpolation, raw literals, regex, division and indented heredocs", options, async () => {
  const check = await tokenize("source.crystal", [
    'text = "hi #{ {x: person.name}[:x] }!"', "raw = %q{a {b} #{person}}",
    "re = /[a-z]+#{suffix}/im", "half = size / 2", "re = %r{a{1,3}}i",
    "sql = <<-SQL", "  values (#{value})", "  SQL",
    "verbatim = <<-'RAW'", "#{value}", "RAW", "return true"
  ]);
  check(0, "person", "meta.interpolation.crystal");
  check(0, "!", "string.quoted.double.crystal");
  check(1, "person", "meta.interpolation.crystal", false);
  check(1, "person", "string.quoted.other.raw.crystal");
  check(2, "a-z", "string.regexp.crystal");
  check(2, "suffix", "meta.interpolation.crystal");
  check(3, "/", "keyword.operator.crystal");
  check(4, "1,3", "string.regexp.crystal");
  check(6, "value}", "meta.interpolation.crystal");
  check(9, "value", "string.unquoted.heredoc.raw.crystal");
  check(9, "value", "meta.interpolation.crystal", false);
  check(11, "return", "keyword.control.crystal");
});

test("ECR stops even a broken Crystal literal at the template boundary", options, async () => {
  const check = await tokenize("text.html.uvite-ecr", [
    '<a href="<%= path.url %>"><%- if ready? -%>', '<%= "oops %>outside</a>',
    "<%# hidden %> <%%= escaped %>", "<% if ok # comment %><%= user.name %>"
  ]);
  check(0, "url", "entity.name.function.call.crystal");
  check(0, "if", "keyword.control.crystal");
  check(1, "oops", "string.quoted.double.crystal");
  check(1, "outside", "meta.embedded.crystal", false);
  check(2, "hidden", "comment.block.ecr");
  check(2, "escaped", "constant.character.escape.ecr");
  check(3, "comment", "comment.line.number-sign.crystal");
  check(3, "name", "entity.name.function.call.crystal");
});

test("Slang distinguishes classes, attributes, inline output, interpolation and blocks", options, async () => {
  const check = await tokenize("source.slang", [
    'a.button#login href="/sign-in" = user.name', "  - if ready?", "    p Hi #{user.email}",
    "javascript:", "  alert(1)", "h1 Title", "/ hidden", "  span note", "p Visible"
  ]);
  check(0, "button", "entity.other.attribute-name.class.slang");
  check(0, "login", "entity.other.attribute-name.id.slang");
  check(0, "href", "entity.other.attribute-name.slang");
  check(0, "name", "entity.name.function.call.crystal");
  check(1, "if", "keyword.control.crystal");
  check(2, "email", "entity.name.function.call.crystal");
  check(4, "alert", "meta.embedded.block.javascript");
  check(5, "h1", "entity.name.tag.slang");
  check(7, "note", "comment.block.slang");
  check(8, "Visible", "comment.block.slang", false);
});

test("Markdown highlights cr and crystal fences without claiming other languages", options, async () => {
  const check = await tokenize("text.html.markdown", [
    "```cr", "class Example", "```", "~~~crystal", "def hello", "~~~",
    "```crisp", "def goodbye", "```", "```cr", 'puts "unfinished', "```", "plain text"
  ]);
  check(1, "Example", "entity.name.type.crystal");
  check(4, "hello", "entity.name.function.crystal");
  check(7, "goodbye", "meta.embedded.block.crystal", false);
  check(12, "plain", "meta.embedded.block.crystal", false);
});
