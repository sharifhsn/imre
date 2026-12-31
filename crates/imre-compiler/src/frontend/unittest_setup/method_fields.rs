//! Infer private slots first populated by ordinary methods.

use super::*;

/// A literal stored after construction can establish the type of an
/// instance field, never its presence. Do not evaluate global initializers
/// or follow aliases. Every actual store still goes through coercion.
fn scalar_hint(graph: &SourceGraph, module: usize, value: &ast::Expr) -> Option<Type> {
    let value = if value.is_name_expr() {
        let (def, index) = match graph.resolve(module, value)? {
            Binding::Value(def) => (def, None),
            Binding::MemberValue(def, member) => (def, Some(member)),
            _ => return None,
        };
        let source = &graph.modules[def.module];
        if source.rebound_values.contains(&def.statement) {
            return None;
        }
        let store = &source.parsed.syntax().body[def.statement];
        if let Some(index) = index {
            crate::modules::literal_members(store)?.1.get(index)?
        } else {
            let ast::Stmt::Assign(assign) = store else {
                return None;
            };
            if !matches!(assign.targets.as_slice(), [ast::Expr::Name(_)]) {
                return None;
            }
            &*assign.value
        }
    } else {
        value
    };
    match value {
        ast::Expr::BooleanLiteral(_) => Some(Type::Bool),
        ast::Expr::StringLiteral(_) => Some(Type::Str),
        ast::Expr::BytesLiteral(_) => Some(Type::Bytes),
        ast::Expr::NumberLiteral(n) => match n.value {
            ast::Number::Int(_) => Some(Type::Int),
            ast::Number::Float(_) => Some(Type::Float),
            _ => None,
        },
        _ => literals::signed_number(value, |ty| matches!(ty, Type::Int | Type::Float))
            .map(|expression| expression.ty),
    }
}

/// A child can append a sibling selected from its owner's checked list.
/// Only use a direct index of the list established by stores_backrefs.
/// Normal checking still verifies the receiver and the indexed element.
fn indexed_child(
    graph: &SourceGraph,
    classes: &Classes,
    id: usize,
    this: &str,
    item: &ast::Expr,
) -> Option<Type> {
    let access = item.as_subscript_expr()?.value.as_attribute_expr()?;
    let link = crate::classes::receiver_field(&access.value, this)?;
    let child = &classes.definitions[id];
    let constructor = &child.methods[child.initializer?];
    let mut params = constructor.parameters.iter_non_variadic_params();
    let receiver = params.next()?.name().as_str();
    let parent = params.next()?.name().as_str();
    if !constructor.body.iter().any(|stmt| {
        matches!(crate::classes::initializer_assignment(constructor, stmt),
            Some(([target], ast::Expr::Name(arg))) if arg.id == parent
                && crate::classes::receiver_field(target, receiver) == Some(link))
    }) {
        return None;
    }
    for owner in &classes.definitions {
        if owner.fresh_child_list.as_deref() != Some(access.attr.as_str()) {
            continue;
        }
        let init = &owner.methods[owner.initializer?];
        let receiver = init
            .parameters
            .iter_non_variadic_params()
            .next()?
            .name()
            .as_str();
        if init.body.iter().any(|stmt| {
            matches!(crate::classes::initializer_assignment(init, stmt),
            Some(([target], ast::Expr::ListComp(comp)))
                if crate::classes::receiver_field(target, receiver) == Some(access.attr.as_str())
                    && comp.elt.as_call_expr().is_some_and(|call| {
                        graph.resolve(owner.definition.module, &call.func)
                            == Some(Binding::Definition(child.definition))
                    }))
        }) {
            return Some(Type::Class(id));
        }
    }
    None
}

