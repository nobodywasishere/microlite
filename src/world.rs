//! Data shared by a request's import graph, macro expansion and analysis.
use crate::{index::Index, project::Project, server::Server};
use std::collections::HashMap;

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

#[derive(Clone, Copy)]
pub(crate) struct Inputs<'a> {
    pub(crate) server: &'a Server,
    pub(crate) project: &'a Project,
    pub(crate) origin: &'a str,
}
