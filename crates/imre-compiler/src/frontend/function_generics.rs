//! Specialize ordinary functions at a closed set of calls using the same
//! argument and return solver as unannotated functions. A parameterized
//! annotation still constrains every solved input and the body result.
use super::*;

#[derive(Clone)]
enum Wrapper {
    List,
    Tuple,
    TupleField {
        index: usize,
        fixed: Vec<Option<Type>>,
    },
    Sequence,
    Iterable,
    Iterator,
    Callback(Vec<Type>),
    ClassObject,
    Application(Application),
}

/// Only an explicit, closed parent application can supply an erased
/// type argument. Merely inheriting a compatible record layout is not
/// evidence of the arguments used to specialize that parent.
#[derive(Clone)]
struct Application {
    owner: DefinitionId,
    arguments: Vec<Option<Type>>,
    or_class: bool,
}

impl Application {
    fn project(
        &self,
        graph: &SourceGraph,
        classes: &Classes<'_>,
        types: &Types,
        actual: Type,
    ) -> Option<Type> {
        if self.or_class
            && let Some(base) = types.constructor_base(actual)
        {
            return Some(classes.instance(base));
        }
        let Type::Class(class) = actual else {
            return None;
        };
        let parent = *classes.ids.get(&self.owner)?;
        if !classes.subclass(class, parent) {
            return None;
        }
        let record = &classes.definitions[class];
        let module = record.definition.module;
        // The layout pass has already stripped type arguments from the
        // record's bases. Read only the original, checked declaration.
        let original = graph.modules[module]
            .parsed
            .suite()
            .get(record.definition.statement)?
            .as_class_def_stmt()?;
        let mut evidence = None;
        for base in original.arguments().as_ref()?.args() {
            let Some(sub) = base.as_subscript_expr() else {
                continue;
            };
            let Some(Ok((owner, args))) = graph.checked_generic_annotation(module, sub) else {
                continue;
            };
            if owner != self.owner
                || graph.resolve(module, sub.value()) != Some(Binding::Definition(self.owner))
            {
                continue;
            }
            if evidence.is_some() || args.len() != self.arguments.len() {
                return None;
            }
            for (&expected, arg) in self.arguments.iter().zip(args.iter()) {
                let concrete = scalar_arm(graph, module, arg)?;
                if let Some(fixed) = expected {
                    if fixed != concrete {
                        return None;
                    }
                } else {
                    evidence = Some(concrete);
                }
            }
        }
        evidence
    }
}

#[derive(Clone)]
struct Occurrence {
    variable: DefinitionId,
    wrappers: Vec<Wrapper>,
    range: TextRange,
    nullable: bool,
    alternative: Option<Type>,
}

impl Occurrence {
    fn class_argument(&self) -> bool {
        matches!(
            self.wrappers.as_slice(),
            [Wrapper::ClassObject | Wrapper::Application(Application { or_class: true, .. })]
        )
    }

