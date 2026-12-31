//! Descriptor-free values in a fixed class namespace.

use super::*;
use std::rc::Rc;

/// Validate a complete literal against its declared storage. Do not
/// erase an annotation that the initializer alone could not infer.
fn literal_matches(
    graph: &SourceGraph,
    module: usize,
    value: &ast::Expr,
    hint: &ast::Expr,
) -> bool {
    let scalar = match value {
        ast::Expr::NoneLiteral(_) => return hint.is_none_literal_expr(),
        ast::Expr::NumberLiteral(n) if matches!(n.value, ast::Number::Int(_)) => "int",
        ast::Expr::NumberLiteral(n) if matches!(n.value, ast::Number::Float(_)) => "float",
        ast::Expr::BooleanLiteral(_) => "bool",
        ast::Expr::StringLiteral(_) => "str",
        ast::Expr::BytesLiteral(_) => "bytes",
        ast::Expr::Dict(dict) => {
            let Some(sub) = hint.as_subscript_expr() else {
                return false;
            };
            let Some(args) = sub.slice.as_tuple_expr() else {
                return false;
            };
            let [key, value_type] = args.elts.as_slice() else {
                return false;
            };
            return !dict.items.is_empty()
                && graph.reads_builtin(module, &sub.value, "dict")
                && dict.items.iter().all(|item| {
                    item.key
                        .as_ref()
                        .is_some_and(|expr| literal_matches(graph, module, expr, key))
                        && literal_matches(graph, module, &item.value, value_type)
                });
        }
        ast::Expr::List(list) => {
            return !list.elts.is_empty()
                && matches!(hint, ast::Expr::Subscript(sub)
                if graph.reads_builtin(module, &sub.value, "list")
                    && list.elts.iter().all(|item| {
                        literal_matches(graph, module, item, &sub.slice)
                    }));
        }
        _ => return false,
    };
    graph.reads_builtin(module, hint, scalar)
}

/// Closed, matching literal annotations do not allocate an instance field.
/// Class namespace initialization remains in source order. A slotted
/// class may have other class attributes. The fixed-layout check compares
/// all declared slots with the final set of bindings in either source order.
pub(super) fn root_default(
    graph: &SourceGraph,
    module: usize,
    class: &ast::StmtClassDef,
    generic: Option<usize>,
    field: &ast::StmtAnnAssign,
) -> bool {
    let Some(name) = field.target.as_name_expr() else {
        return false;
    };
    if !field.simple || name.id.starts_with("__") || class.type_params.is_some() {
        return false;
    }
    let Some(value) = field.value.as_deref() else {
        return false;
    };
    if !literal_matches(graph, module, value, &field.annotation) {
        return false;
    }
    if class.arguments.as_ref().is_none_or(|args| {
        args.keywords.is_empty()
            && args.args.iter().enumerate().all(|(index, base)| {
                generic == Some(index)
                    || graph.resolve(module, base) == Some(Binding::Intrinsic(Intrinsic::Abc))
            })
    }) {
        return true;
    }
    // Only a constructor-free ABC's bare declaration is metadata. An
    // inherited instance slot must keep its original storage and reads.
    let Some((parent, None)) = graph.applied_generic_bases(module, class) else {
        return false;
    };
    let Some(Binding::Definition(id)) = graph.resolve(module, parent) else {
        return false;
    };
    let ast::Stmt::ClassDef(root) = &graph.modules[id.module].parsed.suite()[id.statement] else {
        return false;
    };
    graph.generic_marker(id.module, root).is_some()
        && root.arguments.as_ref().is_some_and(|args| {
            args.args.iter().any(|base| {
                graph.resolve(id.module, base) == Some(Binding::Intrinsic(Intrinsic::Abc))
            })
        })
        && !root.body.iter().any(|item| {
            matches!(item, ast::Stmt::FunctionDef(f) if f.name.as_str() == "__init__")
                || imre_ast::assignment_parts(item).is_some_and(|(targets, _)| {
                    targets.iter().any(|t| {
                        t.as_name_expr()
                            .is_some_and(|n| matches!(n.id.as_str(), "__slots__" | "__init__"))
                    })
                })
        })
        && root.body.iter().all(|item| {
            let ast::Stmt::AnnAssign(inherited) = item else {
                return true;
            };
            !inherited
                .target
                .as_name_expr()
                .is_some_and(|n| n.id == name.id)
                || (inherited.simple
                    && inherited.value.is_none()
                    && literal_matches(graph, module, value, &inherited.annotation))
        })
}

