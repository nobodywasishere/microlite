use super::{Ctx, Declaration, Node, Receiver, ancestors, in_text, named_key};
use crate::{document::Span, index::macros::Source};
use microlite_types::Limits;
use std::collections::BTreeMap;

pub struct Binding<'a> {
    pub uri: &'a str,
    pub span: &'a Span,
    pub ty: Option<Receiver>,
}

impl Ctx<'_> {
    pub(super) fn injected(&self, id: Node) -> Option<Binding<'_>> {
        if id.kind() != "identifier"
            || named_key(id)
            || in_text(id)
            || id.parent().is_some_and(|p| {
                p.child_by_field_name("method") == Some(id)
                    || p.child_by_field_name("name") == Some(id)
            })
        {
            return None;
        }
        self.macro_locals(id).remove(self.doc.source(id))
    }

    fn macros_named<'b>(
        &'b self,
        owner: &str,
        name: &'b str,
    ) -> impl Iterator<Item = (&'b str, &'b Declaration)> {
        let class = Receiver {
            name: self.paths.typed(owner),
            class: !owner.is_empty(),
        };
        self.implicit_scopes(&class)
            .into_iter()
            .flat_map(move |(scope, _)| self.owner_methods(scope.name, scope.class, true))
            .filter(move |(_, d)| d.name == name && d.macro_scope.is_some())
    }

    fn find_macro<'b>(&'b self, owner: &str, name: &'b str) -> Option<(&'b str, &'b Declaration)> {
        let mut matches = self.macros_named(owner, name);
        let item = matches.next()?;
        matches.next().is_none().then_some(item)
    }

    fn macro_target(&self, call: Node) -> Option<(String, &str)> {
        let name = self.doc.source(call.child_by_field_name("method")?);
        let owner = match call.child_by_field_name("receiver") {
            Some(n) if n.kind() == "constant" => self.resolve_type(n, self.doc.source(n)),
            None if call.child(0)?.kind() == "::" => String::new(),
            None => {
                let recv = self.implicit_target(self.implicit(call), call, name);
                if !recv.class && !recv.name.is_empty() {
                    return None;
                }
                recv.name.to_string()
            }
            _ => return None,
        };
        Some((owner, name))
    }

    pub(super) fn macro_at_call(&self, call: Node) -> Option<(&str, &Declaration)> {
        let (owner, name) = self.macro_target(call)?;
        self.find_macro(&owner, name)
    }

    // Expanding needs one definition. Suppressing diagnostics in syntax
    // passed to a macro only needs to know that a macro might handle it.
    pub(super) fn may_call_macro(&self, call: Node) -> bool {
        self.macro_target(call)
            .is_some_and(|(owner, name)| self.macros_named(&owner, name).next().is_some())
    }

    pub fn macro_locals(&self, node: Node) -> BTreeMap<&str, Binding<'_>> {
        let blocks: Vec<_> = ancestors(node)
            .take_while(|n| !matches!(n.kind(), "method_def" | "macro_def"))
            .filter(|n| n.kind() == "block")
            .filter_map(|n| n.parent().filter(|p| p.kind() == "call"))
            .collect();
        let mut locals = BTreeMap::<&str, Binding>::new();
        for call in blocks.into_iter().rev() {
            let mut current = self.macro_at_call(call);
            // The innermost wrapper creates the environment. Replay the
            // outer wrappers in return order so assignments see that scope.
            let mut chain: Vec<(_, &Declaration, _)> = vec![];
            while let Some((uri, d)) = current {
                if Limits::reached("MACRO_CHAIN", chain.len() == Limits::MACRO_CHAIN)
                    || chain.iter().any(|(_, item, _)| std::ptr::eq(*item, d))
                {
                    chain.clear();
                    break;
                }
                let Some(scope) = d.macro_scope.as_deref() else {
                    break;
                };
                chain.push((uri, d, scope));
                current = scope.forward.as_ref().and_then(|(obj, name)| {
                    let owner = if obj.is_empty() {
                        d.owner().to_owned()
                    } else {
                        self.resolve_in(d.owner(), obj)
                    };
                    self.find_macro(&owner, name)
                });
            }
            for (uri, d, scope) in chain.into_iter().rev() {
                for local in &scope.locals {
                    let ty = match &local.source {
                        Source::Typed(ty) => {
                            Some(self.paths.instance(&self.resolve_in(d.owner(), ty)))
                        }
                        Source::Call(obj, method) => {
                            let Some(recv) = locals.get(obj.as_str()).and_then(|l| l.ty.as_ref())
                            else {
                                continue;
                            };
                            let matches = self.lookup(recv, method, true);
                            self.unique_result(&matches).and_then(|method| {
                                self.method_result(recv, method, &mut { Limits::SUMMARY_BUDGET })
                            })
                        }
                    };
                    locals.insert(
                        &local.name,
                        Binding {
                            uri,
                            span: &local.span,
                            ty,
                        },
                    );
                }
            }
        }
        locals
    }
}

