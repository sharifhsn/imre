//! Module values with ordered initialization and typed storage.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use super::*;

type ClassLiteral = (Option<ModuleId>, Rc<[String]>);

/// What the stores to rebindable `T | None` module cells have shown. It outlives one
/// lowering, so it holds only types that are not interned per lowering.
#[derive(Default)]
pub(super) struct CellFacts {
    /// Cells that start as None, with the type a later store gives them.
    payloads: HashMap<DefinitionId, Type>,
    /// Cells that a store after initialization can set back to None.
    nullable: HashSet<DefinitionId>,
}

impl CellFacts {
    /// Grows when the program must be lowered again.
    pub(super) fn len(&self) -> usize {
        self.payloads.len() + self.nullable.len()
    }
}

pub(super) type OptionalCells = Rc<RefCell<CellFacts>>;

struct ModuleSlot {
    index: usize,
    provisional_return: bool,
}

#[derive(Default)]
pub(super) struct ModuleValues {
    /// A reached initializer may still be waiting for a callee during this inference round.
    waiting: RefCell<HashMap<DefinitionId, Failure>>,
    pub(super) registered_initializers: bool,
    /// A concrete source read supplies the registered function's ordinary Python binding.
    pub(super) missing_bindings: RefCell<std::collections::BTreeMap<usize, Diagnostic>>,
    pub(super) class_data: RefCell<class_data::Storage>,
    /// The current body or initializer used a return that can still change this round.
    pub(super) provisional_return: Cell<bool>,
    /// The `a, b = value` statement whose targets are being stored as module values.
    unpacking: Cell<Option<DefinitionId>>,
    definitions: RefCell<HashMap<(DefinitionId, usize), ModuleSlot>>,
    container_origins: RefCell<HashMap<usize, ValueSource>>,
    /// Readers of an inferred cell must agree on its layout across functions.
    object_cells: Rc<RefCell<HashSet<DefinitionId>>>,
    optional_cells: Option<OptionalCells>,
    /// atexit callbacks by registration index, as (function, return type).
    pub(super) atexit: RefCell<Vec<(usize, Type)>>,
    class_slots: RefCell<HashMap<(DefinitionId, usize), usize>>,
    pub(super) unittest_skips: RefCell<HashMap<(DefinitionId, usize), (usize, usize)>>,
    literal_tuples: RefCell<HashMap<ClassLiteral, usize>>,
    types: RefCell<Vec<Type>>,
    regex_globals: RefCell<HashMap<usize, regex::CaptureLayout>>,
    /// Physical functions published in a module slot, in execution order.
    slot_functions: RefCell<HashMap<usize, Vec<usize>>>,
}

impl ModuleValues {
    pub(super) fn for_initializers(
        registered_initializers: bool,
        inference: &inference::Inference,
    ) -> Self {
        Self {
            registered_initializers,
            object_cells: Rc::clone(&inference.object_cells),
            optional_cells: inference.optional_cells.clone(),
            ..Self::default()
        }
    }

    /// Each declaration owns a single tuple for its entire class lifetime,
    /// including references through aliases and subclasses.
    fn initialize_class_tuples(
        &self,
        definition: DefinitionId,
        class: &crate::classes::Class,
        types: &Types,
    ) -> Vec<Statement> {
        let mut tuples: Vec<_> = class
            .static_bindings
            .values()
            .filter_map(|value| match value {
                crate::classes::ClassValue::Strings {
                    owner,
                    ordinal,
                    values,
                    literal,
                } if *owner == definition => Some((*ordinal, values, *literal)),
                _ => None,
            })
            .collect();
        tuples.sort_unstable_by_key(|(ordinal, ..)| *ordinal);
        tuples.dedup_by_key(|(ordinal, ..)| *ordinal);
        let mut slots = self.types.borrow_mut();
        tuples
            .into_iter()
            .filter_map(|(ordinal, values, literal)| {
                let ty = types.tuple(vec![Type::Str; values.len()]);
                let slot = slots.len();
                // CPython shares literal constants within one compilation unit;
                // the empty tuple is shared across units as well.
                if literal {
                    let key = (
                        (!values.is_empty()).then_some(definition.module),
                        Rc::clone(values),
                    );
                    let existing = *self.literal_tuples.borrow_mut().entry(key).or_insert(slot);
                    if existing != slot {
                        self.class_slots
                            .borrow_mut()
                            .insert((definition, ordinal), existing);
                        return None;
                    }
                }
                slots.push(ty);
                assert!(
                    self.class_slots
                        .borrow_mut()
                        .insert((definition, ordinal), slot)
                        .is_none()
                );
                let tuple = Expr {
                    ty,
                    kind: ExprKind::Tuple(
                        values
                            .iter()
                            .map(|value| Expr {
                                ty: Type::Str,
                                kind: ExprKind::Str(value.clone()),
                            })
                            .collect(),
                    ),
                };
                Some(Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::GlobalSet(slot), vec![tuple]),
                }))
            })
            .collect()
    }

    pub(super) fn class_value(&self, owner: DefinitionId, ordinal: usize) -> Option<Expr> {
        let slot = *self.class_slots.borrow().get(&(owner, ordinal))?;
        Some(self.slot_value(slot))
    }

    pub(super) fn slot_value(&self, slot: usize) -> Expr {
        Expr {
            ty: self.types.borrow()[slot],
            kind: ExprKind::Builtin(Builtin::GlobalGet(slot), vec![]),
        }
    }

    pub(super) fn container_origin(&self, value: &Expr) -> Option<ValueSource> {
        match &value.kind {
            ExprKind::Builtin(Builtin::GlobalGet(slot), _) => {
                self.container_origins.borrow().get(slot).cloned()
            }
            _ => None,
        }
    }

    /// The current fact count, when a rebindable cell still holds only None.
    pub(super) fn unwidened_cells(&self, types: &Types) -> Option<usize> {
        let facts = self.optional_cells.as_ref()?;
        self.types
            .borrow()
            .iter()
            .any(|&ty| types.element(ty) == Some(Type::None))
            .then(|| facts.borrow().len())
    }

    pub(super) fn cells_widened_since(&self, count: usize) -> bool {
        self.optional_cells
            .as_ref()
            .is_some_and(|facts| facts.borrow().len() != count)
    }

    fn publish_function(&self, slot: usize, function: usize) {
        self.slot_functions
            .borrow_mut()
            .entry(slot)
            .or_default()
            .push(function);
    }

    fn stored_functions(&self, value: &Expr) -> Option<std::cell::Ref<'_, Vec<usize>>> {
        let ExprKind::Builtin(Builtin::GlobalGet(slot), _) = &value.kind else {
            return None;
        };
        std::cell::Ref::filter_map(self.slot_functions.borrow(), |slots| slots.get(slot)).ok()
    }

    fn saved_function(&self, value: &Expr) -> Option<usize> {
        match &value.kind {
            ExprKind::Builtin(Builtin::StaticFunction(function), _) => Some(*function),
            _ => self.stored_functions(value)?.last().copied(),
        }
    }

    pub(super) fn invoked_functions(&self, value: &Expr) -> Option<std::cell::Ref<'_, Vec<usize>>> {
        let ExprKind::Invoke { callable, .. } = &value.kind else {
            return None;
        };
        self.stored_functions(callable)
    }

    pub(super) fn reserve(&self, ty: Type) -> usize {
        let mut slots = self.types.borrow_mut();
        let next = slots.len();
        slots.push(ty);
        next
    }

    /// Resolves storage only after the defining initializer has been checked.
    fn read(&self, definition: DefinitionId, member: usize) -> Result<Option<Expr>, String> {
        if let Some(wait) = self.waiting.borrow().get(&definition) {
            return Err(wait.clone());
        }
        Ok(self
            .definitions
            .borrow()
            .get(&(definition, member))
            .map(|slot| {
                if slot.provisional_return {
                    self.provisional_return.set(true);
                }
                self.slot_value(slot.index)
            }))
    }

    pub(super) fn slot(&self, definition: DefinitionId, member: usize) -> Option<usize> {
        self.definitions
            .borrow()
            .get(&(definition, member))
            .map(|slot| slot.index)
    }

    fn insert(&self, definition: DefinitionId, ty: Type) -> usize {
        self.insert_member(definition, 0, ty)
    }

    fn insert_member(&self, definition: DefinitionId, member: usize, ty: Type) -> usize {
        let mut types = self.types.borrow_mut();
        let slot = types.len();
        types.push(ty);
        assert!(
            self.definitions
                .borrow_mut()
                .insert(
                    (definition, member),
                    ModuleSlot {
                        index: slot,
                        provisional_return: self.provisional_return.get(),
                    }
                )
                .is_none()
        );
        slot
    }

    pub(super) fn types(&self) -> std::cell::Ref<'_, Vec<Type>> {
        self.types.borrow()
    }

    pub fn into_types(self) -> Vec<Type> {
        self.types.into_inner()
    }

    pub(super) fn regex_groups(&self, pattern: &Expr) -> Option<regex::CaptureLayout> {
        match &pattern.kind {
            ExprKind::Builtin(Builtin::RegexCompile { pattern, .. }, _) => {
                Some(regex::CaptureLayout(pattern.clone()))
            }
            ExprKind::Builtin(Builtin::GlobalGet(slot), _) => {
                self.regex_globals.borrow().get(slot).cloned()
            }
            _ => None,
        }
    }
}

