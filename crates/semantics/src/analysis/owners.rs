//! When resolving calls across many documents, most files in the program
//! cannot contribute a declaration for a particular receiver. Index their
//! owners once for the search, then intersect with each caller's own imports.
use super::{Ctx, Receiver, outcome::Memo};
use crate::index::Index;
use std::{
    borrow::Cow,
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
};

// Overload matching repeatedly resolves the same relative type names and
// ancestors. These are fixed for the lifetime of the current import graph.
#[derive(Default)]
pub(super) struct Names<'a> {
    pub program: Option<&'a crate::macros::Owners>,
    lookups: Cell<usize>,
    files: OnceCell<HashMap<&'a str, Vec<usize>>>,
    pub paths: Memo<(String, String, bool), String>,
    pub lineages: Memo<Receiver, Vec<Receiver>>,
    pub resolving: RefCell<Vec<Receiver>>,
}

// A file that both declares and reopens a type contributes only once.
// Positions are appended in require order for local queries.
fn record<'a, T: Copy + Eq>(owners: &mut HashMap<&'a str, Vec<T>>, index: &'a Index, file: T) {
    for key in index
        .constants
        .unordered_keys()
        .chain(index.methods.unordered_keys())
        .chain(index.fields.unordered_keys())
        .chain((!index.global_includes.is_empty()).then_some(""))
    {
        let files = owners.entry(key).or_default();
        if files.last() != Some(&file) {
            files.push(file);
        }
    }
}

#[derive(Default)]
pub struct Owners<'a>(HashMap<&'a str, Vec<&'a str>>);

impl<'a> Owners<'a> {
    pub fn collect(files: impl Iterator<Item = (&'a str, &'a Index)>) -> Self {
        let mut map = Self::default();
        for (uri, index) in files {
            record(&mut map.0, index, uri);
        }
        map
    }
}

pub(super) struct Visible<'a> {
    owners: &'a Owners<'a>,
    order: HashMap<&'a str, usize>,
}

impl<'a> Ctx<'a> {
    pub fn use_program(&mut self, program: &'a crate::macros::Live) {
        if program.matches(&self.program.files, self.program.target) {
            self.queries.names.program = Some(&program.owners);
        }
    }

    pub fn use_owners<'b: 'a>(&mut self, owners: impl FnOnce() -> &'b Owners<'b>) {
        if self.queries.names.program.is_some() {
            return;
        }
        self.visible = Some(Visible {
            owners: owners(),
            order: self
                .program
                .files
                .iter()
                .enumerate()
                .map(|(i, (path, _))| (*path, i))
                .collect(),
        });
    }

