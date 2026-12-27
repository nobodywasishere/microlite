//! A yield can forward a parameter of any block around it.
use microlite::Server;
use serde_json::json;

fn item(body: &str) -> String {
    let source = format!(
        "class Array(T)\n  def each(& : T ->); end\nend\nclass Note\nend\nclass Builder\n  def wrap(&); yield 1; end\n  def items(list, &)\n    {body}\n  end\nend\nBuilder.new.items([Note.new]) {{ |item| item }}"
    );
    let uri = "file:///app/main.cr";
    let mut s = Server::default();
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":"crystal","version":1,"text":source
        }}}),
    );
    let reply = s
        .request(json!({"id":1,"method":"textDocument/hover","params":{
            "textDocument":{"uri":uri},
            "position":{"line":source.matches('\n').count(),"character":33}
        }}))
        .unwrap();
    reply["result"]["contents"]["value"]
        .as_str()
        .unwrap_or_default()
        .into()
}

#[test]
fn nested_blocks_forward_the_nearest_parameter() {
    for (body, expected) in [
        ("list.each { |one| yield one }", "item : Note"),
        ("list.each { |one| wrap { yield one } }", "item : Note"),
        ("list.each { |one| wrap { |n| yield one } }", "item : Note"),
        (
            "list.each { |one| wrap { |one| yield one } }",
            "item : Int32",
        ),
    ] {
        assert_eq!(item(body), expected, "{body}");
    }
}
