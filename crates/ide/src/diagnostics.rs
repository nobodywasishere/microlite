//! Buffer-local syntax checks and optional diagnostics from the selected program.
mod branches;
mod declarations;
mod parameters;

use crate::analysis::{Outcome, Problem};
use crate::document::{Document, TextEdit};
use crate::world::Diagnostic;
use std::collections::BTreeSet;
use tree_sitter::Node;

const LIMIT: usize = 64;

pub struct QuickFix {
    pub title: String,
    pub diagnostic: Diagnostic,
    pub edit: TextEdit,
}

fn diagnostic(issue: Problem, doc: &Document) -> Diagnostic {
    Diagnostic {
        range: doc.byte_span(issue.span.start, issue.span.end),
        code: issue.code,
        message: issue.message,
    }
}

pub fn report(doc: &Document, analysis: Option<&crate::analysis::Ctx>) -> Outcome<Vec<Diagnostic>> {
    let (mut issues, syntax_limit) = microlite_types::Limits::capture(|| problems(doc));
    let status = if let Some(analysis) = analysis {
        let status = analysis.semantic_problems(&mut issues, LIMIT, doc.edit_start);
        issues.sort_by_key(|p| p.span.start);
        status
    } else {
        Outcome::complete(())
    };
    let status = match syntax_limit {
        Some(name) => Outcome::partial((), crate::analysis::Reason::Limit(name)),
        None => status,
    };
    status.map(|()| {
        issues
            .into_iter()
            .map(|issue| diagnostic(issue, doc))
            .collect()
    })
}

pub fn actions(doc: &Document, start: usize, end: usize) -> Vec<QuickFix> {
    let issues = problems(doc);
    let original_count = issues.len();
    let mut actions = Vec::new();
    // Recovery can propose a delimiter at the wrong site. Verify only local
    // candidates, on demand, without changing the open document or its index.
    for mut issue in issues
        .into_iter()
        .filter(|p| p.fix.is_some() && p.span.end >= start && p.span.start <= end)
        .take(4)
    {
        let fix = issue.fix.take().unwrap();
        let mut text = doc.text.clone();
        text.replace_range(fix.span.clone(), &fix.text);
        let parse = if doc.template.is_some() {
            Document::new_ecr
        } else {
            Document::new
        };
        let patched = parse(&mut crate::parser(), text, doc.version);
        if problems(&patched).len() >= original_count {
            continue;
        }
        actions.push(QuickFix {
            title: fix.title,
            diagnostic: diagnostic(issue, doc),
            edit: TextEdit {
                span: doc.byte_span(fix.span.start, fix.span.end),
                text: fix.text,
            },
        });
    }
    actions
}

