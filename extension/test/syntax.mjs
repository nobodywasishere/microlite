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


test("Crystal type declarations bind generic parameters and distinguish superclass names", options, async () => {
  const check = await tokenize("source.crystal", [
    "abstract class ::Pkg::Box(Element, *Rest) < ::Base(Element)",
    "module Foo(T)", "struct Point", "enum Flags : UInt8", "annotation Marker",
    "alias Maybe = String?", "lib LibC", "union Value", "type Handle = Void*"
  ]);
  for (const [i, name] of ["Box", "Foo", "Point", "Flags", "Marker", "Maybe", "LibC", "Value", "Handle"].entries()) {
    check(i, name, "entity.name.type.crystal");
  }
  check(0, "Element", "entity.name.type.parameter.crystal");
  check(0, "Rest", "entity.name.type.parameter.crystal");
  check(0, "Base", "entity.other.inherited-class.crystal");
  check(5, "String", "entity.name.type.crystal", false);
});

test("Crystal signatures separate bindings from nested expressions and method bodies", options, async () => {
  const check = await tokenize("source.crystal", [
    "private def ::App::Box.value=(",
    "  @[Mark] from @source : T, @@options, *args,",
    '  plain = load(first, "more", {left, right}), **kwargs, &block : T -> U',
    ") : U forall T, U", "  use(plain, args)", "end",
    "macro generate(%temp, flag?, &)", "abstract def self.present?(item : String)",
    "def broken(x = call(", "def recovered", "  work(name)", "end",
    "callback = ->(left : T, right : U) { add(left, right) }"
  ]);
  check(0, "Box", "support.type.crystal");
  check(0, "=", "entity.name.function.crystal");
  for (const arg of ["from", "@source", "@@options", "args"]) check(1, arg, "variable.parameter.crystal");
  for (const arg of ["plain", "kwargs", "block"]) check(2, arg, "variable.parameter.crystal");
  for (const word of ["load", "first", "right"]) check(2, word, "variable.parameter.crystal", false);
  check(2, "more", "string.quoted.double.crystal");
  check(3, "T", "entity.name.type.parameter.crystal");
  check(4, "args", "variable.parameter.crystal", false);
  check(6, "%temp", "variable.parameter.crystal");
  check(6, "?", "variable.parameter.crystal");
  check(7, "self", "variable.language.crystal");
  check(7, "present?", "entity.name.function.crystal");
  check(9, "recovered", "entity.name.function.crystal");
  check(10, "name", "meta.parameters.crystal", false);
  check(12, "left", "meta.parameters.crystal");
  check(12, "right", "variable.parameter.crystal");
  check(12, "add", "meta.parameters.crystal", false);
});

test("Crystal operator methods and external functions retain declaration scopes", options, async () => {
  const operators = ["[]", "[]?", "[]=", "<=>", "===", "=~", "!~", "//", "&**", "&+", ">>", "`"];
  const ops = await tokenize("source.crystal", operators.map(op => "def " + op + "(other)"));
  for (const [i, op] of operators.entries()) {
    ops(i, op.at(-1), "entity.name.function.crystal");
    ops(i, "other", "variable.parameter.crystal");
  }
  const check = await tokenize("source.crystal", [
    "fun print = printf(format : UInt8*, ...) : Int32",
    'fun WinApi = "external-symbol"', "  (Int32, fn : (Int32, Void*) -> Void) : Void",
    "fun main(argc : Int32, argv : UInt8**) : Int32"
  ]);
  check(0, "print", "entity.name.function.crystal");
  check(0, "printf", "entity.name.function.external.crystal");
  check(0, "format", "variable.parameter.crystal");
  check(1, "WinApi", "entity.name.function.crystal");
  check(1, "external", "string.quoted.double.crystal");
  check(2, "Int32", "variable.parameter.crystal", false);
  check(2, "fn", "variable.parameter.crystal");
  check(3, "argv", "variable.parameter.crystal");
});

