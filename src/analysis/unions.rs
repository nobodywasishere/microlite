//! The index stores Crystal type names. Split only at the current level:
//! Array(A | B) is one receiver, Array(A) | Array(B) is two.
use super::Receiver;
use std::collections::BTreeSet;

// A missing type has no dispatch target. Preserve it in partial unions
// and generic slots. A trailing '?' still means the type includes Nil.
pub(crate) const UNKNOWN: &str = "_";

pub(crate) fn split(text: &str, sep: char) -> Option<Vec<&str>> {
    let mut depth = 0usize;
    let mut args = vec![];
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth = depth.checked_sub(1)?,
            _ if c == sep && depth == 0 => {
                args.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < text.len() {
        args.push(text[start..].trim());
    }
    (depth == 0).then_some(args)
}

pub(crate) fn members(name: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut pending = vec![traced_type!(name.trim())];
    while let Some(ty) = pending.pop() {
        if ty.contains('|')
            && let Some(parts) = split(ty, '|')
            && parts.len() > 1
        {
            pending.extend(parts.into_iter().rev());
        } else if let Some(base) = ty.strip_suffix('?') {
            if base.is_empty() {
                result.push(UNKNOWN);
            } else {
                pending.extend(["Nil", base.trim()]);
            }
        } else if let Some(body) = ty.strip_prefix("Union(").and_then(|s| s.strip_suffix(')'))
            && !body.starts_with('*')
            && let Some(parts) = split(body, ',')
        {
            pending.extend(parts.into_iter().rev());
        } else if let Some(body) = ty.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
            && split(body, ',').is_some_and(|parts| parts.len() == 1)
        {
            pending.push(body.trim());
        } else {
            result.push(traced_type!(ty));
        }
    }
    result
}

// A missing result is unknown. NoReturn is known to contribute no values.
// Keep a stable order across indexing, control flow, and call site order.
#[derive(Default)]
pub(crate) struct Results {
    types: BTreeSet<String>,
    nil: bool,
    bottom: bool,
    unknown: bool,
}

impl Results {
    pub(super) fn add(&mut self, ty: &str, discard_nil: bool) -> Option<()> {
        if ty.len() > 4096 {
            return None;
        }
        for member in members(ty) {
            match member {
                "" => return None,
                UNKNOWN => self.unknown = true,
                "NoReturn" => self.bottom = true,
                "Nil" => self.nil |= !discard_nil,
                _ => {
                    self.types.insert(member.to_owned());
                    if self.types.len() > 64 {
                        return None;
                    }
                }
            }
        }
        Some(())
    }

    pub(super) fn name(self) -> Option<String> {
        let mut names = self.types.into_iter().collect::<Vec<_>>();
        if self.nil {
            if !self.unknown
                && let [one] = names.as_slice()
            {
                return Some(traced_type!(format!("{one}?")));
            }
            names.push("Nil".into());
        }
        if names.is_empty() {
            return (self.bottom && !self.unknown).then(|| "NoReturn".into());
        }
        if self.unknown {
            names.push(UNKNOWN.into());
        }
        let name = names.join(" | ");
        (name.len() <= 4096).then_some(traced_type!(name))
    }

    pub(super) fn add_type(&mut self, ty: Option<Receiver>) -> Option<()> {
        match ty {
            None => self.add(UNKNOWN, false),
            Some(ty) if ty.class => self.add(&format!("{}.class", ty.name), false),
            Some(ty) => self.add(&ty.name, false),
        }
    }

    pub(super) fn finish(self) -> Option<Receiver> {
        Some(Receiver {
            name: self.name()?,
            class: false,
        })
    }
}

// Both ordinary and assigning short-circuit operators keep the left
// value on one path and evaluate the right only on the other path.
pub(super) fn logical(
    lhs: Option<Receiver>,
    and: bool,
    right: impl FnOnce() -> Option<Receiver>,
) -> Option<Receiver> {
    if lhs.as_ref().is_some_and(|ty| ty.class) {
        return if and { right() } else { lhs };
    }
    let mut result = Results::default();
    let mut rhs = false;
    for arm in members(lhs.as_ref().map_or(UNKNOWN, |t| &t.name)) {
        if arm == "NoReturn" {
            result.add(arm, false)?;
            continue;
        }
        let either = matches!(arm, "Bool" | UNKNOWN);
        if either || and == (arm == "Nil") {
            result.add(arm, false)?;
        }
        rhs |= either || and != (arm == "Nil");
    }
    if rhs {
        result.add_type(right())?;
    }
    result.finish()
}

pub(crate) fn join(types: impl IntoIterator<Item = impl AsRef<str>>) -> Option<String> {
    let mut result = Results::default();
    for name in types {
        result.add(name.as_ref(), false)?;
    }
    result.name()
}

pub(super) fn optional(ty: &str) -> Option<String> {
    join([ty, "Nil"])
}

pub(super) fn non_nil(ty: &str) -> Option<String> {
    let mut result = Results::default();
    result.add(ty, true)?;
    result.name()
}

impl Receiver {
    pub(crate) fn from_member(name: &str) -> Self {
        match traced_type!(name).strip_suffix(".class") {
            Some(name) => Self {
                name: name.into(),
                class: true,
            },
            None => Self {
                name: name.into(),
                class: false,
            },
        }
    }

    pub(super) fn alternatives(&self) -> Option<Vec<Self>> {
        if self.class || !self.name.contains(['|', '?']) {
            return None;
        }
        let arms = members(&self.name);
        (arms.len() > 1).then(|| {
            arms.into_iter()
                .filter(|t| *t != UNKNOWN)
                .map(Self::from_member)
                .collect()
        })
    }

    // A nil assertion removes a path before per-arm method lookup. Apply
    // the same rule to live code and indexed projections.
    pub(super) fn distribute_call(
        &self,
        name: &str,
        block: bool,
        infer: impl FnMut(&Receiver) -> Option<Receiver>,
    ) -> Option<Receiver> {
        if !block && !self.class && name == "not_nil!" && members(&self.name).contains(&"Nil") {
            return Some(Receiver::from_member(&non_nil(&self.name)?));
        }
        self.distribute(infer)
    }

    // Retain the uncertainty of a call whose result is known for only
    // some possible receivers. Never dispatch on the placeholder itself.
    pub(super) fn distribute(
        &self,
        mut infer: impl FnMut(&Receiver) -> Option<Receiver>,
    ) -> Option<Receiver> {
        if self.name == UNKNOWN {
            return None;
        }
        if self.class || !self.name.contains(['|', '?']) {
            return infer(self);
        }
        let arms = members(&self.name);
        if arms.len() == 1 {
            return infer(self);
        }
        let mut result = Results::default();
        for arm in arms {
            result.add_type(if arm == UNKNOWN {
                None
            } else {
                infer(&Receiver::from_member(arm))
            })?;
        }
        result.finish()
    }
}

// Format only at the editor boundary. Keep full union members for lookup,
// overload ranking, narrowing and rename safety.
pub(super) fn compact(name: String) -> String {
    fn render(ty: &str, depth: u8) -> Option<String> {
        if !ty.contains('_') || !ty.contains('|') {
            return Some(ty.to_owned());
        }
        let depth = depth.checked_sub(1)?;
        if let Some((label, value)) = ty.split_once(": ")
            && label.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return Some(format!("{label}: {}", render(value, depth)?));
        }
        let mut arms = split(ty, '|')?;
        if arms.len() > 1 {
            let partial = arms.contains(&UNKNOWN);
            arms.retain(|&arm| arm != UNKNOWN);
            let known = arms
                .into_iter()
                .map(|arm| render(arm, depth))
                .collect::<Option<Vec<_>>>()?;
            return Some(match known.as_slice() {
                [] => UNKNOWN.to_owned(),
                _ if !partial => known.join(" | "),
                [ty] => format!("~{ty}"),
                [ty, nil] if nil == "Nil" => format!("~{ty}?"),
                _ => format!("~({})", known.join(" | ")),
            });
        }
        // Generic arguments, tuples and named tuples have independent slots.
        let Some(open) = ty.find(['(', '{']) else {
            return Some(ty.to_owned());
        };
        let close = ty.rfind([')', '}'])?;
        let args = split(ty.get(open + 1..close)?, ',')?
            .into_iter()
            .map(|arg| render(arg, depth))
            .collect::<Option<Vec<_>>>()?;
        Some(format!(
            "{}{}{}",
            &ty[..=open],
            args.join(", "),
            &ty[close..]
        ))
    }
    if name.contains('_') && name.contains('|') {
        render(&name, 32).unwrap_or(name)
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_is_distinct_from_nil_and_survives_repeated_joins() {
        assert_eq!(members("_"), ["_"]);
        assert_eq!(join(["_", "A", "A | _"]).unwrap(), "A | _");
        assert_eq!(join(["Nil", "_"]).unwrap(), "Nil | _");
        assert_eq!(join(["A?", "B | _"]).unwrap(), "A | B | Nil | _");
        assert_eq!(non_nil("X | Nil | _").unwrap(), "X | _");
        assert_eq!(join(["Array(A | _)", "B"]).unwrap(), "Array(A | _) | B");
        assert!(join(["_", "NoReturn"]).is_none());
    }

    #[test]
    fn compact_labels_only_abbreviate_partial_unions_in_their_own_slot() {
        for (ty, expected) in [
            ("_", "_"),
            ("Nil | _", "~Nil"),
            ("String | _", "~String"),
            ("String?", "String?"),
            ("A | Nil | _", "~A?"),
            ("A | B | C | _", "~(A | B | C)"),
            ("A | B | Nil | _", "~(A | B | Nil)"),
            ("A.class | _", "~A.class"),
            ("Foo_Bar | Foo_Baz", "Foo_Bar | Foo_Baz"),
            ("Array(A | _) | _", "~Array(~A)"),
            ("Array(Int32 | _) | String", "Array(~Int32) | String"),
            (
                "Hash(Foo::A | B | _, Array(C | _)?)",
                "Hash(~(Foo::A | B), Array(~C)?)",
            ),
            ("{_, A | _, B?} | _", "~{_, ~A, B?}"),
            (
                "{some_key: Foo::A | _, b: Bar?}",
                "{some_key: ~Foo::A, b: Bar?}",
            ),
            (
                "Proc(Int32 | _, String | Nil | _)",
                "Proc(~Int32, ~String?)",
            ),
            ("Array(Int32 | _", "Array(Int32 | _"),
        ] {
            assert_eq!(compact(ty.into()), expected, "{ty}");
        }
    }

    #[test]
    fn canonical_names_do_not_flatten_generic_arguments() {
        assert_eq!(
            join(["String", "Int32", "String"]).unwrap(),
            "Int32 | String"
        );
        assert_eq!(join(["String?", "NoReturn", "Nil"]).unwrap(), "String?");
        assert_eq!(
            join(["Union(B, A | C?, A)", "B?"]).unwrap(),
            "A | B | C | Nil"
        );
        assert_eq!(join(["(B | A)?", "A"]).unwrap(), "A | B | Nil");
        assert_eq!(
            join(["Array(A | B)", "{String, A | B}"]).unwrap(),
            "Array(A | B) | {String, A | B}"
        );
        assert_eq!(join(["NoReturn"]).unwrap(), "NoReturn");
        assert_eq!(optional("A | B").unwrap(), "A | B | Nil");
        assert_eq!(non_nil("A | B | Nil").unwrap(), "A | B");
        assert_eq!(join(["A", "_"]).unwrap(), "A | _");
        assert!(join(["_"]).is_none());
        assert!(join((0..65).map(|i| format!("A{i}"))).is_none());
    }
}