pub(super) fn attribute_writes(
    graph: &SourceGraph,
    names: &HashSet<&str>,
) -> (HashMap<String, HashSet<Type>>, HashSet<DefinitionId>) {
    use ruff_python_ast::visitor::walk_stmt;
    struct Writes<'a> {
        names: &'a HashSet<&'a str>,
        graph: &'a SourceGraph,
        module: usize,
        hints: HashMap<String, HashSet<Type>>,
        class_docs: HashSet<DefinitionId>,
    }
    impl<'a> Visitor<'a> for Writes<'_> {
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if let ast::Expr::Attribute(attr) = expr
                && attr.ctx != ast::ExprContext::Load
                && self.names.contains(attr.attr.as_str())
            {
                self.hints.entry(attr.attr.to_string()).or_default();
                if attr.attr.as_str() == "__doc__"
                    && let Some(Binding::Definition(id)) =
                        self.graph.resolve(self.module, &attr.value)
                {
                    self.class_docs.insert(id);
                }
            }
            walk_expr(self, expr);
        }
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            if let ast::Stmt::Assign(assign) = stmt {
                let hint = match &*assign.value {
                    ast::Expr::NumberLiteral(n) => match &n.value {
                        ast::Number::Int(_) => Some(Type::Int),
                        ast::Number::Float(_) => Some(Type::Float),
                        _ => None,
                    },
                    ast::Expr::BooleanLiteral(_) => Some(Type::Bool),
                    ast::Expr::StringLiteral(_) => Some(Type::Str),
                    ast::Expr::BytesLiteral(_) => Some(Type::Bytes),
                    _ => None,
                };
                for target in &assign.targets {
                    if let (Some(ty), ast::Expr::Attribute(attr)) = (hint, target)
                        && self.names.contains(attr.attr.as_str())
                    {
                        self.hints
                            .entry(attr.attr.to_string())
                            .or_default()
                            .insert(ty);
                    }
                }
            }
            walk_stmt(self, stmt);
        }
    }
    let mut writes = Writes {
        names,
        graph,
        module: 0,
        hints: HashMap::new(),
        class_docs: HashSet::new(),
    };
    for (index, module) in graph.modules.iter().enumerate() {
        writes.module = index;
        for stmt in &module.parsed.syntax().body {
            writes.visit_stmt(stmt);
        }
    }
    (writes.hints, writes.class_docs)
}

/// A direct None assignment disables hashing at the type level. A
/// declaration without a value does not install this slot. Accept
/// only annotation forms whose evaluation needs no user code.
pub(super) fn disabled_hash(graph: &SourceGraph, module: usize, stmt: &ast::Stmt) -> bool {
    match stmt {
        ast::Stmt::Assign(a) => {
            matches!(a.targets.as_slice(), [ast::Expr::Name(_)]) && a.value.is_none_literal_expr()
        }
        ast::Stmt::AnnAssign(a) => {
            a.simple
                && a.value.as_deref().is_some_and(|v| v.is_none_literal_expr())
                && (a.annotation.is_none_literal_expr()
                    || graph.reads_builtin(module, &a.annotation, "object")
                    || graph.resolve_type(module, &a.annotation)
                        == Some(Binding::Intrinsic(Intrinsic::Any)))
        }
        _ => false,
    }
}

#[derive(Clone)]
pub(crate) enum ClassValue {
    Binding(Binding),
    DisabledHash,
    String(String),
    ExceptionInteger(i64),
    /// A plain value computed once while its defining class body executes.
    Runtime {
        owner: DefinitionId,
        ordinal: usize,
    },
    Strings {
        // An alias or inherited class member reads the original global.
        owner: DefinitionId,
        ordinal: usize,
        values: Rc<[String]>,
        literal: bool,
    },
}

