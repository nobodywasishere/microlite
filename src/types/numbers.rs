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
pub(crate) fn arithmetic<'a>(lhs: &'a str, op: &str, rhs: &'a str) -> Option<&'a str> {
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

// Inference and diagnostics must agree on signed minima and the unsigned
// fallback for positive literals larger than Int64::MAX.
pub(crate) fn integer_type(source: &str) -> Result<&'static str, &'static str> {
    let (literal, suffix) = source.split_at(source.find(['i', 'u']).unwrap_or(source.len()));
    let result = checked_integer(literal, suffix);
    #[cfg(feature = "trace-types")]
    let result = result.map(crate::type_trace::record);
    result
}

// Calls can narrow a literal to a smaller integer, but only if it fits.
// Use the parser's radix and signed-minimum rules for the destination.
pub(crate) fn integer_out_of_range(source: &str, expected: &str) -> bool {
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
