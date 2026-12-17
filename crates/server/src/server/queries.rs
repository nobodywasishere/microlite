//! Share document views, analysis and type caches across editor queries.
use super::dispatch::{INVALID, Reply};
use super::*;

impl Server {
    pub(super) fn diagnostic(&mut self, uri: &str, params: &Value) -> Reply {
        let f = self.open.get(uri).ok_or(INVALID)?;
        if self.indexing || params["syntaxOnly"] == true {
            return Ok(protocol::report(&crate::diagnostics::report(&f.doc, None)));
        }
        if let Some(report) = f.report.get() {
            return Ok(protocol::report(report));
        }
        self.prepare_live(uri);
        let f = &self.open[uri];
        let view = f.view(self.target(uri));
        let doc = view.map_or(&f.doc, |v| &v.doc);
        let saved = self.types.take();
        let mut graph = SearchGraphs::default();
        let files = self.reachable_in(uri, &mut graph);
        let mut analysis = self.analysis_in(uri, doc, files, false);
        if !graph.incomplete && doc.template.is_none() {
            analysis.method_evidence = self.method_evidence(uri, &analysis.files);
        }
        if view.is_none() && doc.template.is_none() {
            analysis.restore_types(saved);
        }
        let report = crate::diagnostics::report(&f.doc, Some(&analysis));
        let response = protocol::report(&report);
        if !analysis.exhausted() {
            let _ = f.report.set(report);
        }
        if view.is_none() {
            self.types = analysis.into_cached_types();
        }
        Ok(response)
    }

    pub(super) fn code_action(&self, uri: &str, params: &Value) -> Reply {
        let f = self.open.get(uri).ok_or(INVALID)?;
        let start = f.doc.offset(&params["range"]["start"]).ok_or(INVALID)?;
        let end = f.doc.offset(&params["range"]["end"]).ok_or(INVALID)?;
        if start > end {
            return Err(INVALID);
        }
        if let Some(only) = params["context"].get("only")
            && !only
                .as_array()
                .ok_or(INVALID)?
                .iter()
                .any(|kind| kind == "quickfix" || kind == "")
        {
            return Ok(json!([]));
        }
        let fixes = crate::diagnostics::actions(&f.doc, start, end);
        Ok(protocol::actions(uri, f.doc.version, fixes))
    }

    pub(super) fn query(&mut self, method: &str, uri: &str, params: &Value) -> Reply {
        let f = self.open.get(uri).ok_or(INVALID)?;
        let view = f.view(self.target(uri));
        // Display preferences are per request. They never change
        // the selected program or invalidate live macro expansion.
        let compact = params["compactUnknowns"]
            .as_bool()
            .unwrap_or(self.compact_unknowns);
        let (doc, start, end) = if method == "textDocument/inlayHint" {
            let doc = view.map_or(&f.doc, |v| &v.doc);
            let start = doc.offset(&params["range"]["start"]).ok_or(INVALID)?;
            let end = doc.offset(&params["range"]["end"]).ok_or(INVALID)?;
            if start > end {
                return Err(INVALID);
            }
            (doc, start, end)
        } else {
            let byte = f.doc.offset(&params["position"]).ok_or(INVALID)?;
            let source = view.map_or(Some(&f.doc), |v| v.document_at(&f.doc, byte));
            let Some(doc) = source.filter(|doc| doc.in_code(byte)) else {
                return Ok(match method {
                    "textDocument/definition"
                    | "textDocument/typeDefinition"
                    | "textDocument/implementation"
                    | "textDocument/completion" => json!([]),
                    _ => Value::Null,
                });
            };
            if method == "textDocument/completion"
                && let Some(items) = self.require_completion(uri, doc, byte)
            {
                return Ok(items);
            }
            (doc, byte, byte)
        };

        let saved = self.types.take();
        let mut analysis = self.analysis(uri, doc);
        analysis.compact_unknowns = compact;
        if view.is_none() && doc.template.is_none() {
            analysis.restore_types(saved);
        }
        let result = match method {
            "textDocument/inlayHint" => {
                protocol::inlay_hints(microlite_ide::inlay_hints(&analysis, start, end))
            }
            "textDocument/signatureHelp" => {
                protocol::signature_help(microlite_ide::signature_help(&analysis, start))
            }
            "textDocument/hover" => protocol::hover(microlite_ide::hover(&analysis, start)),
            "textDocument/implementation" => {
                protocol::locations(&microlite_ide::implementation(&mut analysis, start))
            }
            "textDocument/typeDefinition" => {
                protocol::locations(&microlite_ide::type_definition(&mut analysis, start))
            }
            "textDocument/definition" => protocol::locations(&microlite_ide::definition(
                &mut analysis,
                start,
                |uri, path| self.imports(uri, path),
            )),
            _ => protocol::completion(microlite_ide::completion(&mut analysis, start)),
        };
        if view.is_none() {
            self.types = analysis.into_cached_types();
        }
        Ok(result)
    }
}
