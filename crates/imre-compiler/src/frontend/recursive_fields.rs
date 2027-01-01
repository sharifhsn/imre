//! Prove construction-order ownership or describe closed record cycles.
use super::*;
use ruff_python_ast::visitor::{walk_comprehension, walk_expr, walk_stmt};

/// Compute the strongly connected component containing the reported
/// cycle in the full storage graph, before construction-order exemptions.
/// Only concrete, compiler-described owner words may close a traced cycle.
/// In particular, accepting one direct back edge must never hide a path
/// through e.g. a tuple or an iterator alongside that edge.
pub(super) fn trace_component(info: &ClassInfo<'_>, cycle: &[Type]) -> Option<Vec<(usize, usize)>> {
    let root = *cycle.iter().find(|ty| matches!(ty, Type::Class(_)))?;
    let mut forward = HashSet::new();
    let mut reverse = HashMap::<Type, Vec<Type>>::new();
    let mut work = vec![root];
    while let Some(ty) = work.pop() {
        if !forward.insert(ty) {
            continue;
        }
        let mut visit = |child| {
            reverse.entry(child).or_default().push(ty);
            work.push(child);
        };
        if let Type::Class(id) = ty {
            info.fields[id].iter().copied().for_each(&mut visit);
            info.types
                .concrete_subclasses(id)
                .iter()
                .copied()
                .for_each(visit);
        } else {
            info.types.children(ty).into_iter().for_each(visit);
        }
    }

    let mut component = HashSet::new();
    work.push(root);
    while let Some(ty) = work.pop() {
        if component.insert(ty) {
            work.extend(reverse.remove(&ty).unwrap_or_default());
        }
    }
    if let Some(slots) = traced_adjacency(info, &component) {
        return Some(slots);
    }
    if let Some(slots) = method_component(info, &component) {
        return Some(slots);
    }
    if let Some(slots) = traced_children(info, &component) {
        return Some(slots);
    }
    let mut traced = Vec::new();
    for &ty in &component {
        let Type::Class(id) = ty else { continue };
        let class = &info.declarations.definitions[id];
        if !class.fixed_slots || class.dataclass.is_some() || class.forwarder.is_some() {
            return None;
        }
        for (slot, &field) in info.fields[id].iter().enumerate() {
            if !component.contains(&field) {
                continue;
            }
            let declaration = class.fields.get(slot)?;
            if declaration.weak_proxy
                || !matches!(declaration.ty, crate::classes::FieldType::Annotation(_))
                || !traceable(info.types, field)
            {
                return None;
            }
            traced.push((id, slot));
        }
    }
    (!traced.is_empty()).then_some(traced)
}

/// An attribute first set in an ordinary method can retain the receiver
/// or another instance. Its hidden value is a real strong edge once
/// present. Zeroed words before the first store do not own anything.
/// Check every internal edge of the component, including constructor
/// fields. Other hidden storage, inherited layouts and weak edges are
/// outside this proof.
fn method_component(
    info: &ClassInfo<'_>,
    component: &HashSet<Type>,
) -> Option<Vec<(usize, usize)>> {
    let mut edges = Vec::new();
    let mut has_method_edge = false;
    for &member in component {
        let Type::Class(id) = member else { continue };
        let class = &info.declarations.definitions[id];
        if !class.bases.is_empty()
            || !info.types.concrete_subclasses(id).is_empty()
            || class.dataclass.is_some()
            || class.fixed_slots
            || class.forwarder.is_some()
            || !class.callback_fields.is_empty()
            || info.types.is_value_struct(member)
        {
            return None;
        }
        for (slot, &ty) in info.fields[id].iter().enumerate() {
            if !component.contains(&ty) {
                continue;
            }
            if !traceable(info.types, ty) {
                return None;
            }
            if let Some(field) = class.fields.get(slot) {
                // A typed constructor parameter or an explicit attribute
                // annotation can provide the same direct record edge as
                // inference. Exclude defaults and all weak references.
                if field.weak_proxy
                    || field.default.is_some()
                    || (!matches!(field.ty, crate::classes::FieldType::InitialStore(_))
                        && !matches!(ty, Type::Class(_)))
                {
                    return None;
                }
            } else if info.setup_fields[id].iter().any(|(name, field)| {
                class.pending_slots.contains(name) && field.value == slot && field.shared.is_none()
            }) {
                has_method_edge = true;
            } else {
                return None;
            }
            edges.push((id, slot));
        }
    }
    has_method_edge.then_some(edges)
}

