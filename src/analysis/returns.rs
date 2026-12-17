use super::{Analysis, Declaration, Receiver, Summary, unions};
use crate::analysis::unions::UNKNOWN;
use crate::index::returns::{Constructor, Exit, Source};
use tree_sitter::Node;

pub(super) use super::unions::Results;

impl<'a> Analysis<'a> {
    fn member_type(
        &self,
        target: &Receiver,
        name: &str,
        external: bool,
        arity: usize,
        block: bool,
        budget: &mut u8,
    ) -> Option<Receiver> {
        if name.starts_with('@') {
            return self.field_type(target, name);
        }
        let mut matches = self.lookup(target, name, external);
        matches.retain(|(_, d)| {
            use crate::index::ParameterKind;
            d.accepts_block() == block
                && d.parameters
                    .iter()
                    .take_while(|p| p.kind == ParameterKind::Positional)
                    .count()
                    >= arity
                && d.parameters.iter().skip(arity).all(|p| !p.required)
        });
        // A method-level type variable can depend on the block result.
        // Without its body, spelling the variable as a concrete type is unsafe.
        if block
            && matches
                .iter()
                .any(|(_, d)| d.signature.contains(" forall "))
        {
            return None;
        }
        if target.class
            && name == "new"
            && !matches.is_empty()
            && matches
                .iter()
                .all(|(_, d)| self.constructs_receiver(target, d))
        {
            return Some(Receiver {
                name: target.name.clone(),
                class: false,
            });
        }
        let member = Self::unique_result(&matches)?;
        self.method_result(target, member, budget)
    }

