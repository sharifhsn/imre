//! Assignment expressions share the enclosing typed local scope. Flow snapshots
//! keep conditional writes from becoming unconditional initialization facts.

use super::*;

impl Checker<'_> {
    /// The first store of a nonempty counted loop determines the layout of
    /// a fresh local initialized to None. There must be no way to observe the
    /// placeholder, even when evaluating the replacement raises an exception.
    pub(super) fn overwritten_placeholder(&self, name: &str, next: Option<&ast::Stmt>) -> bool {
        let Some(ast::Stmt::For(loop_)) = next else {
            return false;
        };
        if name == "range"
            || self.module_scope
            || self.interactive_names
            || self.in_try_body
            || self.in_finally
            || self.block_depth != self.loop_breaks.len() + 1
            || !self.local_functions.is_empty()
            || !self.named_generators.is_empty()
            || loop_.is_async
            || !loop_.orelse.is_empty()
            || !matches!(&*loop_.target, ast::Expr::Name(n) if n.id != name)
        {
            return false;
        }
        let Some(call) = loop_.iter.as_call_expr() else {
            return false;
        };
        let [ast::Expr::NumberLiteral(stop)] = call.arguments.args.as_ref() else {
            return false;
        };
        if !self.unshadowed_builtin(&call.func, "range")
            || !call.arguments.keywords.is_empty()
            || !matches!(&stop.value, ast::Number::Int(n) if n.as_i64().is_some_and(|n| n > 0))
        {
            return false;
        }
        let [ast::Stmt::Assign(store), tail @ ..] = loop_.body.as_slice() else {
            return false;
        };
        if !matches!(store.targets.as_slice(), [ast::Expr::Name(n)] if n.id == name)
            || narrowing::assigned_names(tail).contains(name)
        {
            return false;
        }
        let (reads, writes) = function_scope::expression_bindings(&store.value);
        !reads.contains(name) && !writes.contains(name)
    }
}

/// The assignment and narrowing facts at a checked control-flow edge.
#[derive(Clone)]
pub(super) struct Flow {
    assigned: Assigned,
    narrowed: Narrowed,
}

impl Flow {
    pub(super) fn read(checker: &Checker<'_>) -> Self {
        Self {
            assigned: checker.assigned.clone(),
            narrowed: checker.narrowed.clone(),
        }
    }

    pub(super) fn restore(&self, checker: &mut Checker<'_>) {
        checker.assigned.clone_from(&self.assigned);
        checker.narrowed.clone_from(&self.narrowed);
    }

    /// Resume the alternative branch, keeping the completed branch for the join.
    pub(super) fn switch_arm(&mut self, checker: &mut Checker<'_>) {
        std::mem::swap(&mut self.assigned, &mut checker.assigned);
        std::mem::swap(&mut self.narrowed, &mut checker.narrowed);
    }

    pub(super) fn join(&self, checker: &mut Checker<'_>) {
        intersect(
            &mut checker.assigned,
            &mut checker.narrowed,
            &self.assigned,
            &self.narrowed,
        );
    }

    pub(super) fn intersect(&mut self, other: &Self) {
        intersect(
            &mut self.assigned,
            &mut self.narrowed,
            &other.assigned,
            &other.narrowed,
        );
    }
}

/// Intersect the exits that short-circuit before the next operand is evaluated.
#[derive(Default)]
pub(super) struct BooleanExits {
    exit: Option<Flow>,
    stopped: bool,
}

impl BooleanExits {
    pub(super) fn operand(
        &mut self,
        checker: &mut Checker<'_>,
        operand: &ast::Expr,
        and: bool,
        known: Option<bool>,
    ) {
        if !self.stopped && known != Some(and) {
            let mut branch = Flow::read(checker);
            checker.apply_facts(operand, !and);
            branch.switch_arm(checker);
            if let Some(exit) = &mut self.exit {
                exit.intersect(&branch);
            } else {
                self.exit = Some(branch);
            }
            self.stopped = known == Some(!and);
        }
        checker.apply_facts(operand, and);
    }

    pub(super) fn finish(self, checker: &mut Checker<'_>) {
        if let Some(exit) = self.exit {
            if !self.stopped {
                exit.join(checker);
            } else {
                exit.restore(checker);
            }
        }
    }
}

