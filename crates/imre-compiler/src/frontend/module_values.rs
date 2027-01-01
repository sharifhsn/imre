//! Module values with ordered initialization and typed storage.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use super::*;

type ClassLiteral = (Option<ModuleId>, Rc<[String]>);

struct ModuleSlot {
    index: usize,
    rebindable: bool,
    provisional_return: bool,
}

pub(super) fn initializer_call(id: usize) -> Statement {
    Statement::Expr(Expr {
        ty: Type::None,
        kind: ExprKind::Call(id, ir::CallArgs::positional(Vec::new())),
    })
}

#[derive(Default)]
pub(super) struct ModuleValues {
    guarded: HashMap<DefinitionId, [Vec<usize>; 2]>,
    pub(super) local: HashMap<ModuleId, Vec<usize>>,
    /// A reached initializer may still be waiting for a callee during this inference round.
    waiting: RefCell<HashMap<DefinitionId, Failure>>,
    pub(super) missing_bindings: RefCell<std::collections::BTreeMap<usize, Report>>,
    pub(super) class_data: RefCell<class_data::Storage>,
    /// Per function, the parameter indices and their definition-time slots.
    pub(super) captured_defaults: RefCell<HashMap<usize, Vec<(usize, usize)>>>,
    /// The current body or initializer used a return that can still change this round.
    pub(super) provisional_return: Cell<bool>,
    definitions: RefCell<HashMap<(DefinitionId, usize), ModuleSlot>>,
    /// A bare annotation creates no Python binding. A writable, non-null
    /// declaration can use an optional physical slot until the first store.
    deferred: RefCell<HashMap<usize, Type>>,
    value_origins: RefCell<HashMap<usize, ValueSource>>,
    class_slots: RefCell<HashMap<(DefinitionId, usize), usize>>,
    /// A type stored directly in an immutable class slot has no descriptor
    /// binding. Keep the resolved constructor independently of its spelling.
    constructors: RefCell<HashMap<usize, &'static str>>,
    pub(super) unittest_skips: RefCell<HashMap<(DefinitionId, usize), (usize, usize)>>,
    literal_tuples: RefCell<HashMap<ClassLiteral, usize>>,
    types: RefCell<Vec<Type>>,
    regex_globals: RefCell<HashMap<usize, regex::CaptureLayout>>,
    /// Finite scalar choices in fixed global slots. Reads retain the
    /// normal storage ABI, including the check for early access.
    literal_domains: RefCell<HashMap<usize, Type>>,
    /// Physical functions published in a module slot, in execution order.
    slot_functions: RefCell<HashMap<usize, Vec<usize>>>,
}

impl ModuleValues {
    pub(super) fn with_guarded_helpers(graph: &SourceGraph, entry: bool, first: usize) -> Self {
        let (guarded, local) = graph.guarded_helpers(entry, first);
        Self {
            guarded,
            local,
            ..Self::default()
        }
    }

