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
}
