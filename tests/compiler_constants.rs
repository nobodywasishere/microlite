//! Exercise the same target through import selection and live declarations.
use microlite::Server;
use serde_json::{Value, json};

fn setup(program: Value) -> Server {
    let mut server = Server::default();
    server.request(json!({"method":"initialize","params":{
        "microliteHost":{"platform":"darwin","arch":"arm64"},
        "workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[program]}}]
    }}));
    server
}

fn generated(s: &mut Server, body: &str) -> Vec<String> {
    let uri = "file:///app/main.cr";
    let text = format!("{body}\nExample.");
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}));
    let result = s
        .request(json!({"method":"textDocument/completion","id":1,"params":{
            "textDocument":{"uri":uri},"position":{"line":body.lines().count(),"character":8}
        }}))
        .unwrap();
    let mut names = result["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["label"].as_str())
        .filter(|v| v.starts_with("generated_"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[test]
fn flag_values_preserve_types_and_order_across_host_and_target() {
    let mut server = setup(
        json!({"path":"main.cr","flags":["linux","i386","musl","greeting=first","greeting=a=b","greeting=first","blank="]}),
    );
    let body = r#"class Example
  {% if flag?(:greeting) == "a=b" && flag?("greeting=first") && flag?(:blank) == "" %}
    def self.generated_values; end
  {% end %}
  {% if host_flag?(:darwin) && host_flag?(:aarch64) && !host_flag?(:greeting) && !flag?(:darwin) && flag?(:bits32) %}
    def self.generated_host; end
  {% end %}
  {% if Crystal::ALL_FLAGS.includes?("linux") && Crystal::ALL_FLAGS.includes?("musl") && !Crystal::USER_FLAGS.includes?("linux") && Crystal::USER_FLAGS.size == 4 %}
    def self.generated_flags; end
  {% end %}
  {% if Crystal::TARGET_TRIPLE == "i386-unknown-linux-musl" && Crystal::HOST_TRIPLE == "aarch64-apple-darwin" %}
    def self.generated_triples; end
  {% end %}
end"#;
    assert_eq!(
        generated(&mut server, body),
        [
            "generated_flags",
            "generated_host",
            "generated_triples",
            "generated_values"
        ]
    );
}

#[test]
fn all_compiler_values_have_names_but_only_known_values_choose_branches() {
    let mut server = setup(json!({"path":"main.cr","compilerConstants":{
        "BUILD_COMMIT":null, "BUILD_DATE":"2026-12-12", "CACHE_DIR":"cache", "DEFAULT_PATH":"default",
        "DESCRIPTION":"description", "PATH":"lib:src", "LIBRARY_PATH":"lib", "LLVM_VERSION":"18.1.8",
        "HOST_TRIPLE":"aarch64-apple-macosx14.3", "TARGET_TRIPLE":"x86_64-pc-windows-msvc"
    }}));
    let body = r#"class Example
  {% if Crystal.has_constant?(:BUILD_COMMIT) && Crystal::BUILD_COMMIT.nil? && Crystal.constants.size == 13 %}
    def self.generated_constants; end
  {% end %}
  {% if Crystal::BUILD_DATE == "2026-12-12" && Crystal::CACHE_DIR == "cache" && Crystal::DEFAULT_PATH == "default" && Crystal::DESCRIPTION == "description" && Crystal::PATH == "lib:src" && Crystal::LIBRARY_PATH == "lib" %}
    def self.generated_metadata; end
  {% end %}
  {% if compare_versions(Crystal.constant(:LLVM_VERSION), "18.0.0") >= 0 && Crystal::TARGET_TRIPLE == "x86_64-pc-windows-msvc" && flag?(:win32) && host_flag?(:darwin) %}
    def self.generated_versions; end
  {% end %}
end"#;
    assert_eq!(
        generated(&mut server, body),
        [
            "generated_constants",
            "generated_metadata",
            "generated_versions"
        ]
    );
    let mut server = setup(json!({"path":"main.cr"}));
    let unknown = r#"class Example
  {% if ::Crystal::BUILD_COMMIT %}
    def self.generated_true; end
  {% else %}
    def self.generated_false; end
  {% end %}
  {% if Crystal.has_constant?("LLVM_VERSION") %}
    def self.generated_exists; end
  {% end %}
end"#;
    assert_eq!(generated(&mut server, unknown), ["generated_exists"]);
}

#[test]
fn historical_constants_match_the_pinned_compiler() {
    for (version, expected) in [
        ("1.8.2", vec![]),
        ("1.9.0", vec!["generated_rpath"]),
        ("1.11.0", vec!["generated_rpath", "generated_triple"]),
        ("1.21.1", vec!["generated_triple"]),
        ("1.22.0", vec!["generated_flags", "generated_triple"]),
    ] {
        let mut server = setup(json!({"path":"main.cr","crystalVersion":version}));
        let body = r#"class Example
  {% if Crystal.has_constant?(:LIBRARY_RPATH) %}
    def self.generated_rpath; end
  {% end %}
  {% if Crystal.has_constant?(:TARGET_TRIPLE) %}
    def self.generated_triple; end
  {% end %}
  {% if Crystal.has_constant?(:USER_FLAGS) && Crystal::USER_FLAGS.empty? %}
    def self.generated_flags; end
  {% end %}
end"#;
        assert_eq!(generated(&mut server, body), expected, "{version}");
    }
}

#[test]
fn imports_use_the_same_target_as_macro_definitions() {
    let mut s = setup(
        json!({"path":"main.cr","flags":["mode=fast"],"compilerConstants":{"LLVM_VERSION":"19.0.0"}}),
    );
    for (file, method) in [("one", "one"), ("two", "two")] {
        s.request(json!({"method":"microlite/file","params":{
            "uri":format!("file:///app/{file}.cr"),"text":format!("class Example; def self.generated_{method}; end; end")
        }}));
    }
    let body = r#"{% if flag?(:mode) == "fast" && host_flag?(:apple) && compare_versions(Crystal::LLVM_VERSION, "18.0.0") >= 0 %}
  require "./one"
{% else %}
  require "./two"
{% end %}"#;
    assert_eq!(generated(&mut s, body), ["generated_one"]);
}
