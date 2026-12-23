//! Expectations use the editor's coordinates. ¦ is the cursor and «…» is the
//! exact destination of a definition request, including operator punctuation.
use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///project/main.cr";

fn position(text: &str) -> Value {
    json!({"line":text.bytes().filter(|&b| b == b'\n').count(),
           "character":text.rsplit('\n').next().unwrap().encode_utf16().count()})
}

struct Answer {
    definition: Value,
    hover: Value,
    items: Vec<Value>,
    source: String,
}

fn query(source: &str) -> Answer {
    let source = source.replace(['«', '»'], "");
    let (left, right) = source.split_once('¦').expect("cursor");
    assert!(!right.contains('¦'));
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI,"version":1,"text":format!("{left}{right}")
        }}}),
    );
    let mut ask = |method: &str| {
        let mut response = server
            .request(json!({"method":format!("textDocument/{method}"),"id":1,
            "params":{"textDocument":{"uri":URI},"position":position(left)}}))
            .unwrap();
        assert!(response.get("error").is_none(), "{source}\n{response}");
        response["result"].take()
    };
    let definition = ask("definition");
    let hover = ask("hover");
    let completions = ask("completion");
    Answer {
        definition,
        hover,
        items: completions
            .get("items")
            .unwrap_or(&completions)
            .as_array()
            .unwrap()
            .clone(),
        source,
    }
}

impl Answer {
    fn labels(&self) -> Vec<&str> {
        self.items
            .iter()
            .map(|item| item["label"].as_str().unwrap())
            .collect()
    }

    fn unresolved(&self) {
        assert_eq!(self.definition, json!([]), "{}", self.source);
        assert_eq!(self.hover, Value::Null, "{}", self.source);
    }

    fn completion(&self, label: &str) -> &Value {
        let mut found = self.items.iter().filter(|i| i["label"] == label);
        let item = found
            .next()
            .unwrap_or_else(|| panic!("missing {label} in {:?}\n{}", self.labels(), self.source));
        assert!(
            found.next().is_none(),
            "duplicate {label} in {}",
            self.source
        );
        item
    }
}

fn resolves(source: &str, hover: &str) {
    let answer = query(source);
    assert_definition(source, &answer);
    assert_eq!(answer.hover["contents"]["value"], hover, "{source}");
}

fn assert_definition(source: &str, answer: &Answer) {
    let clean = source.replace('¦', "");
    let (before, marked) = clean.split_once('«').unwrap();
    let (name, _) = marked.split_once('»').unwrap();
    let range = json!({"start":position(before), "end":position(&format!("{before}{name}"))});
    assert_eq!(
        answer.definition,
        json!([{"uri":URI,"range":range}]),
        "{source}"
    );
}

#[test]
fn definition_follows_backticked_crystal_doc_references() {
    for (reference, target) in [
        ("Ar¦ray", "Array"),
        ("Array#so¦rt_by", "sort_by"),
        ("¦Array#sort_by", "sort_by"),
        ("Comparable#<¦=>", "<=>"),
        ("Indexable::Mutable#sort_by¦!(&block : T -> _)", "sort_by!"),
        ("#unstable_sort_by(&blo¦ck : T -> _)", "unstable_sort_by"),
        (
            "#unstable_sort_by(&block : Tuple(T, U) -> _¦)",
            "unstable_sort_by",
        ),
        ("Array.n¦ew", "initialize"),
        ("JSON::An¦y", "Any"),
        ("#emp¦ty?", "empty?"),
        (".bu¦ild", "build"),
    ] {
        let source = "class Array(T)
  def initialize; end
  def sort_by(&); end
  def self.sort_by; end
end
module JSON
  class Any; end
end
class ArrayLiteral
  # 💎 See `String`. Similar to `{reference}`
  def empty?; end
  def self.build; end
  def unstable_sort_by(&block : T -> _); end
end
module Comparable(T)
  abstract def <=>(other : T)
end
module Indexable::Mutable(T)
  def sort_by!(&block : T -> _); end
end"
        .replacen(target, &format!("«{target}»"), 1)
        .replace("{reference}", reference);
        let answer = query(&source);
        assert_definition(&source, &answer);
        assert_eq!(answer.hover, Value::Null);
    }
}

#[test]
fn doc_reference_keeps_inherited_overloads() {
    let answer = query(
        "class Parent
  def fetch(key); end
  def fetch(key, fallback); end
end
class Child < Parent
  # See `#fe¦tch`
end",
    );
    let mut lines: Vec<_> = answer
        .definition
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [1, 2]);
}

#[test]
fn definition_ignores_prose_and_incomplete_doc_references() {
    for fragment in [
        "# Array#so¦rt_by",
        "# `Array#so¦rt_by",
        "# `Array` so¦rt_by `Array`",
        "# `Array#so¦rt_by { |x| x }`",
        "# `Array#so¦rt_by(&block`",
        "# `Array#so¦rt_by().other()`",
        "# `Missing#so¦rt_by`",
        "\"`Array#so¦rt_by`\"",
    ] {
        query(&format!(
            "class Array; def sort_by(&); end; end\n{fragment}"
        ))
        .unresolved();
    }
}

#[test]
fn text_does_not_resolve_to_code() {
    for fragment in [
        "\"he¦llo\"",
        "'h¦'",
        ":he¦llo",
        ":\"he¦llo\"",
        "/he¦llo/",
        "%w(he¦llo hi)",
        "# he¦llo",
        "print \"he¦llo",
        "x = <<-TXT\nhe¦llo\nTXT",
    ] {
        let answer = query(&format!("def hello\nend\ndef h\nend\n{fragment}"));
        answer.unresolved();
        assert!(
            answer.items.is_empty(),
            "unexpected completions in {fragment}: {:?}",
            answer.labels()
        );
    }
}

