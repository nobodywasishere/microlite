//! Select require roots for the active program and serialize editor responses.
use super::{AnalysisHost, Document, DocumentExt, Project};
use crate::requires::{Completion, Files, Resolver};
use serde_json::{Value, json};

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

    pub(super) fn require_links(&self, uri: &str, doc: &Document) -> Value {
        let resolver = self.resolver(uri, Project::find(&self.programs.projects, uri));
        Value::Array(
            resolver
                .links(doc)
                .into_iter()
                .map(|(range, target)| {
                    json!({
                        "range":doc.edit_range(range.start, range.end),
                        "target":target
                    })
                })
                .collect(),
        )
    }

    pub(super) fn require_completion(
        &self,
        uri: &str,
        doc: &Document,
        byte: usize,
    ) -> Option<Value> {
        let resolver = self.resolver(uri, Project::find(&self.programs.projects, uri));
        let Completion {
            range,
            closed,
            labels,
        } = resolver.completion(doc, byte)?;
        let range = doc.edit_range(range.start, range.end);
        Some(Value::Array(
            labels
                .into_iter()
                .map(|label| {
                    let insert = if closed {
                        label.clone()
                    } else {
                        format!("{label}\"")
                    };
                    json!({"label":label,"kind":17,"textEdit":{"newText":insert,"range":range}})
                })
                .collect(),
        ))
    }
}
