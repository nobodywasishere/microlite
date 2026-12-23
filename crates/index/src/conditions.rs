//! Shared branch predicates and reaching writes for closed-file summaries
//! and live queries. Resolve symbolic guards against actual types in analysis.
use super::{
    Document, Limits, Node, Steps, Summary,
    flow::{Flow, Guard, assignments, endless},
};
use crate::syntax::{ancestors, is_scope};

pub fn operands(node: Node) -> Option<(Node, Node)> {
    let mut cursor = node.walk();
    let mut operands = node
        .named_children(&mut cursor)
        .filter(|n| !n.is_extra() && n.kind() != "operator");
    Some((operands.next()?, operands.next()?))
}

// What has already run, and what must its result have been to reach this use?
pub fn condition(outer: Node, byte: usize) -> Option<(Node, bool)> {
    let contains = |n: Node| (n.start_byte()..=n.end_byte()).contains(&byte);
    match outer.kind() {
        "and" | "or" => {
            let (left, right) = operands(outer)?;
            contains(right).then_some((left, outer.kind() == "and"))
        }
        "if" | "elsif" | "unless" | "while" | "until" | "conditional" | "modifier_if"
        | "modifier_unless" => {
            let positive = !matches!(outer.kind(), "unless" | "until" | "modifier_unless");
            let test = outer.child_by_field_name("cond")?;
            if outer
                .child_by_field_name("then")
                .or_else(|| outer.child_by_field_name("body"))
                .is_some_and(contains)
            {
                Some((test, positive))
            } else if outer.child_by_field_name("else").is_some_and(contains) {
                Some((test, !positive))
            } else {
                None
            }
        }
        _ => None,
    }
}

// A completed conditional can introduce a local even if it never ran.
// Keep the actual identifiers for navigation; join their types only on use.
pub fn branch(kind: &str) -> bool {
    matches!(
        kind,
        "if" | "unless"
            | "modifier_if"
            | "modifier_unless"
            | "conditional"
            | "case"
            | "select"
            | "begin"
            | "while"
            | "until"
            | "and"
            | "or"
    )
}

// None represents the incoming value (Nil for a new local). An empty set
// means no path continues, for example immediately after a return or break.
type Writes<'a> = Vec<Option<Node<'a>>>;

#[derive(Default)]
struct LoopExits<'a> {
    breaks: Writes<'a>,
    nexts: Writes<'a>,
}

// A condition that always reassigns the local replaces any value carried
// from the previous iteration. A break skips this reassignment.
fn resets_in_condition(node: Node, writes: &[Option<Node>]) -> bool {
    node.child_by_field_name("cond").is_some_and(|cond| {
        writes
            .iter()
            .all(|id| id.is_some_and(|n| cond.byte_range().contains(&n.start_byte())))
    })
}

fn merge<'a>(into: &mut Writes<'a>, from: Writes<'a>) {
    for id in from {
        if !into.contains(&id) {
            into.push(id);
        }
    }
}

// A conjunction requires every available fact. A disjunction
// has an unrestricted path if one side is unrelated to this binding.
fn combine(l: Option<Guard>, r: Option<Guard>, both: bool) -> Option<Guard> {
    match (l, r) {
        (None, None) => None,
        (l, r) if !both => Some(Guard::Either(Box::new([l, r]))),
        (Some(l), Some(r)) => Some(Guard::Both(Box::new([l, r]))),
        (l, r) => l.or(r),
    }
}