// Snapshots share unchanged trie nodes with the current flow. Entering a
// nested suite only copies the paths for slots whose facts actually change.
#[derive(Clone, Default)]
pub(super) struct Assigned {
    /// Every incoming normal path has suppressed an exception from a live with suite.
    pub(super) suppressed_exit: bool,
    words: rpds::HashTrieMap<usize, u64>,
    /// A value keeps its storage origin only when every incoming write agrees.
    type_sources: rpds::HashTrieMap<usize, ValueSource>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ValueSource {
    Declaration(TypeDeclaration),
    /// Possible owners guide representation discovery only. They cannot
    /// establish an operand's declared type or a narrowing proof.
    MapOrigins(std::rc::Rc<[TypeDeclaration]>),
    /// A single unbound target stored under an exact coroutine callback annotation.
    CoroutineCallback(TypeDeclaration, usize),
    /// All copies of a fresh allocation share its storage requirements.
    Container(std::rc::Rc<Container>),
    /// The same mutable list returned by an unannotated source function.
    InferredListReturn(usize),
    /// An unannotated mutable parameter, including aliases of its original value.
    InferredListParameter {
        function: usize,
        index: usize,
    },
    /// Closed callers omit this parameter. An assignment invalidates this fact.
    OmittedNone,
    NoneDefault {
        function: usize,
        index: usize,
        slot: usize,
    },
    /// A refused capture is an argument contract only if this partial is invoked.
    CapturedArgument(std::rc::Rc<Failure>, Option<TypeDeclaration>),
    LiteralStrings(Type),
    BuiltinLen,
    Function(usize),
    /// A different source method can occupy this captured slot when it is called.
    ReboundMethod,
}

pub(super) struct Container {
    pub(super) module_list: Option<DefinitionId>,
    pub(super) empty: std::cell::Cell<bool>,
    pub(super) empty_keys: std::cell::Cell<bool>,
    pub(super) layout: std::cell::Cell<Type>,
    pub(super) declaration: std::cell::Cell<Option<TypeDeclaration>>,
}

impl Container {
    pub(super) fn new(ty: Type, empty: bool) -> Self {
        Self {
            module_list: None,
            empty: empty.into(),
            empty_keys: empty.into(),
            layout: ty.into(),
            declaration: None.into(),
        }
    }
}

// A flow join can retain an origin only when both paths refer to the same allocation.
impl PartialEq for Container {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for Container {}

impl ValueSource {
    pub(super) fn allocation(value: &Expr) -> Option<Self> {
        fn display(value: &Expr) -> Option<bool> {
            match &value.kind {
                ExprKind::List(items) | ExprKind::Set { values: items, .. } => {
                    Some(items.is_empty())
                }
                ExprKind::Dict(items) => Some(items.is_empty()),
                _ => None,
            }
        }
        let empty = display(value).or_else(|| {
            // A collecting loop returns a private accumulator with a single initializer.
            let ExprKind::Scope { body, value, clear } = &value.kind else {
                return None;
            };
            let ExprKind::Local(result) = value.kind else {
                return None;
            };
            if !clear.contains(&result)
                || !matches!(
                    value.ty,
                    Type::ListInt | Type::List(_) | Type::Set(_) | Type::Dict(_)
                )
            {
                return None;
            }
            let mut fresh = None;
            ir::walk_writes(body, |slot, init| {
                if slot == result {
                    fresh = Some(fresh.is_none() && init.and_then(display).is_some());
                }
            });
            (fresh == Some(true)).then_some(false)
        })?;
        Some(Self::Container(std::rc::Rc::new(Container::new(
            value.ty, empty,
        ))))
    }
}

impl Assigned {
    pub(super) fn value_source(&self, slot: usize) -> Option<ValueSource> {
        self.type_sources.get(&slot).cloned()
    }

    pub(super) fn set_type_source(&mut self, slot: usize, source: Option<TypeDeclaration>) {
        self.set_value_source(slot, source.map(ValueSource::Declaration));
    }

    pub(super) fn set_value_source(&mut self, slot: usize, source: Option<ValueSource>) {
        if let Some(source) = source {
            self.type_sources.insert_mut(slot, source);
        } else {
            self.type_sources.remove_mut(&slot);
        }
    }

