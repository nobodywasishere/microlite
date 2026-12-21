//! Static expansion of the standard record macro. Keep every selection on
//! its actual identifier and leave computed names and splats opaque.
use super::{
    Document, Index, Node, Parameter, ParameterKind, Summary, declared_type, literal_type, mixins,
};
use crate::DeclarationKind;

fn field_name(field: Node) -> Option<Node> {
    let id = match field.kind() {
        "identifier" => field,
        "assign" => field.child_by_field_name("lhs")?,
        "type_declaration" => field.child_by_field_name("var")?,
        _ => return None,
    };
    (id.kind() == "identifier" && !id.is_missing()).then_some(id)
}

pub(crate) fn record_name<'a>(doc: &Document, call: Node<'a>) -> Option<Node<'a>> {
    if call.kind() != "call"
        || call.child_by_field_name("receiver").is_some()
        || doc.source(call.child_by_field_name("method")?) != "record"
        // During an edit the dangling ':' or '=' may be a sibling.
        || call.next_named_sibling().is_some_and(|n| {
            n.is_error() && n.start_position().row == call.end_position().row
        })
        || call
            .child_by_field_name("block")
            .is_some_and(|b| b.child_by_field_name("params").is_some())
    {
        return None;
    }
    let args = call.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let mut fields = args.named_children(&mut cursor).filter(|n| !n.is_extra());
    let name = fields.next()?;
    // A macro argument is parsed as an application (Packet(T)), but each
    // argument has to be a bare type variable in the generated struct.
    match name.kind() {
        "constant" => {}
        "generic_instance_type" => {
            let params = name.child_by_field_name("params")?;
            if params
                .named_children(&mut params.walk())
                .filter(|n| !n.is_extra())
                .any(|n| n.kind() != "constant" || doc.source(n).contains("::"))
            {
                return None;
            }
        }
        _ => return None,
    }
    (!args.has_error() && fields.all(|f| field_name(f).is_some())).then_some(name)
}

impl Index {
    pub(super) fn record(&mut self, doc: &Document, call: Node, name: Node, owner: &str) {
        let pos = self.declarations.len();
        let id = if name.kind() == "generic_instance_type" {
            name.named_child(0).unwrap()
        } else {
            name
        };
        self.declare(doc, call, id, owner, DeclarationKind::Struct);
        let record = &mut self.declarations[pos];
        record.signature = format!("struct {}", doc.source(name));
        if let Some(params) = name.child_by_field_name("params") {
            record.saved.get_or_insert_with(Default::default).bindings =
                super::bindings(doc, Some(params));
        }
        let scope = record.qualified();

        let args = call.child_by_field_name("arguments").unwrap();
        let mut params = vec![];
        for arg in args
            .named_children(&mut args.walk())
            .filter(|n| !n.is_extra())
            .skip(1)
        {
            let id = field_name(arg).unwrap(); // validated by record_name
            let key = doc.source(id);
            let restriction = declared_type(&self.paths, doc, arg);
            // Match the generated initializer's collection element types so
            // a typed default does not invalidate the entire expansion pass.
            let ty = restriction.clone().or_else(|| {
                let rhs = arg.child_by_field_name("rhs")?;
                super::literal_summary(&self.paths, doc, rhs)
                    .or_else(|| literal_type(&self.paths, doc, rhs))
            });
            let suffix = ty.as_ref().map_or(String::new(), |ty| format!(" : {ty}"));
            for (kind, prefix) in [
                (DeclarationKind::Method, "def "),
                (DeclarationKind::Field, "@"),
            ] {
                self.declare(doc, arg, id, &scope, kind);
                let d = self.declarations.last_mut().unwrap();
                d.generated = true;
                d.instance_accessor = kind == DeclarationKind::Method;
                d.field_restriction = restriction.is_some();
                if kind == DeclarationKind::Field {
                    d.name = format!("@{key}");
                }
                d.signature = format!("{prefix}{key}{suffix}");
                d.ty = ty.clone().map(Summary::Named);
            }
            params.push(Parameter {
                instance_field: Some(format!("@{key}").into()),
                name: key.into(),
                label: format!("@{}", doc.source(arg)),
                ty: restriction,
                kind: ParameterKind::Positional,
                required: arg.kind() != "assign" && arg.child_by_field_name("value").is_none(),
            });
        }
        self.declare(doc, id, id, &scope, DeclarationKind::Method);
        let init = self.declarations.last_mut().unwrap();
        init.generated = true;
        init.name = "initialize".into();
        let labels = params.iter().map(|p| p.label.as_str()).collect::<Vec<_>>();
        init.signature = format!("def initialize({})", labels.join(", "));
        init.parameters = params;

        if let Some(body) = call
            .child_by_field_name("block")
            .and_then(|b| b.child_by_field_name("body"))
        {
            self.declarations[pos].includes = mixins(&self.paths, doc, body, "include");
            self.declarations[pos].extends = mixins(&self.paths, doc, body, "extend").into();
            self.visit(doc, body, &scope);
        }
        self.declarations[pos].descendants = self.declarations.len() - pos - 1;
    }
}
