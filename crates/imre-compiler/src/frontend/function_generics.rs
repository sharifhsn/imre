//! Specialize ordinary functions at a closed set of calls using the same
//! argument and return solver as unannotated functions. A parameterized
//! annotation still constrains every solved input and the body result.
use super::*;

#[derive(Clone)]
enum Wrapper {
    List,
    Tuple,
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
        for base in &original.arguments.as_ref()?.args {
            let Some(sub) = base.as_subscript_expr() else {
                continue;
            };
            let Some(Ok((owner, args))) = graph.checked_generic_annotation(module, sub) else {
                continue;
            };
            if owner != self.owner
                || graph.resolve(module, &sub.value) != Some(Binding::Definition(self.owner))
            {
                continue;
            }
            if evidence.is_some() || args.len() != self.arguments.len() {
                return None;
            }
            for (&expected, arg) in self.arguments.iter().zip(args) {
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
        function: &ast::StmtFunctionDef,
        mut item: &ast::Expr,
    ) -> Option<Self> {
        let range = item.range();
        let mut wrappers = Vec::new();
        while let ast::Expr::Subscript(sub) = item {
            if wrappers.len() >= 32 {
                return None;
            }
            let binding = graph.resolve_type(module, &sub.value);
            item = &sub.slice;
            if graph.reads_builtin(module, &sub.value, "list")
                || binding == Some(Binding::Intrinsic(Intrinsic::Named("typing.List")))
            {
                wrappers.push(Wrapper::List);
            } else if graph.reads_builtin(module, &sub.value, "tuple")
                || binding == Some(Binding::Intrinsic(Intrinsic::Named("typing.Tuple")))
            {
                let [element, ast::Expr::EllipsisLiteral(_)] =
                    item.as_tuple_expr()?.elts.as_slice()
                else {
                    return None;
                };
                wrappers.push(Wrapper::Tuple);
                item = element;
            } else if binding == Some(Binding::Intrinsic(Intrinsic::Callable)) {
                let [ast::Expr::List(params), result] = item.as_tuple_expr()?.elts.as_slice()
                else {
                    return None;
                };
                let params = params
                    .elts
                    .iter()
                    .map(|param| scalar_arm(graph, module, param))
                    .collect::<Option<Vec<_>>>()?;
                wrappers.push(Wrapper::Callback(params));
                item = result;
            } else if graph.reads_builtin(module, &sub.value, "type") {
                wrappers.push(Wrapper::ClassObject);
            } else if let Some(Ok((owner, args))) = graph.checked_generic_annotation(module, sub) {
                let mut variable = None;
                let mut arguments = Vec::with_capacity(args.len());
                for arg in args {
                    if graph.function_parameter(module, function, arg).is_some() {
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
            variable: graph.function_parameter(module, function, item)?,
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

fn scalar_arm(graph: &SourceGraph, module: ModuleId, arm: &ast::Expr) -> Option<Type> {
    let name = arm.as_name_expr()?.id.as_str();
    if !matches!(name, "str" | "bytes" | "bool" | "int" | "float")
        || !graph.reads_builtin(module, arm, name)
    {
        return None;
    }
    builtin_annotation(name)
}

#[derive(Default, Clone)]
pub(super) struct Contract {
    inputs: Vec<(usize, Occurrence)>,
    output: Option<Occurrence>,
}

impl Contract {
    /// A bare T shared by an ordinary argument and the return position
    /// uses the same layout solver as a module function. Never infer self.
    pub(super) fn method(
        graph: &SourceGraph,
        owner: DefinitionId,
        function: &ast::StmtFunctionDef,
    ) -> Option<Self> {
        let result = function.returns.as_deref()?;
        let name = result.as_name_expr()?.id.as_str();
        let variable = graph.method_parameter(owner, function, result)?;
        let occurrence = |item: &ast::Expr| Occurrence {
            variable,
            wrappers: Vec::new(),
            range: item.range(),
            nullable: false,
            alternative: None,
        };
        let mut inputs = Vec::new();
        for (index, param) in function
            .parameters
            .iter_non_variadic_params()
            .enumerate()
            .skip(1)
        {
            if let Some(item) = param.annotation()
                && item
                    .as_name_expr()
                    .is_some_and(|arg| arg.id.as_str() == name)
                && graph.resolve_type(owner.module, item) == Some(Binding::Value(variable))
            {
                if param.default.is_some() {
                    return None;
                }
                inputs.push((index, occurrence(item)));
            }
        }
        (!inputs.is_empty()).then(|| Self {
            inputs,
            output: Some(occurrence(result)),
        })
    }

    pub(super) fn discover(
        graph: &SourceGraph,
        module: ModuleId,
        function: &ast::StmtFunctionDef,
    ) -> Self {
        let mut result = Self::default();
        for (index, parameter) in function.parameters.iter_non_variadic_params().enumerate() {
            if let Some(annotation) = parameter.annotation()
                && let Some(input) = Self::occurrence(graph, module, function, annotation)
                && (parameter.default.is_none()
                    || input.nullable
                        && matches!(
                            parameter.default.as_deref(),
                            Some(ast::Expr::NoneLiteral(_))
                        ))
            {
                result.inputs.push((index, input));
            }
        }
        if !result.inputs.is_empty()
            && let Some(annotation) = function.returns.as_deref()
            && let Some(output) = Self::occurrence(graph, module, function, annotation)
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
        function: &ast::StmtFunctionDef,
        annotation: &ast::Expr,
    ) -> Option<Occurrence> {
        let mut nullable = false;
        let arms = match annotation {
            ast::Expr::BinOp(union) if union.op == ast::Operator::BitOr => {
                union_arms(union).collect::<Vec<_>>()
            }
            ast::Expr::Subscript(union)
                if graph.resolve_type(module, &union.value)
                    == Some(Binding::Intrinsic(Intrinsic::Union)) =>
            {
                union.slice.as_tuple_expr()?.elts.iter().collect()
            }
            ast::Expr::Subscript(optional)
                if graph.resolve_type(module, &optional.value)
                    == Some(Binding::Intrinsic(Intrinsic::Optional)) =>
            {
                nullable = true;
                vec![&*optional.slice]
            }
            _ => return Occurrence::parse(graph, module, function, annotation),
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
                let mut term = Occurrence::parse(graph, module, function, arm)?;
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

    pub(super) fn has_inputs(&self) -> bool {
        !self.inputs.is_empty()
    }

    pub(super) fn input(&self, index: usize) -> bool {
        self.inputs.iter().any(|(slot, _)| *slot == index)
    }

    pub(super) fn class_input(&self, index: usize) -> bool {
        self.inputs
            .iter()
            .any(|(slot, item)| *slot == index && item.class_argument())
    }

    pub(super) fn optional_callable(&self, index: usize, payload: Type, types: &Types) -> bool {
        self.inputs.iter().any(|(slot, item)| {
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
        statements: &'a [ast::Stmt],
    ) -> Option<&'a [ast::Stmt]> {
        let guard = statements.first()?.as_if_stmt()?;
        let (operand, false) = narrowing::none_identity(guard.test.as_compare_expr()?, true)?
        else {
            return None;
        };
        let name = operand.as_name_expr()?.id.as_str();
        let [ast::Stmt::Return(ret)] = guard.body.as_slice() else {
            return None;
        };
        if !matches!(
            ret.value.as_deref(),
            None | Some(ast::Expr::NoneLiteral(_) | ast::Expr::Name(_))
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
            .then_some(guard.body.as_slice())
    }

    pub(super) fn output(&self) -> bool {
        self.output.is_some()
    }

    pub(super) fn validate(
        &self,
        signature: &Signature,
        types: &Types,
        graph: &SourceGraph,
        classes: &Classes<'_>,
        module_id: ModuleId,
    ) -> StdResult<(), Report> {
        let module = &graph.modules[module_id];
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
            let ty = signature.returns;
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
