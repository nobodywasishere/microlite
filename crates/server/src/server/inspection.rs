//! Read-only native queries against the prepared program.
use super::*;
use crate::index::Declaration;

fn location(uri: &str, d: &Declaration) -> Value {
    json!({"uri":uri,"range":d.selection.json()})
}

impl Server {
    pub fn macro_origin(&self, target: &Value) -> Option<Value> {
        let uri = target["uri"].as_str()?;
        let index = self.index(uri)?;
        let generated = index
            .declarations
            .iter()
            .find(|d| d.generated && d.kind == 6 && d.selection.json() == target["range"])?;
        let site =
            self.base_index(uri)?.1.sites.iter().find(|s| {
                s.anchor == generated.selection && s.name.is_some() && s.hook.is_none()
            })?;
        let parsed;
        let doc = if let Some(file) = self.open.get(uri) {
            &file.doc
        } else {
            parsed = Document::new(&mut crate::parser(), self.source(uri)?.into(), 0);
            &parsed
        };
        let ctx = self.analysis(uri, doc);
        let byte = doc.byte_offset(site.anchor.start)?;
        let node = ctx.token(byte)?;
        let targets = ctx.navigation_targets(node, byte);
        let [(path, d)] = targets.as_slice() else {
            return None;
        };
        d.macro_scope.as_ref()?;
        Some(location(path, d))
    }
}

impl Server {
    pub fn program_status(&self, uri: &str, check_membership: bool) -> Value {
        let Some(project) = Project::find(&self.projects, uri) else {
            return Value::Null;
        };
        let mut result = json!({"entrypoints":project.program().entries,
            "discovery":project.discovers_library()});
        if check_membership {
            let mut graphs = SearchGraphs::default();
            self.program_files(uri, false, &mut graphs);
            let root = graphs
                .roots
                .iter()
                .find(|(_, files)| files.iter().any(|(path, _)| *path == uri));
            if let Some(((_, path), _)) = root {
                result["program_root"] = json!(path);
                result["connected"] = json!(true);
            } else if !graphs.roots.is_empty() && !graphs.incomplete {
                result["connected"] = json!(false);
            }
            result["graph_incomplete"] = json!(graphs.incomplete);
        }
        result
    }
}
