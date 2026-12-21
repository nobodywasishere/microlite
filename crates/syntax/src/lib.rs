//! Crystal parsing, editor positions and syntax tree navigation.

pub mod auto_end;
pub mod document;
pub mod ecr;
pub mod ranges;

use tree_sitter::{Node, Parser};
use tree_sitter_language::LanguageFn;

unsafe extern "C" {
    fn tree_sitter_crystal() -> *const ();
}

pub fn parser() -> Parser {
    let mut parser = Parser::new();
    // The generated C grammar is statically linked by build.rs.
    let language = unsafe { LanguageFn::from_raw(tree_sitter_crystal) };
    parser
        .set_language(&language.into())
        .expect("Crystal grammar ABI mismatch");
    parser
}

#[test]
fn accepts_a_method_and_recovers_after_an_edit() {
    let mut parser = parser();
    let broken = parser.parse("foo.", None).unwrap();
    assert!(broken.root_node().has_error());
    let fixed = parser
        .parse("def size(x : String)\n  x.size\nend", None)
        .unwrap();
    assert!(!fixed.root_node().has_error());
}

pub fn is_abstract_declaration(node: Node) -> bool {
    match node.kind() {
        "abstract_method_def" => true,
        "class_def" | "struct_def" => node.child(0).is_some_and(|n| n.kind() == "abstract"),
        _ => false,
    }
}

pub fn ancestors(node: Node) -> impl Iterator<Item = Node> {
    std::iter::successors(Some(node), |n| n.parent())
}

// Interpolation re-enters Crystal even though it has a string ancestor.
pub fn in_text(node: Node) -> bool {
    for n in ancestors(node) {
        match n.kind() {
            "interpolation" => return false,
            "comment" | "literal_content" | "string" | "regex" | "symbol" | "char"
            | "heredoc_body" | "command" => return true,
            _ => {}
        }
    }
    false
}

pub fn word(c: char) -> bool {
    c == '_' || c.is_alphanumeric() || c >= '\u{a0}'
}

pub fn offsets<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(name).filter_map(|(byte, name)| {
        (!name.starts_with(word)
            || (!text[..byte].ends_with(word) && !text[byte + name.len()..].starts_with(word)))
        .then_some(byte)
    })
}

pub fn is_namespace(kind: &str) -> bool {
    matches!(
        kind,
        "class_def" | "struct_def" | "module_def" | "enum_def" | "lib_def"
    )
}

pub fn is_scope(kind: &str) -> bool {
    is_namespace(kind)
        || matches!(
            kind,
            "method_def" | "fun_def" | "block" | "proc" | "macro_def"
        )
}
