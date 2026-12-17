//! Values in Crystal macros are syntax nodes. A StringLiteral, a SymbolLiteral
//! and a MacroId can have identical text and still interpolate differently.
use crate::document::Document;
use Value::*;
use regex::{Captures, Regex, RegexBuilder};
use tree_sitter::Node;

use super::{DEPTH as MAX_DEPTH, WORK_BYTES as MAX_BYTES};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    Nil,
    Nop,
    Bool(bool),
    Int(i64),
    Str(String),
    Id(String),
    Symbol(String),
    Ast(String, String),
    // The compiler constructs this Call from a signature. Its positional
    // and named argument values are MacroIds, even when they look like calls.
    GeneratedCall(String, usize, usize),
    GeneratedNamed(String),
    Array(Vec<Value>),
    // An integer range viewed as an ArrayLiteral. No elements are allocated
    // until an operation needs to materialize them.
    Interval(i64, i64),
    Tuple(Vec<Value>),
    Pairs(Vec<(Value, Value)>, bool),
    // A literal's "of" clause belongs to the container, not its elements.
    Typed(Box<Value>, Vec<Value>),
    // Keep a comment with its captured syntax, even when identical arguments
    // are passed through a splat, a loop or an intermediate binding.
    Documented(Box<Value>, String),
    Type(String),
    Method(usize, usize),
    Arg(usize, usize, usize),
    Field(usize, usize),
}

impl Value {
    pub(crate) fn syntax(doc: &Document, node: Node) -> Option<Self> {
        Self::read(doc, node, MAX_DEPTH)
    }

    fn read(doc: &Document, node: Node, depth: usize) -> Option<Self> {
        if depth == 0 || node.is_missing() || node.has_error() {
            return None;
        }
        let text = doc.source(node);
        let read = |n| Self::read(doc, n, depth - 1);
        let ast = |class: &str| Ast(class.into(), text.into());
        let mut cursor = node.walk();
        let children = node.named_children(&mut cursor).filter(|n| !n.is_extra());
        Some(match node.kind() {
            "nil" => Nil,
            "true" | "false" => Bool(text == "true"),
            "integer" => integer(text)
                .map(Int)
                .unwrap_or_else(|| ast("NumberLiteral")),
            "float" => ast("NumberLiteral"),
            "char" => ast("CharLiteral"),
            "regex" => ast("RegexLiteral"),
            "string" | "symbol" => {
                let mut s = String::new();
                for n in children {
                    match n.kind() {
                        "interpolation" => return Some(ast("StringInterpolation")),
                        "literal_content" => s.push_str(doc.source(n)),
                        "escape_sequence" => s.push(escape(doc.source(n))?),
                        _ => return None,
                    }
                }
                if node.kind() == "symbol" {
                    Symbol(s)
                } else {
                    Str(s)
                }
            }
            "chained_string" | "array" | "tuple" | "named_tuple" | "hash" => {
                Self::literal(doc, node, read)?
            }
            "expressions" if node.named_child_count() == 1 => read(node.named_child(0)?)?,
            "parenthesized_statements" if node.named_child_count() == 1 => {
                read(node.named_child(0)?)?
            }
            kind => ast(match kind {
                "identifier" if is_local(doc, node) => "Var",
                "identifier" | "call" | "index_call" => "Call",
                "self" => "Var",
                "instance_var" => "InstanceVar",
                "class_var" => "ClassVar",
                "constant" => "Path",
                "type_declaration" => "TypeDeclaration",
                "assign" => "Assign",
                "generic_instance_type"
                | "tuple_type"
                | "named_tuple_type"
                | "pointer_type"
                | "static_array_type" => "Generic",
                "class_type" => "Metaclass",
                "proc_type" => "ProcNotation",
                "typeof" => "TypeOf",
                "underscore" => "Underscore",
                "union_type" | "nilable_type" | "nilable_constant" => "Union",
                "range" => "RangeLiteral",
                "named_expr" => "NamedArgument",
                "splat" | "splat_type" => "Splat",
                "double_splat" | "double_splat_type" => "DoubleSplat",
                "macro_expression" => "MacroExpression",
                "method_def" => "Def",
                "macro_def" => "Macro",
                "param" | "block_param" | "splat_param" | "double_splat_param" => "Arg",
                "class_def" | "struct_def" => "ClassDef",
                "module_def" => "ModuleDef",
                "enum_def" => "EnumDef",
                "block" => "Block",
                "expressions" => "Expressions",
                "if" | "conditional" => "If",
                "unless" => "Unless",
                "case" => "Case",
                "while" => "While",
                "until" => "Until",
                "and" => "And",
                "or" => "Or",
                "not" => "Not",
                "pointerof" => "PointerOf",
                "sizeof" => "SizeOf",
                "instance_sizeof" => "InstanceSizeOf",
                "alignof" => "AlignOf",
                "instance_alignof" => "InstanceAlignOf",
                "offsetof" => "OffsetOf",
                "out" => "Out",
                "macro_verbatim" => "MacroVerbatim",
                "return" => "Return",
                "break" => "Break",
                "next" => "Next",
                "yield" => "Yield",
                _ => return None,
            }),
        })
    }

    // Both quoted arguments and evaluated macro literals share the same
    // container syntax. Only their elements are evaluated differently.
    pub(super) fn literal<'a>(
        doc: &Document,
        node: Node<'a>,
        mut read: impl FnMut(Node<'a>) -> Option<Self>,
    ) -> Option<Self> {
        let mut cursor = node.walk();
        let children = node.named_children(&mut cursor).filter(|n| !n.is_extra());
        // The "of" field also contains the anonymous keyword itself.
        let field = |name: &str| {
            node.children_by_field_name(name, &mut node.walk())
                .find(|n| n.is_named())
        };
        let text = doc.source(node);
        match node.kind() {
            "chained_string" => {
                let mut joined = String::new();
                for part in children {
                    match read(part)? {
                        Str(piece) => joined.push_str(&piece),
                        Ast(class, _) if class == "StringInterpolation" => {
                            return Some(Ast(class, text.into()));
                        }
                        _ => return None,
                    }
                    if joined.len() > MAX_BYTES {
                        return None;
                    }
                }
                Some(Str(joined))
            }
            "array" | "tuple" => {
                let of = field("of");
                let items = children
                    .filter(|n| Some(*n) != of)
                    .map(read)
                    .collect::<Option<_>>()?;
                if node.kind() == "tuple" {
                    return Some(Tuple(items));
                }
                let element = if let Some(ty) = of {
                    Self::syntax(doc, ty)?
                } else if text.starts_with("%w") {
                    Ast("Path".into(), "::String".into())
                } else if text.starts_with("%i") {
                    Ast("Path".into(), "::Symbol".into())
                } else {
                    return Some(Array(items));
                };
                Some(Typed(Box::new(Array(items)), vec![element]))
            }
            "named_tuple" | "hash" => {
                let named = node.kind() == "named_tuple";
                let mut entries = Vec::new();
                for n in children.filter(|n| matches!(n.kind(), "named_expr" | "hash_entry")) {
                    let key = n.named_child(0)?;
                    let key = if named {
                        Id(key_name(doc, key)?)
                    } else {
                        read(key)?
                    };
                    entries.push((key, read(n.named_child(1)?)?));
                }
                let pairs = Pairs(entries, named);
                if let Some(key) = field("of_key") {
                    Some(Typed(
                        Box::new(pairs),
                        vec![
                            Self::syntax(doc, key)?,
                            Self::syntax(doc, field("of_value")?)?,
                        ],
                    ))
                } else {
                    Some(pairs)
                }
            }
            _ => None,
        }
    }

    pub(super) fn argument(doc: &Document, node: Node) -> Option<Self> {
        let value = Self::syntax(doc, node)?;
        let arg = node
            .parent()
            .filter(|n| n.kind() == "named_expr")
            .unwrap_or(node);
        Some(match crate::index::documentation(doc, arg) {
            Some(comment) => Documented(Box::new(value), comment),
            None => value,
        })
    }

    pub(super) fn without_doc(self) -> Self {
        match self {
            Documented(value, _) => *value,
            _ => self,
        }
    }

    pub(crate) fn truthy(&self) -> bool {
        match self {
            Documented(value, _) => value.truthy(),
            _ => !matches!(self, Nil | Nop | Bool(false)),
        }
    }

