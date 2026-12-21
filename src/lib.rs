//! Public host API for the native executable, editor probes and tests.
pub use microlite_index as index;
pub use microlite_server::{
    AnalysisError, AnalysisHost, AnalysisView, DocumentChange, DocumentExt, Expansion,
    HostOperation, IndexExt, InputState, MacroAction, MacroRequest, Server, SpanExt,
};
pub use microlite_syntax::{document, parser};
#[cfg(feature = "trace-types")]
pub use microlite_types::type_trace::{live_type_counts, take_type_trace};
