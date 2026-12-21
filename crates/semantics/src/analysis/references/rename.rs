//! Guarded rename. A reference result may be partial. An edit must have
//! one editable declaration and one unambiguous answer at every affected use.
use super::{Ctx, Location, Symbol, in_text, named_key};
use crate::{
    analysis::constant,
    index::{Declaration, Index},
    syntax::ancestors,
    types::Receiver,
};
use microlite_index::DeclarationKind;

pub type Checked<T> = Result<T, &'static str>;
pub const AMBIGUOUS: &str = "Rename requires one unambiguous workspace declaration";
const CONFLICT: &str = "The new name may hide or conflict with an existing binding";
const INCOMPLETE: &str = "Cannot safely rename while a possible reference is unresolved";
const RESERVED: &str = "abstract alias alignof annotation as as? asm begin break case class def do else elsif end ensure enum extend false for fun if in include instance_alignof instance_sizeof is_a? lib macro module next nil nil? of offsetof out pointerof private protected require rescue responds_to? return select self sizeof struct super then true type typeof uninitialized union unless until verbatim when while with yield _ __FILE__ __DIR__ __LINE__ __END_LINE__ previous_def";

pub fn valid(name: &str, is_constant: bool, method: bool) -> bool {
    let stem = if method {
        name.strip_suffix(['?', '!']).unwrap_or(name)
    } else {
        name
    };
    !RESERVED.split_whitespace().any(|s| s == name)
        && (!method || !matches!(name, "new" | "initialize" | "method_missing" | "finalize"))
        && stem.chars().next().is_some_and(|c| {
            if is_constant {
                c.is_uppercase()
            } else {
                c == '_' || c.is_lowercase() || (c >= '\u{a0}' && !c.is_uppercase())
            }
        })
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || (c >= '\u{a0}' && !c.is_whitespace()))
}