/// A closed record can own a mutable adjacency list or a table. Each
/// entry points back to this same layout, directly or through an immutable
/// tuple of labels and destinations. Require a fresh empty container in
/// the initializer. Unrelated back edges must not be erased by this proof.
fn traced_adjacency(
    info: &ClassInfo<'_>,
    component: &HashSet<Type>,
) -> Option<Vec<(usize, usize)>> {
    let owner = component.iter().find_map(|ty| match *ty {
        Type::Class(id) => Some(id),
        _ => None,
    })?;
    let class = &info.declarations.definitions[owner];
    if !class.bases.is_empty()
        || !info.types.concrete_subclasses(owner).is_empty()
        || class.generated_initializer
        || class.dataclass.is_some()
        || class.forwarder.is_some()
        || !class.callback_fields.is_empty()
        || info.types.is_value_struct(Type::Class(owner))
    {
        return None;
    }
    let init = &class.methods[class.initializer?];
    let this = init
        .node()
        .parameters()
        .iter_non_variadic()
        .next()?
        .name()
        .as_str();
    let mut slots = Vec::new();
    let mut sparse = false;
    let mut direct = false;
    for (slot, &field) in info.fields[owner].iter().enumerate() {
        if !component.contains(&field) {
            continue;
        }
        let decl = class.fields.get(slot)?;
        if decl.weak_proxy || decl.default.is_some() {
            return None;
        }
        let value = init.node().body().iter().find_map(|stmt| {
            let (target, value) = crate::classes::initializer_slot(init.node(), stmt)?;
            (crate::classes::receiver_field(target, this)? == decl.name).then_some(value)
        })?;
        match value.classify() {
            // An initially empty child slot and a direct optional link
            // both use zero for None. Their live owners must be the same
            // concrete class, with all intermediate list aliases traced.
            ast::ExprKind::ListComp(c)
                if c.elt().is_none_literal_expr()
                    && info
                        .types
                        .element(field)
                        .and_then(|t| info.types.payload(t))
                        == Some(Type::Class(owner)) =>
            {
                sparse = true;
            }
            ast::ExprKind::NoneLiteral(_)
                if info.types.payload(field) == Some(Type::Class(owner)) =>
            {
                direct = true;
            }
            _ if !matches!(decl.ty, crate::classes::FieldType::Annotation(_)) => return None,
            ast::ExprKind::List(list) if list.elts().is_empty() => {
                let element = info.types.element(field)?;
                if element != Type::Class(owner) {
                    if !info.types.is_plain_tuple(element) {
                        return None;
                    }
                    let fields = info.types.fields(element)?;
                    if !fields.contains(&Type::Class(owner))
                        || !fields.iter().all(|&ty| {
                            ty == Type::Class(owner)
                                || matches!(
                                    info.types.payload(ty).unwrap_or(ty),
                                    Type::None
                                        | Type::Int
                                        | Type::Bool
                                        | Type::Float
                                        | Type::Str
                                        | Type::Bytes
                                )
                        })
                    {
                        return None;
                    }
                }
            }
            ast::ExprKind::Dict(dict) if dict.items().is_empty() => {
                let (key, target) = info.types.plain_dict(field)?;
                if !matches!(key, Type::Int | Type::Str) || target != Type::Class(owner) {
                    return None;
                }
            }
            _ => return None,
        }
        slots.push((owner, slot));
    }
    (!slots.is_empty() && (!direct || sparse)).then_some(slots)
}