#[test]
fn interpolation_and_actual_calls_are_code() {
    for expr in [
        "he¦llo",
        "he¦llo()",
        "\"#{he¦llo}\"",
        "a = \"a#{he¦llo()}b\"",
        "puts(he¦llo)",
    ] {
        resolves(
            &format!("def «hello» : String\n  \"hi\"\nend\n{expr}"),
            "def hello : String",
        );
    }
}

#[test]
fn named_keys_never_jump_to_a_method_or_local_of_the_same_name() {
    for expr in ["foo(he¦llo: 1)", "{he¦llo: 1}"] {
        let result = query(&format!("def hello; true; end\nhello = \"local\"\n{expr}"));
        assert_eq!(result.definition, json!([]));
        assert_eq!(result.hover["contents"]["value"], "hello : Int32");
    }
}

#[test]
fn completion_replaces_the_whole_name_at_every_cursor_boundary() {
    for (name, suffix, kind) in [
        ("ready?", "()", 2),
        ("save!", "", 2),
        ("café", "", 2),
        ("sun🌞", "", 2),
        ("🌱plant", "", 2),
    ] {
        for split in 0..=name.chars().count() {
            let prefix: String = name.chars().take(split).collect();
            let tail = &name[prefix.len()..];
            let before = format!("class User\r\n  def {name}\r\n  end\r\nend\r\n\"🚀\"; User.new.");
            let answer = query(&format!("{before}{prefix}¦{tail}{suffix}"));
            let item = answer.completion(name);
            assert_eq!(item["kind"], kind);
            assert_eq!(
                item["textEdit"],
                json!({"newText":name, "range":{
                    "start":position(&before), "end":position(&format!("{before}{name}"))
                }}),
                "{}",
                answer.source
            );
        }
    }
}

#[test]
fn setter_completion_keeps_existing_assignment_and_comparison_operators() {
    let before = "class User\n  property name : String\nend\ndef show(r : User, x : String)\n  r.";
    for suffix in [
        "", "=x", " = x", "\t=\tx", "==x", "!=x", " <= x", " >= x", " =~ /x/",
    ] {
        let answer = query(&format!("{before}na¦me{suffix}\nend"));
        for label in ["name", "name="] {
            let text = if suffix.is_empty() { label } else { "name" };
            assert_eq!(
                answer.completion(label)["textEdit"],
                json!({"newText":text, "range":{
                    "start":position(before), "end":position(&format!("{before}name"))
                }}),
                "{label} in {}",
                answer.source
            );
        }
    }
}

#[test]
fn field_completion_includes_the_sigil_once() {
    let answer = query("class Foo\n  @name : String\n  def name\n    @na¦me\n  end\nend");
    let item = answer.completion("@name");
    assert_eq!(item["kind"], 5);
    assert_eq!(
        item["textEdit"],
        json!({"newText":"@name","range":{"start":{"line":3,"character":4},"end":{"line":3,"character":9}}})
    );
}

#[test]
fn completion_does_not_consume_surrounding_syntax() {
    let answer = query("def ready?\nend\nif !rea¦dy? && true\nend");
    let item = answer.completion("ready?");
    assert_eq!(
        item["textEdit"]["range"],
        json!({"start":{"line":2,"character":4},"end":{"line":2,"character":10}})
    );
}

#[test]
fn identifier_ranges_are_utf16_and_preserve_crlf() {
    for token in ["¦hello", "h¦ello", "hell¦o", "hello¦"] {
        let answer = query(&format!("\"🚀\"; hello = \"hi\"\r\n\"🤔\"; {token}\r\n"));
        assert_eq!(answer.hover["contents"]["value"], "hello : String");
        assert_eq!(
            answer.hover["range"],
            json!({"start":{"line":1,"character":6},"end":{"line":1,"character":11}})
        );
        assert_eq!(
            answer.definition,
            json!([{"uri":URI,"range":{"start":{"line":0,"character":6},"end":{"line":0,"character":11}}}])
        );
    }
}

const NAMES: &str = "module Models\n  class User\n  end\n  struct View\n  end\n  VERSION = 1\n  module More\n    class Extra\n    end\n  end\nend\nmodule Tools\n  class Other\n  end\nend\nclass Models::Order\nend\n";

#[test]
fn namespace_completion_only_shows_immediate_children_and_inserts_the_leaf() {
    for (expr, expected) in [
        (
            "Models::¦",
            vec!["More", "Order", "User", "VERSION", "View"],
        ),
        ("Models::U¦ser", vec!["User"]),
        ("Models::More::¦", vec!["Extra"]),
        (
            "::Models::¦",
            vec!["More", "Order", "User", "VERSION", "View"],
        ),
        ("Missing::¦", vec![]),
        ("::¦", vec!["Models", "Tools"]),
        ("¦", vec!["Models", "Tools"]),
    ] {
        let answer = query(&format!("{NAMES}{expr}"));
        let mut labels = answer.labels();
        labels.sort();
        assert_eq!(labels, expected, "{expr}");
        for item in answer.items {
            assert_eq!(item["label"], item["textEdit"]["newText"]);
            assert!(!item["label"].as_str().unwrap().contains("::"));
        }
    }
}

#[test]
fn definition_and_hover_follow_the_selected_qualification_segment() {
    for (expr, target, signature) in [
        ("Mo¦dels::More::Extra", "Models", "module Models"),
        ("Models::Mo¦re::Extra", "More", "module More"),
        ("Models::More::E¦xtra", "Extra", "class Extra"),
        ("::Models::Us¦er.new", "User", "class User"),
        ("Models::V¦ERSION", "VERSION", "VERSION : Int32 = 1"),
    ] {
        let marked = NAMES.replacen(target, &format!("«{target}»"), 1);
        let source = format!("{marked}{expr}");
        resolves(&source, signature);
        let result = query(&source);
        let line = expr.replace('¦', "");
        let start = line.find(target).unwrap();
        assert_eq!(
            result.hover["range"],
            json!({"start":position(&format!("{NAMES}{}",&line[..start])),
            "end":position(&format!("{NAMES}{}",&line[..start+target.len()]))})
        );
    }
}

