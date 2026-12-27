use super::{Ctx, Declaration, Receiver, Summary, unions};
use crate::index::returns::{Arguments, CallShape, Exit, Source, Subscript};
use crate::parameters::{Dispatch, Mapped, Rank, map_slots, select};
use crate::types::unions::UNKNOWN;
use microlite_index::DeclarationKind;
use microlite_types::Limits;
use microlite_types::traced_type;
use tree_sitter::Node;

pub(super) use super::unions::Results;
type Candidates<'d> = Vec<(&'d str, &'d Declaration)>;

#[derive(Clone, Copy)]
pub(super) struct Inputs<'a, 'd> {
    pub node: Option<Node<'a>>,
    pub dispatch: &'d crate::parameters::Dispatch<'d>,
    pub vars: Option<&'d super::forall::Bindings<'d>>,
    pub block_result: Option<&'d Receiver>,
}

impl<'a> Ctx<'a> {
    // Even an absent summary can be the result of truncation. Propagate
    // that dependency before trying a fallback or selecting a single arm.
    pub(super) fn indexed_summary<'d>(&self, method: &'d Declaration) -> Option<&'d Summary> {
        let (summary, limited) = method.summary();
        self.queries.dependencies.read_summary(limited);
        summary
    }

    fn member_candidates(
        &self,
        target: &Receiver,
        name: &str,
        external: bool,
        arity: usize,
        block: bool,
    ) -> Candidates<'_> {
        let mut matches = self.lookup(target, name, external);
        matches.retain(|(_, d)| {
            use crate::index::ParameterKind::{Positional, Splat};
            let mut remaining = arity;
            for param in &d.parameters {
                match param.kind {
                    Positional if remaining > 0 => remaining -= 1,
                    Splat => remaining = 0,
                    _ if param.required => return false,
                    _ => {}
                }
            }
            remaining == 0 && d.accepts_block() == block
        });
        matches
    }

    pub(super) fn member_type(
        &self,
        target: &Receiver,
        name: &str,
        external: bool,
        arity: usize,
        block: Option<&Receiver>,
        budget: &mut u8,
    ) -> Option<Receiver> {
        if name.starts_with('@') {
            return self.field_result(target, name, budget);
        }
        let matches = self.member_candidates(target, name, external, arity, block.is_some());
        // A block argument alone does not imply that its value is returned.
        // In particular, Nil#try skips the block and returns the receiver.
        if let Some(output) = block
            && !output.name.is_unknown()
            && !matches.is_empty()
            && matches
                .iter()
                .all(|(_, d)| matches!(self.indexed_summary(d), Some(Summary::BlockResult)))
        {
            *budget = Limits::consume_summary(*budget)?;
            return Some(output.clone());
        }
        if !matches.is_empty()
            && self.constructs_receiver(target, name, matches.iter().map(|&(_, d)| d), budget)
        {
            return Some(Receiver {
                name: target.name.clone(),
                class: false,
            });
        }
        self.detached_result(target, &matches, budget)
    }

    // A projection has no argument expressions to rank overloads or bind a
    // method variable. Only export a result all viable declarations agree on.
    // Check the original restriction before a same-named constant can bind it.
    pub(super) fn detached_result(
        &self,
        target: &Receiver,
        matches: &[(&str, &Declaration)],
        budget: &mut u8,
    ) -> Option<Receiver> {
        let mut result = None;
        let mut recursive = None;
        for (_, method) in matches {
            let summary = self.indexed_summary(method);
            if method.has_forall() {
                let ty = match summary? {
                    Summary::Named(ty) => ty.as_str(),
                    Summary::Argument { index, .. } => {
                        method.parameters.get(*index)?.ty.as_deref()?
                    }
                    Summary::Receiver | Summary::Construct(_) => "self",
                    summary => {
                        // Nothing binds the method's own variables here. An
                        // input that needs one stays unknown, so only a result
                        // that doesn't depend on it can come back.
                        let open = Inputs {
                            node: None,
                            dispatch: &Dispatch::default(),
                            vars: None,
                            block_result: None,
                        };
                        let value =
                            self.summary_result(target, method, summary, Some(open), budget)?;
                        if value.name.has_unknown_arm()
                            || result.as_ref().is_some_and(|old| old != &value)
                        {
                            return None;
                        }
                        result = Some(value);
                        continue;
                    }
                };
                if super::forall::mentions(method, ty) {
                    return None;
                }
            }
            // A same-name call can delegate to a sibling overload. First
            // collect only the exits that do not depend on that call.
            if matches.len() > 1
                && let Some(Summary::Alternatives(arms)) = summary
                && arms.contains(&Summary::Recursion)
            {
                *budget = Limits::consume_summary(*budget)?;
                let exits = recursive.get_or_insert_with(|| Results::new(&self.paths));
                for arm in arms.iter().filter(|arm| **arm != Summary::Recursion) {
                    exits.add_type(Some(
                        self.summary_result(target, method, arm, None, budget)?,
                    ))?;
                }
                continue;
            }
            let value = self.method_result(target, method, budget)?;
            if result.as_ref().is_some_and(|old| old != &value) {
                return None;
            }
            result = Some(value);
        }
        let agreed = result?;
        if let Some(mut exits) = recursive {
            // The other overloads must supply one complete result. It must
            // also cover every independent exit. A private or filtered
            // overload could change the result of the internal call.
            let name = &matches[0].1.name;
            if matches.iter().any(|(_, d)| d.name != *name)
                || self.lookup(target, name, false).len() != matches.len()
                || agreed.name.has_unknown_arm()
            {
                return None;
            }
            exits.add_type(Some(agreed.clone()))?;
            if exits.finish()? != agreed {
                return None;
            }
        }
        Some(agreed)
    }

    // A subclass can replace an inferred default result. Collect overrides
    // from the method index, including generated readers.
    pub(super) fn add_override_results(
        &self,
        target: &Receiver,
        method: &Declaration,
        result: &mut Results<'_>,
        depth: u8,
    ) -> Option<()> {
        let base = super::generics::base(&target.name);
        let mut budget = Limits::summary_budget(depth)?;
        for (uri, child) in self.instance_methods_named(&method.name) {
            if child.protected
                || child.owner() == base
                || child.is_abstract()
                || !self.overrides(target, child, method)
                || !self
                    .lineage(&self.paths.member(child.owner()))
                    .iter()
                    .any(|ty| ty == base)
            {
                continue;
            }
            let Some(name) = self.implementing_type(child.owner(), &target.name) else {
                continue;
            };
            let recv = self.paths.member(&name);
            result.add_type(self.detached_result(&recv, &[(uri, child)], &mut budget))?;
            if budget == 0 {
                return result.add(UNKNOWN, false);
            }
        }
        Some(())
    }

    pub(super) fn method_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        budget: &mut u8,
    ) -> Option<Receiver> {
        let summary = self.indexed_summary(method);
        if method.generated && summary.is_none() && !target.class && !method.name.ends_with('=') {
            let field = format!("@{}", method.name.trim_end_matches('?'));
            return self.field_result(target, &field, budget);
        }
        let summary = summary?;
        let result = self.summary(target, method, budget, |budget| {
            self.summary_result(target, method, summary, None, budget)
        });
        self.queries.dependencies.read(result)
    }

    pub(super) fn call_summary_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        call: (Node<'a>, &crate::parameters::Dispatch),
        depth: u8,
    ) -> Option<Receiver> {
        let is_macro = method.macro_scope.is_some();
        if is_macro && !crate::parameters::accepts_call(self.doc, call.0, method) {
            return None;
        }
        let mut budget = Limits::summary_budget(depth)?;
        if let Some(summary) = self.indexed_summary(method) {
            budget = Limits::consume_summary(budget)?;
            let value = self.summary_result(
                target,
                method,
                summary,
                Some(Inputs {
                    node: Some(call.0),
                    dispatch: call.1,
                    vars: None,
                    block_result: None,
                }),
                &mut budget,
            );
            if value.is_some() || !is_macro {
                return value;
            }
        }
        // Fast summaries skip fragment parsing, but may lack evidence
        // such as the expansion of a default argument.
        if is_macro {
            self.expanded(call.0, Some((target, method)), depth, None)
        } else {
            self.method_result(target, method, &mut budget)
        }
    }

    // The value of a call's block, written out or in the short &.name form.
    pub(super) fn passed_block_result(&self, node: Node<'a>, depth: u8) -> Option<Receiver> {
        if let Some(block) = node.child_by_field_name("block") {
            return self.block_result(block);
        }
        let args = node.child_by_field_name("arguments")?;
        let expr = args
            .named_children(&mut args.walk())
            .find(|n| n.kind() == "block_argument")?
            .named_child(0)?;
        let source = self.paths.member(&self.block_input(node, 1, 0, depth)?);
        self.project_member(source, expr, depth)
    }

    // Both the result and the caller's block inputs are determined by the
    // underlying overload. Validate both call shapes before reusing the
    // original argument nodes: ordinary editor lookup tolerates incomplete calls.
    pub(super) fn forwarded_call(
        &self,
        target: &Receiver,
        method: &Declaration,
        node: Node<'a>,
        budget: &mut u8,
        infer: impl Fn(&Receiver, &str, u8) -> Option<Receiver>,
    ) -> Option<Receiver> {
        let Summary::Forward { member, name } = self.indexed_summary(method)? else {
            return None;
        };
        if Limits::reached("SUMMARY_BUDGET", *budget == 0)
            || super::super_calls::is_super(self.doc, node)
            || !crate::parameters::accepts_call(self.doc, node, method)
        {
            return None;
        }
        let receiver = self.member_type(target, member, false, 0, None, budget)?;
        receiver.distribute(&self.paths, |arm| {
            if arm == target && name == &method.name {
                return None;
            }
            let matches = self.lookup(arm, name, true);
            // Don't recursively fan out through chains of union-valued
            // wrappers or interpret a callee macro in the caller's scope.
            if matches.iter().any(|(_, d)| {
                d.macro_scope.is_some()
                    || (arm != &receiver
                        && matches!(self.indexed_summary(d), Some(Summary::Forward { .. })))
            }) || !matches
                .iter()
                .any(|(_, d)| crate::parameters::accepts_call(self.doc, node, d))
            {
                return None;
            }
            infer(arm, name, Limits::depth_from_budget(*budget))
        })
    }

    // Preserve the outer send until dispatch. Only a method that returns
    // its block result projects the subscript through the yielded value.
    fn subscript_result(
        &self,
        recv: &Receiver,
        index: &Subscript,
        budget: &mut u8,
        mut resolve: impl FnMut(&Receiver, &mut u8) -> Option<Receiver>,
    ) -> Option<Receiver> {
        recv.distribute(&self.paths, |arm| {
            let mut input = None;
            if let Some(name) = index.wrapper.as_deref() {
                let methods = self.member_candidates(arm, name, true, 0, true);
                if methods.is_empty() {
                    // With no prelude indexed, model Object#try and Nil#try.
                    if name != "try" {
                        return None;
                    }
                    if arm.name == "Nil" {
                        return Some(arm.clone());
                    }
                } else if methods
                    .iter()
                    .all(|(_, d)| matches!(self.indexed_summary(d), Some(Summary::BlockResult)))
                {
                    input = Some(self.block_input_with_budget(None, arm, methods, 1, 0, budget)?);
                } else {
                    return self.detached_result(arm, &methods, budget);
                }
            }
            input
                .as_ref()
                .unwrap_or(arm)
                .distribute(&self.paths, |value| {
                    if !value.class
                        && let Some(key) = index.key.as_deref()
                        && let Some(element) = value.name.tuple_element(key, index.optional)
                    {
                        return Some(self.paths.member(&element));
                    }
                    resolve(value, budget)
                })
        })
    }

    pub(super) fn summary_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        summary: &Summary,
        call: Option<Inputs<'a, '_>>,
        budget: &mut u8,
    ) -> Option<Receiver> {
        match summary {
            Summary::InlineMacro(source) => self.inline_method(
                target,
                method,
                source,
                call,
                Limits::depth_from_budget(*budget),
            ),
            Summary::Alternatives(arms) => {
                let mut result = Results::new(&self.paths);
                for arm in arms {
                    result.add_type(self.summary_result(target, method, arm, call, budget))?;
                }
                result.finish()
            }
            Summary::Guarded { source, guards } => {
                let value = self.summary_result(target, method, source, call, budget);
                self.guarded_type(value, guards, |name| {
                    self.specialize(target, method.owner(), name)
                })
            }
            Summary::LoopUpdate { operator, operands } => {
                let initial = self.summary_result(target, method, &operands[0], call, budget)?;
                let rhs = self.summary_result(target, method, &operands[1], call, budget)?;
                let mut result = Results::new(&self.paths);
                if initial.class || rhs.class {
                    return None;
                }
                for arm in unions::members(&initial.name) {
                    result.add(arm, false)?;
                    let next = crate::types::numbers::arithmetic(arm, operator, &rhs.name);
                    // Only a stable result accounts for every later iteration.
                    let stable = next.filter(|ty| {
                        crate::types::numbers::arithmetic(ty, operator, &rhs.name) == Some(*ty)
                    });
                    result.add(stable.unwrap_or(UNKNOWN), false)?;
                }
                result.finish()
            }
            Summary::LogicalAssignment { and, operands } => {
                let lhs = self.summary_result(target, method, &operands[0], call, budget);
                unions::logical(&self.paths, lhs, *and, || {
                    self.summary_result(target, method, &operands[1], call, budget)
                })
            }
            Summary::Receiver => Some(target.clone()),
            Summary::Operator { name, operand } => {
                // An operator wrapper can convert its argument and dispatch
                // to a different overload. Require one exact restriction.
                let rhs = self.summary_result(target, method, operand, call, budget)?;
                rhs.distribute(&self.paths, |arg| {
                    if arg.class || arg.name == UNKNOWN {
                        return None;
                    }
                    let mut candidates = self.lookup(target, name, true);
                    candidates.retain(|(_, d)| {
                        let [param] = d.parameters.as_ref() else {
                            return false;
                        };
                        !d.accepts_block()
                            && param.kind == crate::index::ParameterKind::Positional
                            && param
                                .ty
                                .as_deref()
                                .and_then(|ty| self.specialize(target, d.owner(), ty))
                                .as_deref()
                                == Some(arg.name.as_str())
                    });
                    let [(_, selected)] = candidates.as_slice() else {
                        return None;
                    };
                    if std::ptr::eq(method, *selected) {
                        return None;
                    }
                    self.detached_result(target, &candidates, budget)
                })
            }
            Summary::ArrayOf(element) => {
                let ty = self.summary_result(target, method, element, call, budget);
                let name = format!("Array({})", crate::types::display(ty));
                Limits::fits_type(&name).then(|| self.paths.instance(&name))
            }
            Summary::HashOf(operands) => {
                let key = self.summary_result(target, method, &operands[0], call, budget);
                let value = self.summary_result(target, method, &operands[1], call, budget);
                let name = format!(
                    "Hash({}, {})",
                    crate::types::display(key),
                    crate::types::display(value)
                );
                Limits::fits_type(&name).then(|| self.paths.instance(&name))
            }
            Summary::BlockResult => {
                if let Some(value) = call?.block_result {
                    return Some(value.clone());
                }
                self.passed_block_result(call?.node?, Limits::depth_from_budget(*budget))
            }
            Summary::Pack(slot) => self.variadic_tuple(
                call?.node?,
                method,
                *slot,
                Limits::depth_from_budget(*budget),
                None,
            ),
            Summary::Tuple(fields) => {
                let mut names = Vec::new();
                for field in fields {
                    let value = self.summary_result(target, method, field, call, budget);
                    names.push(match value {
                        Some(ty) if ty.class => format!("{}.class", ty.name),
                        Some(ty) => ty.name.to_string(),
                        None => UNKNOWN.into(),
                    });
                }
                let name = traced_type!(format!("{{{}}}", names.join(", ")));
                Limits::fits_type(&name).then(|| self.paths.instance(&name))
            }
            Summary::Named(ty) => {
                if let Some(vars) = call.and_then(|c| c.vars) {
                    let name = vars.resolve(self, target, method, ty, false)?;
                    return (name != UNKNOWN).then(|| self.paths.member(&name));
                }
                let mut result = self.specialize_ref(target, method.owner(), ty)?;
                if method.foreign {
                    result = self.paths.resolved(ty, &self.unalias(&result)?);
                }
                if let Some(instance) = super::Syntax::instance(&result) {
                    return Some(self.paths.class(instance));
                }
                Some(Receiver {
                    name: result,
                    class: false,
                })
            }
            Summary::Paths(paths) => self.path_result(target, method, paths, budget),
            Summary::Yielded {
                source,
                name,
                labels,
                position,
                count,
            } => {
                // Charge each forwarding hop, including detached calls.
                // Never pass the outer caller's argument slots to the inner method.
                *budget = Limits::consume_summary(*budget)?;
                let recv = self.summary_result(target, method, source, call, budget)?;
                recv.distribute(&self.paths, |arm| {
                    let methods = self
                        .lookup(arm, name, true)
                        .into_iter()
                        .filter(|(_, d)| {
                            d.accepts_block()
                                && crate::parameters::map_slots(
                                    d,
                                    labels.iter().map(Option::as_deref),
                                    true,
                                )
                                .is_some()
                        })
                        .collect();
                    self.block_input_with_budget(None, arm, methods, *count, *position, budget)
                })
            }
            Summary::Send {
                name,
                args,
                block_result,
            } => {
                // A block's body is absent from a detached send. A partial
                // result there cannot narrow an unrelated structural receiver.
                if call.is_none() && block_result.as_ref().is_some_and(|ty| ty.is_unknown()) {
                    return None;
                }
                *budget = Limits::consume_summary(*budget)?;
                let types = self.input_types(target, method, args, call, budget);
                let output =
                    self.indexed_block_result(target, method, call, block_result.as_deref());
                self.apply(
                    target,
                    method,
                    (name, output.as_ref(), false),
                    &args.labels,
                    &types,
                    budget,
                )
            }
            Summary::Projection {
                source,
                name,
                arity,
                args,
                block_result,
            } => {
                let recv = self.summary_result(target, method, source, call, budget)?;
                // A guard can exclude the receiver on this branch. No
                // member lookup is needed on a path that cannot run.
                if !recv.class && recv.name == "NoReturn" {
                    return Some(recv);
                }
                let block =
                    self.indexed_block_result(target, method, call, block_result.as_deref());
                if let Some(args) = args {
                    *budget = Limits::consume_summary(*budget)?;
                    let types = self.input_types(target, method, args, call, budget);
                    return recv.distribute_call(
                        &self.paths,
                        name,
                        Some(*arity),
                        block.is_some(),
                        |arm| {
                            self.apply(
                                arm,
                                method,
                                (name, block.as_ref(), true),
                                &args.labels,
                                &types,
                                budget,
                            )
                        },
                    );
                }
                recv.distribute_call(&self.paths, name, Some(*arity), block.is_some(), |arm| {
                    self.member_type(arm, name, true, *arity, block.as_ref(), budget)
                })
            }
            Summary::Unpack {
                source,
                target: slot,
            } => {
                let recv = self.summary_result(target, method, source, call, budget)?;
                if recv.class {
                    return None;
                }
                Some(self.paths.member(&slot.project(&recv.name)?))
            }
            Summary::Indexed {
                operands,
                subscript,
            } => {
                let recv = self.summary_result(target, method, &operands[0], call, budget)?;
                let key = self.summary_result(target, method, &operands[1], call, budget)?;
                let name = if subscript.optional { "[]?" } else { "[]" };
                self.subscript_result(&recv, subscript, budget, |arm, budget| {
                    key.distribute(&self.paths, |arg| {
                        if arm.class || arg.class {
                            return None;
                        }
                        let mut indexers = self.lookup(arm, name, true);
                        indexers.retain(|(_, d)| {
                            !d.accepts_block()
                                && d.parameters.len() == 1
                                && d.parameters[0].ty.as_deref().is_none_or(|ty| {
                                    self.specialize(arm, d.owner(), ty).is_some_and(|ty| {
                                        super::generics::rank(&arg.name, &ty, 0) > 0
                                    })
                                })
                        });
                        let [(_, indexer)] = indexers.as_slice() else {
                            return None;
                        };
                        let result = self.detached_result(arm, &indexers, budget);
                        if result.as_ref().is_none_or(|ty| ty.name.has_unknown_arm())
                            && let Some(element) = self.index_element(arm, indexer)
                        {
                            return Some(self.paths.member(&if subscript.optional {
                                unions::optional(&element)?
                            } else {
                                element
                            }));
                        }
                        result
                    })
                })
            }
            Summary::Forward { .. } => {
                let node = call?.node?;
                self.forwarded_call(target, method, node, budget, |arm, name, depth| {
                    self.call_on(node, arm, name, true, depth)
                })
            }
            Summary::NonNilGetter(name) => {
                let mut result = self.member_type(target, name, false, 0, None, budget)?;
                result.name = self.paths.typed(&unions::non_nil(&result.name)?);
                Some(result)
            }
            Summary::Construct(_) => self.delegated_type(target, method, summary, budget),
            Summary::ClassCall {
                owner,
                name,
                call: shape,
            } => {
                // Unqualified constants in emitted source bind in the caller's namespace.
                let class = Receiver {
                    name: self.paths.resolved(
                        owner,
                        &if method.macro_scope.is_some() {
                            self.resolve_type(call?.node?, owner)
                        } else if let Some(vars) = call.and_then(|c| c.vars) {
                            vars.resolve(self, target, method, owner, false)?
                        } else {
                            // `Box(T).new` in a class method of `Box(String)`
                            // names `Box(String)`: bind the owner's type
                            // parameters from the receiver.
                            self.specialize(target, method.owner(), owner)
                                .unwrap_or_else(|| self.resolve_in(method.owner(), owner))
                        },
                    ),
                    class: true,
                };
                let methods = self.lookup(&class, name, true);
                let implicit = !shape.block && methods.is_empty();
                let (candidates, partial) =
                    self.class_candidates(&class, &methods, target, method, shape, budget);
                let result = if (implicit || !candidates.is_empty())
                    && self.constructs_receiver(
                        &class,
                        name,
                        candidates.iter().map(|&(_, d)| d),
                        budget,
                    ) {
                    let inferred =
                        self.indexed_constructor_type(&class, target, method, shape, call, budget);
                    Receiver {
                        name: inferred.unwrap_or(class.name),
                        class: false,
                    }
                } else {
                    self.detached_result(&class, &candidates, budget)?
                };
                self.class_result(result, partial)
            }
            Summary::Recursion => {
                let candidates = self.lookup(target, &method.name, false);
                let [(_, only)] = candidates.as_slice() else {
                    return None;
                };
                std::ptr::eq(*only, method).then(|| self.paths.member("NoReturn"))
            }
            Summary::Unknown => None,
            Summary::Argument { index, default } => {
                // An argument may supply just one branch of a result. Keep
                // its call-site type even when other branches are unrelated.
                if let Some(Inputs { dispatch, .. }) = call
                    && let Some(ty) = dispatch.argument(&self.paths, method, *index)
                {
                    return Some(ty);
                }
                if let Some(Inputs {
                    node: Some(node), ..
                }) = call
                {
                    // An unknown argument still overrides the default.
                    if let Some(arg) =
                        crate::parameters::argument_for(self.doc, node, method, *index)?
                    {
                        if let Some(value) = self.receiver(arg, Limits::depth_from_budget(*budget))
                        {
                            return Some(value);
                        }
                    } else if let Some(ty) = default
                        && method.parameters.get(*index)?.ty.is_none()
                    {
                        return Some(self.paths.member(&self.specialize(
                            target,
                            method.owner(),
                            ty,
                        )?));
                    }
                }
                let ty = method.parameters.get(*index)?.ty.as_ref()?;
                if call.is_some() && super::forall::mentions(method, ty) {
                    return None;
                }
                Some(Receiver {
                    name: self.specialize_ref(target, method.owner(), ty)?,
                    class: false,
                })
            }
        }
    }

    // Keep an unresolved block distinct from an absent block for overload selection.
    fn indexed_block_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        call: Option<Inputs<'a, '_>>,
        ty: Option<&super::TypeRef>,
    ) -> Option<Receiver> {
        let ty = ty?;
        let resolved = if ty.is_unknown() {
            None
        } else if let Some(vars) = call.and_then(|c| c.vars) {
            vars.resolve(self, target, method, ty, false)
        } else if super::forall::mentions(method, ty) {
            None
        } else {
            self.specialize(target, method.owner(), ty)
        };
        Some(self.paths.member(resolved.as_deref().unwrap_or(UNKNOWN)))
    }

    fn input_type(
        &self,
        target: &Receiver,
        method: &Declaration,
        arg: &Summary,
        call: Option<Inputs<'a, '_>>,
        budget: &mut u8,
    ) -> Option<crate::types::TypeRef> {
        let ty = self.summary_result(target, method, arg, call, budget)?;
        Some(if ty.class {
            self.paths.typed(&format!("{}.class", ty.name))
        } else {
            ty.name
        })
    }

    fn input_types(
        &self,
        target: &Receiver,
        method: &Declaration,
        args: &Arguments,
        call: Option<Inputs<'a, '_>>,
        budget: &mut u8,
    ) -> Vec<Option<crate::types::TypeRef>> {
        let mut types = vec![None; args.labels.len()];
        for (i, arg) in &args.inputs {
            types[*i] = self.input_type(target, method, arg, call, budget);
        }
        types
    }

    fn select_indexed<'d>(
        &self,
        target: &Receiver,
        shapes: Vec<Mapped<'d>>,
        types: &[Option<crate::types::TypeRef>],
        dispatch: &mut Dispatch<'d>,
    ) -> Vec<Mapped<'d>> {
        let matches = select(
            self,
            shapes,
            types,
            dispatch,
            |d, pattern| self.specialize(target, d.owner(), pattern),
            |i, d, slot, ty, open| {
                let Some(pattern) = d.parameters[slot].ty.as_deref().filter(|p| *p != UNKNOWN)
                else {
                    return Rank::direct(2);
                };
                if let Some(found) =
                    self.forall_match(|| target.clone(), d, ty, pattern, types[i].as_deref())
                {
                    return Rank::generic(found);
                }
                let rank = self
                    .specialize(target, d.owner(), pattern)
                    .map_or(0, |pat| {
                        crate::parameters::slot_restriction(d, slot, i, &pat)
                            .map_or(0, |pat| self.argument_type_rank(ty, pat, open))
                    });
                Rank::direct(if rank == 0 { 0 } else { rank + 2 })
            },
        );
        self.queries.dependencies.read(matches)
    }

    // Like live constructor inference, only specialize a bare generic
    // when a single initializer accepts the call. Unlike overload
    // ranking, these inputs must see the outer method's actual arguments.
    fn indexed_constructor_type(
        &self,
        class: &Receiver,
        target: &Receiver,
        method: &Declaration,
        shape: &CallShape,
        call: Option<Inputs<'a, '_>>,
        budget: &mut u8,
    ) -> Option<crate::types::TypeRef> {
        use crate::index::ParameterKind::{Keywords, Splat};
        if shape.block {
            return None;
        }
        let params = self.type_parameters(&class.name)?;
        let args = shape.args.as_ref()?;
        let mut candidates = self
            .lookup(class, "new", true)
            .into_iter()
            .filter(|(_, d)| !d.accepts_block())
            .filter_map(|(_, d)| {
                let slots = map_slots(d, args.labels.iter().map(Option::as_deref), true)?;
                Some((d, slots))
            })
            .collect::<Vec<_>>();
        if candidates.iter().any(|(d, _)| {
            d.name != "initialize"
                || class.name != d.owner()
                || d.parameters
                    .iter()
                    .any(|p| matches!(p.kind, Splat | Keywords))
        }) {
            return None;
        }
        *budget = Limits::consume_summary(*budget)?;
        let mut types = vec![None; args.labels.len()];
        let limited = shape.visit_inputs(
            method,
            |i| {
                candidates.iter().any(|(d, slots)| {
                    crate::parameters::restriction(&d.parameters[slots[i]]).is_some()
                })
            },
            |i, arg| types[i] = self.input_type(target, method, arg, call, budget),
        );
        self.queries.dependencies.read_summary(limited);
        // The enclosing call rules out this branch.
        if types.iter().flatten().any(|ty| *ty == "NoReturn") {
            return Some(self.paths.typed("NoReturn"));
        }
        // An argument that no arm of a concrete restriction accepts rules
        // out its initializer. Anything less certain leaves it in play.
        candidates.retain(|(d, slots)| {
            slots.iter().zip(&types).all(|(&slot, ty)| {
                let Some(ty) = ty else { return true };
                let Some(pattern) = crate::parameters::restriction(&d.parameters[slot]) else {
                    return true;
                };
                if params
                    .iter()
                    .any(|name| crate::syntax::offsets(pattern, name).next().is_some())
                {
                    return true;
                }
                self.specialize(class, d.owner(), pattern)
                    .is_none_or(|pattern| {
                        unions::members(ty).iter().any(|arm| {
                            *arm == UNKNOWN || self.argument_type_rank(arm, &pattern, false) > 0
                        })
                    })
            })
        });
        let [(ctor, slots)] = candidates.as_slice() else {
            return None;
        };
        let mut dispatch = Dispatch::default();
        dispatch.supply_arguments(ctor, slots, &types);
        let name = self.constructed_from_dispatch(class, ctor, &dispatch)?;
        Some(self.paths.typed(&name))
    }

    // Only an overload conflict needs the argument types. Resolve each
    // expression in the enclosing declaration, without incoming calls.
    fn class_candidates<'d>(
        &self,
        class: &Receiver,
        methods: &[(&'d str, &'d Declaration)],
        target: &Receiver,
        method: &Declaration,
        shape: &CallShape,
        budget: &mut u8,
    ) -> (Candidates<'d>, bool) {
        let matching = methods
            .iter()
            .copied()
            .filter(|(_, d)| d.accepts_block() == shape.block);
        let Some(args) = &shape.args else {
            return (matching.collect(), false);
        };
        let mut shapes: Vec<_> = matching
            .filter_map(|(uri, d)| {
                let map = map_slots(d, args.labels.iter().map(Option::as_deref), true)?;
                Some((uri, d, map))
            })
            .collect();
        let mut dispatch = Dispatch::default();
        if shapes.len() > 1 && *budget > 0 {
            let mut types = vec![None; args.labels.len()];
            let mut charged = false;
            let limited = shape.visit_inputs(
                method,
                |i| {
                    shapes.iter().any(|(_, d, map)| {
                        crate::parameters::restriction(&d.parameters[map[i]]).is_some()
                    })
                },
                |i, arg| {
                    if !charged {
                        *budget -= 1;
                        charged = true;
                    }
                    types[i] = self
                        .input_type(target, method, arg, None, budget)
                        .filter(|t| !t.has_unknown_arm());
                },
            );
            self.queries.dependencies.read_summary(limited);
            // Even without type restrictions a fixed slot outranks a splat.
            shapes = self.select_indexed(class, shapes, &types, &mut dispatch);
        }
        let matches = shapes.into_iter().map(|(uri, d, _)| (uri, d)).collect();
        (matches, dispatch.uncovered || dispatch.open_input)
    }

    fn class_result(&self, value: Receiver, partial: bool) -> Option<Receiver> {
        if !partial {
            return Some(value);
        }
        let mut result = Results::new(&self.paths);
        result.add_type(Some(value))?;
        result.add(UNKNOWN, false)?;
        result.finish()
    }

    // Apply an indexed send without a source node. The callee only sees
    // its own parameter slots, even under named or reordered arguments.
    fn apply(
        &self,
        target: &Receiver,
        caller: &Declaration,
        (name, block, external): (&str, Option<&Receiver>, bool),
        labels: &[Option<String>],
        types: &[Option<crate::types::TypeRef>],
        budget: &mut u8,
    ) -> Option<Receiver> {
        let global = self.paths.member("");
        let applicable = |scope: &Receiver| {
            let mut private = vec![];
            let mut ordinary = vec![];
            for (uri, d) in self.lookup(scope, name, external) {
                if d.accepts_block() != block.is_some() || d.macro_scope.is_some() {
                    continue;
                }
                let Some(map) = map_slots(d, labels.iter().map(Option::as_deref), true) else {
                    continue;
                };
                if scope.name.is_empty() && d.private {
                    if uri == self.declaration_uri(caller) {
                        private.push((uri, d, map));
                    }
                } else {
                    ordinary.push((uri, d, map));
                }
            }
            [private, ordinary]
                .into_iter()
                .filter(|group| !group.is_empty())
                .find_map(|group| {
                    let mut dispatch = Dispatch::default();
                    let matches = self.select_indexed(scope, group, types, &mut dispatch);
                    (!dispatch.incompatible && !matches.is_empty()).then_some((matches, dispatch))
                })
        };
        let (target, (matches, mut dispatch)) = if let Some(found) = applicable(target) {
            (target, found)
        } else if !external && !target.name.is_empty() {
            (&global, applicable(&global)?)
        } else {
            return None;
        };
        // A module method can run on a metaclass via extend. Only dispatch
        // tells us whether its implicit new is a constructor or an ordinary send.
        if self.constructs_receiver(target, name, matches.iter().map(|(_, d, _)| *d), budget) {
            return self.class_result(
                Receiver {
                    name: target.name.clone(),
                    class: false,
                },
                dispatch.uncovered || dispatch.open_input,
            );
        }
        let mut result = Results::new(&self.paths);
        if dispatch.uncovered || dispatch.open_input {
            result.add(UNKNOWN, false)?;
        }
        let mut agreed = None;
        for (_, d, slots) in matches {
            dispatch.supply_arguments(d, &slots, types);
            let value = match self.indexed_summary(d) {
                Some(Summary::Named(ty)) if d.has_forall() => {
                    self.bound_return(target, d, ty, &dispatch)
                }
                Some(summary) => self.summary_result(
                    target,
                    d,
                    summary,
                    Some(Inputs {
                        node: None,
                        dispatch: &dispatch,
                        vars: None,
                        block_result: block.filter(|ty| !ty.name.is_unknown()),
                    }),
                    budget,
                ),
                None => None,
            };
            if !dispatch.distributed {
                if agreed
                    .as_ref()
                    .is_some_and(|prior| Some(prior) != value.as_ref())
                {
                    return None;
                }
                agreed = Some(value.clone()?);
            }
            result.add_type(value)?;
        }
        result.finish()
    }

    // Apply the same constructor rule to live dispatch, closed summaries
    // and calls through generic projections. The caller checks arity and
    // decides whether an implicit constructor is available.
    pub(super) fn constructs_receiver<'d>(
        &self,
        target: &Receiver,
        name: &str,
        mut methods: impl Iterator<Item = &'d Declaration>,
        budget: &mut u8,
    ) -> bool {
        target.class
            && name == "new"
            && methods.all(|d| {
                d.name != "new"
                    || self
                        .indexed_summary(d)
                        .and_then(|summary| self.delegated_type(target, d, summary, budget))
                        .is_some_and(|result| result.name == target.name)
            })
    }

    // Every return path must either produce this exact class or delegate
    // to another compatible constructor. A named base-class result does
    // not construct a subclass that inherited the same factory.
    fn delegated_type(
        &self,
        target: &Receiver,
        method: &Declaration,
        summary: &Summary,
        budget: &mut u8,
    ) -> Option<Receiver> {
        if !target.class {
            return None;
        }
        let mut constructors = None;
        let mut pending = vec![(method, summary)];
        let mut seen = Vec::new();
        let mut anchored = false;
        let mut partial = false;
        while let Some((method, summary)) = pending.pop() {
            let call = match summary {
                Summary::Named(ty)
                    if ty.as_str() == "self"
                        || self.resolve_in(method.owner(), ty) == target.name.as_str() =>
                {
                    anchored = true;
                    continue;
                }
                Summary::Alternatives(arms) => {
                    pending.extend(arms.iter().map(|arm| (method, arm)));
                    continue;
                }
                // A factory may delegate through a class helper before
                // coming back to a different new overload. Require a
                // unique compatible helper and a real constructor anchor.
                Summary::Send {
                    name,
                    args,
                    block_result: None,
                } if name.as_ref() != "new" => {
                    let mut helpers =
                        self.lookup(target, name, false)
                            .into_iter()
                            .filter(|(_, d)| {
                                !d.accepts_block()
                                    && d.macro_scope.is_none()
                                    && map_slots(d, args.labels.iter().map(Option::as_deref), true)
                                        .is_some()
                            });
                    let (_, helper) = helpers.next()?;
                    if helpers.next().is_some() {
                        return None;
                    }
                    let Some(next @ Summary::Construct(_)) = self.indexed_summary(helper) else {
                        return None;
                    };
                    // Use the helper's own parameter restrictions for new.
                    pending.push((helper, next));
                    continue;
                }
                // A fluent call can wrap a recursive factory. Follow the inner
                // constructor only when the method preserves this exact type.
                Summary::Projection {
                    source,
                    name,
                    arity,
                    block_result: None,
                    ..
                } => {
                    let Summary::ClassCall {
                        owner,
                        name: ctor,
                        call,
                    } = source.as_ref()
                    else {
                        return None;
                    };
                    if ctor != "new"
                        || self.specialize(target, method.owner(), owner)? != target.name.as_str()
                    {
                        return None;
                    }
                    let instance = self.paths.instance(&target.name);
                    if self.member_type(&instance, name, true, *arity, None, budget)? != instance {
                        return None;
                    }
                    call
                }
                Summary::Construct(call) => call,
                _ => return None,
            };
            // Equal-looking calls in separate overloads can have different
            // parameter restrictions. Only the same expression is a cycle.
            if seen.contains(&std::ptr::from_ref(call)) {
                continue;
            }
            if Limits::reached("CONSTRUCTORS", seen.len() == Limits::CONSTRUCTORS) {
                return None;
            }
            seen.push(std::ptr::from_ref(call));
            let methods = constructors.get_or_insert_with(|| self.lookup(target, "new", false));
            let (matches, uncovered) =
                self.class_candidates(target, methods, target, method, call, budget);
            partial |= uncovered;
            if matches.is_empty() {
                return None;
            }
            for (_, d) in matches {
                if d.name != "new" {
                    anchored = true;
                    continue;
                }
                pending.push((d, self.indexed_summary(d)?));
            }
        }
        if !anchored {
            return None;
        }
        self.class_result(
            Receiver {
                name: target.name.clone(),
                class: false,
            },
            partial,
        )
    }

    fn path_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        paths: &[Exit],
        budget: &mut u8,
    ) -> Option<Receiver> {
        if let [
            Exit {
                source: Source::Constant(name),
                ..
            },
        ] = paths
        {
            let key = self.resolve_in(method.owner(), name);
            let targets = self.constant_targets(&key);
            if !targets.is_empty() && targets.iter().all(|(_, d)| d.is_type()) {
                return Some(self.paths.class(&key));
            }
        }
        let mut result = Results::new(&self.paths);
        for path in paths {
            let ty = self.source_result(target, method, &path.source, budget);
            result.add(ty.as_deref().unwrap_or(UNKNOWN), path.discard_nil)?;
        }
        result.finish()
    }

    fn source_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        source: &Source,
        budget: &mut u8,
    ) -> Option<super::TypeRef> {
        Some(match source {
            Source::Unknown => return None,
            Source::Member(name) => self.member_type(target, name, false, 0, None, budget)?.name,
            Source::Constant(name) => {
                let key = self.resolve_in(method.owner(), name);
                let mut constants = self
                    .contributing(&key)
                    .flat_map(|(uri, index)| {
                        index
                            .constants
                            .get(&key)
                            .into_iter()
                            .flatten()
                            .map(move |&id| (*uri, &index.declarations[id]))
                    })
                    .filter(|(_, d)| d.kind == DeclarationKind::Constant);
                let (uri, value) = constants.next()?;
                if constants.next().is_some() {
                    return None;
                }
                self.constant_result(uri, value, budget)?.name
            }
            Source::Call {
                member,
                arity,
                name,
                guarded,
                block_result,
            } => {
                let mut recv = self.member_type(target, member, false, *arity, None, budget)?;
                if *guarded {
                    recv.name = self.paths.typed(&unions::non_nil(&recv.name)?);
                }
                let block =
                    self.indexed_block_result(target, method, None, block_result.as_deref());
                recv.distribute_call(&self.paths, name, Some(0), block.is_some(), |arm| {
                    self.member_type(arm, name, true, 0, block.as_ref(), budget)
                })?
                .name
            }
            Source::Index {
                member,
                arity,
                subscript,
            } => {
                let name = if subscript.optional { "[]?" } else { "[]" };
                let store = self.member_type(target, member, false, 0, None, budget)?;
                self.subscript_result(&store, subscript, budget, |arm, budget| {
                    // A recursive index operation adds no new values.
                    if arm == target && method.name == name {
                        return Some(self.paths.member("NoReturn"));
                    }
                    let result = self.member_type(arm, name, true, *arity, None, budget);
                    if *arity == 1
                        && result.as_ref().is_none_or(|ty| ty.name.has_unknown_arm())
                        && let Some(value) = self.collection_element(arm)
                    {
                        let value = if subscript.optional {
                            unions::optional(&value)?
                        } else {
                            value
                        };
                        return Some(self.paths.instance(&value));
                    }
                    result
                })?
                .name
            }
            Source::Literal(name) => name.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::Reason, document::Document, index::Index, target::DEFAULT_TARGET};

    // The caller cannot fall back to a local method body in another file.
    fn check_call(index: &Index, call: &str, expected: Option<&str>, limited: bool) {
        let doc = Document::new(&mut crate::parser(), call.into(), 1);
        let ctx = Ctx::new("main.cr", &doc, vec![("lib.cr", index)], &DEFAULT_TARGET);
        let expr = doc.tree.root_node().named_child(0).unwrap();
        let value = ctx.receiver(expr, 0).map(|r| r.name);
        assert_eq!(value.as_deref(), expected, "{call}");
        assert_eq!(
            ctx.queries.dependencies.status().reason,
            limited.then_some(Reason::SummaryBudget),
            "{call}"
        );
        assert_eq!(ctx.into_cached_types().is_none(), limited, "{call}");
    }

    #[test]
    fn a_deep_forwarded_call_cannot_hide_the_receiver_of_a_later_query() {
        let lib = r#"
class Root
  def program : Program; end
end
class Lookup
  def initialize(@root : Root); end
  def program(*args, **options)
    @root.program(*args, **options)
  end
end"#;
        let mut index = Index::fragment(&mut crate::parser(), lib.into(), "").unwrap();
        // As with a `delegate` expansion, there is no local body to retry.
        let delegate = index
            .declarations
            .iter_mut()
            .find(|d| matches!(d.ty, Some(Summary::Forward { .. })))
            .unwrap();
        delegate.generated = true;
        let source = "class Lookup\n  def run\n    program.proc_of(1)\n  end\nend";
        let doc = Document::new(&mut crate::parser(), source.into(), 1);
        let context = || Ctx::new("main.cr", &doc, vec![("lib.cr", &index)], &DEFAULT_TARGET);
        let at = source.find("program").unwrap();
        let program = doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(at, at + 1)
            .unwrap();

        let expected = context().hint_type(program).unwrap().name;
        assert_eq!(expected, "Program");
        let nested = context();
        assert!(
            nested
                .receiver(program, Limits::SUMMARY_BUDGET - 1)
                .is_none()
        );
        let mut warm = context();
        warm.restore_types(nested.into_cached_types());
        assert_eq!(warm.hint_type(program).map(|ty| ty.name), Some(expected));
    }

    #[test]
    fn a_send_keeps_partial_tuple_evidence_without_caching_it() {
        let fields = ["1"; Limits::INDEX_TUPLE_WIDTH + 1].join(", ");
        let source = format!(
            "def pair(x)\n  {{true, {{{fields}}}}}\nend\n\
             def wrapper\n  pair(1)\nend\n\
             def other\n  1\nend"
        );
        let index = Index::fragment(&mut crate::parser(), source, "").unwrap();
        assert!(index.declarations[0].summary_limited);
        assert!(!index.declarations[1].summary_limited);
        assert!(matches!(
            index.declarations[1].ty,
            Some(Summary::Send { .. })
        ));
        check_call(&index, "pair(1)", Some("{Bool, _}"), true);
        check_call(&index, "wrapper()", Some("{Bool, _}"), true);
        check_call(&index, "other()", Some("Int32"), false);

        // A generated body reads the same summary through a separate context.
        let doc = Document::new(&mut crate::parser(), "emit()".into(), 1);
        let ctx = Ctx::new("main.cr", &doc, vec![("lib.cr", &index)], &DEFAULT_TARGET);
        let fragment = Document::new(&mut crate::parser(), "pair(1)".into(), 1);
        let value = ctx.analyze_fragment(
            super::super::macros::Site::Call(doc.tree.root_node().named_child(0).unwrap()),
            &fragment,
            ctx.paths.instance(""),
            &|_| None,
            0,
            None,
        );
        assert_eq!(value.unwrap().name, "{Bool, _}");
        assert_eq!(
            ctx.queries.dependencies.status().reason,
            Some(Reason::SummaryBudget)
        );
    }

    #[test]
    fn absent_block_and_generic_summaries_propagate_the_reason() {
        let long = "x".repeat(Limits::RETRY_BODY_BYTES);
        let source = format!(
            "def emit\n  \"{long}\"\n  yield\nend\n\
             def wrapper\n  emit {{ 1 }}\nend\n\
             def generic(x : T) forall T\n  \"{long}\"\nend"
        );
        let index = Index::fragment(&mut crate::parser(), source, "").unwrap();
        let [emit, wrapper, generic] = index.declarations.as_slice() else {
            panic!("expected three methods")
        };
        assert!(emit.summary_limited && emit.ty.is_none());
        assert!(matches!(
            wrapper.ty,
            Some(Summary::Send {
                block_result: Some(_),
                ..
            })
        ));
        check_call(&index, "wrapper()", None, true);

        let doc = Document::new(&mut crate::parser(), "1".into(), 1);
        let ctx = Ctx::new("main.cr", &doc, vec![("lib.cr", &index)], &DEFAULT_TARGET);
        let mut budget = Limits::SUMMARY_BUDGET;
        let result =
            ctx.detached_result(&ctx.paths.instance(""), &[("lib.cr", generic)], &mut budget);
        assert!(result.is_none());
        assert_eq!(
            ctx.queries.dependencies.status().reason,
            Some(Reason::SummaryBudget)
        );
    }
}
