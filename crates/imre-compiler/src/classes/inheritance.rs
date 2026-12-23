//! Resolve one concrete layout lineage and infer straight-line constructor fields.

use super::*;
use ruff_text_size::Ranged;

pub(super) fn resolve<'syntax>(
    graph: &SourceGraph,
    nodes: &[(DefinitionId, Cow<'syntax, ast::StmtClassDef>)],
    ids: &HashMap<DefinitionId, usize>,
    exceptions: &exceptions::Declarations,
) -> Result<Vec<Class<'syntax>>, Report> {
    fn build<'syntax>(
        id: usize,
        graph: &SourceGraph,
        nodes: &[(DefinitionId, Cow<'syntax, ast::StmtClassDef>)],
        ids: &HashMap<DefinitionId, usize>,
        exceptions: &exceptions::Declarations,
        layouts: &mut [Option<Class<'syntax>>],
        path: &mut Vec<usize>,
    ) -> Result<(), Report> {
        if layouts[id].is_some() {
            return Ok(());
        }
        let (definition, ref source) = nodes[id];
        let node = source.as_ref();
        let module = &graph.modules[definition.module];
        if path.contains(&id) || path.len() >= 64 {
            return Err(module.diagnostic(node, "cyclic or too deeply nested class lineage"));
        }
        path.push(id);
        let mut base: Option<usize> = None;
        let mut mixin = None;
        let mut leading_mixin = false;
        if let Some(args) = &node.arguments {
            for argument in &args.args {
                if graph.is_protocol_base(definition.module, argument) {
                    return Err(module.diagnostic(
                        argument,
                        "Protocol inheritance is unsupported. Use a concrete base class",
                    ));
                }
                if mapping_base(graph, definition.module, argument)
                    || (args.args.len() == 1
                        && graph
                            .session
                            .builtin_object_base(definition.module, argument))
                {
                    continue;
                }
                match graph.resolve(definition.module, argument) {
                    Some(Binding::Intrinsic(Intrinsic::StrEnum | Intrinsic::StandardEnum))
                        if args.args.len() == 1 && args.keywords.is_empty() => {}
                    Some(Binding::Intrinsic(Intrinsic::Abc)) => {}
                    Some(Binding::Definition(source)) if ids.contains_key(&source) => {
                        if source.module != definition.module
                            && let Some(name) = graph.modules[source.module].python_subclasses()
                        {
                            return Err(module.diagnostic(
                                argument,
                                &format!("unsupported native base ({name})"),
                            ));
                        }
                        if source.module == definition.module
                            && source.statement >= definition.statement
                        {
                            return Err(
                                module.diagnostic(argument, "a base class must already be defined")
                            );
                        }
                        let next = ids[&source];
                        build(next, graph, nodes, ids, exceptions, layouts, path)?;
                        if let Some(first) = base {
                            let parent: &Class = layouts[first].as_ref().unwrap();
                            if parent.bases.contains(&next) {
                                continue;
                            }
                            if args.args.len() == 2 && first != next {
                                let second = layouts[next].as_ref().unwrap();
                                if method_only_mixin(graph, second) {
                                    mixin = Some(next);
                                    continue;
                                }
                                if !second.bases.contains(&first)
                                    && independent_leading_mixin(graph, parent, second)
                                {
                                    base = Some(next);
                                    mixin = Some(first);
                                    leading_mixin = true;
                                    continue;
                                }
                            }
                            return Err(module.diagnostic(
                                argument,
                                "multiple independent base classes are unsupported",
                            ));
                        } else {
                            base = Some(next);
                        }
                    }
                    _ if argument.is_call_expr() => {
                        return Err(module.diagnostic(argument, "computed base classes are unsupported. Name a fixed-layout class directly"));
                    }
                    _ => {
                        let origin = match argument {
                            ast::Expr::Subscript(subscript) => &*subscript.value,
                            other => other,
                        };
                        if graph
                            .session
                            .is_builtin_sequence_class(definition.module, origin)
                            || graph
                                .session
                                .is_collections_storage_base(definition.module, argument)
                            || graph.session.is_known_class(
                                definition.module,
                                argument,
                                ty_python_semantic::types::KnownClass::Super,
                            )
                        {
                            let error = module
                                .diagnostic(argument, "subclassing this built-in type is unsupported. Store it as a field instead");
                            return Err(error);
                        }
                        return Err(module
                            .diagnostic(argument, "the base must be a known fixed-layout class"));
                    }
                }
            }
        }
        let mut class = collect_class(
            graph,
            module,
            definition,
            source,
            [base, mixin].map(|parent| parent.map(|id| (id, layouts[id].as_ref().unwrap()))),
            exceptions,
        )?;
        if leading_mixin {
            // The independent root has no ancestors. It precedes the entire storage lineage.
            class.bases.rotate_right(1);
        }
        if exceptions.layouts.contains(&definition) {
            let index = (exceptions.ids[&definition] - exceptions::FIRST_USER_EXCEPTION) as usize;
            let mro = &exceptions.named[index].ancestors;
            if let Some(field) = class
                .fields
                .iter()
                .find(|field| exceptions::inherited_descriptor(&field.name, mro))
            {
                return Err(module.diagnostic(
                    node,
                    &format!(
                        "a record field cannot store the inherited exception descriptor '{}'",
                        field.name
                    ),
                ));
            }
            if base.is_none() {
                exceptions::install_argument_slot(&mut class, module);
            }
        }
        layouts[id] = Some(class);
        path.pop();
        Ok(())
    }
    let mut layouts: Vec<_> = (0..nodes.len()).map(|_| None).collect();
    let mut path = Vec::new();
    for id in 0..nodes.len() {
        build(id, graph, nodes, ids, exceptions, &mut layouts, &mut path)?;
    }
    Ok(layouts.into_iter().map(Option::unwrap).collect())
}

/// A root mixin supplies ordinary methods without declaring receiver storage.
fn method_only_mixin(graph: &SourceGraph, class: &Class) -> bool {
    let node = &class.node;
    node.decorator_list.is_empty()
        && node.type_params.is_none()
        && node.arguments.as_ref().is_none_or(|args| {
            args.keywords.is_empty()
                && (args.args.is_empty()
                    || matches!(&*args.args, [base]
                if graph.session.builtin_object_base(class.definition.module, base)))
        })
        && node.body.iter().all(|stmt| match stmt {
            ast::Stmt::FunctionDef(f) => !f.name.starts_with("__") && f.decorator_list.is_empty(),
            ast::Stmt::Expr(expr) => matches!(&*expr.value, ast::Expr::StringLiteral(_)),
            ast::Stmt::Pass(_) => true,
            _ => false,
        })
}

/// The fixed layout can reuse disjoint methods, but cannot run a cooperative
/// mixin method against different next bases depending on the receiver.
fn independent_leading_mixin(graph: &SourceGraph, mixin: &Class, storage: &Class) -> bool {
    method_only_mixin(graph, mixin)
        && !ast::helpers::any_over_body(
            &mixin.node.body,
            |expr| matches!(expr, ast::Expr::Name(name) if name.id == "super"),
        )
        && mixin
            .methods
            .iter()
            .filter(|method| method.name.as_str() != "__init__")
            .all(|method| {
                let name = method.name.as_str();
                !storage
                    .methods
                    .iter()
                    .any(|other| other.name.as_str() == name)
                    && !storage.fields.iter().any(|field| field.name == name)
                    && !storage.static_bindings.contains_key(name)
                    && !storage.exception_aliases.contains_key(name)
            })
}

/// Return the member and the name whose binding must be the builtin `super`.
pub(crate) fn super_method(call: &ast::ExprCall) -> Option<(&ast::ExprAttribute, &ast::Expr)> {
    let method = call.func.as_attribute_expr()?;
    let proxy = method.value.as_call_expr()?;
    (proxy.arguments.is_empty() && proxy.func.as_name_expr()?.id == "super")
        .then_some((method, &proxy.func))
}

/// Forwarding plans can replace this call before ordinary method lowering.
pub(crate) fn resolved_super_init(
    graph: &SourceGraph,
    module: usize,
    call: &ast::ExprCall,
) -> bool {
    super_method(call).is_some_and(|(method, name)| {
        method.attr.as_str() == "__init__"
            && graph.reads_builtin(module, name, "super")
            && graph.session.class_cell(module, name).is_some()
    })
}

pub(crate) fn super_init(call: &ast::ExprCall) -> bool {
    super_method(call).is_some_and(|(method, _)| method.attr.as_str() == "__init__")
}

/// Resolve an explicit initializer on the lexical parent and the current receiver.
pub(crate) fn direct_base_init(
    graph: &SourceGraph,
    module: usize,
    parent: DefinitionId,
    initializer: &ast::StmtFunctionDef,
    call: &ast::ExprCall,
) -> bool {
    let Some(method) = call.func.as_attribute_expr() else {
        return false;
    };
    let Some(receiver) = initializer.parameters.iter_non_variadic_params().next() else {
        return false;
    };
    if method.attr.as_str() != "__init__"
        || !matches!(call.arguments.args.first(), Some(ast::Expr::Name(n)) if n.id.as_str() == receiver.name().as_str())
        || graph.resolve(module, &method.value) != Some(Binding::Definition(parent))
    {
        return false;
    }
    let mut root = &*method.value;
    while let ast::Expr::Attribute(attr) = root {
        root = &attr.value;
    }
    let Some(root) = root.as_name_expr() else {
        return false;
    };
    // A parameter or local variable with the same spelling takes precedence over the module binding.
    !initializer
        .parameters
        .iter()
        .any(|p| p.name() == root.id.as_str())
        && !initializer.body.iter().any(|stmt| {
            let rebinds = |expr: &ast::Expr| matches!(expr, ast::Expr::Name(n) if n.id == root.id && n.ctx != ast::ExprContext::Load);
            if let Some((targets, rhs)) = initializer_assignment(initializer, stmt) {
                targets.iter().chain([rhs]).any(|expr| ast::helpers::any_over_expr(expr, rebinds))
            } else {
                ast::helpers::any_over_body(std::slice::from_ref(stmt), rebinds)
            }
        })
}

/// Fold a constructor attribute annotation into the fixed layout. Python does not
/// evaluate this annotation, so the checked method subsequently performs a normal store.
pub(super) fn annotated_fields(
    graph: &SourceGraph,
    module: usize,
    init: &ast::StmtFunctionDef,
    fields: &mut Vec<Field>,
) {
    let Some(receiver) = init.parameters.iter_non_variadic_params().next() else {
        return;
    };
    let params = init
        .parameters
        .iter_non_variadic_params()
        .map(|p| (p.name().as_str(), p.annotation()))
        .collect::<HashMap<_, _>>();
    let locals = crate::narrowing::assigned_names(&init.body);
    for statement in &init.body {
        let Some(([target], value)) = imre_ast::assignment_parts(statement) else {
            continue;
        };
        let Some(name) = receiver_field(target, receiver.name().as_str()) else {
            continue;
        };
        let annotation = statement
            .as_ann_assign_stmt()
            .map(|a| a.annotation.as_ref());
        let proxy_arg = if let ast::Expr::Call(call) = value
            && graph.resolve(module, &call.func) == Some(Binding::Intrinsic(Intrinsic::WeakProxy))
        {
            let mut root = &*call.func;
            while let ast::Expr::Attribute(attr) = root {
                root = &attr.value;
            }
            root.as_name_expr()
                .filter(|n| !params.contains_key(n.id.as_str()) && !locals.contains(n.id.as_str()))
                .and_then(|_| call.arguments.args.first())
        } else {
            None
        };
        if let Some(field) = fields.iter_mut().find(|f| f.name == name) {
            field.weak_proxy |= proxy_arg.is_some();
        } else if let Some(annotation) = annotation.or_else(|| {
            let name = proxy_arg?.as_name_expr()?.id.as_str();
            params.get(name).copied().flatten()
        }) {
            fields.push(Field {
                module,
                name: name.to_owned(),
                ty: annotation.clone().into(),
                weak_proxy: proxy_arg.is_some(),
                default: None,
                kw_only: false,
                repr: true,
                compare: true,
            });
        }
    }
}

/// Reserve straight-line stores before checking bodies. Known annotations supply
/// literal context, while other slots wait for their exact initializer operand.
pub(super) fn reserve_fields(module: usize, init: &ast::StmtFunctionDef, fields: &mut Vec<Field>) {
    let Some(receiver) = init.parameters.iter_non_variadic_params().next() else {
        return;
    };
    let receiver = receiver.name().as_str();
    let params = init
        .parameters
        .iter_non_variadic_params()
        .filter_map(|p| Some((p.name().as_str(), p.annotation()?)))
        .collect::<HashMap<_, _>>();
    for stmt in &init.body {
        let ast::Stmt::Assign(assign) = stmt else {
            continue;
        };
        let target = match assign.targets.as_slice() {
            [ast::Expr::Attribute(target)] => target,
            // Python evaluates one RHS and then stores the field and local in
            // order. The initializer validator already checks both targets.
            [ast::Expr::Attribute(target), ast::Expr::Name(local)] if local.id != receiver => {
                target
            }
            _ => continue,
        };
        if !matches!(&*target.value, ast::Expr::Name(name) if name.id == receiver)
            || fields
                .iter()
                .any(|field| field.name == target.attr.as_str())
        {
            continue;
        }
        let ty = assign
            .value
            .as_name_expr()
            .and_then(|name| params.get(name.id.as_str()))
            .copied()
            .cloned()
            .map(FieldType::from)
            .unwrap_or(FieldType::InitialStore(target.range()));
        fields.push(Field {
            module,
            name: target.attr.to_string(),
            ty,
            weak_proxy: false,
            default: None,
            kw_only: false,
            repr: true,
            compare: true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_float_expressions_and_chained_local_keep_fixed_fields() {
        let source = r#"class Coordinate:
    def __init__(self, count: int):
        self.x = raw = float(count)
        self.y = raw * 3
    def total(self) -> float:
        return self.x + self.y
print(Coordinate(2).total())
"#;
        let graph = SourceGraph::single(source).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let class = &classes.definitions[0];
        assert_eq!(
            class
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["x", "y"]
        );
        let fixed = crate::checked_lower(&mut SourceGraph::single(source).unwrap()).unwrap();
        assert_eq!(fixed.ir.0.class_fields[0], [Type::Float, Type::Float]);
        let llvm = crate::compile(source, &crate::CompileOptions::default()).unwrap();
        assert!(!llvm.lines().any(|line| {
            line.contains("call ") && (line.contains("@imre_dyn_") || line.contains("@imre_boxed_"))
        }));
    }

    #[test]
    fn unresolved_field_keeps_its_declaring_store_in_subclasses() {
        let source = "class Base:\n    def __init__(self, arg): self.key = len(arg)\nclass Child(Base): pass\n";
        let graph = SourceGraph::single(source).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        for class in &classes.definitions {
            let [field] = class.fields.as_slice() else {
                panic!("missing key")
            };
            let FieldType::InitialStore(range) = field.ty else {
                panic!("expected deferred field")
            };
            assert_eq!(&source[range], "self.key");
        }
    }

    #[test]
    fn unsupported_layouts_fail_at_the_declaration() {
        for (source, expected) in [
            (
                "from enum import Enum\nclass Mixed(Enum):\n    count = 0\n",
                "literal string",
            ),
            (
                "from dataclasses import dataclass\nclass Open:\n    def __init__(self, value): self.value = value\n@dataclass\nclass Child(Open): pass\n",
                "dataclass fields require an explicit annotation",
            ),
            (
                "class Shadow:\n    def __init__(self, value): self.read = value\n    def read(self): pass\n",
                "shadow a method",
            ),
            (
                "class Stream:\n    async def __aiter__(self): yield 1\n",
                "__aiter__",
            ),
            ("class Outer:\n    class Inner: pass\n", "module scope"),
            (
                "class Bad:\n    def set(self, v: int): pass\n    item = property(None, set)\n",
                "getter",
            ),
            (
                "class BadError(Exception):\n    def arbitrary(self): pass\n",
                "fixed initializer",
            ),
        ] {
            let graph = SourceGraph::single(source).unwrap();
            let message = Classes::collect(&graph).err().unwrap().to_string();
            assert!(message.contains(expected), "{message}");
        }
    }

    #[test]
    fn property_uses_its_original_instance_method() {
        let graph = SourceGraph::single(
            r#"class Fixed:
    def __init__(self, value: int): self.stored = value
    def get(self) -> int: return self.stored
    item = property(get)

class Child(Fixed):
    def get(self) -> int: return 23
"#,
        )
        .unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let id = |statement| DefinitionId {
            module: graph.entry,
            statement,
        };
        let fixed = &classes.definitions[classes.ids[&id(0)]];
        let child = &classes.definitions[classes.ids[&id(1)]];
        let method = |class: &super::Class, name: &str| {
            class
                .methods
                .iter()
                .position(|method| method.name.as_str() == name)
                .unwrap()
        };
        let get = &fixed.methods[method(fixed, "get")].function;
        let property = &fixed.methods[method(fixed, "item")].function;
        let inherited = &child.methods[method(child, "item")].function;
        let source = &graph.modules[fixed.definition.module].parsed.syntax().body
            [fixed.definition.statement];
        let original = source.as_class_def_stmt().unwrap().body[1]
            .as_function_def_stmt()
            .unwrap();
        assert!(std::ptr::eq(&**get, original));
        assert!(std::ptr::eq(&**property, original));
        assert!(std::ptr::eq(&**inherited, original));
        let overriding = &child.methods[method(child, "get")].function;
        assert!(!std::ptr::eq(&**overriding, original));
    }
}