/// Whether a function body statement, or one nested in its blocks, is `global`.
pub(super) fn declares_global(statement: &ast::Stmt) -> bool {
    let suite = |body: &[ast::Stmt]| body.iter().any(declares_global);
    match statement {
        ast::Stmt::Global(_) => true,
        ast::Stmt::If(node) => {
            suite(&node.body)
                || node
                    .elif_else_clauses
                    .iter()
                    .any(|clause| suite(&clause.body))
        }
        ast::Stmt::For(node) => suite(&node.body) || suite(&node.orelse),
        ast::Stmt::While(node) => suite(&node.body) || suite(&node.orelse),
        ast::Stmt::With(node) => suite(&node.body),
        ast::Stmt::Try(node) => {
            suite(&node.body)
                || suite(&node.orelse)
                || suite(&node.finalbody)
                || node.handlers.iter().any(|handler| {
                    let ast::ExceptHandler::ExceptHandler(handler) = handler;
                    suite(&handler.body)
                })
        }
        _ => false,
    }
}

struct Checkpoint {
    statement: usize,
    body: Range<usize>,
    initialized: usize,
    definitions: HashSet<DefinitionId>,
    binding_reads: HashSet<DefinitionId>,
}

impl Checkpoint {
    fn record(
        output: Option<&mut Vec<Self>>,
        statement: usize,
        body: Range<usize>,
        initialized: usize,
        available: &HashSet<DefinitionId>,
        reads: &mut HashSet<DefinitionId>,
    ) {
        let binding_reads = std::mem::take(reads);
        if let Some(checkpoints) = output {
            checkpoints.push(Self {
                statement,
                body,
                initialized,
                definitions: available.clone(),
                binding_reads,
            });
        }
    }
}

