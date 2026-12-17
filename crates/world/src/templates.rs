//! Captured bindings cached with an open template. Keep the renderer and
//! source positions, never the caller's syntax tree.
use crate::{document::Span, types::Receiver};
use std::collections::BTreeMap;

#[derive(Clone)]
pub struct Host {
    pub yielded: Yield,
    pub partial: bool,
    pub owner: Receiver,
    pub locals: BTreeMap<String, Capture>,
}

#[derive(Clone)]
pub struct Capture {
    pub ty: Option<crate::types::TypeRef>,
    pub uri: String,
    pub span: Span,
    pub binding: Span,
}

#[derive(Clone, Default)]
pub struct Yield {
    pub ty: Option<Receiver>,
    pub blocks: Vec<(String, Span)>,
}
