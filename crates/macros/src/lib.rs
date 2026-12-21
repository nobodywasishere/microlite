//! Pure compile-time evaluation over the editor's current declaration index.
//! File and generator requests go through MacroHost. Unknown operations and exhausted budgets
//! discard the invocation, including any text already produced.
use microlite_index as index;
use microlite_macro_values as macro_values;
use microlite_syntax::{self as syntax, document, parser};
use microlite_target as target;
use microlite_types as types;

mod compiler;
pub use compiler::CompilerTarget;
mod ecr;
mod inputs;
mod live;
pub use inputs::{Inputs, MacroHost};
pub use live::{Live, import_branches};
mod reflect;
pub use reflect::{Owners, builtin};

use crate::macro_values::{self as value, MAX_BYTES as WORK_BYTES, MAX_DEPTH as DEPTH, Value};
use crate::{document::Document, index::Index};
use tree_sitter::Node;

pub struct Context<'a> {
    pub inputs: Option<Inputs<'a>>,
    pub owners: Option<&'a reflect::Owners>,
    pub files: &'a [(&'a str, &'a Index)],
    pub owner: &'a str,
    pub target: &'a crate::target::Target,
    pub uri: &'a str,
    pub before: usize,
}
use std::collections::BTreeMap;

pub const GENERATOR_BYTES: usize = 64 * 1024;

// Crystal parses SemanticVersion components as signed 32-bit integers.
// Build metadata never affects compare_versions.
pub fn version(raw: &str) -> Option<semver::Version> {
    let version = semver::Version::parse(raw).ok()?;
    [version.major, version.minor, version.patch]
        .iter()
        .all(|&v| v <= i32::MAX as u64)
        .then_some(version)
}

// Resolve a target guard before the project graph exists. Avoid drawing
// conclusions about user declarations from the deliberately empty index.
pub(crate) fn target_guard(
    target: &crate::target::Target,
    doc: &Document,
    node: Node,
) -> Option<bool> {
    let mut pending = vec![node];
    while let Some(n) = pending.pop() {
        match n.kind() {
            "constant" => {
                let path = doc.source(n).trim_start_matches("::");
                if path != "Crystal" && !crate::target::predefined(path) {
                    return None;
                }
                continue;
            }
            "instance_var" | "assign" | "op_assign" => return None,
            "expressions" if n.named_child_count() != 1 => return None,
            "call" => {
                let name = doc.source(n.child_by_field_name("method")?);
                if n.child_by_field_name("receiver").is_none()
                    && !matches!(name, "flag?" | "host_flag?" | "compare_versions" | "env")
                {
                    return None;
                }
                if matches!(name, "has_constant?" | "constant") {
                    let arg = n.child_by_field_name("arguments")?.named_child(0)?;
                    if !crate::target::CONSTANTS.contains(&Value::syntax(doc, arg)?.id()?.as_str())
                    {
                        return None;
                    }
                }
                if matches!(
                    name,
                    "constants"
                        | "has_method?"
                        | "methods"
                        | "all_methods"
                        | "resolve?"
                        | "resolve"
                ) {
                    return None;
                }
            }
            _ => {}
        }
        pending.extend(n.named_children(&mut n.walk()));
    }
    let ctx = Context {
        inputs: None,
        owners: None,
        files: &[],
        owner: "",
        uri: "",
        target,
        before: 0,
    };
    Some(Eval::new(&ctx, doc, node).eval(doc, node, DEPTH)?.truthy())
}

/// The invocation uses the caller's current tree. Only the indexed macro
/// definition may need parsing. The live index already holds parsed definitions.
pub enum Invocation<'a> {
    Inline,
    Call {
        template: &'a str,
        line: usize,
    },
    Missing {
        template: &'a str,
        line: usize,
        invocation: String,
    },
    // Place a marker at each insertion so the caller can inspect its scope.
    Trace {
        template: &'a str,
        line: usize,
        indexed: &'a dyn Fn(&str) -> bool,
    },
}

/// Only a complete render produces an expansion. Empty source is valid.
pub struct Expansion {
    pub source: String,
    pub effects: Effects,
}

/// The receiver at the call site can specialize a generic or inherit
/// a macro. Ordinary constants still resolve in the definition's scope.
pub struct TypeBindings<'a> {
    pub receiver: String,
    pub arguments: BTreeMap<&'a str, Option<String>>,
}

/// All offsets refer to the emitted source. Keep literal identifiers distinct
/// from block splices even if the identifiers have the same spelling.
#[derive(Default)]
pub struct Effects {
    pub bodies: Vec<usize>,
    pub identifiers: Vec<usize>,
    pub reads: Vec<(usize, String)>,
    pub renders: Vec<(usize, String)>,
    pub literals: Vec<(std::ops::Range<usize>, crate::document::Span)>,
}