impl Checker<'_> {
    pub(super) fn read_module_value(
        &self,
        definition: DefinitionId,
        member: Option<usize>,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let storage = self
            .globals
            .read(definition, member.unwrap_or(0))?
            .ok_or_else(|| {
                error(
                    self.source,
                    at,
                    "module value is not initialized on this path",
                )
            })?;
        if member.is_none()
            && !matches!(storage.ty, Type::Callable(_))
            && self.graph.modules[definition.module]
                .rebound_values
                .contains(&definition.statement)
        {
            if self.globals.object_cells.borrow().contains(&definition) {
                self.require_registered_operation(at)?;
                return Ok(Expr::unrepresented());
            }
            return Ok(Expr {
                ty: self.types.element(storage.ty).expect("module cell"),
                kind: ExprKind::Builtin(Builtin::ListGet(None), vec![storage, Expr::integer(0)]),
            });
        }
        self.container_read(storage, at)
    }

    /// Execute assignments in the class namespace at the definition's source position.
    /// A class local is visible to later initializers, but inherited names are not.
    fn initialize_class_values(
        &mut self,
        definition: DefinitionId,
        class_id: usize,
        available: &HashSet<DefinitionId>,
        mut body: Option<&mut Vec<Statement>>,
        mut checkpoints: Option<&mut Vec<Checkpoint>>,
    ) -> Result<(), String> {
        use crate::classes::ClassValue;
        let class = &self.classes.declarations.definitions[class_id];
        for (index, skip) in class.skip_decorators.iter().enumerate() {
            if !self.unittest_case(class_id) {
                return Err(error(
                    self.source,
                    class.node.as_ref(),
                    "native unittest class skip decorators require TestCase",
                ));
            }
            let start = body.as_deref().map_or(0, Vec::len);
            let initialized = self.globals.types.borrow().len();
            let condition = self.class_skip_condition(&skip.condition)?;
            self.expect(Type::Bool, condition.ty, &skip.condition)?;
            let reason = self.expr(&skip.reason)?;
            self.expect(Type::Str, reason.ty, &skip.reason)?;
            let flag_slot = self.globals.reserve(Type::Bool);
            let reason_slot = self.globals.reserve(Type::Str);
            self.globals
                .unittest_skips
                .borrow_mut()
                .insert((definition, index), (flag_slot, reason_slot));
            if let Some(body) = body.as_deref_mut() {
                let flag = if skip.unless {
                    Expr::not(condition)
                } else {
                    condition
                };
                body.push(Statement::store_global(flag_slot, flag));
                body.push(Statement::store_global(reason_slot, reason));
            }
            Checkpoint::record(
                checkpoints.as_deref_mut(),
                definition.statement,
                start..body.as_deref().map_or(0, Vec::len),
                initialized,
                available,
                self.class_reads.get_mut(),
            );
        }
        if !class
            .static_bindings
            .values()
            .any(|v| matches!(v, ClassValue::Runtime { owner, .. } if *owner == definition))
        {
            return self.inherit_class_data(class_id, body);
        }
        let mut locals = Vec::new();
        let initial_doc = (self.graph.python_optimization() < 2)
            .then(|| docstring(&class.node.body))
            .flatten()
            .map(ClassValue::String);
        for (ordinal, stmt) in class.node.body.iter().enumerate() {
            let (name, binding) = match stmt {
                ast::Stmt::Expr(_) if ordinal == 0 => ("__doc__", initial_doc.as_ref()),
                _ => {
                    let Some((target, _, _)) = crate::classes::data_assignment(stmt) else {
                        continue;
                    };
                    (
                        target.id.as_str(),
                        class.static_bindings.get(target.id.as_str()),
                    )
                }
            };
            let start = body.as_deref().map_or(0, Vec::len);
            let initialized = self.globals.types.borrow().len();
            let value = match binding {
                Some(ClassValue::Runtime { owner, ordinal: at })
                    if *owner == definition
                        && *at == ordinal
                        && let Some((_, source, annotation)) =
                            crate::classes::data_assignment(stmt) =>
                {
                    if class_scoped_child(source)
                        && !(matches!(source, ast::Expr::DictComp(_))
                            && !ast::helpers::any_over_expr(source, |expr| {
                                expr.as_name_expr().is_some_and(|n| {
                                    self.shadowing_locals.contains(n.id.as_str())
                                        || n.id == "__class__"
                                })
                            }))
                    {
                        return Err(error(
                            self.source,
                            source,
                            "nested scopes in a class initializer are unsupported",
                        ));
                    }
                    // `NAME: T = value` declares the attribute's type: the value, an
                    // override in a subclass and a store through an instance all have it.
                    let declared = annotation
                        .and_then(|annotation| {
                            crate::classes::declared_data_type(self.graph, self.module, annotation)
                        })
                        .map(|annotation| {
                            annotation_in_class(
                                annotation,
                                self.graph,
                                self.module,
                                self.classes.declarations,
                                self.types,
                                Some(class_id),
                            )
                        })
                        .transpose()?;
                    let declared = declared.or_else(|| self.inherited_data_type(class_id, name));
                    let value = match declared {
                        Some(ty) => self.expr_in_context(
                            source,
                            ty,
                            |_, _| false,
                            |checker, value, ty, site| checker.coerce(value, ty, site),
                            None,
                        )?,
                        None => self.expr(source)?,
                    };
                    if !class_data_type(value.ty, self.types) {
                        return Err(error(
                            self.source,
                            source,
                            "a shared class attribute requires plain scalar or container values",
                        ));
                    }
                    value
                }
                Some(ClassValue::String(text)) => unpacking::string(text),
                Some(ClassValue::Strings { owner, ordinal, .. }) => {
                    self.globals.class_value(*owner, *ordinal).unwrap()
                }
                _ => continue,
            };
            let temporary = self.hidden(value.ty);
            if let Some(body) = body.as_deref_mut() {
                body.push(Statement::Assign(temporary, value));
            }
            if matches!(binding, Some(ClassValue::Runtime { .. })) {
                let value =
                    self.class_storage_value(class_id, name, self.local(temporary), stmt)?;
                let slot = self.globals.reserve(value.ty);
                self.globals
                    .class_slots
                    .borrow_mut()
                    .insert((definition, ordinal), slot);
                self.record_class_cell(class_id, name, slot, value.ty);
                if let Some(body) = body.as_deref_mut() {
                    body.push(Statement::store_global(slot, value));
                }
            }
            let previous = self.names.insert(name.to_owned(), temporary);
            self.shadowing_locals.insert(name.to_owned());
            self.assigned.insert(temporary);
            locals.push((name.to_owned(), temporary, previous));
            Checkpoint::record(
                checkpoints.as_deref_mut(),
                definition.statement,
                start..body.as_deref().map_or(0, Vec::len),
                initialized,
                available,
                self.class_reads.get_mut(),
            );
        }
        for (name, slot, previous) in locals.into_iter().rev() {
            self.shadowing_locals.remove(&name);
            if let Some(old) = previous {
                self.names.insert(name, old);
            } else {
                self.names.remove(&name);
            }
            self.assigned.remove(&slot);
            if let Some(body) = body.as_deref_mut() {
                body.push(Statement::Clear(slot));
            }
        }
        self.inherit_class_data(class_id, body)
    }

    pub(super) fn replace_global(
        &mut self,
        first: DefinitionId,
        statement: &ast::Stmt,
    ) -> Result<Statement, String> {
        let slot = self.globals.slot(first, 0).ok_or_else(|| {
            error(
                self.source,
                statement,
                "module value is not initialized on this path",
            )
        })?;
        let storage = self.globals.slot_value(slot);
        let ty = self.types.element(storage.ty).expect("module cell");
        if ty == Type::None && self.globals.optional_cells.is_some() {
            let value = self.module_assignment(statement)?;
            return self.widen_none_cell(first, storage, value, statement);
        }
        let value = match statement {
            ast::Stmt::Assign(assign) => self.assignment_rhs(
                &assign.targets[0],
                &assign.value,
                (ty, None),
                ResultUse::Fixed,
            )?,
            _ => {
                let value = self.module_assignment(statement)?;
                self.coerce(value, ty, statement)?
            }
        };
        self.record_cell_store(first, slot, &value);
        // A widened destination keeps the unrepresented object type instead
        // of the initializer's type. Revisit readers checked before this write.
        if value.ty == Type::PythonObject
            && value.is_unrepresented()
            && value.ty != ty
            && let ast::Stmt::Assign(assign) = statement
            && self
                .graph
                .session
                .inferred_name_store(self.module, &assign.targets[0])
            && self.globals.object_cells.borrow_mut().insert(first)
            && let Some(inference) = self.inference
        {
            inference.layout_changed();
        }
        Ok(Statement::assign_item(storage, Expr::integer(0), value))
    }

    /// Store one name of the module-level `a, b = value` being initialized. Any
    /// other store to such a name is a rebinding, which `declare` refuses.
    pub(super) fn store_unpacked_global(
        &mut self,
        target: &ast::Expr,
        value: Expr,
    ) -> std::result::Result<Statement, Expr> {
        let Some(definition) = self.globals.unpacking.get() else {
            return Err(value);
        };
        let member = target.as_name_expr().and_then(|name| {
            match self.graph.modules[self.module].bindings.get(name.id.as_str()) {
                Some(&Binding::ImportedValue(owner, member)) if owner == definition => Some(member),
                _ => None,
            }
        });
        let Some(member) = member.filter(|&member| self.globals.slot(definition, member).is_none())
        else {
            return Err(value);
        };
        let slot = self.globals.insert_member(definition, member, value.ty);
        if self.types.is_display_container(value.ty)
            && let Some(origin) = self.value_source(&value)
        {
            self.globals
                .container_origins
                .borrow_mut()
                .insert(slot, origin);
        }
        if let Some(function) = self.globals.saved_function(&value) {
            self.globals.publish_function(slot, function);
        }
        Ok(Statement::store_global(slot, value))
    }

    /// The mutable module value an assignment to `name` writes in this scope.
    pub(super) fn rebound_global(
        &self,
        name: &ast::ExprName,
        target: &ast::Expr,
    ) -> Option<DefinitionId> {
        let module = &self.graph.modules[self.module];
        let Some(&Binding::Value(first)) = module.bindings.get(name.id.as_str()) else {
            return None;
        };
        (first.module == self.module
            && module.rebound_values.contains(&first.statement)
            && module.value_name_at(first.statement) == Some(name.id.as_str())
            && (self.module_scope || self.graph.session.explicitly_global(self.module, target)))
        .then_some(first)
    }

    /// Store an already computed value into a mutable module value.
    pub(super) fn store_global(
        &mut self,
        first: DefinitionId,
        value: Expr,
        statement: &ast::Stmt,
    ) -> Result<Statement, String> {
        let slot = self.globals.slot(first, 0).ok_or_else(|| {
            error(
                self.source,
                statement,
                "module value is not initialized on this path",
            )
        })?;
        let storage = self.globals.slot_value(slot);
        let ty = self.types.element(storage.ty).expect("module cell");
        if ty == Type::None && self.globals.optional_cells.is_some() {
            return self.widen_none_cell(first, storage, value, statement);
        }
        self.record_cell_store(first, slot, &value);
        let value = self.coerce(value, ty, statement)?;
        Ok(Statement::assign_item(storage, Expr::integer(0), value))
    }

    /// The `T` of a `T | None` module cell that stays a `T` once it holds one: no
    /// store after initialization can set it to None, so no call can undo the fact.
    pub(super) fn settled_cell(&self, name: &str) -> Option<(usize, Type)> {
        if self.names.contains_key(name) {
            return None;
        }
        let cells = self.globals.optional_cells.as_ref()?;
        let module = &self.graph.modules[self.module];
        let Some(&Binding::Value(first)) = module.bindings.get(name) else {
            return None;
        };
        if first.module != self.module
            || !module.rebound_values.contains(&first.statement)
            || cells.borrow().nullable.contains(&first)
        {
            return None;
        }
        let slot = self.globals.slot(first, 0)?;
        let element = self.types.element(self.globals.slot_value(slot).ty)?;
        Some((slot, self.types.payload(element)?))
    }

    /// The narrowing key of a module cell in this body.
    pub(super) fn cell_key(&mut self, slot: usize) -> usize {
        if let Some(&key) = self.cell_keys.get(&slot) {
            return key;
        }
        let key = self.hidden(Type::None);
        self.cell_keys.insert(slot, key);
        key
    }

    fn record_cell_store(&mut self, first: DefinitionId, slot: usize, value: &Expr) {
        let Some(cells) = self.globals.optional_cells.clone() else {
            return;
        };
        let present = matches!(value.kind, ExprKind::Present(_))
            || self.types.payload(value.ty).is_none()
                && !matches!(
                    value.ty,
                    Type::None
                        | Type::Union(_)
                        | Type::Dyn
                        | Type::PythonObject
                        | Type::ObjectValue
                );
        let key = self.cell_key(slot);
        let element = self.types.element(self.globals.slot_value(slot).ty);
        match element.and_then(|element| self.types.payload(element)) {
            Some(payload) if present => self.narrowed.insert_mut(key, payload),
            Some(_) => {
                cells.borrow_mut().nullable.insert(first);
                self.narrowed.remove_mut(&key);
            }
            None => {}
        }
    }

    /// A cell that starts as None takes `T | None` storage once a store supplies a `T`.
    /// The next inference round declares the cell with that type.
    fn widen_none_cell(
        &mut self,
        first: DefinitionId,
        storage: Expr,
        value: Expr,
        statement: &ast::Stmt,
    ) -> Result<Statement, String> {
        let payload = match self.types.payload(value.ty).unwrap_or(value.ty) {
            Type::StrLiteral(_) => Type::Str,
            payload => payload,
        };
        if matches!(
            payload,
            Type::Str
                | Type::Bytes
                | Type::Bool
                | Type::Int
                | Type::Float
                | Type::Path
                | Type::Native(_)
        ) && let Some(cells) = &self.globals.optional_cells
        {
            if cells.borrow_mut().payloads.insert(first, payload).is_none()
                && let Some(inference) = self.inference
            {
                inference.layout_changed();
            }
            // The driver lowers the program again with the wider cell.
            return Ok(Statement::Expr(value));
        }
        let value = self.coerce(value, Type::None, statement)?;
        Ok(Statement::assign_item(storage, Expr::integer(0), value))
    }

    fn module_assignment(&mut self, statement: &ast::Stmt) -> Result<Expr, String> {
        match statement {
            ast::Stmt::Expr(doc) if let ast::Expr::StringLiteral(text) = &*doc.value => {
                check_string(text, self.source)?;
                Ok(if self.graph.python_optimization() < 2 {
                    let doc = imre_ast::strings::clean_doc(text.value.to_str());
                    Expr {
                        ty: self.types.string_literal(vec![doc.clone()]),
                        kind: ExprKind::Str(doc),
                    }
                } else {
                    Expr::none()
                })
            }
            ast::Stmt::Assign(assignment) => match self.stream_rhs(&assignment.value)? {
                Some(value) => Ok(value),
                None => self.expr(&assignment.value),
            },
            ast::Stmt::AnnAssign(assignment) => {
                let value = assignment.value.as_deref().ok_or_else(|| {
                    error(
                        self.source,
                        statement,
                        "module values require an initializer",
                    )
                })?;
                if self.resolve(&assignment.annotation)
                    == Some(Binding::Intrinsic(Intrinsic::Final))
                {
                    self.expr(value)
                } else {
                    let ty = annotation(
                        &assignment.annotation,
                        self.graph,
                        self.module,
                        self.classes.declarations,
                        self.types,
                    )?;
                    let result = self.expr_expected(value, ty)?;
                    if self.native_type_proof(&result, ty) {
                        self.checked_native_operand(
                            value.range(),
                            TypeDeclaration {
                                module: self.module,
                                annotation: assignment.annotation.range(),
                            },
                        );
                    }
                    Ok(result)
                }
            }
            _ => unreachable!(),
        }
    }

    fn initialize_global(
        &mut self,
        statement: &ast::Stmt,
        definition: DefinitionId,
        mut body: Option<&mut Vec<Statement>>,
    ) -> Result<(), String> {
        use crate::modules::ImportSnapshot;
        let snapshot = self.graph.modules[self.module]
            .snapshots
            .get(&definition.statement);
        if let Some(ImportSnapshot::Values(sources)) = snapshot {
            // Read every source before allocating slots: inference can retry a pending initializer.
            let values = sources
                .iter()
                .map(|&source| {
                    let value = self.read_module_value(source, None, statement)?;
                    Ok((value, self.globals.provisional_return.take()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            for (member, (value, provisional)) in values.into_iter().enumerate() {
                self.globals.provisional_return.set(provisional);
                let slot = self.globals.insert_member(definition, member, value.ty);
                if let Some(origin) = self.globals.container_origin(&value) {
                    self.globals
                        .container_origins
                        .borrow_mut()
                        .insert(slot, origin);
                }
                if let Some(target) = self.globals.saved_function(&value) {
                    self.globals.publish_function(slot, target);
                }
                if let Some(body) = body.as_deref_mut() {
                    body.push(Statement::store_global(slot, value));
                }
            }
            return Ok(());
        }
        if let Some(ImportSnapshot::Unpacked(_)) = snapshot {
            // The ordinary unpacking evaluates the value and checks its length. Each
            // name then stores into its own module value instead of a local.
            let previous = self.globals.unpacking.replace(Some(definition));
            let lowered = self.statement(statement, body, None);
            self.globals.unpacking.set(previous);
            return lowered.map(drop);
        }
        let module = &self.graph.modules[self.module];
        let rebound = if module.rebound_values.contains(&definition.statement) {
            Some(definition)
        } else {
            module.rebound_target(self.module, statement)
        };
        if let Some(first) = rebound
            && first != definition
        {
            let store = self.replace_global(first, statement)?;
            if let Some(body) = body {
                body.push(store);
            }
            return Ok(());
        }
        let parser = if rebound.is_some() {
            None
        } else {
            self.saved_datetime_parser(statement, calendar::ParserBinding::Global(definition))
        };
        let value = if let Some((_, value)) = parser {
            value
        } else if let Some(ImportSnapshot::Intrinsic(symbol)) = snapshot {
            self.import_sys_value(*symbol)
        } else if self.types.module_list_uses_strings(definition) == Some(true)
            && let ast::Stmt::Assign(assign) = statement
        {
            self.expr_expected(&assign.value, self.types.list(Type::Str))?
        } else {
            self.module_assignment(statement)?
        };
        // A module value owns a callable record like any other counted value.
        let saved = self
            .globals
            .saved_function(&value)
            .filter(|_| rebound.is_none());
        let value = if rebound.is_some() {
            if !statement.is_expr_stmt()
                && !class_data_type(value.ty, self.types)
                && !matches!(
                    self.types.payload(value.ty).unwrap_or(value.ty),
                    Type::Class(_) | Type::SourceModule | Type::Callable(_)
                )
            {
                return Err(error(
                    self.source,
                    statement,
                    "a rebindable module value requires plain scalar or container storage",
                )
                .classify(Kind::UnsupportedRepresentation));
            }
            let later = self
                .globals
                .optional_cells
                .as_ref()
                .and_then(|cells| cells.borrow().payloads.get(&definition).copied());
            let value = if statement.is_expr_stmt() {
                self.coerce(value, Type::ObjectValue, statement)?
            } else if value.ty == Type::None
                && let Some(payload) = later
            {
                let optional = self.types.optional(payload);
                self.coerce(value, optional, statement)?
            } else {
                value
            };
            Expr {
                ty: self.types.list(value.ty),
                kind: ExprKind::List(vec![value]),
            }
        } else {
            value
        };
        let slot = self.globals.insert(definition, value.ty);
        if rebound.is_none() && self.types.is_display_container(value.ty) {
            let origin = match statement {
                ast::Stmt::AnnAssign(assign) => {
                    let declaration = TypeDeclaration {
                        module: self.module,
                        annotation: assign.annotation.range(),
                    };
                    self.declare_container(&value, declaration, assign);
                    Some(ValueSource::Declaration(declaration))
                }
                ast::Stmt::Assign(assign)
                    if let [target] = assign.targets.as_slice()
                        && self
                            .graph
                            .session
                            .unannotated_module_store(self.module, target) =>
                {
                    if self.types.module_list_uses_strings(definition).is_some() {
                        let mut owner = assignments::Container::new(value.ty, true);
                        owner.module_list = Some(definition);
                        Some(ValueSource::Container(Rc::new(owner)))
                    } else {
                        self.value_source(&value)
                            .or_else(|| ValueSource::allocation(&value))
                    }
                }
                _ => None,
            };
            if let Some(origin) = origin {
                self.globals
                    .container_origins
                    .borrow_mut()
                    .insert(slot, origin);
            }
        }
        if let Some(target) = saved {
            self.globals.publish_function(slot, target);
        }
        if let Some(groups) = self.globals.regex_groups(&value) {
            self.globals.regex_globals.borrow_mut().insert(slot, groups);
        }
        // The RHS can request the Python frame while establishing this slot's type.
        if let Some(body) = body
            && self.unrepresented.get_mut().is_none()
        {
            body.push(Statement::store_global(slot, value));
        }
        Ok(())
    }
}

fn class_data_type(ty: Type, types: &Types) -> bool {
    match ty {
        Type::None
        | Type::Bool
        | Type::Int
        | Type::Float
        | Type::Str
        | Type::Bytes
        | Type::IntEnum(_)
        | Type::ListInt
        | Type::FrozenStrings
        // An instance is shared by reference, like one a module value holds.
        | Type::Class(_) => true,
        Type::List(_) => types.element(ty).is_some_and(|t| class_data_type(t, types)),
        Type::Set(_) => types
            .set_element(ty)
            .or_else(|| types.frozen_set_element(ty))
            .is_some_and(|t| class_data_type(t, types)),
        Type::Tuple(_) if types.tuple_origin(ty).is_none() => types
            .fields(ty)
            .is_some_and(|fields| fields.into_iter().all(|t| class_data_type(t, types))),
        Type::Optional(_) => types.payload(ty).is_some_and(|t| class_data_type(t, types)),
        Type::Dict(_) => types
            .mapping(ty)
            .is_some_and(|(k, v)| class_data_type(k, types) && class_data_type(v, types)),
        _ => false,
    }
}

fn class_scoped_child(value: &ast::Expr) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_expr};
    struct Nested(bool);
    impl<'a> Visitor<'a> for Nested {
        fn visit_expr(&mut self, node: &'a ast::Expr) {
            if matches!(
                node,
                ast::Expr::Lambda(_)
                    | ast::Expr::ListComp(_)
                    | ast::Expr::SetComp(_)
                    | ast::Expr::DictComp(_)
                    | ast::Expr::Generator(_)
                    | ast::Expr::Named(_)
            ) {
                self.0 = true;
            } else if !self.0 {
                walk_expr(self, node);
            }
        }
    }
    let mut nested = Nested(false);
    nested.visit_expr(value);
    nested.0
}

pub(super) struct Initialization {
    pub function: ir::Function,
    pub calls: HashSet<usize>,
    pub order: InitializationOrder,
}

/// Source-order checks index the original statements of the module initializer.
pub(super) struct InitializationOrder {
    pub module: ModuleId,
    /// The module values this segment reserved.
    pub(super) slots: Range<usize>,
    checkpoints: Vec<Checkpoint>,
    pub(super) source: Option<Box<FixedBodySource>>,
}

impl Initialization {
    /// Infers values in execution order while deferring callable body checks.
    pub fn lower(
        checker: Checker<'_>,
        available: &mut HashSet<DefinitionId>,
        range: Range<usize>,
        output: Option<&mut Vec<Self>>,
    ) -> Result<(), String> {
        let graph = checker.graph;
        if !graph.modules[checker.module].initializer_only {
            return Self::lower_body(checker, available, range, output);
        }
        let module = checker.module;
        let mut output = output;
        let (result, deferred, _) = graph.isolate_object_requests(|| {
            Self::lower_body(checker, available, range, output.as_deref_mut())
        });
        // An external provider's own annotations constrain its fixed layout.
        // If that layout fails, Python can execute the provider once the
        // application has passed its own source checks.
        let provider_layout = !graph.modules[module].is_program_source()
            && matches!(&result, Err(Failure::Diagnostic(d))
                if d.kind == Kind::ExactType && d.operand_declaration().is_none());
        match result {
            Err(reason) if reason.is_object() || provider_layout => {
                graph.register_import_effects.set(true);
                if let Failure::Diagnostic(cause) = &reason {
                    let cause = (**cause).clone().in_module(graph, module);
                    graph.registered_causes.borrow_mut().push(cause);
                }
                // Helpers were numbered after the initializers. Reserve this
                // slot for placement, with no native source to publish.
                if let Some(output) = output {
                    output.push(Self {
                        order: InitializationOrder {
                            module,
                            slots: 0..0,
                            checkpoints: Vec::new(),
                            source: None,
                        },
                        function: ir::Function {
                            params: Vec::new(),
                            returns: Type::None,
                            locals: Vec::new(),
                            body: Vec::new(),
                        },
                        calls: HashSet::new(),
                    });
                }
            }
            result => result?,
        }
        if let Some(reason) = deferred {
            if !reason.kind.is_object() {
                return Err(reason.into());
            }
            graph.register_import_effects.set(true);
            let cause = reason.in_module(graph, module);
            graph.registered_causes.borrow_mut().push(cause);
        }
        Ok(())
    }

    fn lower_body(
        mut checker: Checker<'_>,
        available: &mut HashSet<DefinitionId>,
        range: Range<usize>,
        output: Option<&mut Vec<Self>>,
    ) -> Result<(), String> {
        checker.module_scope = true;
        let module = &checker.graph.modules[checker.module];
        let first_slot = checker.globals.types.borrow().len();
        let mut body = Vec::new();
        let mut checkpoints = output.as_ref().map(|_| Vec::new());
        let mut pending = None;
        let complete = range.end == module.parsed.syntax().body.len();
        let tail = (complete
            && output.is_some()
            && checker.graph.registered_startup
            && checker.module != checker.graph.entry
            && !module.bundled
            && module.archive.is_none())
        .then(|| module.executable_suffix())
        .flatten();
        for index in range {
            checker.globals.provisional_return.set(false);
            // A refused region cannot publish a fixed initializer. Continue checking
            // its bindings and diagnostics without retaining stores or their checkpoints.
            if checker.unrepresented.get_mut().is_some() {
                checkpoints = None;
            }
            let emit = checkpoints.is_some();
            // A placed tail must account for the entire native segment. Declarations
            // and imports still run in the receiving Python namespace.
            if emit
                && body.is_empty()
                && let Some((prefix, tail)) = tail
                && index == prefix.len()
            {
                checker.fixed_sites = Some(fixed_body_source::SourceSites::default());
                body.reserve(tail.len() + 2 * prefix.len());
            }
            if !emit {
                body.clear();
            }
            let statement = &module.parsed.syntax().body[index];
            let definition = DefinitionId {
                module: checker.module,
                statement: index,
            };
            if module.import_config_slot(statement).is_some()
                || checker.graph.unused_literal_global(definition)
            {
                continue;
            }
            if let Some(checkpoints) = &mut checkpoints {
                let mut imports = HashSet::new();
                checker.graph.ordered_reads(
                    checker.module,
                    std::slice::from_ref(statement),
                    false,
                    &mut imports,
                );
                if !imports.is_empty() {
                    checkpoints.push(Checkpoint {
                        statement: index,
                        body: body.len()..body.len(),
                        initialized: checker.globals.types.borrow().len(),
                        definitions: available.clone(),
                        binding_reads: imports,
                    });
                }
            }
            if module.type_guards.binary_search(&index).is_ok()
                || local_functions::type_variable(checker.graph, checker.module, statement)
            {
                continue;
            }
            if checker.graph.has_ordered_imports()
                && matches!(statement, ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_))
            {
                available.insert(definition);
            }
            if emit && matches!(statement, ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_)) {
                // A guarded module starts what it imports, wherever it starts itself.
                body.extend(
                    checker
                        .graph
                        .import_starts(checker.module, statement)
                        .iter()
                        .map(|&target| Statement::start_module(target)),
                );
            }
            let graph = checker.graph;
            if let Some(absent) = graph.absent_import(checker.module, statement) {
                // The loader ended the module here: its start raises every time.
                let raise = checker.absent_import_raise(statement, absent)?;
                if emit {
                    body.push(raise);
                }
                continue;
            }
            if let Some(site) = module.registered_imports.get(&index) {
                if module.unread_imports.contains(&statement.range()) {
                    checker.graph.register_import_effects.set(true);
                    let cause = Diagnostic::at(
                        &module.source,
                        statement,
                        "imports must execute at their original statement sites".to_owned(),
                    )
                    .in_module(checker.graph, checker.module);
                    checker.graph.registered_causes.borrow_mut().push(cause);
                } else {
                    checker.require_registered_operation(site)?;
                }
            }
            match statement {
                ast::Stmt::ClassDef(_) => {
                    let declarations = &checker.classes.declarations;
                    if let Some(&class) = declarations.ids.get(&definition) {
                        body.extend(checker.globals.initialize_class_tuples(
                            definition,
                            &declarations.definitions[class],
                            checker.types,
                        ));
                        checker.initialize_class_values(
                            definition,
                            class,
                            available,
                            emit.then_some(&mut body),
                            checkpoints.as_mut(),
                        )?;
                    } else if declarations.registered_classes.contains(&definition) {
                        checker.require_registered_representation(|| {
                            if let Some(&(base, name)) = declarations.scoped_bases.get(&definition)
                            {
                                checker.classified_error(
                                    Kind::RegisteredClassDefinition,
                                    base,
                                    &format!("{name} requires object lowering"),
                                )
                            } else {
                                checker.classified_error(
                                    Kind::RegisteredClassDefinition,
                                    statement,
                                    "operation requires its compiled object representation",
                                )
                            }
                        })?;
                    }
                    available.insert(definition);
                    continue;
                }
                ast::Stmt::FunctionDef(function) => {
                    available.insert(definition);
                    if let Some(signature) = checker.functions.get(&definition) {
                        for (source, layout) in function
                            .parameters
                            .iter_non_variadic_params()
                            .zip(&signature.params)
                        {
                            if let Some(default) = source.default.as_deref()
                                && layout.has_python_default()
                            {
                                checker.typed_expr(default)?;
                                checker.require_registered_operation(default)?;
                            }
                        }
                    }
                    if let Some(signature) = checker.functions.get(&definition) {
                        // Before any value of the function exists: its wrapper reads the size.
                        let configure = checker.configure_cache(function, signature)?;
                        if emit {
                            body.extend(configure);
                        }
                    }
                    if let Some(first) = module.function_binding(checker.module, function) {
                        let Some(signature) = checker.functions.get(&definition) else {
                            continue;
                        };
                        let value = checker.callable_value(signature, None, None, statement)?;
                        let slot = if first == definition {
                            checker.globals.insert(first, value.ty)
                        } else {
                            let slot = checker.globals.slot(first, 0).ok_or_else(|| {
                                error(
                                    checker.source,
                                    statement,
                                    "the preceding declaration is unavailable",
                                )
                            })?;
                            if checker.globals.types.borrow()[slot] != value.ty {
                                return Err(error(
                                    checker.source,
                                    statement,
                                    "repeated definitions require a common fixed callable signature",
                                ));
                            }
                            slot
                        };
                        checker.globals.publish_function(slot, signature.id);
                        if emit {
                            body.push(Statement::store_global(slot, value));
                        }
                    }
                    if inspect::marks_function(checker.graph, checker.module, function)
                        && let Some(signature) = checker.functions.get(&definition)
                    {
                        let original = checker.callable_value(signature, None, None, statement)?;
                        body.push(Statement::Expr(Expr {
                            ty: original.ty,
                            kind: ExprKind::Builtin(
                                Builtin::MarkCoroutine(signature.id),
                                vec![original],
                            ),
                        }));
                    }
                    if module.overloads.contains(&index) {
                        let signature = &checker.functions[&definition];
                        let original = checker.callable_value(signature, None, None, statement)?;
                        body.push(Statement::Expr(Expr {
                            ty: Type::OverloadStub,
                            kind: ExprKind::Builtin(
                                Builtin::Typing(ir::TypingOperation::Register),
                                vec![original],
                            ),
                        }));
                    }
                    continue;
                }
                ast::Stmt::ImportFrom(import)
                    if crate::modules::errno_import(statement).is_some() =>
                {
                    let start = body.len();
                    body.extend(import.names.iter().map(|alias| {
                        checker
                            .graph
                            .checked_builtin_import(checker.module, alias.range());
                        checker.check_errno_import(alias.name.as_str())
                    }));
                    Checkpoint::record(
                        checkpoints.as_mut(),
                        index,
                        start..body.len(),
                        checker.globals.types.borrow().len(),
                        available,
                        checker.class_reads.get_mut(),
                    );
                    continue;
                }
                ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_)
                    if !module.snapshots.contains_key(&index) =>
                {
                    continue;
                }
                _ if crate::modules::value_name(statement).is_some_and(|name| {
                    module.bindings.get(name) == Some(&Binding::Definition(definition))
                }) =>
                {
                    // A statically declared class factory binds a definition, not a
                    // stored module value. Its source position still controls use.
                    available.insert(definition);
                    continue;
                }
                _ => {}
            }
            if checker.module == checker.graph.entry
                && !module.snapshots.contains_key(&index)
                && module.entry_globals.binary_search(&index).is_err()
            {
                continue;
            }
            let initialized = checker.globals.types.borrow().len();
            let start = body.len();
            if module.snapshots.contains_key(&index) || module.value_name_at(index).is_some() {
                let captured = match module.snapshots.get(&index) {
                    Some(crate::modules::ImportSnapshot::Values(sources)) => Some(sources),
                    _ => None,
                };
                match checker.initialize_global(statement, definition, emit.then_some(&mut body)) {
                    Ok(()) => {}
                    Err(wait @ Failure::PendingSignature { .. }) => {
                        checker
                            .globals
                            .waiting
                            .borrow_mut()
                            .insert(definition, wait.clone());
                        pending.get_or_insert(wait);
                    }
                    // The binding exists even when its initializer needs Python storage.
                    // Preserve a real use-before-initialization error for unreached stores.
                    Err(error) if checker.missing_operation(&error) => {
                        if checker.globals.slot(definition, 0).is_none() {
                            let ty = if module.rebound_values.contains(&index) {
                                checker.types.list(Type::PythonObject)
                            } else {
                                Type::PythonObject
                            };
                            for member in 0..captured.map_or(1, Vec::len) {
                                checker.globals.insert_member(definition, member, ty);
                            }
                        }
                        if let Some(&crate::modules::ImportSnapshot::Unpacked(count)) =
                            module.snapshots.get(&index)
                        {
                            // A name the failed statement never stored is still bound.
                            for member in 1..count {
                                if checker.globals.slot(definition, member).is_none() {
                                    checker.globals.insert_member(
                                        definition,
                                        member,
                                        Type::PythonObject,
                                    );
                                }
                            }
                        }
                    }
                    Err(error) if checker.defer_object_error(&error) => continue,
                    Err(error) => {
                        return Err(
                            error.in_entry_statement(checker.ordinary_entry(), statement.start())
                        );
                    }
                }
            } else {
                let parent = checker
                    .fixed_sites
                    .as_mut()
                    .and_then(|sites| sites.enter(statement.range()));
                let falls_through = checker.statement(statement, Some(&mut body), None)?;
                checker.leave_fixed_site(parent);
                // An imported module's __main__ block must type-check, but it
                // cannot read definitions that are still being initialized.
                if checker.module != checker.graph.entry
                    && !module.bindings.contains_key("__name__")
                    && main_guard(statement)
                {
                    checker.class_reads.get_mut().clear();
                    body.truncate(start);
                    continue;
                }
                checker.reachable &= falls_through;
            }
            if checker.fault_enabled() && body.len() > start {
                body.insert(start, checker.fault_line(statement));
            }
            Checkpoint::record(
                checkpoints.as_mut(),
                index,
                start..body.len(),
                initialized,
                available,
                checker.class_reads.get_mut(),
            );
        }
        if complete && checker.graph.has_ordered_imports() {
            available.insert(DefinitionId {
                module: checker.module,
                statement: module.parsed.syntax().body.len(),
            });
        }
        checker.finish_region(pending.map_or(Ok(()), Err))?;
        if let (Some(output), Some(checkpoints)) = (output, checkpoints) {
            output.push(Self {
                order: InitializationOrder {
                    module: checker.module,
                    slots: first_slot..checker.globals.types.borrow().len(),
                    checkpoints,
                    source: checker.fixed_sites.take().and_then(|sites| {
                        let (_, tail) = tail?;
                        sites
                            .finish(
                                tail.len(),
                                &body,
                                checker.names,
                                &checker.locals,
                                None,
                                FrameArguments::Python,
                            )
                            .map(Box::new)
                    }),
                },
                function: ir::Function {
                    params: Vec::new(),
                    returns: Type::None,
                    locals: checker.locals,
                    body,
                },
                calls: checker.calls,
            });
        }
        Ok(())
    }
}

