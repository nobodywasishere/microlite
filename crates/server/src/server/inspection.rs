//! Read-only native queries against the prepared program.
mod calls;
mod related;
use super::*;
use crate::{analysis::Location, document::Position, index::Declaration};
use serde::Serialize;

#[derive(Serialize)]
pub struct SymbolInfo {
    pub symbol: String,
    #[serde(flatten)]
    pub declaration: Option<SymbolDeclaration>,
    #[serde(rename = "type")]
    pub ty: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub approximate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub specialization: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incomplete_reason: Option<crate::analysis::Reason>,
}

#[derive(Serialize)]
pub struct SymbolDeclaration {
    pub name: String,
    pub owner: String,
    pub kind: SymbolKind,
    pub callable: bool,
    pub backing_field: Option<String>,
    pub declared: bool,
    pub generated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macro_origin: Option<crate::index::MacroOrigin>,
    pub signature: String,
    pub documentation: Option<String>,
    pub location: Location,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectionError {
    Unavailable,
    InvalidPosition,
    ImprecisePosition,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SymbolKind {
    Getter,
    Setter,
    Macro,
    Method,
    Field,
    Constant,
    Alias,
    Lib,
    Module,
    Class,
    Struct,
    Enum,
    Declaration,
}

fn location(uri: &str, d: &Declaration) -> Value {
    json!({"uri":uri,"range":d.selection.json()})
}

impl Server {
    pub fn macro_origin(&self, target: &Value) -> Option<Value> {
        let at = Location::new(
            target["uri"].as_str()?,
            serde_json::from_value(target["range"].clone()).ok()?,
        );
        self.origin_at(&at).map(|loc| json!(loc))
    }

    pub fn origin_at(&self, target: &Location) -> Option<Location> {
        let uri = target.uri.as_str();
        let index = self.index(uri)?;
        let generated = index
            .declarations
            .iter()
            .find(|d| d.generated && d.kind == 6 && d.selection == target.range)?;
        let site =
            self.base_index(uri)?.1.sites.iter().find(|s| {
                s.anchor == generated.selection && s.name.is_some() && s.hook.is_none()
            })?;
        let parsed;
        let doc = if let Some(file) = self.workspace.open.get(uri) {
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
        Some(Location::new(*path, d.selection))
    }
}

impl Server {
    pub fn program_status(&self, uri: &str, check_membership: bool) -> Value {
        let Some(project) = Project::find(&self.programs.projects, uri) else {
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

fn describe(uri: &str, d: &Declaration) -> SymbolInfo {
    let kind = match d.kind {
        _ if d.instance_accessor && d.name.ends_with('=') => SymbolKind::Setter,
        _ if d.instance_accessor => SymbolKind::Getter,
        _ if d.macro_scope.is_some() => SymbolKind::Macro,
        6 | 12 => SymbolKind::Method,
        8 => SymbolKind::Field,
        14 => SymbolKind::Constant,
        _ if d.is_alias() => SymbolKind::Alias,
        _ if d.is_lib() => SymbolKind::Lib,
        2 => SymbolKind::Module,
        5 => SymbolKind::Class,
        23 => SymbolKind::Struct,
        10 => SymbolKind::Enum,
        _ => SymbolKind::Declaration,
    };
    let declared = if d.instance_accessor || d.kind == 8 {
        d.field_restriction
    } else {
        d.callable() && d.return_slot.is_none()
    };
    let ty = match &d.ty {
        Some(crate::index::Summary::Named(ty)) => Some(ty.as_str()),
        _ => None,
    };
    SymbolInfo {
        symbol: identity(d),
        declaration: Some(SymbolDeclaration {
            callable: d.callable() && d.macro_scope.is_none(),
            backing_field: d.backing_field(),
            name: d.name.clone(),
            owner: d.owner().into(),
            kind,
            declared,
            signature: d.signature.clone(),
            documentation: d.documentation.clone(),
            generated: d.generated,
            macro_origin: d.macro_origin,
            location: Location::new(uri, d.selection),
        }),
        ty: ty.map(str::to_owned),
        approximate: false,
        specialization: None,
        incomplete_reason: None,
    }
}

impl Server {
    pub fn symbol_candidates(&mut self, file: Option<&str>, name: &str) -> Vec<Value> {
        self.find_symbols(file, name)
            .into_iter()
            .map(|s| json!(s))
            .collect()
    }

    pub fn find_symbols(&mut self, file: Option<&str>, name: &str) -> Vec<SymbolInfo> {
        let name = name.trim_start_matches("::");
        // A qualified lookup can be the first request in a session. Prepare
        // the owner's program before looking for expanded declarations.
        let focus = file.map(str::to_owned).or_else(|| {
            let (owner, _) = name.rsplit_once(['#', '.'])?;
            self.workspace_indices()
                .find(|(_, index)| index.constants.contains_key(owner))
                .map(|(uri, _)| uri.to_owned())
        });
        if let Some(uri) = focus {
            let _ = self.prepare_live(&uri);
        }
        let short = name.rsplit(['#', '.', ':']).next().unwrap_or(name);
        let mut found = vec![];
        for (uri, index) in self.workspace_indices() {
            if file.is_some_and(|path| path != uri) {
                continue;
            }
            for d in &index.declarations {
                if d.name.rsplit("::").next() == Some(short)
                    && (name == short || identity(d) == name)
                {
                    found.push(describe(uri, d));
                }
            }
        }
        found
    }

    pub fn valid_position(&self, uri: &str, pos: &Value) -> bool {
        self.workspace.open.get(uri).is_some_and(|f| {
            f.doc
                .offset(pos)
                .is_some_and(|b| f.doc.edit_range(b, b)["start"] == *pos)
        })
    }

    pub fn inspect_at(&self, uri: &str, pos: &Value, definitions: &[Value]) -> Value {
        let Some(pos) = protocol::position(pos) else {
            return json!({"status":"invalid_position"});
        };
        let target = definitions.first().and_then(|loc| {
            Some(Location::new(
                loc["uri"].as_str()?,
                serde_json::from_value(loc["range"].clone()).ok()?,
            ))
        });
        match self.inspect_symbol(uri, pos, target.as_ref()) {
            Ok(info) => json!(info),
            Err(status) => json!({"status":status}),
        }
    }

    pub fn inspect_symbol(
        &self,
        uri: &str,
        pos: Position,
        definition: Option<&Location>,
    ) -> Result<SymbolInfo, InspectionError> {
        let doc = &self
            .workspace
            .open
            .get(uri)
            .ok_or(InspectionError::Unavailable)?
            .doc;
        let byte = doc
            .byte_offset(pos)
            .filter(|&b| doc.byte_span(b, b).start == pos)
            .ok_or(InspectionError::InvalidPosition)?;
        let ctx = self.analysis(uri, doc);
        let node = ctx
            .token(byte)
            .filter(|n| {
                n.start_byte() <= byte && byte <= n.end_byte() && n.named_child_count() == 0
            })
            .ok_or(InspectionError::ImprecisePosition)?;
        let name = doc.source(node);
        let local = Location::new(uri, doc.span(node));
        let mut info = self
            .declaration_at(definition.unwrap_or(&local), name)
            .unwrap_or_else(|| SymbolInfo {
                symbol: name.into(),
                declaration: None,
                ty: None,
                approximate: false,
                specialization: None,
                incomplete_reason: None,
            });
        let evidence = ctx.type_evidence_at(byte);
        info.incomplete_reason = evidence.reason;
        if let Some(value) = evidence.value
            && (!value.ty.is_unknown() || info.ty.is_none())
        {
            info.approximate = value.ty.has_unknown_arm();
            info.specialization = value.specialization;
            info.ty = Some(crate::types::unions::compact(value.ty.to_string()));
        }
        Ok(info)
    }

    fn declaration_at(&self, target: &Location, name: &str) -> Option<SymbolInfo> {
        let uri = &target.uri;
        let index = self.index(uri)?;
        let d = index.declarations.iter().find(|d| {
            (d.name == name || (name == "new" && d.name == "initialize"))
                && d.selection == target.range
        })?;
        Some(describe(uri, d))
    }
}

fn location_at(uri: &str, range: Value) -> Value {
    json!({"uri":uri,"range":range})
}
