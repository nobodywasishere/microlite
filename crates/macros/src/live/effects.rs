//! A failed expansion contributes no declarations. Its literal structure can
//! still tell us where methods could have been added. Make one scratch index
//! containing all alternatives. Never install that index or perform I/O.
use super::{
    CompilerTarget, Context, Document, HashMap, HashSet, Index, Live, Macros, Node, Site, Tables,
};
use microlite_index::DeclarationKind;

fn method<'a>(doc: &'a Document, node: Node) -> Option<&'a str> {
    Some(
        doc.source(node.child_by_field_name("method")?)
            .trim_start_matches('.'),
    )
}

// An unknown string, boolean or number still emits one literal. Raw source
// (run, commands, .id and arbitrary macro arguments) has no such guarantee.
// Track assignment provenance only for splices, without choosing a value.
fn literal(doc: &Document, node: Node, vars: &HashMap<&str, bool>) -> bool {
    let mut pending = vec![node];
    while let Some(n) = pending.pop() {
        match n.kind() {
            "nil" | "true" | "false" | "integer" | "float" | "char" | "symbol" | "string"
            | "pseudo_constant" | "not" => {}
            "constant" if crate::target::predefined(doc.source(n).trim_start_matches("::")) => {}
            "identifier" if vars.get(doc.source(n)) == Some(&true) => {}
            "index_call" => {
                let Some(recv) = n.child_by_field_name("receiver") else {
                    return false;
                };
                pending.push(recv);
            }
            "conditional" | "expressions" | "or" | "and" => {
                pending.extend(
                    n.named_children(&mut n.walk())
                        .filter(|c| !c.is_extra() && c.kind() != "operator"),
                );
            }
            "call" | "implicit_object_call" => {
                let recv = n.child_by_field_name("receiver");
                match method(doc, n) {
                    Some("stringify" | "symbolize" | "==" | "!=" | "<" | ">" | "<=" | ">=") => {}
                    Some(
                        "env" | "flag?" | "compare_versions" | "file_exists?" | "read_file?"
                        | "read_file",
                    ) if recv.is_none() => {}
                    Some(
                        "chomp" | "strip" | "downcase" | "upcase" | "gsub" | "lines" | "split",
                    ) => match recv {
                        Some(r) => pending.push(r),
                        None => return false,
                    },
                    // MacroId#split returns an array of StringLiteral values.
                    Some("first" | "last")
                        if recv.is_some_and(|r| method(doc, r) == Some("split")) => {}
                    Some("map")
                        if n.child_by_field_name("arguments")
                            .and_then(|a| a.named_child(0))
                            .filter(|b| b.kind() == "block_argument")
                            .and_then(|b| b.named_child(0))
                            .is_some_and(|b| {
                                b.child_by_field_name("receiver").is_none()
                                    && matches!(
                                        method(doc, b),
                                        Some("chomp" | "strip" | "downcase" | "upcase")
                                    )
                            }) =>
                    {
                        let Some(r) = recv else {
                            return false;
                        };
                        pending.push(r);
                    }
                    Some("map")
                        if n.child_by_field_name("arguments")
                            .and_then(|a| a.named_child(0))
                            .filter(|b| b.kind() == "block_argument")
                            .and_then(|b| b.named_child(0))
                            .is_some_and(|b| {
                                matches!(method(doc, b), Some("stringify" | "symbolize"))
                            }) => {}
                    _ => return false,
                }
            }
            _ => return false,
        }
    }
    true
}

fn assignments<'a>(doc: &'a Document, node: Node, vars: &mut HashMap<&'a str, bool>) {
    let mut pending = vec![node];
    while let Some(n) = pending.pop() {
        if matches!(n.kind(), "assign" | "op_assign") {
            let safe = n
                .children_by_field_name("rhs", &mut n.walk())
                .all(|rhs| literal(doc, rhs, vars));
            for id in n.children_by_field_name("lhs", &mut n.walk()) {
                let name = doc.source(id);
                *vars.entry(name).or_insert(n.kind() == "assign") &= safe;
            }
        }
        pending.extend(n.named_children(&mut n.walk()));
    }
}