// A subjectless case tests boolean conditions. A case with a
// subject can narrow it only when its patterns denote types.
fn arm_guard<'a>(
    doc: &Document,
    arm: Node<'a>,
    yes: bool,
    same: &impl Fn(Node<'a>) -> bool,
    byte: usize,
) -> Option<Guard> {
    if !matches!(arm.kind(), "when" | "in") {
        let positive = !matches!(arm.kind(), "unless" | "modifier_unless");
        return guard(
            doc,
            arm.child_by_field_name("cond")?,
            yes == positive,
            same,
            0,
        );
    }
    let subject = arm.parent()?.child_by_field_name("cond");
    // The body is also a named child.
    if arm.named_child_count() > Limits::INDEX_GUARD_ARMS + 1 {
        Limits::hit("INDEX_GUARD_ARMS");
        return None;
    }
    // Each pattern in a tuple tests the value in the same position.
    let slot = match subject {
        Some(s) if s.kind() == "tuple" => Some(
            s.named_children(&mut s.walk())
                .filter(|n| !n.is_extra())
                .take(Limits::INDEX_TUPLE_WIDTH)
                .position(same)?,
        ),
        Some(s) if !same(s) => return None,
        _ => None,
    };
    arm.children_by_field_name("cond", &mut arm.walk())
        .take_while(|test| test.end_byte() <= byte)
        .map(|test| {
            if subject.is_none() {
                return guard(doc, test, yes, same, 0);
            }
            let test = match slot {
                Some(slot) => tuple_pattern(doc, test, slot, yes)?,
                None => test,
            };
            match test.kind() {
                "constant" | "generic_instance_type" => {
                    Some(Guard::Pattern(doc.source(test).into(), yes))
                }
                "nil" => Some(Guard::Is("Nil".into(), yes)),
                _ => None,
            }
        })
        .reduce(|l, r| combine(l, r, !yes))
        .flatten()
}

// A failed tuple pattern excludes one value only when no other position
// could have failed instead.
fn tuple_pattern<'a>(doc: &Document, test: Node<'a>, slot: usize, yes: bool) -> Option<Node<'a>> {
    if test.kind() != "tuple" {
        return None;
    }
    let mut cursor = test.walk();
    let mut patterns = test.named_children(&mut cursor).filter(|n| !n.is_extra());
    if yes {
        return patterns.nth(slot);
    }
    let mut found = None;
    for (i, pattern) in patterns.enumerate() {
        if i == slot {
            found = Some(pattern);
        } else if doc.source(pattern) != "_" {
            return None;
        }
    }
    found
}

// A limited probe is inconclusive. Only charge its limit if we actually
// need the guard after checking which branches exit.
fn may_narrow(probe: impl FnOnce() -> bool) -> bool {
    !matches!(Limits::isolated(probe), (false, None))
}