    pub(crate) fn class_name(&self) -> &str {
        match self {
            Nil => "NilLiteral",
            Nop => "Nop",
            Bool(_) => "BoolLiteral",
            Int(_) => "NumberLiteral",
            Str(_) => "StringLiteral",
            Symbol(_) => "SymbolLiteral",
            Id(_) => "MacroId",
            Ast(class, _) => class,
            GeneratedCall(..) => "Call",
            GeneratedNamed(_) => "NamedArgument",
            Typed(items, _) | Documented(items, _) => items.class_name(),
            Array(_) | Interval(..) => "ArrayLiteral",
            Tuple(_) => "TupleLiteral",
            Pairs(_, true) => "NamedTupleLiteral",
            Pairs(_, false) => "HashLiteral",
            Type(_) => "TypeNode",
            Method(..) => "Def",
            Arg(..) => "Arg",
            Field(..) => "MetaVar",
        }
    }

    // The intermediate parents in compiler/crystal/macros/types.cr.
    // The compiler accepts a leading :: but no nested namespaces.
    pub(super) fn is_a(&self, ty: &str) -> bool {
        let ty = ty.strip_prefix("::").unwrap_or(ty);
        let actual = self.class_name();
        ty == actual
            || ty == "ASTNode"
            || match ty {
                "BinaryOp" => matches!(actual, "And" | "Or"),
                "ControlExpression" => matches!(actual, "Break" | "Return" | "Next"),
                "Def" => actual == "External",
                "UnaryExpression" => matches!(
                    actual,
                    "Not"
                        | "Splat"
                        | "DoubleSplat"
                        | "Out"
                        | "PointerOf"
                        | "SizeOf"
                        | "InstanceSizeOf"
                        | "AlignOf"
                        | "InstanceAlignOf"
                        | "MacroVerbatim"
                ),
                _ => false,
            }
    }

    pub(super) fn id(&self) -> Option<String> {
        match self {
            Str(s) | Id(s) | Symbol(s) => Some(s.clone()),
            Ast(c, s) if c == "CharLiteral" => Some(character(s)?.to_string()),
            Ast(_, s) | GeneratedCall(s, ..)
                if self.class_name() == "Call" && s.ends_with("()") && !s.contains('.') =>
            {
                Some(s.strip_suffix("()")?.trim_start_matches("::").into())
            }
            _ => self.render(),
        }
    }

    pub(crate) fn render(&self) -> Option<String> {
        let mut out = String::new();
        self.write(&mut out, MAX_DEPTH)?;
        Some(out)
    }

    fn write(&self, out: &mut String, depth: usize) -> Option<()> {
        if depth == 0 {
            return None;
        }
        match self {
            Interval(a, b) => return materialize(*a, *b)?.write(out, depth),
            Nop => (),
            Nil => out.push_str("nil"),
            Bool(v) => out.push_str(if *v { "true" } else { "false" }),
            Int(n) => out.push_str(&n.to_string()),
            Id(s) | Ast(_, s) | GeneratedCall(s, ..) | GeneratedNamed(s) | Type(s) => {
                out.push_str(s)
            }
            Str(s) => out.push_str(&quote(s)?),
            Symbol(s) => {
                out.push(':');
                const OPERATORS: &[&str] = &[
                    "+", "-", "*", "&+", "&-", "&*", "/", "//", "==", "<", "<=", ">", ">=", "!",
                    "!=", "=~", "!~", "&", "|", "^", "~", "**", "&**", ">>", "<<", "%", "[]",
                    "<=>", "===", "[]?", "[]=",
                ];
                if identifier(s) || OPERATORS.contains(&s.as_str()) {
                    out.push_str(s);
                } else {
                    out.push_str(&quote(s)?);
                }
            }
            Documented(value, _) => value.write(out, depth - 1)?,
            Typed(items, types) => {
                items.write(out, depth - 1)?;
                for (i, ty) in types.iter().enumerate() {
                    out.push_str(if i == 0 { " of " } else { " => " });
                    ty.write(out, depth - 1)?;
                }
            }
            Array(_) | Tuple(_) | Pairs(..) => {
                let array = matches!(self, Array(_));
                let inner = self.members(depth - 1)?;
                if array {
                    out.push('[');
                    out.push_str(&inner);
                    out.push(']');
                } else if inner.is_empty() && matches!(self, Tuple(_) | Pairs(_, true)) {
                    out.push_str(if matches!(self, Tuple(_)) {
                        "::Tuple.new"
                    } else {
                        "::NamedTuple.new"
                    });
                } else {
                    out.push('{');
                    if inner.starts_with('{') {
                        out.push(' ');
                    }
                    out.push_str(&inner);
                    if inner.starts_with('{') {
                        out.push(' ');
                    }
                    out.push('}');
                }
            }
            Method(..) | Arg(..) | Field(..) => return None,
        }
        (out.len() <= MAX_BYTES).then_some(())
    }

    fn members(&self, depth: usize) -> Option<String> {
        let mut out = String::new();
        match self {
            Array(xs) | Tuple(xs) => {
                for (i, v) in xs.iter().enumerate() {
                    if i != 0 {
                        out.push_str(", ");
                    }
                    v.write(&mut out, depth)?;
                }
            }
            Pairs(xs, named) => {
                for (i, (key, v)) in xs.iter().enumerate() {
                    if i != 0 {
                        out.push_str(", ");
                    }
                    if *named {
                        let key = key.id()?;
                        if identifier(&key) && key != "_" {
                            out.push_str(&key);
                        } else {
                            out.push_str(&quote(&key)?);
                        }
                        out.push_str(": ");
                    } else {
                        key.write(&mut out, depth)?;
                        out.push_str(" => ");
                    }
                    v.write(&mut out, depth)?;
                }
            }
            _ => return None,
        }
        Some(out)
    }

    pub(crate) fn intrinsic(&self, name: &str, args: &[Self]) -> Option<Self> {
        if let Interval(a, b) = self {
            return interval(*a, *b, name, args);
        }
        if let [Interval(a, b)] = args {
            return self.intrinsic(name, &[materialize(*a, *b)?]);
        }
        let result = match (name, args) {
            ("id", []) => Id(self.id()?),
            ("stringify", []) => Str(self.render()?),
            ("symbolize", []) => Symbol(self.render()?),
            ("class_name", []) => Str(self.class_name().into()),
            ("truthy?", []) => Bool(self.truthy()),
            ("!", []) => Bool(!self.truthy()),
            ("nil?", []) => Bool(matches!(self, Nil | Nop)),
            ("==" | "!=", [other]) => {
                let same = match (self, other) {
                    (Id(a), Str(b) | Symbol(b)) | (Str(a) | Symbol(a), Id(b)) => a == b,
                    _ => self == other,
                };
                Bool(same == (name == "=="))
            }
            ("splat", [] | [Str(_)]) if matches!(self, Array(_) | Tuple(_)) => self.splat(args)?,
            ("double_splat", [] | [Str(_)]) if matches!(self, Pairs(..)) => self.splat(args)?,
            _ => match self {
                Int(n) => number(*n, name, args)?,
                Str(s) | Symbol(s) | Id(s) => match string(s, name, args)? {
                    Str(result) if matches!(self, Symbol(_)) => Symbol(result),
                    Str(result) if matches!(self, Id(_)) => Id(result),
                    result => result,
                },
                Typed(items, types) => match (name, args, types.as_slice()) {
                    ("of", [], [element])
                    | ("of_key", [], [element, _])
                    | ("of_value", [], [_, element]) => element.clone(),
                    ("push" | "<<" | "unshift" | "clear", _, _) => {
                        Typed(Box::new(items.intrinsic(name, args)?), types.clone())
                    }
                    _ => items.intrinsic(name, args)?,
                },
                Array(xs) | Tuple(xs) => self.sequence(xs, name, args)?,
                Pairs(xs, named) => pairs(xs, *named, name, args)?,
                GeneratedCall(_, line, _) if name == "line_number" && args.is_empty() => {
                    Int(*line as i64)
                }
                GeneratedCall(_, _, column) if name == "column_number" && args.is_empty() => {
                    Int(*column as i64)
                }
                Ast(_, raw) | GeneratedCall(raw, ..) | GeneratedNamed(raw) if args.is_empty() => {
                    self.property(self.class_name(), raw, name)?
                }
                _ => return None,
            },
        };
        let mut remaining = MAX_BYTES;
        result.charge(&mut remaining, MAX_DEPTH)?;
        Some(result)
    }

