use super::{Ctx, Node, Receiver, ancestors, is_scope, unions};
pub(super) use crate::index::conditions::operands;
use crate::index::{
    conditions::{branch, condition, guards_at, reaching_writes},
    flow::{Guard, assignments},
};
use crate::types::unions::UNKNOWN;
use microlite_types::Limits;

impl<'a> Ctx<'a> {
    // Visit guaranteed evaluations, latest first. A true && and a false ||
    // both require evaluating the right side. Other paths may skip it.
    pub(super) fn condition_bindings(
        &self,
        outer: Node<'a>,
        byte: usize,
        visible: &mut Vec<Node<'a>>,
    ) {
        // Case evaluates its subject before any arm. Select binds a
        // receive only in the chosen arm. Neither tests truthiness.
        let initial = if outer.kind() == "case"
            || outer.kind() == "when" && outer.parent().is_some_and(|p| p.kind() == "select")
        {
            outer
                .child_by_field_name("cond")
                .filter(|n| n.end_byte() <= byte)
                .map(|n| (n, None))
        } else {
            condition(outer, byte).map(|(test, yes)| (test, Some(yes)))
        };
        let Some(initial) = initial else { return };
        let mut pending = vec![initial];
        while let Some((n, truth)) = pending.pop() {
            match n.kind() {
                "expressions" if n.named_child_count() == 1 => {
                    pending.push((n.named_child(0).unwrap(), truth));
                }
                "not" => {
                    if let Some(inner) = n
                        .named_children(&mut n.walk())
                        .find(|c| c.kind() != "operator" && !c.is_extra())
                    {
                        pending.push((inner, truth.map(|b| !b)));
                    }
                }
                "and" | "or" => {
                    if let Some((left, right)) = operands(n) {
                        if truth == Some(n.kind() == "and") {
                            pending.push((left, truth));
                            pending.push((right, truth));
                        } else {
                            pending.push((left, None));
                        }
                    }
                }
                "call" => {
                    super::ffi::out_bindings(n, visible);
                    if let Some(receiver) = n.child_by_field_name("receiver") {
                        pending.push((receiver, None));
                    }
                }
                "assign" => {
                    visible.extend(assignments(n).filter_map(|a| {
                        a.child_by_field_name("lhs")
                            .filter(|id| id.kind() == "identifier")
                    }));
                }
                _ => {}
            }
        }
    }

    // Test the binding, not just the spelling. An ECR capture has no local
    // declaration, so a later assignment or a block parameter shadows it.
    pub(super) fn narrow(
        &self,
        id: Option<Node<'a>>,
        use_site: Node<'a>,
        ty: Option<Receiver>,
    ) -> Option<Receiver> {
        self.narrow_named(id, use_site, ty, self.doc.source(id.unwrap_or(use_site)))
    }

    pub(super) fn narrow_named(
        &self,
        id: Option<Node<'a>>,
        use_site: Node<'a>,
        ty: Option<Receiver>,
        name: &str,
    ) -> Option<Receiver> {
        if ty.as_ref().is_some_and(|ty| ty.class)
            || id.is_some_and(|n| n == use_site || n.kind() != "identifier")
        {
            return ty;
        }
        let guards = self.binding_guards(id, use_site, name);
        self.guarded_type(ty, &guards, |name| Some(self.resolve_type(use_site, name)))
    }