#[test]
fn nested_types_win_locally_and_explicit_global_paths_bypass_shadowing() {
    resolves(
        "class User\nend\nmodule A\n  class «User»\n  end\n  def get(x : Us¦er)\n  end\nend",
        "class User",
    );
    resolves(
        "class «User»\nend\nmodule A\n  class User\n  end\n  def get(x : ::Us¦er)\n  end\nend",
        "class User",
    );
    resolves("enum Mode\n  «Off»\n  On\nend\nMode::O¦ff", "Off");
    resolves(
        "alias «Person» = String\nx : Pe¦rson",
        "alias Person = String",
    );
}

#[test]
fn class_and_instance_members_never_leak_into_each_other() {
    let body = "class User\n  def self.find : User\n    new\n  end\n  def name\n  end\n  private def secret\n  end\n  private def self.key\n  end\n  def check\n    HERE\n  end\nend\n";
    for (expr, yes, no) in [
        ("User.¦", "find", vec!["secret", "key", "name", "check"]),
        ("User.new.¦", "name", vec!["secret", "find", "key"]),
        ("User.find.¦", "check", vec!["key", "find", "secret"]),
        ("(User.find).¦", "name", vec!["key", "find", "secret"]),
    ] {
        let answer = query(&format!("{}{expr}", body.replace("HERE", "42")));
        answer.completion(yes);
        for name in no {
            assert!(!answer.labels().contains(&name), "{expr} includes {name}");
        }
    }
    query(&body.replace("HERE", "sec¦")).completion("secret");
    query(&format!("{}User.new.se¦cret", body.replace("HERE", "42"))).unresolved();
}

const MODEL: &str =
    "class User\n  def title : String\n    \"title\"\n  end\n  def same\n    self\n  end\nend\n";

#[test]
fn constructor_links_to_initialize_unless_new_is_explicit() {
    let base = "class User\n  def «initialize»(@name : String)\n  end\nend\n";
    resolves(
        &format!("{base}User.n¦ew(\"Sam\")"),
        "def initialize(@name : String)",
    );
    let answer = query(&format!("{base}User.ne¦"));
    answer.completion("new");
    assert!(
        !query(&format!("{base}User.new(\"x\").¦"))
            .labels()
            .contains(&"initialize")
    );
    resolves(
        "class User\n  def initialize\n  end\n  def self.«new» : User\n    allocate\n  end\nend\nUser.ne¦w",
        "def self.new : User",
    );
}

#[test]
fn bare_calls_explicit_calls_and_parentheses_propagate_the_same_receiver() {
    for expr in [
        "build",
        "build()",
        "(build)",
        "(build())",
        "build.same",
        "User.new.same",
        "User.new.same()",
    ] {
        let base = format!("{MODEL}def build : User\n  User.new\nend\n");
        let marked = base.replace("def title", "def «title»");
        resolves(&format!("{marked}{expr}.ti¦tle"), "def title : String");
        query(&format!("{base}{expr}.¦")).completion("title");
        let answer = query(&format!("{base}result = {expr}\nres¦ult"));
        assert_eq!(answer.hover["contents"]["value"], "result : User", "{expr}");
    }
}

#[test]
fn a_local_wins_over_an_implicit_call_but_not_an_explicit_call() {
    let body = "class Example\n  def sample : String\n    \"text\"\n  end\n  def use\n    sample = 42\n    HERE\n  end\nend\n";
    resolves(
        &body
            .replace("sample =", "«sample» =")
            .replace("HERE", "sa¦mple"),
        "sample : Int32",
    );
    for expr in ["self.sam¦ple", "sam¦ple()"] {
        resolves(
            &body
                .replace("def sample", "def «sample»")
                .replace("HERE", expr),
            "def sample : String",
        );
    }
    let answer = query(&body.replace("HERE", "sam¦"));
    assert_eq!(answer.completion("sample")["kind"], 6);
}

#[test]
fn argument_and_block_boundaries_do_not_change_the_receiver() {
    let marked = MODEL.replace("def title", "def «title»");
    for context in [
        "if true\n  HERE\nend",
        "unless false\n  HERE\nend",
        "if false\n  nil\nelse\n  HERE\nend",
        "case 1\nwhen 1\n  HERE\nend",
        "while false\n  HERE\nend",
        "begin\n  HERE\nrescue\n  nil\nend",
        "begin\n  nil\nrescue\n  HERE\nend",
        "begin\n  nil\nensure\n  HERE\nend",
        "items.each do |item|\n  HERE\nend",
        "items.map { |item| HERE }",
        "2.times do\n  [1].each { HERE }\nend",
    ] {
        let body = context.replace("HERE", "copy = person; copy.ti¦tle");
        resolves(
            &format!("{marked}def unused(person : User)\n{body}\nend"),
            "def title : String",
        );
    }
    for expr in [
        "puts(person.ti¦tle)",
        "puts person.ti¦tle",
        "\"hi #{person.ti¦tle}\"",
        "[person.ti¦tle]",
        "{key: person.ti¦tle}",
        "return person.ti¦tle",
        "person.ti¦tle if true",
    ] {
        resolves(
            &format!("{marked}def unused(person : User)\n  {expr}\nend"),
            "def title : String",
        );
    }
}

#[test]
fn lexical_bindings_do_not_escape_blocks_or_cross_method_boundaries() {
    for context in [
        "[1].each do |value|\n  HERE\nend",
        "items.each { |value| HERE }",
    ] {
        let marked = context
            .replace("|value|", "|«value»|")
            .replace("HERE", "va¦lue");
        let answer = query(&marked);
        assert_eq!(
            answer.definition[0]["range"]["start"],
            position(marked.split_once('«').unwrap().0)
        );
        query(&format!("{}\nval¦ue", context.replace("HERE", "value"))).unresolved();
    }
    query("def previous(a : User)\n  temp = a\nend\ndef next_one\n  te¦mp\nend").unresolved();
    query("def show(a : User)\n  te¦mp\n  temp = a\nend").unresolved();
    resolves("value = \"hi\"\n«value» = 1\nval¦ue", "value : Int32");
    resolves("«value» = \"hi\"\nvalue = val¦ue", "value : String");
}

