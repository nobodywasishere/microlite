use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/src/main.cr";
const USER: &str = "file:///app/user.cr";
const LIB: &str = "class User\n  def name : String\n    \"hello\"\n  end\n  def self.fetch : User\n    new\n  end\nend\n";

fn open(server: &mut Server, uri: &str, text: &str) {
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}));
}
fn disk(server: &mut Server, uri: &str, text: &str) {
    server.index_source(uri, Some(text), None);
}
fn at(server: &mut Server, method: &str, line: u32, character: u32) -> Value {
    let response = server
        .request(
            json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":MAIN},"position":{"line":line,"character":character}
            }}),
        )
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn reopened_type_has_one_hover_signature_and_all_definition_locations() {
    let mut server = Server::default();
    disk(
        &mut server,
        USER,
        "struct Count\nend\n# A quantity.\nstruct Count\nend\n",
    );
    open(
        &mut server,
        MAIN,
        "require \"../user\"\nstruct Count\nend\ndef show(x : Count)\nend\n",
    );

    let definitions = at(&mut server, "definition", 3, 14);
    assert_eq!(definitions.as_array().unwrap().len(), 3, "{definitions}");
    assert_eq!(
        at(&mut server, "hover", 3, 14)["contents"]["value"],
        "```crystal\nstruct Count\n```\n\nA quantity."
    );
}

#[test]
fn union_hover_keeps_distinct_signatures_in_dispatch_order() {
    let mut server = Server::default();
    open(
        &mut server,
        MAIN,
        r#"struct A
  def value : String; ""; end
end
struct B
  def value : Bool; true; end
end
struct C
  def value : String; ""; end
end
def show(x : A | B | C)
  x.value
end"#,
    );
    assert_eq!(
        at(&mut server, "hover", 10, 5)["contents"]["value"],
        "def value : String\ndef value : Bool"
    );
}

#[test]
fn unsaved_overrides_are_versioned_and_close_restores_disk() {
    let mut server = Server::default();
    disk(&mut server, USER, LIB);
    disk(&mut server, "file:///app/spec.cr", LIB);
    open(
        &mut server,
        MAIN,
        "require \"../user\"\nu = User.new\nu.name\n",
    );
    let target = at(&mut server, "definition", 2, 3);
    assert_eq!(target.as_array().unwrap().len(), 1);
    assert_eq!(target[0]["uri"], USER);
    assert_eq!(target[0]["range"]["start"]["line"], 1);
    assert_eq!(
        at(&mut server, "hover", 2, 0)["contents"]["value"],
        "u : User"
    );
    open(&mut server, USER, LIB);
    for (version, text) in [(3, LIB.replace("name", "nickname")), (2, LIB.to_owned())] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":USER,"version":version},"contentChanges":[{"text":text}]
        }}));
    }
    assert_eq!(at(&mut server, "definition", 2, 3), json!([]));
    assert_eq!(at(&mut server, "completion", 2, 2)[0]["label"], "nickname");
    server
        .request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":USER}}}));
    assert_eq!(at(&mut server, "definition", 2, 3), target);
}

#[test]
fn uncalled_method_uses_parameter_type_and_local_alias() {
    let mut server = Server::default();
    disk(&mut server, USER, LIB);
    open(
        &mut server,
        MAIN,
        "require \"../user\"\ndef show(x : User)\n  u = x\n  u.name\nend\n",
    );
    assert_eq!(
        at(&mut server, "definition", 3, 2)[0]["range"]["start"]["line"],
        2
    );
    assert_eq!(at(&mut server, "definition", 3, 5)[0]["uri"], USER);
    assert_eq!(
        at(&mut server, "hover", 3, 5)["contents"]["value"],
        "def name : String"
    );
}

#[test]
fn follows_cyclic_requires_and_distinguishes_class_methods() {
    let mut server = Server::default();
    disk(&mut server, USER, &format!("require \"./src/main\"\n{LIB}"));
    open(
        &mut server,
        MAIN,
        "require \"../user.cr\"\nUser.fetch.name\n",
    );
    assert_eq!(at(&mut server, "definition", 0, 13)[0]["uri"], USER);
    assert_eq!(at(&mut server, "completion", 1, 5)[0]["label"], "fetch");
    assert_eq!(at(&mut server, "completion", 1, 11)[0]["label"], "name");
    assert_eq!(at(&mut server, "definition", 1, 13)[0]["uri"], USER);
}