/// Trace an inferred parent/list/child component only when its two physical
/// edges are the fresh list certified by constructor checking and a direct
/// owner word. Neither class can have a derived layout. Keep rejecting
/// general inferred cycles and arbitrary nested containers.
fn traced_children(info: &ClassInfo<'_>, component: &HashSet<Type>) -> Option<Vec<(usize, usize)>> {
    if component.len() != 3 {
        return None;
    }
    let owner = component.iter().find_map(|ty| match *ty {
        Type::Class(id) if info.declarations.definitions[id].fresh_child_list.is_some() => Some(id),
        _ => None,
    })?;
    let parent = &info.declarations.definitions[owner];
    let field = parent.fresh_child_list.as_deref()?;
    let index = parent.fields.iter().position(|f| f.name == field)?;
    let list = *info.fields[owner].get(index)?;
    let Type::Class(child) = info.types.element(list)? else {
        return None;
    };
    if owner == child || !component.contains(&list) || !component.contains(&Type::Class(child)) {
        return None;
    }
    let mut traced = Vec::new();
    for id in [owner, child] {
        let class = &info.declarations.definitions[id];
        if !class.bases.is_empty()
            || !info.types.concrete_subclasses(id).is_empty()
            || class.dataclass.is_some()
            || class.forwarder.is_some()
            || info.types.is_value_struct(Type::Class(id))
            || !class.callback_fields.is_empty()
        {
            return None;
        }
        for (slot, &ty) in info.fields[id].iter().enumerate() {
            if !component.contains(&ty) {
                continue;
            }
            let declaration = class.fields.get(slot)?;
            if declaration.weak_proxy
                || !matches!(declaration.ty, crate::classes::FieldType::InitialStore(_))
                || if id == owner {
                    slot != index
                } else {
                    ty != Type::Class(owner)
                }
            {
                return None;
            }
            traced.push((id, slot));
        }
    }
    (traced.len() == 2).then_some(traced)
}

/// At most one mutable container separates records. Its aliases matter
/// to the collector, so it is a graph vertex in its own right. Restrict
/// dictionary keys to layouts which cannot themselves own a record.
fn traceable(types: &Types, field: Type) -> bool {
    let record = |ty| {
        let ty = types.payload(ty).unwrap_or(ty);
        matches!(ty, Type::Class(_))
            || types.members(ty).is_some_and(|arms| {
                arms.iter()
                    .all(|arm| matches!(arm, Type::Class(_) | Type::None))
            })
    };
    let ty = types.payload(field).unwrap_or(field);
    record(ty)
        || types.element(ty).is_some_and(record)
        || types
            .plain_dict(ty)
            .is_some_and(|(key, value)| matches!(key, Type::Int | Type::Str) && record(value))
}

pub(super) struct Children {
    pub(super) slot: usize,
    pub(super) target: TextRange,
    element: usize,
}

impl Children {
    pub(super) fn candidate(
        owner: usize,
        declarations: &Classes<'_>,
        fields: &[Vec<Type>],
        types: &Types,
    ) -> Option<Self> {
        let class = &declarations.definitions[owner];
        if class.dataclass.is_some()
            || class.generated_initializer
            || class.forwarder.is_some()
            || !class.can_instantiate()
            || !types.concrete_subclasses(owner).is_empty()
        {
            return None;
        }
        let index = class.initializer?;
        if class.method_origins[index] != class.definition {
            return None;
        }
        let init = &class.methods[index];
        let first = init.node().body().iter().find(|stmt| {
            !matches!(stmt.classify(),
            ast::StmtKind::Expr(s) if s.value().is_string_literal_expr())
        })?;
        let (target, rhs) = crate::classes::initializer_slot(init.node(), first)?;
        let receiver = init
            .node()
            .parameters()
            .iter_non_variadic()
            .next()?
            .name()
            .as_str();
        let name = crate::classes::receiver_field(target, receiver)?;
        let slot = class.fields.iter().position(|f| f.name == name)?;
        let field = &class.fields[slot];
        let Type::Class(element) = types.sequence_union_element(*fields[owner].get(slot)?)? else {
            return None;
        };
        // An inherited slot could be assigned through an upcast. A borrowed
        // list or an initializer publishing the receiver could already alias
        // another object. A comprehension allocates a private result.
        if (element != owner && !class.bases.contains(&element))
            || class
                .storage_base
                .is_some_and(|base| slot < fields[base].len())
            || field.default.is_some()
            || field.weak_proxy
            || !matches!(field.ty, crate::classes::FieldType::Annotation(_))
            || !matches!(rhs.classify(), ast::ExprKind::ListComp(_))
            || ast::helpers::any_over_expr(rhs, |e| {
                matches!(e.classify(),
                ast::ExprKind::Name(n) if n.id() == receiver)
            })
        {
            return None;
        }
        Some(Self {
            slot,
            target: target.range(),
            element,
        })
    }

