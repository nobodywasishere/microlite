use super::{Analysis, Declaration, Receiver};
use crate::{index::ParameterKind, parameters::argument_for};
use tree_sitter::Node;

// The index keeps restriction text, including commas inside generics and tuples.
pub(super) fn types(text: &str) -> Option<Vec<&str>> {
    let mut depth = 0usize;
    let mut args = vec![];
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                args.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < text.len() {
        args.push(text[start..].trim());
    }
    (depth == 0).then_some(args)
}

pub(super) fn input(restriction: &str, count: usize, pos: usize) -> Option<&str> {
    let mut inputs = if let Some(proc) = restriction.strip_prefix("Proc(") {
        let mut args = types(proc.strip_suffix(')')?)?;
        args.pop()?; // Return type
        args
    } else {
        let args = restriction.split_once("->")?.0.trim();
        types(
            args.strip_prefix('(')
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or(args),
        )?
    };
    // Hash#each yields one tuple, which a two-parameter block unpacks.
    if count > 1
        && let [one] = inputs.as_slice()
    {
        inputs = types(one.strip_prefix('{')?.strip_suffix('}')?)?;
    }
    inputs
        .get(pos)
        .copied()
        .filter(|ty| !ty.is_empty() && *ty != "_")
}

impl<'a> Analysis<'a> {
    pub(super) fn block_parameter_type(&self, param: Node<'a>, depth: u8) -> Option<String> {
        let list = param.parent()?;
        let call = list.parent()?.parent().filter(|n| n.kind() == "call")?;
        if depth >= 24 || self.doc.source(list).contains(['(', '*']) {
            return None;
        }
        let params = list
            .named_children(&mut list.walk())
            .filter(|n| n.kind() != "comment")
            .collect::<Vec<_>>();
        let pos = params.iter().position(|n| *n == param)?;
        self.block_input(call, params.len(), pos, depth)
    }

    // In &.a.b the first receiver is the first yielded value. The second
    // receiver is the result of a, not the object running the outer call.
    pub(super) fn shorthand_receiver(&self, expr: Node<'a>, depth: u8) -> Option<Receiver> {
        if depth >= 24 {
            return None;
        }
        let mut outer = expr;
        while let Some(parent) = outer
            .parent()
            .filter(|n| n.kind() == "implicit_object_call")
        {
            outer = parent;
        }
        let arg = outer.parent().filter(|n| n.kind() == "block_argument")?;
        let call = arg.parent()?.parent().filter(|n| n.kind() == "call")?;
        let source = Receiver {
            name: self.block_input(call, 1, 0, depth + 1)?,
            class: false,
        };
        if let Some(inner) = expr.child_by_field_name("receiver") {
            self.project_member(source, inner, depth + 1)
        } else {
            Some(source)
        }
    }

    fn block_input(&self, call: Node<'a>, count: usize, pos: usize, depth: u8) -> Option<String> {
        let (recv, name, external) = self.dispatch(call, depth)?;
        let mut candidates =
            self.narrow_overloads(call, self.lookup(&recv, &name, external), depth);
        // An abstract requirement on an included module (e.g. Enumerable(T))
        // can have a less specific block restriction than its implementation.
        if candidates
            .iter()
            .any(|(_, d)| !d.signature.starts_with("abstract def "))
        {
            candidates.retain(|(_, d)| !d.signature.starts_with("abstract def "));
        }
        let mut result = None;
        for (_, method) in candidates {
            let block = method
                .parameters
                .iter()
                .find(|p| p.kind == ParameterKind::Block);
            if block.is_none() && !method.yields {
                continue;
            }
            let ty = if let Some(restriction) = block.and_then(|p| p.ty.as_deref()) {
                let ty = input(restriction, count, pos)?;
                self.yielded_type(call, &recv, method, ty, depth)?
            } else if method.owner == "Enumerable" && method.name == "each_with_index" {
                // The SDK yields T and a counter starting at offset = 0
                // through an unrestricted block.
                match pos {
                    0 => {
                        let element = self.specialize(&recv, "Enumerable", "T")?;
                        if element == "T" {
                            return None;
                        }
                        element
                    }
                    1 => match call
                        .child_by_field_name("arguments")
                        .and_then(|a| a.named_child(0))
                    {
                        None => "Int32".into(),
                        Some(offset) if self.range_or_integer(offset, depth + 1) == Some(false) => {
                            self.receiver(offset, depth + 1)?.name
                        }
                        _ => return None,
                    },
                    _ => return None,
                }
            } else if recv.class
                && method.name == "build"
                && pos == 0
                && matches!(method.owner.as_str(), "String" | "JSON")
            {
                // These stdlib overloads all forward an untyped & block to a builder.
                let builder = format!("{}::Builder", method.owner);
                if !self
                    .files
                    .iter()
                    .any(|(_, idx)| idx.constants.contains_key(&builder))
                {
                    return None;
                }
                builder
            } else {
                return None;
            };
            if result.as_ref().is_some_and(|prior| prior != &ty) {
                return None;
            }
            result = Some(ty);
        }
        result
    }

    pub(super) fn type_parameter(&self, owner: &str, name: &str) -> Option<usize> {
        self.files.iter().find_map(|(_, index)| {
            index.constants.get(owner)?.iter().find_map(|id| {
                let decl = &index.declarations[*id];
                let (_, tail) = decl.signature.split_once(&decl.name)?;
                let (params, _) = tail.strip_prefix('(')?.split_once(')')?;
                params.split(',').position(|p| p.trim() == name)
            })
        })
    }

    pub(super) fn yielded_type(
        &self,
        call: Node<'a>,
        recv: &Receiver,
        method: &Declaration,
        ty: &str,
        depth: u8,
    ) -> Option<String> {
        // A method variable shadows constants of the same name. Bind it only
        // when every directly restricted argument agrees on a concrete type.
        if let Some((_, vars)) = method.signature.rsplit_once("forall") {
            for var in vars.split(',').map(str::trim) {
                if !ty.split(super::forall::separator).any(|word| word == var) {
                    continue;
                }
                if ty != var {
                    return None;
                }
                let mut binding = None;
                for (i, param) in method.parameters.iter().enumerate() {
                    if param.ty.as_deref() != Some(var)
                        || !matches!(param.kind, ParameterKind::Positional | ParameterKind::Named)
                    {
                        continue;
                    }
                    let arg = argument_for(self.doc, call, method, i)??;
                    let actual = self.receiver(arg, depth + 1)?;
                    if actual.class || binding.as_ref().is_some_and(|name| name != &actual.name) {
                        return None;
                    }
                    binding = Some(actual.name);
                }
                return binding;
            }
        }
        self.specialize(recv, &method.owner, ty)
    }
}