fn problems(doc: &Document) -> Vec<Problem> {
    let mut issues: Vec<_> = doc
        .incomplete_dots()
        .take(LIMIT)
        .filter(|&at| !doc.text[at + 1..].starts_with(crate::syntax::word))
        .map(missing_method)
        .collect();
    let mut cursor = doc.tree.walk();
    // Tree-sitter can return a single ERROR spanning many lines. Diagnose its
    // cause once and keep checking independent siblings, even in nested code.
    'walk: while issues.len() < LIMIT {
        let node = cursor.node();
        // A temporary block closer used for member completion has zero
        // width in the user's source. Keep reporting the unfinished block.
        if node.is_missing()
            || node.is_error()
            || (node.kind() == "end" && node.byte_range().is_empty())
        {
            if let Some(issue) = syntax_problem(doc, &cursor) {
                issues.push(issue);
            }
        } else {
            declarations::check(doc, node, &mut issues);
            parameters::check(doc, node, &mut issues);
            match node.kind() {
                "param_list" | "argument_list" | "named_tuple" | "named_tuple_type"
                    if !node.has_error() =>
                {
                    check_list(doc, node, &mut issues);
                }
                "case" | "select" if node.is_named() && !node.has_error() => {
                    issues.extend(branches::check(doc, node));
                }
                "integer" if !node.has_error() => {
                    if let Err(message) = crate::types::numbers::integer_type(doc.source(node)) {
                        issues.push(Problem::new(node.byte_range(), "invalid-integer", message));
                    }
                }
                "assign" if !node.has_error() && node.named_child_count() > 2 => {
                    issues.extend(assignment_error(node));
                }
                "," if misplaced_comma(doc, node) => issues.push(Problem::new(
                    node.byte_range(),
                    "misplaced-comma",
                    "Place the comma before the line break",
                )),
                "identifier"
                    if doc.source(node) == "end"
                        && node.parent().is_some_and(|n| n.kind() == "expressions") =>
                {
                    issues.push(Problem::new(
                        node.byte_range(),
                        "unexpected-end",
                        "Unexpected 'end'",
                    ));
                }
                _ => {}
            }
            if cursor.goto_first_child() {
                continue;
            }
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    let end = doc.text.len();
    if doc.template.is_some() && doc.code_end(end).is_some() {
        issues.push(
            Problem::new(
                end..end,
                "unclosed-ecr",
                "Expected '%>' to close this ECR tag",
            )
            .replace(end..end, "%>", "Close ECR tag".into()),
        );
    }
    issues.sort_by_key(|p| p.span.start);
    issues.dedup_by(|a, b| a.span == b.span && a.message == b.message);
    issues.truncate(LIMIT);
    issues
}

// Check the shape of a list without having to resolve the callee.
fn check_list(doc: &Document, list: Node, issues: &mut Vec<Problem>) {
    let mut named = false;
    let mut keywords = false;
    let mut seen = BTreeSet::new();
    let mut external = BTreeSet::new();
    let mut cursor = list.walk();
    for child in list.named_children(&mut cursor) {
        if issues.len() >= LIMIT {
            break;
        }
        if child.is_extra() {
            continue;
        }
        if list.kind() == "argument_list" {
            let error = match child.kind() {
                "block_argument" => continue,
                "named_expr" if list.parent().is_some_and(|p| p.kind() == "yield") => {
                    Some("Yield does not accept named arguments")
                }
                "named_expr" => {
                    named = true;
                    None
                }
                _ if named => Some("Expected a named argument or block after a named argument"),
                "double_splat" => {
                    keywords = true;
                    continue;
                }
                _ if keywords => Some("A positional argument cannot follow a double splat"),
                _ => continue,
            };
            if let Some(message) = error {
                issues.push(Problem::new(
                    child.byte_range(),
                    "invalid-argument",
                    message,
                ));
                break;
            }
        }
        let Some(name) = child.child_by_field_name("name") else {
            continue;
        };
        if !matches!(
            name.kind(),
            "identifier" | "instance_var" | "class_var" | "string"
        ) {
            continue;
        }
        let key = doc.source(name).trim_start_matches('@').trim_matches('"');
        let label = match list.kind() {
            "named_tuple" | "named_tuple_type" => "named tuple key",
            "param_list" if child.kind() != "named_type" => {
                if key == "_" {
                    continue;
                }
                "parameter"
            }
            _ => "named argument",
        };
        if key.is_empty() {
            issues.push(Problem::new(
                name.byte_range(),
                "empty-name",
                format!("The {label} cannot be empty"),
            ));
        } else if !seen.insert(key) {
            issues.push(Problem::new(
                name.byte_range(),
                "duplicate-name",
                format!("Duplicate {label} '{key}'"),
            ));
        } else if list.kind() == "param_list" && child.kind() == "param" {
            let alias = child.child_by_field_name("extern_name").unwrap_or(name);
            let key = doc.source(alias).trim_start_matches('@').trim_matches('"');
            if key != "_" && !external.insert(key) {
                issues.push(Problem::new(
                    alias.byte_range(),
                    "duplicate-name",
                    format!("Duplicate external parameter name '{key}'"),
                ));
            }
        }
    }
}

fn misplaced_comma(doc: &Document, comma: Node) -> bool {
    let before = doc.text[..comma.start_byte()].trim_end_matches([' ', '\t']);
    if !before.ends_with(['\r', '\n']) || before.trim_end_matches(['\r', '\n']).ends_with('\\') {
        return false;
    }
    let Some(list) = comma.parent() else {
        return false;
    };
    if list.has_error() {
        return false;
    }
    match list.kind() {
        "argument_list" | "array" | "hash" | "tuple" | "named_tuple" => true,
        "param_list" => list.parent().is_some_and(|p| {
            matches!(
                p.kind(),
                "method_def"
                    | "abstract_method_def"
                    | "macro_def"
                    | "generic_type"
                    | "generic_instance_type"
            )
        }),
        _ => false,
    }
}

fn assignment_error(node: Node) -> Option<Problem> {
    let mut splat = false;
    let mut targets = 0;
    for lhs in node.children_by_field_name("lhs", &mut node.walk()) {
        if lhs.kind() == "splat" {
            if splat {
                return Some(Problem::new(
                    lhs.byte_range(),
                    "invalid-assignment",
                    "Only one splat target is allowed in an assignment",
                ));
            }
            splat = true;
        }
        targets += 1;
    }
    // A single expression may be destructured. Its arity is unknown here.
    let values = node.children_by_field_name("rhs", &mut node.walk()).count();
    if values > 1 && (values < targets - usize::from(splat) || (!splat && values > targets)) {
        let op = node.children(&mut node.walk()).find(|n| n.kind() == "=")?;
        return Some(Problem::new(
            op.byte_range(),
            "invalid-assignment",
            format!("Assignment has {targets} targets and {values} values"),
        ));
    }
    None
}

fn missing_method(dot: usize) -> Problem {
    Problem::new(
        dot..dot + 1,
        "missing-method",
        "Expected a method name after '.'",
    )
}

fn insert(at: usize, token: &str) -> Problem {
    Problem::new(at..at, "missing-token", format!("Expected '{token}'")).replace(
        at..at,
        token,
        format!("Insert '{token}'"),
    )
}

fn close_block(doc: &Document, block: Node, at: usize) -> Problem {
    let keyword = block.child(0).unwrap_or(block);
    // Incomplete expressions such as `x =\nend` can consume the closing
    // keyword as an identifier. Appending another 'end' hides the real error.
    let last = block.end_byte();
    if let Some(at) = last.checked_sub(3)
        && doc.text.get(at..last) == Some("end")
        && let Some(id) = block.descendant_for_byte_range(at, last)
        && id.kind() == "identifier"
        && id
            .parent()
            .is_some_and(|n| matches!(n.kind(), "assign" | "argument_list"))
    {
        return Problem::new(
            at..last,
            "missing-expression",
            "Expected an expression before 'end'",
        );
    }
    let text = &doc.text;
    let closing = if doc.template.is_some() {
        "<% end %>".into()
    } else {
        let newline = if text.contains("\r\n") {
            "\r\n"
        } else if text.contains('\r') {
            "\r"
        } else {
            "\n"
        };
        let line = text[..keyword.start_byte()]
            .rsplit(['\n', '\r'])
            .next()
            .unwrap();
        let indent = &line[..line.len() - line.trim_start().len()];
        if text[..at].ends_with(['\n', '\r']) {
            format!("{indent}end{newline}")
        } else {
            format!("{newline}{indent}end")
        }
    };
    Problem::new(
        keyword.byte_range(),
        "missing-token",
        "Expected 'end' to close this block",
    )
    .replace(at..at, closing, "Insert 'end'".into())
}

// Tree-sitter either recovers an unfinished collection as ERROR or
// invents a zero-width proc type for a missing element or value type.
// Only diagnose the collection whose tokens participate in that recovery.
fn collection_type_problem(doc: &Document, cursor: &tree_sitter::TreeCursor) -> Option<Problem> {
    let node = cursor.node();
    let collection = if node.is_error() {
        node
    } else {
        let mut cursor = cursor.clone();
        if node.kind() != "->"
            || !cursor.goto_parent()
            || cursor.node().kind() != "proc_type"
            || !cursor.node().byte_range().is_empty()
            || !cursor.goto_parent()
            || !matches!(cursor.node().kind(), "array" | "hash")
        {
            return None;
        }
        cursor.node()
    };
    let of = collection
        .children(&mut collection.walk())
        .find(|n| n.kind() == "of")?;
    let close = of.prev_sibling()?;
    let open = close.prev_sibling()?;
    let hash = match (open.kind(), close.kind()) {
        ("[", "]") => false,
        ("{", "}") => true,
        _ => return None,
    };
    // An ERROR can swallow the start of the next statement, or omit a
    // simple key type from its children. Inspect only its first type line.
    let end = collection.end_byte().min(doc.code_end(of.start_byte())?);
    let rest = doc
        .text
        .get(of.end_byte()..end)?
        .split(['\r', '\n'])
        .next()?
        .trim_end();
    let types = rest.trim_start();
    if types.is_empty() {
        return Some(Problem::new(
            of.byte_range(),
            "missing-type",
            "Expected a type after 'of'",
        ));
    }
    if !hash {
        return None;
    }
    let start = of.end_byte() + rest.len() - types.len();
    if let Some(key) = types.strip_suffix("=>") {
        crate::types::parse::Syntax::parse(key)?;
        let arrow = start + key.len();
        return Some(Problem::new(
            arrow..arrow + 2,
            "missing-type",
            "Expected a type after '=>'",
        ));
    }
    crate::types::parse::Syntax::parse(types)?;
    Some(Problem::new(
        start..start + types.len(),
        "missing-type",
        "Expected '=>' and a value type after the key type",
    ))
}

fn syntax_problem(doc: &Document, cursor: &tree_sitter::TreeCursor) -> Option<Problem> {
    let node = cursor.node();
    let at = node.start_byte();
    if let Some(problem) = collection_type_problem(doc, cursor) {
        return Some(problem);
    }
    if node.is_missing() || node.kind() == "end" {
        // Node::parent can choose a sibling ending at the same zero-width
        // position. The cursor retains the actual ancestor path.
        let mut up = cursor.clone();
        up.goto_parent();
        let parent = up.node();
        // A missing quote can swallow following HTML. Never offer an edit in
        // the markup or in the synthetic separators between ECR expressions.
        let at = if matches!(node.kind(), "\"" | "'") {
            at.min(doc.code_end(parent.start_byte())?)
        } else {
            at
        };
        if node.kind() == "end" {
            let insert_at = if node.is_missing() || doc.template.is_some() {
                doc.text.len()
            } else {
                at
            };
            return Some(close_block(doc, parent, insert_at));
        }
        doc.code_end(at)?;
        return Some(match node.kind() {
            "identifier" if doc.text[..at].ends_with('.') => missing_method(at - 1),
            "identifier" => Problem::new(at..at, "missing-expression", "Expected an expression"),
            ")" | "]" | "}" | "\"" | "'" => insert(at, node.kind()),
            _ => Problem::new(at..at, "missing-token", format!("Expected {}", node.kind())),
        });
    }

    let limit = doc.code_end(at)?;
    if let Some(problem) = parameters::missing_separator(doc, node) {
        return Some(problem);
    }
    let end = node.end_byte().min(limit);
    // ERROR nodes sometimes start on the LF within a CRLF pair.
    let raw = doc.text.get(at..end)?;
    let at = end - raw.trim_start().len();
    let token = raw.trim();
    if token.is_empty() {
        return None;
    }
    let span = at..at + token.len();
    if let Some(first) = node.child(0) {
        let mut cursor = node.walk();
        if let Some(open) = node
            .children(&mut cursor)
            .find(|n| matches!(n.kind(), "(" | "[" | "{"))
        {
            let closer = match open.kind() {
                "(" => ")",
                "[" => "]",
                _ => "}",
            };
            let from = open.start_byte();
            let stop = doc.code_end(from)?.min(node.end_byte());
            let line = doc
                .text
                .get(from..stop)?
                .split(['\n', '\r'])
                .next()?
                .trim_end();
            if matches!(line, "[]" | "{}") {
                let hint = if line == "[]" {
                    "[] of ElementType"
                } else {
                    "{} of KeyType => ValueType"
                };
                return Some(Problem::new(
                    from..from + 2,
                    "empty-collection",
                    format!("Specify the type of an empty collection with '{hint}'"),
                ));
            }
            let finish = from + line.len();
            if line.ends_with([')', ']', '}']) && !line.ends_with(closer) {
                return Some(
                    Problem::new(
                        finish - 1..finish,
                        "mismatched-delimiter",
                        format!("Expected '{closer}'"),
                    )
                    .replace(
                        finish - 1..finish,
                        closer,
                        format!("Replace delimiter with '{closer}'"),
                    ),
                );
            }
            if !line.ends_with(closer) {
                return Some(insert(finish, closer));
            }
        }
        if matches!(
            first.kind(),
            "def"
                | "class"
                | "struct"
                | "module"
                | "enum"
                | "macro"
                | "if"
                | "unless"
                | "while"
                | "until"
                | "begin"
                | "case"
                | "select"
                | "lib"
        ) && token.len() > first.byte_range().len()
        {
            return Some(close_block(doc, node, doc.text.len()));
        }
    }
    Some(match token {
        "." => missing_method(at),
        "::" => Problem::new(span, "missing-constant", "Expected a constant after '::'"),
        "=" => Problem::new(
            span,
            "missing-expression",
            "Expected an expression after '='",
        ),
        ")" | "]" | "}" => Problem::new(
            span.clone(),
            "unexpected-token",
            format!("Unexpected '{token}'"),
        )
        .replace(span, "", format!("Remove '{token}'")),
        _ => {
            let word = token
                .split_whitespace()
                .next()?
                .chars()
                .take(32)
                .collect::<String>();
            Problem::new(
                at..at + word.len(),
                "syntax",
                format!("Unexpected syntax near '{word}'"),
            )
        }
    })
}
