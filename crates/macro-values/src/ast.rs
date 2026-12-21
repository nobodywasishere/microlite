//! Projection of captured Crystal syntax into macro AST values.
use super::*;

pub(super) fn kind(doc: &Document, node: Node) -> Option<&'static str> {
    Some(match node.kind() {
        "identifier" if is_local(doc, node) => "Var",
        "identifier" | "index_call" | "assign_call" => "Call",
        "call" | "implicit_object_call" => {
            match node.child_by_field_name("method").map(|n| doc.source(n)) {
                Some("is_a?" | "nil?") => "IsA",
                Some("as") => "Cast",
                Some("as?") => "NilableCast",
                Some("responds_to?") => "RespondsTo",
                Some(m) if m.starts_with('@') => "ReadInstanceVar",
                _ => "Call",
            }
        }
        "self"
            if node.parent().is_some_and(|p| {
                p.children_by_field_name("type", &mut p.walk())
                    .any(|c| c == node)
            }) =>
        {
            "Self"
        }
        "self" => "Var",
        "instance_var" => "InstanceVar",
        "class_var" => "ClassVar",
        "special_variable" => "Global",
        "constant" => "Path",
        "type_declaration" | "c_struct_fields" | "union_fields" => "TypeDeclaration",
        "const_assign" => "Assign",
        "assign" => {
            let lhs = node.child_by_field_name("lhs")?;
            if node
                .children_by_field_name("lhs", &mut node.walk())
                .nth(1)
                .is_some()
                || node
                    .children_by_field_name("rhs", &mut node.walk())
                    .nth(1)
                    .is_some()
            {
                "MultiAssign"
            } else if node.child_by_field_name("rhs")?.kind() == "uninitialized_var" {
                "UninitializedVar"
            } else if matches!(lhs.kind(), "assign_call" | "index_call") {
                "Call"
            } else {
                "Assign"
            }
        }
        "generic_type"
        | "generic_instance_type"
        | "tuple_type"
        | "named_tuple_type"
        | "pointer_type"
        | "static_array_type" => "Generic",
        "class_type" => "Metaclass",
        "proc_type" => "ProcNotation",
        "proc" => "ProcLiteral",
        "method_proc" => "ProcPointer",
        "typeof" => "TypeOf",
        "underscore" => "Underscore",
        "union_type" | "nilable_type" | "nilable_constant" => "Union",
        "range" => "RangeLiteral",
        "named_expr" => "NamedArgument",
        "splat" | "splat_type" => "Splat",
        "double_splat" | "double_splat_type" => "DoubleSplat",
        "macro_expression" | "macro_statement" => "MacroExpression",
        "macro_content" => "MacroLiteral",
        "macro_var" => "MacroVar",
        "macro_if" | "macro_unless" | "macro_elsif" | "macro_begin" => "MacroIf",
        "macro_for" => "MacroFor",
        "method_def" | "abstract_method_def" => "Def",
        "macro_def" => "Macro",
        "param" | "block_param" | "splat_param" | "double_splat_param" | "fun_param" => "Arg",
        "class_def" | "struct_def" => "ClassDef",
        "module_def" => "ModuleDef",
        "enum_def" => "EnumDef",
        "lib_def" => "LibDef",
        "c_struct_def" | "union_def" => "CStructOrUnionDef",
        "fun_def" => "FunDef",
        "type_def" => "TypeDef",
        "global_var" => "ExternalVar",
        "annotation" => "Annotation",
        "annotation_def" => "AnnotationDef",
        "block" => "Block",
        "if" | "elsif" | "unless" | "conditional" | "modifier_if" | "modifier_unless" => "If",
        "case" => "Case",
        "select" => "Select",
        "when" | "in" => "When",
        "while" | "until" => "While",
        "begin" | "modifier_rescue" | "modifier_ensure" => "ExceptionHandler",
        "rescue" => "Rescue",
        "and" => "And",
        "or" => "Or",
        "not" => "Not",
        "pointerof" => "PointerOf",
        "sizeof" => "SizeOf",
        "instance_sizeof" => "InstanceSizeOf",
        "alignof" => "AlignOf",
        "instance_alignof" => "InstanceAlignOf",
        "offsetof" => "OffsetOf",
        "out" => "Out",
        "macro_verbatim" => "MacroVerbatim",
        "return" => "Return",
        "break" => "Break",
        "next" => "Next",
        "yield" => "Yield",
        "include" => "Include",
        "extend" => "Extend",
        "alias" => "Alias",
        "require" => "Require",
        "visibility_modifier" => "VisibilityModifier",
        "asm" => "Asm",
        "asm_operand" => "AsmOperand",
        "pseudo_constant" => "MagicConstant",
        _ => return None,
    })
}