    pub(super) fn method_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        budget: &mut u8,
    ) -> Option<Receiver> {
        *budget = budget.checked_sub(1)?;
        if method.generated && method.ty.is_none() && !target.class && !method.name.ends_with('=') {
            let field = format!("@{}", method.name.trim_end_matches('?'));
            return self.field_type(target, &field);
        }
        self.summary_result(target, method, method.ty.as_ref()?, None, budget)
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
        let mut budget = 24u8.checked_sub(depth)?;
        if let Some(summary) = &method.ty {
            budget = budget.checked_sub(1)?;
            let value = self.summary_result(target, method, summary, Some(call), &mut budget);
            if value.is_some() || !is_macro {
                return value;
            }
        }
        // Fast summaries skip fragment parsing, but may lack evidence
        // such as the expansion of a default argument.
        if is_macro {
            self.expanded_result(call.0, Some(method), depth)
        } else {
            self.method_result(target, method, &mut budget)
        }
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
        let Summary::Forward { member, name } = method.ty.as_ref()? else {
            return None;
        };
        if *budget == 0
            || super::super_calls::is_super(self.doc, node)
            || !crate::parameters::accepts_call(self.doc, node, method)
        {
            return None;
        }
        let receiver = self.member_type(target, member, false, 0, false, budget)?;
        receiver.distribute(|arm| {
            if arm == target && name == &method.name {
                return None;
            }
            let matches = self.lookup(arm, name, true);
            // Don't recursively fan out through chains of union-valued
            // wrappers or interpret a callee macro in the caller's scope.
            if matches.iter().any(|(_, d)| {
                d.macro_scope.is_some()
                    || (arm != &receiver && matches!(d.ty, Some(Summary::Forward { .. })))
            }) || !matches
                .iter()
                .any(|(_, d)| crate::parameters::accepts_call(self.doc, node, d))
            {
                return None;
            }
            infer(arm, name, 24 - *budget)
        })
    }

    pub(super) fn summary_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        summary: &Summary,
        call: Option<(Node<'a>, &crate::parameters::Dispatch)>,
        budget: &mut u8,
    ) -> Option<Receiver> {
        match summary {
            Summary::Alternatives(arms) => {
                let mut result = Results::default();
                for arm in arms {
                    result.add_type(self.summary_result(target, method, arm, call, budget))?;
                }
                result.finish()
            }
            Summary::LogicalAssignment { and, operands } => {
                let lhs = self.summary_result(target, method, &operands[0], call, budget);
                unions::logical(lhs, *and, || {
                    self.summary_result(target, method, &operands[1], call, budget)
                })
            }
            Summary::Receiver => Some(target.clone()),
            Summary::BlockResult => {
                let (node, _) = call?;
                if let Some(block) = node.child_by_field_name("block") {
                    return self.block_result(block);
                }
                let args = node.child_by_field_name("arguments")?;
                let expr = args
                    .named_children(&mut args.walk())
                    .find(|n| n.kind() == "block_argument")?
                    .named_child(0)?;
                let depth = 24 - *budget;
                let source = Receiver::from_member(&self.block_input(node, 1, 0, depth)?);
                self.project_member(source, expr, depth)
            }
            Summary::Tuple(fields) => {
                let mut names = Vec::new();
                for field in fields {
                    let value = self.summary_result(target, method, field, call, budget);
                    names.push(match value {
                        Some(ty) if ty.class => format!("{}.class", ty.name),
                        Some(ty) => ty.name,
                        None => UNKNOWN.into(),
                    });
                }
                let name = format!("{{{}}}", names.join(", "));
                (name.len() <= 4096).then_some(Receiver { name, class: false })
            }
            Summary::Named(ty) => Some(Receiver {
                name: self.specialize(target, &method.owner, ty)?,
                class: false,
            }),
            Summary::Paths(paths) => self.path_result(target, method, paths, budget),
            Summary::Projection {
                source,
                name,
                arity,
                block,
            } => {
                let recv = self.summary_result(target, method, source, call, budget)?;
                recv.distribute(|arm| self.member_type(arm, name, true, *arity, *block, budget))
            }
            Summary::Indexed { operands, optional } => {
                let recv = self.summary_result(target, method, &operands[0], call, budget)?;
                let key = self.summary_result(target, method, &operands[1], call, budget)?;
                let name = if *optional { "[]?" } else { "[]" };
                recv.distribute(|arm| {
                    key.distribute(|arg| {
                        if arm.class || arg.class {
                            return None;
                        }
                        let mut indexers = self.lookup(arm, name, true);
                        indexers.retain(|(_, d)| {
                            !d.accepts_block()
                                && d.parameters.len() == 1
                                && d.parameters[0].ty.as_deref().is_none_or(|ty| {
                                    self.specialize(arm, &d.owner, ty).is_some_and(|ty| {
                                        super::generics::rank(&arg.name, &ty, 0) > 0
                                    })
                                })
                        });
                        let [(_, indexer)] = indexers.as_slice() else {
                            return None;
                        };
                        if let Some(element) = self.index_element(arm, indexer) {
                            return Some(Receiver::from_member(&if *optional {
                                unions::optional(&element)?
                            } else {
                                element
                            }));
                        }
                        self.method_result(arm, indexer, budget)
                    })
                })
            }
            Summary::Forward { .. } => {
                let (node, _) = call?;
                self.forwarded_call(target, method, node, budget, |arm, name, depth| {
                    self.call_on(node, arm, name, true, depth)
                })
            }
            Summary::NonNilGetter(name) => {
                let mut result = self.member_type(target, name, false, 0, false, budget)?;
                result.name = unions::non_nil(&result.name)?;
                Some(result)
            }
            Summary::Construct(shape) => self.delegated_type(target, *shape),
            Summary::ClassCall { owner, name, block } => {
                // Unqualified constants in emitted source bind in the caller's namespace.
                let class = Receiver {
                    name: if method.macro_scope.is_some() {
                        self.resolve_type(call?.0, owner)
                    } else {
                        self.resolve_in(&method.owner, owner)
                    },
                    class: true,
                };
                let mut candidates = self.lookup(&class, name, true);
                candidates.retain(|(_, d)| d.accepts_block() == *block);
                if name == "new"
                    && (!*block || !candidates.is_empty())
                    && candidates
                        .iter()
                        .all(|(_, d)| self.constructs_receiver(&class, d))
                {
                    return Some(Receiver {
                        name: class.name,
                        class: false,
                    });
                }
                self.method_result(&class, Self::unique_result(&candidates)?, budget)
            }
            Summary::Recursion => {
                let candidates = self.lookup(target, &method.name, false);
                let [(_, only)] = candidates.as_slice() else {
                    return None;
                };
                std::ptr::eq(*only, method).then(|| Receiver::from_member("NoReturn"))
            }
            Summary::Unknown => None,
            Summary::Argument { index, .. } => {
                // An argument may supply just one branch of a result. Keep
                // its call-site type even when other branches are unrelated.
                if let Some((_, dispatch)) = call
                    && let Some(ty) = dispatch.argument(method, *index)
                {
                    return Some(Receiver::from_member(&ty));
                }
                if let Some((node, _)) = call
                    && let Some(arg) =
                        crate::parameters::argument_for(self.doc, node, method, *index)?
                    && let Some(value) = self.receiver(arg, 24 - *budget)
                {
                    return Some(value);
                }
                let ty = method.parameters.get(*index)?.ty.as_deref()?;
                Some(Receiver {
                    name: self.specialize(target, &method.owner, ty)?,
                    class: false,
                })
            }
        }
    }

    pub(super) fn constructs_receiver(&self, target: &Receiver, d: &Declaration) -> bool {
        d.name != "new"
            || match &d.ty {
                Some(Summary::Named(ty)) => ty == "self",
                Some(Summary::Construct(shape)) => self.delegated_type(target, *shape).is_some(),
                _ => false,
            }
    }

    // Follow overload shapes, not method bodies. An initializer or a
    // declared self result must anchor the chain. An unrelated factory
    // with the same call shape makes the result uncertain.
    fn delegated_type(&self, target: &Receiver, shape: Constructor) -> Option<Receiver> {
        if !target.class {
            return None;
        }
        let constructors = self.lookup(target, "new", false);
        let mut pending = vec![shape];
        let mut seen = Vec::new();
        let mut anchored = false;
        while let Some(call) = pending.pop() {
            if seen.contains(&call) {
                continue;
            }
            if seen.len() == 8 {
                return None;
            }
            seen.push(call);
            let mut matched = false;
            for (_, d) in &constructors {
                if !call.accepts(d) {
                    continue;
                }
                matched = true;
                if d.name != "new" || matches!(&d.ty, Some(Summary::Named(ty)) if ty == "self") {
                    anchored = true;
                } else if let Some(Summary::Construct(next)) = d.ty {
                    pending.push(next);
                } else {
                    return None;
                }
            }
            if !matched {
                return None;
            }
        }
        anchored.then(|| Receiver {
            name: target.name.clone(),
            class: false,
        })
    }

    fn path_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        paths: &[Exit],
        budget: &mut u8,
    ) -> Option<Receiver> {
        let mut result = Results::default();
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
    ) -> Option<String> {
        Some(match source {
            Source::Unknown => return None,
            Source::Member(name) => {
                self.member_type(target, name, false, 0, false, budget)?
                    .name
            }
            Source::Constant(name) => {
                let key = self.resolve_in(&method.owner, name);
                let mut constants = self
                    .files
                    .iter()
                    .flat_map(|(_, index)| {
                        index
                            .constants
                            .get(&key)
                            .into_iter()
                            .flatten()
                            .map(|&id| &index.declarations[id])
                    })
                    .filter(|d| d.kind == 14);
                let value = constants.next()?;
                if constants.next().is_some() {
                    return None;
                }
                self.method_result(target, value, budget)?.name
            }
            Source::Call {
                member,
                name,
                guarded,
                block,
            } => {
                let mut recv = self.member_type(target, member, false, 0, false, budget)?;
                if *guarded {
                    recv.name = unions::non_nil(&recv.name)?;
                }
                recv.distribute(|arm| self.member_type(arm, name, true, 0, *block, budget))?
                    .name
            }
            Source::Index { member, optional } => {
                let store = self.member_type(target, member, false, 0, false, budget)?;
                store
                    .distribute(|arm| {
                        if *optional && arm.name == "Nil" {
                            return Some(arm.clone());
                        }
                        // A recursive index operation adds no new values.
                        if arm == target && method.name == "[]" {
                            return Some(Receiver::from_member("NoReturn"));
                        }
                        if let Some(value) = self.collection_element(arm) {
                            return Some(Receiver {
                                name: value,
                                class: false,
                            });
                        }
                        let indexers = self.lookup(arm, "[]", true);
                        self.method_result(arm, Self::unique_result(&indexers)?, budget)
                    })?
                    .name
            }
            Source::Literal(name) => name.to_string(),
        })
    }
}
