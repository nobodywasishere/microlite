//! What other files can observe of an index, ignoring positions. An edit
//! that leaves this unchanged cannot change another file's inferred types.
use super::{BlockInputs, Declaration, Index, Parameter};
use crate::DeclarationKind;
use std::collections::BTreeSet;

#[derive(Debug, PartialEq, Eq)]
pub enum Changes {
    /// Only positions, unattached comments or macro call sites changed.
    None,
    /// These member declarations changed, as (owner, qualified path, name).
    Members(BTreeSet<(String, String, String)>),
    /// Imports, types or the set of declarations changed.
    All,
}

impl Index {
    pub fn observable_changes(&self, next: &Self) -> Changes {
        if self.requires != next.requires
            || self.global_includes != next.global_includes
            || self.uncertain_requires != next.uncertain_requires
            || self.project_requires != next.project_requires
            || self.skipped_by != next.skipped_by
            || self.has_method_missing != next.has_method_missing
            || self.incomplete != next.incomplete
            || self.incomplete_sites != next.incomplete_sites
            || self.template_origins != next.template_origins
            || self.guarded_templates != next.guarded_templates
            || self.templates.len() != next.templates.len()
        {
            return Changes::All;
        }
        let (a, b) = (&self.declarations, &next.declarations);
        if a.len() != b.len() {
            let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
            return single_overload(short, long).unwrap_or(Changes::All);
        }
        let mut names = BTreeSet::new();
        for (a, b) in self.declarations.iter().zip(&next.declarations) {
            if a.kind != b.kind || a.owner() != b.owner() || a.is_type() || b.is_type() {
                if a.kind != b.kind || a.owner() != b.owner() || !same_member(a, b) {
                    return Changes::All;
                }
                continue;
            }
            if !same_member(a, b) {
                for d in [a, b] {
                    names.insert((d.owner().to_owned(), d.qualified(), d.name.clone()));
                }
            }
        }
        if names.is_empty() {
            Changes::None
        } else {
            Changes::Members(names)
        }
    }
}

// A single overload of an existing method cannot introduce a new owner
// or spelling. Require every other declaration to match, including nesting.
// The only counts allowed to shift are those of enclosing types.
fn single_overload(short: &[Declaration], long: &[Declaration]) -> Option<Changes> {
    if long.len() != short.len() + 1 {
        return None;
    }
    let at = short
        .iter()
        .zip(long)
        .position(|(a, b)| !same_declaration(a, b))
        .unwrap_or(short.len());
    let added = &long[at];
    if added.kind != DeclarationKind::Method
        || added.generated
        || added.foreign
        || added.macro_scope.is_some()
        || added.descendants != 0
        || !short.iter().any(|d| {
            d.kind == DeclarationKind::Method
                && d.owner() == added.owner()
                && d.name == added.name
                && d.class_method == added.class_method
                && !d.generated
                && !d.foreign
                && d.macro_scope.is_none()
        })
    {
        return None;
    }
    for (i, (a, b)) in short[..at].iter().zip(long).enumerate() {
        let encloses = i + b.descendants >= at;
        if (encloses && !b.is_type()) || b.descendants != a.descendants + usize::from(encloses) {
            return None;
        }
    }
    if !short[at..]
        .iter()
        .zip(&long[at + 1..])
        .all(|(a, b)| same_member(a, b))
    {
        return None;
    }
    Some(Changes::Members(BTreeSet::from([(
        added.owner().to_owned(),
        added.qualified(),
        added.name.clone(),
    )])))
}

fn same_member(a: &Declaration, b: &Declaration) -> bool {
    a.descendants == b.descendants && same_declaration(a, b)
}

fn same_declaration(a: &Declaration, b: &Declaration) -> bool {
    a.kind==b.kind && a.owner()==b.owner() &&
    a.name == b.name
        && a.form == b.form
        && a.class_method == b.class_method
        && a.foreign == b.foreign
        && a.private == b.private
        && a.protected == b.protected
        && a.generated == b.generated
        && a.instance_accessor == b.instance_accessor
        && a.field_restriction == b.field_restriction
        && a.lazy_field == b.lazy_field
        && a.implicit_enum_method == b.implicit_enum_method
        && a.literal_enum == b.literal_enum
        && a.signature == b.signature
        && a.nodoc == b.nodoc
        // Inline macros can read type, method and field docs outside the
        // declaration expansion graph. Their types depend on all members.
        && a.documentation == b.documentation
        && a.yields == b.yields
        && same_block_inputs(&a.block_inputs, &b.block_inputs)
        && a.block_inputs_limited == b.block_inputs_limited
        && a.macro_scope.as_ref().map(|s| &s.template) == b.macro_scope.as_ref().map(|s| &s.template)
        && a.parameters.len() == b.parameters.len()
        && a.parameters.iter().zip(&b.parameters).all(|(x, y)| same_parameter(x, y))
        && a.superclass() == b.superclass()
        && a.mixins(false).eq(b.mixins(false))
        && a.mixins(true).eq(b.mixins(true))
        && a.ty == b.ty
        && a.summary_limited == b.summary_limited
        && a.annotations() == b.annotations()
        && a.initializer() == b.initializer()
        // A method body retained for lazy inference is observable as a whole.
        && a.deferred().map(|d| d.source()) == b.deferred().map(|d| d.source())
}

