//! Microlite's host-independent Crystal analysis.
pub use microlite_index as index;
use microlite_index::requires;
use microlite_macro_values as macro_values;
use microlite_macros as macros;
use microlite_syntax as syntax;
pub use microlite_syntax::{document, parser};
use microlite_target as target;
use microlite_types as types;
#[cfg(feature = "trace-types")]
use microlite_types::type_trace;
use microlite_world::{self as world, occurrences, project};
#[cfg(feature = "trace-types")]
pub use type_trace::{live_type_counts, take_type_trace};

mod analysis;
mod diagnostics;
mod parameters;
mod server;
pub use server::{DocumentExt, IndexExt, Server, SpanExt};

#[cfg(target_arch = "wasm32")]
mod wasm;
