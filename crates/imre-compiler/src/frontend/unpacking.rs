//! Assignment targets consume one owned RHS, with a snapshot at each unpacking
//! level so target mutation cannot change values already removed from a sequence.

use super::*;

/// Calls an existing typed primitive from compiler-generated unpacking code.
fn builtin(ty: Type, kind: Builtin, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(kind, args),
    }
}

/// Tests sequence length before any user target can observe a partial unpack.
fn comparison(left: Expr, op: Compare, right: Expr) -> Expr {
    Expr {
        ty: Type::Bool,
        kind: ExprKind::Compare(vec![left, right], vec![op.operator()]),
    }
}

/// Materializes a constant fragment of Python's unpacking diagnostics.
pub(super) fn string(value: impl Into<String>) -> Expr {
    Expr {
        ty: Type::Str,
        kind: ExprKind::Str(value.into()),
    }
}

/// Joins diagnostic fragments only on the corresponding failure path.
pub(super) fn concat(left: Expr, right: Expr) -> Expr {
    Expr {
        ty: Type::Str,
        kind: ExprKind::Binary(Binary::Add, Box::new(left), Box::new(right), None),
    }
}

/// Uses the sealed ValueError category so ordinary handlers catch arity errors.
fn unpack_error(message: Expr, origin: ir::FixedOrigin) -> Statement {
    let error = Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind("ValueError").unwrap(),
            message: Some(Box::new(message)),
        },
    };
    Statement::raise_at(error, None, Some(origin))
}

/// A fixed, forward window can only be shorter than the target count.
/// Replace the slice with its source only when every bound is effect-free.
fn take_fixed_slice(value: &mut Expr, count: usize) -> Option<i64> {
    let ExprKind::Builtin(Builtin::Slice, args) = &mut value.kind else {
        return None;
    };
    let [_, start, stop, step] = args.as_slice() else {
        return None;
    };
    let literal = |bound: &Expr| match &bound.kind {
        ExprKind::Present(n) => n.tagged_integer_literal(),
        _ => None,
    };
    let start = if ir::omitted(start) {
        0
    } else {
        literal(start)?
    };
    if start < 0
        || literal(stop)? - start != count as i64
        || !(ir::omitted(step) || literal(step) == Some(1))
    {
        return None;
    }
    *value = args.swap_remove(0);
    Some(start)
}

/// On underflow report the clipped slice length, including an empty
/// window if the start lies beyond the end of the list.
fn available_from(length: Expr, start: i64) -> Expr {
    if start == 0 {
        return length;
    }
    let start = Expr::integer(start);
    let empty = comparison(length.clone(), Compare::Less, start.clone());
    let remaining = Expr {
        ty: Type::Int,
        kind: ExprKind::Binary(Binary::Subtract, Box::new(length), Box::new(start), None),
    };
    Expr {
        ty: Type::Int,
        kind: ExprKind::Conditional(
            Box::new(empty),
            Box::new(Expr::integer(0)),
            Box::new(remaining),
        ),
    }
}

/// Target traversal and operand lifetimes are shared by checked and namespace suites.
/// A checked sequence can specialize its arity checks and element projections.
pub(super) trait PatternBinder {
    type Error;

    fn pattern_hidden(&mut self, ty: Type) -> usize;
    fn pattern_local(&self, slot: usize) -> Expr;
    fn pattern_capture(&mut self, value: &Expr) -> usize {
        self.pattern_hidden(value.ty)
    }
    fn pattern_store(
        &mut self,
        target: ast::Expr<'_>,
        value: Expr,
        output: &mut Vec<Statement>,
    ) -> StdResult<(), Self::Error>;
    fn multiple_stars(&self, target: ast::Expr<'_>) -> Self::Error;

    fn pattern_snapshot(
        &mut self,
        target: ast::Expr<'_>,
        elements: ast::NodeList<'_, ast::kind::Expr>,
        star: Option<usize>,
        value: Expr,
        row: Option<Row>,
    ) -> StdResult<PatternSnapshot, Self::Error>;
}

pub(super) struct PatternSnapshot {
    body: Vec<Statement>,
    // Captured target slots follow the temporaries used to evaluate and check the input.
    clear: Vec<usize>,
}

impl PatternSnapshot {
    fn from_items(binder: &mut (impl PatternBinder + ?Sized), items: Vec<Expr>) -> Self {
        let mut snapshot = Self {
            body: Vec::with_capacity(items.len()),
            clear: Vec::with_capacity(items.len()),
        };
        for item in items {
            snapshot.capture(binder, item);
        }
        snapshot
    }

    fn capture(&mut self, binder: &mut (impl PatternBinder + ?Sized), item: Expr) {
        let slot = binder.pattern_capture(&item);
        self.body.push(Statement::Assign(slot, item));
        self.clear.push(slot);
    }

    fn pull_split_ints(
        &mut self,
        checker: &mut Checker<'_>,
        captured: usize,
        length: usize,
        fixed: usize,
        origin: ir::FixedOrigin,
    ) {
        // Pull all available items through the first extra one before
        // checking arity. Literal reads let split-field analysis borrow
        // the original string without constructing either list.
        for i in 0..=fixed {
            let field = builtin(
                Type::Str,
                Builtin::ListGet(None),
                vec![checker.local(captured), Expr::integer(i)],
            );
            let number = builtin(
                Type::Int,
                Builtin::Int(Some(Box::new(origin.clone()))),
                vec![field],
            );
            // The placeholder cannot reach a target after the arity check.
            let present = comparison(checker.local(length), Compare::Greater, Expr::integer(i));
            let pull = Expr {
                ty: Type::Int,
                kind: ExprKind::Conditional(
                    Box::new(present),
                    Box::new(number),
                    Box::new(Expr::integer(0)),
                ),
            };
            if i == fixed {
                self.body.push(Statement::Expr(pull));
            } else {
                self.capture(checker, pull);
            }
        }
    }
}

pub(super) fn take_pattern_temporary(value: Expr, slot: usize) -> Expr {
    Expr {
        ty: value.ty,
        kind: ExprKind::Scope {
            body: Vec::new(),
            value: Box::new(value),
            clear: vec![slot],
        },
    }
}

/// Evaluate a shared RHS once, then bind each target from left to right.
/// The last target takes the temporary before its receiver or index runs.
pub(super) fn bind_assignment<B: PatternBinder>(
    binder: &mut B,
    targets: imre_ast::ExpressionSequence<'_>,
    value: Expr,
    output: &mut Vec<Statement>,
) -> StdResult<(), B::Error> {
    if let Some([target]) = targets.as_array() {
        bind_input(binder, target, value, None, output)?;
        return Ok(());
    }
    let slot = binder.pattern_capture(&value);
    let mut body = vec![Statement::Assign(slot, value)];
    for (index, target) in targets.iter().enumerate() {
        let value = binder.pattern_local(slot);
        let value = if index + 1 == targets.len() {
            take_pattern_temporary(value, slot)
        } else {
            value
        };
        bind_input(binder, target, value, None, &mut body)?;
    }
    output.push(Statement::Scope {
        body,
        clear: vec![slot],
    });
    Ok(())
}

/// Provenance of temporary storage used to unpack a row.
pub(super) enum Row {
    Projected(usize),
    Pulled(calls::ArgumentScope),
    /// The temporary list contains a prefix and cannot report the map's length.
    Mapped,
    /// Whitespace fields whose conversions are deferred to the fixed unpack.
    MappedSplit,
}

/// Only the expression consuming the pull can release its source temporaries.
fn consume_row(value: Expr, row: Option<Row>) -> Expr {
    match row {
        Some(Row::Pulled(scope)) => scope.finish(value),
        _ => value,
    }
}

/// Append one target's store or its scoped unpack to the receiving suite.
pub(super) fn bind_input<B: PatternBinder>(
    binder: &mut B,
    target: ast::Expr<'_>,
    value: Expr,
    row: Option<Row>,
    output: &mut Vec<Statement>,
) -> StdResult<(), B::Error> {
    let Some(targets) = pattern_elements(target) else {
        binder.pattern_store(target, consume_row(value, row), output)?;
        return Ok(());
    };
    let mut stars = targets
        .iter()
        .enumerate()
        .filter(|(_, target)| matches!(target.classify(), ast::ExprKind::Starred(_)));
    let star = stars.next().map(|(index, _)| index);
    if stars.next().is_some() {
        return Err(binder.multiple_stars(target));
    }
    let PatternSnapshot { mut body, clear } =
        binder.pattern_snapshot(target, targets, star, value, row)?;
    let (temporaries, items) = clear.split_at(clear.len() - targets.len());
    if let Some(&root) = temporaries.first() {
        body.push(Statement::Clear(root));
    }
    for (target, &item) in targets.iter().zip(items) {
        let target = if let ast::ExprKind::Starred(starred) = target.classify() {
            &starred.value()
        } else {
            &target
        };
        let value = take_pattern_temporary(binder.pattern_local(item), item);
        bind_input(binder, *target, value, None, &mut body)?;
    }
    output.push(Statement::Scope { body, clear });
    Ok(())
}

impl Checker<'_> {
    /// Finds a target's storage without executing its receiver or index.
    pub(super) fn target_context(
        &self,
        target: ast::Expr<'_>,
        rhs: Option<ast::Expr<'_>>,
    ) -> Option<Type> {
        self.target_expectation(target, rhs).map(|(ty, _)| ty)
    }

    fn target_expectation(
        &self,
        target: ast::Expr<'_>,
        rhs: Option<ast::Expr<'_>>,
    ) -> Option<(Type, Option<TypeDeclaration>)> {
        if let ast::ExprKind::Name(name) = target.classify() {
            self.stored_name(name.id())
                .map(|slot| (self.locals[slot], self.declared_slots.get(&slot).copied()))
        } else if target.is_attribute_expr() && (self.initializing) {
            // A generated field's parameter already has a type. Its store checks the destination.
            None
        } else {
            self.assignment_context(target, rhs)
                .or_else(|| self.initial_container(target, rhs?).map(|ty| (ty, None)))
        }
    }

    /// Distinguish conflicting inferred types from a failed operand or declared contract.
    pub(super) fn inferred_store_conflict(
        &self,
        target: ast::Expr<'_>,
        site: &impl Ranged,
        failure: &Failure,
    ) -> bool {
        failure.is_storage_mismatch(site)
            && self.graph.modules[self.module].is_program_source()
            && self.graph.session.inferred_name_store(self.module, target)
            && target
                .as_name_expr()
                .and_then(|name| self.stored_name(name.id()))
                .is_none_or(|slot| {
                    !self.declared_slots.contains_key(&slot) && !self.fixed_formals.contains(&slot)
                })
    }

