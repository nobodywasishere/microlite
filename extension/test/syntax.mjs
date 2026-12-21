import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import test from "node:test";

const root = new URL("../", import.meta.url);
const json = path => JSON.parse(readFileSync(new URL(path, root), "utf8"));
const { contributes } = json("package.json");

test("Enter is opt-in and only binds a plain Crystal caret", () => {
  assert.equal(contributes.configuration.properties["microlite.autoEnd"].default, false);
  const [binding] = contributes.keybindings.filter(b => b.key === "enter");
  assert.equal(binding.command, "microlite.enter");
  for (const guard of ["config.microlite.autoEnd", "editorTextFocus", "editorLangId == crystal",
    "!editorReadonly", "!editorHasSelection", "!editorHasMultipleSelections", "!suggestWidgetVisible",
    "!inlineSuggestionVisible", "!inSnippetMode"]) {
    assert.ok(binding.when.split(" && ").includes(guard), guard);
  }
});

const languageConfig = id => json(contributes.languages.find(lang => lang.id === id).configuration);

test("comment commands use each file's own delimiters", () => {
  assert.deepEqual(languageConfig("crystal").comments, { lineComment: "#" });
  assert.deepEqual(languageConfig("html.ecr").comments, { blockComment: ["<%#", "%>"] });
  assert.deepEqual(languageConfig("slang").comments, { lineComment: "/" });
});

test("native pairing keeps brackets, guards quotes and surrounds selections", () => {
  for (const id of ["crystal", "html.ecr", "slang"]) {
    const config = languageConfig(id);
    const pairs = config.autoClosingPairs ?? config.brackets;
    for (const [open, close] of ["()", "[]", "{}"]) {
      assert.ok(pairs.some(pair => pair[0] === open && pair[1] === close), id + open);
    }
    for (const quote of ["'", '"']) {
      const pair = pairs.find(p => p.open === quote);
      assert.equal(pair.close, quote);
      assert.deepEqual(pair.notIn, ["string", "comment"]);
    }
    assert.ok(!pairs.some(pair => (pair.open ?? pair[0]) === "|"));
  }
  const crystal = languageConfig("crystal");
  assert.deepEqual(crystal.surroundingPairs.map(p => p.join("")).sort(),
    ["()", "[]", "{}", '""', "''", "||"].sort());
});

test("only the ECR opener inserts a template closer", () => {
  const pairs = languageConfig("html.ecr").autoClosingPairs;
  const delimiters = pairs.filter(p => /[<%]/.test(p.open ?? p[0]));
  assert.deepEqual(delimiters, [["<%", "%>"]]);
});

test("Crystal words retain sigils and method suffixes without swallowing operators", () => {
  const separators = contributes.configurationDefaults["[crystal]"]["editor.wordSeparators"];
  for (const ch of "@!?:") assert.ok(!separators.includes(ch), ch);
  for (const ch of ".=|()") assert.ok(separators.includes(ch), ch);
  const words = new RegExp(languageConfig("crystal").wordPattern, "g");
  for (const [source, expected] of [
    ["@name @@pool _private :symbol", ["@name", "@@pool", "_private", ":symbol"]],
    ["Foo::Bar::Baz.new.empty?", ["Foo", "Bar", "Baz", "new", "empty?"]],
    ["# See `Comparable#<=>` and `#[]?`", ["See", "Comparable", "<=>", "and", "[]?"]],
    ["a <=> b", ["a", "b"]],
    ["π.保存! :café?", ["π", "保存!", ":café?"]],
    ["x!=y ? save! : nil", ["x", "y", "save!", "nil"]],
    ["3.14_f64 0xAB_u32 1..2", ["3.14_f64", "0xAB_u32", "1", "2"]]
  ]) assert.deepEqual(source.match(words), expected, source);
});

