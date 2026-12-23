//! Resolve instance storage once for variable reads, getters and return paths.
//! A field restriction constrains every constructor. Without one, compatible
//! constructor paths contribute their evidence independently.
use super::{Ctx, Declaration, Node, Receiver, Summary, unions::Results};
use crate::index::{DeclarationKind, LazyField};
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

fn write(field: &Declaration) -> bool {
    field.lazy_field.is_some_and(LazyField::is_write)
}

impl Ctx<'_> {
    fn field_sources(&self, target: &Receiver, name: &str) -> Vec<(&str, &Declaration)> {
        let mut fields = vec![];
        let mut class = 0;
        for (position, owner) in self.lineage(target).into_iter().enumerate() {
            // A module adds its fields to the class that includes it.
            if !self.is_module(&owner) {
                class = position;
            }
            for (uri, index) in self.contributing(&owner) {
                if let Some(ids) = index.fields.get(&owner) {
                    for &id in ids {
                        let field = &index.declarations[id];
                        if field.name == name {
                            fields.push((class, *uri, field));
                        }
                    }
                }
            }
        }
        if fields.iter().any(|(_, _, d)| d.field_restriction) {
            fields.retain(|(_, _, d)| d.field_restriction);
        }
        // The topmost class with the field fixes its type. Crystal checks a
        // write in a subclass against that type instead of extending it.
        if let Some(top) = fields.iter().map(|(class, ..)| *class).max() {
            let introduced = fields.iter().all(|(class, _, d)| *class != top || write(d));
            fields.retain(|(class, _, d)| *class == top || !introduced && !write(d));
        }
        fields.into_iter().map(|(_, uri, d)| (uri, d)).collect()
    }

    fn is_module(&self, name: &str) -> bool {
        self.type_declarations(name)
            .any(|d| d.kind == DeclarationKind::Module)
    }

    // A union that holds a class already holds its subclasses.
    fn covers(&self, class: &str, arm: &str) -> bool {
        class != arm
            && class != UNKNOWN
            && !self.is_module(class)
            && self
                .lineage(&self.paths.member(arm))
                .iter()
                .any(|parent| *parent == class)
    }

    pub(super) fn field_targets(&self, target: &Receiver, name: &str) -> Vec<(&str, &Declaration)> {
        let mut fields = self.field_sources(target, name);
        if fields.iter().any(|(_, d)| d.lazy_field.is_none()) {
            fields.retain(|(_, d)| d.lazy_field.is_none());
        } else if fields.iter().any(|(_, d)| !write(d)) {
            fields.retain(|(_, d)| !write(d));
        } else {
            // Without a declaration, the first write introduces the field.
            fields.truncate(1);
        }
        fields
    }

    pub(super) fn field_type(&self, target: &Receiver, name: &str) -> Option<Receiver> {
        let mut budget = Limits::SUMMARY_BUDGET;
        self.field_result(target, name, &mut budget)
    }

    /// The complete type of the field that this expression names.
    pub(super) fn storage_type(&self, id: Node) -> Option<Receiver> {
        let mut owner = self.implicit(id);
        if owner.class && id.kind() == "instance_var" {
            // A default in the class body belongs to each instance.
            if super::ancestors(id).any(|n| n.kind() == "method_def") {
                return None;
            }
            owner = self.paths.instance(&owner.name);
        }
        self.field_type(&owner, self.doc.source(id))
            .filter(|ty| !ty.name.has_unknown_arm())
    }

    pub(super) fn field_result(
        &self,
        target: &Receiver,
        name: &str,
        budget: &mut u8,
    ) -> Option<Receiver> {
        let (writes, fields): (Vec<_>, Vec<_>) = self
            .field_sources(target, name)
            .into_iter()
            .partition(|(_, d)| write(d));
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
        let fields_empty = fields.is_empty();
        let mut result = Results::new(&self.paths);
        let has_lazy = fields.iter().any(|(_, d)| d.lazy_field.is_some());
        let mut only_nil = true;
        let mut nilable = false;
        let mut boolean = false;
        for (_, field) in fields.iter().filter(|(_, d)| d.lazy_field.is_none()) {
            let ty = resolve(field);
            let ty = ty.as_deref().unwrap_or(UNKNOWN);
            result.add(ty, false)?;
            only_nil &= ty == "Nil";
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
        if writes.is_empty() {
            return result.finish();
        }
        // Crystal fixes the storage type from the writes it can type on its
        // own and checks the others against it. An unresolved write adds
        // nothing unless every known value is nil.
        let mut nil = false;
        if fields_empty
            && writes
                .iter()
                .all(|(_, d)| d.lazy_field == Some(LazyField::Later))
        {
            // No constructor sets the field, so it starts out as nil.
            result.add("Nil", false)?;
            nil = true;
        }
        let mut arms = match result.name() {
            Some(ty) if !fields_empty || nil => super::unions::members(&ty)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        let mut unresolved = false;
        let mut known = !fields_empty;
        for (_, field) in &writes {
            let ty = resolve(field);
            for arm in super::unions::members(ty.as_deref().unwrap_or(UNKNOWN)) {
                if arm == UNKNOWN {
                    unresolved = true;
                } else {
                    known = true;
                    only_nil &= arm == "Nil";
                    arms.push(arm.to_owned());
                }
            }
        }
        if !known {
            return None;
        }
        let mut result = Results::new(&self.paths);
        for arm in &arms {
            if !arms.iter().any(|class| self.covers(class, arm)) {
                result.add(arm, false)?;
            }
        }
        if only_nil && unresolved {
            result.add(UNKNOWN, false)?;
        }
        result.finish()
    }
}