    /// Mark a conflicted slot so we can validate later reads before rejecting the body.
    pub(super) fn widen_inferred_store(
        &mut self,
        target: ast::Expr<'_>,
        site: &impl Ranged,
        expected: Type,
        actual: Type,
        failure: Failure,
    ) -> Result<Expr> {
        // A parameter may be omitted at every call and receive its first
        // concrete value inside the function. Recheck the entire function
        // with optional storage. Rebinding a copy is not evidence about the
        // parameter that originally supplied its value.
        if expected == Type::None
            && let Some(inference) = self.inference
            && let Some(name) = target.as_name_expr()
            && let Some(slot) = self.stored_name(name.id())
            && let Some(ValueSource::NoneDefault {
                function,
                index,
                slot: original,
            }) = self.assigned.value_source(slot)
            && slot == original
            && inference.none_default(function, index)
            && inference.widen_none_default(function, index, actual, self.types) != Type::None
        {
            return Err(failure);
        }
        let Some(name) = target
            .as_name_expr()
            .filter(|_| self.inferred_store_conflict(target, site, &failure))
        else {
            return Err(failure);
        };
        // Use the checked update as evidence. Source-level annotations
        // alone cannot tell whether an inferred method returns a float.
        // Revisit the initializer too, so the zero-trip path stays an int.
        if expected == Type::Int
            && actual == Type::Float
            && let Some(inference) = self.inference
            && let Some(site) = self.graph.session.accumulator_site(self.module, target)
            && self.types.widen_accumulator(self.module, site)
        {
            inference.layout_changed();
            return Err(failure);
        }
        let name = name.id();
        self.unrepresented.borrow_mut().get_or_insert_with(|| {
            let help = match (expected, actual) {
                (Type::None, ty) | (ty, Type::None)
                    if matches!(
                        ty,
                        Type::Bool | Type::Int | Type::Float | Type::Str | Type::Bytes
                    ) =>
                {
                    format!(
                        "Annotate {name:?} at its definition as `{name}: {} | None`",
                        self.type_name(ty)
                    )
                }
                _ => format!("Use a separate variable for the new value of `{name}`"),
            };
            failure.classify(Kind::UnsupportedRepresentation).help(help)
        });
        if let Some(slot) = self.stored_name(name) {
            self.locals[slot] = Type::Unrepresented;
        }
        Ok(Expr::unrepresented())
    }

    pub(super) fn assignment_rhs(
        &mut self,
        target: ast::Expr<'_>,
        value: ast::Expr<'_>,
        (expected, declaration): (Type, Option<TypeDeclaration>),
    ) -> Result<Expr, String> {
        if self.types.deque_element(expected).is_some()
            && matches!(value.classify(), ast::ExprKind::List(list) if list.elts().is_empty())
            && self.empty_sequence_copy(target, value)
        {
            return Ok(builtin(expected, Builtin::DequeNew, vec![Expr::none()]));
        }
        if self.inference.is_some() && expected == Type::JsonObject && target.is_attribute_expr() {
            let writable = self.writable_map_site(declaration);
            if !writable
                && matches!(value.classify(), ast::ExprKind::Dict(d) if !d.items().is_empty())
                && documents::constant(value)
            {
                return self.expr_expected(value, expected);
            }
            let operand = self.document_annotation_value(value, expected, documents::MAP)?;
            if writable {
                self.require_writable_map(&operand);
            }
            Ok(operand)
        } else {
            self.expr_in_context_for(
                value,
                expected,
                |_, _| false,
                |checker, operand, expected, site| {
                    // Defer the layout change to the ordinary assignment
                    // so evaluation still sees the old binding on failure.
                    if checker.inference.is_some()
                        && target.is_attribute_expr()
                        && (checker
                            .classes
                            .record_store_layout(expected, operand.ty)
                            .is_some()
                            || checker
                                .classes
                                .stream_store_layout(expected, operand.ty)
                                .is_some()
                            || checker
                                .classes
                                .tuple_store_layout(expected, operand.ty)
                                .is_some())
                    {
                        // Recheck the actual receiver and slot after evaluating the RHS.
                        return Ok(operand);
                    }
                    if expected == Type::BinaryIO
                        && let ast::ExprKind::Name(name) = target.classify()
                        && let Some(slot) = checker.stored_name(name.id())
                        && checker.can_bind_stream_delegate(name, slot, operand.ty)
                    {
                        return Ok(operand);
                    }
                    if expected == Type::None
                        && declaration.is_none()
                        && let ast::ExprKind::Name(name) = target.classify()
                        && let Some(slot) = checker.stored_name(name.id())
                        && checker.can_replace_none(slot, name.id(), &operand)
                    {
                        return Ok(operand);
                    }
                    if expected == Type::None
                        && declaration.is_none()
                        && matches!(operand.ty, Type::JsonValue | Type::JsonRoot)
                        && !checker.terminating_call(&operand)
                        && checker.graph.modules[checker.module].is_program_source()
                        && let Some(slot) = target
                            .as_name_expr()
                            .and_then(|name| checker.stored_name(name.id()))
                        && checker.locals[slot] == expected
                        && checker
                            .graph
                            .session
                            .inferred_local_definitions(checker.module, target)
                            .is_some()
                    {
                        checker.defer_layout_error(&site);
                        checker.locals[slot] = Type::Unrepresented;
                        return Ok(operand);
                    }
                    let actual = operand.ty;
                    match checker.coerce_supplied_result(operand, expected, &site) {
                        Ok(value) if checker.native_type_proof(&value, expected) => {
                            if let Some(owner) = declaration {
                                checker.checked_native_operand(site.range(), owner);
                            }
                            Ok(value)
                        }
                        Err(failure) if declaration.is_none() => {
                            checker.widen_inferred_store(target, &site, expected, actual, failure)
                        }
                        result => result,
                    }
                },
                declaration,
            )
        }
    }

    /// Keep a terminating RHS and any fresh name declarations, without evaluating its targets.
    pub(super) fn ends_before_assignment(
        &mut self,
        value: &Expr,
        targets: imre_ast::ExpressionSequence<'_>,
    ) -> Result<bool, String> {
        if !self.terminating_call(value)
            || targets
                .iter()
                .any(|target| pattern_elements(target).is_some())
        {
            return Ok(false);
        }
        for target in targets.iter() {
            if let Some(name) = target.as_name_expr()
                && !self.names.contains_key(name.id())
            {
                let slot = self.declare(name.id(), value.ty, &target)?;
                // A flag reserves no value storage. The first actual store
                // can still choose the layout until a checked read sees it.
                self.unstored_targets.insert(slot);
            }
        }
        Ok(true)
    }

