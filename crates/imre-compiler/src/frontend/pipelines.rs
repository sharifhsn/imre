//! Typed iterator pipelines retain their state in private local slots. Creation,
//! iterator acquisition, and each pull stay separate so composition preserves
//! Python's lazy evaluation and mutation checks without escaping iterator values.

use imre_ast::comprehension::{Output, Plan};
use ruff_python_ast::UnaryOp;

use super::comprehensions::{ClauseLowering, filter_suite};
use super::row_joins::RowJoin;
use super::*;

use crate::modules::Adapter;

mod adapters;
mod groupby;

/// Balance a generator frame on every exit from the body.
pub(super) fn generator_frame(module: String, mut body: Vec<Statement>) -> Statement {
    let marker = |builtin| {
        Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(builtin, Vec::new()),
        })
    };
    body.insert(0, marker(Builtin::GeneratorFrameEnter(module)));
    Statement::Try {
        body,
        handlers: Vec::new(),
        orelse: Vec::new(),
        finalbody: vec![marker(Builtin::GeneratorFrameLeave)],
    }
}

/// Source order matters when both arguments are written by name. In
/// particular the counter expression can precede evaluation of the iterable.
pub(super) fn enumerate_arguments(
    call: ast::ExprCall<'_>,
) -> Option<(ast::Expr<'_>, Option<ast::Expr<'_>>)> {
    let mut values = [None; 2];
    for (i, arg) in call.arguments().args().iter().enumerate() {
        *values.get_mut(i)? = Some(arg);
    }
    for keyword in call.arguments().keywords() {
        let index = match keyword.arg().as_ref()?.as_str() {
            "iterable" => 0,
            "start" => 1,
            _ => return None,
        };
        if values[index].replace(keyword.value()).is_some() {
            return None;
        }
    }
    Some((values[0]?, values[1]))
}

/// Recognize a forward split with a literal one-byte separator and no limit.
fn byte_split_source(source: &Iteration) -> Option<(&Expr, u8)> {
    let Iteration::Container {
        iterable,
        items: false,
    } = source
    else {
        return None;
    };
    iterable.split_cursor_source()
}

/// A skipped field must fail the guard without any observable evaluation.
fn substring_guard(
    test: ast::ExprCompare<'_>,
) -> Option<(ast::ExprStringLiteral<'_>, ast::ExprName<'_>)> {
    let (Some([left, right]), Some([op])) = (test.operands().as_array(), test.ops().as_array())
    else {
        return None;
    };
    if op == ast::CmpOp::In {
        return Some((left.as_string_literal_expr()?, right.as_name_expr()?));
    }

    // A whole-field find returns -1 or a nonnegative position.
    let (literal, expected) = match (op, right.classify()) {
        (ast::CmpOp::GtE, _) => (right, 0),
        (ast::CmpOp::NotEq | ast::CmpOp::Gt, ast::ExprKind::UnaryOp(n))
            if n.op() == UnaryOp::USub =>
        {
            (n.operand(), 1)
        }
        _ => return None,
    };
    if !matches!(&literal.as_number_literal_expr()?.value(), ast::Number::Int(n) if n.as_i64() == Some(expected))
    {
        return None;
    }
    let call = left.as_call_expr()?;
    let method = call.func().as_attribute_expr()?;
    let Some([ast::ExprKind::StringLiteral(needle)]) = call
        .arguments()
        .args()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    if method.attr().as_str() != "find" || !call.arguments().keywords().is_empty() {
        return None;
    }
    Some((needle, method.value().as_name_expr()?))
}

/// One native index test and step, used by both ordinary loops and resumable pulls.
pub(super) struct IndexedPull {
    pub(super) slot: usize,
    pub(super) available: Expr,
    pub(super) advance: Statement,
}

impl IndexedPull {
    pub(super) fn over(
        iterable: Expr,
        [source, index]: [usize; 2],
        acquire: &mut Vec<Statement>,
    ) -> Self {
        let ty = iterable.ty;
        acquire.push(Statement::Assign(source, iterable));
        Self::at(
            index,
            false,
            || collection_length(Expr::local(source, ty)),
            acquire,
        )
    }

    fn at(
        cursor: usize,
        reverse: bool,
        length: impl Fn() -> Expr,
        acquire: &mut Vec<Statement>,
    ) -> Self {
        acquire.push(Statement::Assign(
            cursor,
            if reverse {
                binary(Binary::Subtract, length(), Expr::integer(1))
            } else {
                Expr::integer(0)
            },
        ));
        let in_bounds = compare(Compare::Less, Expr::local(cursor, Type::Int), length());
        let available = if reverse {
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Boolean(
                    true,
                    vec![
                        compare(
                            Compare::GreaterEqual,
                            Expr::local(cursor, Type::Int),
                            Expr::integer(0),
                        ),
                        in_bounds,
                    ],
                ),
            }
        } else {
            in_bounds
        };
        let direction = if reverse {
            Binary::Subtract
        } else {
            Binary::Add
        };
        let advance = Statement::Assign(
            cursor,
            binary(direction, Expr::local(cursor, Type::Int), Expr::integer(1)),
        );
        IndexedPull {
            slot: cursor,
            available,
            advance,
        }
    }
}

/// Read the current length of a concrete collection.
pub(super) fn collection_length(source: Expr) -> Expr {
    Expr {
        ty: Type::Int,
        kind: ExprKind::Builtin(Builtin::Len, vec![source]),
    }
}

/// Read the element at an index already checked against the container's length.
pub(super) fn indexed_item(source: Expr, index: Expr, element: Type, take: bool) -> Expr {
    let get = match source.ty {
        Type::VarTuple(_) => Builtin::TupleIndex,
        Type::Bytes | Type::ByteArray => Builtin::BytesGet,
        _ if take => Builtin::SequenceTakeInBounds,
        Type::List(_) | Type::Tuple(_) => Builtin::SequenceGetInBounds,
        _ => Builtin::ListGet(None),
    };
    Expr {
        ty: element,
        kind: ExprKind::Builtin(get, vec![source, index]),
    }
}

/// `evaluate` evaluates an iterable expression; `acquire` obtains its iterator.
/// Constructor expressions fold their own acquisition into `evaluate`. Every
/// successful `next` owns `value`, and its consumer clears that transient owner.
pub(super) struct Prepared {
    pub evaluate: Vec<Statement>,
    pub(super) acquire: Vec<Statement>,
    pub(super) next: Vec<Statement>,
    pub(super) value: usize,
    pub(super) ready: usize,
    /// An empty tuple has no element type or executable item assignment.
    elementless: bool,
    /// An eager list alternative of this exact virtual generator call.
    eager_list: Option<(TextRange, EagerList)>,
    /// Enclosing slots a later pull may replace, after constructor arguments.
    writes: HashSet<usize>,
    pub clear: Vec<usize>,
}

#[derive(Clone, Copy)]
pub(super) struct EagerList {
    pub(super) value: usize,
    pub(super) selected: usize,
}

/// A suspended pipeline resumes at the innermost active pull.
struct GeneratorPull {
    input: Prepared,
    /// The suffix of the pull which runs only when an item was produced.
    binding_start: usize,
    filters: Vec<Expr>,
}

struct GeneratorClauses<'a, 'g> {
    checker: &'a mut Checker<'g>,
    pulls: Vec<GeneratorPull>,
    immediate: bool,
}

impl ClauseLowering for GeneratorClauses<'_, '_> {
    type Input = Prepared;
    type Error = Failure;
    type Body = Expr;

    fn before_pull(&mut self, plan: &Plan<'_>, depth: usize) {
        // A single-clause generator drained directly into a fresh tuple
        // cannot interleave an enclosing store between its pulls. The input
        // and assignment expressions can still write their own slots.
        let checker = &mut *self.checker;
        if self.immediate {
            checker.narrowed.forget_paths();
            checker.forget_comprehension_writes(plan, depth);
            return;
        }
        // Only private target slots remain stable while paused inside an inner iterator.
        let stable = checker
            .comprehension_targets
            .iter()
            .filter_map(|name| checker.names.get(name).copied())
            .collect::<HashSet<_>>();
        checker.narrowed.forget_paths();
        for (slot, _) in checker.narrowed.clone().iter() {
            if !stable.contains(slot) {
                checker.narrowed.remove_mut(slot);
            }
        }
        checker.forget_comprehension_writes(plan, depth);
    }

    fn input(&mut self, clause: ast::Comprehension<'_>) -> Result<Prepared, String> {
        let source = self.checker.expansion_input(clause.iter(), None)?;
        let source = self.checker.fuse_split(source);
        self.checker
            .prepare_iteration(source, &clause.iter(), false)
    }

    fn with_target(
        &mut self,
        target: ast::Expr<'_>,
        mut input: Prepared,
        _: Output<'_>,
        body: impl FnOnce(&mut Self) -> Result<(Vec<Expr>, Expr), String>,
    ) -> Result<Expr, String> {
        let row = self.checker.local(input.value);
        let binding_start = input.bind_ready_row(self.checker, target, row)?;
        let (filters, yielded) = body(self)?;
        self.pulls.push(GeneratorPull {
            input,
            binding_start,
            filters,
        });
        Ok(yielded)
    }

    fn filter(&mut self, test: ast::Expr<'_>) -> Result<Expr, String> {
        self.checker.filter(test)
    }
}

impl Prepared {
    pub(super) fn pull_cursor(
        cursor: Expr,
        element: Type,
        kind: ir::IterNextKind,
        mut hidden: impl FnMut(Type, Option<ir::IterNextKind>) -> usize,
    ) -> Self {
        let iterator = hidden(cursor.ty, Some(kind));
        let value = hidden(element, None);
        let ready = hidden(Type::Bool, None);
        Prepared {
            evaluate: vec![Statement::Assign(iterator, cursor)],
            acquire: Vec::new(),
            next: vec![
                Statement::Clear(value),
                Statement::IterNext {
                    kind,
                    iterator,
                    key: value,
                    value: None,
                    ready,
                },
            ],
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear: vec![iterator, value, ready],
        }
    }

    /// Bind a successful pull, then drop the private row before filters or user code run.
    /// The next pull starts with an empty slot. The enclosing scope handles abrupt exits.
    fn bind_ready_row<B: unpacking::PatternBinder>(
        &mut self,
        binder: &mut B,
        target: ast::Expr<'_>,
        row: Expr,
    ) -> StdResult<usize, B::Error> {
        if matches!(self.next.first(), Some(Statement::Clear(slot)) if *slot == self.value) {
            self.next.remove(0);
        }
        let start = self.next.len();
        let projected =
            matches!(row.ty, Type::Tuple(_)).then_some(unpacking::Row::Projected(self.value));
        unpacking::bind_input(binder, target, row, projected, &mut self.next)?;
        self.next.push(Statement::Clear(self.value));
        Ok(start)
    }

    /// A direct Python cursor can supply both target values without creating a row.
    pub(super) fn bind_loop_target<B: unpacking::PatternBinder>(
        &mut self,
        binder: &mut B,
        target: ast::Expr<'_>,
    ) -> StdResult<&[Statement], B::Error> {
        let row = binder.pattern_local(self.value);
        if row.ty != Type::Unrepresented || target.is_name_expr() {
            self.next
                .push(Self::exhaust_if_empty(Expr::local(self.ready, Type::Bool)));
            let start = self.bind_ready_row(binder, target, row)?;
            return Ok(&self.next[start..self.next.len() - 1]);
        }
        let source = unpacking::Row::Pulled(self.pull_scope());
        unpacking::bind_input(binder, target, row, Some(source), &mut self.next)?;
        Ok(&self.next)
    }

    /// An enclosing adapter has its own iteration semantics even if it reuses this state.
    pub(super) fn eager_list_at(&self, source: &impl Ranged) -> Option<EagerList> {
        self.eager_list
            .filter(|(range, _)| *range == source.range())
            .map(|(_, list)| list)
    }

    /// Only reads during a pull can observe an exception binding cleared by the consumer.
    pub(super) fn reads_on_pull(&self, slot: usize) -> bool {
        let mut reads = false;
        ir::walk_expressions(&self.next, &mut |expr| {
            reads |= matches!(expr.kind, ExprKind::Local(read) if read == slot);
        });
        reads
    }

    /// Keep the actual pull and its consumer in the same temporary scope.
    pub(super) fn pull_scope(&mut self) -> calls::ArgumentScope {
        self.next
            .push(Self::exhaust_if_empty(Expr::local(self.ready, Type::Bool)));
        calls::ArgumentScope {
            body: std::mem::take(&mut self.next),
            clear: vec![self.value],
        }
    }

    pub(super) fn loop_suite(
        mut self,
        otherwise: Vec<Statement>,
        before_iteration: Vec<Statement>,
    ) -> Vec<Statement> {
        self.evaluate.append(&mut self.acquire);
        self.evaluate.extend(before_iteration);
        scoped_loop(self.evaluate, self.clear, otherwise, |otherwise| {
            Statement::While(Expr::boolean(true), self.next, otherwise)
        })
    }

    pub(super) fn exhaust_if_empty(ready: Expr) -> Statement {
        Statement::If(ready, Vec::new(), vec![Statement::Exhaust])
    }
}

/// The loop owns its private roots on every exit. Release them before a nonempty
/// else suite so it can observe effects such as the last file reference flushing.
pub(super) fn scoped_loop(
    mut setup: Vec<Statement>,
    clear: Vec<usize>,
    otherwise: Vec<Statement>,
    make_loop: impl FnOnce(Vec<Statement>) -> Statement,
) -> Vec<Statement> {
    let otherwise = if otherwise.is_empty() {
        otherwise
    } else {
        clear
            .iter()
            .copied()
            .map(Statement::Clear)
            .chain(otherwise)
            .collect()
    };
    setup.push(make_loop(otherwise));
    vec![Statement::Scope { body: setup, clear }]
}

pub(super) struct AccumulateArgs {
    pub(super) scope: calls::ArgumentScope,
    pub(super) source: Expr,
    pub(super) function: Expr,
    pub(super) initial: Option<Expr>,
    pub(super) element: Type,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Consumption {
    Eager,
    Normal,
    RequiredNext,
}

pub(super) enum CallbackPipeline<'e> {
    Filter,
    Adapter(Adapter),
    Map,
    MapBuiltin {
        converter: ast::ExprName<'e>,
        source: ast::Expr<'e>,
    },
}

enum PipelineBuiltin<'e> {
    Iter,
    Zip,
    Reversed,
    Enumerate,
    Callback(CallbackPipeline<'e>),
}

enum ItemCallback<'e, 's> {
    Value(Expr),
    Function(ast::Expr<'e>, &'s Signature),
    Lambda(ast::ExprLambda<'e>),
}

impl ItemCallback<'_, '_> {
    /// A static function or lambda learns its argument from the pulled item.
    fn bind(
        self,
        checker: &mut Checker<'_>,
        item: Type,
        returns: Option<Type>,
    ) -> Result<Expr, String> {
        self.bind_params(checker, &[item], returns)
    }

    fn bind_params(
        self,
        checker: &mut Checker<'_>,
        items: &[Type],
        returns: Option<Type>,
    ) -> Result<Expr, String> {
        match self {
            Self::Value(value) => Ok(value),
            Self::Lambda(lambda) => checker.lambda_value(lambda, Some(items.to_vec()), returns),
            Self::Function(expression, signature) => {
                if signature.params.len() == items.len()
                    && let Some(inference) = checker.inference
                {
                    for (index, &item) in items.iter().enumerate() {
                        inference.learn_parameter(signature.id, index, item);
                    }
                }
                checker.callable_value(signature, None, None, &expression)
            }
        }
    }
}

impl Checker<'_> {
    /// Single-argument list.index when equality cannot call user code.
    pub(super) fn list_index(
        &mut self,
        list: Expr,
        element: Type,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let Some([arg]) = call.arguments().args().as_array() else {
            return Err(self.unsupported_builtin("list.index", &call));
        };
        let identity =
            matches!(element, Type::Class(base) if self.classes.uses_object_equality(base));
        if !fixed_positional_arguments(call) || !(identity || self.types.ordered_key(element)) {
            return Err(self.unsupported_builtin("list.index", &call));
        }
        let value = self.expr_expected(arg, element)?;
        let mut scope = calls::ArgumentScope::default();
        let list = scope.hold(self, list);
        let needle = scope.hold(self, Self::enum_text(value));
        let (index, _) = self.sequence_search(
            &mut scope,
            list,
            needle,
            identity,
            vec![raise_value_error("list.index(x): x not in list".into())],
        );
        Ok(scope.finish(index))
    }

    /// No rich comparison can run on either side, even via a subclass.
    /// Optional record slots use the same object address or the absent
    /// word for None. Value records do not have this identity contract.
    pub(super) fn identity_record(&self, ty: Type) -> bool {
        let payload = self.types.payload(ty).unwrap_or(ty);
        matches!(payload, Type::Class(base) if !self.types.is_value_struct(payload)
            && self.classes.uses_object_equality(base))
    }

    pub(super) fn identity_list_contains(&mut self, needle: Expr, list: Expr) -> Expr {
        let mut scope = calls::ArgumentScope::default();
        // Membership evaluates the needle first, unlike list.index.
        let needle = scope.hold(self, needle);
        let list = scope.hold(self, list);
        let (index, end) = self.sequence_search(&mut scope, list, needle, true, vec![]);
        scope.finish(compare(Compare::Less, index, end))
    }

    /// Membership evaluates the key before the container. Selecting a
    /// sequence or set arm must never reevaluate either expression.
    pub(super) fn collection_contains(&mut self, needle: Expr, owner: Expr, item: Type) -> Expr {
        let mut scope = calls::ArgumentScope::default();
        let needle = scope.hold(self, needle);
        let owner = scope.hold(self, owner);
        let found = self.collection_contains_arm(&needle, &owner, item);
        scope.finish(found)
    }

