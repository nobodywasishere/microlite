//! The compiler creates numeric types before loading the SDK, whose
//! declarations only reopen them. Only root-level primitives have these edges.
pub(crate) fn parent(name: &str) -> Option<&'static str> {
    match name {
        "Int8" | "Int16" | "Int32" | "Int64" | "Int128" | "UInt8" | "UInt16" | "UInt32"
        | "UInt64" | "UInt128" => Some("Int"),
        "Float32" | "Float64" => Some("Float"),
        "Int" | "Float" => Some("Number"),
        _ => None,
    }
}

// Primitive arithmetic is emitted by macro loops in primitives.cr. Require
// two concrete operands before propagating a result.
pub(super) fn arithmetic<'a>(lhs: &'a str, op: &str, rhs: &'a str) -> Option<&'a str> {
    let (left, right) = (parent(lhs)?, parent(rhs)?);
    if left == "Number" || right == "Number" {
        return None;
    }
    match op {
        "+" | "-" | "*" if left == "Int" && right == "Float" => Some(rhs),
        "+" | "-" | "*" => Some(lhs),
        "/" if lhs == "Float64" || rhs == "Float64" => Some("Float64"),
        "/" if left == "Float" || right == "Float" => Some("Float32"),
        "/" => Some("Float64"),
        "//" | "%" if lhs == rhs => Some(lhs),
        "==" | "!=" | "<" | ">" | ">=" | "<=" => Some("Bool"),
        _ => None,
    }
}

impl super::Receiver {
    pub(crate) fn numeric_name(self) -> Option<String> {
        (!self.class && parent(&self.name).is_some()).then_some(self.name)
    }
}
