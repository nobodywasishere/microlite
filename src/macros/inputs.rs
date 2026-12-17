//! A macro definition can live outside the caller's workspace. Changing
//! the source origin keeps the same workspace root and active target.
use crate::{document::Document, macro_values::Value};

#[derive(Clone, Copy)]
pub(crate) struct Inputs<'a> {
    pub(crate) host: &'a dyn MacroHost,
    pub(crate) root: &'a str,
    pub(crate) origin: &'a str,
}

// The host owns overlays, import resolution and the queue of pending requests.
pub(crate) trait MacroHost {
    fn inspect(&self, uri: &str, query: &dyn Fn(&Document) -> Option<Value>) -> Option<Value>;
    fn generator(&self, root: &str, origin: &str, path: &str) -> Option<String>;
    fn ecr(&self, uri: &str) -> bool;
    fn run(&self, root: &str, uri: String, argv: Vec<String>) -> Option<String>;
    fn read(&self, root: &str, caller: &str, name: &str, path: &str) -> Option<Value>;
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
        self.host.generator(self.root, self.origin, path)
    }

    pub(crate) fn ecr(self, uri: &str) -> bool {
        self.host.ecr(uri)
    }

    pub(crate) fn run(self, uri: String, argv: Vec<String>) -> Option<String> {
        self.host.run(self.root, uri, argv)
    }

    pub(crate) fn read(self, caller: &str, name: &str, path: &str) -> Option<Value> {
        self.host.read(self.root, caller, name, path)
    }
}