// Work backwards from the final alternative. Reaching a join
// requires a matching arm that did not exit or replace the binding.
fn continuation<'a>(
    doc: &Document,
    stmt: Node<'a>,
    same: &impl Fn(Node<'a>) -> bool,
    exits: impl Fn(Node<'a>) -> bool,
) -> Option<Guard> {
    let mut arms = vec![];
    let mut fallback = None;
    let mut stopped = false;
    match stmt.kind() {
        "while" | "until" if Flow::exits_by_condition(doc, stmt) => {
            return guard(
                doc,
                stmt.child_by_field_name("cond")?,
                stmt.kind() == "until",
                same,
                0,
            );
        }
        "and" | "or" => {
            let (left, right) = operands(stmt)?;
            let fact = || guard(doc, left, stmt.kind() == "or", same, 0);
            if !may_narrow(|| fact().is_some()) || !exits(right) {
                return None;
            }
            return fact();
        }
        "if" | "unless" | "modifier_if" | "modifier_unless" | "conditional" => {
            let mut branch = stmt;
            loop {
                if arms.len() == Limits::INDEX_GUARD_ARMS {
                    Limits::hit("INDEX_GUARD_ARMS");
                    return None;
                }
                arms.push((branch, branch.child_by_field_name("then")));
                let Some(next) = branch.child_by_field_name("else") else {
                    break;
                };
                if next.kind() != "elsif" {
                    fallback = Some(next);
                    break;
                }
                branch = next;
            }
        }
        "case" => {
            for arm in stmt.named_children(&mut stmt.walk()) {
                if arms.len() == Limits::INDEX_GUARD_ARMS {
                    Limits::hit("INDEX_GUARD_ARMS");
                    return None;
                }
                match arm.kind() {
                    "when" | "in" => {
                        arms.push((arm, arm.child_by_field_name("body")));
                        stopped = arm.kind() == "in";
                    }
                    "else" => fallback = Some(arm),
                    _ => {}
                }
            }
        }
        _ => return None,
    }
    // Inferring NoReturn can recursively demand the very input being
    // narrowed. Only inspect exits when a test can constrain this binding.
    // Polarity changes the fact, never whether a fact exists.
    if !may_narrow(|| {
        arms.iter()
            .any(|&(arm, _)| arm_guard(doc, arm, true, same, usize::MAX).is_some())
    }) {
        return None;
    }
    if let Some(otherwise) = fallback {
        stopped = exits(otherwise);
    }
    let mut tail = None;
    for (arm, body) in arms.into_iter().rev() {
        let skips = body.is_some_and(&exits);
        if skips && stopped || !skips && !stopped && tail.is_none() {
            continue;
        }
        let guard = arm_guard(doc, arm, !skips, same, usize::MAX);
        tail = if stopped {
            guard
        } else {
            combine(guard, tail, skips)
        };
        stopped = false;
    }
    tail
}

// Use the same dominating tests on a live syntax tree and while
// recording the contract of a method whose tree will be discarded.
pub fn guards_at<'a>(
    doc: &'a Document,
    id: Option<Node<'a>>,
    site: Node<'a>,
    name: &str,
    matches: impl Fn(Node<'a>, bool) -> bool,
    no_return: impl Fn(Node<'a>) -> bool,
) -> Vec<Guard> {
    let same = |n| matches(n, false);
    let mut guards = vec![];
    // At the join itself consider only the incoming binding.
    if let Some(guard) = continuation(doc, site, &same, |arm| {
        reaching_writes(doc, arm, name).is_some_and(|writes| !writes.contains(&None))
            || no_return(arm)
    }) {
        guards.push(guard);
    }
    let byte = site.start_byte();
    for node in ancestors(site) {
        if is_scope(node.kind()) && node.kind() != "block" {
            break;
        }
        if node != site
            && let Some((test, yes)) = condition(node, byte)
            && let Some(guard) = guard(doc, test, yes, &same, 0)
        {
            guards.push(guard);
        }
        if node.kind() == "case" && node != site {
            for arm in node
                .named_children(&mut node.walk())
                .take_while(|n| n.start_byte() <= byte)
                .filter(|n| matches!(n.kind(), "when" | "in"))
            {
                let in_body = arm
                    .child_by_field_name("body")
                    .is_some_and(|b| b.byte_range().contains(&byte));
                if let Some(guard) = arm_guard(doc, arm, in_body, &same, byte) {
                    guards.push(guard);
                }
            }
        }
        if !node
            .parent()
            .is_some_and(|p| matches!(p.kind(), "expressions" | "then"))
        {
            continue;
        }
        for (distance, stmt) in
            std::iter::successors(node.prev_named_sibling(), |n| n.prev_named_sibling()).enumerate()
        {
            if id.is_some_and(|id| stmt.end_byte() <= id.start_byte()) {
                break;
            }
            if distance == crate::deferred::budget(Limits::INDEX_GUARD_LOOKBACK) {
                Limits::hit("INDEX_GUARD_LOOKBACK");
                break;
            }
            if !branch(stmt.kind()) || !doc.source(stmt).contains(name) {
                continue;
            }
            // The last loop test also sees the body's writes.
            let retested = matches!(stmt.kind(), "while" | "until")
                && id.is_some_and(|id| stmt.byte_range().contains(&id.start_byte()));
            if let Some(guard) = continuation(doc, stmt, &|n| matches(n, retested), |arm| {
                Flow::exits(doc, arm) || no_return(arm)
            }) {
                guards.push(guard);
            }
        }
    }
    guards
}

fn guard<'a>(
    doc: &Document,
    test: Node<'a>,
    yes: bool,
    same: &impl Fn(Node<'a>) -> bool,
    depth: u8,
) -> Option<Guard> {
    if depth >= Limits::INDEX_GUARD_DEPTH {
        Limits::hit("INDEX_GUARD_DEPTH");
        return None;
    }
    if test.has_error() {
        return None;
    }
    match test.kind() {
        "not" | "expressions" => {
            let inner = test
                .named_children(&mut test.walk())
                .filter(|c| c.kind() != "operator" && !c.is_extra())
                .last()?;
            guard(doc, inner, yes != (test.kind() == "not"), same, depth + 1)
        }
        "and" | "or" => {
            let (left, right) = operands(test)?;
            let left = guard(doc, left, yes, same, depth + 1);
            let right = guard(doc, right, yes, same, depth + 1);
            combine(left, right, yes == (test.kind() == "and"))
        }
        "identifier" | "assign" if same(test) => Some(Guard::Truth(yes)),
        "call" => {
            let method = doc.source(test.child_by_field_name("method")?);
            let arg = || test.child_by_field_name("arguments")?.named_child(0);
            let fact = match method {
                "nil?" => Guard::Is("Nil".into(), yes),
                "is_a?" => Guard::Is(doc.source(arg()?).into(), yes),
                "responds_to?" => {
                    let symbol = arg()?;
                    if symbol.kind() != "symbol" {
                        return None;
                    }
                    let name = doc.source(symbol).strip_prefix(':')?;
                    Guard::Responds(name.trim_matches('"').into(), yes)
                }
                _ => return None,
            };
            same(test.child_by_field_name("receiver")?).then_some(fact)
        }
        _ => None,
    }
}

// Capture tests on a parameter before dropping the tree. An argument
// at another call can instantiate these predicates without changing them.
pub(crate) fn guarded_argument(
    doc: &Document,
    method: Node,
    expr: Node,
    source: Summary,
) -> Summary {
    let name = doc.source(expr);
    let guards = guards_at(
        doc,
        None,
        expr,
        name,
        |n, _| n.kind() == "identifier" && doc.source(n) == name,
        |_| false,
    );
    let mut budget = crate::deferred::budget(Limits::INDEX_WRITE_STEPS);
    if guards.is_empty()
        || method
            .child_by_field_name("body")
            .and_then(|body| writes_before(doc, body, expr, &mut budget))
            .as_deref()
            != Some(&[None])
    {
        return source;
    }
    Summary::Guarded {
        source: Box::new(source),
        guards: guards.into_boxed_slice(),
    }
}

// Live queries and closed-file summaries must agree on which
// assignments can still reach a read after a branch.
pub fn reaching_writes<'a>(doc: &Document, root: Node<'a>, name: &str) -> Option<Writes<'a>> {
    let mut writes = vec![None];
    let mut budget = Steps::new(
        crate::deferred::budget(Limits::INDEX_REACHING_STEPS),
        "INDEX_REACHING_STEPS",
    );
    follow_fallthrough(doc, root, name, &mut writes, &mut budget)?;
    Some(writes)
}

