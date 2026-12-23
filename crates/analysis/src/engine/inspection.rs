//! Read-only native queries against the prepared program.
use microlite_index::DeclarationKind;
mod calls;
mod related;
use super::*;
use crate::analysis::TypeSource;
use crate::{analysis::Location, document::Position, index::Declaration};
pub use related::{FieldRelations, FieldRole, FieldUse};
use serde::Serialize;
use std::borrow::Cow;

#[derive(Serialize)]
pub struct SymbolInfo {
    pub symbol: String,
    #[serde(flatten)]
    pub declaration: Option<SymbolDeclaration>,
    #[serde(rename = "type")]
    pub ty: Option<String>,
    pub type_source: TypeSource,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub approximate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub specialization: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incomplete_reason: Option<crate::analysis::Reason>,
}

#[derive(Serialize)]
pub struct SymbolDeclaration {
    #[serde(skip)]
    pub id: crate::index::SymbolId,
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

impl AnalysisHost {
    pub fn origin_at(&self, target: &Location) -> Option<Location> {
        let uri = target.uri.as_str();
        let index = self.index(uri)?;
        let generated = index.declarations.iter().find(|d| {
            d.generated && d.kind == DeclarationKind::Method && d.selection == target.range
        })?;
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

#[derive(Serialize)]
pub struct ProgramStatus<'a> {
    pub entrypoints: Cow<'a, [String]>,
    pub discovery: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph_incomplete: Option<bool>,
}

impl AnalysisHost {
    pub fn program_status(&self, uri: &str, check_membership: bool) -> Option<ProgramStatus<'_>> {
        let project = Project::find(&self.programs.projects, uri)?;
        let mut result = ProgramStatus {
            entrypoints: if project.discovers_library() {
                Cow::Owned(
                    self.discovery_for(project)
                        .map(|discovery| discovery.entrypoints())
                        .unwrap_or_default(),
                )
            } else {
                Cow::Borrowed(&project.program().entries)
            },
            discovery: project.discovers_library(),
            program_root: None,
            connected: None,
            graph_incomplete: None,
        };
        if check_membership {
            let mut graphs = SearchGraphs::default();
            self.program_files(uri, false, &mut graphs);
            let root = graphs
                .roots
                .iter()
                .find(|(_, files)| files.iter().any(|(path, _)| *path == uri));
            if let Some(((_, path), _)) = root {
                result.program_root = Some(path.clone());
                result.connected = Some(true);
            } else if !graphs.roots.is_empty() && !graphs.incomplete {
                result.connected = Some(false);
            }
            result.graph_incomplete = Some(graphs.incomplete);
        }
        Some(result)
    }
}

fn describe(uri: &str, d: &Declaration) -> SymbolInfo {
    let kind = match d.kind {
        _ if d.instance_accessor && d.name.ends_with('=') => SymbolKind::Setter,
        _ if d.instance_accessor => SymbolKind::Getter,
        _ if d.macro_scope.is_some() => SymbolKind::Macro,
        DeclarationKind::Method | DeclarationKind::Function => SymbolKind::Method,
        DeclarationKind::Field => SymbolKind::Field,
        DeclarationKind::Constant => SymbolKind::Constant,
        _ if d.is_alias() => SymbolKind::Alias,
        _ if d.is_lib() => SymbolKind::Lib,
        DeclarationKind::Module => SymbolKind::Module,
        DeclarationKind::Class => SymbolKind::Class,
        DeclarationKind::Struct => SymbolKind::Struct,
        DeclarationKind::Enum => SymbolKind::Enum,
        _ => SymbolKind::Declaration,
    };
    let declared = if d.instance_accessor || d.kind == DeclarationKind::Field {
        d.field_restriction
    } else {
        d.callable() && d.return_slot.is_none()
    };
    let ty = match &d.ty {
        Some(crate::index::Summary::Named(ty)) => Some(ty.as_str()),
        _ => None,
    };
    SymbolInfo {
        symbol: d.symbol_name(),
        declaration: Some(SymbolDeclaration {
            id: crate::index::SymbolId::new(uri, d),
            callable: d.callable() && d.macro_scope.is_none(),
            backing_field: d.backing_field(),
            name: d.name.clone(),
            owner: d.owner().into(),
            kind,
            declared,
            signature: d.signature.clone(),
            documentation: d.documentation.as_deref().map(str::to_owned),
            generated: d.generated,
            macro_origin: d.macro_origin,
            location: Location::new(uri, d.selection),
        }),
        ty: ty.map(str::to_owned),
        type_source: if ty.is_none() {
            TypeSource::Unknown
        } else if declared {
            TypeSource::Declared
        } else {
            TypeSource::Inferred
        },
        approximate: false,
        specialization: None,
        incomplete_reason: None,
    }
}

impl AnalysisHost {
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
                    && (name == short || d.symbol_name() == name)
                {
                    found.push(describe(uri, d));
                }
            }
        }
        found
    }

    pub fn valid_position(&self, uri: &str, pos: Position) -> bool {
        self.workspace.open.get(uri).is_some_and(|f| {
            f.doc
                .byte_offset(pos)
                .is_some_and(|b| f.doc.byte_span(b, b).start == pos)
        })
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
        let mut ctx = self.analysis(uri, doc);
        ctx.options.sample_callers = true;
        let node = ctx
            .token(byte)
            .filter(|n| {
                n.start_byte() <= byte && byte <= n.end_byte() && n.named_child_count() == 0
            })
            .ok_or(InspectionError::ImprecisePosition)?;
        let name = doc.source(node);
        let local = Location::new(uri, doc.span(node));
        let mut info = self
            .declaration_at(&ctx, byte, definition.unwrap_or(&local), name)
            .unwrap_or_else(|| SymbolInfo {
                symbol: name.into(),
                declaration: None,
                ty: None,
                type_source: TypeSource::Unknown,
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
            info.type_source = if value.ty.is_unknown() {
                TypeSource::Unknown
            } else {
                value.source
            };
            info.specialization = value.specialization;
            info.ty = Some(crate::types::unions::compact(value.ty.to_string()));
        }
        Ok(info)
    }

    fn declaration_at(
        &self,
        ctx: &Ctx<'_>,
        byte: usize,
        target: &Location,
        name: &str,
    ) -> Option<SymbolInfo> {
        let uri = &target.uri;
        let index = self.index(uri)?;
        let mut matches = index.declarations.iter().filter(|d| {
            (d.name == name || (name == "new" && d.name == "initialize"))
                && d.selection == target.range
        });
        let d = matches.next()?;
        if matches.next().is_some() {
            let selected = self.selected_symbol(ctx, byte)?.declaration?;
            let exact = index
                .declarations
                .iter()
                .find(|d| selected.matches(uri, d))?;
            return Some(describe(uri, exact));
        }
        Some(describe(uri, d))
    }
}
