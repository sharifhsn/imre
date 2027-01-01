//! Binds closed signatures without conflating argument evaluation and ABI order.

use std::ops::ControlFlow;

use super::*;

/// A container literal or set operation has a definition-time identity,
/// including when its members come from imported names. Store one result
/// and borrow it from every call site that omits the argument.
pub(super) fn captured_default(types: &Types, ty: Type, value: ast::Expr<'_>) -> bool {
    if types.collection_item(ty).is_some() {
        // The annotation describes the consumer, not the default's
        // owner. Capture a named list, tuple or set once, in source order.
        return matches!(
            value.classify(),
            ast::ExprKind::Name(_) | ast::ExprKind::List(_) | ast::ExprKind::Set(_)
        ) || matches!(value.classify(), ast::ExprKind::Tuple(tuple) if !tuple.elts().is_empty());
    }
    match ty {
        Type::Set(_) => {
            matches!(
                value.classify(),
                ast::ExprKind::Set(_) | ast::ExprKind::Name(_)
            ) || matches!(value.classify(), ast::ExprKind::BinOp(op)
                if matches!(op.op(), ast::Operator::BitOr | ast::Operator::BitAnd | ast::Operator::Sub))
        }
        Type::Tuple(_) | Type::VarTuple(_) => matches!(value.classify(), ast::ExprKind::Tuple(_)),
        _ => false,
    }
}

pub(super) fn stored_defaults<'a>(
    types: &Types,
    function: ast::StmtFunctionDef<'a>,
    signature: &'a Signature,
) -> impl Iterator<Item = (usize, Type, ast::Expr<'a>)> {
    function
        .parameters()
        .iter_non_variadic()
        .zip(&signature.params)
        .enumerate()
        .filter_map(move |(i, (param, native))| {
            let expr = param.default()?;
            (function.decorator_list().is_empty()
                && param.annotation().is_some()
                && captured_default(types, native.ty, expr))
            .then_some((i, native.ty, expr))
        })
}

pub(super) fn has_entry_defaults(
    types: &Types,
    graph: &SourceGraph,
    signatures: &HashMap<DefinitionId, Signature>,
) -> bool {
    signatures.iter().any(|(id, sig)| {
        if id.module != graph.entry
            || !sig.params.iter().any(|p| {
                matches!(p.ty, Type::Set(_) | Type::Tuple(_) | Type::VarTuple(_))
                    || types.collection_item(p.ty).is_some()
            })
        {
            return false;
        }
        let body = &graph.modules[id.module].parsed.syntax().body();
        matches!(body.get(id.statement).map(|node|node.classify()), Some(ast::StmtKind::FunctionDef(def))
            if stored_defaults(types, def, sig).next().is_some())
    })
}

/// Adapters have no closure environment. Only scalar literals and their
/// optional representations can be copied into a fresh call body.
pub(super) fn literal_default(value: &Expr) -> bool {
    match &value.kind {
        ExprKind::Int(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::Float(_)
        | ExprKind::Bytes(_)
        | ExprKind::None => true,
        ExprKind::Present(v) | ExprKind::Absent(v) => literal_default(v),
        _ => false,
    }
}

/// Loading a default from module storage is valid only when the name
/// still denotes the exact object captured at definition time. Mutations
/// of that object are visible through the default on every later call.
pub(super) fn stable_default(
    graph: &SourceGraph,
    module: ModuleId,
    function: ast::StmtFunctionDef<'_>,
    value: ast::Expr<'_>,
    id: DefinitionId,
) -> bool {
    let unit = &graph.modules[module];
    if id.module != module
        || !unit.is_python_source()
        || unit.rebound_values.contains(&id.statement)
    {
        return false;
    }
    let ast::StmtKind::Assign(assign) = unit.parsed.syntax().body().at(id.statement).classify()
    else {
        return false;
    };
    let Some([target @ ast::ExprKind::Name(name)]) = assign
        .targets()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    assign.end() < function.start()
        && !graph.session.needs_mutable_slot(module, name.id())
        // A class body has its own use-def map. A name that skips the
        // class namespace can still resolve to one prior module assignment.
        // earlier_initializer also rejects possibly shadowed class locals.
        && (graph.session.has_binding_at(module, value, target.range(), &unit.parsed)
            || graph.earlier_initializer(module, value)
                .is_some_and(|initial| initial.is_same_node(assign.value())))
}

/// Evaluate the supplied call operands in order, then raise the checked TypeError.
pub(super) fn type_error(ty: Type, values: Vec<Expr>, message: String) -> Expr {
    type_error_message(ty, values, unpacking::string(message))
}

pub(super) fn type_error_message(ty: Type, values: Vec<Expr>, message: Expr) -> Expr {
    failed_call(ty, values, "TypeError", message)
}

pub(super) fn failed_call(ty: Type, mut values: Vec<Expr>, exception: &str, message: Expr) -> Expr {
    values.push(Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind(exception).unwrap(),
            message: Some(Box::new(message)),
        },
    });
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::RaiseException, values),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ParameterKind {
    PositionalOnly,
    PositionalOrKeyword,
    KeywordOnly,
    /// Internal bool immediately after an observed keyword-only option.
    /// It never participates in Python argument binding, even for **strings
    /// that happen to match the compiler's private name.
    ForwardedPresence,
    Variadic,
    KeywordRest,
}

impl ParameterKind {
    pub(super) fn fixed(parameters: ast::Parameters<'_>, index: usize) -> Self {
        if index
            < parameters
                .iter_positionals()
                .take_while(|p| p.is_positional_only())
                .count()
        {
            Self::PositionalOnly
        } else if index < parameters.iter_positionals().count() {
            Self::PositionalOrKeyword
        } else {
            Self::KeywordOnly
        }
    }

    fn fixed_slot(self) -> bool {
        matches!(
            self,
            Self::PositionalOnly | Self::PositionalOrKeyword | Self::KeywordOnly
        )
    }

    pub(super) fn accepts_positional(self) -> bool {
        matches!(self, Self::PositionalOnly | Self::PositionalOrKeyword)
    }

    /// An individual parameter can be known even when another slot is missing
    /// or follows a spread. Inference and dormant lexical checks use Ruff's
    /// partial lookups without claiming that the entire call binds.
    pub(super) fn known_argument<'a>(
        self,
        arguments: ast::Arguments<'a>,
        index: usize,
        name: &str,
    ) -> Option<ast::Expr<'a>> {
        match self {
            Self::PositionalOnly => arguments.find_positional(index),
            Self::PositionalOrKeyword => arguments.find_argument_value(name, index),
            Self::KeywordOnly => arguments.find_keyword(name).map(|kw| kw.value()),
            Self::Variadic | Self::KeywordRest | Self::ForwardedPresence => None,
        }
    }

    /// Construct a parameter for a builtin call signature.
    pub(super) fn parameter(self, name: &str, ty: Type, default: Option<Expr>) -> Parameter {
        Parameter {
            name: name.into(),
            ty,
            kind: self,
            default,
            sign_only: false,
        }
    }
}

pub(crate) fn known_declared_argument<'a>(
    arguments: ast::Arguments<'a>,
    parameters: ast::Parameters<'_>,
    index: usize,
    name: &str,
) -> Option<ast::Expr<'a>> {
    ParameterKind::fixed(parameters, index).known_argument(arguments, index, name)
}

/// Bind an explicit keyword before checking its value. A positional-only name
/// can still be collected by **kwargs without occupying its positional slot.
fn keyword_slot<'a>(
    parameters: impl Iterator<Item = (&'a str, ParameterKind)>,
    name: &str,
    rest: Option<usize>,
    occupied: impl FnOnce(usize) -> bool,
) -> std::result::Result<usize, String> {
    let fixed = parameters
        .enumerate()
        .find(|(_, (parameter, kind))| *parameter == name && kind.fixed_slot());
    match (fixed, rest) {
        (Some((index, (_, kind))), _) if kind != ParameterKind::PositionalOnly => {
            if occupied(index) {
                Err(format!("multiple values for argument {name:?}"))
            } else {
                Ok(index)
            }
        }
        (_, Some(index)) => Ok(index),
        (Some(_), None) => Err(format!("parameter {name:?} is positional-only")),
        (None, None) => Err(format!("unexpected keyword argument {name:?}")),
    }
}