    fn parse(
        graph: &SourceGraph,
        module: ModuleId,
        resolve: &dyn Fn(ast::Expr<'_>) -> Option<DefinitionId>,
        mut item: ast::Expr<'_>,
    ) -> Option<Self> {
        let range = item.range();
        let mut wrappers = Vec::new();
        while let ast::ExprKind::Subscript(sub) = item.classify() {
            if wrappers.len() >= 32 {
                return None;
            }
            let binding = graph.resolve_type(module, sub.value());
            item = sub.slice();
            if graph.reads_builtin(module, sub.value(), "list")
                || binding == Some(Binding::Intrinsic(Intrinsic::Named("typing.List")))
            {
                wrappers.push(Wrapper::List);
            } else if graph.reads_builtin(module, sub.value(), "tuple")
                || binding == Some(Binding::Intrinsic(Intrinsic::Named("typing.Tuple")))
            {
                let fields = item.as_tuple_expr()?.elts();
                if let Some((element, ast::ExprKind::EllipsisLiteral(_))) = fields
                    .as_array()
                    .map(|[node0, node1]| (node0, node1.classify()))
                {
                    wrappers.push(Wrapper::Tuple);
                    item = element;
                } else {
                    // Preserve every fixed field while projecting the one
                    // position that can carry a type variable, even nested.
                    let mut position = None;
                    let mut fixed = Vec::with_capacity(fields.len());
                    for (index, field) in fields.iter().enumerate() {
                        let ty = scalar_arm(graph, module, field);
                        if ty.is_none() && position.replace(index).is_some() {
                            return None;
                        }
                        fixed.push(ty);
                    }
                    let index = position?;
                    wrappers.push(Wrapper::TupleField { index, fixed });
                    item = fields.at(index);
                }
            } else if annotations::sequence_annotation(binding) {
                wrappers.push(Wrapper::Sequence);
            } else if binding == Some(Binding::Intrinsic(Intrinsic::Callable)) {
                let Some((ast::ExprKind::List(params), result)) = item
                    .as_tuple_expr()?
                    .elts()
                    .as_array()
                    .map(|[node0, node1]| (node0.classify(), node1))
                else {
                    return None;
                };
                let params = params
                    .elts()
                    .iter()
                    .map(|param| scalar_arm(graph, module, param))
                    .collect::<Option<Vec<_>>>()?;
                wrappers.push(Wrapper::Callback(params));
                item = result;
            } else if graph.reads_builtin(module, sub.value(), "type") {
                wrappers.push(Wrapper::ClassObject);
            } else if let Some(Ok((owner, args))) = graph.checked_generic_annotation(module, sub) {
                let mut variable = None;
                let mut arguments = Vec::with_capacity(args.len());
                for arg in args.iter() {
                    if resolve(arg).is_some() {
                        if variable.replace(arg).is_some() {
                            return None;
                        }
                        arguments.push(None);
                    } else {
                        arguments.push(Some(scalar_arm(graph, module, arg)?));
                    }
                }
                item = variable?;
                wrappers.push(Wrapper::Application(Application {
                    owner,
                    arguments,
                    or_class: false,
                }));
            } else {
                wrappers.push(match binding? {
                    Binding::Intrinsic(Intrinsic::Iterable) => Wrapper::Iterable,
                    Binding::Intrinsic(Intrinsic::Iterator) => Wrapper::Iterator,
                    _ => return None,
                });
            }
        }
        Some(Self {
            variable: resolve(item)?,
            wrappers,
            range,
            nullable: false,
            alternative: None,
        })
    }

    fn project(
        &self,
        mut actual: Type,
        types: &Types,
        graph: &SourceGraph,
        classes: &Classes<'_>,
    ) -> Option<Type> {
        for wrapper in &self.wrappers {
            actual = match wrapper {
                Wrapper::List => types.element(actual),
                Wrapper::Tuple => types
                    .var_tuple_element(actual)
                    .or_else(|| types.homogeneous_tuple_element(actual)),
                Wrapper::TupleField { index, fixed } => {
                    let fields = types.len_tuple_fields(actual)?;
                    if fields.len() != fixed.len()
                        || fixed
                            .iter()
                            .zip(&fields)
                            .any(|(constant, field)| constant.is_some_and(|ty| ty != *field))
                    {
                        return None;
                    }
                    Some(fields[*index])
                }
                Wrapper::Sequence => types
                    .element(actual)
                    .or_else(|| types.homogeneous_tuple_element(actual))
                    .or_else(|| types.var_tuple_element(actual))
                    .or_else(|| types.sequence_union_element(actual))
                    .or(match actual {
                        Type::Str => Some(Type::Str),
                        Type::Bytes | Type::Range => Some(Type::Int),
                        _ => None,
                    }),
                Wrapper::Iterable => types
                    .iteration_element(actual, false)
                    .or_else(|| types.homogeneous_tuple_element(actual))
                    .or_else(|| types.cursor_element(actual))
                    // An erased argument keeps erased elements. iter() checks
                    // the concrete runtime value on entry to the iterable.
                    .or((actual == Type::ObjectValue).then_some(Type::ObjectValue)),
                Wrapper::Iterator => types.cursor_element(actual),
                Wrapper::ClassObject => types
                    .constructor_base(actual)
                    .map(|id| classes.instance(id)),
                Wrapper::Application(app) => app.project(graph, classes, types, actual),
                Wrapper::Callback(expected) => {
                    let (args, result) = types.signature(actual)?;
                    (args == *expected && types.is_synchronous_callback(actual)).then_some(result)
                }
            }?;
        }
        match actual {
            Type::Unrepresented => None,
            Type::StrLiteral(_) => Some(Type::Str),
            _ => Some(actual),
        }
    }
}

fn scalar_arm(graph: &SourceGraph, module: ModuleId, arm: ast::Expr<'_>) -> Option<Type> {
    if let Some(Binding::Value(id)) = graph.resolve_type(module, arm)
        && let Some(name @ ("str" | "bytes" | "bool" | "int" | "float")) =
            graph.scalar_annotation(id)
    {
        return builtin_annotation(name);
    }
    let name = arm.as_name_expr()?.id();
    if !matches!(name, "str" | "bytes" | "bool" | "int" | "float")
        || !graph.reads_builtin(module, arm, name)
    {
        return None;
    }
    builtin_annotation(name)
}

/// A bare container in a Callable fixes its kind, but says nothing
/// about element layout. Solve the full native callback at call sites
/// and check the non-erased parts again after the fixed point.
#[derive(Clone, Copy)]
enum Argument {
    Exact(Type),
    List,
    Dict,
    Set,
    Tuple,
}

impl Argument {
    fn read(graph: &SourceGraph, module: ModuleId, expr: ast::Expr<'_>) -> Option<Self> {
        if expr.is_none_literal_expr() {
            return Some(Self::Exact(Type::None));
        }
        if let Some(ty) = scalar_arm(graph, module, expr) {
            return Some(Self::Exact(ty));
        }
        let name = expr.as_name_expr()?.id();
        if !graph.reads_builtin(module, expr, name) {
            return None;
        }
        Some(match name {
            "list" => Self::List,
            "dict" => Self::Dict,
            "set" => Self::Set,
            "tuple" => Self::Tuple,
            _ => return None,
        })
    }

