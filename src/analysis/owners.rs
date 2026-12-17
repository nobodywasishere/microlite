//! When resolving calls across many documents, most files in the program
//! cannot contribute a declaration for a particular receiver. Index their
//! owners once for the search, then intersect with each caller's own imports.
use super::Analysis;
use crate::{index::Index, server::Server};
use std::{
    borrow::Cow,
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
};

// Overload matching repeatedly resolves the same relative type names and
// ancestors. These are fixed for the lifetime of the current import graph.
#[derive(Default)]
pub(super) struct Names<'a> {
    lookups: Cell<usize>,
    files: OnceCell<HashMap<&'a str, Vec<usize>>>,
    pub paths: RefCell<HashMap<(String, String, bool), String>>,
    pub lineages: RefCell<HashMap<(String, bool), Vec<String>>>,
}

// A file that both declares and reopens a type contributes only once.
// Positions are appended in require order for local queries.
fn record<'a, T: Copy + Eq>(owners: &mut HashMap<&'a str, Vec<T>>, index: &'a Index, file: T) {
    for key in index
        .constants
        .keys()
        .chain(index.methods.keys())
        .chain(index.fields.keys())
    {
        let files = owners.entry(key).or_default();
        if files.last() != Some(&file) {
            files.push(file);
        }
    }
}

#[derive(Default)]
pub(super) struct Owners<'a>(HashMap<&'a str, Vec<&'a str>>);

impl<'a> Owners<'a> {
    pub(super) fn collect(server: &'a Server) -> Self {
        let mut map = Self::default();
        for uri in server
            .disk
            .keys()
            .filter(|uri| !server.open.contains_key(*uri))
            .chain(server.open.keys())
        {
            record(&mut map.0, server.index(uri).unwrap(), uri);
        }
        map
    }
}

pub(super) struct Visible<'a> {
    owners: &'a Owners<'a>,
    order: HashMap<&'a str, usize>,
}

impl<'a> Analysis<'a> {
    pub(super) fn use_owners(&mut self, owners: &'a Owners<'a>) {
        self.visible = Some(Visible {
            owners,
            order: self
                .files
                .iter()
                .enumerate()
                .map(|(i, (path, _))| (*path, i))
                .collect(),
        });
    }

    pub(super) fn contributing<'b>(
        &'b self,
        name: &str,
    ) -> impl Iterator<Item = &'b (&'a str, &'a Index)> + use<'a, 'b> {
        let subset: Option<Cow<'_, [usize]>> = if let Some(visible) = &self.visible {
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
        } else if self.files.len() > 32 && self.names.lookups.get() >= 24 {
            // Small scopes and simple queries are cheaper to scan. Once
            // inference keeps revisiting a large scope, index it once.
            let files = self.names.files.get_or_init(|| {
                let mut owners = HashMap::<&str, Vec<usize>>::new();
                for (i, (_, index)) in self.files.iter().enumerate() {
                    record(&mut owners, index, i);
                }
                owners
            });
            Some(Cow::Borrowed(
                files.get(name).map(Vec::as_slice).unwrap_or_default(),
            ))
        } else {
            self.names.lookups.set(self.names.lookups.get() + 1);
            None
        };
        (0..subset.as_ref().map_or(self.files.len(), |ids| ids.len()))
            .map(move |i| &self.files[subset.as_ref().map_or(i, |ids| ids[i])])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::Receiver, document::Document, project::DEFAULT_TARGET};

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
            let a = Analysis::new("main", &doc, files, &DEFAULT_TARGET);
            let recv = Receiver::from_member("Box(Int32)");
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
                assert_eq!(a.lookup(&recv, "marker", true)[0].1.owner, "Helpers");
                assert_eq!(
                    a.lookup(&Receiver::from_member("Box.class"), "marker", true)[0]
                        .1
                        .owner,
                    "Box"
                );
            }
            assert!(a.names.files.get().is_some());
            assert_eq!(targets(), order.map(|(uri, _)| uri));
            assert_eq!(a.field_type(&recv, "@value").unwrap().name, "Int32");
            assert_eq!(
                a.field_type(&Receiver::from_member("Box(String)"), "@value")
                    .unwrap()
                    .name,
                "String"
            );
            assert_eq!(a.contributing("Box").count(), 2);
            assert_eq!(a.contributing("NotImported").count(), 0);
        }
    }
}