impl Ctx<'_> {
    pub fn local_replacement(
        &self,
        symbol: &Symbol,
        target: &Location,
        name: Option<&str>,
    ) -> Checked<Option<String>> {
        let node = self
            .token(self.doc.byte_offset(target.range.start).ok_or(AMBIGUOUS)?)
            .ok_or(AMBIGUOUS)?;
        if let Some(param) = node.parent()
            && param.kind() == "param"
            && param
                .parent()
                .and_then(|list| list.parent())
                .is_some_and(|n| matches!(n.kind(), "method_def" | "macro_def"))
            && param.child_by_field_name("extern_name").is_none()
            && let Some(new) = name
        {
            // Keep Crystal's external named-argument label stable.
            return Ok(Some(format!("{} {new}", symbol.name)));
        }

        Ok(None)
    }

    // A rename must never split a reopened type, an overload or an
    // override. In particular, a super call has no literal name to edit,
    // and compound assignment invokes both the getter and its writer.
    pub fn check_declarations<'a>(
        &self,
        target: &Declaration,
        new: Option<&str>,
        others: impl Iterator<Item = (&'a str, &'a Index)>,
        scope_for: impl Fn(&'a str) -> Option<Ctx<'a>>,
    ) -> Checked<bool> {
        let is_type = constant(target);
        if target.generated
            || (!is_type && target.kind != DeclarationKind::Method)
            || target.kind == DeclarationKind::EnumMember
        {
            return Err("Cannot rename a generated or special declaration");
        }
        fn base(d: &Declaration) -> &str {
            let name = d.name.rsplit("::").next().unwrap();
            name.strip_suffix('=').unwrap_or(name)
        }
        let old = base(target);
        let relevant = |d: &Declaration| {
            let name = base(d);
            (name == old || Some(name) == new) && !std::ptr::eq(d, target) && constant(d) == is_type
        };
        let check = |scope: &Ctx<'_>, d: &Declaration| {
            let inherits = |child: &Declaration, parent: &Declaration| {
                scope
                    .method_scopes(&Receiver {
                        name: scope.paths.typed(child.owner()),
                        class: child.class_method,
                    })
                    .iter()
                    .any(|owner| owner.name == parent.owner() && owner.class == parent.class_method)
            };
            let related = if is_type {
                d.qualified() == target.qualified()
            } else {
                inherits(target, d) || inherits(d, target)
            };
            if base(d) == old {
                if related {
                    return Err(AMBIGUOUS);
                }
            } else if is_type || related {
                return Err(CONFLICT);
            }
            Ok(())
        };
        for (_, d) in self.declarations().filter(|(_, d)| relevant(d)) {
            check(self, d)?;
        }

        // A library cannot see all programs that require it. Only inspect
        // additional import graphs when an indexed declaration might clash.
        for (uri, index) in others {
            let mut candidates = index.declarations.iter().filter(|d| relevant(d)).peekable();
            if candidates.peek().is_none() {
                continue;
            }
            if let Some(scope) = scope_for(uri) {
                for d in candidates {
                    check(&scope, d)?;
                }
            }
        }
        Ok(is_type)
    }

    pub fn check_predicates(&self, old: &str, new: &str) -> Checked<()> {
        for (byte, _) in self.doc.text.match_indices("responds_to?") {
            let Some(call) = self.token(byte).and_then(|n| n.parent()) else {
                continue;
            };
            if call.kind() == "call"
                && let Some(args) = call.child_by_field_name("arguments")
                && let Some(arg) = args.named_child(0)
                && arg.kind() == "symbol"
            {
                let name = self
                    .doc
                    .source(arg)
                    .trim_start_matches(':')
                    .trim_matches('"');
                if name == old || name == new {
                    return Err("Rename may change the result of responds_to?");
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_use(
        &self,
        selected: &Symbol,
        found: &Symbol,
        byte: usize,
        new: &str,
        checked_scope: &mut Option<usize>,
    ) -> Checked<()> {
        if found.targets.is_empty() && !selected.local {
            return Err(INCOMPLETE);
        }
        if !found.targets.iter().any(|t| selected.targets.contains(t)) {
            return Ok(());
        }
        if found.targets != selected.targets
            || self.hosts.len() > 1
            || self.hosts.iter().any(|s| s.partial)
        {
            return Err(AMBIGUOUS);
        }
        if self.doc.tree.root_node().has_error() || !self.doc.recovered_dots.is_empty() {
            return Err(INCOMPLETE);
        }
        let node = self.token(byte).ok_or(INCOMPLETE)?;
        if selected.local {
            let scope = ancestors(node)
                .find(|n| matches!(n.kind(), "method_def" | "macro_def"))
                .unwrap_or(self.doc.tree.root_node());
            // The binding checks above are per occurrence. A collision
            // anywhere in this scope rules out the same edit at every use.
            if checked_scope.replace(scope.id()) == Some(scope.id()) {
                return Ok(());
            }
            for (at, _) in self.doc.source(scope).match_indices(new) {
                if let Some(id) = self.token(scope.start_byte() + at)
                    && id.kind() == "identifier"
                    && self.doc.source(id) == new
                    && !in_text(id)
                    && !named_key(id)
                    && !id.parent().is_some_and(|p| {
                        p.child_by_field_name("receiver").is_some()
                            && p.child_by_field_name("method") == Some(id)
                    })
                {
                    return Err(CONFLICT);
                }
            }
        } else if node.kind() == "identifier" {
            let call = node
                .parent()
                .filter(|p| p.child_by_field_name("method") == Some(node))
                .unwrap_or(node);
            if let Some((recv, _, external)) = self.dispatch(call, 0) {
                if recv.name.has_unknown_arm() {
                    return Err(INCOMPLETE);
                }
                if !self.lookup(&recv, new, external).is_empty() {
                    return Err(CONFLICT);
                }
            }
            if call.child_by_field_name("receiver").is_none() && self.binding(node, new).is_some() {
                return Err(CONFLICT);
            }
        }
        Ok(())
    }
}