#[test]
fn setter_index_and_operator_calls_resolve_the_actual_method() {
    for (method, call) in [
        ("name=", "x.na¦me = 1"),
        ("[]", "x.¦[](1)"),
        ("[]", "x¦[1]"),
        ("[]=", "x¦[1] = 2"),
        ("+", "x ¦+ 1"),
    ] {
        let args = if method == "[]=" { "i, value" } else { "v" };
        let source =
            format!("class Box\n  def «{method}»({args})\n  end\nend\nx = Box.new\n{call}");
        resolves(&source, &format!("def {method}({args}) : Nil"));
    }
}

#[test]
fn inferred_members_work_for_literals_and_generic_instances() {
    for (ty, expr) in [
        ("String", "\"txt\""),
        ("Int32", "42"),
        ("Float64", "3.5"),
        ("Char", "'a'"),
        ("Bool", "true"),
        ("Bool", "false"),
        ("Symbol", ":good"),
        ("Nil", "nil"),
        ("Box(T)", "Box(User).new"),
    ] {
        let marked = format!("class {ty}\n  def «example»\n  end\nend\n");
        resolves(&format!("{marked}{expr}.exa¦mple"), "def example : Nil");
        query(&format!("{marked}{expr}.¦")).completion("example");
    }
}

#[test]
fn overloads_disagreeing_on_the_result_cannot_invent_a_receiver() {
    let base = format!(
        "{MODEL}def find(i : Int32) : User\n  User.new\nend\ndef find(s : String) : String\n  s\nend\n"
    );
    let ambiguous = query(&format!("{base}def unused(x)\n  fin¦d(x)\nend"));
    assert_eq!(ambiguous.definition.as_array().unwrap().len(), 2);
    assert_eq!(
        ambiguous.hover["contents"]["value"],
        "def find(i : Int32) : User\ndef find(s : String) : String"
    );
    let result = query(&format!("{base}def unused(x)\n  find(x).¦\nend"));
    assert!(result.items.is_empty());
    let unknown = query(&format!("{base}missing.ti¦tle"));
    unknown.unresolved();
    assert!(unknown.items.is_empty());
}

#[test]
fn class_body_class_method_and_instance_self_have_distinct_members() {
    for (wrapper, yes, no) in [
        ("self.¦", "fetch", "render"),
        ("def self.build\n    self.¦\n  end", "fetch", "render"),
        ("def build\n    self.¦\n  end", "render", "fetch"),
    ] {
        let source =
            format!("class Page\n  def self.fetch\n  end\n  def render\n  end\n  {wrapper}\nend");
        let answer = query(&source);
        answer.completion(yes);
        assert!(!answer.labels().contains(&no), "{source}");
    }
}

#[test]
fn default_constructor_is_available_for_a_concrete_class_only() {
    let types = "class Plain\nend\nclass Locked\n  private def initialize\n  end\nend\nmodule Namespace\nend\n";
    query(&format!("{types}Plain.¦")).completion("new");
    resolves(
        &format!("{}Plain.ne¦w", types.replace("Plain", "«Plain»")),
        "class Plain",
    );
    for name in ["Namespace", "Locked", "Missing"] {
        let answer = query(&format!("{types}{name}.ne¦w"));
        answer.unresolved();
        assert!(!answer.labels().contains(&"new"));
    }
}

#[test]
fn nesting_distinguishes_top_level_helpers_from_explicit_receivers() {
    let base = format!(
        "{MODEL}def make : User\n  User.new\nend\nclass View\n  def draw\n    HERE\n  end\nend"
    );
    resolves(
        &base
            .replace("def make", "def «make»")
            .replace("HERE", "ma¦ke"),
        "def make : User",
    );
    query(&base.replace("HERE", "make.¦")).completion("title");
    query(&base.replace("HERE", "User.new.ma¦ke")).unresolved();
    query(&base.replace("HERE", "ma¦")).completion("make");
}

#[test]
fn an_empty_completion_prefix_keeps_method_and_block_locals() {
    for expr in ["¦", "pri¦", "¦prior"] {
        let answer = query(&format!(
            "def example(person : String)\n  prior = person\n  {expr}\nend"
        ));
        answer.completion("prior");
        if expr != "pri¦" {
            answer.completion("person");
        }
    }
}

#[test]
fn parallel_bindings_keep_their_own_sources_and_positions() {
    resolves("x, «y» = 1, \"hello\"\ny¦", "y : String");
    resolves("«x», y = 1, \"hello\"\nx¦", "x : Int32");
    resolves(
        "begin\n  run\nrescue «error» : Exception\n  er¦ror\nend",
        "error : Exception",
    );
}

#[test]
fn member_completion_works_during_typing_in_expression_positions() {
    for expr in [
        "person.¦",
        "person.¦ # comment",
        "person\n  .¦",
        "puts person.¦",
        "puts(person.¦)",
        "f(person.¦, 2)",
        "[person.¦]",
        "{key: person.¦}",
        "person.¦title",
        "person.ti¦tle",
        "person.¦\n  title",
        "value = \"hi #{person.¦}\"",
        "\"#{person.¦",
        "\"#{person.t¦}\"",
        "if true\n  person.¦\nelse\n  nil\nend",
        "person.¦\n  after = 1",
    ] {
        let answer = query(&format!("{MODEL}def draft(person : User)\n  {expr}\nend\n"));
        answer.completion("title");
        assert!(!answer.labels().contains(&"person"), "{}", answer.source);
    }
    for expr in [
        "# person.¦",
        "\"person.¦\"",
        "person..¦",
        "unknown.¦",
        "1..¦",
        "\"#{person.title} person.¦\"",
    ] {
        let answer = query(&format!("{MODEL}person = User.new\n{expr}"));
        assert!(
            answer.items.is_empty(),
            "{}: {:?}",
            answer.source,
            answer.labels()
        );
    }
}