    /// Match the formal declaration and the exact direct assignment.
    /// A nested block or a later annotation cannot establish this proof.
    fn direct_parameter_store(
        &self,
        name: &str,
        target: ast::Expr<'_>,
        rhs: ast::Expr<'_>,
        accepts: impl Fn(Option<ast::Expr<'_>>) -> bool,
    ) -> bool {
        self.graph.modules[self.module]
            .parsed
            .syntax()
            .body()
            .iter()
            .any(|statement| {
                let ast::StmtKind::FunctionDef(function) = statement.classify() else {
                    return false;
                };
                function.parameters().iter_non_variadic().any(|parameter| {
                    parameter.name().as_str() == name && accepts(parameter.annotation())
                }) && function.body().iter().any(|statement| {
                    matches!(statement.classify(), ast::StmtKind::Assign(assign)
                        if matches!(assign.targets().as_array(), Some([stored]) if stored.range() == target.range())
                            && assign.value().range() == rhs.range())
                })
            })
    }

    /// Split the storage of a string converted in place by int(). Require a
    /// fresh binding in this suite or a direct, unannotated parameter store.
    pub(super) fn convert_fresh_integer_input(
        &mut self,
        statement: ast::Stmt<'_>,
        first_store: usize,
    ) -> Result<Option<Vec<Statement>>, String> {
        let ast::StmtKind::Assign(assign) = statement.classify() else {
            return Ok(None);
        };
        let (Some([target @ ast::ExprKind::Name(dest)]), ast::ExprKind::Call(call)) = (
            assign
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())),
            assign.value().classify(),
        ) else {
            return Ok(None);
        };
        if !matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(src)]) if src.id() == dest.id())
            || !call.arguments().keywords().is_empty()
            || !self.unshadowed_builtin(call.func(), "int")
        {
            return Ok(None);
        }
        let name = dest.id();
        let Some(old) = self.stored_name(name) else {
            return Ok(None);
        };
        if !matches!(self.locals[old], Type::Str | Type::Float)
            || self.declared_slots.contains_key(&old)
            || !self.assigned.contains(&old)
            || !self.local_functions.is_empty()
            || !self.named_generators.is_empty()
            || self.in_try_body
            || !self.graph.modules[self.module].is_program_source()
        {
            return Ok(None);
        }
        if old < first_store
            && (self.module_scope
                || self.block_depth != 1
                || !self
                    .direct_parameter_store(name, target.view(), assign.value(), |ty| ty.is_none()))
        {
            return Ok(None);
        }
        let mut value = self.with_call_highlighting(statement, |cx| cx.expr(assign.value()))?;
        if self.graph.session.assigned_none(self.module, target.view()) {
            value = self.coerce(value, self.types.optional(Type::Int), &target)?;
        }
        Ok(Some(self.replace_local(name, old, value.ty, value)))
    }

    /// Keep this initial fresh-storage subset to two fixed, alias-safe shapes:
    /// a builtin string conversion comprehension and a literal string join.
    fn simple_parameter_conversion(&self, name: &str, slot: usize, rhs: ast::Expr<'_>) -> bool {
        match rhs.classify() {
            ast::ExprKind::ListComp(comp) => {
                let Some([clause]) = comp.generators().as_array() else {
                    return false;
                };
                let (
                    ast::ExprKind::Name(input),
                    ast::ExprKind::Name(item),
                    ast::ExprKind::Call(call),
                ) = (
                    clause.iter().classify(),
                    clause.target().classify(),
                    comp.elt().classify(),
                )
                else {
                    return false;
                };
                input.id() == name
                    && item.id() != name
                    && !clause.is_async()
                    && clause.ifs().is_empty()
                    && self.unshadowed_builtin(call.func(), "str")
                    && call.arguments().keywords().is_empty()
                    && matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(value)]) if value.id() == item.id())
            }
            ast::ExprKind::Call(call) => {
                self.types.element(self.locals[slot]) == Some(Type::Str)
                    && matches!(call.func().classify(), ast::ExprKind::Attribute(attribute)
                        if attribute.attr().as_str() == "join" && attribute.value().is_string_literal_expr())
                    && call.arguments().keywords().is_empty()
                    && matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(value)]) if value.id() == name)
            }
            _ => false,
        }
    }

    /// A list RHS remains live across receiver and bound evaluation.
    /// reversed(list) captures the starting index early but reads the
    /// elements only when the store consumes the iterator.
    fn list_slice_store(
        &mut self,
        value: Expr,
        reverse: bool,
        receiver: Expr,
        slice: ast::ExprSlice<'_>,
        site: ast::Expr<'_>,
    ) -> Result<Statement, String> {
        if self.types.element(receiver.ty).is_none() {
            return Err(self.unsupported_builtin("slice assignment to a non-list", &site));
        }
        self.keep_module_list_layout(&receiver);
        self.keep_module_list_layout(&value);
        self.expect(receiver.ty, value.ty, &site)?;
        if let Some(owner) = self.inferred_storage(&receiver) {
            owner.empty.set(false);
        }
        let mut scope = calls::ArgumentScope::default();
        let source = scope.hold(self, value);
        let length = if reverse {
            pipelines::collection_length(source.clone())
        } else {
            Expr::absent(self.types.optional(Type::Int))
        };
        let mut args = vec![source, length, receiver];
        self.push_slice_bounds(&mut args, slice_bounds(slice))?;
        Ok(Statement::Expr(scope.finish(builtin(
            Type::None,
            Builtin::ListAssignSlice,
            args,
        ))))
    }

    /// A chain shares one RHS object and visits targets in source order. A later
    /// annotated target can supply the type of an otherwise empty literal.
    pub(super) fn assignment_statement(
        &mut self,
        targets: imre_ast::ExpressionSequence<'_>,
        rhs: ast::Expr<'_>,
        output: &mut Vec<Statement>,
    ) -> Result<bool, String> {
        if let Some([ast::ExprKind::Name(name)]) = targets
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
            && self.complex_source(rhs)
        {
            self.assign_complex(name, rhs, output)?;
            return Ok(true);
        }
        for target in targets.iter() {
            if let ast::ExprKind::Attribute(attribute) = target.classify()
                && matches!(attribute.attr().as_str(), "compile" | "MULTILINE" | "M")
                && self
                    .graph
                    .session
                    .is_stdlib_module(self.module, attribute.value(), "re")
                && match self.resolve(attribute.value()) {
                    Some(Binding::IntrinsicModule(crate::modules::IntrinsicModule::Re)) => true,
                    Some(Binding::Module(module)) => self.graph.modules[module].is_bundled("re"),
                    _ => false,
                }
            {
                return Err(self.unsupported_builtin("the mutable re module binding", &attribute));
            }
        }
        let fixed_field = match targets {
            items0
                if let Some([ast::ExprKind::Attribute(field)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                Some(field)
            }
            _ => None,
        };
        if let Some(attribute) = fixed_field
            && let Some(field) = self.mime_attribute(attribute, self.resolve(attribute.value()))
        {
            return self.assignment_statement(
                imre_ast::ExpressionSequence::Single(field.node()),
                rhs,
                output,
            );
        }
        if let Some(attribute) = fixed_field
            && attribute.attr().as_str() == "default_factory"
            && (matches!(rhs.classify(), ast::ExprKind::NoneLiteral(_))
                || self.unshadowed_builtin(rhs, "list")
                || self.unshadowed_builtin(rhs, "tuple"))
        {
            let receiver = self.expr(attribute.value())?;
            if self.types.is_default_sequence_dict(receiver.ty) {
                let enabled = !matches!(rhs.classify(), ast::ExprKind::NoneLiteral(_));
                let (_, value) = self.types.mapping(receiver.ty).unwrap();
                if enabled
                    && (self.types.var_tuple_element(value).is_some()
                        != self.unshadowed_builtin(rhs, "tuple"))
                {
                    return Err(error(
                        self.source,
                        &rhs,
                        "factory must match the defaultdict value type",
                    ));
                }
                output.push(Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::DefaultFactorySet { enabled }, vec![receiver]),
                }));
                return Ok(true);
            }
        }
        if let Some(attribute) = fixed_field
            && attribute.attr().as_str() == "converter"
            && let Some(Binding::Intrinsic(Intrinsic::ClockConverter(utc))) = self.resolve(rhs)
        {
            let receiver = self.expr(attribute.value())?;
            if receiver.ty == Type::LogFormatter {
                output.push(self.formatter_set(receiver, attribute, Expr::boolean(utc))?);
                return Ok(true);
            }
        }
        if let Some([target]) = targets.as_array() {
            if let ast::ExprKind::Subscript(subscript) = target.classify()
                && let ast::ExprKind::Slice(slice) = subscript.slice().classify()
                && let ast::ExprKind::Call(call) = rhs.classify()
                && self.unshadowed_builtin(call.func(), "reversed")
                && call.arguments().keywords().is_empty()
                && let Some([input]) = call.arguments().args().as_array()
            {
                let value = self.typed_expr(input)?;
                let receiver = self.expr(subscript.value())?;
                let receiver = self.mutation_receiver(receiver, &subscript)?;
                output.push(self.list_slice_store(value, true, receiver, slice, input)?);
                return Ok(true);
            }
            if let Some(elements) = pattern_elements(target) {
                let limit = (!elements
                    .iter()
                    .any(|element| matches!(element.classify(), ast::ExprKind::Starred(_))))
                .then_some(elements.len());
                let (value, row) = match self.mapped_unpack(rhs, limit, target)? {
                    Some((value, row)) => (value, Some(row)),
                    None => (self.unpacking_value(target, rhs)?, None),
                };
                bind_input(self, target, value, row, output)?;
                return Ok(true);
            }
            let local = target
                .as_name_expr()
                .filter(|_| !self.module_scope && self.block_depth == 1)
                .and_then(|name| Some((name.id(), *self.names.get(name.id())?)));
            // An incoming parameter may acquire a new local layout after
            // a checked conversion in the top-level function suite.
            let fresh_list = local.and_then(|(name, slot)| {
                if !self.sequence_copies.contains(&target.range())
                    || self.in_try_body
                    || !self.assigned.contains(&slot)
                    || !self.named_generators.is_empty()
                    || self
                        .local_functions
                        .values()
                        .any(|f| f.may_capture(slot, name))
                {
                    return None;
                }
                let layout = self.locals[slot];
                let item = self
                    .types
                    .sequence_union_element(layout)
                    .or_else(|| self.types.var_tuple_element(layout))
                    .or_else(|| self.types.element(layout))?;
                Some(self.types.list(item))
            });
            let converted_parameter = local.is_some_and(|(name, slot)| {
                if !self.graph.modules[self.module].is_python_source() {
                    return false;
                }
                if sequences::deque_copy(name, target, rhs, |function| self.resolve(function)) {
                    return self.named_generators.is_empty()
                        && !self
                            .local_functions
                            .values()
                            .any(|f| f.may_capture(slot, name))
                        && !self.in_try_body
                        && self.assigned.contains(&slot)
                        && self.direct_parameter_store(name, target, rhs, |ty| {
                            ty.and_then(ast::Expr::as_subscript_expr)
                                .is_some_and(|sub| {
                                    annotations::sequence_annotation(
                                        self.graph.resolve_type(self.module, sub.value()),
                                    )
                                })
                        });
                }
                self.local_functions.is_empty()
                    && matches!(self.locals[slot], Type::ListInt | Type::List(_))
                    && !self.declared_slots.contains_key(&slot)
                    && self.direct_parameter_store(name, target, rhs, |ty| ty.is_none())
                    && self.simple_parameter_conversion(name, slot, rhs)
                    && !narrowing::expression_assignments(rhs).contains(name)
            });
            let previous = local.filter(|(_, slot)| {
                self.local_functions.is_empty() && self.inferred_owners.contains(slot)
                    || converted_parameter
                    || fresh_list.is_some()
            });
            let mut context = self.target_expectation(target, Some(rhs));
            if matches!(context, Some((Type::Callable(_), None)))
                && let Some((_, slot)) = local
                && let Some(ValueSource::Function(prior)) = self.assigned.value_source(slot)
                && let Some(Binding::Definition(owner)) = self.resolve(rhs)
                && self
                    .functions
                    .get(&owner)
                    .is_some_and(|next| next.id != prior)
            {
                // A previous function in an unannotated slot does not declare
                // the next function's parameter types.
                context = None;
            }
            let scalar_item = context
                .filter(|(ty, _)| target.is_subscript_expr() && ty.builtin_scalar_name().is_some());
            let value = if let Some(list) = fresh_list {
                self.expr_expected(rhs, list)?
            } else if converted_parameter {
                // The previous storage must not constrain the new owner's layout.
                self.typed_expr(rhs)?
            } else if let Some((_, old)) = previous {
                // An empty literal still needs the old context. Other path or container
                // expressions can determine their own concrete result type.
                self.expr_expected_if(rhs, self.locals[old], Self::rebindable_owner)?
            } else if let Some((expected, _)) = scalar_item {
                // Keep the scalar operand. Its RHS can change which container receives the store.
                self.expr_expected_if(rhs, expected, |_, _| true)?
            } else if let Some(expected) = context {
                self.assignment_rhs(target, rhs, expected)?
            } else {
                self.typed_expr(rhs)?
            };
            let value = if context.is_none()
                && let Some(&item) = self.iteration_lists.get(&target.range())
                && let ast::ExprKind::Name(name) = target.classify()
                && !self.names.contains_key(name.id())
                && let ast::ExprKind::Call(list) = rhs.classify()
                && self.unshadowed_builtin(list.func(), "list")
                && self.types.element(value.ty) == Some(item)
            {
                // An unbounded slice owns the evaluated list and never pulls
                // the other arm's generator before the loop starts.
                Expr {
                    ty: self.types.cursor(item),
                    kind: ExprKind::Builtin(
                        Builtin::Islice,
                        vec![value, Expr::none(), Expr::none(), Expr::none()],
                    ),
                }
            } else {
                value
            };
            if self.ends_before_assignment(&value, targets)? {
                output.push(Statement::Expr(value));
                return Ok(false);
            }
            if let Some((name, old)) = previous
                && value.ty != self.locals[old]
            {
                statements::append_block(output, self.replace_local(name, old, value.ty, value));
                return Ok(true);
            }
            let value = if context.is_none()
                && let ast::ExprKind::Name(name) = target.classify()
                && !self.names.contains_key(name.id())
            {
                // A guard can refine an int read to Literal[n]. A fresh mutable
                // local copied from that read can receive any int on a different
                // edge. Preserve literal declarations and contextual targets.
                let value = if matches!(value.ty, Type::IntLiteral(_))
                    && let ast::ExprKind::Name(source) = rhs.classify()
                    && let Some(slot) = self.stored_name(source.id())
                    && self.locals[slot] == Type::Int
                {
                    literals::view(value, Type::Int)
                } else {
                    value
                };
                let value = self.consuming_lists.capture_split(target.range(), value);
                // Later statements still need the binding after this body lost its output.
                if value.ty == Type::Unrepresented
                    && matches!(value.kind, ExprKind::Builtin(Builtin::Unrepresented, _))
                    && self.discarded_function_body()
                {
                    self.assign(target, value, None)?;
                    return Ok(true);
                }
                value
            } else {
                value
            };
            let value_site = (target.is_attribute_expr()
                || scalar_item.is_some()
                || context.is_none() && target.is_subscript_expr())
            .then_some(rhs);
            self.store_value(target, value, value_site, Some(output))?;

            return Ok(true);
        }
        let context = targets.iter().find_map(|target| {
            self.target_expectation(target, Some(rhs))
                .map(|ty| (target, ty))
        });
        let value = if let Some((target, expected)) = context {
            assignments::unpromoted(self.assignment_rhs(target, rhs, expected)?)
        } else {
            let target = targets
                .iter()
                .find(|target| pattern_elements(*target).is_some())
                .unwrap_or(targets.at(0));
            self.unpacking_value(target, rhs)?
        };
        if self.ends_before_assignment(&value, targets)? {
            output.push(Statement::Expr(value));
            return Ok(false);
        }
        bind_assignment(self, targets, value, output)?;
        Ok(true)
    }

    pub(super) fn store_value(
        &mut self,
        target: ast::Expr<'_>,
        value: Expr,
        value_site: Option<ast::Expr<'_>>,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<(), String> {
        if target.is_name_expr() {
            self.assign(target, value, output)
        } else {
            self.store_place(target, value, value_site, output)
        }
    }

    /// Receivers and indices are checked after the RHS and preceding targets.
    fn store_place(
        &mut self,
        target: ast::Expr<'_>,
        value: Expr,
        value_site: Option<ast::Expr<'_>>,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<(), String> {
        let statement = 'place: {
            if let ast::ExprKind::Subscript(subscript) = target.classify() {
                if let Some(ty) = self.environ_item_type(subscript.value()) {
                    let bytes = ty == Type::Bytes;
                    let value = self.coerce(value, ty, &target)?;
                    let key = self.expr_expected(subscript.slice(), ty)?;
                    break 'place Statement::Expr(builtin(
                        Type::None,
                        Builtin::process(ir::ProcessOperation::EnvironSet { bytes }),
                        vec![value, key],
                    ));
                }
                let receiver = self.expr(subscript.value())?;
                self.keep_module_list_layout(&receiver);
                if receiver.ty == Type::CsvRow {
                    return Err(error(
                        self.source,
                        &subscript,
                        "csv.DictReader rows are read-only",
                    ));
                }
                if receiver.ty == Type::Unrepresented {
                    return Err(self.classified_error(
                        Kind::UnsupportedRepresentation,
                        &subscript,
                        "item assignment requires a concrete mutable container",
                    ));
                }
                if let Type::WeakKeyDict(id) = receiver.ty {
                    let key = self.weak_dictionary_key(subscript.slice())?;
                    if key.ty == Type::Int {
                        break 'place Statement::Expr(Self::weak_int_error(vec![
                            value, receiver, key,
                        ]));
                    }
                    let value = match self.types.weak_value(id) {
                        Some(ty)
                            if self.types.is_stream_handle(ty)
                                && self.types.is_stream_handle(value.ty) =>
                        {
                            self.coerce(value, ty, &target)?
                        }
                        _ => value,
                    };
                    if !(matches!(value.ty, Type::Int | Type::Class(_))
                        || self.types.is_stream_handle(value.ty)
                        || self.types.stream_wrapper(value.ty).is_some())
                        || self.types.is_value_struct(value.ty)
                        || !self.types.bind_weak_value(id, value.ty)
                    {
                        return Err(error(
                            self.source,
                            &target,
                            "expected one fixed record, stream or integer value type per weak dictionary",
                        ));
                    }
                    break 'place Statement::Expr(self.weak_operation(
                        receiver,
                        key,
                        Some(value),
                        Type::None,
                        &target,
                    )?);
                }
                if let Some((key, element)) = self.types.chainmap_entries(receiver.ty) {
                    let value = self.coerce(value, element, &target)?;
                    let key = self.expr_expected(subscript.slice(), key)?;
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(
                            Builtin::ChainMapSetItem,
                            vec![value, receiver, key],
                        ),
                    });
                }
                if let Type::Class(class) = receiver.ty
                    && self.classes.methods[class].contains_key("__setitem__")
                {
                    // Python evaluates the RHS, the receiver, then the index.
                    let mut scope = calls::ArgumentScope::default();
                    let value = scope.hold(self, value);
                    let receiver = scope.hold(self, receiver);
                    let key = self.expr(subscript.slice())?;
                    let key = scope.hold(self, key);
                    let assigned =
                        self.record_primitive(receiver, "__setitem__", &[key, value], &target)?;
                    break 'place Statement::Expr(scope.finish(assigned));
                }
                if matches!(receiver.ty, Type::Document(_)) {
                    if let ast::ExprKind::Slice(slice) = subscript.slice().classify() {
                        if slice.lower().is_some()
                            || slice.upper().is_some()
                            || slice.step().is_some()
                        {
                            return Err(error(
                                self.source,
                                &target,
                                "document list assignment requires a full slice",
                            ));
                        }
                        let value = if value.ty == documents::LIST {
                            self.document_list(value)
                        } else {
                            value
                        };
                        let value = self.coerce(value, self.types.list(documents::ANY), &target)?;
                        break 'place Statement::Expr(documents::op(
                            ir::DocumentOp::ReplaceItems,
                            Type::None,
                            vec![value, receiver],
                        ));
                    }
                    let value = self.coerce(value, documents::ANY, &target)?;
                    let key = self.expr_expected(subscript.slice(), Type::Str)?;
                    break 'place Statement::Expr(documents::op(
                        ir::DocumentOp::SetItem,
                        Type::None,
                        vec![value, receiver, key],
                    ));
                }
                if matches!(receiver.ty, Type::JsonObject | Type::JsonValue) {
                    self.require_writable_map(&receiver);
                    return Err(error(
                        self.source,
                        &subscript,
                        "cannot assign a field or item of a read-only document view. Construct a typed dict or list",
                    ));
                }
                let json_index =
                    if receiver.ty == Type::JsonRoot && !subscript.slice().is_slice_expr() {
                        let index = self.expr(subscript.slice())?;
                        if matches!(index.ty, Type::Str | Type::StrLiteral(_)) {
                            if !matches!(receiver.kind, ExprKind::Local(_)) {
                                return Err(error(self.source, &subscript, json::UPDATE_TARGET));
                            }
                            let key = self.coerce(index, Type::Str, &subscript.slice())?;
                            let value =
                                self.coerce(value, Type::JsonValue, &value_site.unwrap_or(target))?;
                            break 'place Statement::Expr(Expr {
                                ty: Type::None,
                                kind: ExprKind::Builtin(
                                    Builtin::JsonSetField(subscript.range()),
                                    vec![value, receiver, key],
                                ),
                            });
                        }
                        Some(index)
                    } else {
                        None
                    };
                let receiver = self.mutation_receiver(receiver, &subscript)?;
                if matches!(receiver.ty, Type::ListInt | Type::List(_))
                    && let ast::ExprKind::Slice(slice) = subscript.slice().classify()
                {
                    break 'place self.list_slice_store(
                        value,
                        false,
                        receiver,
                        slice,
                        value_site.unwrap_or(target),
                    )?;
                }
                let declaration = self.value_declaration(&receiver);
                let (key, element) = self
                    .types
                    .mapping(receiver.ty)
                    .or_else(|| {
                        self.types
                            .indexed_element(receiver.ty)
                            .map(|element| (Type::Int, element))
                    })
                    .ok_or_else(|| {
                        error(
                            self.source,
                            &target,
                            "indexed assignment requires a mutable typed list or dictionary",
                        )
                    })?;
                let site = value_site.unwrap_or(target);
                let owner = self.inferred_storage(&receiver);
                let value = if let Some(fields) = self.types.dictionary_fields(receiver.ty) {
                    let member = self.checked_dictionary_field(&fields, subscript.slice())?;
                    self.coerce(value, member, &site)?
                } else {
                    value
                };
                let value = self
                    .container_store(owner.as_deref(), false, value, element, &site)
                    .map_err(|error| error.expected_from(declaration, site.range()));
                // A direct RHS owns its error before the key. An unpacked value is placed after its key.
                if value_site.is_some()
                    && let Err(error) = value
                {
                    return Err(error);
                }
                let index = if let Some(index) = json_index {
                    self.coerce(index, Type::Int, &subscript.slice())?
                } else if matches!(receiver.ty, Type::Deque(_)) {
                    self.integer_index(subscript.slice())?
                } else if let Some(owner) = owner
                    && self.types.mapping(receiver.ty).is_some()
                {
                    self.inserted_operand(&owner, true, subscript.slice(), key)?
                } else {
                    self.expr_expected_from(subscript.slice(), key, declaration)?
                };
                if self.fill_target == Some(target.range()) {
                    // The checked index is the range induction variable. The
                    // private buffer already has capacity for every append.
                    Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::Append, vec![receiver, value?]),
                    })
                } else {
                    Statement::assign_item(receiver, index, value?)
                }
            } else if let ast::ExprKind::Attribute(attribute) = target.classify() {
                let binding = self.resolve(target);
                if binding == Some(Binding::Intrinsic(Intrinsic::PopenSelector)) {
                    let value = self.coerce(value, Type::ProcessSelectorClass, &target)?;
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(
                            Builtin::process(ir::ProcessOperation::SetSelector),
                            vec![value],
                        ),
                    });
                }
                if cache_paths::config(attribute, binding, || self.resolve(attribute.value()))
                    == Some(true)
                {
                    let value = self.coerce(value, self.types.optional(Type::Str), &target)?;
                    break 'place Statement::Expr(cache_paths::op(
                        ir::CachePathOperation::Set(true),
                        Type::None,
                        vec![value],
                    ));
                }
                if let Some(Binding::Intrinsic(Intrinsic::LogRecordFlag(mask))) = binding {
                    let value = self.coerce(value, Type::Bool, &target)?;
                    break 'place Statement::Expr(logging_records::op(
                        ir::LogRecordOperation::SetFlag,
                        Type::None,
                        vec![Expr::integer(mask), value],
                    ));
                }
                if binding == Some(Binding::Intrinsic(Intrinsic::BuiltinsLen)) {
                    let value = self.coerce(value, self.builtin_len().ty, &target)?;
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::BuiltinsSetLen, vec![value]),
                    });
                }
                if binding == Some(Binding::Intrinsic(Intrinsic::Stdout)) {
                    if !matches!(
                        self.types.payload(value.ty).unwrap_or(value.ty),
                        Type::TextIO | Type::TextWrapper | Type::StringIO | Type::None
                    ) {
                        return Err(error(
                            self.source,
                            &target,
                            "sys.stdout requires None or a native text stream",
                        ));
                    }
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::SysStdoutSet, vec![value]),
                    });
                }
                if binding == Some(Binding::Intrinsic(Intrinsic::BuiltinsLast)) {
                    if !sys::displayable(value.ty) {
                        return Err(error(
                            self.source,
                            &target,
                            "builtins._ requires a supported display value",
                        ));
                    }
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::BuiltinsSetLast, vec![value]),
                    });
                }
                if let Some(class) = self.class_reference(attribute.value())
                    && (self.implicit_documentation(class, attribute.attr().as_str())
                        || matches!(
                            self.classes.declarations.definitions[class]
                                .static_bindings
                                .get(attribute.attr().as_str()),
                            Some(crate::classes::ClassValue::Runtime { .. })
                        ))
                {
                    break 'place self.store_class_data(class, attribute, value)?;
                }
                let receiver = Self::weak_target(self.expr(attribute.value())?);
                if self.types.payload(receiver.ty).unwrap_or(receiver.ty) == Type::Unrepresented {
                    return Err(self.unsupported_builtin("attribute writes", &attribute));
                }
                if attribute.attr().as_str() == "__wrapped__"
                    && matches!(receiver.ty, Type::Callable(_))
                    && self.types.wrapped_link_type(value.ty)
                        == self.types.wrapped_link_type(receiver.ty)
                {
                    // Assignment evaluates the RHS before the receiver. The public link
                    // owns this reference independently of the invocation target or captures.
                    let mut scope = calls::ArgumentScope::default();
                    let value = scope.hold(self, value);
                    let store = self.attach_wrapped(receiver, value, [false, false], &attribute)?;
                    break 'place Statement::Expr(scope.finish(store));
                }
                if matches!(receiver.ty, Type::Callable(_))
                    && attribute.attr().as_str() == "__defaults__"
                {
                    return Err(self.unsupported_builtin("changing __defaults__", &attribute));
                }
                if receiver.ty == Type::SysImplementation
                    && attribute.attr().as_str() == "cache_tag"
                {
                    let value = self.coerce(value, self.types.optional(Type::Str), &target)?;
                    break 'place Statement::Expr(cache_paths::op(
                        ir::CachePathOperation::Set(false),
                        Type::None,
                        vec![value, receiver],
                    ));
                }
                if matches!(receiver.ty, Type::Popen(..) | Type::ActivePopen)
                    && attribute.attr().as_str() == "returncode"
                {
                    let value = self.coerce(value, self.types.optional(Type::Int), &target)?;
                    break 'place Statement::Expr(builtin(
                        Type::None,
                        Builtin::process(ir::ProcessOperation::PopenSetStatus),
                        vec![value, receiver],
                    ));
                }
                if matches!(receiver.ty, Type::Popen(..)) && attribute.attr().as_str() == "poll" {
                    let Some((params, returns)) = self.types.signature(value.ty) else {
                        return Err(error(
                            self.source,
                            &target,
                            "Popen.poll needs a zero-argument callable",
                        ));
                    };
                    if !params.is_empty()
                        || !(matches!(returns, Type::None | Type::Int)
                            || returns == self.types.optional(Type::Int))
                    {
                        return Err(error(
                            self.source,
                            &target,
                            "Popen.poll needs a zero-argument callable returning int or None",
                        ));
                    }
                    break 'place Statement::Expr(builtin(
                        Type::None,
                        Builtin::process(ir::ProcessOperation::PopenSetPoll {
                            returns_none: returns == Type::None,
                        }),
                        vec![value, receiver],
                    ));
                }
                if let Some(class) =
                    self.instance_data_target(receiver.ty, attribute.attr().as_str())
                {
                    break 'place self.store_instance_data(class, attribute, receiver, value)?;
                }
                // A nonempty display or typed local supplies the same item
                // constraint as append through a parameter. Keep the usual
                // ownership and conflicting-layout checks for every store.
                if self.types.has_reflected_functions()
                    && matches!(receiver.ty, Type::FunctionValue | Type::Callable(_))
                    && !typing::reserved_function_attribute(attribute.attr().as_str())
                    && let Type::List(_) = value.ty
                    && let Some(element) = self.types.element(value.ty)
                {
                    self.types
                        .suggest_function_list(attribute.attr().as_str(), element);
                }
                if let Some(ty) = self.function_list(receiver.ty, attribute.attr().as_str()) {
                    let value = self.coerce(value, ty, &target)?;
                    break 'place Statement::Expr(builtin(
                        Type::None,
                        Builtin::Typing(ir::TypingOperation::SetList),
                        vec![value, receiver, string(attribute.attr().as_str())],
                    ));
                }
                if self.types.has_reflected_functions()
                    && matches!(
                        receiver.ty,
                        Type::FunctionRef | Type::FunctionValue | Type::Callable(_)
                    )
                    && let Some(index) = typing::attribute_index(attribute.attr().as_str())
                {
                    let value = self.coerce(value, Type::Str, &target)?;
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(
                            Builtin::Typing(ir::TypingOperation::SetAttr(index)),
                            vec![value, receiver],
                        ),
                    });
                }
                if matches!(receiver.ty, Type::CodecWriterClass | Type::CodecWriter) {
                    let op = match (receiver.ty, attribute.attr().as_str()) {
                        (_, "encoding") => ir::WriterOperation::SetEncoding,
                        (Type::CodecWriter, "errors") => ir::WriterOperation::SetErrors,
                        _ => {
                            return Err(error(
                                self.source,
                                &target,
                                "unsupported stream writer assignment",
                            ));
                        }
                    };
                    let value = self.coerce(value, Type::Str, &target)?;
                    break 'place Statement::Expr(codecs::writer(
                        op,
                        Type::None,
                        vec![value, receiver],
                    ));
                }
                if receiver.ty == Type::LogManager && attribute.attr().as_str() == "disable" {
                    break 'place self.set_manager_disable(receiver, value, target)?;
                }
                if receiver.ty == Type::Logger
                    && let Some(op) = match attribute.attr().as_str() {
                        "disabled" => Some(ir::LogOperation::SetDisabled),
                        "propagate" => Some(ir::LogOperation::SetPropagate),
                        _ => None,
                    }
                {
                    let value = self.coerce(value, Type::Bool, &target)?;
                    // The RHS precedes evaluation of the assignment target.
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::Logging(op), vec![value, receiver]),
                    });
                }
                if receiver.ty == Type::LogFormatter {
                    break 'place self.formatter_set(receiver, attribute, value)?;
                }
                if let Type::CmpKey(frame, true) = receiver.ty
                    && attribute.attr().as_str() == "obj"
                {
                    let cell = self.cmp_field(receiver, frame, 1);
                    let value =
                        self.coerce(value, self.types.element(cell.ty).unwrap(), &target)?;
                    break 'place Statement::assign_item(cell, Expr::integer(0), value);
                }
                if let Type::SimpleNamespace(id) = receiver.ty {
                    let name = self.namespace_attr_name(attribute)?;
                    let item = self.types.mapping(Type::Dict(id)).unwrap().1;
                    let value = self.coerce(value, item, &target)?;
                    break 'place Statement::assign_item(
                        super::namespaces::backing(receiver, id),
                        name,
                        value,
                    );
                }
                if matches!(receiver.ty, Type::ModuleSpec(_))
                    && attribute.attr().as_str() == "has_location"
                {
                    break 'place self.set_module_spec_location(attribute, receiver, value)?;
                }
                if matches!(receiver.ty, Type::PythonAst(_))
                    && let Some(op) = super::python_ast::assignment(value.ty)
                {
                    let mut scope = super::calls::ArgumentScope::default();
                    let rhs = scope.hold(self, value);
                    break 'place Statement::Expr(scope.finish(super::python_ast::operation(
                        op,
                        Type::None,
                        vec![receiver, string(attribute.attr().as_str()), rhs],
                    )));
                }
                if receiver.ty == Type::LogRecord {
                    let value = self.check_record_value(value, &target)?;
                    break 'place Statement::Expr(logging_records::op(
                        ir::LogRecordOperation::Put,
                        Type::None,
                        vec![receiver, string(attribute.attr().as_str()), value],
                    ));
                }

                if attribute.attr().as_str() == "MIN_READ_SIZE" && receiver.ty == Type::BinaryIO {
                    let value = self.coerce(value, Type::Int, &target)?;
                    // Assignment evaluates the RHS before the receiver.
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::ZipMinReadSize, vec![value, receiver]),
                    });
                }
                if let Type::ChainMap(id) = receiver.ty
                    && attribute.attr().as_str() == "maps"
                {
                    let maps = self.coerce(value, self.types.list(Type::Dict(id)), &target)?;
                    break 'place Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::ChainMapSetMaps, vec![maps, receiver]),
                    });
                }
                if let Some(layouts) = self.types.exact_record_union(receiver.ty) {
                    break 'place self
                        .write_union_attribute(layouts, receiver, attribute, value)?;
                }
                if let Some(property) = self.writable_property(receiver.ty, attribute) {
                    break 'place self.set_property(property, attribute, receiver, value)?;
                }
                // The receiver of a plain field store can change during
                // evaluation of the RHS. Re-read and check it at the point
                // of the actual store, just as we do on attribute reads.
                // Keep descriptor dispatch on its existing path above.
                let receiver = if let Some(owner @ Type::Class(_)) = self.types.payload(receiver.ty)
                    && self.writable_property(owner, attribute).is_none()
                {
                    self.checked_record_receiver(receiver, attribute)
                } else {
                    receiver
                };
                if let Some(field) = self.setup_field(receiver.ty, attribute.attr().as_str()) {
                    break 'place self.store_setup_field(receiver, value, attribute, field)?;
                }
                self.infer_late_attribute(receiver.ty, attribute, value.ty)?;
                if let Type::Class(id) = receiver.ty
                    && let class = &self.classes.declarations.definitions[id]
                    && self.classes.declarations.has_empty_slots(id)
                    && !self.classes.has_concrete_subclasses(id)
                    && !class
                        .fields
                        .iter()
                        .any(|f| f.name == attribute.attr().as_str())
                    && !class
                        .static_bindings
                        .contains_key(attribute.attr().as_str())
                    && !self.classes.methods[id].contains_key(attribute.attr().as_str())
                {
                    let message = format!(
                        "'{}' object has no attribute '{}' and no __dict__ for setting new attributes",
                        class.name,
                        attribute.attr()
                    );
                    break 'place Statement::Scope {
                        body: vec![
                            Statement::Expr(value),
                            Statement::Expr(receiver),
                            Statement::raise(Expr {
                                ty: Type::Exception,
                                kind: ExprKind::Exception {
                                    kind: exception_kind("AttributeError").unwrap(),
                                    message: Some(Box::new(string(message))),
                                },
                            }),
                        ],
                        clear: vec![],
                    };
                }
                let mock_effect = self.native_mock_instance(receiver.ty)
                    && attribute.attr().as_str() == "side_effect";
                let (receiver, field, mut ty) = self.writable_field_value(attribute, receiver)?;
                if let Type::Class(class) = receiver.ty {
                    ty = self.field_store_type(class, field, attribute, value.ty)?;
                }
                let value = self.coerce(value, ty, &target).map_err(|error| {
                    if mock_effect {
                        self.unsupported_builtin("unittest.mock side effect assignment", &attribute)
                    } else {
                        error
                    }
                })?;
                if let Type::Class(class) = receiver.ty
                    && self.classes.widened_record_fields.contains(&(class, field))
                    && self.native_type_proof(&value, ty)
                    && let Some(site) = value_site
                    && let Some(source) = self.classes.declarations.definitions[class]
                        .fields
                        .get(field)
                    && let crate::classes::FieldType::Annotation(annotation) = &source.ty
                {
                    let declaration = TypeDeclaration {
                        module: source.module,
                        annotation: annotation.range(),
                    };
                    self.checked_native_operand(target.range(), declaration);
                    self.checked_native_operand(site.range(), declaration);
                }
                Statement::set_field(receiver, field, value)
            } else {
                return Err(error(self.source, &target, "unsupported assignment target"));
            }
        };
        if let Some(output) = output {
            output.push(statement);
        }
        Ok(())
    }

    /// Literal context is discovered before any target binding is published.
    /// Optional promotions belong to stores rather than the shared RHS object.
    /// Project a two-field positional exception argument, optionally
    /// through a constant two-element window. Keep both values boxed.
    /// The length and both fields must be checked before either store.
    fn exception_pair(&mut self, value: ast::Expr<'_>) -> Result<Option<Expr>, String> {
        fn natural(node: ast::Expr<'_>) -> Option<i64> {
            let ast::Number::Int(n) = &node.as_number_literal_expr()?.value() else {
                return None;
            };
            n.as_i64().filter(|&v| v >= 0)
        }
        let Some(outer) = value.as_subscript_expr() else {
            return Ok(None);
        };
        let (source, offset) = if let Some(slice) = outer.slice().as_slice_expr() {
            let (Some(start), Some(stop)) = (
                slice.lower().and_then(natural),
                slice.upper().and_then(natural),
            ) else {
                return Ok(None);
            };
            if slice.step().is_some() || start.checked_add(2) != Some(stop) {
                return Ok(None);
            }
            (outer.value(), Some(start))
        } else {
            (value, None)
        };
        let Some(index) = source.as_subscript_expr() else {
            return Ok(None);
        };
        let Some(attr) = index.value().as_attribute_expr() else {
            return Ok(None);
        };
        if attr.attr().as_str() != "args"
            || natural(index.slice()).is_none()
            || !attr
                .value()
                .as_name_expr()
                .and_then(|n| self.stored_name(n.id()))
                .is_some_and(|slot| self.locals[slot] == Type::Exception)
        {
            return Ok(None);
        }
        let field = self.expr(source)?;
        self.expect(Type::ObjectValue, field.ty, &source)?;
        let saved = self.hidden(Type::ObjectValue);
        let start = offset.unwrap_or(0);
        let checked = builtin(
            Type::ObjectValue,
            Builtin::ExceptionUnpackSource(offset),
            vec![field],
        );
        let body = vec![Statement::Assign(saved, checked)];
        let values = [start, start + 1]
            .into_iter()
            .map(|i| {
                builtin(
                    Type::ObjectValue,
                    Builtin::ExceptionFieldIndex,
                    vec![self.local(saved), Expr::integer(i)],
                )
            })
            .collect();
        let ty = self.types.tuple(vec![Type::ObjectValue; 2]);
        Ok(Some(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Tuple(values),
                }),
                clear: vec![saved],
            },
        }))
    }

    /// Only a destructuring assignment may adapt the fields of an already
    /// constructed tuple this way. Its identity cannot escape. Capture
    /// each selected source once, before any destination is evaluated.
    fn optional_tuple_arm(
        &mut self,
        source: ast::Expr<'_>,
        targets: &[Type],
        layout: Type,
    ) -> Result<Expr, String> {
        let tuple = self.expr(source)?;
        if tuple.ty == layout || !self.types.is_plain_tuple(tuple.ty) {
            return Ok(tuple);
        }
        let fields = self.types.fields(tuple.ty).unwrap();
        if fields.len() != targets.len()
            || !fields.iter().zip(targets).all(|(&item, &target)| {
                item == target
                    || self
                        .types
                        .payload(target)
                        .is_some_and(|payload| item == payload || item == Type::None)
            })
        {
            return Ok(tuple);
        }
        let mut scope = calls::ArgumentScope::default();
        let owner = scope.hold(self, tuple);
        let mut items = Vec::with_capacity(fields.len());
        for (index, ty) in fields.into_iter().enumerate() {
            let item = Expr {
                ty,
                kind: ExprKind::Field(Box::new(owner.clone()), index),
            };
            items.push(self.coerce(item, targets[index], &source)?);
        }
        Ok(scope.finish(Expr {
            ty: layout,
            kind: ExprKind::Tuple(items),
        }))
    }

    fn unpacking_value(
        &mut self,
        target: ast::Expr<'_>,
        value: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if let Some(targets) = pattern_elements(target) {
            let star = targets
                .iter()
                .position(|target| matches!(target.classify(), ast::ExprKind::Starred(_)));
            if matches!(
                targets
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())),
                Some([ast::ExprKind::Name(_), ast::ExprKind::Name(_)])
            ) && let Some(pair) = self.exception_pair(value)?
            {
                return Ok(pair);
            }
            if star.is_none()
                && let ast::ExprKind::If(choice) = value.classify()
                && let Some(fields) = targets
                    .iter()
                    .map(|dest| self.target_context(dest, None))
                    .collect::<Option<Vec<_>>>()
                && fields.iter().any(|&ty| self.types.payload(ty).is_some())
            {
                let layout = self.types.tuple(fields.clone());
                return self.conditional_with(choice, false, |checker, arm| {
                    checker.optional_tuple_arm(arm, &fields, layout)
                });
            }
            let fixed = targets.len() - usize::from(star.is_some());
            let literal = match value.classify() {
                ast::ExprKind::Tuple(tuple) => Some((&tuple.elts(), false)),
                ast::ExprKind::List(list)
                    if targets
                        .iter()
                        .any(|target| pattern_elements(target).is_some()) =>
                {
                    Some((&list.elts(), true))
                }
                _ => None,
            };
            if let Some((elements, is_list)) = literal
                && !elements
                    .iter()
                    .any(|value| matches!(value.classify(), ast::ExprKind::Starred(_)))
                && (elements.len() == fixed || star.is_some() && elements.len() >= fixed)
            {
                let mut values = Vec::with_capacity(elements.len());
                for (index, value) in elements.iter().enumerate() {
                    let target_index = star.map_or(Some(index), |star| {
                        let suffix = targets.len() - star - 1;
                        if index < star {
                            Some(index)
                        } else if index >= elements.len() - suffix {
                            Some(targets.len() - (elements.len() - index))
                        } else {
                            None
                        }
                    });
                    values.push(if let Some(index) = target_index {
                        self.unpacking_value(targets.at(index), value)?
                    } else if let ast::ExprKind::Starred(starred) =
                        targets.at(star.unwrap()).classify()
                        && let Some(context) = self.target_context(starred.value(), None)
                        && let Some(element) = self
                            .types
                            .element(self.types.payload(context).unwrap_or(context))
                    {
                        assignments::unpromoted(self.expr_expected(value, element)?)
                    } else {
                        self.expr(value)?
                    });
                }
                if is_list {
                    let mut element = values[0].ty;
                    for item in &values {
                        element = self.types.join(element, item.ty).ok_or_else(|| {
                            error(
                                self.source,
                                &value,
                                "list unpacking requires one concrete element type",
                            )
                        })?;
                    }
                    let values = values
                        .into_iter()
                        .map(|item| self.coerce(item, element, &value))
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    return Ok(Expr {
                        ty: self.types.list(element),
                        kind: ExprKind::List(values),
                    });
                }
                return Ok(Expr {
                    ty: self
                        .types
                        .tuple(values.iter().map(|value| value.ty).collect()),
                    kind: ExprKind::Tuple(values),
                });
            }
            if let ast::ExprKind::List(list) = value.classify() {
                let context = targets
                    .iter()
                    .filter_map(|target| match target.classify() {
                        ast::ExprKind::Starred(starred) => {
                            let context = self.target_context(starred.value(), None)?;
                            self.types
                                .element(self.types.payload(context).unwrap_or(context))
                        }
                        _ => self.target_context(target, None),
                    })
                    .reduce(|left, right| {
                        // Every destination must accept the shared element
                        // layout, so nullable targets cannot widen exact ones.
                        if self.types.join(left, right) == Some(left) {
                            right
                        } else {
                            left
                        }
                    });
                if let Some(element) = context {
                    if !list
                        .elts()
                        .iter()
                        .any(|value| matches!(value.classify(), ast::ExprKind::Starred(_)))
                    {
                        let values = list
                            .elts()
                            .iter()
                            .map(|value| {
                                self.expr_expected(value, element)
                                    .map(assignments::unpromoted)
                            })
                            .collect::<std::result::Result<Vec<_>, _>>()?;
                        let mut actual = values.first().map_or(element, |value| value.ty);
                        for value in &values {
                            actual = self.types.join(actual, value.ty).ok_or_else(|| {
                                error(
                                    self.source,
                                    &list,
                                    "list unpacking requires one concrete element type",
                                )
                            })?;
                        }
                        let values = values
                            .into_iter()
                            .map(|value| self.coerce(value, actual, &list))
                            .collect::<std::result::Result<Vec<_>, _>>()?;
                        return Ok(Expr {
                            ty: self.types.list(actual),
                            kind: ExprKind::List(values),
                        });
                    }
                    return self.expr_expected(value, self.types.list(element));
                }
            }
        }
        if let Some(expected) = self.target_expectation(target, Some(value)) {
            return self
                .assignment_rhs(target, value, expected)
                .map(assignments::unpromoted);
        }
        self.expr(value)
    }
}

