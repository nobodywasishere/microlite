//! Validate a rename against workspace sources and emit versioned edits.
use super::{AnalysisHost, Checked};
use crate::document::{Span, TextEdit};
use crate::{
    analysis::{
        Ctx,
        references::{AMBIGUOUS, selection, valid},
    },
    project::Project,
};
pub enum Rename {
    Prepare { range: Span, placeholder: String },
    Edits(Vec<FileEdits>),
}
pub struct FileEdits {
    pub uri: String,
    pub version: Option<i64>,
    pub edits: Vec<TextEdit>,
}
use std::collections::{BTreeMap, BTreeSet};

impl AnalysisHost {
    fn editable(&self, uri: &str) -> bool {
        uri != self.macros.macro_api.uri
            && !self
                .workspace
                .stdlib_root
                .as_ref()
                .is_some_and(|root| uri.starts_with(root))
            && (self.programs.projects.is_empty()
                || Project::find(&self.programs.projects, uri).is_some())
            && self.source(uri).is_some()
    }

    pub fn rename(&self, uri: &str, byte: usize, name: Option<&str>) -> Checked<Rename> {
        if !self.ready() {
            return Err("Rename requires a complete workspace index");
        }
        let doc = &self.open_file(uri).ok_or("Document is not open")?.doc;
        if !doc.text.is_char_boundary(byte) {
            return Err("Invalid position");
        }
        // A plausible provider is useful for navigation but cannot prove
        // which occurrences are safe to edit. Search with the same rule.
        let analysis = self.analysis_in(uri, doc, self.reachable(uri), &self.macros.live, true);
        let symbol = self.selected_symbol(&analysis, byte).ok_or(AMBIGUOUS)?;
        let [target] = symbol.targets.as_slice() else {
            return Err(AMBIGUOUS);
        };
        let path = target.uri.as_str();
        if !self.editable(uri) || !self.editable(path) {
            return Err("Cannot edit a standard library or external declaration");
        }

        if !symbol.local {
            for file in [uri, path] {
                if !self.is_template(file) && !self.certain_program(file) {
                    return Err("Rename needs unambiguous programs with resolved imports");
                }
            }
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
                .workspace
                .sources
                .keys()
                .chain(self.workspace.open.keys())
                .filter(|uri| checked.insert(uri.as_str()))
                .filter_map(|uri| Some((uri.as_str(), self.index(uri)?)));
            let is_constant = analysis.check_declarations(declaration, name, others, |uri| {
                let context = self.reachable(uri);
                context
                    .iter()
                    .any(|(source, _)| *source == path)
                    .then(|| Ctx::new(analysis.uri, analysis.doc, context, self.target(uri)))
            })?;
            // Check the selected occurrence and conflicts against each
            // program's own expanded declarations before preparing edits.
            let mut graphs = crate::world::SearchGraphs::default();
            let roots = self.program_roots(uri);
            let consumers = self.program_roots(path);
            if roots.iter().any(|root| !consumers.contains(root)) {
                return Err(AMBIGUOUS);
            }
            for root in &consumers {
                if roots.first() == Some(root) {
                    continue;
                }
                let program = self
                    .alternate(uri, root, &mut graphs)
                    .ok_or("Request cancelled")?;
                let context = self.analysis_in(uri, doc, program.scope(self), &program.live, true);
                if roots.contains(root)
                    && self
                        .selected_symbol(&context, byte)
                        .is_none_or(|s| s.targets != symbol.targets)
                {
                    return Err(AMBIGUOUS);
                }
                let local = context
                    .program
                    .files
                    .iter()
                    .find(|(p, _)| *p == path)
                    .and_then(|(_, idx)| {
                        idx.declarations
                            .iter()
                            .find(|d| d.name == declaration.name && selection(d) == target.range)
                    })
                    .ok_or(AMBIGUOUS)?;
                context.check_declarations(local, name, std::iter::empty(), |_| None)?;
            }
            (None, is_constant)
        };
        let method = !symbol.local && !is_constant;
        if !valid(&symbol.name, is_constant, method) {
            return Err("This symbol cannot be renamed safely");
        }
        let Some(new) = name else {
            return Ok(Rename::Prepare {
                range: symbol.range,
                placeholder: symbol.name,
            });
        };
        if new == symbol.name || !valid(new, is_constant, method) {
            return Err("Expected a different, valid Crystal name of the same kind");
        }
        let mut edits: BTreeMap<&str, Vec<TextEdit>> = BTreeMap::new();
        let hits = self.search(&symbol, &analysis, true, Some(new))?;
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
            edits.entry(uri).or_default().push(TextEdit {
                span: hit.range,
                text: text.to_owned(),
            });
        }
        let changes: Vec<_> = edits
            .into_iter()
            .map(|(uri, edits)| {
                let version = self.workspace.open.get(uri).map(|f| f.doc.version);
                FileEdits {
                    uri: uri.to_owned(),
                    version,
                    edits,
                }
            })
            .collect();
        Ok(Rename::Edits(changes))
    }
}