#[test]
fn typing_dot_at_end_of_buffer_completes() {
    let mut server = Server::default();
    disk(&mut server, USER, LIB);
    open(&mut server, MAIN, "require \"../user\"\nu = User.new\nu.");
    assert_eq!(at(&mut server, "completion", 2, 2)[0]["label"], "name");
}

#[test]
fn nested_names_and_unicode_offsets() {
    let mut server = Server::default();
    open(
        &mut server,
        MAIN,
        "module App\nclass User\nend\n\"🚀\"; User.new\nend\n",
    );
    let target = at(&mut server, "definition", 3, 7);
    assert_eq!(target[0]["range"]["start"], json!({"line":1,"character":6}));
}

#[test]
fn completion_in_unfinished_method_preserves_the_next_definition() {
    let mut server = Server::default();
    disk(&mut server, USER, LIB);
    open(
        &mut server,
        MAIN,
        "require \"../user\"\ndef show(x : User)\n  x.\nend\ndef after\n  User.fetch\nend\n",
    );
    assert_eq!(at(&mut server, "completion", 2, 4)[0]["label"], "name");
    assert_eq!(at(&mut server, "definition", 5, 8)[0]["uri"], USER);
}

#[test]
fn local_completion_respects_declaration_order_and_method_boundaries() {
    let mut server = Server::default();
    open(
        &mut server,
        MAIN,
        "other = 0\ndef show(person : User)\n  prior = person\n  p\n  post = 2\nend\n",
    );
    let items = at(&mut server, "completion", 3, 3);
    assert_eq!(items.as_array().unwrap().len(), 2);
    assert_eq!(items[0]["label"], "prior");
    assert_eq!(items[1]["label"], "person");
    let all = at(&mut server, "completion", 3, 2);
    assert!(
        !all.as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "other")
    );
}

