//! Validate a rename against workspace sources and emit versioned edits.
use super::super::SpanExt;
use super::{Checked, Document, Server};
use crate::{
    analysis::{
        Analysis,
        references::{AMBIGUOUS, selection, valid},
    },
    project::Project,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

impl Server {
    fn editable(&self, uri: &str) -> bool {
        uri != self.macro_api.uri
            && !self
                .stdlib_root
                .as_ref()
                .is_some_and(|root| uri.starts_with(root))
            && (self.projects.is_empty() || Project::find(&self.projects, uri).is_some())
            && self.source(uri).is_some()
    }

    pub(crate) fn rename(
        &self,
        uri: &str,
        doc: &Document,
        byte: usize,
        name: Option<&str>,
    ) -> Checked<Value> {
        if self.indexing {
            return Err("Rename requires a complete workspace index");
        }
        // A plausible provider is useful for navigation but cannot prove
        // which occurrences are safe to edit. Search with the same rule.
        let analysis = self.analysis_in(uri, doc, self.reachable(uri), true);
        let symbol = self.selected_symbol(&analysis, byte).ok_or(AMBIGUOUS)?;
        let [target] = symbol.targets.as_slice() else {
            return Err(AMBIGUOUS);
        };
        let path = target.uri.as_str();
        if !self.editable(uri) || !self.editable(path) {
            return Err("Cannot edit a standard library or external declaration");
        }

        let (replacement, is_constant) = if symbol.local {
            (analysis.local_replacement(&symbol, target, name)?, false)
        } else {
            let declaration = self
                .index(path)
                .and_then(|i| {
                    i.declarations.iter().find(|d| {
                        d.name.rsplit("::").next() == Some(symbol.name.as_str())
                            && selection(d) == target.range
                    })
                })
                .ok_or(AMBIGUOUS)?;
            let mut checked: BTreeSet<_> =
                analysis.program.files.iter().map(|(uri, _)| *uri).collect();
            let others = self
                .sources
                .keys()
                .chain(self.open.keys())
                .filter(|uri| checked.insert(uri.as_str()))
                .filter_map(|uri| Some((uri.as_str(), self.index(uri)?)));
            let is_constant = analysis.check_declarations(declaration, name, others, |uri| {
                let context = self.reachable(uri);
                context
                    .iter()
                    .any(|(source, _)| *source == path)
                    .then(|| Analysis::new(analysis.uri, analysis.doc, context, self.target(uri)))
            })?;
            (None, is_constant)
        };
        let method = !symbol.local && !is_constant;
        if !valid(&symbol.name, is_constant, method) {
            return Err("This symbol cannot be renamed safely");
        }
        let Some(new) = name else {
            return Ok(json!({"range":symbol.range.json(),"placeholder":symbol.name}));
        };
        if new == symbol.name || !valid(new, is_constant, method) {
            return Err("Expected a different, valid Crystal name of the same kind");
        }
        let mut edits: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
        let hits = self.search(&symbol, doc, true, Some(new))?;
        for hit in &hits {
            let uri = hit.uri.as_str();
            if !self.editable(uri) {
                return Err("A reference is outside the editable workspace");
            }
            let text = if hit == target {
                replacement.as_deref().unwrap_or(new)
            } else {
                new
            };
            edits
                .entry(uri)
                .or_default()
                .push(json!({"range":hit.range.json(), "newText":text}));
        }
        let changes: Vec<_> = edits
            .into_iter()
            .map(|(uri, edits)| {
                let version = self.open.get(uri).map(|f| f.doc.version);
                json!({"textDocument":{"uri":uri, "version":version},"edits":edits})
            })
            .collect();
        Ok(json!({"documentChanges":changes}))
    }
}