// Skip expression subtrees that cannot write the requested local. The
// syntax walk still decides whether a matching spelling is a real write.
fn may_write(doc: &Document, node: Node, name: &str) -> bool {
    let text = doc.source(node);
    text.contains(name) && (text.contains('=') || text.contains("out"))
}

// Walk to this particular read. Only completed siblings and the
// enclosing conditions run before it, never a sibling branch.
pub fn writes_before<'a>(
    doc: &Document,
    scope: Node<'a>,
    read: Node<'a>,
    budget: &mut usize,
) -> Option<Writes<'a>> {
    let mut steps = Steps::new(*budget, "INDEX_WRITE_STEPS");
    let result = writes(doc, scope, read, &mut steps, false);
    *budget = steps.remaining;
    result
}

// Only one direct write supplies a value node. Branch joins, an incoming
// parameter or tuple unpacking all require more than a source substitution.
pub(super) fn assigned_before<'a>(
    doc: &Document,
    scope: Node<'a>,
    read: Node<'a>,
    budget: &mut usize,
) -> Option<Node<'a>> {
    use super::flow::{Assigned, assigned, binding_parent};
    let writes = writes_before(doc, scope, read, budget)?;
    let [Some(id)] = writes.as_slice() else {
        return None;
    };
    let Assigned::Direct(value) = assigned(binding_parent(*id)?, *id)? else {
        return None;
    };
    Some(value)
}

// A send before the first update constrains the incoming value,
// even if a later iteration may receive a different type. Continue
// to check every intervening assignment in the current iteration.
pub fn writes<'a>(
    doc: &Document,
    scope: Node<'a>,
    read: Node<'a>,
    budget: &mut Steps,
    first_iteration: bool,
) -> Option<Writes<'a>> {
    writes_from(doc, scope, read, budget, first_iteration, vec![None])
}