#[test]
fn relative_globs_include_open_files_once_and_visit_files_before_directories() {
    let mut server = Server::default();
    let nested = "file:///app/src/models/a/user.cr";
    let root = "file:///app/src/models/base.cr";
    let later = "file:///app/src/models/zebra.cr";
    disk(&mut server, nested, LIB);
    disk(&mut server, root, "class Base\nend");
    open(&mut server, root, "class Updated\nend");
    open(&mut server, later, "class Zebra\nend");
    disk(&mut server, "file:///app/src/models_spec/user.cr", LIB);
    open(&mut server, MAIN, "require \"./models/*\"\nUser.new\n");
    assert_eq!(at(&mut server, "definition", 1, 2), json!([]));
    open(&mut server, MAIN, "require \"./models/**\"\nUser.new\n");
    let paths = at(&mut server, "definition", 0, 12);
    assert_eq!(
        paths
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["uri"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [root, later, nested]
    );
    assert_eq!(at(&mut server, "definition", 1, 2)[0]["uri"], nested);
}

#[test]
fn annotated_fields_and_constructor_parameters_are_visible_across_methods() {
    let mut server = Server::default();
    disk(&mut server, USER, LIB);
    open(
        &mut server,
        MAIN,
        "require \"../user\"\nclass View\n  @editor : User\n  def initialize(@author : User)\n  end\n  def show\n    @author.name\n    @editor.name\n  end\nend\n",
    );
    for (line, declaration) in [(6, 3), (7, 2)] {
        let field = at(&mut server, "definition", line, 6);
        assert_eq!(field[0]["range"]["start"]["line"], declaration);
        assert_eq!(at(&mut server, "definition", line, 13)[0]["uri"], USER);
        assert_eq!(at(&mut server, "completion", line, 12)[0]["label"], "name");
    }
}

#[test]
fn return_restrictions_are_resolved_where_the_method_is_defined() {
    let mut server = Server::default();
    disk(&mut server, USER, &format!("module App\n{LIB}end\n"));
    open(
        &mut server,
        MAIN,
        "require \"../user\"\nApp::User.fetch.name\n",
    );
    assert_eq!(at(&mut server, "definition", 1, 18)[0]["uri"], USER);
}

#[test]
fn a_returned_parameter_keeps_each_callers_type() {
    let mut server = Server::default();
    disk(
        &mut server,
        USER,
        &format!("{LIB}\ndef second(a, b)\n  b\nend\n"),
    );
    open(
        &mut server,
        MAIN,
        "require \"../user\"\ndef unused(x : User)\n  a = second(nil, x)\n  b = second(x, \"hi\")\n  a.name\n  b.name\n  second(nil, x).name\nend\n",
    );
    assert_eq!(
        at(&mut server, "hover", 4, 2)["contents"]["value"],
        "a : User"
    );
    assert_eq!(
        at(&mut server, "hover", 5, 2)["contents"]["value"],
        "b : String"
    );
    assert_eq!(at(&mut server, "definition", 4, 5)[0]["uri"], USER);
    assert_eq!(at(&mut server, "definition", 5, 5), json!([]));
    assert_eq!(at(&mut server, "definition", 6, 18)[0]["uri"], USER);
    disk(
        &mut server,
        USER,
        &format!("{LIB}\ndef second(a, b)\n  a\nend\n"),
    );
    assert_eq!(at(&mut server, "definition", 4, 5), json!([]));
    assert_eq!(at(&mut server, "definition", 5, 5)[0]["uri"], USER);
}

#[test]
fn hover_at_the_first_assignment_includes_later_values() {
    let mut server = Server::default();
    open(
        &mut server,
        MAIN,
        "def unused(n : User)\n  x = 1\n  x = 2_147_483_648\n  b = 0xff_u8\n  f = 1.0_f32\n  x\nend\n",
    );
    for (line, column, ty) in [
        (0, 11, "n : User"),
        (1, 2, "x : Int32 | Int64"),
        (2, 2, "x : Int64"),
        (3, 2, "b : UInt8"),
        (4, 2, "f : Float32"),
        (5, 2, "x : Int64"),
    ] {
        assert_eq!(
            at(&mut server, "hover", line, column)["contents"]["value"],
            ty
        );
    }
}

#[test]
fn qualified_paths_follow_aliases_but_stop_at_the_selected_segment() {
    let mut server = Server::default();
    disk(
        &mut server,
        USER,
        "module Engine\n  class Item\n    def render : String\n    end\n  end\nend\nalias Short = Engine\nalias View = Short\n",
    );
    open(
        &mut server,
        MAIN,
        "require \"../user\"\ndef run(arg : View::Item)\n  arg.render\nend\n::View::Item.new.render\nView::It\n",
    );
    for (line, col, expected) in [
        (1, 15, 7),
        (1, 21, 1),
        (2, 7, 2),
        (4, 4, 7),
        (4, 9, 1),
        (4, 18, 2),
    ] {
        let result = at(&mut server, "definition", line, col);
        assert_eq!(
            result[0]["range"]["start"]["line"], expected,
            "{line}:{col} {result}"
        );
    }
    assert_eq!(at(&mut server, "completion", 5, 8)[0]["label"], "Item");
}

#[test]
fn namespace_aliases_respect_scope_and_terminate_on_cycles() {
    let mut server = Server::default();
    open(
        &mut server,
        MAIN,
        "module App\n  class Inner::Item\n  end\n  alias X = Inner\n  X::Item\nend\nalias A = B\nalias B = A\nA::Missing\n",
    );
    assert_eq!(
        at(&mut server, "definition", 4, 6)[0]["range"]["start"]["line"],
        1
    );
    assert_eq!(at(&mut server, "definition", 8, 5), json!([]));
}

#[test]
fn ordinary_constants_are_values_and_type_names_remain_classes() {
    let mut s = Server::default();
    open(
        &mut s,
        MAIN,
        "struct Int32\n  def round : Int32; self; end\nend\nLIMIT = 5\ncopy = LIMIT\ncopy.round\nLIMIT.round\nklass = Int32\nklass\n",
    );
    assert_eq!(
        at(&mut s, "hover", 5, 0)["contents"]["value"],
        "copy : Int32"
    );
    for (line, col) in [(5, 6), (6, 7)] {
        assert_eq!(
            at(&mut s, "definition", line, col)[0]["range"]["start"]["line"],
            1
        );
    }
    assert_eq!(
        at(&mut s, "hover", 8, 0)["contents"]["value"],
        "klass : Int32.class"
    );
}

#[test]
fn generic_arguments_keep_the_lexical_namespace_of_their_declaration() {
    let mut s = Server::default();
    open(
        &mut s,
        MAIN,
        r#"class Item
  def size : Int32; 0; end
end
class Box(T)
  def [](i : Int) : T; raise ""; end
  def first : T; raise ""; end
end
module Shop
  class Item
    def size : Bool; false; end
  end
  def self.test(xs : Box(Item), ys : Box(::Item), boxes : Box(Box(Item)))
    xs[0].size
    xs.first.size
    ys.first.size
    boxes.first.first.size
    Box(Item).new.first.size
  end
end
"#,
    );
    for (line, col, expected) in [
        (12, 11, 9),
        (13, 14, 9),
        (14, 14, 1),
        (15, 23, 9),
        (16, 25, 9),
    ] {
        assert_eq!(
            at(&mut s, "definition", line, col)[0]["range"]["start"]["line"],
            expected,
            "line {line}"
        );
    }
}

#[test]
fn yielded_local_types_track_unsaved_library_edits_and_restore_on_close() {
    let mut server = Server::default();
    let lib = "def visit(&); item = 1; yield item; end";
    let hover = |server: &mut Server| at(server, "hover", 1, 12)["contents"]["value"].clone();
    disk(&mut server, USER, lib);
    open(&mut server, MAIN, "require \"../user\"\nvisit { |v| v }\n");
    assert_eq!(hover(&mut server), "v : Int32");
    open(&mut server, USER, &lib.replace('1', ":ok"));
    assert_eq!(hover(&mut server), "v : Symbol");
    server.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":USER,"version":2},
        "contentChanges":[{"text":lib.replace('1',"missing")}]
    }}));
    assert_eq!(hover(&mut server), "v : _");
    server
        .request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":USER}}}));
    assert_eq!(hover(&mut server), "v : Int32");
}