test("Crystal indents declarations, expressions, blocks and branches", () => {
  const rules = languageConfig("crystal").indentationRules;
  const increase = new RegExp(rules.increaseIndentPattern);
  const decrease = new RegExp(rules.decreaseIndentPattern);
  for (const line of [
    "class Item", "abstract class Base", "private abstract struct Value", "module JSON",
    "enum State", "annotation Tag", "lib LibC", "union Data", "macro wrap(name)",
    "  protected def run", "private def self.call(a : Int32)", "if ready?", "unless(ok)",
    "until finished?", "while running", "case value", "select", "begin", "out = case x",
    "@value = if found", "records.each do |key, value| # comment", 'spawn("job") do',
    "items.map { |item|", "result = [", "method(", "hash = {"
  ]) {
    assert.ok(increase.test(line), line);
    assert.ok(!decrease.test(line), line);
  }
  for (const line of ["else", "elsif done?", "when .red?", "in Type", "rescue ex : Error", "ensure"]) {
    assert.ok(increase.test("  " + line) && decrease.test("  " + line), line);
  }
  for (const line of ["end", "  end # if", "\tend.map", "end)", "}", "  ]", ")"]) {
    assert.ok(!increase.test(line) && decrease.test(line), line);
  }
  for (const line of [
    "return if done", "ok unless bad", "if? value", "value.class", "abstract def foo",
    "fun puts(str : UInt8*) : Int32", "def run; end", "if ok then run end # done",
    "elsewhere", "end_of_day", "index", "in", "initialize", "include Foo", "when?",
    "do_work", "# items.each do", 'x = " do"', 'puts "end"', ":end"
  ]) assert.ok(!increase.test(line) && !decrease.test(line), line);
});

test("language grammars are self-contained", () => {
  for (const { id } of contributes.languages) {
    const syntax = contributes.grammars.find(g => g.language === id);
    assert.equal(json(syntax.path).scopeName, syntax.scopeName);
  }
  assert.equal(contributes.snippets, undefined);
  assert.deepEqual(contributes.commands.map(c => c.command), ["microlite.allowMacroGenerators", "microlite.selectEntrypoint"]);
});

// All four grammars come from crystal-lang-tools/vscode-crystal-lang@a1c667147fdb818181df34f0ecaf6e5a716f2a2b
// (0.10.0-alpha15). Upstream SHA-256: crystal.json 90d15d6d…, ecr.json 42e00415…, slang.json e8c64548….
// Crystal and ECR rules that Microlite changed carry a "Microlite:" comment. Slang renames one attribute scope.
test("grammars keep upstream scope names and record their upstream source", () => {
  const scopes = Object.fromEntries(contributes.grammars.map(g => [g.path, g.scopeName]));
  assert.deepEqual(scopes, {
    "./crystal.tmLanguage.json": "source.crystal",
    "./ecr.tmLanguage.json": "text.html.ecr",
    "./slang.tmLanguage.json": "text.slang",
    "./markdown.tmLanguage.json": "source.markdown.crystal.codeblock"
  });
  for (const path of ["crystal.tmLanguage.json", "ecr.tmLanguage.json"]) {
    assert.ok(json(path).information_for_contributors.some(line => line.includes("a1c667147fdb818181df34f0ecaf6e5a716f2a2b")), path);
  }
  const markdown = readFileSync(new URL("markdown.tmLanguage.json", root));
  assert.equal(createHash("sha256").update(markdown).digest("hex"),
    "8e48bcee686d9816ec32e40b7efedce0dbb8712faee441d751e0b3349b2fe1eb", "Markdown fences stay unmodified");
});