fn children(n: Node<'_>) -> Vec<Node<'_>> {
    n.named_children(&mut n.walk())
        .filter(|c| !c.is_extra())
        .collect()
}

fn list(n: Option<Node<'_>>) -> Vec<Node<'_>> {
    n.map_or_else(Vec::new, children)
}

fn field<'a>(node: Node<'a>, name: &str) -> Option<Node<'a>> {
    // Some fields also contain an anonymous delimiter.
    node.children_by_field_name(name, &mut node.walk())
        .find(Node::is_named)
}

fn accepts_block(n: Node) -> bool {
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "yield" | "block_param" => return true,
            "method_def" | "macro_def" => continue,
            _ => stack.extend(children(n)),
        }
    }
    false
}

fn source(class: &str, raw: &str) -> String {
    match class {
        "NamedArgument" | "TypeDeclaration" | "Splat" | "DoubleSplat" | "Out" => {
            format!("f({raw})")
        }
        "Arg" => format!("def f({raw}); end"),
        "Block" => format!("f {raw}"),
        "Generic" | "Union" | "ProcNotation" | "Metaclass" => format!("v : {raw}"),
        "When" => format!("case subject\n{raw}\nend"),
        "Rescue" => format!("begin\n{raw}\nend"),
        "AsmOperand" => format!("asm(\"\" : {raw})"),
        "TypeDef" | "ExternalVar" | "CStructOrUnionDef" | "LibBody" => format!("lib C\n{raw}\nend"),
        "FunDef" if !raw.ends_with("end") => format!("lib C\n{raw}\nend"),
        "MacroBody" if raw.ends_with('\n') => format!("macro f\n{raw}end"),
        "MacroVar" | "MacroBody" => format!("macro f\n{raw}\nend"),
        "Call" if raw.starts_with('.') => format!("f(&{raw})"),
        _ => raw.into(),
    }
}

fn select_node<'a>(root: Node<'a>, class: &str, raw: &str) -> Option<Node<'a>> {
    let first = children(root).into_iter().next()?;
    match class {
        "NamedArgument" | "TypeDeclaration" | "Splat" | "DoubleSplat" | "Out" => {
            field(first, "arguments")?.named_child(0)
        }
        "Arg" => field(first, "params")?.named_child(0),
        "Block" => field(first, "block"),
        "Generic" | "Union" | "ProcNotation" | "Metaclass" => field(first, "type"),
        "When" => first.named_child(1),
        "Rescue" => field(first, "rescue"),
        "AsmOperand" => field(first, "outputs")?.named_child(0),
        "TypeDef" | "ExternalVar" | "CStructOrUnionDef" | "FunDef" if first.kind() == "lib_def" => {
            field(first, "body")?.named_child(0)
        }
        "MacroVar" => children(field(first, "body")?)
            .into_iter()
            .find(|n| n.kind() == "macro_var"),
        "LibBody" | "MacroBody" => field(first, "body"),
        "Expressions" => Some(root),
        "Call" if raw.starts_with('.') => field(first, "arguments")?.named_child(0)?.named_child(0),
        _ => Some(first),
    }
}

