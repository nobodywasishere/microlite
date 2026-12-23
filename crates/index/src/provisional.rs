//! Bootstrap macro members before an expansion provider is available.
//! Keep assumptions about SDK macros here and in record.rs. A successful
//! rendering reconciles each declaration separately, even at a shared site.
use super::*;
use crate::DeclarationKind;

// The block of an untyped getter supplies an initial value. A property
// setter is still unrestricted.
fn accessor_default(paths: &Interner, doc: &Document, call: Node) -> Option<TypeRef> {
    initializer_type(paths, doc, single_block_value(call)?)
}

impl Index {
    // Match previously declared macros before using a core expansion.
    // The live evaluator still handles the full invocation across files.
    pub(super) fn index_provisional(
        &mut self,
        doc: &Document,
        call: Node,
        owner: &str,
    ) -> Option<()> {
        if call.child_by_field_name("receiver").is_some() {
            return None;
        }
        let name = doc.source(call.child_by_field_name("method")?);
        let scope = if call.child(0)?.kind() == "::" {
            ""
        } else {
            owner
        };
        if let Some(ids) = self.methods.get(scope) {
            let mut candidates = ids
                .iter()
                .filter_map(|&idx| {
                    let d = &self.declarations[idx];
                    (d.name == name && d.macro_scope.is_some()).then_some(d)
                })
                .peekable();
            if candidates.peek().is_some()
                && let Some(args) = calls::Call::expanded(doc, call)
            {
                let mut matches = candidates.filter_map(|d| Some((d, args.mapping(d, true)?)));
                if let Some((d, mapping)) = matches.next() {
                    // Only a unique expansion can associate a type with a
                    // specific argument, including reordered named arguments.
                    let (keyword, kind, slot) = d.macro_scope.as_ref()?.generated_type?;
                    if matches.next().is_some() {
                        return None;
                    }
                    let id = args.args[mapping.iter().position(|&i| i == slot)?].value();
                    if id.kind() != "constant"
                        || id.is_missing()
                        || doc.source(id).contains([':', '{'])
                    {
                        return None;
                    }
                    self.declare(doc, call, id, owner, kind);
                    let d = self.declarations.last_mut()?;
                    d.generated = true;
                    d.signature = format!("{keyword} {}", d.name);
                    return Some(());
                }
            }
        }
        if let Some(id) = record_name(doc, call) {
            self.record(doc, call, id, owner);
        } else if !owner.is_empty() {
            self.accessors(doc, call, owner, name);
        }
        Some(())
    }

    // Keep the source location of each individual accessor argument.
    fn accessors(&mut self, doc: &Document, call: Node, owner: &str, macro_name: &str) {
        let class = macro_name.starts_with("class_");
        let name = macro_name.strip_prefix("class_").unwrap_or(macro_name);
        let suffixes: &[&str] = match name {
            "getter" => &[""],
            "getter?" => &["?"],
            "getter!" => &["", "?"],
            "setter" => &["="],
            "property" => &["", "="],
            "property?" => &["?", "="],
            "property!" => &["", "?", "="],
            _ => return,
        };
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let (default, default_limit) = Limits::capture(|| match name {
            "getter" | "getter?" | "property" | "property?" => {
                accessor_default(&self.paths, doc, call)
            }
            _ => None,
        });
        for arg in args.named_children(&mut args.walk()) {
            let Some(id) = (match arg.kind() {
                "identifier" => Some(arg),
                "symbol" => arg.named_child(0),
                "type_declaration" => arg.child_by_field_name("var"),
                "assign" => arg.child_by_field_name("lhs"),
                _ => None,
            })
            .filter(|n| {
                matches!(n.kind(), "identifier" | "literal_content")
                    && !n.is_missing()
                    && !doc.source(*n).is_empty()
            }) else {
                continue;
            };
            let (ty, type_limit) = Limits::capture(|| {
                declared_type(&self.paths, doc, arg)
                    .or_else(|| initializer_type(&self.paths, doc, arg.child_by_field_name("rhs")?))
            });
            let lazy = default
                .as_ref()
                .filter(|_| matches!(arg.kind(), "identifier" | "symbol"));
            let base = doc.source(id);
            // Crystal's instance accessors declare backing storage for typed
            // arguments and assignments. Lazy and bang getters keep nilable
            // storage even when the public method guarantees a value.
            let (storage, storage_limit) = Limits::capture(|| {
                if class {
                    return None;
                }
                let Some(ty) = ty.as_ref().or(lazy) else {
                    return field_initializer(&self.paths, doc, arg, id);
                };
                let stored = if name.ends_with('!') || call.child_by_field_name("block").is_some() {
                    crate::types::unions::optional(ty).map(|s| self.paths.typed(&s))
                } else {
                    Some(ty.clone())
                };
                stored.map(Summary::Named)
            });
            if let Some(storage) = storage {
                self.declare(doc, call, id, owner, DeclarationKind::Field);
                let field = self.declarations.last_mut().unwrap();
                field.generated = true;
                field.field_restriction = arg.kind() == "type_declaration";
                field.lazy_field = lazy.map(|_| LazyField::Getter);
                field.name = format!("@{base}");
                let restriction = match &storage {
                    Summary::Named(ty) => ty.as_str(),
                    _ => UNKNOWN,
                };
                field.signature = format!("@{base} : {restriction}");
                field.ty = Some(storage);
                field.summary_limited = type_limit.is_some()
                    || storage_limit.is_some()
                    || (lazy.is_some() && default_limit.is_some());
            }
            for suffix in suffixes {
                self.declare(doc, call, id, owner, DeclarationKind::Method);
                let d = self.declarations.last_mut().unwrap();
                let (ty, optional_limit) = Limits::capture(|| {
                    if *suffix == "?" && name.ends_with('!') {
                        ty.as_deref()
                            .and_then(crate::types::unions::optional)
                            .map(|s| self.paths.typed(&s))
                    } else {
                        ty.clone()
                    }
                });
                d.summary_limited = type_limit.is_some()
                    || optional_limit.is_some()
                    || (*suffix != "="
                        && default_limit.is_some()
                        && matches!(arg.kind(), "identifier" | "symbol"));
                d.accessor(base, suffix, class, ty.as_ref());
                d.instance_accessor = !class;
                d.field_restriction = arg.kind() == "type_declaration";
                d.ty = match lazy {
                    Some(default) if class && *suffix != "=" => {
                        Some(Summary::Named(default.clone()))
                    }
                    Some(default) if *suffix != "=" && default.as_str() != "Nil" => {
                        Some(Summary::NonNilGetter(format!("@{base}")))
                    }
                    _ => ty.map(Summary::Named),
                };
            }
        }
    }
}
