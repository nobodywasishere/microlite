use super::{
    Receiver,
    unions::{self, UNKNOWN},
};

// The index keeps restriction text, including commas inside generics and tuples.
pub(crate) fn types(text: &str) -> Option<Vec<&str>> {
    unions::split(text, ',')
}

pub(crate) fn named_field(slot: &str) -> Option<(&str, &str)> {
    let (label, value) = slot.split_once(": ")?;
    label
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then_some((label, value))
}

// Crystal displays tuples with braces but resolves their methods through
// Tuple or NamedTuple, including when each union member has a different shape.
pub(crate) fn base(name: &str) -> &str {
    if let Some(body) = name.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        if named_field(body.trim()).is_some() {
            "NamedTuple"
        } else {
            "Tuple"
        }
    } else {
        name.split('(').next().unwrap()
    }
}

impl Receiver {
    // The local body can fill missing fields while the application keeps
    // its own concrete argument types.
    pub(crate) fn fill_tuple(&self, local: &Self) -> Option<Self> {
        fn fields(s: &str) -> Option<Vec<&str>> {
            types(s.strip_prefix('{')?.strip_suffix('}')?)
        }
        let mut result = fields(&self.name)?;
        let inferred = fields(&local.name)?;
        if result.len() != inferred.len() || !result.contains(&UNKNOWN) {
            return None;
        }
        for (slot, value) in result.iter_mut().zip(inferred) {
            if *slot == UNKNOWN {
                *slot = value;
            }
        }
        let name = traced_type!(format!("{{{}}}", result.join(", ")));
        (name.len() <= 4096).then_some(Self { name, class: false })
    }

    pub(crate) fn refines(&self, other: &Self) -> bool {
        let known = unions::members(&other.name);
        known.contains(&UNKNOWN)
            || unions::members(&self.name)
                .into_iter()
                .all(|ty| known.contains(&ty) || known.contains(&base(ty)))
    }
}

// Literal tuples and Tuple(...) share the same generic declaration.
pub(crate) fn applied_name(name: String) -> String {
    if let Some(parts) = name.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
        && unions::members(&name).len() == 1
    {
        return traced_type!(format!("{}({parts})", base(&name)));
    }
    name
}

pub(crate) fn applied(name: &str) -> Option<(&str, Vec<&str>)> {
    let (base, params) = name.split_once('(')?;
    Some((base, types(params.strip_suffix(')')?)?))
}