// Reads of one binding arrive in source order. Each completed statement
// contributes the same writes and costs the same number of steps to every
// later read. Keep that prefix and fork only inside the current statement.
pub fn ordered_writes<'a>(
    doc: &'a Document,
    body: Node<'a>,
    name: &'a str,
    first_iteration: bool,
) -> impl FnMut(Node<'a>) -> Option<Writes<'a>> {
    let mut steps = Steps::new(Limits::HINT_FLOW, "HINT_FLOW");
    let mut prefix = Some(vec![None]);
    let mut cursor = body.walk();
    move |read| {
        debug_assert_eq!(doc.source(read), name);
        if body.kind() != "expressions" {
            return writes(doc, body, read, &mut steps.clone(), first_iteration);
        }
        let target = body.child_containing_descendant(read).unwrap_or(read);
        let mut live = prefix.take()?;
        if cursor.node() == body {
            steps.visit()?;
            cursor.goto_first_child();
        }
        while cursor.node() != target {
            let stmt = cursor.node();
            if stmt.is_named() && !stmt.is_extra() {
                follow_fallthrough(doc, stmt, name, &mut live, &mut steps)?;
            }
            if !cursor.goto_next_sibling() {
                return None;
            }
        }
        prefix = Some(live.clone());
        writes_from(doc, target, read, &mut steps.clone(), first_iteration, live)
    }
}

fn writes_from<'a>(
    doc: &Document,
    mut scope: Node<'a>,
    read: Node<'a>,
    budget: &mut Steps,
    first_iteration: bool,
    mut live: Writes<'a>,
) -> Option<Writes<'a>> {
    let name = doc.source(read);
    while scope != read && !live.is_empty() {
        budget.visit()?;
        // Tree-sitter returns None for an immediate child.
        let next = scope.child_containing_descendant(read).unwrap_or(read);
        if let Some(cond) = scope.child_by_field_name("cond").filter(|n| *n != next) {
            follow_fallthrough(doc, cond, name, &mut live, budget)?;
        }
        if let Some(body) = super::flow::successful_body(scope) {
            follow_fallthrough(doc, body, name, &mut live, budget)?;
        }
        match scope.kind() {
            "expressions" | "then" | "else" | "argument_list" | "call" => {
                for stmt in scope
                    .named_children(&mut scope.walk())
                    .take_while(|n| *n != next)
                    .filter(|n| {
                        !n.is_extra() && (scope.kind() != "call" || may_write(doc, *n, name))
                    })
                {
                    follow_fallthrough(doc, stmt, name, &mut live, budget)?;
                }
            }
            "block" | "while" | "until" => {
                if shadows(doc, scope, name) {
                    return None;
                }
                // A previous iteration may have changed this local.
                if !first_iteration && !resets_in_condition(scope, &live) {
                    let mut prior = live.clone();
                    let mut exits = LoopExits::default();
                    follow(
                        doc,
                        scope.child_by_field_name("body")?,
                        name,
                        &mut prior,
                        &mut exits,
                        budget,
                    )?;
                    merge(&mut live, prior);
                    merge(&mut live, exits.nexts);
                }
            }
            "proc" | "rescue" | "ensure" => return None,
            _ => {}
        }
        scope = next;
    }
    Some(live)
}

/// Whether a proc in this body assigns the named variable of its method.
pub(super) fn captured(doc: &Document, body: Node, name: &str) -> bool {
    if !doc.source(body).contains("->") {
        return false;
    }
    let mut pending = vec![body];
    while let Some(node) = pending.pop() {
        if node.kind() == "proc" && captures_write(doc, node, name) {
            return true;
        }
        if may_write(doc, node, name) {
            pending.extend(node.named_children(&mut node.walk()));
        }
    }
    false
}

fn captures_write(doc: &Document, proc: Node, name: &str) -> bool {
    if !may_write(doc, proc, name) || shadows(doc, proc, name) {
        return false;
    }
    let mut pending = vec![proc];
    while let Some(node) = pending.pop() {
        if matches!(node.kind(), "assign" | "op_assign")
            && node
                .children_by_field_name("lhs", &mut node.walk())
                .any(|lhs| doc.source(super::flow::write_target(lhs)) == name)
        {
            return true;
        }
        pending.extend(
            node.named_children(&mut node.walk())
                .filter(|n| !shadows(doc, *n, name) && may_write(doc, *n, name)),
        );
    }
    false
}

