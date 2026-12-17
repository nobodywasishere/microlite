//! Assert the actual LSP representation, including relative token positions,
//! non-overlap, UTF-16 scalar boundaries and behavior after buffer edits.
use microlite::Server;
use serde_json::{Value, json};
const URI: &str = "file:///app/main.cr";

fn request(s: &mut Server, method: &str, params: Value) -> Value {
    let mut reply = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].take()
}

fn open(s: &mut Server, text: &str) {
    let language = if text.contains("<%") {
        "html.ecr"
    } else {
        "crystal"
    };
    request(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":URI,"version":1,"text":text,"languageId":language}}),
    );
}

fn ask(s: &mut Server, kind: &str) -> Value {
    request(
        s,
        &format!("textDocument/{kind}"),
        json!({"textDocument":{"uri":URI}}),
    )
}

fn tokens(text: &str) -> Vec<String> {
    let mut server = Server::default();
    let init = request(&mut server, "initialize", json!({}));
    let capabilities = &init["capabilities"];
    assert_eq!(capabilities["semanticTokensProvider"]["full"], true);
    let legend = &capabilities["semanticTokensProvider"]["legend"];
    open(&mut server, text);
    let result = ask(&mut server, "semanticTokens/full");
    let data = result["data"].as_array().unwrap();
    assert_eq!(data.len() % 5, 0);
    let lines: Vec<Vec<u16>> = text
        .split('\n')
        .map(|s| s.encode_utf16().collect())
        .collect();
    let (mut row, mut col, mut end) = (0, 0, 0);
    let mut decoded = vec![];
    for token in data.chunks_exact(5) {
        let [dr, dc, len, ty, flags] = std::array::from_fn(|i| token[i].as_u64().unwrap() as usize);
        row += dr;
        col = if dr == 0 { col + dc } else { dc };
        assert!(len > 0 && (dr != 0 || col >= end), "overlap {token:?}");
        end = col + len;
        let name = String::from_utf16(&lines[row][col..end]).unwrap();
        let kind = legend["tokenTypes"][ty].as_str().unwrap();
        let mut value = format!("{name}:{kind}");
        for (bit, label) in legend["tokenModifiers"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            if flags & (1 << bit) != 0 {
                value.push('.');
                value.push_str(label.as_str().unwrap());
            }
        }
        decoded.push(value);
    }
    decoded
}

#[test]
fn typed_declarations_parameters_locals_properties_and_calls() {
    let text = "module App
  abstract class Box(T)
    @@count = 1
    @value : T
    getter active : Bool
    def self.build(input : T)
      copy = input
      copy = copy
      copy.each { |item| item.show(value: copy) }
    end
  end
end";
    assert_eq!(
        tokens(text),
        [
            "App:namespace.declaration",
            "Box:class.declaration.abstract",
            "T:typeParameter.declaration",
            "@@count:property.declaration.static",
            "@value:property.declaration",
            "T:typeParameter",
            "getter:macro",
            "active:property.declaration",
            "Bool:type",
            "build:method.declaration.static",
            "input:parameter.declaration",
            "T:typeParameter",
            "copy:variable.declaration",
            "input:parameter",
            "copy:variable",
            "copy:variable",
            "copy:variable",
            "each:method",
            "item:parameter.declaration",
            "item:parameter",
            "show:method",
            "value:parameter",
            "copy:variable",
        ]
    );
}

#[test]
fn paths_annotations_macros_and_constants_exclude_delimiters_and_literal_content() {
    let text = "annotation Event
end
@[App::Event]
struct App::Item
  VERSION = 1
end
enum Color
  Red
  Blue = 2
end
Color::Blue
macro emit(field)
  def {{field}}; end
end
emit(:title)";
    assert_eq!(
        tokens(text),
        [
            "Event:interface.declaration",
            "App:namespace",
            "Event:decorator",
            "App:namespace",
            "Item:struct.declaration",
            "VERSION:variable.declaration.readonly",
            "Color:enum.declaration",
            "Red:enumMember.declaration.readonly",
            "Blue:enumMember.declaration.readonly",
            "Color:namespace",
            "Blue:enumMember.readonly",
            "emit:macro.declaration",
            "field:parameter.declaration",
            "field:parameter",
            "emit:macro"
        ]
    );
}