    fn accepts(self, ty: Type, types: &Types) -> bool {
        match self {
            Self::Exact(expected) => ty == expected,
            Self::List => types.element(ty).is_some(),
            Self::Dict => types
                .mapping(ty)
                .is_some_and(|(k, v)| types.dict(k, v) == ty),
            Self::Set => types.set_element(ty).is_some(),
            Self::Tuple => types.var_tuple_element(ty).is_some() || types.is_plain_tuple(ty),
        }
    }
}

#[derive(Clone)]
struct OpenCallback {
    range: TextRange,
    params: Vec<Argument>,
    result: Argument,
    nullable: bool,
}

impl OpenCallback {
    fn read(graph: &SourceGraph, module: ModuleId, annotation: ast::Expr<'_>) -> Option<Self> {
        let (callable, nullable) = match annotation.classify() {
            ast::ExprKind::Subscript(sub)
                if graph.resolve_type(module, sub.value())
                    == Some(Binding::Intrinsic(Intrinsic::Optional)) =>
            {
                (sub.slice(), true)
            }
            ast::ExprKind::BinOp(union)
                if union.op() == ast::Operator::BitOr && union.right().is_none_literal_expr() =>
            {
                (union.left(), true)
            }
            ast::ExprKind::BinOp(union)
                if union.op() == ast::Operator::BitOr && union.left().is_none_literal_expr() =>
            {
                (union.right(), true)
            }
            _ => (annotation, false),
        };
        let sub = callable.as_subscript_expr()?;
        if graph.resolve_type(module, sub.value()) != Some(Binding::Intrinsic(Intrinsic::Callable))
        {
            return None;
        }
        let [args, result] = sub.slice().as_tuple_expr()?.elts().as_array()?;
        let params = args
            .as_list_expr()?
            .elts()
            .iter()
            .map(|e| Argument::read(graph, module, e))
            .collect::<Option<Vec<_>>>()?;
        let result = Argument::read(graph, module, result)?;
        if params
            .iter()
            .chain([&result])
            .all(|a| matches!(a, Argument::Exact(_)))
        {
            return None;
        }
        Some(Self {
            range: annotation.range(),
            params,
            result,
            nullable,
        })
    }

