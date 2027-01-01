//! Infer storage from the checked initializer. Inherited methods are checked
//! for each receiver, but only the declaring class can choose a slot's type.
use super::*;
use crate::classes::FieldType;

mod sparse;

type Slot = (usize, usize);

impl ClassInfo<'_> {
    fn field_owner(&self, mut class: usize, field: usize) -> usize {
        let declarations = &self.declarations.definitions;
        while let Some(parent) = declarations[class].storage_base
            && field < declarations[parent].fields.len()
        {
            class = parent;
        }
        class
    }

    fn record_store_candidate(&self, class: usize, index: usize) -> bool {
        let record = &self.declarations.definitions[class];
        let field = &record.fields[index];
        record.dataclass.is_none()
            && record.enum_members.is_none()
            && !field.weak_proxy
            && matches!(field.ty, FieldType::Annotation(_))
            && !self
                .parent_links
                .get(&class)
                .is_some_and(|&(slot, _)| slot == index)
            && !self
                .child_sequences
                .get(&class)
                .is_some_and(|children| children.slot == index)
            && matches!(self.types.payload(self.fields[class][index]),Some(Type::Class(id)) if self.declarations.definitions.get(id).is_some_and(|d| d.storage_base.is_some()))
    }

    /// Only a declared, independently owned IO[Any] field can acquire
    /// extra stream tags. A binary or text-only contract stays exact.
    fn stream_store_candidate(&self, class: usize, index: usize) -> bool {
        let layout = self.fields[class][index];
        let stream = self.types.payload(layout).unwrap_or(layout);
        if !(self.types.is_io_union(stream)
            || (matches!(stream, Type::Union(_))
                && self.types.stream_widens(self.types.io_union(), stream)))
        {
            return false;
        }
        self.independent_annotation(class, index)
    }

    fn independent_annotation(&self, class: usize, index: usize) -> bool {
        let record = &self.declarations.definitions[class];
        let field = &record.fields[index];
        record.dataclass.is_none()
            && record.enum_members.is_none()
            && !field.weak_proxy
            && field.default.is_none()
            && matches!(field.ty, FieldType::Annotation(_))
            && !self
                .parent_links
                .get(&class)
                .is_some_and(|&(slot, _)| slot == index)
            && !self
                .child_sequences
                .get(&class)
                .is_some_and(|children| children.slot == index)
    }

    /// Grow the set of actual descriptors monotonically. Both handle
    /// tags remain valid. Never add absence to a required field or
    /// infer a record layout from a cast or protocol spelling.
    pub(in crate::frontend) fn stream_store_layout(
        &self,
        current: Type,
        value: Type,
    ) -> Option<Type> {
        let optional = self.types.payload(current);
        let into = optional.unwrap_or(current);
        let source = self.types.payload(value);
        if !matches!(into, Type::Union(_)) || (source.is_some() && optional.is_none()) {
            return None;
        }
        let actual = source.unwrap_or(value);
        let mut records = self.types.stream_records(actual)?;
        if !self.types.is_io_union(into) {
            if !self.types.stream_widens(self.types.io_union(), into) {
                return None;
            }
            records.extend(self.types.stream_records(into)?);
        }
        let wide = self.types.record_stream(records)?;
        (wide != into).then(|| {
            if optional.is_some() {
                self.types.optional(wide)
            } else {
                wide
            }
        })
    }

    /// A declared literal inside an immutable tuple refines a scalar
    /// without changing its representation. When a writer has only the
    /// scalar type, retain that fact for every future reader. Never use
    /// a broad store to manufacture a narrower literal domain.
    pub(in crate::frontend) fn tuple_store_layout(
        &self,
        current: Type,
        value: Type,
    ) -> Option<Type> {
        if current == value {
            return None;
        }
        let optional = self.types.payload(current);
        let into = optional.unwrap_or(current);
        if !self.types.is_plain_tuple(into) {
            return None;
        }
        let source = match self.types.payload(value) {
            Some(_) if optional.is_none() => return None,
            Some(ty) => ty,
            None => value,
        };
        if !self.types.is_plain_tuple(source) {
            return None;
        }
        let mut slots = self.types.fields(into)?;
        let inputs = self.types.fields(source)?;
        if inputs.len() != slots.len() {
            return None;
        }
        let mut changed = false;
        for (slot, input) in slots.iter_mut().zip(inputs) {
            if *slot == input || literals::domain_fits(self.types, input, *slot) {
                continue;
            }
            if !matches!(input, Type::Int | Type::Str | Type::Bool)
                || !literals::domain_fits(self.types, *slot, input)
            {
                return None;
            }
            *slot = input;
            changed = true;
        }
        changed.then(|| {
            let widened = self.types.tuple(slots);
            if optional.is_some() {
                self.types.optional(widened)
            } else {
                widened
            }
        })
    }

    fn tuple_store_candidate(&self, class: usize, index: usize) -> bool {
        let layout = self.fields[class][index];
        let tuple = self.types.payload(layout).unwrap_or(layout);
        self.types.is_plain_tuple(tuple)
            && self.types.fields(tuple).is_some_and(|fields| {
                fields.iter().any(|item| {
                    matches!(
                        item,
                        Type::IntLiteral(_) | Type::StrLiteral(_) | Type::BoolLiteral(_)
                    )
                })
            })
            && self.independent_annotation(class, index)
    }

    pub(super) fn has_record_store_candidates(&self) -> bool {
        // Only a declared field can be widened. The physical layout may
        // also contain cached getter results or unittest setup state.
        self.declarations
            .definitions
            .iter()
            .enumerate()
            .any(|(class, record)| {
                (0..record.fields.len()).any(|field| {
                    self.record_store_candidate(class, field)
                        || self.stream_store_candidate(class, field)
                        || self.tuple_store_candidate(class, field)
                })
            })
    }

    // A storage parent contains the common prefix. An ABC registration,
    // a sibling and an equally shaped unrelated record supply no such proof.
    pub(in crate::frontend) fn record_store_layout(
        &self,
        current: Type,
        value: Type,
    ) -> Option<Type> {
        let (Type::Class(mut child), Type::Class(parent)) = (self.types.payload(current)?, value)
        else {
            return None;
        };
        while let Some(base) = self.declarations.definitions.get(child)?.storage_base {
            if base == parent {
                return Some(self.types.optional(value));
            }
            child = base;
        }
        None
    }

    pub(super) fn pending_field(&self) -> Option<Slot> {
        self.fields.iter().enumerate().find_map(|(class, fields)| {
            fields
                .iter()
                .position(|&ty| ty == Type::Unrepresented)
                .map(|field| (class, field))
        })
    }

    pub(super) fn unresolved_field(&self, graph: &SourceGraph, (class, index): Slot) -> Report {
        let class = &self.declarations.definitions[self.field_owner(class, index)];
        let field = &class.fields[index];
        graph.modules[field.module].diagnostic(
            &field.ty,
            &format!("cannot infer a fixed native type for '{}.{}'. Annotate the field or pass a concrete value to the constructor", class.name, field.name),
        ).classified(Kind::UnsupportedRepresentation)
    }
}

