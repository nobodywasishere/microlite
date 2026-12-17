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
    /// Nested receiver, block and method queries along a single expression.
    pub const EXPRESSION_DEPTH: u8 = 24;
    /// Nested substitutions or comparisons of generic syntax.
    pub const GENERIC_DEPTH: u8 = 8;
    /// Distinct instantiated parents considered while specializing a receiver.
    pub const ANCESTORS: usize = 24;
    /// Static factory result shapes followed to an instance.
    pub const CONSTRUCTORS: usize = 8;
    /// Width after destructuring a yielded tuple.
    pub const BLOCK_FIELDS: usize = 32;
    /// Arguments inspected to specialize a block.
    pub const BLOCK_ARGUMENTS: usize = 32;

    /// Record the bound only on the path that actually stops the query.
    pub fn reached(name: &'static str, reached: bool) -> bool {
        if reached {
            Self::hit(name);
        }
        reached
    }

    pub fn expression(depth: u8) -> bool {
        Self::reached("EXPRESSION_DEPTH", depth >= Self::EXPRESSION_DEPTH)
    }

    pub fn generic(depth: u8) -> bool {
        Self::reached("GENERIC_DEPTH", depth >= Self::GENERIC_DEPTH)
    }

    pub fn summary_budget(depth: u8) -> Option<u8> {
        Self::EXPRESSION_DEPTH.checked_sub(depth).or_else(|| {
            Self::hit("EXPRESSION_DEPTH");
            None
        })
    }

    /// A detached structural search may have more work left than a single
    /// expression permits. It starts a fresh expression at depth zero.
    pub fn depth_from_budget(remaining: u8) -> u8 {
        Self::EXPRESSION_DEPTH.saturating_sub(remaining)
    }
}
