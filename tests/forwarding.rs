use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"class Book
  def title : String; end
end
class Reader(T)
  def fetch(key : Int32) : T; end
  def fetch(key : String) : Bool; end
  def fetch(key, *, limit : Int32) : Array(T); end
  def fetch(key, & : T -> R) : R forall R; end
  def echo(value); value; end
  private def secret : String; end
end
class Shelf
  def initialize(@reader : Reader(Book)); end
  def fetch(*args, **options)
    @reader.fetch(*args, **options)
  end
  def fetch(*args, **options)
    @reader.fetch(*args, **options) do |*yield_args|
      yield *yield_args
    end
  end
  def echo(*args)
    reader.echo(*args)
  end
  def run(*args, &body)
    reader.fetch(*args, &body)
  end
  private def reader
    @reader
  end
end"#;

fn lookup(lib: &str, source: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr","text":lib}}));
    let uri = "file:///main.cr";
    let (left, right) = source.split_once('¦').unwrap();
    let before = format!("require \"./lib\"\ndef demo(shelf : Shelf)\n  {left}");
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("{before}{right}\nend\n")
        }}}),
    );
    let response = server.request(json!({"method":format!("textDocument/{feature}"),"id":1,"params":{
        "textDocument":{"uri":uri}, "position":{"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

fn check(lib: &str, expression: &str, expected: Option<&str>) {
    let source = format!("data = {expression}\n  da¦ta");
    let reply = lookup(lib, &source, "hover");
    assert_eq!(
        reply["contents"]["value"].as_str(),
        expected.map(|name| format!("data : {name}")).as_deref(),
        "{source}: {reply}"
    );
}

#[test]
fn forwarded_calls_preserve_overloads_named_arguments_and_generic_receivers() {
    for (expression, ty) in [
        ("shelf.fetch(1)", "Book"),
        ("shelf.fetch(\"abc\")", "Bool"),
        ("shelf.fetch(1, limit: 5)", "Array(Book)"),
        ("shelf.echo(:ok)", "Symbol"),
        ("shelf.echo(123)", "Int32"),
    ] {
        check(LIB, expression, Some(ty));
    }
    let target = lookup(LIB, "shelf.fetch(1).tit¦le", "definition");
    assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
    assert_eq!(target[0]["range"]["start"], json!({"line":1,"character":6}));
}

#[test]
fn forwarded_blocks_preserve_yield_inputs_and_the_callers_result() {
    for expression in [
        "shelf.fetch(1) { |item| item.title }",
        "shelf.fetch(1, &.title)",
        "shelf.run(1) { |item| item.title }",
    ] {
        check(LIB, expression, Some("String"));
    }
    let target = lookup(LIB, "shelf.fetch(1) { |item| item.ti¦tle }", "definition");
    assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
}

#[test]
fn malformed_transformed_private_and_recursive_forwarders_do_not_guess() {
    for expression in [
        "shelf.fetch()",
        "shelf.fetch(1, bad: 5)",
        "shelf.echo(1, 2)",
    ] {
        check(LIB, expression, None);
    }
    for body in [
        "@reader.echo(*options, **args)",
        "@reader.echo(*args, **changed)",
        "@reader.echo(1, *args, **options)",
        "args = {1}\n    @reader.echo(*args, **options)",
    ] {
        let lib = LIB.replace("@reader.fetch(*args, **options)\n", &format!("{body}\n"));
        check(&lib, "shelf.fetch(1)", None);
    }
    for body in ["yield 0", "yield *other", "yield *yield_args; 42"] {
        check(
            &LIB.replace("yield *yield_args", body),
            "shelf.fetch(1) { true }",
            None,
        );
    }
    check(
        &LIB.replace("@reader.fetch", "@reader.secret"),
        "shelf.fetch",
        None,
    );
    check(
        &LIB.replace("@reader : Reader(Book)", "@reader : Shelf"),
        "shelf.fetch(1)",
        None,
    );
}

#[test]
fn a_live_macro_can_emit_a_forwarder_without_a_builtin_rule() {
    let lib = format!(
        r#"
macro publish(name, target)
  def {{{{name.id}}}}(*xs, **opts)
    {{{{target.id}}}}.fetch(*xs, **opts)
  end
  def {{{{name.id}}}}(*xs, **opts)
    {{{{target.id}}}}.fetch(*xs, **opts) {{ |*items| yield *items }}
  end
end
{LIB}
class Shelf
  publish :search, @reader
end"#
    );
    check(&lib, "shelf.search(1)", Some("Book"));
    check(
        &lib,
        "shelf.search(1) { |book| book.title }",
        Some("String"),
    );
}

#[test]
fn unions_distribute_over_the_forwarded_receiver_and_arguments() {
    check(
        LIB,
        "shelf.fetch(if flag; 1; else; \"a\"; end)",
        Some("Book | Bool"),
    );
    let lib = LIB.replace(
        "@reader : Reader(Book)",
        "@reader : Reader(Book) | UnknownReader",
    );
    check(&lib, "shelf.fetch(1)", Some("~Book"));
}