impl ModuleValues {
    /// Rejects early direct and transitive reads, including hidden comprehensions.
    /// Requiring every potential callee to be available is deliberately conservative.
    pub(super) fn validate_initializers<'a>(
        &self,
        initializers: impl IntoIterator<Item = (usize, &'a InitializationOrder)>,
        graph: &SourceGraph,
        functions: &[ir::Function],
        binding_reads: &[HashSet<DefinitionId>],
        callables: &[DefinitionId],
        targets: &crate::callables::SourceTargets,
        starts: &super::module_starts::Starts,
    ) -> std::result::Result<(), String> {
        for (initializer, order) in initializers {
            let module = &graph.modules[order.module];
            for checkpoint in &order.checkpoints {
                // A start function reached from here runs a whole module initializer
                // now. Its definitions and values exist for whatever follows it, and
                // what it reads must already exist at this checkpoint.
                let mut started = HashSet::new();
                let (reads, references, required_bindings, unavailable) = loop {
                    let has = |definition: &DefinitionId| {
                        checkpoint.definitions.contains(definition)
                            || started.contains(&definition.module)
                    };
                    let mut found = HashSet::new();
                    let mut reads = HashSet::new();
                    let mut calls = Vec::new();
                    let mut references = Vec::new();
                    let mut visited = HashSet::new();
                    let mut unavailable = false;
                    let mut required_bindings = checkpoint.binding_reads.clone();
                    // A deferred reader sees the most recently executed declaration. An immutable
                    // snapshot has just the one physical target it copied at its own store.
                    let current = |value: &Expr| {
                        self.invoked_functions(value)?
                            .iter()
                            .rev()
                            .copied()
                            .find(|&id| has(&callables[id]))
                    };
                    // A callable value exists only once its definition has run. Any earlier
                    // construction is itself rejected below, so an indirect call cannot
                    // reach a definition that is not yet available.
                    let available = |id: usize| callables.get(id).is_none_or(&has);
                    collect(
                        &functions[initializer].body[checkpoint.body.clone()],
                        &mut reads,
                        &mut calls,
                        &mut references,
                        targets,
                        &current,
                        &available,
                    );
                    while let Some(id) = calls.pop() {
                        if !visited.insert(id) {
                            continue;
                        }
                        if let Some(definition) = callables.get(id)
                            && !has(definition)
                        {
                            unavailable = true;
                            continue;
                        }
                        found.extend(starts.started_by(id));
                        required_bindings.extend(&binding_reads[id]);
                        collect(
                            &functions[id].body,
                            &mut reads,
                            &mut calls,
                            &mut references,
                            targets,
                            &current,
                            &available,
                        );
                    }
                    if found.is_subset(&started) {
                        break (reads, references, required_bindings, unavailable);
                    }
                    started.extend(found);
                };
                let has = |definition: &DefinitionId| {
                    checkpoint.definitions.contains(definition)
                        || started.contains(&definition.module)
                };
                if unavailable {
                    return Err(module.error(
                        &module.parsed.syntax().body[checkpoint.statement],
                        "module initialization calls a definition before it is available",
                    ));
                }
                if let Some(read) = required_bindings
                    .iter()
                    .filter(|read| !has(read))
                    .min_by_key(|read| (read.module, read.statement))
                {
                    let reason = match graph.modules[read.module]
                        .parsed
                        .syntax()
                        .body
                        .get(read.statement)
                    {
                        None | Some(ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_)) => {
                            "module initialization references an import before its binding is available"
                        }
                        Some(ast::Stmt::FunctionDef(_)) => {
                            "module initialization references a function before it is available"
                        }
                        _ => "module initialization references a class before it is available",
                    };
                    return Err(
                        module.error(&module.parsed.syntax().body[checkpoint.statement], reason)
                    );
                }
                if references
                    .iter()
                    .any(|&id| callables.get(id).is_some_and(|definition| !has(definition)))
                {
                    return Err(module.error(
                        &module.parsed.syntax().body[checkpoint.statement],
                        "module initialization references a function before it is available",
                    ));
                }
                if reads.iter().any(|&slot| {
                    slot >= checkpoint.initialized
                        && !starts.stores(slot, &|module| started.contains(&module))
                }) {
                    return Err(module.error(
                        &module.parsed.syntax().body[checkpoint.statement],
                        "module initialization may read a value before it is initialized",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// A direct comparison of the module name with the main namespace.
pub(super) fn main_guard(stmt: &ast::Stmt) -> bool {
    let ast::Stmt::If(branch) = stmt else {
        return false;
    };
    let ast::Expr::Compare(test) = branch.test.as_ref() else {
        return false;
    };
    branch.elif_else_clauses.is_empty()
        && matches!(test.ops.as_ref(), [ast::CmpOp::Eq])
        && matches!(test.operands.as_ref(),
            [ast::Expr::Name(name), ast::Expr::StringLiteral(text)]
            | [ast::Expr::StringLiteral(text), ast::Expr::Name(name)]
            if name.id == "__name__" && text.value.to_str() == "__main__")
}

fn collect(
    body: &[Statement],
    reads: &mut HashSet<usize>,
    calls: &mut Vec<usize>,
    references: &mut Vec<usize>,
    targets: &crate::callables::SourceTargets,
    current: &impl Fn(&Expr) -> Option<usize>,
    available: &impl Fn(usize) -> bool,
) {
    ir::walk_expressions(body, &mut |value| match &value.kind {
        ExprKind::Builtin(Builtin::GlobalGet(slot), _) => {
            reads.insert(*slot);
        }
        ExprKind::Builtin(Builtin::ReprWithMethods(methods), _) => {
            calls.extend(methods.iter().copied())
        }
        ExprKind::Builtin(Builtin::FormatField(field), _) => {
            calls.extend(field.repr_methods.iter().copied());
        }
        ExprKind::Call(id, _)
        | ExprKind::Builtin(
            Builtin::Process(
                ir::ProcessOperation::Coroutine { function: id, .. }
                | ir::ProcessOperation::ContextNew { function: id },
                _,
            ),
            _,
        )
        | ExprKind::Construct {
            initializer: id, ..
        } => calls.push(*id),
        ExprKind::Callable { function, .. } => references.push(*function),
        _ if callables::invoked_signature(value).is_some() => {
            if let Some(id) = current(value) {
                calls.push(id);
            } else if let Some(targets) =
                callables::invoked_signature(value).and_then(|ty| targets.get(&ty))
            {
                calls.extend(
                    targets
                        .iter()
                        .map(|target| target.function)
                        .filter(|&id| available(id)),
                );
            }
        }
        _ => {}
    });
}
