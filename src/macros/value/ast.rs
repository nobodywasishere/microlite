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
        let generic = match (class, name, args) {
            (_, _, []) => true,
            (
                "ClassDef" | "ModuleDef" | "EnumDef" | "AnnotationDef" | "LibDef"
                | "CStructOrUnionDef",
                "name",
                [Bool(value)],
            ) => *value,
            ("Arg" | "Def", "annotations" | "annotation", [Type(_)]) => false,
            _ => return None,
        };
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
        let read = |n: Node| Value::syntax(&doc, n);
        let get = |key: &str| field(node, key);
        let optional = |n: Option<Node>| n.map_or(Some(Nop), read);
        let id = |n| Some(Id(key_name(&doc, n)?));
        let values =
            |items: Vec<Node>| Some(Array(items.into_iter().map(read).collect::<Option<_>>()?));
        let named = |kind| children(node).into_iter().find(|n| n.kind() == kind);
        let target = |n: Node| {
            if n.kind() == "identifier" {
                Some(Ast("Var".into(), doc.source(n).into()))
            } else {
                read(n)
            }
        };
        let params = || list(get("params"));
        let body = |n| optional(field(n, "body"));
        let first_arg = || get("arguments")?.named_child(0);
        let call = if class == "Call" && node.kind() == "assign" {
            get("lhs")?
        } else {
            node
        };
        let setter = call != node;
        let receiver =
            || get("receiver").map_or_else(|| Some(Ast("Var".into(), "self".into())), read);
        match (class, name) {
            (
                "ClassDef" | "ModuleDef" | "EnumDef" | "AnnotationDef" | "LibDef"
                | "CStructOrUnionDef",
                "kind",
            ) => Some(Id(node
                .kind()
                .strip_suffix("_def")?
                .trim_start_matches("c_")
                .into())),
            (
                "ClassDef" | "ModuleDef" | "EnumDef" | "AnnotationDef" | "LibDef"
                | "CStructOrUnionDef",
                "name",
            ) => {
                let path = get("name")?;
                read(if !generic && path.kind() == "generic_type" {
                    path.named_child(0)?
                } else {
                    path
                })
            }
            ("ClassDef", "superclass") => optional(get("superclass")),
            ("ClassDef" | "ModuleDef", "type_vars" | "splat_index") => {
                let vars = list(field(get("name")?, "params"));
                if name == "splat_index" {
                    Some(
                        vars.iter()
                            .position(|n| n.kind() == "splat")
                            .map_or(Nil, |i| Int(i as i64)),
                    )
                } else {
                    Some(Array(
                        vars.iter()
                            .map(|&n| Id(doc.source(n).trim_start_matches('*').into()))
                            .collect(),
                    ))
                }
            }
            ("ClassDef" | "Def", "abstract?") => Some(Bool(raw.starts_with("abstract "))),
            ("ClassDef", "struct?") => Some(Bool(node.kind() == "struct_def")),
            ("CStructOrUnionDef", "union?") => Some(Bool(node.kind() == "union_def")),
            ("EnumDef", "base_type") => optional(get("type")),
            (
                "ClassDef" | "ModuleDef" | "EnumDef" | "LibDef" | "AnnotationDef"
                | "CStructOrUnionDef" | "FunDef" | "When" | "Rescue" | "While" | "MacroFor",
                "body",
            ) => body(node),
            ("FunDef" | "ExternalVar", "name") => id(get("name")?),
            ("FunDef" | "ExternalVar", "real_name") => match get("real_name") {
                Some(n) => {
                    let real = key_name(&doc, n)?;
                    Some(if class == "FunDef" && real == doc.source(get("name")?) {
                        Nop
                    } else {
                        Str(real)
                    })
                }
                None => Some(Nop),
            },
            ("FunDef", "variadic?") => {
                Some(Bool(get("params").is_some_and(|p| {
                    p.children(&mut p.walk()).any(|c| c.kind() == "...")
                })))
            }
            ("FunDef", "has_body?") => Some(Bool(root.named_child(0)?.kind() == "fun_def")),
            ("FunDef", "args") => Some(Array(
                params()
                    .into_iter()
                    .map(|n| {
                        if n.kind() == "fun_param" {
                            read(n)
                        } else {
                            Some(Ast("Arg".into(), format!("_ : {}", doc.source(n))))
                        }
                    })
                    .collect::<Option<_>>()?,
            )),
            ("TypeDef" | "Alias", "name") | ("TypeDef" | "Alias" | "ExternalVar", "type") => {
                read(get(name)?)
            }
            ("Include" | "Extend", "name")
            | ("Require", "path")
            | ("Metaclass", "instance")
            | ("OffsetOf", "type") => read(node.named_child(0)?),
            ("OffsetOf", "offset") | ("VisibilityModifier", "exp") => read(node.named_child(1)?),
            ("VisibilityModifier", "visibility") => {
                Some(Symbol(doc.source(get("visibility")?).into()))
            }
            ("ProcPointer", "obj") => get("receiver").map_or(Some(Nil), read),
            ("ProcPointer", "name") => id(get("method")?),
            ("ProcPointer", "args") => values(params()),
            ("ProcLiteral", "body") => body(get("block")?),
            ("ProcNotation", "inputs") => values(
                children(node)
                    .into_iter()
                    .filter(|&n| Some(n) != get("return"))
                    .collect(),
            ),
            ("ProcNotation", "output") => get("return").map_or(Some(Nil), read),
            ("TypeOf", "args") => values(children(node)),
            ("Cast" | "NilableCast" | "ReadInstanceVar", "obj")
            | ("IsA" | "RespondsTo", "receiver") => receiver(),
            ("IsA", "arg") if doc.source(get("method")?) == "nil?" => {
                Some(Ast("Path".into(), "::Nil".into()))
            }
            ("IsA", "arg") | ("Cast" | "NilableCast", "to") => read(first_arg()?),
            ("RespondsTo", "name") => Some(Str(read(first_arg()?)?.id()?)),
            ("ReadInstanceVar", "name") => id(get("method")?),
            ("MacroExpression", "output?") => Some(Bool(node.kind() == "macro_expression")),
            ("MacroExpression", "exp") => optional(node.named_child(0)),
            ("MacroIf", "is_unless?") => Some(Bool(node.kind() == "macro_unless")),
            ("MacroIf", "cond") if node.kind() == "macro_begin" => Some(Bool(true)),
            ("MacroIf", "then") if node.kind() == "macro_begin" => body(node),
            ("MacroFor", "vars") => Some(Array(
                node.children_by_field_name("var", &mut node.walk())
                    .map(target)
                    .collect::<Option<_>>()?,
            )),
            ("MacroFor", "exp") => read(get("cond")?),
            ("MacroVar", "name") => {
                Some(Id(doc.source(get("name")?).trim_start_matches('%').into()))
            }
            ("MacroVar", "expressions") => values(children(node).into_iter().skip(1).collect()),
            ("Def" | "Macro", "double_splat" | "block_arg") => {
                optional(params().into_iter().find(|p| {
                    p.kind()
                        == if name == "double_splat" {
                            "double_splat_param"
                        } else {
                            "block_param"
                        }
                }))
            }
            ("Def" | "Macro", "visibility") => Some(Symbol("public".into())),
            ("Def", "receiver") => optional(get("class")),
            ("Def" | "FunDef" | "ProcLiteral", "return_type") => optional(get("type")),
            ("Def", "accepts_block?") => Some(Bool(children(node).into_iter().any(accepts_block))),
            ("Def", "free_vars") => Some(Array(
                list(get("forall"))
                    .into_iter()
                    .map(id)
                    .collect::<Option<_>>()?,
            )),
            ("Def" | "Arg", "annotation" | "annotations") => {
                let mut all = Vec::new();
                for a in children(node)
                    .into_iter()
                    .filter(|n| n.kind() == "annotation")
                {
                    let path = doc.source(a.named_child(0)?);
                    if args.is_empty()
                        || matches!(args, [Type(t)] if t.trim_start_matches("::")==path.trim_start_matches("::"))
                    {
                        all.push(read(a)?);
                    }
                }
                Some(if name == "annotation" {
                    all.pop().unwrap_or(Nil)
                } else {
                    Array(all)
                })
            }
            ("Return" | "Break" | "Next", "exp") => {
                let mut args = list(named("argument_list"));
                match args.len() {
                    0 => Some(Nop),
                    1 => read(args.pop()?),
                    _ => Some(Tuple(args.into_iter().map(read).collect::<Option<_>>()?)),
                }
            }
            ("Yield", "scope") => optional(get("with")),
            ("Yield", "expressions") => values(list(named("argument_list"))),
            ("While", "cond") if node.kind() == "until" => Some(Ast(
                "Not".into(),
                format!("!({})", doc.source(get("cond")?)),
            )),
            ("While" | "Case", "cond") => optional(get("cond")),
            ("Case" | "Select", "whens") => values(
                children(node)
                    .into_iter()
                    .filter(|n| matches!(n.kind(), "when" | "in"))
                    .collect(),
            ),
            ("Case" | "Select" | "ExceptionHandler", "else") => {
                optional(named("else").and_then(|n| field(n, "body")))
            }
            ("When", "conds") => values(
                node.children_by_field_name("cond", &mut node.walk())
                    .collect(),
            ),
            ("Case" | "When", "exhaustive?") => {
                Some(Bool(node.kind() == "in" || named("in").is_some()))
            }
            ("ExceptionHandler", "body") if node.kind().starts_with("modifier_") => {
                read(node.named_child(0)?)
            }
            ("ExceptionHandler", "body") => body(node),
            ("ExceptionHandler", "rescues") if node.kind() == "modifier_rescue" => {
                Some(Array(vec![Ast(
                    "Rescue".into(),
                    format!("rescue\n{}", doc.source(get("rescue")?)),
                )]))
            }
            ("ExceptionHandler", "rescues") => {
                let rescues: Vec<_> = node
                    .children_by_field_name("rescue", &mut node.walk())
                    .collect();
                if rescues.is_empty() {
                    Some(Nil)
                } else {
                    values(rescues)
                }
            }
            ("ExceptionHandler", "ensure") if node.kind() == "modifier_ensure" => {
                optional(get("ensure"))
            }
            ("ExceptionHandler", "ensure") => {
                optional(get("ensure").and_then(|n| field(n, "body")))
            }
            ("Rescue", "types") => match get("type") {
                Some(t) if t.kind() == "union_type" => values(children(t)),
                Some(t) => Some(Array(vec![read(t)?])),
                None => Some(Nil),
            },
            ("Rescue", "name") => get("variable").map_or(Some(Nop), id),
            ("If" | "MacroIf", "cond" | "then" | "else") => {
                let arm = if matches!(node.kind(), "unless" | "modifier_unless" | "macro_unless") {
                    match name {
                        "then" => "else",
                        "else" => "then",
                        _ => name,
                    }
                } else {
                    name
                };
                match get(arm) {
                    Some(n) if matches!(n.kind(), "else" | "macro_else") => body(n),
                    Some(n) if n.kind() == "elsif" => Some(Ast(
                        "If".into(),
                        format!("if{}\nend", doc.source(n).strip_prefix("elsif")?),
                    )),
                    Some(n) if n.kind() == "macro_elsif" => Some(Ast(
                        "MacroIf".into(),
                        format!("{}{{% end %}}", doc.source(n).replacen("elsif", "if", 1)),
                    )),
                    branch => optional(branch),
                }
            }
            ("Asm", "text") | ("AsmOperand", "constraint") => read(get(name)?),
            ("Asm", "inputs" | "outputs" | "clobbers") => values(list(get(name))),
            ("Asm", "volatile?" | "alignstack?" | "intel?" | "can_throw?") => {
                let option = if name == "can_throw?" {
                    "unwind"
                } else {
                    name.strip_suffix('?')?
                };
                Some(Bool(
                    list(get("options"))
                        .iter()
                        .any(|&n| doc.source(n).trim_matches('"') == option),
                ))
            }
            ("AsmOperand", "exp") => read(get("expression")?),
            ("RegexLiteral", "source") => {
                let mut text = String::new();
                for n in children(node) {
                    match n.kind() {
                        "regex_modifier" => (),
                        "interpolation" => {
                            return Some(Ast("StringInterpolation".into(), raw.into()));
                        }
                        _ => text.push_str(doc.source(n)),
                    }
                }
                Some(Str(text))
            }
            ("StringInterpolation", "expressions") => {
                let mut parts = Vec::new();
                let strings = if node.kind() == "chained_string" {
                    children(node)
                } else {
                    vec![node]
                };
                for string in strings {
                    for part in children(string) {
                        parts.push(match part.kind() {
                            "literal_content" => Str(doc.source(part).into()),
                            "escape_sequence" => Str(escape(doc.source(part))?.into()),
                            "interpolation" => read(part.named_child(0)?)?,
                            "regex_modifier" => continue,
                            _ => return None,
                        });
                    }
                }
                Some(Array(parts))
            }
            ("Call", "name") if setter => {
                if call.kind() == "index_call" {
                    Some(Id("[]=".into()))
                } else {
                    Some(Id(format!("{}=", doc.source(field(call, "method")?))))
                }
            }
            ("Call", "receiver")
                if node.kind() == "implicit_object_call" && get("receiver").is_none() =>
            {
                Some(Ast("ImplicitObj".into(), String::new()))
            }
            ("Call", "name") => match node.kind() {
                "index_call" => Some(Id(if raw.ends_with('?') { "[]?" } else { "[]" }.into())),
                "identifier" => id(node),
                _ => Some(Id(doc
                    .source(get("method")?)
                    .trim_start_matches('.')
                    .into())),
            },
            ("Call", "global?") => Some(Bool(
                raw.starts_with("::") && field(call, "receiver").is_none(),
            )),
            ("Call", "block") if get("block").is_none() => {
                let shorthand = list(get("arguments"))
                    .into_iter()
                    .find(|n| n.kind() == "block_argument")
                    .and_then(|n| n.named_child(0))
                    .filter(|n| n.kind() == "implicit_object_call");
                Some(shorthand.map_or(Nop, |n| {
                    Ast(
                        "Block".into(),
                        format!("{{ |__arg0| __arg0{} }}", doc.source(n)),
                    )
                }))
            }
            ("Call", "receiver" | "block") => optional(field(call, name)),
            ("Call", "args" | "named_args" | "block_arg") => {
                let mut args = list(field(call, "arguments"));
                if setter && name == "args" {
                    args.push(get("rhs")?);
                }
                if name == "block_arg" {
                    return optional(
                        args.iter()
                            .find(|n| n.kind() == "block_argument")
                            .and_then(|n| n.named_child(0))
                            .filter(|n| n.kind() != "implicit_object_call"),
                    );
                }
                args.retain(|n| {
                    n.kind() != "block_argument"
                        && (n.kind() == "named_expr") == (name == "named_args")
                });
                if name == "named_args" && args.is_empty() {
                    Some(Nop)
                } else if matches!(self, GeneratedCall(..)) {
                    Some(Array(
                        args.into_iter()
                            .map(|arg| {
                                let text = doc.source(arg).to_owned();
                                if name == "args" {
                                    Id(text)
                                } else {
                                    GeneratedNamed(text)
                                }
                            })
                            .collect(),
                    ))
                } else {
                    values(args)
                }
            }
            ("NamedArgument", "name") => id(get("name")?),
            ("NamedArgument", "value") if matches!(self, GeneratedNamed(_)) => {
                id(node.named_child(1)?)
            }
            ("NamedArgument", "value") => read(node.named_child(1)?),
            ("UninitializedVar", "type") => read(get("rhs")?.named_child(0)?),
            ("UninitializedVar" | "TypeDeclaration", "var") => {
                let var = get("var").or_else(|| get("lhs"))?;
                if var.kind() == "identifier" {
                    id(var)
                } else {
                    read(var)
                }
            }
            ("Block" | "Def", "body") if get("rescue").is_some() || get("ensure").is_some() => {
                let start = get("body")
                    .or_else(|| get("rescue"))
                    .or_else(|| get("ensure"))?
                    .start_byte();
                Some(Ast(
                    "ExceptionHandler".into(),
                    format!("begin\n{}", &doc.text[start..node.end_byte()]),
                ))
            }
            ("Macro", "body") => {
                // With parentheses the grammar includes the signature's
                // line break in the first literal. Crystal consumes it.
                let mut value = optional(get("body"))?;
                if let Ast(_, text) = &mut value
                    && get("name").is_some_and(|n| doc.text[n.end_byte()..].starts_with('('))
                    && let Some(body) = text
                        .strip_prefix("\r\n")
                        .or_else(|| text.strip_prefix('\n'))
                {
                    *text = body.to_owned();
                }
                Some(value)
            }
            ("TypeDeclaration", "type" | "value")
            | ("RangeLiteral", "begin" | "end")
            | ("Block" | "Def", "body") => optional(get(name)),
            ("MultiAssign", "targets") => Some(Array(
                node.children_by_field_name("lhs", &mut node.walk())
                    .map(target)
                    .collect::<Option<_>>()?,
            )),
            ("MultiAssign", "values") => values(
                node.children_by_field_name("rhs", &mut node.walk())
                    .collect(),
            ),
            ("Assign", "value") => read(get("rhs")?),
            ("Assign", "target") => target(get("lhs")?),
            ("Block", "args") => Some(Array(
                list(get("params"))
                    .into_iter()
                    .map(|n| id(n.child_by_field_name("name")?))
                    .collect::<Option<_>>()?,
            )),
            ("Block" | "Def" | "Macro", "splat_index") => Some(
                list(get("params"))
                    .iter()
                    .position(|n| n.kind() == "splat_param")
                    .map_or(Nil, |i| Int(i as i64)),
            ),
            ("Expressions", "expressions") => values(children(node)),
            ("Def" | "Macro" | "ProcLiteral", "args") => values(
                list(get("params"))
                    .into_iter()
                    .filter(|n| matches!(n.kind(), "param" | "splat_param"))
                    .collect(),
            ),
            ("Def" | "Macro", "name") => id(get("name")?),
            ("Arg", "name" | "internal_name") => {
                let param = if name == "name" {
                    get("extern_name").or_else(|| get("name"))
                } else {
                    get("name")
                };
                Some(Id(param
                    .map_or("", |n| doc.source(n))
                    .trim_start_matches('@')
                    .into()))
            }
            ("Arg", "default_value") => optional(get("default")),
            ("Arg", "restriction") => optional(get("type")),
            ("Generic", "name") => match node.kind() {
                "pointer_type" => Some(Ast("Path".into(), "::Pointer".into())),
                "static_array_type" => Some(Ast("Path".into(), "::StaticArray".into())),
                "tuple_type" => Some(Ast("Path".into(), "::Tuple".into())),
                "named_tuple_type" => Some(Ast("Path".into(), "::NamedTuple".into())),
                _ => read(node.named_child(0)?),
            },
            ("Generic", "type_vars" | "named_args") => {
                let args = children(get("params").unwrap_or(node));
                if name == "type_vars" {
                    values(
                        args.into_iter()
                            .filter(|a| a.kind() != "named_type")
                            .collect(),
                    )
                } else {
                    let mut named = Vec::new();
                    for arg in args.iter().filter(|a| a.kind() == "named_type") {
                        named.push((id(arg.named_child(0)?)?, read(arg.named_child(1)?)?));
                    }
                    Some(if named.is_empty() {
                        Nil
                    } else {
                        Pairs(named, true)
                    })
                }
            }
            ("Union", "types") => {
                let mut types = children(node)
                    .into_iter()
                    .map(read)
                    .collect::<Option<Vec<_>>>()?;
                if matches!(node.kind(), "nilable_type" | "nilable_constant") {
                    types.push(Ast("Path".into(), "::Nil".into()));
                }
                Some(Array(types))
            }
            ("And" | "Or", "left") => read(node.named_child(0)?),
            ("And" | "Or", "right") => read(node.named_child(2)?),
            (_, "exp") if self.is_a("UnaryExpression") => read(
                children(node)
                    .into_iter()
                    .find(|n| n.kind() != "operator")?,
            ),
            ("RegexLiteral", "options") => {
                let opts = children(node)
                    .into_iter()
                    .find(|n| n.kind() == "regex_modifier")
                    .map_or("", |n| doc.source(n));
                Some(Array(
                    ['i', 'm', 'x']
                        .into_iter()
                        .filter(|c| opts.contains(*c))
                        .map(|c| Symbol(c.into()))
                        .collect(),
                ))
            }
            _ => None,
        }
    }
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