test("Crystal separates character, Unicode, continued and literal escapes", options, async () => {
  const check = await tokenize("source.crystal", [
    '"\\u{41 1F600} \\xA0 \\077 \\#{literal} #{ "nested #{inner}" }"',
    "'\\u{1F600}' '\\q' '\\n'", '"\\xA \\u{oops}"', '"line\\', 'two"', 'return 1'
  ]);
  for (const text of ["1F600", "xA0", "077"]) check(0, text, "constant.character.escape.crystal");
  check(0, "literal", "meta.interpolation.crystal", false);
  check(0, "inner", "meta.interpolation.crystal");
  check(1, "1F600", "constant.character.escape.crystal");
  check(1, "q", "invalid.illegal.escape.crystal");
  check(1, "\\n", "constant.character.escape.crystal");
  check(2, "\\x", "invalid.illegal.escape.crystal");
  check(2, "\\u", "invalid.illegal.escape.crystal");
  check(3, "\\", "constant.character.escape.crystal");
  check(4, "two", "string.quoted.double.crystal");
  check(5, "return", "keyword.control.crystal");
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
    check(0, "who", "meta.interpolation.crystal");
    check(1, "\\n", "constant.character.escape.crystal", false);
    check(1, "raw", "meta.interpolation.crystal", false);
    check(2, "echo", "string.interpolated.command.crystal");
    check(2, "name", "meta.interpolation.crystal");
    check(3, "\\ ", "constant.character.escape.crystal");
    check(3, "\\n", "constant.character.escape.crystal", false);
    check(3, "more", "meta.array.crystal");
    check(4, "literal", "meta.interpolation.crystal", false);
    check(5, "path", "meta.interpolation.crystal");
    check(5, "ix", "storage.modifier.regexp.crystal");
    check(6, "value", "meta.interpolation.crystal");
    check(7, "return", "keyword.control.crystal");
  }
});

test("regex modifiers, POSIX classes, interpolation and division stay separate", options, async () => {
  const check = await tokenize("source.crystal", [
    "pattern = / ^[[:alpha:]#{letters}]+\\s{2,4} $ /imx",
    "empty = //", "size // 2", "value / divisor / 2", "match /foo\\/bar/i",
    "re = /", "  abc.*", "/x", "return 1"
  ]);
  check(0, "alpha", "constant.other.character-class.regexp.crystal");
  check(0, "letters", "meta.interpolation.crystal");
  check(0, "\\s", "constant.character.escape.crystal");
  check(0, "2,4", "keyword.operator.quantifier.regexp.crystal");
  check(0, "imx", "storage.modifier.regexp.crystal");
  check(1, "//", "string.regexp.crystal");
  check(2, "//", "string.regexp.crystal", false);
  check(3, "divisor", "string.regexp.crystal", false);
  check(4, "bar", "string.regexp.crystal");
  check(6, "abc", "string.regexp.crystal");
  check(7, "x", "storage.modifier.regexp.crystal");
  check(8, "return", "keyword.control.crystal");
});

test("heredoc header expressions, exact terminators and quoted Unicode tags", options, async () => {
  const check = await tokenize("source.crystal", [
    "query(<<-SQL, true) # here", "  #{text}", "  SQL extra", "  SQL",
    "raw = <<-'9🪨.raw'", "  #{text} \\n", "  9🪨.raw", "return true"
  ]);
  check(0, "SQL", "entity.name.tag.heredoc.crystal");
  check(0, "true", "constant.language.crystal");
  check(0, "here", "comment.line.number-sign.crystal");
  check(1, "text", "meta.interpolation.crystal");
  check(2, "extra", "string.unquoted.heredoc.crystal");
  check(3, "SQL", "entity.name.tag.heredoc.crystal");
  check(5, "text", "string.unquoted.heredoc.raw.crystal");
  check(5, "\\n", "constant.character.escape.crystal", false);
  check(6, "9🪨", "entity.name.tag.heredoc.crystal");
  check(7, "return", "keyword.control.crystal");
});

test("a backtick method, shifts and remainder expressions do not open literals", options, async () => {
  const check = await tokenize("source.crystal", [
    "def `(command : String)", "  command", "end",
    "left<<-1", "n%(x + 1)", "`echo #{name}`", "return true"
  ]);
  check(1, "command", "string.interpolated.command.crystal", false);
  check(3, "1", "meta.heredoc.crystal", false);
  check(4, "x", "string.quoted.other.crystal", false);
  check(5, "echo", "string.interpolated.command.crystal");
  check(5, "name", "meta.interpolation.crystal");
  check(6, "return", "keyword.control.crystal");
});