fn same_parameter(a: &Parameter, b: &Parameter) -> bool {
    a.name == b.name
        && a.instance_field == b.instance_field
        && a.label == b.label
        && a.ty == b.ty
        && a.kind == b.kind
        && a.required == b.required
}

// Yield sites carry their positions. Only the yielded values are observable.
fn same_block_inputs(a: &BlockInputs, b: &BlockInputs) -> bool {
    match (a, b) {
        (BlockInputs::Unknown, BlockInputs::Unknown)
        | (BlockInputs::Unused, BlockInputs::Unused) => true,
        (BlockInputs::Sites(a), BlockInputs::Sites(b)) => {
            a.len() == b.len()
                && a.iter().zip(b.iter()).all(|(x, y)| {
                    x.values.len() == y.values.len()
                        && x.values
                            .iter()
                            .zip(y.values.iter())
                            .all(|(p, q)| p.value == q.value && p.splat == q.splat)
                })
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    fn changes(old: &str, new: &str) -> Changes {
        let index =
            |text: &str| Index::collect(&Document::new(&mut crate::parser(), text.into(), 0));
        index(old).observable_changes(&index(new))
    }

    #[test]
    fn only_a_single_ordinary_overload_can_change_the_member_count_locally() {
        let before = "class C\n def get(x : Int32); x; end\n def other; end\nend";
        let after = before.replace(" def other", " def get(x : String); x; end\n def other");
        let delta = Changes::Members(BTreeSet::from([(
            "C".into(),
            "C::get".into(),
            "get".into(),
        )]));
        assert_eq!(changes(before, &after), delta);
        assert_eq!(changes(&after, before), delta);
        for changed in [
            after.replace("get(x : String)", "self.get(x : String)"),
            after.replace("def other", "def changed"),
            after.replace("class C", "class C < B"),
        ] {
            assert_eq!(changes(before, &changed), Changes::All);
        }
    }

    #[test]
    fn declaration_changes_are_observable_but_spacing_and_unattached_comments_are_not() {
        let base = "class Item < Base\n  def read(a)\n    a + 1\n  end\n\n  def write; end\nend";
        assert_eq!(changes(base, base), Changes::None);
        assert_eq!(changes(base, &format!("# notes\n\n{base}")), Changes::None);
        assert_eq!(
            changes(base, &base.replace("\n\n", "\n  # spacing\n\n")),
            Changes::None
        );
        let names = |list: &[&str]| {
            Changes::Members(
                list.iter()
                    .map(|name| {
                        (
                            "Item".to_string(),
                            format!("Item::{name}"),
                            name.to_string(),
                        )
                    })
                    .collect(),
            )
        };
        let documented = "class Item\n  # Read\n  def read; end\n  # Field\n  @value : Int32\nend";
        assert_eq!(changes(base, &format!("# Item\n{base}")), Changes::All);
        for (comment, name) in [("# Read", "read"), ("# Field", "@value")] {
            let edited = documented.replace(comment, "# Updated");
            assert_eq!(changes(documented, &edited), names(&[name]));
            assert_eq!(changes(&edited, documented), names(&[name]));
        }
        // A body edit is observable through the method's summary only.
        assert_eq!(
            changes(base, &base.replace("a + 1", "a + 2")),
            Changes::None
        );
        assert_eq!(
            changes(base, &base.replace("a + 1", "\"text\"")),
            names(&["read"])
        );
        assert_eq!(
            changes(base, &base.replace("read(a)", "read(a, b)")),
            names(&["read"])
        );
        assert_eq!(
            changes(base, &base.replace("def write", "def save")),
            names(&["save", "write"])
        );
        assert_eq!(
            changes(
                base,
                &base.replace("def write; end", "def write; end\n  def more; end")
            ),
            Changes::All
        );
        assert_eq!(
            changes(base, &base.replace("< Base", "< Other")),
            Changes::All
        );
        assert_eq!(
            changes(base, &format!("require \"./x\"\n{base}")),
            Changes::All
        );
    }
}
