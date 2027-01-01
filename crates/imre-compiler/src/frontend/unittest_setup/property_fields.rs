//! Fixed storage for a setter that copies a typed parameter into an
//! ordinary instance attribute. A validating call or an early return may
//! prevent the write, so even a nullable payload needs a presence bit.

use super::*;

fn scalar(types: &Types, ty: Type) -> bool {
    let ty = types.payload(ty).unwrap_or(ty);
    let allowed = |t: Type| t.is_attribute_payload() || t.is_bool();
    allowed(ty)
        || types
            .members(ty)
            .is_some_and(|members| members.into_iter().all(allowed))
}

pub(super) fn collect(
    graph: &SourceGraph,
    types: &Types,
    classes: &mut Classes,
    fields: &mut [Vec<Type>],
    slots: &mut Slots,
) {
    for base in 0..classes.definitions.len() {
        let class = &classes.definitions[base];
        let module = class.definition.module;
        if graph.modules[module].bundled {
            continue;
        }
        let mut names = BTreeMap::new();
        for (i, method) in class.methods.iter().enumerate() {
            // A copied accessor keeps the declaring module and receiver.
            // Plan its storage exactly once, on the declaring class.
            if class.method_kinds[i] != crate::classes::MethodKind::PropertySetter
                || class.method_origins[i] != class.definition
            {
                continue;
            }
            let node = method.node();
            let mut params = node.parameters().iter_non_variadic();
            let (Some(owner), Some(value), None) = (params.next(), params.next(), params.next())
            else {
                continue;
            };
            let Some(annotation) = value.annotation() else {
                continue;
            };
            let Ok(ty) = annotation_in_class(annotation, graph, module, classes, types, Some(base))
            else {
                continue;
            };
            if !scalar(types, ty) {
                continue;
            }
            let mut writes = Writes {
                receiver: owner.name().as_str(),
                assignments: Vec::new(),
                appends: Vec::new(),
                indexed: Vec::new(),
            };
            writes.visit_body(node.body());
            for (name, rhs) in writes.assignments {
                if name.starts_with("__")
                    || !rhs
                        .as_name_expr()
                        .is_some_and(|source| source.id() == value.name().as_str())
                {
                    continue;
                }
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
        if names.is_empty() {
            continue;
        }
        // Include intermediate abstract classes. Their methods can use a
        // base view of any concrete descendant. Siblings may have different
        // numbers of declared fields and cached properties.
        let group = (0..classes.definitions.len())
            .filter(|&id| classes.subclass(id, base))
            .collect::<Vec<_>>();
        for (name, ty) in names {
            let Some(ty) = ty else { continue };
            if group.iter().any(|&id| {
                let c = &classes.definitions[id];
                c.fixed_slots
                    || c.dataclass.is_some()
                    || c.enum_members.is_some()
                    || c.attribute_delegate.is_some()
                    || c.forwarder.is_some()
                    || c.static_bindings.contains_key(&name)
                    || c.fields.iter().any(|field| field.name == name)
                    || c.methods.iter().any(|method| method.name.as_str() == name)
                    || slots[id].contains_key(&name)
                    || types.is_value_struct(Type::Class(id))
                    || [
                        "__getattr__",
                        "__getattribute__",
                        "__setattr__",
                        "__delattr__",
                    ]
                    .iter()
                    .any(|&hook| c.concrete_methods.contains(hook))
            }) {
                continue;
            }
            for &id in &group {
                classes.definitions[id].pending_slots.insert(name.clone());
            }
            reserve_group(&group, fields, slots, types, &name, ty, false);
        }
    }
}
