use super::{Analysis, Node, Receiver, ancestors, is_scope, unions};
use crate::index::flow::{Flow, Guard, assignments, endless};
use crate::types::unions::UNKNOWN;

pub(super) fn operands(node: Node) -> Option<(Node, Node)> {
    let mut cursor = node.walk();
    let mut operands = node
        .named_children(&mut cursor)
        .filter(|n| !n.is_extra() && n.kind() != "operator");
    Some((operands.next()?, operands.next()?))
}

// What has already run, and what must its result have been to reach this use?
fn condition(outer: Node, byte: usize) -> Option<(Node, bool)> {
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

impl<'a> Analysis<'a> {
    // Visit guaranteed evaluations, latest first. A true && and a false ||
    // both require evaluating the right side. Other paths may skip it.
    pub(super) fn condition_bindings(
        &self,
        outer: Node<'a>,
        byte: usize,
        visible: &mut Vec<Node<'a>>,
    ) {
        let Some((test, yes)) = condition(outer, byte) else {
            return;
        };
        let mut pending = vec![(test, Some(yes))];
        while let Some((n, truth)) = pending.pop() {
            match n.kind() {
                "expressions" if n.named_child_count() == 1 => {
                    pending.push((n.named_child(0).unwrap(), truth));
                }
                "not" => {
                    if let Some(inner) = n
                        .named_children(&mut n.walk())
                        .find(|c| c.kind() != "operator" && !c.is_extra())
                    {
                        pending.push((inner, truth.map(|b| !b)));
                    }
                }
                "and" | "or" => {
                    if let Some((left, right)) = operands(n) {
                        if truth == Some(n.kind() == "and") {
                            pending.push((left, truth));
                            pending.push((right, truth));
                        } else {
                            pending.push((left, None));
                        }
                    }
                }
                "call" => {
                    if let Some(receiver) = n.child_by_field_name("receiver") {
                        pending.push((receiver, None));
                    }
                }
                "assign" => {
                    visible.extend(assignments(n).filter_map(|a| {
                        a.child_by_field_name("lhs")
                            .filter(|id| id.kind() == "identifier")
                    }));
                }
                _ => {}
            }
        }
    }

    // Test the binding, not just the spelling. An ECR capture has no local
    // declaration, so a later assignment or a block parameter shadows it.
    pub(super) fn narrow(
        &self,
        id: Option<Node<'a>>,
        use_site: Node<'a>,
        ty: Option<Receiver>,
    ) -> Option<Receiver> {
        self.narrow_named(id, use_site, ty, self.doc.source(id.unwrap_or(use_site)))
    }

    pub(super) fn narrow_named(
        &self,
        id: Option<Node<'a>>,
        use_site: Node<'a>,
        ty: Option<Receiver>,
        name: &str,
    ) -> Option<Receiver> {
        if ty.as_ref().is_some_and(|ty| ty.class)
            || id.is_some_and(|n| n == use_site || n.kind() != "identifier")
        {
            return ty;
        }
        let guards = self.binding_guards(id, use_site, name);
        self.guarded_type(ty, &guards, |name| Some(self.resolve_type(use_site, name)))
    }

    pub(super) fn binding_guards(
        &self,
        id: Option<Node<'a>>,
        use_site: Node<'a>,
        name: &str,
    ) -> Vec<Guard> {
        let same = |mut test: Node<'a>, retested: bool| {
            while test.kind() == "expressions" && test.named_child_count() == 1 {
                test = test.named_child(0).unwrap();
            }
            match test.kind() {
                "assign" => {
                    id.is_some() && assignments(test).any(|a| a.child_by_field_name("lhs") == id)
                }
                "identifier" if self.doc.source(test) == name => {
                    let binding = self.binding(test, name);
                    binding == id || retested && binding.is_some()
                }
                _ => false,
            }
        };
        self.doc
            .guards_at(id, use_site, name, same, |arm| self.ends_in_no_return(arm))
    }

    // Qualified error helpers can have an explicit or inferred NoReturn
    // result. Only the final unconditional call establishes an exit.
    fn ends_in_no_return(&self, mut arm: Node<'a>) -> bool {
        while matches!(arm.kind(), "then" | "else" | "expressions") {
            let Some(last) = arm.named_child(arm.named_child_count().saturating_sub(1)) else {
                return false;
            };
            arm = last;
        }
        arm.kind() == "call"
            && !arm.has_error()
            && self
                .hint_type(arm)
                .is_some_and(|ty| !ty.class && ty.name == "NoReturn")
    }

    pub(super) fn guarded_type(
        &self,
        ty: Option<Receiver>,
        guards: &[Guard],
        resolve: impl Fn(&str) -> Option<String>,
    ) -> Option<Receiver> {
        if ty.as_ref().is_some_and(|ty| ty.class) {
            return ty;
        }
        let mut values = unions::members(ty.as_ref().map_or(UNKNOWN, |ty| &ty.name))
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for guard in guards {
            self.apply_guard(guard, &mut values, &resolve);
        }
        if values.is_empty() {
            return Some(Receiver::from_member("NoReturn"));
        }
        Some(Receiver {
            name: unions::join(values)?,
            class: false,
        })
    }

    fn apply_guard(
        &self,
        guard: &Guard,
        values: &mut Vec<String>,
        resolve: &impl Fn(&str) -> Option<String>,
    ) {
        if values.is_empty() {
            return;
        }
        match guard {
            Guard::Truth(yes) => {
                values.retain(|ty| matches!(ty.as_str(), "Bool" | UNKNOWN) || (ty != "Nil") == *yes)
            }
            Guard::Is(name, yes) => {
                if let Some(target) = resolve(name) {
                    self.restrict_type(&target, *yes, values);
                }
            }
            Guard::Pattern(name, yes) => {
                // Constants and enum members can be values. In that case
                // matching them tests equality, not membership in a type.
                if let Some(target) = resolve(name)
                    && !self.contributing(&target).any(|(_, index)| {
                        index.constants.get(&target).is_some_and(|ids| {
                            ids.iter().any(|&i| !index.declarations[i].is_type())
                        })
                    })
                {
                    self.restrict_type(&target, *yes, values);
                }
            }
            Guard::Responds(name, yes) => values.retain(|ty| {
                let recv = Receiver::from_member(ty);
                if !self.lookup(&recv, name, false).is_empty() {
                    return *yes;
                }
                // Absence on a missing declaration is not evidence either way.
                let base = super::generics::base(&recv.name);
                !*yes
                    || !self
                        .contributing(base)
                        .any(|(_, idx)| idx.constants.contains_key(base))
            }),
            Guard::Both(pair) => {
                for g in pair.iter() {
                    self.apply_guard(g, values, resolve);
                }
            }
            Guard::Either(pair) => {
                let mut other = values.clone();
                if let Some(left) = &pair[0] {
                    self.apply_guard(left, values, resolve);
                }
                if let Some(right) = &pair[1] {
                    self.apply_guard(right, &mut other, resolve);
                }
                for ty in other {
                    if !values.contains(&ty) {
                        values.push(ty)
                    }
                }
            }
        }
    }

    fn restrict_type(&self, wanted: &str, yes: bool, values: &mut Vec<String>) {
        let targets = unions::members(wanted);
        let covered = |name: &str, types: &[&str]| {
            types.contains(&name)
                || super::Syntax::instance(name).is_none()
                    && self
                        .lineage(&Receiver::from_member(name))
                        .iter()
                        .any(|parent| types.contains(&parent.as_str()))
        };

        // An intersection keeps the narrower type in either direction.
        // A negative test can only remove arms covered in their entirety.
        let mut narrower = Vec::new();
        if yes {
            let arms = values.iter().map(String::as_str).collect::<Vec<_>>();
            for &target in &targets {
                if !arms.contains(&target) && (arms.contains(&UNKNOWN) || covered(target, &arms)) {
                    narrower.push(target.to_owned());
                }
            }
        }
        values.retain(|name| (name != UNKNOWN && covered(name, &targets)) == yes);
        values.extend(narrower);
    }
}

