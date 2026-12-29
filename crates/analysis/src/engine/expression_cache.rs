use super::*;

const MAIN: &str = "file:///app/main.cr";
const LIB: &str = "file:///app/lib.cr";

fn open(server: &mut AnalysisHost, uri: &str, text: &str) {
    server.test_open(uri, 1, text)
}
fn hover_at(server: &mut AnalysisHost, uri: &str, line: usize, character: usize) -> String {
    let Answer::Hover(item) = server.test_query(uri, line, character, Query::Hover) else {
        panic!()
    };
    item.unwrap().content
}
fn hover(server: &mut AnalysisHost) -> String {
    hover_at(server, MAIN, 2, 2)
}

#[test]
fn explicit_prelude_imports_preserve_the_sdk_expansion_order() {
    let mut server = AnalysisHost::default();
    let root = "file:///sdk/";
    for (name, text) in [
        ("prelude", "require \"./set\""),
        ("set", "class Set; end"),
        ("extra", ""),
    ] {
        server.index_stdlib(&format!("{root}{name}.cr"), Some(text), Some(root));
    }
    open(&mut server, MAIN, "1");
    open(&mut server, LIB, "require \"set\"");
    let files = |uri| {
        server
            .sdk_files(uri, root)
            .into_iter()
            .map(|(path, _)| path)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        files(MAIN),
        ["file:///sdk/prelude.cr", "file:///sdk/set.cr"]
    );
    assert_eq!(files(LIB), files(MAIN));
}

#[test]
fn finishing_a_scan_expands_sdk_macros_and_retypes_partial_answers() {
    let mut server = AnalysisHost::default();
    server.begin_indexing();
    server.index_stdlib(
        "file:///sdk/prelude.cr",
        Some("def plain; 1; end\n{% if true %}def generated; true; end{% end %}"),
        Some("file:///sdk"),
    );
    open(
        &mut server,
        MAIN,
        "first = plain\nanswer = generated\nanswer",
    );
    assert_eq!(hover(&mut server), "answer : _");
    assert_eq!(server.macros.sdk.file_count(), 0);
    assert_eq!(hover_at(&mut server, MAIN, 0, 1), "first : Int32");
    server.finish_indexing(true);
    assert_eq!(hover(&mut server), "answer : Bool");
    assert_eq!(server.macros.sdk.file_count(), 1);
    server.begin_indexing();
    assert_eq!(hover(&mut server), "answer : _");
    server.finish_indexing(false);
    assert_eq!(hover(&mut server), "answer : Bool");
}

#[test]
fn sdk_additions_only_rebuild_expansions_when_the_import_graph_changes() {
    let mut server = AnalysisHost::default();
    let add = |s: &mut AnalysisHost, name: &str, text: &str| {
        s.index_stdlib(
            &format!("file:///sdk/{name}.cr"),
            Some(text),
            Some("file:///sdk"),
        );
    };
    add(&mut server, "prelude", "require \"./needed\"");
    open(&mut server, MAIN, "1");
    server.prepare_live(MAIN).unwrap();
    assert_eq!(server.macros.sdk.file_count(), 1);
    add(&mut server, "unrelated", "class Other; end");
    assert_eq!(server.macros.sdk.file_count(), 1);
    add(&mut server, "needed", "class Needed; end");
    server.prepare_live(MAIN).unwrap();
    assert_eq!(server.macros.sdk.file_count(), 2);
    add(&mut server, "needed", "class Replacement; end");
    assert_eq!(server.macros.sdk.file_count(), 0);
}

#[test]
fn inline_macros_read_updated_docs_even_when_the_graph_is_reused() {
    let mut server = AnalysisHost::default();
    open(&mut server, LIB, "# 1\nclass Example; end");
    open(
        &mut server,
        MAIN,
        "require \"./lib\"\nanswer = {{ Example.doc.id }}\nanswer",
    );
    assert_eq!(hover(&mut server), "answer : Int32");
    server.change_text(LIB, 2, "# true\nclass Example; end");
    assert_eq!(hover(&mut server), "answer : Bool");
}

