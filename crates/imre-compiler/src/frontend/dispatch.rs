//! Dispatch through a fixed-layout base when a program admits several concrete records.

use super::*;

impl Classes<'_> {
    /// A fresh display may store each record through the same base. Pick
    /// the most specific shared view only if it is unique. Existing lists
    /// remain invariant and every element keeps its concrete descriptor.
    pub(super) fn shared_record_view(&self, values: &[Expr]) -> Option<Type> {
        let Type::Class(first) = values.first()?.ty else {
            return None;
        };
        let lineage = self.definitions.get(first)?;
        if values.iter().all(|item| item.ty == Type::Class(first)) {
            return None;
        }
        let candidates = || {
            std::iter::once(first).chain(lineage.bases.iter().copied())
            .filter(|&base| values.iter().all(|value| {
                matches!(value.ty, Type::Class(id) if id < self.definitions.len() && self.subclass(id, base))
            }))
        };
        candidates()
            .find(|&view| candidates().all(|parent| self.subclass(view, parent)))
            .map(Type::Class)
    }

    /// Concrete layouts in declaration order, including the base when it is concrete.
    pub(super) fn concrete_layouts(&self, base: usize) -> impl Iterator<Item = usize> {
        self.definitions
            .iter()
            .enumerate()
            .filter(move |(id, class)| {
                (*id == base || class.bases.contains(&base)) && class.can_instantiate()
            })
            .map(|(id, _)| id)
    }
}

