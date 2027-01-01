//! Infer private slots first populated by ordinary methods.

use super::*;

/// A child can append a sibling selected from its owner's checked list.
/// Only use a direct index of the list established by stores_backrefs.
/// Normal checking still verifies the receiver and the indexed element.
fn indexed_child(
    graph: &SourceGraph,
    classes: &Classes,
    id: usize,
    this: &str,
    item: ast::Expr<'_>,
) -> Option<Type> {
    let access = item.as_subscript_expr()?.value().as_attribute_expr()?;
    let link = crate::classes::receiver_field(access.value(), this)?;
    let child = &classes.definitions[id];
    let constructor = &child.methods[child.initializer?];
    let mut params = constructor.node().parameters().iter_non_variadic();
    let receiver = params.next()?.name().as_str();
    let parent = params.next()?.name().as_str();
    if !constructor.node().body().iter().any(|stmt| {
        matches!(crate::classes::initializer_slot(constructor.node(), stmt).map(|(target,value)|(target,value.classify())),
            Some((target, ast::ExprKind::Name(arg))) if arg.id() == parent
                && crate::classes::receiver_field(target, receiver) == Some(link))
    }) {
        return None;
    }
    for owner in &classes.definitions {
        if owner.fresh_child_list.as_deref() != Some(access.attr().as_str()) {
            continue;
        }
        let init = &owner.methods[owner.initializer?];
        let receiver = init
            .node()
            .parameters()
            .iter_non_variadic()
            .next()?
            .name()
            .as_str();
        if init.node().body().iter().any(|stmt| {
            matches!(crate::classes::initializer_slot(init.node(), stmt).map(|(target,value)|(target,value.classify())),
            Some((target, ast::ExprKind::ListComp(comp)))
                if crate::classes::receiver_field(target, receiver) == Some(access.attr().as_str())
                    && comp.elt().as_call_expr().is_some_and(|call| {
                        graph.resolve(owner.definition.module, call.func())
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
// A caller may copy a field to a second attribute on the very same
// local. Collect names once per module. A name is never evidence of a
// particular receiver, type or initialized value.
#[derive(Default)]
struct Copies<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Visitor<'a> for Copies<'a> {
    fn visit_expr(&mut self, _: ast::Expr<'a>) {}

    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if let ast::StmtKind::Assign(assign) = stmt.classify()
            && let Some([ast::ExprKind::Attribute(dest)]) = assign
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && let Some(name) = dest.value().as_name_expr()
            && let Some(source) = crate::classes::receiver_field(assign.value(), name.id())
            && dest.attr().as_str() != source
        {
            self.0.push((dest.attr().as_str(), source));
        }
        walk_stmt(self, stmt.classify());
    }
}

pub(super) fn collect(
    graph: &SourceGraph,
    types: &Types,
    classes: &mut Classes,
    fields: &mut [Vec<Type>],
    slots: &mut Slots,
) {
    let mut copies = HashMap::new();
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
            || !class.node().decorator_list().is_empty()
            || class
                .node()
                .arguments()
                .as_ref()
                .is_some_and(|a| !a.is_empty())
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
        let available = |name: &str| {
            !(name.starts_with("__")
                || class.static_bindings.contains_key(name)
                || class.concrete_methods.contains(name)
                || class.fields.iter().any(|field| field.name == name)
                || class
                    .methods
                    .iter()
                    .any(|method| method.name.as_str() == name))
        };
        let mut candidates = HashSet::new();
        let mut names = BTreeMap::new();
        let mut fresh_lists = HashSet::new();
        let mut insertions = Vec::new();
        for statement in class.node().body() {
            let ast::StmtKind::FunctionDef(method) = statement.classify() else {
                continue;
            };
            if method.name().as_str() == "__init__" || !method.decorator_list().is_empty() {
                continue;
            }
            let Some(first) = method
                .parameters()
                .iter_positionals()
                .take_while(|p| p.is_positional_only())
                .chain(method.parameters().iter_positional_or_keyword())
                .next()
            else {
                continue;
            };
            let mut writes = Writes {
                receiver: first.name().as_str(),
                assignments: Vec::new(),
                appends: Vec::new(),
                indexed: Vec::new(),
            };
            for stmt in method.body() {
                writes.visit_stmt(stmt);
            }
            for name in writes.indexed {
                if available(name) {
                    candidates.insert(name.to_owned());
                }
            }
            for (name, item) in writes.appends {
                let mut same_value = None;
                let hint = if let Some(arg) = item.as_name_expr() {
                    if arg.id() == writes.receiver {
                        Some(Type::Class(id))
                    } else {
                        // If the same argument also initializes a scalar field
                        // in this method, its established type supplies context.
                        same_value = writes.assignments.iter().find_map(|&(member, rhs)| {
                            (rhs.as_name_expr().is_some_and(|rhs| rhs.id() == arg.id())
                                && member != name)
                                .then_some(member)
                        });
                        method
                            .parameters()
                            .iter_non_variadic()
                            .find(|parameter| parameter.name().as_str() == arg.id())
                            .and_then(|parameter| parameter.annotation())
                            .and_then(|site| {
                                annotation_in_class(site, graph, module, classes, types, Some(id))
                                    .ok()
                            })
                    }
                } else {
                    literals::scalar_hint(graph, module, item)
                        .or_else(|| indexed_child(graph, classes, id, writes.receiver, item))
                };
                insertions.push((name, hint, same_value));
            }
            for (name, value) in writes.assignments {
                if !available(name) {
                    continue;
                }
                if value
                    .as_list_expr()
                    .is_some_and(|list| list.elts().is_empty())
                {
                    fresh_lists.insert(name);
                    continue;
                }
                // A method can publish a field using only a parameter.
                // Reserve the name, never a layout inferred from its
                // annotation. The checked store sees any rebinding or
                // narrowing and the next pass validates all other writes.
                if let Some(arg) = value.as_name_expr()
                    && arg.id() != writes.receiver
                    && method
                        .parameters()
                        .iter_non_variadic()
                        .any(|p| p.name().as_str() == arg.id())
                {
                    candidates.insert(name.to_owned());
                }
                let ty = if value
                    .as_name_expr()
                    .is_some_and(|v| v.id() == writes.receiver)
                {
                    Some(Type::Class(id))
                } else if let Some(call) = value.as_call_expr()
                    && let Some(Binding::Definition(def)) = graph.resolve(module, call.func())
                    && let Some(&target) = classes.ids.get(&def)
                    && classes.definitions[target].enum_members.is_none()
                    && !types.is_value_struct(Type::Class(target))
                {
                    Some(Type::Class(target))
                } else {
                    literals::scalar_hint(graph, module, value)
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
        // Reserve a name only if this class has a corresponding source
        // field. As for indexed writes, wait for a checked store to
        // supply both the exact receiver and its storage layout.
        let pairs = copies.entry(module).or_insert_with(|| {
            let mut found = Copies::default();
            found.visit_body(graph.modules[module].parsed.syntax().body());
            found.0
        });
        for &(name, source) in pairs.iter() {
            if (names.contains_key(source) || class.fields.iter().any(|item| item.name == source))
                && available(name)
            {
                candidates.insert(name.to_owned());
            }
        }
        classes.definitions[id].pending_slots.extend(candidates);
        for (name, ty) in names {
            let Some(ty) = ty else { continue };
            classes.definitions[id].pending_slots.insert(name.clone());
            slots[id].insert(name, Field::inferred(&mut fields[id], types, ty, graph));
        }
    }
}