fn possible_source(
    doc: &Document,
    node: Node,
    target: Option<&crate::target::Target>,
) -> Option<String> {
    projection(doc, node, target, None)
}

// Expand literal loop rows independently, visiting both arms of every
// unresolved condition within each row. No host reads or graph lookups.
fn literal_loop(ctx: &Context, doc: &Document, node: Node) -> Option<String> {
    if node.kind() != "macro_for" {
        return None;
    }
    let body = node.child_by_field_name("body")?;
    let local = Context {
        inputs: None,
        files: &[],
        owners: None,
        ..*ctx
    };
    let mut eval = super::super::Eval::new(&local, doc, node);
    let vars = node
        .children_by_field_name("var", &mut node.walk())
        .map(|n| doc.source(n))
        .collect::<Vec<_>>();
    let values = super::super::Value::syntax(doc, node.child_by_field_name("cond")?)?;
    for (i, mut row) in super::super::rows(values)?.enumerate() {
        eval.tick(super::super::DEPTH)?;
        row.push(super::super::Value::Int(i as i64));
        if row.len() < vars.len() {
            return None;
        }
        let old = eval.push(&vars, row);
        let text = projection(doc, body, Some(ctx.target), Some(&mut eval))?;
        eval.write(&text)?;
        eval.restore(old);
    }
    Some(eval.output)
}

// A guard inside a header can change a name or declaration nesting.
pub(super) fn statement(doc: &Document, parent: Node, node: Node) -> bool {
    let before = &doc.text[parent.start_byte()..node.start_byte()];
    let after = &doc.text[node.end_byte()..parent.end_byte()];
    let boundary = [';', '\r', '\n'];
    before.rsplit(boundary).next().unwrap().trim().is_empty()
        && after.split(boundary).next().unwrap().trim().is_empty()
}

fn projection(
    doc: &Document,
    node: Node,
    target: Option<&crate::target::Target>,
    mut row: Option<&mut super::super::Eval<'_>>,
) -> Option<String> {
    let mut pending = vec![node];
    let mut vars = HashMap::new();
    let mut source = String::new();
    while let Some(n) = pending.pop() {
        if n != node
            && matches!(n.kind(), "macro_if" | "macro_unless" | "macro_for")
            && let Some(parent) = n.parent()
            && !statement(doc, parent, n)
        {
            return None;
        }
        match n.kind() {
            "expressions" => {
                source.push('\n');
                let start = pending.len();
                pending.extend(n.named_children(&mut n.walk()));
                pending[start..].reverse();
            }
            "macro_content" => {
                // Splices inside quoted text can change the quoting itself.
                let text = doc.source(n);
                if text.contains("{{") || text.contains("{%") {
                    return None;
                }
                source.push_str(text);
            }
            "macro_if" | "macro_unless" | "macro_elsif" => {
                if let Some(arm) = target.and_then(|t| t.selected_arm(doc, n)) {
                    pending.extend(arm);
                } else {
                    assignments(doc, n.child_by_field_name("cond")?, &mut vars);
                    pending.extend(n.child_by_field_name("else"));
                    pending.extend(n.child_by_field_name("then"));
                }
            }
            "macro_statement" | "macro_for" if row.is_some() => return None,
            "macro_expression" if row.is_some() => {
                let eval = row.as_mut()?;
                let value = eval.eval(doc, n.named_child(0)?, super::super::DEPTH)?;
                source.push_str(&eval.ctx.render(&value)?);
            }
            "macro_statement" => assignments(doc, n, &mut vars),
            "macro_def" => {
                if let Some(params) = n.child_by_field_name("params") {
                    for param in params.named_children(&mut params.walk()) {
                        if let Some(id) = param.child_by_field_name("name") {
                            vars.insert(doc.source(id), false);
                        }
                    }
                }
                pending.extend(n.child_by_field_name("body"));
            }
            "macro_for" | "macro_begin" | "macro_else" => {
                for var in n.children_by_field_name("var", &mut n.walk()) {
                    vars.insert(doc.source(var), false);
                }
                pending.extend(n.child_by_field_name("body"));
            }
            "macro_expression" if target.is_some() && literal(doc, n.named_child(0)?, &vars) => {
                // An integer next to an identifier can change an owner name.
                let part = |c: char| c.is_alphanumeric() || c == '_';
                if source.ends_with(part) || doc.text[n.end_byte()..].starts_with(part) {
                    return None;
                }
                source.push_str("nil");
            }
            _ => return None,
        }
    }
    Some(source)
}

