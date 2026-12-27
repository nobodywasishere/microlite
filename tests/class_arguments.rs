//! Passing a class itself selects a `.class` overload, and a method can keep
//! the result of a call on its argument in a local before returning part of it.
use microlite::Server;
use serde_json::{Value, json};

const SOURCE: &str = "class Output
  def key : String; \"\"; end
end
class Outcome(T)
  def value! : T; @value.as(T); end
  def errors : Int32; 1; end
end
class Json; end
class Form; end
abstract class Contract
  def read(source : Hash(String, T)) forall T
    check(source)
  end
  def read(source : Form)
    check(source)
  end
  def load(source : Json)
    check(source)
  end
end
class Login < Contract
  def check(source) : Outcome(Output)
    Outcome(Output).new
  end
end
module Shared; end
class Action
  def body : Json | Form; Json.new; end
  def validate(type : T.class, *, strict = false) forall T
    validate(T.new)
  end
  def validate(contract : Contract)
    result = case data = body
             in Json then contract.load(data)
             in Form then contract.read(data)
             end
    unless result.errors == 0
      raise \"invalid\"
    end
    result.value!
  end
  def pick(type : Contract.class); \"\"; end
  def pick(value : Contract); 1; end
  def open(type : T.class) forall T; \"\"; end
  def open(value : Shared); 1; end
  def call
    ";

fn at(expr: &str, method: &str, back: usize) -> Value {
    let uri = "file:///app/main.cr";
    let text = format!("{SOURCE}item = {expr}\n  end\nend");
    let line = SOURCE.matches('\n').count();
    let mut s = Server::default();
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":"crystal","version":1,"text":text
        }}}),
    );
    let character = if back == 0 { 5 } else { 11 + expr.len() - back };
    s.request(
        json!({"id":1,"method":format!("textDocument/{method}"),"params":{
            "textDocument":{"uri":uri},"position":{"line":line,"character":character}
        }}),
    )
    .unwrap()["result"]
        .take()
}

fn hover(expr: &str) -> String {
    at(expr, "hover", 0)["contents"]["value"]
        .as_str()
        .unwrap_or_default()
        .into()
}

#[test]
fn a_class_argument_excludes_overloads_that_take_instances() {
    assert_eq!(hover("pick(Login)"), "item : String");
    assert_eq!(hover("pick(Login.new)"), "item : Int32");
    // A class can extend a module, so both overloads stay possible.
    let targets = at("open(Login)", "definition", 11);
    assert_eq!(targets.as_array().unwrap().len(), 2, "{targets}");
}

#[test]
fn a_local_keeps_the_result_of_a_call_on_the_argument() {
    assert_eq!(hover("validate(Login.new)"), "item : Output");
    assert_eq!(hover("validate(Login)"), "item : Output");
    assert_eq!(hover("validate(Login, strict: true)"), "item : Output");
    let targets = at("validate(Login).key", "definition", 1);
    assert_eq!(targets[0]["range"]["start"]["line"], 1, "{targets}");
}