impl ClassInfo<'_> {
    /// A list search can use "is" only when neither operand can supply a
    /// different equality implementation, including reflected subclass checks.
    pub(super) fn uses_object_equality(&self, base: usize) -> bool {
        self.declarations.concrete_layouts(base).all(|layout| {
            std::iter::once(&layout)
                .chain(&self.declarations.definitions[layout].bases)
                .all(|&id| {
                    let class = &self.declarations.definitions[id];
                    !self.graph.modules[class.definition.module].bundled
                        && !class.mapping
                        && class.enum_members.is_none()
                        && !class.concrete_methods.contains("__eq__")
                        && class.custom_eq.is_none()
                        && !class.dataclass.is_some_and(|d| d.eq)
                })
        })
    }

    /// A generated dataclass repr shadows an inherited override even though the
    /// generated method has no source signature in the method table.
    pub(super) fn has_repr_override(&self, id: usize) -> bool {
        self.repr_override(id).is_some()
    }

    pub(super) fn repr_override(
        &self,
        id: usize,
    ) -> Option<(DefinitionId, ast::StmtFunctionDef<'_>)> {
        self.source_method(id, "__repr__")
    }

    pub(super) fn source_method(
        &self,
        id: usize,
        name: &str,
    ) -> Option<(DefinitionId, ast::StmtFunctionDef<'_>)> {
        for &owner in std::iter::once(&id).chain(&self.declarations.definitions[id].bases) {
            let class = &self.declarations.definitions[owner];
            if let Some(method) = class.node().body().iter().rev().find_map(|stmt| {
                self.graph
                    .runtime_class_item(class.definition.module, stmt)
                    .as_function_def_stmt()
                    .filter(|f| f.name().as_str() == name)
            }) {
                return Some((class.definition, method));
            }
            if name == "__repr__" && class.dataclass.is_some_and(|options| options.repr) {
                return None;
            }
        }
        None
    }

    /// A closed optional provider can reject construction before the
    /// receiver is exposed. Only prune speculative dispatch through a base.
    /// Direct construction still evaluates its arguments and the initializer
    /// (including the original exception), and explicit method reads win.
    fn dispatch_target(&self, base: usize, class: usize) -> bool {
        if base == class || !self.graph.reachable_only() {
            return true;
        }
        let unavailable = self.unavailable_layouts.get_or_init(|| {
            if !self.graph.modules.iter().any(|module| {
                module
                    .snapshots
                    .values()
                    .any(|s| matches!(s, crate::modules::ModuleSnapshot::Absent { .. }))
            }) {
                return Vec::new();
            }
            self.declarations
                .definitions
                .iter()
                .enumerate()
                .map(|(id, decl)| {
                    !decl.bases.is_empty()
                        && decl.can_instantiate()
                        && self.rejects_fresh_instance(id)
                })
                .collect()
        });
        !unavailable.get(class).copied().unwrap_or(false)
    }

    fn rejects_fresh_instance(&self, class: usize) -> bool {
        if self.source_method(class, "__new__").is_some()
            || self.source_method(class, "__del__").is_some()
        {
            return false;
        }
        let classes = &self.declarations.definitions;
        for &id in std::iter::once(&class).chain(&classes[class].bases) {
            let record = &classes[id];
            if record.generated_initializer
                || !record.node().decorator_list().is_empty()
                || record
                    .node()
                    .arguments()
                    .as_ref()
                    .is_some_and(|a| a.args().len() > 1 || !a.keywords().is_empty())
            {
                return false;
            }
            let module = record.definition.module;
            let Some((owner, init)) = self.source_method(id, "__init__") else {
                return false;
            };
            if owner != record.definition {
                continue;
            }
            if !init.decorator_list().is_empty() || init.is_async() {
                return false;
            }
            let mut statements = init.body().iter();
            let Some(first) = statements.find(
                |stmt| !matches!(stmt.classify(), ast::StmtKind::Expr(e) if e.value().is_string_literal_expr()),
            ) else {
                return false;
            };
            if let ast::StmtKind::If(guard) = first.classify() {
                let Some((checks, (ast::StmtKind::Raise(raise),))) = guard
                    .body()
                    .split_last_chunk()
                    .map(|(tail, [node0])| (tail, (node0.classify(),)))
                else {
                    return false;
                };
                return self.graph.absent_condition(module, guard.test()) == Some(true)
                    && checks.iter().all(|stmt| {
                        matches!(stmt.classify(), ast::StmtKind::Assert(a)
                        if self.graph.absent_condition(module, a.test()) == Some(true))
                    })
                    && raise.cause().is_none()
                    && raise.exc().as_ref().is_some_and(|e| {
                        matches!(
                            self.graph.absent_value(module, *e),
                            Some(crate::modules::AbsentValue::Error(_))
                        )
                    });
            }
            // Follow only a straight, resolved super().__init__(...) prefix.
            // Do not assume a child that bypasses or catches it is unavailable.
            let Some(receiver) = init
                .parameters()
                .iter_positionals()
                .take_while(|p| p.is_positional_only())
                .chain(init.parameters().iter_positional_or_keyword())
                .next()
            else {
                return false;
            };
            let safe = |arg: ast::Expr<'_>| {
                arg.as_name_expr()
                    .is_some_and(|name| name.id() != receiver.name().as_str())
            };
            if let ast::StmtKind::Expr(expr) = first.classify()
                && let Some(call) = expr.value().as_call_expr()
                && crate::classes::resolved_super_init(self.graph, module, call)
                && call.arguments().args().iter().all(safe)
                && call
                    .arguments()
                    .keywords()
                    .iter()
                    .all(|kw| kw.arg().is_some() && safe(kw.value()))
            {
                continue;
            }
            return false;
        }
        false
    }

    pub(super) fn missing_key_reprs(&self, keys: HashSet<Type>, methods: &mut HashSet<MethodId>) {
        let mut pending: Vec<_> = keys.into_iter().collect();
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            if !seen.insert(ty) {
                continue;
            }
            if let Type::Class(id) = ty {
                for layout in self.declarations.concrete_layouts(id) {
                    let class = &self.declarations.definitions[layout];
                    if let Some((owner, method)) = self.repr_override(layout) {
                        if !method.is_async() && !self.graph.includes_method(owner.module, method) {
                            methods.insert((owner.module, method.start()));
                        }
                    } else if class.dataclass.is_some_and(|d| d.repr) {
                        pending.extend(
                            class
                                .fields
                                .iter()
                                .zip(&self.fields[layout])
                                .filter_map(|(field, &ty)| field.repr.then_some(ty)),
                        );
                    }
                }
            } else {
                pending.extend(self.types.children(ty));
            }
        }
    }

    pub(super) fn has_concrete_subclasses(&self, class: usize) -> bool {
        !self.types.concrete_subclasses(class).is_empty()
    }

    /// Only annotated instance slots accepted by the class collector.
    /// Absence of an in-place slot falls back to binary dispatch.
    pub(super) fn binary_slot(
        &self,
        ty: Type,
        op: ast::Operator,
        inplace: bool,
    ) -> Option<(usize, &'static str)> {
        let Type::Class(class) = ty else {
            return None;
        };
        let name = match (op, inplace) {
            (ast::Operator::Add, false) => "__add__",
            (ast::Operator::Sub, false) => "__sub__",
            (ast::Operator::Mult, false) => "__mul__",
            (ast::Operator::Add, true) => "__iadd__",
            (ast::Operator::BitAnd, false) => "__and__",
            (ast::Operator::BitAnd, true) => "__iand__",
            _ => return None,
        };
        self.declarations.definitions[class]
            .concrete_methods
            .contains(name)
            .then_some((class, name))
    }

    /// Callability is a property of the class even when no checked
    /// operation currently needs the implementation.
    pub(super) fn declares_call(&self, class: usize) -> bool {
        self.declarations.definitions[class]
            .concrete_methods
            .contains("__call__")
            || self.methods[class].contains_key("__call__")
    }

    /// A concrete Mapping subclass supplies an iterator omitted by its abstract base.
    pub(super) fn has_record_iterator(&self, class: usize) -> bool {
        self.methods[class].contains_key("__iter__")
            || (self.declarations.definitions[class]
                .abstract_methods
                .contains("__iter__")
                && self.has_concrete_subclasses(class))
    }
}