#[test]
fn replay_rechecks_raw_method_bodies_and_locations_in_dependencies() {
    let mut s = AnalysisHost::default();
    s.setup(json!({"workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr"}]}}]}));
    let lib = "class Item\n  def value; 42; end\nend\n{% if true %}def marker; 1; end{% end %}";
    open(&mut s, LIB, lib);
    open(
        &mut s,
        MAIN,
        r#"require "./lib"
{% begin %}
  {% method = Item.methods.first %}
  def read_{{method.line_number}}_{{method.body}}; end
{% end %}"#,
    );
    let observed = |s: &mut AnalysisHost| {
        s.prepare_live(MAIN).unwrap();
        s.macros
            .live
            .get(MAIN)
            .unwrap()
            .1
            .declarations
            .last()
            .unwrap()
            .name
            .clone()
    };
    assert_eq!(observed(&mut s), "read_2_42");
    let changed = format!(
        "\n{}",
        lib.replace("42", "17").replace("marker; 1", "marker; 2")
    );
    s.change_text(LIB, 2, &changed);
    assert_eq!(observed(&mut s), "read_3_17");
}

#[test]
fn editing_a_macro_block_keeps_required_expansions_in_the_sdk_and_project() {
    let lib = r#"macro wrap(&block)
  class Tool
    {{block.body}}
  end
end
{% if true %}class Compiler; def compile; end; end{% end %}"#;
    let source = |expr: &str| {
        format!(
            "require \"./lib\"\nwrap do\n  def run(compiler : Compiler)\n    {expr}\n  end\nend"
        )
    };
    for sdk in [false, true] {
        let mut s = AnalysisHost::default();
        if sdk {
            s.workspace.stdlib_root = Some("file:///app/".into());
        }
        s.index_source(LIB, Some(lib), None);
        open(&mut s, MAIN, &source("compiler.compile"));
        s.prepare_live(MAIN).unwrap();
        let retained = s.indexed(LIB).unwrap().1.paths.clone();
        assert!(s.indexed(MAIN).unwrap().1.methods.get("Tool").is_some());
        for (version, expr) in ["compiler.", "compiler.compil", "compiler.compile"]
            .iter()
            .enumerate()
        {
            s.change_text(MAIN, (version + 2) as i64, &source(expr));
            s.cancellation = Some(Box::new(|| true));
            assert_eq!(s.prepare_live(MAIN), Err(AnalysisError::Cancelled));
            s.cancellation = None;
            s.prepare_live(MAIN).unwrap();
            assert!(
                retained.shared_with(&s.indexed(LIB).unwrap().1.paths),
                "{sdk} {expr}"
            );
            assert_eq!(
                s.indexed(MAIN).unwrap().1.methods.get("Tool").is_some(),
                !expr.ends_with('.'),
                "{sdk} {expr}"
            );
        }
    }
}

#[test]
fn member_completion_reuses_inherited_methods_across_edits() {
    let mut s = AnalysisHost::default();
    let lib = "abstract struct Base\n  macro inherited\n    def title; end\n  end\nend";
    s.index_source(LIB, Some(lib), None);
    let source = |expr: &str| {
        format!(
            "require \"./lib\"\nstruct Card < Base\n  def show(item : Card)\n    {expr}\n\n    if item\n      1\n    end\n  end\nend"
        )
    };
    open(&mut s, MAIN, &source("item"));
    let offers = |s: &mut AnalysisHost, expr: &str, label: &str| {
        let items = match s.test_query(MAIN, 3, 4 + expr.len(), Query::Completion) {
            Answer::Completion(items, _) => items,
            _ => panic!(),
        };
        items.iter().any(|item| item.label == label)
    };
    s.prepare_live(MAIN).unwrap();
    for (version, expr) in ["item.", "item.t", "item.ti", "item."].iter().enumerate() {
        s.change_text(MAIN, (version + 2) as i64, &source(expr));
        // A query can silently rebuild a discarded graph. Check before asking.
        assert!(s.macros.live.get(MAIN).is_some(), "{expr}");
        assert!(offers(&mut s, expr, "title"), "{expr}");
    }
    open(&mut s, LIB, &lib.replace("title", "name"));
    assert!(!offers(&mut s, "item.", "title"));
    assert!(offers(&mut s, "item.", "name"));
}

#[test]
fn indexed_paths_survive_edits_and_are_local_to_one_server() {
    let mut s = AnalysisHost::default();
    let class = "class Shop::Item\n  def price; 1; end\nend";
    s.index_source(LIB, Some(class), None);
    let id = s.workspace.paths.lookup("Shop::Item").unwrap();
    s.index_source(MAIN, Some(class), None);
    open(&mut s, MAIN, class);
    let disk = s.workspace.disk[LIB].constants.keys().next().unwrap();
    let opened = s.workspace.open[MAIN].index.methods.keys().next().unwrap();
    assert!(std::ptr::eq(disk, opened));
    s.change_text(MAIN, 2, &format!("class Other; end\n{class}"));
    assert_eq!(s.workspace.paths.lookup("Shop::Item"), Some(id));
    assert_eq!(s.workspace.paths.lookup("Other"), None);
    let changed = &s.workspace.open[MAIN].index;
    assert!(changed.constants.contains_key("Other"));
    assert!(changed.methods.contains_key("Shop::Item"));
    assert_eq!(
        AnalysisHost::default().workspace.paths.lookup("Shop::Item"),
        None
    );
}

