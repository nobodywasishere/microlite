//! Guard work shared by all queries for a document.
use super::Limits;

impl Limits {
    /// Nonconstant solver calls across all overload checks in a request.
    pub const SAT_QUERIES: usize = 8192;
    /// Total decision budget across incremental solves.
    pub const SAT_DECISIONS: u64 = 65_536;
    /// Total conflict budget across incremental solves.
    pub const SAT_CONFLICTS: u64 = 8192;
    /// Runtime alternatives times the square of the overload count.
    pub const DISPATCH_COMPARISONS: usize = 65_536;
    /// Calls checked in a report, with the last edit examined first.
    pub const DIAGNOSTIC_CALLS: usize = 256;
    /// Arguments mapped before diagnostic overload checking.
    pub const DIAGNOSTIC_ARGUMENTS: usize = 64;
    /// Candidate methods considered for a contradiction.
    pub const DIAGNOSTIC_OVERLOADS: usize = 64;
    /// Statements visited when proving a single assignment.
    pub const DIAGNOSTIC_WRITES: usize = 128;
    /// Flow visits when finding the source of a literal.
    pub const DIAGNOSTIC_FLOW: usize = 64;
    /// Flow visits when comparing a body with a declared type.
    pub const DECLARED_FLOW: usize = 256;
}