test("operator method names, calls, symbols and assignments agree with grammar.js", options, async () => {
  const source = readFileSync(new URL("../grammar/grammar.js", root), "utf8");
  const grammar = await registry.loadGrammar("source.crystal");
  const list = key => {
    const text = source.split("const " + key + " = [")[1].split(/\n\s*\]/)[0];
    const values = Array.from(text.matchAll(/'([^']+)'/g), item => item[1]);
    assert.ok(values.length > 10, key);
    return values;
  };
  const whole = (prefix, text, suffix, scope) => {
    const line = prefix + text + suffix;
    const tokens = grammar.tokenizeLine(line, null).tokens;
    const item = tokens.find(t => t.startIndex === prefix.length);
    assert.ok(item, line);
    assert.equal(item.endIndex, prefix.length + text.length, line);
    assert.ok(item.scopes.includes(scope + ".crystal"), line + " " + item.scopes);
  };
  for (const op of list("operator_tokens")) {
    whole("def ", op, "(arg)", "entity.name.function");
    whole("a.", op, "(b)", "entity.name.function.call");
    whole("map(&.", op, ")", "entity.name.function.call");
    whole("sym = ", ":" + op, " ", "constant.other.symbol");
  }
  for (const op of [...list("combined_operators"), "===", "<=>", "=~", "!~", "&**", "..", "...", "->", "=>"]) {
    whole("a ", op, " b", "keyword.operator");
  }
  whole("n", "!=", "other", "keyword.operator");
  whole("n", "%", "size", "keyword.operator");
  whole("n", "%", "2", "keyword.operator");
  whole("s = ", ":red", "==other", "constant.other.symbol");
  whole("s = ", ":red", "!=other", "constant.other.symbol");
  whole("", "$123?", ".try", "variable.other.global");
  whole("", "0xFF_u128", " ", "constant.numeric");
  whole("", "3.14e-7_f64", " ", "constant.numeric");
});

test("Crystal distinguishes keywords from labels, casts, block arguments and ternaries", options, async () => {
  const check = await tokenize("source.crystal", [
    'run(if: true, def: 1, nil: :none, class: Type, select: "which")',
    "case item", "when .responds_to?(:name) then item.as?(String)", "in .nil? then return", "end",
    "map { |(key, (index, value)), *rest| value + index }",
    "each do |row, _|", "  row.enabled? ? chosen : fallback", "end",
    "x = alignof(Int64) + instance_alignof(Foo) + offsetof(Foo, @field)",
    'asm("nop" ::: "memory" : "volatile")', "lib_call(out buffer)",
    "class_getter? enabled : Bool", "->method_name(Int32)", "::top_level(1)",
    "@[JSON::Field(key: \"hello\", list: [[1]])] getter! entry : String",
    "f = obj.   @value", "call(&.name)", "foo.", "x = :\"#{literal}\"",
  ]);
  for (const label of ["if", "def", "nil", "class", "select"]) check(0, label, "variable.parameter.crystal");
  check(0, "true", "constant.language.crystal");
  check(2, "then", "keyword.control.crystal");
  check(2, "as?", "support.function.crystal");
  check(3, "nil?", "entity.name.function.call.crystal");
  for (const p of ["key", "index", "value", "rest"]) check(5, p, "variable.parameter.crystal");
  check(6, "row", "variable.parameter.crystal");
  check(7, "chosen", "variable.parameter.crystal", false);
  for (const fn of ["alignof", "instance_alignof", "offsetof"]) check(9, fn, "support.function.crystal");
  check(10, "asm", "support.function.crystal");
  check(11, "out", "keyword.control.crystal");
  check(12, "class_getter?", "support.function.crystal");
  check(13, "method_name", "entity.name.function.call.crystal");
  check(14, "top_level", "entity.name.function.call.crystal");
  check(15, "Field", "entity.name.type.annotation.crystal");
  check(15, "entry", "meta.annotation.crystal", false);
  check(16, "@value", "variable.other.instance.crystal");
  check(17, "&.", "punctuation.accessor.crystal");
  check(18, ".", "punctuation.accessor.crystal");
  check(19, "literal", "meta.interpolation.crystal", false);
});