#[test]
fn a_confirmed_save_keeps_the_edited_declarations_and_token_offsets_after_close() {
    let mut s = AnalysisHost::default();
    open(&mut s, MAIN, "require \"./lib\"\nanswer = read(1)\nanswer");
    let old = "def old(value); false; end";
    s.index_source(LIB, Some(old), None);
    open(&mut s, LIB, old);
    let saved = "# 🔎\r\ndef read(value); :saved; end";
    for (version, text) in [(2, saved), (3, "def read(value); 42; end")] {
        s.change_text(LIB, (version) as i64, text);
        if version == 2 {
            s.index_source(LIB, Some(text), None);
            assert_eq!(hover(&mut s), "answer : Symbol");
        }
    }
    assert_eq!(hover(&mut s), "answer : Int32");
    s.close_document(LIB);
    assert_eq!(hover(&mut s), "answer : Symbol");
    assert_eq!(
        s.workspace.disk[LIB].declarations[0].selection.start.line,
        1
    );
    assert_eq!(
        s.workspace.sources[LIB].candidates("read"),
        [saved.find("read").unwrap()]
    );
    assert!(s.workspace.sources[LIB].candidates("old").is_empty());
}

#[test]
fn equal_bytes_with_different_language_modes_need_different_trees() {
    let mut s = AnalysisHost::default();
    let text = "# header <%= read(1) %>";
    open(&mut s, MAIN, text);
    assert!(s.workspace.open[MAIN].doc.template.is_none());
    s.index_source(MAIN, Some(text), Some("ecr"));
    assert!(s.workspace.sources[MAIN].template);
    assert_eq!(
        s.workspace.sources[MAIN].candidates("read"),
        [text.find("read").unwrap()]
    );
}

#[test]
fn only_the_current_edit_and_last_save_retain_their_type_tables() {
    let mut s = AnalysisHost::default();
    let source = |n| format!("struct Item{n}\nend\ndef id(x : Array(Item{n})); x; end");
    s.index_source(MAIN, Some(&source(0)), None);
    open(&mut s, MAIN, &source(1));
    for n in 2..32 {
        let released = s.workspace.open[MAIN].index.paths.release_probe();
        s.change_text(MAIN, (n) as i64, &source(n));
        let name = format!("Item{n}");
        assert!(s.workspace.open[MAIN].index.constants.contains_key(&name));
        assert_eq!(s.workspace.paths.lookup(&name), None);
        if n % 2 == 0 {
            assert!(released());
            s.index_source(MAIN, Some(&source(n)), None);
        } else {
            assert!(!released(), "a save still references the previous edit");
            s.index_source(MAIN, Some(&source(0)), None);
            assert!(released(), "a replaced save kept the old edit alive");
        }
    }
}

#[test]
fn signature_edits_update_unchanged_callers_without_rebuilding_unrelated_macros() {
    let source = |ty: &str, ret: &str| {
        format!(
            "def read(value : {ty}) : {ret}; raise \"example\"; end\n{{% if true %}}def marker; end{{% end %}}"
        )
    };
    let mut s = AnalysisHost::default();
    open(&mut s, LIB, &source("Int32", "Int32"));
    open(
        &mut s,
        MAIN,
        "require \"./lib\"\nanswer = read(1)\nanswer\n{% if true %}def retained; end{% end %}",
    );
    assert_eq!(hover(&mut s), "answer : Int32");
    let retained = s.macros.live.get(MAIN).unwrap().1.paths.clone();
    for (i, (ty, ret)) in [("Int32", "Int64"), ("String", "String"), ("Int32", "Int32")]
        .into_iter()
        .enumerate()
    {
        s.change_text(LIB, (i + 2) as i64, &source(ty, ret));
        let report = s.diagnostics(MAIN, false).unwrap();
        if ty == "String" {
            assert_eq!(report[0].code, "argument-type");
        } else {
            assert!(report.is_empty());
            assert_eq!(hover(&mut s), format!("answer : {ret}"));
            let definition = match s.test_query(MAIN, 1, 10, Query::Definition) {
                Answer::Locations(items) => items,
                _ => panic!(),
            };
            assert_eq!(definition[0].uri, LIB);
        }
        assert!(retained.shared_with(&s.macros.live.get(MAIN).unwrap().1.paths));
    }
}

