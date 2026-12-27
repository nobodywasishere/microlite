//! Typed editor operations. Protocol encoding belongs to the server.
use microlite_semantics::analysis;
use microlite_syntax::{self as syntax, document, parser};
use microlite_types as types;
use microlite_world as world;

pub mod diagnostics;
mod hover;
pub use hover::{Hover, hover};
mod parameters;
pub use parameters::{HintLabel, InlayHint, SignatureHelp, inlay_hints, signature_help};
mod navigation;
pub use navigation::{
    Highlight, Location, definition, generated_name, implementation, reference_highlights,
    type_definition,
};
mod completion;
pub use completion::{Completion, CompletionKind, completion};
pub mod calls;
