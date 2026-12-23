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
    /// A summary reached from an expression shares its remaining depth.
    pub const SUMMARY_BUDGET: u8 = Self::EXPRESSION_DEPTH;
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

    /// Distinct implicit receiver scopes visited in method lookup.
    pub const OWNER_SCOPES: usize = 64;
    /// Namespace aliases followed when resolving a constant.
    pub const ALIASES: usize = 16;
    /// Source bytes inspected when collecting local parameter reads.
    pub const HINT_BODY_BYTES: usize = 65_536;
    /// Flow visits per read when tracing an untyped parameter.
    pub const HINT_FLOW: usize = 512;
    /// Reads of a single parameter used to derive its bounds.
    pub const HINT_READS: usize = 128;
    /// Places in a file where a method's name can be a call to it.
    pub const HINT_CALLS: usize = 64;
    /// Statements in a body used to infer input requirements.
    pub const HINT_STATEMENTS: usize = 128;
    /// Overloads considered when deriving an input restriction.
    pub const HINT_CANDIDATES: usize = 128;
    /// Union arms considered for an input requirement.
    pub const HINT_ARMS: usize = 64;
    /// Local copies followed to identify a structural receiver.
    pub const STRUCTURAL_COPIES: usize = 16;
    /// Statements and mixin paths traversed per structural walk.
    pub const STRUCTURAL_VISITS: usize = 1024;
    /// Operations used to constrain a receiver by its uses.
    pub const STRUCTURAL_REQUIREMENTS: usize = 32;
    /// Structural witnesses compared when refining a chain.
    pub const STRUCTURAL_MATCHES: usize = 64;
    /// Summary steps shared by all structural candidates.
    pub const STRUCTURAL_FUEL: u8 = 128;
    /// Successive operations examined on a structural result.
    pub const STRUCTURAL_CHAIN: u8 = 4;
    /// Steps tracing block arguments from a structural send.
    pub const STRUCTURAL_BLOCK_VISITS: usize = 128;
    /// Block parameters considered when matching a structural send.
    pub const STRUCTURAL_BLOCK_PARAMS: usize = 16;

    /// Nested templates or generated fragments traced from one renderer.
    pub const TEMPLATE_DEPTH: usize = 8;
    /// Parent template visits per host search.
    pub const TEMPLATE_PARENTS: usize = 32;
    /// Distinct insertion sites traced per renderer.
    pub const TEMPLATE_SITES: usize = 64;
    /// Host captures kept before a search is treated as ambiguous.
    pub const TEMPLATE_HOSTS: usize = 64;
    /// Candidates inspected to resolve a layout yield.
    pub const TEMPLATE_YIELDS: usize = 64;
    /// Steps for a single layout flow walk.
    pub const TEMPLATE_FLOW: usize = 64;
    /// Macro definitions followed through forwarding calls.
    pub const MACRO_CHAIN: usize = 8;
    /// Generated expressions analyzed across nested macro invocations.
    pub const MACRO_FRAGMENTS: u8 = 8;
    /// Nested receivers and variables in macro editor queries.
    pub const MACRO_EDITOR_DEPTH: u8 = 16;
    /// Source bytes copied when instantiating shared macro methods.
    pub const MACRO_API_BYTES: usize = 256 * 1024;
    /// Nesting inspected when comparing constant branch patterns.
    pub const CONSTANT_PATTERN_DEPTH: u8 = 8;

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
        Self::SUMMARY_BUDGET.checked_sub(depth).or_else(|| {
            Self::hit("EXPRESSION_DEPTH");
            None
        })
    }

    /// A detached structural search may have more work left than a single
    /// expression permits. It starts a fresh expression at depth zero.
    pub fn depth_from_budget(remaining: u8) -> u8 {
        Self::SUMMARY_BUDGET.saturating_sub(remaining)
    }

    pub fn refine_structural(count: usize) -> bool {
        count >= 2 && !Self::reached("STRUCTURAL_MATCHES", count > Self::STRUCTURAL_MATCHES)
    }

    pub fn consume_summary(remaining: u8) -> Option<u8> {
        remaining.checked_sub(1).or_else(|| {
            Self::hit("SUMMARY_BUDGET");
            None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Limits;

    #[test]
    fn detached_search_fuel_can_exceed_the_expression_depth() {
        assert_eq!(Limits::depth_from_budget(Limits::STRUCTURAL_FUEL), 0);
        for depth in 0..=Limits::EXPRESSION_DEPTH {
            let available = Limits::summary_budget(depth).unwrap();
            assert_eq!(Limits::depth_from_budget(available), depth);
        }
        assert_eq!(
            Limits::capture(|| Limits::consume_summary(0)),
            (None, Some("SUMMARY_BUDGET"))
        );
        assert_eq!(
            Limits::capture(|| Limits::consume_summary(1)),
            (Some(0), None)
        );
    }
}