impl PatternBinder for Checker<'_> {
    type Error = Failure<String>;

    fn pattern_hidden(&mut self, ty: Type) -> usize {
        self.hidden(ty)
    }
    fn pattern_capture(&mut self, value: &Expr) -> usize {
        let slot = self.hidden(value.ty);
        if self.types.is_display_container(value.ty) {
            let source = self
                .value_source(value)
                .or_else(|| ValueSource::allocation(value));
            self.assigned.set_value_source(slot, source);
        }
        slot
    }
    fn pattern_local(&self, slot: usize) -> Expr {
        self.local(slot)
    }
    fn pattern_store(
        &mut self,
        target: ast::Expr<'_>,
        value: Expr,
        output: &mut Vec<Statement>,
    ) -> StdResult<(), Self::Error> {
        self.store_value(target, value, None, Some(output))
    }
    fn multiple_stars(&self, target: ast::Expr<'_>) -> Self::Error {
        error(
            self.source,
            &target,
            "an unpacking target may contain only one starred target",
        )
    }

    fn pattern_snapshot(
        &mut self,
        target: ast::Expr<'_>,
        targets: ast::NodeList<'_, ast::kind::Expr>,
        star: Option<usize>,
        mut value: Expr,
        row: Option<Row>,
    ) -> StdResult<PatternSnapshot, Self::Error> {
        let fixed = targets.len() - usize::from(star.is_some());
        let fields = self.types.fields(value.ty);
        // Only homogeneous variable tuples have one field contract. A
        // heterogeneous display with dynamic spreads still needs refinement.
        let tuple = self.types.var_tuple_element(value.ty);
        let element = self.types.element(value.ty).or(tuple).or(match value.ty {
            Type::Str => Some(Type::Str),
            Type::Bytes => Some(Type::Int),
            _ => None,
        });
        if fields.is_none() && element.is_none() {
            return Err(error(
                self.source,
                &target,
                "unpacking requires a fixed or homogeneous tuple, list, string, or bytes value",
            ));
        }
        if let Some(fields) = &fields
            && (fields.len() < fixed || star.is_none() && fields.len() != fixed)
        {
            return Err(error(
                self.source,
                &target,
                "unpacking target has the wrong number of fields",
            ));
        }
        // A Python cursor yields a handle even when its element contract is a tuple.
        // Unpack that handle once, then check each target with its declared field type.

        // A tuple display already evaluates these operands in snapshot order.
        if star.is_none()
            && row.is_none()
            && matches!(value.ty, Type::Tuple(_))
            && let ExprKind::Tuple(items) = value.kind
        {
            return Ok(PatternSnapshot::from_items(self, items));
        }
        let domains = if row.is_none() && star.is_none() {
            self.split_domains(&value, fixed)
        } else {
            None
        };
        // A successful builtin split returns at most maxsplit + 1 fields.
        let split_fits = row.is_none()
            && value
                .split_operands()
                .and_then(|(_, [_, _, limit])| limit.tagged_integer_literal())
                .and_then(|limit| usize::try_from(limit).ok())
                .is_some_and(|limit| limit < fixed);
        let list = matches!(value.ty, Type::ListInt | Type::List(_))
            && !matches!(row, Some(Row::Mapped | Row::MappedSplit));
        let window = if list && row.is_none() && star.is_none() && !self.graph.plain_native {
            take_fixed_slice(&mut value, fixed)
        } else {
            None
        };
        let start = window.unwrap_or(0);
        let unpack_guards = |checker: &mut Self, body: &mut Vec<Statement>, length: usize| {
            let origin = checker.fixed_origin(target.range(), None);
            let length = checker.local(length);
            let with_length = |prefix: String| {
                concat(
                    concat(
                        string(format!("{prefix}, got ")),
                        builtin(
                            Type::Str,
                            Builtin::Str(None),
                            vec![available_from(length.clone(), start)],
                        ),
                    ),
                    string(")"),
                )
            };
            if fixed != 0 {
                let expected = if star.is_some() {
                    format!("at least {fixed}")
                } else {
                    fixed.to_string()
                };
                let message =
                    with_length(format!("not enough values to unpack (expected {expected}"));
                body.push(Statement::If(
                    comparison(
                        length.clone(),
                        Compare::Less,
                        Expr::integer(start + fixed as i64),
                    ),
                    vec![unpack_error(message, origin.clone())],
                    Vec::new(),
                ));
            }
            if star.is_none() && !split_fits && window.is_none() {
                let prefix = format!("too many values to unpack (expected {fixed}");
                let message = if list || tuple.is_some() {
                    with_length(prefix)
                } else {
                    string(format!("{prefix})"))
                };
                body.push(Statement::If(
                    comparison(length.clone(), Compare::Greater, Expr::integer(fixed)),
                    vec![unpack_error(message, origin)],
                    Vec::new(),
                ));
            }
        };
        // A private conversion cannot escape this fixed unpack. A mapped
        // split consumes at most one surplus element. An eager list must
        // convert every field. Both use the original ordered target stores.
        if star.is_none()
            && window.is_none()
            && (1..=8).contains(&fixed)
            && matches!(
                (&row, &value.kind),
                (None, ExprKind::Builtin(Builtin::SplitIntList { .. }, _))
                    | (Some(Row::MappedSplit), ExprKind::Builtin(Builtin::Split, _))
            )
        {
            let length = self.hidden(Type::Int);
            let items: Vec<_> = (0..fixed).map(|_| self.hidden(Type::Int)).collect();
            let mut clear = vec![length];
            clear.extend_from_slice(&items);
            let mut body = vec![Statement::UnpackSplitInts {
                input: value,
                mapped_origin: matches!(row, Some(Row::MappedSplit))
                    .then(|| Box::new(self.fixed_origin(target.range(), None))),
                length,
                items,
            }];
            unpack_guards(self, &mut body, length);
            return Ok(PatternSnapshot { body, clear });
        }
        let mut body = Vec::new();
        let mut clear = Vec::new();
        let mapped_split = matches!(row, Some(Row::MappedSplit));
        let captured = if let Some(Row::Projected(captured)) = row {
            clear.push(captured);
            captured
        } else if window.is_some()
            && let ExprKind::Local(slot) = value.kind
        {
            // Only length and exact list reads precede the snapshot. Leave
            // these visible to split-field analysis and never clear the user's slot.
            slot
        } else {
            let captured = self.hidden(value.ty);
            body.push(Statement::Assign(captured, consume_row(value, row)));
            clear.push(captured);
            captured
        };
        if fields.is_none() && (fixed != 0 || star.is_none()) {
            let length = self.hidden(Type::Int);
            clear.push(length);
            body.push(Statement::Assign(
                length,
                builtin(Type::Int, Builtin::Len, vec![self.local(captured)]),
            ));
            if mapped_split {
                let mut snapshot = PatternSnapshot { body, clear };
                let origin = self.fixed_origin(target.range(), None);
                snapshot.pull_split_ints(self, captured, length, fixed, origin);
                unpack_guards(self, &mut snapshot.body, length);
                return Ok(snapshot);
            }
            unpack_guards(self, &mut body, length);
        }
        let mut snapshot = PatternSnapshot { body, clear };
        for (index, target) in targets.iter().enumerate() {
            let item = if let ast::ExprKind::Starred(starred) = target.classify() {
                let suffix = targets.len() - index - 1;
                if let Some(fields) = &fields {
                    self.tuple_rest(self.local(captured), fields, index, suffix, starred.value())?
                } else {
                    self.sequence_rest(
                        self.local(captured),
                        element.unwrap(),
                        index,
                        suffix,
                        starred.value(),
                    )?
                }
            } else if let Some(fields) = &fields {
                let position = if star.is_some_and(|star| index > star) {
                    fields.len() - (targets.len() - index)
                } else {
                    index
                };
                Expr {
                    ty: fields[position],
                    kind: ExprKind::Field(Box::new(self.local(captured)), position),
                }
            } else {
                let position = if star.is_some_and(|star| index > star) {
                    -(targets.len() as i64 - index as i64)
                } else {
                    start + index as i64
                };
                let kind = match self.locals[captured] {
                    Type::VarTuple(_) => Builtin::TupleIndex,
                    Type::Str => Builtin::StringGet,
                    Type::Bytes => Builtin::BytesGet,
                    _ => Builtin::ListGet(None),
                };
                builtin(
                    element.unwrap(),
                    kind,
                    vec![self.local(captured), Expr::integer(position)],
                )
            };
            snapshot.capture(self, item);
            if let Some(domains) = &domains {
                let slot = *snapshot.clear.last().unwrap();
                self.assigned
                    .set_value_source(slot, Some(ValueSource::LiteralStrings(domains[index])));
            }
        }
        Ok(snapshot)
    }
}