    /// Only modules with multiple possible first-use sites need a flag.
    /// Mark completion after the last segment returns successfully. Keep
    /// all segments of a failed import retryable, including owned slots.
    pub(super) fn guard_repeated_initializers(
        &self,
        functions: &mut [ir::Function],
        owners: &[ModuleId],
    ) {
        let mut slots = HashMap::new();
        let mut types = self.types.borrow_mut();
        let ids = self
            .local
            .values()
            .flatten()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        for id in ids.into_iter().rev() {
            let body = &mut functions[id].body;
            ir::walk_expressions_mut(body, &mut |expr| {
                if let ExprKind::Builtin(op, _) = &mut expr.kind
                    && let Builtin::GlobalSet(slot) = *op
                {
                    *op = Builtin::MutableGlobalSet(slot);
                }
            });
            let &mut slot = slots.entry(owners[id]).or_insert_with(|| {
                let slot = types.len();
                types.push(Type::Bool);
                body.push(Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(
                        Builtin::MutableGlobalSet(slot),
                        vec![Expr::boolean(true)],
                    ),
                }));
                slot
            });
            let ready = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::MutableGlobalGet(slot), vec![]),
            };
            body.insert(
                0,
                Statement::If(ready, vec![Statement::Return(Expr::none())], vec![]),
            );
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

    pub(super) fn class_constructor(
        &self,
        owner: DefinitionId,
        ordinal: usize,
    ) -> Option<&'static str> {
        let slot = *self.class_slots.borrow().get(&(owner, ordinal))?;
        self.constructors.borrow().get(&slot).copied()
    }

    pub(super) fn slot_value(&self, slot: usize) -> Expr {
        self.load(slot, false)
    }

    fn load(&self, slot: usize, rebindable: bool) -> Expr {
        let read = if rebindable {
            Builtin::MutableGlobalGet(slot)
        } else {
            Builtin::GlobalGet(slot)
        };
        Expr {
            ty: self.types.borrow()[slot],
            kind: ExprKind::Builtin(read, vec![]),
        }
    }

    pub(super) fn value_origin(&self, value: &Expr) -> Option<ValueSource> {
        match &value.kind {
            ExprKind::Builtin(Builtin::GlobalGet(slot), _) => {
                self.value_origins.borrow().get(slot).cloned()
            }
            _ => None,
        }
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
                self.load(slot.index, slot.rebindable)
            }))
    }

    pub(super) fn slot(&self, definition: DefinitionId, member: usize) -> Option<usize> {
        self.definitions
            .borrow()
            .get(&(definition, member))
            .map(|slot| slot.index)
    }

    pub(super) fn declared_type(&self, slot: usize) -> Type {
        self.deferred
            .borrow()
            .get(&slot)
            .copied()
            .unwrap_or_else(|| self.types.borrow()[slot])
    }

    pub(super) fn settled_type(&self, definition: DefinitionId) -> Option<Type> {
        let slots = self.definitions.borrow();
        let slot = slots.get(&(definition, 0))?;
        (!slot.provisional_return).then(|| self.declared_type(slot.index))
    }

    fn insert_fixed(&self, definition: DefinitionId, member: usize, ty: Type) -> usize {
        self.insert(definition, member, ty, false)
    }

    fn insert(&self, definition: DefinitionId, member: usize, ty: Type, rebindable: bool) -> usize {
        let slot = self.reserve(ty);
        assert!(
            self.definitions
                .borrow_mut()
                .insert(
                    (definition, member),
                    ModuleSlot {
                        index: slot,
                        rebindable,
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

    /// Known contents do not make the read itself dispensable: a module
    /// can be called while its definitions are still being initialized.
    pub(super) fn string_constant(&self, types: &Types, value: &Expr) -> Option<String> {
        match &value.kind {
            ExprKind::Str(text) => Some(text.clone()),
            ExprKind::Builtin(Builtin::GlobalGet(slot), _) => {
                let &domain = self.literal_domains.borrow().get(slot)?;
                let choices = types.literal_strings(domain)?;
                let [text] = &*choices else {
                    return None;
                };
                Some(text.clone())
            }
            _ => None,
        }
    }

    pub(super) fn literal_fits(&self, types: &Types, value: &Expr, expected: Type) -> bool {
        matches!(expected, Type::IntLiteral(_) | Type::StrLiteral(_))
            && matches!(value.kind,ExprKind::Builtin(Builtin::GlobalGet(slot),_)
                if self.literal_domains.borrow().get(&slot)
                    .is_some_and(|&domain|literals::domain_fits(types,domain,expected)))
    }

    fn publish_literals(&self, types: &Types, slot: usize, value: &Expr) {
        if !matches!(
            value.ty,
            Type::Str | Type::Int | Type::StrLiteral(_) | Type::IntLiteral(_)
        ) {
            return;
        }
        let mut items = Vec::new();
        let mut work = vec![value];
        while let Some(expr) = work.pop() {
            match &expr.kind {
                ExprKind::Str(text) | ExprKind::Int(text) => items.push(text.clone()),
                ExprKind::Conditional(_, yes, no) => work.extend([&**yes, &**no]),
                ExprKind::Builtin(Builtin::LiteralView, args) if args.len() == 1 => {
                    work.push(&args[0])
                }
                _ => return,
            }
        }
        let domain = if matches!(value.ty, Type::Str | Type::StrLiteral(_)) {
            types.string_literal(items)
        } else {
            types.integer_literal(items)
        };
        self.literal_domains.borrow_mut().insert(slot, domain);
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

pub(super) struct ClassNamespace {
    class: usize,
    calls: Vec<usize>,
}

struct Checkpoint {
    statement: usize,
    body: Range<usize>,
    initialized: usize,
    binding_reads: HashSet<DefinitionId>,
    local_methods: Vec<usize>,
}

impl Checkpoint {
    fn record(
        output: Option<&mut Vec<Self>>,
        statement: usize,
        body: Range<usize>,
        initialized: usize,
        checker: &mut Checker<'_>,
    ) {
        let binding_reads = std::mem::take(checker.binding_reads.get_mut());
        if let Some(checkpoints) = output {
            checkpoints.push(Self {
                statement,
                body,
                initialized,
                binding_reads,
                local_methods: checker
                    .class_namespace
                    .as_mut()
                    .map(|ns| std::mem::take(&mut ns.calls))
                    .unwrap_or_default(),
            });
        }
    }
}

impl Checker<'_> {
    pub(super) fn class_local_call(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let Some(ns) = self.class_namespace.as_mut() else {
            return Ok(None);
        };
        let Some(name) = self.graph.class_local_name(self.module, call.func()) else {
            return Ok(None);
        };
        let unsupported = || {
            error(
                self.source,
                &call.func(),
                "this class-local call requires a previously defined, synchronous, non-generator static method",
            )
        };
        let class = &self.classes.declarations.definitions[ns.class];
        let signature = if let Some(crate::classes::ClassValue::Binding(Binding::Definition(id))) =
            class.static_bindings.get(name)
        {
            // For staticmethod(helper), the collector captured the function
            // at assignment time. Its module definition must already be live.
            let source = &self.graph.modules[id.module];
            if !source.is_program_source()
                || !matches!(source.parsed.syntax().body().at(id.statement).classify(), ast::StmtKind::FunctionDef(f) if f.decorator_list().is_empty())
            {
                return Err(unsupported());
            }
            self.functions.get(id).ok_or_else(unsupported)?
        } else {
            let signature = self.classes.methods[ns.class]
                .get(name)
                .ok_or_else(unsupported)?;
            let method = signature.method.ok_or_else(unsupported)?;
            if method.class != ns.class
                || class.method_kinds[method.index] != crate::classes::MethodKind::Static
                || class.method_origins[method.index] != class.definition
                || class.methods[method.index].end() > call.start()
            {
                return Err(unsupported());
            }
            ns.calls.push(signature.id);
            signature
        };
        if self.classes.generators.contains(&signature.id)
            || self.classes.producer_items.contains_key(&signature.id)
            || signature.asynchronous
        {
            return Err(unsupported());
        }
        let expanded = self.expand_closed_call(call);
        self.source_call(
            expanded.as_ref().map_or(call, syntax::Syntax::node),
            signature,
            None,
            0,
        )
        .map(Some)
    }

    pub(super) fn class_local_value(&self, expr: ast::Expr<'_>) -> Option<Result<Expr, String>> {
        let ns = self.class_namespace.as_ref()?;
        let name = self.graph.class_local_name(self.module, expr)?;
        let class = &self.classes.declarations.definitions[ns.class];
        Some(match name {
            "__module__" => Ok(unpacking::string(self.runtime_module_name(self.module))),
            "__qualname__" => Ok(unpacking::string(&class.name)),
            "__firstlineno__" => Ok(Expr::integer(
                self.graph
                    .session
                    .source_line(self.module, class.node().start()),
            )),
            _ => Err(self.classified_error(
                Kind::UnsupportedRepresentation,
                &expr,
                &format!("the class-local binding '{name}' has no native value"),
            )),
        })
    }

    /// Nested invokes evaluate all factory expressions in source order,
    /// then apply their results inside out. Only the final object reaches
    /// the module namespace. No Python function object is required.
    pub(super) fn apply_decorators(
        &mut self,
        function: ast::StmtFunctionDef<'_>,
        signature: &Signature,
    ) -> Result<Expr, String> {
        let mut stack = Vec::new();
        for decorator in function.decorator_list() {
            if self.graph.identity_decorator(self.module, decorator) {
                continue;
            }
            let callee = self.expr(decorator.expression())?;
            let Some((inputs, result)) = self.types.signature(callee.ty) else {
                // A deferred factory error is more useful than a second
                // diagnostic about the placeholder left at the call site.
                if callee.is_unrepresented()
                    && let Some(failure) = self.unrepresented.borrow().clone()
                {
                    return Err(failure);
                }
                return Err(error(
                    self.source,
                    &decorator,
                    &format!(
                        "a source decorator must have a fixed callable signature, got {}",
                        self.type_name(callee.ty)
                    ),
                ));
            };
            let [input] = inputs.as_slice() else {
                return Err(error(
                    self.source,
                    &decorator,
                    "a source decorator must accept one positional argument",
                ));
            };
            if matches!(result, Type::Coroutine(_)) {
                return Err(error(
                    self.source,
                    &decorator,
                    "asynchronous decorator application is unsupported",
                ));
            }
            stack.push((decorator, callee, *input, result));
        }
        let expected = stack.last().map(|item| item.2);
        let mut value = self.callable_value(signature, None, expected, &function)?;
        for (decorator, callee, input, result) in stack.into_iter().rev() {
            let original = self.coerce(value, input, &decorator)?;
            value = Expr {
                ty: result,
                kind: ExprKind::Invoke {
                    callable: Box::new(callee),
                    args: ir::CallArgs::positional(vec![original]),
                },
            };
        }
        Ok(value)
    }

    pub(super) fn with_present_global<T>(
        &mut self,
        slot: Option<usize>,
        check: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let depth = self.present_globals.len();
        self.present_globals.extend(slot);
        let result = check(self);
        self.present_globals.truncate(depth);
        result
    }

    pub(super) fn read_module_value(
        &self,
        definition: DefinitionId,
        member: Option<usize>,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        self.read_binding(definition, member, at, false)
    }

    fn read_binding(
        &self,
        definition: DefinitionId,
        member: Option<usize>,
        at: &impl Ranged,
        importing: bool,
    ) -> Result<Expr, String> {
        let value = self
            .globals
            .read(definition, member.unwrap_or(0))?
            .ok_or_else(|| {
                if self.graph.identity_lambda(definition) {
                    return error(
                        self.source,
                        at,
                        "a module identity lambda only supports direct calls",
                    );
                }
                error(
                    self.source,
                    at,
                    "module value is not initialized on this path",
                )
            })?;
        let value = if let ExprKind::Builtin(Builtin::MutableGlobalGet(slot), _) = value.kind
            && let Some(&ty) = self.globals.deferred.borrow().get(&slot)
        {
            self.checked_global(definition, value, ty, importing)
        } else if let ExprKind::Builtin(Builtin::GlobalGet(slot), _) = value.kind
            && self.present_globals.contains(&slot)
            && let Some(payload) = self.types.payload(value.ty)
        {
            Expr {
                ty: payload,
                kind: ExprKind::Unwrap(Box::new(value)),
            }
        } else {
            value
        };
        self.container_read(value, at)
    }

    /// Test presence separately from truth. No Python code runs between
    /// this test and the load, and a rebind cannot clear the presence bit.
    fn checked_global(&self, id: DefinitionId, value: Expr, ty: Type, importing: bool) -> Expr {
        let module = &self.graph.modules[id.module];
        let name = module.value_name_at(id).expect("declared global");
        let missing = if !importing && self.module == id.module {
            unbound_locals::module_name_failure(name)
        } else {
            let origin = if id.module == self.graph.entry {
                "__main__"
            } else {
                &module.name
            };
            let (kind, message) = if importing {
                let filename = self.graph.module_filename(id.module).display();
                (
                    "ImportError",
                    format!("cannot import name '{name}' from '{origin}' ({filename})"),
                )
            } else {
                (
                    "AttributeError",
                    format!("module '{origin}' has no attribute '{name}'"),
                )
            };
            Statement::raise(Expr {
                ty: Type::Exception,
                kind: ExprKind::Exception {
                    kind: exception_kind(kind).unwrap(),
                    message: Some(Box::new(unpacking::string(message))),
                },
            })
        };
        let absent = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsNone, vec![value.clone()]),
        };
        Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::If(absent, vec![missing], vec![])],
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Unwrap(Box::new(value)),
                }),
                clear: vec![],
            },
        }
    }

    /// Execute assignments in the class namespace at the definition's source position.
    /// A class local is visible to later initializers, but inherited names are not.
    fn initialize_class_values(
        &mut self,
        definition: DefinitionId,
        class_id: usize,
        mut body: Option<&mut Vec<Statement>>,
        mut checkpoints: Option<&mut Vec<Checkpoint>>,
    ) -> Result<(), String> {
        use crate::classes::ClassValue;
        let class = &self.classes.declarations.definitions[class_id];
        for (index, skip) in class.skip_decorators.iter().enumerate() {
            if !self.unittest_case(class_id) {
                return Err(error(
                    self.source,
                    &class.node(),
                    "native unittest class skip decorators require TestCase",
                ));
            }
            let start = body.as_deref().map_or(0, Vec::len);
            let initialized = self.globals.types.borrow().len();
            let condition = self.class_skip_condition(skip.condition.node())?;
            self.expect(Type::Bool, condition.ty, &skip.condition)?;
            let reason = self.expr(skip.reason.node())?;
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
                self,
            );
        }
        // A class rebinding needs a cell even if the body had no
        // literal. Do not expose that cell as a class-body local.
        if self
            .classes
            .declarations
            .written_class_docs
            .contains(&definition)
            && self.implicit_documentation(class_id, "__doc__")
        {
            let start = body.as_deref().map_or(0, Vec::len);
            let initialized = self.globals.types.borrow().len();
            let doc = self.initial_documentation(class_id, &class.node())?;
            let value = self.class_storage_value(class_id, "__doc__", doc, &class.node())?;
            let slot = self.globals.reserve(value.ty);
            self.record_class_cell(class_id, "__doc__", slot, value.ty);
            if let Some(body) = body.as_deref_mut() {
                body.push(Statement::store_global(slot, value));
            }
            Checkpoint::record(
                checkpoints.as_deref_mut(),
                definition.statement,
                start..body.as_deref().map_or(0, Vec::len),
                initialized,
                self,
            );
        }
        if !class
            .static_bindings
            .values()
            .any(|v| matches!(v, ClassValue::Runtime { owner, .. } if *owner == definition))
        {
            return self.inherit_class_data(class_id, body);
        }
        self.class_namespace = Some(ClassNamespace {
            class: class_id,
            calls: Vec::new(),
        });
        let mut locals = Vec::new();
        let first = body.as_deref().map_or(0, Vec::len);
        let initial_doc = (self.graph.python_optimization() < 2)
            .then(|| docstring(class.node().body()))
            .flatten()
            .map(ClassValue::String);
        for (ordinal, stmt) in class.node().body().iter().enumerate() {
            let (name, binding) = match stmt.classify() {
                ast::StmtKind::Expr(_) if ordinal == 0 => ("__doc__", initial_doc.as_ref()),
                _ if let Some((ast::ExprKind::Name(target), _)) =
                    imre_ast::single_assignment(stmt)
                        .map(|(target, value)| (target.classify(), value)) =>
                {
                    (target.id(), class.static_bindings.get(target.id()))
                }
                _ => continue,
            };
            let start = body.as_deref().map_or(0, Vec::len);
            let initialized = self.globals.types.borrow().len();
            let value = match binding {
                Some(ClassValue::Runtime { owner, ordinal: at })
                    if *owner == definition
                        && *at == ordinal
                        && let Some((_, expression)) = imre_ast::assignment_parts(stmt) =>
                {
                    if class_scoped_child(expression)
                        && !(matches!(expression.classify(), ast::ExprKind::DictComp(_))
                            && !ast::helpers::any_over_expr(expression, |expr| {
                                expr.as_name_expr().is_some_and(|n| {
                                    self.shadowing_locals.contains(n.id()) || n.id() == "__class__"
                                })
                            }))
                    {
                        return Err(error(
                            self.source,
                            &expression,
                            "nested scopes in a class initializer are unsupported",
                        ));
                    }
                    // ClassVar normalization preserves the source ordinal. A
                    // computed Final dictionary also needs its payload type
                    // after earlier bindings have entered the class namespace.
                    let value = if let Some(ast::StmtKind::ClassDef(source_class)) =
                        self.graph.modules[definition.module]
                            .parsed
                            .suite()
                            .get(definition.statement)
                            .map(|node| node.classify())
                        && let Some(ast::StmtKind::AnnAssign(field)) =
                            source_class.body().get(ordinal).map(|node| node.classify())
                        && let ast::ExprKind::Subscript(outer) = field.annotation().classify()
                        && match self.graph.resolve_type(definition.module, outer.value()) {
                            Some(Binding::Intrinsic(Intrinsic::ClassVar)) => matches!(
                                expression.classify(), ast::ExprKind::Call(call) if self.is_defaultdict_constructor(call.func())
                            ),
                            Some(Binding::Intrinsic(Intrinsic::Final)) => expression.is_dict_expr(),
                            _ => false,
                        } {
                        let expected = annotation(
                            outer.slice(),
                            self.graph,
                            self.module,
                            self.classes.declarations,
                            self.types,
                        )?;
                        self.expr_expected(expression, expected)?
                    } else {
                        self.expr(expression)?
                    };
                    if value.ty != Type::BuiltinClass
                        && !class_data_type(value.ty, self.types, self.classes)
                    {
                        // Report the operation that failed before diagnosing
                        // whether its result fits in a class attribute.
                        self.finish_region(Ok(()))?;
                        return Err(error(
                            self.source,
                            &expression,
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
            let constructor = match &value.kind {
                ExprKind::Builtin(Builtin::ClassNameView, args)
                    if let [name] = args.as_slice()
                        && let ExprKind::Str(name) = &name.kind =>
                {
                    ["int", "float", "bool", "str", "bytes"]
                        .into_iter()
                        .find(|candidate| *candidate == name)
                }
                _ => None,
            };
            let temporary = self.hidden(value.ty);
            if let Some(body) = body.as_deref_mut() {
                body.push(Statement::Assign(temporary, value));
            }
            if matches!(binding, Some(ClassValue::Runtime { .. })) {
                let value =
                    self.class_storage_value(class_id, name, self.local(temporary), &stmt)?;
                let slot = self.globals.reserve(value.ty);
                self.globals
                    .class_slots
                    .borrow_mut()
                    .insert((definition, ordinal), slot);
                // A writable class or instance attribute has a cell instead.
                if value.ty == Type::BuiltinClass
                    && let Some(name) = constructor
                {
                    self.globals.constructors.borrow_mut().insert(slot, name);
                }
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
                self,
            );
        }
        self.class_namespace = None;
        // A class attribute needs a local copy only if a later initializer
        // reads it. Publishing a value directly also lets literal-pool
        // emission discard validated regexes with no readers.
        if let Some(body) = body.as_deref_mut() {
            let bindings = &mut body[first..];
            let mut reads = HashMap::<usize, usize>::new();
            ir::walk_expressions(bindings, &mut |expr| {
                if let ExprKind::Local(slot) = expr.kind {
                    *reads.entry(slot).or_default() += 1;
                }
            });
            for i in 1..bindings.len() {
                if let [Statement::Assign(slot, value), Statement::Expr(store)] =
                    &mut bindings[i - 1..=i]
                    && let ExprKind::Builtin(Builtin::GlobalSet(_), args) = &mut store.kind
                    && matches!(args[0].kind, ExprKind::Local(local) if local == *slot)
                    && reads.get(slot) == Some(&1)
                {
                    std::mem::swap(value, &mut args[0]);
                    // Keep checkpoint offsets intact.
                    bindings[i - 1] = Statement::Expr(Expr::none());
                }
            }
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

    pub(super) fn global_assignment(&self, statement: ast::Stmt<'_>) -> Option<DefinitionId> {
        let first = self.graph.modules[self.module].rebound_target(self.module, statement)?;
        (self.module_scope
            || crate::modules::write_target(statement)
                .is_some_and(|target| self.graph.session.explicitly_global(self.module, target)))
        .then_some(first)
    }

    pub(super) fn replace_global(
        &mut self,
        first: DefinitionId,
        statement: ast::Stmt<'_>,
    ) -> Result<Statement, String> {
        let slot = self.globals.slot(first, 0).ok_or_else(|| {
            error(
                self.source,
                &statement,
                "module value is not initialized on this path",
            )
        })?;
        let ty = self.globals.declared_type(slot);
        let value = match statement.classify() {
            ast::StmtKind::Assign(assign) => {
                self.assignment_rhs(assign.targets().at(0), assign.value(), (ty, None))?
            }
            ast::StmtKind::AugAssign(assign) => {
                if !matches!(
                    ty,
                    Type::Bool | Type::Int | Type::Float | Type::Str | Type::Bytes
                ) {
                    return Err(self.classified_error(
                        Kind::UnsupportedRepresentation, &assign.target(),
                        "in-place updates of a shared global require bool, int, float, str or bytes",
                    ));
                }
                let old = self.read_module_value(first, None, &assign.target())?;
                let rhs = self.expr(assign.value())?;
                let value = self.binary_expr(assign.op(), old, rhs, statement)?;
                self.coerce(value, ty, &statement)?
            }
            _ => {
                let value = self.module_assignment(statement)?;
                self.coerce(value, ty, &statement)?
            }
        };
        if value.ty == Type::Unrepresented {
            return Err(self.classified_error(Kind::UnsupportedRepresentation,&statement,
                "module variables need a consistent type across assignments. Use separate variables for different types"));
        }
        let value = if self.globals.deferred.borrow().contains_key(&slot) {
            Expr {
                ty: self.types.optional(ty),
                kind: ExprKind::Present(Box::new(value)),
            }
        } else {
            value
        };
        Ok(Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::MutableGlobalSet(slot), vec![value]),
        }))
    }

    /// A read-only function registry can publish one common callable
    /// signature while preserving all result tags used by its entries.
    /// Require every source binding and positional input to agree.
    pub(super) fn stream_registry(&self, value: ast::Expr<'_>, expected: Type) -> Option<Type> {
        let (key, callback) = self.types.read_only_entries(expected)?;
        let (params, result) = self.types.signature(callback)?;
        if result != Type::TextIO {
            return None;
        }
        let entries = value.as_dict_expr()?.items();
        let operands = self.graph.session.operand_types(self.module);
        let mut common = None;
        for item in entries {
            item.key.as_ref()?;
            let id = operands.function_declaration(item.value)?;
            let sig = self.functions.get(&id)?;
            if sig.asynchronous
                || sig.method.is_some()
                || !sig.params.iter().map(|p| p.ty).eq(params.iter().copied())
                || self.types.stream_wrapper(sig.returns).is_none()
                || common.is_some_and(|ty| ty != sig.returns)
            {
                return None;
            }
            common = Some(sig.returns);
        }
        Some(
            self.types
                .read_only_mapping(key, self.types.callable(params, common?)),
        )
    }

    fn module_assignment(&mut self, statement: ast::Stmt<'_>) -> Result<Expr, String> {
        match statement.classify() {
            ast::StmtKind::Expr(doc)
                if let ast::ExprKind::StringLiteral(text) = doc.value().classify() =>
            {
                check_string(text, self.source)?;
                Ok(if self.graph.python_optimization() < 2 {
                    let doc = imre_ast::strings::clean_doc(text.value().to_str());
                    Expr {
                        ty: self.types.string_literal(vec![doc.clone()]),
                        kind: ExprKind::Str(doc),
                    }
                } else {
                    Expr::none()
                })
            }
            ast::StmtKind::If(guard) => {
                if self.graph.reachable_only()
                    && let Some(value) = self.graph.fixed_branch_initializer(self.module, statement)
                {
                    return self.expr(value);
                }
                self.conditional(crate::modules::branch_expression(guard).root(), None, None)
            }
            ast::StmtKind::Assign(assignment) => self.expr(assignment.value()),
            ast::StmtKind::AnnAssign(assignment) => {
                let value = assignment.value().ok_or_else(|| {
                    error(
                        self.source,
                        &statement,
                        "module values require an initializer",
                    )
                })?;
                if self.resolve(assignment.annotation())
                    == Some(Binding::Intrinsic(Intrinsic::Final))
                {
                    self.expr(value)
                } else {
                    let ty = annotation(
                        assignment.annotation(),
                        self.graph,
                        self.module,
                        self.classes.declarations,
                        self.types,
                    )?;
                    let ty = self.stream_registry(value, ty).unwrap_or(ty);
                    let result = self.expr_expected(value, ty)?;
                    if self.native_type_proof(&result, ty) {
                        self.checked_native_operand(
                            value.range(),
                            TypeDeclaration {
                                module: self.module,
                                annotation: assignment.annotation().range(),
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
        statement: ast::Stmt<'_>,
        definition: DefinitionId,
        mut body: Option<&mut Vec<Statement>>,
    ) -> Result<(), String> {
        use crate::modules::ModuleSnapshot;
        let snapshot = self.graph.modules[self.module]
            .snapshots
            .get(&definition.statement);
        if let Some(ModuleSnapshot::Absent {
            values: fallback, ..
        }) = snapshot
        {
            use crate::modules::AbsentValue;
            for (member, item) in fallback.iter().enumerate() {
                let value = match item {
                    AbsentValue::None => Expr::none(),
                    AbsentValue::Zero => Expr::integer(0),
                    AbsentValue::Error(name) => self.missing_module_error(name),
                };
                let slot = self.globals.insert_fixed(definition, member, value.ty);
                if let Some(body) = body.as_deref_mut() {
                    body.push(Statement::store_global(slot, value));
                }
            }
            return Ok(());
        }
        if let Some(ModuleSnapshot::Shared) = snapshot {
            let ast::StmtKind::Assign(store) = statement.classify() else {
                unreachable!()
            };
            let value = self.expr(store.value())?;
            let slot = self.globals.insert_fixed(definition, 0, value.ty);
            self.globals.publish_literals(self.types, slot, &value);
            if let Some(body) = body {
                body.push(Statement::store_global(slot, value));
            }
            return Ok(());
        }
        if let Some(ModuleSnapshot::Tuple(_)) = snapshot {
            let (_, items) = crate::modules::literal_members(statement)
                .expect("module member initializer was checked during binding");
            // Type every member before publishing any slots. A failed
            // inference round must not expose an incomplete assignment.
            let values = items
                .iter()
                .map(|item| self.expr(item))
                .collect::<Result<Vec<_>, _>>()?;
            for (member, value) in values.into_iter().enumerate() {
                let slot = self.globals.insert_fixed(definition, member, value.ty);
                if let Some(body) = body.as_deref_mut() {
                    body.push(Statement::store_global(slot, value));
                }
            }
            return Ok(());
        }
        if let Some(ModuleSnapshot::Values(sources)) = snapshot {
            // Read every source before allocating slots: inference can retry a pending initializer.
            let values = sources
                .iter()
                .map(|&source| {
                    let value = self.read_binding(source, None, &statement, true)?;
                    Ok((value, self.globals.provisional_return.take()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            for (member, (value, provisional)) in values.into_iter().enumerate() {
                self.globals.provisional_return.set(provisional);
                let slot = self.globals.insert_fixed(definition, member, value.ty);
                if let Some(origin) = self.globals.value_origin(&value) {
                    self.globals.value_origins.borrow_mut().insert(slot, origin);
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
        let module = &self.graph.modules[self.module];
        let rebindable = module.rebound_values.contains(&definition.statement);
        if !rebindable && let Some(first) = module.rebound_target(self.module, statement) {
            let store = self.replace_global(first, statement)?;
            if let Some(body) = body {
                body.push(store);
            }
            return Ok(());
        }
        if rebindable
            && let ast::StmtKind::AnnAssign(decl) = statement.classify()
            && decl.value().is_none()
            && decl.simple()
            && let Some(name) = module.value_name_at(definition)
            && !name.starts_with("__")
            && !crate::analysis::is_builtin_name(name)
        {
            let ty = annotation(
                decl.annotation(),
                self.graph,
                self.module,
                self.classes.declarations,
                self.types,
            )?;
            // None must remain distinct from an unbound name. Keep the
            // annotation contract on logical reads and all later writes.
            if matches!(
                ty,
                Type::Class(_) | Type::Bool | Type::Int | Type::Float | Type::Str | Type::Bytes
            ) {
                let physical = self.types.optional(ty);
                let slot = self.globals.insert(definition, 0, physical, true);
                self.globals.deferred.borrow_mut().insert(slot, ty);
                if let Some(body) = body {
                    body.push(Statement::store_global(slot, Expr::absent(physical)));
                }
                return Ok(());
            }
        }
        let parser = if rebindable {
            None
        } else {
            self.saved_datetime_parser(statement, calendar::ParserBinding::Global(definition))
        };
        let exact_parser = parser.is_some();
        let mut value = if let Some((_, value)) = parser {
            value
        } else if let Some(ModuleSnapshot::ClassChoice([first, second])) = snapshot {
            let guard = statement.as_if_stmt().expect("class choice has a guard");
            let test = self.condition(guard.test())?;
            let select = || {
                let classes = &self.classes.declarations.ids;
                let a = *classes.get(first)?;
                let b = *classes.get(second)?;
                let (base, ty) = self.shared_constructor(a, b)?;
                Some((a, b, base, ty))
            };
            let Some((a, b, base, ty)) = select() else {
                return Err(error(
                    self.source,
                    &statement,
                    "conditional class imports require a common checked initializer",
                ));
            };
            let yes = self.record_constructor_value(a, base, ty, guard.test())?;
            let no = self.record_constructor_value(b, base, ty, guard.test())?;
            let [yes, no] = if let Some(arms) = self.globals.guarded.get(&definition) {
                let mut initialize = |calls: &[usize], value| {
                    self.calls.extend(calls.iter().copied());
                    Expr::scope(
                        calls.iter().copied().map(initializer_call).collect(),
                        value,
                        Vec::new(),
                    )
                };
                [initialize(&arms[0], yes), initialize(&arms[1], no)]
            } else {
                [yes, no]
            };
            Expr {
                ty,
                kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
            }
        } else if let Some(ModuleSnapshot::Intrinsic(symbol)) = snapshot {
            self.import_sys_value(*symbol)
        } else if let ast::StmtKind::Assign(assign) = statement.classify()
            && matches!(assign.value().classify(), ast::ExprKind::DictComp(_))
            && let Some(names) = crate::modules::static_exports::integer_names(
                module.parsed.syntax().body(),
                definition.statement,
            )
        {
            let entries = names
                .into_iter()
                .map(|(value, name)| ir::DictEntry {
                    key: Some(Expr::integer(value)),
                    value: unpacking::string(name),
                })
                .collect();
            Expr {
                ty: self.types.dict(Type::Int, Type::Str),
                kind: ExprKind::Dict(entries),
            }
        } else if !rebindable
            && let ast::StmtKind::Assign(assign) = statement.classify()
            && let Some([ast::ExprKind::Name(name)]) = assign
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && let Some(ty) = self.module_container_hint(
                name.id(),
                assign.value(),
                module
                    .parsed
                    .syntax()
                    .body()
                    .slice(definition.statement + 1..),
            )
        {
            self.expr_expected(assign.value(), ty)?
        } else if self.types.module_list_uses_strings(definition) == Some(true)
            && let ast::StmtKind::Assign(assign) = statement.classify()
        {
            self.expr_expected(assign.value(), self.types.list(Type::Str))?
        } else if let ast::StmtKind::Assign(assign) = statement.classify()
            && let Some([ast::ExprKind::Name(name)]) = assign
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && let Some(call) = assign.value().as_call_expr()
            && self.is_defaultdict_constructor(call.func())
            && self.default_list_factory(call)
            && let Some(ty) = self.inserted_nested_list(
                name.id(),
                true,
                module
                    .parsed
                    .syntax()
                    .body()
                    .slice(definition.statement + 1..),
            )
        {
            self.expr_expected(assign.value(), ty)?
        } else {
            self.module_assignment(statement)?
        };
        // A native frozenset predicate captures only its already-initialized immutable set.
        let frozen_predicate = matches!(&value.kind, ExprKind::Callable { receiver: Some(set), .. }
            if matches!(set.ty, Type::FrozenStrings | Type::FrozenInts));
        let fixed_len = !rebindable && self.fixed_len(&value).is_some();
        let saved = self
            .globals
            .saved_function(&value)
            .or_else(|| {
                // Track calls through a closed partial's helper for initialization checks.
                self.types.partial_function(value.ty)?;
                let ExprKind::Scope { value, .. } = &value.kind else {
                    return None;
                };
                let ExprKind::Callable { function, .. } = value.kind else {
                    return None;
                };
                Some(function)
            })
            .filter(|_| !rebindable);
        // An immutable global can own the closure returned by a direct
        // checked call. Preserve the entire callable record. Indirect uses
        // keep the normal target set for initialization-order validation.
        let factory_result = !rebindable
            && self.types.is_synchronous_callback(value.ty)
            && matches!(&value.kind, ExprKind::Call(..));
        if !exact_parser
            && !frozen_predicate
            && !factory_result
            && !fixed_len
            && saved.is_none()
            && callables::contains_callable(value.ty, self.types)
            && callables::handler_signature(value.ty, self.types).is_none()
        {
            if matches!(value.ty, Type::Callable(_))
                && let ast::StmtKind::Assign(assign) = statement.classify()
                && let Some([target]) = assign.targets().as_array()
                && target.is_name_expr()
                && self.graph.modules[self.module].is_program_source()
                && self
                    .graph
                    .session
                    .unannotated_module_store(self.module, target)
            {
                return Err(self.unsupported_builtin("module callable storage", &statement));
            }
            return Err(error(
                self.source,
                &statement,
                "imported module values cannot contain callable values",
            )
            .classify(Kind::UnsupportedRepresentation));
        }
        if rebindable {
            if statement.is_expr_stmt() {
                value = self.coerce(value, Type::ObjectValue, &statement)?;
            } else if !class_data_type(value.ty, self.types, self.classes)
                && !matches!(
                    self.types.payload(value.ty).unwrap_or(value.ty),
                    Type::Class(_) | Type::SourceModule
                )
            {
                return Err(error(
                    self.source,
                    &statement,
                    "a rebindable module value requires plain scalar or container storage",
                )
                .classify(Kind::UnsupportedRepresentation));
            }
        }
        let slot = self.globals.insert(definition, 0, value.ty, rebindable);
        let origin = if fixed_len {
            Some(ValueSource::BuiltinLen)
        } else if !rebindable && self.types.is_display_container(value.ty) {
            match statement.classify() {
                ast::StmtKind::AnnAssign(assign) => {
                    let declaration = TypeDeclaration {
                        module: self.module,
                        annotation: assign.annotation().range(),
                    };
                    self.declare_container(&value, declaration, &assign);
                    Some(ValueSource::Declaration(declaration))
                }
                ast::StmtKind::Assign(assign)
                    if let Some([target]) = assign.targets().as_array()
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
            }
        } else {
            None
        };
        if let Some(origin) = origin {
            self.globals.value_origins.borrow_mut().insert(slot, origin);
        }
        if let Some(target) = saved {
            self.globals.publish_function(slot, target);
        }
        if !rebindable {
            self.globals.publish_literals(self.types, slot, &value);
        }
        if !rebindable && let Some(groups) = self.globals.regex_groups(&value) {
            self.globals.regex_globals.borrow_mut().insert(slot, groups);
        }
        if let Some(body) = body
            && self.unrepresented.get_mut().is_none()
        {
            body.push(Statement::store_global(slot, value));
        }
        Ok(())
    }
}

fn class_data_type(ty: Type, types: &Types, classes: &ClassInfo<'_>) -> bool {
    if types.recursive_list(ty) {
        return false;
    }
    match ty {
        Type::None
        | Type::Bool
        | Type::Int
        | Type::Float
        | Type::Str
        | Type::Bytes
        | Type::IntEnum(_)
        | Type::StrEnum(_)
        | Type::RegexPattern
        | Type::FrozenStrings
        | Type::FrozenInts
        | Type::ListInt => true,
        Type::Class(_) => types.hashable_key(ty),
        Type::List(_) => types.element(ty).is_some_and(|t| class_data_type(t, types, classes)),
        Type::Set(_) => types
            .set_element(ty)
            .is_some_and(|t| class_data_type(t, types, classes)),
        Type::VarTuple(_) => types.var_tuple_element(ty).is_some_and(|item| {
            // An immutable tuple of scalar records cannot point back to the
            // shared container. Do not permit an open, recursive layout here.
            class_data_type(item, types, classes)
                || matches!(item, Type::Class(id) if !classes.has_concrete_subclasses(id)
                    && classes.fields[id].iter().all(|field| matches!(field, Type::None | Type::Bool | Type::Int | Type::Float | Type::Str | Type::Bytes)))
        }),
        Type::Tuple(_) => types
            .fields(ty)
            .is_some_and(|fields| fields.into_iter().all(|t| class_data_type(t, types, classes))),
        Type::Optional(_) => types.payload(ty).is_some_and(|t| class_data_type(t, types, classes)),
        Type::Dict(_) => types
            .mapping(ty)
            .is_some_and(|(k, v)| class_data_type(k, types, classes) && class_data_type(v, types, classes)),
        _ => false,
    }
}

fn class_scoped_child(value: ast::Expr<'_>) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_expr};
    struct Nested(bool);
    impl<'a> Visitor<'a> for Nested {
        fn visit_expr(&mut self, node: ast::Expr<'a>) {
            if matches!(
                node.classify(),
                ast::ExprKind::Lambda(_)
                    | ast::ExprKind::ListComp(_)
                    | ast::ExprKind::SetComp(_)
                    | ast::ExprKind::DictComp(_)
                    | ast::ExprKind::Generator(_)
                    | ast::ExprKind::Named(_)
            ) {
                self.0 = true;
            } else if !self.0 {
                walk_expr(self, node.classify());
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
    /// First unpublished statement index after this segment.
    end: usize,
    checkpoints: Vec<Checkpoint>,
}

pub(super) struct ModuleBlock {
    start: usize,
    pending: Option<Failure>,
    checkpoints: Option<Vec<Checkpoint>>,
}

impl ModuleBlock {
    fn statement(
        &mut self,
        checker: &mut Checker<'_>,
        index: usize,
        body: &mut Vec<Statement>,
    ) -> Result<(), String> {
        let module = &checker.graph.modules[checker.module];
        checker.globals.provisional_return.set(false);
        // A refused region cannot publish a fixed initializer. Continue checking
        // its bindings and diagnostics without retaining stores or their checkpoints.
        if checker.unrepresented.get_mut().is_some() {
            self.checkpoints = None;
        }
        if self.checkpoints.is_none() {
            body.clear();
        }
        let statement = &module.parsed.syntax().body().at(index);
        let definition = DefinitionId {
            module: checker.module,
            statement: index,
        };
        if module.import_config_slot(*statement).is_some()
            || checker.graph.unused_global(definition)
            || checker.graph.identity_lambda(definition)
        {
            return Ok(());
        }
        let imported_main = checker
            .graph
            .imported_main_guard(checker.module, *statement);
        if checker.graph.reachable_only() && imported_main {
            return Ok(());
        }
        let initialized = checker.globals.types.borrow().len();
        let start = body.len();
        let reachable = checker.reachable;
        self.lower_statement(checker, definition, body)?;
        if imported_main {
            // Check the body for diagnostics even though it never executes.
            checker.reachable = reachable;
            checker.binding_reads.get_mut().clear();
            body.truncate(start);
            return Ok(());
        }
        // Ordinary definitions publish references. Applying a decorator
        // executes code and must participate in initialization checks.
        let start = if matches!(statement.classify(), ast::StmtKind::ClassDef(_))
            || (statement.is_function_def_stmt()
                && !checker.graph.decorated_functions.contains(&definition))
        {
            body.len()
        } else {
            start
        };
        self.record(checker, index, start..body.len(), initialized);
        Ok(())
    }

    fn lower_statement(
        &mut self,
        checker: &mut Checker<'_>,
        definition: DefinitionId,
        body: &mut Vec<Statement>,
    ) -> Result<(), String> {
        let index = definition.statement;
        let module = &checker.graph.modules[checker.module];
        let statement = &module.parsed.syntax().body().at(index);
        let erased = module.type_guards.binary_search(&index).is_ok();
        let emit = self.checkpoints.is_some();
        // Module-level PEP 695 alias bodies are lazy. Annotations use
        // their resolved type, and reading an alias object stays unsupported.
        if matches!(statement.classify(), ast::StmtKind::TypeAlias(a) if a.type_params().is_none())
            || erased
            || checker.graph.erased_parameter(definition)
            || local_functions::type_variable(checker.graph, checker.module, *statement)
        {
            return Ok(());
        }

        // Run the implicit hasattr(module, "__path__") exactly once per
        // statement, before any import snapshot. Suppress only AttributeError.
        if let Some(hook) = module.path_probes.get(&index) {
            let Some(sig) = checker.functions.get(hook) else {
                return Err(error(
                    checker.source,
                    statement,
                    "unavailable module __getattr__ for __path__",
                ));
            };
            if !matches!(sig.params.as_slice(), [param] if param.ty == Type::Str)
                || !matches!(sig.returns, Type::None | Type::Str)
            {
                return Err(error(
                    checker.source,
                    statement,
                    "module __getattr__ path probe requires a str parameter and None or str return",
                ));
            }
            checker.calls.insert(sig.id);
            body.push(Statement::Try {
                body: vec![Statement::Expr(Expr {
                    ty: sig.returns,
                    kind: ExprKind::Call(
                        sig.id,
                        ir::CallArgs::positional(vec![unpacking::string("__path__")]),
                    ),
                })],
                handlers: vec![ir::ExceptHandler {
                    matcher: ir::ExceptionMatcher::Categories(vec![
                        exception_kind("AttributeError").unwrap(),
                    ]),
                    name: None,
                    body: Vec::new(),
                }],
                orelse: Vec::new(),
                finalbody: Vec::new(),
            });
        }
        match statement.classify() {
            ast::StmtKind::ClassDef(_) => {
                let declarations = &checker.classes.declarations;
                if let Some(&class) = declarations.ids.get(&definition) {
                    for field in &declarations.definitions[class].fields {
                        if field.module == checker.module
                            && let Some(crate::classes::FieldDefault::Record {
                                lambda: Some(ref lambda),
                                ..
                            }) = field.default
                        {
                            checker.outlined.insert(lambda.range());
                        }
                    }
                    body.extend(checker.globals.initialize_class_tuples(
                        definition,
                        &declarations.definitions[class],
                        checker.types,
                    ));
                    checker.initialize_class_values(
                        definition,
                        class,
                        emit.then_some(body),
                        self.checkpoints.as_mut(),
                    )?;
                }
                return Ok(());
            }
            ast::StmtKind::FunctionDef(function) => {
                if let Some(signature) = checker.functions.get(&definition) {
                    let mut slots = Vec::new();
                    for (i, ty, expr) in calls::stored_defaults(checker.types, function, signature)
                    {
                        let value = checker.expr_expected(expr, ty)?;
                        checker.expect(ty, value.ty, &expr)?;
                        let slot = checker.globals.reserve(ty);
                        slots.push((i, slot));
                        if emit {
                            body.push(Statement::store_global(slot, value));
                        }
                    }
                    if !slots.is_empty() {
                        checker
                            .globals
                            .captured_defaults
                            .borrow_mut()
                            .insert(signature.id, slots);
                    }
                }
                if let Some(first) = module.function_binding(checker.module, function) {
                    let Some(signature) = checker.functions.get(&definition) else {
                        return Ok(());
                    };
                    let decorated = checker.graph.decorated_functions.contains(&definition);
                    let value = if decorated {
                        checker.apply_decorators(function, signature)?
                    } else {
                        checker.callable_value(signature, None, None, statement)?
                    };
                    let slot = if first == definition {
                        checker.globals.insert_fixed(first, 0, value.ty)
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
                    if !decorated {
                        checker.globals.publish_function(slot, signature.id);
                    }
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
                return Ok(());
            }
            ast::StmtKind::ImportFrom(import)
                if crate::modules::errno_import(*statement).is_some() =>
            {
                body.extend(import.names().iter().map(|alias| {
                    checker
                        .graph
                        .checked_builtin_import(checker.module, alias.range());
                    checker.check_errno_import(alias.name().as_str())
                }));
                return Ok(());
            }
            ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_)
                if !module.snapshots.contains_key(&index) =>
            {
                return Ok(());
            }
            _ if crate::modules::value_name(*statement).is_some_and(|name| {
                module.bindings.get(name) == Some(&Binding::Definition(definition))
            }) =>
            {
                // A statically declared class factory binds a definition, not a
                // stored module value. Its source position still controls use.
                return Ok(());
            }
            _ => {}
        }
        if checker.module == checker.graph.entry
            && !module.snapshots.contains_key(&index)
            && module.entry_globals.binary_search(&index).is_err()
        {
            return Ok(());
        }
        if module.snapshots.contains_key(&index) || module.value_name_at(definition).is_some() {
            let members = match module.snapshots.get(&index) {
                Some(crate::modules::ModuleSnapshot::Values(sources)) => sources.len(),
                Some(crate::modules::ModuleSnapshot::Tuple(len)) => *len,
                _ => 1,
            };
            match checker.initialize_global(*statement, definition, emit.then_some(body)) {
                Ok(()) => {}
                Err(wait @ Failure::Pending { .. }) => {
                    checker
                        .globals
                        .waiting
                        .borrow_mut()
                        .insert(definition, wait.clone());
                    self.pending.get_or_insert(wait);
                }
                // Leave a placeholder while checking later references.
                // Preserve a real use-before-initialization error for unreached stores.
                Err(error) if checker.missing_operation(&error) => {
                    if checker.globals.slot(definition, 0).is_none() {
                        for member in 0..members {
                            checker
                                .globals
                                .insert_fixed(definition, member, Type::Unrepresented);
                        }
                    }
                }
                Err(error) => {
                    return Err(error);
                }
            }
        } else {
            let falls_through = checker.statement(*statement, Some(body))?;
            checker.reachable &= falls_through;
        }
        Ok(())
    }

    fn record(
        &mut self,
        checker: &mut Checker<'_>,
        index: usize,
        body: Range<usize>,
        initialized: usize,
    ) {
        if let Some(checkpoints) = &mut self.checkpoints {
            let statement = &checker.graph.modules[checker.module]
                .parsed
                .syntax()
                .body()
                .at(index);
            checker.source_reads().initializer(*statement);
            if !body.is_empty() || !checker.binding_reads.get_mut().is_empty() {
                Checkpoint::record(Some(checkpoints), index, body, initialized, checker);
            }
        }
    }

    pub(super) fn declaration(
        &mut self,
        checker: &mut Checker<'_>,
        at: usize,
        body: &mut Vec<Statement>,
    ) -> Result<bool, String> {
        let index = self.start + at;
        if checker.graph.modules[checker.module]
            .executable
            .binary_search(&index)
            .is_ok()
        {
            return Ok(false);
        }
        self.statement(checker, index, body)?;
        Ok(true)
    }

    pub(super) fn local_statement(
        &mut self,
        checker: &mut Checker<'_>,
        at: usize,
        body: Range<usize>,
    ) {
        let initialized = checker.globals.types.borrow().len();
        self.record(checker, self.start + at, body, initialized);
    }
}

impl Initialization {
    /// Infers values in execution order while deferring callable body checks.
    pub fn lower(
        mut checker: Checker<'_>,
        range: Range<usize>,
        emit: bool,
    ) -> Result<Option<Self>, String> {
        checker.module_scope = true;
        let module = &checker.graph.modules[checker.module];
        let mut body = Vec::new();
        // The index after the last statement stands for publication on the parent package.
        let end = range.end + usize::from(range.end == module.parsed.syntax().body().len());
        let mut init = ModuleBlock {
            start: range.start,
            pending: None,
            checkpoints: emit.then(Vec::new),
        };
        if checker.graph.is_ordered_script(checker.module, &range) {
            // Locals can be live across a global's first store. Keep them in the entry frame.
            let statements = module.parsed.syntax().body().slice(range);
            let result = checker.lower_suite(
                statements,
                emit.then_some(&mut body),
                Suite::Entry(&mut init),
            );
            checker.finish_region(result)?;
        } else {
            for index in range {
                init.statement(&mut checker, index, &mut body)?;
            }
        }
        checker.finish_region(init.pending.map_or(Ok(()), Err))?;
        Ok(init.checkpoints.map(|checkpoints| Self {
            order: InitializationOrder {
                module: checker.module,
                end,
                checkpoints,
            },
            function: ir::Function {
                params: Vec::new(),
                returns: Type::None,
                locals: checker.locals,
                body,
            },
            calls: checker.calls,
        }))
    }
}

impl ModuleValues {
    /// Rejects early direct and transitive accesses, including hidden comprehensions.
    /// Requiring every potential callee to be available is deliberately conservative.
    pub(super) fn validate_initializers<'a>(
        &self,
        initializers: impl IntoIterator<Item = (&'a ir::Function, &'a InitializationOrder)>,
        graph: &SourceGraph,
        functions: &[ir::Function],
        binding_reads: &[HashSet<DefinitionId>],
        callables: &[DefinitionId],
        targets: &crate::callables::SourceTargets,
    ) -> std::result::Result<(), String> {
        // A parent can be partway through its initializer when it imports a child.
        // Advance its cursor again only when the parent resumes.
        let mut published = vec![0; graph.modules.len()];
        for (initializer, order) in initializers {
            let module = &graph.modules[order.module];
            for checkpoint in &order.checkpoints {
                published[order.module] = checkpoint.statement;
                let available = |id: &DefinitionId| id.statement < published[id.module];
                // Construct the original callable before invoking its
                // decorators. This exemption covers only the private callable
                // target. The decorated global and every binding read by a
                // decorator are still subject to the publication checks.
                let original = |id: &DefinitionId| {
                    id.module == order.module
                        && id.statement == checkpoint.statement
                        && graph.decorated_functions.contains(id)
                };
                let mut first_uninitialized = None;
                let mut access = |slot, verb| {
                    if slot >= checkpoint.initialized
                        && first_uninitialized.is_none_or(|first| (slot, verb) < first)
                    {
                        first_uninitialized = Some((slot, verb));
                    }
                };
                let mut calls = Vec::new();
                let mut references = Vec::new();
                let mut visited = HashSet::new();
                let mut required_bindings = checkpoint.binding_reads.clone();
                // A deferred reader sees the most recently executed declaration. An immutable
                // snapshot has just the one physical target it copied at its own store.
                let current = |value: &Expr| {
                    self.invoked_functions(value)?
                        .iter()
                        .rev()
                        .copied()
                        // Generated partial helpers have no source declaration.
                        // Their bodies are traversed below for ordinary reads/calls.
                        .find(|&id| callables.get(id).is_none_or(available))
                };
                collect(
                    &initializer.body[checkpoint.body.clone()],
                    &mut access,
                    &mut calls,
                    &mut references,
                    targets,
                    &current,
                );
                while let Some(call) = calls.pop() {
                    let id = call.function;
                    if visited.contains(&call) {
                        continue;
                    }
                    if let Some(definition) = callables.get(id)
                        // The class body can invoke an earlier static method before
                        // Python publishes the class. Check the method's own reads below.
                        && !checkpoint.local_methods.contains(&id)
                        && !original(definition)
                        && !available(definition)
                    {
                        required_bindings.insert(*definition);
                        continue;
                    }
                    required_bindings.extend(&binding_reads[id]);
                    let callbacks = call.unchanged_callbacks(&functions[id]);
                    visited.insert(call);
                    collect(
                        &functions[id].body,
                        &mut access,
                        &mut calls,
                        &mut references,
                        targets,
                        &|value| {
                            if let ExprKind::Invoke { callable, .. } = &value.kind
                                && let ExprKind::Local(slot) = callable.kind
                                && let Some(&(_, id)) = callbacks.iter().find(|&&(s, _)| s == slot)
                            {
                                return Some(id);
                            }
                            current(value)
                        },
                    );
                }
                let at = &module.parsed.syntax().body().at(checkpoint.statement);
                if let Some(&read) = references
                    .iter()
                    .filter_map(|&id| callables.get(id))
                    .filter(|id| !original(id))
                    .chain(&required_bindings)
                    .filter(|id| !available(id))
                    .min_by_key(|id| (id.module, id.statement))
                {
                    return Err(module.error(at, &graph.unpublished(order.module, read)));
                }
                if let Some((slot, verb)) = first_uninitialized {
                    let name = self
                        .definitions
                        .borrow()
                        .iter()
                        .find(|(_, s)| s.index == slot)
                        .and_then(|(&(id, _), _)| graph.modules[id.module].value_name_at(id));
                    let value = name.map_or_else(|| "a value".into(), |s| format!("{s:?}"));
                    return Err(module.error(
                        at,
                        &format!(
                            "this statement may {verb} {value} before its module assignment runs"
                        ),
                    ));
                }
            }
            published[order.module] = order.end;
        }
        Ok(())
    }
}

/// A plain GlobalGet of an immutable module binding can be reloaded
/// inside its own guard. Never carry a proof for a mutable global, an
/// attribute, a property, or another evaluation of a call.
pub(super) fn present_global(test: &Expr, truth: bool) -> Option<usize> {
    if let ExprKind::Unary(UnaryOp::Not, inner) = &test.kind {
        return present_global(inner, !truth);
    }
    if !truth
        && let ExprKind::Builtin(Builtin::IsNone, args) = &test.kind
        && let [value] = args.as_slice()
        && let ExprKind::Builtin(Builtin::GlobalGet(slot), _) = value.kind
    {
        Some(slot)
    } else {
        None
    }
}

/// A direct call can supply a precise callback target even when other
/// functions with the same signature have not been defined yet. Keep the
/// bindings in the visited key. Only fresh operands at this particular call
/// contribute evidence, so recursive paths cannot create new combinations.
#[derive(PartialEq, Eq, Hash)]
struct InitializerCall {
    function: usize,
    callbacks: Vec<(usize, usize)>,
}

impl InitializerCall {
    fn unknown(function: usize) -> Self {
        Self {
            function,
            callbacks: Vec::new(),
        }
    }

    fn direct(function: usize, args: &ir::CallArgs) -> Self {
        let callbacks = args
            .order
            .iter()
            .enumerate()
            .filter_map(|(formal, &source)| Some((formal, args.values[source].unbound_function()?)))
            .collect();
        Self {
            function,
            callbacks,
        }
    }

    fn unchanged_callbacks(&self, function: &ir::Function) -> Vec<(usize, usize)> {
        let mut locals: Vec<_> = self
            .callbacks
            .iter()
            .filter_map(|&(formal, target)| Some((*function.params.get(formal)?, target)))
            .collect();
        if !locals.is_empty() {
            ir::walk_writes(&function.body, |written, _| {
                locals.retain(|&(slot, _)| slot != written)
            });
        }
        locals
    }
}

fn collect(
    body: &[Statement],
    access: &mut impl FnMut(usize, &'static str),
    calls: &mut Vec<InitializerCall>,
    references: &mut Vec<usize>,
    targets: &crate::callables::SourceTargets,
    current: &impl Fn(&Expr) -> Option<usize>,
) {
    ir::walk_expressions(body, &mut |value| match &value.kind {
        ExprKind::Builtin(Builtin::GlobalGet(slot) | Builtin::MutableGlobalGet(slot), _) => {
            access(*slot, "read");
        }
        // A replacement needs the previous value to release it.
        ExprKind::Builtin(Builtin::MutableGlobalSet(slot), _) => access(*slot, "update"),
        ExprKind::Builtin(
            Builtin::ReprWithMethods(methods) | Builtin::PercentFormatWithMethods(methods),
            _,
        ) => calls.extend(methods.iter().copied().map(InitializerCall::unknown)),
        ExprKind::Builtin(Builtin::FormatField(field), _) => {
            calls.extend(
                field
                    .repr_methods
                    .iter()
                    .copied()
                    .map(InitializerCall::unknown),
            );
        }
        ExprKind::Call(id, args) => calls.push(InitializerCall::direct(*id, args)),
        ExprKind::Builtin(
            Builtin::Process(
                ir::ProcessOperation::Coroutine { function: id, .. }
                | ir::ProcessOperation::ContextNew { function: id },
                _,
            ),
            _,
        )
        | ExprKind::Construct {
            initializer: id, ..
        } => calls.push(InitializerCall::unknown(*id)),
        ExprKind::Callable { function, .. } => references.push(*function),
        _ if callables::invoked_signature(value).is_some() => {
            if let Some(id) = current(value) {
                calls.push(InitializerCall::unknown(id));
            } else if let Some(targets) =
                callables::invoked_signature(value).and_then(|ty| targets.get(&ty))
            {
                calls.extend(
                    targets
                        .iter()
                        .map(|target| InitializerCall::unknown(target.function)),
                );
            }
        }
        _ => {}
    });
}
