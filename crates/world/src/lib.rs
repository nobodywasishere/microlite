//! Data shared by a request's import graph, macro expansion and analysis.
pub mod occurrences;
pub mod project;
use microlite_index as index;
use microlite_macros as macros;
use microlite_syntax::{self as syntax, document, parser};
use microlite_target as target;
use microlite_types as types;

mod guards;
pub use guards::View;
pub mod templates;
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

#[derive(Clone)]
pub struct Diagnostic {
    pub range: Span,
    pub code: &'static str,
    pub message: String,
}

pub struct OpenFile {
    pub doc: Document,
    pub index: Index,
    pub hosts: OnceLock<Vec<templates::Host>>,
    pub view: OnceLock<Option<View>>,
    pub report: OnceLock<Vec<Diagnostic>>,
}

impl OpenFile {
    pub fn view(&self, target: &Target) -> Option<&View> {
        self.view
            .get_or_init(|| View::select(target, &self.doc))
            .as_ref()
    }
}

type LoadedSdk = (Box<Index>, Option<u64>);
type LazySdk = std::sync::LazyLock<LoadedSdk, Box<dyn FnOnce() -> LoadedSdk + Send + Sync>>;

// Unused SDK files keep their scan-time bytes. Loading one never reads
// the filesystem again or changes the set of paths visible to a query.
pub enum DiskIndex {
    Ready(Box<Index>),
    Deferred(LazySdk),
}

impl std::ops::Deref for DiskIndex {
    type Target = Index;
    fn deref(&self) -> &Index {
        match self {
            Self::Ready(index) => index,
            Self::Deferred(index) => &index.0,
        }
    }
}

// Borrow the overlay and the workspace together for one immutable query.
// No document, index or project list is copied when taking a snapshot.
pub struct Snapshot<'a> {
    pub open: &'a BTreeMap<String, OpenFile>,
    pub disk: &'a BTreeMap<String, DiskIndex>,
    pub sources: &'a BTreeMap<String, Source>,
    pub spellings: &'a Spellings,
    pub projects: &'a [Project],
    pub stdlib_root: Option<&'a str>,
}

impl Snapshot<'_> {
    // Generated files and parent templates can sit outside the entrypoint
    // import graph. Use the latest index for each workspace source.
    pub fn template_files(&self) -> impl Iterator<Item = (&str, &Index)> {
        self.disk
            .iter()
            .filter(|(key, _)| !self.open.contains_key(*key))
            .map(|(key, entry)| (key, &**entry))
            .chain(self.open.iter().map(|(key, f)| (key, &f.index)))
            .filter(|(uri, index)| {
                !index.template_origins.is_empty()
                    || ((!index.templates.is_empty() || index.guarded_templates)
                        && self.is_template(uri))
            })
            .map(|(key, index)| (key.as_str(), index))
    }

    pub fn is_template(&self, uri: &str) -> bool {
        match self.open.get(uri) {
            Some(f) => f.doc.template.is_some(),
            None => self
                .sources
                .get(uri)
                .is_some_and(|s| s.format.is_template()),
        }
    }

    // Never retain a second tree for a closed caller. The cached selection
    // is valid only for the target that was active when it was indexed.
    pub fn with_caller(&self, uri: &str, target: &Target, visit: impl FnOnce(&Document)) {
        if let Some(open) = self.open.get(uri) {
            visit(open.view(target).map_or(&open.doc, |view| &view.doc));
        } else if let Some(source) = self.sources.get(uri) {
            let mut parser = crate::parser();
            if source.needs_view(target, false) {
                let raw =
                    Document::project_guards(&mut parser, &source.text, 0, source.format, &[]);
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

pub type Scope<'a> = Vec<(&'a str, &'a Index)>;

// A reference search visits many callers of the same program. Borrow the
// current overlays and resolved import edges for just this immutable request.
#[derive(Default)]
pub struct SearchGraphs<'a> {
    pub roots: HashMap<(&'a str, String), Scope<'a>>,
    pub edges: HashMap<(&'a str, &'a str), (Scope<'a>, bool)>,
    pub incomplete: bool,
}

// The selection for a single query. Nested template and macro bodies
// borrow the same imports and target, with their own evidence and caches.
pub struct Program<'a> {
    pub files: Scope<'a>,
    pub target: &'a Target,
    pub inputs: Option<crate::macros::Inputs<'a>>,
    pub method_evidence: Option<MethodEvidence<'a>>,
}

pub struct MethodEvidence<'a> {
    pub live: &'a crate::macros::Live,
    pub sdk: &'a crate::macros::Live,
    pub possible: Box<crate::macros::Live>,
}

impl MethodEvidence<'_> {
    pub fn complete_for(&self, owner: &str) -> bool {
        self.live.complete_for(owner)
            && self.sdk.complete_for(owner)
            && self.possible.complete_for(owner)
    }
}
