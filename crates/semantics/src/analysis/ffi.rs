//! Conversions allowed when calling a Crystal lib function. Ordinary
//! methods and exported functions still use normal overload matching.
use super::{Ctx, Declaration, Receiver, blocks::signature, generics::base, numbers};
use crate::index::ParameterKind;
use crate::parameters::{Call, Dispatch, map_slots};
use crate::types::TypeRef;
use microlite_types::Limits;
use tree_sitter::Node;

fn compatible(actual: &str, expected: &str) -> bool {
    if actual == expected {
        return true;
    }
    if actual == "Nil" {
        return base(expected) == "Pointer" || signature(expected).is_some();
    }
    if expected == "Pointer(Void)" {
        return base(actual) == "Pointer";
    }
    // C can discard a callback's result. It cannot change its inputs.
    if let (Some((inputs, result)), Some((params, output))) =
        (signature(actual), signature(expected))
    {
        return inputs == params && (result == output || matches!(output, "" | "Void" | "Nil"));
    }
    false
}

impl<'a> Ctx<'a> {
    // An alias names the underlying C type. A lib 'type' remains opaque.
    pub(super) fn abi_type(&self, ty: &str) -> Option<String> {
        let mut ty = ty.to_owned();
        let mut remaining = Limits::C_ALIASES;
        while let Some((scope, target)) = self.alias_target(&ty) {
            if remaining == 0 {
                Limits::hit("C_ALIASES");
                return None;
            }
            remaining -= 1;
            ty = self.resolve_in(scope, target);
        }
        Some(ty)
    }

    fn can_pass_to_c(&self, ty: &str) -> bool {
        matches!(ty, "Bool" | "Char" | "Symbol" | "Nil")
            || matches!(numbers::parent(ty), Some("Int" | "Float"))
            || matches!(
                base(ty),
                "Pointer" | "Proc" | "StaticArray" | "Tuple" | "NamedTuple"
            )
            || self
                .constant_targets(ty)
                .iter()
                .any(|(_, d)| d.kind == 10 || d.foreign)
    }

    // No named restriction is available to rank a variadic argument.
    // Crystal still requires a C value, possibly after one conversion.
    pub(crate) fn lib_arguments(
        &self,
        call: &Call<'a>,
        method: &Declaration,
        slots: &[usize],
        types: &[Option<TypeRef>],
    ) -> bool {
        call.args
            .iter()
            .zip(slots)
            .enumerate()
            .all(|(i, (arg, &slot))| {
                if arg.value().kind() == "out" {
                    return self.out_element(method, slot).is_some();
                }
                if method.parameters[slot].kind != ParameterKind::Splat {
                    return true;
                }
                types[i].as_deref().is_none_or(|ty| {
                    self.can_pass_to_c(ty)
                        || self
                            .conversion_result(ty, "to_unsafe")
                            .is_some_and(|value| !value.class && self.can_pass_to_c(&value.name))
                })
            })
    }

    fn out_element(&self, method: &Declaration, slot: usize) -> Option<Receiver> {
        if !method.foreign || method.kind != 12 {
            return None;
        }
        let ty = method.parameters.get(slot)?.ty.as_deref()?;
        let pointer = self.abi_type(&self.resolve_in(method.owner(), ty))?;
        let ("Pointer", elements) = super::generics::applied(&pointer)? else {
            return None;
        };
        let [element] = elements.as_slice() else {
            return None;
        };
        let value = self.abi_type(element)?;
        // A typedef to Void also has no storage for an out parameter.
        if value == "Void" || self.constant_targets(&value).iter().any(|(_, d)| {
            d.foreign
                && matches!(d.summary().0, Some(super::Summary::Named(ty)) if ty.as_str() == "Void")
        }) {
            return None;
        }
        Some(self.paths.instance(&value))
    }

