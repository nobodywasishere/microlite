//! Structural requirements come from operations on one binding in this
//! method. The visible program supplies possible implementations, never a
//! closed universe of types. Even a unique witness stays partial.
use microlite_index::DeclarationKind;
mod blocks;
mod forward;
mod mixins;

use super::{Ctx, Node, Receiver, unions};
use crate::{index::Declaration, parameters::Call};
use microlite_types::Limits;
use microlite_types::traced_type;
use std::{collections::BTreeSet, rc::Rc};

#[derive(Default)]
pub(super) struct Evidence<'a> {
    methods: super::outcome::Memo<String, Rc<[&'a Declaration]>>,
    arguments: super::outcome::Memo<usize, Option<String>>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Goal<'a> {
    Binding,
    UnresolvedYield,
    Result(Node<'a>),
    Operation(Node<'a>),
}

struct Requirement<'a> {
    expr: Node<'a>,
    name: String,
    call: Call<'a>,
    owners: BTreeSet<&'a str>,
}

impl<'a> Ctx<'a> {
    pub(super) fn structural_receiver(&self, id: Node<'a>) -> Option<Receiver> {
        self.solve_receiver(id, Goal::Binding)
    }

    // Even when two implementations are indistinguishable, they may
    // agree on the type of an operation. Project only an actual use of
    // an open input. Missing names and failed explicit types stay unknown.
    pub(super) fn structural_result(&self, expr: Node<'a>) -> Option<Receiver> {
        let call = if expr.kind() == "implicit_object_call" {
            // The solver will require this exact send to be among the
            // operations proven to run on the original receiver.
            let block = super::ancestors(expr)
                .find(|n| n.kind() != "implicit_object_call")
                .filter(|n| n.kind() == "block_argument")?;
            block.parent()?.parent()?
        } else {
            expr
        };
        let id = self.open_parameter(call)?;
        let result = self.solve_receiver(id, Goal::Result(expr))?;
        if call == expr
            && let Some(skipped) = self.skipped_block_result(id, call)
        {
            let mut values = unions::Results::new(&self.paths);
            values.add_type(Some(result))?;
            values.add_type(Some(skipped))?;
            return values.finish();
        }
        Some(result)
    }

    pub(super) fn open_parameter(&self, expr: Node<'a>) -> Option<Node<'a>> {
        self.open_binding(expr.child_by_field_name("receiver")?)
    }

    fn open_binding(&self, read: Node<'a>) -> Option<Node<'a>> {
        let id = self.local(read)?;
        let param = id.parent()?;
        if param.kind() != "param"
            || param.parent()?.parent()?.kind() != "method_def"
            || super::hint_params::default_value(param).is_some_and(|v| v.kind() != "nil")
            || super::declared_spelling(self.doc, param).is_some_and(|t| t != unions::UNKNOWN)
        {
            return None;
        }
        Some(id)
    }

    // Follow plain value copies in the same scope. A read must still see
    // exactly the original write, even inside a branch or captured block.
    fn receiver_uses(&self, id: Node<'a>) -> Option<Vec<Node<'a>>> {
        let mut pending = vec![id];
        let mut uses = Vec::new();
        let mut budget = Limits::STRUCTURAL_COPIES;
        while let Some(id) = pending.pop() {
            budget = budget.checked_sub(1).or_else(|| {
                Limits::hit("STRUCTURAL_COPIES");
                None
            })?;
            for read in self.structural_reads(id)? {
                let expr = read.parent()?;
                if expr.child_by_field_name("receiver") == Some(read)
                    || (expr.kind() == "op_assign" && expr.child_by_field_name("lhs") == Some(read))
                {
                    uses.push(expr);
                } else if expr.kind() == "assign"
                    && expr.child_by_field_name("rhs") == Some(read)
                    && expr.named_child_count() == 2
                    && let Some(lhs) = expr
                        .child_by_field_name("lhs")
                        .filter(|n| n.kind() == "identifier")
                {
                    pending.push(lhs);
                }
            }
        }
        Some(uses)
    }

    fn requirements(&self, id: Node<'a>, goal: Goal<'a>) -> Option<Vec<Requirement<'a>>> {
        let mut uses = self.receiver_uses(id)?;
        self.forward_input_operations(id, &mut uses)?;
        self.forward_yielded_operations(&mut uses)?;
        self.operations(uses, goal)
    }

    // Different receivers often require the same operation. Share the
    // declarations in program order, but check each call and charge each
    // walk separately. Keep one extra entry to detect exhaustion.
    fn operation_methods(&self, name: &str) -> Rc<[&'a Declaration]> {
        let methods = self.instance_methods_named(name);
        self.queries
            .dependencies
            .memo(&self.queries.structural.methods, name.to_owned(), |_| {
                methods
                    .map(|(_, method)| method)
                    .take(Limits::STRUCTURAL_VISITS.max(Limits::STRUCTURAL_BLOCK_VISITS) + 1)
                    .collect()
            })
    }

    fn operations(&self, uses: Vec<Node<'a>>, goal: Goal<'a>) -> Option<Vec<Requirement<'a>>> {
        let mut requirements = Vec::new();
        let mut remaining = Limits::STRUCTURAL_VISITS;
        let mut seen = BTreeSet::new();
        for expr in uses {
            let Some(call) = Call::from_expr(self.doc, expr) else {
                continue;
            };
            let name = self.call_name(expr, call.method);
            if matches!(
                name.as_str(),
                "is_a?" | "responds_to?" | "nil?" | "as" | "as?"
            ) {
                continue;
            }
            // Repeated identical sends consume only one requirement. Keep
            // distinct continuations, which may ask for different results.
            let mut signature = expr;
            while let Some(parent) = signature.parent()
                && (parent.child_by_field_name("receiver") == Some(signature)
                    || parent.kind() == "expressions" && parent.named_child_count() == 1)
            {
                signature = parent;
            }
            if let Some(parent) = signature.parent().filter(|n| n.kind() == "assign") {
                signature = parent;
            }
            if !seen.insert(self.doc.source(signature))
                && goal != Goal::Result(expr)
                && goal != Goal::Operation(expr)
            {
                continue;
            }
            let mut owners = BTreeSet::new();
            let mut declared = false;
            for &d in self.operation_methods(&name).iter() {
                remaining = remaining.checked_sub(1).or_else(|| {
                    Limits::hit("STRUCTURAL_VISITS");
                    None
                })?;
                // An inaccessible method says nothing about this receiver.
                if !self.accessible(expr, d) {
                    continue;
                }
                declared = true;
                if self.accepts_operation(&call, d) {
                    owners.insert(d.owner());
                }
            }
            // A missing declaration (including a half-typed name) says
            // nothing. A known operation with no matching shape conflicts.
            if !declared {
                continue;
            }
            if owners.is_empty()
                || Limits::reached(
                    "STRUCTURAL_REQUIREMENTS",
                    requirements.len() == Limits::STRUCTURAL_REQUIREMENTS,
                )
            {
                return None;
            }
            requirements.push(Requirement {
                expr,
                name,
                call,
                owners,
            });
        }
        Some(requirements)
    }

    fn implementations(&self, requirements: &[Requirement<'a>]) -> Option<BTreeSet<String>> {
        // Include declarations can be the only place two independent
        // parts of a contract meet. Verify owners using normal lookup so
        // reopenings and overrides obey the same rules as navigation.
        let mut candidates = BTreeSet::new();
        for req in requirements {
            candidates.extend(req.owners.iter().map(|s| s.to_string()));
        }
        if candidates.len() > 1
            && requirements
                .iter()
                .any(|req| req.name != requirements[0].name)
        {
            self.add_mixin_candidates(&mut candidates)?;
        }
        candidates.retain(|name| self.satisfies(name, requirements));
        Some(candidates)
    }

    fn satisfies(&self, name: &str, requirements: &[Requirement<'a>]) -> bool {
        let recv = self.paths.member(name);
        let lineage = self.lineage(&recv);
        requirements.iter().all(|req| {
            lineage.iter().any(|s| req.owners.contains(s.as_str()))
                && self
                    .lookup(&recv, &req.name, true)
                    .into_iter()
                    .any(|(_, d)| {
                        req.owners.contains(d.owner()) && self.accepts_operation(&req.call, d)
                    })
        })
    }

    // Intersect the argument slot of an outgoing call with operations on
    // the input. Missing SDK types and open interfaces cannot be ruled out.
    pub(super) fn matching_bound(&self, read: Node<'a>, bounds: Vec<String>) -> Option<String> {
        let requirements = self.requirements(self.local(read)?, Goal::Binding)?;
        let mut matched = Vec::new();
        for bound in bounds {
            let base = super::generics::base(&bound);
            if !self.contributing(base).any(|(_, index)| {
                index.constants.get(base).is_some_and(|ids| {
                    ids.iter().any(|&i| {
                        let d = &index.declarations[i];
                        matches!(d.kind, DeclarationKind::Class | DeclarationKind::Struct)
                            && !d.is_abstract()
                    })
                })
            }) {
                return None;
            }
            if self.satisfies(&bound, &requirements) {
                matched.push(bound);
            }
        }
        if matched.len() == 1 {
            return matched.pop();
        }
        // Overloads can still impose a common restriction. Keep the
        // nearest shared class, excluding universal roots and raw generics.
        let mut parents = self.lineage(&self.paths.member(matched.first()?));
        for ty in &matched[1..] {
            let lineage = self.lineage(&self.paths.member(ty));
            parents.retain(|name| lineage.contains(name));
        }
        parents
            .into_iter()
            .find(|name| {
                !matches!(name.as_str(), "Object" | "Value" | "Reference")
                    && self.type_parameters(name).is_none()
                    && self.contributing(name).any(|(_, index)| {
                        index.constants.get(name).is_some_and(|ids| {
                            ids.iter().any(|&i| {
                                matches!(
                                    index.declarations[i].kind,
                                    DeclarationKind::Class | DeclarationKind::Struct
                                )
                            })
                        })
                    })
            })
            .map(|ty| ty.to_string())
    }

    // F12 needs a single defining owner. Go to Implementation can keep all
    // concrete witnesses to the same set of body-local constraints.
    pub(super) fn structural_implementations(
        &self,
        expr: Node<'a>,
    ) -> Option<Vec<(&str, &Declaration)>> {
        // A plain local copy can carry the input to the queried send.
        // The forward walk below still checks that the same write reaches it.
        let mut read = expr.child_by_field_name("receiver")?;
        for _ in 0..Limits::STRUCTURAL_COPIES {
            let write = self.local(read)?.parent()?;
            if write.kind() != "assign" || write.named_child_count() != 2 {
                break;
            }
            read = write.child_by_field_name("rhs")?;
        }
        let id = self.open_binding(read)?;
        let Some(mut requirements) = self.requirements(id, Goal::Operation(expr)) else {
            return Some(vec![]);
        };
        // A guarded operation constrains this branch only. Do not add it to
        // the unconditional facts used by inference or other call sites.
        let mut guards = Vec::new();
        if !requirements.iter().any(|req| req.expr == expr) {
            let site = expr.child_by_field_name("receiver")?;
            let binding = self.local(site)?;
            guards = self.binding_guards(Some(binding), site, self.doc.source(binding));
            if guards.is_empty() {
                return None;
            }
            let selected = self.operations(vec![expr], Goal::Operation(expr))?;
            if selected.is_empty() {
                return None;
            }
            requirements.extend(selected);
        }
        // Different destinations can supply different generic bindings for
        // the same class. Keep only candidates accepted by every destination.
        let method = id.parent()?.parent()?.parent()?;
        let bounds = self.input_bounds(method, id).unwrap_or_default();
        let mut matches = if bounds.is_empty() && guards.is_empty() {
            self.implementations(&requirements).unwrap_or_default()
        } else {
            let mut owners = BTreeSet::new();
            let families = bounds
                .iter()
                .flat_map(|b| unions::members(b))
                .collect::<BTreeSet<_>>();
            // A descendant may pass a guard and inherit every required method.
            if families.is_empty() {
                owners.extend(
                    self.implementation_types()
                        .into_iter()
                        .filter(|name| !self.is_abstract_type(name))
                        .map(str::to_owned),
                );
            }
            for part in families {
                let base = self.paths.member(part);
                owners.extend(
                    self.concrete_implementors(&base)
                        .into_iter()
                        .map(|r| r.name.to_string()),
                );
                owners.insert(base.name.to_string());
            }
            owners.retain(|name| {
                bounds
                    .iter()
                    .all(|bound| self.resolved_rank(name, bound) > 0)
                    && self.satisfies(name, &requirements)
                    && (guards.is_empty()
                        || self
                            .guarded_type(Some(self.paths.member(name)), &guards, |t| {
                                Some(self.resolve_type(expr, t))
                            })
                            .is_some_and(|ty| ty.name == name.as_str()))
            });
            owners
        };
        if self
            .refine_chains(id, &requirements, &mut matches, &mut {
                Limits::STRUCTURAL_FUEL
            })
            .is_none()
        {
            return Some(vec![]);
        }
        // Rank overloads independently. A precise overload on one candidate
        // cannot shadow a broader signature on an unrelated receiver.
        let mut results = Vec::new();
        'candidate: for owner in matches {
            let recv = self.open_receiver(&owner);
            let mut selected = Vec::new();
            for req in &requirements {
                let mut methods = self.lookup(&recv, &req.name, true);
                methods.retain(|(_, d)| {
                    self.accessible(req.expr, d)
                        && !d.is_abstract()
                        && d.kind == DeclarationKind::Method
                });
                let methods = self.applicable_overloads(req.expr, &recv, methods);
                if methods.is_empty() {
                    continue 'candidate;
                }
                if req.expr == expr {
                    selected = methods;
                }
            }
            results.extend(selected);
        }
        Some(results)
    }

    // Parentheses and a local assignment do not end a chain. Only follow
    // reads that still see the assigned value.
    fn continuations(&self, id: Node<'a>, mut expr: Node<'a>) -> Vec<Node<'a>> {
        while let Some(parent) = expr.parent()
            && parent.kind() == "expressions"
            && parent.named_child_count() == 1
        {
            expr = parent;
        }
        let Some(parent) = expr.parent() else {
            return Vec::new();
        };
        if parent.child_by_field_name("receiver") == Some(expr) {
            return vec![parent];
        }
        let binding = if parent.kind() == "assign"
            && parent.child_by_field_name("rhs") == Some(expr)
            && parent.named_child_count() == 2
        {
            parent
                .child_by_field_name("lhs")
                .filter(|n| n.kind() == "identifier")
        } else if matches!(parent.kind(), "argument_list" | "named_expr")
            && super::ancestors(expr)
                .find(|n| n.kind() == "method_def")
                .is_some_and(|method| method.byte_range().contains(&id.start_byte()))
        {
            // A helper can use the result just like a local copy. Only
            // cross this boundary from the original binding's method.
            self.forwarded_parameter(expr)
        } else {
            None
        };
        binding
            .and_then(|id| self.receiver_uses(id))
            .unwrap_or_default()
    }

    // Several overloads can supply the same result. Specialize a shared
    // return annotation once before following the next call in the chain.
    fn chain_outputs(
        &self,
        receiver: &Receiver,
        call: &Call<'a>,
        name: &str,
        fuel: &mut u8,
    ) -> Option<Vec<Receiver>> {
        if receiver.name == unions::UNKNOWN {
            return Some(vec![receiver.clone()]);
        }
        let mut seen = BTreeSet::new();
        let mut results = Vec::new();
        for method @ (_, d) in self.lookup(receiver, name, true) {
            if !self.accepts_operation(call, d) {
                continue;
            }
            if let Some(crate::index::Summary::Named(ty)) = self.indexed_summary(d)
                && !d.has_forall()
                && !seen.insert((d.owner(), ty.as_str()))
            {
                continue;
            }
            // An unbound result slot could support the rest of the chain.
            // Don't prefer a concrete reader just because its result is known.
            if self.open_result_slot(receiver, d) {
                return Some(vec![self.paths.member(unions::UNKNOWN)]);
            }
            if let Some(value) = self.detached_result(receiver, &[method], fuel)
                && !results.contains(&value)
            {
                results.push(value);
            }
            if Limits::reached("STRUCTURAL_FUEL", *fuel == 0) {
                return None;
            }
        }
        Some(results)
    }

    // Keep the original owner attached to each result. Intersect independent
    // continuations so conflicting uses are insensitive to their order.
    fn refine_chains(
        &self,
        id: Node<'a>,
        requirements: &[Requirement<'a>],
        matches: &mut BTreeSet<String>,
        fuel: &mut u8,
    ) -> Option<()> {
        if !Limits::refine_structural(matches.len()) {
            return Some(());
        }
        let mut viable = matches.clone();
        for req in requirements {
            let mut pending = vec![(req.expr, None, Limits::STRUCTURAL_CHAIN)];
            while let Some((expr, sources, depth)) = pending.pop() {
                if depth == 0 {
                    continue;
                }
                let next = self.continuations(id, expr);
                if next.is_empty() {
                    continue;
                }
                let call = Call::from_expr(self.doc, expr)?;
                let name = self.call_name(expr, call.method);
                let mut results = Vec::new();
                for (owner, receiver) in sources.unwrap_or_else(|| {
                    matches
                        .iter()
                        .map(|owner| (owner, self.open_receiver(owner)))
                        .collect::<Vec<_>>()
                }) {
                    for value in self.chain_outputs(&receiver, &call, &name, fuel)? {
                        results.push((owner, value));
                    }
                }
                for send in next {
                    let Some(call) = Call::from_expr(self.doc, send) else {
                        continue;
                    };
                    let name = self.call_name(send, call.method);
                    let supported = results
                        .iter()
                        .filter(|(_, value)| {
                            value.name == unions::UNKNOWN
                                || self.supports_send(value, &call, &name, depth)
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    // A missing or half-typed method contributes no evidence.
                    if supported
                        .iter()
                        .any(|(_, value)| value.name != unions::UNKNOWN)
                    {
                        viable.retain(|owner| supported.iter().any(|(key, _)| *key == owner));
                        pending.push((send, Some(supported), depth - 1));
                    }
                }
            }
        }
        *matches = viable;
        Some(())
    }

    pub(super) fn solve_receiver(&self, id: Node<'a>, goal: Goal<'a>) -> Option<Receiver> {
        if self.options.renaming || id.kind() != "identifier" || self.expansion.is_some() {
            return None;
        }
        let requirements = self.requirements(id, goal)?;
        let distinct = requirements
            .iter()
            .any(|req| req.name != requirements[0].name);
        // A failed projection from a known block call may signal a bad
        // binding. Require independent operations before suggesting a type.
        if !distinct && goal == Goal::UnresolvedYield {
            return None;
        }
        let mut matches = self.implementations(&requirements)?;
        let mut fuel = Limits::STRUCTURAL_FUEL;
        if Limits::refine_structural(matches.len())
            && let Goal::Result(expr) = goal
            && let Some(value) = self.open_slot(expr, &requirements, &matches)
        {
            return Some(value);
        }
        self.refine_chains(id, &requirements, &mut matches, &mut fuel)?;

        if let Goal::Operation(expr) = goal {
            let req = requirements.iter().find(|req| req.expr == expr)?;
            return self.shared_operation(req, &matches);
        }
        if let Goal::Result(expr) = goal {
            if !Limits::refine_structural(matches.len()) {
                return None;
            }
            let req = requirements.iter().find(|req| req.expr == expr)?;
            // Different instantiations of the same generic still share
            // methods. Keep each application intact for union dispatch.
            let mut result = unions::Results::new(&self.paths);
            for owner in &matches {
                result.add_type(Some(self.project(owner, req, &mut fuel)?))?;
            }
            result.add(unions::UNKNOWN, false)?;
            let result = result.finish()?;
            let mut families = unions::members(&result.name)
                .into_iter()
                .filter(|ty| !matches!(*ty, unions::UNKNOWN | "Nil"))
                .map(|ty| {
                    let (base, class) =
                        super::Syntax::instance(ty).map_or((ty, false), |t| (t, true));
                    (super::generics::base(base), class)
                });
            if let Some(first) = families.next()
                && families.any(|ty| ty != first)
            {
                return None;
            }
            return Some(result);
        }

        // A descendant adding no required capability is not a second
        // independent solution. Keep the least restrictive contract.
        let mut roots = matches.iter().filter(|name| {
            requirements
                .iter()
                .any(|req| req.owners.contains(name.as_str()))
                || !self
                    .lineage(&self.paths.member(name))
                    .iter()
                    .skip(1)
                    .any(|parent| matches.contains(parent.as_str()))
        });
        let first = roots.next()?;
        let found = if roots.next().is_none() {
            first.clone()
        } else {
            // Unrelated implementations may still share one named
            // interface that supplies part of the required protocol.
            let mut shared = self.lineage(&self.paths.member(first));
            shared.retain(|parent| {
                if !matches.contains(parent.as_str()) && self.satisfies(parent, &requirements) {
                    // A base returning self can still describe descendants
                    // whose result supports more operations. An unrelated
                    // result would hide what the viable overrides return.
                    return distinct
                        && requirements.iter().all(|req| {
                            req.owners.contains(parent.as_str())
                                && (self.continuations(id, req.expr).is_empty()
                                    || self
                                        .project(parent, req, &mut fuel)
                                        .is_some_and(|r| !r.class && r.name == parent.as_str()))
                        });
                }
                requirements
                    .iter()
                    .any(|req| req.owners.len() == 1 && req.owners.contains(parent.as_str()))
            });
            for owner in &matches {
                let parents = self.lineage(&self.paths.member(owner));
                shared.retain(|s| parents.contains(s));
            }
            if shared.len() != 1 {
                return None;
            }
            shared.pop()?.to_string()
        };
        self.partial_receiver(&found)
    }

    fn open_result_slot(&self, receiver: &Receiver, method: &Declaration) -> bool {
        let slot = match self.indexed_summary(method) {
            Some(crate::index::Summary::Named(t)) => self.specialize(receiver, method.owner(), t),
            _ if matches!(method.name.as_str(), "[]" | "[]?") => {
                self.index_element(receiver, method)
            }
            _ => None,
        };
        slot.is_some_and(|ty| unions::members(&ty).contains(&unions::UNKNOWN))
    }

    // If one generic declaration can serve every read, its result slot
    // must support all of their continuations. This constrains T without
    // selecting a particular container or assuming all readers are alike.
    fn open_slot(
        &self,
        expr: Node<'a>,
        requirements: &[Requirement<'a>],
        owners: &BTreeSet<String>,
    ) -> Option<Receiver> {
        let reader = requirements.iter().find(|req| req.expr == expr)?;
        let reads: Vec<_> = requirements
            .iter()
            .filter(|req| req.name == reader.name)
            .collect();
        if reads.len() < 2 || reads.iter().any(|r| r.call.block.is_some()) {
            return None;
        }
        let uses: Vec<_> = reads
            .iter()
            .filter_map(|r| {
                r.expr
                    .parent()
                    .filter(|n| n.child_by_field_name("receiver") == Some(r.expr))
            })
            .collect();
        if uses.len() < 2 {
            return None;
        }
        let operations = self.operations(uses, Goal::Binding)?;
        if !operations.iter().any(|op| op.name != operations[0].name) {
            return None;
        }
        let open = owners.iter().any(|name| {
            let receiver = self.open_receiver(name);
            self.lookup(&receiver, &reader.name, true)
                .into_iter()
                .any(|(_, d)| {
                    self.open_result_slot(&receiver, d)
                        && reads.iter().all(|r| self.accepts_operation(&r.call, d))
                })
        });
        if !open {
            return None;
        }
        let mut values = self.implementations(&operations)?;
        if values.len() != 1 {
            return None;
        }
        self.partial_receiver(&values.pop_first()?)
    }

    fn partial_receiver(&self, owner: &str) -> Option<Receiver> {
        Some(self.paths.member(&unions::join([
            self.open_receiver(owner).name.as_str(),
            unions::UNKNOWN,
        ])?))
    }

    // An open T should not erase an enclosing application such as Page(T).
    fn open_receiver(&self, owner: &str) -> Receiver {
        let mut recv = self.paths.member(owner);
        if let Some(vars) = self.type_parameters(owner)
            && !vars.iter().any(|p| p.starts_with('*'))
        {
            let slots = vec![unions::UNKNOWN; vars.len()];
            recv.name = self
                .paths
                .typed(&traced_type!(format!("{owner}({})", slots.join(", "))));
        }
        recv
    }

    fn project(&self, owner: &str, req: &Requirement<'a>, fuel: &mut u8) -> Option<Receiver> {
        let recv = self.open_receiver(owner);
        let mut methods = self.lookup(&recv, &req.name, true);
        methods.retain(|(_, d)| self.accepts_operation(&req.call, d));
        // An open slot and a known result need not share a method origin.
        if methods.iter().any(|(_, d)| self.open_result_slot(&recv, d)) {
            return None;
        }
        if let Some(block) = req.call.block.filter(|b| b.kind() == "block_argument")
            && let [(_, method)] = methods.as_slice()
            && matches!(
                self.indexed_summary(method),
                Some(crate::index::Summary::BlockResult)
            )
        {
            *fuel = Limits::consume_summary(*fuel)?;
            let depth = Limits::depth_from_budget(*fuel);
            let source = self.block_input_for(None, &recv, methods, 1, 0, depth)?;
            return self.project_member(source, block.named_child(0)?, depth);
        }
        if methods.len() <= 1 {
            return self.detached_result(&recv, &methods, fuel);
        }
        // Keep independent known exits even if an overloaded reader
        // also delegates through a method we cannot yet summarize.
        let mut result = unions::Results::new(&self.paths);
        for method in methods {
            result.add_type(self.detached_result(&recv, &[method], fuel))?;
            if Limits::reached("STRUCTURAL_FUEL", *fuel == 0) {
                return None;
            }
        }
        result.finish()
    }

    // Only literals and explicit restrictions are independent evidence.
    // An open slot cannot supply its own type, even on a later overload.
    fn operation_argument(&self, value: Node<'a>) -> Option<String> {
        self.queries
            .dependencies
            .memo(&self.queries.structural.arguments, value.id(), |_| {
                let param = self
                    .local(value)?
                    .parent()
                    .filter(|n| n.kind() == "param")?;
                let ty = super::declared_spelling(self.doc, param)?;
                (ty != unions::UNKNOWN && unions::members(ty).len() == 1)
                    .then(|| self.resolve_type(param, ty))
            })
    }

    // Protected methods count only where the call itself may use them.
    fn accepts_operation(&self, call: &Call<'a>, method: &Declaration) -> bool {
        if !self.accessible(call.method, method) {
            return false;
        }
        let Some(slots) = call.mapping(method, true) else {
            return false;
        };
        let mut bound = std::collections::BTreeMap::new();
        call.args.iter().zip(slots).all(|(arg, slot)| {
            let Some(wanted) = method.parameters[slot].ty.as_deref() else {
                return true;
            };
            let value = if arg.name.is_some() {
                arg.node.named_child(1).unwrap_or(arg.node)
            } else {
                arg.node
            };
            let typed;
            let actual = if let Some(ty) = super::literal_spelling(self.doc, value) {
                ty
            } else if let Some(ty) = self.operation_argument(value) {
                typed = ty;
                typed.as_str()
            } else {
                return true;
            };
            if wanted == unions::UNKNOWN {
                return true;
            }
            if let Some((rank, vars)) = self.forall_match(
                || self.open_receiver(method.owner()),
                method,
                actual,
                wanted,
                None,
            ) {
                return rank > 0
                    && vars.into_iter().all(|(slot, ty)| {
                        bound
                            .insert(slot, ty.clone())
                            .is_none_or(|prior| prior == ty)
                    });
            }
            // T may be anything, but Container(T) still requires a Container.
            let Some(restriction) =
                self.specialize(&self.open_receiver(method.owner()), method.owner(), wanted)
            else {
                return true;
            };
            unions::members(&restriction).contains(&unions::UNKNOWN)
                || self.resolved_rank(actual, &restriction) > 0
                || self.implicit_cast(value, actual, &restriction).is_some()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::Reason, document::Document, index::Index, target::DEFAULT_TARGET};

    fn doc(text: &str) -> Document {
        Document::new(&mut crate::parser(), text.into(), 0)
    }

    #[test]
    fn declarations_are_shared_but_argument_evidence_is_local_to_the_expression() {
        let a = Index::collect(&doc("class Text; def write(value : String); end; end"));
        let b = Index::collect(&doc("class Count; def write(value : Int32); end; end"));
        let source = doc(
            r#"def render(text, count, other, value : String, n : Int32, unknown)
  text.write(value)
  count.write(value: n)
  other.write(unknown)
end"#,
        );
        let ctx = Ctx::new("app", &source, vec![("b", &b), ("a", &a)], &DEFAULT_TARGET);
        let methods = ctx.operation_methods("write");
        assert_eq!(
            methods.iter().map(|d| d.owner()).collect::<Vec<_>>(),
            ["Count", "Text"]
        );
        for (name, expected) in [
            ("text", Some("Text")),
            ("count", Some("Count")),
            ("other", None),
        ] {
            let offset = source.text.find(name).unwrap();
            let id = source
                .tree
                .root_node()
                .named_descendant_for_byte_range(offset, offset + name.len())
                .unwrap();
            let got = ctx.structural_receiver(id);
            assert_eq!(
                got.as_ref().map(|ty| ty.name.as_str()),
                expected.map(|name| format!("{name} | _")).as_deref(),
                "{name}"
            );
        }
        assert!(Rc::ptr_eq(&methods, &ctx.operation_methods("write")));
        assert_eq!(ctx.queries.structural.arguments.borrow().len(), 3);
    }

    #[test]
    fn cached_candidates_still_charge_the_full_visit_budget() {
        let lib = Index::collect(&doc(&format!(
            "class Writer\n{}end",
            "def write; end\n".repeat(Limits::STRUCTURAL_VISITS + 1)
        )));
        let source = doc("def render(x); x.write; end");
        let id = source
            .tree
            .root_node()
            .named_descendant_for_byte_range(11, 12)
            .unwrap();
        let ctx = Ctx::new("app", &source, vec![("lib", &lib)], &DEFAULT_TARGET);
        for _ in 0..2 {
            let result = ctx
                .queries
                .dependencies
                .capture(|| ctx.structural_receiver(id));
            assert_eq!(result.reason, Some(Reason::Limit("STRUCTURAL_VISITS")));
            assert!(result.value.is_none());
        }
    }
}