type FixedOperand<'a> = (ast::Expr<'a>, Option<(&'a str, TextRange)>);

fn fixed_operand(arg: ast::ArgOrKeyword<'_>) -> FixedOperand<'_> {
    let keyword = arg.as_keyword().map(|kw| {
        (
            kw.arg().map(|id| id.as_str()).expect("fixed keyword"),
            kw.range(),
        )
    });
    (arg.value(), keyword)
}

/// Bind supplied values in evaluation order, leaving omitted slots for the caller. Checked
/// lowering and the initializer proof use different value consumers for the same
/// slots. Checking one supplied value can fail before a later binding error.
fn bind_fixed<'a, P, E, B>(
    operands: impl Iterator<Item = FixedOperand<'a>>,
    parameters: &[P],
    shape: impl Fn(&P) -> (&str, ParameterKind),
    offset: usize,
    mut bind: impl FnMut(usize, ast::Expr<'a>) -> std::result::Result<ControlFlow<B>, E>,
    error: impl Fn(TextRange, String) -> E,
) -> std::result::Result<ControlFlow<B, Vec<usize>>, E> {
    let mut order = vec![usize::MAX; parameters.len() + offset];
    if offset > 0 {
        order[0] = 0;
    }
    for (position, (value, keyword)) in operands.enumerate() {
        let index = match keyword {
            None => {
                if !parameters
                    .get(position)
                    .is_some_and(|p| shape(p).1.accepts_positional())
                {
                    return Err(error(value.range(), "too many positional arguments".into()));
                }
                position
            }
            Some((name, range)) => keyword_slot(parameters.iter().map(&shape), name, None, |i| {
                order[i + offset] != usize::MAX
            })
            .map_err(|reason| error(range, reason))?,
        };
        if let ControlFlow::Break(stop) = bind(index, value)? {
            return Ok(ControlFlow::Break(stop));
        }
        order[index + offset] = position + offset;
    }
    Ok(ControlFlow::Continue(order))
}

type SourceArgument<'a> = (ast::Parameter<'a>, ast::Expr<'a>);

pub(crate) struct FixedArguments<T, P> {
    pub(crate) supplied: Vec<T>,
    pub(crate) missing: Option<P>,
}

impl<T, P> FixedArguments<T, P> {
    fn complete(self) -> Option<Vec<T>> {
        self.missing.is_none().then_some(self.supplied)
    }
}

/// Bind fixed source operands after any formal supplied by the callable itself.
fn bind_source_arguments_after<'a>(
    call: ast::ExprCall<'a>,
    parameters: ast::Parameters<'a>,
    skip: usize,
) -> Option<FixedArguments<SourceArgument<'a>, ast::Parameter<'a>>> {
    if has_unpacking(call) {
        return None;
    }
    bind_source_operands(
        call.arguments().iter_source_order().map(fixed_operand),
        parameters,
        skip,
    )
}

/// Bind a selected source call, including flat tuple/list and string-keyed
/// dictionary displays. Borrow the original expressions in Python evaluation
/// order. Unknown expansions and repeated keys cannot prove a fixed binding.
pub(crate) fn fixed_display_call_arguments<'a>(
    call: ast::ExprCall<'a>,
    parameters: ast::Parameters<'a>,
    bound: bool,
) -> Option<Vec<SourceArgument<'a>>> {
    if bound
        && !parameters.any_positional_only()
        && parameters.iter_positional_or_keyword().next().is_none()
    {
        return None;
    }
    let skip = usize::from(bound);
    if !has_unpacking(call) {
        return bind_source_arguments_after(call, parameters, skip)?.complete();
    }
    let mut operands = Vec::new();
    for arg in imre_ast::evaluated_arguments(call.arguments()) {
        match arg {
            ast::ArgOrKeyword::Arg(expr) if let Some(star) = expr.as_starred_expr() => {
                let elements = star.value().as_list_or_tuple_elements()?;
                for value in elements {
                    if value.is_starred_expr() {
                        return None;
                    }
                    operands.push((value, None));
                }
            }
            ast::ArgOrKeyword::Keyword(kw) if kw.arg().is_none() => {
                for item in kw.value().as_dict_expr()?.items() {
                    let key = item.key.as_ref()?.as_string_literal_expr()?;
                    operands.push((item.value, Some((key.value().to_str(), key.range()))));
                }
            }
            _ => operands.push(fixed_operand(arg)),
        }
    }
    bind_source_operands(operands.into_iter(), parameters, skip)?.complete()
}

fn bind_source_operands<'a>(
    operands: impl Iterator<Item = FixedOperand<'a>>,
    parameters: ast::Parameters<'a>,
    skip: usize,
) -> Option<FixedArguments<SourceArgument<'a>, ast::Parameter<'a>>> {
    let fixed: Vec<_> = parameters
        .iter_non_variadic()
        .enumerate()
        .skip(skip)
        .map(|(i, p)| (p, ParameterKind::fixed(parameters, i)))
        .collect();
    supplied_fixed_parameters(
        operands,
        &fixed,
        |(p, k)| (p.name().as_str(), *k),
        |(p, _)| p.default().is_none().then_some(*p),
        |i, arg| (fixed[i].0, arg),
    )
}

/// Keep the first missing formal alongside the supplied values in evaluation order.
fn supplied_fixed_parameters<'a, P, T, M>(
    operands: impl Iterator<Item = FixedOperand<'a>>,
    parameters: &[P],
    shape: impl Fn(&P) -> (&str, ParameterKind),
    required: impl Fn(&P) -> Option<M>,
    mut value: impl FnMut(usize, ast::Expr<'a>) -> T,
) -> Option<FixedArguments<T, M>> {
    let mut supplied = Vec::with_capacity(operands.size_hint().0);
    let order = bind_fixed(
        operands,
        parameters,
        shape,
        0,
        |index, arg| {
            supplied.push(value(index, arg));
            Ok(ControlFlow::<()>::Continue(()))
        },
        |_, _| (),
    )
    .ok()?
    .continue_value()?;
    let missing = parameters
        .iter()
        .zip(order)
        .filter(|(_, slot)| *slot == usize::MAX)
        .find_map(|(p, _)| required(p));
    Some(FixedArguments { supplied, missing })
}

/// A builtin parameter that accepts either a positional or a keyword argument.
pub(super) fn parameter(name: &str, ty: Type, default: Option<Expr>) -> Parameter {
    ParameterKind::PositionalOrKeyword.parameter(name, ty, default)
}

#[derive(Clone)]
pub(super) struct Parameter {
    pub name: String,
    pub ty: Type,
    pub kind: ParameterKind,
    pub default: Option<Expr>,
    pub sign_only: bool,
}

fn observes_presence(params: &[Parameter], index: usize) -> bool {
    params
        .get(index + 1)
        .is_some_and(|p| p.kind == ParameterKind::ForwardedPresence)
}

/// A source call binds the declaration's parameters after any bound receiver.
pub(super) enum CallParameters<'a> {
    Source {
        signature: &'a Signature,
        skip: usize,
    },
    Constructor(&'a Signature, usize, &'a Expr),
    BoundInitializer(&'a Signature, DefinitionId),
    Slice(&'a [Parameter]),
}

#[derive(Clone, Copy)]
enum KeywordReceiver<'a> {
    Constructor(usize, &'a Expr),
    Initializer(DefinitionId),
}

/// Defaults have no user-visible effects or mutable identity. Checking them at
/// definition time also rejects unsupported defaults in never-called functions.
/// Only one optional sign on a numeric literal is accepted as an expression.
pub(super) fn scalar_default(
    expression: ast::Expr<'_>,
    expected: Type,
    types: &Types,
    source: &str,
) -> std::result::Result<Expr, String> {
    let mut value = scalar_literal(expression, source)?;
    let ty = value.ty;
    let concrete = types.payload(expected).unwrap_or(expected);
    if expected == Type::ObjectValue && ty == Type::None {
        return Ok(value.into_object_value());
    }
    if let Some(member) = literals::bool_member(types, concrete, &value) {
        value = literals::view(value, member);
    } else if literals::accepts(types, concrete, &value) {
        value = literals::view(value, concrete);
    }
    if types
        .members(concrete)
        .is_some_and(|members| members.contains(&value.ty))
    {
        value = Expr {
            ty: concrete,
            kind: ExprKind::Builtin(Builtin::UnionInject, vec![value]),
        };
    }
    if value.ty == expected {
        return Ok(value);
    }
    if let Some(payload) = types.payload(expected) {
        let kind = if ty == Type::None {
            Some(ExprKind::Absent(Box::new(value)))
        } else if value.ty == payload {
            Some(ExprKind::Present(Box::new(value)))
        } else {
            None
        };
        if let Some(kind) = kind {
            return Ok(Expr { ty: expected, kind });
        }
    }
    let expected = types.describe(expected, &|id| Type::Class(id).to_string());
    Err(diagnostic_message(
        source,
        &expression,
        &format!("default requires exact type {expected}, got {ty}"),
    ))
}

/// A scalar default also supplies an exact type for an unannotated parameter.
pub(crate) fn scalar_literal(
    expression: ast::Expr<'_>,
    source: &str,
) -> std::result::Result<Expr, String> {
    if let Some(literal) = literals::signed_number(expression, |ty| ty != Type::Unrepresented) {
        return Ok(literal);
    }
    literals::unsigned_scalar(expression, source)?.ok_or_else(|| {
        diagnostic_message(
            source,
            &expression,
            "defaults must be int, float, bool, str, bytes, or None literals; numbers may have one sign",
        )
    })
}

pub(super) fn starred(call: ast::ExprCall<'_>) -> bool {
    call.arguments()
        .args()
        .iter()
        .any(|arg| matches!(arg.classify(), ast::ExprKind::Starred(_)))
}

/// The value of a spread field is already checked when its fixed tuple is evaluated.
pub(super) enum Supplied<'a> {
    Source(ast::Expr<'a>),
    Field(Expr, ast::Expr<'a>),
}

impl<'a> Supplied<'a> {
    pub(super) fn site(&self) -> ast::Expr<'a> {
        match self {
            Self::Source(node) | Self::Field(_, node) => *node,
        }
    }

    pub(super) fn value(self, checker: &mut Checker<'_>) -> Result<Expr, String> {
        match self {
            Self::Source(node) => checker.expr(node),
            Self::Field(value, _) => Ok(value),
        }
    }

    pub(super) fn checked(
        self,
        checker: &mut Checker<'_>,
        ty: Type,
        sign_only: bool,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        self.check_with(
            checker,
            ty,
            sign_only,
            declaration,
            |checker, value, ty, site| checker.direct_value(value, site, ty, sign_only),
        )
    }

    /// Check an operand in context. The destination sees only its evaluated value.
    pub(super) fn check_with(
        self,
        checker: &mut Checker<'_>,
        ty: Type,
        sign_only: bool,
        declaration: Option<TypeDeclaration>,
        coerce: impl Fn(&Checker<'_>, Expr, Type, ast::Expr<'_>) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        if let Self::Source(node) = self
            && !sign_only
        {
            return checker.expr_in_context(node, ty, |_, _| false, coerce, declaration);
        }
        let node = self.site();
        let value = self.value(checker)?;
        coerce(checker, value, ty, node)
            .map_err(|error| error.expected_from(declaration, node.range()))
    }
}

/// Earlier operands and their source-to-formal permutation at a keyword spread.
struct MappingSlots<'a> {
    scope: &'a mut ArgumentScope,
    values: &'a mut Vec<Expr>,
    order: &'a mut [usize],
}

