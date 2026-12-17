//! Microlite's host-independent Crystal analysis.
use tree_sitter::Parser;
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

pub mod document;
pub mod index;

mod analysis;
mod auto_end;
mod diagnostics;
mod ecr;
mod macros;
mod occurrences;
mod parameters;
mod project;
mod ranges;
mod requires;
mod server;
pub use server::Server;

#[cfg(target_arch = "wasm32")]
mod wasm;
