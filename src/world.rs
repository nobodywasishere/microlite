//! Data shared by a request's import graph, macro expansion and analysis.
mod guards;
pub(crate) use guards::View;
pub(crate) mod templates;
use crate::{
    document::{Document, Span},
    index::Index,
    occurrences::{Source, Spellings},
    project::Project,
    target::Target,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::OnceLock,
};

pub(crate) struct Diagnostic {
    pub range: Span,
    pub code: &'static str,
    pub message: String,
}

pub(crate) struct OpenFile {
    pub(crate) doc: Document,
    pub(crate) index: Index,
    pub(crate) hosts: OnceLock<Vec<templates::Host>>,
    pub(crate) view: OnceLock<Option<View>>,
    pub(crate) report: OnceLock<Vec<Diagnostic>>,
}

impl OpenFile {
    pub(crate) fn view(&self, target: &Target) -> Option<&View> {
        self.view
            .get_or_init(|| View::select(target, &self.doc))
            .as_ref()
    }
}

// Borrow the overlay and the workspace together for one immutable query.
// No document, index or project list is copied when taking a snapshot.
pub(crate) struct Snapshot<'a> {
    pub(crate) open: &'a BTreeMap<String, OpenFile>,
    pub(crate) disk: &'a BTreeMap<String, Index>,
    pub(crate) sources: &'a BTreeMap<String, Source>,
    pub(crate) spellings: &'a Spellings,
    pub(crate) projects: &'a [Project],
    pub(crate) stdlib_root: Option<&'a str>,
}

impl Snapshot<'_> {
    // Generated files and parent templates can sit outside the entrypoint
    // import graph. Use the latest index for each workspace source.
    pub(crate) fn template_files(&self) -> impl Iterator<Item = (&str, &Index)> {
        self.disk
            .iter()
            .filter(|(key, _)| !self.open.contains_key(*key))
            .chain(self.open.iter().map(|(key, f)| (key, &f.index)))
            .filter(|(uri, index)| {
                !index.template_origins.is_empty()
                    || ((!index.templates.is_empty() || index.guarded_templates)
                        && self.is_template(uri))
            })
            .map(|(key, index)| (key.as_str(), index))
    }

    pub(crate) fn is_template(&self, uri: &str) -> bool {
        match self.open.get(uri) {
            Some(f) => f.doc.template.is_some(),
            None => self.sources.get(uri).is_some_and(|s| s.template),
        }
    }

    // Never retain a second tree for a closed caller. The cached selection
    // is valid only for the target that was active when it was indexed.
    pub(crate) fn with_caller(&self, uri: &str, target: &Target, visit: impl FnOnce(&Document)) {
        if let Some(open) = self.open.get(uri) {
            visit(open.view(target).map_or(&open.doc, |view| &view.doc));
        } else if let Some(source) = self.sources.get(uri) {
            let mut parser = crate::parser();
            if source.needs_view(target, false) {
                let raw =
                    Document::project_guards(&mut parser, &source.text, 0, source.template, &[]);
                visit(
                    View::select(target, &raw)
                        .as_ref()
                        .map_or(&raw, |view| &view.doc),
                );
            } else {
                visit(&source.document(&mut parser));
            }
        }
    }
}

pub(crate) type Scope<'a> = Vec<(&'a str, &'a Index)>;

// A reference search visits many callers of the same program. Borrow the
// current overlays and resolved import edges for just this immutable request.
#[derive(Default)]
pub(crate) struct SearchGraphs<'a> {
    pub(crate) roots: HashMap<(&'a str, String), Scope<'a>>,
    pub(crate) edges: HashMap<(&'a str, &'a str), (Scope<'a>, bool)>,
    pub(crate) incomplete: bool,
}

pub(crate) struct MethodEvidence<'a> {
    pub(crate) live: &'a crate::macros::Live,
    pub(crate) sdk: &'a crate::macros::Live,
    pub(crate) possible: Box<crate::macros::Live>,
}

impl MethodEvidence<'_> {
    pub(crate) fn complete_for(&self, owner: &str) -> bool {
        self.live.complete_for(owner)
            && self.sdk.complete_for(owner)
            && self.possible.complete_for(owner)
    }
}