/// Ordinary classes often initialize a group of attributes in a reset
/// method. Limit these private offsets to a single concrete dictionary
/// layout with no descriptor, inherited or class-level fallback.
pub(super) fn collect(
    graph: &SourceGraph,
    types: &Types,
    classes: &mut Classes,
    fields: &mut [Vec<Type>],
    slots: &mut Slots,
) {
    for id in 0..classes.definitions.len() {
        let class = &classes.definitions[id];
        let module = class.definition.module;
        if graph.modules[module].bundled
            || !class.can_instantiate()
            || class.initializer.is_none()
            || class.fixed_slots
            || class.dataclass.is_some()
            || class.enum_members.is_some()
            || class.attribute_delegate.is_some()
            || class.forwarder.is_some()
            || !class.bases.is_empty()
            || !types.concrete_subclasses(id).is_empty()
            || !class.node.decorator_list.is_empty()
            || class.node.arguments.as_ref().is_some_and(|a| !a.is_empty())
            || [
                "__getattr__",
                "__setattr__",
                "__delattr__",
                "__getattribute__",
            ]
            .iter()
            .any(|&key| class.concrete_methods.contains(key))
        {
            continue;
        }
        let mut names = BTreeMap::new();
        let mut fresh_lists = HashSet::new();
        let mut insertions = Vec::new();
        for statement in &class.node.body {
            let ast::Stmt::FunctionDef(method) = statement else {
                continue;
            };
            if method.name.as_str() == "__init__" || !method.decorator_list.is_empty() {
                continue;
            }
            let Some(first) = method
                .parameters
                .posonlyargs
                .iter()
                .chain(&method.parameters.args)
                .next()
            else {
                continue;
            };
            let mut writes = Writes {
                receiver: first.parameter.name.as_str(),
                assignments: Vec::new(),
                appends: Vec::new(),
            };
            for stmt in &method.body {
                writes.visit_stmt(stmt);
            }
            for (name, item) in writes.appends {
                let mut same_value = None;
                let hint = if let Some(arg) = item.as_name_expr() {
                    if arg.id == writes.receiver {
                        Some(Type::Class(id))
                    } else {
                        // If the same argument also initializes a scalar field
                        // in this method, its established type supplies context.
                        same_value = writes.assignments.iter().find_map(|&(member, rhs)| {
                            (rhs.as_name_expr().is_some_and(|rhs| rhs.id == arg.id)
                                && member != name)
                                .then_some(member)
                        });
                        method
                            .parameters
                            .iter_non_variadic_params()
                            .find(|parameter| parameter.name().as_str() == arg.id.as_str())
                            .and_then(|parameter| parameter.annotation())
                            .and_then(|site| {
                                annotation_in_class(site, graph, module, classes, types, Some(id))
                                    .ok()
                            })
                    }
                } else {
                    scalar_hint(graph, module, item)
                        .or_else(|| indexed_child(graph, classes, id, writes.receiver, item))
                };
                insertions.push((name, hint, same_value));
            }
            for (name, value) in writes.assignments {
                if name.starts_with("__")
                    || class.static_bindings.contains_key(name)
                    || class.concrete_methods.contains(name)
                    || class.fields.iter().any(|field| field.name == name)
                    || class
                        .methods
                        .iter()
                        .any(|method| method.name.as_str() == name)
                {
                    continue;
                }
                if value
                    .as_list_expr()
                    .is_some_and(|list| list.elts.is_empty())
                {
                    fresh_lists.insert(name);
                    continue;
                }
                let ty = if value
                    .as_name_expr()
                    .is_some_and(|v| v.id == writes.receiver)
                {
                    Some(Type::Class(id))
                } else if let Some(call) = value.as_call_expr()
                    && let Some(Binding::Definition(def)) = graph.resolve(module, &call.func)
                    && let Some(&target) = classes.ids.get(&def)
                    && classes.definitions[target].enum_members.is_none()
                    && !types.is_value_struct(Type::Class(target))
                {
                    Some(Type::Class(target))
                } else {
                    scalar_hint(graph, module, value)
                };
                if let Some(ty) = ty {
                    names
                        .entry(name.to_owned())
                        .and_modify(|old| {
                            if *old != Some(ty) {
                                *old = None;
                            }
                        })
                        .or_insert(Some(ty));
                }
            }
        }
        for (name, hint, source) in insertions {
            if !fresh_lists.contains(name) {
                continue;
            }
            let hint = hint.or_else(|| names.get(source?).copied().flatten());
            if let Some(element @ (Type::Int | Type::Str | Type::Bool | Type::Class(_))) = hint {
                let ty = types.list(element);
                names
                    .entry(name.to_owned())
                    .and_modify(|old| {
                        if *old != Some(ty) {
                            *old = None;
                        }
                    })
                    .or_insert(Some(ty));
            }
        }
        for (name, ty) in names {
            let Some(ty) = ty else { continue };
            let ready = fields[id].len();
            fields[id].extend([Type::Bool, ty]);
            classes.definitions[id].pending_slots.insert(name.clone());
            slots[id].insert(
                name,
                Field {
                    ready,
                    value: ready + 1,
                    ty,
                    shared: None,
                },
            );
        }
    }
}