    // Count storage as well as emitted bytes. Lists of empty strings, nested
    // collections and opaque reflection handles can grow without emitting text.
    pub(super) fn charge(&self, remaining: &mut usize, depth: usize) -> Option<()> {
        if depth == 0 {
            return None;
        }
        let bytes = match self {
            Id(s)
            | Symbol(s)
            | Str(s)
            | Ast(_, s)
            | GeneratedCall(s, ..)
            | GeneratedNamed(s)
            | Type(s) => s.len(),
            Documented(value, doc) => {
                value.charge(remaining, depth - 1)?;
                doc.len()
            }
            Typed(items, types) => {
                items.charge(remaining, depth - 1)?;
                for ty in types {
                    ty.charge(remaining, depth - 1)?;
                }
                0
            }
            Array(xs) | Tuple(xs) => {
                for x in xs {
                    x.charge(remaining, depth - 1)?;
                }
                0
            }
            Pairs(xs, _) => {
                for (k, v) in xs {
                    k.charge(remaining, depth - 1)?;
                    v.charge(remaining, depth - 1)?;
                }
                0
            }
            _ => 0,
        };
        *remaining = remaining.checked_sub(bytes + size_of::<Value>())?;
        Some(())
    }

    fn splat(&self, args: &[Self]) -> Option<Self> {
        let mut out = self.members(MAX_DEPTH)?;
        if !out.is_empty()
            && let [Str(s)] = args
        {
            out.push_str(s);
        }
        Some(Id(out))
    }
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
        && s.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn quote(s: &str) -> Option<String> {
    Some(serde_json::to_string(s).ok()?.replace("#{", "\\#{"))
}

fn integer(s: &str) -> Option<i64> {
    let s = s.replace('_', "");
    let digits = s.strip_prefix('-').unwrap_or(&s);
    for (prefix, radix) in [("0x", 16), ("0b", 2), ("0o", 8)] {
        if let Some(raw) = digits.strip_prefix(prefix) {
            let n = i64::from_str_radix(raw, radix).ok()?;
            return if s.starts_with('-') {
                n.checked_neg()
            } else {
                Some(n)
            };
        }
    }
    s.parse().ok()
}

pub(super) fn escape(s: &str) -> Option<char> {
    Some(match s.strip_prefix('\\')? {
        "n" => '\n',
        "t" => '\t',
        "r" => '\r',
        "b" => '\x08',
        "f" => '\x0c',
        "v" => '\x0b',
        "a" => '\x07',
        "e" => '\x1b',
        "0" => '\0',
        hex if hex.starts_with(['u', 'x']) => {
            char::from_u32(u32::from_str_radix(hex[1..].trim_matches(['{', '}']), 16).ok()?)?
        }
        c if c.chars().count() == 1 => c.chars().next()?,
        _ => return None,
    })
}

fn character(raw: &str) -> Option<char> {
    let c = raw.strip_prefix('\'')?.strip_suffix('\'')?;
    if c.starts_with('\\') {
        escape(c)
    } else {
        let mut chars = c.chars();
        let first = chars.next()?;
        chars.next().is_none().then_some(first)
    }
}

fn key_name(doc: &Document, node: Node) -> Option<String> {
    if node.kind() == "string" {
        Value::syntax(doc, node)?.id()
    } else {
        Some(doc.source(node).into())
    }
}

fn is_local(doc: &Document, mut node: Node) -> bool {
    let name = doc.source(node);
    for _ in 0..MAX_DEPTH {
        let Some(parent) = node.parent() else {
            break;
        };
        if let Some(params) = parent.child_by_field_name("params")
            && params.named_children(&mut params.walk()).any(|p| {
                p.child_by_field_name("name")
                    .is_some_and(|n| doc.source(n) == name)
            })
        {
            return true;
        }
        if parent.kind() == "expressions"
            && parent
                .named_children(&mut parent.walk())
                .take_while(|s| s.start_byte() < node.start_byte())
                .any(|s| {
                    matches!(s.kind(), "assign" | "type_declaration")
                        && s.named_child(0).is_some_and(|n| doc.source(n) == name)
                })
        {
            return true;
        }
        if matches!(
            parent.kind(),
            "method_def" | "macro_def" | "class_def" | "module_def"
        ) {
            break;
        }
        node = parent;
    }
    false
}

fn number(n: i64, name: &str, args: &[Value]) -> Option<Value> {
    Some(match (name, args) {
        ("+", []) => Int(n),
        ("-", []) => Int(n.checked_neg()?),
        ("~", []) => Int(!n),
        ("zero?", []) => Bool(n == 0),
        ("kind", []) => Symbol(
            if i32::try_from(n).is_ok() {
                "i32"
            } else {
                "i64"
            }
            .into(),
        ),
        ("to_number", []) => Id(n.to_string()),
        ("chr", []) => char_literal(char::from_u32(n.try_into().ok()?)?),
        (_, [Int(b)]) => match name {
            "+" => Int(n.checked_add(*b)?),
            "-" => Int(n.checked_sub(*b)?),
            "*" => Int(n.checked_mul(*b)?),
            "**" => Int(n.checked_pow((*b).try_into().ok()?)?),
            "/" if *b != 0 => Ast(
                "NumberLiteral".into(),
                format!("{:?}", n as f64 / *b as f64),
            ),
            "//" | "%" => {
                let q = n.checked_div(*b)?;
                let r = n.checked_rem(*b)?;
                let floor = r != 0 && (n < 0) != (*b < 0);
                Int(if name == "//" {
                    q - i64::from(floor)
                } else if floor {
                    r + b
                } else {
                    r
                })
            }
            "&" => Int(n & b),
            "|" => Int(n | b),
            "^" => Int(n ^ b),
            "<<" => Int(n.checked_shl((*b).try_into().ok()?)?),
            ">>" => Int(n.checked_shr((*b).try_into().ok()?)?),
            ">" => Bool(n > *b),
            "<" => Bool(n < *b),
            ">=" => Bool(n >= *b),
            "<=" => Bool(n <= *b),
            "<=>" => Int(n.cmp(b) as i64),
            _ => return None,
        },
        _ => return None,
    })
}

fn char_literal(c: char) -> Value {
    Ast("CharLiteral".into(), format!("{c:?}"))
}

fn string(s: &str, name: &str, args: &[Value]) -> Option<Value> {
    // Charge split elements as they are allocated. A long unbroken string
    // costs one element, even if its input is several megabytes.
    fn strings(parts: impl Iterator<Item = Value>) -> Option<Value> {
        let mut remaining = MAX_BYTES;
        let mut result = Vec::new();
        for part in parts {
            part.charge(&mut remaining, MAX_DEPTH)?;
            result.push(part);
        }
        Some(Array(result))
    }
    let piece = |v: &Value| match v {
        Str(_) => v.id(),
        Ast(c, _) if c == "CharLiteral" => v.id(),
        _ => None,
    };
    Some(match (name, args) {
        ("+", [v]) => Str(format!("{s}{}", piece(v)?)),
        ("*", [Int(n)]) => {
            let times = usize::try_from(*n).ok()?;
            if times > MAX_BYTES / s.len().max(1) {
                return None;
            }
            Str(s.repeat(times))
        }
        (">", [Str(t) | Id(t)]) => Bool(s > t.as_str()),
        ("<", [Str(t) | Id(t)]) => Bool(s < t.as_str()),
        ("includes?", [v]) => Bool(s.contains(&piece(v)?)),
        ("starts_with?", [v]) => Bool(s.starts_with(&piece(v)?)),
        ("ends_with?", [v]) => Bool(s.ends_with(&piece(v)?)),
        ("count", [Ast(c, ch)]) if c == "CharLiteral" => {
            Int(s.matches(character(ch)?).count() as i64)
        }
        ("empty?", []) => Bool(s.is_empty()),
        ("size", []) => Int(s.chars().count() as i64),
        ("bytesize", []) => Int(s.len() as i64),
        ("upcase", []) => Str(s.to_uppercase()),
        ("downcase", []) => Str(s.to_lowercase()),
        ("strip", []) => Str(s.trim().into()),
        ("chomp", []) => Str(s
            .strip_suffix("\r\n")
            .or_else(|| s.strip_suffix(['\n', '\r']))
            .unwrap_or(s)
            .into()),
        ("identify", []) => Str(s.replace(':', "_")),
        ("camelcase" | "underscore" | "capitalize" | "titleize", []) => {
            Str(convert_case(s, name, false))
        }
        ("camelcase", [Bool(lower)]) => Str(convert_case(s, name, *lower)),
        ("chars", []) => strings(s.chars().map(char_literal))?,
        ("lines", []) => strings(s.lines().map(|s| Str(s.into())))?,
        ("split", []) => strings(s.split_whitespace().map(|s| Str(s.into())))?,
        ("=~", [Ast(class, raw)]) if class == "RegexLiteral" => {
            Bool(compile_regex(raw)?.is_match(s))
        }
        ("=~", [_]) => Bool(false),
        ("gsub", [Ast(class, raw), Str(replacement)]) if class == "RegexLiteral" => {
            regex_transform(s, name, raw, replacement)?
        }
        ("split" | "match" | "scan", [Ast(class, raw)]) if class == "RegexLiteral" => {
            regex_transform(s, name, raw, "")?
        }
        ("split", [Str(x)]) if x.is_empty() && s.is_empty() => Array(vec![Str(String::new())]),
        ("split", [Str(x)]) if x.is_empty() => strings(s.chars().map(|c| Str(c.into())))?,
        ("split", [v]) => strings(s.split(&piece(v)?).map(|s| Str(s.into())))?,
        ("to_i", []) => Int(s.trim().parse().ok()?),
        ("to_i", [Int(base @ 2..=36)]) => Int(i64::from_str_radix(s.trim(), *base as u32).ok()?),
        ("to_utf16", []) => {
            use std::fmt::Write;
            // Crystal exposes the slice Call, including the hidden terminator.
            let mut src = String::from("(::Slice(::UInt16).literal(");
            let mut len = 0;
            for unit in s.encode_utf16() {
                write!(src, "{unit}_u16, ").ok()?;
                len += 1;
                if src.len() > MAX_BYTES {
                    return None;
                }
            }
            write!(src, "0_u16))[0, {len}]").ok()?;
            Ast("Call".into(), src)
        }
        ("tr", [Str(from), Str(to)]) => {
            let mut map = std::collections::BTreeMap::new();
            let mut replacements = to.chars();
            let last = to.chars().next_back();
            for c in from.chars() {
                map.insert(c, replacements.next().or(last));
            }
            Str(s
                .chars()
                .filter_map(|c| map.get(&c).copied().unwrap_or(Some(c)))
                .collect())
        }
        ("[]", [range]) => {
            let len = s.chars().count();
            let span = slice(range, len)?;
            if span.start > len {
                return None;
            }
            Str(s.chars().skip(span.start).take(span.len()).collect())
        }
        _ => return None,
    })
}

// Crystal accepts slash and %r literals. Keep one compiled pattern for
// repeated checks in loops. Unsupported PCRE features abort the expansion.
fn compile_regex(raw: &str) -> Option<Regex> {
    if raw.contains("#{") {
        return None;
    }
    thread_local! {
        static LAST: std::cell::RefCell<Option<(String, Regex)>> = const { std::cell::RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| {
        if let Some((key, regex)) = last
            && key == raw
        {
            return Some(regex.clone());
        }
        let body = raw.trim_end_matches(['i', 'm', 'x']);
        let flags = &raw[body.len()..];
        let delimited = body.strip_prefix("%r").unwrap_or(body);
        let pattern = delimited.get(1..delimited.len().checked_sub(1)?)?;
        let regex = RegexBuilder::new(pattern)
            .case_insensitive(flags.contains('i'))
            .multi_line(flags.contains('m'))
            .dot_matches_new_line(flags.contains('m'))
            .ignore_whitespace(flags.contains('x'))
            .nest_limit(MAX_DEPTH as u32)
            .size_limit(256 * 1024)
            .dfa_size_limit(128 * 1024)
            .build()
            .ok()?;
        *last = Some((raw.to_owned(), regex.clone()));
        Some(regex)
    })
}

fn regex_transform(s: &str, name: &str, raw: &str, replacement: &str) -> Option<Value> {
    let re = compile_regex(raw)?;
    if name == "split" && re.as_str().is_empty() {
        return string(s, "split", &[Str(String::new())]);
    }
    let mut parts = Vec::new();
    let mut bytes = MAX_BYTES;
    let mut push = |v: Value| {
        v.charge(&mut bytes, MAX_DEPTH)?;
        parts.push(v);
        Some(())
    };
    let mut output = String::new();
    let mut start = 0;
    // Iterating captures can rescan the remaining input at every match.
    let mut work = MAX_BYTES * 8;
    for caps in re.captures_iter(s) {
        work = work.checked_sub(s.len() - start + replacement.len())?;
        let m = caps.get(0)?;
        match name {
            "gsub" => {
                output.push_str(&s[start..m.start()]);
                replace_captures(&mut output, replacement, &caps)?;
            }
            "split" => {
                if m.end() == start {
                    continue;
                }
                push(Str(s[start..m.start()].into()))?;
                for group in caps.iter().skip(1).flatten() {
                    push(Str(group.as_str().into()))?;
                }
            }
            "match" | "scan" => {
                // Nested captures can duplicate the entire input.
                let mut kept = MAX_BYTES;
                let mut entries = Vec::new();
                for (i, (key, group)) in re.capture_names().zip(caps.iter()).enumerate() {
                    kept = kept.checked_sub(group.map_or(0, |m| m.len()))?;
                    let key = key.map_or(Int(i as i64), |k| Str(k.into()));
                    let value = group.map_or(Nil, |m| Str(m.as_str().into()));
                    entries.push((key, value));
                }
                let captures = Pairs(entries, false);
                if name == "match" {
                    return Some(captures);
                }
                push(captures)?;
            }
            _ => return None,
        }
        start = m.end();
    }
    match name {
        "gsub" => {
            output.push_str(&s[start..]);
            Some(Str(output))
        }
        "match" => Some(Nil),
        "split" => {
            push(Str(s[start..].into()))?;
            Some(Array(parts))
        }
        _ => Some(Array(parts)),
    }
}

// Crystal uses \1 and \k<name> for captures. Dollar signs are literal.
// Expand each reference separately to bound even a repeated large capture.
fn replace_captures(out: &mut String, mut rest: &str, caps: &Captures) -> Option<()> {
    while let Some((literal, next)) = rest.split_once('\\') {
        out.push_str(literal);
        rest = next;
        match next.as_bytes().first() {
            Some(b'\\') => {
                out.push('\\');
                rest = &next[1..];
            }
            Some(d @ b'0'..=b'9') => {
                if let Some(m) = caps.get((d - b'0') as usize) {
                    out.push_str(m.as_str());
                }
                rest = &next[1..];
            }
            _ if next.starts_with("k<") => {
                let (key, tail) = next[2..].split_once('>')?;
                out.push_str(caps.name(key)?.as_str());
                rest = tail;
            }
            _ => out.push('\\'),
        }
        if out.len() > MAX_BYTES {
            return None;
        }
    }
    out.push_str(rest);
    (out.len() <= MAX_BYTES).then_some(())
}

fn convert_case(s: &str, name: &str, lower: bool) -> String {
    let mut result = String::new();
    let mut prev: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match name {
            "camelcase" if prev.is_none() && lower => result.extend(c.to_lowercase()),
            "camelcase" if prev.is_some() && c == '_' => (),
            "camelcase" if prev.is_none() || prev == Some('_') => result.extend(c.to_uppercase()),
            "camelcase" => result.push(c),
            "underscore" => {
                if let Some(p) = prev
                    && c.is_uppercase()
                    && (p.is_lowercase()
                        || p.is_numeric()
                        || (p.is_uppercase() && chars.peek().is_some_and(|c| c.is_lowercase())))
                {
                    result.push('_');
                }
                result.extend(c.to_lowercase());
            }
            _ if prev.is_none()
                || (name == "titleize" && prev.is_some_and(char::is_whitespace)) =>
            {
                result.extend(c.to_uppercase())
            }
            _ => result.extend(c.to_lowercase()),
        }
        prev = Some(c);
    }
    result
}

fn offset(index: i64, len: usize) -> Option<usize> {
    usize::try_from(if index < 0 { index + len as i64 } else { index }).ok()
}

fn range_parts(raw: &str) -> Option<(&str, &str, bool)> {
    let (start, end) = raw.split_once("..")?;
    Some((
        start.trim(),
        end.strip_prefix('.').unwrap_or(end).trim(),
        end.starts_with('.'),
    ))
}

fn range_items(raw: &str) -> Option<Value> {
    let (start, end, exclusive) = range_parts(raw)?;
    if let (Some(a), Some(b)) = (integer(start), integer(end)) {
        if a > b || (exclusive && a == b) {
            return Some(Array(vec![]));
        }
        return Some(Interval(a, b - i64::from(exclusive)));
    }
    let (a, b) = (character(start)?, character(end)?);
    let mut remaining = MAX_BYTES;
    let mut items = Vec::new();
    for c in (a..=b).take_while(|c| !exclusive || *c < b) {
        let item = char_literal(c);
        item.charge(&mut remaining, MAX_DEPTH)?;
        items.push(item);
    }
    Some(Array(items))
}

fn materialize(a: i64, b: i64) -> Option<Value> {
    if a.abs_diff(b) >= (MAX_BYTES / size_of::<Value>()) as u64 {
        return None;
    }
    Some(Array((a..=b).map(Int).collect()))
}

fn interval(a: i64, b: i64, name: &str, args: &[Value]) -> Option<Value> {
    let len = || usize::try_from(a.abs_diff(b).checked_add(1)?).ok();
    let portion = |start: usize, end: usize| {
        if start > len()? {
            return Some(Nil);
        }
        if end <= start {
            return Some(Array(vec![]));
        }
        Some(Interval(
            a.checked_add_unsigned(start as u64)?,
            a.checked_add_unsigned((end - 1) as u64)?,
        ))
    };
    Some(match (name, args) {
        ("size", []) => Int(i64::try_from(a.abs_diff(b).checked_add(1)?).ok()?),
        ("first", []) => Int(a),
        ("last", []) => Int(b),
        ("empty?", []) => Bool(false),
        ("includes?", [Int(n)]) => Bool((a..=b).contains(n)),
        ("[]", [Int(i)]) => {
            let n = if *i < 0 {
                b.checked_add(*i + 1)
            } else {
                a.checked_add(*i)
            };
            n.filter(|n| (a..=b).contains(n)).map(Int).unwrap_or(Nil)
        }
        ("[]", [Int(i), Int(count)]) => {
            let len = len()?;
            let Some(start) = offset(*i, len) else {
                return Some(Nil);
            };
            portion(
                start,
                start.saturating_add(usize::try_from(*count).ok()?).min(len),
            )?
        }
        ("[]", [range]) => {
            let span = slice(range, len()?)?;
            portion(span.start, span.end)?
        }
        ("sort" | "uniq", []) => Interval(a, b),
        ("class_name", []) => Str("ArrayLiteral".into()),
        ("of" | "type", []) => Nop,
        ("clear", []) => Array(vec![]),
        ("==" | "!=", [Interval(c, d)]) => Bool((a == *c && b == *d) == (name == "==")),
        _ => materialize(a, b)?.intrinsic(name, args)?,
    })
}

fn slice(range: &Value, len: usize) -> Option<std::ops::Range<usize>> {
    let Ast(class, raw) = range else {
        return None;
    };
    if class != "RangeLiteral" {
        return None;
    }
    let (start, end, exclusive) = range_parts(raw)?;
    let start = if matches!(start, "" | "nil") {
        0
    } else {
        offset(integer(start)?, len)?
    };
    let end = if matches!(end, "" | "nil") {
        len
    } else {
        // An upper bound before the first element produces an empty
        // slice, even for an inclusive range. The start still must fit.
        let bound = integer(end)?;
        if bound < -(len as i64) {
            0
        } else {
            offset(bound.min(len as i64), len)?.saturating_add(usize::from(!exclusive))
        }
    };
    Some(start..start.max(end.min(len)))
}

impl Value {
    fn sequence(&self, xs: &[Self], name: &str, args: &[Self]) -> Option<Self> {
        let list = if matches!(self, Tuple(_)) {
            Tuple
        } else {
            Array
        };
        Some(match (name, args) {
            ("size", []) => Int(xs.len() as i64),
            ("empty?", []) => Bool(xs.is_empty()),
            ("of" | "type", []) if matches!(self, Array(_)) => Nop,
            ("first", []) => xs.first().cloned().unwrap_or(Nil),
            ("last", []) => xs.last().cloned().unwrap_or(Nil),
            ("includes?", [v]) => Bool(xs.contains(v)),
            ("[]", [Int(i)]) => offset(*i, xs.len())
                .and_then(|i| xs.get(i))
                .cloned()
                .unwrap_or(Nil),
            ("[]", [Int(i), Int(count)]) => {
                let count = usize::try_from(*count).ok()?;
                offset(*i, xs.len())
                    .and_then(|i| xs.get(i..))
                    .map(|rest| list(rest[..count.min(rest.len())].to_vec()))
                    .unwrap_or(Nil)
            }
            ("[]", [range]) => xs
                .get(slice(range, xs.len())?)
                .map(|part| list(part.to_vec()))
                .unwrap_or(Nil),
            ("join", [sep]) => {
                let sep = sep.id()?;
                let mut out = String::new();
                for (i, v) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(&sep);
                    }
                    out.push_str(&v.id()?);
                    if out.len() > MAX_BYTES {
                        return None;
                    }
                }
                Str(out)
            }
            ("+" | "-", [Typed(other, _)]) => {
                self.sequence(xs, name, std::slice::from_ref(other.as_ref()))?
            }
            ("+" | "-", [Array(rhs) | Tuple(rhs)]) => {
                if name == "+" {
                    list([xs, rhs].concat())
                } else {
                    list(xs.iter().filter(|x| !rhs.contains(x)).cloned().collect())
                }
            }
            ("*", [Int(n)]) => {
                let times = usize::try_from(*n).ok()?;
                let mut allowance = MAX_BYTES / times.max(1);
                self.charge(&mut allowance, MAX_DEPTH)?;
                list(xs.iter().cycle().take(times * xs.len()).cloned().collect())
            }
            ("uniq", []) => {
                let mut unique = Vec::new();
                for x in xs {
                    if !unique.contains(x) {
                        unique.push(x.clone());
                    }
                }
                list(unique)
            }
            ("sort", []) => {
                let mut keyed: Vec<_> = xs.iter().cloned().map(|v| (v, ())).collect();
                sort_by_key(&mut keyed)?;
                list(keyed.into_iter().map(|(v, _)| v).collect())
            }
            // No ordering evidence unless all permutations are equivalent.
            ("shuffle", []) if xs.windows(2).all(|p| p[0] == p[1]) => self.clone(),
            ("push" | "<<", [_]) => list([xs, args].concat()),
            ("unshift", [_]) => list([args, xs].concat()),
            ("clear", []) if matches!(self, Array(_)) => Array(vec![]),
            _ => return None,
        })
    }
}