impl Context<'_> {
    /// None discards partial output and offsets. The host can still complete
    /// a requested input and trigger re-evaluation of an unresolved call.
    pub fn expand(&self, doc: &Document, call: Node, mode: Invocation<'_>) -> Option<Expansion> {
        self.expand_in(doc, call, mode, None)
    }

    pub fn expand_in(
        &self,
        doc: &Document,
        call: Node,
        mode: Invocation<'_>,
        types: Option<TypeBindings<'_>>,
    ) -> Option<Expansion> {
        if call.has_error() && !matches!(mode, Invocation::Missing { .. }) {
            return None;
        }
        let mut eval = Eval::new(self, doc, call);
        eval.types = types;
        match mode {
            Invocation::Inline => eval.emit(doc, call, DEPTH)?,
            Invocation::Call { template, line } => {
                let def = Document::new(&mut crate::parser(), template.into(), 0);
                eval.definition_line = line;
                eval.render(&def)?;
            }
            Invocation::Missing {
                template,
                line,
                invocation,
            } => {
                let def = Document::new(&mut crate::parser(), template.into(), 0);
                let point = call.start_position();
                let column = doc.text[call.start_byte() - point.column..call.start_byte()]
                    .chars()
                    .count();
                return method_hook(
                    self,
                    &def,
                    line,
                    Value::GeneratedCall(invocation, point.row + 1, column + 1),
                );
            }
            Invocation::Trace {
                template,
                line,
                indexed,
            } => {
                eval.indexed = Some(indexed);
                eval.definition_line = line;
                if template.is_empty() {
                    eval.emit(doc, call, DEPTH)?;
                } else {
                    let def = Document::new(&mut crate::parser(), template.into(), 0);
                    eval.render(&def)?;
                }
            }
        }
        Some(eval.finish())
    }
}

fn macro_node(def: &Document) -> Option<Node<'_>> {
    let root = def.complete_root()?;
    if root.named_child_count() != 1 {
        return None;
    }
    root.named_child(0).filter(|n| n.kind() == "macro_def")
}

fn expand_parsed(
    ctx: &Context<'_>,
    def: &Document,
    definition_line: usize,
    doc: &Document,
    call: Node,
    origin: (usize, usize),
) -> Option<Expansion> {
    let mut eval = Eval::new(ctx, doc, call);
    eval.origin = origin;
    eval.definition_line = definition_line;
    eval.render(def)?;
    Some(eval.finish())
}

// Crystal gives method_added a Def and method_missing an unqualified Call.
// Neither hook needs to reparse a synthetic invocation to bind its argument.
fn method_hook(
    ctx: &Context<'_>,
    def: &Document,
    definition_line: usize,
    argument: Value,
) -> Option<Expansion> {
    let node = macro_node(def)?;
    let params = node.child_by_field_name("params")?;
    let param = params.named_child(0)?;
    if params.named_child_count() != 1 || param.kind() != "param" {
        return None;
    }
    let name = def.source(param.child_by_field_name("name")?);
    let mut eval = Eval::new(ctx, def, node);
    eval.definition_line = definition_line;
    eval.vars.insert(name.into(), argument);
    eval.emit(def, node.child_by_field_name("body")?, DEPTH)?;
    Some(eval.finish())
}

fn inline_at(ctx: &Context<'_>, doc: &Document, node: Node, line: usize) -> Option<Expansion> {
    if node.has_error() {
        return None;
    }
    let mut eval = Eval::new(ctx, doc, node);
    eval.definition_line = line;
    eval.emit(doc, node, DEPTH)?;
    Some(eval.finish())
}

struct Eval<'a> {
    ctx: &'a Context<'a>,
    types: Option<TypeBindings<'a>>,
    call: Node<'a>,
    caller: &'a Document,
    // Both documents can be fragments. Defaults observe the caller,
    // while expressions in the body observe the definition.
    origin: (usize, usize),
    definition_line: usize,
    scopes: BTreeMap<String, Vec<String>>,
    vars: BTreeMap<String, Value>,
    temps: BTreeMap<String, usize>,
    output: String,

    // Only set for a speculative pass collecting possible declaration owners.
    unknown_guard: Option<bool>,
    indexed: Option<&'a dyn Fn(&str) -> bool>,
    effects: Effects,
    remaining: usize,
}

impl<'a> Eval<'a> {
    fn new(ctx: &'a Context<'a>, caller: &'a Document, call: Node<'a>) -> Self {
        Self {
            ctx,
            types: None,
            caller,
            call,
            origin: (0, 0),
            definition_line: 0,
            scopes: BTreeMap::new(),
            vars: BTreeMap::new(),
            temps: BTreeMap::new(),
            output: String::new(),

            unknown_guard: None,
            indexed: None,
            effects: Effects::default(),
            remaining: WORK_BYTES,
        }
    }
    fn finish(self) -> Expansion {
        Expansion {
            source: self.output,
            effects: self.effects,
        }
    }

