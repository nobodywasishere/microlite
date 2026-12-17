use super::{
    Analysis, Declaration, Node, Receiver, Summary, forall::separator, returns::Results, unions,
};
use crate::analysis::unions::UNKNOWN;
use crate::{
    document::Document,
    index::{ParameterKind, call_sites, declared_type},
    parameters::{accepts_call, argument_for},
};
use std::collections::BTreeMap;

// A hint request can cover every parameter in a file. Collect candidate
// calls once, and resolve only those with the requested method name.
pub(super) fn calls(doc: &Document) -> BTreeMap<&str, Vec<Node<'_>>> {
    let mut calls = BTreeMap::<_, Vec<_>>::new();
    let mut cursor = doc.tree.walk();
    loop {
        let node = cursor.node();
        if node.kind() == "call"
            && let Some(id) = node.child_by_field_name("method")
            && id.kind() == "identifier"
        {
            calls.entry(doc.source(id)).or_default().push(node);
        }
        if node.is_named() && !node.kind().starts_with("macro_") && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return calls;
            }
        }
    }
}

impl<'a> Analysis<'a> {
    pub(super) fn hint_parameter(&self, param: Node<'a>) -> Option<Receiver> {
        let params = param.parent()?;
        let method = params.parent()?;
        if method.kind() == "block" {
            return Some(Receiver {
                name: self.block_parameter_type(param, 0)?,
                class: false,
            });
        }
        // A single argument is not the type of a splat, keyword tuple or proc.
        if method.kind() != "method_def" || param.kind() != "param" {
            return None;
        }
        let id = param.child_by_field_name("name")?;
        let owner = self.implicit(param);
        // An explicit instance field annotation survives overloaded constructors.
        if !owner.class && id.kind() == "instance_var" && self.typed_field(id) {
            return self.field_type(&owner, self.doc.source(id));
        }
        let mut types = Results::default();
        let default = param
            .children_by_field_name("default", &mut param.walk())
            .find(Node::is_named);
        if let Some(value) = default {
            self.hint_argument(value, &mut types)?;
        }

        let method_name = method.child_by_field_name("name")?;
        let name = self.doc.source(method_name);
        let ctor = name == "initialize" && !owner.class && !owner.name.is_empty();
        let inherited = || {
            if ctor || owner.name.is_empty() || default.is_some() {
                return None;
            }
            self.inherited_parameter(param, &owner, name)
        };
        let called = if ctor { "new" } else { name };
        let calls = self.hint_calls.get_or_init(|| calls(self.doc));
        if let Some(sites) = calls.get(called) {
            let target = Receiver {
                class: owner.class || ctor,
                name: owner.name.clone(),
            };
            let methods = self.lookup(&target, called, false);
            let selection = self.doc.span(method_name);
            let Some(&(_, declaration)) = methods.iter().find(|(uri, d)| {
                *uri == self.uri
                    && d.name == name
                    && d.owner == target.name
                    && d.selection == selection
            }) else {
                return inherited();
            };
            let index = params
                .named_children(&mut params.walk())
                .filter(|p| p.child_by_field_name("name").is_some())
                .position(|p| p == param)?;
            // Never infer from a truncated prefix or an ambiguous call.
            if sites.len() > 64 {
                return inherited();
            }
            for &call in sites {
                let Some((recv, _, external)) = self.dispatch(call, 0) else {
                    continue;
                };
                // A subclass or alias can reach the same method. A local
                // override with the same name is a different declaration.
                let resolved;
                let candidates = if recv == target {
                    if external && declaration.private {
                        continue;
                    }
                    &methods
                } else {
                    resolved = self.lookup(&recv, called, external);
                    if !resolved.iter().any(|(_, d)| std::ptr::eq(*d, declaration)) {
                        continue;
                    }
                    &resolved
                };
                // A different arity, label or block can identify a single
                // overload without first inferring its arguments' types.
                if candidates.len() > 64 {
                    return inherited();
                }
                let argument = argument_for(self.doc, call, declaration, index);
                if candidates.iter().any(|(_, d)| {
                    !std::ptr::eq(*d, declaration)
                        && (!external || !d.private)
                        && accepts_call(self.doc, call, d)
                }) {
                    if argument.is_some() {
                        return inherited();
                    }
                    continue;
                }
                if let Some(value) = argument? {
                    self.hint_argument(value, &mut types)?;
                }
            }
        }
        types
            .finish()
            .filter(|ty| ty.name != "Nil" || default.is_none())
            .or_else(inherited)
            .or_else(|| {
                if ctor || owner.name.is_empty() || default.is_some() {
                    return None;
                }
                self.cross_file_parameter(param, &owner, method_name)
            })
    }