/// A plain class attribute annotated as type[T] can use the existing static
/// constructor path when both names resolve to exactly the same class.
pub(super) fn fixed_constructor(
    graph: &SourceGraph,
    module: usize,
    field: &ast::StmtAnnAssign,
    locals: &HashSet<String>,
) -> Option<DefinitionId> {
    let hint = field.annotation.as_subscript_expr()?;
    let target = hint.slice.as_name_expr()?;
    if hint.value.as_name_expr()?.id != "type"
        || locals.contains("type")
        || locals.contains(target.id.as_str())
        || graph.resolve_type(module, &hint.value).is_some()
    {
        return None;
    }
    let value = field.value.as_deref()?;
    let Binding::Definition(id) = super::class_static_binding(graph, module, value, locals)? else {
        return None;
    };
    (value.is_name_expr()
        && graph.resolve_type(module, &hint.slice) == Some(Binding::Definition(id)))
    .then_some(id)
}

/// A computed dictionary can read earlier class attributes and imported
/// constants. Its annotation must survive collection so the checker can
/// validate every key and value in the executing class namespace.
fn checked_mapping(
    graph: &SourceGraph,
    module: usize,
    value: &ast::Expr,
    hint: &ast::Expr,
) -> bool {
    matches!(value, ast::Expr::Dict(items)
        if !items.items.is_empty() && items.items.iter().all(|item| item.key.is_some()))
        && matches!(hint, ast::Expr::Subscript(mapping)
            if graph.reads_builtin(module, &mapping.value, "dict")
                && matches!(&*mapping.slice, ast::Expr::Tuple(args) if args.elts.len() == 2))
}

/// A Final initializer in a plain class executes in its namespace.
/// The qualifier does not freeze the value or create instance storage.
/// Check complete literals here and defer typed dictionaries to lowering.
pub(super) fn final_data(
    graph: &SourceGraph,
    module: usize,
    field: &ast::StmtAnnAssign,
    locals: &HashSet<String>,
) -> bool {
    let Some(value) = field.value.as_deref() else {
        return false;
    };
    let (qualifier, hint) = match field.annotation.as_ref() {
        ast::Expr::Subscript(sub) => (&*sub.value, Some(&*sub.slice)),
        other => (other, None),
    };
    let mut root = qualifier;
    while let ast::Expr::Attribute(attribute) = root {
        root = &attribute.value;
    }
    matches!(root, ast::Expr::Name(name) if !locals.contains(name.id.as_str()))
        && graph.resolve_type(module, qualifier) == Some(Binding::Intrinsic(Intrinsic::Final))
        && (runtime_expression(value) || value.is_string_literal_expr())
        && hint.is_none_or(|hint| {
            literal_matches(graph, module, value, hint)
                || checked_mapping(graph, module, value, hint)
        })
}

/// A None default on an optional class factory is ordinary class data.
/// No constructor is selected from the deferred annotation. A later write
/// must still satisfy the normal shared class storage checks.
pub(super) fn empty_constructor(
    graph: &SourceGraph,
    module: usize,
    field: &ast::StmtAnnAssign,
    locals: &HashSet<String>,
) -> bool {
    let ast::Expr::BinOp(union) = field.annotation.as_ref() else {
        return false;
    };
    union.op == ast::Operator::BitOr
        && union.right.is_none_literal_expr()
        && field
            .value
            .as_deref()
            .is_some_and(ast::Expr::is_none_literal_expr)
        && !locals.contains("type")
        && union.left.as_subscript_expr().is_some_and(|hint| {
            hint.value.as_name_expr().is_some_and(|n| n.id == "type")
                && graph.resolve_type(module, &hint.value).is_none()
                && (hint.slice.is_name_expr()
                    || matches!(&*hint.slice, ast::Expr::BinOp(bounds)
                        if bounds.op == ast::Operator::BitOr && bounds.left.is_name_expr()
                            && bounds.right.is_name_expr()))
        })
}