// A completed conditional can introduce a local even if it never ran.
// Keep the actual identifiers for navigation; join their types only on use.
fn branch(kind: &str) -> bool {
    matches!(
        kind,
        "if" | "unless"
            | "modifier_if"
            | "modifier_unless"
            | "conditional"
            | "case"
            | "while"
            | "until"
            | "and"
            | "or"
    )
}

pub(super) fn branch_bindings<'a>(
    doc: &super::Document,
    statement: Node<'a>,
    visible: &mut Vec<Node<'a>>,
) {
    if !branch(statement.kind()) || !doc.source(statement).contains('=') {
        return;
    }
    let mut stack = vec![statement];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "assign" => {
                for write in assignments(node) {
                    visible.extend(
                        write
                            .children_by_field_name("lhs", &mut write.walk())
                            .filter(|id| id.kind() == "identifier"),
                    );
                }
            }
            k if branch(k)
                || matches!(k, "expressions" | "then" | "elsif" | "else" | "when" | "in") =>
            {
                let start = stack.len();
                stack.extend(node.named_children(&mut node.walk()));
                stack[start..].reverse();
            }
            _ => {}
        }
    }
}

pub(super) fn joined_at<'a>(id: Node<'a>, use_site: Node<'a>) -> Option<Node<'a>> {
    if id.kind() != "identifier" || id.parent()?.kind() != "assign" {
        return None;
    }
    ancestors(id)
        .skip(2)
        .take_while(|n| !is_scope(n.kind()) && n.end_byte() <= use_site.start_byte())
        .filter(|n| {
            branch(n.kind())
                && n.parent()
                    .is_some_and(|p| matches!(p.kind(), "expressions" | "then" | "ERROR"))
        })
        .last()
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

impl<'a> Analysis<'a> {
    // A guard in a branch can narrow a value without writing it. Read
    // at that branch's exit only when the binding has one path out.
    fn branch_tail(&self, root: Node<'a>, binding: Node<'a>) -> Option<Node<'a>> {
        if !matches!(root.kind(), "if" | "unless") {
            return None;
        }
        let left = root.child_by_field_name("then")?;
        let right = root.child_by_field_name("else")?;
        let reaches = |arm: Node| {
            if binding.start_byte() >= root.start_byte() {
                return Some(arm.byte_range().contains(&binding.start_byte()));
            }
            Some(
                self.doc
                    .reaching_writes(arm, self.doc.source(binding))?
                    .contains(&None),
            )
        };
        let arm = match (reaches(left)?, reaches(right)?) {
            (true, false) => left,
            (false, true) => right.child_by_field_name("body")?,
            _ => return None,
        };
        let last = arm.named_child(arm.named_child_count().checked_sub(1)?)?;
        (binding.end_byte() <= last.start_byte()).then_some(last)
    }

    pub(super) fn joined_type(&self, root: Node<'a>, id: Node<'a>, depth: u8) -> Option<Receiver> {
        if depth >= 24 {
            return None;
        }
        let name = self.doc.source(id);
        let writes = self.doc.reaching_writes(root, name)?;
        let mut result = unions::Results::default();
        for write in writes {
            let (binding, ty) = match write {
                Some(binding) => (binding, self.hint_type(binding)),
                None => {
                    let Some(prev) = self.binding(root, name) else {
                        let incoming = self.capture_type(name);
                        result.add(incoming.as_deref().unwrap_or("Nil"), false)?;
                        continue;
                    };
                    let incoming = match joined_at(prev, root) {
                        Some(earlier) => self.joined_type(earlier, prev, depth + 1),
                        None => self.hint_type(prev),
                    };
                    (prev, self.narrow(Some(prev), root, incoming))
                }
            };
            let ty = match self.branch_tail(root, binding) {
                Some(last) => self.narrow(Some(binding), last, ty),
                None => ty,
            };
            result.add_type(ty)?;
        }
        result.finish()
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

impl super::Document {
    // A subjectless case tests boolean conditions. A case with a
    // subject can narrow it only when its patterns denote types.
    fn arm_guard<'a>(
        &self,
        arm: Node<'a>,
        yes: bool,
        same: &impl Fn(Node<'a>) -> bool,
        byte: usize,
    ) -> Option<Guard> {
        if !matches!(arm.kind(), "when" | "in") {
            let positive = !matches!(arm.kind(), "unless" | "modifier_unless");
            return self.guard(arm.child_by_field_name("cond")?, yes == positive, same, 0);
        }
        let subject = arm.parent()?.child_by_field_name("cond");
        if arm.named_child_count() > 33 || subject.is_some_and(|s| !same(s)) {
            return None;
        }
        arm.children_by_field_name("cond", &mut arm.walk())
            .take_while(|test| test.end_byte() <= byte)
            .map(|test| {
                if subject.is_none() {
                    return self.guard(test, yes, same, 0);
                }
                match test.kind() {
                    "constant" | "generic_instance_type" => {
                        Some(Guard::Pattern(self.source(test).into(), yes))
                    }
                    "nil" => Some(Guard::Is("Nil".into(), yes)),
                    _ => None,
                }
            })
            .reduce(|l, r| combine(l, r, !yes))
            .flatten()
    }

    // Work backwards from the final alternative. Reaching a join
    // requires a matching arm that did not exit or replace the binding.
    fn continuation<'a>(
        &self,
        stmt: Node<'a>,
        same: &impl Fn(Node<'a>) -> bool,
        exits: impl Fn(Node<'a>) -> bool,
    ) -> Option<Guard> {
        let mut arms = vec![];
        let mut stopped = false;
        match stmt.kind() {
            "while" | "until" if Flow::exits_by_condition(self, stmt) => {
                return self.guard(
                    stmt.child_by_field_name("cond")?,
                    stmt.kind() == "until",
                    same,
                    0,
                );
            }
            "and" | "or" => {
                let (left, right) = operands(stmt)?;
                return if exits(right) {
                    self.guard(left, stmt.kind() == "or", same, 0)
                } else {
                    None
                };
            }
            "if" | "unless" | "modifier_if" | "modifier_unless" | "conditional" => {
                let mut branch = stmt;
                loop {
                    if arms.len() == 32 {
                        return None;
                    }
                    arms.push((
                        branch,
                        branch.child_by_field_name("then").is_some_and(&exits),
                    ));
                    let Some(next) = branch.child_by_field_name("else") else {
                        break;
                    };
                    if next.kind() != "elsif" {
                        stopped = exits(next);
                        break;
                    }
                    branch = next;
                }
            }
            "case" => {
                for arm in stmt.named_children(&mut stmt.walk()) {
                    if arms.len() == 32 {
                        return None;
                    }
                    match arm.kind() {
                        "when" | "in" => {
                            arms.push((arm, arm.child_by_field_name("body").is_some_and(&exits)));
                            stopped = arm.kind() == "in";
                        }
                        "else" => stopped = exits(arm),
                        _ => {}
                    }
                }
            }
            _ => return None,
        }
        let mut tail = None;
        for (arm, skips) in arms.into_iter().rev() {
            if skips && stopped || !skips && !stopped && tail.is_none() {
                continue;
            }
            let guard = self.arm_guard(arm, !skips, same, usize::MAX);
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
    pub(super) fn guards_at<'a>(
        &'a self,
        id: Option<Node<'a>>,
        site: Node<'a>,
        name: &str,
        matches: impl Fn(Node<'a>, bool) -> bool,
        no_return: impl Fn(Node<'a>) -> bool,
    ) -> Vec<Guard> {
        let same = |n| matches(n, false);
        let mut guards = vec![];
        // At the join itself consider only the incoming binding.
        if let Some(guard) = self.continuation(site, &same, |arm| {
            self.reaching_writes(arm, name)
                .is_some_and(|writes| !writes.contains(&None))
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
                && let Some(guard) = self.guard(test, yes, &same, 0)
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
                    if let Some(guard) = self.arm_guard(arm, in_body, &same, byte) {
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
            for stmt in std::iter::successors(node.prev_named_sibling(), |n| n.prev_named_sibling())
                .take(32)
            {
                if id.is_some_and(|id| stmt.end_byte() <= id.start_byte()) {
                    break;
                }
                if !branch(stmt.kind()) || !self.source(stmt).contains(name) {
                    continue;
                }
                // The last loop test also sees the body's writes.
                let retested = matches!(stmt.kind(), "while" | "until")
                    && id.is_some_and(|id| stmt.byte_range().contains(&id.start_byte()));
                if let Some(guard) = self.continuation(stmt, &|n| matches(n, retested), |arm| {
                    Flow::exits(self, arm) || no_return(arm)
                }) {
                    guards.push(guard);
                }
            }
        }
        guards
    }

    fn guard<'a>(
        &self,
        test: Node<'a>,
        yes: bool,
        same: &impl Fn(Node<'a>) -> bool,
        depth: u8,
    ) -> Option<Guard> {
        if depth >= 16 || test.has_error() {
            return None;
        }
        match test.kind() {
            "not" | "expressions" => {
                let inner = test
                    .named_children(&mut test.walk())
                    .filter(|c| c.kind() != "operator" && !c.is_extra())
                    .last()?;
                self.guard(inner, yes != (test.kind() == "not"), same, depth + 1)
            }
            "and" | "or" => {
                let (left, right) = operands(test)?;
                let left = self.guard(left, yes, same, depth + 1);
                let right = self.guard(right, yes, same, depth + 1);
                combine(left, right, yes == (test.kind() == "and"))
            }
            "identifier" | "assign" if same(test) => Some(Guard::Truth(yes)),
            "call" if same(test.child_by_field_name("receiver")?) => {
                let method = self.source(test.child_by_field_name("method")?);
                let arg = || test.child_by_field_name("arguments")?.named_child(0);
                match method {
                    "nil?" => Some(Guard::Is("Nil".into(), yes)),
                    "is_a?" => Some(Guard::Is(self.source(arg()?).into(), yes)),
                    "responds_to?" => {
                        let symbol = arg()?;
                        if symbol.kind() != "symbol" {
                            return None;
                        }
                        let name = self.source(symbol).strip_prefix(':')?;
                        Some(Guard::Responds(name.trim_matches('"').into(), yes))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    // Capture tests on a parameter before dropping the tree. An argument
    // at another call can instantiate these predicates without changing them.
    pub(crate) fn guarded_argument(
        &self,
        method: Node,
        expr: Node,
        source: super::Summary,
    ) -> super::Summary {
        let name = self.source(expr);
        let guards = self.guards_at(
            None,
            expr,
            name,
            |n, _| n.kind() == "identifier" && self.source(n) == name,
            |_| false,
        );
        if guards.is_empty()
            || method
                .child_by_field_name("body")
                .and_then(|body| self.writes_before(body, expr, &mut 64))
                .as_deref()
                != Some(&[None])
        {
            return source;
        }
        super::Summary::Guarded {
            source: Box::new(source),
            guards: guards.into_boxed_slice(),
        }
    }

    // Live queries and closed-file summaries must agree on which
    // assignments can still reach a read after a branch.
    pub(crate) fn reaching_writes<'a>(&self, root: Node<'a>, name: &str) -> Option<Writes<'a>> {
        let mut writes = vec![None];
        self.follow(root, name, &mut writes, &mut LoopExits::default(), &mut 128)?;
        Some(writes)
    }

    // Walk to this particular read. Only completed siblings and the
    // enclosing conditions run before it, never a sibling branch.
    pub(crate) fn writes_before<'a>(
        &self,
        scope: Node<'a>,
        read: Node<'a>,
        budget: &mut usize,
    ) -> Option<Writes<'a>> {
        self.writes_at_read(scope, read, budget, false)
    }

    // A send before the first update constrains the incoming value,
    // even if a later iteration may receive a different type. Continue
    // to check every intervening assignment in the current iteration.
    pub(super) fn writes_at_read<'a>(
        &self,
        mut scope: Node<'a>,
        read: Node<'a>,
        budget: &mut usize,
        first_iteration: bool,
    ) -> Option<Writes<'a>> {
        let name = self.source(read);
        let mut live = vec![None];
        while scope != read && !live.is_empty() {
            *budget = budget.checked_sub(1)?;
            // Tree-sitter returns None for an immediate child.
            let next = scope.child_containing_descendant(read).unwrap_or(read);
            if let Some(cond) = scope.child_by_field_name("cond").filter(|n| *n != next) {
                self.follow(cond, name, &mut live, &mut LoopExits::default(), budget)?;
            }
            match scope.kind() {
                "expressions" | "then" | "else" => {
                    for stmt in scope
                        .named_children(&mut scope.walk())
                        .take_while(|n| *n != next)
                        .filter(|n| !n.is_extra())
                    {
                        self.follow(stmt, name, &mut live, &mut LoopExits::default(), budget)?;
                    }
                }
                "block" | "while" | "until" => {
                    if self.shadows(scope, name) {
                        return None;
                    }
                    // A previous iteration may have changed this local.
                    if !first_iteration && !resets_in_condition(scope, &live) {
                        let mut prior = live.clone();
                        let mut exits = LoopExits::default();
                        self.follow(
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

    fn shadows(&self, block: Node, name: &str) -> bool {
        block.child_by_field_name("params").is_some_and(|params| {
            params.named_children(&mut params.walk()).any(|p| {
                p.child_by_field_name("name")
                    .is_some_and(|id| self.source(id) == name)
            })
        })
    }

    // Follow only the requested local through a bounded statement tree.
    // An unconditional loop reaches its successor solely through breaks.
    fn follow<'a>(
        &self,
        node: Node<'a>,
        name: &str,
        live: &mut Writes<'a>,
        exits: &mut LoopExits<'a>,
        budget: &mut usize,
    ) -> Option<()> {
        if live.is_empty() {
            return Some(());
        }
        *budget = budget.checked_sub(1)?;
        let mut run = |n, current: &mut Writes<'a>| self.follow(n, name, current, exits, budget);
        match node.kind() {
            "expressions" | "then" | "else" => {
                for stmt in node
                    .named_children(&mut node.walk())
                    .filter(|n| !n.is_extra())
                {
                    run(stmt, live)?;
                }
            }
            "assign" => {
                if let Some(id) = assignments(node).find_map(|write| {
                    write
                        .children_by_field_name("lhs", &mut write.walk())
                        .find(|id| id.kind() == "identifier" && self.source(*id) == name)
                }) {
                    live.clear();
                    live.push(Some(id));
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
            "case" => {
                if let Some(cond) = node.child_by_field_name("cond") {
                    run(cond, live)?;
                }
                let mut values = vec![];
                let mut complete = false;
                for arm in node
                    .named_children(&mut node.walk())
                    .filter(|n| matches!(n.kind(), "when" | "in" | "else"))
                {
                    complete |= arm.kind() != "when";
                    let mut other = live.clone();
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
                    self.follow(stmts, name, &mut body, &mut exits, budget)?;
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
                        .is_some_and(|id| self.source(id) == "raise") =>
            {
                live.clear()
            }
            "call" => {
                // A yielding call can run its block zero or more times.
                // Assignments to shadowing parameters stay inside the block.
                if let Some(block) = node.child_by_field_name("block")
                    && self.source(block).contains('=')
                    && !self.shadows(block, name)
                {
                    let mut body = live.clone();
                    let mut exits = LoopExits::default();
                    self.follow(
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
            "op_assign"
                if node
                    .child_by_field_name("lhs")
                    .is_some_and(|id| self.source(id) == name) =>
            {
                return None;
            }
            "identifier" if self.source(node) == "raise" => live.clear(),
            "return" => live.clear(),
            "break" => merge(&mut exits.breaks, std::mem::take(live)),
            "next" => merge(&mut exits.nexts, std::mem::take(live)),
            _ => {}
        }
        Some(())
    }
}