impl Checker<'_> {
    /// A pruned source override must take precedence over an inherited method
    /// or the builtin fallback, even if no call spelled out the method's name.
    pub(super) fn require_protocol(
        &self,
        class: usize,
        name: &str,
        at: &impl Ranged,
    ) -> Result<(), String> {
        let receiver = self.classes.declarations.definitions[class].definition;
        if self.graph.reachable_only()
            && let Some((owner, method)) = self.classes.source_method(class, name)
            && !(name == "__repr__" && method.is_async())
            && (!self.graph.includes_method(owner.module, method)
                // A reachable classmethod may still lack a binding on a subclass.
                || (owner != receiver
                    && !self.classes.methods[class].contains_key(name)
                    && !self.graph.inherits_class_method(receiver, name)))
        {
            return Err(error(
                self.source,
                at,
                &format!("missing reachable {name} implementation"),
            )
            .classify(Kind::MissingMethod((owner.module, method.start()))));
        }
        Ok(())
    }

    /// A virtual call or captured method can observe an override even if
    /// its annotation only names a parent. An unrelated method with the
    /// same spelling is not a dispatch target.
    pub(super) fn require_receiver_methods(
        &self,
        class: usize,
        name: &str,
        at: &impl Ranged,
    ) -> Result<(), String> {
        self.require_protocol(class, name, at)?;
        for target in self.classes.declarations.concrete_layouts(class) {
            if target != class && self.classes.dispatch_target(class, target) {
                self.require_protocol(target, name, at)?;
            }
        }
        Ok(())
    }

    /// An override must not disappear behind an inherited implementation
    /// when the only call site uses a widened receiver or a weak proxy.
    pub(super) fn require_call_slots(&self, class: usize, at: &impl Ranged) -> Result<(), String> {
        for layout in self.classes.declarations.concrete_layouts(class) {
            if self.classes.declares_call(layout) {
                self.require_protocol(layout, "__call__", at)?;
                if !self.classes.methods[layout].contains_key("__call__") {
                    return Err(error(
                        self.source,
                        at,
                        "callable record requires a concrete __call__ implementation",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Expose positional inputs accepted by every target and a common result.
    /// Each adapter calls its selected method with that method's native layout.
    fn adapt_bound_methods(
        &self,
        alternatives: &mut [(usize, Expr)],
        at: &impl Ranged,
    ) -> Result<(), String> {
        let Some(abi) = alternatives
            .first()
            .and_then(|(_, v)| self.types.method_signature(v.ty))
        else {
            return Ok(());
        };
        if alternatives
            .iter()
            .all(|(_, v)| self.types.common_method_signature(v.ty, abi) == Some(abi))
        {
            return Ok(());
        }
        let (mut inputs, _) = self.types.signature(abi).unwrap();
        let mut methods = Vec::new();
        for (class, value) in alternatives {
            let ExprKind::Callable {
                function,
                receiver: Some(receiver),
            } = &mut value.kind
            else {
                return Ok(());
            };
            if receiver.ty != Type::Class(*class)
                || self.types.source_method_site(value.ty).is_none()
                || self.classes.cached.contains_key(function)
            {
                return Ok(());
            }
            let (params, returns) = self.types.signature(value.ty).unwrap();
            if params.len() != inputs.len() {
                return Ok(());
            }
            // A present operand is accepted by both T and Optional[T].
            for (input, &param) in inputs.iter_mut().zip(&params) {
                if *input != param && self.types.payload(param) != Some(*input) {
                    if self.types.payload(*input) != Some(param) {
                        return Ok(());
                    }
                    *input = param;
                }
            }
            methods.push((function, &mut value.ty, receiver.ty, params, returns));
        }
        let returns: Vec<_> = methods.iter().map(|method| method.4).collect();
        let Some(result) = self.types.union(&returns) else {
            return Ok(());
        };
        if !matches!(result, Type::Union(_) | Type::Optional(_))
            && !returns.iter().all(|&ty| ty == result)
        {
            return Ok(());
        }
        for (function, ty, receiver, formals, returns) in methods {
            if returns == result && inputs == formals {
                continue;
            }
            let target = *function;
            let params = std::iter::once(receiver)
                .chain(inputs.iter().copied())
                .collect();
            *function = self.call_result_adapter(params, target, result, at, |args| {
                let operands = args
                    .values
                    .into_iter()
                    .zip(std::iter::once(receiver).chain(formals))
                    .map(|(value, formal)| self.coerce(value, formal, at))
                    .collect::<Result<_, _>>()?;
                Ok(Expr {
                    ty: returns,
                    kind: ExprKind::Call(target, ir::CallArgs::positional(operands)),
                })
            })?;
            *ty = self.types.callable(inputs.clone(), result);
        }
        Ok(())
    }

    /// Recognize a unary call or precisely the dispatch tree emitted below.
    /// A block with other setup, conversions, arbitrary tests or a missing
    /// alternative cannot transfer a proof from one access to another.
    pub(super) fn every_record_call(
        &self,
        value: &Expr,
        owner: usize,
        mut accepts: impl FnMut(usize, usize) -> bool,
    ) -> Option<usize> {
        let local = |expr: &Expr, slot| matches!(expr.kind, ExprKind::Local(id) if id == slot);
        let ExprKind::Scope {
            body,
            value: ret,
            clear,
        } = &value.kind
        else {
            let ExprKind::Call(function, args) = &value.kind else {
                return None;
            };
            let [receiver] = args.values.as_slice() else {
                return None;
            };
            let Type::Class(class) = receiver.ty else {
                return None;
            };
            return (local(receiver, owner)
                && !self.classes.has_concrete_subclasses(class)
                && accepts(class, *function))
            .then_some(class);
        };
        let [Statement::Assign(slot, receiver)] = body.as_slice() else {
            return None;
        };
        let Type::Class(base) = receiver.ty else {
            return None;
        };
        if clear != &[*slot] || !local(receiver, owner) || *slot == owner {
            return None;
        }
        let mut layouts = self
            .classes
            .declarations
            .concrete_layouts(base)
            .filter(|&class| self.classes.dispatch_target(base, class))
            .peekable();
        let mut rest = ret.as_ref();
        loop {
            let class = layouts.next()?;
            let last = layouts.peek().is_none();
            let call = if last {
                rest
            } else {
                let ExprKind::Conditional(test, yes, no) = &rest.kind else {
                    return None;
                };
                let ExprKind::Builtin(Builtin::ExactRecord(tag), args) = &test.kind else {
                    return None;
                };
                if *tag != class || !matches!(args.as_slice(),[x] if local(x,*slot)) {
                    return None;
                }
                rest = no;
                yes
            };
            let ExprKind::Call(function, args) = &call.kind else {
                return None;
            };
            let [view] = args.values.as_slice() else {
                return None;
            };
            let ExprKind::Builtin(Builtin::RecordView, inputs) = &view.kind else {
                return None;
            };
            if view.ty != Type::Class(class)
                || !matches!(inputs.as_slice(),[x] if local(x,*slot))
                || call.ty != value.ty
                || !accepts(class, *function)
            {
                return None;
            }
            if last {
                return Some(base);
            }
        }
    }

    /// Evaluates the receiver once. Only the selected branch evaluates arguments
    /// or default factories. The record header already carries its concrete layout.
    pub(super) fn dispatch_record(
        &mut self,
        base: usize,
        receiver: Expr,
        at: &impl Ranged,
        mut invoke: impl FnMut(&mut Self, usize, Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let slot = self.hidden(Type::Class(base));
        let includes_base = self.classes.declarations.definitions[base].can_instantiate();
        let count = self.types.concrete_subclasses(base).len() + usize::from(includes_base);
        let mut alternatives = Vec::with_capacity(count);
        for class in self.classes.declarations.concrete_layouts(base) {
            if !self.classes.dispatch_target(base, class) {
                continue;
            }
            let view = Expr {
                ty: Type::Class(class),
                kind: ExprKind::Builtin(Builtin::RecordView, vec![self.local(slot)]),
            };
            alternatives.push((class, invoke(self, class, view)?));
        }
        self.finish_record_dispatch(Some(base), slot, receiver, alternatives, at)
    }

    /// A non-null union of exact records keeps one tagged owner. Match
    /// its descriptor before any branch reads a field or calls an accessor.
    pub(super) fn dispatch_record_union(
        &mut self,
        layouts: Vec<usize>,
        receiver: Expr,
        at: &impl Ranged,
        mut invoke: impl FnMut(&mut Self, usize, Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let slot = self.hidden(receiver.ty);
        let mut alternatives = Vec::with_capacity(layouts.len());
        for class in layouts {
            let view = Expr {
                ty: Type::Class(class),
                kind: ExprKind::Builtin(Builtin::UnionProject, vec![self.local(slot)]),
            };
            alternatives.push((class, invoke(self, class, view)?));
        }
        self.finish_record_dispatch(None, slot, receiver, alternatives, at)
    }

    fn finish_record_dispatch(
        &mut self,
        base: Option<usize>,
        slot: usize,
        receiver: Expr,
        mut alternatives: Vec<(usize, Expr)>,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let mut setup = vec![Statement::Assign(slot, receiver)];
        let test = |class, owner: Expr| Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(
                if base.is_some() {
                    Builtin::ExactRecord(class)
                } else {
                    Builtin::IsInstance(vec![ir::InstanceType::Exact(Type::Class(class))])
                },
                vec![owner],
            ),
        };
        // Only normal exits contribute to the common result. Retain the
        // receiver test and every effect of the selected call, including
        // argument evaluation and the exception transfer. An annotation or
        // an indirect, replaceable callable alone cannot supply this proof.
        let stops =
            |value: &Expr| matches!(value.kind, ExprKind::Call(..)) && self.terminating_call(value);
        if alternatives.len() > 1 && alternatives.iter().any(|(_, value)| stops(value)) {
            // Keep one arm as the final default even when all exits raise.
            let keep = alternatives
                .iter()
                .position(|(_, value)| !stops(value))
                .unwrap_or(0);
            let default = alternatives[keep].0;
            for (class, call) in
                alternatives.extract_if(.., |(class, value)| *class != default && stops(value))
            {
                setup.push(Statement::If(
                    test(class, self.local(slot)),
                    vec![Statement::Expr(call)],
                    Vec::new(),
                ));
            }
        }
        self.adapt_bound_methods(&mut alternatives, at)?;
        // Start with a result layout supplied by a concrete override. A sibling can
        // also return None without changing any member of that union.
        let results = || alternatives.iter().map(|(_, expr)| expr.ty);
        let union_result = results()
            .filter_map(|ty| match ty {
                Type::Union(_) if results().any(|other| other == Type::None) => {
                    Some(self.types.optional(ty))
                }
                Type::Optional(_) | Type::Union(_) => Some(ty),
                _ => None,
            })
            .find(|&ty| results().all(|other| self.types.join(other, ty) == Some(ty)));
        let Some((_, mut value)) = alternatives.pop() else {
            return Err(error(
                self.source,
                at,
                "abstract record has no concrete implementation",
            ));
        };
        while let Some((class, mut next)) = alternatives.pop() {
            if next.ty != value.ty {
                let ty = if let Some(ty) = union_result {
                    ty
                } else if let Some(abi) = self.types.common_method_signature(next.ty, value.ty) {
                    abi
                } else if let Some(base) = base
                    && matches!((next.ty, value.ty), (Type::Class(a), Type::Class(b)) if
                    (a == base || self.classes.declarations.definitions[a].bases.contains(&base)) &&
                    (b == base || self.classes.declarations.definitions[b].bases.contains(&base)))
                {
                    Type::Class(base)
                } else {
                    return Err(error(
                        self.source,
                        at,
                        &format!(
                            "record overrides must have a common result layout, found `{}` and `{}`",
                            self.type_name(next.ty),
                            self.type_name(value.ty),
                        ),
                    ));
                };
                next = self.coerce(next, ty, at)?;
                value = self.coerce(value, ty, at)?;
            }
            let test = test(class, self.local(slot));
            // A store has no result to merge. Its remaining layouts can all raise.
            value = if value.ty == Type::None {
                Expr::scope(
                    vec![Statement::If(
                        test,
                        vec![Statement::Expr(next)],
                        vec![Statement::Expr(value)],
                    )],
                    Expr::none(),
                    Vec::new(),
                )
            } else {
                Expr {
                    ty: value.ty,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(next), Box::new(value)),
                }
            };
        }
        Ok(Expr::scope(setup, value, vec![slot]))
    }

    /// Containers compare their elements with equality even for !=.
    /// Only unwrap tags that can denote a record operand itself.
    pub(super) fn needs_record_inequality(&self, ty: Type) -> bool {
        if self.classes.inequality_dispatch.is_empty() {
            return false;
        }
        match ty {
            Type::Class(id) => self.classes.inequality_dispatch.contains(&id),
            Type::Optional(_) | Type::Union(_) => self
                .types
                .children(ty)
                .into_iter()
                .any(|child| self.needs_record_inequality(child)),
            _ => false,
        }
    }

    /// Never apply pointer or structural equality to a nested value whose
    /// comparison requires executing a user method.
    pub(super) fn needs_record_equality(&self, ty: Type) -> bool {
        if self.classes.equality_dispatch.is_empty() {
            return false;
        }
        let mut pending = vec![ty];
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            if let Type::Class(id) = ty {
                if self.classes.equality_dispatch.contains(&id) {
                    return true;
                }
            } else if seen.insert(ty)
                && matches!(
                    ty,
                    Type::List(_)
                        | Type::Dict(_)
                        | Type::Tuple(_)
                        | Type::VarTuple(_)
                        | Type::Optional(_)
                        | Type::Union(_)
                        | Type::Set(_)
                        | Type::Deque(_)
                )
            {
                pending.extend(self.types.children(ty));
            }
        }
        false
    }

    /// Hold both operands before testing their concrete headers. With a
    /// verified class guard on every possible slot, unequal headers decline
    /// both calls (including the reflected call) and cannot denote one object.
    pub(super) fn guarded_record_equality(
        &mut self,
        left: Expr,
        right: Expr,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let (Type::Class(a), Type::Class(b)) = (left.ty, right.ty) else {
            return Err(error(
                self.source,
                at,
                "custom equality requires two exact records",
            ));
        };
        for class in [a, b]
            .into_iter()
            .flat_map(|base| self.classes.declarations.concrete_layouts(base))
        {
            let checked =
                self.classes
                    .source_method(class, "__eq__")
                    .is_some_and(|(owner, method)| {
                        crate::classes::equality_class_guard(self.graph, owner.module, method)
                            .is_some()
                    });
            if !checked
                || self.classes.declarations.definitions[class]
                    .dataclass
                    .is_some()
            {
                return Err(error(
                    self.source,
                    at,
                    "custom equality requires identical exact record types or guarded slots",
                ));
            }
        }
        let mut scope = calls::ArgumentScope::default();
        let left = scope.hold(self, left);
        let right = scope.hold(self, right);
        let answer = self.dispatch_record(a, left, at, |checker, class, receiver| {
            if !checker.classes.declarations.subclass(class, b) {
                return Ok(Expr::boolean(false));
            }
            checker.require_protocol(class, "__eq__", at)?;
            let same = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::ExactRecord(class), vec![right.clone()]),
            };
            let other = Expr {
                ty: Type::Class(class),
                kind: ExprKind::Builtin(Builtin::RecordView, vec![right.clone()]),
            };
            let equal = checker.record_slot(class, receiver, "__eq__", &[other], at)?;
            checker.expect(Type::Bool, equal.ty, at)?;
            Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Conditional(
                    Box::new(same),
                    Box::new(equal),
                    Box::new(Expr::boolean(false)),
                ),
            })
        })?;
        scope.clear.reverse();
        Ok(scope.finish(answer))
    }

    /// There is no reflected dispatch in this subset. Keep the exact
    /// receiver alive while checking and evaluating the right operand.
    pub(super) fn record_binary(
        &mut self,
        class: usize,
        left: Expr,
        right: Expr,
        slot: &str,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        if self.classes.has_concrete_subclasses(class) {
            return Err(error(
                self.source,
                at,
                if matches!(slot, "__add__" | "__iadd__") {
                    "addition requires an exact receiver type"
                } else {
                    "binary operation requires an exact receiver type"
                },
            ));
        }
        self.require_protocol(class, slot, at)?;
        self.record_primitive(left, slot, &[right], at)
    }

    /// Invoke the concrete slot, including overrides on a fixed-layout subclass.
    pub(super) fn record_primitive(
        &mut self,
        receiver: Expr,
        name: &str,
        arguments: &[Expr],
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let Type::Class(class) = receiver.ty else {
            unreachable!("record primitives require a fixed-layout receiver")
        };
        let direct = |checker: &mut Self, class: usize, receiver: Expr| {
            checker.record_slot(class, receiver, name, arguments, at)
        };
        if self.classes.has_concrete_subclasses(class) {
            self.dispatch_record(class, receiver, at, direct)
        } else {
            direct(self, class, receiver)
        }
    }

    /// Lower a primitive after its concrete receiver has been selected.
    pub(super) fn record_slot(
        &mut self,
        class: usize,
        receiver: Expr,
        name: &str,
        arguments: &[Expr],
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        self.record_slot_at(class, receiver, name, arguments, at, ir::CallSite::None)
    }

    pub(super) fn record_slot_at(
        &mut self,
        class: usize,
        receiver: Expr,
        name: &str,
        arguments: &[Expr],
        at: &impl Ranged,
        site: ir::CallSite,
    ) -> Result<Expr, String> {
        let method = self.classes.methods[class]
            .get(name)
            .ok_or_else(|| error(self.source, at, "missing record primitive"))?
            .clone();
        if method.params.len() != arguments.len() + 1
            || (matches!(name, "get" | "__setitem__")
                && method.method.unwrap().kind(self.classes.declarations)
                    != crate::classes::MethodKind::Instance)
        {
            return Err(error(
                self.source,
                at,
                "unsupported record primitive signature",
            ));
        }
        let mut inputs = vec![receiver];
        for (index, (argument, param)) in arguments.iter().zip(&method.params[1..]).enumerate() {
            let ty = if let Some(inference) = self.inference {
                inference.learn_parameter(method.id, index + 1, argument.ty);
                inference.parameter(method.id, index + 1).unwrap()
            } else {
                param.ty
            };
            inputs.push(self.coerce(argument.clone(), ty, at)?);
        }
        // Like an explicit call, a slot can supply evidence for its
        // parameters before its return layout is known. Propagating the
        // provisional signature would specialize a consumer on None.
        let returns = self.enter_source_call(at, &method)?;
        Ok(self.call_value(&method, returns, ir::CallArgs::positional_at(inputs, site)))
    }

    /// `type(record)()` uses the default constructor of the actual fixed layout.
    pub(super) fn construct_receiver_type(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let ast::ExprKind::Call(ty) = call.func().classify() else {
            return Ok(None);
        };
        if !self.unshadowed_builtin(ty.func(), "type") || !ty.arguments().keywords().is_empty() {
            return Ok(None);
        }
        let Some([arg]) = ty.arguments().args().as_array() else {
            return Ok(None);
        };
        let receiver = self.expr(arg)?;
        let Type::Class(base) = receiver.ty else {
            return Err(error(
                self.source,
                &arg,
                "type(value) construction requires a fixed record",
            ));
        };
        let value = self.dispatch_record(base, receiver, &call, |checker, class, _| {
            checker.construct(call, class)
        })?;
        Ok(Some(value))
    }
}
