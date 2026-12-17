//! Preserve suffixes when a macro inspects or operates on a typed literal.
//! Keep the checked Int64 fast path for ordinary integer loops.
use super::{Value, Value::*, integer, number};

fn parts(raw: &str) -> Option<(&str, &str)> {
    let digits = raw.trim_start_matches(['-', '+']);
    if !["0x", "0b", "0o"]
        .iter()
        .any(|prefix| digits.starts_with(prefix))
    {
        for suffix in ["f32", "f64"] {
            if let Some(n) = raw.strip_suffix(suffix) {
                return Some((n.trim_end_matches('_'), suffix));
            }
        }
        if raw.contains(['.', 'e', 'E']) {
            return Some((raw, "f64"));
        }
    }
    let ty = crate::types::numbers::integer_type(raw).ok()?;
    let kind = match ty {
        "Int32" => "i32",
        "Int64" => "i64",
        "UInt64" => "u64",
        _ => &raw[raw.find(['u', 'i'])?..],
    };
    Some((
        raw.strip_suffix(kind).unwrap_or(raw).trim_end_matches('_'),
        kind,
    ))
}

pub(super) fn literal(text: &str) -> Option<Value> {
    let (digits, kind) = parts(text)?;
    if kind.starts_with('f') {
        return float(digits.replace('_', "").parse().ok()?, kind);
    }
    let n = integer(digits)?;
    if kind == "i32" || kind == "i64" && i32::try_from(n).is_err() {
        return Some(Int(n));
    }
    Some(Ast("NumberLiteral".into(), format!("{n}_{kind}")))
}

fn float(x: f64, kind: &str) -> Option<Value> {
    let raw = if kind == "f32" {
        let x = x as f32;
        if !x.is_finite() {
            return None;
        }
        format!("{x:?}_f32")
    } else {
        if !x.is_finite() {
            return None;
        }
        format!("{x:?}")
    };
    Some(Ast("NumberLiteral".into(), raw))
}

pub(super) fn as_float(v: &Value) -> Option<f64> {
    match v {
        Int(n) => Some(*n as f64),
        Ast(class, raw) if class == "NumberLiteral" => {
            let (digits, _) = parts(raw)?;
            let n = digits.replace('_', "").parse::<f64>().ok()?;
            n.is_finite().then_some(n)
        }
        _ => None,
    }
}

pub(super) fn apply(v: &Value, name: &str, args: &[Value]) -> Option<Value> {
    let (raw, kind) = match v {
        Int(n) if matches!(args, [Ast(c, _)] if c == "NumberLiteral") => (
            "",
            if i32::try_from(*n).is_ok() {
                "i32"
            } else {
                "i64"
            },
        ),
        Int(n) => return number(*n, name, args),
        Ast(_, raw) => parts(raw)?,
        _ => return None,
    };
    let arg = match args {
        [] => None,
        [x] => Some(x),
        _ => return None,
    };
    if arg.is_none() {
        match name {
            "kind" => return Some(Symbol(kind.into())),
            "to_number" => return Some(Id(raw.replace('_', ""))),
            "zero?" => return Some(Bool(as_float(v)? == 0.0)),
            _ => {}
        }
    }
    let other = match arg {
        Some(Ast(c, text)) if c == "NumberLiteral" => Some(parts(text)?),
        Some(Int(_)) | None => None,
        _ => return None,
    };
    if !kind.starts_with('f') && !other.is_some_and(|(_, k)| k.starts_with('f')) {
        let n = if let Int(n) = v { *n } else { integer(raw)? };
        let rhs = other.map(|(s, _)| integer(s).map(Int));
        let result = if let Some(rhs) = rhs {
            number(n, name, &[rhs?])?
        } else {
            number(n, name, args)?
        };
        if let Int(n) = result
            && name != "<=>"
        {
            return literal(&format!("{n}_{kind}"));
        }
        return Some(result);
    }
    let kind = if kind.starts_with('f') {
        kind
    } else {
        other?.1
    };
    let a = as_float(v)?;
    let Some(arg) = arg else {
        return match name {
            "+" => Some(v.clone()),
            "-" => float(-a, kind),
            _ => None,
        };
    };
    let b = as_float(arg)?;
    let x = match name {
        "+" => a + b,
        "-" => a - b,
        "*" => a * b,
        "/" => a / b,
        "//" => (a / b).floor(),
        "**" => a.powf(b),
        "<" => return Some(Bool(a < b)),
        ">" => return Some(Bool(a > b)),
        "<=" => return Some(Bool(a <= b)),
        ">=" => return Some(Bool(a >= b)),
        "<=>" => return Some(Int(a.partial_cmp(&b)? as i64)),
        _ => return None,
    };
    float(x, kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_numbers_retain_kind_and_use_checked_arithmetic() {
        let n = |s| literal(s).unwrap();
        assert_eq!(n("3_i32"), n("3"));
        assert_ne!(n("3_i64"), n("3"));
        assert_eq!(
            n("0xff_u8").intrinsic("to_number", &[]),
            Some(Id("255".into()))
        );
        assert_eq!(n("2u8").intrinsic("*", &[n("3_u16")]), Some(n("6u8")));
        assert_eq!(n("255u8").intrinsic("+", &[Int(1)]), None);
        assert_eq!(n("1.5_f32").intrinsic("*", &[Int(2)]), Some(n("3_f32")));
        assert_eq!(n("1e-3").intrinsic("<", &[Int(1)]), Some(Bool(true)));
        assert_eq!(n("3.2").intrinsic("//", &[n("1.3")]), Some(n("2.0")));
        assert_eq!(
            n("2_f32").intrinsic("kind", &[]),
            Some(Symbol("f32".into()))
        );
        assert_eq!(n("2_f32").intrinsic("chr", &[]), None);
        assert_eq!(n("1.5").intrinsic("/", &[Int(0)]), None);
    }
}
