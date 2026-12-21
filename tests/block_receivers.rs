//! Block arguments derived from untyped expressions in a closed file.
use microlite::Server;
use serde_json::{Value, json};

fn query(lib: &str, marked: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server.index_source("file:///lib.cr", Some(lib), None);
    let uri = "file:///client.cr";
    let (before, after) = marked.split_once('¦').unwrap();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}\n")}
    }}));
    let result = server.request(json!({"id":1, "method":format!("textDocument/{feature}"),"params":{
        "textDocument":{"uri":uri},
        "position":{"line":1 + before.matches('\n').count(), "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(result.get("error").is_none(), "{result}");
    result["result"].clone()
}

fn hover(lib: &str, source: &str, expected: &str) {
    let result = query(lib, source, "hover");
    assert_eq!(result["contents"]["value"], expected, "{source}: {result}");
}

#[test]
fn chained_calls_on_cast_locals_can_supply_an_untyped_block_argument() {
    let lib = r#"struct Pointer(T)
  def appender; end
end
class Buffer
  def bytes : UInt8*; end
  def self.new(size : Int, &)
    memory = allocate_raw(size)
    storage = memory.as(Buffer).bytes
    count, chars = yield storage
  end
end"#;
    let source = "Buffer.new(42) do |buf|\n  buf.app¦ender\n  {0, 0}\nend";
    let target = query(lib, source, "definition");
    assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
    assert_eq!(target[0]["range"]["start"], json!({"line":1,"character":6}));
    hover(lib, "Buffer.new(42) { |buf| b¦uf }", "buf : Pointer(UInt8)");
    let changed = lib.replace("memory.as(Buffer).bytes", "memory.as(Other).bytes");
    assert_eq!(query(&changed, source, "definition"), json!([]));
}

#[test]
fn yielded_chains_project_the_local_value_reaching_the_use() {
    let lib = r#"class Box(T)
  def unbox : T; end
end
def unpack(box, &)
  copy = box
  yield copy.unbox
end"#;
    hover(
        lib,
        "def run(box : Box(String))\n unpack(box) { |item| it¦em }\nend",
        "item : String",
    );
    let chained = lib.replace("copy.unbox", "copy.unbox.unbox");
    hover(
        &chained,
        "def run(box : Box(Box(Int32)))\n unpack(box) { |item| it¦em }\nend",
        "item : Int32",
    );
    let reassigned = lib.replace("yield copy", "copy = missing\n  yield copy");
    hover(
        &reassigned,
        "def run(box : Box(String))\n unpack(box) { |item| it¦em }\nend",
        "item : _",
    );
}

#[test]
fn a_yielded_call_uses_the_live_block_result_when_its_indexed_projection_is_incomplete() {
    let source = r#"class Provider
  def produce(&)
    yield
  end
end
def forward(provider : Provider, &)
  box = provider
  payload = box.produce { "ready" }
  yield 1, payload
end
forward(Provider.new) { |i, data| d¦ata }
"#;
    hover("", source, "data : String");
    hover("", &source.replace("\"ready\"", "false"), "data : Bool");
    let unresolved = source.replace("\"ready\"", "missing");
    hover("", &unresolved, "data : _");
}

#[test]
fn a_forwarded_block_can_use_an_input_independent_of_the_method_variable() {
    let lib = r#"class Item
  def label; "ok"; end
end
class Batch(T)
  def transform(& : T -> U) : Batch(U) forall U; end
end
class Report
  def self.collect(values, &)
    new(values.transform { |item| (yield item).as(Item) })
  end
end"#;
    let source = "def run(values : Batch(Item)); Report.collect(values) { |x| ¦x }; end";
    hover(lib, source, "x : Item");
    let shorthand = "def run(values : Batch(Item)); Report.collect(values, &.la¦bel); end";
    let target = query(lib, shorthand, "definition");
    assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
    assert_eq!(target[0]["range"]["start"]["line"], 1);
    hover(&lib.replace("T -> U", "U -> T"), source, "x : _");
    hover(&lib.replace("T -> U", "Batch(U) -> T"), source, "x : _");
}

#[test]
fn arrow_types_dispatch_to_real_proc_members() {
    let lib = "struct Proc\n def call(*args : *T) : R; end\nend\nclass Worker\n def call : Bool; true; end\nend";
    for (source, ty) in [
        (
            "def run(&factory : -> Worker); x = factory.ca¦ll; end",
            "Worker",
        ),
        ("def run(f : Int32 -> Bool); x = f.ca¦ll(1); end", "Bool"),
        (
            "def run(&f : Int32 -> Bool); loop do; x = f.ca¦ll(1); end; end",
            "Bool",
        ),
    ] {
        let items = query(lib, &source.replace("ca¦ll", "ca¦"), "completion");
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["label"] == "call"),
            "{items}"
        );
        assert_eq!(
            query(lib, source, "definition")[0]["range"]["start"]["line"],
            1,
            "{source}"
        );
        hover(
            lib,
            &source.replace('¦', "").replace("x =", "¦x ="),
            &format!("x : {ty}"),
        );
    }
    assert_eq!(
        query(lib, "def run(w : Worker); w.ca¦ll; end", "definition")[0]["range"]["start"]["line"],
        4
    );
    assert_eq!(
        query("", "def run(&f : -> Bool); f.ca¦ll; end", "definition"),
        json!([])
    );
    assert_eq!(
        query(lib, "def run(f : (-> Bool)?); f.ca¦ll; end", "definition"),
        json!([])
    );
}

#[test]
fn nilable_module_values_yield_only_the_reachable_try_receiver() {
    let lib = "class Object\n def try(&); yield self; end\nend\nstruct Nil\n def try(&block); self; end\nend\nmodule Store\n abstract def save(x : String)\n abstract def save(x : Int32)\nend\nclass Custom\n def try(&); yield 1; end\nend";
    for call in [
        "s.try &.sa¦ve \"x\"",
        "s.try { |r| r.sa¦ve(\"x\") }",
        "s.try(&.try(&.sa¦ve(\"x\")))",
    ] {
        let source = format!("def run(s : Store?); {call}; end");
        let targets = query(lib, &source, "definition");
        assert_eq!(
            targets[0]["range"]["start"]["line"], 7,
            "{source}: {targets}"
        );
        assert_eq!(targets.as_array().unwrap().len(), 1);
    }
    hover(
        lib,
        "def run(s : Custom?); s.try { |r| ¦r }; end",
        "r : Int32",
    );
    assert_eq!(
        query(lib, "nil.try &.sa¦ve(\"x\")", "definition"),
        json!([])
    );
    assert_eq!(
        query(
            lib,
            "def run(s : Store?); s.tr¦y &.save(\"x\"); end",
            "definition"
        )
        .as_array()
        .unwrap()
        .len(),
        2
    );
}

#[test]
fn nilable_proc_shorthand_keeps_the_grouped_signature() {
    let lib = "class Object\n def try(&); yield self; end\nend\nstruct Nil\n def try(&b); self; end\nend\nstruct Proc\n def call(*args : *T) : R; end\nend";
    let target = query(
        lib,
        "def run(f : (Int32, String -> Bool)?); f.try &.ca¦ll(1, \"ok\"); end",
        "definition",
    );
    assert_eq!(target[0]["range"]["start"]["line"], 7, "{target}");
}

#[test]
fn implicit_block_forwarding_keeps_the_inner_parameter() {
    let lib = "class Box\n def self.open(item, &); helper(item) { |item| yield item }; end\n protected def self.helper(item, &); v = build(item); yield v; end\n def self.build(item) : Box; new; end\nend";
    hover(lib, "Box.open(1) { |v| consume(¦v) }", "v : Box");
    hover(
        lib,
        "Box.open(1) { |v| Box.open(v) { |w| consume(¦w) } }",
        "w : Box",
    );
}

#[test]
fn fields_initialized_from_another_fields_method_retain_their_type_across_exits() {
    let lib = "class Items(T)\n def first : T; end\nend\nclass Reader\n def pos : Int64; end\nend\nstruct Int64\n def to_u32 : UInt32; end\nend\nclass Store\n @items : Items(Reader)\n def initialize; @reader = @items.first; end\nend";
    for read in [
        "¦pos = reader.pos.to_u32",
        "pos = reader.pos.to_u32; if done; return; end; use(¦pos)",
        "pos = reader.pos.to_u32; if done; pos = false; end; use(¦pos)",
    ] {
        let ty = if read.contains("false") {
            "Bool | UInt32"
        } else {
            "UInt32"
        };
        hover(
            lib,
            &format!("class Store; def run; reader = @reader; {read}; end; end"),
            &format!("pos : {ty}"),
        );
    }
}

#[test]
fn forwarded_factory_yield_requires_a_constructor_anchor() {
    let lib = "class Handle\n private def initialize(path, fd : Int32); end\n def self.new(path : String, mode); build(path, mode); end\n protected def self.build(path, mode); new(path, descriptor(mode)); end\n def self.open(path, &); inner(path) { |h| yield h }; end\n protected def self.inner(path, &); h = build(path, true); yield h; end\nend";
    let call = "::Handle.open(\"file\") { |h| use(¦h) }";
    hover(lib, call, "h : Handle");
    hover(
        &lib.replace("private def initialize(path, fd : Int32); end", ""),
        call,
        "h : _",
    );
}

#[test]
fn forwarded_yields_use_local_arguments_when_the_index_cannot_choose_an_overload() {
    let source = r#"class Item
  def price; end
end
class Store
  def visit(&)
    each(1) { |item| yield item }
  end
  def each(n : Int32, &)
    yield Item.new
  end
  def each(n : String, &)
    yield n
  end
  def run
    visit { |item| item.pr¦ice }
  end
end"#;
    let target = query("", source, "definition");
    assert_eq!(
        target[0]["range"]["start"],
        json!({"line":2,"character":6}),
        "{target}"
    );
}

#[test]
fn nested_forwarders_recover_closed_yields_without_borrowing_outer_arguments() {
    let lib = r#"class Entry
  def title : String?; end
end
class Parser
  def initialize(input, boundary); end
  def next(&)
    yield Entry.new
  end
end
module Reader
  def self.parse(input, boundary, &)
    parser = Parser.new(input, boundary)
    while parser.has_next?
      parser.next { |entry| yield entry }
    end
  end
  def self.parse(request, &)
    parse(request.body, request.boundary) { |entry| yield entry }
  end
end"#;
    let call = "Reader.parse(1) { |entry| consume(¦entry) }";
    hover(lib, call, "entry : Entry");
    hover(
        lib,
        "Reader.parse(1) { |entry| ti¦tle = entry.title }",
        "title : String?",
    );
    hover(
        &lib.replace("yield Entry.new", "yield unknown"),
        call,
        "entry : _",
    );
    let detached = lib.replace("parser.next {", "relay(input) {").replace(
        "module Reader",
        "module Reader\n  def self.relay(value, &); yield value; end",
    );
    hover(&detached, call, "entry : _");
    let recursive = lib.replace("parser.next {", "parse(input, boundary) {");
    hover(&recursive, call, "entry : _");
}
