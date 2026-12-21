use super::{Ctx, Node, Receiver, returns::Results, unions};
use crate::{
    index::{ParameterKind, declared_spelling},
    parameters::Call,
    types::unions::UNKNOWN,
};
use microlite_types::Limits;

enum Reads {
    Inputs,
    Operations,
    UnguardedReceivers,
}

pub(super) use crate::index::default_value;

// A fallback's operands can reach the surrounding destination unchanged.
// The left side of && only contributes a falsey value, so it cannot be
// constrained by the destination of the right side.
fn input_value(mut value: Node) -> Option<Node> {
    loop {
        let parent = value.parent()?;
        match parent.kind() {
            "expressions" if parent.named_child_count() == 1 => {}
            "or" | "and" => {
                let (left, right) = super::conditions::operands(parent)?;
                let reaches_slot = match parent.kind() {
                    "and" => value == right && !matches!(left.kind(), "false" | "nil"),
                    _ => value == left || left.kind() != "true",
                };
                if !reaches_slot {
                    return None;
                }
            }
            _ => return Some(value),
        }
        value = parent;
    }
}

impl<'a> Ctx<'a> {
    /// Show an example separately from the declaration type. Same-file
    /// calls cannot establish the contract of a reopened class.
    pub fn private_argument_example(&self, node: Node<'a>) -> Option<Receiver> {
        let id = self.binding(node, self.doc.source(node))?;
        let param = id.parent()?;
        if param.kind() != "param" || param.child_by_field_name("type").is_some() {
            return None;
        }
        let def = param.parent()?.parent()?;
        let method = self.declared_method(def.child_by_field_name("name")?)?;
        if !method.private || method.generated || method.name == "initialize" {
            return None;
        }
        let slot = method
            .parameters
            .iter()
            .position(|p| p.name == self.doc.source(id))?;
        let mut example = None;
        for (i, (start, name)) in self.doc.text.match_indices(&method.name).enumerate() {
            if i >= 64 || (self.cancelled)() {
                return None;
            }
            let Some(token) = self
                .doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(start, start + name.len())
            else {
                continue;
            };
            let Some(call) = token
                .parent()
                .filter(|p| p.kind() == "call" && p.child_by_field_name("method") == Some(token))
            else {
                continue;
            };
            let targets = self.resolved_targets(token, start, false);
            if !targets.iter().any(|(_, d)| std::ptr::eq(*d, method)) {
                continue;
            }
            if targets.len() != 1 {
                return None;
            }
            let arg = crate::parameters::argument_for(self.doc, call, method, slot)??;
            let ty = self.hint_type(arg)?;
            if ty.name.has_unknown_arm() || example.as_ref().is_some_and(|old| old != &ty) {
                return None;
            }
            example = Some(ty);
        }
        example
    }

    pub(super) fn hint_parameter(&self, param: Node<'a>) -> Option<Receiver> {
        let params = param.parent()?;
        let method = params.parent()?;
        if method.kind() == "block" {
            if let Some(name) = self.block_parameter_type(param, 0) {
                return Some(Receiver { name, class: false });
            }
            let id = param.child_by_field_name("name")?;
            let call = method.parent()?;
            let receiver = call.child_by_field_name("receiver")?;
            if let Some(recv) = self.hint_type(receiver) {
                let member = self.doc.source(call.child_by_field_name("method")?);
                // Do not guess past explicit block contracts or macros.
                if self.lookup(&recv, member, true).iter().any(|(_, d)| {
                    d.macro_scope.is_some()
                        || d.parameters
                            .iter()
                            .any(|p| p.kind == ParameterKind::Block && p.ty.is_some())
                }) {
                    return None;
                }
                return self.solve_receiver(id, super::structural::Goal::UnresolvedYield);
            }
            return self.structural_receiver(id);
        }
        if method.kind() != "method_def" || param.kind() != "param" {
            return None;
        }
        let id = param.child_by_field_name("name")?;
        let owner = self.implicit(param);
        // An explicit instance field annotation survives overloaded constructors.
        if !owner.class && id.kind() == "instance_var" && self.typed_field(id) {
            return self.field_type(&owner, self.doc.source(id));
        }
        // Infer a declaration once, independently of who calls it. Actual
        // arguments specialize the indexed summary at each individual call.
        let default = default_value(param);
        if let Some(value) = default
            && value.kind() != "nil"
        {
            return self.hint_type(value).filter(|ty| ty.name != "Nil");
        }
        let name = self.doc.source(method.child_by_field_name("name")?);
        let required = if !owner.name.is_empty()
            && name != "initialize"
            && let Some(ty) = self.inherited_parameter(param, &owner, name)
        {
            ty
        } else {
            self.parameter_requirement(method, id)
                .or_else(|| self.structural_receiver(id))?
        };
        if default.is_some() {
            return Some(self.paths.member(&unions::optional(&required.name)?));
        }
        Some(required)
    }