// Generated expressions borrow the caller's lexical environment. A local
// with an unknown type still shadows a method with the same name.
pub(super) struct Expansion<'a> {
    pub owner: Receiver,
    pub lookup: &'a dyn Fn(&str) -> Option<Option<Receiver>>,
    before: usize,
    remaining: &'a std::cell::Cell<u8>,
}

pub(super) enum Site<'a> {
    Call(Node<'a>),
    Method(&'a Declaration),
}

impl<'a> Ctx<'a> {
    pub(super) fn binding_type_at(
        &self,
        id: Node<'a>,
        site: Node<'a>,
        depth: u8,
    ) -> Option<Receiver> {
        let value = match super::conditions::joined_at(id, site) {
            Some(root) => self.joined_type(root, id, depth + 1),
            None => self.hint_type(id),
        };
        self.narrow(Some(id), site, value)
    }

    fn captured_at(&self, call: Node<'a>, name: &str, depth: u8) -> Option<Option<Receiver>> {
        if let Some(id) = self.binding(call, name) {
            return Some(self.binding_type_at(id, call, depth));
        }
        if let Some(local) = self.macro_locals(call).remove(name) {
            return Some(local.ty);
        }
        if let Some(frame) = &self.expansion {
            return (frame.lookup)(name);
        }
        if !self.hosts.is_empty() && self.hosts.iter().all(|site| site.locals.contains_key(name)) {
            return Some(
                self.capture_type(name)
                    .map(|name| self.paths.instance(&name)),
            );
        }
        None
    }

    pub(super) fn expanded(
        &self,
        node: Node<'a>,
        selected: Option<(&Receiver, &Declaration)>,
        depth: u8,
        parameter: Option<&str>,
    ) -> Option<Receiver> {
        let depth = depth.max(self.queries.inference.depth.get());
        if node.has_error() {
            return None;
        }
        self.charge_expansion(depth)?;
        let before = self.expansion_site(node);
        let caller = self.implicit(node);
        let method = selected.map(|(_, d)| d);
        let explicit = selected.filter(|_| node.child_by_field_name("receiver").is_some());
        let owner = explicit.map_or(caller.name.as_str(), |(_, d)| d.owner());
        let ctx = crate::macros::Context {
            inputs: self.program.inputs.map(|view| {
                let origin = method.map_or(self.uri, |d| self.declaration_uri(d));
                view.at(origin)
            }),
            owners: self.queries.names.program,
            files: &self.program.files,
            owner,
            target: self.program.target,
            uri: self.uri,
            before,
        };
        if method.is_none()
            && let Some(ty) = crate::macros::file_type(&ctx, self.doc, node)
        {
            return Some(self.paths.member(ty));
        }
        use crate::macros::{Expansion, Invocation};
        let types = if let Some((recv, _)) = explicit {
            Some(self.macro_types(recv, owner)?)
        } else {
            None
        };
        let mode = match method {
            Some(d) => Invocation::Call {
                template: d.macro_scope.as_ref()?.template.as_deref()?,
                line: d.range.start_line(),
            },
            None => Invocation::Inline,
        };
        let Expansion {
            source,
            effects: splices,
        } = ctx.expand_in(self.doc, node, mode, types)?;
        // Multiple splices can see different bindings for the same parameter.
        let binding = match (parameter, splices.bodies.as_slice()) {
            (Some(name), [at]) => Some((name, *at, splices.identifiers.as_slice())),
            (Some(_), _) => return None,
            (None, _) => None,
        };
        if source.trim().is_empty() || source.trim() == self.doc.source(node).trim() {
            return None;
        }
        let fragment = crate::document::Document::new(&mut crate::parser(), source, 0);
        let lookup = |name: &str| self.captured_at(node, name, depth);
        self.analyze_fragment(Site::Call(node), &fragment, caller, &lookup, depth, binding)
    }

    fn macro_types(&self, recv: &Receiver, owner: &str) -> Option<crate::macros::TypeBindings<'a>> {
        let receiver = self.unalias(&recv.name)?;
        let actual = Receiver {
            name: self.paths.typed(&receiver),
            class: recv.class,
        };
        let mut arguments = BTreeMap::new();
        for name in self.type_parameters(owner).unwrap_or_default() {
            let ty = self
                .specialize(&actual, owner, name)
                .filter(|ty| ty != name && ty != crate::types::unions::UNKNOWN);
            arguments.insert(name, ty);
        }
        Some(crate::macros::TypeBindings {
            receiver,
            arguments,
        })
    }

    // An inline macro runs in the callee. Its generated code can read
    // method arguments, never arbitrary locals at the call site.
    pub(super) fn inline_method(
        &self,
        target: &Receiver,
        method: &Declaration,
        source: &str,
        call: Option<super::returns::Inputs<'a, '_>>,
        depth: u8,
    ) -> Option<Receiver> {
        use crate::{
            document::Document,
            index,
            macros::{Context, Invocation},
        };
        self.charge_expansion(depth)?;
        let mut parser = crate::parser();
        let def = Document::new(&mut parser, source.into(), 0);
        let node = index::method_fragment(&def)?;
        let body = index::inline_body(node)?;
        let uri = self.declaration_uri(method);
        let ctx = Context {
            inputs: self.program.inputs.map(|view| view.at(uri)),
            owners: self.queries.names.program,
            files: &self.program.files,
            owner: method.owner(),
            target: self.program.target,
            uri,
            before: method.start,
        };
        let mut types = self.macro_types(target, method.owner())?;
        if let Some(vars) = call.and_then(|c| c.vars) {
            types.arguments.extend(vars.arguments_at_call());
        }
        let result = ctx.expand_in(&def, body, Invocation::Inline, Some(types))?;
        let fragment = Document::new(&mut parser, result.source, 0);
        let lookup = |name: &str| {
            let summary = index::argument_summary(&self.paths, &def, node, name)?;
            Some(self.summary_result(
                target,
                method,
                &summary,
                call,
                &mut Limits::summary_budget(depth)?,
            ))
        };
        self.analyze_fragment(
            Site::Method(method),
            &fragment,
            target.clone(),
            &lookup,
            depth,
            None,
        )
    }

    // Nested expansions share a limit, including failed and sibling calls.
    pub(super) fn charge_expansion(&self, depth: u8) -> Option<()> {
        // Reflection can inspect arbitrary owners and method names outside
        // semantic lookup. Even a failed expansion may depend on a miss.
        self.depend_on_all_members();
        if Limits::expression(depth.max(self.queries.inference.depth.get())) {
            return None;
        }
        if let Some(frame) = &self.expansion {
            frame
                .remaining
                .set(frame.remaining.get().checked_sub(1).or_else(|| {
                    Limits::hit("MACRO_FRAGMENTS");
                    None
                })?);
        }
        Some(())
    }

    pub(super) fn expansion_site(&self, node: Node) -> usize {
        self.expansion
            .as_ref()
            .map_or(node.start_byte(), |frame| frame.before)
    }

    pub(super) fn analyze_fragment(
        &self,
        site: Site,
        fragment: &crate::document::Document,
        owner: Receiver,
        lookup: &dyn Fn(&str) -> Option<Option<Receiver>>,
        depth: u8,
        binding: Option<(&str, usize, &[usize])>,
    ) -> Option<Receiver> {
        let depth = depth.max(self.queries.inference.depth.get());
        // The first call produced this fragment.
        let budget = std::cell::Cell::new(Limits::MACRO_FRAGMENTS - 1);
        let remaining = self
            .expansion
            .as_ref()
            .map_or(&budget, |frame| frame.remaining);
        let (uri, before) = match site {
            Site::Call(node) => (self.uri, self.expansion_site(node)),
            Site::Method(method) => (self.declaration_uri(method), method.start),
        };
        let root = fragment.tree.root_node();
        if root.has_error() || !fragment.recovered_dots.is_empty() {
            return None;
        }
        let mut generated = self.nested(uri, fragment);
        generated.expansion = Some(Expansion {
            owner,
            lookup,
            before,
            remaining,
        });
        generated.queries.inference.depth.set(depth + 1);
        let result = if let Some((name, at, identifiers)) = binding {
            // Only a binding in the generated code can supply this slot.
            // A caller local of the same name is not evidence.
            // Read at the first token, before any exit guards in the
            // spliced statement have narrowed its continuation.
            let start = root.descendant_for_byte_range(at, at + 1)?;
            if start.start_byte() != at || start.parent().is_some_and(in_text) {
                return None;
            }
            let id = generated
                .bindings(start, at)
                .into_iter()
                .find(|id| fragment.source(*id) == name)?;
            identifiers.binary_search(&id.start_byte()).ok()?;
            generated.binding_type_at(id, start, depth + 1)
        } else if matches!(site, Site::Method(_)) {
            generated.expanded_method_result()
        } else {
            generated.hint_type(root)
        };
        self.depend_on(&generated);
        result
    }
}