    pub(super) fn binding_guards(
        &self,
        id: Option<Node<'a>>,
        use_site: Node<'a>,
        name: &str,
    ) -> Vec<Guard> {
        let same = |mut test: Node<'a>, retested: bool| {
            while test.kind() == "expressions" && test.named_child_count() == 1 {
                test = test.named_child(0).unwrap();
            }
            match test.kind() {
                "assign" => {
                    id.is_some() && assignments(test).any(|a| a.child_by_field_name("lhs") == id)
                }
                "identifier" if self.doc.source(test) == name => {
                    let binding = self.binding(test, name);
                    binding == id || retested && binding.is_some()
                }
                _ => false,
            }
        };
        guards_at(self.doc, id, use_site, name, same, |arm| {
            self.ends_in_no_return(arm)
        })
    }

    // Qualified error helpers can have an explicit or inferred NoReturn
    // result. Only the final unconditional call establishes an exit.
    fn ends_in_no_return(&self, mut arm: Node<'a>) -> bool {
        while matches!(arm.kind(), "then" | "else" | "expressions") {
            let Some(last) = arm.named_child(arm.named_child_count().saturating_sub(1)) else {
                return false;
            };
            arm = last;
        }
        arm.kind() == "call"
            && !arm.has_error()
            && self
                .hint_type(arm)
                .is_some_and(|ty| !ty.class && ty.name == "NoReturn")
    }

    pub(super) fn guarded_type(
        &self,
        ty: Option<Receiver>,
        guards: &[Guard],
        resolve: impl Fn(&str) -> Option<String>,
    ) -> Option<Receiver> {
        if ty.as_ref().is_some_and(|ty| ty.class) {
            return ty;
        }
        let mut values = unions::members(ty.as_ref().map_or(UNKNOWN, |ty| &ty.name))
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for guard in guards {
            self.apply_guard(guard, &mut values, &resolve);
        }
        if values.is_empty() {
            return Some(self.paths.member("NoReturn"));
        }
        Some(self.paths.instance(&unions::join(values)?))
    }

    fn apply_guard(
        &self,
        guard: &Guard,
        values: &mut Vec<String>,
        resolve: &impl Fn(&str) -> Option<String>,
    ) {
        if values.is_empty() {
            return;
        }
        match guard {
            Guard::Truth(yes) => {
                values.retain(|ty| matches!(ty.as_str(), "Bool" | UNKNOWN) || (ty != "Nil") == *yes)
            }
            Guard::Is(name, yes) => {
                if let Some(target) = resolve(name) {
                    self.restrict_type(&target, *yes, values);
                }
            }
            Guard::Pattern(name, yes) => {
                // Constants and enum members can be values. In that case
                // matching them tests equality, not membership in a type.
                if let Some(target) = resolve(name)
                    && !self.contributing(&target).any(|(_, index)| {
                        index.constants.get(&target).is_some_and(|ids| {
                            ids.iter().any(|&i| !index.declarations[i].is_type())
                        })
                    })
                {
                    self.restrict_type(&target, *yes, values);
                }
            }
            Guard::Responds(name, yes) => values.retain(|ty| {
                let recv = self.paths.member(ty);
                if !self.lookup(&recv, name, false).is_empty() {
                    return *yes;
                }
                // Absence on a missing declaration is not evidence either way.
                let base = super::generics::base(&recv.name);
                !*yes
                    || !self
                        .contributing(base)
                        .any(|(_, idx)| idx.constants.contains_key(base))
            }),
            Guard::Both(pair) => {
                for g in pair.iter() {
                    self.apply_guard(g, values, resolve);
                }
            }
            Guard::Either(pair) => {
                let mut other = values.clone();
                if let Some(left) = &pair[0] {
                    self.apply_guard(left, values, resolve);
                }
                if let Some(right) = &pair[1] {
                    self.apply_guard(right, &mut other, resolve);
                }
                for ty in other {
                    if !values.contains(&ty) {
                        values.push(ty)
                    }
                }
            }
        }
    }

    fn restrict_type(&self, wanted: &str, yes: bool, values: &mut Vec<String>) {
        let targets = unions::members(wanted);
        let covered = |name: &str, types: &[&str]| {
            types.contains(&name)
                || super::Syntax::instance(name).is_none()
                    && self
                        .lineage(&self.paths.member(name))
                        .iter()
                        .any(|parent| types.contains(&parent.as_str()))
        };

        // An intersection keeps the narrower type in either direction.
        // A negative test can only remove arms covered in their entirety.
        let mut narrower = Vec::new();
        if yes {
            let arms = values.iter().map(String::as_str).collect::<Vec<_>>();
            for &target in &targets {
                if arms.contains(&target) {
                    continue;
                }
                if arms.contains(&UNKNOWN) || covered(target, &arms) {
                    narrower.push(target.to_owned());
                    continue;
                }
                // A subclass may include a module absent from its parent.
                // Keep both constraints by finding the owners at which
                // the two lineages meet. Search once across the union.
                let remaining: Vec<_> = arms
                    .iter()
                    .copied()
                    .filter(|arm| !covered(arm, &[target]))
                    .collect();
                if remaining.is_empty() {
                    continue;
                }
                let mut owners = remaining
                    .iter()
                    .copied()
                    .chain([target])
                    .map(str::to_owned)
                    .collect();
                if self.add_mixin_candidates(&mut owners).is_none() {
                    narrower.push(UNKNOWN.to_owned());
                }
                narrower.extend(
                    owners
                        .into_iter()
                        .filter(|owner| covered(owner, &remaining) && covered(owner, &[target])),
                );
            }
        }
        values.retain(|name| (name != UNKNOWN && covered(name, &targets)) == yes);
        values.extend(narrower);
    }
}

