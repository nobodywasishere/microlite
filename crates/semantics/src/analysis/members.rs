//! Visibility and intersection of methods across possible receiver types.
use super::{Analysis, Declaration, Node, Receiver, hide_overridden_predicates};

impl<'a> Analysis<'a> {
    pub fn namespace(&self, node: Node, name: &str) -> String {
        self.resolve_path(&self.owner(node), name, true)
    }

    pub fn visible_members(&self, obj: Node, recv: &Receiver) -> Vec<(&str, &Declaration)> {
        let public = |r: &Receiver| {
            self.methods(r)
                .filter(|(_, d)| obj.kind() == "self" || self.accessible(obj, d))
        };
        let mut arms = recv
            .alternatives(&self.paths)
            .unwrap_or_else(|| vec![recv.clone()])
            .into_iter();
        let Some(first) = arms.next() else {
            return vec![];
        };
        let mut methods: Vec<_> = public(&first).collect();
        for arm in arms {
            let names: std::collections::BTreeSet<_> = public(&arm).map(|(_, d)| &d.name).collect();
            methods.retain(|(_, d)| names.contains(&d.name));
        }
        hide_overridden_predicates(&mut methods);

        methods
    }

    pub fn constructor(&self, obj: Node, recv: &Receiver) -> Option<&Declaration> {
        if self.methods(recv).any(|(_, d)| d.name == "new") {
            return None;
        }
        self.lookup(recv, "new", true)
            .into_iter()
            .find(|(_, d)| self.accessible(obj, d))
            .map(|(_, d)| d)
    }

    pub fn implicit_members(
        &self,
        recv: &Receiver,
        prefix: &str,
        in_macro: bool,
    ) -> Vec<&Declaration> {
        let mut result = Vec::new();
        for (scope, macros_only) in self.implicit_scopes(recv) {
            let mut items = self
                .owner_methods(scope.name, scope.class, !recv.class)
                .filter(|(_, d)| {
                    d.name.starts_with(prefix)
                        && ((!macros_only && !in_macro) || d.macro_scope.is_some())
                })
                .collect::<Vec<_>>();
            items.sort_by_key(|(_, d)| d.macro_scope.is_none());
            result.extend(items.into_iter().map(|(_, d)| d));
        }
        result
    }
}
