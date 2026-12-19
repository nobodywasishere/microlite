//! A receiver may acquire all of its required operations through includes.
use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/main.cr";
const LIB: &str = "file:///app/ports.cr";
const MEMBERS: &str = r#"module Input
  def read; end
end
module Output
  def write(x : Int32); end
end
"#;
const PIPE: &str = "class Pipe\n include Input\n include Output\nend\n";

fn workspace(lib: &str) -> Server {
    let mut s = Server::default();
    s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":lib}}));
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{
        "uri":MAIN,"version":1,"text":"require \"./ports\"\ndef copy(port)\n  port.read\n  port.write(1)\nend"
    }}}));
    s
}

fn query(s: &mut Server, method: &str, line: usize, character: usize) -> Value {
    let reply = s
        .request(
            json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":MAIN}, "position":{"line":line,"character":character}
            }}),
        )
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn check(s: &mut Server, ty: Option<&str>) {
    let hover = query(s, "hover", 1, 10);
    assert_eq!(
        hover["contents"]["value"],
        ty.map_or_else(|| "port : _".to_owned(), |name| format!("port : ~{name}")),
        "{hover}"
    );
}

#[test]
fn combined_type_navigates_to_the_two_independent_declarations() {
    let mut s = workspace(&format!("{MEMBERS}{PIPE}"));
    check(&mut s, Some("Pipe"));
    for (line, target) in [(2, 1), (3, 4)] {
        let locations = query(&mut s, "definition", line, 8);
        assert_eq!(locations.as_array().unwrap().len(), 1, "{locations}");
        assert_eq!(locations[0]["uri"], LIB);
        assert_eq!(locations[0]["range"]["start"]["line"], target);
    }
}

#[test]
fn inherited_and_transitive_capabilities_survive_reopenings_and_cycles() {
    let wrappers = r#"class Base
  include Input
end
module Layer(T)
  include Output
end
module Outer
  include Layer(Int32)
end
class Pipe < Base
end
class Pipe
  include Outer
end
class Child < Pipe
  include Outer
end"#;
    check(
        &mut workspace(&format!("{MEMBERS}{wrappers}")),
        Some("Pipe"),
    );
    let cycle = "module A; include B; include Input; end\nmodule B; include A; end\nclass Pipe; include B; include Output; end";
    check(&mut workspace(&format!("{MEMBERS}{cycle}")), Some("Pipe"));
    let record = "record Pipe, id : Int32 do\n include Input\n include Output\nend";
    check(&mut workspace(&format!("{MEMBERS}{record}")), Some("Pipe"));
}

#[test]
fn namespace_collisions_and_overrides_do_not_supply_missing_operations() {
    let extra = r#"module Elsewhere
  module Input
    def other; end
  end
  class Decoy
    include Input
    include Output
  end
end
class Hidden
  include Input
  include Output
  private def read; end
end"#;
    check(&mut workspace(&format!("{MEMBERS}{extra}")), None);
    check(
        &mut workspace(&format!("{MEMBERS}{PIPE}{extra}")),
        Some("Pipe"),
    );
}

#[test]
fn ambiguous_owners_can_still_agree_on_individual_methods() {
    let other = "class Other; include Input; include Output; end";
    let mut s = workspace(&format!("{MEMBERS}{PIPE}{other}"));
    check(&mut s, None);
    for (line, target) in [(2, 1), (3, 4)] {
        let jump = query(&mut s, "definition", line, 8);
        assert_eq!(jump.as_array().unwrap().len(), 1);
        assert_eq!(jump[0]["uri"], LIB);
        assert_eq!(jump[0]["range"]["start"]["line"], target);
    }

    let other = "class Other; def read; end; def write(x : Int32); end; end";
    let mut s = workspace(&format!("{MEMBERS}{PIPE}{other}"));
    check(&mut s, None);
    for line in [2, 3] {
        assert_eq!(query(&mut s, "definition", line, 8), json!([]));
    }
}

#[test]
fn a_truncated_search_cannot_claim_a_unique_implementation() {
    let mut source = format!("{MEMBERS}{PIPE}");
    for i in 0..1024 {
        source.push_str(&format!("class Source{i}; include Input; end\n"));
    }
    // The first owner appears to satisfy both requirements. The search
    // cannot prove uniqueness within its edge budget.
    check(&mut workspace(&source), None);
}

#[test]
fn include_changes_recompute_cached_positive_and_negative_answers() {
    let mut s = workspace(&format!("{MEMBERS}{PIPE}"));
    s.request(json!({"method":"microlite/file","params":{
        "uri":"file:///app/hidden.cr","text":"class Other; include Input; include Output; end"
    }}));
    check(&mut s, Some("Pipe"));
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":LIB, "version":1, "text":format!("{MEMBERS}class Pipe; include Input; end")
        }}}),
    );
    check(&mut s, None);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":LIB}}}));
    check(&mut s, Some("Pipe"));
}

#[test]
fn top_level_includes_expose_required_helpers_until_removed() {
    let mut s = Server::default();
    let imports = "file:///app/imports.cr";
    let helpers = "module Helpers\n  def matches(value) : Bool; true; end\nend\nmodule DSL\n  include Helpers\nend";
    s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":helpers}}));
    s.request(json!({"method":"microlite/file","params":{"uri":imports,"text":"require \"./ports\"\ninclude DSL"}}));
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{
        "uri":MAIN,"version":1,"text":"require \"./imports\"\ntrue.should matches(1)\nclass Example\n  def run\n    matches(2)\n  end\nend"
    }}}));
    for (line, col) in [(1, 14), (4, 6)] {
        assert_eq!(query(&mut s, "definition", line, col)[0]["uri"], LIB);
        let hover = query(&mut s, "hover", line, col);
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("def matches"),
            "{hover}"
        );
        let items = query(&mut s, "completion", line, col);
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["label"] == "matches"),
            "{items}"
        );
    }
    s.request(
        json!({"method":"microlite/file","params":{"uri":imports,"text":"require \"./ports\""}}),
    );
    assert_eq!(query(&mut s, "definition", 1, 14), json!([]));
}
