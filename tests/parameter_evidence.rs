use microlite::Server;
use serde_json::{Value, json};

const BASE: &str = r#"module Draw
  class Canvas
    def pixels : Int32; 1; end
  end
  class Shape; end
  class Circle < Shape; end
  class Square < Shape; end
  alias Glyph = Circle | Square

  class Painter
    def paint(canvas : Canvas, item : Shape, *opts); end
  end
end"#;

fn lookup(lib: &str, source: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server
        .request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr", "text":lib}}));
    let uri = "file:///main.cr";
    let (before, after) = source.split_once('¦').unwrap();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}\n")
        }}}),
    );
    let reply=server.request(json!({"method":format!("textDocument/{feature}"), "id":1,"params":{
        "textDocument":{"uri":uri}, "position":{"line":1+before.matches('\n').count(), "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn helper(restriction: &str, expression: &str) -> String {
    format!(
        r#"class Preview < Draw::Painter
  def paint(canvas, item : {restriction})
    check(canvas, item)
  end
  private def check(target, item)
    draw(target, item)
  end
  private def draw(buffer, item)
    {expression}
  end
end"#
    )
}

#[test]
fn inherited_evidence_survives_a_union_restriction_and_local_forwarding() {
    for restriction in [
        "Draw::Circle | Draw::Square",
        "Draw::Glyph",
        "Union(Draw::Circle, Draw::Square)",
    ] {
        let code = helper(restriction, "buf¦fer");
        let hint = lookup(BASE, &code, "hover");
        assert_eq!(
            hint["contents"]["value"], "buffer : ~Draw::Canvas",
            "{code}: {hint}"
        );
        let call = helper(restriction, "buffer.pix¦els");
        let target = lookup(BASE, &call, "definition");
        assert_eq!(target[0]["uri"], "file:///lib.cr", "{code}: {target}");
        assert_eq!(target[0]["range"]["start"], json!({"line":2,"character":8}));
    }
}

#[test]
fn a_partial_or_conflicting_parent_restriction_cannot_supply_an_unrelated_type() {
    for restriction in ["Draw::Circle | String", "Draw::Square?", "String | Bool"] {
        let code = helper(restriction, "buffer.pix¦els");
        assert_eq!(lookup(BASE, &code, "definition"), json!([]), "{code}");
    }
    let lib = BASE.replace(
        "class Painter",
        "class Painter\n    def paint(canvas : String, item : Circle); end",
    );
    let code = helper("Draw::Circle | Draw::Square", "buf¦fer");
    assert!(lookup(&lib, &code, "hover").is_null(), "{code}");
}

#[test]
fn disjoint_overloads_take_only_calls_with_matching_arity_labels_and_block() {
    for (other, second) in [
        ("target, item", "draw(false, 0)"),
        ("target, *, mode", "draw(false, mode: 0)"),
        ("target, &", "draw(false) { 0 }"),
    ] {
        let code = format!(
            r#"class Preview
  def paint(canvas : Draw::Canvas)
    draw(canvas)
    {second}
  end
  private def draw(target)
    target.pix¦els
  end
  private def draw({other}); end
end"#
        );
        let target = lookup(BASE, &code, "definition");
        assert_eq!(target[0]["uri"], "file:///lib.cr", "{code}: {target}");
        assert_eq!(target[0]["range"]["start"], json!({"line":2,"character":8}));
    }
}

#[test]
fn overloads_keep_unresolved_arguments_but_never_guess_between_compatible_shapes() {
    let code = r#"def draw(target); tar¦get; end
def draw(target, mode); end
def run(canvas : Draw::Canvas)
  draw(canvas)
  draw(unresolved)
  draw(false, 0)
end"#;
    let hint = lookup(BASE, code, "hover");
    assert_eq!(
        hint["contents"]["value"], "target : ~Draw::Canvas",
        "{hint}"
    );
    for other in ["target, mode = true", "target, *opts", "target : String"] {
        let code = format!(
            "def draw({other}); end\ndef draw(target); tar¦get; end\ndef run(canvas : Draw::Canvas); draw(canvas); end"
        );
        assert!(lookup(BASE, &code, "hover").is_null(), "{code}");
    }
}

#[test]
fn calls_through_a_base_field_reach_overrides_and_keep_open_world_evidence() {
    let lib = r#"module Draw
  class Canvas
    def pixels : Int32; 1; end
  end
  class Painter
    def paint(values); end
  end
  class Sibling < Painter; end
  class Driver
    @sink : Painter
    getter canvases : Array(Canvas)
    def run(other : Sibling)
      other.paint(false)
      Painter.new.paint(0)
    ensure
      @sink.paint(@canvases)
    end
  end
end
class Array(T)
  def each(& : T ->); end
end"#;
    let method = r#"class Preview < Draw::Painter
  def paint(canvases)
    canvases.each do |canvas|
      canvas.pix¦els
    end
  end
end"#;
    let target = lookup(lib, method, "definition");
    assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
    assert_eq!(target[0]["range"]["start"], json!({"line":2,"character":8}));
    let body = method.replace("canvas.pix¦els", "can¦vases");
    let hint = lookup(lib, &body, "hover");
    assert_eq!(
        hint["contents"]["value"], "canvases : ~Array(Draw::Canvas)",
        "{hint}"
    );
    let unrelated = body.replace(" < Draw::Painter", "");
    assert!(lookup(lib, &unrelated, "hover").is_null());
    let missing = lib.replace("def paint(values); end", "");
    assert!(lookup(&missing, &body, "hover").is_null());
}

#[test]
fn direct_calls_join_values_only_for_unique_public_positional_targets() {
    let lib = r#"class Job
  def self.run(reporter : Output, value : Bool)
    reporter.show(value)
    Output.new.show(1)
    Output.new.show(unknown)
    Output.new.show("ignored", 2)
  end
end"#;
    let method = "class Output\n  def show(item); it¦em; end\n  def show(item, mode); end\nend";
    let hint = lookup(lib, method, "hover");
    assert_eq!(
        hint["contents"]["value"], "item : ~(Bool | Int32)",
        "{hint}"
    );
    for overload in ["item : Bool", "item, mode = nil", "*args"] {
        let ambiguous = method.replace("item, mode", overload);
        assert!(lookup(lib, &ambiguous, "hover").is_null(), "{ambiguous}");
    }
    let private = method.replace("def show(item);", "private def show(item);");
    assert!(lookup(lib, &private, "hover").is_null());
    let many = format!(
        "class Job\n def run\n{}end\nend",
        "Output.new.show(true)\n".repeat(65)
    );
    assert!(lookup(&many, method, "hover").is_null());
}

#[test]
fn indexed_callers_do_not_export_their_type_variables_as_constants() {
    let source = "class Sink\n  def take(item); it¦em; end\nend";
    let def = source.replace("it¦em", "item.ma¦rk");
    for (ty, expected) in [
        ("T", None),
        ("Array(T)", Some("~Array(_)")),
        ("Hash(String, Array(U))", Some("~Hash(String, Array(_))")),
        ("T | Bool", Some("~Bool")),
        ("Array(T | String?)", Some("~Array(~String?)")),
        ("String", Some("~String")),
        ("::T", Some("~T")),
        ("Nested::T", Some("~Nested::T")),
    ] {
        let lib = format!(
            r#"class T
  def mark; end
end
module Nested
  class T; end
end
class Driver(T, U)
  def initialize(@sink : Sink, @payload : {ty}); end
  def run
    @sink.take(@payload)
  end
end"#
        );
        let hint = lookup(&lib, source, "hover");
        assert_eq!(
            hint["contents"]["value"].as_str(),
            expected.map(|name| format!("item : {name}")).as_deref(),
            "{ty}: {hint}"
        );
        let target = lookup(&lib, &def, "definition");
        if ty == "::T" {
            assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
        } else {
            assert_eq!(target, json!([]), "{ty}");
        }
    }
}

#[test]
fn a_generic_receiver_cannot_dispatch_on_an_unrelated_real_class() {
    let lib = r#"class Driver(T)
  def initialize(@receiver : T); end
  def run
    @receiver.take(1)
    T.new.take(false)
  end
end"#;
    let method = "class T\n  def take(item); it¦em; end\nend";
    assert!(lookup(lib, method, "hover").is_null());
    let concrete = lib.replace("Driver(T)", "Driver");
    let hint = lookup(&concrete, method, "hover");
    assert_eq!(hint["contents"]["value"], "item : ~(Bool | Int32)");
}

#[test]
fn method_variables_are_local_to_the_indexed_caller() {
    let lib = r#"class T; end
class Driver
  def initialize(@sink : Sink); end
  def run(value : T) forall T
    @sink.take(T.new)
    @sink.take([] of T)
    @sink.take(::T.new)
  end
end"#;
    let source = "class Sink\n  def take(item); it¦em; end\nend";
    let hint = lookup(lib, source, "hover");
    assert_eq!(
        hint["contents"]["value"], "item : ~(Array(_) | T)",
        "{hint}"
    );
    let generic = lib.replace("@sink.take(::T.new)", "");
    let hint = lookup(&generic, source, "hover");
    assert_eq!(hint["contents"]["value"], "item : ~Array(_)", "{hint}");
}

#[test]
fn private_helpers_in_reopened_classes_use_the_callers_lexical_types() {
    let lib = r#"module Parser
  class Node
    def location; end
  end
  class Call < Node
    getter child : Node
  end
  class Visitor
    def visit(node : Call)
      if node
        compile(node, missing)
      end
    end
    def visit_another(node : Bool)
      compile(node)
    end
  end
end"#;
    let method = r#"class Parser::Visitor
  private def compile(node); end
  private def compile(node, body)
    node.child.loc¦ation
  end
end"#;
    for invocation in ["compile(node, missing)", "self.compile(node, missing)"] {
        let lib = lib.replace("compile(node, missing)", invocation);
        let target = lookup(&lib, method, "definition");
        assert_eq!(target[0]["uri"], "file:///lib.cr", "{invocation}: {target}");
        assert_eq!(target[0]["range"]["start"], json!({"line":2,"character":8}));
        let code = method.replace("node.child.loc¦ation", "no¦de");
        let hint = lookup(&lib, &code, "hover");
        assert_eq!(hint["contents"]["value"], "node : ~Parser::Call", "{hint}");
        let unknown = method.replace("node.child.loc¦ation", "bo¦dy");
        assert!(lookup(&lib, &unknown, "hover").is_null());
    }
}

#[test]
fn bare_private_calls_require_same_runtime_instance_and_unique_dispatch() {
    let lib = "class Driver\n  def run(data : Bool)\n    send(data)\n  end\nend";
    let method = "class Driver\n  private def send(item); it¦em; end\nend";
    let hint = lookup(lib, method, "hover");
    assert_eq!(hint["contents"]["value"], "item : ~Bool", "{hint}");
    for unrelated in [
        lib.replace("class Driver", "class Another"),
        lib.replace("class Driver", "class Child < Driver"),
        lib.replace("def run", "def self.run"),
        lib.replace("send(data)", "::send(data)"),
        lib.replace("send(data)", "Driver.new.send(data)"),
        lib.replace("send(data)", "with_scope { send(data) }"),
        lib.replace("send(data)", "objects.each { |data| send(data) }"),
        lib.replace("send(data)", "data = changed; send(data)"),
        lib.replace("send(data)", "{{ send(data) }}"),
        lib.replace("Driver", "Driver(T)").replace("Bool", "T"),
        lib.replace("run(data : Bool)", "run(data : T) forall T"),
        lib.replace("def run", "macro send(data); nil; end\n  def run"),
        lib.replace("def run", "private def send(data : Bool); end\n  def run"),
        lib.replace(
            "def run",
            "private def send(data, more = true); end\n  def run",
        ),
    ] {
        let hint = lookup(&unrelated, method, "hover");
        assert!(hint.is_null(), "{unrelated}: {hint}");
    }
}

#[test]
fn calls_in_reopened_classes_contribute_to_the_matching_side_of_a_method() {
    let lib = r#"class Output
  def run(data : Int32)
    send(data)
  end
  def self.launch(data : Bool)
    self.send(data)
  end
end
class Job
  def report(output : Output)
    output.send("ok")
  end
end"#;
    for (visibility, instance, class) in [
        ("", "item : ~(Int32 | String)", "item : ~Bool"),
        ("private ", "item : ~Int32", "item : ~Bool"),
    ] {
        for (marker, expected) in [("send", instance), ("self.send", class)] {
            let method = format!("class Output\n  {visibility}def {marker}(item); it¦em; end\nend");
            let hint = lookup(lib, &method, "hover");
            assert_eq!(hint["contents"]["value"], expected, "{method}: {hint}");
        }
    }
}

#[test]
fn inherited_self_calls_flow_to_a_concrete_overload_without_crossing_unrelated_types() {
    let lib = r#"module Streaming
  class Writer
    def push; end
  end
  abstract class Encoder
    def dump
      emit(Writer.new)
    end
    abstract def emit(io)
  end
end
class Other
  def send(data : Bool)
    emit(data)
  end
end"#;
    let source = "class Text < Streaming::Encoder\n  def emit(io); i¦o; end\nend";
    let hint = lookup(lib, source, "hover");
    assert_eq!(
        hint["contents"]["value"], "io : ~Streaming::Writer",
        "{hint}"
    );
    let target = lookup(lib, &source.replace("i¦o", "io.p¦ush"), "definition");
    assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
    assert_eq!(target[0]["range"]["start"]["line"], 2, "{target}");
    for invalid in [
        source.replace("def emit", "private def emit"),
        source.replace(" < Streaming::Encoder", ""),
        source.replace("def emit", "def emit(io : Bool); end\n  def emit"),
        source.replace("def emit", "macro emit(io); nil; end\n  def emit"),
    ] {
        let result = lookup(lib, &invalid, "hover");
        assert!(result.is_null(), "{invalid}: {result}");
    }
}

#[test]
fn inherited_caller_evidence_never_uses_only_the_first_sixty_four_calls() {
    let lib = format!(
        "class Base\n  def run(data : Int32)\n{}  end\nend",
        "    update(data)\n".repeat(65)
    );
    let method = "class Derived < Base\n  def update(item); it¦em; end\nend";
    assert!(lookup(&lib, method, "hover").is_null());
}

#[test]
fn literal_arguments_do_not_require_a_typed_parameter_in_the_caller() {
    let lib = "class Printer\n def run\n write 12\n end\nend";
    let method = "class Printer\n def write(count); co¦unt; end\nend";
    assert_eq!(
        lookup(lib, method, "hover")["contents"]["value"],
        "count : ~Int32"
    );
}

#[test]
fn an_inherited_call_inside_a_plain_yield_uses_the_callers_typed_parameter() {
    let lib = r#"class Buffer
  def frame(&)
    yield
  end
  def text; end
end
abstract class Printer
  def print(buf : Buffer)
    buf.frame { render(buf) }
  end
end"#;
    let method = "class Pretty < Printer\n def render(io); i¦o; end\nend";
    let hint = lookup(lib, method, "hover");
    assert_eq!(hint["contents"]["value"], "io : ~Buffer", "{hint}");
    let target = lookup(lib, &method.replace("i¦o", "io.te¦xt"), "definition");
    assert_eq!(target[0]["range"]["start"]["line"], 4, "{target}");
    for invalid in [
        lib.replace("yield", "with Other.new yield"),
        lib.replace(
            "yield",
            "if enabled; yield; else; with Other.new yield; end",
        ),
        lib.replace("yield", "nil"),
        lib.replace(
            "def frame",
            "def frame(mode = true, &); yield; end\n  def frame",
        ),
        lib.replace("buf.frame", "unknown.frame"),
        lib.replace("buf.frame", "buf.with_missing"),
        lib.replace("buf.frame {", "buf.frame { |buf|"),
    ] {
        let hint = lookup(&invalid, method, "hover");
        assert!(hint.is_null(), "{invalid}: {hint}");
    }
}

#[test]
fn a_reopened_helper_receives_the_real_block_input_when_it_shadows_an_outer_argument() {
    let lib = r#"class Builder
  def start(arg : Bool)
    configure do |arg|
      install(arg)
    end
  end
  private def configure(& : String ->)
    yield "value"
  end
end"#;
    let method = "class Builder\n  private def install(opts); o¦pts; end\nend";
    let hint = lookup(lib, method, "hover");
    assert_eq!(hint["contents"]["value"], "opts : ~String", "{hint}");
    for invalid in [
        lib.replace("install(arg)", "arg = unknown\ninstall(arg)"),
        lib.replace("yield", "with another yield"),
        lib.replace("configure do", "unknown do"),
        lib.replace("install(arg)", "configure { install(arg) }"),
        lib.replace(
            "private def configure",
            "macro configure; end\n  private def configure",
        ),
    ] {
        let hint = lookup(&invalid, method, "hover");
        assert!(hint.is_null(), "{invalid}: {hint}");
    }
}

#[test]
fn a_single_reaching_initializer_supplies_the_argument_to_a_reopened_helper() {
    let lib = r#"class Tool
  def run
    compiler = make_compiler
    install(compiler)
  end
  private def make_compiler
    @current = Engine.new
  end
end
class Engine
  def debug!; end
end"#;
    let method = "class Tool\n private def install(object); ob¦ject; end\nend";
    for value in ["make_compiler", "Engine.new"] {
        let lib = lib.replace("compiler = make_compiler", &format!("compiler = {value}"));
        let hint = lookup(&lib, method, "hover");
        assert_eq!(hint["contents"]["value"], "object : ~Engine", "{hint}");
        let jump = lookup(
            &lib,
            &method.replace("ob¦ject", "object.de¦bug!"),
            "definition",
        );
        assert_eq!(jump[0]["range"]["start"]["line"], 10, "{jump}");
    }
    for bad in [
        lib.replace(
            "install(compiler)",
            "compiler = missing\n install(compiler)",
        ),
        lib.replace(
            "install(compiler)",
            "compiler = missing if cond\n install(compiler)",
        ),
        lib.replace("def run", "def run(make_compiler)"),
        lib.replace(
            "compiler = make_compiler",
            "compiler, other = make_compiler",
        ),
        lib.replace("compiler = make_compiler", "compiler = compiler"),
    ] {
        let result = lookup(&bad, method, "hover");
        assert!(result.is_null(), "{bad}: {result}");
    }
}

#[test]
fn inherited_getter_alias_dispatches_on_self_but_keeps_lexical_constants() {
    let lib = r#"module Parent
  class Token; end
  abstract class Base
    def item; 1; end
    def run
      value = item
      emit(value, Token.new)
    end
    abstract def emit(x, token)
  end
end"#;
    let method = r#"class Child < Parent::Base
  class Token; end
  def item; "yes"; end
  def emit(x, token); ¦x; end
end
Child.new.run"#;
    let hint = lookup(lib, method, "hover");
    assert_eq!(hint["contents"]["value"], "x : ~String", "{hint}");
    let hint = lookup(lib, &method.replace("¦x", "to¦ken"), "hover");
    assert_eq!(
        hint["contents"]["value"], "token : ~Parent::Token",
        "{hint}"
    );

    // An inherited generic getter must specialize on Child, not a
    // same-named constant in the caller's lexical scope.
    let generic = lib
        .replace(
            "abstract class Base",
            "class T; end\n  abstract class Base(T)",
        )
        .replace("def item; 1; end", "def item : T; true; end");
    let child = method
        .replace("Parent::Base", "Parent::Base(Bool)")
        .replace("def item; \"yes\"; end", "");
    let hint = lookup(&generic, &child, "hover");
    assert_eq!(hint["contents"]["value"], "x : ~Bool", "{hint}");
}

#[test]
fn a_getter_alias_in_a_rebound_block_cannot_supply_the_lexical_getters_type() {
    let lib = r#"class Ctx
  def item; "yes"; end
end
class Job
  def item; 1; end
  def scope; with Ctx.new yield; end
  def run
    scope { value = item; Sink.new.emit(value) }
  end
end"#;
    let method = "class Sink\n def item; false; end\n def emit(x); ¦x; end\nend\nJob.new.run";
    assert!(lookup(lib, method, "hover").is_null());
    // The explicit receiver must not supply its own getter for an
    // initializer that ran in the lexical caller before entering the block.
    let outer = lib.replace("scope { value = item;", "value = item; scope {");
    let hint = lookup(&outer, method, "hover");
    assert_eq!(hint["contents"]["value"], "x : ~Int32", "{hint}");

    let plain = lib
        .replace("with Ctx.new yield", "yield")
        .replace("Sink.new.emit", "emit");
    let helper = "class Job\n def emit(x); ¦x; end\nend\nJob.new.run";
    let hint = lookup(&plain, helper, "hover");
    assert_eq!(hint["contents"]["value"], "x : ~Int32", "{hint}");
}

#[test]
fn a_reassigned_receiver_uses_the_getter_instead_of_the_original_parameter() {
    let lib = r#"class Feed
  def run(sink : Sink)
    sink.write(1)
    sink = next_sink
    sink.write("yes")
  end
  def next_sink; Other.new; end
end"#;
    for (owner, other, expected) in [("Sink", "Other", "~Int32"), ("Other", "Sink", "~String")] {
        let lib = format!("{lib}\nclass {other}\n def write(value); end\nend");
        let method =
            format!("class {owner}\n def write(value); va¦lue; end\nend\nFeed.new.run(Sink.new)");
        let hint = lookup(&lib, &method, "hover");
        assert_eq!(
            hint["contents"]["value"],
            format!("value : {expected}"),
            "{hint}"
        );
    }
}

#[test]
fn calls_on_a_subclass_reach_an_inherited_helper_only_if_it_wins_dispatch() {
    let lib = r#"module Draw
  class Brush
    def paint; end
  end
  struct Icon < Shape
    def draw(tool : Brush)
      apply(tool)
    end
  end
end"#;
    let source = "abstract struct Draw::Shape\n  def apply(item); it¦em; end\nend";
    for (caller, callee) in [
        (lib.to_owned(), source.to_owned()),
        (
            lib.replace("apply(tool)", "self.apply(tool)"),
            source.to_owned(),
        ),
        (
            lib.replace("def draw", "def self.draw"),
            source.replace("def apply", "def self.apply"),
        ),
        (
            lib.replace(" < Shape", "\n    include Shape"),
            source.replace("abstract struct", "module"),
        ),
    ] {
        let hint = lookup(&caller, &callee, "hover");
        assert_eq!(
            hint["contents"]["value"], "item : ~Draw::Brush",
            "{caller}: {hint}"
        );
        let target = lookup(
            &caller,
            &callee.replace("it¦em", "item.pa¦int"),
            "definition",
        );
        assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
        assert_eq!(target[0]["range"]["start"]["line"], 2, "{target}");
    }
    for invalid in [
        lib.replace("def draw", "def apply(item); end\n    def draw"),
        lib.replace("def draw", "def apply(item : Brush); end\n    def draw"),
        lib.replace("def draw", "macro apply(item); nil; end\n    def draw"),
        lib.replace("def draw", "def self.draw"),
        lib.replace(" < Shape", ""),
    ] {
        let result = lookup(&invalid, source, "hover");
        assert!(result.is_null(), "{invalid}: {result}");
    }
    let unrelated = format!(
        "class Other\n  def draw\n{}  end\nend\n{lib}",
        "    apply(1)\n".repeat(65)
    );
    assert_eq!(
        lookup(&unrelated, source, "hover")["contents"]["value"],
        "item : ~Draw::Brush"
    );
    let overflow = lib.replace("apply(tool)", &"apply(tool)\n".repeat(65));
    assert!(lookup(&overflow, source, "hover").is_null());
}

#[test]
fn a_long_caller_preserves_only_unmodified_typed_inputs() {
    let source = "abstract struct Shape\n  def draw(value); val¦ue; end\nend";
    let lib = format!(
        "struct Ring < Shape\n  def run(tool : Pen)\n{}    draw(tool)\n  ensure\n    clean\n  end\nend",
        "    nil\n".repeat(320)
    );
    let hint = lookup(&lib, source, "hover");
    assert_eq!(hint["contents"]["value"], "value : ~Pen", "{hint}");
    for changed in [
        "tool = other",
        "tool, item = pair",
        "tool ||= other",
        "read(out tool)",
        "if cond; tool = other; end",
    ] {
        let caller = lib.replacen("    nil", changed, 1);
        let hint = lookup(&caller, source, "hover");
        assert!(hint.is_null(), "{changed}: {hint}");
    }
    let caller = lib.replace("draw(tool)", "while running; draw(tool); tool = other; end");
    assert!(lookup(&caller, source, "hover").is_null());

    let caller = lib.replace("draw(tool)", "tool.paint(42)");
    let helper = "struct Pen\n  def paint(value); val¦ue; end\nend";
    assert_eq!(
        lookup(&caller, helper, "hover")["contents"]["value"],
        "value : ~Int32"
    );
}