// The project graph needs the same set of possible imports when an
// undecidable guard contains declarations next to its literal requires.
pub fn import_branches(doc: &Document, node: Node) -> Option<Vec<String>> {
    if !matches!(node.kind(), "macro_if" | "macro_unless") || node.has_error() {
        return None;
    }
    let source = possible_source(doc, node, None)?;
    let index = Index::fragment(&mut crate::parser(), source, "")?;
    (!index.incomplete
        && index.requires.iter().all(|p| {
            !p.contains("#{") && !p.contains("{{") && !p.contains("{%") && !p.contains('\\')
        }))
    .then_some(index.requires)
}

pub(super) fn bound(
    ctx: &Context,
    doc: &Document,
    node: Node,
    parser: &mut tree_sitter::Parser,
    tables: Tables<'_>,
    owners: &mut HashSet<String>,
    imports: bool,
) -> Option<()> {
    let source = possible_source(doc, node, Some(ctx.target))?;
    let root = Index::fragment(parser, source, ctx.owner)?;
    if !(root.requires.is_empty() || imports && import_branches(doc, node).is_some()) {
        return None;
    }
    let mut projection = Projection {
        ctx,
        parser,
        tables,
        owners,
        seen: HashSet::new(),
        work: super::Trail::default(),
        pending: vec![root],
    };
    if projection.drain().is_none() {
        // A known call or hook can escape even a lexically local arm.
        projection.owners.insert(String::new());
    }
    Some(())
}

struct Projection<'a> {
    ctx: &'a Context<'a>,
    parser: &'a mut tree_sitter::Parser,
    tables: Tables<'a>,
    owners: &'a mut HashSet<String>,
    seen: HashSet<(usize, usize, String, Box<str>)>,
    work: super::Trail,
    pending: Vec<Index>,
}

impl Projection<'_> {
    fn drain(&mut self) -> Option<()> {
        while let Some(index) = self.pending.pop() {
            self.index(&index)?;
        }
        Some(())
    }

    fn index(&mut self, index: &Index) -> Option<()> {
        if index.incomplete || !index.incomplete_sites.is_empty() {
            return None;
        }
        for d in &index.declarations {
            if d.macro_scope.is_some() {
                // New macro definitions can affect existing invocations.
                return None;
            }
            if d.is_type() || d.kind == DeclarationKind::Constant {
                self.owners.insert(d.qualified());
            }
            if !d.is_type() && !d.owner().is_empty() {
                self.owners.insert(d.owner().to_owned());
            }
            if d.kind == DeclarationKind::Method && !d.class_method {
                self.templates(self.tables.hooks.get(d.owner()), d.owner(), None)?;
            }
        }
        for site in &index.sites {
            self.site(site)?;
        }
        Some(())
    }

    fn site(&mut self, site: &Site) -> Option<()> {
        if let Some(name) = &site.name {
            if site.hook.is_some() || !site.owner.is_empty() {
                self.owners.insert(site.owner.clone());
            }
            self.templates(self.tables.macros.get(name), &site.owner, Some(site))?;
        } else {
            let doc = Document::new(self.parser, site.code.to_string(), 0);
            let node = doc.tree.root_node().named_child(0)?;
            let source = possible_source(&doc, node, Some(self.ctx.target))
                .or_else(|| literal_loop(self.ctx, &doc, node))?;
            let nested = Index::fragment(self.parser, source, &site.owner)?;
            if !(nested.requires.is_empty() || import_branches(&doc, node).is_some()) {
                return None;
            }
            self.pending.push(nested);
        }
        Some(())
    }

    // Try all templates without choosing an overload. Visit each distinct
    // invocation once. Generated source shares the usual expansion budget.
    fn templates(
        &mut self,
        candidates: Option<&Vec<super::Candidate>>,
        owner: &str,
        call: Option<&Site>,
    ) -> Option<()> {
        for candidate in candidates.into_iter().flatten() {
            let def = candidate.parsed(self.ctx, self.parser)?;
            let node = super::super::macro_node(def)?;
            let code = call.map_or("", |site| site.code.as_ref());
            if !self.seen.insert((
                candidate.file,
                candidate.index,
                owner.to_owned(),
                code.into(),
            )) {
                continue;
            }
            let body = if let Some(body) = possible_source(def, node, Some(self.ctx.target)) {
                body
            } else {
                // A concrete argument can determine every field or accessor
                // without consulting any declarations. Never assume a reflected
                // absence when collecting these possibilities.
                let site = call.filter(|s| s.hook.is_none())?;
                let doc = Document::new(self.parser, site.code.to_string(), 0);
                let call = doc.tree.root_node().named_child(0)?;
                let trace = super::super::Owners::default();
                trace.trace();
                let isolated = Context {
                    inputs: None,
                    files: &[],
                    owner,
                    owners: Some(&trace),
                    ..*self.ctx
                };
                let line = self.ctx.files[candidate.file].1.declarations[candidate.index]
                    .range
                    .start_line();
                let body =
                    super::super::expand_parsed(&isolated, def, line, &doc, call, site.origin)?
                        .source;
                if !trace.take_reads().owners.is_empty() {
                    return None;
                }
                body
            };
            if !self.work.charge(body.len() + size_of::<Index>()) {
                return None;
            }
            let nested = Index::fragment(self.parser, body, owner)?;
            if !nested.requires.is_empty() {
                return None;
            }
            self.pending.push(nested);
        }
        Some(())
    }
}