impl<'a> Ctx<'a> {
    // The writes inside a completed branch are syntax. Which branches
    // precede a read, and which binding wins, still depend on its position.
    pub(super) fn branch_bindings(&self, statement: Node<'a>, visible: &mut Vec<Node<'a>>) {
        if !branch(statement.kind()) {
            return;
        }
        let mut branches = self.queries.branch_bindings.borrow_mut();
        let writes = branches.entry(statement.id()).or_insert_with(|| {
            let mut writes = Vec::new();
            if self.doc.source(statement).contains('=') {
                collect_bindings(statement, &mut writes);
            }
            writes
        });
        visible.extend_from_slice(writes);
    }
}

fn collect_bindings<'a>(statement: Node<'a>, visible: &mut Vec<Node<'a>>) {
    let mut stack = vec![statement];
    while let Some(node) = stack.pop() {
        let node = crate::index::flow::protected_write(node).unwrap_or(node);
        match node.kind() {
            "assign" | "op_assign" => {
                for write in assignments(node) {
                    visible.extend(
                        write
                            .children_by_field_name("lhs", &mut write.walk())
                            .map(crate::index::flow::write_target)
                            .filter(|id| id.kind() == "identifier"),
                    );
                }
            }
            k if branch(k)
                || matches!(
                    k,
                    "expressions" | "then" | "elsif" | "else" | "when" | "in" | "rescue" | "ensure"
                ) =>
            {
                let start = stack.len();
                stack.extend(node.named_children(&mut node.walk()));
                stack[start..].reverse();
            }
            _ => {}
        }
    }
}

pub(super) fn joined_at<'a>(id: Node<'a>, use_site: Node<'a>) -> Option<Node<'a>> {
    if id.kind() != "identifier"
        || !matches!(super::binding_parent(id)?.kind(), "assign" | "op_assign")
    {
        return None;
    }
    // A handler can run before the first assignment, or between writes.
    for clause in ancestors(use_site).take_while(|n| n.start_byte() > id.start_byte()) {
        if matches!(clause.kind(), "rescue" | "ensure")
            && clause
                .parent()?
                .child_by_field_name("body")?
                .byte_range()
                .contains(&id.start_byte())
        {
            return Some(clause);
        }
    }
    ancestors(id)
        .skip(2)
        .take_while(|n| !is_scope(n.kind()) && n.end_byte() <= use_site.start_byte())
        .filter(|n| {
            branch(n.kind())
                && n.parent()
                    .is_some_and(|p| matches!(p.kind(), "expressions" | "then" | "ERROR"))
        })
        .last()
}