#[test]
fn literal_text_is_untouched_but_interpolation_reenters_the_current_scope() {
    let text = "def café(name : String)\r\n \"🚀 name #{name.upcase}\"; /name/; :name; %w(name); 'n' # name\r\nend\r\ncafé(\"💎\")";
    assert_eq!(
        tokens(text),
        [
            "café:function.declaration",
            "name:parameter.declaration",
            "String:type",
            "name:parameter",
            "upcase:method",
            "café:function"
        ]
    );
}

#[test]
fn block_scopes_shadow_without_leaking_parameters() {
    let text = "x = 1\nlist.each { |x| show(x) }\nshow(x)\n";
    assert_eq!(
        tokens(text),
        [
            "x:variable.declaration",
            "each:method",
            "x:parameter.declaration",
            "show:function",
            "x:parameter",
            "show:function",
            "x:variable"
        ]
    );
}

#[test]
fn embedded_crystal_uses_original_positions_and_ignores_html_and_escaped_tags() {
    let text =
        "💡<% x = 1 %>hello <%= x.succ %>\r\n<%# ignored. %> <%%= ignored + %> <div>broken(</div>";
    assert_eq!(
        tokens(text),
        ["x:variable.declaration", "x:variable", "succ:method"]
    );
}

#[test]
fn edits_refresh_the_highlights_and_stale_edits_do_not_roll_them_back() {
    let mut s = Server::default();
    let text = "def ok(x)\n x\nend";
    open(&mut s, text);
    let read = |s: &mut Server| ask(s, "semanticTokens/full");
    let first = read(&mut s);
    assert_eq!(read(&mut s), first);
    let change = |s: &mut Server, version: i32, text: &str| {
        request(
            s,
            "textDocument/didChange",
            json!({"textDocument":{"uri":URI,"version":version},"contentChanges":[{"text":text}]}),
        );
    };
    change(&mut s, 3, "foo.");
    let broken = read(&mut s);
    assert_ne!(first, broken);
    change(&mut s, 2, text);
    assert_eq!(read(&mut s), broken);
    change(&mut s, 4, text);
    assert_eq!(read(&mut s), first);
    request(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":URI}}),
    );
    open(&mut s, "");
    assert_eq!(read(&mut s), json!({"data":[]}));
}

#[test]
fn implicit_receivers_leave_dots_and_whitespace_to_the_grammar() {
    let source = "xs.map(&.   café.upcase)\nxs.each(&.@name)\nxs.map(&.as?(String))\ncase x\nwhen .present? then 1\nend";
    assert_eq!(
        tokens(source),
        [
            "map:method",
            "café:method",
            "upcase:method",
            "each:method",
            "@name:property",
            "map:method",
            "as?:method",
            "String:type",
            "present?:method",
        ]
    );
}

#[test]
fn macro_builtins_leave_real_instance_variables_alone() {
    let source = "@type = 1\n{{ @type.name }}\n{{ @def }}\n{% if @caller %}\n{{ @top_level }}\n{% end %}\n@type";
    assert_eq!(
        tokens(source),
        [
            "@type:property.declaration",
            "name:method",
            "@type:property"
        ]
    );
}

#[test]
fn generated_names_never_overlap_tokens_in_their_arguments() {
    let source = "macro f(a)\n{% %tmp{a} = a %}\n{{ %tmp{a} }}\nend";
    assert_eq!(
        tokens(source),
        [
            "f:macro.declaration",
            "a:parameter.declaration",
            "%tmp:variable.declaration",
            "a:parameter",
            "a:parameter",
            "%tmp:variable",
            "a:parameter",
        ]
    );
    assert_eq!(
        tokens("name = :Foo\nFoo::{{name}}::More.new\n::Foo::Bar"),
        [
            "name:variable.declaration",
            "name:variable",
            "new:method",
            "Foo:namespace",
            "Bar:type"
        ]
    );
}

#[test]
fn rescue_clauses_do_not_pop_the_enclosing_scope() {
    let source = "begin\n  value\nrescue ex\n  ex\nend\nx = 1\nx\nex";
    assert_eq!(
        tokens(source),
        [
            "ex:variable.declaration",
            "ex:variable",
            "x:variable.declaration",
            "x:variable"
        ]
    );
}