    fn accepts(&self, ty: Type, types: &Types) -> bool {
        if self.nullable && ty == Type::None {
            return true;
        }
        let ty = if self.nullable {
            types.payload(ty).unwrap_or(ty)
        } else {
            ty
        };
        types.is_synchronous_callback(ty)
            && types.signature(ty).is_some_and(|(params, result)| {
                self.params.len() == params.len()
                    && self
                        .params
                        .iter()
                        .zip(params)
                        .all(|(expected, ty)| expected.accepts(ty, types))
                    && self.result.accepts(result, types)
            })
    }
}

#[derive(Default, Clone)]
pub(super) struct Contract {
    callbacks: Vec<(usize, OpenCallback)>,
    inputs: Vec<(usize, Occurrence)>,
    output: Option<Occurrence>,
}

impl Contract {
    /// The receiver has already been specialized by the class layout.
    /// A method-local variable can have the same projections and optional
    /// result as one on a free function. The binder must still exclude a
    /// type parameter supplied by the declaring class, including on overrides.
    pub(super) fn method(
        graph: &SourceGraph,
        owner: DefinitionId,
        function: ast::StmtFunctionDef<'_>,
    ) -> Option<Self> {
        let contract = Self::read(graph, owner.module, function, 1, &|item| {
            graph.method_parameter(owner, function, item)
        });
        contract.output().then_some(contract)
    }

    pub(super) fn discover(
        graph: &SourceGraph,
        module: ModuleId,
        function: ast::StmtFunctionDef<'_>,
    ) -> Self {
        Self::read(graph, module, function, 0, &|item| {
            graph.function_parameter(module, function, item)
        })
    }