    fn write(&mut self, text: &str) -> Option<()> {
        self.remaining = self.remaining.checked_sub(text.len())?;
        self.output.push_str(text);
        Some(())
    }
    fn tick(&mut self, depth: usize) -> Option<usize> {
        self.remaining = self.remaining.checked_sub(size_of::<Value>())?;
        depth.checked_sub(1)
    }

    fn render(&mut self, def: &Document) -> Option<()> {
        let node = macro_node(def)?;
        self.bind(def, node)?;
        if let Some(body) = node.child_by_field_name("body") {
            self.emit(def, body, DEPTH)?;
        }
        Some(())
    }

    // Macro args are syntax, not inferred runtime values. Use the external
    // label to bind a named argument and the internal name inside the macro.
    fn bind(&mut self, def: &Document, node: Node) -> Option<()> {
        let origin = value::observes_location(&def.text).then_some(self.origin);
        let argument = |arg: Node| {
            if arg.kind() == "pseudo_constant" {
                return match self.caller.source(arg) {
                    "__LINE__" => Some(Value::Int(
                        (self.origin.0 + arg.start_position().row + 1) as i64,
                    )),
                    word => eval::location(self.ctx.uri, word),
                };
            }
            Value::argument(self.caller, arg, origin)
        };
        let mut positional = Vec::new();
        let mut named = Vec::new();
        if let Some(args) = self.call.child_by_field_name("arguments") {
            for arg in args
                .named_children(&mut args.walk())
                .filter(|n| !n.is_extra())
            {
                match arg.kind() {
                    "named_expr" => {
                        let key = self.caller.source(arg.child_by_field_name("name")?);
                        if named.iter().any(|(k, _)| *k == key) {
                            return None;
                        }
                        named.push((key, argument(arg.named_child(1)?)?));
                    }
                    "splat" | "double_splat" | "block_argument" => return None,
                    _ => positional.push(argument(arg)?),
                }
            }
        }
        let mut args = positional.into_iter();
        let mut rest = None;
        let mut keyword = false;
        if let Some(params) = node.child_by_field_name("params") {
            for param in params
                .named_children(&mut params.walk())
                .filter(|p| !p.is_extra())
            {
                let id = param.child_by_field_name("name").map(|n| def.source(n));
                let val = match param.kind() {
                    "splat_param" => {
                        keyword = true;
                        if id.is_none() {
                            continue;
                        }
                        Value::Tuple(args.by_ref().collect())
                    }
                    "double_splat_param" => {
                        rest = Some(id?);
                        continue;
                    }
                    "block_param" => self
                        .call
                        .child_by_field_name("block")
                        .map(|b| Value::Ast("Block".into(), self.caller.source(b).into()))
                        .unwrap_or(Value::Nop),
                    "param" => {
                        let label = param
                            .child_by_field_name("extern_name")
                            .map(|n| def.source(n))
                            .unwrap_or(id?);
                        if let Some(v) = (!keyword).then(|| args.next()).flatten() {
                            v
                        } else if let Some(i) = named.iter().position(|(k, _)| *k == label) {
                            named.remove(i).1
                        } else {
                            let default = param
                                .children_by_field_name("default", &mut param.walk())
                                .find(Node::is_named)?;
                            if default.kind() == "pseudo_constant" {
                                match def.source(default) {
                                    "__LINE__" => Value::Int(
                                        (self.origin.0 + self.call.start_position().row + 1) as i64,
                                    ),
                                    "__END_LINE__" => Value::Int(
                                        (self.origin.0 + self.call.end_position().row + 1) as i64,
                                    ),
                                    word => eval::location(self.ctx.uri, word)?,
                                }
                            } else {
                                Value::syntax(def, default)?
                            }
                        }
                    }
                    _ => return None,
                };
                self.vars.insert(id?.into(), val);
            }
        }
        if args.next().is_some() {
            return None;
        }
        if let Some(key) = rest {
            self.vars.insert(
                key.into(),
                Value::Pairs(
                    named
                        .into_iter()
                        .map(|(k, v)| (Value::Id(k.into()), v))
                        .collect::<Vec<_>>()
                        .into(),
                    true,
                ),
            );
        } else if !named.is_empty() {
            return None;
        }
        Some(())
    }

    // Escaped delimiters defer expansion by one level, e.g. a hook
    // which generates a method containing its own inline macro.
    fn literal(&mut self, doc: &Document, start: usize, end: usize) -> Option<()> {
        let text = &doc.text[start..end];
        if text.contains(r"\{") {
            self.write(&text.replace(r"\{{", "{{").replace(r"\{%", "{%"))
        } else {
            if self.indexed.is_some() && !text.is_empty() {
                let offset = self.output.len();
                self.effects
                    .literals
                    .push((offset..offset + text.len(), doc.byte_span(start, start)));
            }
            self.write(text)
        }
    }

