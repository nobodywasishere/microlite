//! A macro definition can live outside the caller's workspace. Changing
//! the source origin keeps the same workspace root and active target.
use crate::{document::Document, macro_values::Value};

#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    pub host: &'a dyn MacroHost,
    pub root: &'a str,
    pub origin: &'a str,
}

// The host owns overlays, import resolution and the queue of pending requests.
pub trait MacroHost {
    fn inspect(&self, uri: &str, query: &dyn Fn(&Document) -> Option<Value>) -> Option<Value>;
    fn generator(&self, root: &str, origin: &str, path: &str) -> Option<String>;
    fn ecr(&self, uri: &str) -> bool;
    fn run(&self, root: &str, uri: String, argv: Vec<String>) -> Option<String>;
    fn read(&self, root: &str, caller: &str, name: &str, path: &str) -> Option<Value>;
}

impl<'a> Inputs<'a> {
    pub fn at(self, origin: &'a str) -> Self {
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

    // Jbuilder compiles a template with its own program. Following a render
    // only needs the filename among the arguments, never the output.
    pub(crate) fn jbuilder<'s>(uri: &str, argv: &'s [String]) -> Option<&'s str> {
        match argv {
            [mode, _, filename, ..]
                if mode == "embed" && uri.ends_with("/jbuilder/template_compiler.cr") =>
            {
                Some(filename)
            }
            _ => None,
        }
    }

    pub(crate) fn run(self, uri: String, argv: Vec<String>) -> Option<String> {
        self.host.run(self.root, uri, argv)
    }

    pub(crate) fn read(self, caller: &str, name: &str, path: &str) -> Option<Value> {
        self.host.read(self.root, caller, name, path)
    }
}