/// Recover literal integer class data before ClassVar normalization.
pub(super) fn exception_integer(
    graph: &SourceGraph,
    owner: DefinitionId,
    ordinal: usize,
) -> Option<i64> {
    let body = &graph.modules[owner.module].parsed.syntax().body;
    let ast::Stmt::ClassDef(class) = body.get(owner.statement)? else {
        return None;
    };
    let ast::Stmt::AnnAssign(field) = class.body.get(ordinal)? else {
        return None;
    };
    let ast::Expr::Subscript(hint) = field.annotation.as_ref() else {
        return None;
    };
    if !class.decorator_list.is_empty()
        || !field.simple
        || field.target.as_name_expr()?.id.starts_with("__")
        || graph.resolve_type(owner.module, &hint.value)
            != Some(Binding::Intrinsic(Intrinsic::ClassVar))
        || hint.slice.as_name_expr()?.id != "int"
        || graph.resolve_type(owner.module, &hint.slice).is_some()
    {
        return None;
    }
    let ast::Expr::NumberLiteral(number) = field.value.as_deref()? else {
        return None;
    };
    let ast::Number::Int(value) = &number.value else {
        return None;
    };
    value.as_i64()
}

/// The ordinary expression checker still verifies the type and all operands.
/// Nested scopes have different name lookup in a Python class body.
pub(super) fn runtime_expression(expr: &ast::Expr) -> bool {
    matches!(
        expr,
        ast::Expr::Name(_)
            | ast::Expr::Attribute(_)
            | ast::Expr::Call(_)
            | ast::Expr::List(_)
            | ast::Expr::Tuple(_)
            | ast::Expr::Set(_)
            | ast::Expr::Dict(_)
            | ast::Expr::DictComp(_)
            | ast::Expr::NumberLiteral(_)
            | ast::Expr::BooleanLiteral(_)
            | ast::Expr::NoneLiteral(_)
            | ast::Expr::BytesLiteral(_)
            | ast::Expr::BinOp(_)
            | ast::Expr::UnaryOp(_)
            | ast::Expr::Subscript(_)
            | ast::Expr::If(_)
    )
}

/// A class body can concatenate a tuple it declared earlier with a literal
/// suffix. Unqualified names do not search inherited class attributes.
pub(super) fn value(
    graph: &SourceGraph,
    owner: DefinitionId,
    ordinal: usize,
    expr: &ast::Expr,
    locals: &HashSet<String>,
    prior: &HashMap<String, ClassValue>,
) -> Result<Option<ClassValue>, String> {
    let module = &graph.modules[owner.module];
    let prior_tuple = |node: &ast::Expr| {
        let name = node.as_name_expr()?.id.as_str();
        let prior = locals.contains(name).then(|| prior.get(name)).flatten()?;
        matches!(prior, ClassValue::Strings { .. }).then_some(prior)
    };
    if let ast::Expr::StringLiteral(value) = expr {
        crate::frontend::check_string(value, &module.source)?;
        return Ok(Some(ClassValue::String(value.value.to_str().to_owned())));
    }
    if let Some(alias) = prior_tuple(expr) {
        return Ok(Some(alias.clone()));
    }
    let (left, tuple) = match expr {
        ast::Expr::Tuple(tuple) => (None, tuple),
        ast::Expr::BinOp(add)
            if add.op == ast::Operator::Add
                && let Some(left) = prior_tuple(&add.left)
                && let ast::Expr::Tuple(right) = add.right.as_ref() =>
        {
            (Some(left), right)
        }
        _ => {
            return Ok(
                super::class_static_binding(graph, owner.module, expr, locals)
                    .map(ClassValue::Binding),
            );
        }
    };
    if let Some(alias) = left
        && tuple.elts.is_empty()
    {
        return Ok(Some(alias.clone()));
    }
    let prefix = match left {
        Some(ClassValue::Strings { values, .. }) => values.as_ref(),
        _ => &[],
    };
    // The compiler stores the exact fixed tuple shape; bound eager expansion.
    if prefix.len().saturating_add(tuple.elts.len()) > 1024 {
        return Err(module.error(expr, "a fixed class tuple supports at most 1024 strings"));
    }
    let mut values = prefix.to_vec();
    for item in &tuple.elts {
        let ast::Expr::StringLiteral(value) = item else {
            return Ok(None);
        };
        crate::frontend::check_string(value, &module.source)?;
        values.push(value.value.to_str().to_owned());
    }
    Ok(Some(ClassValue::Strings {
        owner,
        ordinal,
        values: values.into(),
        // The empty tuple's addition returns the literal suffix itself.
        literal: prefix.is_empty(),
    }))
}