    fn emit(&mut self, doc: &Document, node: Node, depth: usize) -> Option<()> {
        let depth = self.tick(depth)?;
        match node.kind() {
            "expressions" => {
                let mut start = node.start_byte();
                // A quoted macro literal can itself contain {{ ... }} and
                // {% ... %}, even inside a runtime string interpolation.
                // Only consume those splices. Leave surrounding syntax intact.
                let mut pending: Vec<_> = node.named_children(&mut node.walk()).collect();
                pending.reverse();
                while let Some(child) = pending.pop() {
                    if child.kind() == "macro_content" || !child.kind().starts_with("macro_") {
                        let at = pending.len();
                        pending.extend(child.named_children(&mut child.walk()));
                        pending[at..].reverse();
                        continue;
                    }
                    self.literal(doc, start, child.start_byte())?;
                    self.emit(doc, child, depth)?;
                    start = child.end_byte();
                    if let Some(rest) = doc.text[start..node.end_byte()].strip_prefix('\\') {
                        start = node.end_byte() - rest.trim_start().len();
                    }
                }
                self.literal(doc, start, node.end_byte())?;
            }
            "macro_expression" => {
                let expr = node.named_child(0)?;
                if self.indexed.is_some()
                    && let Some(path) = eval::read_splice(doc, expr)
                {
                    let Value::Str(path) = self.eval(doc, path, depth)?.without_doc() else {
                        return None;
                    };
                    self.effects.reads.push((self.output.len(), path));
                    return self.write("nil");
                }
                let value = self.eval(doc, expr, depth)?;
                if matches!(value, Value::Id(_)) && self.call.child_by_field_name("block").is_some()
                {
                    self.effects.identifiers.push(self.output.len());
                } else if expr
                    .child_by_field_name("method")
                    .is_some_and(|m| doc.source(m) == "body")
                    && let Some(recv) = expr.child_by_field_name("receiver")
                    && let Some(Value::Ast(kind, source)) = self.vars.get(doc.source(recv))
                    && kind == "Block"
                    && self
                        .call
                        .child_by_field_name("block")
                        .is_some_and(|block| self.caller.source(block) == source)
                {
                    self.effects.bodies.push(self.output.len());
                }
                self.write(&self.ctx.render(&value)?)?;
            }
            "macro_statement" => {
                if let Some(stmt) = node.named_child(0) {
                    self.eval(doc, stmt, depth)?;
                }
            }
            "macro_begin" | "macro_else" | "macro_verbatim" => {
                if let Some(body) = node.child_by_field_name("body") {
                    if node.kind() == "macro_verbatim" {
                        self.write(doc.source(body))?;
                    } else {
                        self.emit(doc, body, depth)?;
                    }
                }
            }
            "macro_if" | "macro_unless" | "macro_elsif" => {
                let yes = self
                    .condition(doc, node.child_by_field_name("cond")?, depth)
                    .or_else(|| self.unknown_guard.take())?;
                let arm = if yes != (node.kind() == "macro_unless") {
                    "then"
                } else {
                    "else"
                };
                if let Some(body) = node.child_by_field_name(arm) {
                    self.emit(doc, body, depth)?;
                }
            }
            "macro_for" => {
                let vars: Vec<_> = node
                    .children_by_field_name("var", &mut node.walk())
                    .map(|n| doc.source(n))
                    .collect();
                let items = self.eval(doc, node.child_by_field_name("cond")?, depth)?;
                let rows = rows(items)?;
                for (i, mut row) in rows.enumerate() {
                    self.tick(depth)?;
                    row.push(Value::Int(i as i64));
                    if vars.len() > row.len() {
                        return None;
                    }
                    let old = self.push(&vars, row);
                    if let Some(body) = node.child_by_field_name("body") {
                        self.emit(doc, body, depth)?;
                    }
                    self.restore(old);
                }
            }
            "macro_var" => {
                let name = node.child_by_field_name("name")?;
                let mut key = doc.source(name).to_owned();
                for part in node.named_children(&mut node.walk()).filter(|n| *n != name) {
                    let val = self.eval(doc, part, depth)?;
                    let text = self.ctx.render(&val)?;
                    key.push_str(&format!(":{}:{text}", text.len()));
                }
                let n = self.temps.len();
                let id = *self.temps.entry(key).or_insert(n);
                self.write(&format!("__microlite_macro_{}_{id}", self.ctx.before))?;
            }
            _ => return None,
        }
        Some(())
    }

    fn push<'b>(&mut self, keys: &[&'b str], values: Vec<Value>) -> Vec<(&'b str, Option<Value>)> {
        keys.iter()
            .copied()
            .zip(values)
            .filter(|(k, _)| *k != "_")
            .map(|(k, v)| (k, self.vars.insert(k.to_owned(), v)))
            .collect()
    }
    fn restore(&mut self, old: Vec<(&str, Option<Value>)>) {
        for (key, val) in old.into_iter().rev() {
            if let Some(v) = val {
                self.vars.insert(key.into(), v);
            } else {
                self.vars.remove(key);
            }
        }
    }
}

