use super::{Analysis, Node, Receiver, returns::Results, unions};
use crate::{
    analysis::unions::UNKNOWN,
    index::{ParameterKind, declared_type},
    parameters::Call,
};

impl<'a> Analysis<'a> {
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
        if let Some(value) = param
            .children_by_field_name("default", &mut param.walk())
            .find(Node::is_named)
        {
            return self.hint_type(value).filter(|ty| ty.name != "Nil");
        }
        let name = self.doc.source(method.child_by_field_name("name")?);
        if !owner.name.is_empty()
            && name != "initialize"
            && let Some(ty) = self.inherited_parameter(param, &owner, name)
        {
            return Some(ty);
        }
        self.parameter_requirement(method, id)
            .or_else(|| self.structural_receiver(id))
    }

    // Follow one binding in the current tree. The spelling search is only a
    // prefilter; every result must be an identifier with this reaching write.
    pub(super) fn input_reads(&self, id: Node<'a>) -> Option<Vec<Node<'a>>> {
        let scope = super::ancestors(id).find(|n| super::is_scope(n.kind()))?;
        if !matches!(scope.kind(), "method_def" | "block") || id.kind() != "identifier" {
            return None;
        }
        let body = scope.child_by_field_name("body")?;
        let source = self.doc.source(body);
        let spelling = self.doc.source(id);
        if source.len() > 65536 || spelling.is_empty() {
            return None;
        }
        let write = (id.parent()?.kind() == "assign").then_some(id);
        let mut reads = Vec::new();
        for (offset, _) in source.match_indices(spelling) {
            let start = body.start_byte() + offset;
            if start <= id.start_byte()
                || source[..offset].ends_with(crate::occurrences::word)
                || source[offset + spelling.len()..].starts_with(crate::occurrences::word)
            {
                continue;
            }
            let end = start + spelling.len();
            let Some(read) = body.named_descendant_for_byte_range(start, end) else {
                continue;
            };
            if read.kind() != "identifier"
                || read.byte_range() != (start..end)
                || self.local(read) != Some(id)
                || super::ancestors(read)
                    .take_while(|&n| n != scope)
                    .any(|n| n.kind().starts_with("macro_"))
                || self.doc.writes_before(body, read, &mut 512).as_deref() != Some(&[write])
                || !self
                    .doc
                    .guards_at(
                        Some(id),
                        read,
                        spelling,
                        |n, _| n.kind() == "identifier" && self.doc.source(n) == spelling,
                        |_| false,
                    )
                    .is_empty()
            {
                continue;
            }
            if reads.len() == 128 {
                return None;
            }
            reads.push(read);
        }
        Some(reads)
    }

    // A typed operation in this body restricts its input even if no one
    // calls the method. Keep the restriction open to subtypes and overrides.
    fn parameter_requirement(&self, method: Node<'a>, id: Node<'a>) -> Option<Receiver> {
        let body = method.child_by_field_name("body")?;
        if id.kind() != "identifier" || body.named_child_count() > 128 {
            return None;
        }
        let mut requirement: Option<String> = None;
        let mut budget = 128usize;
        for stmt in body
            .named_children(&mut body.walk())
            .filter(|n| !n.is_extra())
        {
            // A call inside a guard, loop or nested block imposes a
            // requirement only on the paths that reach it.
            let expr = match stmt.kind() {
                "call" | "index_call" => stmt,
                "assign" => stmt.child_by_field_name("rhs")?,
                _ => break,
            };
            if !self.doc.source(expr).contains(self.doc.source(id)) {
                continue;
            }
            let Some(call) = Call::from_expr(self.doc, expr) else {
                continue;
            };
            for (i, arg) in call.args.iter().enumerate() {
                let value = if arg.name.is_some() {
                    arg.node.named_child(1)?
                } else {
                    arg.node
                };
                if value.kind() != "identifier"
                    || self.doc.source(value) != self.doc.source(id)
                    || self.doc.writes_before(body, value, &mut budget)?.as_slice() != [None]
                {
                    continue;
                }
                if let Some(ty) = self.required_argument(expr, &call, i) {
                    if requirement.as_ref().is_some_and(|prev| prev != &ty) {
                        return None;
                    }
                    requirement = Some(ty);
                }
            }
        }
        let mut result = Results::default();
        result.add(&requirement?, false)?;
        result.add(UNKNOWN, false)?;
        result.finish()
    }

    // The local input is still symbolic. Only use a restriction shared
    // by every overload that accepts these labels, arity and block.
    fn required_argument(&self, expr: Node<'a>, call: &Call<'a>, index: usize) -> Option<String> {
        let (recv, name, external) = self.dispatch(expr, 0)?;
        let candidates = self.call_targets(expr, &recv, &name, external);
        if candidates.len() > 128 {
            return None;
        }
        let mut expected = None;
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
            let ty = self.specialize(&recv, &callee.owner, restriction)?;
            if expected.as_ref().is_some_and(|prev| prev != &ty) {
                return None;
            }
            expected = Some(ty);
        }
        expected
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
            .filter(|(_, d)| d.owner != owner.name && d.name == name)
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
                    declared_type(self.doc, node).zip(parent.ty.as_deref())
                else {
                    continue;
                };
                if actual == UNKNOWN || wanted == UNKNOWN {
                    continue;
                }
                let actual = self.resolve_type(node, actual);
                let arms = unions::members(&actual);
                if arms.len() > 64 {
                    return None;
                }
                let matching = arms
                    .iter()
                    .filter(|arm| self.restriction_rank(node, &d.owner, arm, wanted) != 0)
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
            let ty = self.specialize(owner, &d.owner, restriction)?;
            if evidence.as_ref().is_some_and(|prev| prev != &ty) {
                return None;
            }
            evidence = Some(ty);
        }
        if !covered {
            return None;
        }
        let mut result = Results::default();
        result.add(&evidence?, false)?;
        result.add(UNKNOWN, false)?;
        result.finish()
    }
}