impl Checker<'_> {
    /// A tuple remainder has one concrete element layout, including optional
    /// promotion. Empty remainders inherit a declared destination list type.
    fn tuple_rest(
        &mut self,
        value: Expr,
        fields: &[Type],
        start: usize,
        suffix: usize,
        target: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let remaining = &fields[start..fields.len() - suffix];
        let context = self
            .target_context(target, None)
            .and_then(|ty| self.types.element(self.types.payload(ty).unwrap_or(ty)));
        let mut element = context.or(remaining.first().copied()).unwrap_or(Type::Int);
        if context.is_none() {
            for &ty in remaining {
                element = self.types.join(element, ty).ok_or_else(|| {
                    error(
                        self.source,
                        &target,
                        "starred unpacking requires one concrete remainder element type",
                    )
                })?;
            }
        }
        let values = remaining
            .iter()
            .enumerate()
            .map(|(offset, &ty)| {
                self.coerce(
                    Expr {
                        ty,
                        kind: ExprKind::Field(Box::new(value.clone()), start + offset),
                    },
                    element,
                    &target,
                )
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Expr {
            ty: self.types.list(element),
            kind: ExprKind::List(values),
        })
    }

    /// List slicing supplies a fresh shallow remainder. Other sequence types
    /// and optional promotions copy through the shared linear iteration lowering.
    fn sequence_rest(
        &mut self,
        value: Expr,
        element: Type,
        start: usize,
        suffix: usize,
        target: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let expected = self
            .target_context(target, None)
            .and_then(|ty| self.types.element(self.types.payload(ty).unwrap_or(ty)))
            .unwrap_or(element);
        // The tuple is already held in the pattern's snapshot. Its immutable
        // bounds were checked before any store. Copy only the middle into
        // the fresh Python list required by a starred target.
        if matches!(value.ty, Type::VarTuple(_)) {
            let list = self.types.list(expected);
            let result = self.hidden(list);
            let index = self.hidden(Type::Int);
            let limit = self.hidden(Type::Int);
            let stop = pipelines::binary(
                Binary::Subtract,
                pipelines::collection_length(value.clone()),
                Expr::integer(suffix as i64),
            );
            let item = pipelines::indexed_item(value, self.local(index), element, false);
            let item = self.coerce(item, expected, &target)?;
            let body = vec![
                Statement::Assign(
                    result,
                    Expr {
                        ty: list,
                        kind: ExprKind::List(Vec::new()),
                    },
                ),
                Statement::Assign(index, Expr::integer(start as i64)),
                Statement::Assign(limit, stop),
                Statement::While(
                    comparison(self.local(index), Compare::Less, self.local(limit)),
                    vec![
                        Statement::Expr(builtin(
                            Type::None,
                            Builtin::Append,
                            vec![self.local(result), item],
                        )),
                        Statement::Assign(
                            index,
                            pipelines::binary(Binary::Add, self.local(index), Expr::integer(1)),
                        ),
                    ],
                    Vec::new(),
                ),
            ];
            return Ok(Expr {
                ty: list,
                kind: ExprKind::Scope {
                    body,
                    value: Box::new(self.local(result)),
                    clear: vec![limit, index, result],
                },
            });
        }
        let bound = |value: Option<i64>| Expr {
            ty: self.types.optional(Type::Int),
            kind: match value {
                Some(value) => ExprKind::Present(Box::new(Expr::integer(value))),
                None => ExprKind::Absent(Box::new(Expr::none())),
            },
        };
        let slice = builtin(
            value.ty,
            Builtin::Slice,
            vec![
                value,
                bound(Some(start as i64)),
                bound((suffix > 0).then_some(-(suffix as i64))),
                bound(None),
            ],
        );
        if self.types.element(slice.ty) == Some(expected) {
            return Ok(slice);
        }
        let list = self.types.list(expected);
        let result = self.hidden(list);
        let name = format!("@unpacking{}", self.locals.len());
        let mut builder = ast::Builder::for_rewrite();
        let id = syntax::name(&mut builder, target.range(), &name, ast::ExprContext::Store);
        let item_target = builder.finish_tree(id);
        let input = Iteration::Container {
            iterable: slice,
            items: false,
        };
        let (iteration, _) = self.lower_iteration_after(
            (item_target.root(), None),
            input,
            Default::default(),
            Vec::new(),
            None,
            |checker, body| {
                let item = checker.local(checker.names[&name]);
                let item = checker.coerce(item, expected, &target)?;
                body.push(Statement::Expr(builtin(
                    Type::None,
                    Builtin::Append,
                    vec![checker.local(result), item],
                )));
                Ok(true)
            },
        )?;
        let item = self.names.remove(&name).unwrap();
        let mut body = vec![Statement::Assign(
            result,
            Expr {
                ty: list,
                kind: ExprKind::List(Vec::new()),
            },
        )];
        body.extend(iteration);
        Ok(Expr {
            ty: list,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(result)),
                clear: vec![result, item],
            },
        })
    }
}