impl Value {
    // Syntax arguments stay as source while binding. Parse a fragment only
    // when a macro asks for its children, in the smallest valid context.
    pub(super) fn property(
        &self,
        class: &str,
        raw: &str,
        name: &str,
        args: &[Value],
    ) -> Option<Self> {
        match (class, name, args) {
            (_, _, []) => (),
            (
                "ClassDef" | "ModuleDef" | "EnumDef" | "AnnotationDef" | "LibDef"
                | "CStructOrUnionDef",
                "name",
                [Bool(_)],
            ) => (),
            ("Arg" | "Def", "annotations" | "annotation", [Type(_)]) => (),
            _ => return None,
        }
        match (class, name) {
            ("InstanceVar" | "ClassVar" | "Global", "name") | ("MacroLiteral", "value") => {
                return Some(Id(raw.into()));
            }
            ("Primitive", "name") => return Some(Symbol(raw.into())),
            ("Path", "names") => {
                return Some(Array(
                    raw.trim_start_matches("::")
                        .split("::")
                        .map(|s| Id(s.into()))
                        .collect(),
                ));
            }
            ("Path", "global" | "global?") => {
                return Some(Bool(raw.starts_with("::")));
            }
            ("Path" | "Generic", "types") => return Some(Array(vec![self.clone()])),
            ("CharLiteral", "ord") => return Some(Int(character(raw)? as i64)),
            ("RangeLiteral", "excludes_end?") => return Some(Bool(range_parts(raw)?.2)),
            ("RangeLiteral", "to_a") => return range_items(raw),
            ("ProcPointer", "global?") => {
                return Some(Bool(raw.strip_prefix("->")?.trim_start().starts_with("::")));
            }
            _ => (),
        }
        let project = operation(self, class, name)?;
        let context = match self {
            Ast(c, _) => c.as_str(),
            _ => class,
        };
        let doc = Document::new(&mut crate::parser(), source(context, raw), 0);
        let root = doc.tree.root_node();
        if root.has_error() || !doc.recovered_dots.is_empty() {
            return None;
        }
        let node = select_node(root, context, raw)?;
        let call = if class == "Call" && node.kind() == "assign" {
            field(node, "lhs")?
        } else {
            node
        };
        project(&Projection {
            call,
            value: self,
            class,
            name,
            args,
            raw,
            doc: &doc,
            node,
        })
    }
}

struct Projection<'a> {
    value: &'a Value,
    class: &'a str,
    name: &'a str,
    args: &'a [Value],
    raw: &'a str,
    doc: &'a Document,
    node: Node<'a>,
    // Setter properties look at the call on the left of the assignment.
    call: Node<'a>,
}

impl<'a> Projection<'a> {
    fn get(&self, key: &str) -> Option<Node<'a>> {
        field(self.node, key)
    }

    fn read(&self, node: Node) -> Option<Value> {
        Value::syntax(self.doc, node)
    }

    fn optional(&self, node: Option<Node>) -> Option<Value> {
        node.map_or(Some(Nop), |n| self.read(n))
    }

    fn id(&self, node: Node) -> Option<Value> {
        Some(Id(key_name(self.doc, node)?))
    }

    fn values(&self, items: Vec<Node>) -> Option<Value> {
        Some(Array(
            items
                .into_iter()
                .map(|n| self.read(n))
                .collect::<Option<_>>()?,
        ))
    }

    fn named(&self, kind: &str) -> Option<Node<'a>> {
        children(self.node).into_iter().find(|n| n.kind() == kind)
    }

    fn target(&self, n: Node) -> Option<Value> {
        if n.kind() == "identifier" {
            Some(Ast("Var".into(), self.doc.source(n).into()))
        } else {
            self.read(n)
        }
    }

    fn params(&self) -> Vec<Node<'a>> {
        list(self.get("params"))
    }

    fn body(&self, n: Node) -> Option<Value> {
        self.optional(field(n, "body"))
    }

    fn first_arg(&self) -> Option<Node<'a>> {
        self.get("arguments")?.named_child(0)
    }
}

mod calls;
mod control;
mod declarations;
mod expressions;

type Operation = fn(&Projection) -> Option<Value>;