#[test]
fn unfinished_conditions_keep_method_bindings_and_do_not_consume_the_next_statement() {
    for keyword in ["if", "unless", "while", "until", "case"] {
        for newline in ["\n", "\r\n"] {
            let source = format!(
                "{MODEL}def draft(q : User?)\n  return unless q\n  {keyword} q.¦\n\n  foo = 1\n  foo\nend\n"
            )
            .replace('\n', newline);
            let expected = query(&source.replace(
                &format!("¦{newline}{newline}"),
                &format!("¦{newline}  end{newline}"),
            ));
            let actual = query(&source);
            actual.completion("title");
            assert_eq!(actual.items, expected.items, "{source}");
            let read = source
                .replace('¦', "")
                .replace(&format!("foo{newline}"), &format!("fo¦o{newline}"));
            assert_eq!(
                query(&read).hover["contents"]["value"],
                "foo : Int32",
                "{source}"
            );
        }
    }
}

#[test]
fn a_following_assignment_is_not_a_constraint_on_an_untyped_condition_receiver() {
    let types = format!("{MODEL}class Other\n  def foo=(value); end\nend\n");
    for tail in ["end", "end\n", "end\ndef another; end\n"] {
        for prefix in ["", "sa"] {
            let source =
                format!("{types}def draft(q)\n  q.title\n  if q.{prefix}¦\n\n  foo = 1\n{tail}");
            let answer = query(&source);
            answer.completion("same");
            assert!(!answer.labels().contains(&"foo="), "{source}");
        }
    }
    // A balanced block can contain an intentional multiline setter.
    let valid = format!("{types}def draft(q)\n  if q.¦\n\n    foo = 1\n  end\nend\n");
    query(&valid).completion("foo=");
}

#[test]
fn blank_lines_at_the_end_of_branch_bodies_keep_only_live_bindings() {
    for code in [
        "if true\n  HERE\nend",
        "unless x\n  HERE\nend",
        "if x\n  hidden = 2\nelse\n  HERE\nend",
        "if true\n  HERE\nelse\n  hidden = 1\nend",
        "case x\nwhen 1\n  HERE\nend",
        "while x\n  HERE\nend",
        "begin\n  HERE\nend",
        "items.each do |i|\n  HERE\nend",
        "items.each { |i| HERE }",
    ] {
        let answer = query(&code.replace("HERE", "visible = 42\n  ¦"));
        answer.completion("visible");
        assert!(!answer.labels().contains(&"hidden"), "{code}");
    }
    for code in [
        "if x\n  hidden = 1\nelse\n  ¦\nend",
        "items.each do |hidden|\nend\n¦",
        "def foo(hidden : User)\nend\n¦",
    ] {
        assert!(!query(code).labels().contains(&"hidden"), "{code}");
    }
}

#[test]
fn typed_receivers_complete_casts_and_documented_overloads_without_global_noise() {
    let src = r#"class Object
  def not_nil!; self; end
end
struct Bool
  def to_s : String; end
end
class String
  def starts_with?(value, options); end
  # Tests the given prefix.
  def starts_with?(prefix : String) : Bool; end
end
def absolutely_unrelated; end
def search(q : String)
  lucky = false
  HERE
  if q.starts_with?("x")
    true
  end
end"#;
    for expr in ["lucky.a¦", "false.a¦"] {
        let answer = query(&src.replace("HERE", expr));
        assert_eq!(answer.labels(), ["as", "as?"]);
        assert!(answer.completion("as?")["documentation"]["value"].is_string());
    }
    let boolean = query(&src.replace("HERE", "lucky.¦"));
    for label in ["as", "as?", "to_s", "not_nil!"] {
        boolean.completion(label);
    }
    assert!(!boolean.labels().contains(&"starts_with?"));
    let text = query(&src.replace("HERE", "q.sta¦"));
    let item = text.completion("starts_with?");
    assert_eq!(
        item["detail"],
        "String#starts_with?(prefix : String) : Bool"
    );
    assert_eq!(item["documentation"]["value"], "Tests the given prefix.");
}

#[test]
fn literal_suggestions_replace_only_the_typed_word_in_expression_positions() {
    for (prefix, word) in [("fal", "false"), ("tr", "true"), ("ni", "nil")] {
        for template in ["answer = HERE", "test(HERE)", "if HERE\nend", "return HERE"] {
            let answer = query(&template.replace("HERE", &format!("{prefix}¦")));
            let item = answer.completion(word);
            assert_eq!(item["kind"], 12);
            let start = template.find("HERE").unwrap();
            assert_eq!(
                item["textEdit"],
                json!({"newText":word,"range":{
                    "start":{"line":0,"character":start}, "end":{"line":0,"character":start+prefix.len()}
                }})
            );
        }
    }
    for code in ["X::fal¦", "# fal¦", "x = \"fal¦\"", "unknown.fal¦"] {
        assert!(!query(code).labels().contains(&"false"));
    }
}

#[test]
fn inherited_and_included_members_respect_namespaces_visibility_and_cycles() {
    let src = r#"module App
  module Tools
    include Tools
    def render : String; end
    private def hidden; end
  end
  class Parent
    include Tools
    def self.build; end
    def inherited; end
  end
  class Child < Parent
    def local; end
  end
end
class Parent
  def unrelated; end
end
"#;
    let instance = query(&format!("{src}App::Child.new.¦"));
    for label in ["render", "inherited", "local"] {
        instance.completion(label);
    }
    for label in ["hidden", "unrelated", "build"] {
        assert!(!instance.labels().contains(&label));
    }
    let class = query(&format!("{src}App::Child.¦"));
    class.completion("build");
    assert!(!class.labels().contains(&"render"));
    resolves(
        &format!(
            "{}App::Child.new.ren¦der",
            src.replace("def render", "def «render»")
        ),
        "def render : String",
    );
}