    fn collection_contains_arm(&mut self, needle: &Expr, owner: &Expr, item: Type) -> Expr {
        let builtin = |op, key: Expr, value: Expr| Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(op, vec![key, value]),
        };
        let branch = |test: Expr, yes: Expr, no: Expr| Expr {
            ty: Type::Bool,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        };
        if self.types.set_collection_item(owner.ty).is_some() {
            let (test, set, sequence) = self.collection_members(owner, item);
            return branch(
                test,
                builtin(Builtin::SetContains, needle.clone(), set),
                self.collection_contains_arm(needle, &sequence, item),
            );
        }
        if self.types.sequence_union_element(owner.ty).is_some() {
            let (test, list, tuple) =
                self.protocol_members(owner, self.types.list(item), self.types.var_tuple(item));
            let list_test = if item == Type::Int {
                let key = Expr {
                    ty: self.types.optional(Type::Int),
                    kind: ExprKind::Present(Box::new(needle.clone())),
                };
                builtin(Builtin::IntListContains, key, list)
            } else {
                builtin(Builtin::StringListContains, needle.clone(), list)
            };
            return branch(
                test,
                list_test,
                self.collection_contains_arm(needle, &tuple, item),
            );
        }
        if item == Type::Str {
            return builtin(Builtin::StringTupleContains, needle.clone(), owner.clone());
        }
        debug_assert_eq!(self.types.var_tuple_element(owner.ty), Some(Type::Int));
        let mut scope = calls::ArgumentScope::default();
        let tuple = scope.hold(self, owner.clone());
        let (index, end) = self.sequence_search(&mut scope, tuple, needle.clone(), false, vec![]);
        scope.finish(compare(Compare::Less, index, end))
    }

    /// Hold the length only after evaluating both operands. This is safe
    /// for a search whose comparisons cannot mutate the list.
    fn sequence_search(
        &mut self,
        scope: &mut calls::ArgumentScope,
        list: Expr,
        needle: Expr,
        identity: bool,
        missing: Vec<Statement>,
    ) -> (Expr, Expr) {
        let end = scope.hold(
            self,
            Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Len, vec![list.clone()]),
            },
        );
        let cursor = self.hidden(Type::Int);
        scope.clear.push(cursor);
        scope.body.push(Statement::Assign(cursor, Expr::integer(0)));
        let index = self.local(cursor);
        let (ty, get) = if let Some(item) = self.types.var_tuple_element(list.ty) {
            (item, Builtin::TupleIndex)
        } else {
            (
                self.types.element(list.ty).expect("checked list search"),
                Builtin::ListGet(None),
            )
        };
        let item = Expr {
            ty,
            kind: ExprKind::Builtin(get, vec![list, index.clone()]),
        };
        scope.body.push(Statement::While(
            compare(Compare::Less, index.clone(), end.clone()),
            vec![
                Statement::If(
                    if identity {
                        Self::identity_result(vec![item, needle], false)
                    } else {
                        compare(Compare::Equal, Self::enum_text(item), needle)
                    },
                    vec![Statement::Break],
                    vec![],
                ),
                Statement::Assign(cursor, binary(Binary::Add, index.clone(), Expr::integer(1))),
            ],
            missing,
        ));
        (index, end)
    }

    pub(super) fn is_record_iterator(&self, ty: Type) -> bool {
        matches!(ty, Type::Class(id) if self.classes.methods[id].contains_key("__next__"))
    }

    /// Pull a fixed iterator directly. Acquisition and default evaluation
    /// live outside the handler. A separate ready bit allows None items.
    pub(super) fn prepare_record_next(
        &mut self,
        source: Expr,
        node: &impl Ranged,
    ) -> Result<Prepared, String> {
        let iterator = self.hidden(source.ty);
        let item = self.record_primitive(self.local(iterator), "__next__", &[], node)?;
        let value = self.hidden(item.ty);
        let ready = self.hidden(Type::Bool);
        let mut next = vec![Statement::Clear(value)];
        next.extend(catch_stop_iteration(
            self.types,
            vec![
                Statement::Assign(value, item),
                Statement::Assign(ready, Expr::boolean(true)),
            ],
            vec![Statement::Assign(ready, Expr::boolean(false))],
        ));
        Ok(Prepared {
            evaluate: vec![Statement::Assign(iterator, source)],
            acquire: Vec::new(),
            next,
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear: vec![iterator, value, ready],
        })
    }

    /// Generator creation captures arguments now. The first pull runs the body
    /// and acquires the list yielded from; later pulls observe that same list.
    pub(super) fn record_iteration(
        &mut self,
        value: &Expr,
        node: &impl Ranged,
    ) -> Result<Option<Prepared>, String> {
        if value.ty == Type::Range {
            let cursor = self.range_cursor(value.clone());
            return Ok(Some(self.prepare_cursor(cursor, Type::Int)));
        }
        let mut evaluate = Vec::new();
        let mut roots = Vec::new();
        let mut eager = None;
        let call = if self.has_delegated_call(value) {
            self.capture_delegated_call(value.clone(), &mut evaluate, &mut roots, &mut eager)
        } else if let Type::Class(class) = value.ty
            && self.classes.has_record_iterator(class)
        {
            let mut receiver = value.clone();
            evaluate.push(self.capture_generator_operand(&mut receiver, &mut roots));
            self.record_primitive(receiver, "__iter__", &[], node)?
        } else {
            return Ok(None);
        };
        // Evaluate the receiver with the other operands. Invoke its
        // ordinary __iter__ during acquisition, before the first pull.
        // A returned file is already an iterator. Do not call iter on it
        // a second time or close it on behalf of the borrower.
        let cursor = self.types.cursor_element(call.ty);
        let record = self.is_record_iterator(call.ty);
        if record || cursor.is_some() || self.can_iterate_stream(call.ty) {
            let mut prepared = if let Some(element) = cursor {
                self.prepare_cursor(call, element)
            } else if record {
                self.prepare_record_next(call, node)?
            } else {
                let mut lines = self.prepare_file_lines(call);
                lines.acquire.clear();
                lines
            };
            let mut acquire = std::mem::replace(&mut prepared.evaluate, evaluate);
            acquire.append(&mut prepared.acquire);
            if record {
                // __iter__ may have returned a different iterator. Only
                // that result must stay rooted during the subsequent pulls.
                acquire.extend(roots.iter().rev().copied().map(Statement::Clear));
            }
            prepared.acquire = acquire;
            prepared.clear.extend(roots);
            return Ok(Some(prepared));
        }
        let mut prepared = self.prepare_container(call, false, node, false)?;
        if let Some(list) = eager {
            evaluate.insert(0, Statement::Assign(list.selected, Expr::boolean(false)));
            prepared.eager_list = Some((node.range(), list));
        }
        let started = self.hidden(Type::Bool);
        let mut initialize = std::mem::replace(&mut prepared.evaluate, evaluate);
        initialize.extend(std::mem::replace(
            &mut prepared.acquire,
            vec![Statement::Assign(started, Expr::boolean(false))],
        ));
        initialize.push(Statement::Assign(started, Expr::boolean(true)));
        prepared.next.insert(
            0,
            Statement::If(not(self.local(started)), initialize, Vec::new()),
        );
        prepared.clear.push(started);
        prepared.clear.extend(roots);
        Ok(Some(prepared))
    }

    /// Identify generator branches in the checked dispatch expression.
    fn has_delegated_call(&self, value: &Expr) -> bool {
        match &value.kind {
            ExprKind::Call(id, _) => self.classes.generators.contains(id),
            ExprKind::Scope { value, .. } => self.has_delegated_call(value),
            ExprKind::Conditional(_, yes, no) => {
                self.has_delegated_call(yes) || self.has_delegated_call(no)
            }
            _ => false,
        }
    }

    /// Evaluate dispatch and argument binding at construction. The returned expression
    /// invokes only the selected method, using those captured operands on the first pull.
    fn capture_delegated_call(
        &mut self,
        mut call: Expr,
        evaluate: &mut Vec<Statement>,
        roots: &mut Vec<usize>,
        eager: &mut Option<EagerList>,
    ) -> Expr {
        match call.kind {
            ExprKind::Call(id, ref mut args) if self.classes.generators.contains(&id) => {
                for arg in &mut args.values {
                    evaluate.push(self.capture_generator_operand(arg, roots));
                }
                self.calls.insert(id);
                call
            }
            ExprKind::Scope {
                mut body,
                value,
                clear,
            } => {
                let delayed = self.capture_delegated_call(*value, &mut body, roots, eager);
                evaluate.push(Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Scope {
                        body,
                        value: Box::new(Expr::none()),
                        clear,
                    },
                }));
                delayed
            }
            ExprKind::Conditional(mut test, yes, no) => {
                evaluate.push(self.capture_generator_operand(&mut test, roots));
                let mut on_yes = Vec::new();
                let mut on_no = Vec::new();
                let yes = self.capture_delegated_call(*yes, &mut on_yes, roots, eager);
                let no = self.capture_delegated_call(*no, &mut on_no, roots, eager);
                evaluate.push(Statement::If((*test).clone(), on_yes, on_no));
                Expr {
                    ty: call.ty,
                    kind: ExprKind::Conditional(test, Box::new(yes), Box::new(no)),
                }
            }
            _ => {
                let list = eager.get_or_insert_with(|| {
                    let value = self.hidden(call.ty);
                    let selected = self.hidden(Type::Bool);
                    roots.extend([value, selected]);
                    EagerList { value, selected }
                });
                evaluate.push(Statement::Assign(list.value, call));
                evaluate.push(Statement::Assign(list.selected, Expr::boolean(true)));
                self.local(list.value)
            }
        }
    }

    /// Keep one evaluated operand live until the prepared iterator is released.
    fn capture_generator_operand(&mut self, value: &mut Expr, roots: &mut Vec<usize>) -> Statement {
        let slot = self.hidden(value.ty);
        roots.push(slot);
        Statement::Assign(slot, std::mem::replace(value, self.local(slot)))
    }
}

/// These constructors have observable acquisition timing and cannot be passed
/// into an eager comprehension helper as ordinary captured container values.
pub(super) fn is_pipeline_expression(checker: &Checker<'_>, expression: ast::Expr<'_>) -> bool {
    let ast::ExprKind::Call(call) = expression.classify() else {
        return matches!(expression.classify(), ast::ExprKind::Generator(_));
    };
    let binding = checker.resolve(call.func());
    checker.generator_signature(binding).is_some()
        || matches!(binding, Some(Binding::Intrinsic(Intrinsic::LazyAdapter(_))))
        || binding == Some(Binding::Intrinsic(Intrinsic::ZipLongest))
        || binding == Some(Binding::Intrinsic(Intrinsic::Chain))
        || checker.is_chain_from_iterable(call)
        || checker.pipeline_builtin(call).is_some()
        || matches!(call.func().classify(), ast::ExprKind::Attribute(attribute)
            if matches!(attribute.attr().as_str(), "iterdir" | "glob" | "rglob" | "walk"))
}

pub(super) fn binary(operation: Binary, left: Expr, right: Expr) -> Expr {
    Expr {
        ty: Type::Int,
        kind: ExprKind::Binary(operation, Box::new(left), Box::new(right), None),
    }
}

pub(super) fn compare(operation: Compare, left: Expr, right: Expr) -> Expr {
    Expr {
        ty: Type::Bool,
        kind: ExprKind::Compare(vec![left, right], vec![operation.operator()]),
    }
}

fn not(value: Expr) -> Expr {
    Expr::not(value)
}

/// Handle exhaustion only inside the iterator or generator operation being pulled.
fn catch_stop_iteration(
    types: &Types,
    body: Vec<Statement>,
    on_stop: Vec<Statement>,
) -> Vec<Statement> {
    if !crate::effects::may_raise_locally(&body, types) {
        return body;
    }
    vec![Statement::Try {
        body,
        handlers: vec![ir::ExceptHandler {
            matcher: crate::ir::ExceptionMatcher::Categories(vec![
                exception_kind("StopIteration").unwrap(),
            ]),
            name: None,
            body: on_stop,
        }],
        orelse: Vec::new(),
        finalbody: Vec::new(),
    }]
}

fn raise_value_error(message: String) -> Statement {
    Statement::raise(Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind("ValueError").unwrap(),
            message: Some(Box::new(Expr {
                ty: Type::Str,
                kind: ExprKind::Str(message),
            })),
        },
    })
}

pub(super) fn check_range_step(step: Expr) -> Statement {
    Statement::If(
        compare(Compare::Equal, step, Expr::integer(0)),
        vec![raise_value_error("range() arg 3 must not be zero".into())],
        Vec::new(),
    )
}

impl<'s> Checker<'s> {
    fn is_chain_from_iterable(&self, call: ast::ExprCall<'_>) -> bool {
        let ast::ExprKind::Attribute(method) = call.func().classify() else {
            return false;
        };
        let receiver = &method.value();
        let mut root = *receiver;
        while let ast::ExprKind::Attribute(attr) = root.classify() {
            root = attr.value();
        }
        method.attr().as_str() == "from_iterable"
            && root
                .as_name_expr()
                .is_some_and(|n| !self.names.contains_key(n.id()))
            && self.resolve(*receiver) == Some(Binding::Intrinsic(Intrinsic::Chain))
    }