impl Inference {
    pub(super) fn document_field(
        &self,
        classes: &ClassInfo,
        class: usize,
        field: usize,
        layout: Type,
    ) {
        self.field_updates
            .borrow_mut()
            .insert((classes.field_owner(class, field), field), layout);
    }

    pub(super) fn apply_field_updates(
        &self,
        classes: &mut ClassInfo,
        graph: &SourceGraph,
    ) -> StdResult<(), Report> {
        let updates = self.field_updates.take();
        let late = self.late_slots.take();
        // A wider signature invalidates provisional fields along with returns.
        // For example a call supplying a None default's payload also changes
        // derived fields such as a list containing that optional value.
        let revisit = self.widened.get();
        if updates.is_empty() && late.is_empty() && !revisit {
            return Ok(());
        }
        let mut changed = false;
        for ((id, name), ty) in late {
            let field =
                unittest_setup::Field::inferred(&mut classes.fields[id], classes.types, ty, graph);
            classes.setup_fields[id].insert(name, field);
            changed = true;
        }
        for (class, declaration) in classes.declarations.definitions.iter().enumerate() {
            for (field, source) in declaration.fields.iter().enumerate() {
                let ty = if revisit && matches!(source.ty, FieldType::InitialStore(_)) {
                    Type::Unrepresented
                } else if let Some(&ty) = updates.get(&(classes.field_owner(class, field), field)) {
                    ty
                } else {
                    continue;
                };
                let prior = classes.fields[class][field];
                if prior != ty
                    && (classes
                        .types
                        .payload(ty)
                        .is_some_and(|value| classes.record_store_layout(prior, value) == Some(ty))
                        || classes.tuple_store_layout(prior, ty) == Some(ty))
                {
                    classes.widened_record_fields.insert((class, field));
                    for signature in classes.methods[class].values() {
                        if signature.returns == prior
                            && let Some(context) = signature.method
                            && context.kind(classes.declarations)
                                == crate::classes::MethodKind::Instance
                            && let Some(method) = declaration.methods.get(context.index)
                            && returns_field(method.node(), &source.name)
                        {
                            let mut pending = self.pending.borrow_mut();
                            let slot = &mut pending[signature.id];
                            if matches!(slot.discovery, ReturnDiscovery::Declared) {
                                slot.returns = Some(ty);
                            }
                        }
                    }
                }
                let payload = classes.types.payload(ty).unwrap_or(ty);
                if prior != ty && classes.types.stream_records(payload).is_some() {
                    // A cached getter may also open a fresh file on a
                    // cache miss. Only the direct field return supplies
                    // this hint. All other exits must fit the new result.
                    for signature in classes.methods[class].values() {
                        if let Some(context) = signature.method
                            && context.kind(classes.declarations)
                                == crate::classes::MethodKind::Instance
                            && let Some(method) = declaration.methods.get(context.index)
                            && method.node().decorator_list().is_empty()
                            && !signature.asynchronous
                            && !self.generics.borrow().contains_key(&signature.id)
                            && returns_stream_field(
                                method.node(),
                                &source.name,
                                graph,
                                declaration.method_origins[context.index].module,
                            )
                        {
                            let mut pending = self.pending.borrow_mut();
                            let slot = &mut pending[signature.id];
                            if matches!(slot.discovery, ReturnDiscovery::Declared)
                                && let Some(layout) = classes.stream_store_layout(
                                    slot.returns.unwrap_or(signature.returns),
                                    payload,
                                )
                            {
                                slot.returns = Some(layout);
                            }
                        }
                    }
                }
                changed |= prior != ty;
                classes.fields[class][field] = ty;
            }
        }
        if changed {
            classes.validate_fields(graph)?;
            self.layout_changed();
        }
        Ok(())
    }
}