impl Checker<'_> {
    /// A fixed tuple's result shape is known for constant slice bounds. Capture
    /// the receiver once, even when the selected fields are empty or out of order.
    pub(super) fn fixed_tuple_slice(
        &mut self,
        receiver: Expr,
        fields: &[Type],
        slice: ast::ExprSlice<'_>,
    ) -> Result<Expr, String> {
        let bound = |expr: ast::Expr<'_>| -> Result<i64, String> {
            let (value, negative) = match expr.classify() {
                ast::ExprKind::UnaryOp(op) if op.op() == ast::UnaryOp::USub => (op.operand(), true),
                value => (value.view(), false),
            };
            if let ast::ExprKind::NumberLiteral(n) = value.classify()
                && let ast::Number::Int(i) = &n.value()
            {
                let i = i.as_i64().unwrap_or(i64::MAX);
                return Ok(if negative { -i } else { i });
            }
            Err(error(
                self.source,
                &expr,
                "fixed tuple slice bounds must be integer literals",
            ))
        };
        let step = slice.step().map(bound).transpose()?.unwrap_or(1);
        if step == 0 {
            let ty = self.types.tuple(vec![]);
            return Ok(Expr {
                ty,
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(receiver)],
                    clear: vec![],
                    value: Box::new(Expr {
                        ty,
                        kind: ExprKind::Builtin(
                            Builtin::RaiseException,
                            vec![Expr {
                                ty: Type::Exception,
                                kind: ExprKind::Exception {
                                    kind: exception_kind("ValueError").unwrap(),
                                    message: Some(Box::new(string("slice step cannot be zero"))),
                                },
                            }],
                        ),
                    }),
                },
            });
        }
        let len = fields.len() as i64;
        let (lo, hi) = if step > 0 { (0, len) } else { (-1, len - 1) };
        let normalized = |value: i64| (if value < 0 { value + len } else { value }).clamp(lo, hi);
        let mut i = slice
            .lower()
            .map(bound)
            .transpose()?
            .map(normalized)
            .unwrap_or(if step > 0 { lo } else { hi });
        let stop = slice
            .upper()
            .map(bound)
            .transpose()?
            .map(normalized)
            .unwrap_or(if step > 0 { hi } else { lo });
        // CPython returns an exact tuple itself for a full unit-stride slice.
        // A struct sequence or namedtuple instead yields a fresh plain tuple.
        if step == 1 && i == 0 && stop == len && self.types.tuple_origin(receiver.ty).is_none() {
            return Ok(receiver);
        }
        let slot = self.hidden(receiver.ty);
        let mut items = Vec::new();
        while if step > 0 { i < stop } else { i > stop } {
            items.push(Expr {
                ty: fields[i as usize],
                kind: ExprKind::Field(Box::new(self.local(slot)), i as usize),
            });
            i = i.saturating_add(step);
        }
        let ty = self.types.tuple(items.iter().map(|item| item.ty).collect());
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, receiver)],
                clear: vec![slot],
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Tuple(items),
                }),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::CompileOptions;

    #[test]
    fn conversion_of_fresh_text_retains_the_assignment_line_without_carets() {
        let source = "def convert(line: str) -> int:\n    a, b = line.split('|')\n    a = int(a)\n    return a\n";
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(source, &options).unwrap();
            assert!(llvm.lines().any(|line| {
                line.contains("call ptr @imre_exception_at_frame(ptr null")
                    && line.ends_with("i32 3, i32 0, i32 0, i32 0)")
            }));
        }
    }

    #[test]
    fn mapped_whitespace_fields_borrow_the_prefix_and_one_extra() {
        let source = "def parse(line: str) -> int:\n    a, b, c = map(int, line.split())\n    return a + b + c\n";
        let llvm = crate::compile(source, &CompileOptions::default()).unwrap();
        // One bounded parser now owns both the prefix and the surplus probe.
        // Only three slots can be published, even on the four-field path.
        let calls: Vec<_> = llvm
            .lines()
            .filter(|line| line.contains("call i64 @imre_str_unpack_mapped_ints("))
            .collect();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].contains(", i64 3)"), "{}", calls[0]);
        assert!(!llvm.contains("call ptr @imre_str_split_whitespace("));
        assert!(!llvm.contains("call i64 @imre_str_unpack_ints("));
    }

    #[test]
    fn fixed_list_unpack_exposes_split_fields_without_a_slice() {
        let source = "def row(line: str) -> str:\n    fields = line.split('|')\n    a, b = fields[0:2]\n    return a + b + fields[2]\n";
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(source, &options).unwrap();
            // Both lowering modes report the error at the unpack target.
            assert!(llvm.lines().any(|line| {
                line.contains("call ptr @imre_exception_at_frame(")
                    && line.ends_with("i32 3, i32 4, i32 4, i32 8)")
            }));
            assert_eq!(llvm.contains("call ptr @imre_seq_slice("), plain_native);
            assert_eq!(
                llvm.contains("call void @imre_str_field_spans("),
                !plain_native
            );
        }
    }

    #[test]
    fn unpack_elides_only_an_immediate_literal_window_of_matching_width() {
        for (assignment, elide) in [
            ("a, b = xs[:2]", true),
            ("a, b = xs[3:5:1]", true),
            ("a, b = xs[:3]", false),
            ("a, b = xs[-2:]", false),
            ("a, b = xs[:2:0]", false),
            ("a, b = xs[:4:2]", false),
            ("a, b = xs[:n]", false),
            ("a, *b = xs[:2]", false),
            ("copy = a, b = xs[:2]", false),
        ] {
            let source = format!(
                "def unpack(xs: list[int], n: int) -> None:\n    {assignment}\n    print(a, b)\n"
            );
            let llvm = crate::compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_list_slice("),
                !elide,
                "{assignment}"
            );
        }
    }

    #[test]
    fn nested_json_assignment_names_the_read_only_view_and_the_store() {
        let source = "import json\ndef write(doc):\n    doc['child']['key'] = doc['value']\nwrite(json.loads('{}'))\n";
        let error = crate::check(source).unwrap_err();
        assert!(
            error.contains("cannot assign a field or item of a read-only document view"),
            "{error}"
        );
    }

    #[test]
    fn rebinding_an_inferred_global_reports_the_type_of_the_rhs() {
        let source = r#"output_name = None
def configure():
    global output_name
    output_name = "release.txt"
configure()
print(output_name)"#;
        let error = crate::check(source).unwrap_err();
        assert!(
            error.contains("4:19: Imre: expected None, got str")
                && error.contains("Annotate \"output_name\" at its definition"),
            "{error}"
        );
        let annotated = source.replace("output_name = None", "output_name: str | None = None");
        crate::check(&annotated).unwrap();
    }

    #[test]
    fn annotated_list_parameter_keeps_its_element_contract() {
        let source = r#"def render(values: list[float]):
    values = [str(value) for value in values]
    return values
print(render([1.5, 2.5]))
"#;
        let error = crate::compile(source, &CompileOptions::default()).unwrap_err();
        assert!(error.contains("expected float, got str"), "{error}");
    }
}