#[test]
fn callers_in_the_file_supply_completions_for_a_parameter() {
    let src = "class One\n def one; end\nend\nclass Two\n def two; end\nend\ndef helper(value)\n value.¦\nend\n";
    for (callers, one) in [
        ("def run(arg : One); helper(arg); end", true),
        (
            "def run(arg : One); helper(arg); end\nhelper(unknown)",
            true,
        ),
        ("def relay(x); helper(x); end\n", false),
        // Only the untyped overload can take a One.
        (
            "def helper(value : Two); end\ndef run(arg : One); helper(arg); end",
            true,
        ),
        // Either overload can take an unknown value.
        ("def helper(value : Two); end\nhelper(unknown)", false),
    ] {
        let result = query(&format!("{src}{callers}"));
        assert_eq!(
            result.labels().contains(&"one"),
            one,
            "{callers} {:?}",
            result.labels()
        );
    }
    let partial = format!("{src}def run(arg : One); helper(arg); end\nhelper(unknown)");
    assert_eq!(
        query(&partial.replace("value.¦", "¦value")).hover["contents"]["value"],
        "value : ~One"
    );
    let cycle = src.replace(" value.¦", " helper(value)\n value.¦");
    assert!(query(&cycle).items.is_empty());
}

#[test]
fn generated_property_accessors_jump_to_the_macro_argument_and_keep_return_types() {
    let source = r#"module App
  class Block
    def age : Int32; end
  end
  abstract struct Context
    property! «provider_block» : Block
  end
  struct Live < Context; end
end
def run(ctx : App::Live)
  HERE
end"#;
    for (expr, signature) in [
        ("ctx.prov¦ider_block", "def provider_block : Block"),
        ("ctx.prov¦ider_block?", "def provider_block? : Block?"),
        (
            "ctx.prov¦ider_block = App::Block.new",
            "def provider_block=(value : Block)",
        ),
    ] {
        resolves(&source.replace("HERE", expr), signature);
    }
    let answer = query(&source.replace("HERE", "ctx.pro¦"));
    for name in ["provider_block", "provider_block?", "provider_block="] {
        answer.completion(name);
    }
    query(&source.replace("HERE", "ctx.provider_block.¦")).completion("age");
    query(&source.replace("HERE", "ctx.provider_block?.not_nil!.¦")).completion("age");
}

#[test]
fn property_variants_multiple_fields_docs_visibility_and_default_values() {
    let src = r#"class User
  # Public name.
  getter name : String, id : Int32
  getter? online = true
  setter secret : String
  private property value : Int32
  class_property total : Int32
  other.property! fake : Int32
  def bad
    getter wrong : Int32
  end
end
"#;
    let answer = query(&format!("{src}User.new.¦"));
    for name in ["name", "id", "online?", "secret="] {
        answer.completion(name);
    }
    for name in [
        "online", "secret", "value", "value=", "total", "fake", "wrong",
    ] {
        assert!(!answer.labels().contains(&name), "{name}");
    }
    assert_eq!(
        answer.completion("name")["documentation"]["value"],
        "Public name."
    );
    assert_eq!(
        answer.completion("online?")["detail"],
        "User#online? : Bool"
    );
    let class = query(&format!("{src}User.¦"));
    class.completion("total");
    class.completion("total=");
    assert!(!class.labels().contains(&"name"));
}

#[test]
fn chained_class_call_with_two_tuple_branches_reaches_an_included_generic_module() {
    let src = r#"module Enumerable(T)
  def «includes?»(obj) : Bool; end
end
module Indexable(T)
  include Enumerable(T)
end
struct Tuple
  include Indexable(Union(*T))
end
struct Path
  def self.separators(kind)
    if kind.windows?
      {'\\', '/'}
    else
      {'/'}
    end
  end
  def separators
    Path.separators(@kind)
  end
  def each_parent
    unless separators.incl¦udes?('a')
      return
    end
  end
end"#;
    resolves(src, "def includes?(obj) : Bool");
    query(&src.replace("incl¦udes?('a')", "¦")).completion("includes?");
    let partial = query(&src.replace("{'/'}", "42"));
    assert_eq!(partial.definition, json!([]));
    assert_eq!(partial.hover["contents"]["value"], "includes? : ~Bool");
    query(
        &src.replace("Path.separators(@kind)", "Path.loop(@kind)")
            .replace(
                "def separators",
                "def self.loop(x); Path.loop(x); end\n  def separators",
            ),
    )
    .unresolved();
}

#[test]
fn explicit_factory_keeps_other_initializer_arities_and_block_shapes() {
    let source = "class Reader\n  def self.new(size, &)\n  end\n  def «initialize»(source)\n  end\n  def read\n  end\nend\n";
    resolves(&format!("{source}Reader.ne¦w(3)"), "def initialize(source)");
    resolves(
        &format!(
            "{}Reader.ne¦w(3) {{ 1 }}",
            source
                .replace("«initialize»", "initialize")
                .replace("self.new", "self.«new»")
        ),
        "def self.new(size, &) : Nil",
    );
    query(&format!("{source}Reader.new(3).re¦")).completion("read");
}

#[test]
fn constructor_fields_survive_across_methods_and_keep_generic_block_types() {
    let code = "class Table(T)\n  def each(& : T ->); end\nend\nclass Pool\n  def initialize\n    @table = Table(String).new\n  end\n  def visit\n    @table.each { |row| ro¦w }\n  end\nend";
    assert_eq!(query(code).hover["contents"]["value"], "row : String");
    let field = query(
        &code
            .replace("ro¦w", "row")
            .replace("@table.each", "@ta¦ble.each"),
    );
    assert_eq!(
        field.definition[0]["range"]["start"],
        json!({"line":5,"character":4})
    );
}

