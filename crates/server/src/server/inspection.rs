//! Read-only native queries against the prepared program.
mod related;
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

fn identity(d: &Declaration) -> String {
    if d.callable() && !d.owner().is_empty() {
        format!(
            "{}{}{}",
            d.owner(),
            if d.class_method { "." } else { "#" },
            d.name
        )
    } else {
        d.qualified()
    }
}

fn describe(uri: &str, index: &Index, d: &Declaration) -> Value {
    let backing = d.generated
        && d.kind == 6
        && !d.class_method
        && index.declarations.iter().any(|f| {
            f.kind == 8 && f.selection == d.selection && f.name.strip_prefix('@') == Some(&d.name)
        });
    let kind = match d.kind {
        _ if backing => "getter",
        _ if d.macro_scope.is_some() => "macro",
        6 | 12 => "method",
        8 => "field",
        14 => "constant",
        2 => "module",
        5 => "class",
        23 => "struct",
        10 => "enum",
        _ => "declaration",
    };
    let declared = if backing {
        index
            .declarations
            .iter()
            .any(|f| f.selection == d.selection && f.field_restriction)
    } else if d.kind == 8 {
        d.field_restriction
    } else {
        d.callable() && d.return_slot.is_none()
    };
    let ty = match &d.ty {
        Some(crate::index::Summary::Named(ty)) => Some(ty.as_str()),
        _ => None,
    };
    json!({"symbol":identity(d),"name":d.name,"owner":d.owner(),"kind":kind,"declared":declared,
        "signature":d.signature,"documentation":d.documentation,"type":ty,"generated":d.generated,"location":location(uri,d)})
}

impl Server {
    pub fn symbol_candidates(&mut self, file: Option<&str>, name: &str) -> Vec<Value> {
        if let Some(uri) = file {
            let _ = self.prepare_live(uri);
        }
        let name = name.trim_start_matches("::");
        let short = name.rsplit(['#', '.', ':']).next().unwrap_or(name);
        let mut found = vec![];
        for (uri, index) in self.workspace_indices() {
            if file.is_some_and(|path| path != uri) {
                continue;
            }
            for d in &index.declarations {
                if d.name == short && (name == short || identity(d) == name) {
                    found.push(describe(uri, index, d));
                }
            }
        }
        found
    }

    pub fn valid_position(&self, uri: &str, pos: &Value) -> bool {
        self.open.get(uri).is_some_and(|f| {
            f.doc
                .offset(pos)
                .is_some_and(|b| f.doc.edit_range(b, b)["start"] == *pos)
        })
    }

    pub fn inspect_at(&self, uri: &str, pos: &Value, definitions: &[Value]) -> Value {
        let Some(doc) = self.open.get(uri).map(|f| &f.doc) else {
            return json!({"status":"unavailable"});
        };
        let Some(byte) = doc
            .offset(pos)
            .filter(|&b| doc.edit_range(b, b)["start"] == *pos)
        else {
            return json!({"status":"invalid_position"});
        };
        let ctx = self.analysis(uri, doc);
        let Some(node) = ctx.token(byte).filter(|n| {
            n.start_byte() <= byte && byte <= n.end_byte() && n.named_child_count() == 0
        }) else {
            return json!({"status":"imprecise_position"});
        };
        let name = doc.source(node);
        let local = location_at(uri, doc.range(node));
        let target = definitions.first().unwrap_or(&local);
        let mut info = self
            .declaration_at(target, name)
            .unwrap_or_else(|| json!({"symbol":name}));
        if let Some((ty, _)) = ctx.type_at(byte)
            && info["kind"] != "getter"
        {
            info["type"] = json!(crate::types::unions::compact(ty));
        }
        info
    }

    fn declaration_at(&self, target: &Value, name: &str) -> Option<Value> {
        let uri = target["uri"].as_str()?;
        let index = self.index(uri)?;
        let d = index.declarations.iter().find(|d| {
            (d.name == name || (name == "new" && d.name == "initialize"))
                && d.selection.json() == target["range"]
        })?;
        Some(describe(uri, index, d))
    }
}

fn location_at(uri: &str, range: Value) -> Value {
    json!({"uri":uri,"range":range})
}