#[test]
fn application_reflection_sees_edited_sdk_signatures_and_undo() {
    let mut s = AnalysisHost::default();
    s.workspace.stdlib_root = Some("file:///sdk/".into());
    let uri = "file:///sdk/prelude.cr";
    let sdk = "class Item; def read : Int32; Int32.zero; end; end\n{% if true %}def retained; end{% end %}";
    open(&mut s, uri, sdk);
    open(
        &mut s,
        MAIN,
        "{% if Item.methods.first.return_type.stringify == \"Int32\" %}def numeric; end{% end %}",
    );
    let numeric = |s: &mut AnalysisHost| {
        s.prepare_live(MAIN).unwrap();
        s.index(MAIN)
            .unwrap()
            .declarations
            .iter()
            .any(|d| d.name == "numeric")
    };
    assert!(numeric(&mut s));
    for (i, ty) in ["Int64", "Int32"].into_iter().enumerate() {
        s.change_text(uri, (i + 2) as i64, &sdk.replace("Int32", ty));
        assert_eq!(numeric(&mut s), ty == "Int32");
    }
}

#[test]
fn a_missing_import_new_overload_or_unsaved_dependency_invalidates_the_active_tree() {
    let mut server = AnalysisHost::default();
    let source = "require \"./lib\"\nanswer = read(1)\nanswer";
    let lib = "def read(value); false; end";
    open(&mut server, MAIN, source);
    assert_eq!(hover(&mut server), "answer : _");
    assert!(server.memo.types.get(MAIN).is_some());
    server.index_source(LIB, Some(lib), None);
    assert!(server.memo.types.is_empty());
    assert_eq!(hover(&mut server), "answer : Bool");
    assert_eq!(hover(&mut server), "answer : Bool");
    open(
        &mut server,
        LIB,
        &format!("{lib}\ndef read(value : Int32); 42; end"),
    );
    assert!(server.memo.types.is_empty());
    assert_eq!(hover(&mut server), "answer : Int32");
    let released = server.memo.types.get(MAIN).unwrap().value.release_probe();
    assert!(!released());
    server.change_text(LIB, 2, "def read(value); :ok; end");
    assert!(server.memo.types.is_empty());
    assert!(released());
    assert_eq!(hover(&mut server), "answer : Symbol");
    server.close_document(LIB);
    assert_eq!(hover(&mut server), "answer : Bool");
    server.index_source(LIB, None, None);
    assert!(server.memo.types.is_empty());
    assert_eq!(hover(&mut server), "answer : _");
}

#[test]
fn editing_or_reopening_the_same_document_drops_old_node_identities() {
    let mut server = AnalysisHost::default();
    let disk = "\nanswer = 1\nanswer";
    server.index_source(MAIN, Some(disk), None);
    open(&mut server, MAIN, disk);
    assert_eq!(hover(&mut server), "answer : Int32");
    assert!(server.memo.types.get(MAIN).is_some());
    server.close_document(MAIN);
    assert!(server.memo.types.is_empty());
    open(&mut server, MAIN, disk);
    assert_eq!(hover(&mut server), "answer : Int32");
    server.change_text(MAIN, 2, "\nanswer = true\nanswer");
    assert!(server.memo.types.is_empty());
    assert_eq!(hover(&mut server), "answer : Bool");
}

#[test]
fn conditional_views_and_templates_never_publish_expression_slots() {
    let mut server = AnalysisHost::default();
    server.setup(
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{
            "entrypoints":[{"path":"main.cr","flags":["feature"]}]
        }}]}),
    );
    open(
        &mut server,
        MAIN,
        "{% if flag?(:feature) %}\nanswer = 1\nanswer\n{% end %}",
    );
    assert_eq!(hover(&mut server), "answer : Int32");
    assert!(server.memo.types.is_empty());
    let view = "file:///app/view.ecr";
    open(&mut server, view, "<% answer = true %>\n<%= answer %>");
    let result = hover_at(&mut server, view, 1, 6);
    assert_eq!(result, "answer : Bool");
    assert!(server.memo.types.is_empty());
}

