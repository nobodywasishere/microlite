//! When resolving calls across many documents, most files in the program
//! cannot contribute a declaration for a particular receiver. Index their
//! owners once for the search, then intersect with each caller's own imports.
use super::Analysis;
use crate::{index::Index, server::Server};
use std::collections::HashMap;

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
            let index = server.index(uri).unwrap();
            for key in index
                .constants
                .keys()
                .chain(index.methods.keys())
                .chain(index.fields.keys())
            {
                let paths = map.0.entry(key).or_default();
                if paths.last().copied() != Some(uri) {
                    paths.push(uri);
                }
            }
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
        let subset = self.visible.as_ref().map(|visible| {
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
            indices
        });
        (0..subset.as_ref().map_or(self.files.len(), Vec::len))
            .map(move |i| &self.files[subset.as_ref().map_or(i, |ids| ids[i])])
    }
}
