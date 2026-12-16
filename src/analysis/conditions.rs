use super::{Analysis, Node, ancestors, is_scope};

fn operands(node: Node) -> Option<(Node, Node)> {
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

// Visit guaranteed evaluations, latest first. In a true (x || y), x ran
// but its value is unknown and y may have been skipped. In a true (x && y)
// both ran and were truthy. Reverse those roles on a false branch.
fn checks<'a>(outer: Node<'a>, byte: usize, mut visit: impl FnMut(Node<'a>, bool)) {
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
            "assign" | "identifier" => visit(n, truth == Some(true)),
            _ => {}
        }
    }
}

impl<'a> Analysis<'a> {
    pub(super) fn condition_bindings(
        &self,
        outer: Node<'a>,
        byte: usize,
        visible: &mut Vec<Node<'a>>,
    ) {
        checks(outer, byte, |test, _| {
            if test.kind() == "assign"
                && let Some(lhs) = test.child_by_field_name("lhs")
                && lhs.kind() == "identifier"
            {
                visible.push(lhs);
            }
        });
    }

    // Captures have no declaration node in the template. A guard must
    // still refer to the same name without an intervening local binding.
    pub(super) fn guarded(&self, id: Option<Node<'a>>, use_site: Node<'a>) -> bool {
        if id.is_some_and(|id| id.kind() != "identifier" || id == use_site) {
            return false;
        }
        for outer in ancestors(use_site) {
            if is_scope(outer.kind()) && outer.kind() != "block" {
                break;
            }
            let mut guarded = false;
            checks(outer, use_site.start_byte(), |test, positive| {
                if positive && !guarded {
                    guarded = match test.kind() {
                        "assign" => id.is_some() && test.child_by_field_name("lhs") == id,
                        "identifier" => {
                            self.doc.source(test) == self.doc.source(use_site)
                                && self.binding(test, self.doc.source(test)) == id
                        }
                        _ => false,
                    };
                }
            });
            if guarded {
                return true;
            }
        }
        false
    }
}
