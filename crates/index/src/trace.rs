//! Walk the completed index, after accessors and records have filled in
//! synthetic signatures. Include closed bodies that no probe ever calls.
use super::{BlockInputs, Index, Summary, flow::Guard, macros, returns::Source};
use crate::type_trace::record;

impl Index {
    pub(super) fn trace_types(&self) {
        for d in &self.declarations {
            record(d.owner());
            if d.is_type() {
                record(d.qualified());
            }
            for ty in d
                .superclass()
                .into_iter()
                .chain(d.mixins(false))
                .chain(d.mixins(true))
                .chain(d.parameters.iter().filter_map(|p| p.ty.as_deref()))
            {
                record(ty);
            }
            if let Some(ty) = &d.ty {
                summary(ty);
            }
            if let BlockInputs::Sites(sites) = &d.block_inputs {
                for input in sites.iter().flat_map(|site| &site.values) {
                    summary(&input.value);
                }
            }
            if let Some(scope) = &d.macro_scope {
                for local in &scope.locals {
                    if let macros::Source::Typed(ty) = &local.source {
                        record(ty);
                    }
                }
            }
        }
    }
}

fn guard(test: &Guard) {
    match test {
        Guard::Is(ty, _) | Guard::Pattern(ty, _) => {
            record(ty);
        }
        Guard::Both(arms) => arms.iter().for_each(guard),
        Guard::Either(arms) => arms.iter().flatten().for_each(guard),
        Guard::Truth(_) | Guard::Responds(..) => {}
    }
}

fn summary(value: &Summary) {
    use Summary::*;
    match value {
        Named(ty)
        | Argument {
            default: Some(ty), ..
        } => {
            record(ty);
        }
        Construct(call) | ClassCall { call, .. } => {
            if let ClassCall { owner, .. } = value {
                record(owner);
            }
            if let Some(args) = &call.args {
                args.inputs.iter().for_each(|(_, arg)| summary(arg));
            }
        }
        ArrayOf(operand)
        | Operator { operand, .. }
        | Unpack {
            source: operand, ..
        }
        | Yielded {
            source: operand, ..
        } => summary(operand),
        Projection {
            source,
            args,
            block_result,
            ..
        } => {
            summary(source);
            if let Some(args) = args {
                args.inputs.iter().for_each(|(_, arg)| summary(arg));
            }
            if let Some(ty) = block_result.as_deref() {
                record(ty);
            }
        }
        Send {
            args, block_result, ..
        } => {
            if let Some(ty) = block_result.as_deref() {
                record(ty);
            }
            args.inputs.iter().for_each(|(_, arg)| summary(arg));
        }
        Tuple(fields) | Alternatives(fields) => fields.iter().for_each(summary),
        HashOf(operands)
        | Indexed { operands, .. }
        | LoopUpdate { operands, .. }
        | LogicalAssignment { operands, .. } => operands.iter().for_each(summary),
        Guarded { source, guards } => {
            summary(source);
            guards.iter().for_each(guard);
        }
        Paths(paths) => {
            for exit in paths {
                if let Source::Literal(ty) = &exit.source {
                    record(ty);
                }
                if let Source::Call {
                    block_result: Some(ty),
                    ..
                } = &exit.source
                {
                    record(ty.as_ref());
                }
            }
        }
        Unknown => {
            record(super::UNKNOWN);
        }
        Receiver
        | InlineMacro(_)
        | BlockResult
        | Pack(_)
        | NonNilGetter(_)
        | Forward { .. }
        | Recursion
        | Argument { default: None, .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::Index;
    use crate::{document::Document, type_trace::take_type_trace};

    #[test]
    fn uncalled_and_generated_declarations_include_closed_summaries() {
        let mut parser = crate::parser();
        let doc = Document::new(
            &mut parser,
            r#"module Outer
  class Child < Parent(Int16)
    include Reader(String)
    extend Factory
    property! value : Item
    def unused(a : Hash(String, Int32?), &block : Bool -> Char)
      {["s"], [] of Foo}
    end
    def values
      yield [1_u8]
    end
  end
end"#
                .into(),
            1,
        );
        Index::collect(&doc);
        Index::fragment(
            &mut parser,
            "class Generated\n  def x : Other; end\nend".into(),
            "Outer",
        )
        .unwrap();
        let types = take_type_trace();
        for expected in [
            "Outer::Child",
            "Parent(Int16)",
            "Reader(String)",
            "Factory",
            "Item?",
            "Hash(String, Int32?)",
            "Bool -> Char",
            "Array(UInt8)",
            "Array(String)",
            "Array(Foo)",
            "Outer::Generated",
            "Other",
        ] {
            assert!(
                types.iter().any(|ty| ty == expected),
                "{expected} absent from {types:?}"
            );
        }
        assert!(!types.iter().any(|ty| ty == "unused" || ty.is_empty()));
    }
}