/// Keep a field's full IO representation when a direct read supplies
/// one of a method's return paths. Builtin iter also returns the original
/// stream on success. Never forward through a rebound self or a shadowed iter.
fn returns_stream_field(
    function: ast::StmtFunctionDef<'_>,
    name: &str,
    graph: &SourceGraph,
    module: ModuleId,
) -> bool {
    let Some(first) = function.parameters().iter_non_variadic().next() else {
        return false;
    };
    let receiver = first.name().as_str();
    !crate::narrowing::assigned_names(function.body()).contains(receiver)
        && crate::analysis::explicit_returns(function)
            .iter()
            .any(|ret| {
                let value = match ret.value() {
                    items0
                        if let Some(ast::ExprKind::Call(call)) = items0.map(|node|node.classify()) && call.arguments().keywords().is_empty()
                            && call.arguments().args().len() == 1
                            && graph.reads_builtin(module, call.func(), "iter") =>
                    {
                        call.arguments().args().first()
                    }
                    other => other,
                };
                matches!(value.map(|node|node.classify()), Some(ast::ExprKind::Attribute(field))
                if field.attr().as_str() == name
                    && matches!(&field.value().classify(), ast::ExprKind::Name(n) if n.id() == receiver))
            })
}

/// Only a direct projection of this receiver field (or absence) can
/// inherit its storage result. Never change unrelated method contracts.
fn returns_field(function: ast::StmtFunctionDef<'_>, name: &str) -> bool {
    struct Returns<'a> {
        receiver: &'a str,
        name: &'a str,
        seen: bool,
        other: bool,
    }
    impl<'ast> Visitor<'ast> for Returns<'_> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
            match stmt.classify() {
                ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_) => {}
                ast::StmtKind::Return(ret) => match ret.value() {
                    None => {}
                    Some(v) if v.is_none_literal_expr() => {}
                    items0
                        if let Some(ast::ExprKind::Attribute(field)) =
                            items0.map(|node| node.classify())
                            && field.attr().as_str() == self.name
                            && matches!(field.value().classify(),ast::ExprKind::Name(n) if n.id()==self.receiver) =>
                    {
                        self.seen = true
                    }
                    _ => self.other = true,
                },
                _ => walk_stmt(self, stmt.classify()),
            }
        }
    }
    let Some(first) = function.parameters().iter_non_variadic().next() else {
        return false;
    };
    let receiver = first.name().as_str();
    if crate::narrowing::assigned_names(function.body()).contains(receiver) {
        return false;
    }
    let mut returns = Returns {
        receiver,
        name,
        seen: false,
        other: false,
    };
    returns.visit_body(function.body());
    returns.seen && !returns.other
}