    fn read(
        graph: &SourceGraph,
        module: ModuleId,
        function: ast::StmtFunctionDef<'_>,
        skip: usize,
        resolve: &dyn Fn(ast::Expr<'_>) -> Option<DefinitionId>,
    ) -> Self {
        let mut result = Self::default();
        for (index, parameter) in function
            .parameters()
            .iter_non_variadic()
            .enumerate()
            .skip(skip)
        {
            if let Some(annotation) = parameter.annotation()
                && let Some(input) = Self::occurrence(graph, module, resolve, annotation)
                && (parameter.default().is_none()
                    || input.nullable
                        && matches!(
                            parameter.default().map(|node| node.classify()),
                            Some(ast::ExprKind::NoneLiteral(_))
                        ))
            {
                result.inputs.push((index, input));
            }
        }
        if !result.inputs.is_empty()
            && let Some(annotation) = function.returns()
            && let Some(output) = Self::occurrence(graph, module, resolve, annotation)
            && result
                .inputs
                .iter()
                .any(|(_, input)| input.variable == output.variable)
        {
            result.output = Some(output);
        }
        result
    }

    /// Parse one variable occurrence, optionally joined with an explicit
    /// scalar and/or None. Require a concrete, unshadowed spelling of
    /// each alternative. Container wrappers apply to the variable alone.
    fn occurrence(
        graph: &SourceGraph,
        module: ModuleId,
        resolve: &dyn Fn(ast::Expr<'_>) -> Option<DefinitionId>,
        annotation: ast::Expr<'_>,
    ) -> Option<Occurrence> {
        let mut nullable = false;
        let arms = match annotation.classify() {
            ast::ExprKind::BinOp(union) if union.op() == ast::Operator::BitOr => {
                union_arms(union).collect::<Vec<_>>()
            }
            ast::ExprKind::Subscript(union)
                if graph.resolve_type(module, union.value())
                    == Some(Binding::Intrinsic(Intrinsic::Union)) =>
            {
                union.slice().as_tuple_expr()?.elts().iter().collect()
            }
            ast::ExprKind::Subscript(optional)
                if graph.resolve_type(module, optional.value())
                    == Some(Binding::Intrinsic(Intrinsic::Optional)) =>
            {
                nullable = true;
                vec![optional.slice()]
            }
            _ => return Occurrence::parse(graph, module, resolve, annotation),
        };
        let mut alternative = None;
        let mut occurrence: Option<Occurrence> = None;
        for arm in arms {
            if arm.is_none_literal_expr() {
                nullable = true;
            } else if let Some(scalar) = scalar_arm(graph, module, arm) {
                if alternative.replace(scalar).is_some() {
                    return None;
                }
            } else {
                let mut term = Occurrence::parse(graph, module, resolve, arm)?;
                if let Some(previous) = &mut occurrence {
                    if term.variable != previous.variable {
                        return None;
                    }
                    if matches!(previous.wrappers.as_slice(), [Wrapper::ClassObject]) {
                        std::mem::swap(previous, &mut term);
                    }
                    let [Wrapper::Application(app)] = previous.wrappers.as_mut_slice() else {
                        return None;
                    };
                    if app.or_class || !matches!(term.wrappers.as_slice(), [Wrapper::ClassObject]) {
                        return None;
                    }
                    app.or_class = true;
                } else {
                    occurrence = Some(term);
                }
            }
        }
        let mut occurrence = occurrence?;
        if alternative.is_some() && !occurrence.wrappers.is_empty() {
            return None;
        }
        occurrence.range = annotation.range();
        occurrence.nullable = nullable;
        occurrence.alternative = alternative;
        Some(occurrence)
    }

    pub(super) fn collect_callbacks(
        &mut self,
        graph: &SourceGraph,
        module: ModuleId,
        function: ast::StmtFunctionDef<'_>,
    ) {
        for (index, param) in function.parameters().iter_non_variadic().enumerate() {
            if let Some(annotation) = param.annotation()
                && let Some(callback) = OpenCallback::read(graph, module, annotation)
                && (param.default().is_none()
                    || callback.nullable
                        && matches!(
                            param.default().map(|node| node.classify()),
                            Some(ast::ExprKind::NoneLiteral(_))
                        ))
            {
                self.callbacks.push((index, callback));
            }
        }
    }

    pub(super) fn has_inputs(&self) -> bool {
        !self.inputs.is_empty() || !self.callbacks.is_empty()
    }

    pub(super) fn input(&self, index: usize) -> bool {
        self.inputs.iter().any(|(slot, _)| *slot == index)
            || self.callbacks.iter().any(|(slot, _)| *slot == index)
    }

    pub(super) fn class_input(&self, index: usize) -> bool {
        self.inputs
            .iter()
            .any(|(slot, item)| *slot == index && item.class_argument())
    }

    pub(super) fn optional_callable(&self, index: usize, payload: Type, types: &Types) -> bool {
        self.callbacks.iter().any(|(slot, callback)| {
            *slot == index && callback.nullable && callback.accepts(payload, types)
        }) || self.inputs.iter().any(|(slot, item)| {
            *slot == index
                && item.nullable
                && match item.wrappers.first() {
                    Some(Wrapper::Callback(_)) => types.is_synchronous_callback(payload),
                    _ => item.class_argument() && types.constructor_base(payload).is_some(),
                }
        })
    }

    /// A first omitted callable may prevent body discovery from reaching
    /// a later call in the same expression. The entry guard proves this
    /// return for the current singleton input. Widening invalidates it, and
    /// ordinary lowering still checks the full function.
    pub(super) fn absent_return<'a>(
        &self,
        signature: &Signature,
        statements: ast::Suite<'a>,
    ) -> Option<ast::Suite<'a>> {
        let guard = statements.first()?.as_if_stmt()?;
        let (operand, false) = narrowing::none_identity(guard.test().as_compare_expr()?, true)?
        else {
            return None;
        };
        let name = operand.as_name_expr()?.id();
        let Some([ast::StmtKind::Return(ret)]) = guard
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        if !matches!(
            ret.value().map(|e| e.classify()),
            None | Some(ast::ExprKind::NoneLiteral(_) | ast::ExprKind::Name(_))
        ) {
            return None;
        }
        self.inputs
            .iter()
            .any(|(index, item)| {
                let parameter = &signature.params[*index];
                item.nullable
                    && parameter.name == name
                    && parameter.ty == Type::None
                    && parameter.default.is_some()
                    && (item.class_argument()
                        || matches!(item.wrappers.as_slice(), [Wrapper::Callback(_)]))
            })
            .then_some(guard.body())
    }