/// Roots source expressions in Python evaluation order while expanding fixed tuples.
#[derive(Default)]
pub(super) struct ArgumentScope {
    pub(super) body: Vec<Statement>,
    pub(super) clear: Vec<usize>,
}

impl ArgumentScope {
    /// Evaluate an unused argument in source order, including iterator
    /// construction, without pulling any items before the call raises.
    pub(super) fn discard(
        &mut self,
        checker: &mut Checker<'_>,
        argument: ast::Expr<'_>,
    ) -> Result<(), String> {
        let input = checker.expansion_input(argument, None)?;
        checker.capture_consumer_input(input, &mut self.body, &mut self.clear);
        Ok(())
    }

    pub(super) fn hold(&mut self, checker: &mut Checker<'_>, value: Expr) -> Expr {
        let slot = checker.hidden(value.ty);
        self.body.push(Statement::Assign(slot, value));
        self.clear.push(slot);
        checker.local(slot)
    }

    /// An eager operand raised before invocation. Root the evaluated prefix
    /// in call order and release it in stack order when the last operand unwinds.
    pub(super) fn stopped(
        checker: &mut Checker<'_>,
        prefix: Vec<Expr>,
        stop: Expr,
        returns: Type,
    ) -> Expr {
        let mut scope = Self::default();
        for value in prefix {
            scope.hold(checker, value);
        }
        scope.clear.reverse();
        scope.body.push(Statement::Expr(stop));
        // As for an unbound read, this slot supplies only the unreachable result layout.
        let unreachable = checker.hidden(returns);
        scope.clear.push(unreachable);
        scope.finish(checker.local(unreachable))
    }

    pub(super) fn spread(
        &mut self,
        checker: &mut Checker<'_>,
        argument: ast::ExprStarred<'_>,
    ) -> Result<Vec<Expr>, String> {
        let value = checker.expr(argument.value())?;
        let fields = checker.types.fields(value.ty).ok_or_else(|| {
            error(
                checker.source,
                &argument,
                "starred argument requires a fixed tuple",
            )
        })?;
        let tuple = self.hold(checker, value);
        Ok(fields
            .into_iter()
            .enumerate()
            .map(|(index, ty)| Expr {
                ty,
                kind: ExprKind::Field(Box::new(tuple.clone()), index),
            })
            .collect())
    }

    pub(super) fn finish(self, value: Expr) -> Expr {
        if self.body.is_empty() {
            return value;
        }
        Expr {
            ty: value.ty,
            kind: ExprKind::Scope {
                body: self.body,
                clear: self.clear,
                value: Box::new(value),
            },
        }
    }
}
/// Split off a single mapping only if every keyword belongs to the typed rest parameter.
pub(super) fn rest_keywords<'a>(
    call: ast::ExprCall<'a>,
    params: &[Parameter],
) -> (ast::NodeList<'a, ast::kind::Keyword>, Option<ast::Expr<'a>>) {
    let keywords = call.arguments().keywords();
    if let Some([spread]) = keywords.as_array()
        && spread.arg().is_none()
        && let Some((rest, positional)) = params.split_last()
        && rest.kind == ParameterKind::KeywordRest
        && positional.iter().all(|p| {
            matches!(
                p.kind,
                ParameterKind::PositionalOnly | ParameterKind::Variadic
            )
        })
    {
        return (Default::default(), Some(spread.value()));
    }
    (keywords, None)
}

/// A resolved native function can bind fixed named parameters from one trailing mapping.
pub(super) fn named_mapping<'a>(
    call: ast::ExprCall<'a>,
    params: &[Parameter],
) -> Option<ast::Expr<'a>> {
    let (last, explicit) = call.arguments().keywords().split_last()?;
    (last.arg().is_none()
        // No positional count is needed to bind named slots after a
        // pure *args pack. Preserve the fixed count for all other calls.
        && (!starred(call)
            || (matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Starred(_)]))
                && params.iter().any(|p| p.kind == ParameterKind::Variadic)
                && !params.iter().any(|p| p.kind.accepts_positional())))
        && explicit.iter().all(|kw| kw.arg().is_some())
        && params.iter().any(|p| {
            matches!(
                p.kind,
                ParameterKind::PositionalOrKeyword | ParameterKind::KeywordOnly
            )
        }))
    .then_some(last.value())
}

pub(super) fn unpacked_keywords(call: ast::ExprCall<'_>) -> bool {
    call.arguments()
        .keywords()
        .iter()
        .any(|keyword| keyword.arg().is_none())
}

pub(super) fn has_unpacking(call: ast::ExprCall<'_>) -> bool {
    starred(call) || unpacked_keywords(call)
}

pub(super) const UNSUPPORTED_UNPACKING: &str = "argument unpacking is unsupported";

/// Every dispatch route uses a closed signature, including methods reached
/// through iterable consumers before ordinary call-expression lowering.
pub(super) fn reject_unpacking(
    call: ast::ExprCall<'_>,
    source: &phase::Source,
) -> Result<(), String> {
    if has_unpacking(call) {
        return Err(error(source, &call, UNSUPPORTED_UNPACKING));
    }
    Ok(())
}