#[test]
fn switching_entrypoints_rechecks_unchanged_nodes_against_the_selected_program() {
    let mut server = AnalysisHost::default();
    server.setup(
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{
            "entrypoints":[{"name":"a","path":"a.cr"},{"name":"b","path":"b.cr"}]
        }}]}),
    );
    for (name, value) in [("a", "1"), ("b", "true")] {
        server.index_source(
            &format!("file:///app/{name}.cr"),
            Some(&format!("require \"./main\"\ndef source; {value}; end")),
            None,
        );
    }
    open(&mut server, MAIN, "\nanswer = source\nanswer");
    for (name, expected) in [("a", "Int32"), ("b", "Bool"), ("a", "Int32")] {
        server.select_program("file:///app/", name).unwrap();
        assert!(server.memo.types.is_empty());
        assert_eq!(hover(&mut server), format!("answer : {expected}"));
        assert!(server.memo.types.get(MAIN).is_some());
    }
}

#[test]
fn import_graphs_depend_on_edges_they_read_and_on_missing_files() {
    let mut server = AnalysisHost::default();
    open(&mut server, MAIN, "require \"./lib\"");
    open(&mut server, LIB, "def read; end");
    let other = "file:///app/other.cr";
    open(&mut server, other, "");
    let files = |s: &AnalysisHost, path: &str| {
        s.shared_graph(path.to_owned(), None, &mut SearchGraphs::default())
            .iter()
            .map(|(uri, _)| (*uri).to_owned())
            .collect::<Vec<_>>()
    };
    let roots = |s: &AnalysisHost| {
        s.programs
            .graphs
            .lock()
            .unwrap()
            .iter()
            .map(|m| m.key.1.clone())
            .collect::<Vec<_>>()
    };
    let change = |s: &mut AnalysisHost, version: u64, text: &str| {
        s.change_text(LIB, (version) as i64, text);
    };
    assert_eq!(files(&server, MAIN), [MAIN, LIB]);
    assert_eq!(files(&server, other), [other]);
    change(&mut server, 2, "def read; 1; end");
    assert_eq!(roots(&server), [MAIN, other]);
    change(&mut server, 3, "require \"./new\"");
    assert_eq!(roots(&server), [other]);
    assert_eq!(files(&server, MAIN), [MAIN, LIB]);
    let path = "file:///app/new.cr";
    server.index_source(path, Some("class New; end"), None);
    assert!(roots(&server).is_empty());
    assert_eq!(files(&server, MAIN), [MAIN, LIB, path]);
    server.index_source(path, None, None);
    assert_eq!(files(&server, MAIN), [MAIN, LIB]);
}

#[test]
fn unrelated_identical_overlays_keep_the_active_type_memo() {
    let mut server = AnalysisHost::default();
    let source = "\nanswer = 1\nanswer";
    server.index_source(LIB, Some(""), None);
    open(&mut server, MAIN, source);
    assert_eq!(hover(&mut server), "answer : Int32");
    let at = server.memo.types.get(MAIN).unwrap().at;
    open(&mut server, LIB, "");
    server.close_document(LIB);
    server.index_source(MAIN, Some(source), None);
    assert_eq!(server.memo.types.get(MAIN).unwrap().at, at);
    assert_eq!(hover(&mut server), "answer : Int32");
    open(&mut server, MAIN, source);
    assert!(server.memo.types.is_empty());
}

#[test]
fn switching_between_files_keeps_each_files_types() {
    let mut server = AnalysisHost::default();
    let at = |s: &AnalysisHost, uri: &str| s.memo.types.get(uri).map(|m| m.at);
    let hover_in = |s: &mut AnalysisHost, uri: &str| hover_at(s, uri, 2, 2);
    // Files of one program share its macro scope.
    server.setup(
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{
            "entrypoints":[{"path":"main.cr"}]
        }}]}),
    );
    open(&mut server, MAIN, "require \"./lib\"\nanswer = 1\nanswer");
    open(&mut server, LIB, "\nanswer = true\nanswer");
    assert_eq!(hover_in(&mut server, MAIN), "answer : Int32");
    let main = at(&server, MAIN).unwrap();
    assert_eq!(hover_in(&mut server, LIB), "answer : Bool");
    // Switching back reuses the first file's types.
    assert_eq!(at(&server, MAIN), Some(main));
    assert_eq!(hover_in(&mut server, MAIN), "answer : Int32");
    assert_eq!(at(&server, MAIN), Some(main));
    assert!(at(&server, LIB).is_some());
    // A top-level local is invisible to other files. Only the edited
    // file's types go.
    server.change_text(LIB, 2, "\nanswer = :ok\nanswer");
    assert_eq!(at(&server, MAIN), Some(main));
    assert!(at(&server, LIB).is_none());
    assert_eq!(hover_in(&mut server, LIB), "answer : Symbol");
    assert_eq!(hover_in(&mut server, MAIN), "answer : Int32");
    // A new declaration can change any file that reads it.
    server.change_text(LIB, 3, "def read; 1; end\nanswer = :ok\nanswer");
    assert!(server.memo.types.is_empty());
    assert_eq!(hover_in(&mut server, MAIN), "answer : Int32");
    // Only the most recent files stay cached.
    let files: Vec<String> = (0..TypeMemos::FILES + 1)
        .map(|i| format!("file:///app/file{i}.cr"))
        .collect();
    let requires: String = (0..files.len())
        .map(|i| format!("require \"./file{i}\"\n"))
        .collect();
    server.change_text(MAIN, 2, &format!("{requires}answer = 1\nanswer"));
    for uri in &files {
        open(&mut server, uri, "\nanswer = 1\nanswer");
    }
    for uri in &files {
        assert_eq!(hover_in(&mut server, uri), "answer : Int32");
    }
    assert_eq!(server.memo.types.len(), TypeMemos::FILES);
    assert!(at(&server, &files[0]).is_none());
    assert!(at(&server, files.last().unwrap()).is_some());
}