#[test]
fn inherited_methods_and_fields_retain_applied_generic_arguments() {
    let model = r#"module Catalog
  class Product
    def «price» : Int32; end
  end
  class Pair(K, V)
    @second : V
    getter second
    def read : V; end
  end
  class Reversed(A, B) < Pair(B, A); end
  class Order < Reversed(Product, String); end
  module Lookup(T)
    def item : T; end
  end
  class Cart
    include Lookup(Product)
  end
end
"#;
    for expr in [
        "Catalog::Order.new.read",
        "Catalog::Order.new.second",
        "Catalog::Cart.new.item",
    ] {
        resolves(&format!("{model}{expr}.pr¦ice"), "def price : Int32");
    }
}

#[test]
fn normalize_union_restrictions_at_their_declaration_and_preserve_alias_navigation() {
    let ns = "module Data\n class Item; end\n alias Entry = String | Item\nend\n";
    for (restriction, expected) in [
        ("String | Int32 | String", "Int32 | String"),
        ("String | Nil", "String?"),
        ("Union(String, Int32, Nil)", "Int32 | String | Nil"),
        ("(String | Int32)?", "Int32 | String | Nil"),
        ("Array(String | Int32)", "Array(Int32 | String)"),
        (
            "Hash(Int32, Array(String | Bool?))",
            "Hash(Int32, Array(Bool | String | Nil))",
        ),
        ("Data::Entry", "Data::Item | String"),
        ("Data::Entry | Bool", "Bool | Data::Item | String"),
        ("Array(Data::Entry?)", "Array(Data::Item | String | Nil)"),
    ] {
        let answer = query(&format!(
            "{ns}def read(value : {restriction})\n  ¦value\nend"
        ));
        assert_eq!(
            answer.hover["contents"]["value"],
            format!("value : {expected}"),
            "{restriction}"
        );
    }
    let answer = query(&format!("{ns}def read(value : Data::Ent¦ry); end"));
    assert_eq!(answer.definition[0]["range"]["start"]["line"], 2);
}

#[test]
fn substitute_type_parameters_inside_unions_without_lifting_generic_elements() {
    let src = "class Box(T)\n def item : T | Bool; end\n def contents : Array(T?); end\nend\n";
    for (method, ty) in [
        ("item", "Bool | Int32 | String"),
        ("contents", "Array(Int32 | String | Nil)"),
    ] {
        let answer = query(&format!(
            "{src}def read(box : Box(String | Int32))\n x = box.{method}\n ¦x\nend"
        ));
        assert_eq!(
            answer.hover["contents"]["value"],
            format!("x : {ty}"),
            "{method}"
        );
    }
}

const CHOICES: &str = r#"class Base
  def inherited : Bool; end
end
class A < Base
  def label : String; end
  def a_only : Int32; end
  def common; end
end
class B < Base
  def label : Int32; end
  def b_only : String; end
  private def common; end
end
"#;

#[test]
fn union_members_intersect_for_completion_and_keep_distinct_definitions() {
    for source in [
        "def read(x : A | B)",
        "def read(flag : Bool)\n x = flag ? B.new : A.new",
        "def read(x : Union(A, B))",
    ] {
        let at = |expr| query(&format!("{CHOICES}{source}\n  {expr}\nend\n"));
        assert_eq!(at("¦x").hover["contents"]["value"], "x : A | B", "{source}");
        let answers = at("x.¦");
        for name in ["inherited", "label"] {
            answers.completion(name);
        }
        for name in ["common", "a_only", "b_only"] {
            assert!(!answers.labels().contains(&name));
        }
        assert_eq!(at("x.inhe¦rited").definition.as_array().unwrap().len(), 1);
        assert_eq!(at("x.lab¦el").definition.as_array().unwrap().len(), 2);
        assert_eq!(
            at("y = x.label\n  ¦y").hover["contents"]["value"],
            "y : Int32 | String"
        );
    }
}

#[test]
fn incomplete_alternatives_preserve_navigation_and_uncertainty_across_calls() {
    for value in [
        "flag ? A.new : unknown",
        "flag ? unknown : A.new",
        "unknown || A.new",
    ] {
        let at = |expr| {
            query(&format!(
                "{CHOICES}def read(flag : Bool)\n x = {value}\n {expr}\nend"
            ))
        };
        assert_eq!(at("¦x").hover["contents"]["value"], "x : ~A", "{value}");
        at("x.¦").completion("a_only");
        assert_eq!(at("x.la¦bel").definition.as_array().unwrap().len(), 1);
        assert_eq!(
            at("s = x.label\n ¦s").hover["contents"]["value"],
            "s : ~String"
        );
    }
}

#[test]
fn nil_is_a_real_dispatch_target_and_not_an_unknown() {
    let at = |expr| query(&format!("{CHOICES}def read(x : A | B | Nil)\n {expr}\nend"));
    assert!(!at("x.¦").labels().contains(&"label"));
    at("x.not_nil!.¦").completion("label");
    assert_eq!(
        at("item = x.not_nil!\n ¦item").hover["contents"]["value"],
        "item : A | B"
    );
    assert_eq!(
        at("v = x.as?(A | B)\n ¦v").hover["contents"]["value"],
        "v : A | B | Nil"
    );
}

#[test]
fn specialize_each_generic_receiver_and_merge_projected_values() {
    let src = "class Box(T)\n def value : T; end\nend\ndef get(box : Box(String) | Box(Int32))";
    let actual = query(&format!("{src}\n v = box.value\n ¦v\nend"));
    assert_eq!(actual.hover["contents"]["value"], "v : Int32 | String");
    let site = query(&format!("{src}\n box.va¦lue\nend"));
    assert_eq!(site.definition.as_array().unwrap().len(), 1);
}

