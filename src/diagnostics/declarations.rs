use super::{Document, Node, Problem};
use crate::analysis::ancestors;

// Mirror the parser's def, fun, type and constant-assignment contexts. Blocks
// and control flow don't reset those contexts or introduce one on their own.
pub(super) fn check(doc: &Document, node: Node, issues: &mut Vec<Problem>) {
    let kind = node.kind();
    if !matches!(
        kind,
        "const_assign"
            | "require"
            | "include"
            | "extend"
            | "alias"
            | "method_def"
            | "abstract_method_def"
            | "macro_def"
            | "fun_def"
            | "class_def"
            | "struct_def"
            | "module_def"
            | "lib_def"
            | "enum_def"
            | "annotation_def"
    ) || !node.is_named()
        || node.has_error()
    {
        return;
    }

    if kind == "const_assign" && member(node) {
        return;
    }
    let mut inside_type = false;
    for parent in ancestors(node).skip(1) {
        let context = match parent.kind() {
            "const_assign" if kind == "const_assign" && !member(parent) => {
                "another constant's initializer"
            }
            "method_def" | "abstract_method_def" if !inside_type => "a method",
            "fun_def"
                if !inside_type
                    && parent
                        .child_by_field_name("body")
                        .is_some_and(|body| body.byte_range().contains(&node.start_byte())) =>
            {
                "a function"
            }
            "class_def" | "struct_def" | "module_def" if kind == "require" => "a type definition",
            // Diagnose a misplaced type once, without flagging its members.
            "class_def" | "struct_def" | "module_def" | "enum_def" | "lib_def" => {
                inside_type = true;
                continue;
            }
            _ => continue,
        };
        // Recovery can put a later declaration inside an unclosed method.
        if parent.has_error()
            || ancestors(node)
                .skip(1)
                .any(|n| n.kind().starts_with("macro_"))
        {
            return;
        }
        let Some(token) = node.child(0) else { return };
        let (code, message) = if kind == "const_assign" {
            (
                "dynamic-constant",
                format!("Cannot declare a constant inside {context}"),
            )
        } else {
            (
                "invalid-declaration",
                format!("Cannot use '{}' inside {context}", doc.source(token)),
            )
        };
        issues.push(Problem::new(token.byte_range(), code, message));
        return;
    }
}

// Crystal parses enum values and lib constants separately. Their initializers
// do not enter the constant-assignment context of an ordinary assignment.
fn member(assignment: Node) -> bool {
    assignment
        .parent()
        .and_then(|body| body.parent())
        .is_some_and(|owner| matches!(owner.kind(), "enum_def" | "lib_def"))
}