#[test]
fn constant_factory_results_keep_their_declaration_scope_and_follow_unsaved_changes() {
    let mut s = Server::default();
    let library = r#"module Transport
  class Port
    def self.open(index : Int32) : self; new; end
    def send; end
    def self.open(index : Int32, &) : String; yield; ""; end
  end
  STD = Port.open(2)
  LINE = Port.open(2) { }
end
class Port
  def self.open(index) : String; ""; end
end
class String
  def trim; end
end"#;
    disk(&mut s, USER, library);
    open(
        &mut s,
        MAIN,
        "require \"../user\"\nport = Transport::STD\nport.send\nTransport::STD.send\nTransport::LINE.trim\n",
    );
    assert_eq!(
        at(&mut s, "hover", 2, 0)["contents"]["value"],
        "port : Transport::Port"
    );
    for (line, col, dest) in [(2, 6, 3), (3, 16, 3), (4, 17, 13)] {
        let targets = at(&mut s, "definition", line, col);
        assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
        assert_eq!(targets[0]["uri"], USER);
        assert_eq!(targets[0]["range"]["start"]["line"], dest, "{targets}");
    }
    open(
        &mut s,
        USER,
        &library.replace(" : self; new", " : String; \"\""),
    );
    assert_eq!(
        at(&mut s, "hover", 2, 0)["contents"]["value"],
        "port : String"
    );
    assert_eq!(at(&mut s, "definition", 2, 6), json!([]));
}

#[test]
fn chained_constant_factories_follow_results_without_guessing_an_overload() {
    let mut s = Server::default();
    disk(
        &mut s,
        USER,
        r#"class Factory
  def self.select(value : String) : Ticket; Ticket.new; end
  def self.select(value : Bool) : Other; Other.new; end
  def self.create : self; new; end
  def ticket : Ticket; Ticket.new; end
end
class Ticket
  def read; end
end
class Other; end
ONE = Factory.create.ticket
AMBIGUOUS = Factory.select(unknown)"#,
    );
    open(
        &mut s,
        MAIN,
        "require \"../user\"\nONE.read\nAMBIGUOUS.read\n",
    );
    assert_eq!(
        at(&mut s, "definition", 1, 5)[0]["range"]["start"]["line"],
        7
    );
    assert_eq!(at(&mut s, "definition", 2, 11), json!([]));
}

#[test]
fn compound_writes_keep_the_definition_and_pointerof_finds_the_storage() {
    let mut server = Server::default();
    open(
        &mut server,
        MAIN,
        "n = uninitialized Int32\nn = 7\nn += 1\nn *= 2\np n\npointerof(n)\n",
    );
    for (line, col, expected) in [(2, 0, 1), (3, 0, 1), (4, 2, 1), (5, 10, 0)] {
        let locations = at(&mut server, "definition", line, col);
        assert_eq!(locations.as_array().unwrap().len(), 1, "{line}");
        assert_eq!(
            locations[0]["range"]["start"],
            json!({"line":expected, "character":0}),
            "{line}"
        );
    }
}