impl<'a> Ctx<'a> {
    // A guard in a branch can narrow a value without writing it. Read
    // at that branch's exit only when the binding has one path out.
    fn branch_tail(&self, root: Node<'a>, binding: Node<'a>) -> Option<Node<'a>> {
        if !matches!(root.kind(), "if" | "unless") {
            return None;
        }
        let left = root.child_by_field_name("then")?;
        let right = root.child_by_field_name("else")?;
        let reaches = |arm: Node| {
            if binding.start_byte() >= root.start_byte() {
                return Some(arm.byte_range().contains(&binding.start_byte()));
            }
            Some(reaching_writes(self.doc, arm, self.doc.source(binding))?.contains(&None))
        };
        let arm = match (reaches(left)?, reaches(right)?) {
            (true, false) => left,
            (false, true) => right.child_by_field_name("body")?,
            _ => return None,
        };
        let last = arm.named_child(arm.named_child_count().checked_sub(1)?)?;
        (binding.end_byte() <= last.start_byte()).then_some(last)
    }

    pub(super) fn joined_type(&self, root: Node<'a>, id: Node<'a>, depth: u8) -> Option<Receiver> {
        if Limits::expression(depth) {
            return None;
        }
        let name = self.doc.source(id);
        let (root, writes) = if matches!(root.kind(), "rescue" | "ensure") {
            let parent = root.parent()?;
            let mut possible = Vec::new();
            collect_bindings(parent.child_by_field_name("body")?, &mut possible);
            if root.kind() == "ensure" {
                for arm in parent.children_by_field_name("rescue", &mut parent.walk()) {
                    collect_bindings(arm, &mut possible);
                }
                if let Some(arm) = parent.child_by_field_name("else") {
                    collect_bindings(arm, &mut possible);
                }
            }
            let mut writes = vec![None];
            writes.extend(
                possible
                    .into_iter()
                    .filter(|n| self.doc.source(*n) == name)
                    .map(Some),
            );
            (parent, writes)
        } else {
            (root, reaching_writes(self.doc, root, name)?)
        };
        let written = |id: Node<'a>| {
            let value = id
                .parent()
                .filter(|n| n.kind() == "op_assign")
                .unwrap_or(id);
            self.hint_type(value)
        };
        let mut result = unions::Results::new(&self.paths);
        for write in writes {
            let (binding, ty) = match write {
                Some(binding) => {
                    let mut ty = written(binding);
                    // A write in the test enters both arms just like a prior
                    // binding. Apply the continuation guard if one arm replaces it.
                    if root
                        .child_by_field_name("cond")
                        .is_some_and(|test| test.byte_range().contains(&binding.start_byte()))
                    {
                        ty = self.narrow(Some(binding), root, ty);
                    }
                    (binding, ty)
                }
                None => {
                    let Some(prev) = self.binding(root, name) else {
                        let incoming = self.capture_type(name);
                        result.add(incoming.as_deref().unwrap_or("Nil"), false)?;
                        continue;
                    };
                    let incoming = match joined_at(prev, root) {
                        Some(earlier) => self.joined_type(earlier, prev, depth + 1),
                        None => written(prev),
                    };
                    (prev, self.narrow(Some(prev), root, incoming))
                }
            };
            let ty = match self.branch_tail(root, binding) {
                Some(last) => self.narrow(Some(binding), last, ty),
                None => ty,
            };
            result.add_type(ty)?;
        }
        result.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, target::DEFAULT_TARGET};

    #[test]
    fn shared_branch_writes_respect_read_position_and_shadowing() {
        let doc = Document::new(
            &mut crate::parser(),
            r#"def render(item)
  before(item)
  if ready
    item = 1
    inside(item)
  else
    item = 2
  end
  middle(item)
  if other
    item = 3
  end
  list.each { |item| nested(item) }
  after(item)
end"#
                .into(),
            0,
        );
        let ctx = Ctx::new("app", &doc, vec![], &DEFAULT_TARGET);
        let binding = |label: &str| {
            let start = doc.text.find(label).unwrap() + label.len();
            let read = doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(start, start + 4)
                .unwrap();
            ctx.local(read).unwrap().start_byte()
        };
        for _ in 0..2 {
            assert_eq!(binding("after("), doc.text.find("item = 3").unwrap());
            assert_eq!(binding("nested("), doc.text.find("|item|").unwrap() + 1);
            assert_eq!(binding("middle("), doc.text.find("item = 2").unwrap());
            assert_eq!(binding("inside("), doc.text.find("item = 1").unwrap());
            assert_eq!(binding("before("), doc.text.find("item").unwrap());
            assert_eq!(ctx.queries.branch_bindings.borrow().len(), 2);
        }
    }
}