#[test]
fn unsaved_buffers_open_and_close_as_edits_of_the_saved_file() {
    let mut server = AnalysisHost::default();
    server.index_source(MAIN, Some("require \"./lib\"\nanswer = read\nanswer"), None);
    server.index_source(LIB, Some("def read; 1; end"), None);
    open(
        &mut server,
        MAIN,
        "require \"./lib\"\nanswer = read\nanswer",
    );
    assert_eq!(hover(&mut server), "answer : Int32");
    let graphs = server.memo.revisions.membership;
    // A body change keeps every import graph.
    open(&mut server, LIB, "def read; true; end");
    assert_eq!(hover(&mut server), "answer : Bool");
    open(&mut server, LIB, "def read; 1.5; end");
    assert_eq!(hover(&mut server), "answer : Float64");
    server.close_document(LIB);
    assert_eq!(hover(&mut server), "answer : Int32");
    assert_eq!(server.memo.revisions.membership, graphs);
    // A changed require still invalidates the graphs that read it.
    let imports = server.memo.revisions.imports;
    open(&mut server, LIB, "require \"./other\"\ndef read; :ok; end");
    assert!(server.memo.revisions.imports > imports);
    assert_eq!(hover(&mut server), "answer : Symbol");
    server.close_document(LIB);
    assert_eq!(hover(&mut server), "answer : Int32");
}

#[test]
fn edits_inside_one_method_keep_the_other_methods_types() {
    let mut server = AnalysisHost::default();
    let source = |read: &str| {
        format!(
            "class Box\n  def size\n    count = 1\n    count\n  end\n\n  def read\n    {read}\n    1\n  end\nend\n"
        )
    };
    let hover_at =
        |s: &mut AnalysisHost, line: usize, character: usize| hover_at(s, MAIN, line, character);
    open(&mut server, MAIN, &source("text = \"a\""));
    assert_eq!(hover_at(&mut server, 3, 5), "count : Int32");
    let change = |s: &mut AnalysisHost, version: u64, text: &str| {
        s.change_text(MAIN, (version) as i64, text);
    };
    // The edit stays inside `read`, so `size` keeps its types.
    change(&mut server, 2, &source("text = :a"));
    assert!(server.memo.types.get(MAIN).is_some(), "carried");
    assert_eq!(hover_at(&mut server, 3, 5), "count : Int32");
    assert_eq!(hover_at(&mut server, 7, 5), "text : Symbol");
    // Writing an instance variable can change every method's types.
    change(&mut server, 3, &source("@text = :a"));
    assert!(server.memo.types.get(MAIN).is_none());
    assert_eq!(hover_at(&mut server, 3, 5), "count : Int32");
    // So can an edit outside any method.
    change(&mut server, 4, &format!("X = 1\n{}", source("@text = :a")));
    assert!(server.memo.types.get(MAIN).is_none());
    assert_eq!(hover_at(&mut server, 4, 5), "count : Int32");
}

#[test]
fn reflected_method_names_in_another_file_invalidate_cached_expansions() {
    let mut server = AnalysisHost::default();
    let library = |name: &str| {
        format!(
            r#"
class Source
  def {name}; end
end
def projected
  {{% if Source.has_method?(:label) %}}
    "found"
  {{% else %}}
    nil
  {{% end %}}
end"#
        )
    };
    open(&mut server, LIB, &library("other"));
    open(
        &mut server,
        MAIN,
        "require \"./lib\"\nanswer = projected\nanswer",
    );
    assert_eq!(hover(&mut server), "answer : Nil");
    assert!(server.memo.types.get(MAIN).is_some());
    for (version, name, ty) in [(2, "label", "String"), (3, "other", "Nil")] {
        server.change_text(LIB, (version) as i64, &library(name));
        assert_eq!(hover(&mut server), format!("answer : {ty}"));
    }
}

