use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///app/main.cr";

fn rpc(s: &mut Server, method: &str, params: Value) -> Value {
    let reply = s
        .request(json!({"id":1, "method":method, "params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn open(s: &mut Server, source: &str) {
    rpc(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":URI,"text":source,"version":1}}),
    );
}

fn definition(s: &mut Server, source: &str, call: &str) -> Value {
    let line = source.lines().position(|l| l == call).unwrap();
    let character = call.rfind('.').unwrap() + 2;
    rpc(
        s,
        "textDocument/definition",
        json!({"textDocument":{"uri":URI},"position":{"line":line,"character":character}}),
    )
}

fn points_to(s: &mut Server, source: &str, call: &str, token: &str) {
    let result = definition(s, source, call);
    let (line, text) = source
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(token))
        .unwrap();
    let character = text.split_once(token).unwrap().0.encode_utf16().count();
    assert_eq!(
        result,
        json!([{"uri":URI,"range":{
            "start":{"line":line,"character":character},
            "end":{"line":line,"character":character + token.encode_utf16().count()}
        }}]),
        "{call}"
    );
}

#[test]
fn method_added_receives_the_new_instance_def_and_follows_unsaved_edits() {
    let source = r#"class Example
  def existing; end
  macro method_added(method)
    {% if method.visibility == :private && method.args.size == 1 && @type.has_method?(method.name) %}
      def self.{{ method.name }}_{{method.args.first.name}} : {{method.return_type}}
        nil
      end
    {% end %}
  end
  def spacer; end
  private def perform(item : Int32) : Nil; end
  private def self.helper(item : Int32) : Nil; end
end
Example.perform_item
Example.helper_item
Example.perform_value"#;
    let mut s = Server::default();
    open(&mut s, source);
    points_to(&mut s, source, "Example.perform_item", "perform");
    assert_eq!(definition(&mut s, source, "Example.helper_item"), json!([]));
    let shifted = source.replace("def spacer; end", "def spacer\n    nil\n  end");
    rpc(
        &mut s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":URI,"version":2},"contentChanges":[{"text":shifted}]}),
    );
    points_to(&mut s, &shifted, "Example.perform_item", "perform");
    let edited = shifted.replace("perform(item", "perform(value");
    rpc(
        &mut s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":URI,"version":3},"contentChanges":[{"text":edited}]}),
    );
    points_to(&mut s, &edited, "Example.perform_value", "perform");
    assert_eq!(
        definition(&mut s, &edited, "Example.perform_item"),
        json!([])
    );
}

#[test]
fn hooks_run_in_order_only_on_subsequent_defs_of_their_own_type() {
    let source = r#"class Parent
  def earlier; end
  macro method_added(d)
    def wrapped_{{d.name}}; end
  end
  macro method_added(d)
    {% if @type.has_method?("wrapped_#{d.name}") %}
      def self.checked_{{d.name}}; end
    {% end %}
  end
  def fresh; end
  def self.static; end
end
class Child < Parent
  def other; end
end
class Parent
  def reopened; end
end
Parent.new.wrapped_fresh
Parent.checked_fresh
Parent.new.wrapped_earlier
Parent.new.wrapped_static
Parent.new.wrapped_wrapped_fresh
Child.new.wrapped_other
Parent.new.wrapped_reopened"#;
    let mut s = Server::default();
    open(&mut s, source);
    points_to(&mut s, source, "Parent.new.wrapped_fresh", "fresh");
    points_to(&mut s, source, "Parent.checked_fresh", "fresh");
    points_to(&mut s, source, "Parent.new.wrapped_reopened", "reopened");
    for call in [
        "Parent.new.wrapped_earlier",
        "Parent.new.wrapped_static",
        "Parent.new.wrapped_wrapped_fresh",
        "Child.new.wrapped_other",
    ] {
        assert_eq!(definition(&mut s, source, call), json!([]), "{call}");
    }
}

#[test]
fn ordinary_macro_output_triggers_the_hook_but_hook_expansions_never_reenter_it() {
    let source = r#"class Item
  macro implement(name)
    def {{name.id}}; end
  end
  macro method_added(d)
    implement wrapped_{{d.name}}
  end
  implement :total
end
Item.new.wrapped_total
Item.new.wrapped_wrapped_total"#;
    let mut s = Server::default();
    open(&mut s, source);
    let targets = definition(&mut s, source, "Item.new.wrapped_total");
    assert_eq!(targets[0]["range"]["start"]["line"], 7, "{targets}");
    assert_eq!(
        definition(&mut s, source, "Item.new.wrapped_wrapped_total"),
        json!([])
    );
}

#[test]
fn an_include_can_install_a_hook_for_later_declarations() {
    let source = r#"module Notify
  macro included
    macro method_added(m)
      def self.notify_\{{m.name}}; end
    end
  end
end
class Worker
  def early; end
  include Notify
  def late; end
  {% if @type.has_method?(:late) && @type.class.has_method?(:notify_late) %}
    def self.seen; end
  {% end %}
end
Worker.notify_early
Worker.notify_late
Worker.seen"#;
    let mut s = Server::default();
    open(&mut s, source);
    points_to(&mut s, source, "Worker.notify_late", "late");
    assert_eq!(definition(&mut s, source, "Worker.notify_early"), json!([]));
    assert_eq!(definition(&mut s, source, "Worker.seen")[0]["uri"], URI);
}

#[test]
fn hooks_installed_by_dependencies_observe_reopened_types_only_in_the_reachable_program() {
    let mut s = Server::default();
    let dependency = r#"class Queue
  {% if true %}
    macro method_added(method)
      def self.on_\{{method.name}}; end
    end
  {% end %}
end"#;
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":"file:///app/queue.cr","text":dependency}),
    );
    let source = "require \"./queue\"\nclass Queue\n  def push; end\nend\nQueue.on_push";
    open(&mut s, source);
    points_to(&mut s, source, "Queue.on_push", "push");
    let edited = source.replace("require", "# require");
    rpc(
        &mut s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":URI,"version":2},"contentChanges":[{"text":edited}]}),
    );
    assert_eq!(definition(&mut s, &edited, "Queue.on_push"), json!([]));
}

#[test]
fn hooks_do_not_replay_methods_from_already_loaded_files() {
    let mut s = Server::default();
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":"file:///app/base.cr","text":"class Root\n  def initial; end\nend"}),
    );
    let source = r#"require "./base"
class Root
  macro method_added(m)
    def self.on_{{m.name}}; end
  end
  def additional; end
end
Root.on_initial
Root.on_additional"#;
    open(&mut s, source);
    points_to(&mut s, source, "Root.on_additional", "additional");
    assert_eq!(definition(&mut s, source, "Root.on_initial"), json!([]));
}