    /// Only the literal substring test runs for a skipped field.
    pub(super) fn split_guard<'a>(&self, loop_: ast::StmtFor<'a>) -> Option<&'a str> {
        if self.graph.plain_native {
            return None;
        }
        let Some([ast::ExprKind::Name(index), ast::ExprKind::Name(field)]) =
            pattern_elements(loop_.target()).and_then(imre_ast::expr_pair)
        else {
            return None;
        };
        let Some([ast::StmtKind::If(guard)]) = loop_
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let ast::ExprKind::Compare(test) = guard.test().classify() else {
            return None;
        };
        let (needle, subject) = substring_guard(test)?;
        (index.id() != field.id()
            && self
                .names
                .get(index.id())
                .is_none_or(|&slot| self.local(slot).ty == Type::Int)
            && self
                .names
                .get(field.id())
                .is_none_or(|&slot| self.local(slot).ty == Type::Str)
            && guard.elif_else_clauses().is_empty()
            && subject.id() == field.id()
            && {
                let writes = narrowing::assigned_names(guard.body());
                !writes.contains(index.id()) && !writes.contains(field.id())
            })
        .then(|| needle.value().to_str())
    }

    fn matching_fields(&mut self, cursor: Expr) -> Prepared {
        let iterator = self.hidden(Type::Iterator);
        let index = self.hidden(Type::Int);
        let field = self.hidden(Type::Str);
        let ready = self.hidden(Type::Bool);
        let pair = self.types.tuple(vec![Type::Int, Type::Str]);
        let value = self.hidden(pair);
        Prepared {
            evaluate: vec![Statement::Assign(iterator, cursor)],
            acquire: Vec::new(),
            next: vec![
                Statement::IterNext {
                    kind: crate::ir::IterNextKind::Generic,
                    iterator,
                    key: index,
                    value: Some(field),
                    ready,
                },
                Statement::If(
                    self.local(ready),
                    vec![Statement::Assign(
                        value,
                        Expr {
                            ty: pair,
                            kind: ExprKind::Tuple(vec![self.local(index), self.local(field)]),
                        },
                    )],
                    Vec::new(),
                ),
            ],
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear: vec![iterator, index, field, ready, value],
        }
    }

    pub(super) fn is_accumulate(&self, call: ast::ExprCall<'_>, binding: Option<Binding>) -> bool {
        matches!(
            binding,
            Some(Binding::Intrinsic(Intrinsic::Named("itertools.accumulate")))
        ) && self
            .graph
            .session
            .is_stdlib_class(self.module, call.func(), "itertools", "accumulate")
    }

    pub(super) fn accumulate_args(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<AccumulateArgs, String> {
        let positional = ParameterKind::PositionalOrKeyword;
        let params = [
            positional.parameter("iterable", Type::ListInt, None),
            positional.parameter("func", Type::None, Some(Expr::none())),
            ParameterKind::KeywordOnly.parameter("initial", Type::Int, Some(Expr::none())),
        ];
        let args = self
            .arguments_with(call, &params, None, |checker, index, node| {
                if index == 0 {
                    return checker.cursor_source_value(node);
                }
                if index == 1
                    && matches!(
                        checker.resolve(node),
                        Some(Binding::Intrinsic(Intrinsic::Named("operator.add")))
                    )
                    && checker.graph.session.is_stdlib_function(
                        checker.module,
                        node,
                        "_operator",
                        "add",
                    )
                {
                    return Ok(Expr::none());
                }
                checker.evaluated_argument(node)
            })
            .map_err(|_| self.unsupported_builtin("itertools.accumulate", &call))?;
        let [source, func, start] = args.order[..] else {
            unreachable!()
        };
        let Some(element @ (Type::Int | Type::Float)) =
            self.cursor_source_element(args.values[source].ty)
        else {
            return Err(self.unsupported_builtin("itertools.accumulate", &call));
        };
        let operation = args.values[func].ty;
        if (operation != Type::None
            && !self
                .types
                .signature(operation)
                .is_some_and(|(params, result)| params == [element, element] && result == element))
            || (args.values[start].ty != Type::None && args.values[start].ty != element)
        {
            return Err(self.unsupported_builtin("itertools.accumulate", &call));
        }
        let mut scope = calls::ArgumentScope::default();
        let values: Vec<_> = args
            .values
            .into_iter()
            .map(|v| scope.hold(self, v))
            .collect();
        Ok(AccumulateArgs {
            element,
            source: values[source].clone(),
            function: values[func].clone(),
            initial: (values[start].ty != Type::None).then(|| values[start].clone()),
            scope,
        })
    }

    /// Each pull owns its result independently of the running total. User code
    /// may mutate the source or raise StopIteration during an addition.
    pub(super) fn prepare_accumulate(
        &mut self,
        call: ast::ExprCall<'_>,
        args: AccumulateArgs,
    ) -> Result<Prepared, String> {
        let AccumulateArgs {
            mut scope,
            source,
            function,
            initial,
            element,
        } = args;
        let mut input = if self.types.cursor_element(source.ty).is_some() {
            self.prepare_cursor(source, element)
        } else {
            self.prepare_container(source, false, &call, false)?
        };
        scope.body.append(&mut input.evaluate);
        scope.body.append(&mut input.acquire);
        scope.clear.append(&mut input.clear);
        let first = self.hidden(Type::Bool);
        let total = self.hidden(element);
        let output = self.hidden(element);
        let ready = self.hidden(Type::Bool);
        scope
            .body
            .push(Statement::Assign(first, Expr::boolean(true)));
        let custom = function.ty != Type::None;
        let operation = Expr {
            ty: element,
            kind: if custom {
                ExprKind::Invoke {
                    callable: Box::new(function),
                    args: ir::CallArgs::positional(vec![
                        self.local(total),
                        self.local(input.value),
                    ]),
                }
            } else {
                ExprKind::Binary(
                    Binary::Add,
                    Box::new(self.local(total)),
                    Box::new(self.local(input.value)),
                    None,
                )
            },
        };
        let addition = Statement::Assign(total, operation);
        let update = if initial.is_some() {
            addition
        } else {
            Statement::If(
                self.local(first),
                vec![
                    Statement::Assign(first, Expr::boolean(false)),
                    Statement::Assign(total, self.local(input.value)),
                ],
                vec![addition],
            )
        };
        let mut produce = vec![update, Statement::Assign(output, self.local(total))];
        if custom {
            produce = catch_stop_iteration(
                self.types,
                produce,
                vec![Statement::Assign(ready, Expr::boolean(false))],
            );
        }
        produce.push(Statement::Clear(input.value));
        let mut next = input.next;
        next.push(Statement::Assign(ready, self.local(input.ready)));
        next.push(Statement::If(self.local(ready), produce, Vec::new()));
        if let Some(initial) = initial {
            scope.body.push(Statement::Assign(total, initial));
            next = vec![Statement::If(
                self.local(first),
                vec![
                    Statement::Assign(first, Expr::boolean(false)),
                    Statement::Assign(ready, Expr::boolean(true)),
                    Statement::Assign(output, self.local(total)),
                ],
                next,
            )];
        }
        next.insert(0, Statement::Clear(output));
        scope.clear.extend([first, total, output, ready]);
        Ok(Prepared {
            evaluate: scope.body,
            acquire: Vec::new(),
            next,
            ready,
            value: output,
            elementless: false,
            eager_list: None,
            writes: input.writes,
            clear: scope.clear,
        })
    }

    fn pipeline_builtin<'e>(&self, call: ast::ExprCall<'e>) -> Option<PipelineBuiltin<'e>> {
        Some(match self.builtin_name(call.func())? {
            "iter" => PipelineBuiltin::Iter,
            "zip" => PipelineBuiltin::Zip,
            "reversed" => PipelineBuiltin::Reversed,
            "enumerate" => PipelineBuiltin::Enumerate,
            "filter" => PipelineBuiltin::Callback(CallbackPipeline::Filter),
            "map" => PipelineBuiltin::Callback(self.map_callback(call)),
            _ => return None,
        })
    }

    pub(super) fn bound_callback_pipeline<'e>(
        &self,
        call: ast::ExprCall<'e>,
    ) -> Option<CallbackPipeline<'e>> {
        match self.pipeline_builtin(call)? {
            PipelineBuiltin::Callback(callback) => Some(callback),
            _ => None,
        }
    }

    fn map_callback<'e>(&self, call: ast::ExprCall<'e>) -> CallbackPipeline<'e> {
        if let Some((first @ ast::ExprKind::Name(converter), source)) = call
            .arguments()
            .args()
            .as_array()
            .map(|[node0, node1]| (node0.classify(), node1))
            && matches!(
                self.builtin_name(first.view()),
                Some("tuple" | "int" | "str" | "ord" | "type")
            )
        {
            return CallbackPipeline::MapBuiltin { converter, source };
        }
        CallbackPipeline::Map
    }

    /// Recognizes only sealed constructor syntax at a direct consumer boundary.
    pub(super) fn pipeline_input(
        &mut self,
        expression: ast::Expr<'_>,
        element: Option<Type>,
        split_needle: Option<&str>,
        join: Option<&mut RowJoin<'_>>,
    ) -> Result<Option<Iteration>, String> {
        if expression.is_name_expr()
            && let Some(input) = self.named_generators.take(expression)
        {
            return Ok(Some(Iteration::Prepared(input)));
        }
        if let Some(input) = self.enum_iteration(expression) {
            return Ok(Some(input));
        }
        if let ast::ExprKind::Generator(generator) = expression.classify() {
            return Ok(Some(Iteration::Prepared(
                self.generator_input(generator, element, None, join)?,
            )));
        }
        let ast::ExprKind::Call(call) = expression.classify() else {
            return Ok(None);
        };
        let binding = self.resolve(call.func());
        if let Some(Binding::Intrinsic(Intrinsic::LazyAdapter(op))) = binding {
            let input = match op {
                Adapter::Pairwise => self.pairwise_input(call, element)?,
                Adapter::Compress => self.compress_input(call, element)?,
                _ => self.callback_input(
                    call,
                    element,
                    CallbackPipeline::Adapter(op),
                    Consumption::Normal,
                    None,
                )?,
            };
            return Ok(Some(Iteration::Prepared(input)));
        }
        if self.is_accumulate(call, binding) {
            let args = self.accumulate_args(call)?;
            return Ok(Some(Iteration::Prepared(
                self.prepare_accumulate(call, args)?,
            )));
        }
        if matches!(
            binding,
            Some(Binding::Intrinsic(
                Intrinsic::Repeat
                    | Intrinsic::Count
                    | Intrinsic::Islice
                    | Intrinsic::Cycle
                    | Intrinsic::Combinatorial(_)
                    | Intrinsic::Heap(ir::Heap::Merge, _)
                    | Intrinsic::Batched
            ))
        ) {
            let cursor = self.call(call)?;
            return self.iteration_value(cursor, false, &call).map(Some);
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::ZipLongest)) {
            return Ok(Some(Iteration::Prepared(self.longest_input(call)?)));
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::Chain)) {
            return Ok(Some(Iteration::Prepared(self.chain_input(call, element)?)));
        }
        if self.is_chain_from_iterable(call) {
            return Ok(Some(Iteration::Prepared(self.chain_from_iterable(call)?)));
        }
        if let Some((signature, item)) = self.generator_signature(binding) {
            let signature = self
                .classes
                .delegated_rows
                .get(&(self.module, call.range()))
                .filter(|(original, _)| *original == signature.id)
                .map_or(signature, |(_, copy)| copy.clone());
            let frame = self.source_call(call, &signature, None, 0)?;
            let element = self.producer_element(call, &signature, item)?;
            if let Some(input) = self.file_producer(binding, &signature, element, &frame) {
                return Ok(Some(Iteration::Prepared(input)));
            }
            let handle = self.hidden(Type::GeneratorContext);
            let value = self.hidden(element);
            let ready = self.hidden(Type::Bool);
            let op = |kind, ty| contexts::op(kind, ty, vec![self.local(handle)]);
            let next = vec![
                Statement::Clear(value),
                Statement::Assign(ready, op(ir::ProcessOperation::GeneratorNext, Type::Bool)),
                Statement::If(
                    self.local(ready),
                    vec![Statement::Assign(
                        value,
                        op(ir::ProcessOperation::GeneratorTake, element),
                    )],
                    Vec::new(),
                ),
            ];
            return Ok(Some(Iteration::Prepared(Prepared {
                evaluate: vec![Statement::Assign(handle, frame)],
                acquire: Vec::new(),
                next,
                value,
                ready,
                elementless: false,
                eager_list: None,
                writes: HashSet::new(),
                clear: vec![handle, value, ready],
            })));
        }
        if binding.is_some() {
            return Ok(None);
        }
        if let ast::ExprKind::Attribute(attribute) = call.func().classify()
            && attribute.attr().as_str() == "values"
            && self.class_reference(attribute.value()).is_none()
        {
            let receiver = self.expr(attribute.value())?;
            return self
                .mapping_values_iteration(call, attribute, receiver)
                .map(Some);
        }
        if let ast::ExprKind::Attribute(attribute) = call.func().classify()
            && matches!(
                attribute.attr().as_str(),
                "iterdir" | "glob" | "rglob" | "walk"
            )
            && self.class_reference(attribute.value()).is_none()
        {
            let receiver = self.expr(attribute.value())?;
            let iterable = match receiver.ty {
                Type::Path => self.path_method(receiver, attribute, call)?,
                Type::Class(class) => {
                    self.iteration_method_call(call, attribute, class, receiver)?
                }
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        "directory iteration requires pathlib.Path",
                    ));
                }
            };
            return self.iteration_value(iterable, false, &call).map(Some);
        }
        let Some(pipeline) = self.pipeline_builtin(call) else {
            return Ok(None);
        };
        let input = match pipeline {
            PipelineBuiltin::Iter if call.arguments().args().len() == 1 => return Ok(None),
            PipelineBuiltin::Iter => self.sentinel_input(call)?,
            PipelineBuiltin::Zip => self.zip_input(call, element)?,
            PipelineBuiltin::Reversed => {
                if !call.arguments().keywords().is_empty() || call.arguments().args().len() != 1 {
                    return Err(error(
                        self.source,
                        &call,
                        "reversed requires one positional sequence",
                    ));
                }
                let source = &call.arguments().args().at(0);
                let input = self.expansion_input(*source, element)?;
                let mut input = self.prepare_iteration(input, source, true)?;
                input.evaluate.append(&mut input.acquire);
                input
            }
            PipelineBuiltin::Callback(pipeline) => {
                self.callback_input(call, element, pipeline, Consumption::Normal, join)?
            }
            PipelineBuiltin::Enumerate => {
                let Some((iterable, initial)) = enumerate_arguments(call) else {
                    return Err(error(
                        self.source,
                        &call,
                        "enumerate requires an iterable and an optional integer start",
                    ));
                };
                let start_first = initial.is_some_and(|start| start.start() < iterable.start());
                let fields =
                    element.and_then(|ty| self.types.fields(self.types.payload(ty).unwrap_or(ty)));
                let element = fields.as_deref().and_then(|fields| match fields {
                    [Type::Int, element] => Some(*element),
                    _ => None,
                });
                let source = self.expansion_input(iterable, element)?;
                if !start_first
                    && let Some(needle) = split_needle
                    && let Some((text, separator)) = byte_split_source(&source)
                    && text.ty == Type::Str
                    && !needle.is_empty()
                    && !needle.as_bytes().contains(&separator)
                {
                    let start = if let Some(expr) = initial {
                        self.expr_expected(expr, Type::Int)?
                    } else {
                        Expr::integer(0)
                    };
                    let cursor = Expr {
                        ty: Type::Iterator,
                        kind: ExprKind::Builtin(
                            Builtin::MatchingSplitIter(separator),
                            vec![text.clone(), unpacking::string(needle), start],
                        ),
                    };
                    return Ok(Some(Iteration::Prepared(self.matching_fields(cursor))));
                }
                let source = self.fuse_split(source);
                let mut input = self.prepare_iteration(source, &call, false)?;
                self.hint_empty_iteration(&input, element);
                let start = if let Some(start) = initial {
                    self.expr_expected(start, Type::Int)?
                } else {
                    Expr::integer(0)
                };
                let counter = self.hidden(Type::Int);
                let init = Statement::Assign(counter, start);
                if start_first {
                    input.evaluate.insert(0, init);
                } else {
                    input.evaluate.push(init);
                }
                input.evaluate.append(&mut input.acquire);
                let ty = self.types.tuple(vec![Type::Int, self.locals[input.value]]);
                let value = self.hidden(ty);
                let cache = self.iterator_tuple_cache(ty, &mut input.evaluate, &mut input.clear);
                let mut result = if let Some(cache) = cache {
                    vec![
                        Statement::Assign(
                            value,
                            Expr {
                                ty,
                                kind: ExprKind::Builtin(
                                    Builtin::TupleCacheResult,
                                    vec![self.local(cache)],
                                ),
                            },
                        ),
                        Statement::set_field(self.local(value), 0, self.local(counter)),
                        Statement::set_field(self.local(value), 1, self.local(input.value)),
                    ]
                } else {
                    vec![Statement::Assign(
                        value,
                        Expr {
                            ty,
                            kind: ExprKind::Tuple(vec![
                                self.local(counter),
                                self.local(input.value),
                            ]),
                        },
                    )]
                };
                result.extend([
                    Statement::Clear(input.value),
                    Statement::Assign(
                        counter,
                        binary(Binary::Add, self.local(counter), Expr::integer(1)),
                    ),
                ]);
                input
                    .next
                    .push(Statement::If(self.local(input.ready), result, Vec::new()));
                input.next.insert(0, Statement::Clear(value));
                input.value = value;
                input.elementless = false;
                input.clear.extend([counter, value]);
                input
            }
        };
        Ok(Some(Iteration::Prepared(input)))
    }

    /// Retain both operands in source order. The reader runs only on a pull.
    pub(super) fn bytes_until(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let signature = self.types.callable(vec![], Type::Bytes);
        let producer = self.expr_expected(call.arguments().args().at(0), signature)?;
        let stop = self.expr_expected(call.arguments().args().at(1), Type::Bytes)?;
        Ok(Expr {
            ty: self.types.cursor(Type::Bytes),
            kind: ExprKind::Builtin(Builtin::BytesUntil, vec![producer, stop]),
        })
    }

    /// A sentinel iterator owns its stop value and latches exhaustion at first match.
    fn sentinel_input(&mut self, call: ast::ExprCall<'_>) -> Result<Prepared, String> {
        self.reject_builtin_keywords(call)?;
        if let Some([producer, _]) = call.arguments().args().as_array()
            && !matches!(producer.classify(), ast::ExprKind::Lambda(_))
        {
            let cursor = self.bytes_until(call)?;
            return Ok(self.prepare_cursor(cursor, Type::Bytes));
        }
        let Some((ast::ExprKind::Lambda(lambda), sentinel)) = call
            .arguments()
            .args()
            .as_array()
            .map(|[node0, node1]| (node0.classify(), node1))
        else {
            return Err(error(
                self.source,
                &call,
                "iter requires a nullary lambda and a sentinel",
            ));
        };
        let sentinel = self.expr(sentinel)?;
        let item = self.pull_lambda(lambda)?;
        if !matches!(sentinel.ty, Type::Str | Type::Bytes) || item.ty != sentinel.ty {
            return Err(error(
                self.source,
                &call,
                "iter requires a producer and sentinel of the same exact str or bytes type",
            ));
        }
        let stop = self.hidden(sentinel.ty);
        let value = self.hidden(item.ty);
        let ready = self.hidden(Type::Bool);
        let exhaust = vec![
            Statement::Assign(ready, Expr::boolean(false)),
            Statement::Clear(stop),
            Statement::Clear(value),
        ];
        // Catch only exhaustion raised by the producer. Construction, the caller's
        // loop body, and other producer exceptions keep their ordinary handlers.
        let pull = Statement::Try {
            body: vec![Statement::Assign(value, item)],
            handlers: vec![ir::ExceptHandler {
                matcher: crate::ir::ExceptionMatcher::Categories(vec![
                    exception_kind("StopIteration").unwrap(),
                ]),
                name: None,
                body: exhaust.clone(),
            }],
            orelse: vec![Statement::If(
                compare(Compare::Equal, self.local(stop), self.local(value)),
                exhaust,
                Vec::new(),
            )],
            finalbody: Vec::new(),
        };
        Ok(Prepared {
            evaluate: vec![
                Statement::Assign(stop, sentinel),
                Statement::Assign(ready, Expr::boolean(true)),
            ],
            acquire: Vec::new(),
            next: vec![Statement::If(self.local(ready), vec![pull], Vec::new())],
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear: vec![stop, value, ready],
        })
    }

    /// Evaluate chain's arguments at construction, but acquire each iterator
    /// only when its predecessor is exhausted and the consumer wants another item.
    fn chain_input(
        &mut self,
        call: ast::ExprCall<'_>,
        hint: Option<Type>,
    ) -> Result<Prepared, String> {
        self.reject_builtin_keywords(call)?;
        let mut inputs = Vec::new();
        let mut element = None;
        for arg in call.arguments().args() {
            let input = self.expansion_input(arg, hint)?;
            let input = self.prepare_iteration(input, &arg, false)?;
            if !input.elementless {
                let ty = self.locals[input.value];
                if let Some(previous) = element {
                    self.expect(previous, ty, &arg)?;
                }
                element = Some(ty);
            }
            inputs.push(input);
        }
        let value = self.hidden(element.or(hint).unwrap_or(Type::Int));
        let ready = self.hidden(Type::Bool);
        let active = self.hidden(Type::Int);
        let acquired = self.hidden(Type::Bool);
        let mut evaluate = vec![
            Statement::Assign(active, Expr::integer(0)),
            Statement::Assign(acquired, Expr::boolean(false)),
        ];
        let mut next = vec![
            Statement::Clear(value),
            Statement::Assign(ready, Expr::boolean(false)),
        ];
        let mut clear = vec![value, ready, active, acquired];
        let mut writes = HashSet::new();
        for (index, mut input) in inputs.into_iter().enumerate() {
            evaluate.append(&mut input.evaluate);
            clear.extend(input.clear);
            writes.extend(input.writes);
            input
                .acquire
                .push(Statement::Assign(acquired, Expr::boolean(true)));
            let mut pull = vec![Statement::If(
                not(self.local(acquired)),
                input.acquire,
                Vec::new(),
            )];
            pull.append(&mut input.next);
            let yielded = if input.elementless {
                Vec::new()
            } else {
                vec![
                    Statement::Assign(value, self.local(input.value)),
                    Statement::Clear(input.value),
                    Statement::Assign(ready, Expr::boolean(true)),
                ]
            };
            pull.push(Statement::If(
                self.local(input.ready),
                yielded,
                vec![
                    Statement::Assign(active, Expr::integer(index as i64 + 1)),
                    Statement::Assign(acquired, Expr::boolean(false)),
                ],
            ));
            next.push(Statement::If(
                compare(
                    Compare::Equal,
                    self.local(active),
                    Expr::integer(index as i64),
                ),
                pull,
                Vec::new(),
            ));
        }
        Ok(Prepared {
            evaluate,
            acquire: Vec::new(),
            next,
            value,
            ready,
            elementless: element.is_none(),
            eager_list: None,
            writes,
            clear,
        })
    }

    /// Acquire the outer iterator at construction and each inner iterator on demand.
    fn chain_from_iterable(&mut self, call: ast::ExprCall<'_>) -> Result<Prepared, String> {
        self.reject_builtin_keywords(call)?;
        let Some([source]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "chain.from_iterable requires one positional iterable",
            ));
        };
        let input = self.expansion_input(source, None)?;
        let mut outer = self.prepare_iteration(input, &source, false)?;
        outer.evaluate.append(&mut outer.acquire);
        outer.eager_list = None;
        if outer.elementless {
            return Ok(outer);
        }

        let mut inner = self.prepare_container(self.local(outer.value), false, &call, false)?;
        let active = self.hidden(Type::Bool);
        let done = self.hidden(Type::Bool);
        outer.evaluate.extend([
            Statement::Assign(active, Expr::boolean(false)),
            Statement::Assign(done, Expr::boolean(false)),
        ]);

        // An outer failure or a non-iterable item permanently exhausts a chain.
        // A failure while pulling an active inner iterator keeps that iterator.
        let mut advance = vec![Statement::Assign(done, Expr::boolean(true))];
        advance.append(&mut outer.next);
        let mut exhausted: Vec<_> = outer.clear.iter().copied().map(Statement::Clear).collect();
        exhausted.push(Statement::Break);
        advance.push(Statement::If(
            not(self.local(outer.ready)),
            exhausted,
            Vec::new(),
        ));
        advance.append(&mut inner.evaluate);
        advance.append(&mut inner.acquire);
        advance.extend([
            Statement::Clear(outer.value),
            Statement::Assign(active, Expr::boolean(true)),
            Statement::Assign(done, Expr::boolean(false)),
        ]);
        let mut pull = vec![Statement::If(not(self.local(active)), advance, Vec::new())];
        pull.append(&mut inner.next);
        pull.push(Statement::If(
            self.local(inner.ready),
            vec![Statement::Break],
            Vec::new(),
        ));
        pull.extend(inner.clear.iter().copied().map(Statement::Clear));
        pull.push(Statement::Assign(active, Expr::boolean(false)));
        outer.clear.extend(inner.clear);
        outer.clear.extend([active, done]);
        Ok(Prepared {
            next: vec![
                Statement::Assign(inner.ready, Expr::boolean(false)),
                Statement::While(not(self.local(done)), pull, Vec::new()),
            ],
            value: inner.value,
            ready: inner.ready,
            elementless: inner.elementless,
            ..outer
        })
    }

    /// Capture the immutable receiver once, before evaluating an enumerate start.
    /// The fresh split list is unobservable at these direct iteration sites.
    pub(super) fn fuse_split(&mut self, input: Iteration) -> Iteration {
        if self.graph.plain_native {
            return input;
        }
        if let Some((source, byte)) = byte_split_source(&input) {
            return self.split_field_iteration(source.clone(), Builtin::SplitByteIter(byte));
        }
        let Iteration::Container {
            iterable:
                Expr {
                    kind: ExprKind::Builtin(Builtin::SplitLines, args),
                    ..
                },
            items: false,
        } = input
        else {
            return input;
        };
        let cursor = Expr {
            ty: Type::Iterator,
            kind: ExprKind::Builtin(Builtin::SplitLinesIter, args),
        };
        Iteration::Prepared(self.prepare_cursor(cursor, Type::Str))
    }

    /// Consume a checked private split, or a direct sorted split of a string local.
    pub(super) fn prepared_split_iteration(
        &mut self,
        expression: ast::Expr<'_>,
    ) -> Result<Option<Iteration>, String> {
        let (input, sorted) = match expression.classify() {
            ast::ExprKind::Name(_) => (expression, false),
            ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "sorted")
                    && call.arguments().keywords().is_empty() =>
            {
                let Some([input]) = call.arguments().args().as_array() else {
                    return Ok(None);
                };
                (input, true)
            }
            _ => return Ok(None),
        };
        let (receiver, byte) =
            if let Some(&byte) = self.consuming_lists.split_consumers.get(&input.range()) {
                (self.expr(input)?, byte)
            } else if sorted
                && let ast::ExprKind::Call(split) = input.classify()
                && split.arguments().keywords().is_empty()
                && let Some([ast::ExprKind::StringLiteral(sep)]) = split
                    .arguments()
                    .args()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && let [byte] = *sep.value().to_str().as_bytes()
                && let ast::ExprKind::Attribute(method) = split.func().classify()
                && method.attr().as_str() == "split"
                && let ast::ExprKind::Name(name) = method.value().classify()
                && self
                    .names
                    .get(name.id())
                    .is_some_and(|slot| self.locals[*slot] == Type::Str)
            {
                (self.expr(method.value())?, byte)
            } else {
                return Ok(None);
            };
        debug_assert_eq!(receiver.ty, Type::Str);
        let op = if sorted {
            Builtin::SortedSplitByteIter(byte)
        } else {
            Builtin::SplitByteIter(byte)
        };
        Ok(Some(self.split_field_iteration(receiver, op)))
    }

    fn split_field_iteration(&mut self, receiver: Expr, op: Builtin) -> Iteration {
        let element = receiver.ty;
        let cursor = Expr {
            ty: self.types.cursor(element),
            kind: ExprKind::Builtin(op, vec![receiver]),
        };
        Iteration::Prepared(self.prepare_cursor(cursor, element))
    }

    pub(super) fn mapping_values_iteration(
        &mut self,
        call: ast::ExprCall<'_>,
        attribute: ast::ExprAttribute<'_>,
        raw: Expr,
    ) -> Result<Iteration, String> {
        if raw.ty == Type::Unrepresented
            || (raw.ty == Type::JsonObject && call.arguments().is_empty())
        {
            return Err(self.unsupported_call(call));
        }
        if let Type::Class(class) = raw.ty {
            let iterable = self.iteration_method_call(call, attribute, class, raw)?;
            return self.iteration_value(iterable, false, &call);
        }
        let source = if matches!(raw.ty, Type::Document(_)) {
            self.document_map(raw)
        } else {
            raw
        };
        let source = read_only_mappings::iteration_owner(source);
        let (_, item) = self.types.mapping(source.ty).ok_or_else(|| {
            error(
                self.source,
                &call,
                "values() requires a concrete dictionary",
            )
        })?;
        if !call.arguments().is_empty() {
            return Err(error(
                self.source,
                &call,
                "dict.values() takes no arguments",
            ));
        }
        let mut input = self.prepare_container(source, true, &call, false)?;
        let pair = input.value;
        let value = self.hidden(item);
        input.next.push(Statement::If(
            self.local(input.ready),
            vec![
                Statement::Assign(
                    value,
                    Expr {
                        ty: item,
                        kind: ExprKind::Field(Box::new(self.local(pair)), 1),
                    },
                ),
                Statement::Clear(pair),
            ],
            Vec::new(),
        ));
        input.value = value;
        input.clear.push(value);
        Ok(Iteration::Prepared(input))
    }

    pub(super) fn prepare_cursor(&mut self, cursor: Expr, element: Type) -> Prepared {
        let kind = match cursor.kind {
            ExprKind::Builtin(Builtin::SplitByteIter(_) | Builtin::SortedSplitByteIter(_), _) => {
                ir::IterNextKind::SplitField
            }
            _ => ir::IterNextKind::Generic,
        };
        Prepared::pull_cursor(cursor, element, kind, |ty, _| self.hidden(ty))
    }

    pub(super) fn prepare_csv_reader(&mut self, reader: Expr) -> Prepared {
        let row = self.csv_row_type(reader.ty);
        self.prepare_pull_iterator(reader, row, Builtin::CsvNext { required: false })
    }

    fn prepare_pull_iterator(
        &mut self,
        expression: Expr,
        element: Type,
        operation: Builtin,
    ) -> Prepared {
        let iterator = self.hidden(expression.ty);
        let optional = self.hidden(self.types.optional(element));
        let value = self.hidden(element);
        let ready = self.hidden(Type::Bool);
        let done = self.hidden(Type::Bool);
        let pull = vec![
            Statement::Assign(
                optional,
                Expr {
                    ty: self.locals[optional],
                    kind: ExprKind::Builtin(operation, vec![self.local(iterator)]),
                },
            ),
            Statement::Assign(
                ready,
                not(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::IsNone, vec![self.local(optional)]),
                }),
            ),
            Statement::If(
                self.local(ready),
                vec![Statement::Assign(
                    value,
                    Expr {
                        ty: element,
                        kind: ExprKind::Unwrap(Box::new(self.local(optional))),
                    },
                )],
                vec![
                    Statement::Assign(done, Expr::boolean(true)),
                    Statement::Clear(iterator),
                ],
            ),
            Statement::Clear(optional),
        ];
        Prepared {
            evaluate: vec![
                Statement::Assign(iterator, expression),
                Statement::Assign(done, Expr::boolean(false)),
            ],
            acquire: Vec::new(),
            next: vec![
                Statement::Clear(value),
                Statement::Assign(ready, Expr::boolean(false)),
                Statement::If(not(self.local(done)), pull, Vec::new()),
            ],
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear: vec![iterator, optional, value, ready, done],
        }
    }

    /// Consume one prepared iterator into a fresh set and release the partial
    /// result if evaluating the source or pulling an element raises.
    pub(super) fn collect_set(
        &mut self,
        source: Prepared,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        self.collect_set_items(source, node, None)
    }

    /// Evaluate every argument before entering set.intersection. In particular
    /// a later yield can mutate an earlier set or raise, even when the first
    /// set was empty. Only the shared, fixed key representation reaches IR.
    pub(super) fn unbound_intersection(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let args = call.arguments().args();
        let missing = "unbound method set.intersection() needs an argument";
        let intersect = |left: Expr, right: Expr| Expr {
            ty: left.ty,
            kind: ExprKind::Builtin(Builtin::KeyIntersection, vec![left, right]),
        };
        let mut scope = calls::ArgumentScope::default();
        if let Some([ast::ExprKind::Starred(star)]) = args
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        {
            let input = if let ast::ExprKind::Generator(generator) = star.value().classify() {
                Iteration::Prepared(self.generator_input(generator, None, None, None)?)
            } else {
                self.expansion_input(star.value(), None)?
            };
            let rows = self.collect_list(input, false, None, &star)?;
            let Some(ty) = self
                .types
                .element(rows.ty)
                .filter(|&ty| self.types.set_element(ty).is_some())
            else {
                return Err(error(
                    self.source,
                    &star,
                    "set.intersection requires a sequence of compatible sets",
                ));
            };
            let rows = scope.hold(self, rows);
            let result = self.hidden(ty);
            let empty = self.hidden(Type::Bool);
            let mut body = vec![Statement::Assign(empty, Expr::boolean(true))];
            let input = Iteration::Container {
                iterable: rows,
                items: false,
            };
            body.extend(self.expand_items(input, &star, |checker, value| {
                // The first result is always a fresh set, even for one argument.
                Ok(vec![Statement::If(
                    checker.local(empty),
                    vec![
                        Statement::Assign(result, intersect(value.clone(), value.clone())),
                        Statement::Assign(empty, Expr::boolean(false)),
                    ],
                    vec![Statement::Assign(
                        result,
                        intersect(checker.local(result), value),
                    )],
                )])
            })?);
            body.push(Statement::If(
                self.local(empty),
                vec![Statement::Expr(calls::type_error(
                    Type::None,
                    vec![],
                    missing.to_owned(),
                ))],
                vec![],
            ));
            let value = Expr::scope(body, self.local(result), vec![empty, result]);
            return Ok(scope.finish(value));
        }

        let Some((first, rest)) = args.split_first() else {
            return Ok(calls::type_error(Type::None, vec![], missing.to_owned()));
        };
        if calls::starred(call) {
            return Err(error(
                self.source,
                &call,
                "mixed unpacking in set.intersection is unsupported",
            ));
        }
        let receiver = self.expr(first)?;
        let ty = receiver.ty;
        let Some(element) = self.types.set_element(ty) else {
            return Err(error(
                self.source,
                &first,
                "set.intersection expects a set receiver",
            ));
        };
        if let Some([other]) = rest.as_array() {
            return self.intersect_set(receiver, other, element);
        }
        let mut result = scope.hold(self, receiver);
        if rest.is_empty() {
            result = intersect(result.clone(), result);
        } else {
            for other in rest {
                let right = self.expr_expected(other, ty)?;
                result = intersect(result, scope.hold(self, right));
            }
        }
        Ok(scope.finish(result))
    }

    /// Preserve receiver identity while pulling the argument. Subset
    /// counts distinct matches. Superset and disjointness need just the
    /// current item, and must leave the suffix of a cursor untouched.
    pub(super) fn set_relation(
        &mut self,
        receiver: Expr,
        method: &str,
        arg: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let element = self.types.readable_set_element(receiver.ty).unwrap();
        let input = self.expansion_input(arg, Some(element))?;
        if let Iteration::Container {
            iterable,
            items: false,
        } = &input
            && matches!(receiver.ty, Type::Set(_))
            && receiver.ty == iterable.ty
            && method != "isdisjoint"
        {
            // The exact set comparison can reuse stored insertion hashes.
            let relation = if method == "issubset" {
                Compare::LessEqual
            } else {
                Compare::GreaterEqual
            };
            return Ok(compare(relation, receiver, iterable.clone()));
        }
        let mut scope = calls::ArgumentScope::default();
        let left = scope.hold(self, receiver);
        let input = self.prepare_iteration(input, &arg, false)?;
        self.hint_empty_iteration(&input, Some(element));
        self.expect(element, self.locals[input.value], &arg)?;

        if method == "issubset" {
            // CPython builds only the intersection. Even an empty receiver
            // must pull the input, and the iterator can mutate the receiver.
            let matched = self.collect_set_items(input, &arg, Some(left.clone()))?;
            return Ok(scope.finish(compare(
                Compare::Equal,
                collection_length(matched),
                collection_length(left),
            )));
        }
        let result = self.hidden(Type::Bool);
        let body = self.expand_items_after(
            Iteration::Prepared(input),
            &arg,
            vec![Statement::Assign(result, Expr::boolean(true))],
            |_, item| {
                let member = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::SetContains, vec![item, left.clone()]),
                };
                let stop = if method == "issuperset" {
                    not(member)
                } else {
                    member
                };
                Ok(vec![Statement::If(
                    stop,
                    vec![
                        Statement::Assign(result, Expr::boolean(false)),
                        Statement::Break,
                    ],
                    vec![],
                )])
            },
        )?;
        Ok(scope.finish(Expr::scope(body, self.local(result), vec![result])))
    }

    pub(super) fn intersect_set(
        &mut self,
        receiver: Expr,
        arg: ast::Expr<'_>,
        element: Type,
    ) -> Result<Expr, String> {
        let input = self.expansion_input(arg, Some(element))?;
        if let Iteration::Container {
            iterable,
            items: false,
        } = &input
            && (iterable.ty == receiver.ty
                || (element == Type::Str && self.types.element(iterable.ty) == Some(Type::Str)))
        {
            return Ok(Expr {
                ty: receiver.ty,
                kind: ExprKind::Builtin(Builtin::KeyIntersection, vec![receiver, iterable.clone()]),
            });
        }
        let mut scope = calls::ArgumentScope::default();
        let left = scope.hold(self, receiver);
        let input = self.prepare_iteration(input, &arg, false)?;
        self.hint_empty_iteration(&input, Some(element));
        self.expect(element, self.locals[input.value], &arg)?;
        let result = self.collect_set_items(input, &arg, Some(left))?;
        Ok(scope.finish(result))
    }

    fn collect_set_items(
        &mut self,
        source: Prepared,
        node: &impl Ranged,
        intersection: Option<Expr>,
    ) -> Result<Expr, String> {
        let element = self.locals[source.value];
        if !self.types.hashable_key(element) {
            return Err(error(
                self.source,
                node,
                "set() requires hashable iterator elements",
            ));
        }
        let ty = self.types.set(element);
        let result = self.hidden(ty);
        let empty = Expr {
            ty,
            kind: ExprKind::Set {
                element,
                values: Vec::new(),
            },
        };
        let body = self.expand_items_after(
            Iteration::Prepared(source),
            node,
            vec![Statement::Assign(result, empty)],
            |checker, value| {
                let insert = Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(
                        Builtin::SetAdd,
                        vec![checker.local(result), value.clone()],
                    ),
                });
                let Some(left) = &intersection else {
                    return Ok(vec![insert]);
                };
                let matches = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::SetContains, vec![value, left.clone()]),
                };
                // CPython stops pulling after a match fills the result.
                let complete = compare(
                    Compare::GreaterEqual,
                    collection_length(checker.local(result)),
                    collection_length(left.clone()),
                );
                Ok(vec![Statement::If(
                    matches,
                    vec![
                        insert,
                        Statement::If(complete, vec![Statement::Break], vec![]),
                    ],
                    vec![],
                )])
            },
        )?;
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(result)),
                clear: vec![result],
            },
        })
    }

    fn may_own_file(&self, ty: Type, opaque_callables: bool) -> bool {
        self.types
            .may_own_file(ty, &self.classes.fields, opaque_callables)
    }

    /// Preserve CPython's iterator tuple lifetime when dropping a component can
    /// close a file, remove a directory, or release a suspended frame.
    fn iterator_tuple_cache(
        &mut self,
        ty: Type,
        evaluate: &mut Vec<Statement>,
        clear: &mut Vec<usize>,
    ) -> Option<usize> {
        if !self.may_own_file(ty, false) {
            return None;
        }
        let cache = self.hidden(ty);
        evaluate.push(Statement::Assign(
            cache,
            Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::TupleCacheNew, Vec::new()),
            },
        ));
        clear.push(cache);
        Some(cache)
    }

    /// Keep the selected iterator live across the body. A dictionary retains
    /// its mutation checks, while a record's items method supplies its own iterable.
    pub(super) fn dict_or_record_items(
        &mut self,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Prepared, String> {
        if !call.arguments().is_empty() {
            return Err(error(self.source, &call, "dict.items() takes no arguments"));
        }
        let (slot, test, dict, record) = self.protocol_alternatives(receiver.ty).unwrap();
        let Type::Class(class) = record.ty else {
            unreachable!()
        };
        let items = self.iteration_method_call(call, attr, class, record)?;
        let a = self.prepare_container(dict, true, &call, false)?;
        let b = self.prepare_container(items, false, &call, false)?;
        self.expect(self.locals[a.value], self.locals[b.value], &call)?;
        Ok(self.select_container(receiver, slot, test, a, b))
    }

    /// Evaluate one receiver, acquire only the selected cursor and retain
    /// that choice across pulls. This keeps mutations visible to the iterator.
    fn select_container(
        &mut self,
        receiver: Expr,
        slot: usize,
        test: Expr,
        mut a: Prepared,
        mut b: Prepared,
    ) -> Prepared {
        debug_assert_eq!(self.locals[a.value], self.locals[b.value]);
        let value = self.hidden(self.locals[a.value]);
        let ready = self.hidden(Type::Bool);
        let selected = self.hidden(Type::Bool);
        for p in [&mut a, &mut b] {
            p.next.push(Statement::Assign(ready, self.local(p.ready)));
            p.next.push(Statement::If(
                self.local(ready),
                vec![
                    Statement::Assign(value, self.local(p.value)),
                    Statement::Clear(p.value),
                ],
                vec![],
            ));
        }
        a.clear.extend(b.clear);
        a.clear.extend([slot, selected, ready, value]);
        a.writes.extend(b.writes);
        Prepared {
            evaluate: vec![
                Statement::Assign(slot, receiver),
                Statement::Assign(selected, test),
                Statement::If(self.local(selected), a.evaluate, b.evaluate),
            ],
            acquire: vec![Statement::If(self.local(selected), a.acquire, b.acquire)],
            next: vec![Statement::If(self.local(selected), a.next, b.next)],
            ready,
            value,
            elementless: false,
            eager_list: None,
            writes: a.writes,
            clear: a.clear,
        }
    }

    /// Adapts existing concrete iteration without introducing a public iterator
    /// type. Reverse construction supports sequences whose indexing is sealed.
    pub(super) fn prepare_iteration(
        &mut self,
        input: Iteration,
        node: &impl Ranged,
        reverse: bool,
    ) -> Result<Prepared, String> {
        match input {
            Iteration::Prepared(input) if !reverse => Ok(input),
            Iteration::Prepared(mut input) if let Some(list) = input.eager_list_at(node) => {
                let mut reverse =
                    self.prepare_container(self.local(list.value), false, node, true)?;
                input.evaluate.push(Statement::If(
                    not(self.local(list.selected)),
                    vec![Statement::Expr(calls::type_error(
                        Type::None,
                        Vec::new(),
                        "'generator' object is not reversible".into(),
                    ))],
                    Vec::new(),
                ));
                input.evaluate.append(&mut reverse.evaluate);
                reverse.evaluate = input.evaluate;
                reverse.clear.extend(input.clear);
                Ok(reverse)
            }
            Iteration::Prepared(_) => Err(error(
                self.source,
                node,
                "reversed requires a list, tuple, string, bytes, or range",
            )),
            Iteration::Range(args) => Ok(self.prepare_range(args, reverse)),
            Iteration::Container { iterable, items } => {
                self.prepare_container(iterable, items, node, reverse)
            }
        }
    }

    /// A finite range keeps arbitrary-precision cursor arithmetic. Constructing
    /// it checks the step before later call arguments; reversing never uses len.
    fn prepare_range(&mut self, args: Vec<Expr>, reverse: bool) -> Prepared {
        let mut evaluate = Vec::new();
        let mut arguments = Vec::new();
        for argument in args {
            let slot = self.hidden(Type::Int);
            evaluate.push(Statement::Assign(slot, argument));
            arguments.push(slot);
        }
        let (start, stop, step) = match arguments.as_slice() {
            [stop] => (Expr::integer(0), self.local(*stop), Expr::integer(1)),
            [start, stop] => (self.local(*start), self.local(*stop), Expr::integer(1)),
            [start, stop, step] => (self.local(*start), self.local(*stop), self.local(*step)),
            _ => unreachable!("range arity was checked"),
        };
        if arguments.len() == 3 {
            evaluate.push(check_range_step(step.clone()));
        }
        let cursor = self.hidden(Type::Int);
        let end = self.hidden(Type::Int);
        let stride = self.hidden(Type::Int);
        let value = self.hidden(Type::Int);
        let ready = self.hidden(Type::Bool);
        let done = self.hidden(Type::Bool);
        let positive = compare(Compare::Greater, step.clone(), Expr::integer(0));
        let nonempty = Expr {
            ty: Type::Bool,
            kind: ExprKind::Conditional(
                Box::new(positive.clone()),
                Box::new(compare(Compare::Less, start.clone(), stop.clone())),
                Box::new(compare(Compare::Greater, start.clone(), stop.clone())),
            ),
        };
        let mut acquire = vec![Statement::Assign(done, Expr::boolean(false))];
        if reverse {
            let sign = Expr {
                ty: Type::Int,
                kind: ExprKind::Conditional(
                    Box::new(positive),
                    Box::new(Expr::integer(1)),
                    Box::new(Expr::integer(-1)),
                ),
            };
            let last = binary(
                Binary::Add,
                start.clone(),
                binary(
                    Binary::Multiply,
                    binary(
                        Binary::FloorDivide,
                        binary(
                            Binary::Subtract,
                            binary(Binary::Subtract, stop, start.clone()),
                            sign,
                        ),
                        step.clone(),
                    ),
                    step.clone(),
                ),
            );
            acquire.push(Statement::If(
                nonempty,
                vec![
                    Statement::Assign(cursor, last),
                    Statement::Assign(end, binary(Binary::Subtract, start, step.clone())),
                    Statement::Assign(
                        stride,
                        Expr {
                            ty: Type::Int,
                            kind: ExprKind::Unary(UnaryOp::USub, Box::new(step)),
                        },
                    ),
                ],
                vec![
                    Statement::Assign(cursor, Expr::integer(0)),
                    Statement::Assign(end, Expr::integer(0)),
                    Statement::Assign(stride, Expr::integer(1)),
                ],
            ));
        } else {
            acquire.extend([
                Statement::Assign(cursor, start),
                Statement::Assign(end, stop),
                Statement::Assign(stride, step),
            ]);
        }
        let available = Expr {
            ty: Type::Bool,
            kind: ExprKind::Conditional(
                Box::new(compare(
                    Compare::Greater,
                    self.local(stride),
                    Expr::integer(0),
                )),
                Box::new(compare(Compare::Less, self.local(cursor), self.local(end))),
                Box::new(compare(
                    Compare::Greater,
                    self.local(cursor),
                    self.local(end),
                )),
            ),
        };
        let next = vec![
            Statement::Clear(value),
            Statement::Assign(ready, Expr::boolean(false)),
            Statement::If(
                not(self.local(done)),
                vec![Statement::If(
                    available,
                    vec![
                        Statement::Assign(value, self.local(cursor)),
                        Statement::Assign(
                            cursor,
                            binary(Binary::Add, self.local(cursor), self.local(stride)),
                        ),
                        Statement::Assign(ready, Expr::boolean(true)),
                    ],
                    vec![Statement::Assign(done, Expr::boolean(true))],
                )],
                Vec::new(),
            ),
        ];
        arguments.extend([cursor, end, stride, value, ready, done]);
        Prepared {
            evaluate,
            acquire,
            next,
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear: arguments,
        }
    }

    /// A file is its own iterator. Acquiring it checks for closure, and pulls
    /// share its position with every reader, including a nested loop on it.
    pub(super) fn prepare_file_lines(&mut self, file: Expr) -> Prepared {
        let source = self.hidden(file.ty);
        let read = self.stream_iteration(self.local(source), true);
        let value = self.hidden(read.ty);
        let ready = self.hidden(Type::Bool);
        Prepared {
            evaluate: vec![Statement::Assign(source, file)],
            acquire: vec![Statement::Expr(
                self.stream_iteration(self.local(source), false),
            )],
            next: vec![
                Statement::Assign(value, read),
                Statement::Assign(ready, self.truth_value(self.local(value))),
            ],
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear: vec![source, value, ready],
        }
    }

    /// Acquire the native cursor shared by direct loops and composed iterators.
    pub(super) fn container_cursor(&self, value: Expr, items: bool, reverse: bool) -> Expr {
        let ty = value.ty;
        let builtin = if ty == Type::Str {
            if reverse {
                Builtin::StringReverseIter
            } else {
                Builtin::StringIter
            }
        } else if self.types.deque_element(ty).is_some() {
            Builtin::DequeIter { reverse }
        } else if self.types.readable_set_element(ty).is_some() {
            Builtin::SetIter
        } else {
            Builtin::DictIter(items)
        };
        Expr {
            ty: Type::Iterator,
            kind: ExprKind::Builtin(builtin, vec![value]),
        }
    }

    /// Forward iteration tests the live length. A reverse iterator uses the
    /// same bounds and captures its starting position when acquired.
    pub(super) fn indexed_pull(
        &mut self,
        source: usize,
        reverse: bool,
        acquire: &mut Vec<Statement>,
        clear: &mut Vec<usize>,
    ) -> IndexedPull {
        let cursor = self.hidden(Type::Int);
        clear.push(cursor);
        let length = || {
            let source = self.local(source);
            if let Some(item) = self.types.sequence_union_element(source.ty) {
                self.sequence_read(&source, item, None)
            } else {
                collection_length(source)
            }
        };
        IndexedPull::at(cursor, reverse, length, acquire)
    }

    /// List cursors re-read the live length; reverse cursors capture only their
    /// starting index. Dict/set/string cursors use the rooted runtime protocol.
    pub(super) fn prepare_container(
        &mut self,
        iterable: Expr,
        items: bool,
        node: &impl Ranged,
        reverse: bool,
    ) -> Result<Prepared, String> {
        let iterable = if items {
            iterable
        } else {
            self.json_iteration(iterable)
        };
        if !reverse
            && !items
            && let Some(item) = self.types.set_collection_item(iterable.ty)
        {
            let slot = self.hidden(iterable.ty);
            let (test, set, sequence) = self.collection_members(&self.local(slot), item);
            let a = self.prepare_container(set, false, node, false)?;
            let b = self.prepare_container(sequence, false, node, false)?;
            return Ok(self.select_container(iterable, slot, test, a, b));
        }
        if !reverse && !items && iterable.ty == Type::ObjectValue {
            return Ok(self.prepare_cursor(self.erased_cursor(iterable), Type::ObjectValue));
        }
        if !reverse && matches!(iterable.ty, Type::CsvReader(_)) {
            return Ok(self.prepare_csv_reader(iterable));
        }
        if !reverse && self.can_iterate_stream(iterable.ty) {
            return Ok(self.prepare_file_lines(iterable));
        }
        let mapping = self.types.mapping(iterable.ty);
        let set_element = self.types.readable_set_element(iterable.ty);
        let fields = self.types.fields(iterable.ty);
        if fields.as_ref().is_some_and(Vec::is_empty) {
            let source = self.hidden(iterable.ty);
            let value = self.hidden(Type::Int);
            let ready = self.hidden(Type::Bool);
            return Ok(Prepared {
                evaluate: vec![Statement::Assign(source, iterable)],
                acquire: Vec::new(),
                next: vec![
                    Statement::Clear(value),
                    Statement::Assign(ready, Expr::boolean(false)),
                ],
                value,
                ready,
                elementless: true,
                eager_list: None,
                writes: HashSet::new(),
                clear: vec![source, value, ready],
            });
        }
        let tuple_element = fields
            .as_deref()
            .and_then(|fields| self.types.tuple_iteration_element(fields));
        if !reverse && fields.is_some() && tuple_element.is_none() {
            // A tuple can be iterable without a common native layout for its items.
            self.defer_layout_error(node);
            return Err(self.unsupported_builtin("iteration over an unknown type", node));
        }
        let sequence_item = self.types.sequence_union_element(iterable.ty);
        let element = self.types.iteration_element(iterable.ty, items)
            .or(sequence_item)
            .or(tuple_element)
            .ok_or_else(|| error(self.source, node, "iteration requires a concrete container, homogeneous tuple, string, bytes, or range"))?;
        if reverse && (mapping.is_some() || set_element.is_some() || items) {
            return Err(error(
                self.source,
                node,
                "reversed requires a list, tuple, string, bytes, or range",
            ));
        }
        if matches!(element, Type::Callable(_))
            && let ExprKind::Tuple(values) = iterable.kind
        {
            return Ok(self.prepare_callable_tuple(values, element, reverse));
        }
        let ty = iterable.ty;
        let source = self.hidden(ty);
        let value = self.hidden(element);
        let ready = self.hidden(Type::Bool);
        let done = self.hidden(Type::Bool);
        let evaluate = vec![Statement::Assign(source, iterable)];
        let mut acquire = vec![Statement::Assign(done, Expr::boolean(false))];
        let mut clear = vec![source, value, ready, done];
        let mut pull = Vec::new();
        let indexed = sequence_item.is_some()
            || self.types.element(ty).is_some()
            || self.types.var_tuple_element(ty).is_some()
            || fields.is_some()
            || matches!(ty, Type::Bytes | Type::ByteArray);
        if indexed {
            let index = self.indexed_pull(source, reverse, &mut acquire, &mut clear);
            let cursor = index.slot;
            let item = if let Some(item) = sequence_item {
                self.sequence_read(&self.local(source), item, Some((&self.local(cursor), None)))
            } else if let Some(fields) = fields
                && self.types.homogeneous_tuple_element(ty) != Some(element)
            {
                let mut item = Expr {
                    ty: element,
                    kind: ExprKind::None,
                };
                // Read each field with its stored type before converting it to the
                // cursor's common layout, including the tag for a nullable element.
                for (index, &ty) in fields.iter().enumerate().rev() {
                    let field = self.coerce(
                        Expr {
                            ty,
                            kind: ExprKind::Field(Box::new(self.local(source)), index),
                        },
                        element,
                        node,
                    )?;
                    item = if index + 1 == fields.len() {
                        field
                    } else {
                        Expr {
                            ty: element,
                            kind: ExprKind::Conditional(
                                Box::new(compare(
                                    Compare::Equal,
                                    self.local(cursor),
                                    Expr::integer(index as i64),
                                )),
                                Box::new(field),
                                Box::new(item),
                            ),
                        }
                    };
                }
                item
            } else {
                indexed_item(
                    self.local(source),
                    self.local(cursor),
                    element,
                    !reverse && self.consumes_list(ty, node.range()),
                )
            };
            pull.push(Statement::If(
                index.available,
                vec![
                    Statement::Assign(value, item),
                    index.advance,
                    Statement::Assign(ready, Expr::boolean(true)),
                ],
                vec![
                    Statement::Assign(done, Expr::boolean(true)),
                    Statement::Clear(source),
                ],
            ));
        } else {
            let iterator = self.hidden(Type::Iterator);
            clear.push(iterator);
            acquire.push(Statement::Assign(
                iterator,
                self.container_cursor(self.local(source), items, reverse),
            ));
            acquire.push(Statement::Clear(source));
            let key = if items {
                self.hidden(mapping.unwrap().0)
            } else {
                value
            };
            let second = items.then(|| self.hidden(mapping.unwrap().1));
            if items {
                clear.push(key);
            }
            clear.extend(second);
            pull.push(Statement::IterNext {
                kind: if ty == Type::Str {
                    ir::IterNextKind::String
                } else {
                    ir::IterNextKind::Generic
                },
                iterator,
                key,
                value: second,
                ready,
            });
            if let Some(second) = second {
                pull.push(Statement::If(
                    self.local(ready),
                    vec![
                        Statement::Assign(
                            value,
                            Expr {
                                ty: element,
                                kind: ExprKind::Tuple(vec![self.local(key), self.local(second)]),
                            },
                        ),
                        Statement::Clear(key),
                        Statement::Clear(second),
                    ],
                    Vec::new(),
                ));
            }
            pull.push(Statement::If(
                not(self.local(ready)),
                vec![
                    Statement::Assign(done, Expr::boolean(true)),
                    Statement::Clear(iterator),
                ],
                Vec::new(),
            ));
        }
        let next = vec![
            Statement::Clear(value),
            Statement::Assign(ready, Expr::boolean(false)),
            Statement::If(not(self.local(done)), pull, Vec::new()),
        ];
        Ok(Prepared {
            evaluate,
            acquire,
            next,
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear,
        })
    }

    /// The iterator cannot expose its tuple literal. Keep each callable (including its
    /// bound receiver) in its own local until exhaustion, with ordinary loop exits.
    fn prepare_callable_tuple(
        &mut self,
        items: Vec<Expr>,
        element: Type,
        reverse: bool,
    ) -> Prepared {
        let mut slots = Vec::new();
        let evaluate = items
            .into_iter()
            .map(|item| {
                let slot = self.hidden(element);
                slots.push(slot);
                Statement::Assign(slot, item)
            })
            .collect();
        let cursor = self.hidden(Type::Int);
        let value = self.hidden(element);
        let ready = self.hidden(Type::Bool);
        let release = slots.iter().rev().copied().map(Statement::Clear).collect();
        let mut clear = slots.clone();
        clear.extend([cursor, value, ready]);
        if reverse {
            slots.reverse();
        }
        let (last, prefix) = slots
            .split_last()
            .expect("a homogeneous callable tuple is nonempty");
        let item = prefix
            .iter()
            .enumerate()
            .rev()
            .fold(self.local(*last), |next, (i, &slot)| Expr {
                ty: element,
                kind: ExprKind::Conditional(
                    Box::new(compare(
                        Compare::Equal,
                        self.local(cursor),
                        Expr::integer(i as i64),
                    )),
                    Box::new(self.local(slot)),
                    Box::new(next),
                ),
            });
        Prepared {
            evaluate,
            acquire: vec![Statement::Assign(cursor, Expr::integer(0))],
            next: vec![
                Statement::Clear(value),
                Statement::Assign(
                    ready,
                    compare(
                        Compare::Less,
                        self.local(cursor),
                        Expr::integer(slots.len() as i64),
                    ),
                ),
                Statement::If(
                    self.local(ready),
                    vec![
                        Statement::Assign(value, item),
                        Statement::Assign(
                            cursor,
                            binary(Binary::Add, self.local(cursor), Expr::integer(1)),
                        ),
                    ],
                    release,
                ),
            ],
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes: HashSet::new(),
            clear,
        }
    }

    /// Obtains one element from each source in order. Strict mismatch checking
    /// retains successful earlier pulls and performs only CPython's extra probes.
    ///
    /// ```python
    /// any(zip([1], [2, 3], strict=True))  # True: no second row is requested.
    /// ```
    fn zip_input(
        &mut self,
        call: ast::ExprCall<'_>,
        element: Option<Type>,
    ) -> Result<Prepared, String> {
        // Star-expanding a finite repeat of an iterator gives zip several
        // references to one position. A repeated *container* would instead
        // acquire independent iterators and must not use this path.
        if let Some([ast::ExprKind::Starred(star)]) = call
            .arguments()
            .args()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
            && let Some(repeat) = star.value().as_call_expr()
            && !self.local_collection_root(repeat.func())
            && self.resolve(repeat.func()) == Some(Binding::Intrinsic(Intrinsic::Repeat))
            && repeat.arguments().keywords().is_empty()
            && let Some([source, times]) = repeat.arguments().args().as_array()
            && !source.is_starred_expr()
            && !times.is_starred_expr()
            && let Some(strict) = match call.arguments().keywords() {
                items0 if let Some([]) = items0.as_array() => Some(false),
                items0
                    if let Some([kw]) = items0.as_array()
                        && kw.arg().as_deref() == Some("strict") =>
                {
                    kw.value().as_boolean_literal_expr().map(|b| b.value())
                }
                _ => None,
            }
        {
            let cursor = self.expr(source)?;
            let Some(item) = self.types.cursor_element(cursor.ty) else {
                return Err(error(
                    self.source,
                    &source,
                    "repeated zip inputs must share a native iterator",
                ));
            };
            let width = self.integer_index(times)?;
            let row = self.types.var_tuple(item);
            return Ok(self.prepare_cursor(
                Expr {
                    ty: self.types.cursor(row),
                    kind: ExprKind::Builtin(
                        Builtin::SharedZip,
                        vec![cursor, width, Expr::boolean(strict)],
                    ),
                },
                row,
            ));
        }
        if call
            .arguments()
            .args()
            .iter()
            .any(|arg| matches!(arg.classify(), ast::ExprKind::Starred(_)))
            || call.arguments().keywords().len() > 1
            || call
                .arguments()
                .keywords()
                .iter()
                .any(|keyword| keyword.arg().as_ref().map(|arg| arg.as_str()) != Some("strict"))
        {
            return Err(error(
                self.source,
                &call,
                "zip accepts positional iterables and optional strict=",
            ));
        }
        let mut inputs = Vec::new();
        let fields = element.and_then(|ty| self.types.fields(self.types.payload(ty).unwrap_or(ty)));
        for (index, expression) in call.arguments().args().iter().enumerate() {
            let hint = fields
                .as_ref()
                .and_then(|fields| fields.get(index))
                .copied();
            let input = self.expansion_input(expression, hint)?;
            let input = self.prepare_iteration(input, &expression, false)?;
            self.hint_empty_iteration(&input, hint);
            inputs.push(input);
        }
        let strict_expression = match call.arguments().keywords().first() {
            Some(keyword) => self.condition(keyword.value())?,
            None => Expr::boolean(false),
        };
        let strict = self.hidden(Type::Bool);
        let ready = self.hidden(Type::Bool);
        let done = self.hidden(Type::Bool);
        let ty = self.types.tuple(
            inputs
                .iter()
                .map(|input| self.locals[input.value])
                .collect(),
        );
        let value = self.hidden(ty);
        let mut evaluate = Vec::new();
        let mut clear = vec![strict, ready, done, value];
        let writes = inputs
            .iter()
            .flat_map(|input| input.writes.iter().copied())
            .collect();
        for input in &mut inputs {
            evaluate.append(&mut input.evaluate);
            clear.extend(&input.clear);
        }
        evaluate.push(Statement::Assign(strict, strict_expression));
        for input in &mut inputs {
            evaluate.append(&mut input.acquire);
        }
        let cache = self.iterator_tuple_cache(ty, &mut evaluate, &mut clear);
        evaluate.push(Statement::Assign(done, Expr::boolean(inputs.is_empty())));
        let mut success = vec![Statement::Assign(ready, Expr::boolean(true))];
        if cache.is_none() {
            success.insert(
                0,
                Statement::Assign(
                    value,
                    Expr {
                        ty,
                        kind: ExprKind::Tuple(
                            inputs.iter().map(|input| self.local(input.value)).collect(),
                        ),
                    },
                ),
            );
        }
        success.extend(inputs.iter().map(|input| Statement::Clear(input.value)));
        for index in (0..inputs.len()).rev() {
            let mut exhausted = vec![
                Statement::Assign(done, Expr::boolean(true)),
                Statement::Clear(value),
            ];
            let strict_checks = if index == 0 {
                let mut probes = Vec::new();
                for (other_index, input) in inputs.iter().enumerate().skip(1) {
                    probes.extend(input.next.clone());
                    let previous = if other_index == 1 {
                        "argument 1".into()
                    } else {
                        format!("arguments 1-{other_index}")
                    };
                    probes.push(Statement::If(
                        self.local(input.ready),
                        vec![raise_value_error(format!(
                            "zip() argument {} is longer than {previous}",
                            other_index + 1
                        ))],
                        Vec::new(),
                    ));
                }
                probes
            } else {
                let previous = if index == 1 {
                    "argument 1".into()
                } else {
                    format!("arguments 1-{index}")
                };
                vec![raise_value_error(format!(
                    "zip() argument {} is shorter than {previous}",
                    index + 1
                ))]
            };
            exhausted.push(Statement::If(self.local(strict), strict_checks, Vec::new()));
            exhausted.extend(
                inputs
                    .iter()
                    .flat_map(|input| input.clear.iter().copied())
                    .map(Statement::Clear),
            );
            let mut step = inputs[index].next.clone();
            if cache.is_some() {
                success.insert(0, Statement::Clear(inputs[index].value));
                success.insert(
                    0,
                    Statement::set_field(self.local(value), index, self.local(inputs[index].value)),
                );
            }
            step.push(Statement::If(
                self.local(inputs[index].ready),
                success,
                exhausted,
            ));
            success = step;
        }
        if let Some(cache) = cache {
            success.insert(
                0,
                Statement::Assign(
                    value,
                    Expr {
                        ty,
                        kind: ExprKind::Builtin(Builtin::TupleCacheResult, vec![self.local(cache)]),
                    },
                ),
            );
        }
        let next = vec![
            Statement::Clear(value),
            Statement::Assign(ready, Expr::boolean(false)),
            Statement::If(not(self.local(done)), success, Vec::new()),
        ];
        Ok(Prepared {
            evaluate,
            acquire: Vec::new(),
            next,
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes,
            clear,
        })
    }

    /// Each column stops pulling permanently at its first exhaustion. A row
    /// exists if at least one column succeeded, even when its value is None.
    fn longest_input(&mut self, call: ast::ExprCall<'_>) -> Result<Prepared, String> {
        let mut inputs = Vec::new();
        let mut evaluate = Vec::new();
        for arg in call.arguments().args() {
            let source = self.expansion_input(arg, None)?;
            let mut input = self.prepare_iteration(source, &arg, false)?;
            evaluate.append(&mut input.evaluate);
            inputs.push(input);
        }
        let fill = match call.arguments().keywords() {
            items0 if let Some([]) = items0.as_array() => Expr::none(),
            items0
                if let Some([kw]) = items0.as_array()
                    && kw
                        .arg()
                        .as_ref()
                        .is_some_and(|name| name.as_str() == "fillvalue") =>
            {
                self.expr(kw.value())?
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "zip_longest accepts only fillvalue=",
                ));
            }
        };
        let ready = self.hidden(Type::Bool);
        // Typeshed starts its overloads at one input. The zero-input native
        // loop still evaluates fillvalue and never produces a row.
        if inputs.is_empty() {
            self.graph.checked_overload(self.module, call.range());
        }
        let single = inputs.len() == 1;
        let fill_slot = self.hidden(fill.ty);
        let mut clear = vec![ready, fill_slot];
        let mut writes = HashSet::new();
        evaluate.push(Statement::Assign(fill_slot, fill));
        let mut next = vec![Statement::Assign(ready, Expr::boolean(false))];
        let mut fields = Vec::new();
        let mut release = Vec::new();
        for mut input in inputs {
            evaluate.append(&mut input.acquire);
            let active = self.hidden(Type::Bool);
            evaluate.push(Statement::Assign(active, Expr::boolean(true)));
            clear.push(active);
            clear.extend(&input.clear);
            writes.extend(input.writes);

            let mut exhausted = vec![Statement::Assign(active, Expr::boolean(false))];
            exhausted.extend(input.clear.into_iter().map(Statement::Clear));
            input.next.push(Statement::If(
                self.local(input.ready),
                vec![Statement::Assign(ready, Expr::boolean(true))],
                exhausted,
            ));
            next.push(Statement::If(self.local(active), input.next, Vec::new()));
            let fill = self.local(fill_slot);
            if input.elementless {
                fields.push(fill);
                continue;
            }
            let item = self.local(input.value);
            release.push(Statement::Clear(input.value));
            if single {
                fields.push(item);
                continue;
            }
            let ty = self.types.join(item.ty, fill.ty).ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "zip_longest needs compatible item and fillvalue types",
                )
            })?;
            fields.push(Expr {
                ty,
                kind: ExprKind::Conditional(
                    Box::new(self.local(active)),
                    Box::new(self.coerce(item, ty, &call)?),
                    Box::new(self.coerce(fill, ty, &call)?),
                ),
            });
        }
        let ty = self
            .types
            .tuple(fields.iter().map(|field| field.ty).collect());
        if self.may_own_file(ty, false) {
            return Err(error(
                self.source,
                &call,
                "zip_longest cannot yield resource-owning rows",
            ));
        }
        let value = self.hidden(ty);
        clear.push(value);
        next.insert(0, Statement::Clear(value));
        release.insert(
            0,
            Statement::Assign(
                value,
                Expr {
                    ty,
                    kind: ExprKind::Tuple(fields),
                },
            ),
        );
        next.push(Statement::If(self.local(ready), release, Vec::new()));
        Ok(Prepared {
            evaluate,
            acquire: Vec::new(),
            next,
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes,
            clear,
        })
    }

    /// Resumes private comprehension targets while all captured enclosing names
    /// continue to refer to their live slots. Only the leftmost iterator is
    /// acquired at creation; every inner source and predicate remains lazy.
    ///
    /// ```python
    /// factor = 1
    /// sum((factor * x for x in [1, 2]), (factor := 2))  # 8
    /// ```
    pub(super) fn generator_input(
        &mut self,
        generator: ast::ExprGenerator<'_>,
        element: Option<Type>,
        zip_sum: Option<&mut Option<zip_sums::Sum>>,
        join: Option<&mut RowJoin<'_>>,
    ) -> Result<Prepared, String> {
        self.prepare_generator(generator, element, zip_sum, join, false)
    }

    pub(super) fn tuple_generator_input(
        &mut self,
        generator: ast::ExprGenerator<'_>,
        element: Option<Type>,
    ) -> Result<Iteration, String> {
        self.prepare_generator(generator, element, None, None, !self.module_scope)
            .map(Iteration::Prepared)
    }

    fn prepare_generator(
        &mut self,
        generator: ast::ExprGenerator<'_>,
        element: Option<Type>,
        zip_sum: Option<&mut Option<zip_sums::Sum>>,
        join: Option<&mut RowJoin<'_>>,
        immediate: bool,
    ) -> Result<Prepared, String> {
        let plan = Plan::generator(generator);
        let immediate = immediate && plan.clauses.len() == 1;
        // A synchronous consumer cannot resume an asynchronous generator.
        if plan.body_suspends() {
            return Err(error(
                self.source,
                &generator,
                "asynchronous generator expressions are unsupported",
            ));
        }
        let lists = zip_sum
            .as_ref()
            .and_then(|_| zip_sums::lists(self, generator));
        let first = self.pull_source(plan.outer, None, Consumption::Normal, join.is_some())?;
        let frame = join
            .as_ref()
            .map(|join| LexicalFrame::Positioned(join.generator_frame()));
        let direct_join = join.and_then(|join| match plan.clauses {
            items0
                if let Some([clause]) = items0.as_array()
                    && clause.ifs().is_empty() =>
            {
                Some((
                    join,
                    clause.target().as_name_expr()?,
                    self.join_candidate(&first),
                ))
            }
            _ => None,
        });
        let first = self.fuse_split(first);
        let mut first = self.prepare_iteration(first, &generator, false)?;
        let first_private = self.locals.len();
        let scope = self.enter_comprehension(plan.collect_target_names::<Vec<_>>());
        // Suspended generators can observe later enclosing writes. Facts about
        // those mutable slots must be proved again inside the lazy body.
        if immediate {
            for slot in &first.writes {
                self.narrowed.remove_mut(slot);
            }
        } else {
            self.narrowed = assignments::Narrowed::new();
        }
        first.evaluate.append(&mut first.acquire);
        // Only the body runs in the virtual generator frame. In particular,
        // errors acquiring the outer input belong to the caller.
        let enclosing = frame.map(|frame| std::mem::replace(&mut self.frame, frame));
        let mut clauses = GeneratorClauses {
            immediate,
            checker: self,
            pulls: Vec::with_capacity(plan.clauses.len()),
        };
        let yielded = clauses.comprehension_loop(&plan, 0, first, &mut |scope, output, _| {
            let item = output.value();
            match element {
                Some(ty) => scope.checker.expr_expected(item, ty),
                None => scope.checker.expr(item),
            }
        });
        let mut pulls = clauses.pulls;
        if let Some(frame) = enclosing {
            self.frame = frame;
        }
        let mut yielded = yielded?;
        // The nested scopes finish inside out. Resume PCs are numbered in source order.
        pulls.reverse();
        let value = self.hidden(yielded.ty);
        if let Some((join, name, row)) = direct_join
            && let Some(&target) = self.names.get(name.id())
        {
            join.check(self, row, target, &mut yielded);
        }
        if let (Some(out), Some((lists, targets))) = (zip_sum, lists)
            && yielded.ty == Type::Int
        {
            let items = targets.map(|name| self.names[name]);
            let zip = &pulls[0].input;
            let mut next = zip.next.clone();
            next.insert(
                pulls[0].binding_start,
                Prepared::exhaust_if_empty(self.local(zip.ready)),
            );
            *out = Some(zip_sums::Sum {
                lists,
                items,
                term: yielded.clone(),
                begin: zip.evaluate.clone(),
                next,
                clear: zip
                    .clear
                    .iter()
                    .copied()
                    .chain(first_private..value)
                    .collect(),
            });
        }
        let ready = self.hidden(Type::Bool);
        let done = self.hidden(Type::Bool);
        let resume_pc = (pulls.len() > 1).then(|| self.hidden(Type::Int));
        let exported: HashSet<_> = self.leave_comprehension(scope).into_values().collect();
        let mut writes = pulls
            .iter()
            .flat_map(|pull| pull.input.writes.iter().copied())
            .collect::<HashSet<_>>();
        for slot in &exported {
            self.narrowed.remove_mut(slot);
            writes.insert(*slot);
        }
        let mut clear = pulls[0].input.clear.clone();
        clear.extend((first_private..self.locals.len()).filter(|slot| !exported.contains(slot)));
        let mut evaluate = std::mem::take(&mut pulls[0].input.evaluate);
        if let Some(slot) = resume_pc {
            evaluate.push(Statement::Assign(slot, Expr::integer(0)));
        }
        evaluate.push(Statement::Assign(done, Expr::boolean(false)));
        let retry = pulls.len() > 1 || !pulls[0].filters.is_empty();
        let mut cases = Vec::new();
        let mut accepted = vec![
            Statement::Assign(value, yielded),
            Statement::Assign(ready, Expr::boolean(true)),
        ];
        for (depth, mut pull) in pulls.into_iter().enumerate().rev() {
            let mut available = pull.input.next.split_off(pull.binding_start);
            available.extend(filter_suite(pull.filters, accepted));
            // An outer clause opens this iterator only after its own filters pass.
            accepted = pull.input.evaluate;
            let (roots, jump) = if depth == 0 {
                (&clear, Statement::Assign(done, Expr::boolean(true)))
            } else {
                let resume_pc = resume_pc.expect("an inner clause has a resume slot");
                accepted.extend(pull.input.acquire);
                accepted.push(Statement::Assign(resume_pc, Expr::integer(depth as i64)));
                (
                    &pull.input.clear,
                    Statement::Assign(resume_pc, Expr::integer((depth - 1) as i64)),
                )
            };
            let mut exhausted: Vec<_> = roots.iter().copied().map(Statement::Clear).collect();
            exhausted.push(jump);
            let mut step = pull.input.next;
            step.push(Statement::If(
                self.local(pull.input.ready),
                self.generator_body(available),
                exhausted,
            ));
            // The innermost clause is the only remaining destination.
            cases = match resume_pc {
                Some(slot) if !cases.is_empty() => vec![Statement::If(
                    compare(
                        Compare::Equal,
                        self.local(slot),
                        Expr::integer(depth as i64),
                    ),
                    step,
                    cases,
                )],
                _ => step,
            };
        }
        // The leftmost iterator is already acquired. Restore the caller on yield or unwind.
        // A single unfiltered pull either yields, exhausts, or raises.
        if retry {
            cases = vec![Statement::While(
                Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Boolean(
                        true,
                        vec![not(self.local(ready)), not(self.local(done))],
                    ),
                },
                cases,
                Vec::new(),
            )];
        }
        let resume = self.generator_frame(cases);
        let next = vec![
            Statement::Clear(value),
            Statement::Assign(ready, Expr::boolean(false)),
            Statement::If(not(self.local(done)), vec![resume], Vec::new()),
        ];
        Ok(Prepared {
            evaluate,
            acquire: Vec::new(),
            next,
            value,
            ready,
            elementless: false,
            eager_list: None,
            writes,
            clear,
        })
    }

    /// Run one prepared generator step or an equivalent callback-free bulk operation.
    pub(super) fn generator_frame(&self, body: Vec<Statement>) -> Statement {
        generator_frame(self.runtime_module_name(self.module).to_owned(), body)
    }

    /// Convert StopIteration escaping suspended generator code, retaining its cause.
    pub(super) fn generator_body(&self, body: Vec<Statement>) -> Vec<Statement> {
        let error = Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("RuntimeError").unwrap(),
                message: Some(Box::new(unpacking::string(
                    "generator raised StopIteration",
                ))),
            },
        };
        let cause = Expr {
            ty: self.types.optional(Type::Exception),
            kind: ExprKind::Builtin(Builtin::ActiveException, Vec::new()),
        };
        let converted = Statement::raise_at(error, Some(cause), None);
        catch_stop_iteration(self.types, body, vec![converted])
    }

    fn pull_source(
        &mut self,
        source: ast::Expr<'_>,
        element: Option<Type>,
        consumption: Consumption,
        joining: bool,
    ) -> Result<Iteration, String> {
        // A literal consumed by a join doesn't escape to module storage.
        // Infer its element layout as we would for a function-local list.
        if joining
            && self.module_scope
            && let ast::ExprKind::List(list) = source.classify()
        {
            let value = self.inferred_list(list, true)?;
            return self.iteration_value(value, false, &source);
        }
        // A direct map/filter chain propagates the original StopIteration to
        // next() without a default. Iteration inside a generator consumes it.
        if consumption == Consumption::RequiredNext
            && let ast::ExprKind::Call(call) = source.classify()
            && let Some(pipeline) = self.bound_callback_pipeline(call)
        {
            let input = self.callback_input(call, element, pipeline, consumption, None)?;
            self.hint_empty_iteration(&input, element);
            return Ok(Iteration::Prepared(input));
        }
        let input = self.expansion_input(source, element)?;
        if consumption == Consumption::RequiredNext
            && matches!(input, Iteration::Prepared(_))
            && !matches!(source.classify(), ast::ExprKind::Generator(_))
        {
            // Other fused adapters may consume StopIteration and discard its
            // payload. A required next must be able to propagate it intact.
            return Err(error(
                self.source,
                &source,
                "next without a default cannot preserve StopIteration through this adapter. Use a direct map/filter chain or pass a default",
            ));
        }
        Ok(input)
    }

    /// Captures the callable before its source, then invokes it only after each
    /// pull has independently rooted an item and released runtime storage access.
    pub(super) fn callback_input(
        &mut self,
        call: ast::ExprCall<'_>,
        element: Option<Type>,
        pipeline: CallbackPipeline<'_>,
        consumption: Consumption,
        join: Option<&mut RowJoin<'_>>,
    ) -> Result<Prepared, String> {
        let filter = matches!(
            pipeline,
            CallbackPipeline::Filter
                | CallbackPipeline::Adapter(
                    Adapter::FilterFalse | Adapter::DropWhile | Adapter::TakeWhile
                )
        );
        let starmap = matches!(pipeline, CallbackPipeline::Adapter(Adapter::StarMap));
        let bool_predicate = filter
            && call
                .arguments()
                .args()
                .first()
                .is_some_and(|arg| self.unshadowed_builtin(arg, "bool"));
        enum Callback<'e, 's> {
            Escape(ast::Expr<'e>),
            Builtin(ast::ExprName<'e>),
            Written(ItemCallback<'e, 's>),
        }
        let join = join.filter(|_| matches!(&pipeline, CallbackPipeline::MapBuiltin { converter, .. } if converter.id() == "str"));
        let (callback, source) = if let CallbackPipeline::MapBuiltin {
            converter, source, ..
        } = pipeline
        {
            self.reject_builtin_keywords(call)?;
            let mut source = self.pull_source(source, None, consumption, join.is_some())?;
            if matches!(converter.id(), "type" | "str")
                && let Iteration::Container {
                    iterable,
                    items: false,
                } = &mut source
                && self.types.is_plain_tuple(iterable.ty)
                && self.types.fields(iterable.ty).is_some_and(|fields| {
                    !fields.is_empty() && self.types.tuple_iteration_element(&fields).is_none()
                })
                && self.object_value_supported(iterable.ty)
            {
                // A mixed tuple carries its original layout. Let the erased
                // cursor project each field before type() or str().
                *iterable = std::mem::replace(iterable, Expr::none()).into_object_value();
            }
            (Callback::Builtin(converter), source)
        } else if matches!(pipeline, CallbackPipeline::Map)
            && let Some([op, source]) = call.arguments().args().as_array()
            && self.resolve(op) == Some(Binding::Intrinsic(Intrinsic::RegexEscape))
        {
            self.reject_builtin_keywords(call)?;
            (
                Callback::Escape(op),
                self.pull_source(source, None, consumption, false)?,
            )
        } else {
            let Some([operand, source]) = call.arguments().args().as_array() else {
                return Err(error(
                    self.source,
                    &call,
                    "this iterator requires a callback and one concrete iterable",
                ));
            };
            if !call.arguments().keywords().is_empty() {
                return Err(error(
                    self.source,
                    &call,
                    "this iterator requires positional arguments",
                ));
            }
            let callback = if bool_predicate {
                ItemCallback::Value(Expr::none())
            } else {
                self.item_callback(operand)?
            };
            let callback_input = match &callback {
                ItemCallback::Value(value)
                    if self.types.index_callable_signature(value.ty).is_none() =>
                {
                    self.types
                        .signature(value.ty)
                        .and_then(|(params, _)| match params.as_slice() {
                            [item] => Some(*item),
                            _ => None,
                        })
                }
                ItemCallback::Function(_, signature) if signature.params.len() == 1 => self
                    .inference
                    .map_or(Some(signature.params[0].ty), |inference| {
                        inference.parameter(signature.id, 0)
                    }),
                _ => None,
            };
            // The destination describes surviving values. The truth predicate may
            // still receive None from a generator, list display, or nested pipeline.
            // The internal len argument frame belongs to the call, not the source iterable.
            let callback_input =
                callback_input.filter(|ty| !starmap && !self.types.is_len_argument(*ty));
            let input_hint = callback_input.or_else(|| {
                if matches!(pipeline, CallbackPipeline::Filter) && matches!(&callback, ItemCallback::Value(callback) if callback.ty == Type::None) {
                    element.map(|ty| self.types.optional(ty))
                } else {
                    filter.then_some(element).flatten()
                }
            });
            // An eager consumer pulls the written items of a fresh literal sequence.
            // Carry the parameter's declaration to those coercions only. A mutable
            // source, short-circuiting consumer or inner adapter can change which
            // items reach the callback. A filter destination describes its output.
            let source = if consumption == Consumption::Eager
                && let Some(item) = callback_input
                && self.literal_callback_items(source)
                && let Some(ty) = self.expansion_hint(source, item)
                && let Some(declaration) = (match &callback {
                    ItemCallback::Function(_, signature) => {
                        signature.positional_declaration(0, item, 1)
                    }
                    ItemCallback::Value(value) => self.item_declaration(operand, value, item),
                    ItemCallback::Lambda(_) => None,
                }) {
                let value = self.expr_expected_from(source, ty, Some(declaration))?;
                self.iteration_value(value, false, &source)?
            } else {
                self.pull_source(source, input_hint, consumption, false)
                    .map_err(|failure| {
                        // A layout hint for a fresh literal cannot impose the
                        // parameter contract of an inferred or unpulled callback.
                        if callback_input.is_some()
                            && crate::modules::inert_literal(source)
                            && matches!(&failure, Failure::Diagnostic(d)
                            if d.kind == Kind::ExactType && d.operand_declaration().is_none())
                        {
                            failure.classify(Kind::UnsupportedRepresentation)
                        } else {
                            failure
                        }
                    })?
            };
            (Callback::Written(callback), source)
        };
        let row = join.as_ref().and_then(|_| self.join_candidate(&source));
        let mut input = self.prepare_iteration(source, &call, false)?;
        let input_type = self.locals[input.value];
        let (operation, truth_filter) = match callback {
            Callback::Escape(site) => (
                self.escape_regex_value(self.local(input.value), site)?,
                false,
            ),
            Callback::Builtin(name) => {
                let item = self.local(input.value);
                let mut operation = match name.id() {
                    "type" => self
                        .value_class(item)
                        .ok_or_else(|| self.unsupported_builtin("map(type, ...)", &call))?,
                    "tuple" => self.iterable_tuple(&item, &call)?.ok_or_else(|| {
                        error(
                            self.source,
                            &call,
                            "map(tuple, ...) requires concrete iterable elements",
                        )
                    })?,
                    "ord" => self.ordinal(item, &call)?,
                    "int" => self.consumer_value(item, true, &call)?,
                    _ if item.ty == Type::Str => item,
                    _ if matches!(
                        item.ty,
                        Type::Path
                            | Type::Class(_)
                            | Type::CompletedProcess(..)
                            | Type::Int
                            | Type::Bool
                            | Type::Float
                            | Type::None
                            | Type::Bytes
                            // Keep each erased item's runtime kind through
                            // the ordinary checked str() operation.
                            | Type::ObjectValue
                    ) || join.is_some() && item.ty == self.types.string_or_int() =>
                    {
                        self.checked_string(item, call)?
                    }
                    _ => {
                        return Err(error(
                            self.source,
                            &call,
                            "map(str, ...) requires values with a supported string conversion",
                        ));
                    }
                };
                if let Some(join) = join {
                    join.check(self, row, input.value, &mut operation);
                }
                (operation, false)
            }
            Callback::Written(ItemCallback::Lambda(lambda)) if filter => (
                // The predicate cannot escape. Read captured slots on each
                // pull, after input advancement and evaluation of any default.
                self.immediate_lambda(lambda, vec![self.local(input.value)])?,
                false,
            ),
            Callback::Written(callback) if starmap => (
                self.starmap_callback(&mut input, callback, element, call)?,
                false,
            ),
            Callback::Written(callback) => {
                let callback =
                    callback.bind(self, input_type, if filter { None } else { element })?;
                let truth_filter = bool_predicate
                    || matches!(
                        pipeline,
                        CallbackPipeline::Filter | CallbackPipeline::Adapter(Adapter::FilterFalse)
                    ) && callback.ty == Type::None;
                let operation = if truth_filter {
                    input.evaluate.insert(0, Statement::Expr(callback));
                    self.local(input.value)
                } else {
                    self.apply_item_callback(&mut input, callback, 0, "this iterator", call)?
                        .0
                };
                (operation, truth_filter)
            }
        };
        input.evaluate.append(&mut input.acquire);
        if filter {
            let ready = self.hidden(Type::Bool);
            let mut step = std::mem::take(&mut input.next);
            let mut again = not(self.local(ready));
            let mut keep = vec![Statement::Assign(ready, Expr::boolean(true))];
            let mut discard = vec![Statement::Clear(input.value)];
            let mut test = self.test_truth(operation, &call)?;
            match pipeline {
                CallbackPipeline::Adapter(Adapter::FilterFalse) => test = not(test),
                CallbackPipeline::Adapter(Adapter::DropWhile | Adapter::TakeWhile) => {
                    let boundary = self.hidden(Type::Bool);
                    input
                        .evaluate
                        .push(Statement::Assign(boundary, Expr::boolean(false)));
                    input.clear.push(boundary);
                    let crossed = Statement::Assign(boundary, Expr::boolean(true));
                    if matches!(pipeline, CallbackPipeline::Adapter(Adapter::DropWhile)) {
                        test = Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Boolean(false, vec![self.local(boundary), not(test)]),
                        };
                        keep.push(crossed);
                    } else {
                        again = Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Boolean(true, vec![again, not(self.local(boundary))]),
                        };
                        discard.push(crossed);
                    }
                }
                _ => {}
            }
            let mut predicate = vec![Statement::If(test, keep, discard)];
            if consumption != Consumption::RequiredNext {
                predicate = catch_stop_iteration(
                    self.types,
                    predicate,
                    vec![Statement::Clear(input.value), Statement::Break],
                );
            }
            step.push(Statement::If(
                self.local(input.ready),
                predicate,
                vec![Statement::Break],
            ));
            input.next = vec![
                Statement::Clear(input.value),
                Statement::Assign(ready, Expr::boolean(false)),
                Statement::While(again, step, Vec::new()),
            ];
            input.ready = ready;
            input.clear.push(ready);
            if truth_filter
                && matches!(pipeline, CallbackPipeline::Filter)
                && let Some(payload) = self.types.payload(input_type)
            {
                let value = self.hidden(payload);
                input.next.push(Statement::If(
                    self.local(ready),
                    vec![
                        Statement::Assign(
                            value,
                            Expr {
                                ty: payload,
                                kind: ExprKind::Unwrap(Box::new(self.local(input.value))),
                            },
                        ),
                        Statement::Clear(input.value),
                    ],
                    Vec::new(),
                ));
                input.next.insert(0, Statement::Clear(value));
                input.value = value;
                input.clear.push(value);
            }
        } else {
            // These converters receive an already pulled item. A direct call, a
            // descriptor, or a conversion with user callbacks can end map.__next__.
            let catches_stop = match &operation.kind {
                ExprKind::Local(_) => false,
                ExprKind::Builtin(builtin, values)
                    if values
                        .iter()
                        .all(|value| matches!(value.kind, ExprKind::Local(_))) =>
                {
                    !builtin.contract(values).preserves_owners()
                }
                _ => true,
            };
            let value = self.hidden(operation.ty);
            let mut store = vec![Statement::Assign(value, operation)];
            let ready = (catches_stop && consumption != Consumption::RequiredNext).then(|| {
                let ready = self.hidden(Type::Bool);
                input
                    .next
                    .push(Statement::Assign(ready, self.local(input.ready)));
                ready
            });
            if let Some(ready) = ready {
                store = catch_stop_iteration(
                    self.types,
                    store,
                    vec![Statement::Assign(ready, Expr::boolean(false))],
                );
                input.ready = ready;
            }
            store.push(Statement::Clear(input.value));
            input
                .next
                .push(Statement::If(self.local(input.ready), store, Vec::new()));
            input.next.insert(0, Statement::Clear(value));
            input.value = value;
            input.elementless = false;
            input.clear.push(value);
            input.clear.extend(ready);
        }
        Ok(input)
    }

    /// Select the written callback before a later argument can replace it.
    fn item_callback<'e>(
        &mut self,
        expression: ast::Expr<'e>,
    ) -> Result<ItemCallback<'e, 's>, String> {
        if let ast::ExprKind::Lambda(lambda) = expression.classify() {
            return Ok(ItemCallback::Lambda(lambda));
        }
        if let Some(Binding::Definition(definition)) = self.resolve(expression)
            && let Some(signature) = self.functions.get(&definition)
        {
            return Ok(ItemCallback::Function(expression, signature));
        }
        let value = if let Some(binding) = self.local_function_binding(expression) {
            self.local_callback(binding, expression)?
        } else {
            self.expr(expression)?
        };
        if matches!(value.ty, Type::Unrepresented | Type::ObjectValue) {
            return Err(self.unsupported_builtin("a live iterator callback", &expression));
        }
        Ok(ItemCallback::Value(value))
    }

    /// Invokes fixed functions directly and captures a dynamic or bound callable
    /// once, at its position in the constructor's argument evaluation.
    fn apply_item_callback(
        &mut self,
        input: &mut Prepared,
        callback: Expr,
        evaluation_index: usize,
        consumer: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<(Expr, Option<usize>), String> {
        if let Type::StrDescriptor(method) = callback.ty {
            // Evaluate the descriptor at construction and apply it only when an item is pulled.
            let item = self.local(input.value);
            if matches!(item.ty, Type::Class(_) | Type::Enum(_))
                || (!matches!(item.ty, Type::Str | Type::StrLiteral(_))
                    && self.exact_argument_type_name(item.ty).is_none())
            {
                return Err(self.unsupported_builtin("str descriptor callback", &call));
            }
            let slot = self.hidden(callback.ty);
            input
                .evaluate
                .insert(evaluation_index, Statement::Assign(slot, callback));
            input.clear.push(slot);
            let bound = crate::syntax::rebind_call(call, call.func(), call.arguments().args(), []);
            let result = self.apply_str_descriptor(
                bound.root(),
                self.local(slot),
                method,
                item,
                &call,
                Default::default(),
            )?;
            return Ok((result, Some(slot)));
        }
        let message = || {
            error(
                self.source,
                &call,
                &format!("{consumer} requires a callable with one positional parameter"),
            )
        };
        let (params, returns) = self.types.signature(callback.ty).ok_or_else(message)?;
        let [parameter] = params.as_slice() else {
            return Err(message());
        };
        let item = self.local(input.value);
        let argument = if self.types.is_len_argument(*parameter) {
            if let Some(binding) = self.fixed_len(&callback)
                && let Some(op) = sys::native_len(item.ty)
            {
                if let callables::FixedLen::Global = binding {
                    input
                        .evaluate
                        .insert(evaluation_index, Statement::Expr(callback));
                }
                let result = Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(op, vec![item]),
                };
                return Ok((result, None));
            }
            if matches!(item.ty, Type::None | Type::Bool | Type::Int) {
                return Err(error(
                    self.source,
                    &call,
                    "len callback requires items with a length",
                ));
            }
            self.pack_len_value(item, &call)?
        } else if self.types.index_callable_signature(callback.ty).is_some() {
            self.index_value(item, &call)?
        } else {
            self.coerce(item, *parameter, &call)?
        };
        let args = ir::CallArgs::positional(vec![argument]);
        Ok(self.invoke_pipeline(input, callback, evaluation_index, args, returns))
    }

    fn invoke_pipeline(
        &mut self,
        input: &mut Prepared,
        callback: Expr,
        evaluation_index: usize,
        args: ir::CallArgs,
        returns: Type,
    ) -> (Expr, Option<usize>) {
        if matches!(returns, Type::Coroutine(_)) {
            let slot = self.hidden(callback.ty);
            input
                .evaluate
                .insert(evaluation_index, Statement::Assign(slot, callback));
            input.clear.push(slot);
            return (
                self.indirect_coroutine(self.local(slot), args.values, returns),
                Some(slot),
            );
        }
        let direct = match &callback.kind {
            ExprKind::Callable {
                function,
                receiver: None,
            }
            | ExprKind::Builtin(Builtin::StaticFunction(function), _) => Some(*function),
            _ => None,
        };
        let (kind, captured) = if let Some(function) = direct {
            self.calls.insert(function);
            (ExprKind::Call(function, args), None)
        } else {
            let slot = self.hidden(callback.ty);
            input
                .evaluate
                .insert(evaluation_index, Statement::Assign(slot, callback));
            input.clear.push(slot);
            (
                ExprKind::Invoke {
                    callable: Box::new(self.local(slot)),
                    args,
                },
                Some(slot),
            )
        };
        (Expr { ty: returns, kind }, captured)
    }

    /// A pull can replace bindings established by a later consumer argument.
    pub(super) fn forget_pull_writes(&mut self, input: &Prepared) {
        for slot in &input.writes {
            self.narrowed.remove_mut(slot);
            self.assigned
                .set_type_source(*slot, self.declared_slots.get(slot).copied());
        }
    }

    /// A source loop owns its complete pipeline across break, return, and error.
    /// Normal exhaustion drops the iterator before the user-visible else suite.
    pub(super) fn lower_prepared_iteration(
        &mut self,
        target: ast::Expr<'_>,
        mut input: Prepared,
        orelse: ast::Suite<'_>,
        before_iteration: Vec<Statement>,
        lower_body: impl FnOnce(&mut Self, &mut Vec<Statement>) -> Result<bool, String>,
    ) -> Result<(Vec<Statement>, bool), String> {
        self.forget_pull_writes(&input);
        let before = self.assigned.clone();
        let mut facts = self.narrowed.clone();
        let binding = input.bind_loop_target(self, target)?;
        assignments::forget_binding_writes(&mut facts, binding);
        self.loop_breaks.push(None);
        let emit = lower_body(self, &mut input.next)?;
        let breaks = self.loop_breaks.pop().unwrap();
        self.assigned.after_iteration(before);
        self.narrowed = facts;
        let (orelse, falls) = self.loop_else(orelse, breaks, true)?;
        if !emit {
            return Ok((Vec::new(), falls));
        }
        let mut output = input.loop_suite(orelse, before_iteration);
        if !self.graph.plain_native
            && let [scope] = output.as_mut_slice()
        {
            self.fuse_dictionary_reads(scope);
        }
        Ok((output, falls))
    }

    /// A statically empty tuple can adopt its consumer's element layout because
    /// it has no item-producing branch that could violate that representation.
    pub(super) fn hint_empty_iteration(&mut self, input: &Prepared, element: Option<Type>) {
        if input.elementless
            && let Some(element) = element
        {
            self.locals[input.value] = element;
        }
    }

    /// Limit native comparisons to layouts with Python-compatible ordering.
    /// In particular an enum's storage word need not describe its value order.
    fn extremum_ordered(&self, ty: Type) -> bool {
        let primitive = |t| matches!(t, Type::Int | Type::Str | Type::Bytes | Type::Bool);
        primitive(ty)
            || ty == Type::Float
            || (matches!(ty, Type::Union(_)) && ty == self.types.int_or_float())
            || ty.is_posix_path()
            || self.types.var_tuple_element(ty).is_some_and(primitive)
            || (self.types.is_plain_tuple(ty)
                && self
                    .types
                    .fields(ty)
                    .is_some_and(|fields| fields.into_iter().all(primitive)))
    }

    fn improves(&mut self, order: Compare, candidate: Expr, best: Expr) -> Expr {
        if matches!(candidate.ty, Type::Union(_)) && candidate.ty == self.types.int_or_float() {
            return self
                .number_comparison(&[candidate, best], &[order.operator()])
                .expect("orderable number union");
        }
        if candidate.ty != Type::Bool {
            return compare(order, candidate, best);
        }
        // A signed one-bit comparison would reverse the Python order.
        let (first, second) = if matches!(order, Compare::Less) {
            (best, candidate)
        } else {
            (candidate, best)
        };
        Expr {
            ty: Type::Bool,
            kind: ExprKind::Boolean(true, vec![first, not(second)]),
        }
    }

    /// Keep the original item and its key separately. A key can observe
    /// mutation, raise, or return an owner unrelated to the selected item.
    fn keyed_extremum(
        &mut self,
        call: ast::ExprCall<'_>,
        source: ast::Expr<'_>,
        name: &str,
        order: Compare,
    ) -> Result<Expr, String> {
        let iteration = self.expansion_input(source, None)?;
        let mut input = self.prepare_iteration(iteration, &source, false)?;
        let element = self.locals[input.value];
        let empty = self.hidden(Type::Bool);
        let best = self.hidden(element);
        let mut clear = vec![empty, best];
        let mut default = None;
        let mut key = None;
        // Evaluate the source followed by keyword expressions in written
        // order. Iterator acquisition and all calls to the key come later.
        for kw in call.arguments().keywords() {
            match kw.arg().as_deref() {
                Some("default") if default.is_none() => {
                    let value = self.expr_expected(kw.value(), element)?;
                    let slot = self.hidden(element);
                    input.evaluate.push(Statement::Assign(slot, value));
                    clear.push(slot);
                    default = Some(slot);
                }
                Some("key") if key.is_none() => {
                    let position = input.evaluate.len();
                    key = Some(match self.item_callback(kw.value())? {
                        ItemCallback::Lambda(lambda) => {
                            self.forget_pull_writes(&input);
                            self.immediate_lambda(lambda, vec![self.local(input.value)])?
                        }
                        callback => {
                            let callback = callback.bind(self, element, None)?;
                            if callback.ty == Type::None {
                                input.evaluate.push(Statement::Expr(callback));
                                self.local(input.value)
                            } else {
                                self.apply_item_callback(
                                    &mut input, callback, position, name, call,
                                )?
                                .0
                            }
                        }
                    });
                }
                _ => {
                    return Err(error(
                        self.source,
                        &kw,
                        "expected one key and an optional default",
                    ));
                }
            }
        }
        self.forget_pull_writes(&input);
        let key = key.expect("key selected by extremum_call");
        let ty = key.ty;
        if !self.extremum_ordered(ty) {
            return Err(error(
                self.source,
                &call,
                "min and max require an orderable key",
            ));
        }
        let candidate = self.hidden(ty);
        let winning_key = self.hidden(ty);
        input.clear.extend([candidate, winning_key]);
        let improves = self.improves(order, self.local(candidate), self.local(winning_key));
        input.next.extend([
            Prepared::exhaust_if_empty(self.local(input.ready)),
            Statement::Assign(candidate, key),
            Statement::If(
                Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Boolean(false, vec![self.local(empty), improves]),
                },
                vec![
                    Statement::Assign(winning_key, self.local(candidate)),
                    Statement::Assign(best, self.local(input.value)),
                    Statement::Assign(empty, Expr::boolean(false)),
                ],
                Vec::new(),
            ),
            Statement::Clear(candidate),
            Statement::Clear(input.value),
        ]);
        let mut body = vec![Statement::Assign(empty, Expr::boolean(true))];
        body.extend(input.loop_suite(Vec::new(), Vec::new()));
        let fallback = match default {
            Some(slot) => Statement::Assign(best, self.local(slot)),
            None => raise_value_error(format!("{name}() iterable argument is empty")),
        };
        body.push(Statement::If(self.local(empty), vec![fallback], Vec::new()));
        Ok(Expr {
            ty: element,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(best)),
                clear,
            },
        })
    }

    /// Reduce homogeneous operands in one pass, retaining the first equal item.
    pub(super) fn extremum_call(
        &mut self,
        call: ast::ExprCall<'_>,
        minimum: bool,
    ) -> Result<Expr, String> {
        let name = if minimum { "min" } else { "max" };
        let order = if minimum {
            Compare::Less
        } else {
            Compare::Greater
        };
        if call.arguments().args().len() >= 2 {
            self.reject_builtin_keywords(call)?;
            let args = call
                .arguments()
                .args()
                .iter()
                .map(|arg| self.expr_expected_or(arg, Type::Int, Some(Type::Float)))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let ty = args[0].ty;
            for (value, node) in args.iter().zip(call.arguments().args().iter()).skip(1) {
                self.expect(ty, value.ty, &node)?;
            }
            let operation = if ty == Type::Float {
                Builtin::FloatExtremum { minimum }
            } else {
                Builtin::IntExtremum { minimum }
            };
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(operation, args),
            });
        }
        if let Some([source]) = call.arguments().args().as_array()
            && !matches!(source.classify(), ast::ExprKind::Starred(_))
            && call
                .arguments()
                .keywords()
                .iter()
                .any(|kw| kw.arg().as_deref() == Some("key"))
            && self.unshadowed_builtin(call.func(), name)
        {
            return self.keyed_extremum(call, source, name, order);
        }
        let mut default = None;
        let input = match (call.arguments().args(), call.arguments().keywords()) {
            (items0, items1)
                if let Some([source]) = items0.as_array()
                    && let Some([]) = items1.as_array()
                    && !matches!(source.classify(), ast::ExprKind::Starred(_)) =>
            {
                // An empty display still needs a concrete layout to raise ValueError.
                // A nonempty display or generator supplies its own element type.
                let empty = self.empty_argument_type(source).is_some()
                    || ["list", "dict", "set"]
                        .iter()
                        .any(|name| self.empty_constructor(source, name));
                Some(self.expansion_input(source, empty.then_some(Type::Int))?)
            }
            (items0, items1)
                if let Some([source]) = items0.as_array()
                    && let Some([keyword]) = items1.as_array()
                    && keyword.arg().as_deref() == Some("default")
                    && !matches!(
                        source.classify(),
                        ast::ExprKind::Starred(_) | ast::ExprKind::Generator(_)
                    )
                    && self.unshadowed_builtin(call.func(), name) =>
            {
                let iterable = self.expr(source)?;
                let value = self.expr(keyword.value())?;
                if self.extremum_ordered(value.ty)
                    && self.types.iteration_element(iterable.ty, false) == Some(value.ty)
                {
                    default = Some(value);
                    Some(self.iteration_value(iterable, false, &source)?)
                } else {
                    None
                }
            }
            _ => None,
        };
        let Some(input) = input else {
            self.reject_builtin_keywords(call)?;
            return Err(error(
                self.source,
                &call,
                &format!("{name} requires at least two like-typed numbers or one numeric iterable"),
            ));
        };
        let element = if let Some(value) = &default {
            value.ty
        } else {
            let item = match &input {
                Iteration::Range(_) => Some(Type::Int),
                Iteration::Prepared(p) => Some(self.locals[p.value]),
                Iteration::Container { iterable, items } => self
                    .types
                    .iteration_element(iterable.ty, *items)
                    .or_else(|| {
                        let fields = self.types.fields(iterable.ty)?;
                        self.types.tuple_iteration_element(&fields)
                    }),
            };
            // Empty tuples never yield. All actual items are checked below.
            item.filter(|&ty| self.extremum_ordered(ty))
                .unwrap_or(Type::Int)
        };
        let best = self.hidden(element);
        let empty = self.hidden(Type::Bool);
        let mut clear = vec![empty, best];
        let mut body = vec![Statement::Assign(empty, Expr::boolean(true))];
        let no_default = default.is_none();
        let input = if let Some(value) = default {
            let input = self.capture_consumer_input(input, &mut body, &mut clear);
            body.push(Statement::Assign(best, value));
            input
        } else {
            input
        };
        body.extend(self.expand_items(input, &call, |checker, item| {
            checker.expect(element, item.ty, &call)?;
            let better = Expr {
                ty: Type::Bool,
                kind: ExprKind::Boolean(
                    false,
                    vec![
                        checker.local(empty),
                        checker.improves(order, item.clone(), checker.local(best)),
                    ],
                ),
            };
            Ok(vec![Statement::If(
                better,
                vec![
                    Statement::Assign(best, item),
                    Statement::Assign(empty, Expr::boolean(false)),
                ],
                Vec::new(),
            )])
        })?);
        if no_default {
            body.push(Statement::If(
                self.local(empty),
                vec![raise_value_error(format!(
                    "{name}() iterable argument is empty"
                ))],
                Vec::new(),
            ));
        }
        Ok(Expr {
            ty: element,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(best)),
                clear,
            },
        })
    }

    /// Quantifiers consume truth values immediately and never pull after their
    /// deciding element. Fixed tuples preserve eager field evaluation first.
    pub(super) fn quantifier_call(
        &mut self,
        call: ast::ExprCall<'_>,
        all: bool,
    ) -> Result<Expr, String> {
        if !call.arguments().keywords().is_empty() || call.arguments().args().len() != 1 {
            return Err(error(
                self.source,
                &call,
                "any and all require one positional iterable",
            ));
        }
        let source = &call.arguments().args().at(0);
        let input = self.expansion_input(*source, None)?;
        let result = self.hidden(Type::Bool);
        let mut body = vec![Statement::Assign(result, Expr::boolean(all))];
        let mut clear = vec![result];
        if let Iteration::Container {
            iterable,
            items: false,
        } = &input
            && let Some(fields) = self.types.fields(iterable.ty)
        {
            let captured = self.hidden(iterable.ty);
            clear.push(captured);
            body.push(Statement::Assign(captured, iterable.clone()));
            for (index, ty) in fields.into_iter().enumerate() {
                let value = self.test_truth(
                    Expr {
                        ty,
                        kind: ExprKind::Field(Box::new(self.local(captured)), index),
                    },
                    &call,
                )?;
                body.push(Statement::If(
                    if all {
                        self.local(result)
                    } else {
                        not(self.local(result))
                    },
                    vec![Statement::Assign(result, value)],
                    Vec::new(),
                ));
            }
        } else {
            body.extend(self.expand_items(input, &call, |checker, value| {
                let value = checker.test_truth(value, &call)?;
                let deciding = if all { not(value) } else { value };
                Ok(vec![Statement::If(
                    deciding,
                    vec![
                        Statement::Assign(result, Expr::boolean(!all)),
                        Statement::Break,
                    ],
                    Vec::new(),
                )])
            })?);
        }
        Ok(Expr {
            ty: Type::Bool,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(result)),
                clear,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_iteration_and_unpacking_check_the_following_contracts() {
        use crate::frontend::{Kind, lower_with_caller_cache};
        use crate::modules::SourceGraph;

        for (body, location) in [
            (
                "    for x in manager:\n        values: list[int] = [3]\n        values.append(True)",
                "4:23",
            ),
            (
                "    x: int = 2\n    for x in manager:\n        pass\n    values: list[int] = [3]\n    values.append(True)",
                "6:19",
            ),
            (
                "    x: int = 2\n    for _, x in zip([1], manager):\n        pass\n    values: list[int] = [3]\n    values.append(True)",
                "6:19",
            ),
            (
                "    for x in map(int, manager):\n        values: list[int] = [3]\n        values.append(True)",
                "4:23",
            ),
            (
                "    a, (b, *tail) = manager\n    values: list[int] = [3]\n    values.append(True)",
                "4:19",
            ),
        ] {
            let input = if body.contains("*tail") {
                "(1, (2, 3))"
            } else {
                "[1]"
            };
            let source = format!("def check(manager):\n{body}\ncheck({input})\n");
            let mut graph = SourceGraph::single(&source).unwrap();
            let Err(error) = lower_with_caller_cache(&mut graph, None) else {
                panic!("expected a checked list operand");
            };
            assert_eq!(error.kind, Kind::ExactType);
            assert!(error.to_string().contains(location), "{error}");
        }
    }
}