impl Checker<'_> {
    /// Private storage on a single ordinary dictionary layout. A later
    /// round rechecks each store through the standard presence protocol.
    /// Lists of records need an ownership proof and are excluded here.
    pub(in crate::frontend) fn infer_late_attribute(
        &self,
        receiver: Type,
        attribute: ast::ExprAttribute<'_>,
        ty: Type,
    ) -> Result<(), String> {
        let (Some(inference), Type::Class(id)) = (self.inference, receiver) else {
            return Ok(());
        };
        let name = attribute.attr().as_str();
        let class = &self.classes.declarations.definitions[id];
        if class.fixed_slots
            || !class.pending_slots.contains(name)
            || class.fields.iter().any(|field| field.name == name)
        {
            return Ok(());
        }
        let scalar = |item| {
            matches!(
                item,
                Type::Int | Type::Str | Type::Bool | Type::Float | Type::Bytes
            )
        };
        if !scalar(ty)
            && !self
                .types
                .element(ty)
                .is_some_and(|item| scalar(item) && self.types.list(item) == ty)
        {
            return Ok(());
        }
        inference
            .late_slots
            .borrow_mut()
            .entry((id, name.to_owned()))
            .or_insert(ty);
        Err(Failure::Pending {
            dependency: Dependency::Field,
            module: self.module,
            range: attribute.range(),
        })
    }

    pub(in crate::frontend) fn read_field_type(
        &self,
        class: usize,
        field: usize,
    ) -> Result<Type, String> {
        match self.classes.fields[class][field] {
            Type::Unrepresented => {
                // Earlier stores in this body can feed later stores in one pass.
                let slot = (self.classes.field_owner(class, field), field);
                if let Some(inference) = self.inference
                    && let Some(&ty) = inference.field_updates.borrow().get(&slot)
                {
                    return Ok(ty);
                }
                let field = &self.classes.declarations.definitions[class].fields[field];
                Err(Failure::Pending {
                    dependency: Dependency::Field,
                    module: field.module,
                    range: field.ty.range(),
                })
            }
            ty => Ok(ty),
        }
    }

    /// A fresh container in a constructor can take its item type from
    /// a subsequent insertion. Only inspect literal values and simple
    /// fields on the same receiver. The normal checker still validates
    /// every access and store in Python evaluation order.
    pub(in crate::frontend) fn initial_container(
        &self,
        target: ast::Expr<'_>,
        rhs: ast::Expr<'_>,
    ) -> Option<Type> {
        let attr = target.as_attribute_expr()?;
        if rhs.is_none_literal_expr()
            || matches!(rhs.classify(), ast::ExprKind::ListComp(c) if c.elt().is_none_literal_expr())
        {
            return self.sparse_context(attr, rhs);
        }
        let list = rhs
            .as_list_expr()
            .is_some_and(|items| items.elts().is_empty());
        if !list && !self.empty_constructor(rhs, "set") {
            return None;
        }
        let id = self.class?;
        let record = &self.classes.declarations.definitions[id];
        let name = attr.attr().as_str();
        let index = record.fields.iter().position(|f| f.name == name)?;
        if self.classes.fields[id][index] != Type::Unrepresented
            || !self.field_defining_store(id, index, attr)
        {
            return None;
        }
        let init = &record.methods[record.initializer?];
        let receiver = init
            .node()
            .parameters()
            .iter_non_variadic()
            .next()?
            .name()
            .as_str();
        let field = crate::classes::receiver_field;
        if field(target, receiver)? != name {
            return None;
        }
        let hint = |item: ast::Expr<'_>| literals::scalar_hint(self.graph, self.module, item);
        for stmt in init.node().body() {
            let ast::StmtKind::Expr(statement) = stmt.classify() else {
                continue;
            };
            let Some(call) = statement.value().as_call_expr() else {
                continue;
            };
            let Some(method) = call.func().as_attribute_expr() else {
                continue;
            };
            if method.attr().as_str() != if list { "append" } else { "add" }
                || field(method.value(), receiver) != Some(name)
                || !call.arguments().keywords().is_empty()
                || stmt.start() <= target.start()
            {
                continue;
            }
            let Some([arg]) = call.arguments().args().as_array() else {
                continue;
            };
            let ty = if let Some(from) = field(arg, receiver) {
                init.node().body().iter().find_map(|s| {
                    let ast::StmtKind::Assign(store) = s.classify() else {
                        return None;
                    };
                    let [dest] = store.targets().as_array()?;
                    if store.start() >= stmt.start() || field(dest, receiver) != Some(from) {
                        return None;
                    }
                    hint(store.value())
                })
            } else {
                hint(arg)
            };
            if let Some(item @ (Type::Int | Type::Str | Type::Bytes)) = ty {
                return Some(if list {
                    self.types.list(item)
                } else {
                    self.types.set(item)
                });
            }
        }
        None
    }

    fn field_defining_store(
        &self,
        class: usize,
        field: usize,
        target: ast::ExprAttribute<'_>,
    ) -> bool {
        let declaration = &self.classes.declarations.definitions[class].fields[field];
        declaration.module == self.module
            && matches!(declaration.ty, FieldType::InitialStore(range) if range == target.range())
            && self.classes.field_owner(class, field) == class
    }

    pub(in crate::frontend) fn field_store_type(
        &self,
        class: usize,
        field: usize,
        target: ast::ExprAttribute<'_>,
        value: Type,
    ) -> Result<Type, String> {
        let current = self.classes.fields[class][field];
        let Some(inference) = self.inference else {
            return Ok(current);
        };
        let owner = self.classes.field_owner(class, field);
        if self.classes.tuple_store_layout(current, value).is_some()
            && self.classes.independent_annotation(owner, field)
            && self.classes.independent_annotation(class, field)
        {
            // Join against earlier writes in this round as well as the
            // published layout. Two branches can widen different positions.
            let mut writes = inference.field_updates.borrow_mut();
            let slot = writes.entry((owner, field)).or_insert(current);
            *slot = self
                .classes
                .tuple_store_layout(*slot, value)
                .unwrap_or(*slot);
            return Ok(*slot);
        }
        if let Some(proposed) = self.classes.stream_store_layout(current, value)
            && self.classes.stream_store_candidate(owner, field)
            && self.classes.stream_store_candidate(class, field)
        {
            // Parallel branch writes and subclass copies contribute to
            // the same declaring slot. validate_fields rechecks cycles
            // after publication, before any layout reaches codegen.
            let mut writes = inference.field_updates.borrow_mut();
            let slot = writes.entry((owner, field)).or_insert(current);
            *slot = self
                .classes
                .stream_store_layout(*slot, proposed)
                .unwrap_or(*slot);
            return Ok(*slot);
        }
        if self.classes.record_store_candidate(owner, field)
            && self.classes.record_store_candidate(class, field)
            && let Some(proposed) = self.classes.record_store_layout(current, value)
        {
            let mut writes = inference.field_updates.borrow_mut();
            let slot = writes.entry((owner, field)).or_insert(proposed);
            if self.classes.record_store_layout(*slot, value).is_some() {
                *slot = proposed;
            }
            return Ok(*slot);
        }
        if value == Type::BuiltinClass
            && self.types.unary_object_callback(current)
            && self.class == Some(class)
            && self.classes.field_owner(class, field) == class
            && let declaration = &self.classes.declarations.definitions[class]
            && declaration.definition.module == self.module
            && let Some(init) = declaration.initializer
            && declaration.methods[init]
                .range()
                .contains_range(target.range())
        {
            inference
                .field_updates
                .borrow_mut()
                .insert((class, field), value);
            return Ok(value);
        }
        if current == Type::JsonObject {
            let layout = if documents::object_dict(self.types, value) {
                Some(value)
            } else if matches!(value, documents::ANY | documents::MAP) {
                Some(documents::MAP)
            } else {
                None
            };
            if let Some(layout) = layout {
                inference.document_field(self.classes, class, field, layout);
                return Ok(layout);
            }
        }
        if current == Type::Unrepresented && self.field_defining_store(class, field, target) {
            let ty = if matches!(value, Type::StrLiteral(_)) {
                Type::Str
            } else {
                value
            };
            let record = &self.classes.declarations.definitions[class];
            let callback = record.callback_fields.contains(&record.fields[field].name);
            let supported = if callback {
                matches!(ty, Type::Callable(_)) && self.types.signature(ty).is_some()
            } else {
                native_field(self.types, ty)
            };
            if supported {
                inference
                    .field_updates
                    .borrow_mut()
                    .insert((class, field), ty);
                return Ok(ty);
            }
        }
        self.read_field_type(class, field)
    }
}