#[test]
fn invalid_arity_and_unsupported_operations_do_not_emit_partial_declarations() {
    let source = r#"class Event
  macro method_added(a, b)
    def self.invalid; end
  end
  macro method_added(d)
    def self.incomplete; end
    {{ env("HOME") }}
  end
  macro method_added(d)
    def self.record_{{d.name}}; end
  end
  def append; end
end
Event.invalid
Event.incomplete
Event.record_append"#;
    let mut s = Server::default();
    open(&mut s, source);
    assert_eq!(definition(&mut s, source, "Event.invalid"), json!([]));
    assert_eq!(definition(&mut s, source, "Event.incomplete"), json!([]));
    points_to(&mut s, source, "Event.record_append", "append");
}

#[test]
fn shared_dependency_expands_before_every_consumer_in_either_import_order() {
    for (first, second) in [("table", "consumer"), ("consumer", "table")] {
        let mut s = Server::default();
        let table = r#"{% begin %}
  {% names = [:run] %}
  TABLE = {{ names }}
  {{ "SECOND".id }} = [:other]
{% end %}"#;
        let consumer = r#"require "./table"
class Actions
  {% for name in TABLE + SECOND %}
    def self.{{ name.id }}; end
  {% end %}
end"#;
        for (name, text) in [("table", table), ("consumer", consumer)] {
            rpc(
                &mut s,
                "microlite/file",
                json!({"uri":format!("file:///app/{name}.cr"), "text":text}),
            );
        }
        let source = format!("require \"./{first}\"\nrequire \"./{second}\"\nActions.run");
        open(&mut s, &source);
        let result = definition(&mut s, &source, "Actions.run");
        assert_eq!(
            result[0]["uri"], "file:///app/consumer.cr",
            "{source} => {result}"
        );
    }
}