pub(super) fn sort_by_key<T>(rows: &mut [(Value, T)]) -> Option<()> {
    if rows.iter().all(|(v, _)| matches!(v, Int(_))) {
        rows.sort_by_key(|(v, _)| if let Int(n) = v { *n } else { 0 });
    } else if rows.iter().all(|(v, _)| matches!(v, Str(_) | Id(_))) {
        rows.sort_by_cached_key(|(v, _)| v.id());
    } else {
        return None;
    }
    Some(())
}

fn pairs(xs: &[(Value, Value)], named: bool, name: &str, args: &[Value]) -> Option<Value> {
    let matches_key = |k: &Value| {
        args.iter().any(|arg| {
            if named {
                matches!((k,arg),(Id(k),Id(a)|Str(a)|Symbol(a)) if k==a)
            } else {
                k == arg
            }
        })
    };
    Some(match (name, args) {
        ("size", []) => Int(xs.len() as i64),
        ("empty?", []) => Bool(xs.is_empty()),
        ("of_key" | "of_value" | "type", []) if !named => Nop,
        ("clear", []) if !named => Pairs(vec![], false),
        ("keys", []) => Array(xs.iter().map(|(k, _)| k.clone()).collect()),
        ("values", []) => Array(xs.iter().map(|(_, v)| v.clone()).collect()),
        ("to_a", []) => Array(
            xs.iter()
                .map(|(k, v)| Tuple(vec![k.clone(), v.clone()]))
                .collect(),
        ),
        ("has_key?", [_]) => Bool(xs.iter().any(|(k, _)| matches_key(k))),
        ("[]", [_]) => xs
            .iter()
            .find(|(k, _)| matches_key(k))
            .map(|(_, v)| v.clone())
            .unwrap_or(Nil),
        ("select" | "reject", [_, ..]) => Pairs(
            xs.iter()
                .filter(|(k, _)| matches_key(k) == (name == "select"))
                .cloned()
                .collect(),
            named,
        ),
        _ => return None,
    })
}