    pub(super) fn output(&self) -> bool {
        self.output.is_some()
    }

    pub(super) fn validate(
        &self,
        signature: &Signature,
        producer: Option<native_generators::Item>,
        types: &Types,
        graph: &SourceGraph,
        classes: &Classes<'_>,
        module_id: ModuleId,
    ) -> StdResult<(), Report> {
        let module = &graph.modules[module_id];
        for (index, callback) in &self.callbacks {
            if !callback.accepts(signature.params[*index].ty, types) {
                return Err(module.diagnostic(
                    &callback.range,
                    "the inferred callable does not match the declared container or result",
                ));
            }
        }
        let mut bindings = HashMap::new();
        let mut possible = HashSet::new();
        for (index, item) in &self.inputs {
            let ty = signature.params[*index].ty;
            if item.nullable && ty == Type::None {
                continue;
            }
            let payload = if item.nullable {
                types.payload(ty).unwrap_or(ty)
            } else {
                ty
            };
            let Some(actual) = item.project(payload, types, graph, classes) else {
                return Err(module.diagnostic(
                    &item.range,
                    "the solved layout does not match the generic container annotation",
                ));
            };
            if item.alternative == Some(actual) {
                // A scalar arm need not bind T if another input does.
                possible.insert((item.variable, actual));
                continue;
            }
            if bindings
                .insert(item.variable, actual)
                .is_some_and(|prior| prior != actual)
            {
                return Err(module.diagnostic(
                    &item.range,
                    "a function type variable must have one consistent native layout",
                ));
            }
        }
        if let Some(item) = &self.output {
            // A suspended function has a void frame ABI. Its source
            // result is the cursor whose element the solver observed.
            let ty = match producer {
                Some(native_generators::Item::Known(element)) => types.cursor(element),
                _ => signature.returns,
            };
            if item.nullable && ty == Type::None {
                return Ok(());
            }
            let payload = if item.nullable {
                types.payload(ty).unwrap_or(ty)
            } else {
                ty
            };
            let actual = item.project(payload, types, graph, classes);
            let bound = bindings.get(&item.variable).copied();
            if !actual.is_some_and(|result| {
                Some(result) == bound
                    || bound.is_none() && possible.contains(&(item.variable, result))
                    || Some(result) == item.alternative
                    || bound
                        .zip(item.alternative)
                        .is_some_and(|(ty, scalar)| types.join(ty, scalar) == Some(result))
            }) {
                return Err(module.diagnostic(
                    &item.range,
                    "the return value must match the input type variable or its declared alternative",
                ));
            }
        }
        Ok(())
    }
}
