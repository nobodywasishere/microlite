//! Visibility and intersection of methods across possible receiver types.
use super::{Ctx, Declaration, Node, Receiver, hide_overridden_enum_methods};

impl<'a> Ctx<'a> {
    pub fn namespace(&self, node: Node, name: &str) -> String {
        self.resolve_path(&self.owner(node), name, true)
    }

    pub fn object_members(
        &self,
        obj: Node,
        include: impl Fn(&str, &Declaration) -> bool,
    ) -> Vec<(&str, &Declaration)> {
        self.visible_members(obj, &self.paths.instance("Object"), |uri, d| {
            !d.private && !d.protected && d.name != "initialize" && include(uri, d)
        })
    }

    pub fn visible_members(
        &self,
        obj: Node,
        recv: &Receiver,
        include: impl Fn(&str, &Declaration) -> bool,
    ) -> Vec<(&str, &Declaration)> {
        let public = |r: &Receiver| {
            self.methods(r).filter(|(uri, d)| {
                include(uri, d) && (obj.kind() == "self" || self.accessible(obj, d))
            })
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
        hide_overridden_enum_methods(&mut methods);

        methods
    }

    pub fn constructor(
        &self,
        obj: Node,
        recv: &Receiver,
        include: impl Fn(&str, &Declaration) -> bool,
    ) -> Option<&Declaration> {
        if self
            .methods(recv)
            .any(|(uri, d)| d.name == "new" && include(uri, d))
        {
            return None;
        }
        self.lookup(recv, "new", true)
            .into_iter()
            .find(|(uri, d)| include(uri, d) && self.accessible(obj, d))
            .map(|(_, d)| d)
    }

    pub fn implicit_members(
        &self,
        recv: &Receiver,
        prefix: &str,
        in_macro: bool,
        include: impl Fn(&str, &Declaration) -> bool,
    ) -> Vec<&Declaration> {
        let mut result = Vec::new();
        let mut scopes = self.implicit_scopes(recv);
        if !recv.name.is_empty() {
            scopes.extend(self.implicit_scopes(&self.paths.instance("")));
        }
        for (scope, macros_only) in scopes {
            // Direct top-level declarations are added in source order by the IDE.
            if scope.name.is_empty() {
                continue;
            }
            let mut items = self
                .owner_methods(scope.name, scope.class, !recv.class)
                .filter(|(uri, d)| {
                    d.name.starts_with(prefix)
                        && include(uri, d)
                        && ((!macros_only && !in_macro) || d.macro_scope.is_some())
                })
                .collect::<Vec<_>>();
            items.sort_by_key(|(_, d)| d.macro_scope.is_none());
            result.extend(items.into_iter().map(|(_, d)| d));
        }
        result
    }
}
