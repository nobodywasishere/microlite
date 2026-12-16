//! The index stores Crystal type names. Split only at the current level:
//! Array(A | B) is one receiver, Array(A) | Array(B) is two.
use super::Receiver;
use std::collections::BTreeSet;

pub(super) fn split(text: &str, sep: char) -> Option<Vec<&str>> {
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
    let mut pending = vec![name.trim()];
    while let Some(ty) = pending.pop() {
        if ty.contains('|')
            && let Some(parts) = split(ty, '|')
            && parts.len() > 1
        {
            pending.extend(parts.into_iter().rev());
        } else if let Some(base) = ty.strip_suffix('?') {
            pending.extend(["Nil", base.trim()]);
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
            result.push(ty);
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
}

impl Results {
    pub(super) fn add(&mut self, ty: &str, discard_nil: bool) -> Option<()> {
        if ty.len() > 4096 {
            return None;
        }
        for member in members(ty) {
            match member {
                "" | "_" | "?" => return None,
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
            if let [one] = names.as_slice() {
                return Some(format!("{one}?"));
            }
            names.push("Nil".into());
        }
        if names.is_empty() {
            return self.bottom.then(|| "NoReturn".into());
        }
        let name = names.join(" | ");
        (name.len() <= 4096).then_some(name)
    }

    pub(super) fn finish(self) -> Option<Receiver> {
        Some(Receiver {
            name: self.name()?,
            class: false,
        })
    }
}

pub(super) fn join(types: impl IntoIterator<Item = impl AsRef<str>>) -> Option<String> {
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
    // Require evidence for every arm. Silently skipping an unknown member
    // would suggest methods that only work for a subset of possible values.
    pub(super) fn distribute(
        &self,
        mut infer: impl FnMut(&Receiver) -> Option<Receiver>,
    ) -> Option<Receiver> {
        if self.class || !self.name.contains(['|', '?']) {
            return infer(self);
        }
        let arms = members(&self.name);
        if arms.len() == 1 {
            return infer(self);
        }
        let mut result = Results::default();
        for arm in arms {
            let ty = infer(&Receiver {
                name: arm.into(),
                class: false,
            })?;
            if ty.class {
                return None;
            }
            result.add(&ty.name, false)?;
        }
        result.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(join(["A", "_"]).is_none());
        assert!(join((0..65).map(|i| format!("A{i}"))).is_none());
    }
}