#[test]
fn abstract_calls_keep_the_contract_and_applicable_implementations() {
    let mut s = Server::default();
    open(
        &mut s,
        MAIN,
        "module Job\n  abstract def run(x : String)\nend\nclass Work\n  include Job\n  def run(x : String); end\n  def run(x : Int32); end\nend\ndef use(j : Job)\n  j.run(\"ok\")\nend",
    );
    let result = at(&mut s, "definition", 9, 5);
    let lines: Vec<_> = result
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["range"]["start"]["line"].clone())
        .collect();
    assert_eq!(lines, vec![json!(1), json!(5)]);
}

#[test]
fn generic_type_navigation_tracks_field_edits_without_binding_all_callers() {
    let mut s = Server::default();
    let lib = "class Record; end\nclass Note; end\nclass Owner\n  @pool : Pool(Record)\nend";
    disk(&mut s, USER, lib);
    open(
        &mut s,
        MAIN,
        "require \"../user\"\nclass Pool(T)\n  def delete(item : T)\n    item\n  end\nend",
    );
    for (version, text, expected) in [
        (1, lib.to_owned(), Some(0)),
        (2, lib.replace("Pool(Record)", "Pool(Note)"), Some(1)),
        (
            3,
            format!("{lib}\nclass Other\n  @pool : Pool(Note)\nend"),
            None,
        ),
        (4, lib.to_owned(), Some(0)),
    ] {
        if version == 1 {
            open(&mut s, USER, &text);
        } else {
            s.request(json!({"method":"textDocument/didChange","params":{
                "textDocument":{"uri":USER,"version":version},"contentChanges":[{"text":text}]
            }}));
        }
        let result = at(&mut s, "typeDefinition", 3, 5);
        if let Some(line) = expected {
            assert_eq!(result[0]["range"]["start"]["line"], line, "{result}");
            assert_eq!(result[0]["uri"], USER);
        } else {
            assert_eq!(result, json!([]));
        }
    }
}

#[test]
fn inherited_proc_and_yield_results_stay_local_to_each_specialization() {
    let mut server = Server::default();
    disk(
        &mut server,
        USER,
        r#"class Red
  def red; end
end
class Blue
  def blue; end
end
class Green
  def green; end
end
class Source(T)
  def initialize(@factory : Proc(T)); end
  def take
    @factory.call
  end
  def visit(& : T ->)
    yield take
  end
end
class Child(U) < Source(U); end"#,
    );
    let source = "require \"../user\"\ndef run(a : Child(Red), b : Child(Blue))\n  a.visit { |x| x.red }\n  b.visit { |y| y.blue }\n  result = a.take\n  other = b.take\nend";
    open(&mut server, MAIN, source);
    for (version, ty, line) in [(1, "Red", 0), (2, "Green", 6), (3, "Red", 0)] {
        if version != 1 {
            server.request(json!({"method":"textDocument/didChange","params":{
                "textDocument":{"uri":MAIN,"version":version},
                "contentChanges":[{"text":source.replace("Red",ty).replace(".red",&format!(".{}",ty.to_lowercase()))}]
            }}));
        }
        for (row, var, expected, target) in [(2, "x", ty, line), (3, "y", "Blue", 3)] {
            assert_eq!(
                at(&mut server, "hover", row, 16)["contents"]["value"],
                format!("{var} : {expected}")
            );
            assert_eq!(
                at(&mut server, "typeDefinition", row, 16)[0]["range"]["start"]["line"],
                target
            );
            let completion = at(&mut server, "completion", row, 18);
            assert!(
                completion
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["label"] == expected.to_lowercase()),
                "{completion}"
            );
        }
        let hints=server.request(json!({"method":"textDocument/inlayHint","id":1,"params":{
            "textDocument":{"uri":MAIN},"range":{"start":{"line":4,"character":0},"end":{"line":6,"character":0}}
        }})).unwrap();
        for (row, expected) in [(4, ty), (5, "Blue")] {
            assert!(
                hints["result"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|h| h["position"]["line"] == row && h["label"] == format!(": {expected}")),
                "{hints}"
            );
        }
    }
}