    pub(super) fn input_reads(&self, id: Node<'a>) -> Option<Vec<Node<'a>>> {
        self.live_reads(id, Reads::Inputs)
    }

    // A non-nil check can expose operations on an optional input. It
    // doesn't establish that a typed argument accepts the original value.
    pub(super) fn structural_reads(&self, id: Node<'a>) -> Option<Vec<Node<'a>>> {
        self.live_reads(id, Reads::Operations)
    }

    // Follow one binding in the current tree. The spelling search is only a
    // prefilter; every result must be an identifier with this reaching write.
    fn live_reads(&self, id: Node<'a>, kind: Reads) -> Option<Vec<Node<'a>>> {
        use crate::index::flow::Guard;

        let scope = super::ancestors(id).find(|n| super::is_scope(n.kind()))?;
        if !matches!(scope.kind(), "method_def" | "block") || id.kind() != "identifier" {
            return None;
        }
        let body = scope.child_by_field_name("body")?;
        let source = self.doc.source(body);
        let spelling = self.doc.source(id);
        if Limits::reached("HINT_BODY_BYTES", source.len() > Limits::HINT_BODY_BYTES)
            || spelling.is_empty()
        {
            return None;
        }
        let write = (id.parent()?.kind() == "assign").then_some(id);
        let structural = matches!(kind, Reads::Operations);
        let mut writes =
            crate::index::conditions::ordered_writes(self.doc, body, spelling, structural);
        let mut reads = Vec::new();
        for (offset, _) in source.match_indices(spelling) {
            let start = body.start_byte() + offset;
            if start <= id.start_byte()
                || source[..offset].ends_with(crate::syntax::word)
                || source[offset + spelling.len()..].starts_with(crate::syntax::word)
            {
                continue;
            }
            let end = start + spelling.len();
            let Some(read) = body.named_descendant_for_byte_range(start, end) else {
                continue;
            };
            if read.kind() != "identifier" || read.byte_range() != (start..end) {
                continue;
            }
            // Spend the flow budget on the requested kind of evidence.
            // A keyword label is never a read of the same-named binding.
            let parent = read.parent()?;
            let relevant = match kind {
                Reads::Operations | Reads::UnguardedReceivers => {
                    parent.child_by_field_name("receiver") == Some(read)
                        || structural && matches!(parent.kind(), "assign" | "op_assign")
                }
                Reads::Inputs => {
                    let Some(value) = input_value(read) else {
                        continue;
                    };
                    let parent = value.parent()?;
                    match parent.kind() {
                        "named_expr" => parent.child_by_field_name("name") != Some(value),
                        "argument_list" | "array" | "hash_entry" | "type_declaration"
                        | "assign" => true,
                        _ => false,
                    }
                }
            };
            if !relevant
                || self.local(read) != Some(id)
                || super::ancestors(read)
                    .take_while(|&n| n != scope)
                    .any(|n| n.kind().starts_with("macro_"))
                || writes(read).as_deref() != Some(&[write])
                || !crate::index::conditions::guards_at(
                    self.doc,
                    Some(id),
                    read,
                    spelling,
                    |n, _| n.kind() == "identifier" && self.doc.source(n) == spelling,
                    |_| false,
                )
                .iter()
                .all(|guard| {
                    structural
                        && match guard {
                            Guard::Truth(true) => true,
                            Guard::Is(name, false) => name == "Nil",
                            _ => false,
                        }
                })
            {
                continue;
            }
            if Limits::reached("HINT_READS", reads.len() == Limits::HINT_READS) {
                return None;
            }
            reads.push(read);
        }
        Some(reads)
    }

    // A typed operation in this body restricts its input even if no one
    // calls the method. Keep the restriction open to subtypes and overrides.
    pub(super) fn input_bounds(&self, method: Node<'a>, id: Node<'a>) -> Option<Vec<String>> {
        let body = method.child_by_field_name("body")?;
        if id.kind() != "identifier"
            || Limits::reached(
                "HINT_STATEMENTS",
                body.named_child_count() > Limits::HINT_STATEMENTS,
            )
        {
            return None;
        }
        let mut bounds = Vec::new();
        for read in self.input_reads(id)? {
            if let Some(ty) = self.input_requirement(method, read)
                && !bounds.contains(&ty)
            {
                bounds.push(ty);
            }
        }
        Some(bounds)
    }

    fn parameter_requirement(&self, method: Node<'a>, id: Node<'a>) -> Option<Receiver> {
        let bounds = self.input_bounds(method, id)?;
        // An input may be passed to both a base and a more specific API.
        // Use a stated bound only if it satisfies every other restriction.
        let mut viable = bounds.iter().filter(|ty| {
            bounds.iter().all(|other| {
                *ty == other
                    || (unions::members(ty).len() == 1 && self.resolved_rank(ty, other) > 0)
            })
        });
        let bound = viable.next()?;
        if viable.next().is_some() {
            return None;
        }
        if let Some(receiver) = self.refine_bound(id, bound) {
            return Some(receiver);
        }
        let mut result = Results::new(&self.paths);
        result.add(bound, false)?;
        result.add(UNKNOWN, false)?;
        result.finish()
    }

    // A destination typed Base? accepts a Child. Narrow it only if a
    // direct, unguarded send requires more than the destination provides.
    fn refine_bound(&self, id: Node<'a>, bound: &str) -> Option<Receiver> {
        let destination = self.paths.member(bound);
        for read in self.live_reads(id, Reads::UnguardedReceivers)? {
            let expr = read.parent()?;
            let Some(call) = Call::from_expr(self.doc, expr) else {
                continue;
            };
            let name = self.call_name(expr, call.method);
            if matches!(
                name.as_str(),
                "is_a?" | "responds_to?" | "nil?" | "as" | "as?"
            ) || !self.lookup(&destination, &name, true).is_empty()
            {
                continue;
            }
            let inferred = self.structural_receiver(id)?;
            let arms = inferred.alternatives(&self.paths)?;
            let [actual] = arms.as_slice() else {
                return None;
            };
            if self.resolved_rank(&actual.name, bound) == 0 {
                return None;
            }
            if !self.lookup(actual, &name, true).is_empty() {
                return Some(inferred);
            }
        }
        None
    }

    /// Compare a proposed result with the restriction on its immediate consumer.
    /// A zero rank warrants review because another overload may still accept it.
    pub fn result_requirement(
        &self,
        expr: Node<'a>,
        proposed: Option<&str>,
    ) -> Option<(String, Option<bool>)> {
        let scope = crate::syntax::ancestors(expr)
            .find(|n| n.kind() == "method_def")
            .unwrap_or(self.doc.tree.root_node());
        let bound = self
            .selected_requirement(expr)
            .or_else(|| self.input_requirement(scope, expr))?;
        let matches =
            proposed.map(|ty| self.resolved_rank(&self.resolve_type(expr, ty), &bound) > 0);
        Some((bound, matches))
    }

    // A result already has a type, so normal overload resolution can
    // select a slot even when parameter inference cannot assume one.
    fn selected_requirement(&self, expr: Node<'a>) -> Option<String> {
        let value = input_value(expr)?;
        let arg = value
            .parent()
            .filter(|p| p.kind() == "named_expr")
            .unwrap_or(value);
        let list = arg.parent().filter(|p| p.kind() == "argument_list")?;
        let call = Call::expanded(self.doc, list.parent()?)?;
        let index = call.args.iter().position(|a| a.node == arg)?;
        let targets = self.resolved_targets(call.method, call.method.start_byte(), false);
        let [(_, d)] = targets.as_slice() else {
            return None;
        };
        if d.macro_scope.is_some() || super::forall::variables(d).is_some() {
            return None;
        }
        let slot = &d.parameters[call.mapping(d, true)?[index]];
        if !matches!(slot.kind, ParameterKind::Positional | ParameterKind::Named) {
            return None;
        }
        let bound = self.restriction_type(call.method, d.owner(), slot.ty.as_deref()?);
        (bound != UNKNOWN).then_some(bound)
    }

    // Follow the value into its slot, without projecting a member restriction
    // back onto its receiver (e.g. consume(x.value) says nothing about x).
    fn input_requirement(&self, method: Node<'a>, read: Node<'a>) -> Option<String> {
        let value = input_value(read)?;
        let parent = value.parent()?;
        let (owner, field) = match parent.kind() {
            "array" => (parent, "of"),
            "hash_entry" => {
                let field = if parent.named_child(0)? == value {
                    "of_key"
                } else {
                    "of_value"
                };
                (parent.parent()?, field)
            }
            "type_declaration" if parent.child_by_field_name("value") == Some(value) => {
                (parent, "type")
            }
            _ => {
                let arg = if parent.kind() == "named_expr" {
                    parent
                } else {
                    value
                };
                let expr = match arg.parent()? {
                    list if list.kind() == "argument_list" => list.parent()?,
                    assign
                        if assign.kind() == "assign"
                            && assign.child_by_field_name("rhs") == Some(value) =>
                    {
                        assign
                            .child_by_field_name("lhs")
                            .filter(|n| matches!(n.kind(), "index_call" | "assign_call"))?
                    }
                    _ => return None,
                };
                let call = Call::from_expr(self.doc, expr)?;
                let index = call.args.iter().position(|a| a.node == arg)?;
                return self.required_argument(expr, &call, index, read);
            }
        };
        if owner.has_error() {
            return None;
        }
        let name = if field == "type" {
            crate::index::declared_spelling(self.doc, owner)?
        } else {
            let ty = owner
                .children_by_field_name(field, &mut owner.walk())
                .find(Node::is_named)?;
            self.doc.source(ty)
        };
        let scope = self.owner(owner);
        let vars = method.child_by_field_name("forall");
        if super::forall::any_name(name, |word| {
            word == UNKNOWN
                || self.type_parameter(&scope, word).is_some()
                || vars.is_some_and(|vars| {
                    vars.named_children(&mut vars.walk())
                        .any(|v| self.doc.source(v) == word)
                })
        }) {
            return None;
        }
        Some(self.resolve_type(owner, name))
    }

    fn required_argument(
        &self,
        expr: Node<'a>,
        call: &Call<'a>,
        index: usize,
        read: Node<'a>,
    ) -> Option<String> {
        let (recv, name, external) = self.dispatch(expr, 0)?;
        let candidates = self.call_targets(expr, &recv, &name, external);
        if Limits::reached(
            "HINT_CANDIDATES",
            candidates.len() > Limits::HINT_CANDIDATES,
        ) {
            return None;
        }
        let mut bounds = Vec::new();
        for (_, callee) in candidates {
            let Some(map) = call.mapping(callee, true) else {
                continue;
            };
            let slot = &callee.parameters[map[index]];
            let restriction = slot.ty.as_deref()?;
            if restriction == UNKNOWN
                || callee.macro_scope.is_some()
                || callee.signature.contains("forall")
                || !matches!(slot.kind, ParameterKind::Positional | ParameterKind::Named)
            {
                return None;
            }
            let ty = self.specialize(&recv, callee.owner(), restriction)?;
            if !bounds.contains(&ty) {
                bounds.push(ty);
            }
        }
        if bounds.len() <= 1 {
            return bounds.pop();
        }
        self.matching_bound(read, bounds)
    }

    // An ancestor's positional restriction is evidence for one path into
    // an untyped override. Keep that evidence partial, and require compatible
    // signatures to agree on the same parameter name, position and type.
    fn inherited_parameter(
        &self,
        param: Node<'a>,
        owner: &Receiver,
        name: &str,
    ) -> Option<Receiver> {
        let list = param.parent()?;
        let params: Vec<_> = list.named_children(&mut list.walk()).collect();
        if params.iter().any(|n| n.kind() != "param") {
            return None;
        }
        let pos = params.iter().position(|&n| n == param)?;
        let id = self.doc.source(param.child_by_field_name("name")?);
        let mut evidence = None;
        let mut covered = false;
        'candidate: for (_, d) in self
            .methods(owner)
            .filter(|(_, d)| owner.name != d.owner() && d.name == name)
        {
            let fixed = d
                .parameters
                .iter()
                .take_while(|p| p.kind == ParameterKind::Positional)
                .count();
            if d.accepts_block()
                || d.signature.contains("forall")
                || pos >= fixed
                || d.parameters[fixed..]
                    .iter()
                    .any(|p| p.kind != ParameterKind::Splat)
                || (params.len() > fixed && d.parameters.len() == fixed)
                || d.parameters.iter().skip(params.len()).any(|p| p.required)
            {
                continue;
            }
            // All arms must fit one inherited signature. Other overloads
            // that cover only some arms can still conflict on this slot.
            let mut complete = true;
            for (&node, parent) in params.iter().zip(&d.parameters[..fixed]) {
                let Some((actual, wanted)) =
                    declared_spelling(self.doc, node).zip(parent.ty.as_deref())
                else {
                    continue;
                };
                if actual == UNKNOWN || wanted == UNKNOWN {
                    continue;
                }
                let actual = self.resolve_type(node, actual);
                let arms = unions::members(&actual);
                if Limits::reached("HINT_ARMS", arms.len() > Limits::HINT_ARMS) {
                    return None;
                }
                let matching = arms
                    .iter()
                    .filter(|arm| self.restriction_rank(node, d.owner(), arm, wanted) != 0)
                    .count();
                if matching == 0 {
                    continue 'candidate;
                }
                complete &= matching == arms.len();
            }
            let p = &d.parameters[pos];
            if p.name != id {
                return None;
            }
            // An unrestricted intermediate override adds no evidence.
            // A more distant ancestor can still supply a partial type.
            let Some(restriction) = p.ty.as_deref().filter(|ty| *ty != UNKNOWN) else {
                continue;
            };
            covered |= complete;
            let ty = self.specialize(owner, d.owner(), restriction)?;
            if evidence.as_ref().is_some_and(|prev| prev != &ty) {
                return None;
            }
            evidence = Some(ty);
        }
        if !covered {
            return None;
        }
        let mut result = Results::new(&self.paths);
        result.add(&evidence?, false)?;
        result.add(UNKNOWN, false)?;
        result.finish()
    }
}
