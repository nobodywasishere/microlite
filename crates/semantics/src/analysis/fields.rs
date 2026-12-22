//! Resolve instance storage once for variable reads, getters and return paths.
//! A field restriction constrains every constructor. Without one, compatible
//! constructor paths contribute their evidence independently.
use super::{Ctx, Declaration, Node, Receiver, Summary, unions::Results};
use crate::index::LazyField;
use crate::types::unions::UNKNOWN;
use microlite_types::Limits;

impl<'a> Ctx<'a> {
    // The field in object.@name or &.@name.
    pub(super) fn field_read(&self, expr: Node<'a>) -> Option<Node<'a>> {
        let field = match expr.kind() {
            "call" => expr.child_by_field_name("method")?,
            "implicit_object_call" if expr.named_child_count() == 1 => expr.named_child(0)?,
            _ => return None,
        };
        (field.kind() == "instance_var").then_some(field)
    }

    pub(super) fn reads_field(&self, node: Node<'a>) -> bool {
        node.parent()
            .is_some_and(|p| self.field_read(p) == Some(node))
    }

    // The shorthand token includes its leading dot.
    pub(super) fn read_field(&self, node: Node<'a>) -> &'a str {
        self.doc.source(node).trim_start_matches('.').trim_start()
    }

    // The object whose field is read. Its type can be unknown.
    pub(super) fn field_owner(&self, node: Node<'a>, depth: u8) -> Option<Receiver> {
        let read = node.parent()?;
        let object = if read.kind() == "call" {
            self.receiver(read.child_by_field_name("receiver")?, depth + 1)
        } else {
            self.shorthand_receiver(read, depth)
        };
        // A metaclass has no instance variables to read.
        object.filter(|o| !o.class && !o.name.is_unknown())
    }

    pub(super) fn object_field(&self, node: Node<'a>, depth: u8) -> Option<Receiver> {
        let name = self.read_field(node);
        self.field_owner(node, depth)?
            .distribute(&self.paths, |arm| self.field_type(arm, name))
    }
}

impl Ctx<'_> {
    fn field_sources(&self, target: &Receiver, name: &str) -> Vec<(&str, &Declaration)> {
        let mut fields = vec![];
        for owner in self.lineage(target) {
            for (uri, index) in self.contributing(&owner) {
                if let Some(ids) = index.fields.get(&owner) {
                    for &id in ids {
                        let field = &index.declarations[id];
                        if field.name == name {
                            fields.push((*uri, field));
                        }
                    }
                }
            }
        }
        if fields.iter().any(|(_, d)| d.field_restriction) {
            fields.retain(|(_, d)| d.field_restriction);
        }
        fields
    }

    pub(super) fn field_targets(&self, target: &Receiver, name: &str) -> Vec<(&str, &Declaration)> {
        let mut fields = self.field_sources(target, name);
        if fields.iter().any(|(_, d)| d.lazy_field.is_none()) {
            fields.retain(|(_, d)| d.lazy_field.is_none());
        }
        fields
    }

    pub(super) fn field_type(&self, target: &Receiver, name: &str) -> Option<Receiver> {
        let mut budget = Limits::SUMMARY_BUDGET;
        self.field_result(target, name, &mut budget)
    }

    pub(super) fn field_result(
        &self,
        target: &Receiver,
        name: &str,
        budget: &mut u8,
    ) -> Option<Receiver> {
        let fields = self.field_sources(target, name);
        let mut resolve = |field: &Declaration| {
            match &field.ty {
                // Inside the generic class itself, T is still a type name.
                // Do not discard the enclosing Pointer(T) or Array(T).
                Some(Summary::Named(ty)) if target.name == field.owner() => {
                    Some(self.resolve_in(field.owner(), ty))
                }
                Some(Summary::Named(ty)) => self.specialize(target, field.owner(), ty),
                // A field can copy another field or hold a factory result.
                // Share the normal summary budget and cycle detection.
                Some(_) => Some(microlite_types::display(
                    self.method_result(target, field, budget),
                )),
                None => None,
            }
        };
        let mut result = Results::new(&self.paths);
        let has_lazy = fields.iter().any(|(_, d)| d.lazy_field.is_some());
        let mut nilable = false;
        let mut boolean = false;
        for (_, field) in fields.iter().filter(|(_, d)| d.lazy_field.is_none()) {
            let ty = resolve(field);
            let ty = ty.as_deref().unwrap_or(UNKNOWN);
            result.add(ty, false)?;
            if has_lazy && !nilable {
                for arm in super::unions::members(ty) {
                    nilable |= matches!(arm, "Nil" | UNKNOWN);
                    boolean |= arm == "Bool";
                }
            }
        }
        // A lazy default may not have run yet. Getter blocks check nil?
        // explicitly, whereas ||= also initializes a false value.
        if has_lazy && fields.iter().all(|(_, d)| d.lazy_field.is_some()) {
            result.add("Nil", false)?;
            nilable = true;
        }
        if nilable || boolean {
            for (_, field) in fields {
                if let Some(kind) = field.lazy_field
                    && (nilable || kind == LazyField::OrAssign)
                {
                    result.add(resolve(field).as_deref().unwrap_or(UNKNOWN), false)?;
                }
            }
        }
        result.finish()
    }
}