#[test]
fn constant_and_constructor_lookup_ignore_declaration_formatting() {
    for qualifier in ["alias\t", "private alias "] {
        let mut s = Server::default();
        open(
            &mut s,
            MAIN,
            &format!(
                "module Catalog\n  class\tEntry\n    def title; end\n  end\n  {qualifier}Row = Entry\n  Row.new.title\n  Entry.new\nend"
            ),
        );
        let title = at(&mut s, "definition", 5, 11);
        assert_eq!(
            title[0]["range"]["start"]["line"], 2,
            "{qualifier}: {title}"
        );
        let new = at(&mut s, "definition", 6, 9);
        assert_eq!(new[0]["range"]["start"]["line"], 1, "{qualifier}: {new}");
    }
}

#[test]
fn an_abstract_call_with_many_implementations_lists_only_the_contract() {
    for (count, expected) in [(4, 5), (5, 1)] {
        let mut s = Server::default();
        let types: String = (0..count)
            .map(|i| format!("class Work{i}\n  include Job\n  def run; end\nend\n"))
            .collect();
        let source = format!(
            "def use(job : Job)\n  job.run\nend\nmodule Job\n  abstract def run\nend\n{types}"
        );
        open(&mut s, MAIN, &source);
        let definitions = at(&mut s, "definition", 1, 7);
        assert_eq!(
            definitions.as_array().unwrap().len(),
            expected,
            "{definitions}"
        );
        assert_eq!(definitions[0]["range"]["start"]["line"], 4);
        let bodies = at(&mut s, "implementation", 1, 7);
        assert_eq!(bodies.as_array().unwrap().len(), count, "{bodies}");
    }
}

#[test]
fn a_private_type_stays_in_its_file() {
    let private = "private class Stamp\nend\n";
    let public = "class Stamp\nend\n";
    for (own, other, expected) in [
        (private, private, vec![MAIN]),
        (private, public, vec![MAIN]),
        ("", private, vec![]),
        ("", public, vec![USER]),
        (public, public, vec![MAIN, USER]),
    ] {
        let mut s = Server::default();
        disk(&mut s, USER, other);
        open(&mut s, MAIN, &format!("Stamp\nrequire \"../user\"\n{own}"));
        let targets = at(&mut s, "definition", 0, 1);
        let mut files: Vec<_> = targets
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["uri"].as_str().unwrap())
            .collect();
        files.sort();
        assert_eq!(files, expected, "{own:?} {other:?}");
    }
}

#[test]
fn inherited_documentation_replaces_its_marker() {
    let source = "class Fare
  # Returns the fare in cents.
  def price; end
  def refund; end
end
class Weekend < Fare
  # :inherit:
  def price; end
  # :inherit:
  def refund; end
end
class Holiday < Weekend
  # Doubles on holidays.
  #
  # :inherit:
  def price; end
end
Weekend.new.price
Holiday.new.price
Weekend.new.refund
Weekend.new.pri";
    let mut s = Server::default();
    open(&mut s, MAIN, source);
    let mut hover = |line| at(&mut s, "hover", line, 13)["contents"]["value"].clone();
    assert_eq!(
        hover(17),
        "```crystal\ndef price : Nil\n```\n\nReturns the fare in cents."
    );
    assert_eq!(
        hover(18),
        "```crystal\ndef price : Nil\n```\n\nDoubles on holidays.\n\nReturns the fare in cents."
    );
    assert_eq!(hover(19), "def refund : Nil");
    let items = at(&mut s, "completion", 20, 15).to_string();
    assert!(items.contains("Returns the fare in cents."), "{items}");
    assert!(!items.contains(":inherit:"), "{items}");
}

#[test]
fn hover_shows_why_a_method_is_deprecated() {
    for (annotation, docs) in [
        (
            r#"@[Deprecated("Use `run(\"now\")`")]"#,
            "\n\n**Deprecated:** Use `run(\"now\")`",
        ),
        ("@[Deprecated]", "\n\n**Deprecated**"),
        (
            "# Runs it.\n@[AlwaysInline]\n@[::Deprecated(\"Use run\")]",
            "\n\n**Deprecated:** Use run\n\nRuns it.",
        ),
        ("@[DeprecatedSoon]", ""),
    ] {
        let mut s = Server::default();
        open(
            &mut s,
            MAIN,
            &format!("start\n{annotation}\ndef start; end"),
        );
        let hover = at(&mut s, "hover", 0, 2)["contents"]["value"].clone();
        let expected = if docs.is_empty() {
            "def start : Nil".into()
        } else {
            format!("```crystal\ndef start : Nil\n```{docs}")
        };
        assert_eq!(hover, expected);
    }
}