// The pair is the dispatch key. Reject unsupported operations before parsing
// a captured fragment, and share one syntax tree across the selected handler.
fn operation(value: &Value, class: &str, name: &str) -> Option<Operation> {
    Some(match (class, name) {
        (
            "ClassDef" | "ModuleDef" | "EnumDef" | "AnnotationDef" | "LibDef" | "CStructOrUnionDef",
            "kind",
        ) => declarations::definition_kind,
        (
            "ClassDef" | "ModuleDef" | "EnumDef" | "AnnotationDef" | "LibDef" | "CStructOrUnionDef",
            "name",
        ) => declarations::definition_name,
        ("ClassDef", "superclass") => |p| p.optional(p.get("superclass")),
        ("ClassDef" | "ModuleDef", "type_vars" | "splat_index") => declarations::type_variables,
        ("ClassDef" | "Def", "abstract?") => {
            |p| Some(Bool(microlite_syntax::is_abstract_declaration(p.node)))
        }
        ("ClassDef", "struct?") => |p| Some(Bool(p.node.kind() == "struct_def")),
        ("CStructOrUnionDef", "union?") => |p| Some(Bool(p.node.kind() == "union_def")),
        ("EnumDef", "base_type") => |p| p.optional(p.get("type")),
        (
            "ClassDef" | "ModuleDef" | "EnumDef" | "LibDef" | "AnnotationDef" | "CStructOrUnionDef"
            | "FunDef" | "When" | "Rescue" | "While" | "MacroFor",
            "body",
        ) => |p| p.body(p.node),
        ("FunDef" | "ExternalVar", "name") => |p| p.id(p.get("name")?),
        ("FunDef" | "ExternalVar", "real_name") => declarations::real_name,
        ("FunDef", "variadic?") => declarations::variadic,
        ("FunDef", "has_body?") => |p| {
            Some(Bool(
                p.doc.tree.root_node().named_child(0)?.kind() == "fun_def",
            ))
        },
        ("FunDef", "args") => declarations::foreign_arguments,
        ("TypeDef" | "Alias", "name") | ("TypeDef" | "Alias" | "ExternalVar", "type") => {
            |p| p.read(p.get(p.name)?)
        }
        ("Include" | "Extend", "name")
        | ("Require", "path")
        | ("Metaclass", "instance")
        | ("OffsetOf", "type") => |p| p.read(p.node.named_child(0)?),
        ("OffsetOf", "offset") | ("VisibilityModifier", "exp") => {
            |p| p.read(p.node.named_child(1)?)
        }
        ("VisibilityModifier", "visibility") => {
            |p| Some(Symbol(p.doc.source(p.get("visibility")?).into()))
        }
        ("ProcPointer", "obj") => |p| p.get("receiver").map_or(Some(Nil), |n| p.read(n)),
        ("ProcPointer", "name") => |p| p.id(p.get("method")?),
        ("ProcPointer", "args") => |p| p.values(p.params()),
        ("ProcLiteral", "body") => |p| p.body(p.get("block")?),
        ("ProcNotation", "inputs") => expressions::inputs,
        ("ProcNotation", "output") => |p| p.get("return").map_or(Some(Nil), |n| p.read(n)),
        ("TypeOf", "args") => |p| p.values(children(p.node)),
        ("Cast" | "NilableCast" | "ReadInstanceVar", "obj")
        | ("IsA" | "RespondsTo", "receiver") => calls::receiver_or_self,
        ("IsA", "arg") => calls::is_a,
        ("Cast" | "NilableCast", "to") => |p| p.read(p.first_arg()?),
        ("RespondsTo", "name") => |p| Some(Str(p.read(p.first_arg()?)?.id()?)),
        ("ReadInstanceVar", "name") => |p| p.id(p.get("method")?),
        ("MacroExpression", "output?") => |p| Some(Bool(p.node.kind() == "macro_expression")),
        ("MacroExpression", "exp") => |p| p.optional(p.node.named_child(0)),
        ("MacroIf", "is_unless?") => |p| Some(Bool(p.node.kind() == "macro_unless")),
        ("MacroFor", "vars") => control::variables,
        ("MacroFor", "exp") => |p| p.read(p.get("cond")?),
        ("MacroVar", "name") => |p| {
            Some(Id(p
                .doc
                .source(p.get("name")?)
                .trim_start_matches('%')
                .into()))
        },
        ("MacroVar", "expressions") => |p| p.values(children(p.node).into_iter().skip(1).collect()),
        ("Def" | "Macro", "double_splat" | "block_arg") => declarations::special_argument,
        ("Def" | "Macro", "visibility") => |_| Some(Symbol("public".into())),
        ("Def", "receiver") => |p| p.optional(p.get("class")),
        ("Def" | "FunDef" | "ProcLiteral", "return_type") => |p| p.optional(p.get("type")),
        ("Def", "accepts_block?") => {
            |p| Some(Bool(children(p.node).into_iter().any(accepts_block)))
        }
        ("Def", "free_vars") => declarations::free_vars,
        ("Def" | "Arg", "annotation" | "annotations") => declarations::annotations,
        ("Return" | "Break" | "Next", "exp") => control::return_value,
        ("Yield", "scope") => |p| p.optional(p.get("with")),
        ("Yield", "expressions") => |p| p.values(list(p.named("argument_list"))),
        ("While", "cond") => control::condition,
        ("Case", "cond") => |p| p.optional(p.get("cond")),
        ("Case" | "Select", "whens") => control::branches,
        ("Case" | "Select" | "ExceptionHandler", "else") => {
            |p| p.optional(p.named("else").and_then(|n| field(n, "body")))
        }
        ("When", "conds") => |p| {
            p.values(
                p.node
                    .children_by_field_name("cond", &mut p.node.walk())
                    .collect(),
            )
        },
        ("Case" | "When", "exhaustive?") => {
            |p| Some(Bool(p.node.kind() == "in" || p.named("in").is_some()))
        }
        ("ExceptionHandler", "body") => control::exception_body,
        ("ExceptionHandler", "rescues") => control::rescues,
        ("ExceptionHandler", "ensure") => control::ensure,
        ("Rescue", "types") => control::rescue_types,
        ("Rescue", "name") => |p| p.get("variable").map_or(Some(Nop), |n| p.id(n)),
        ("If" | "MacroIf", "cond" | "then" | "else") => control::branch,
        ("Asm", "text") | ("AsmOperand", "constraint") => |p| p.read(p.get(p.name)?),
        ("Asm", "inputs" | "outputs" | "clobbers") => |p| p.values(list(p.get(p.name))),
        ("Asm", "volatile?" | "alignstack?" | "intel?" | "can_throw?") => {
            expressions::assembly_option
        }
        ("AsmOperand", "exp") => |p| p.read(p.get("expression")?),
        ("RegexLiteral", "source") => expressions::regex_source,
        ("StringInterpolation", "expressions") => expressions::interpolations,
        ("Call", "receiver") => calls::receiver,
        ("Call", "name") => calls::name,
        ("Call", "global?") => |p| {
            Some(Bool(
                p.raw.starts_with("::") && field(p.call, "receiver").is_none(),
            ))
        },
        ("Call", "block") => calls::block,
        ("Call", "args" | "named_args" | "block_arg") => calls::arguments,
        ("NamedArgument", "name") => |p| p.id(p.get("name")?),
        ("NamedArgument", "value") => calls::named_value,
        ("UninitializedVar", "type") => |p| p.read(p.get("rhs")?.named_child(0)?),
        ("UninitializedVar" | "TypeDeclaration", "var") => expressions::variable,
        ("Block" | "Def", "body") => declarations::body,
        ("Macro", "body") => declarations::macro_body,
        ("TypeDeclaration", "type" | "value") | ("RangeLiteral", "begin" | "end") => {
            |p| p.optional(p.get(p.name))
        }
        ("MultiAssign", "targets") => expressions::targets,
        ("MultiAssign", "values") => expressions::values,
        ("Assign", "value") => |p| p.read(p.get("rhs")?),
        ("Assign", "target") => |p| p.target(p.get("lhs")?),
        ("Block", "args") => declarations::block_arguments,
        ("Block" | "Def" | "Macro", "splat_index") => declarations::splat_index,
        ("Expressions", "expressions") => |p| p.values(children(p.node)),
        ("Def" | "Macro" | "ProcLiteral", "args") => declarations::arguments,
        ("Def" | "Macro", "name") => |p| p.id(p.get("name")?),
        ("Arg", "name" | "internal_name") => declarations::argument_name,
        ("Arg", "default_value") => |p| p.optional(p.get("default")),
        ("Arg", "restriction") => |p| p.optional(p.get("type")),
        ("Generic", "name") => expressions::generic_name,
        ("Generic", "type_vars" | "named_args") => expressions::type_arguments,
        ("Union", "types") => expressions::union_types,
        ("And" | "Or", "left") => |p| p.read(p.node.named_child(0)?),
        ("And" | "Or", "right") => |p| p.read(p.node.named_child(2)?),
        (_, "exp") if value.is_a("UnaryExpression") => expressions::unary,
        ("RegexLiteral", "options") => expressions::regex_options,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // A chain is evaluated exactly as the interpreter would read a
    // captured argument. The source is never executed.
    fn check(source: &str, checks: &[(&str, &str)]) {
        let doc = Document::new(&mut crate::parser(), source.into(), 0);
        let root = doc.tree.root_node();
        assert!(!root.has_error(), "{source}: {}", root.to_sexp());
        let value = Value::syntax(&doc, root.named_child(0).unwrap()).unwrap();
        for (chain, expected) in checks {
            let mut result = value.clone();
            for method in chain.split('.') {
                let next = match method.parse::<i64>() {
                    Ok(i) => result.intrinsic("[]", &[Int(i)]),
                    Err(_) => result.intrinsic(method, &[]),
                };
                result = next
                    .unwrap_or_else(|| panic!("{source}: {chain} failed at {result:?}.{method}"));
            }
            assert_eq!(result.id().as_deref(), Some(*expected), "{source}: {chain}");
        }
    }

    #[test]
    fn operations_check_the_node_kind_and_argument_shape() {
        let class = Ast("ClassDef".into(), "class Box(T); end".into());
        let generic = class.intrinsic("name", &[]).unwrap();
        assert_eq!(generic.id().as_deref(), Some("Box(T)"));
        assert_eq!(class.intrinsic("name", &[Bool(true)]), Some(generic));
        assert_eq!(
            class.intrinsic("name", &[Bool(false)]),
            Some(Ast("Path".into(), "Box".into()))
        );
        assert_eq!(class.intrinsic("name", &[Int(0)]), None);
        assert_eq!(class.intrinsic("name", &[Bool(true), Bool(true)]), None);
        assert_eq!(class.intrinsic("args", &[]), None);

        let call = Ast("Call".into(), "box(1)".into());
        assert_eq!(call.intrinsic("name", &[]), Some(Id("box".into())));
        assert_eq!(call.intrinsic("name", &[Bool(false)]), None);
        assert_eq!(call.intrinsic("type_vars", &[]), None);
        assert_eq!(
            Ast("Call".into(), "box(".into()).intrinsic("args", &[]),
            None
        );
    }

    #[test]
    fn call_projections_preserve_generated_arguments_as_identifiers() {
        let text = "box(1, key: item)";
        let call = Ast("Call".into(), text.into());
        let generated = GeneratedCall(text.into(), 1, 1);
        assert_eq!(call.intrinsic("args", &[]), Some(Array(vec![Int(1)])));
        assert_eq!(
            generated.intrinsic("args", &[]),
            Some(Array(vec![Id("1".into())]))
        );
        let named = GeneratedNamed("key: item".into());
        assert_eq!(
            generated.intrinsic("named_args", &[]),
            Some(Array(vec![named.clone()]))
        );
        assert_eq!(named.intrinsic("name", &[]), Some(Id("key".into())));
        assert_eq!(named.intrinsic("value", &[]), Some(Id("item".into())));
    }

    #[test]
    fn scalar_and_type_syntax() {
        check(
            "::A::B",
            &[("global", "true"), ("global?", "true"), ("names.last", "B")],
        );
        check(
            "x : Foo.class",
            &[("type.class_name", "Metaclass"), ("type.instance", "Foo")],
        );
        check(
            "x : Int32, String -> Float64",
            &[("type.inputs.1", "String"), ("type.output", "Float64")],
        );
        check(
            "x : ->",
            &[
                ("type.inputs.size", "0"),
                ("type.output.class_name", "NilLiteral"),
            ],
        );
        check(
            "typeof(one, two)",
            &[("args.size", "2"), ("args.last.name", "two")],
        );
        check(
            "offsetof(Foo, @x)",
            &[("type", "Foo"), ("offset.name", "@x")],
        );
        check(
            "a = uninitialized Foo",
            &[
                ("class_name", "UninitializedVar"),
                ("type", "Foo"),
                ("var", "a"),
            ],
        );
        check(
            "a, b = 1, 2",
            &[("targets.0.class_name", "Var"), ("values.last", "2")],
        );
        check(
            "a.nil?",
            &[("class_name", "IsA"), ("receiver", "a"), ("arg", "::Nil")],
        );
        check("a.is_a?(Foo)", &[("receiver", "a"), ("arg", "Foo")]);
        check(
            "a.responds_to?(:bee)",
            &[
                ("receiver", "a"),
                ("name", "bee"),
                ("name.class_name", "StringLiteral"),
            ],
        );
        check("a.as(Foo)", &[("obj", "a"), ("to", "Foo")]);
        check("a.as?(Foo)", &[("obj", "a"), ("to", "Foo")]);
        check("a.@x", &[("obj", "a"), ("name", "@x")]);
        check(
            "a[0] = 3",
            &[("name", "[]="), ("args.last", "3"), ("receiver", "a")],
        );
        check(
            "f(&.size)",
            &[
                ("block.args.first", "__arg0"),
                ("block.body.name", "size"),
                ("block_arg.nil?", "true"),
            ],
        );
        check(
            "f(&bar)",
            &[("block.nil?", "true"), ("block_arg.name", "bar")],
        );
        check("::X.foo", &[("global?", "false")]);
        check("::foo", &[("global?", "true")]);
        check("a.b = 3", &[("name", "b="), ("args.0", "3")]);
        check(
            r#""a\nb#{foo}#{bar}c""#,
            &[
                ("expressions.size", "6"),
                ("expressions.1", "\n"),
                ("expressions.3.name", "foo"),
            ],
        );
        check(
            "/abc#{foo}xyz/ix",
            &[("source.expressions.1", "foo"), ("options.last", "x")],
        );
    }

    #[test]
    fn control_flow_and_exceptions() {
        check(
            "return 1, 2",
            &[("exp.class_name", "TupleLiteral"), ("exp.1", "2")],
        );
        check("break", &[("exp.class_name", "Nop")]);
        check("next 3", &[("exp", "3")]);
        check(
            "with foo yield 4, 5",
            &[("scope", "foo"), ("expressions.1", "5")],
        );
        check(
            "while go; tick; end",
            &[("cond", "go"), ("body.name", "tick")],
        );
        check(
            "until go; tick; end",
            &[("cond.class_name", "Not"), ("cond.exp", "go")],
        );
        check(
            "unless ok; a; else; b; end",
            &[("class_name", "If"), ("then", "b"), ("else", "a")],
        );
        check(
            "if x; a; b; elsif y; c; end",
            &[
                ("then.expressions.1", "b"),
                ("else.cond", "y"),
                ("else.then", "c"),
            ],
        );
        check(
            "case x; when 1, 2; a; else; b; end",
            &[
                ("cond", "x"),
                ("whens.first.conds.last", "2"),
                ("whens.first.body", "a"),
                ("else", "b"),
                ("exhaustive?", "false"),
            ],
        );
        check(
            "case x; in A; a; in B; b; end",
            &[
                ("exhaustive?", "true"),
                ("whens.last.exhaustive?", "true"),
                ("else.nil?", "true"),
            ],
        );
        check(
            "select; when ch.receive; a; else; b; end",
            &[("whens.0.conds.0.name", "receive"), ("else", "b")],
        );
        check(
            "begin; x; rescue e : IO::Error | Error; report; rescue; ignore; else; y; ensure; z; end",
            &[
                ("body", "x"),
                ("rescues.0.types.last", "Error"),
                ("rescues.0.name", "e"),
                ("rescues.0.body", "report"),
                ("rescues.1.types.nil?", "true"),
                ("else", "y"),
                ("ensure", "z"),
            ],
        );
        check(
            "def f; foo; rescue; bar; end",
            &[
                ("body.class_name", "ExceptionHandler"),
                ("body.rescues.0.body", "bar"),
            ],
        );
        check("x rescue y", &[("body", "x"), ("rescues.0.body", "y")]);
        check(
            "x ensure y",
            &[("body", "x"), ("rescues.nil?", "true"), ("ensure", "y")],
        );
    }

    #[test]
    fn procedures_and_declarations() {
        check(
            "->(x : Int32) : String { x.to_s }",
            &[
                ("args.0.name", "x"),
                ("return_type", "String"),
                ("body.name", "to_s"),
            ],
        );
        check(
            "-> obj.action(Int32)",
            &[
                ("obj", "obj"),
                ("name", "action"),
                ("args.first", "Int32"),
                ("global?", "false"),
            ],
        );
        check("-> ::action", &[("obj.nil?", "true"), ("global?", "true")]);
        check(
            "private def foo; end",
            &[("visibility", "private"), ("exp.name", "foo")],
        );
        check("abstract\tdef run", &[("abstract?", "true")]);
        check("abstract\tclass Job; end", &[("abstract?", "true")]);
        check(
            "abstract def run(&block : ->)",
            &[
                ("abstract?", "true"),
                ("block_arg.name", "block"),
                ("accepts_block?", "true"),
            ],
        );
        check(
            "def self.f(outside x : T, *items, **opts, &callback : T ->) : T forall T; yield x; end",
            &[
                ("receiver", "self"),
                ("name", "f"),
                ("args.size", "2"),
                ("splat_index", "1"),
                ("args.0.name", "outside"),
                ("args.0.internal_name", "x"),
                ("args.0.restriction", "T"),
                ("args.0.default_value.nil?", "true"),
                ("double_splat.name", "opts"),
                ("block_arg.name", "callback"),
                ("free_vars.0", "T"),
                ("return_type", "T"),
                ("accepts_block?", "true"),
                ("body.expressions.0", "x"),
                ("visibility", "public"),
            ],
        );
        check(
            "def f; yield; end",
            &[("accepts_block?", "true"), ("body.scope.nil?", "true")],
        );
        check(
            "def f; end",
            &[("accepts_block?", "false"), ("body.nil?", "true")],
        );
        check(
            "abstract struct List(T, *U) < Parent(T); include Ok; end",
            &[
                ("kind", "struct"),
                ("struct?", "true"),
                ("abstract?", "true"),
                ("name.name", "List"),
                ("splat_index", "1"),
                ("type_vars.1", "U"),
                ("superclass.name", "Parent"),
                ("body.name", "Ok"),
            ],
        );
        check(
            "module Lib(T); extend Foo; end",
            &[
                ("kind", "module"),
                ("type_vars.first", "T"),
                ("body.name", "Foo"),
            ],
        );
        check(
            "annotation Mark; end",
            &[
                ("kind", "annotation"),
                ("body.nil?", "true"),
                ("name", "Mark"),
            ],
        );
        check(
            "enum Status : UInt8; Ready; end",
            &[("kind", "enum"), ("base_type", "UInt8"), ("body", "Ready")],
        );
        check(
            "alias MyType = Int32",
            &[("name", "MyType"), ("type", "Int32")],
        );
        check(r#"require "./other""#, &[("path", "./other")]);
    }

    #[test]
    fn macro_nodes_remain_syntax() {
        check("{{ foo(x) }}", &[("exp.name", "foo"), ("output?", "true")]);
        check("{% x = 1 %}", &[("exp.value", "1"), ("output?", "false")]);
        check(
            "{% unless yes %}first{% else %}second{% end %}",
            &[
                ("cond", "yes"),
                ("is_unless?", "true"),
                ("then.value", "second"),
                ("else.value", "first"),
            ],
        );
        check(
            "{% begin %}hello{% end %}",
            &[("cond", "true"), ("then.value", "hello")],
        );
        check(
            "{% for k, v in items %}{{k}}{% end %}",
            &[
                ("vars.1", "v"),
                ("vars.0.class_name", "Var"),
                ("exp", "items"),
                ("body.exp", "k"),
            ],
        );
        check(
            "macro f(x, **opts, &b)\n%temp{x}\nend",
            &[
                ("name", "f"),
                ("args.0.name", "x"),
                ("double_splat.name", "opts"),
                ("block_arg.name", "b"),
                ("body.expressions.0.name", "temp"),
                ("body.expressions.0.expressions.0", "x"),
                ("visibility", "public"),
            ],
        );
    }

    #[test]
    fn foreign_code() {
        check(
            "lib System\ntype Word = Int32\nfun open = sys_open(path : UInt8*, ...) : Int32\n$value = sym : Int32\nunion Number\ni : Int32\nend\nend",
            &[
                ("kind", "lib"),
                ("name", "System"),
                ("body.expressions.0.name", "Word"),
                ("body.expressions.0.type", "Int32"),
                ("body.expressions.1.name", "open"),
                ("body.expressions.1.real_name", "sys_open"),
                ("body.expressions.1.variadic?", "true"),
                ("body.expressions.1.args.0.name", "path"),
                ("body.expressions.1.return_type", "Int32"),
                ("body.expressions.1.has_body?", "false"),
                ("body.expressions.2.name", "value"),
                ("body.expressions.2.real_name", "sym"),
                ("body.expressions.2.type", "Int32"),
                ("body.expressions.3.name", "Number"),
                ("body.expressions.3.kind", "union"),
                ("body.expressions.3.union?", "true"),
                ("body.expressions.3.body.type", "Int32"),
            ],
        );
        check(
            "fun main(argc : Int32) : Int32; argc; end",
            &[
                ("has_body?", "true"),
                ("body", "argc"),
                ("variadic?", "false"),
            ],
        );
        check(
            r#"asm("add" : "=r"(result) : "r"(a) : "memory" : "volatile", "alignstack", "intel", "unwind")"#,
            &[
                ("text", "add"),
                ("outputs.first.constraint", "=r"),
                ("inputs.first.exp", "a"),
                ("clobbers.first", "memory"),
                ("volatile?", "true"),
                ("alignstack?", "true"),
                ("intel?", "true"),
                ("can_throw?", "true"),
            ],
        );
    }
}
