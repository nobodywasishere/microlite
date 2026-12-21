//! Adapt typed workspace operations to LSP and WASM host messages.
use microlite_ide::diagnostics;
use microlite_index as index;
#[cfg(test)]
use microlite_macros as macros;
use microlite_syntax::{self as syntax, document};
use microlite_target as target;
use microlite_world::{self as world, project};
mod server;
pub use microlite_analysis::*;
pub use server::{DocumentExt, HostOperation, IndexExt, Server, SpanExt};
