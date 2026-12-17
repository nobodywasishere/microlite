//! Microlite's host-independent Crystal analysis.
#[cfg(feature = "trace-types")]
mod type_trace;
#[cfg(feature = "trace-types")]
pub use type_trace::{live_type_counts, take_type_trace};

// Keep each probe at the producer. Normal builds evaluate only the original expression.
macro_rules! traced_type {
    ($name:expr) => {{
        #[cfg(feature = "trace-types")]
        {
            $crate::type_trace::record($name)
        }
        #[cfg(not(feature = "trace-types"))]
        {
            $name
        }
    }};
}

pub mod index;

mod analysis;
mod diagnostics;
mod macro_values;
mod macros;
mod occurrences;
mod parameters;
mod project;
mod requires;
mod server;
mod syntax;
mod target;
mod types;
mod world;
pub use server::{DocumentExt, IndexExt, Server, SpanExt};
pub use syntax::{document, parser};

#[cfg(target_arch = "wasm32")]
mod wasm;