    // A declaration in an imported file may be called through a base-typed
    // receiver. Only use a site if its shape selects one public method both
    // there and on this receiver. Private calls instead require the exact
    // lexical owner, which can reopen the class in multiple files.
    fn cross_file_parameter(
        &self,
        param: Node,
        owner: &Receiver,
        method: Node,
    ) -> Option<Receiver> {
        let name = self.doc.source(method);
        let private = method
            .parent()?
            .parent()
            .and_then(|parent| parent.child_by_field_name("visibility"))
            .is_some_and(|node| node.kind() == "private");
        // An inherited method runs with the concrete self. Include its
        // internal calls, but never mix class and instance methods or
        // project a private helper onto another lexical owner.
        let lineage = self.lineage(owner);
        let mut sites = Vec::new();
        let prefix = call_sites::local_key("", owner.class, name);
        for (uri, index) in &self.files {
            if *uri == self.uri {
                continue;
            }
            let mut collect = |calls: &'a [call_sites::Site]| {
                sites.extend(
                    calls
                        .iter()
                        .map(|site| (&index.declarations[site.caller], site)),
                );
                (sites.len() <= 64).then_some(())
            };
            if !private
                && !owner.class
                && let Some(calls) = index.call_sites.get(name)
            {
                collect(calls)?;
            }
            for (scope, calls) in index.self_calls(&prefix) {
                if scope != owner.name {
                    if private {
                        continue;
                    }
                    // Either the caller or the callee may be inherited.
                    if !lineage.iter().any(|s| s == scope)
                        && !self
                            .lineage(&Receiver {
                                name: scope.into(),
                                class: owner.class,
                            })
                            .contains(&owner.name)
                    {
                        continue;
                    }
                }
                collect(calls)?;
            }
        }
        if sites.is_empty() {
            return None;
        }
        let params = param.parent()?;
        let slot = params
            .named_children(&mut params.walk())
            .filter(|p| p.kind() == "param")
            .position(|p| p == param)?;
        // Bare calls can resolve to macros before methods. Don't project
        // their arguments onto a same-named runtime helper.
        let mut shadowed = BTreeMap::new();
        let methods = self.lookup(owner, name, false);
        let selection = self.doc.span(method);
        let mut types = Results::default();
        // Other callers, including unknown runtime subtypes, can always exist.
        types.add(UNKNOWN, false)?;
        let mut budget = 64_usize;
        for (caller, site) in sites {
            let Some(argument) = site.args.get(slot) else {
                continue;
            };
            let Some((uri, local)) = positional_target(&methods, site.args.len()) else {
                continue;
            };
            if uri != self.uri || local.owner != owner.name || local.selection != selection {
                continue;
            }
            // A call on self proves which receiver runs the inherited
            // caller. Keep the original declaration for lexical constants.
            let on_self = site.receiver == Summary::Receiver;
            let inherited = on_self && !lineage.contains(&caller.owner);
            let concrete = if on_self && !inherited { local } else { caller };
            let context = self.caller_context(concrete);
            let resolve = |summary: &Summary| self.indexed_input(&context, caller, summary);
            if on_self {
                let target = if inherited { &context } else { owner };
                if local.generated
                    || *shadowed.entry(&concrete.owner).or_insert_with(|| {
                        self.implicit_scopes(target).into_iter().any(|(scope, _)| {
                            self.owner_methods(scope, target.class, true)
                                .any(|(_, d)| d.name == name && d.macro_scope.is_some())
                        })
                    })
                {
                    continue;
                }
                if inherited {
                    let candidates = self.lookup(target, name, false);
                    let Some((_, resolved)) = positional_target(&candidates, site.args.len())
                    else {
                        continue;
                    };
                    if !std::ptr::eq(local, resolved) {
                        continue;
                    }
                }
                types.add_type(self.self_argument(target, site, slot, resolve))?;
                continue;
            }
            let Some(receiver) = resolve(&site.receiver) else {
                continue;
            };
            let arms = receiver.alternatives().unwrap_or_else(|| vec![receiver]);
            budget = budget.checked_sub(arms.len())?;
            if arms.iter().any(|arm| {
                if arm == owner {
                    return true;
                }
                if arm.class {
                    return false;
                }
                let candidates = self.lookup(arm, name, true);
                let Some((_, resolved)) = positional_target(&candidates, site.args.len()) else {
                    return false;
                };
                std::ptr::eq(local, resolved)
                    || (!matches!(site.receiver, Summary::ClassCall { .. })
                        && lineage.contains(&arm.name)
                        && self.overrides(owner, local, resolved))
            }) {
                types.add_type(resolve(argument))?;
            }
        }
        types.finish()
    }

    fn self_argument(
        &self,
        owner: &Receiver,
        site: &call_sites::Site,
        slot: usize,
        resolve: impl Fn(&Summary) -> Option<Receiver>,
    ) -> Option<Receiver> {
        let argument = site.args.get(slot)?;
        let Some(block) = &site.block else {
            return resolve(argument);
        };
        let implicit = block.receiver == Summary::Receiver;
        let target = if implicit {
            owner.clone()
        } else {
            resolve(&block.receiver)?
        };
        if implicit
            && self
                .owner_methods(target.name.clone(), target.class, true)
                .any(|(_, d)| d.name == *block.method && d.macro_scope.is_some())
        {
            return None;
        }
        let mut wrappers = self.lookup(&target, &block.method, !implicit);
        wrappers.retain(|(_, d)| d.accepts_block() && d.parameters.iter().all(|p| !p.required));
        let [(_, wrapper)] = wrappers.as_slice() else {
            return None;
        };
        if !wrapper.plain_yield || wrapper.generated {
            return None;
        }
        if let Some((_, pos)) = block.inputs.iter().find(|(i, _)| *i == slot) {
            self.block_input_for(None, &target, wrappers, block.count, *pos, 1)
        } else {
            resolve(argument)
        }
    }

    fn indexed_input(
        &self,
        context: &Receiver,
        caller: &Declaration,
        summary: &Summary,
    ) -> Option<Receiver> {
        let vars = caller.signature.rsplit_once("forall").map(|(_, vars)| vars);
        let free = |name: &str| vars.is_some_and(|vars| vars.split(',').any(|v| v.trim() == name));
        // Constructors bypass specialization. A free T.new cannot establish
        // the type of either a receiver or an argument.
        if let Summary::ClassCall { owner, .. } = summary {
            let head = owner.split("::").next()?;
            if free(head)
                || (context.name != caller.owner
                    && self.type_parameter(&caller.owner, head).is_some())
            {
                return None;
            }
        }
        // A typed literal like [] of U can also mention a method variable.
        let erased;
        let input = if let Summary::Named(ty) = summary
            && vars.is_some()
        {
            let mut name = String::new();
            for token in ty.split_inclusive(separator) {
                let part = token.trim_end_matches(separator);
                name.push_str(if free(part) { UNKNOWN } else { part });
                name.push_str(&token[part.len()..]);
            }
            erased = Summary::Named(name);
            &erased
        } else {
            summary
        };
        self.summary_result(context, caller, input, None, &mut 8)
    }

    // A detached call has no instantiation for its enclosing class. Use
    // Driver(_, _) so normal field and argument specialization erases only
    // free slots, before resolving constants such as a real ::T.
    fn caller_context(&self, caller: &Declaration) -> Receiver {
        let owner = &caller.owner;
        let params = self.contributing(owner).find_map(|(_, index)| {
            index.constants.get(owner)?.iter().find_map(|&i| {
                let d = &index.declarations[i];
                let (_, tail) = d.signature.split_once(&d.name)?;
                Some(tail.strip_prefix('(')?.split_once(')')?.0)
            })
        });
        let name = if let Some(params) = params {
            let args = params
                .split(',')
                .take(64)
                .map(|_| UNKNOWN)
                .collect::<Vec<_>>();
            format!("{owner}({})", args.join(", "))
        } else {
            owner.clone()
        };
        Receiver {
            name,
            class: caller.class_method,
        }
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

    fn hint_argument(&self, value: Node<'a>, types: &mut Results) -> Option<()> {
        // Follow locals and forwarded arguments through the request cache.
        // Keep a missing argument type as an open alternative.
        types.add_type(self.hint_type(value))
    }
}

// Detached calls carry positional arguments only. A splat or a competing
// restricted overload can change dispatch, so leave those cases to live calls.
fn positional_target<'a>(
    methods: &[(&'a str, &'a Declaration)],
    count: usize,
) -> Option<(&'a str, &'a Declaration)> {
    let mut viable = methods.iter().copied().filter(|(_, d)| {
        !d.accepts_block()
            && (d
                .parameters
                .iter()
                .any(|p| p.kind != ParameterKind::Positional)
                || (d.parameters.len() >= count
                    && d.parameters[count..].iter().all(|p| !p.required)))
    });
    let selected = viable.next()?;
    let method = selected.1;
    (viable.next().is_none()
        && method.kind == 6
        && method.parameters.iter().all(|p| {
            p.kind == ParameterKind::Positional && p.ty.as_deref().is_none_or(|ty| ty == UNKNOWN)
        }))
    .then_some(selected)
}