    pub(super) fn contains(&self, slot: &usize) -> bool {
        let bits = self.words.get(&(slot / 64)).copied().unwrap_or(0);
        bits & (1 << (slot % 64)) != 0
    }

    pub(super) fn insert(&mut self, slot: usize) {
        let index = slot / 64;
        let mask = 1 << (slot % 64);
        let bits = self.words.get(&index).copied().unwrap_or(0);
        if bits & mask == 0 {
            self.words.insert_mut(index, bits | mask);
        }
    }

    pub(super) fn remove(&mut self, slot: &usize) {
        self.type_sources.remove_mut(slot);
        let index = slot / 64;
        if let Some(&bits) = self.words.get(&index) {
            let remaining = bits & !(1 << (slot % 64));
            if remaining != bits {
                self.set_word(index, remaining);
            }
        }
    }

    fn set_word(&mut self, index: usize, bits: u64) {
        if bits == 0 {
            self.words.remove_mut(&index);
        } else {
            self.words.insert_mut(index, bits);
        }
    }

    /// A storage origin must agree on every incoming path.
    fn merge_type_sources(&mut self, other: &Self, include_new_slots: bool) {
        if self.type_sources.ptr_eq(&other.type_sources) {
            return;
        }
        for (slot, source) in &self.type_sources.clone() {
            if (!include_new_slots || other.contains(slot))
                && other.type_sources.get(slot) != Some(source)
            {
                self.type_sources.remove_mut(slot);
            }
        }
        if include_new_slots {
            for (slot, source) in &other.type_sources {
                if !self.contains(slot) {
                    self.type_sources.insert_mut(*slot, source.clone());
                }
            }
        }
    }

    pub(super) fn after_iteration(&mut self, mut before: Self) {
        // A loop can perform zero assignments, or finish after a different value was stored.
        before.merge_type_sources(self, false);
        *self = before;
    }

    fn intersect(&mut self, other: &Self) {
        self.suppressed_exit &= other.suppressed_exit;
        self.merge_type_sources(other, false);
        if !self.words.ptr_eq(&other.words) {
            for (&index, &bits) in &self.words.clone() {
                let common = bits & other.words.get(&index).copied().unwrap_or(0);
                if common != bits {
                    self.set_word(index, common);
                }
            }
        }
    }

    pub(super) fn extend(&mut self, other: &Self) {
        self.suppressed_exit |= other.suppressed_exit;
        self.merge_type_sources(other, true);
        for (&index, &bits) in &other.words {
            let old = self.words.get(&index).copied().unwrap_or(0);
            if old | bits != old {
                self.words.insert_mut(index, old | bits);
            }
        }
    }
}

/// Flow facts for local values and immutable paths through syntax nodes.
/// The side table is shared at control-flow splits and absent in functions
/// which never refine a syntax field.
#[derive(Clone, Default)]
pub(super) struct Narrowed {
    slots: rpds::HashTrieMap<usize, Type>,
    paths: Option<std::rc::Rc<SyntaxPaths>>,
}

type SyntaxPaths = HashMap<(usize, Vec<String>), Type>;

impl std::ops::Deref for Narrowed {
    type Target = rpds::HashTrieMap<usize, Type>;

    fn deref(&self) -> &Self::Target {
        &self.slots
    }
}

impl Narrowed {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.slots.is_empty() && self.paths.is_none()
    }

    pub(super) fn insert_mut(&mut self, slot: usize, ty: Type) {
        self.slots.insert_mut(slot, ty);
    }

    pub(super) fn remove_mut(&mut self, slot: &usize) -> bool {
        if let Some(paths) = &mut self.paths
            && paths.keys().any(|(owner, _)| owner == slot)
        {
            std::rc::Rc::make_mut(paths).retain(|(owner, _), _| owner != slot);
            if paths.is_empty() {
                self.paths = None;
            }
        }
        self.slots.remove_mut(slot)
    }

    pub(super) fn remember_path(&mut self, path: (usize, Vec<String>), ty: Type) {
        std::rc::Rc::make_mut(self.paths.get_or_insert_default()).insert(path, ty);
    }

    pub(super) fn paths(&self) -> Option<&SyntaxPaths> {
        self.paths.as_deref()
    }