/// Internal temporaries (iterators, open scopes, callable captures, etc.) have
/// native IR types, but don't all support storage in an independently owned record.
fn native_field(types: &Types, root: Type) -> bool {
    // These objects already support independently owned annotated fields.
    // Infer the same layout for a direct store, without admitting containers.
    if matches!(
        root,
        Type::ExitStack
            | Type::BytesIO
            | Type::StringIO
            | Type::BinaryIO
            | Type::TextIO
            | Type::TextWrapper
    ) {
        return true;
    }
    let mut todo = vec![root];
    let mut seen = HashSet::new();
    while let Some(ty) = todo.pop() {
        match ty {
            Type::None
            | Type::Bool
            | Type::Int
            | Type::Float
            | Type::Str
            | Type::StrLiteral(_)
            | Type::Bytes
            | Type::ByteArray
            | Type::Class(_)
            | Type::Enum(_)
            | Type::IntEnum(_)
            | Type::StrEnum(_)
            | Type::ExceptionClasses
            | Type::ListInt => {}
            Type::Union(_) if ty == types.int_or_float() => {}
            Type::List(_) | Type::Tuple(_) | Type::Dict(_) | Type::Set(_) | Type::Optional(_) => {
                if seen.insert(ty) {
                    todo.extend(types.children(ty));
                }
            }
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn hidden_slots_do_not_participate_in_field_widening() {
        let source = include_str!("../../../../../tests/fixtures/dataclasses/cached_properties.py");
        for reachable_only in [false, true] {
            let options = crate::CompileOptions {
                reachable_only,
                ..Default::default()
            };
            crate::compile(source, &options).unwrap();
        }
    }
}
