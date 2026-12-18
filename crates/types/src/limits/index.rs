//! Limits on the evidence retained after a document's syntax tree is dropped.
use super::Limits;

impl Limits {
    /// Bytes of unannotated method body considered for a return summary.
    pub const INDEX_BODY_BYTES: usize = 8192;
    /// Maximum retained source for one deferred method, including its signature.
    pub const RETRY_BODY_BYTES: usize =
        Self::INDEX_BODY_BYTES * Self::DECLARED_FLOW / Self::INDEX_FLOW_STEPS;
    /// Visits for a method's return paths or a guard's exit test.
    pub const INDEX_FLOW_STEPS: usize = 64;
    /// Visits for an assignment's values or a projected call's block exits.
    pub const INDEX_EXPRESSION_STEPS: usize = 32;
    /// Visits to find the writes reaching a single read.
    pub const INDEX_WRITE_STEPS: usize = 64;
    /// Visits to find all writes leaving a branch.
    pub const INDEX_REACHING_STEPS: usize = 128;
    /// Control-flow alternatives retained before joining a result.
    pub const INDEX_ALTERNATIVES: usize = 8;
    /// Nested projections and value expressions in a return summary.
    pub const INDEX_VALUE_DEPTH: u8 = 4;
    /// Arguments retained for a call on the implicit receiver.
    pub const INDEX_SEND_ARGS: usize = 16;
    /// Tuple components retained individually, including multiple return values.
    pub const INDEX_TUPLE_WIDTH: usize = 32;
    /// Levels of nested collection literals used to infer an initializer.
    pub const INDEX_LITERAL_DEPTH: u8 = 8;
    /// Separate yield sites retained per method.
    pub const INDEX_YIELD_SITES: usize = 8;
    /// Positional inputs per yield or block parameter list.
    pub const INDEX_YIELD_ARGS: usize = 8;
    /// Visits shared by branches and aliases for one yielded value.
    pub const INDEX_INPUT_STEPS: usize = 128;
    /// Visits for one operand of a logical assignment.
    pub const INDEX_OPERAND_STEPS: usize = 64;
    /// Nested aliases and projections in one block input.
    pub const INDEX_INPUT_DEPTH: u8 = 8;
    /// Conditions per case arm and alternatives at a branch join.
    pub const INDEX_GUARD_ARMS: usize = 32;
    /// Previous statements inspected for dominating guards.
    pub const INDEX_GUARD_LOOKBACK: usize = 32;
    /// Levels of nested boolean tests retained for narrowing.
    pub const INDEX_GUARD_DEPTH: u8 = 16;
    /// Source bytes reparsed for a conditional constructor branch.
    pub const INDEX_CONSTRUCTOR_BYTES: usize = 2048;
    /// Positional parameters in a directly forwarding method.
    pub const INDEX_FORWARD_ARGS: usize = 3;
    /// Levels in a chain of fallback expressions.
    pub const INDEX_FALLBACK_DEPTH: u8 = 8;
    /// Positional arguments on the call supplying a projected receiver.
    pub const INDEX_RECEIVER_ARGS: usize = 8;
    /// Factory projections followed from a constant initializer.
    pub const INDEX_CONSTANT_DEPTH: u8 = 4;
    /// Levels of static macro expressions retained in a summary.
    pub const INDEX_MACRO_DEPTH: u8 = 8;
    /// Nested literal loops scanned for primitive signatures.
    pub const INDEX_PRIMITIVE_LOOPS: usize = 3;
}