#[test]
fn callers_reuse_locally_narrowed_exits_and_calculated_results() {
    for (body, expected) in [
        ("return x if x.is_a?(Int32)\n  5", "Int32"),
        ("x.is_a?(String) ? 1 : x", "Int32"),
        ("return 1 if x.is_a?(String)\n  2 + 3", "Int32"),
        ("x.is_a?(String)", "Bool"),
        ("x.nil?", "Bool"),
        ("x.responds_to?(:size)", "Bool"),
        ("x.is_a?(String) ? 1 : unknown", "~Int32"),
        ("x.is_a?(String) ? unknown : x", "~Int32"),
        (
            "v = x.is_a?(String) ? 1 : unknown\n  {v, 1}",
            "{~Int32, Int32}",
        ),
    ] {
        let src =
            format!("def read(x : String | Int32)\n  {body}\nend\nanswer = read(\"a\")\n¦answer");
        assert_eq!(
            query(&src).hover["contents"]["value"],
            format!("answer : {expected}"),
            "{body}"
        );
    }
    let src = "def choose(x, flag : Bool)\n  flag ? x : 1\nend\nanswer = choose(:symbol, true)\nchoose(\"a\", false)\n¦answer";
    assert_eq!(
        query(src).hover["contents"]["value"],
        "answer : Int32 | Symbol"
    );
}

#[test]
fn rooted_calls_bypass_shadowing_and_keep_the_global_return_type() {
    let body = "def «pick»(x : Int32) : Global\nend\nclass Global\n  def landed; end\nend\nclass Local\n  def pick(x : Int32) : Local\n  end\n  def pick_other; end\n  def run\n    HERE\n  end\nend";
    for call in ["::pi¦ck(1)", "::pi¦ck 1"] {
        resolves(&body.replace("HERE", call), "def pick(x : Int32) : Global");
    }
    let answer = query(&body.replace("HERE", "::pi¦"));
    assert_eq!(answer.labels(), ["pick"]);
    assert_eq!(
        answer.completion("pick")["detail"],
        "pick(x : Int32) : Global"
    );
    let answer = query(&body.replace("HERE", "::pick(1).¦"));
    answer.completion("landed");
    assert!(!answer.labels().contains(&"pick_other"));
    let answer = query(&body.replace("HERE", "pick(1).¦"));
    answer.completion("pick_other");
    assert!(!answer.labels().contains(&"landed"));
    resolves(
        "def «pick» : Global\nend\nclass Local\n  def pick : Local; end\n  def run\n    ::pi¦ck\n  end\nend",
        "def pick : Global",
    );
}

#[test]
fn operators_and_loops_share_their_type_with_member_lookup() {
    for (ty, expr) in [
        ("String", r#""hi" + "there""#),
        ("Bool", "1 == 2"),
        ("Int32", "while true; break 1; end"),
    ] {
        let src = format!("class {ty}\n  def «probe» : Symbol; :ok; end\nend\nvalue = {expr}\n");
        let hover = query(&format!("{src}va¦lue"));
        assert_eq!(
            hover.hover["contents"]["value"],
            format!("value : {ty}"),
            "{src}"
        );
        resolves(&format!("{src}value.pr¦obe"), "def probe : Symbol");
        query(&format!("{src}value.¦")).completion("probe");
    }
}

#[test]
fn stringify_splices_have_string_type_even_when_command_output_is_unknown() {
    for (expr, ty) in [
        (
            r##"`shards version "#{__DIR__}"`.chomp.stringify"##,
            "String",
        ),
        ("`shards version`.chomp", "_"),
        ("`shards version`.stringify.id", "_"),
    ] {
        let source =
            format!("module AmebaLS\n  VERSION = {{{{ {expr} }}}}\nend\nputs AmebaLS::V¦ERSION");
        let hover = query(&source).hover;
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .starts_with(&format!("VERSION : {ty} =")),
            "{hover}"
        );
    }
}

fn complete(capabilities: Value, source: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"initialize","params":{"capabilities":capabilities}}));
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI,"version":1,"text":source
        }}}),
    );
    server
        .request(json!({"method":"textDocument/completion","id":1,
        "params":{"textDocument":{"uri":URI},"position":position(source)}}))
        .unwrap()
}

#[test]
fn method_completions_name_the_declaring_mixin_without_changing_edits() {
    let source = "module App::Actions\n  def execute(job : Job) : Bool; true; end\nend\nclass Job\n  include App::Actions\nend\nJob.new.ex";
    let supported =
        json!({"textDocument":{"completion":{"completionItem":{"labelDetailsSupport":true}}}});
    for (capabilities, label_details) in [(supported, true), (json!({}), false)] {
        let response = complete(capabilities, source);
        let item = &response["result"][0];
        assert_eq!(item["label"], "execute", "{response}");
        assert_eq!(item["textEdit"]["newText"], "execute");
        assert_eq!(item["detail"], "App::Actions#execute(job : Job) : Bool");
        // Only clients that declare support receive labelDetails.
        assert_eq!(
            item["labelDetails"]["description"],
            if label_details {
                json!("App::Actions")
            } else {
                Value::Null
            }
        );
    }
}

#[test]
fn completion_details_follow_the_api_docs_format() {
    let detail = |source: &str, label: &str| {
        let response = complete(json!({}), source);
        let items = response["result"].as_array().unwrap();
        let item = items
            .iter()
            .find(|item| item["label"] == label)
            .unwrap_or_else(|| panic!("missing {label}: {response}"));
        item["detail"].as_str().unwrap().to_owned()
    };
    let lib = "class Store\n  def self.open(path : String) : Store; new; end\n  def self.wipe; end\n  def initialize(@size : Int32); end\nend\n";
    assert_eq!(
        detail(&format!("{lib}Store.op"), "open"),
        "Store.open(path : String) : Store"
    );
    assert_eq!(detail(&format!("{lib}Store.wi"), "wipe"), "Store.wipe");
    assert_eq!(
        detail(&format!("{lib}Store.ne"), "new"),
        "Store.new(@size : Int32)"
    );
    assert_eq!(
        detail("def shout(text : String); end\nsho", "shout"),
        "shout(text : String)"
    );
}

#[test]
fn method_completion_handles_tab_separated_headers() {
    let response = complete(
        json!({}),
        "class Job\n  def\texecute(id : Int32); end\nend\nJob.new.ex",
    );
    assert_eq!(response["result"][0]["detail"], "Job#execute(id : Int32)");
}