// Keep ranges lazy even through a variable or a call to to_a. Consumers
// such as find and any? stop without constructing the rest of the rows.
fn rows(value: Value) -> Option<Box<dyn Iterator<Item = Vec<Value>>>> {
    use Value::*;
    match value {
        Typed(items, _) | NamedCollection(items, _) | Documented(items, _) => rows(*items),
        Ast(ref class, _) if class == "RangeLiteral" => rows(value.intrinsic("to_a", &[])?),
        Interval(a, b) => Some(Box::new((a..=b).map(|n| vec![Int(n)]))),
        Tuple(items) | Array(items) => Some(Box::new(items.into_iter().map(|v| vec![v]))),
        Pairs(items, _) => Some(Box::new(
            std::sync::Arc::unwrap_or_clone(items)
                .into_iter()
                .map(|(k, v)| vec![k, v]),
        )),
        _ => None,
    }
}

mod eval;
pub use eval::file_type;
#[cfg(test)]
mod tests {
    use super::*;
    fn render(def: &str, invocation: &str) -> Option<String> {
        let doc = Document::new(&mut crate::parser(), invocation.into(), 0);
        let mut target = crate::target::Target::default();
        target.flags.push("preview=on".into());
        let ctx = Context {
            inputs: None,
            owners: None,
            files: &[],
            owner: "Box",
            target: &target,
            uri: "main.cr",
            before: 0,
        };
        let call = doc.tree.root_node().named_child(0)?;
        let text = ctx
            .expand(
                &doc,
                call,
                Invocation::Call {
                    template: def,
                    line: 0,
                },
            )?
            .source;
        Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    type Trace = (String, Vec<(usize, String)>);
    fn trace(def: &str, invocation: &str, indexed: &dyn Fn(&str) -> bool) -> Option<Trace> {
        let doc = Document::new(&mut crate::parser(), invocation.into(), 0);
        let ctx = Context {
            inputs: None,
            owners: None,
            files: &[],
            owner: "",
            target: &crate::target::DEFAULT_TARGET,
            uri: "main.cr",
            before: 0,
        };
        let call = doc.tree.root_node().named_child(0)?;
        ctx.expand(
            &doc,
            call,
            Invocation::Trace {
                template: def,
                line: 0,
                indexed,
            },
        )
        .map(|t| (t.source, t.effects.reads))
    }

    #[test]
    fn macro_ids_match_anchored_patterns_inside_the_interpreter() {
        let ctx = crate::Context {
            inputs: None,
            owners: None,
            files: &[],
            owner: "Example",
            target: &crate::target::DEFAULT_TARGET,
            uri: "main.cr",
            before: 0,
        };
        for (id, expected) in [
            ("rule_4", "true"),
            ("_first", "true"),
            ("2bad", "false"),
            ("name?", "false"),
            ("Rule", "false"),
        ] {
            let code = r#"{{ "NAME".id =~ /\A[a-z_][a-z0-9_]*\z/ }}"#.replace("NAME", id);
            let doc = Document::new(&mut crate::parser(), code, 0);
            let node = doc.tree.root_node().named_child(0).unwrap();
            assert_eq!(
                ctx.expand(&doc, node, Invocation::Inline)
                    .map(|e| e.source)
                    .as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn shuffle_keeps_only_order_independent_answers() {
        let def = r#"macro m
          {% xs = [3, 1, 2].shuffle %}
          {{ xs.size }} {{ xs.includes?(2) }} {{ xs.sort }}
          {{ {3, 2}.shuffle.sort }} {{ [4, 4].shuffle.first }}
          {{ (1..1000000000).to_a.shuffle.size }}
        end"#;
        assert_eq!(
            render(def, "m").as_deref(),
            Some("3 true [1, 2, 3] {2, 3} 4 1000000000")
        );
        for expr in ["xs", "xs.first", "xs[0]", "xs == [1, 2]", "[1, 2] == xs"] {
            let def = "macro m; {% xs = [1, 2].shuffle %} {{ VALUE }}; end".replace("VALUE", expr);
            assert_eq!(render(&def, "m"), None, "{expr}");
        }
    }

    #[test]
    fn range_queries_only_consume_demanded_rows() {
        let def = r###"macro m
          {% numbers = (1..1000000000).to_a %}
          {{numbers.size}} {{numbers.last}} {{numbers[-3]}} {{numbers[5..7]}}
          {{numbers.find { |x| x > 5 } }}
          {{numbers.any? { |x| x == 3 } }}
          {{numbers.all? { |x| x < 4 } }}
        end"###;
        assert_eq!(
            render(def, "m").as_deref(),
            Some("1000000000 1000000000 999999998 [6, 7, 8] 6 true false")
        );
        assert_eq!(
            render("macro m; {{ (1..1000000000).to_a }}; end", "m"),
            None
        );
    }

    #[test]
    fn regex_blocks_receive_the_match_and_all_optional_captures() {
        let def = r###"macro m
          {% groups = "outer" %}
          {{ "a2 b c5".gsub(/([a-z])(\d)?/) { |match, groups| groups[2] || match.upcase } }}
          {{ groups }}
          {{ "xy".id.gsub(/./, &.upcase) }}
          {{ "abc".gsub(/z/) { |m| unknown } }}
        end"###;
        assert_eq!(
            render(def, "m").as_deref(),
            Some(r#""2 B 5" "outer" XY "abc""#)
        );
    }

    #[test]
    fn indexed_blocks_reductions_and_stable_sort_keep_container_kinds() {
        let def = r###"macro m
          {% values = [3, 1, 2] %}
          {{values.reduce { |sum, x| sum + x }}}
          {{values.reduce(10) { |sum, x| sum - x }}}
          {{values.map_with_index { |x, i| x + i }}}
          {{ {3, 1, 2}.sort_by { |x| x % 2 } }}
          {% indices = [] of Int32 %}
          {% values.each_with_index { |x, i| indices << i } %}
          {{ indices }}
          {{ ([] of Int32).reduce(17) { |sum, x| sum + x } }}
        end"###;
        assert_eq!(
            render(def, "m").as_deref(),
            Some("6 4 [3, 2, 4] {2, 3, 1} [0, 1, 2] of Int32 17")
        );
    }

    #[test]
    fn mapping_filters_and_assignment_keep_keys_and_values_together() {
        let def = r###"macro m
          {% names = {one: 1, two: 2} %}
          {% names[:two] = 3 %}
          {% names["four"] = 4 %}
          {{ names.select { |k, v| v > 1 } }}
          {% table = {"a" => 1, "b" => 2} %}
          {{ table.reject { |k, v| k == "a" } }}
          {% table.clear %}
          {{ table.empty? }}
          {% pair = {1, 2} %}
          {% pair[-1] = 7 %}
          {{ pair }}
        end"###;
        assert_eq!(
            render(def, "m").as_deref(),
            Some(r#"{two: 3, four: 4} {"b" => 2} true {1, 7}"#)
        );
    }

    #[test]
    fn utf16_builds_a_slice_call_including_surrogate_pairs_and_the_hidden_terminator() {
        assert_eq!(
            render(r#"macro m; {{ "A💎".to_utf16 }}; end"#, "m").as_deref(),
            Some("(::Slice(::UInt16).literal(65_u16, 55357_u16, 56462_u16, 0_u16))[0, 3];")
        );
    }

    #[test]
    // Crystal does not expand a splice after `\#`: "\#{{key.id}}" stays as written.
    fn expands_macros_inside_literal_strings_and_preserves_runtime_interpolation() {
        let template = r###"macro show(key)
          puts "pre {{key.id}} post"
          puts "mode: {% if key.id == "bob" %}yes{% else %}no{% end %}"
          puts "num #{ {{key.id}}_count } #{runtime}"
          puts "\#{{key.id}}"
        end"###;
        assert_eq!(
            render(template, r#"show("bob")"#).as_deref(),
            Some(
                r###"puts "pre bob post" puts "mode: yes" puts "num #{ bob_count } #{runtime}" puts "\#{{key.id}}""###
            )
        );
        assert_eq!(render(r#"macro m; puts "x {{missing}} y"; end"#, "m"), None);
    }

    #[test]
    fn interpolation_in_evaluated_strings_uses_crystal_ast_printing() {
        // Crystal appends literal segments directly, but stringifies the
        // result of a nested computation, including its quotes.
        let template = r###"macro label(s)
          {{ "#{s}|#{s.id}|#{"ab"}|#{"X#{s.id}"}|#{s.upcase}|#{1 == 1}".id }}
        end"###;
        assert_eq!(
            render(template, r#"label("bob")"#).as_deref(),
            Some(r#""bob"|bob|ab|"Xbob"|"BOB"|true"#)
        );
    }

    #[test]
    fn template_trace_follows_guarded_wrappers_and_keeps_byte_offsets() {
        let wrapper = r##"macro page(name)
          {% candidate = "mobile/#{name.id}" %}
          {% if read_file?(candidate) %}
            Views.show({{candidate}})
          {% else %}
            Views.show({{name}})
          {% end %}
        end"##;
        let embed = r##"macro show(file)
          {%
            file = file.gsub(/\//, "__")
            file = "cache/#{file.id}"
          %}
          ::String.build do |out|
            out << "💎"
            {{read_file(file).id}}
            {{read_file("footer.cr").id}}
          end
        end"##;
        let call = r#"page("views/user.ecr")"#;
        assert_eq!(render(wrapper, call), None);
        for (exists, path) in [
            (true, "cache/mobile__views__user.ecr"),
            (false, "cache/views__user.ecr"),
        ] {
            let (expanded, reads) =
                trace(wrapper, call, &|p| p == "mobile/views/user.ecr" && exists).unwrap();
            assert!(reads.is_empty());
            assert_eq!(render(embed, &expanded), None);
            let (output, reads) = trace(embed, &expanded, &|_| false).unwrap();
            assert_eq!(
                reads,
                [
                    (output.find("nil").unwrap(), path.into()),
                    (output.rfind("nil").unwrap(), "footer.cr".into())
                ]
            );
        }
    }

    #[test]
    fn unresolved_output_discards_earlier_effects_but_empty_expansions_succeed() {
        assert_eq!(render("macro omit; end", "omit"), Some(String::new()));
        let incomplete = r#"macro emit
          {{ read_file("partial.cr").id }}
          {{ unknown_operation() }}
        end"#;
        assert!(trace(incomplete, "emit", &|_| true).is_none());
        let recovered = incomplete.replace("{{ unknown_operation() }}", "");
        let (source, reads) = trace(&recovered, "emit", &|_| true).unwrap();
        assert_eq!(
            reads,
            [(source.find("nil").unwrap(), "partial.cr".to_string())]
        );
    }

    #[test]
    fn template_trace_only_substitutes_exact_file_splices_and_guards() {
        assert_eq!(
            trace("", r#"{{read_file("generated.cr").id}}"#, &|_| false),
            Some(("nil".into(), vec![(0, "generated.cr".into())]))
        );
        for expr in [
            r#"read_file("file")"#,
            r#"read_file?("file")"#,
            r#"read_file("file").id.upcase"#,
            r#"obj.read_file("file").id"#,
            r#"read_file("file", "extra").id"#,
            r#"read_file(dynamic).id"#,
            r#"run("tool").id"#,
        ] {
            let inline = format!("{{{{ {expr} }}}}");
            assert_eq!(trace("", &inline, &|_| true), None, "{inline}");
        }
    }

    #[test]
    fn splats_defaults_labels_keywords_and_nested_control_flow() {
        let def = r#"macro emit(first, *rest, prefix stem = "get", **opts)
          {% if flag?(:preview) && first.is_a?(SymbolLiteral) %}
            {% for name, i in rest %}
              {% label = name.id.upcase %}
              def {{ stem.id }}_{{label}}; {{i}}; end
            {% end %}
            {% for key, val in opts %}
              {{key.upcase}} = {{val}}
            {% end %}
          {% elsif first %}
            ignored
          {% else %}
            other
          {% end %}
        end"#;
        assert_eq!(
            render(def, "emit :a, :foo, :bar, prefix: :read, count: 5").as_deref(),
            Some("def read_FOO; 0; end def read_BAR; 1; end COUNT = 5")
        );
        assert_eq!(
            render(def, "emit :x, :y").as_deref(),
            Some("def get_Y; 0; end")
        );
        assert_eq!(render(def, "emit false").as_deref(), Some("other"));
        assert_eq!(render(def, "emit 1").as_deref(), Some("ignored"));
        assert!(render(def, "emit()").is_none());
    }

    #[test]
    fn collection_blocks_destructure_without_changing_filtered_rows() {
        let def = r#"macro make
          {% key = "outer" %}
          {% props = {"description" => 1, "limit" => 2} %}
          {% kept = props.to_a.reject { |(key, _)| key == "description" } %}
          {% for pair in kept %}
            {{ pair[0].id }} = {{ pair[1] }}
          {% end %}
          {{ key.id }}
        end"#;
        assert_eq!(render(def, "make").as_deref(), Some("limit = 2 outer"));
        assert!(render(&def.replace("|(key, _)|", "|key, _|"), "make").is_none());
    }

    #[test]
    fn collection_blocks_bind_nested_patterns_and_indices() {
        let def = r#"macro make
          {% values = [{ {1, 2}, 3 }].map_with_index { |((a, b), c), i| a + b + c + i } %}
          {{ values.first }}
        end"#;
        assert_eq!(render(def, "make").as_deref(), Some("6"));
        assert!(render(&def.replace("{1, 2}", "1"), "make").is_none());
    }

    #[test]
    fn schema_macros_recognize_nilable_named_argument_values() {
        let def = r#"macro make(&block)
          {% type = block.body.named_args.first.value.stringify %}
          {% if type == "::Union(String, ::Nil)" %}
            text
          {% elsif type =~ /^::Union\((Int|Float)\d+, ::Nil\)$/ %}
            number
          {% else %}
            {% raise "unexpected schema type" %}
          {% end %}
        end"#;
        let schema = |ty| render(def, &format!("make do\n  limit nil, as: {ty}\nend"));
        assert_eq!(schema("String?").as_deref(), Some("text"));
        assert_eq!(schema("Int32?").as_deref(), Some("number"));
        assert!(schema("Bool?").is_none());
    }

    #[test]
    fn destructures_macro_rows_before_interpolating_declarations() {
        let def = r#"macro make
          {% for row in [{Int32, "size", 1}, {String, "text", 2}] %}
            {% type, name, _ = row %}
            struct {{ type.id }}; def {{ name.id }}; end; end
          {% end %}
        end"#;
        assert_eq!(
            render(def, "make").as_deref(),
            Some("struct Int32; def size; end; end struct String; def text; end; end")
        );
        assert!(render(&def.replace("type, name, _", "type, name"), "make").is_none());
    }

    #[test]
    fn collection_methods_assignment_range_and_short_circuit() {
        let template = r#"macro make(*args)
          {% names = args.select { |x| x.is_a?(SymbolLiteral) }.map(&.id.upcase) %}
          {% count = 0 %}
          {% for i in 0...names.size %}
            {% count += 1 %}
            {{ names[i] }} = {{ count }}
          {% end %}
          {% if true || env("UNAVAILABLE") %}
            done
          {% end %}
        end"#;
        assert_eq!(
            render(template, "make :a, 3, :b").as_deref(),
            Some("A = 1 B = 2 done")
        );
    }

    #[test]
    fn continued_strings_and_typed_defaults_expand_through_block_calls() {
        let def = r#"macro fields(&block)
          {% for call in block.body.expressions %}
            property {{call.name}} = {{call.args.first}}
          {% end %}
        end"#;
        let call = r#"fields do
          description "two " \
                      "lines"
          words %w[]
          tags %i[]
          index({} of String => Array(Int32))
        end"#;
        let expanded = render(def, call).unwrap();
        assert_eq!(
            expanded,
            r#"property description = "two lines" property words = [] of ::String property tags = [] of ::Symbol property index = {} of String => Array(Int32)"#
        );
        let def = r##"macro combine(name)
          {% prefix = "line\n" \
                      "#{name.id}" %}
          {{ prefix }}
        end"##;
        assert_eq!(
            render(def, "combine(:two)").as_deref(),
            Some(r#""line\ntwo""#)
        );
    }

    #[test]
    fn typed_collections_keep_their_annotations_across_mutation_and_iteration() {
        let def = r#"macro build(names, tags)
          {% values = [] of Int32 %}
          {% index = {} of Symbol => Int32 %}
          {% names << "first" %}
          {% tags.unshift(:one) %}
          {% values.push(1) %}
          {% values[-1] = 2 %}
          {% index[tags.first] = values[0] %}
          {{names}} {{tags}} {{values}} {{index}}
          {% for name in names %} {{name.id}} {% end %}
          {% for key, value in index %} {{key.id}} {{value}} {% end %}
          {{ index[:one] }} {{ values.map { |n| n + 1 }.first }}
          {% values.clear %}
          {{ values }}
        end"#;
        assert_eq!(
            render(def, "build(%w[], %i[])").as_deref(),
            Some(
                r#"["first"] of ::String [:one] of ::Symbol [2] of Int32 {:one => 2} of Symbol => Int32 first one 2 2 3 [] of Int32"#
            )
        );
    }

    #[test]
    fn unknowns_and_limits_abort_the_entire_expansion() {
        for exp in [
            "system(\"false\")",
            "run(\"file\")",
            "env(\"USER\")",
            "read_file(\"file\")",
            "unknown",
            "1 // 0",
        ] {
            let template = format!(
                "macro test\n def before; end\n{{% if {exp} %}}def first;end{{% else %}}def second;end{{% end %}}\nend"
            );
            assert_eq!(render(&template, "test"), None, "{template}");
        }
        assert!(
            render(
                "macro huge\n{% for n in 0..100000000 %} hello {% end %}\nend",
                "huge"
            )
            .is_none()
        );
        assert!(
            render(
                "macro huge(x)\n{% for n in 0..64 %}{% x = {x,x} %}{% end %}{{x}}\nend",
                "huge(1)"
            )
            .is_none()
        );
    }

    #[test]
    fn macro_temporaries_and_yield_references_are_lexical() {
        let template = r#"macro each(*args)
        {% for k in args %}
           %item{k} = {{ k }}
           show %item{k}
           {{ yield k }}
        {% end %}
        end"#;
        let text = render(template, "each(:a, :b) { |x| use({{x}}) }").unwrap();
        assert_eq!(text.matches("__microlite_macro_0_0").count(), 2, "{text}");
        assert_eq!(text.matches("__microlite_macro_0_1").count(), 2, "{text}");
        assert!(
            text.contains("use(:a)") && text.contains("use(:b)"),
            "{text}"
        );
    }
}