    /// Open receiver and override lookups read the spelling across every
    /// owner. Record that read before iteration, including on a memo hit or
    /// when no owner currently provides the method.
    pub(super) fn instance_methods_named<'b>(
        &'b self,
        name: &'b str,
    ) -> impl Iterator<Item = (&'a str, &'a crate::index::Declaration)> + 'b {
        self.depend_on_name(name);
        self.program.files.iter().flat_map(move |&(uri, index)| {
            index
                .instance_methods(name)
                .map(move |method| (uri, method))
        })
    }

    pub(super) fn contributing<'b>(
        &'b self,
        name: &str,
    ) -> impl Iterator<Item = &'b (&'a str, &'a Index)> + use<'a, 'b> {
        self.depend_on_owner(name);
        self.files_for_owner(name)
    }

    // Changing global includes invalidates all queries. Reading them
    // need not make a lookup depend on every top-level method or macro.
    pub(super) fn global_includes(&self) -> impl Iterator<Item = &'a str> {
        self.files_for_owner("")
            .flat_map(|(_, index)| index.global_includes.iter().map(String::as_str))
    }

    // Changes to type declarations invalidate all queries. This narrower
    // iterator cannot expose any members that require a separate read.
    pub(super) fn type_declarations<'b>(
        &'b self,
        name: &'b str,
    ) -> impl Iterator<Item = &'a crate::index::Declaration> + 'b {
        self.files_for_owner(name).flat_map(move |(_, file)| {
            file.constants
                .get(name)
                .into_iter()
                .flatten()
                .map(|&i| &file.declarations[i])
                .filter(|d| d.is_type())
        })
    }

    fn files_for_owner<'b>(
        &'b self,
        name: &str,
    ) -> impl Iterator<Item = &'b (&'a str, &'a Index)> + use<'a, 'b> {
        let subset: Option<Cow<'_, [usize]>> = if let Some(owners) = self.queries.names.program {
            Some(Cow::Borrowed(owners.files_for(name)))
        } else if let Some(visible) = &self.visible {
            let mut indices: Vec<_> = visible
                .owners
                .0
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|path| visible.order.get(path).copied())
                .collect();
            // Reopened classes and overloads must retain require order.
            indices.sort_unstable();
            Some(Cow::Owned(indices))
        } else if self.program.files.len() > 32 && self.queries.names.lookups.get() >= 24 {
            // Small scopes and simple queries are cheaper to scan. Once
            // inference keeps revisiting a large scope, index it once.
            let files = self.queries.names.files.get_or_init(|| {
                let mut owners = HashMap::<&str, Vec<usize>>::new();
                for (i, (_, index)) in self.program.files.iter().enumerate() {
                    record(&mut owners, index, i);
                }
                owners
            });
            Some(Cow::Borrowed(
                files.get(name).map(Vec::as_slice).unwrap_or_default(),
            ))
        } else {
            self.queries
                .names
                .lookups
                .set(self.queries.names.lookups.get() + 1);
            None
        };
        (0..subset
            .as_ref()
            .map_or(self.program.files.len(), |ids| ids.len()))
            .map(move |i| &self.program.files[subset.as_ref().map_or(i, |ids| ids[i])])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, target::DEFAULT_TARGET};

    #[test]
    fn repeated_alias_lookups_preserve_limits_and_shallower_lookups_can_retry() {
        use super::super::Reason;
        use microlite_types::Limits;
        let mut source = String::new();
        for i in 0..=Limits::ALIASES {
            source.push_str(&format!("alias Link{i} = Link{}\n", i + 1));
        }
        source.push_str("alias Maybe = String?\n");
        let doc = Document::new(&mut crate::parser(), source, 0);
        let index = Index::collect(&doc);
        let ctx = Ctx::new("main", &doc, vec![("main", &index)], &DEFAULT_TARGET);
        let deps = &ctx.queries.dependencies;
        for _ in 0..2 {
            let result = deps.capture(|| ctx.resolve_path("", "Link0", true));
            assert_eq!(result.reason, Some(Reason::Limit("ALIASES")));
        }
        let shallow = deps.capture(|| ctx.substitute(None, "", "Maybe", Limits::GENERIC_DEPTH - 1));
        assert_eq!(shallow.reason, Some(Reason::Limit("GENERIC_DEPTH")));
        let retried = deps.capture(|| ctx.substitute(None, "", "Maybe", 0));
        assert!(retried.is_complete());
        assert_eq!(retried.value.as_deref(), Some("String?"));
    }

    #[test]
    fn program_positions_require_the_same_import_order_and_target() {
        let mut parser = crate::parser();
        let doc = Document::new(&mut parser, String::from("class Box; end"), 0);
        let ty = Index::collect(&doc);
        let extra = Index::collect(&Document::new(
            &mut parser,
            "class Box\n def get; 1; end\nend\nclass Other; end".into(),
            0,
        ));
        let files = vec![("type", &ty), ("extra", &extra)];
        let mut other_target = DEFAULT_TARGET.clone();
        other_target.flags.push("preview".into());
        let program = crate::macros::Live::collect_with(
            &files,
            &DEFAULT_TARGET,
            None,
            (0..files.len()).rev().collect(),
        );
        for (scope, target, shared) in [
            (files.clone(), &DEFAULT_TARGET, true),
            (files.clone(), &other_target, false),
            (vec![files[1], files[0]], &DEFAULT_TARGET, false),
            (vec![files[0]], &DEFAULT_TARGET, false),
        ] {
            let mut a = Ctx::new("type", &doc, scope, target);
            a.use_program(&program);
            assert_eq!(a.queries.names.program.is_some(), shared);
            let expected: Vec<_> = a.program.files.iter().map(|f| f.0).collect();
            let methods = a.lookup(&a.paths.member("Box"), "get", true);
            assert_eq!(methods.len(), usize::from(expected.contains(&"extra")));
            assert_eq!(
                a.contributing("Box").map(|f| f.0).collect::<Vec<_>>(),
                expected
            );
            if shared {
                assert_eq!(
                    a.contributing("Other").map(|f| f.0).collect::<Vec<_>>(),
                    ["extra"]
                );
                assert_eq!(a.contributing("Absent").count(), 0);
            }
        }
    }

    #[test]
    fn repeated_lookups_preserve_order_and_keep_scopes_and_receivers_separate() {
        let mut parser = crate::parser();
        let mut index = |code: &str| Index::collect(&Document::new(&mut parser, code.into(), 0));
        let outer = index(
            r#"
            module Helpers
              def marker; end
            end
            class Box(T)
              include Helpers
              @value : T
              def put(value : T); end
              def self.marker; end
            end
            module A
              class Inner; end
            end
            module B
              class Inner; end
            end
            alias Other = Box
        "#,
        );
        let extra = index("class Box(T)\n def put(name : String, count : Int32); end\nend");
        let unrelated: Vec<_> = (0..40)
            .map(|i| (format!("file_{i}"), index(&format!("class Item{i}; end"))))
            .collect();
        let doc = Document::new(&mut parser, String::new(), 0);
        for order in [
            [("second", &extra), ("first", &outer)],
            [("first", &outer), ("second", &extra)],
        ] {
            let mut files = order.to_vec();
            files.extend(unrelated.iter().map(|(name, idx)| (name.as_str(), idx)));
            let a = Ctx::new("main", &doc, files, &DEFAULT_TARGET);
            let recv = a.paths.member("Box(Int32)");
            let targets = || {
                a.lookup(&recv, "put", true)
                    .into_iter()
                    .map(|(uri, _)| uri)
                    .collect::<Vec<_>>()
            };
            assert_eq!(targets(), order.map(|(uri, _)| uri));
            for _ in 0..32 {
                assert_eq!(a.resolve_path("A", "Inner", false), "A::Inner");
                assert_eq!(a.resolve_path("B", "Inner", false), "B::Inner");
                assert_eq!(a.resolve_path("", "Other", false), "Other");
                assert_eq!(a.resolve_path("", "Other", true), "Box");
                assert_eq!(a.lookup(&recv, "marker", true)[0].1.owner(), "Helpers");
                assert_eq!(
                    a.lookup(&a.paths.member("Box.class"), "marker", true)[0]
                        .1
                        .owner(),
                    "Box"
                );
            }
            assert!(a.queries.names.files.get().is_some());
            assert_eq!(targets(), order.map(|(uri, _)| uri));
            assert_eq!(a.field_type(&recv, "@value").unwrap().name, "Int32");
            assert_eq!(
                a.field_type(&a.paths.member("Box(String)"), "@value")
                    .unwrap()
                    .name,
                "String"
            );
            assert_eq!(a.contributing("Box").count(), 2);
            assert_eq!(a.contributing("NotImported").count(), 0);
        }
    }
}