fn shadows(doc: &Document, block: Node, name: &str) -> bool {
    block.child_by_field_name("params").is_some_and(|params| {
        params.named_children(&mut params.walk()).any(|p| {
            p.child_by_field_name("name")
                .is_some_and(|id| doc.source(id) == name)
        })
    })
}

// Outside a loop only writes on paths reaching the next statement matter.
fn follow_fallthrough<'a>(
    doc: &Document,
    node: Node<'a>,
    name: &str,
    live: &mut Writes<'a>,
    budget: &mut Steps,
) -> Option<()> {
    follow(doc, node, name, live, &mut LoopExits::default(), budget)
}

// Follow only the requested local through a bounded statement tree.
// An unconditional loop reaches its successor solely through breaks.
fn follow<'a>(
    doc: &Document,
    node: Node<'a>,
    name: &str,
    live: &mut Writes<'a>,
    exits: &mut LoopExits<'a>,
    budget: &mut Steps,
) -> Option<()> {
    if live.is_empty() {
        return Some(());
    }
    budget.visit()?;
    let mut run = |n, current: &mut Writes<'a>| follow(doc, n, name, current, exits, budget);
    let mut nested = |live: &mut Writes<'a>| {
        if !may_write(doc, node, name) {
            return Some(());
        }
        for child in node.named_children(&mut node.walk()) {
            if !child.is_extra() && child.kind() != "block" && may_write(doc, child, name) {
                run(child, live)?;
            }
        }
        Some(())
    };
    match node.kind() {
        "expressions" | "then" | "else" | "argument_list" => {
            for stmt in node
                .named_children(&mut node.walk())
                .filter(|n| !n.is_extra())
            {
                run(stmt, live)?;
            }
        }
        "assign" | "op_assign" | "type_declaration" => {
            let field = if node.kind() == "type_declaration" {
                if node.child_by_field_name("value").is_none() {
                    return Some(());
                }
                "var"
            } else {
                "lhs"
            };
            if let Some(id) = assignments(node).find_map(|write| {
                write
                    .children_by_field_name(field, &mut write.walk())
                    .map(super::flow::write_target)
                    .find(|id| id.kind() == "identifier" && doc.source(*id) == name)
            }) {
                live.clear();
                live.push(Some(id));
            } else {
                nested(live)?;
            }
        }
        "if" | "unless" | "modifier_if" | "modifier_unless" | "conditional" | "elsif" => {
            run(node.child_by_field_name("cond")?, live)?;
            let mut other = live.clone();
            if let Some(yes) = node.child_by_field_name("then") {
                run(yes, live)?;
            }
            if let Some(no) = node.child_by_field_name("else") {
                run(no, &mut other)?;
            }
            merge(live, other);
        }
        "begin" => {
            // An exception can interrupt the protected body before or
            // after a write. Only normal completion continues into else.
            let mut local = LoopExits::default();
            let mut visit =
                |n, path: &mut Writes<'a>| follow(doc, n, name, path, &mut local, budget);
            let mut interrupted = live.clone();
            if let Some(body) = node.child_by_field_name("body") {
                for stmt in body
                    .named_children(&mut body.walk())
                    .filter(|n| !n.is_extra())
                {
                    visit(stmt, live)?;
                    merge(&mut interrupted, live.clone());
                }
            }
            if let Some(otherwise) = node.child_by_field_name("else") {
                visit(otherwise, live)?;
            }
            for rescue in node.children_by_field_name("rescue", &mut node.walk()) {
                let mut path = interrupted.clone();
                if let Some(body) = rescue.child_by_field_name("body") {
                    visit(body, &mut path)?;
                }
                merge(live, path);
            }
            // Even break and next run the cleanup before leaving.
            if let Some(cleanup) = node
                .child_by_field_name("ensure")
                .and_then(|n| n.child_by_field_name("body"))
            {
                for path in [live, &mut local.breaks, &mut local.nexts] {
                    follow(doc, cleanup, name, path, exits, budget)?;
                }
            }
            merge(&mut exits.breaks, local.breaks);
            merge(&mut exits.nexts, local.nexts);
        }
        "case" | "select" => {
            if let Some(cond) = node.child_by_field_name("cond") {
                run(cond, live)?;
            }
            let mut values = vec![];
            let mut complete = node.kind() == "select";
            for arm in node
                .named_children(&mut node.walk())
                .filter(|n| matches!(n.kind(), "when" | "in" | "else"))
            {
                complete |= arm.kind() != "when";
                let mut other = live.clone();
                if node.kind() == "select"
                    && let Some(test) = arm.child_by_field_name("cond")
                {
                    run(test, &mut other)?;
                }
                if let Some(body) = arm.child_by_field_name("body") {
                    run(body, &mut other)?;
                }
                merge(&mut values, other);
            }
            if complete {
                live.clear();
            }
            merge(live, values);
        }
        "and" | "or" => {
            let (left, right) = operands(node)?;
            run(left, live)?;
            let mut other = live.clone();
            run(right, &mut other)?;
            merge(live, other);
        }
        "while" | "until" => {
            run(node.child_by_field_name("cond")?, live)?;
            let mut exits = LoopExits::default();
            let mut body = live.clone();
            if let Some(stmts) = node.child_by_field_name("body") {
                follow(doc, stmts, name, &mut body, &mut exits, budget)?;
            }
            merge(&mut body, exits.nexts);
            if endless(node) {
                // A break before a write can also see the last iteration's value.
                if exits.breaks.iter().any(|v| live.contains(v)) {
                    merge(&mut exits.breaks, body);
                }
                *live = exits.breaks;
            } else {
                if !resets_in_condition(node, live) {
                    merge(live, body);
                }
                merge(live, exits.breaks);
            }
        }
        "call"
            if node.child_by_field_name("receiver").is_none()
                && node
                    .child_by_field_name("method")
                    .is_some_and(|id| doc.source(id) == "raise") =>
        {
            live.clear()
        }
        "call" => {
            // Evaluate the receiver and arguments before the block.
            nested(live)?;
            // A yielding call can run its block zero or more times.
            // Assignments to shadowing parameters stay inside the block.
            if let Some(block) = node.child_by_field_name("block")
                && may_write(doc, block, name)
                && !shadows(doc, block, name)
            {
                let mut body = live.clone();
                let mut exits = LoopExits::default();
                follow(
                    doc,
                    block.child_by_field_name("body")?,
                    name,
                    &mut body,
                    &mut exits,
                    budget,
                )?;
                merge(live, body);
                merge(live, exits.breaks);
                merge(live, exits.nexts);
            }
        }
        // The proc can run at any later point, so no list of assignments
        // describes the variable from here on.
        "proc" if captures_write(doc, node, name) => return None,
        "out" if node.named_child(0).is_some_and(|id| doc.source(id) == name) => return None,
        "identifier" if doc.source(node) == "raise" => live.clear(),
        "return" => live.clear(),
        "break" => merge(&mut exits.breaks, std::mem::take(live)),
        "next" => merge(&mut exits.nexts, std::mem::take(live)),
        kind if !is_scope(kind) && !kind.starts_with("macro_") => {
            nested(live)?;
        }
        _ => {}
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    // Compare every use to an independent walk from the method start.
    // A read inside a branch must not advance the enclosing prefix.
    fn check_reads(source: &str) {
        let doc = Document::new(
            &mut crate::parser(),
            format!("def run(item)\n{source}\nend"),
            0,
        );
        let body = doc
            .tree
            .root_node()
            .named_child(0)
            .unwrap()
            .child_by_field_name("body")
            .unwrap();
        assert_eq!(body.kind(), "expressions");
        let reads = doc
            .source(body)
            .match_indices("item")
            .filter_map(|(offset, _)| {
                let start = body.start_byte() + offset;
                body.named_descendant_for_byte_range(start, start + 4)
                    .filter(|n| n.kind() == "identifier")
            })
            .collect::<Vec<_>>();
        assert!(reads.len() >= 2);
        for first in [true, false] {
            let expected = Limits::capture(|| {
                reads
                    .iter()
                    .map(|&read| {
                        writes(
                            &doc,
                            body,
                            read,
                            &mut Steps::new(Limits::HINT_FLOW, "HINT_FLOW"),
                            first,
                        )
                    })
                    .collect::<Vec<_>>()
            });
            let actual = Limits::capture(|| {
                reads
                    .iter()
                    .copied()
                    .map(ordered_writes(&doc, body, "item", first))
                    .collect::<Vec<_>>()
            });
            assert_eq!(actual, expected, "first iteration = {first}, {source}");
        }
    }

    #[test]
    fn ordered_flow_matches_independent_walks_through_branches_and_rebindings() {
        for code in [
            "item; f(item, item); item = copy(item); use(item)",
            "if item; item = other; use(item); else; item; end; item",
            "case item; when Nil; return; else; f(item); end; item",
            "while active; use(item); item = other; next; end; item",
            "list.each { |item| item = other; use(item) }; item",
            "list.each { use(item); item = other; break }; item",
            "begin; use(item); item = other; rescue; recover(item); ensure; reset(item); end; item",
            "item; item += 1; item; item",
            "item; raise; item; use(item)",
            "item; # item\nitem; if ready; item.; end; item",
        ] {
            check_reads(code);
        }
    }

    #[test]
    fn ordered_flow_charges_the_prefix_but_shares_no_budget_between_reads() {
        check_reads(&format!(
            "item; {} item; f(item); item; item",
            "tick; ".repeat(Limits::HINT_FLOW - 4)
        ));
        check_reads(&format!(
            "item; {} item; item",
            "tick; ".repeat(Limits::HINT_FLOW)
        ));
    }

    fn after_branch(text: &str) -> (usize, Vec<Guard>) {
        let doc = Document::new(&mut crate::parser(), format!("{text}\nitem"), 0);
        let site = doc.tree.root_node().named_child(1).unwrap();
        assert_eq!(doc.source(site), "item");
        let calls = Cell::new(0);
        let guards = guards_at(
            &doc,
            None,
            site,
            "item",
            |n, _| n.kind() == "identifier" && doc.source(n) == "item",
            |arm| {
                calls.set(calls.get() + 1);
                doc.source(arm).contains("stop")
            },
        );
        (calls.get(), guards)
    }

    #[test]
    fn deep_conditions_only_limit_a_read_when_the_guard_matters() {
        let test = "ready && ".repeat(usize::from(Limits::INDEX_GUARD_DEPTH) + 1);
        for (call, expected) in [("use", None), ("stop", Some("INDEX_GUARD_DEPTH"))] {
            for stmt in [
                format!("if {test}item; {call}(item); end"),
                format!("{test}item && {call}(item)"),
            ] {
                let (_, limit) = Limits::capture(|| after_branch(&stmt));
                assert_eq!(limit, expected, "{stmt}");
            }
        }
    }

    #[test]
    fn unrelated_tests_never_request_the_return_type_of_an_arm() {
        for branch in [
            "if item.available? && ready; stop(item); else; use(item); end",
            "unless ready; stop(item); end",
            "stop(item) if other",
            "ready && stop(item)",
            "ready || stop(item)",
            "ready ? stop(item) : use(item)",
            "if other; run; elsif ready; stop(item); end",
            "case other; when String; stop(item); else; run; end",
        ] {
            let (calls, guards) = after_branch(branch);
            assert!(guards.is_empty(), "{branch}");
            assert_eq!(calls, 0, "{branch}");
        }
    }

    #[test]
    fn narrowing_still_checks_sibling_exits_and_both_guard_polarities() {
        for branch in [
            "if item.nil?; stop; end",
            "unless item; stop; end",
            "stop unless item",
            "item.nil? && stop",
            "item || stop",
            "item ? run : stop",
            "if other; stop; elsif item.nil?; stop; else; run; end",
            "case item; when Nil; stop; else; run; end",
            "case; when item.nil?; stop; else; run; end",
        ] {
            let (calls, guards) = after_branch(branch);
            assert!(calls > 0 && !guards.is_empty(), "{branch}");
        }
    }
}
