use super::Declaration;
use microlite_syntax::document::Position;
/// Scoped to one program revision. An invocation may yield several names
/// and even overloads of the same name at exactly the same source span.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SymbolId {
    uri: Box<str>,
    start: Position,
    end: Position,
    name: Box<str>,
    signature: Box<str>,
}

impl SymbolId {
    pub fn new(uri: &str, d: &Declaration) -> Self {
        Self {
            uri: uri.into(),
            start: d.selection.start,
            end: d.selection.end,
            name: d.symbol_name().into(),
            signature: d.signature.as_str().into(),
        }
    }

    pub fn heap_bytes(&self) -> usize {
        self.uri.len() + self.name.len() + self.signature.len()
    }

    pub fn uri(&self) -> &str {
        &self.uri
    }
    /// Match across independently expanded views without relying on declaration
    /// order, which can change when a conditional adds an unrelated sibling.
    pub fn matches(&self, uri: &str, d: &Declaration) -> bool {
        self.uri() == uri
            && self.start == d.selection.start
            && self.end == d.selection.end
            && &*self.signature == d.signature.as_str()
            && *self.name == *d.symbol_name()
    }
}
