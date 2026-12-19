//! The compiler creates numeric types before loading the SDK, whose
//! declarations only reopen them. Only root-level primitives have these edges.
use crate::unions;

const INTS: &[&str] = &[
    "Int8", "Int16", "Int32", "Int64", "Int128", "UInt8", "UInt16", "UInt32", "UInt64", "UInt128",
];
const FLOATS: &[&str] = &["Float32", "Float64"];

pub fn parent(name: &str) -> Option<&'static str> {
    match name {
        n if INTS.contains(&n) => Some("Int"),
        n if FLOATS.contains(&n) => Some("Float"),
        "Int" | "Float" => Some("Number"),
        _ => None,
    }
}

// Crystal compares the value of a literal, but the entire range of a
// variable. Integer variables must fit in the destination's significand.
pub fn autocast(actual: &str, expected: &str, literal: Option<&str>) -> bool {
    match (parent(actual), parent(expected)) {
        (Some("Int"), Some("Int")) => {
            if let Some(literal) = literal {
                return !integer_out_of_range(literal, expected);
            }
            let width = |ty: &str| match ty {
                "Int8" | "UInt8" => 8,
                "Int16" | "UInt16" => 16,
                "Int32" | "UInt32" => 32,
                "Int64" | "UInt64" => 64,
                _ => 128,
            };
            match (actual.starts_with('U'), expected.starts_with('U')) {
                (false, true) => false,
                (true, false) => width(actual) < width(expected),
                _ => width(actual) <= width(expected),
            }
        }
        (Some("Int"), Some("Float")) => {
            literal.is_some()
                || matches!(actual, "Int8" | "UInt8" | "Int16" | "UInt16")
                || expected == "Float64" && matches!(actual, "Int32" | "UInt32")
        }
        (Some("Float"), Some("Float")) => literal.is_some() || expected == "Float64",
        _ => false,
    }
}

// An abstract numeric restriction admits the built-in primitive overloads
// and user-defined implementations. Only the former have known promotions.
pub fn abstract_arithmetic(lhs: &str, op: &str, rhs: &str) -> Option<String> {
    fn primitives(name: &str) -> impl Iterator<Item = &str> {
        INTS.iter()
            .chain(FLOATS)
            .copied()
            .filter(move |&ty| name == ty || name == "Number" || parent(ty) == Some(name))
    }
    if ![lhs, rhs]
        .iter()
        .any(|ty| matches!(*ty, "Number" | "Float" | "Int"))
    {
        return None;
    }
    let results = primitives(lhs)
        .flat_map(|a| primitives(rhs).filter_map(move |b| arithmetic(a, op, b)))
        .collect::<std::collections::BTreeSet<_>>();
    // Preserve a whole family as a single bound instead of materializing
    // every integer width and signedness at each subsequent operation.
    if results.len() == INTS.len() + FLOATS.len() {
        return unions::join(["Number", unions::UNKNOWN]);
    }
    if results.len() == INTS.len() && INTS.iter().all(|ty| results.contains(ty)) {
        return unions::join(["Int", unions::UNKNOWN]);
    }
    unions::join(results.into_iter().chain([unions::UNKNOWN]))
}

// Primitive arithmetic is emitted by macro loops in primitives.cr. Require
// two concrete operands before propagating a result.
pub fn arithmetic<'a>(lhs: &'a str, op: &str, rhs: &'a str) -> Option<&'a str> {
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
        "//" | "%" if lhs == rhs || (left == "Int" && right == "Int") => Some(lhs),
        "<<" | ">>" | "&+" | "&-" | "&*" | "&" | "|" | "^" if left == "Int" && right == "Int" => {
            Some(lhs)
        }
        "==" | "!=" | "<" | ">" | ">=" | "<=" => Some("Bool"),
        _ => None,
    }
}

// Inference and diagnostics must agree on signed minima and the unsigned
// fallback for positive literals larger than Int64::MAX.
pub fn integer_type(source: &str) -> Result<&'static str, &'static str> {
    let (literal, suffix) = source.split_at(source.find(['i', 'u']).unwrap_or(source.len()));
    let result = checked_integer(literal, suffix);
    #[cfg(feature = "trace-types")]
    let result = result.map(crate::type_trace::record);
    result
}

// Calls can narrow a literal to a smaller integer, but only if it fits.
// Use the parser's radix and signed-minimum rules for the destination.
pub fn integer_out_of_range(source: &str, expected: &str) -> bool {
    let suffix = if let Some(bits) = expected.strip_prefix("UInt") {
        format!("u{bits}")
    } else if let Some(bits) = expected.strip_prefix("Int") {
        format!("i{bits}")
    } else {
        return false;
    };
    let literal = source.split(['i', 'u']).next().unwrap();
    checked_integer(literal, &suffix).is_err()
}

fn checked_integer(literal: &str, suffix: &str) -> Result<&'static str, &'static str> {
    let negative = literal.starts_with('-');
    let digits = literal.trim_start_matches(['+', '-']);
    let (digits, radix) = match digits.get(..2) {
        Some("0x") => (&digits[2..], 16),
        Some("0o") => (&digits[2..], 8),
        Some("0b") => (&digits[2..], 2),
        _ => (digits, 10),
    };
    let cleaned;
    let digits = if digits.contains('_') {
        cleaned = digits.replace('_', "");
        &cleaned
    } else {
        digits
    };
    let n = u128::from_str_radix(digits, radix).map_err(|e| match e.kind() {
        std::num::IntErrorKind::PosOverflow => "Integer literal exceeds UInt128",
        _ => "Expected digits in the integer literal",
    })?;
    let sign = u128::from(negative);
    let (ty, max) = match suffix {
        "" if n <= i32::MAX as u128 + sign => return Ok("Int32"),
        "" if n <= i64::MAX as u128 + sign => return Ok("Int64"),
        "" if negative => return Err("Integer literal is below Int64::MIN. Use the i128 suffix"),
        "" if n > u64::MAX as u128 => {
            return Err("Integer literal exceeds UInt64. Use the u128 suffix");
        }
        "" => return Ok("UInt64"),
        "i8" => ("Int8", i8::MAX as u128 + sign),
        "i16" => ("Int16", i16::MAX as u128 + sign),
        "i32" => ("Int32", i32::MAX as u128 + sign),
        "i64" => ("Int64", i64::MAX as u128 + sign),
        "i128" => ("Int128", i128::MAX as u128 + sign),
        _ if negative => return Err("An unsigned integer literal cannot be negative"),
        "u8" => ("UInt8", u8::MAX as u128),
        "u16" => ("UInt16", u16::MAX as u128),
        "u32" => ("UInt32", u32::MAX as u128),
        "u64" => ("UInt64", u64::MAX as u128),
        "u128" => ("UInt128", u128::MAX),
        _ => return Err("Invalid integer suffix"),
    };
    if n > max {
        return Err("Integer literal is out of range for its suffix");
    }
    Ok(ty)
}