impl Checker<'_> {
    /// Format an unexpected keyword using the runtime's CPython spelling rules.
    pub(super) fn keyword_error_message(
        &self,
        prefix: String,
        key: impl Into<String>,
        candidates: Vec<Expr>,
    ) -> Expr {
        let tuple = Expr {
            ty: self.types.tuple(vec![Type::Str; candidates.len()]),
            kind: ExprKind::Tuple(candidates),
        };
        Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(
                Builtin::ExceptionKeywordSuggestion,
                vec![unpacking::string(prefix), unpacking::string(key), tuple],
            ),
        }
    }

    /// Evaluate the supplied arguments before raising a positional arity or
    /// keyword error. Only the spans belonging to this exact call are proved.
    pub(super) fn one_positional_error(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &str,
        parameter: &str,
        returns: Type,
    ) -> Result<Expr, String> {
        let args = &call.arguments();
        let message = if args.keywords().is_empty() {
            format!(
                "{name}() takes exactly one argument ({} given)",
                args.args().len()
            )
        } else {
            format!("{name}() takes no keyword arguments")
        };
        self.positional_argument_error(call, &[parameter], returns, unpacking::string(message))
    }

    pub(super) fn positional_argument_error(
        &mut self,
        call: ast::ExprCall<'_>,
        parameters: &[&str],
        returns: Type,
        message: Expr,
    ) -> Result<Expr, String> {
        let args = &call.arguments();
        self.graph
            .checked_missing_argument(self.module, call.range());
        for kw in args.keywords() {
            if kw
                .arg()
                .as_deref()
                .is_some_and(|name| parameters.contains(&name))
            {
                self.graph
                    .checked_positional_keyword(self.module, kw.range());
            }
        }
        self.graph
            .checked_keywords(self.module, args.keywords().iter().map(|node| node.range()));
        for argument in args.args().iter().skip(parameters.len()) {
            self.graph
                .checked_excess_argument(self.module, argument.range());
        }
        let mut values = Vec::new();
        for argument in args.args() {
            values.push(self.expr(argument)?);
        }
        for kw in args.keywords() {
            values.push(self.expr(kw.value())?);
        }
        Ok(type_error_message(returns, values, message))
    }

    /// Return a Python class name only when the concrete receiver type is known.
    pub(super) fn exact_argument_type_name(&self, ty: Type) -> Option<&str> {
        Some(match ty {
            Type::None => "NoneType",
            Type::Int => "int",
            Type::Bool => "bool",
            Type::Float => "float",
            Type::Bytes => "bytes",
            Type::ByteArray => "bytearray",
            Type::PlainObject => "object",
            Type::List(_) | Type::ListInt | Type::ByteOutput => "list",
            Type::Set(_) => "set",
            Type::Dict(_)
                if !self.types.is_counter(ty) && !self.types.is_default_sequence_dict(ty) =>
            {
                "dict"
            }
            Type::Tuple(_) if self.types.namedtuple_definition(ty).is_none() => "tuple",
            Type::Class(id)
                if self
                    .types
                    .concrete_subclasses(id)
                    .iter()
                    .all(|child| *child == Type::Class(id)) =>
            {
                &self.classes.declarations.definitions[id].name
            }
            Type::Enum(id) => &self.classes.declarations.definitions[id].name,
            _ => return None,
        })
    }

    /// Empty containers still have to be evaluated when a call rejects their type.
    pub(super) fn evaluated_argument(&mut self, arg: ast::Expr<'_>) -> Result<Expr, String> {
        if let Some(ty) = self.empty_argument_type(arg) {
            self.expr_expected(arg, ty)
        } else {
            self.expr(arg)
        }
    }

    pub(super) fn empty_argument_type(&self, arg: ast::Expr<'_>) -> Option<Type> {
        match arg.classify() {
            ast::ExprKind::List(list) if list.elts().is_empty() => Some(Type::ListInt),
            ast::ExprKind::Dict(dict) if dict.items().is_empty() => {
                Some(self.types.dict(Type::Int, Type::Int))
            }
            _ => None,
        }
    }

    /// The receiver and supplied expressions stay in source order. The separate
    /// permutation binds each parameter only after every supplied value exists.
    /// Literal defaults follow supplied expressions and cannot run user code.
    ///
    /// ```python
    /// f(second=read(), first=write())  # read() still runs before write()
    /// ```
    pub(super) fn arguments(
        &mut self,
        call: ast::ExprCall<'_>,
        params: &[Parameter],
        receiver: Option<Expr>,
    ) -> Result<ir::CallArgs, String> {
        self.arguments_with(call, params, receiver, |checker, index, argument| {
            checker.direct_argument(argument, params[index].ty, params[index].sign_only)
        })
    }

    /// A keyword-rest dictionary is packed after all arguments have evaluated.
    /// Retain the supplied values in source order for local calls.
    pub(super) fn held_arguments(
        &mut self,
        call: ast::ExprCall<'_>,
        params: &[Parameter],
        receiver: Option<Expr>,
        scope: &mut ArgumentScope,
    ) -> Result<ir::CallArgs, String> {
        if !params.iter().any(|p| p.kind == ParameterKind::KeywordRest) {
            return self.arguments(call, params, receiver);
        }
        self.bind_supplied(
            call,
            params,
            receiver,
            Some(scope),
            &mut |checker, index, argument| {
                argument.checked(checker, params[index].ty, params[index].sign_only, None)
            },
        )
    }

    /// Discovery and final checking share binding, defaults, and evaluation order.
    /// Only the source of the parameter's concrete type differs between passes.
    pub(super) fn arguments_with(
        &mut self,
        call: ast::ExprCall<'_>,
        params: &[Parameter],
        receiver: Option<Expr>,
        mut check: impl FnMut(&mut Self, usize, ast::Expr<'_>) -> Result<Expr, String>,
    ) -> Result<ir::CallArgs, String> {
        self.bind_supplied(
            call,
            params,
            receiver,
            None,
            &mut |checker, index, argument| {
                let Supplied::Source(node) = argument else {
                    unreachable!("only source calls expand tuples")
                };
                check(checker, index, node)
            },
        )
    }

    /// Keep one native binder for the different operand-lowering callbacks.
    pub(super) fn bind_supplied(
        &mut self,
        call: ast::ExprCall<'_>,
        params: &[Parameter],
        receiver: Option<Expr>,
        scope: Option<&mut ArgumentScope>,
        check: &mut dyn FnMut(&mut Self, usize, Supplied<'_>) -> Result<Expr, String>,
    ) -> Result<ir::CallArgs, String> {
        Ok(self
            .bind_eager_arguments(
                call,
                CallParameters::Slice(params),
                receiver,
                scope,
                None,
                check,
            )?
            .continue_value()
            .expect("only direct source calls can stop during binding"))
    }

    pub(super) fn bind_eager_arguments(
        &mut self,
        call: ast::ExprCall<'_>,
        parameters: CallParameters<'_>,
        receiver: Option<Expr>,
        mut scope: Option<&mut ArgumentScope>,
        stop_return: Option<Type>,
        check: &mut dyn FnMut(&mut Self, usize, Supplied<'_>) -> Result<Expr, String>,
    ) -> Result<ControlFlow<Expr, ir::CallArgs>, String> {
        let (params, source_signature, factory) = match parameters {
            CallParameters::Slice(params) => (params, None, None),
            CallParameters::Source { signature, skip } => {
                (&signature.params[skip..], Some((signature, skip)), None)
            }
            CallParameters::Constructor(signature, base, qualified) => (
                &signature.params[1..],
                Some((signature, 1)),
                Some((signature, KeywordReceiver::Constructor(base, qualified))),
            ),
            CallParameters::BoundInitializer(signature, owner) => (
                &signature.params[1..],
                Some((signature, 1)),
                Some((signature, KeywordReceiver::Initializer(owner))),
            ),
        };
        let default_owner = source_signature.map(|(sig, skip)| (sig.id, skip));
        // Obtain this round's storage, including for calls made by a
        // module initializer. A normal function without captures keeps
        // the existing borrowed signature and allocates no arguments here.
        let mut resolved = Cow::Borrowed(params);
        if let Some((signature, skip)) = source_signature {
            if let Some(slots) = self.globals.captured_defaults.borrow().get(&signature.id) {
                for &(i, slot) in slots {
                    if let Some(index) = i.checked_sub(skip) {
                        resolved.to_mut()[index].default = Some(self.globals.slot_value(slot));
                    }
                }
            }
            for (i, owner, list_only) in signature.module_defaults() {
                let Some(index) = i.checked_sub(skip) else {
                    continue;
                };
                let value = self.read_module_value(owner, None, &call.func())?;
                if list_only && self.types.element(value.ty).is_none() {
                    return Err(error(
                        self.source,
                        &call,
                        "a captured module default must be a list",
                    ));
                }
                if self.inference.is_none() {
                    self.expect(params[index].ty, value.ty, &call.func())?;
                }
                resolved.to_mut()[index].default = Some(value);
            }
        }
        let params = resolved.as_ref();
        let declaration = |index| {
            source_signature.and_then(|(sig, skip)| sig.parameter_declaration(index + skip))
        };
        let mut check = |checker: &mut Self, index, input: Supplied<'_>| {
            let range = input.site().range();
            let value = check(checker, index, input)
                .map_err(|error| error.expected_from(declaration(index), range))?;
            // A mutable argument may acquire other element types through an
            // alias after this call. Keep the whole-scope check for that case.
            if let Some(declaration) = declaration(index)
                && !checker.types.is_display_container(value.ty)
                && checker.native_type_proof(&value, params[index].ty)
            {
                checker.checked_native_operand(range, declaration);
                // ty reports keyword and **pack errors at the entire keyword.
                if let Some(kw) = call
                    .arguments()
                    .keywords()
                    .iter()
                    .find(|kw| kw.value().range().contains_range(range))
                {
                    checker.checked_native_operand(kw.range(), declaration);
                }
            }
            Ok::<_, Failure>(value)
        };
        let offset = usize::from(receiver.is_some());
        let mut values = Vec::new();
        if let Some(value) = receiver {
            values.push(if let Some(scope) = scope.as_deref_mut() {
                scope.hold(self, value)
            } else {
                value
            });
        }
        let rest = params
            .iter()
            .position(|p| p.kind == ParameterKind::KeywordRest);
        let pack = params
            .iter()
            .position(|p| p.kind == ParameterKind::Variadic);
        if pack.is_none() && rest.is_none() && !has_unpacking(call) {
            let source = self.source;
            let order = bind_fixed(
                call.arguments().iter_source_order().map(fixed_operand),
                params,
                |p| (&p.name, p.kind),
                offset,
                |index, supplied| {
                    let value = check(self, index, Supplied::Source(supplied))?;
                    if let Some(returns) = stop_return
                        && self.terminating_operand(&value)
                    {
                        // This operand cannot supply a value to the parameter.
                        self.graph
                            .checked_argument_type(self.module, supplied.range());
                        let stop = if values.is_empty() {
                            value
                        } else {
                            ArgumentScope::stopped(
                                self,
                                std::mem::take(&mut values),
                                value,
                                returns,
                            )
                        };
                        return Ok(ControlFlow::Break(stop));
                    }
                    let value = if let Some(scope) = scope.as_deref_mut() {
                        scope.hold(self, value)
                    } else {
                        value
                    };
                    values.push(value);
                    Ok(ControlFlow::Continue(()))
                },
                |at, msg| error(source, &at, &msg),
            )?;
            let order = match order {
                ControlFlow::Continue(order) => order,
                ControlFlow::Break(stop) => return Ok(ControlFlow::Break(stop)),
            };

            return self.complete_call_arguments(call, params, values, order, source_signature);
        }
        let mut order = vec![usize::MAX; params.len() + offset];
        if offset > 0 {
            order[0] = 0;
        }
        let mut packed = Vec::new();
        let trailing = !has_unpacking(call) && call.arguments().keywords().is_empty();
        let mut forwarded = None;
        let pack_element = pack.and_then(|i| {
            let ty = params[i].ty;
            self.types
                .var_tuple_element(ty)
                .or_else(|| self.types.element(ty))
        });
        let ordinary = |i: usize| params.get(i).is_some_and(|p| p.kind.accepts_positional());
        let source_pack = self.positional_pack.as_ref().map(|(_, slot)| *slot);
        let mut extra = Vec::new();
        let mut positional = 0;
        for (at, arg) in call.arguments().args().iter().enumerate() {
            if let Some(index) = pack
                && params[index].ty == Type::ExceptionClasses
            {
                if arg.is_starred_expr() {
                    return Err(error(self.source, &arg, UNSUPPORTED_UNPACKING));
                }
                if !ordinary(positional) {
                    // These operands must be statically resolved class objects.
                    // Never discard a dynamic lookup, a property or a call.
                    let category = match self.collection_binding(arg) {
                        Some(Binding::Definition(_) | Binding::Intrinsic(_)) => {
                            self.exception_category(arg)
                        }
                        None => self.builtin_name(arg).and_then(exception_kind),
                        _ => None,
                    }
                    .ok_or_else(|| error(self.source, &arg, "expected a fixed exception class"))?;
                    packed.push(Expr::integer(category));
                    continue;
                }
            }
            // Match when CPython consumes a starred list: after keywords
            // for f(*xs, ...), before for f(a, *xs, ...).
            if let ast::ExprKind::Starred(star) = arg.classify()
                && let Some(index) = pack
                && !ordinary(positional)
                && let Some(element) = pack_element
                && packed.is_empty()
                && at + 1 == call.arguments().args().len()
                && let Some(name) = star.value().as_name_expr()
                && let Some(&slot) = self.names.get(name.id())
                && (source_pack == Some(slot)
                    || self.locals[slot] == params[index].ty
                    || self.types.element(self.locals[slot]) == Some(element))
            {
                let ty = params[index].ty;
                let is_list = self.types.element(self.locals[slot]).is_some();
                let expected = if is_list {
                    self.types.list(element)
                } else {
                    ty
                };
                let mut value =
                    self.expr_expected_from(star.value(), expected, declaration(index))?;
                let mut stage = scope
                    .as_deref_mut()
                    .filter(|_| !call.arguments().keywords().is_empty());
                if at == 0
                    && let Some(scope) = stage.take()
                {
                    value = scope.hold(self, value);
                }
                if matches!(ty, Type::VarTuple(_))
                    && (is_list || !source_signature.is_some_and(|(sig, _)| sig.can_borrow_pack))
                {
                    // *tuple creates a fresh nonempty tuple whenever its
                    // identity might be observed by the receiving function.
                    value = Expr {
                        ty,
                        kind: ExprKind::Builtin(Builtin::IterableTuple, vec![value]),
                    };
                } else if is_list && source_pack != Some(slot) {
                    value = self.list_snapshot(value);
                }
                forwarded = Some(if let Some(scope) = stage {
                    scope.hold(self, value)
                } else {
                    value
                });
                continue;
            }
            // Once every ordinary positional slot is filled, a mixed
            // tail belongs entirely to the homogeneous *args tuple. As
            // with a tuple display, consume each iterable before evaluating
            // the next entry. Stage the tuple before any keyword effects.
            let tail = &call.arguments().args().slice(at..);
            if packed.is_empty()
                && !ordinary(positional)
                && let Some(index) = pack
                && default_owner.is_some()
                && let Some(element) = self.types.var_tuple_element(params[index].ty)
                && element != Type::ObjectValue
                && call.arguments().args().len() > 1
                && tail.iter().any(|item| {
                    let ast::ExprKind::Starred(star) = item.classify() else {
                        return false;
                    };
                    !star.value().is_tuple_expr()
                        && !star
                            .value()
                            .as_name_expr()
                            .and_then(|name| self.names.get(name.id()))
                            .is_some_and(|&slot| self.types.fields(self.locals[slot]).is_some())
                        && self
                            .graph
                            .session
                            .tuple_spread_width(self.module, star.start())
                            .is_none()
                })
            {
                let entries = tail.iter().map(|item| {
                    let spread = match item.classify() {
                        ast::ExprKind::Starred(star) => Some(star.value()),
                        _ => None,
                    };
                    (item, spread)
                });
                let value = self.collect_tuple(entries, None)?;
                if self.types.var_tuple_element(value.ty) != Some(element) {
                    return Err(error(
                        self.source,
                        &arg,
                        "variadic arguments require a homogeneous tuple of the declared element type",
                    ));
                }
                forwarded = Some(if let Some(scope) = scope.as_deref_mut() {
                    scope.hold(self, value)
                } else {
                    value
                });
                break;
            }
            // A single runtime-width expansion into a homogeneous string
            // pack has no trailing operands. Materialize it once, in order,
            // using the same ownership rules as a starred tuple display.
            if let ast::ExprKind::Starred(star) = arg.classify()
                && let Some(0) = pack
                && default_owner.is_some()
                && self.types.var_tuple_element(params[0].ty) == Some(Type::Str)
                && call.arguments().args().len() == 1
                && call.arguments().keywords().is_empty()
                && !star.value().is_tuple_expr()
                && self
                    .graph
                    .session
                    .tuple_spread_width(self.module, star.start())
                    .is_none()
            {
                let value = self.collect_tuple([(arg, Some(star.value()))], None)?;
                if self.types.var_tuple_element(value.ty) != Some(Type::Str) {
                    return Err(error(
                        self.source,
                        &star,
                        "variadic expansion requires an iterable of strings",
                    ));
                }
                forwarded = Some(value);
                continue;
            }
            let mut bind = |checker: &mut Self,
                            input: Supplied<'_>,
                            scope: Option<&mut ArgumentScope>|
             -> Result<(), String> {
                if !ordinary(positional) {
                    let index = pack.ok_or_else(|| {
                        error(checker.source, &arg, "too many positional arguments")
                    })?;
                    let value = if let Some(element) = pack_element {
                        input.checked(checker, element, false, declaration(index))?
                    } else if default_owner.is_none() {
                        check(checker, index, input)?
                    } else {
                        input.value(checker)?
                    };
                    packed.push(if let Some(scope) = scope.filter(|_| !trailing) {
                        scope.hold(checker, value)
                    } else {
                        value
                    });
                    return Ok(());
                }
                order[positional + offset] = values.len();
                let value = check(checker, positional, input)?;
                values.push(if let Some(scope) = scope {
                    scope.hold(checker, value)
                } else {
                    value
                });
                positional += 1;
                Ok(())
            };
            if let ast::ExprKind::Starred(star) = arg.classify() {
                let scope = scope
                    .as_deref_mut()
                    .ok_or_else(|| error(self.source, &arg, UNSUPPORTED_UNPACKING))?;
                for field in scope.spread(self, star)? {
                    bind(self, Supplied::Field(field, arg), Some(scope))?;
                }
            } else {
                bind(self, Supplied::Source(arg), scope.as_deref_mut())?;
            }
        }
        if let Some(index) = pack {
            // A trailing group of local reads needs no staging. Capture other
            // operands as usual, so even an all-literal pack gets a fresh tuple.
            if trailing
                && let Some(scope) = scope.as_deref_mut()
                && !packed.iter().all(|v| matches!(v.kind, ExprKind::Local(_)))
            {
                packed = packed.into_iter().map(|v| scope.hold(self, v)).collect();
            }
            order[index + offset] = values.len();
            let value = if let Some(forwarded) = forwarded {
                forwarded
            } else if params[index].ty == Type::ExceptionClasses {
                Expr {
                    ty: Type::ExceptionClasses,
                    kind: ExprKind::Builtin(
                        Builtin::ExceptionClasses,
                        vec![Expr {
                            ty: Type::ListInt,
                            kind: ExprKind::List(packed),
                        }],
                    ),
                }
            } else if self.types.element(params[index].ty).is_some() {
                Expr {
                    ty: params[index].ty,
                    kind: ExprKind::List(packed),
                }
            } else {
                let ty = self.types.tuple(packed.iter().map(|arg| arg.ty).collect());
                // A source function shares its inferred pack across calls. A builtin
                // consumes this call's checked tuple directly.
                if pack_element.is_none()
                    && let Some((function, skip)) = default_owner
                {
                    let expected = if let Some(inference) = self.inference {
                        inference.learn_parameter(function, index + skip, ty);
                        inference.parameter(function, index + skip)
                    } else {
                        Some(params[index].ty)
                    };
                    if expected != Some(ty) {
                        return Err(error(
                            self.source,
                            &call,
                            "an unannotated variadic parameter requires the same tuple shape at every call",
                        ));
                    }
                }
                let tuple = Expr {
                    ty,
                    kind: ExprKind::Tuple(packed),
                };
                if pack_element.is_some() {
                    self.coerce(tuple, params[index].ty, &call)?
                } else {
                    tuple
                }
            };
            values.push(value);
        }
        let named_mapping = default_owner.and_then(|_| {
            named_mapping(
                call,
                factory.map_or(params, |(signature, _)| &signature.params),
            )
        });
        let (keywords, rest_mapping) = if named_mapping.is_some() {
            (
                call.arguments()
                    .keywords()
                    .slice(..call.arguments().keywords().len() - 1),
                None,
            )
        } else {
            rest_keywords(call, params)
        };
        for keyword in keywords {
            let name = keyword
                .arg()
                .as_ref()
                .ok_or_else(|| {
                    error(
                        self.source,
                        &keyword,
                        "keyword argument unpacking is unsupported",
                    )
                })?
                .as_str();
            let index = keyword_slot(
                params.iter().map(|p| (p.name.as_str(), p.kind)),
                name,
                rest,
                |i| order[i + offset] != usize::MAX,
            )
            .map_err(|message| error(self.source, &keyword, &message))?;
            if Some(index) == rest {
                if source_signature
                    .and_then(|(sig, _)| sig.keyword_entry.as_deref())
                    .is_some_and(|entry| !entry.accepts(name, keyword.value()))
                {
                    return Err(error(
                        self.source,
                        &keyword,
                        "keyword is outside the checked rest dictionary inputs",
                    ));
                }
                let (_, element) = self
                    .types
                    .mapping(params[index].ty)
                    .expect("typed keyword rest");
                let value =
                    self.expr_expected_from(keyword.value(), element, declaration(index))?;
                let value = if let Some(scope) = scope.as_deref_mut() {
                    scope.hold(self, value)
                } else {
                    value
                };
                extra.push((
                    Expr {
                        ty: Type::Str,
                        kind: ExprKind::Str(name.into()),
                    },
                    value,
                ));
                continue;
            }
            order[index + offset] = values.len();
            let value = check(self, index, Supplied::Source(keyword.value()))?;
            values.push(if let Some(scope) = scope.as_deref_mut() {
                scope.hold(self, value)
            } else {
                value
            });
            if observes_presence(params, index) {
                order[index + offset + 1] = values.len();
                values.push(Expr::boolean(true));
            }
        }
        let bound_mapping = if let Some(node) = named_mapping {
            let scope = scope.ok_or_else(|| error(self.source, &node, UNSUPPORTED_UNPACKING))?;
            Some(self.bind_mapped_keywords(
                call,
                node,
                params,
                factory,
                MappingSlots {
                    scope,
                    values: &mut values,
                    order: &mut order[offset..],
                },
            )?)
        } else {
            None
        };
        if let Some(index) = rest {
            // Check the transformed argument again. Only the fixed
            // named slots consumed by this exact signature may be omitted.
            if let Some(entry) = source_signature.and_then(|(sig, _)| sig.keyword_entry.as_deref())
                && let Some(mapping) = named_mapping.or(rest_mapping)
                && !self
                    .graph
                    .keyword_bounds
                    .accepts_mapping(self.module, mapping, entry, |name| {
                        params.iter().any(|p| {
                            p.name == name
                                && matches!(
                                    p.kind,
                                    ParameterKind::PositionalOrKeyword | ParameterKind::KeywordOnly
                                )
                        })
                    })
            {
                return Err(error(
                    self.source,
                    &call,
                    "this function requires statically checked keyword rest inputs",
                ));
            }
            let (key, value) = self
                .types
                .mapping(params[index].ty)
                .expect("typed keyword rest");
            order[index + offset] = values.len();
            // Binding a method has already occupied its receiver. A
            // keyword with that name must not fall through into **rest.
            // A positional-only receiver deliberately leaves its spelling
            // free. Check after display expansion, where a duplicate can
            // arise even when the original call had no explicit names.
            let receiver = source_signature.and_then(|(signature, skip)| {
                (skip == 1 && signature.params[0].kind == ParameterKind::PositionalOrKeyword)
                    .then(|| (signature, signature.params[0].name.as_str()))
            });
            let collision = receiver.and_then(|(signature, name)| {
                let explicit = extra
                    .iter()
                    .any(|(key, _)| matches!(&key.kind,ExprKind::Str(s) if s == name));
                let possible = rest_mapping.is_some_and(|mapping| {
                    !self
                        .graph
                        .keyword_bounds
                        .excludes(self.module, mapping, name)
                });
                (explicit || possible).then_some((signature, name, explicit))
            });
            let dictionary = if let Some(mapping) = bound_mapping {
                if extra.is_empty() {
                    mapping
                } else {
                    let first = Expr {
                        ty: params[index].ty,
                        kind: ExprKind::dict_pairs(extra),
                    };
                    self.plain_dictionary(
                        ArgumentScope::default(),
                        (key, value),
                        vec![first, mapping],
                    )
                }
            } else if let Some(mapping) = rest_mapping {
                let input = self.expr(mapping)?;
                self.expect(params[index].ty, input.ty, &mapping)?;
                let mut copy = ArgumentScope::default();
                let input = copy.hold(self, input);
                self.plain_dictionary(copy, (key, value), vec![input])
            } else {
                Expr {
                    ty: params[index].ty,
                    kind: ExprKind::dict_pairs(extra),
                }
            };
            let dictionary = if let Some((signature, name, explicit)) = collision {
                let Some(method) = signature.method.filter(|_| factory.is_none()) else {
                    return Err(error(
                        self.source,
                        &call,
                        "a forwarded keyword may duplicate the bound receiver",
                    ));
                };
                let declarations = self.classes.declarations;
                let target = &declarations.definitions[method.class];
                let owner = target.method_origins[method.index];
                let class = &declarations.definitions[declarations.ids[&owner]];
                let method = &target.methods[method.index].name;
                let message = format!(
                    "{}.{}() got multiple values for argument '{}'",
                    class.name,
                    method.as_str(),
                    name
                );
                // Evaluate every supplied operand before raising. For an
                // open mapping perform the test on the single bound copy.
                if explicit {
                    // expand_closed_call has already split the display into
                    // checked arguments. The synthetic identifier shares the
                    // value span, while the keyword retains the spread span
                    // that ty compares with the bound receiver.
                    for keyword in call.arguments().keywords() {
                        if let Some(key) = &keyword.arg()
                            && key.as_str() == name
                            && key.range() == keyword.value().range()
                        {
                            self.graph
                                .checked_argument_type(self.module, keyword.range());
                        }
                    }
                    type_error(dictionary.ty, vec![dictionary], message)
                } else {
                    let mut check = ArgumentScope::default();
                    let dictionary = check.hold(self, dictionary);
                    let contains = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(
                            Builtin::DictContains,
                            vec![unpacking::string(name), dictionary.clone()],
                        ),
                    };
                    check.finish(Expr {
                        ty: dictionary.ty,
                        kind: ExprKind::Conditional(
                            Box::new(contains),
                            Box::new(type_error(dictionary.ty, vec![], message)),
                            Box::new(dictionary),
                        ),
                    })
                }
            } else {
                dictionary
            };
            values.push(dictionary);
        }
        self.complete_call_arguments(call, params, values, order, source_signature)
    }

    /// Supply omitted formals only on the native call, after all written operands have bound.
    fn complete_call_arguments(
        &mut self,
        call: ast::ExprCall<'_>,
        params: &[Parameter],
        mut values: Vec<Expr>,
        mut order: Vec<usize>,
        source_signature: Option<(&Signature, usize)>,
    ) -> Result<ControlFlow<Expr, ir::CallArgs>, String> {
        let offset = order.len() - params.len();
        let default_owner = source_signature.map(|(sig, skip)| (sig.id, skip));
        values.reserve_exact(order.len() - values.len());
        for (index, parameter) in params.iter().enumerate() {
            if order[index + offset] == usize::MAX {
                let Some(default) = &parameter.default else {
                    let mut diagnostic = phase::at(
                        self.source.span(&call),
                        format!("missing required argument {:?}", parameter.name),
                    );
                    if let Some(declaration) = source_signature
                        .and_then(|(sig, skip)| sig.parameter_declaration(index + skip))
                    {
                        let owner = &self.graph.modules[declaration.module];
                        diagnostic.annotate(
                            Annotation::secondary(owner.source.span(&declaration.annotation))
                                .message(format!("parameter `{}` declared here", parameter.name)),
                        );
                    }
                    return Err(Report::new(diagnostic).into());
                };
                order[index + offset] = values.len();
                self.record_default_read(default, default_owner, index);
                values.push(self.default_value(default, parameter.ty, call.func())?);
            }
        }
        Ok(ControlFlow::Continue(ir::CallArgs {
            values,
            order,
            site: ir::CallSite::Written(call.range(), call.func().end()),
            exhaustive_enum_match: false,
        }))
    }

    pub(super) fn record_default_read(
        &mut self,
        default: &Expr,
        default_owner: Option<(usize, usize)>,
        index: usize,
    ) {
        let value = match &default.kind {
            ExprKind::Present(value) => &**value,
            _ => default,
        };
        if let ExprKind::Call(id, _) = &value.kind {
            self.calls.insert(*id);
        }
        // A starred tuple can supply several parameters and keyword-rest has its
        // own operand. Record the actual omission at the point that copies it.
        if let Some(reads) = &mut self.default_reads {
            if let Some((id, skip)) = default_owner
                && matches!(default.kind, ExprKind::Int(_) | ExprKind::Bool(_))
            {
                reads.push((id, skip + index));
            } else if !matches!(
                &default.kind,
                ExprKind::None | ExprKind::Str(_) | ExprKind::Bytes(_) | ExprKind::Float(_)
            ) && !matches!(&default.kind, ExprKind::Absent(value) if matches!(value.kind, ExprKind::None))
            {
                // A composite default can embed a changed int or bool.
                self.default_reads = None;
            }
        }
    }

    fn default_value(
        &mut self,
        default: &Expr,
        ty: Type,
        at: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if default.ty == Type::BuiltinClass
            && let Some(class) = self.types.constructor_base(ty)
        {
            self.record_constructor_value(class, class, ty, at)
        } else {
            Ok(default.clone())
        }
    }

    /// Bind a live mapping after all earlier operands have acquired roots. The native
    /// binder writes to fresh formal and rest dictionaries in original key order.
    fn bind_mapped_keywords(
        &mut self,
        call: ast::ExprCall<'_>,
        node: ast::Expr<'_>,
        params: &[Parameter],
        factory: Option<(&Signature, KeywordReceiver<'_>)>,
        slots: MappingSlots<'_>,
    ) -> Result<Expr, String> {
        let MappingSlots {
            scope,
            values,
            order,
        } = slots;
        let rest = params
            .iter()
            .position(|p| p.kind == ParameterKind::KeywordRest);
        let (qualified, initializers) =
            if let Some((_, KeywordReceiver::Initializer(owner))) = factory {
                // A base call already owns its self. Use the defining method for
                // CPython's binding errors, including a duplicate between two
                // keyword sources, which uses the module-qualified name.
                let records = self.classes.declarations;
                let name = format!("{}.__init__", records.definitions[records.ids[&owner]].name);
                let qualified =
                    unpacking::string(format!("{}.{name}", self.runtime_module_name(owner.module)));
                let table = Expr {
                    ty: self.types.tuple(vec![Type::Str; 2]),
                    kind: ExprKind::Tuple(vec![qualified.clone(), unpacking::string(name)]),
                };
                (qualified, Some(table))
            } else if let Some((_, KeywordReceiver::Constructor(base, class_name))) = factory {
                let classes = self.classes.declarations;
                let mut names = Vec::new();
                for id in classes.concrete_layouts(base) {
                    let class = &classes.definitions[id];
                    let Some(index) = class.initializer else {
                        continue;
                    };
                    let origin = class.method_origins[index];
                    let parent = &classes.definitions[classes.ids[&origin]];
                    names.push(unpacking::string(format!(
                        "{}.{}",
                        self.runtime_module_name(class.definition.module),
                        class.name
                    )));
                    names.push(unpacking::string(format!("{}.__init__", parent.name)));
                }
                let table = Expr {
                    ty: self.types.tuple(vec![Type::Str; names.len()]),
                    kind: ExprKind::Tuple(names),
                };
                (class_name.clone(), Some(table))
            } else {
                let Some(Binding::Definition(id)) = self.resolve(call.func()) else {
                    return Err(error(
                        self.source,
                        &call,
                        "keyword mapping requires a resolved function",
                    ));
                };
                let module = &self.graph.modules[id.module];
                let ast::StmtKind::FunctionDef(function) =
                    module.parsed.syntax().body().at(id.statement).classify()
                else {
                    return Err(error(
                        self.source,
                        &call,
                        "keyword mapping requires a function definition",
                    ));
                };
                (
                    unpacking::string(format!(
                        "{}.{}",
                        self.runtime_module_name(id.module),
                        function.name().as_str()
                    )),
                    None,
                )
            };
        let input = self.expr(node)?;
        let (key, element) = self.types.mapping(input.ty).ok_or_else(|| {
            error(
                self.source,
                &node,
                "keyword mapping requires a typed dictionary",
            )
        })?;
        self.expect(Type::Str, key, &node)?;
        if let Some(index) = rest {
            let (_, target) = self
                .types
                .mapping(params[index].ty)
                .expect("typed keyword rest");
            self.expect(target, element, &node)?;
        }
        let input = scope.hold(self, input);
        let empty = |key| Expr {
            ty: self.types.dict(key, element),
            kind: ExprKind::Dict(Vec::new()),
        };
        let fixed = empty(Type::Int);
        let rest = empty(Type::Str);
        let slots = scope.hold(self, fixed);
        let remainder = scope.hold(self, rest);
        let signature = self.keyword_signature(factory.map_or(params, |(sig, _)| &sig.params));
        let explicit: Vec<_> = call
            .arguments()
            .keywords()
            .iter()
            .filter_map(|kw| kw.arg().map(|id| id.as_str()))
            .map(unpacking::string)
            .collect();
        let explicit = Expr {
            ty: self.types.tuple(vec![Type::Str; explicit.len()]),
            kind: ExprKind::Tuple(explicit),
        };
        let mut operands = vec![
            input,
            slots.clone(),
            remainder.clone(),
            qualified,
            signature,
            explicit,
            Expr::integer(if starred(call) {
                0
            } else {
                call.arguments().args().len()
            }),
        ];
        let operation = if let Some(names) = initializers {
            operands.push(names);
            Builtin::BindConstructorKeywords
        } else {
            Builtin::BindSourceKeywords
        };
        scope.body.push(Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(operation, operands),
        }));
        let fixed = params
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind.fixed_slot());
        for (slot, (index, parameter)) in fixed.enumerate() {
            if order[index] != usize::MAX
                || !matches!(
                    parameter.kind,
                    ParameterKind::PositionalOrKeyword | ParameterKind::KeywordOnly
                )
            {
                continue;
            }
            let key = Expr::integer(slot);
            let mapped = Expr {
                ty: element,
                kind: ExprKind::Builtin(Builtin::DictGet, vec![slots.clone(), key.clone()]),
            };
            // The fresh dictionary keeps ordinary erased storage,
            // including all keys that flow on to another **rest.
            // Project only in the presence arm for a proven scalar.
            let mapped = if element == Type::ObjectValue
                && parameter.ty != Type::ObjectValue
                && let Some(ty) =
                    self.graph
                        .keyword_bounds
                        .scalar(self.module, node, &parameter.name)
            {
                if ty == Type::Bool {
                    self.truth_value(mapped)
                } else {
                    debug_assert_eq!(ty, Type::Str);
                    Self::object_buffer_projection(mapped, ty)
                }
            } else {
                mapped
            };
            let arg = if let Some(default) = &parameter.default {
                self.default_reads = None;
                if let ExprKind::Call(id, _) = &default.kind {
                    self.calls.insert(*id);
                }
                let default = self.default_value(default, parameter.ty, call.func())?;
                if self
                    .graph
                    .keyword_bounds
                    .excludes(self.module, node, &parameter.name)
                {
                    // The native binder above still performs duplicate,
                    // unexpected-key and missing-argument checks.
                    default
                } else {
                    let mapped =
                        self.direct_value(mapped, node, parameter.ty, parameter.sign_only)?;
                    let has = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(Builtin::DictContains, vec![key, slots.clone()]),
                    };
                    Expr {
                        ty: parameter.ty,
                        kind: ExprKind::Conditional(
                            Box::new(has),
                            Box::new(mapped),
                            Box::new(default),
                        ),
                    }
                }
            } else {
                self.direct_value(mapped, node, parameter.ty, parameter.sign_only)?
            };
            order[index] = values.len();
            values.push(scope.hold(self, arg));
            if observes_presence(params, index) {
                // The binder checked duplicate keys and populated this
                // private table once. Do not reread the caller's mapping.
                order[index + 1] = values.len();
                values.push(scope.hold(
                    self,
                    Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(
                            Builtin::DictContains,
                            vec![Expr::integer(slot), slots.clone()],
                        ),
                    },
                ));
            }
        }
        Ok(remainder)
    }

    /// A pooled, immutable declaration shared by all visits to this call. The
    /// fixed parameters precede the names with keyword-only defaults; positional
    /// defaults form a suffix. Actual arguments are separate IR operands.
    pub(super) fn keyword_signature(&self, params: &[Parameter]) -> Expr {
        let pos = |p: &&Parameter| {
            matches!(
                p.kind,
                ParameterKind::PositionalOnly | ParameterKind::PositionalOrKeyword
            )
        };
        let fixed = |p: &&Parameter| p.kind.fixed_slot();
        let mut fields = vec![
            Expr::integer(
                params
                    .iter()
                    .take_while(|p| p.kind == ParameterKind::PositionalOnly)
                    .count(),
            ),
            Expr::integer(params.iter().filter(pos).count()),
            Expr::integer(params.iter().filter(fixed).count()),
            Expr::integer(
                params
                    .iter()
                    .filter(pos)
                    .filter(|p| p.default.is_some())
                    .count(),
            ),
        ];
        for kind in [ParameterKind::Variadic, ParameterKind::KeywordRest] {
            fields.push(Expr {
                ty: Type::Bool,
                kind: ExprKind::Bool(params.iter().any(|p| p.kind == kind)),
            });
        }
        fields.extend(
            params
                .iter()
                .filter(fixed)
                .chain(
                    params
                        .iter()
                        .filter(|p| p.kind == ParameterKind::KeywordOnly && p.default.is_some()),
                )
                .map(|p| unpacking::string(&p.name)),
        );
        Expr {
            ty: self.types.tuple(fields.iter().map(|e| e.ty).collect()),
            kind: ExprKind::Tuple(fields),
        }
    }

    /// Keyword permutation happens only after supplied expressions have executed
    /// and acquired independent roots. Identity order needs no extra scope.
    pub(super) fn ordered_builtin(
        &mut self,
        mut operation: Builtin,
        returns: Type,
        mut arguments: ir::CallArgs,
    ) -> Expr {
        if let Builtin::Process(op, origin @ None) = &mut operation
            && let ir::CallSite::Written(range, callee_end) = arguments.site
            && Builtin::process(*op).contract(&arguments.values).may_raise
        {
            *origin = Some(self.fixed_origin(range, Some((callee_end, b'('))));
        }
        if arguments
            .order
            .iter()
            .copied()
            .eq(0..arguments.values.len())
        {
            return Expr {
                ty: returns,
                kind: ExprKind::Builtin(operation, arguments.values),
            };
        }
        // Moving an immediate across an operand changes neither its evaluation nor its lifetime.
        let immediate = |value: &Expr| match &value.kind {
            ExprKind::Bool(_) | ExprKind::None => true,
            ExprKind::Absent(inner) => matches!(inner.kind, ExprKind::None),
            ExprKind::Int(_) => value.tagged_integer_literal().is_some(),
            _ => false,
        };
        let mut scope = ArgumentScope::default();
        let mut previous = None;
        let in_source_order = arguments.order.iter().all(|&index| {
            immediate(&arguments.values[index])
                || previous.replace(index).is_none_or(|last| last < index)
        });
        if !in_source_order {
            for value in &mut arguments.values {
                if !immediate(value) {
                    *value = scope.hold(self, std::mem::replace(value, Expr::none()));
                }
            }
        }
        scope.finish(Expr {
            ty: returns,
            kind: ExprKind::Builtin(operation, arguments.into_formal_order()),
        })
    }

    /// Select a concrete layout for one argument of a native operation.
    /// Root the source prefix before the tag test. Emit the remaining
    /// arguments only on the chosen edge, still in source order. The
    /// caller has checked every possible arm against the same return ABI.
    pub(super) fn dispatch_builtin_argument(
        &mut self,
        operation: Builtin,
        returns: Type,
        mut args: ir::CallArgs,
        formal: usize,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let source = args.order[formal];
        let mut scope = ArgumentScope::default();
        for value in &mut args.values[..source] {
            *value = scope.hold(self, std::mem::replace(value, Expr::none()));
        }
        let argument = std::mem::replace(&mut args.values[source], Expr::none());
        let result = self
            .map_protocol_arms(&argument, at, "argument", |checker, arm| {
                let mut branch = args.clone();
                branch.values[source] = arm;
                Ok(checker.ordered_builtin(operation.clone(), returns, branch))
            })?
            .ok_or_else(|| self.unsupported_builtin("argument dispatch", at))?;
        Ok(scope.finish(result))
    }

    pub(super) fn reject_builtin_keywords(&self, call: ast::ExprCall<'_>) -> Result<(), String> {
        if call.arguments().keywords().is_empty() {
            Ok(())
        } else {
            Err(self.classified_error(
                Kind::UnsupportedRepresentation,
                &call,
                "keyword arguments are unsupported for this builtin",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_display_receiver_preserves_other_argument_checks() {
        let source = include_str!("../../../../tests/fixtures/callables/bindmore_virtual.py");
        crate::check(source).unwrap();
        let invalid = source.replace("{'self': 3}", "{'self': 3, 'other': 'wrong'}");
        assert_ne!(source, invalid);
        assert!(crate::check(&invalid).is_err());
    }

    #[test]
    fn source_displays_bind_original_values_in_evaluation_order() {
        let parsed = ruff_python_parser::parse_module(
            "def f(self, x, /, y=0, *, z, w): pass\nf(w=a, *(b,), *[c], **{'z': d})",
        )
        .unwrap();
        let Some([ast::StmtKind::FunctionDef(f), ast::StmtKind::Expr(stmt)]) = parsed
            .suite()
            .as_array()
            .map(|nodes| nodes.map(|n| n.classify()))
        else {
            panic!()
        };
        let call = stmt.value().as_call_expr().unwrap();
        let bound = fixed_display_call_arguments(call, f.parameters(), true).unwrap();
        let names: Vec<_> = bound
            .iter()
            .map(|(p, v)| (p.name().as_str(), v.as_name_expr().unwrap().id()))
            .collect();
        assert_eq!(names, [("x", "b"), ("y", "c"), ("w", "a"), ("z", "d")]);
        assert!(
            bind_source_arguments_after(call, f.parameters(), 1)
                .and_then(FixedArguments::complete)
                .is_none()
        );
    }

    #[test]
    fn source_displays_require_a_complete_unambiguous_binding() {
        let parsed = ruff_python_parser::parse_module("def f(x, /, y=1): pass").unwrap();
        let params = parsed
            .suite()
            .at(0)
            .as_function_def_stmt()
            .unwrap()
            .parameters();
        for (args, valid) in [
            ("1, *(), **{}", true),
            ("*(1,), **{'y': 2}", true),
            ("**{'x': 1}", false),
            ("*(1, 2), **{'y': 3}", false),
            ("1, y=2, **{'y': 3}", false),
            ("1, **{'y': 2}, **{'y': 3}", false),
            ("1, **{'y': 2, 'y': 3}", false),
            ("*()", false),
            ("*(1, 2, 3)", false),
            ("*args", false),
            ("*(1, *args)", false),
            ("1, **kw", false),
            ("1, **{**kw}", false),
            ("1, **{key: 2}", false),
            ("1, **{0: 2}", false),
        ] {
            let parsed = ruff_python_parser::parse_module(&format!("f({args})")).unwrap();
            let call = parsed
                .suite()
                .at(0)
                .as_expr_stmt()
                .unwrap()
                .value()
                .as_call_expr()
                .unwrap();
            assert_eq!(
                fixed_display_call_arguments(call, params, false).is_some(),
                valid,
                "{args}"
            );
        }
    }
}