#[test]
fn a_changed_method_drops_only_the_types_that_can_reach_it() {
    let mut server = AnalysisHost::default();
    server.setup(
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{
            "entrypoints":[{"path":"main.cr"}]
        }}]}),
    );
    let file = |name: &str| format!("file:///app/{name}.cr");
    let lib = |foo: &str| {
        format!(
            "def foo\n  {foo}\nend\ndef bar\n  1\nend\ndef wrap\n  foo\nend\ndef to_s\n  \"\"\nend\n"
        )
    };
    open(
        &mut server,
        MAIN,
        "require \"./lib\"\nrequire \"./a\"\nrequire \"./b\"\nrequire \"./c\"",
    );
    open(&mut server, &file("lib"), &lib("1"));
    for (name, call) in [("a", "foo"), ("b", "bar"), ("c", "wrap")] {
        open(
            &mut server,
            &file(name),
            &format!("\nanswer = {call}\nanswer"),
        );
    }
    let hover_in = |s: &mut AnalysisHost, uri: &str| hover_at(s, uri, 2, 2);
    for name in ["a", "b", "c"] {
        assert_eq!(hover_in(&mut server, &file(name)), "answer : Int32");
    }
    let cached = |s: &AnalysisHost, name: &str| s.memo.types.get(&file(name)).is_some();
    server.change_text(&file("lib"), 2, &lib("true"));
    // `b` never reaches foo. `c` reaches it through wrap.
    assert!(!cached(&server, "a"));
    assert!(cached(&server, "b"));
    assert!(!cached(&server, "c"));
    assert_eq!(hover_in(&mut server, &file("a")), "answer : Bool");
    assert_eq!(hover_in(&mut server, &file("b")), "answer : Int32");
    assert_eq!(hover_in(&mut server, &file("c")), "answer : Bool");
    // No query looked up to_s, so changing it keeps every file's types.
    let to_s = lib("true").replace("  \"\"\n", "  :text\n");
    server.change_text(&file("lib"), 3, &to_s);
    for name in ["a", "b", "c"] {
        assert!(cached(&server, name), "{name}");
    }
    assert_eq!(hover_in(&mut server, &file("a")), "answer : Bool");
    assert_eq!(hover_in(&mut server, &file("b")), "answer : Int32");
}

#[test]
fn overload_edits_keep_disjoint_readers_and_invalidate_the_previous_choice() {
    let mut s = AnalysisHost::default();
    let app = "file:///app/reader.cr";
    let b = "file:///app/unrelated.cr";
    s.setup(json!({"workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr"}]}}]}));
    open(
        &mut s,
        MAIN,
        "require \"./lib\"\nrequire \"./reader\"\nrequire \"./unrelated\"",
    );
    let base = "class Table\n def get(x); true; end\n def other; 1; end\nend";
    let extra = base.replace(" def other", " def get(x : Int32); :ok; end\n def other");
    open(&mut s, LIB, base);
    open(&mut s, app, "v = Table.new.get(1)\nv");
    open(&mut s, b, "v = 123\nv");
    let hover = |s: &mut AnalysisHost, uri: &str| hover_at(s, uri, 1, 0);
    assert_eq!(hover(&mut s, app), "v : Bool");
    assert_eq!(hover(&mut s, b), "v : Int32");
    for (version, text, expected) in [(2, extra.as_str(), "v : Symbol"), (3, base, "v : Bool")] {
        s.apply_change(DocumentChange::Replace {
            uri: LIB,
            version,
            text: Some(text),
        })
        .unwrap();
        assert!(s.memo.types.get(app).is_none());
        assert!(s.memo.types.get(b).is_some());
        assert_eq!(hover(&mut s, app), expected);
        assert!(s.memo.types.get(b).is_some());
    }
}

