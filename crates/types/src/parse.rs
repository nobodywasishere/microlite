//! Borrowed Crystal type syntax. Keep spelling and order until lowering.
//! In particular, whether T denotes a parameter depends on the enclosing
//! declaration, and Union(*T) cannot be flattened before substitution.
use super::Limits;
use std::fmt::{self, Display, Formatter};

#[derive(Debug, PartialEq, Eq)]
pub struct Syntax<'a> {
    pub kind: Kind<'a>,
    raw: &'a str,
}

pub(crate) static NIL: Syntax<'static> = Syntax {
    kind: Kind::Path {
        name: "Nil",
        args: None,
    },
    raw: "Nil",
};

pub(crate) static UNKNOWN: Syntax<'static> = Syntax {
    kind: Kind::Unknown,
    raw: "_",
};

#[derive(Debug, PartialEq, Eq)]
pub enum Kind<'a> {
    Path {
        name: &'a str,
        args: Option<List<'a>>,
    },
    // Evaluation can leave a member application such as Chunk.key_type
    // in a generic slot. It isn't a namespace path.
    Member {
        owner: &'a str,
        name: &'a str,
        args: Option<List<'a>>,
    },
    SelfTy,
    Unknown,
    Number(&'a str),
    TypeOf(&'a str),
    Group(Box<Syntax<'a>>),
    Partial(Box<Syntax<'a>>),
    Splat(Box<Syntax<'a>>),
    Nilable(Box<Syntax<'a>>),
    Pointer(Box<Syntax<'a>>),
    StaticArray {
        element: Box<Syntax<'a>>,
        size: Box<Syntax<'a>>,
    },
    Metaclass(Box<Syntax<'a>>),
    Union(Box<[Syntax<'a>]>),
    Tuple(List<'a>),
    NamedTuple(List<'a>),
    Field {
        name: &'a str,
        ty: Box<Syntax<'a>>,
    },
    Proc {
        params: List<'a>,
        result: Option<Box<Syntax<'a>>>,
        // Some if the parameter list had its own parentheses, as in
        // (K, V) -> R. Retain any space before the arrow.
        parens: Option<&'a str>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct List<'a> {
    pub items: Box<[Syntax<'a>]>,
    // A trailing comma and its whitespace, or space inside an empty list.
    tail: &'a str,
}

// Delimiters found outside of subexpressions. A typeof operand is Crystal
// code, not another type. Ignore its strings and nested blocks when looking
// for separators in the surrounding annotation.
#[derive(Default)]
struct Marks {
    arrow: Option<(usize, bool)>,
    pipes: Vec<usize>,
    commas: Vec<usize>,
    last_open: Option<usize>,
}

fn marks(text: &str) -> Option<Marks> {
    let mut found = Marks::default();
    let mut stack = Vec::new();
    let mut chars = text.char_indices();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '(' | '[' | '{' => {
                if stack.is_empty() {
                    found.last_open = Some(i);
                }
                stack.push(match ch {
                    '(' => ')',
                    '[' => ']',
                    _ => '}',
                });
            }
            ')' | ']' | '}' => {
                if stack.pop()? != ch {
                    return None;
                }
            }
            '"' | '\'' | '`' => loop {
                match chars.next()?.1 {
                    '\\' => {
                        chars.next()?;
                    }
                    end if end == ch => break,
                    _ => {}
                }
            },
            '#' => {
                chars.by_ref().find(|(_, c)| *c == '\n');
            }
            _ if !stack.is_empty() => {}
            '-' if text[i..].starts_with("->") => {
                found.arrow.get_or_insert((i, found.last_open == Some(0)));
            }
            '|' => found.pipes.push(i),
            ',' => found.commas.push(i),
            _ => {}
        }
    }
    stack.is_empty().then_some(found)
}

fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric())
}

// A quoted tuple key may itself contain colons, delimiters or escapes.
fn field_parts(text: &str) -> Option<(&str, &str)> {
    let (label, rhs) = if let Some(tail) = text.strip_prefix('"') {
        let mut chars = tail.char_indices();
        let end = loop {
            match chars.next()? {
                (i, '"') => break i + 2,
                (_, '\\') => {
                    chars.next()?;
                }
                _ => {}
            }
        };
        (&text[..end], text[end..].strip_prefix(':')?)
    } else {
        let (label, rhs) = text.split_once(':')?;
        if !identifier(label) {
            return None;
        }
        (label, rhs)
    };
    (!rhs.starts_with(':')).then_some((label, rhs))
}

fn path(name: &str) -> bool {
    name.strip_prefix("::")
        .unwrap_or(name)
        .split("::")
        .all(identifier)
}

fn member<'a>(head: &'a str, args: Option<List<'a>>) -> Option<Kind<'a>> {
    let (owner, name) = head.rsplit_once('.')?;
    (path(owner) && identifier(name) && name != "class").then_some(Kind::Member {
        owner,
        name,
        args,
    })
}

impl<'a> List<'a> {
    pub fn texts(&self) -> Vec<&'a str> {
        self.items.iter().map(Syntax::text).collect()
    }

    // A declaration can include visibility, a keyword and a superclass.
    // Only the declared name's own parameters belong to this list.
    pub fn declaration_parameters(signature: &'a str, name: &str) -> Option<Self> {
        let header = signature.split('<').next()?.trim_end();
        let (head, params) = header.split_once('(')?;
        if head.split_whitespace().last()? != name {
            return None;
        }
        Self::parse_items(params.strip_suffix(')')?)
    }

    // Reflection names the variable inside a variadic parameter, while
    // substitution needs the entire parameter, including its star.
    pub fn parameter_names(&self) -> Vec<&'a str> {
        self.items
            .iter()
            .map(|param| match &param.kind {
                Kind::Splat(inner) => inner.raw,
                _ => param.text(),
            })
            .collect()
    }

    pub fn parse_items(text: &'a str) -> Option<Self> {
        Self::parse(text, Limits::TYPE_PARSE_DEPTH)
    }

    fn parse(text: &'a str, depth: usize) -> Option<Self> {
        let mut tail = text;
        let mut items = Vec::new();
        if !text.trim().is_empty() {
            let mut start = 0;
            for end in marks(text)?.commas {
                items.push(Syntax::parse_at(&text[start..end], depth, true)?);
                tail = &text[end..];
                start = end + 1;
            }
            if !text[start..].trim().is_empty() {
                items.push(Syntax::parse_at(&text[start..], depth, true)?);
                tail = "";
            }
        }
        Some(Self {
            items: items.into_boxed_slice(),
            tail,
        })
    }
}

impl<'a> Syntax<'a> {
    /// Trimmed source at parse time. Display reconstructs the current tree.
    pub fn text(&self) -> &'a str {
        self.raw.trim()
    }

    /// Return the instance only for a metaclass at the root of the type.
    pub fn instance(text: &'a str) -> Option<&'a str> {
        if text.ends_with(".class")
            && let Kind::Metaclass(inner) = Self::parse(text)?.kind
        {
            Some(inner.text())
        } else {
            None
        }
    }

    /// Path segment for namespace and alias lookups. The result always
    /// points into the original spelling so it can be used to slice it.
    pub fn path_head(text: &'a str) -> &'a str {
        if !text.contains(['(', '?']) {
            return text;
        }
        let Some(mut node) = Self::parse(text) else {
            return text;
        };
        while let Kind::Nilable(inner) | Kind::Metaclass(inner) = node.kind {
            node = *inner;
        }
        match node.kind {
            Kind::Path { name, .. } if text.starts_with(name) => name,
            _ => text,
        }
    }

    pub fn parse(text: &'a str) -> Option<Self> {
        // Bound malformed editor input before constructing a recursive tree.
        Self::parse_at(text, Limits::TYPE_PARSE_DEPTH, false)
    }

    fn parse_at(raw: &'a str, depth: usize, field: bool) -> Option<Self> {
        let next = Limits::descend(depth, "TYPE_PARSE_DEPTH")?;
        let text = raw.trim();
        if text.is_empty() {
            return None;
        }
        let ty = |kind| Some(Self { kind, raw });
        let child = |s| Self::parse_at(s, next, false);
        let boxed = |s| child(s).map(Box::new);
        use Kind::*;
        if field && let Some((name, rhs)) = field_parts(text) {
            return ty(Field {
                name,
                ty: boxed(rhs)?,
            });
        }
        match text {
            "self" => return ty(SelfTy),
            "_" => return ty(Unknown),
            _ if path(text) => {
                return ty(Path {
                    name: text,
                    args: None,
                });
            }
            _ if text.as_bytes()[0].is_ascii_digit()
                && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') =>
            {
                return ty(Number(text));
            }
            _ => {}
        }
        let marks = marks(text)?;
        if let Some(member) = member(text, None) {
            return ty(member);
        }
        // The arrow binds more loosely than either a union or its inputs'
        // commas. In (A, B -> C)? it is inside the parenthesized type.
        if let Some((i, grouped)) = marks.arrow {
            // A normalized (T ->)? can lose its parentheses. With an
            // omitted return type, the '?' belongs to the proc itself.
            if text[i + 2..].trim() == "?" {
                return ty(Nilable(boxed(text.strip_suffix('?')?)?));
            }
            let left = &text[..i];
            let right = &text[i + 2..];
            let bare = left.trim_end();
            let (inputs, parens) = if grouped && bare.ends_with(')') {
                (&bare[1..bare.len() - 1], Some(&left[bare.len()..]))
            } else {
                (left, None)
            };
            let params = List::parse(inputs, next)?;
            let result = if right.is_empty() {
                None
            } else {
                Some(boxed(right)?)
            };
            return ty(Proc {
                params,
                result,
                parens,
            });
        }
        if !marks.commas.is_empty() {
            return None;
        }
        if !marks.pipes.is_empty() {
            let mut arms = Vec::new();
            let mut start = 0;
            for end in marks.pipes {
                arms.push(child(&text[start..end])?);
                start = end + 1;
            }
            arms.push(child(&text[start..])?);
            return ty(Union(arms.into_boxed_slice()));
        }
        if let Some(inner) = text.strip_prefix('~') {
            return ty(Partial(boxed(inner)?));
        }
        if let Some(inner) = text.strip_prefix('*') {
            return ty(Splat(boxed(inner)?));
        }
        if let Some(inner) = text.strip_suffix('?') {
            return ty(Nilable(boxed(inner)?));
        }
        if let Some(inner) = text.strip_suffix('*') {
            return ty(Pointer(boxed(inner)?));
        }
        if let Some(inner) = text.strip_suffix(".class") {
            return ty(Metaclass(boxed(inner)?));
        }
        let open = marks.last_open?;
        let name = &text[..open];
        let body = text.get(open + 1..text.len() - 1)?;
        match text.as_bytes().last()? {
            b']' => ty(StaticArray {
                element: boxed(name)?,
                size: boxed(body)?,
            }),
            b'}' if name.is_empty() => {
                let fields = List::parse(body, next)?;
                let named = |item: &Syntax| matches!(item.kind, Field { .. });
                if fields.items.iter().any(named) {
                    if !fields.items.iter().all(named) {
                        return None;
                    }
                    ty(NamedTuple(fields))
                } else {
                    ty(Tuple(fields))
                }
            }
            b')' if name.is_empty() => ty(Group(boxed(body)?)),
            b')' if name == "typeof" => {
                if body.trim().is_empty() {
                    return None;
                }
                ty(TypeOf(body))
            }
            b')' if path(name) => ty(Path {
                name,
                args: Some(List::parse(body, next)?),
            }),
            b')' => ty(member(name, Some(List::parse(body, next)?))?),
            _ => None,
        }
    }
}

/// Preserve the distinction between a grouped input list and an entire
/// grouped proc, including the case where the return restriction is absent.
pub fn proc_label(mut args: String, result: Option<String>, parens: Option<&str>) -> String {
    if let Some(space) = parens {
        args = format!("({args}){space}");
    } else if !args.is_empty() {
        args.push(' ');
    }
    match result {
        Some(output) => format!("{args}-> {output}"),
        None => format!("{args}->"),
    }
}

/// Print a type with every named tuple as a bare `NamedTuple`. Labels can
/// repeat many keys. Union arms that become identical are written once.
pub fn without_named_tuple_keys(text: &str) -> Option<String> {
    Some(Short(&Syntax::parse(text)?).to_string())
}

struct Short<'s, 'a>(&'s Syntax<'a>);

impl Display for Short<'_, '_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.0.write(f, true)
    }
}

fn sequence(f: &mut Formatter<'_>, items: &[Syntax<'_>], sep: &str, short: bool) -> fmt::Result {
    if short && sep == "|" {
        // Arms can become identical once their keys are gone.
        let mut arms: Vec<String> = Vec::new();
        for ty in items {
            let text = Short(ty).to_string().trim().to_owned();
            if !arms.contains(&text) {
                arms.push(text);
            }
        }
        return f.write_str(&arms.join(" | "));
    }
    for (i, ty) in items.iter().enumerate() {
        if i > 0 {
            f.write_str(sep)?;
        }
        ty.write(f, short)?;
    }
    Ok(())
}

impl List<'_> {
    fn write(&self, f: &mut Formatter<'_>, short: bool) -> fmt::Result {
        sequence(f, &self.items, ",", short)?;
        f.write_str(self.tail)
    }
}

impl Display for List<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.write(f, false)
    }
}

impl Display for Syntax<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.write(f, false)
    }
}

impl Syntax<'_> {
    fn write(&self, f: &mut Formatter<'_>, short: bool) -> fmt::Result {
        use Kind::*;
        f.write_str(&self.raw[..self.raw.len() - self.raw.trim_start().len()])?;
        match &self.kind {
            NamedTuple(_) if short => f.write_str("NamedTuple")?,
            Path {
                name,
                args: Some(_),
            } if short && name.trim_start_matches("::") == "NamedTuple" => f.write_str(name)?,
            Path { name, args: None } | Number(name) => f.write_str(name)?,
            Path {
                name,
                args: Some(args),
            } => {
                write!(f, "{name}(")?;
                args.write(f, short)?;
                f.write_str(")")?;
            }
            Member { owner, name, args } => {
                write!(f, "{owner}.{name}")?;
                if let Some(args) = args {
                    f.write_str("(")?;
                    args.write(f, short)?;
                    f.write_str(")")?;
                }
            }
            SelfTy => f.write_str("self")?,
            Unknown => f.write_str("_")?,
            TypeOf(expr) => write!(f, "typeof({expr})")?,
            Group(ty) => {
                f.write_str("(")?;
                ty.write(f, short)?;
                f.write_str(")")?;
            }
            Partial(ty) => {
                f.write_str("~")?;
                ty.write(f, short)?;
            }
            Splat(ty) => {
                f.write_str("*")?;
                ty.write(f, short)?;
            }
            Nilable(ty) => {
                ty.write(f, short)?;
                f.write_str("?")?;
            }
            Pointer(ty) => {
                ty.write(f, short)?;
                f.write_str("*")?;
            }
            StaticArray { element, size } => {
                element.write(f, short)?;
                f.write_str("[")?;
                size.write(f, short)?;
                f.write_str("]")?;
            }
            Metaclass(ty) => {
                ty.write(f, short)?;
                f.write_str(".class")?;
            }
            Union(arms) => sequence(f, arms, "|", short)?,
            Tuple(fields) | NamedTuple(fields) => {
                f.write_str("{")?;
                fields.write(f, short)?;
                f.write_str("}")?;
            }
            Field { name, ty } => {
                write!(f, "{name}:")?;
                ty.write(f, short)?;
            }
            Proc {
                params,
                result,
                parens,
            } => {
                if let Some(space) = parens {
                    f.write_str("(")?;
                    params.write(f, short)?;
                    write!(f, "){space}")?;
                } else {
                    params.write(f, short)?;
                }
                f.write_str("->")?;
                if let Some(result) = result {
                    result.write(f, short)?;
                }
            }
        }
        f.write_str(&self.raw[self.raw.trim_end().len()..])
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind::*, List, Syntax};

    #[test]
    fn named_tuples_drop_their_keys_at_any_depth() {
        use super::without_named_tuple_keys as short;
        for (input, expected) in [
            ("{a: Int32, b: String}", "NamedTuple"),
            ("NamedTuple(a: Int32)", "NamedTuple"),
            ("::NamedTuple(a: Int32)?", "::NamedTuple?"),
            ("Array({a: Int32})", "Array(NamedTuple)"),
            (
                "Hash(String, NamedTuple(a: {b: Bool}))",
                "Hash(String, NamedTuple)",
            ),
            ("{a: Int32} | {b: String} | Nil", "NamedTuple | Nil"),
            ("Array({a: Int32} | {b: String})", "Array(NamedTuple)"),
            ("{Int32, {a: Bool}}", "{Int32, NamedTuple}"),
            ("{a: Int32} -> {b: Bool}", "NamedTuple -> NamedTuple"),
            ("{Int32, String}", "{Int32, String}"),
            ("Array(Int32 | String)", "Array(Int32 | String)"),
        ] {
            assert_eq!(short(input).as_deref(), Some(expected), "{input}");
        }
    }

    #[test]
    fn argument_slices_borrow_trimmed_input() {
        let input = " Foo , \n Hash(K, V), \t{tag: A?, values: Array(B)}, ";
        let list = List::parse_items(input).unwrap();
        let values: Vec<_> = list.items.iter().map(Syntax::text).collect();
        assert_eq!(list.to_string(), input);
        drop(list);
        assert_eq!(values, ["Foo", "Hash(K, V)", "{tag: A?, values: Array(B)}"]);
        assert!(List::parse_items("A, Array(B").is_none());
    }

    fn checked(s: &str) -> Syntax<'_> {
        let ty = Syntax::parse(s).unwrap_or_else(|| panic!("invalid type: {s:?}"));
        assert_eq!(ty.to_string(), s);
        ty
    }

    #[test]
    fn quoted_tuple_labels_can_contain_punctuation() {
        let s = checked(r#"{"name: 1": String, "a,\"b": Array(K::V?) }"#);
        assert!(matches!(s.kind, super::Kind::NamedTuple(_)));
        assert!(Syntax::parse(r#"{"a"b": B}"#).is_none());
        assert!(Syntax::parse(r#"{"missing: String}"#).is_none());
    }

    #[test]
    fn every_observed_type_round_trips() {
        for row in include_str!("../../../bench/snapshot/types.jsonl").lines() {
            checked(&serde_json::from_str::<String>(row).unwrap());
        }
    }

    #[test]
    fn grouping_postfix_chains_and_partial_slots_remain_distinct() {
        let ty = checked("~(Array(::Item*[4]?) | self.class | _)");
        let Partial(partial) = ty.kind else { panic!() };
        let Group(group) = partial.kind else { panic!() };
        let Union(arms) = group.kind else { panic!() };
        let [first, second, third] = &*arms else {
            panic!()
        };
        let Path {
            name: "Array",
            args: Some(args),
        } = &first.kind
        else {
            panic!()
        };
        let Nilable(inner) = &args.items[0].kind else {
            panic!()
        };
        let StaticArray { element, size } = &inner.kind else {
            panic!()
        };
        assert!(matches!(element.kind, Pointer(_)));
        assert!(matches!(size.kind, Number("4")));
        assert!(matches!(&second.kind, Metaclass(t) if t.kind == SelfTy));
        assert_eq!(third.kind, Unknown);
    }

    #[test]
    fn proc_inputs_are_not_split_at_nested_or_grouped_commas() {
        let ty = checked("(K | Nil, {x: Foo, y: Bar}, Hash(K, V)) -> U | _");
        let Proc {
            params,
            result: Some(result),
            ..
        } = ty.kind
        else {
            panic!()
        };
        assert_eq!(params.items.len(), 3);
        assert!(matches!(params.items[0].kind, Union(_)));
        assert!(matches!(params.items[1].kind, NamedTuple(_)));
        assert!(matches!(result.kind, Union(_)));

        for text in ["(Input ->)?", "Input ->?"] {
            assert!(matches!(checked(text).kind, Nilable(_)));
        }
        assert!(
            matches!(checked("Input -> Result?").kind, Proc { result: Some(ty), .. } if matches!(ty.kind, Nilable(_)))
        );
        assert!(matches!(
            checked("Input ->").kind,
            Proc { result: None, .. }
        ));
        assert!(
            matches!(checked("Input -> _").kind, Proc { result: Some(ty), .. } if ty.kind == Unknown)
        );
    }

    #[test]
    fn formatting_is_structural_and_retains_trivia() {
        let mut ty = checked(" \tTuple(\n  Old,\n  typeof(f(\"), |\") { |v| v }), \n)?\r\n");
        let Nilable(inner) = &mut ty.kind else {
            panic!()
        };
        let Path {
            args: Some(args), ..
        } = &mut inner.kind
        else {
            panic!()
        };
        assert!(matches!(args.items[1].kind, TypeOf(_)));
        args.items[0].kind = Unknown;
        assert_eq!(
            ty.to_string(),
            " \tTuple(\n  _,\n  typeof(f(\"), |\") { |v| v }), \n)?\r\n"
        );
    }

    #[test]
    fn invalid_input_never_becomes_an_opaque_type_name() {
        for bad in [
            "",
            " ",
            "A |",
            "| B",
            "A || B",
            "~",
            "Foo::",
            "Map(A,,B)",
            "(A,B)",
            "Foo(]",
            "Foo(Bar)é",
            "{x:}",
            "UInt8[]",
            "{A, y: B}",
            "typeof()",
            "typeof(\"",
        ] {
            assert!(Syntax::parse(bad).is_none(), "{bad:?}");
        }
        for input in [
            "Hash(Ö, {tag: String, xs: Proc(Array(K | V)?),})",
            "U | Array(typeof(\"[\")) | _",
        ] {
            for (offset, _) in input.char_indices() {
                let prefix = &input[..offset];
                if let Some(ty) = Syntax::parse(prefix) {
                    assert_eq!(ty.to_string(), prefix);
                }
            }
        }
        let deep = format!("{}T{}", "Array(".repeat(512), ")".repeat(512));
        assert!(Syntax::parse(&deep).is_none());
    }
}