    pub(super) fn forget_paths(&mut self) {
        self.paths = None;
    }

    fn intersect_paths(&mut self, other: &Self) {
        let Some(paths) = &mut self.paths else { return };
        let Some(other) = &other.paths else {
            self.paths = None;
            return;
        };
        if !std::rc::Rc::ptr_eq(paths, other) {
            std::rc::Rc::make_mut(paths).retain(|p, ty| other.get(p) == Some(ty));
            if paths.is_empty() {
                self.paths = None;
            }
        }
    }
}

/// A successful pull can replace any local written while binding its target.
pub(super) fn forget_binding_writes(facts: &mut Narrowed, binding: &[Statement]) {
    if !facts.is_empty() {
        ir::walk_writes(binding, |slot, _| {
            facts.remove_mut(&slot);
        });
    }
}

pub(super) fn intersect(
    assigned: &mut Assigned,
    narrowed: &mut Narrowed,
    other_assigned: &Assigned,
    other_narrowed: &Narrowed,
) {
    assigned.intersect(other_assigned);
    narrowed.intersect_paths(other_narrowed);
    if !narrowed.ptr_eq(other_narrowed) {
        for (slot, ty) in &narrowed.clone().slots {
            if other_narrowed.get(slot) != Some(ty) {
                narrowed.remove_mut(slot);
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct LocalState {
    pub(super) assigned: Assigned,
    pub(super) narrowed: Narrowed,
}

impl LocalState {
    pub(super) fn retain_common(&mut self, other: &Self) {
        intersect(
            &mut self.assigned,
            &mut self.narrowed,
            &other.assigned,
            &other.narrowed,
        );
    }
}

/// Removes storage-only optional/union promotions while preserving RHS evaluation.
pub(super) fn unpromoted(value: Expr) -> Expr {
    match value.kind {
        ExprKind::Present(inner) | ExprKind::Absent(inner) => unpromoted(*inner),
        ExprKind::Builtin(Builtin::UnionInject, mut args) => unpromoted(args.pop().unwrap()),
        _ => value,
    }
}

impl Checker<'_> {
    /// Snapshots path-dependent facts without changing fixed slots or types.
    pub(super) fn local_state(&self) -> LocalState {
        LocalState {
            assigned: self.assigned.clone(),
            narrowed: self.narrowed.clone(),
        }
    }

    /// Intersects one normally completed branch with the exits checked so far.
    pub(super) fn merge_exit(&self, joined: &mut Option<LocalState>) {
        if let Some(exit) = joined {
            let previous = exit.narrowed.clone();
            exit.retain_common(&self.local_state());
            // One normal exit can clear the binding while the other
            // excludes some tags. The only added possibility is None.
            // A missing fact on either path still drops the refinement.
            if !previous.ptr_eq(&self.narrowed) {
                for (&slot, &left) in &previous.slots {
                    let Some(&right) = self.narrowed.get(&slot) else {
                        continue;
                    };
                    // Distinct positive and negative isinstance edges
                    // may still prove the same non-None storage. Forget
                    // the selected tags, never the outer presence fact.
                    // Require a fact on *both* exits, including the else
                    // path through a test with no explicit else suite.
                    if left != right
                        && exit.assigned.contains(&slot)
                        && let Some(payload @ Type::Union(_)) =
                            self.types.payload(self.locals[slot])
                        && let Some(tags) = self.types.members(payload)
                        && tags.iter().all(|tag| {
                            matches!(
                                tag,
                                Type::Class(_)
                                    | Type::TextIO
                                    | Type::BinaryIO
                                    | Type::Str
                                    | Type::Bytes
                                    | Type::Bool
                                    | Type::Int
                                    | Type::Float
                            )
                        })
                        && [left, right].into_iter().all(|arm| {
                            tags.contains(&arm)
                                || self.types.members(arm).is_some_and(|members| {
                                    !members.is_empty() && members.iter().all(|m| tags.contains(m))
                                })
                        })
                    {
                        exit.narrowed.insert_mut(slot, payload);
                        continue;
                    }
                    let other = match (left, right) {
                        (Type::None, other) | (other, Type::None) => other,
                        _ => continue,
                    };
                    if exit.assigned.contains(&slot)
                        && self.types.optional_union_member(self.locals[slot], other)
                    {
                        exit.narrowed.insert_mut(slot, self.types.optional(other));
                    }
                }
            }
        } else {
            *joined = Some(self.local_state());
        }
    }

    /// Restores the facts at an alternative control-flow predecessor.
    pub(super) fn restore_state(&mut self, state: LocalState) {
        self.assigned = state.assigned;
        self.narrowed = state.narrowed;
    }

    /// A binding yields the original RHS value; optional promotion belongs to
    /// storage and must not change a concrete result into an optional result.
    pub(super) fn named_expression(
        &mut self,
        expression: &ast::ExprNamed,
        expected: Option<Type>,
    ) -> Result<Expr, String> {
        let ast::Expr::Name(name) = &*expression.target else {
            return Err(error(
                self.source,
                expression,
                "assignment expressions require a local name",
            ));
        };
        if self.comprehension_targets.contains(name.id.as_str()) {
            return Err(error(
                self.source,
                expression,
                "assignment expressions cannot rebind a comprehension iteration variable",
            ));
        }
        if expression.value.is_bool_op_expr() {
            // An unrolled loop can check the same source with different operands.
            self.stable_selections.remove(&expression.range());
        }
        let existing = self.names.get(name.id.as_str()).copied();
        let value = if let Some(slot) = existing {
            self.assignment_rhs(
                &expression.target,
                &expression.value,
                (self.locals[slot], self.declared_slots.get(&slot).copied()),
            )?
        } else {
            // A new binding inherits literal context, not the consumer's type:
            // an optional guard can return a different type through `and`.
            self.boolean_operand(&expression.value, expected)?
        };
        let value = unpromoted(value);
        let storage = existing.map_or(value.ty, |slot| self.locals[slot]);
        let stored = if value.ty == storage {
            self.keep_module_list_layout(&value);
            Cow::Borrowed(&value)
        } else {
            Cow::Owned(self.coerce(value.clone(), storage, expression)?)
        };
        let slot = self.declare(name.id.as_str(), storage, name)?;
        if let Some(&declaration) = self.declared_slots.get(&slot) {
            self.declare_container(&stored, declaration, expression);
        }
        self.assigned_value(slot, &stored);
        if let Some(exports) = &mut self.comprehension_exports {
            exports.insert(name.id.to_string(), slot);
        }
        if value.ty.builtin_scalar_name().is_some()
            && matches!(
                value.kind,
                ExprKind::BooleanValue(..) | ExprKind::Boolean(..)
            )
            && expression.value.is_bool_op_expr()
        {
            self.stable_selections.insert(expression.range());
        }
        Ok(Expr {
            ty: value.ty,
            kind: ExprKind::Bind(slot, Box::new(value)),
        })
    }

    /// Keep both native layouts for a local that alternates between text and
    /// bytes or a list of lines. The hint selects storage; each assignment is still
    /// checked and narrows subsequent uses to the member actually stored.
    pub(super) fn widen_reassigned_text(
        &mut self,
        name: &ast::ExprName,
        rhs: &ast::Expr,
        lowered: &mut [Statement],
        later: &[ast::Stmt],
    ) -> Result<(), String> {
        let [Statement::Assign(slot, value)] = lowered else {
            return Ok(());
        };
        let list = self.types.list(Type::Str);
        let other = match (value.ty, rhs) {
            (Type::Str, ast::Expr::StringLiteral(_)) => Type::Bytes,
            (Type::Bytes, ast::Expr::BytesLiteral(_)) => Type::Str,
            (ty, _) if ty == list => Type::Str,
            _ => return Ok(()),
        };
        // An annotation starts a new storage contract. A delete ends the
        // current binding, so neither can supply a layout for its predecessor.
        let changes_layout = later.iter().find_map(|stmt| match stmt {
            ast::Stmt::Assign(a) if matches!(a.targets.as_slice(), [ast::Expr::Name(n)] if n.id == name.id) => {
                Some(if value.ty == list {
                    self.graph.session.scalar_type(self.module, &a.value) == Some(other)
                } else {
                    matches!((other, a.value.as_ref()), (Type::Str, ast::Expr::StringLiteral(_)) | (Type::Bytes, ast::Expr::BytesLiteral(_)))
                })
            }
            ast::Stmt::AnnAssign(a) if a.target.as_name_expr().is_some_and(|n| n.id == name.id) => Some(false),
            ast::Stmt::Delete(d) if d.targets.iter().any(|t| t.as_name_expr().is_some_and(|n| n.id == name.id)) => Some(false),
            _ => None,
        });
        // A walrus in the first RHS may already have emitted reads and writes
        // of this slot at its original type.
        if changes_layout == Some(true)
            && !narrowing::expression_assignments(rhs).contains(name.id.as_str())
        {
            let union = self.types.union(&[value.ty, other]).unwrap();
            // Move the just-lowered RHS into the tagged value without cloning its IR.
            let original = std::mem::replace(value, self.local(*slot));
            *value = self.coerce(original, union, name)?;
            self.locals[*slot] = union;
            self.assigned_value(*slot, value);
        }
        Ok(())
    }

    /// Target type lookup is speculative: its expression executes only after
    /// the RHS. A private checker prevents that lookup from publishing writes
    /// or helper functions before their actual source evaluation point.
    pub(super) fn assignment_context(
        &self,
        target: &ast::Expr,
        rhs: Option<&ast::Expr>,
    ) -> Option<(Type, Option<TypeDeclaration>)> {
        let receiver = match target {
            ast::Expr::Attribute(attribute) => &*attribute.value,
            ast::Expr::Subscript(subscript) => &*subscript.value,
            _ => return None,
        };
        let object = receiver;
        if let Some(name) = object.as_name_expr()
            && let Some(&slot) = self.names.get(name.id.as_str())
            && self.locals[slot] == Type::Unrepresented
            && !self.narrowed.contains_key(&slot)
            && !self.is_class_receiver(object)
            && self.graph.resolve(self.module, object).is_none()
        {
            return None;
        }
        let helpers = Helpers::new(0);
        let mut probe = Checker::new(
            self.graph,
            self.module,
            self.functions,
            self.classes,
            self.types,
            &helpers,
            self.globals,
        );
        probe.omitted_assert_locals = self.omitted_assert_locals.clone();
        probe.omitted_assert_free = self.omitted_assert_free.clone();
        probe.returns = self.returns;
        probe.class = self.class;
        probe.class_receiver = self.class_receiver.clone();
        probe.initializing = self.initializing;
        probe.names = self.names.clone();
        probe.locals = self.locals.clone();
        probe.assigned = self.assigned.clone();
        probe.narrowed = self.narrowed.clone();
        probe.comprehension_targets = self.comprehension_targets.clone();
        match target {
            ast::Expr::Attribute(attribute) => {
                if let Some(class) = probe.class_reference(&attribute.value)
                    && let Some(ty) = probe.class_data_type(class, attribute.attr.as_str())
                {
                    return Some((ty, None));
                }
                let receiver = Self::weak_target(probe.expr(&attribute.value).ok()?);
                if let Some(field) = self.setup_field(receiver.ty, attribute.attr.as_str())
                    && field.shared.is_none()
                    && self.types.element(field.ty).is_some()
                {
                    return Some((field.ty, None));
                }
                if let Some(ty) = self.function_list(receiver.ty, attribute.attr.as_str()) {
                    return Some((ty, None));
                }
                // A mock accepts arbitrary effects and return values, including empty containers.
                if self.native_mock_instance(receiver.ty)
                    && matches!(attribute.attr.as_str(), "side_effect" | "return_value")
                {
                    return rhs
                        .and_then(|value| self.empty_argument_type(value))
                        .map(|ty| (ty, None));
                }
                if let Type::Class(class) = receiver.ty
                    && let Some(ty) = probe.class_data_type(class, attribute.attr.as_str())
                {
                    return Some((ty, None));
                }
                if let Type::ChainMap(id) = receiver.ty
                    && attribute.attr.as_str() == "maps"
                {
                    return Some((self.types.list(Type::Dict(id)), None));
                }
                if let Some((_, setter)) = self.writable_property(receiver.ty, attribute) {
                    return match self.inference {
                        Some(inference) => inference.parameter(setter.id, 1).map(|ty| (ty, None)),
                        None => Some((setter.params[1].ty, None)),
                    };
                }
                if matches!(receiver.ty, Type::ModuleSpec(_))
                    && attribute.attr.as_str() == "has_location"
                {
                    return None; // its descriptor applies bool() to the original RHS.
                }
                probe
                    .writable_field_value(attribute, receiver)
                    .ok()
                    .filter(|(_, _, ty)| {
                        // A constructor class argument keeps its own representation.
                        // Let the defining field store check the actual incoming
                        // owner before the provisional callback hint can reject it.
                        *ty != Type::Unrepresented
                            && !(self.inference.is_some()
                                && self.types.unary_object_callback(*ty)
                                && rhs
                                    .and_then(ast::Expr::as_name_expr)
                                    .and_then(|name| self.names.get(name.id.as_str()))
                                    .is_some_and(|&slot| self.locals[slot] == Type::BuiltinClass))
                    })
                    .map(|(owner, index, ty)| {
                        let site = if self.inference.is_some() && ty == Type::JsonObject {
                            self.map_field_source(owner.ty, index)
                        } else {
                            None
                        };
                        (ty, site)
                    })
            }
            ast::Expr::Subscript(subscript) => {
                let receiver = probe.expr(&subscript.value).ok()?;
                self.keep_module_list_layout(&receiver);
                let declaration = probe.value_declaration(&receiver);
                if probe.inferred_storage(&receiver).is_some()
                    && rhs.is_some_and(|rhs| {
                        self.empty_argument_type(rhs).is_none()
                            && !self.empty_constructor(rhs, "set")
                    })
                {
                    // Check the item against the receiver reached after evaluating the RHS.
                    return None;
                }
                if matches!(receiver.ty, Type::ListInt | Type::List(_))
                    && subscript.slice.is_slice_expr()
                {
                    // A slice consumes items, not a single element.
                    return rhs
                        .filter(|rhs| rhs.is_list_expr())
                        .map(|_| (receiver.ty, declaration));
                }
                if matches!(receiver.ty, Type::Document(_)) {
                    return Some((
                        if matches!(&*subscript.slice, ast::Expr::Slice(_)) {
                            self.types.list(documents::ANY)
                        } else {
                            documents::ANY
                        },
                        declaration,
                    ));
                }
                if receiver.ty == Type::JsonRoot {
                    return Some((Type::JsonValue, declaration));
                }
                if let Some(fields) = self.types.dictionary_fields(receiver.ty) {
                    return typed_dictionaries::field(&fields, &subscript.slice)
                        .map(|ty| (ty, declaration));
                }
                self.types
                    .mapping(receiver.ty)
                    .map(|(_, value)| value)
                    .or_else(|| self.types.indexed_element(receiver.ty))
                    .map(|ty| (ty, declaration))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Assigned;

    #[test]
    fn subcommand_fields_stay_inside_their_conditional_arm() {
        let source = include_str!("../../../../tests/fixtures/argparse/commands.py");
        let checked = |expr: &str| crate::check(&source.replace("    print(args.label)", expr));
        let (result, lowered) = crate::frontend::caller_cache::observe_lowerings(|| {
            checked("    print(args.text if args.command == 'write' else args.label)")
        });
        result.unwrap();
        assert_eq!(lowered.iter().filter(|name| *name == "read").count(), 1);
        for expr in [
            "    print(args.text if args.command == 'write' else args.text)",
            "    print(args.command == 'write' and args.text != '')\n    print(args.text)",
        ] {
            assert!(checked(expr).unwrap_err().contains("unknown field"));
        }
    }

    #[test]
    fn snapshots_merge_assignments_across_word_boundaries() {
        let mut original = Assigned::default();
        for slot in [0, 63, 64, 128] {
            original.insert(slot);
        }
        let mut branch = original.clone();
        assert!(branch.words.ptr_eq(&original.words));
        branch.remove(&0);
        branch.remove(&128);
        branch.insert(65);
        assert!(original.contains(&0) && original.contains(&128));
        assert!(!original.contains(&65));

        let mut joined = original.clone();
        joined.intersect(&branch);
        assert!(joined.contains(&63) && joined.contains(&64));
        assert!(!joined.contains(&0) && !joined.contains(&65) && !joined.contains(&128));
        joined.extend(&branch);
        assert!(joined.contains(&65));
        assert!(!joined.contains(&0) && !joined.contains(&128));
    }
}