    pub(super) fn out_type(&self, out: Node<'a>, depth: u8) -> Option<Receiver> {
        let arg = out
            .parent()
            .filter(|p| p.kind() == "named_expr")
            .unwrap_or(out);
        let expr = arg.parent()?.parent()?;
        let call = Call::from_expr(self.doc, expr)?;
        let index = call.args.iter().position(|a| a.node == arg)?;
        let (target, name, external) = self.dispatch(expr, depth)?;
        let declarations = self.call_targets(expr, &target, &name, external);
        let mut dispatch = Dispatch::default();
        let selected = self.select_overloads(expr, declarations, depth, &mut dispatch);
        let [(_, method)] = selected.as_slice() else {
            return None;
        };
        if dispatch.incompatible || dispatch.uncovered {
            return None;
        }
        self.out_element(method, call.mapping(method, true)?[index])
    }

    // A lib function accepts C conversions that don't participate in
    // normal method dispatch. Preserve exact matches ahead of conversions.
    pub(crate) fn lib_conversion(
        &self,
        method: &Declaration,
        mut arg: Node<'a>,
        actual: &str,
        wanted: &str,
    ) -> bool {
        if !method.foreign || method.kind != 12 {
            return false;
        }
        if arg.kind() == "named_expr" {
            let Some(value) = arg.named_child(1) else {
                return false;
            };
            arg = value;
        }
        let original = self.resolve_in(method.owner(), wanted);
        let Some(expected) = self.abi_type(&original) else {
            return false;
        };
        if compatible(actual, &expected) {
            return true;
        }
        if matches!(numbers::parent(&expected), Some("Int" | "Float")) {
            if matches!(numbers::parent(actual), Some("Int" | "Float")) {
                return true;
            }
            let conversion = format!(
                "to_{}!",
                expected
                    .replace("UInt", "u")
                    .replace("Int", "i")
                    .replace("Float", "f")
            );
            if let Some(value) = self.conversion_result(actual, &conversion) {
                return !value.class && value.name.as_str() == expected;
            }
        }
        // A platform guard can hide the word size of a numeric alias.
        if matches!(arg.kind(), "integer" | "float")
            && expected != original
            && expected
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ':' | '_'))
            && crate::macros::builtin(&expected).is_none()
            && !self
                .contributing(&expected)
                .any(|(_, file)| file.constants.contains_key(&expected))
        {
            return true;
        }
        self.conversion_result(actual, "to_unsafe")
            .is_some_and(|value| !value.class && compatible(&value.name, &expected))
    }

    // The conversion is one implicit zero-argument call. Do not chain
    // conversions or guess a result from a single overload.
    fn conversion_result(&self, actual: &str, name: &str) -> Option<Receiver> {
        let recv = self.paths.member(actual);
        let mut candidates = self.lookup(&recv, name, true);
        candidates.retain(|(_, d)| {
            !d.protected && !d.accepts_block() && map_slots(d, std::iter::empty(), true).is_some()
        });
        self.detached_result(&recv, &candidates, &mut Limits::summary_budget(0)?)
    }
}

// Only a call actually evaluated by the statement introduces a local.
// Do not cross into a block, a branch, or the RHS of a short circuit.
pub(super) fn out_bindings<'a>(mut expr: Node<'a>, visible: &mut Vec<Node<'a>>) {
    loop {
        let next = match expr.kind() {
            "assign" => expr.child_by_field_name("rhs"),
            "type_declaration" => expr.child_by_field_name("value"),
            "expressions" if expr.named_child_count() == 1 => expr.named_child(0),
            "call" => break,
            _ => return,
        };
        let Some(next) = next else { return };
        expr = next;
    }
    if let Some(args) = expr.child_by_field_name("arguments") {
        for arg in args.named_children(&mut args.walk()) {
            let value = if arg.kind() == "named_expr" {
                arg.named_child(1)
            } else {
                Some(arg)
            };
            if let Some(out) = value.filter(|n| n.kind() == "out")
                && let Some(id) = out.named_child(0).filter(|n| n.kind() == "identifier")
            {
                visible.push(id);
            }
        }
    }
}
