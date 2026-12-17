//! Captured bindings cached with an open template. Keep the renderer and
//! source positions, never the caller's syntax tree.
use crate::{document::Span, types::Receiver};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) struct Host {
    pub(crate) yielded: Yield,
    pub(crate) partial: bool,
    pub(crate) owner: Receiver,
    pub(crate) locals: BTreeMap<String, Capture>,
}

#[derive(Clone)]
pub(crate) struct Capture {
    pub(crate) ty: Option<crate::types::TypeRef>,
    pub(crate) uri: String,
    pub(crate) span: Span,
    pub(crate) binding: Span,
}

#[derive(Clone, Default)]
pub(crate) struct Yield {
    pub(crate) ty: Option<Receiver>,
    pub(crate) blocks: Vec<(String, Span)>,
}