impl Value {
    // Keep syntax arguments as source while binding. Only inspect their
    // children when a macro explicitly reads one of the AST properties.
    fn property(&self, class: &str, raw: &str, name: &str) -> Option<Self> {
        match (class, name) {
            ("InstanceVar" | "ClassVar" | "Global", "name") => return Some(Id(raw.into())),
            ("Path", "names") => {
                return Some(Array(
                    raw.trim_start_matches("::")
                        .split("::")
                        .map(|s| Id(s.into()))
                        .collect(),
                ));
            }
            ("Path" | "Call", "global?") => return Some(Bool(raw.starts_with("::"))),
            ("Path" | "Generic", "types") => return Some(Array(vec![self.clone()])),
            ("CharLiteral", "ord") => return Some(Int(character(raw)? as i64)),
            ("RangeLiteral", "excludes_end?") => return Some(Bool(range_parts(raw)?.2)),
            ("RangeLiteral", "to_a") => return range_items(raw),
            _ => (),
        }

        // Some nodes are valid only inside another construct.
        let text = match class {
            "NamedArgument" | "TypeDeclaration" => format!("f({raw})"),
            "Arg" => format!("def f({raw}); end"),
            "Block" => format!("f {raw}"),
            "Generic" | "Union" => format!("v : {raw}"),
            _ => raw.to_owned(),
        };
        let doc = Document::new(&mut crate::parser(), text, 0);
        let root = doc.tree.root_node();
        if root.has_error() || !doc.recovered_dots.is_empty() {
            return None;
        }
        let first = root.named_child(0)?;
        let node = match class {
            "NamedArgument" | "TypeDeclaration" => {
                first.child_by_field_name("arguments")?.named_child(0)?
            }
            "Arg" => first.child_by_field_name("params")?.named_child(0)?,
            "Block" => first.child_by_field_name("block")?,
            "Generic" | "Union" => first.child_by_field_name("type")?,
            "Expressions" => root,
            _ => first,
        };
        let read = |n: Node| Value::syntax(&doc, n);
        // A field may start with an anonymous separator (e.g. Arg#restriction).
        let field = |key: &str| {
            node.children_by_field_name(key, &mut node.walk())
                .find(|n| n.is_named())
        };
        let optional = |n: Option<Node>| n.map_or(Some(Nop), read);
        let id = |n| Some(Id(key_name(&doc, n)?));
        fn children(n: Node) -> Option<Vec<Node>> {
            let items: Vec<_> = n
                .named_children(&mut n.walk())
                .filter(|c| !c.is_extra())
                .collect();
            Some(items)
        }
        fn list(n: Option<Node>) -> Option<Vec<Node>> {
            n.map_or(Some(Vec::new()), children)
        }
        let values =
            |items: Vec<Node>| Some(Array(items.into_iter().map(read).collect::<Option<_>>()?));

        match (class, name) {
            ("Call", "name") => match node.kind() {
                "index_call" => Some(Id(if raw.ends_with('?') { "[]?" } else { "[]" }.into())),
                "identifier" => id(node),
                _ => id(field("method")?),
            },
            ("Call", "receiver" | "block") => optional(field(name)),
            ("Call", "args" | "named_args" | "block_arg") => {
                let mut args = list(field("arguments"))?;
                if name == "block_arg" {
                    return optional(
                        args.iter()
                            .find(|n| n.kind() == "block_argument")
                            .and_then(|n| n.named_child(0)),
                    );
                }
                args.retain(|n| {
                    n.kind() != "block_argument"
                        && (n.kind() == "named_expr") == (name == "named_args")
                });
                if name == "named_args" && args.is_empty() {
                    Some(Nop)
                } else if matches!(self, GeneratedCall(..)) {
                    Some(Array(
                        args.into_iter()
                            .map(|arg| {
                                let text = doc.source(arg).to_owned();
                                if name == "args" {
                                    Id(text)
                                } else {
                                    GeneratedNamed(text)
                                }
                            })
                            .collect(),
                    ))
                } else {
                    values(args)
                }
            }
            ("NamedArgument", "name") => id(field("name")?),
            ("NamedArgument", "value") if matches!(self, GeneratedNamed(_)) => {
                id(node.named_child(1)?)
            }
            ("NamedArgument", "value") => read(node.named_child(1)?),
            ("TypeDeclaration", "var") => {
                let var = field("var")?;
                if var.kind() == "identifier" {
                    id(var)
                } else {
                    read(var)
                }
            }
            ("TypeDeclaration", "type" | "value")
            | ("RangeLiteral", "begin" | "end")
            | ("Block" | "Def" | "Macro", "body") => optional(field(name)),
            ("Assign", "value") => read(field("rhs")?),
            ("Assign", "target") => {
                let target = field("lhs")?;
                if target.kind() == "identifier" {
                    Some(Ast("Var".into(), doc.source(target).into()))
                } else {
                    read(target)
                }
            }
            ("Block", "args") => Some(Array(
                list(field("params"))?
                    .into_iter()
                    .map(|n| id(n.child_by_field_name("name")?))
                    .collect::<Option<_>>()?,
            )),
            ("Block" | "Def" | "Macro", "splat_index") => Some(
                list(field("params"))?
                    .iter()
                    .position(|n| n.kind() == "splat_param")
                    .map_or(Nil, |i| Int(i as i64)),
            ),
            ("Expressions", "expressions") => values(children(node)?),
            ("Def" | "Macro", "args") => values(
                list(field("params"))?
                    .into_iter()
                    .filter(|n| matches!(n.kind(), "param" | "splat_param"))
                    .collect(),
            ),
            ("Def" | "Macro", "name") | ("Arg", "internal_name") => id(field("name")?),
            ("Arg", "name") => id(field("extern_name").or_else(|| field("name"))?),
            ("Arg", "default_value") => optional(field("default")),
            ("Arg", "restriction") => optional(field("type")),
            ("Generic", "name") => match node.kind() {
                "pointer_type" => Some(Ast("Path".into(), "::Pointer".into())),
                "static_array_type" => Some(Ast("Path".into(), "::StaticArray".into())),
                "tuple_type" => Some(Ast("Path".into(), "::Tuple".into())),
                "named_tuple_type" => Some(Ast("Path".into(), "::NamedTuple".into())),
                _ => read(node.named_child(0)?),
            },
            ("Generic", "type_vars" | "named_args") => {
                let args = children(field("params").unwrap_or(node))?;
                if name == "type_vars" {
                    values(
                        args.into_iter()
                            .filter(|a| a.kind() != "named_type")
                            .collect(),
                    )
                } else {
                    let mut named = Vec::new();
                    for arg in args.iter().filter(|a| a.kind() == "named_type") {
                        named.push((id(arg.named_child(0)?)?, read(arg.named_child(1)?)?));
                    }
                    Some(if named.is_empty() {
                        Nil
                    } else {
                        Pairs(named, true)
                    })
                }
            }
            ("Union", "types") => {
                let mut types = children(node)?
                    .into_iter()
                    .map(read)
                    .collect::<Option<Vec<_>>>()?;
                if node.kind() == "nilable_type" {
                    types.push(Ast("Path".into(), "::Nil".into()));
                }
                Some(Array(types))
            }
            ("And" | "Or", "left") => read(node.named_child(0)?),
            ("And" | "Or", "right") => read(node.named_child(2)?),
            (_, "exp") if self.is_a("UnaryExpression") => read(
                children(node)?
                    .into_iter()
                    .find(|n| n.kind() != "operator")?,
            ),
            ("If" | "Unless", "cond" | "then" | "else") => {
                let Some(branch) = field(name) else {
                    return Some(Nop);
                };
                match branch.kind() {
                    "else" => optional(branch.child_by_field_name("body")),
                    "then" if branch.named_child_count() == 1 => read(branch.named_child(0)?),
                    _ => read(branch),
                }
            }
            ("RegexLiteral", "source") if node.named_child(0)?.kind() == "literal_content" => {
                Some(Str(doc.source(node.named_child(0)?).into()))
            }
            ("RegexLiteral", "options") => {
                let opts = children(node)?
                    .into_iter()
                    .find(|n| n.kind() == "regex_modifier")
                    .map_or("", |n| doc.source(n));
                Some(Array(
                    ['i', 'm', 'x']
                        .into_iter()
                        .filter(|c| opts.contains(*c))
                        .map(|c| Symbol(c.into()))
                        .collect(),
                ))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Value {
        let doc = Document::new(&mut crate::parser(), text.into(), 0);
        let root = doc.tree.root_node();
        assert!(!root.has_error(), "{}: {}", text, root.to_sexp());
        Value::syntax(&doc, root.named_child(0).unwrap()).unwrap()
    }

    fn prop(v: &Value, name: &str) -> Value {
        v.intrinsic(name, &[])
            .unwrap_or_else(|| panic!("{v:?}.{name}"))
    }

    #[test]
    fn macro_ast_subclasses_share_their_intermediate_parent() {
        for (source, parent) in [
            ("return 1", "ControlExpression"),
            ("true || false", "BinaryOp"),
            ("instance_sizeof(Foo)", "UnaryExpression"),
            ("instance_alignof(Foo)", "UnaryExpression"),
            ("pointerof(@x)", "UnaryExpression"),
        ] {
            let value = parse(source);
            assert!(value.is_a(parent), "{value:?}");
            assert!(value.is_a("ASTNode"));
            assert!(!value.is_a("NoReturn"));
        }
        assert!(Ast("External".into(), String::new()).is_a("Def"));
        assert!(!parse("offsetof(Foo, @x)").is_a("UnaryExpression"));
        assert_eq!(prop(&parse("alignof(Foo)"), "exp"), parse("Foo"));
    }

    #[test]
    fn ids_strings_and_symbols_keep_their_interpolation_semantics() {
        let s = parse(r#""a\n\"b""#);
        assert_eq!(s, Str("a\n\"b".into()));
        assert_eq!(s.render().as_deref(), Some(r#""a\n\"b""#));
        assert_eq!(Str("#{x}".into()).render().as_deref(), Some(r#""\#{x}""#));
        let sym = parse(":http_server");
        let id = prop(&sym, "id");
        assert_eq!(id, Id("http_server".into()));
        assert_eq!(prop(&sym, "stringify"), Str(":http_server".into()));
        assert_eq!(prop(&id, "symbolize"), sym);
        assert_eq!(prop(&sym, "camelcase"), Symbol("HttpServer".into()));
        assert_eq!(prop(&id, "camelcase"), Id("HttpServer".into()));
        assert_eq!(prop(&Id("HTTPServer".into()), "underscore"), id);
        assert_eq!(prop(&parse(r#""A::B""#), "identify"), Str("A__B".into()));
        assert_eq!(
            parse(":x").intrinsic("==", &[Str("x".into())]),
            Some(Bool(false))
        );
        assert_eq!(
            parse(":x").intrinsic("==", &[Id("x".into())]),
            Some(Bool(true))
        );
        assert!(parse(":x").is_a("SymbolLiteral"));
        assert!(!parse(":x").is_a("StringLiteral"));
        assert_eq!(prop(&parse("'é'"), "ord"), Int(233));
        assert_eq!(prop(&Int(233), "chr"), parse("'é'"));
        assert_eq!(
            Str("åßç".into()).intrinsic("[]", &[parse("1..-1")]),
            Some(Str("ßç".into()))
        );
    }

    #[test]
    fn macro_ids_match_anchored_patterns_inside_the_interpreter() {
        let ctx = crate::macros::Context {
            inputs: None,
            owners: None,
            files: &[],
            owner: "Example",
            target: &crate::project::DEFAULT_TARGET,
            uri: "main.cr",
            before: 0,
        };
        for (id, expected) in [
            ("rule_4", "true"),
            ("_first", "true"),
            ("2bad", "false"),
            ("name?", "false"),
            ("Rule", "false"),
        ] {
            let code = r#"{{ "NAME".id =~ /\A[a-z_][a-z0-9_]*\z/ }}"#.replace("NAME", id);
            let doc = Document::new(&mut crate::parser(), code, 0);
            let node = doc.tree.root_node().named_child(0).unwrap();
            assert_eq!(
                crate::macros::inline(&ctx, &doc, node).as_deref(),
                Some(expected)
            );
        }
        let sym = Symbol("hello".into());
        assert_eq!(sym.intrinsic("=~", &[parse("/ell/")]), Some(Bool(true)));
        assert_eq!(sym.intrinsic("=~", &[Str("ell".into())]), Some(Bool(false)));
        assert_eq!(sym.intrinsic("=~", &[parse("/(?=h)/")]), None);
        assert_eq!(
            sym.intrinsic("=~", &[parse(&format!("/{}/", "h".repeat(513)))]),
            Some(Bool(false))
        );
    }

    #[test]
    fn macro_matches_preserve_named_numbered_and_unmatched_groups() {
        let s = Str("hello world".into());
        assert_eq!(s.intrinsic("match", &[parse("/x/")]), Some(Nil));
        assert_eq!(
            Str("x".repeat(MAX_BYTES / 2)).intrinsic("match", &[parse("/((x+))/")]),
            None
        );
        assert_eq!(
            s.intrinsic("match", &[parse(r"/(?:(x)|e)(?<name>\S+)/")]),
            Some(parse(r#"{0 => "ello", 1 => nil, "name" => "llo"}"#))
        );
        assert_eq!(
            s.intrinsic("scan", &[parse(r"/\w+/")]),
            Some(parse(r#"[{0 => "hello"}, {0 => "world"}]"#))
        );
        assert_eq!(
            Str("x".repeat(100_000)).intrinsic("scan", &[parse("/x/")]),
            None
        );
    }

    #[test]
    fn macro_string_substitutions_follow_crystal_capture_syntax() {
        let sub = |s: &str, pattern: &str, to: &str| {
            Str(s.into()).intrinsic("gsub", &[parse(pattern), Str(to.into())])
        };
        assert_eq!(sub("a\nb", r"/\n/", "\n# "), Some(Str("a\n# b".into())));
        assert_eq!(sub("hello", "/e|o/", "a"), Some(Str("halla".into())));
        assert_eq!(sub("android-21", "/^android-/", ""), Some(Str("21".into())));
        assert_eq!(
            sub("a.android-21", "/^android-/", ""),
            Some(Str("a.android-21".into()))
        );
        assert_eq!(
            Id("Net::Host".into()).intrinsic("gsub", &[parse("/:/"), Str("_".into())]),
            Some(Id("Net__Host".into()))
        );
        assert_eq!(
            sub("UInt64", r"/^.*?(\d+)$/", r"\1"),
            Some(Str("64".into()))
        );
        assert_eq!(
            sub("aBC", "/(?<letter>b)/i", r"$1-\k<letter>-\0"),
            Some(Str("a$1-B-BC".into()))
        );
        assert_eq!(sub("a", "/a/", r"\1"), Some(Str(String::new())));
        assert_eq!(sub("a\nb", r"%r{A.B}mi", "x"), Some(Str("x".into())));
        for pattern in ["/(?=a)/", "/#{x}/", "/a{100000000}/"] {
            assert_eq!(sub("aaa", pattern, "x"), None);
        }
        assert_eq!(sub("a", "/a/", r"\k<missing>"), None);
        assert_eq!(sub(&"a".repeat(4096), "/(a+)/", &r"\1".repeat(4096)), None);
        assert_eq!(sub(&"a".repeat(4096), "/a/", &"b".repeat(4096)), None);
    }

    #[test]
    fn trimming_splitting_and_translating_literal_separators() {
        let name = prop(&Id("  lib-xml\r\n".into()), "strip");
        assert_eq!(name, Id("lib-xml".into()));
        assert_eq!(
            name.intrinsic("tr", &[Str("-".into()), Str("_".into())]),
            Some(Id("lib_xml".into()))
        );
        assert_eq!(prop(&Str("a\r\n".into()), "chomp"), Str("a".into()));
        assert_eq!(
            Str("1.2.".into()).intrinsic("split", &[parse(r"/\./")]),
            Some(parse(r#"["1", "2", ""]"#))
        );
        assert_eq!(
            Str(String::new()).intrinsic("split", &[Str(String::new())]),
            Some(parse(r#"[""]"#))
        );
        assert_eq!(
            Str("123-456-789".into()).intrinsic("split", &[parse("/-(.)/")]),
            Some(parse(r#"["123", "4", "56", "7", "89"]"#))
        );
    }

    #[test]
    fn collection_work_tracks_allocations_instead_of_length() {
        let source = format!("[{}]", vec!["[1, 2]"; 1024].join(","));
        let nested = parse(&source);
        assert_eq!(prop(&nested, "size"), Int(1024));
        let joined = nested.intrinsic("+", &[Array(vec![Int(2)])]).unwrap();
        assert_eq!(prop(&joined, "last"), Int(2));
        let split = Str(".".repeat(2000))
            .intrinsic("split", &[Str(".".into())])
            .unwrap();
        assert_eq!(prop(&split, "size"), Int(2001));
    }

    #[test]
    fn continued_strings_keep_runtime_interpolation_as_syntax() {
        let text = r#""part 1\n" \
                  "part 2" \
                  "!" "#;
        assert_eq!(parse(text), Str("part 1\npart 2!".into()));
        let dynamic = r##""hello " \
                     "#{user.name}""##;
        let value = parse(dynamic);
        assert_eq!(value.class_name(), "StringInterpolation");
        assert_eq!(value.render().as_deref(), Some(dynamic));
    }

    #[test]
    fn typed_literals_render_valid_source_and_expose_their_element_types() {
        let a = parse("%w[]");
        assert_eq!(a.class_name(), "ArrayLiteral");
        assert_eq!(prop(&a, "of"), parse("::String"));
        assert_eq!(prop(&a, "empty?"), Bool(true));
        assert_eq!(a.render().as_deref(), Some("[] of ::String"));
        assert_eq!(parse("%i()").render().as_deref(), Some("[] of ::Symbol"));
        let h = parse("{} of String => Array(Int32?)");
        assert_eq!(h.class_name(), "HashLiteral");
        assert_eq!(prop(&h, "of_key"), parse("String"));
        assert_eq!(prop(&h, "of_value"), parse("Array(Int32?)"));
        for source in [
            "[] of String?",
            "[] of Int32 -> String",
            "[1] of Int32 | Nil",
            "{} of String => Array(Int32?)",
            "{:first => 1} of Symbol => Int32",
            "[[] of String, [] of String]",
            "[] of Foo.class",
            "[] of Int32[4]",
        ] {
            let value = parse(source);
            assert_eq!(value.render().as_deref(), Some(source));
            assert_eq!(parse(&value.render().unwrap()), value);
        }
    }

    #[test]
    fn splats_render_source_while_join_uses_macro_ids() {
        let symbols = parse("%i(one two)");
        let words = parse("%w(one two)");
        assert_eq!(symbols, parse("[:one, :two] of ::Symbol"));
        assert_eq!(words, parse(r#"["one", "two"] of ::String"#));
        assert_eq!(
            symbols.intrinsic("join", &[Str("_".into())]),
            Some(Str("one_two".into()))
        );
        assert_eq!(prop(&symbols, "splat"), Id(":one, :two".into()));
        assert_eq!(
            words.intrinsic("splat", &[Str(", ".into())]),
            Some(Id(r#""one", "two", "#.into()))
        );
        assert_eq!(
            Tuple(vec![]).intrinsic("splat", &[Str(", ".into())]),
            Some(Id(String::new()))
        );
        assert_eq!(
            parse("{ {1, 2}, {3, 4} }").render().as_deref(),
            Some("{ {1, 2}, {3, 4} }")
        );
    }

    #[test]
    fn range_enumeration_stays_bounded_even_at_integer_limits() {
        let list = |s| match parse(s).intrinsic("to_a", &[])? {
            Interval(a, b) => materialize(a, b),
            v => Some(v),
        };
        assert_eq!(list("2..-1"), Some(Array(vec![])));
        assert_eq!(list("-2...1"), Some(Array(vec![Int(-2), Int(-1), Int(0)])));
        assert_eq!(list("'a'..'c'"), Some(parse("['a', 'b', 'c']")));
        assert_eq!(
            list("9223372036854775807..9223372036854775807"),
            Some(Array(vec![Int(i64::MAX)]))
        );
        assert_eq!(list("0..9223372036854775807"), None);
        assert_eq!(list("1.."), None);
        assert_eq!(list("0..'a'"), None);
    }

    #[test]
    fn negative_range_ends_can_precede_the_entire_input() {
        for range in ["0..-5", "0...-5", "1..-9"] {
            let args = [parse(range)];
            assert_eq!(
                Id("def".into()).intrinsic("[]", &args),
                Some(Id(String::new()))
            );
            assert_eq!(parse("[1,2,3]").intrinsic("[]", &args), Some(Array(vec![])));
        }
        assert_eq!(
            Id("type_def".into()).intrinsic("[]", &[parse("0..-5")]),
            Some(Id("type".into()))
        );
    }

    #[test]
    fn indexing_preserves_container_and_key_kinds() {
        let xs = parse("{3, 1, 3}");
        assert_eq!(xs.intrinsic("[]", &[Int(-2)]), Some(Int(1)));
        assert_eq!(xs.intrinsic("[]", &[Int(3)]), Some(Nil));
        assert_eq!(xs.intrinsic("[]", &[parse("0...2")]), Some(parse("{3, 1}")));
        assert_eq!(prop(&prop(&xs, "uniq"), "sort"), parse("{1, 3}"));
        let pairs = parse(r#"{a: 1, "b c": "ok"}"#);
        assert_eq!(pairs.intrinsic("[]", &[Symbol("a".into())]), Some(Int(1)));
        assert_eq!(
            prop(&pairs, "keys"),
            Array(vec![Id("a".into()), Id("b c".into())])
        );
        assert_eq!(
            prop(&pairs, "double_splat"),
            Id(r#"a: 1, "b c": "ok""#.into())
        );
        assert_eq!(
            pairs.intrinsic("reject", &[Str("b c".into())]),
            Some(parse("{a: 1}"))
        );
        let hash = parse("{:a => 1}");
        assert_eq!(hash.intrinsic("[]", &[Str("a".into())]), Some(Nil));
        assert_eq!(hash.intrinsic("[]", &[Symbol("a".into())]), Some(Int(1)));
    }

    #[test]
    fn properties_project_syntax_without_executing_a_call() {
        let call = parse("items.fetch(1, fallback: 2) { |x| x.size }");
        assert_eq!(prop(&call, "name"), Id("fetch".into()));
        assert_eq!(prop(&call, "receiver"), parse("items"));
        assert_eq!(prop(&call, "args"), Array(vec![Int(1)]));
        let named = prop(&prop(&call, "named_args"), "first");
        assert_eq!(prop(&named, "name"), Id("fallback".into()));
        assert_eq!(prop(&named, "value"), Int(2));
        let block = prop(&call, "block");
        assert_eq!(prop(&block, "args"), Array(vec![Id("x".into())]));
        assert_eq!(prop(&block, "body"), parse("x.size"));
        assert_eq!(prop(&parse("items[1]?"), "name"), Id("[]?".into()));
        assert_eq!(prop(&parse("foo"), "receiver"), Nop);
        assert_eq!(prop(&parse("foo"), "named_args"), Nop);
        assert_eq!(prop(&parse("foo"), "block"), Nop);
        assert_eq!(prop(&parse("foo()"), "id"), Id("foo".into()));
        assert_eq!(prop(&parse("x = 42"), "value"), Int(42));
        let def = parse("def f(label x : Int32 = 0); x; end");
        let arg = prop(&prop(&def, "args"), "first");
        assert_eq!(prop(&arg, "name"), Id("label".into()));
        assert_eq!(prop(&arg, "internal_name"), Id("x".into()));
        assert_eq!(prop(&arg, "restriction"), parse("Int32"));
        assert_eq!(prop(&arg, "default_value"), Int(0));
        assert_eq!(prop(&def, "body").class_name(), "Var");
    }

    #[test]
    fn macro_arguments_can_use_keywords_as_declaration_names() {
        for name in ["next", "return", "break"] {
            let args = prop(&parse(&format!("declare({name} : Node?)")), "args");
            let decl = prop(&args, "first");
            assert_eq!(prop(&decl, "var"), Id(name.into()));
            assert_eq!(prop(&decl, "type").class_name(), "Union");
        }
    }

    #[test]
    fn typed_declarations_have_optional_defaults_and_structured_type_arguments() {
        let decl = parse("items : Array(String?)");
        assert_eq!(prop(&decl, "var"), Id("items".into()));
        assert_eq!(prop(&decl, "value"), Nop);
        assert!(!prop(&decl, "value").truthy());
        let ty = prop(&decl, "type");
        assert_eq!(prop(&ty, "name"), parse("Array"));
        let union = prop(&prop(&ty, "type_vars"), "first");
        assert_eq!(union.class_name(), "Union");
        assert_eq!(
            prop(&union, "types"),
            Array(vec![parse("String"), parse("::Nil")])
        );
        let decl = parse("@value : Foo::Bar | Int32 = 3");
        assert_eq!(prop(&decl, "var"), parse("@value"));
        assert_eq!(prop(&decl, "value"), Int(3));
        let variants = prop(&prop(&decl, "type"), "types");
        assert_eq!(
            prop(&prop(&variants, "first"), "names"),
            Array(vec![Id("Foo".into()), Id("Bar".into())])
        );
        assert_eq!(prop(&variants, "last"), parse("Int32"));
    }

    #[test]
    fn operators_and_expansion_limits_fail_closed() {
        assert_eq!(Int(-5).intrinsic("//", &[Int(2)]), Some(Int(-3)));
        assert_eq!(Int(-5).intrinsic("%", &[Int(2)]), Some(Int(1)));
        assert_eq!(Int(5).intrinsic("**", &[Int(3)]), Some(Int(125)));
        assert_eq!(Int(i64::MIN).intrinsic("//", &[Int(-1)]), None);
        assert_eq!(Int(1).intrinsic("//", &[Int(0)]), None);
        assert_eq!(Int(i64::MAX).intrinsic("+", &[Int(1)]), None);
        assert_eq!(Str("x".into()).intrinsic("to_i", &[Int(99)]), None);
        assert_eq!(
            Array(vec![Str("x".repeat(2048))]).intrinsic("*", &[Int(i64::MAX)]),
            None
        );
        assert_eq!(Str("x".into()).intrinsic("*", &[Int(i64::MAX)]), None);
        assert_eq!(parse("foo").intrinsic("run", &[]), None);
        let nested = (0..MAX_DEPTH).fold(Nil, |v, _| Array(vec![v]));
        assert_eq!(nested.render(), None);
        assert_eq!(Method(0, 0).render(), None);
        assert!(Int(0).truthy());
        assert!(!Bool(false).truthy());
        assert_eq!(prop(&Nop, "nil?"), Bool(true));
    }
}
