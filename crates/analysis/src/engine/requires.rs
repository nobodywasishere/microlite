//! Select require roots for the active program.
use super::{AnalysisHost, Document, Project};
use crate::requires::{Completion, Files, Resolver};
use microlite_syntax::{document::Position, ecr::Format};

impl Files for AnalysisHost {
    fn contains(&self, uri: &str) -> bool {
        self.index(uri).is_some()
    }

    fn under<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a str> {
        self.workspace
            .disk
            .range(prefix.to_owned()..)
            .map(|(k, _)| k)
            .take_while(move |k| k.starts_with(prefix))
            .chain(
                self.workspace
                    .open
                    .range(prefix.to_owned()..)
                    .map(|(k, _)| k)
                    .take_while(move |k| k.starts_with(prefix)),
            )
            .map(String::as_str)
    }
}

impl AnalysisHost {
    fn resolver<'a>(&'a self, uri: &'a str, project: Option<&'a Project>) -> Resolver<'a, Self> {
        let target = project.map_or(&self.programs.default_target, |p| &p.program().target);
        Resolver {
            files: self,
            uri,
            workspace: project.map(|p| p.root.as_str()),
            sdk: self.workspace.stdlib_root.as_deref(),
            libc_target: target.libc_target.as_deref(),
        }
    }

    pub(super) fn project_imports(
        &self,
        uri: &str,
        path: &str,
        project: Option<&Project>,
    ) -> Vec<String> {
        self.resolver(uri, project).resolve(path)
    }

    pub(crate) fn imports(&self, uri: &str, path: &str) -> Vec<String> {
        self.resolver(uri, Project::find(&self.programs.projects, uri))
            .imports(path)
    }

    pub fn require_links(&self, uri: &str, doc: &Document) -> Vec<(crate::document::Span, String)> {
        self.resolver(uri, Project::find(&self.programs.projects, uri))
            .links(doc)
            .into_iter()
            .map(|(range, target)| (doc.byte_span(range.start, range.end), target))
            .collect()
    }

    // Partial paths are relative to the registered template directory, which
    // always contains the template that uses them. The nearest match wins.
    pub(super) fn partial_target(&self, uri: &str, doc: &Document, byte: usize) -> Option<String> {
        if doc.format() != Format::Jbuilder {
            return None;
        }
        let path = crate::index::templates::partial_at(doc, byte)?;
        let path = path.strip_suffix(".jbuilder").unwrap_or(path);
        let root = Project::find(&self.programs.projects, uri).map_or("", |p| p.root.as_str());
        uri.rmatch_indices('/')
            .map(|(i, _)| &uri[..=i])
            .take_while(|dir| dir.starts_with(root))
            .flat_map(|dir| {
                crate::requires::spellings(path).map(move |path| format!("{dir}{path}.jbuilder"))
            })
            .find(|key| self.contains(key))
    }

    /// Generated members only know their macro call, and other queries rely on
    /// that position to identify them. For presentation, read the call again
    /// to find the statement that names the member.
    pub fn name_locations(
        &self,
        uri: &str,
        cursor: Position,
        locations: &mut [microlite_ide::Location],
    ) {
        let Some(open) = self.workspace.open.get(uri) else {
            return;
        };
        let Some(byte) = open.doc.byte_offset(cursor) else {
            return;
        };
        let root = open.doc.tree.root_node();
        let identifier = |at: usize| {
            root.named_descendant_for_byte_range(at, at)
                .filter(|n| n.kind() == "identifier")
        };
        let Some(token) = identifier(byte).or_else(|| identifier(byte.checked_sub(1)?)) else {
            return;
        };
        let name = open.doc.source(token);
        for location in locations {
            let generated = self.indexed(&location.uri).is_some_and(|(_, index)| {
                index.declarations.iter().any(|d| {
                    d.generated
                        && d.callable()
                        && d.selection == location.range
                        && d.name.trim_end_matches('=') == name
                })
            });
            if !generated {
                continue;
            }
            let mut found = None;
            self.snapshot()
                .with_caller(&location.uri, self.target(uri), |doc| {
                    found = microlite_ide::generated_name(doc, location.range, name);
                });
            if let Some(span) = found {
                location.range = span;
            }
        }
    }

    pub(super) fn require_completion(
        &self,
        uri: &str,
        doc: &Document,
        byte: usize,
    ) -> Option<Vec<(String, crate::document::TextEdit)>> {
        let resolver = self.resolver(uri, Project::find(&self.programs.projects, uri));
        let Completion {
            range,
            closed,
            labels,
        } = resolver.completion(doc, byte)?;
        let span = doc.byte_span(range.start, range.end);
        Some(
            labels
                .into_iter()
                .map(|label| {
                    let text = if closed {
                        label.clone()
                    } else {
                        format!("{label}\"")
                    };
                    (label, crate::document::TextEdit { span, text })
                })
                .collect(),
        )
    }
}