impl Live {
    // Potential imports cannot prove each other's guards. Only the selected
    // target and source structure can discard an alternative here.
    pub fn possible(
        &self,
        sdk: &Self,
        files: &[(&str, &Index)],
        alternatives: &[(&str, &Index)],
    ) -> Option<Box<Self>> {
        let mut extra = Box::new(Self::default());
        if alternatives.is_empty()
            && self.reflections().next().is_none()
            && sdk.reflections().next().is_none()
        {
            return Some(extra);
        }
        let mut macros = Macros::new();
        let mut hooks = Macros::new();
        for (file, (_, index)) in files.iter().enumerate() {
            super::install(&mut hooks, super::register(&mut macros, file, index, 0));
        }
        let ctx = Context {
            inputs: None,
            owners: None,
            files,
            owner: "",
            target: &self.target,
            uri: "",
            before: 0,
        };
        let mut parser = crate::parser();
        let mut p = Projection {
            ctx: &ctx,
            parser: &mut parser,
            tables: Tables {
                macros: &macros,
                hooks: &hooks,
            },
            owners: &mut extra.open_owners,
            seen: HashSet::new(),
            work: super::Trail::default(),
            pending: vec![],
        };
        for (_, index) in alternatives {
            p.index(index)?;
        }
        p.drain()?;

        // A successful reflection check depends on what declarations were
        // visible to it. Revisit affected checks until no more owners open.
        let mut guards = self
            .reflections()
            .chain(sdk.reflections())
            .collect::<Vec<_>>();
        loop {
            let mut changed = false;
            let mut i = 0;
            while i < guards.len() {
                let (reads, site) = guards[i];
                if reads
                    .iter()
                    .all(|r| self.complete_for(r) && sdk.complete_for(r) && complete(p.owners, r))
                {
                    i += 1;
                    continue;
                }
                p.site(site)?;
                p.drain()?;
                guards.swap_remove(i);
                changed = true;
            }
            if !changed {
                break;
            }
        }
        Some(extra)
    }
}

pub(super) fn complete(owners: &HashSet<String>, mut owner: &str) -> bool {
    loop {
        if owners.contains(owner) || owners.contains("") {
            return false;
        }
        let Some((parent, _)) = owner.rsplit_once("::") else {
            return true;
        };
        owner = parent;
    }
}
