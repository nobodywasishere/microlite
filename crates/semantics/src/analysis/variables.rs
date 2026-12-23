//! Every write to a local variable. Flow analysis answers which write reaches
//! a read. A label on the variable itself, or a read after a proc captured
//! it, needs the others too.
use super::{
    Ctx, Node, Receiver, ancestors, binding_parent, conditions, hints, unions, write_target,
};
use crate::types::unions::UNKNOWN;
use microlite_types::Limits;
use std::{collections::HashMap, rc::Rc};

#[derive(Default)]
struct Variable<'a> {
    writes: Vec<Node<'a>>,
    // The first proc that uses a variable declared outside it.
    captured: Option<Node<'a>>,
}

#[derive(Default)]
pub(super) struct Variables<'a> {
    // Reads and writes of the variables in one method, or at the top level.
    uses: HashMap<usize, usize>,
    variables: Vec<Variable<'a>>,
}

enum Step<'a> {
    Visit(Node<'a>),
    Write(Node<'a>),
    Leave,
}

impl<'a> Variables<'a> {
    // Blocks and procs share the variables declared before them and keep
    // their own parameters and new variables to themselves.
    fn collect(ctx: &Ctx<'a>, root: Node<'a>) -> Self {
        let mut result = Self::default();
        let mut scopes: Vec<(HashMap<&'a str, usize>, Option<Node<'a>>)> =
            vec![(HashMap::new(), None)];
        let mut steps = vec![Step::Visit(root)];
        while let Some(step) = steps.pop() {
            let node = match step {
                Step::Leave => {
                    scopes.pop();
                    continue;
                }
                Step::Write(id) => {
                    let var = result.find(ctx, id, &scopes).unwrap_or_else(|| {
                        result.variables.push(Variable::default());
                        let var = result.variables.len() - 1;
                        scopes.last_mut().unwrap().0.insert(ctx.doc.source(id), var);
                        var
                    });
                    result.uses.insert(id.id(), var);
                    result.variables[var].writes.push(id);
                    continue;
                }
                Step::Visit(node) => node,
            };
            if node != root && (super::is_namespace(node.kind()) || node.kind() == "method_def")
                || node.kind().starts_with("macro_")
                || (ctx.cancelled)()
            {
                continue;
            }
            let start = steps.len();
            match node.kind() {
                "identifier" => {
                    if let Some(var) = result.find(ctx, node, &scopes) {
                        result.uses.insert(node.id(), var);
                    }
                }
                kind if hints::parameter(kind) || kind == "fun_param" => {
                    if let Some(id) = node.child_by_field_name("name") {
                        result.variables.push(Variable::default());
                        let var = result.variables.len() - 1;
                        result.uses.insert(id.id(), var);
                        scopes.last_mut().unwrap().0.insert(ctx.doc.source(id), var);
                    }
                }
                "assign" | "op_assign" => {
                    let mut targets = vec![];
                    for (i, child) in node.children(&mut node.walk()).enumerate() {
                        let id = write_target(child);
                        if node.field_name_for_child(i as u32) == Some("lhs")
                            && id.kind() == "identifier"
                        {
                            targets.push(Step::Write(id));
                        } else if child.is_named() {
                            steps.push(Step::Visit(child));
                        }
                    }
                    steps.extend(targets);
                    steps[start..].reverse();
                }
                kind => {
                    if matches!(kind, "block" | "proc") {
                        let proc = (kind == "proc").then_some(node);
                        scopes.push((HashMap::new(), proc));
                        steps.push(Step::Leave);
                    }
                    let start = steps.len();
                    steps.extend(node.named_children(&mut node.walk()).map(Step::Visit));
                    steps[start..].reverse();
                }
            }
        }
        result
    }

    fn find(
        &mut self,
        ctx: &Ctx<'a>,
        id: Node<'a>,
        scopes: &[(HashMap<&'a str, usize>, Option<Node<'a>>)],
    ) -> Option<usize> {
        let mut proc = None;
        for (names, boundary) in scopes.iter().rev() {
            if let Some(&var) = names.get(ctx.doc.source(id)) {
                if proc.is_some() && self.variables[var].captured.is_none() {
                    self.variables[var].captured = proc;
                }
                return Some(var);
            }
            proc = boundary.or(proc);
        }
        None
    }
}

impl<'a> Ctx<'a> {
    fn variables(&self, id: Node<'a>) -> Rc<Variables<'a>> {
        let root = ancestors(id)
            .find(|n| super::is_namespace(n.kind()) || n.kind() == "method_def")
            .unwrap_or(self.doc.tree.root_node());
        if let Some(found) = self.queries.variables.borrow().get(&root.id()) {
            return found.clone();
        }
        let found = Rc::new(Variables::collect(self, root));
        self.queries
            .variables
            .borrow_mut()
            .insert(root.id(), found.clone());
        found
    }

    fn written_type(&self, id: Node<'a>) -> Option<Receiver> {
        let write = binding_parent(id).filter(|n| n.kind() == "op_assign");
        self.hint_type(write.unwrap_or(id))
    }

    // Writes in a block or loop that has finished, or later in a loop that is
    // still running. The nearest assignment above the read misses these.
    pub(super) fn repeated_writes(&self, read: Node<'a>, binding: Node<'a>) -> Vec<Node<'a>> {
        let repeats = |n: &Node| matches!(n.kind(), "block" | "while" | "until");
        if binding_parent(binding).is_none_or(|p| p.kind() == "type_declaration") {
            return vec![];
        }
        let variables = self.variables(read);
        let Some(&var) = variables.uses.get(&read.id()) else {
            return vec![];
        };
        let mut writes = variables.variables[var]
            .writes
            .iter()
            .filter(|&&w| {
                w != binding
                    && ancestors(w).filter(repeats).any(|n| {
                        !n.byte_range().contains(&read.start_byte())
                            || w.start_byte() > read.start_byte()
                    })
            })
            .copied()
            .collect::<Vec<_>>();
        if writes.is_empty() {
            return writes;
        }
        let root = ancestors(read)
            .find(|n| n.kind() == "method_def")
            .and_then(|n| n.child_by_field_name("body"))
            .unwrap_or(self.doc.tree.root_node());
        let mut budget = Limits::HINT_FLOW;
        let reaching = crate::index::conditions::writes_before(self.doc, root, read, &mut budget);
        writes.retain(|w| match &reaching {
            Some(reaching) => reaching.contains(&Some(*w)),
            None => w.start_byte() < read.start_byte(),
        });
        // The operand of x += 1 or x = x.next describes the value before
        // the write, so it cannot wait for the write's own type.
        if self.updates_itself(read, &variables.variables[var].writes) {
            writes.retain(|&w| !self.self_referential(w));
        }
        writes
    }

    // A write computed from the variable itself, such as x += 1 or x = x.next.
    fn self_referential(&self, write: Node<'a>) -> bool {
        let name = self.doc.source(write);
        binding_parent(write).is_none_or(|p| {
            p.kind() == "op_assign" && crate::index::logical_assignment(self.doc, p).is_none()
                || p.children_by_field_name("rhs", &mut p.walk()).any(|value| {
                    crate::syntax::offsets(self.doc.source(value), name)
                        .next()
                        .is_some()
                })
        })
    }

    fn updates_itself(&self, read: Node<'a>, writes: &[Node<'a>]) -> bool {
        writes.iter().any(|&w| {
            binding_parent(w).is_some_and(|p| p.byte_range().contains(&read.start_byte()))
                && self.self_referential(w)
        })
    }

    // Add the type of a write that starts from the types found so far. When
    // it returns something new, the next iteration could return another type.
    fn add_update(
        &self,
        ty: Option<Receiver>,
        update: Option<Receiver>,
    ) -> Option<Option<Receiver>> {
        let mut result = unions::Results::new(&self.paths);
        if let (Some(ty), Some(update)) = (&ty, &update)
            && ty.class == update.class
        {
            let known = unions::members(&ty.name);
            if unions::members(&update.name)
                .iter()
                .all(|arm| known.contains(arm))
            {
                return Some(Some(ty.clone()));
            }
        }
        result.add_type(ty)?;
        result.add_type(update)?;
        result.add(UNKNOWN, false)?;
        Some(result.finish())
    }

    pub(super) fn with_writes(
        &self,
        ty: Option<Receiver>,
        writes: &[Node<'a>],
    ) -> Option<Receiver> {
        if writes.is_empty() {
            return ty;
        }
        let mut result = unions::Results::new(&self.paths);
        result.add_type(ty)?;
        let (updates, writes): (Vec<_>, Vec<_>) =
            writes.iter().partition(|&&w| self.self_referential(w));
        for write in writes {
            result.add_type(self.hint_type(write))?;
        }
        let mut result = result.finish();
        for write in updates {
            result = self.add_update(result, self.written_type(write))?;
        }
        result
    }

    /// The type to show at a write. The first write of a local introduces the
    /// variable, so it shows every type assigned later. A field shows what
    /// it can hold. Reads still follow the flow of the method.
    pub fn assigned_type(&self, id: Node<'a>) -> Option<Receiver> {
        if matches!(id.kind(), "instance_var" | "class_var") {
            return self.storage_type(id).or_else(|| self.written_type(id));
        }
        let first = self.written_type(id);
        let variables = self.variables(id);
        let Some(&var) = variables.uses.get(&id.id()) else {
            return first;
        };
        let writes = &variables.variables[var].writes;
        if writes.first() != Some(&id) || writes.len() == 1 {
            return first;
        }
        let mut result = unions::Results::new(&self.paths);
        result.add_type(first)?;
        for &write in &writes[1..] {
            result.add_type(self.written_type(write))?;
        }
        result.finish()
    }

    /// Whether this name is the target of an assignment.
    pub fn is_write(&self, id: Node<'a>) -> bool {
        binding_parent(id).is_some_and(|p| {
            matches!(p.kind(), "assign" | "op_assign")
                && p.children_by_field_name("lhs", &mut p.walk())
                    .any(|n| write_target(n) == id)
        })
    }

    // A proc can run at any time after it captures a variable. From then on
    // the variable can hold any value written in the proc or after it, and
    // a condition proves nothing about the next read.
    pub(super) fn captured_type(&self, read: Node<'a>, depth: u8) -> Option<Receiver> {
        if !self.doc.text.contains("->") {
            return None;
        }
        let variables = self.variables(read);
        let variable = &variables.variables[*variables.uses.get(&read.id())?];
        let proc = variable
            .captured
            .filter(|proc| proc.start_byte() <= read.start_byte())?;
        let mut writes = variable
            .writes
            .iter()
            .filter(|w| w.start_byte() >= proc.start_byte())
            .peekable();
        writes.peek()?;
        let operand = self.updates_itself(read, &variable.writes);
        let mut updates = vec![];
        let name = self.doc.source(read);
        let mut result = unions::Results::new(&self.paths);
        if let Some(prior) = self.binding(proc, name) {
            result.add_type(match conditions::joined_at(prior, proc) {
                Some(root) => self.joined_type(root, prior, depth + 1),
                None => self.hint_type(prior),
            })?;
        }
        for &write in writes {
            let assign = binding_parent(write)?;
            // A compound write reads the variable first.
            if assign.kind() == "op_assign"
                && crate::index::logical_assignment(self.doc, assign).is_none()
            {
                if !operand {
                    updates.push(assign);
                }
                continue;
            }
            let value = assign.child_by_field_name("rhs")?;
            if crate::syntax::offsets(self.doc.source(value), name)
                .next()
                .is_some()
            {
                result.add(UNKNOWN, false)?;
            } else if assign.kind() == "op_assign" {
                result.add_type(self.hint_type(value))?;
            } else {
                result.add_type(self.hint_type(write))?;
            }
        }
        let mut result = result.finish();
        for update in updates {
            result = self.add_update(result, self.hint_type(update))?;
        }
        result
    }
}
