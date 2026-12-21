//! The embedder-facing API must agree across disk, overlay and restored indexes.
use microlite_analysis::{AnalysisHost, Answer, DocumentChange, Editor, Query};
use microlite_syntax::document::Position;

const LIB: &str = "file:///app/lib.cr";
const MAIN: &str = "file:///app/main.cr";
const SOURCE: &str =
    "class Box\n macro expose(name)\n def {{name.id}} : Int32; 1; end\n end\n expose count\nend";
const BODY: &str = "require \"./lib\"\nbox = Box.new\nbox.count\n";

fn verify(host: &mut AnalysisHost, expected: &str) {
    let start = Position {
        line: 2,
        character: 5,
    };
    let request = |method| Editor::at(MAIN, start, method);
    let Answer::Locations(defs) = host.query(request(Query::Definition)).unwrap() else {
        panic!()
    };
    assert_eq!(defs[0].uri, LIB);
    assert_eq!(defs[0].range.start.line, 4);
    let Answer::Hover(Some(hover)) = host.query(request(Query::Hover)).unwrap() else {
        panic!()
    };
    assert!(hover.content.contains(expected), "{}", hover.content);
    let mut view = host.view_at(MAIN, start).unwrap().unwrap();
    assert_eq!(view.hover().unwrap().content, hover.content);
    assert!(view.definitions() == defs);
    let Ok(symbol) = host.inspect_symbol(MAIN, start, defs.first()) else {
        panic!("inspection failed")
    };
    assert_eq!(symbol.ty.as_deref(), Some(expected));
    assert_eq!(symbol.symbol, "Box#count");
    assert!(symbol.declaration.unwrap().generated);
    let uses = host.reference_locations(MAIN, start, false).unwrap();
    assert_eq!(uses.len(), 1);
    assert_eq!(uses[0].range.start.line, 2);
    assert!(host.diagnostics(MAIN, false).unwrap().is_empty());
}

#[test]
fn generated_queries_follow_overlays_without_poisoning_disk_snapshots() {
    let mut cache = vec![];
    for _ in 0..2 {
        let mut host = AnalysisHost::default();
        host.load_project_cache(&cache);
        host.index_source(LIB, Some(SOURCE), None);
        host.index_source(MAIN, Some(BODY), None);
        if cache.is_empty() {
            cache = host.finish_project_cache().unwrap();
            assert!(!cache.is_empty());
        }
        host.open_indexed(MAIN).unwrap();
        verify(&mut host, "Int32");
        host.apply_change(DocumentChange::Open {
            uri: LIB,
            language: None,
            version: 1,
            text: &SOURCE.replace("Int32; 1", "Bool; true"),
        })
        .unwrap();
        verify(&mut host, "Bool");
        host.apply_change(DocumentChange::Close(LIB)).unwrap();
        verify(&mut host, "Int32");
    }
}

#[test]
fn reference_operations_reject_missing_and_invalid_inputs() {
    let mut host = AnalysisHost::default();
    assert!(host.highlights(MAIN, 0).is_empty());
    assert!(host.with_references(MAIN, 0, true, <[microlite_analysis::Location]>::is_empty));
    assert!(host.rename(MAIN, 0, None).is_err());
    host.index_source(MAIN, Some("é = 1"), None);
    host.open_indexed(MAIN).unwrap();
    for byte in [1, usize::MAX] {
        assert!(host.highlights(MAIN, byte).is_empty());
        assert!(host.with_references(MAIN, byte, true, <[microlite_analysis::Location]>::is_empty));
        assert!(host.rename(MAIN, byte, None).is_err());
    }
    host.begin_indexing();
    assert!(matches!(
        host.rename(MAIN, 0, None),
        Err("Rename requires a complete workspace index")
    ));
}

#[test]
fn interrupted_reference_search_is_distinct_from_no_matches() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut host = AnalysisHost::default();
    host.apply_change(DocumentChange::Open {
        uri: MAIN,
        language: None,
        version: 1,
        text: "def answer : Int32; 42; end\nanswer",
    })
    .unwrap();
    host.live_file(MAIN).unwrap();
    let at = Position {
        line: 1,
        character: 2,
    };
    // Allow the initial document check, then interrupt the search.
    let started = AtomicBool::new(false);
    host.set_cancellation(Some(Box::new(move || {
        started.swap(true, Ordering::Relaxed)
    })));
    assert!(matches!(
        host.reference_locations(MAIN, at, true),
        Err(microlite_analysis::AnalysisError::Cancelled)
    ));
    host.set_cancellation(None);
    assert_eq!(host.reference_locations(MAIN, at, true).unwrap().len(), 2);
}