#[test]
fn structural_lookups_track_absent_and_previously_rejected_methods() {
    let read = |s: &mut AnalysisHost| hover_at(s, MAIN, 2, 3);
    for (body, first, old, next) in [
        (
            "sink.read\n  sink.write",
            "def read; end",
            "def old; end",
            "def write; end",
        ),
        (
            "sink.write(1)",
            "def write(x : Int32); end",
            "def write(x : String); end",
            "def write(x : String); end; def write(x : Int32); end",
        ),
    ] {
        let lib = |methods: &str| format!("class A; {first}; end\nclass B; {methods}; end");
        let start = |text: &str| {
            let mut s = AnalysisHost::default();
            open(&mut s, LIB, text);
            open(
                &mut s,
                MAIN,
                &format!("require \"./lib\"\ndef render(sink)\n  {body}\nend"),
            );
            s
        };
        let mut s = start(&lib(old));
        let before = read(&mut s);
        assert_eq!(before, "sink : ~A");
        let next = lib(next);
        let expected = read(&mut start(&next));
        assert_ne!(before, expected);
        s.apply_change(DocumentChange::Replace {
            uri: LIB,
            version: 2,
            text: Some(&next),
        })
        .unwrap();
        assert_eq!(read(&mut s), expected);
    }
}

#[test]
fn a_rebuilt_macro_graph_keeps_types_unless_what_it_generates_changes() {
    let mut server = AnalysisHost::default();
    server.setup(
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{
            "entrypoints":[{"path":"main.cr"}]
        }}]}),
    );
    let lib = |body: &str| {
        format!(
            "macro make(name)\n  def {{{{name.id}}}}\n    {body}\n  end\nend\nclass Box\n  make value\nend\n"
        )
    };
    open(&mut server, LIB, &lib("1"));
    open(
        &mut server,
        MAIN,
        "require \"./lib\"\nanswer = Box.new.value\nanswer",
    );
    assert_eq!(hover(&mut server), "answer : Int32");
    let change = |s: &mut AnalysisHost, version: u64, text: &str| {
        s.change_text(LIB, (version) as i64, text);
    };
    // The template changes, but it generates the same method, so the
    // rebuild keeps the types.
    change(&mut server, 2, &lib("1 # one"));
    server.prepare_live(MAIN).unwrap();
    assert!(
        server.memo.types.get(MAIN).is_some(),
        "kept after an identical rebuild"
    );
    assert_eq!(hover(&mut server), "answer : Int32");
    // Now the generated method returns something else.
    change(&mut server, 3, &lib("true"));
    server.prepare_live(MAIN).unwrap();
    assert!(
        server.memo.types.get(MAIN).is_none(),
        "dropped after a different rebuild"
    );
    assert_eq!(hover(&mut server), "answer : Bool");

    // The first editor request after an edit may itself trigger the
    // rebuild. It must participate in the same invalidation check.
    let released = server.memo.types.get(MAIN).unwrap().value.release_probe();
    change(&mut server, 4, &lib("true # still true"));
    assert_eq!(hover(&mut server), "answer : Bool");
    assert!(!released(), "a matching expansion kept the caller's types");
    change(&mut server, 5, &lib("1"));
    assert!(
        server.memo.types.get(MAIN).is_some(),
        "rebuild still pending"
    );
    assert_eq!(hover(&mut server), "answer : Int32");
    assert!(released(), "a changed expansion evicted the caller's types");
}

#[test]
fn opening_a_saved_file_keeps_disk_cache_keys_and_unsaved_edits_separate() {
    let mut host = AnalysisHost::default();
    host.load_project_cache(&[]);
    let text = "class Packet\n def read : Int32; 1; end\nend\nanswer = Packet.new.read\nanswer";
    host.index_source(MAIN, Some(text), None);
    let key = host.workspace.disk[MAIN].source_key.unwrap();
    host.open_indexed(MAIN).unwrap();
    assert_eq!(host.workspace.open[MAIN].index.source_key, None);
    assert_eq!(hover_at(&mut host, MAIN, 4, 1), "answer : Int32");
    host.change_text(MAIN, 2, &text.replace("Int32; 1", "Bool; true"));
    assert_eq!(hover_at(&mut host, MAIN, 4, 1), "answer : Bool");
    host.close_document(MAIN);
    assert_eq!(host.workspace.disk[MAIN].source_key, Some(key));
    host.open_indexed(MAIN).unwrap();
    assert_eq!(hover_at(&mut host, MAIN, 4, 1), "answer : Int32");
}

#[test]
fn opening_an_unchanged_guarded_source_observes_new_target_flags() {
    let mut host = AnalysisHost::default();
    let text = "{% skip_file if flag?(:device) %}\nclass Stub; end";
    host.index_source(MAIN, Some(text), None);
    assert!(host.workspace.disk[MAIN].skipped_by.is_empty());
    let mut target = crate::target::Target::host_defaults();
    target.flags.push("device".into());
    host.configure(vec![], target, false);
    host.open_indexed(MAIN).unwrap();
    assert_eq!(host.workspace.open[MAIN].index.skipped_by, vec![None]);
}