// Optional test dependencies only. From the project root:
// npm install --prefix target/grammar-tests --no-save vscode-textmate vscode-oniguruma
// NODE_PATH="$PWD/target/grammar-tests/node_modules" node --test extension/test/syntax.mjs
// VSCODE_APP may point to the installed resources/app directory for real host grammars.
const require = createRequire(import.meta.url);
// VS Code starts each window with an empty registry. Tests that depend on which
// grammars load must call newRegistry(), since `registry` is shared and warm.
let registry, newRegistry;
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
  newRegistry = () => new tm.Registry({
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
  registry = newRegistry();
} catch (error) {
  if (error.code !== "MODULE_NOT_FOUND") throw error;
}

const options = { skip: !registry && "Install optional syntax test dependencies as described in this file" };

async function tokenize(id, lines, from = registry) {
  const grammar = await from.loadGrammar(id);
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

test("Crystal class, method, parameter, and variable scopes match the upstream grammar", options, async () => {
  const check = await tokenize("source.crystal", [
    "module App", "  class Store(T) < Base", '    def self.fetch?(key : Int32, fallback = "none")',
    "      result = @records[key] || nil", "      return :missing unless @@cache.has_key?(key)",
    "    end", "  end", "end", "lib LibC", "  type Size = UInt64", "end"
  ]);
  check(0, "App", "entity.name.type.module.crystal");
  check(1, "Store", "entity.name.type.class.crystal");
  check(1, "T", "support.class.other.type-param.crystal");
  check(1, "Base", "entity.other.inherited-class.crystal");
  check(2, "def", "keyword.control.def.crystal");
  check(2, "fetch?", "entity.name.function.crystal");
  check(2, "key", "variable.parameter.function.crystal");
  check(2, "fallback", "variable.parameter.function.crystal");
  check(2, "Int32", "support.class.crystal");
  check(2, "none", "string.quoted.double.interpolated.crystal");
  check(3, "@records", "variable.other.readwrite.instance.crystal");
  check(3, "nil", "constant.language.nil.crystal");
  check(4, "return", "keyword.control.primary.crystal");
  check(4, ":missing", "constant.other.symbol.crystal");
  check(4, "@@cache", "variable.other.readwrite.class.crystal");
  check(4, "has_key?", "entity.name.function.crystal");
  check(8, "LibC", "entity.name.type.lib.crystal");
  check(9, "Size", "entity.name.lib.type.crystal");
});

test("Crystal macro delimiters, symbol arguments, numbers and comments retain upstream scopes", options, async () => {
  const check = await tokenize("source.crystal", [
    "macro emit(name)", "{% if flag?(:debug) %}", "  {{ @type.name }} = %tmp{index}",
    "{% end %}", "end", "delegate :size, to: @items",
    "case action", "when :load", "  yield :cached", "end",
    "value = 0xFF_u8 + 42_i32 + 3.14e-7_f64 # retained"
  ]);
  check(0, "emit", "entity.name.function.crystal");
  check(1, "{%", "keyword.operator.macro.crystal");
  check(1, "flag?", "entity.name.function.crystal");
  check(1, ":debug", "constant.other.symbol.crystal");
  check(2, "{{", "keyword.operator.macro.crystal");
  check(2, "@type", "variable.other.readwrite.instance.crystal");
  check(2, "%tmp", "variable.other.readwrite.fresh.crystal");
  check(5, "delegate", "support.function.kernel.crystal");
  check(5, ":size", "constant.other.symbol.crystal");
  check(7, "when", "keyword.control.crystal");
  check(8, "yield", "keyword.control.primary.crystal");
  check(10, "u8", "constant.numeric.integer.hexadecimal.crystal");
  check(10, "i32", "constant.numeric.integer.decimal.crystal");
  check(10, "f64", "constant.numeric.float.crystal");
  check(10, "retained", "comment.line.number-sign.crystal");
});

test("Crystal distinguishes interpolation, raw literals, regex, division and indented heredocs", options, async () => {
  const check = await tokenize("source.crystal", [
    'text = "hi #{ {x: person.name}[:x] }!"', "raw = %q{a {b} #{person}}",
    "re = /[a-z]+#{suffix}/im", "half = size / 2", "re = %r{a{1,3}}i",
    "text = <<-TEXT", "  values (#{value})", "  TEXT",
    "verbatim = <<-'RAW'", "#{value}", "RAW", "return true",
    '"\\u{41 1F600} \\xA0 \\077 \\#{literal} #{ "nested #{inner}" }"'
  ]);
  check(0, "person", "meta.embedded.line.crystal");
  check(0, "!", "string.quoted.double.interpolated.crystal");
  check(1, "person", "meta.embedded.line.crystal", false);
  check(1, "person", "string.quoted.other.literal.lower.crystal");
  check(2, "a-z", "string.regexp.character-class.crystal");
  check(2, "suffix", "meta.embedded.line.crystal");
  check(3, "/", "keyword.operator.arithmetic.crystal");
  check(4, "1,3", "string.regexp.arbitrary-repetition.crystal");
  check(6, "value}", "meta.embedded.line.crystal");
  check(7, "TEXT", "punctuation.definition.string.end.crystal");
  check(9, "value", "string.unquoted.heredoc.crystal");
  check(9, "value", "meta.embedded.line.crystal", false);
  check(11, "return", "keyword.control.primary.crystal");
  for (const text of ["1F600", "xA0", "077"]) check(12, text, "constant.character.escape.crystal");
  check(12, "literal", "meta.embedded.line.crystal", false);
  check(12, "inner", "meta.embedded.line.crystal");
});

test("all percent delimiters distinguish commands, raw strings, arrays and regex", options, async () => {
  for (const [open, close] of ["()", "[]", "{}", "<>", "||"]) {
    const nested = open === "|" ? "" : open + "nested" + close;
    const check = await tokenize("source.crystal", [
      "%Q" + open + nested + "#{who}" + close,
      "%q" + open + nested + "\\n #{raw}" + close,
      "%x" + open + "echo #{name}" + close,
      "%w" + open + "two\\ words \\n \\" + close + " more" + close,
      "%i" + open + "one #{literal} two" + close,
      "%r" + open + nested + "#{path}" + close + "ix",
      "%" + open + nested + "#{value}" + close,
      "return true"
    ]);
    check(0, "who", "meta.embedded.line.crystal");
    check(1, "\\n", "constant.character.escape.crystal", false);
    check(1, "raw", "meta.embedded.line.crystal", false);
    check(2, "echo", "string.interpolated.crystal");
    check(2, "name", "meta.embedded.line.crystal");
    check(3, "\\n", "constant.character.escape.crystal", false);
    check(3, "more", "string.quoted.other.literal.lower.crystal");
    check(4, "literal", "meta.embedded.line.crystal", false);
    check(5, "path", "meta.embedded.line.crystal");
    check(5, "ix", "string.regexp.mod-r.crystal");
    // Bare %|...| is not recognized by the upstream grammar. %Q|...| is covered above.
    if (open !== "|") check(6, "value", "meta.embedded.line.crystal");
    check(7, "return", "keyword.control.primary.crystal");
  }
});

test("operator definitions, blocks and named tuples retain their own scopes", options, async () => {
  const check = await tokenize("source.crystal", [
    "def [](index : Int32)", "  @items[index]", "end",
    "def `(command : String)", "  command", "end",
    "list.map { |item| item.probe(1) }", "user = build({id: 1, active: true})"
  ]);
  check(0, "[]", "entity.name.function.crystal");
  check(0, "index", "variable.parameter.function.crystal");
  check(1, "@items", "variable.other.readwrite.instance.crystal");
  check(3, "`", "entity.name.function.crystal");
  check(4, "command", "string.interpolated.crystal", false);
  check(6, "item", "variable.other.block.crystal");
  check(6, "probe", "entity.name.function.crystal");
  check(7, "id", "constant.other.symbol.crystal.19syntax");
  check(7, "true", "constant.language.boolean.crystal");
});

test("multiline regex and division stay distinct throughout a large document", options, async () => {
  const body = ["re = /", "  foo.*", "/im", "x = 24 // 3", "y = 24 / 3", "return :ok"];
  const lines = Array.from({ length: 200 }, () => body).flat();
  const check = await tokenize("source.crystal", lines);
  for (let line = 0; line < lines.length; line += body.length) {
    check(line + 1, "foo", "string.regexp.classic.crystal");
    check(line + 3, "//", "keyword.operator.arithmetic.crystal");
    check(line + 4, "/", "keyword.operator.arithmetic.crystal");
    check(line + 5, "return", "keyword.control.primary.crystal");
  }
});

test("Crystal pseudo-methods, metaclasses and verbatim match the tree-sitter grammar", options, async () => {
  const check = await tokenize("source.crystal", [
    "io.write Slice.new(pointerof(byte), sizeof(Int32))", "x = typeof(yield(value))",
    "def cast(t : T.class) forall T", "value.class", "y = alignof(Int64) + instance_alignof(Foo)",
    "{% verbatim do %}", "verbatim = 1"
  ]);
  check(0, "pointerof", "keyword.control.pseudo-method.crystal");
  check(0, "sizeof", "keyword.control.pseudo-method.crystal");
  check(1, "typeof", "keyword.control.pseudo-method.crystal");
  check(1, "yield", "keyword.control.primary.crystal");
  check(2, "class", "keyword.control.crystal");
  check(3, "class", "keyword.control.crystal", false);
  check(4, "alignof", "keyword.control.pseudo-method.crystal");
  check(4, "instance_alignof", "keyword.control.pseudo-method.crystal");
  check(5, "verbatim", "keyword.control.crystal");
  check(6, "verbatim", "keyword.control.crystal", false);
});

test("heredoc bodies start on the next line and end only at a terminator alone on its line", options, async () => {
  const check = await tokenize("source.crystal", [
    "count = db.query_one(<<-SQL, as: Int64) == 1", "  SELECT count(*) FROM SQL_TABLE -- SQL", "  SQL",
    "html = <<-HTML", "  #{if ready", "      label", "    end}", "  HTML", "done = true",
    "raw = <<-'RAW'", "  #{value} \\n", "  RAW", "return :ok"
  ]);
  check(0, "<<-SQL", "punctuation.definition.string.begin.crystal");
  check(0, "Int64", "support.class.crystal");
  check(0, "Int64", "string.unquoted.embedded.sql.crystal", false);
  check(1, "SELECT", "string.unquoted.embedded.sql.crystal");
  check(1, "-- SQL", "string.unquoted.embedded.sql.crystal");
  check(2, "SQL", "punctuation.definition.string.end.crystal");
  check(4, "if", "keyword.control.crystal");
  check(6, "end", "keyword.control.crystal");
  check(7, "HTML", "punctuation.definition.string.end.crystal");
  check(8, "true", "constant.language.boolean.crystal");
  check(10, "value", "string.unquoted.heredoc.crystal");
  check(10, "value", "variable.other.crystal", false);
  check(12, "return", "keyword.control.primary.crystal");
});

test("ECR stops even a broken Crystal literal at the template boundary", options, async () => {
  const check = await tokenize("text.html.ecr", [
    '<a href="<%= path.url() %>"><%- if ready? -%>', '<%= "oops %>outside</a>',
    "<%# hidden %> <%%= escaped %>", "<% if ok # comment %><%= user.name() %>"
  ]);
  check(0, "url", "source.crystal.embedded.ecr");
  check(0, "url", "entity.name.function.crystal");
  check(0, "if", "keyword.control.crystal");
  check(1, "oops", "string.quoted.double.interpolated.crystal");
  check(1, "outside", "source.crystal.embedded.ecr", false);
  check(2, "hidden", "comment.block.ecr");
  check(2, "escaped", "constant.character.escape.ecr");
  check(3, "comment", "comment.line.number-sign.crystal");
  check(3, "name", "entity.name.function.crystal");
});

test("ECR tags follow the Crystal ECR lexer", options, async () => {
  const check = await tokenize("text.html.ecr", [
    "<%-= trimmed -%> <%-% literal %> <%-# note -%>", "<% if ready", "     label", "   end %><p>after</p>"
  ]);
  check(0, "<%-=", "punctuation.section.embedded.begin.ecr");
  check(0, "trimmed", "source.crystal.embedded.ecr");
  check(0, "literal", "constant.character.escape.ecr");
  check(0, "literal", "source.crystal.embedded.ecr", false);
  check(0, "note", "comment.block.ecr");
  check(1, "if", "keyword.control.crystal");
  check(3, "end", "keyword.control.crystal");
  check(3, "after", "source.crystal.embedded.ecr", false);
});

test("ECR and Slang highlight Crystal in a new window before any Crystal file opens", options, async () => {
  const ecr = await tokenize("text.html.ecr",
    ["<% answers.each do |ans| %>", "<%= ans.url %>"], newRegistry());
  ecr(0, "do", "keyword.control.start-block.crystal");
  ecr(0, "ans|", "variable.other.block.crystal");
  const slang = await tokenize("text.slang", ["- if ready?", "  = title"], newRegistry());
  slang(0, "if", "keyword.control.crystal");
});

test("Slang distinguishes classes, attributes, inline output, interpolation and blocks", options, async () => {
  const check = await tokenize("text.slang", [
    'a.button#login href="/sign-in" = user.name()', "  - if ready?", "    p Hi #{user.email()}",
    "javascript:", "  alert(1)", "h1 Title", "/ hidden", "  span note", "p Visible"
  ]);
  check(0, "button", "entity.other.attribute-name.html");
  check(0, "login", "entity.other.attribute-name.html");
  check(0, "href", "entity.other.attribute-name.slang");
  check(0, "name", "source.crystal.embedded.slang");
  check(0, "name", "entity.name.function.crystal");
  check(1, "if", "keyword.control.crystal");
  check(2, "email", "source.crystal.embedded.html");
  check(2, "email", "entity.name.function.crystal");
  check(4, "alert", "source.js.filter.slang");
  check(5, "h1", "entity.name.tag.slang");
  check(7, "note", "comment.block.slang");
  check(8, "Visible", "comment.block.slang", false);
});

test("Markdown highlights cr and crystal fences without claiming other languages", options, async () => {
  const check = await tokenize("text.html.markdown", [
    "```cr", "class Example", "```", "~~~crystal", "def hello", "~~~",
    "```crisp", "def goodbye", "```", "```cr", 'puts "unfinished', "```", "plain text"
  ]);
  check(1, "Example", "entity.name.type.class.crystal");
  check(4, "hello", "entity.name.function.crystal");
  check(7, "goodbye", "meta.embedded.block.crystal", false);
  check(12, "plain", "meta.embedded.block.crystal", false);
});

test("the upstream tokenizer scans the bundled SDK without new unterminated scopes", options, async t => {
  const grammar = await registry.loadGrammar("source.crystal");
  const sdk = new URL("stdlib/", root);
  const files = readFileSync(new URL("index.txt", sdk), "utf8").split(/\r?\n/).filter(Boolean);
  assert.ok(files.length);
  let count = 0;
  for (const file of files) {
    let state = null;
    const lines = readFileSync(new URL(file, sdk), "utf8").split(/\r?\n/);
    for (const line of lines) {
      state = grammar.tokenizeLine(line, state).ruleStack;
      count++;
    }
    // The upstream grammar keeps the playground's <<-CRYSTAL heredoc open.
    if (file === "compiler/crystal/tools/playground/server.cr" && state.depth === 2) {
      assert.equal(grammar.tokenizeLine("", state).tokens[0].scopes.at(-1), "text.crystal.embedded.crystal");
      t.diagnostic(file + " finishes inside its embedded Crystal scope");
    } else {
      assert.equal(state.depth, 1, file + " ends inside " + state);
    }
  }
  t.diagnostic(files.length + " SDK files, " + count + " lines");
});