test("macro evaluation, generated identifiers and location pragmas stay in their context", options, async () => {
  const check = await tokenize("source.crystal", [
    "macro emit(names)",
    "  {% for name, index in names %}\\",
    '    "{{name.id}} = #{value}"',
    "    {{ @type }}::{{ name.id }} = %tmp{index}",
    "    {% if @caller %}{{ {key: @def} }}{% end %}",
    "    \\{{ escaped }}", "  {% end %}", "end",
    'puts "{{not_a_macro}}"', "@type = 1",
    '#<loc:"views/show.ecr",12,7> puts value # comment',
    "#<loc:push>", "#<loc:pop>", "class ǅemo", "  def 💎(café)", "    @@日本語 = :🧊", "  end", "end"
  ]);
  check(1, "name", "variable.parameter.crystal");
  check(1, "index", "variable.parameter.crystal");
  check(1, "\\", "constant.character.escape.crystal");
  check(2, "name", "meta.macro.expression.crystal");
  check(2, "value", "meta.interpolation.crystal");
  check(3, "@type", "variable.language.crystal");
  check(3, "%tmp", "variable.other.macro.crystal");
  check(4, "@caller", "variable.language.crystal");
  check(4, "@def", "variable.language.crystal");
  check(4, "end", "meta.macro.control.crystal");
  check(5, "escaped", "meta.macro.expression.crystal", false);
  check(8, "not_a_macro", "meta.macro.expression.crystal", false);
  check(9, "@type", "variable.other.instance.crystal");
  for (const line of [10, 11, 12]) check(line, "loc:", "meta.preprocessor.location.crystal");
  check(10, "puts", "support.function.crystal");
  check(10, "comment", "comment.line.number-sign.crystal");
  check(13, "ǅemo", "entity.name.type.crystal");
  check(14, "💎", "entity.name.function.crystal");
  check(14, "café", "variable.parameter.crystal");
  check(15, "@@日本語", "variable.other.class.crystal");
  check(15, ":🧊", "constant.other.symbol.crystal");
});

test("symbol arguments keep their preceding keyword or function scope", options, async () => {
  const check = await tokenize("source.crystal", [
    "  delegate :size, to: @items", "case action", "when :save", "  return :ok",
    "else", "  yield :other", "end", "type : String = value", "send(type: :sample)"
  ]);
  check(0, "delegate", "support.function.crystal");
  check(0, ":size", "constant.other.symbol.crystal");
  check(0, "to", "variable.parameter.crystal");
  check(2, "when", "keyword.control.crystal");
  check(3, "return", "keyword.control.crystal");
  check(5, "yield", "keyword.control.crystal");
  check(7, "type", "variable.other.readwrite.crystal");
  check(8, "type", "variable.parameter.crystal");
});

test("generated instance and class variables preserve their macro boundaries", options, async () => {
  const check = await tokenize("source.crystal", [
    "@{{field.id}}.clear", "@@{{key.id}} = 1", "other.@\\{{field.id}}"
  ]);
  check(0, "@", "variable.other.instance.crystal");
  check(0, "field", "meta.macro.expression.crystal");
  check(0, "clear", "entity.name.function.call.crystal");
  check(1, "@@", "variable.other.class.crystal");
  check(1, "key", "meta.macro.expression.crystal");
  check(2, "@", "variable.other.instance.crystal");
  check(2, "\\{{", "constant.character.escape.macro.crystal");
});

test("paired heredoc bodies close in order even with duplicate tags and embedded source", options, async () => {
  const check = await tokenize("source.crystal", [
    'compare <<-TEXT, "filter", <<-TEXT', "  first", "  TEXT",
    '  return "unfinished #{value}', "  TEXT", "return true",
    "compare(<<-ONE.lines, <<-'TWO')", "  #{first}", "  ONE",
    "  #{literal} \\n", "  TWO", "class Example", "end",
    'read(<<-DOC, "<<-not_a_tag")', "  plain", "  DOC", "return false"
  ]);
  check(0, "filter", "string.quoted.double.crystal");
  check(1, "first", "string.unquoted.heredoc.crystal");
  check(2, "TEXT", "entity.name.tag.heredoc.crystal");
  check(3, "return", "string.unquoted.heredoc.crystal");
  check(3, "value", "meta.interpolation.crystal");
  check(4, "TEXT", "entity.name.tag.heredoc.crystal");
  check(5, "return", "keyword.control.crystal");
  check(7, "first", "meta.interpolation.crystal");
  check(9, "literal", "string.unquoted.heredoc.raw.crystal");
  check(9, "literal", "meta.interpolation.crystal", false);
  check(9, "\\n", "constant.character.escape.crystal", false);
  check(11, "Example", "entity.name.type.crystal");
  check(16, "return", "keyword.control.crystal");
});

test("every bundled Crystal file returns to the top-level grammar scope", options, async t => {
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
    assert.equal(state.depth, 1, file + " ends inside " + state);
  }
  t.diagnostic(files.length + " SDK files, " + count + " lines");
});