    /// A child can be an earlier instance of this very class, or a
    /// different layout admitted by the annotated element type. Check
    /// every such layout for a second retaining path back to the owner.
    /// Recompute this proof after inferred fields acquire their types.
    pub(super) fn acyclic(&self, owner: usize, fields: &[Vec<Type>], types: &Types) -> bool {
        let mut pending = Vec::new();
        for ty in std::iter::once(&Type::Class(self.element))
            .chain(types.concrete_subclasses(self.element).iter())
        {
            let &Type::Class(id) = ty else { return false };
            for (slot, &field) in fields[id].iter().enumerate() {
                if id != owner || slot != self.slot {
                    pending.push(field);
                }
            }
        }
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            if !seen.insert(ty) {
                continue;
            }
            if let Type::Class(id) = ty {
                if id == owner {
                    return false;
                }
                pending.extend(fields[id].iter().copied());
                pending.extend(types.concrete_subclasses(id).iter().copied());
            } else {
                pending.extend(types.children(ty));
            }
        }
        true
    }
}

impl ClassInfo<'_> {
    pub(super) fn children_slot(&self, class: usize, field: usize) -> bool {
        self.child_sequences
            .get(&class)
            .is_some_and(|entry| entry.slot == field)
    }
}

/// Record source expressions that consume a list without exposing it as
/// a first-class value. Resolve len and zip at their actual use sites so
/// a shadowed callable cannot capture the list.
pub(super) fn reads(graph: &SourceGraph) -> HashSet<(ModuleId, TextRange)> {
    struct Consumers<'g> {
        graph: &'g SourceGraph,
        module: ModuleId,
        sites: HashSet<(ModuleId, TextRange)>,
    }
    impl Consumers<'_> {
        fn allow(&mut self, expr: ast::Expr<'_>) {
            if let ast::ExprKind::Attribute(attr) = expr.classify() {
                self.sites.insert((self.module, attr.range()));
            }
        }
    }
    impl<'a> Visitor<'a> for Consumers<'_> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            if let ast::StmtKind::For(loop_) = stmt.classify()
                && !loop_.is_async()
            {
                self.allow(loop_.iter());
            }
            walk_stmt(self, stmt.classify());
        }
        fn visit_comprehension(&mut self, clause: ast::Comprehension<'a>) {
            if !clause.is_async() {
                self.allow(clause.iter());
            }
            walk_comprehension(self, clause);
        }
        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            match expr.classify() {
                ast::ExprKind::Subscript(sub)
                    if sub.ctx() == ast::ExprContext::Load
                        && !matches!(sub.slice().classify(), ast::ExprKind::Slice(_)) =>
                {
                    self.allow(sub.value())
                }
                ast::ExprKind::Call(call)
                    if call
                        .arguments()
                        .args()
                        .iter()
                        .any(ast::Expr::is_attribute_expr)
                        && (self.graph.reads_builtin(self.module, call.func(), "len")
                            || self.graph.reads_builtin(self.module, call.func(), "zip")) =>
                {
                    for arg in call.arguments().args() {
                        self.allow(arg);
                    }
                }
                _ => {}
            }
            walk_expr(self, expr.classify());
        }
    }
    let mut visitor = Consumers {
        graph,
        module: graph.entry,
        sites: HashSet::new(),
    };
    for (module, source) in graph.modules.iter().enumerate() {
        visitor.module = module;
        visitor.visit_body(source.parsed.suite());
    }
    visitor.sites
}
