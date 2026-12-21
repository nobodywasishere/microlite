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
