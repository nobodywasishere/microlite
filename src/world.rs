//! Data shared by a request's import graph, macro expansion and analysis.
use crate::{document::Document, index::Index, macro_values::Value, project::Project};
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
    pub(crate) host: &'a dyn MacroHost,
    pub(crate) project: &'a Project,
    pub(crate) origin: &'a str,
}

// The host owns overlays, import resolution and the queue of pending requests.
pub(crate) trait MacroHost {
    fn inspect(&self, uri: &str, query: &dyn Fn(&Document) -> Option<Value>) -> Option<Value>;
    fn generator(&self, project: &Project, origin: &str, path: &str) -> Option<String>;
    fn ecr(&self, uri: &str) -> bool;
    fn run(&self, project: &Project, uri: String, argv: Vec<String>) -> Option<String>;
    fn read(&self, project: &Project, caller: &str, name: &str, path: &str) -> Option<Value>;
}

impl<'a> Inputs<'a> {
    pub(crate) fn at(self, origin: &'a str) -> Self {
        Self { origin, ..self }
    }

    pub(crate) fn inspect(
        self,
        uri: &str,
        query: impl Fn(&Document) -> Option<Value>,
    ) -> Option<Value> {
        self.host.inspect(uri, &query)
    }

    pub(crate) fn generator(self, path: &str) -> Option<String> {
        self.host.generator(self.project, self.origin, path)
    }

    pub(crate) fn ecr(self, uri: &str) -> bool {
        self.host.ecr(uri)
    }

    pub(crate) fn run(self, uri: String, argv: Vec<String>) -> Option<String> {
        self.host.run(self.project, uri, argv)
    }

    pub(crate) fn read(self, caller: &str, name: &str, path: &str) -> Option<Value> {
        self.host.read(self.project, caller, name, path)
    }
}
