//! Own workspace inputs, revisions and typed analysis queries.
use microlite_ide::diagnostics;
use microlite_index::{self as index, requires};
use microlite_macro_values as macro_values;
use microlite_macros as macros;
use microlite_semantics::analysis;
use microlite_syntax::{self as syntax, document, parser};
use microlite_target as target;
use microlite_types as types;
use microlite_world::{self as world, occurrences, project};

mod engine;
pub use engine::{
    AnalysisError, AnalysisHost, AnalysisView, Answer, DocumentChange, Editor, Expansion,
    FileEdits, InputState, MacroAction, MacroRequest, Query, Range, Rename, SelectionError,
    profile,
};

#[cfg(not(target_arch = "wasm32"))]
pub use engine::inspection::{
    FieldRelations, FieldRole, FieldUse, InspectionError, ProgramStatus, SymbolDeclaration,
    SymbolInfo, SymbolKind,
};
pub use microlite_ide::calls;
pub use microlite_semantics::analysis::{Location, TypeSource};
