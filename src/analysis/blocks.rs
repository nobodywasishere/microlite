use super::Analysis;
use crate::index::ParameterKind;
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

fn input(restriction: &str, count: usize, pos: usize) -> Option<&str> {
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
                let ty = input(restriction, params.len(), pos)?;
                if ty == "self" {
                    recv.name.clone()
                } else if let Some(index) = self.type_parameter(&method.owner, ty) {
                    let actual = if let Some((owner, args)) = recv.name.split_once('(') {
                        // An inherited method may come from e.g. Indexable(T) on Array(T).
                        if self.type_parameter(owner, ty) != Some(index) {
                            return None;
                        }
                        types(args.strip_suffix(')')?)?.get(index)?.to_string()
                    } else {
                        self.literal_element(
                            call.child_by_field_name("receiver")?,
                            index,
                            depth + 1,
                        )?
                    };
                    self.resolve_type(call, &actual)
                } else {
                    self.resolve_in(&method.owner, ty)
                }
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

    fn literal_element(&self, mut node: Node<'a>, index: usize, depth: u8) -> Option<String> {
        if node.kind() == "identifier" {
            let id = self.binding(node, self.doc.source(node))?;
            node = id.parent()?.child_by_field_name("rhs")?;
        }
        let field = match (node.kind(), index) {
            ("array", 0) => "of",
            ("hash", 0) => "of_key",
            ("hash", 1) => "of_value",
            _ => return None,
        };
        if let Some(ty) = node
            .children_by_field_name(field, &mut node.walk())
            .find(Node::is_named)
        {
            return Some(self.doc.source(ty).into());
        }
        // Keep literal inference local and bounded. Never extrapolate from a prefix.
        if node.named_child_count() > 16 {
            return None;
        }
        let mut result = None;
        for child in node
            .named_children(&mut node.walk())
            .filter(|n| n.kind() != "comment")
        {
            let item = if node.kind() == "hash" {
                child.named_child(index)?
            } else {
                child
            };
            let ty = self.receiver(item, depth)?;
            if ty.class || result.as_ref().is_some_and(|old| old != &ty.name) {
                return None;
            }
            result = Some(ty.name);
        }
        result
    }
}
