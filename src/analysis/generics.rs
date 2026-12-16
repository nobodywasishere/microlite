//! Instantiate restrictions in the namespace that declared them. A derived
//! class can bind its parent's parameters even if it has no parameters itself.
use super::{Analysis, Receiver, blocks::types};

fn applied(name: &str) -> Option<(&str, Vec<&str>)> {
    let (base, params) = name.split_once('(')?;
    Some((base, types(params.strip_suffix(')')?)?))
}

impl Analysis<'_> {
    pub(super) fn collection_element(&self, target: &Receiver) -> Option<String> {
        if target.class {
            return None;
        }
        let (base, args) = applied(&target.name)?;
        match (base, args.as_slice()) {
            ("Hash", [_, value]) => Some((*value).to_owned()),
            _ => None,
        }
    }

    // A field can itself be a generic type, e.g. Hash(K, V). Substitute
    // individual type arguments, never substrings of unrelated names.
    pub(super) fn substitute(
        &self,
        concrete: Option<&str>,
        scope: &str,
        ty: &str,
        depth: u8,
    ) -> Option<String> {
        if depth >= 8 || ty.len() > 4096 {
            return None;
        }
        if let Some(inner) = ty.strip_suffix('?') {
            let mut name = self.substitute(concrete, scope, inner, depth + 1)?;
            if !name.ends_with('?') {
                name.push('?');
            }
            return Some(name);
        }
        if let Some(members) = ty.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let parts = types(members)?
                .into_iter()
                .map(|arg| self.substitute(concrete, scope, arg, depth + 1))
                .collect::<Option<Vec<_>>>()?;
            return Some(format!("{{{}}}", parts.join(", ")));
        }
        if let Some((base, args)) = applied(ty) {
            let args = args
                .into_iter()
                .map(|arg| self.substitute(concrete, scope, arg, depth + 1))
                .collect::<Option<Vec<_>>>()?;
            return Some(format!(
                "{}({})",
                self.resolve_leaf(scope, base),
                args.join(", ")
            ));
        }
        let Some(concrete) = concrete else {
            return Some(self.resolve_leaf(scope, ty));
        };
        let actual = if ty == "self" {
            concrete.to_owned()
        } else if let Some(i) = self.type_parameter(concrete.split('(').next()?, ty) {
            // A bare generic supplies no evidence for its parameters.
            let (_, args) = applied(concrete)?;
            args.get(i)?.to_string()
        } else {
            self.resolve_leaf(scope, ty)
        };
        Some(actual)
    }

    pub(super) fn specialize(&self, recv: &Receiver, owner: &str, ty: &str) -> Option<String> {
        if owner.is_empty()
            || (!ty.contains(['(', '{'])
                && !ty.starts_with("self")
                && self
                    .type_parameter(owner, ty.trim_end_matches('?'))
                    .is_none())
        {
            return Some(self.resolve_in(owner, ty));
        }
        if matches!(ty, "self" | "self?") {
            return Some(format!("{}{}", recv.name, &ty[4..]));
        }
        let mut pending = vec![recv.name.clone()];
        let mut seen = Vec::new();
        while let Some(concrete) = pending.pop() {
            let base = concrete.split('(').next()?;
            if base == owner {
                return self.substitute(Some(&concrete), owner, ty, 0);
            }
            if seen.len() >= 24 || seen.iter().any(|s| s == base) {
                continue;
            }
            seen.push(base.to_string());
            for (_, index) in &self.files {
                let Some(ids) = index.constants.get(base) else {
                    continue;
                };
                for &i in ids {
                    let d = &index.declarations[i];
                    if let Some(parent) = &d.superclass {
                        pending.push(self.substitute(Some(&concrete), &d.owner, parent, 0)?);
                    }
                    for mixin in &d.includes {
                        pending.push(self.substitute(Some(&concrete), base, mixin, 0)?);
                    }
                }
            }
        }
        None
    }
}
