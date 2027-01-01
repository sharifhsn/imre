//! Lift typed local definitions into native functions. A captured binding is
//! loaded at each direct call, after its explicit arguments, as Python would
//! read the enclosing cell on entry. A stable callable can own a lifted callback’s context.
use ruff_python_ast::visitor::{Visitor, walk_expr};
use std::collections::VecDeque;

use super::*;

#[derive(Clone)]
pub(super) struct Function {
    pub signature: Signature,
    pub definition: crate::classes::MethodSource,
    captures: Vec<usize>,
    bound_capture: bool,
    // Immutable context tuple and an adapter unpacking its fields into
    // the ordinary lifted function's trailing parameters.
    frame_capture: Option<(Type, usize)>,
}

#[derive(Clone)]
struct Site {
    range: TextRange,
    value_read: bool,
    cmp_input: bool,
    later_writes: HashSet<String>,
}

impl Site {
    fn new(
        function: ast::StmtFunctionDef<'_>,
        following: ast::Suite<'_>,
        cmp_input: bool,
        source_contracts: bool,
    ) -> Self {
        Self {
            range: function.range(),
            cmp_input,
            value_read: reads_function_value(
                following,
                |expr| matches!(expr.classify(), ast::ExprKind::Name(n) if n.id() == function.name().as_str()),
                None,
                |_| true,
            ),
            later_writes: if function.is_async() || source_contracts {
                narrowing::assigned_names(following)
            } else {
                HashSet::new()
            },
        }
    }
}

#[derive(Clone)]
struct Comparator {
    definition: crate::classes::MethodSource,
    instances: HashMap<(Type, Type), Function>,
}

#[derive(Clone)]
pub(super) struct Binding {
    sites: VecDeque<Site>,
    active_comparator: Option<u32>,
    // Factories made before a new def keep using the original comparator.
    comparators: HashMap<u32, Comparator>,
    pub(super) overload_stub: bool,
    function: Option<Function>,
    pub(super) generic: Option<crate::classes::MethodSource>,
    instances: HashMap<Type, Function>,
    later_writes: HashSet<String>,
    pub(super) value_slot: Option<usize>,
}

/// A direct call can target a lifted helper. Every other read of the name
/// must see the same callable object for this execution of its definition.
/// Skip one defining store and the callee of each supported call.
pub(super) fn reads_function_value(
    body: ast::Suite<'_>,
    identifies: impl Fn(ast::Expr<'_>) -> bool,
    binding: Option<TextRange>,
    accepts: impl Fn(ast::ExprCall<'_>) -> bool,
) -> bool {
    struct Read<N, F> {
        identifies: N,
        binding: Option<TextRange>,
        accepts: F,
        observed: bool,
    }
    impl<'a, N: Fn(ast::Expr<'_>) -> bool, F: Fn(ast::ExprCall<'_>) -> bool> Visitor<'a>
        for Read<N, F>
    {
        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            if self.observed || Some(expr.range()) == self.binding {
                return;
            }
            match expr.classify() {
                ast::ExprKind::Call(call)
                    if (self.identifies)(call.func()) && (self.accepts)(call) =>
                {
                    self.visit_arguments(call.arguments())
                }
                _ if (self.identifies)(expr) => self.observed = true,
                _ => walk_expr(self, expr.classify()),
            }
        }
    }
    let mut read = Read {
        identifies,
        binding,
        accepts,
        observed: false,
    };
    read.visit_body(body);
    read.observed
}

/// A direct write to a resolved text stream requires a string. Use the
/// constraint only on simple local definitions. The lifted body and each
/// caller still pass through the ordinary type and capture checks.
fn writes_text(def: ast::StmtFunctionDef<'_>, graph: &SourceGraph, module: ModuleId) -> bool {
    if def.is_async() || !def.decorator_list().is_empty() || def.parameters().len() != 1 {
        return false;
    }
    let Some(arg) = def.parameters().iter_non_variadic().next() else {
        return false;
    };
    if arg.annotation().is_some() || arg.default().is_some() {
        return false;
    }
    let mut used = false;
    for stmt in def.body() {
        let ast::StmtKind::Expr(s) = stmt.classify() else {
            return false;
        };
        let Some(call) = s.value().as_call_expr() else {
            return false;
        };
        let Some(method) = call.func().as_attribute_expr() else {
            return false;
        };
        if method.attr().as_str() != "write"
            || !call.arguments().keywords().is_empty()
            || !matches!(
                graph.resolve(module, method.value()),
                Some(crate::modules::Binding::Intrinsic(
                    Intrinsic::Stderr | Intrinsic::OriginalStdout
                ))
            )
        {
            return false;
        }
        match call.arguments().args() {
            items0
                if let Some([ast::ExprKind::Name(n)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                    && n.id() == arg.name().as_str() =>
            {
                used = true
            }
            items0
                if let Some([ast::ExprKind::StringLiteral(_)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) => {}
            _ => return false,
        }
    }
    used
}

/// Admit independent call-site layouts when every read has a supported operation.
fn callback_parameter(def: ast::StmtFunctionDef<'_>) -> bool {
    let mut params = def.parameters().iter_non_variadic();
    let Some(param) = params.next() else {
        return false;
    };
    if def.is_async()
        || params.next().is_some()
        || !def.parameters().iter_keyword_only().next().is_none()
        || def.parameters().first_vararg().is_some()
        || def.parameters().last_kwarg().is_some()
        || param.annotation().is_some()
        || param.default().is_some()
    {
        return false;
    }
    struct Use<'n>(&'n str, bool);
    impl<'a> Visitor<'a> for Use<'_> {
        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            match expr.classify() {
                ast::ExprKind::BinOp(b)
                    if b.op() == ast::Operator::Mod
                        && matches!(b.left().classify(), ast::ExprKind::StringLiteral(s) if single_dispatch::text_conversion(s.value().to_str()))
                        && matches!(b.right().classify(), ast::ExprKind::Tuple(t) if matches!(t.elts().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)]) if n.id() == self.0)) =>
                    {}
                ast::ExprKind::Name(n)
                    if n.id() == self.0
                        || matches!(n.id(), "locals" | "vars" | "eval" | "exec") =>
                {
                    self.1 = true
                }
                ast::ExprKind::Attribute(a)
                    if matches!(a.attr().as_str(), "_getframe" | "currentframe" | "f_locals") =>
                {
                    self.1 = true
                }
                _ if !self.1 => walk_expr(self, expr.classify()),
                _ => (),
            }
        }
    }
    let mut used = Use(param.name().as_str(), false);
    used.visit_body(def.body());
    !used.1
}

impl Binding {
    /// A direct call reads its captured slots at call time. A generic local
    /// function can acquire its capture list when a later call specializes it.
    pub(super) fn may_capture(&self, slot: usize, name: &str) -> bool {
        self.function
            .as_ref()
            .is_some_and(|f| f.captures.contains(&slot))
            || self
                .generic
                .as_ref()
                .is_some_and(|f| comprehensions::function_reads(f.node()).contains(name))
    }

    pub(super) fn is_bound(&self) -> bool {
        self.function.is_some() || self.generic.is_some()
    }

    pub(super) fn target(
        &self,
        source: &str,
        node: &impl Ranged,
    ) -> std::result::Result<&Function, String> {
        self.function.as_ref().ok_or_else(|| {
            diagnostic_message(
                source,
                node,
                "forward and recursive local function references are unsupported",
            )
        })
    }
}

impl Function {
    pub(super) fn callback(
        &self,
        checker: &Checker<'_>,
        node: &impl Ranged,
    ) -> std::result::Result<Expr, String> {
        let types = checker.types;
        if self.signature.asynchronous {
            types.set_coroutine_target(self.signature.id, crate::types::CoroutineTarget::Coroutine);
        }
        if (!self.captures.is_empty() && !self.bound_capture && self.frame_capture.is_none())
            || self.signature.params.iter().any(|p| {
                matches!(
                    p.kind,
                    ParameterKind::KeywordOnly | ParameterKind::KeywordRest
                )
            })
        {
            return Err(diagnostic_message(
                checker.source,
                node,
                "local callbacks require stable captures and positional parameters",
            ));
        }
        let ty = if let Some(original) = types.prefix_target(checker.returns) {
            // The context getter is valid only for a directly captured
            // callable. Never treat an arbitrary closure frame as its target.
            if !self.bound_capture
                || self.captures.len() != 1
                || checker.locals[self.captures[0]] != original
            {
                return Err(diagnostic_message(
                    checker.source,
                    node,
                    "a forwarding wrapper needs one stable function capture",
                ));
            }
            checker.returns
        } else {
            types.callable(
                self.signature.params.iter().map(|p| p.ty).collect(),
                if self.signature.asynchronous {
                    types.coroutine(self.signature.returns)
                } else {
                    self.signature.returns
                },
            )
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Callable {
                function: self.frame_capture.map_or(self.signature.id, |(_, id)| id),
                receiver: if let Some((ty, _)) = self.frame_capture {
                    Some(Box::new(Expr {
                        ty,
                        kind: ExprKind::Tuple(
                            self.captures
                                .iter()
                                .map(|&slot| checker.local(slot))
                                .collect(),
                        ),
                    }))
                } else {
                    self.bound_capture
                        .then(|| Box::new(checker.local(self.captures[0])))
                },
            },
        })
    }
}

impl Checker<'_> {
    /// Local signatures are published only after checking the body. A float
    /// annotation may receive an exact integer, including in a tuple field.
    /// Fix the ABI on the first return and check subsequent returns against it.
    pub(super) fn local_numeric_result(&self, value: ast::Expr<'_>) -> Type {
        let field = |expected: Type, expr: ast::Expr<'_>| {
            if expected == Type::Float
                && (expr
                    .as_name_expr()
                    .and_then(|name| self.names.get(name.id()))
                    .is_some_and(|&slot| match self.locals[slot] {
                        Type::Int | Type::IntLiteral(_) => true,
                        ty @ Type::Union(_) => ty == self.types.int_or_float(),
                        _ => false,
                    })
                    || self.graph.session.scalar_type(self.module, expr) == Some(Type::Int))
            {
                self.types.int_or_float()
            } else {
                expected
            }
        };
        if let ast::ExprKind::Tuple(tuple) = value.classify()
            && self.types.is_plain_tuple(self.returns)
            && let Some(fields) = self.types.fields(self.returns)
            && fields.len() == tuple.elts().len()
            && !tuple.elts().iter().any(|v| v.is_starred_expr())
        {
            return self.types.tuple(
                fields
                    .into_iter()
                    .zip(tuple.elts())
                    .map(|(ty, expr)| field(ty, expr))
                    .collect(),
            );
        }
        field(self.returns, value)
    }

    pub(super) fn local_function_binding(&self, value: ast::Expr<'_>) -> Option<&Binding> {
        self.local_functions.get(value.as_name_expr()?.id())
    }

    /// A direct lifted helper uses the ordinary argument binder. One
    /// mapping can supply its rest dictionary when none of those keys
    /// could bind a fixed parameter. Keep wrappers and dispatchers out
    /// of this path. The binder still checks the mapping and copies it.
    pub(super) fn local_rest_mapping(&self, call: ast::ExprCall<'_>) -> bool {
        self.local_function_binding(call.func())
            .is_some_and(|binding| {
                binding.value_slot.is_none()
                    && !binding.overload_stub
                    && binding.generic.is_none()
                    && binding.function.as_ref().is_some_and(|function| {
                        calls::rest_keywords(call, &function.signature.params)
                            .1
                            .is_some()
                    })
            })
    }

    pub(super) fn local_cached_value(&self, expression: ast::Expr<'_>) -> Option<Expr> {
        let slot = self.local_function_binding(expression)?.value_slot?;
        self.types
            .cached_function(self.locals[slot])
            .map(|_| self.local(slot))
    }

    pub(super) fn local_callback(
        &self,
        binding: &Binding,
        value: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if let Some(slot) = binding.value_slot {
            Ok(self.local(slot))
        } else {
            Ok(binding
                .target(self.source, &value)?
                .callback(self, &value)?)
        }
    }

    /// Only an unconditional definition in the enclosing function's suite can
    /// introduce a fixed call target. Reserve its spelling throughout the suite.
    pub(super) fn collect_local_definitions(
        &mut self,
        stmts: ast::Suite<'_>,
    ) -> Result<(), String> {
        self.collect_suite_definitions(stmts, true)
    }

    pub(super) fn collect_suite_definitions(
        &mut self,
        stmts: ast::Suite<'_>,
        include_classes: bool,
    ) -> Result<(), String> {
        let mut cmp_inputs = None;
        let mut suite_functions = HashSet::new();
        for (index, statement) in stmts.iter().enumerate() {
            let (name, cmp_input) = match statement.classify() {
                ast::StmtKind::ClassDef(class) if include_classes => (class.name().as_str(), false),
                ast::StmtKind::FunctionDef(function) => {
                    let name = function.name().as_str();
                    let cmp_input = cmp_keys::can_specialize(function)
                        && cmp_inputs
                            .get_or_insert_with(|| {
                                cmp_keys::local_comparators(stmts, |callee| {
                                    self.resolve(callee)
                                        == Some(crate::modules::Binding::Intrinsic(
                                            Intrinsic::CmpToKey,
                                        ))
                                })
                            })
                            .contains(name);
                    (name, cmp_input)
                }
                _ => continue,
            };
            if let ast::StmtKind::FunctionDef(function) = statement.classify()
                && !suite_functions.insert(name)
            {
                let binding = self.local_functions.get_mut(name).unwrap();
                binding.sites.push_back(Site::new(
                    function,
                    stmts.slice(index + 1..),
                    cmp_input,
                    self.graph.modules[self.module].checks_source_contracts(),
                ));
                continue;
            }
            if reserved(name) && self.graph.modules[self.module].is_program_source() {
                return Err(
                    self.unsupported_builtin("a local definition shadowing a builtin", &statement)
                );
            }
            if reserved(name)
                || self.names.contains_key(name)
                || self.graph.modules[self.module].bindings.contains_key(name)
                || self.class_receiver.as_deref() == Some(name)
                || self.local_functions.contains_key(name)
                || self.local_classes.contains_key(name)
            {
                return Err(error(
                    self.source,
                    &statement,
                    if statement.is_class_def_stmt() {
                        "local classes require a unique unshadowed name"
                    } else {
                        "local functions require a unique unshadowed name"
                    },
                ));
            }
            let Some(function) = statement.as_function_def_stmt() else {
                self.local_classes.insert(
                    name.to_owned(),
                    local_classes::Binding {
                        site: statement.range(),
                        value: None,
                    },
                );
                continue;
            };
            self.local_functions.insert(
                name.to_owned(),
                Binding {
                    sites: VecDeque::from([Site::new(
                        function,
                        stmts.slice(index + 1..),
                        cmp_input,
                        self.graph.modules[self.module].checks_source_contracts(),
                    )]),
                    active_comparator: None,
                    comparators: HashMap::new(),
                    overload_stub: false,
                    function: None,
                    generic: None,
                    value_slot: None,
                    instances: HashMap::new(),
                    later_writes: HashSet::new(),
                },
            );
        }
        Ok(())
    }

    /// Infer constrained parameters of synchronous local helpers. The
    /// inferred signature is still checked at every call and in the body.
    fn local_operand_types(&self, def: ast::StmtFunctionDef<'_>) -> Option<Vec<Type>> {
        let params = &def.parameters();
        if def.is_async()
            || !def.decorator_list().is_empty()
            || def.type_params().is_some()
            || params.len() != params.iter_positional_or_keyword().count()
            || params
                .iter_positional_or_keyword()
                .any(|p| p.annotation().is_some())
        {
            return None;
        }
        match imre_ast::positional_or_keyword(*params) {
            args if let Some([data, codec]) = args.as_array()
                && data.default().is_none()
                && codec.default().is_none() =>
            {
                // The native decode method constrains both its receiver
                // and its encoding even when enclosed in an error handler.
                for (i, statement) in def.body().iter().enumerate() {
                    let body = match statement.classify() {
                        ast::StmtKind::Try(t) => t.body(),
                        _ => def.body().slice(i..=i),
                    };
                    for stmt in body {
                        if let ast::StmtKind::Expr(e) = stmt.classify()
                            && let ast::ExprKind::Call(call) = e.value().classify()
                            && let ast::ExprKind::Attribute(attr) = call.func().classify()
                            && attr.attr().as_str() == "decode"
                            && let ast::ExprKind::Name(base) = attr.value().classify()
                            && base.id() == data.name().as_str()
                            && call.arguments().keywords().is_empty()
                            && let Some([ast::ExprKind::Name(enc)]) = call
                                .arguments()
                                .args()
                                .as_array()
                                .map(|nodes| nodes.map(|node| node.classify()))
                            && enc.id() == codec.name().as_str()
                        {
                            return Some(vec![Type::Bytes, Type::Str]);
                        }
                    }
                }
                None
            }
            args if let Some([arg]) = args.as_array()
                && arg.default().is_none() =>
            {
                // Resolve the actual compiled pattern, never a method name alone.
                let ast::StmtKind::Assign(bind) = (def.body().first()?).classify() else {
                    return None;
                };
                let call = bind.value().as_call_expr()?;
                let method = call.func().as_attribute_expr()?;
                let Some([ast::ExprKind::Name(item)]) = call
                    .arguments()
                    .args()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                else {
                    return None;
                };
                if item.id() != arg.name().as_str()
                    || !call.arguments().keywords().is_empty()
                    || !matches!(method.attr().as_str(), "match" | "search" | "fullmatch")
                {
                    return None;
                }
                let crate::modules::Binding::Value(pattern) = self.resolve(method.value())? else {
                    return None;
                };
                let slot = self.globals.slot(pattern, 0)?;
                match self.globals.slot_value(slot).ty {
                    Type::RegexBytesPattern => Some(vec![Type::Bytes]),
                    Type::RegexPattern => Some(vec![Type::Str]),
                    _ => None,
                }
            }
            items0
                if let Some([value, label, pair]) = items0.as_array()
                    && value.default().is_none()
                    && label.default().as_ref()?.is_none_literal_expr()
                    && pair.default().as_ref()?.is_none_literal_expr() =>
            {
                // A guarded pair between two singleton tuples obtains its
                // width and field types from the adjacent format operation.
                let ast::StmtKind::If(test) = (def.body().first()?).classify() else {
                    return None;
                };
                if test.test().as_name_expr()?.id() != pair.name().as_str() {
                    return None;
                }
                let Some([ast::StmtKind::Assign(bind), ast::StmtKind::Expr(use_)]) = test
                    .body()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                else {
                    return None;
                };
                let Some([ast::ExprKind::Name(row)]) = bind
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                else {
                    return None;
                };
                let outer = bind.value().as_bin_op_expr()?;
                let inner = outer.left().as_bin_op_expr()?;
                let Some([ast::ExprKind::Name(first)]) = inner
                    .left()
                    .as_tuple_expr()?
                    .elts()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                else {
                    return None;
                };
                let Some([ast::ExprKind::Name(last)]) = outer
                    .right()
                    .as_tuple_expr()?
                    .elts()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                else {
                    return None;
                };
                if outer.op() != ast::Operator::Add
                    || inner.op() != ast::Operator::Add
                    || first.id() != label.name().as_str()
                    || last.id() != value.name().as_str()
                    || inner.right().as_name_expr()?.id() != pair.name().as_str()
                {
                    return None;
                }
                let call = use_.value().as_call_expr()?;
                let Some([ast::ExprKind::BinOp(fmt)]) = call
                    .arguments()
                    .args()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                else {
                    return None;
                };
                if fmt.op() != ast::Operator::Mod || fmt.right().as_name_expr()?.id() != row.id() {
                    return None;
                }
                let format = fmt.left().as_string_literal_expr()?;
                let codes = format
                    .value()
                    .to_str()
                    .split('%')
                    .skip(1)
                    .map(|s| s.chars().next())
                    .collect::<Option<Vec<_>>>()?;
                if codes != ['s', 'd', 'd', 's'] {
                    return None;
                }
                // A diagnostic may originate from boxed exception fields.
                // The percent formatter checks each numeric conversion.
                let pair = self.types.tuple(vec![Type::ObjectValue; 2]);
                Some(vec![
                    Type::ObjectValue,
                    self.types.optional(Type::Str),
                    self.types.optional(pair),
                ])
            }
            _ => None,
        }
    }

    pub(super) fn define_local_function(
        &mut self,
        definition: ast::StmtFunctionDef<'_>,
    ) -> Result<Option<Statement>, String> {
        let name = definition.name().as_str();
        let Some(site) = self
            .local_functions
            .get_mut(name)
            .filter(|binding| {
                binding
                    .sites
                    .front()
                    .is_some_and(|s| s.range == definition.range())
            })
            .and_then(|binding| binding.sites.pop_front())
        else {
            if self.module_scope && self.graph.command_startup.is_some() {
                return Err(
                    self.unsupported_builtin("conditional function definition", &definition)
                );
            }
            return Err(error(
                self.source,
                &definition,
                "local definitions must appear directly in the enclosing function's suite",
            ));
        };
        let overload = matches!(definition.decorator_list().as_array(),Some([d]) if self.resolve(d.expression()) == Some(crate::modules::Binding::Intrinsic(Intrinsic::Overload)));
        let mut plain = Declaration::Parsed(definition);
        if overload {
            typing::strip_overload(&mut plain);
        }
        let definition = plain.node();
        {
            let old = self.local_functions.get_mut(name).unwrap();
            old.function = None;
            old.active_comparator = None;
            old.generic = None;
            old.instances.clear();
            old.value_slot = None;
            old.overload_stub = overload;
            old.later_writes = site.later_writes;
        }
        if site.cmp_input {
            if comprehensions::function_reads(definition)
                .iter()
                .any(|n| self.names.contains_key(n) || self.local_functions.contains_key(n))
            {
                return Err(error(
                    self.source,
                    &definition,
                    "deferred local comparators must be noncapturing",
                ));
            }
            let offset = u32::from(definition.range().start());
            let binding = self.local_functions.get_mut(name).unwrap();
            binding.active_comparator = Some(offset);
            binding.comparators.insert(
                offset,
                Comparator {
                    definition: crate::classes::MethodSource::capture(
                        &self.graph.modules[self.module],
                        definition,
                    ),
                    instances: HashMap::new(),
                },
            );
            return Ok(None);
        }
        let callback = callback_parameter(definition);
        let text = writes_text(definition, self.graph, self.module);
        let operands = if site.value_read {
            None
        } else {
            self.local_operand_types(definition)
        };
        // A closed forwarding pack has exact native types supplied by the
        // application site, even though its synthetic formals lack annotations.
        let forwarding = prefix_wrappers::local(self.types, self.returns, definition);
        if !callback
            && !text
            && forwarding.is_none()
            && operands.is_none()
            && definition.type_params().is_none()
            && definition
                .parameters()
                .iter_non_variadic()
                .any(|p| p.annotation().is_none())
        {
            return Err(self.unsupported_builtin("local function argument binding", &definition));
        }
        let wraps = match definition.decorator_list() {
            items0 if let Some([decorator]) = items0.as_array() => {
                decorator.expression().as_call_expr().filter(|call| {
                    self.resolve(call.func())
                        == Some(crate::modules::Binding::Intrinsic(Intrinsic::Wraps))
                })
            }
            _ => None,
        };
        if wraps.is_none() && self.generic_awaitable_wrapper(definition) {
            self.local_functions.get_mut(name).unwrap().generic = Some(
                crate::classes::MethodSource::capture(&self.graph.modules[self.module], definition),
            );
            return Ok(None);
        }
        if definition.type_params().is_some() {
            return Err(self.unsupported_builtin("a generic local function", &definition));
        }
        let policy = self.local_cache_policy(definition)?;
        let decorator = self.local_dispatch_decorator(definition)?;
        // These decorators are accounted for separately. Keep the original
        // function node for ty's scope lookup when proving stable captures.
        // Removing a decorator by rebuilding the definition loses its key.
        let decorators = if policy.is_some() || decorator.is_some() || wraps.is_some() {
            Default::default()
        } else {
            definition.decorator_list()
        };
        // A bare tuple annotation specifies no field layout. Infer it while
        // checking the body, retaining the original declaration for reflection.
        let infer_tuple = definition
            .returns()
            .is_some_and(|value| self.unshadowed_builtin(value, "tuple"));
        let mut declaration = Declaration::Parsed(definition);
        if infer_tuple {
            let mut edit = FunctionEdit::new(definition);
            edit.returns = Some(None);
            declaration = edit.finish();
        }
        let mut signature = if let Some(sig) = forwarding {
            sig
        } else {
            signature(
                declaration.node(),
                decorators,
                self.graph,
                keyword_forwarding::Defaults::local(self.module),
                self.classes,
                None,
                &inference::Inference::default(),
            )?
        };
        if site.value_read
            && !signature.asynchronous
            && signature.params.is_empty()
            && self
                .types
                .payload(signature.returns)
                .unwrap_or(signature.returns)
                == Type::TextIO
            && let Some(payload) = self.types.stream_callback_payload(self.returns)
        {
            signature.returns = if self.types.payload(signature.returns).is_some() {
                self.types.optional(payload)
            } else {
                payload
            };
            signature.plain_source_signature = false;
        }
        if callback {
            signature.params[0].ty = self.types.callback_argument();
        } else if text {
            signature.params[0].ty = Type::Str;
        } else if let Some(layouts) = operands {
            for (param, ty) in signature.params.iter_mut().zip(layouts) {
                if let Some(value) = param.default.take() {
                    param.default = Some(self.coerce(value, ty, &definition)?);
                }
                param.ty = ty;
            }
        }
        let function = self.lift_local(
            definition,
            signature,
            site.value_read && !overload && definition.decorator_list().is_empty()
                || wraps.is_some(),
        )?;
        if infer_tuple && !matches!(function.signature.returns, Type::Tuple(_)) {
            return Err(error(
                self.source,
                &definition,
                "a bare tuple return needs one fixed tuple layout",
            ));
        }
        let value = if let Some(config) = wraps {
            let (scope, wrapped, copy) = self.wraps_config(config)?;
            let wrapper = function.callback(self, &definition)?;
            Some(scope.finish(self.attach_wrapped(wrapper, wrapped, copy, &config)?))
        } else if let Some(policy) = policy {
            let raw = function.callback(self, &definition)?;
            let origin = self.local_annotation_origin(&function);
            Some(self.owned_cache(raw, policy, Some(origin), &definition)?)
        } else if let Some(decorator) = decorator {
            let target = function.callback(self, &definition)?;
            Some(self.decorate_dispatch(decorator, target, definition)?)
        } else if site.value_read || overload {
            function.callback(self, &definition).ok().map(|value| {
                if overload {
                    Expr {
                        ty: Type::OverloadStub,
                        kind: ExprKind::Builtin(
                            Builtin::Typing(ir::TypingOperation::Register),
                            vec![value],
                        ),
                    }
                } else {
                    value
                }
            })
        } else {
            None
        };
        let object = value.map(|value| {
            let slot = self.hidden(value.ty);
            self.assigned.insert(slot);
            self.calls.insert(function.signature.id);
            (slot, value)
        });
        if overload {
            self.graph
                .runtime_overload(self.module, definition.name().range());
        }
        if overload && object.is_none() {
            return Err(error(
                self.source,
                &definition,
                "overloaded local functions must be plain noncapturing declarations",
            ));
        }
        let binding = self.local_functions.get_mut(name).unwrap();
        binding.function = Some(function);
        binding.value_slot = object.as_ref().map(|(slot, _)| *slot);
        Ok(object.map(|(slot, value)| Statement::Assign(slot, value)))
    }

    pub(super) fn deferred_comparator(&self, argument: ast::Expr<'_>) -> Option<(usize, u32)> {
        Some((
            self.module,
            self.local_function_binding(argument)?.active_comparator?,
        ))
    }

    /// Compile the original function for the two objects that will be compared.
    pub(super) fn specialize_comparator(
        &mut self,
        site: (usize, u32),
        left: Type,
        right: Type,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        let (name, comparator) = self
            .local_functions
            .iter()
            .find_map(|(name, binding)| binding.comparators.get(&site.1).map(|c| (name.clone(), c)))
            .filter(|_| site.0 == self.module)
            .ok_or_else(|| {
                error(
                    self.source,
                    node,
                    "deferred comparator used outside its defining scope",
                )
            })?;
        let key = (left, right);
        if let Some(function) = comparator.instances.get(&key) {
            return Ok(function.callback(self, node)?);
        }
        let owner = comparator.definition.clone();
        let definition = owner.node();
        let params = definition
            .parameters()
            .iter_non_variadic()
            .zip([left, right])
            .map(|(p, ty)| Parameter {
                name: p.name().to_string(),
                ty,
                kind: if p.is_positional_only() {
                    ParameterKind::PositionalOnly
                } else {
                    ParameterKind::PositionalOrKeyword
                },
                default: None,
                sign_only: false,
            })
            .collect();
        let signature = Signature {
            parameter_declarations: Arc::default(),
            id: 0,
            plain_source_signature: false,
            keyword_entry: None,
            can_borrow_pack: false,
            asynchronous: false,
            method: None,
            returns: Type::None,
            params,
        };
        let function = self.lift_local(definition, signature, false)?;
        let value = function.callback(self, node)?;
        self.local_functions
            .get_mut(&name)
            .unwrap()
            .comparators
            .get_mut(&site.1)
            .unwrap()
            .instances
            .insert(key, function);
        Ok(value)
    }

    fn generic_awaitable_wrapper(&self, definition: ast::StmtFunctionDef<'_>) -> bool {
        let Some([parameter]) = imre_ast::positional_or_keyword(definition.parameters()).as_array()
        else {
            return false;
        };
        let Some(result) = &definition.returns() else {
            return false;
        };
        let Some(ast::ExprKind::Subscript(expected)) =
            parameter.annotation().map(|node| node.classify())
        else {
            return false;
        };
        let Some(crate::modules::Binding::Value(id)) =
            self.graph.resolve_type(self.module, *result)
        else {
            return false;
        };
        definition.is_async()
            && !definition.parameters().any_positional_only()
            && definition.parameters().iter_keyword_only().next().is_none()
            && definition.parameters().first_vararg().is_none()
            && definition.parameters().last_kwarg().is_none()
            && parameter.default().is_none()
            && self.graph.resolve_type(self.module, expected.value())
                == Some(crate::modules::Binding::Intrinsic(Intrinsic::Awaitable))
            && self.graph.resolve_type(self.module, expected.slice())
                == Some(crate::modules::Binding::Value(id))
            && type_variable(
                self.graph,
                id.module,
                self.graph.modules[id.module]
                    .parsed
                    .syntax()
                    .body()
                    .at(id.statement),
            )
    }

    pub(super) fn call_generic_awaitable(
        &mut self,
        call: ast::ExprCall<'_>,
        definition: ast::StmtFunctionDef<'_>,
    ) -> Result<Expr, String> {
        let Some([argument]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "awaitable wrapper requires one argument",
            ));
        };
        self.reject_builtin_keywords(call)?;
        let value = self.expr(argument)?;
        let result = self
            .types
            .awaited(value.ty)
            .ok_or_else(|| error(self.source, &argument, "expected a typed awaitable"))?;
        let name = definition.name().as_str();
        let function = if let Some(existing) = self.local_functions[name].instances.get(&value.ty) {
            existing.clone()
        } else {
            let signature = Signature {
                parameter_declarations: Arc::default(),
                id: 0,
                plain_source_signature: false,
                keyword_entry: None,
                can_borrow_pack: false,
                asynchronous: true,
                method: None,
                returns: result,
                params: vec![Parameter {
                    name: definition
                        .parameters()
                        .iter_positional_or_keyword()
                        .nth(0)
                        .expect("checked parameter position")
                        .name()
                        .to_string(),
                    ty: value.ty,
                    kind: ParameterKind::PositionalOrKeyword,
                    default: None,
                    sign_only: false,
                }],
            };
            let function = self.lift_local(definition, signature, false)?;
            self.local_functions
                .get_mut(name)
                .unwrap()
                .instances
                .insert(value.ty, function.clone());
            function
        };
        self.call_local_args(call, &function, ir::CallArgs::positional(vec![value]))
    }

    fn lift_local(
        &mut self,
        definition: ast::StmtFunctionDef<'_>,
        mut signature: Signature,
        materialize: bool,
    ) -> Result<Function, String> {
        // Only bare functions and wrappers whose decorator we resolved
        // above can be materialized as local callbacks.
        let box_none = materialize
            && keyword_forwarding::callbacks::adapt_local(
                self.classes,
                self.module,
                definition,
                &mut signature,
            );
        signature.id = self.helpers.reserve();
        self.types.bind_function_site(
            self.module,
            definition.name().range().start().to_u32(),
            signature.id,
        );
        let omitted_free = self.unbound_assert_captures();
        let mut helper = Checker::new(
            self.graph,
            self.module,
            self.functions,
            self.classes,
            self.types,
            self.helpers,
            self.globals,
        );
        helper.frame = LexicalFrame::Named(definition.name().id().into());
        helper.omitted_assert_free = omitted_free;
        helper.inference = self.inference;
        helper.returns = signature.returns;
        helper.refine_local_result = !signature.asynchronous
            && (signature.returns == Type::Float || self.types.float_priority(signature.returns));
        if helper.refine_local_result && self.graph.modules[self.module].is_program_source() {
            // Preserve the annotation span for the same checked-return evidence
            // as an ordinary function, including a narrowed integer tuple field.
            helper.return_declaration =
                definition
                    .returns()
                    .map(|annotation| phase::TypeDeclaration {
                        module: self.module,
                        annotation: annotation.range(),
                    });
        }
        helper.inferred_returns = (definition
            .returns()
            .is_none_or(|value| self.unshadowed_builtin(value, "tuple"))
            && !annotations::inert_body(definition))
        .then(Vec::new);
        let generator = if imre_ast::code_flags::is_generator(definition.body()) {
            // Match signature checking. The resolved wrapper applies to the
            // resulting factory, not to the steps of the inner generator.
            let decorators = if materialize {
                Default::default()
            } else {
                definition.decorator_list()
            };
            let Some(native_generators::Item::Known(item)) = native_generators::item_type(
                definition,
                decorators,
                self.graph,
                self.module,
                self.classes,
                self.types,
                &mut None,
            )?
            else {
                return Err(error(
                    self.source,
                    &definition,
                    "a local generator needs an exact Iterator item type",
                ));
            };
            helper.generator_item = Some(native_generators::Item::Known(item));
            helper.returns = Type::None;
            helper.inferred_returns = None;
            Some(item)
        } else {
            None
        };
        helper.asynchronous = signature.asynchronous;
        let mut params = Vec::new();
        for (index, (parameter, layout)) in closed_calls::parameters(definition.parameters())
            .zip(&signature.params)
            .enumerate()
        {
            let slot = helper.bind_parameter(
                parameter,
                layout.ty,
                signature.parameter_declaration(index),
                layout.default.as_ref(),
            )?;
            params.push(slot);
        }

        let mut reads: Vec<_> = comprehensions::function_reads(definition)
            .into_iter()
            .collect();
        reads.sort();
        let mut captures = Vec::new();
        let mut slots = HashMap::new();
        let later_writes = self.local_functions.get(definition.name().as_str());
        let rebound: HashSet<_> = later_writes
            .into_iter()
            .flat_map(|binding| &binding.later_writes)
            .filter_map(|name| self.names.get(name).copied())
            .collect();
        let mut stable_captures = HashSet::new();
        let mut capture = |outer: usize, helper: &mut Checker<'_>| -> usize {
            *slots.entry(outer).or_insert_with(|| {
                let inner = helper.hidden(self.locals[outer]);
                helper.assigned.insert(inner);
                // A direct call loads the current cell. A later assignment can replace an aliased value.
                let source = if rebound.contains(&outer) {
                    self.declared_slots
                        .get(&outer)
                        .copied()
                        .map(ValueSource::Declaration)
                } else {
                    self.assigned.value_source(outer)
                };
                helper.assigned.set_value_source(inner, source);
                params.push(inner);
                captures.push(outer);
                inner
            })
        };
        for read in reads {
            if let Some(&outer) = self.names.get(&read) {
                let inner = capture(outer, &mut helper);
                // Keep the frame at the original storage type. A stable
                // read can use a present payload or an exact member of
                // an optional tagged union, which may itself be absent.
                let refinement = self.narrowed.get(&outer).copied().filter(|&ty| {
                    self.types.optional_union_member(self.locals[outer], ty)
                        || (self.types.payload(self.locals[outer]) == Some(ty)
                            && matches!(
                                ty,
                                Type::Class(_)
                                    | Type::Callable(_)
                                    | Type::Str
                                    | Type::Bytes
                                    | Type::Int
                                    | Type::Float
                                    | Type::Bool
                            ))
                });
                let pack = self
                    .classes
                    .forwarded_packs
                    .get(&(self.module, definition.name().range()));
                let synthetic = pack.is_some_and(|p| p.synthetic(&read, self.locals[outer]));
                let rest = pack.is_some_and(|p| p.carries(&read, self.locals[outer]));
                if self.loop_breaks.is_empty()
                    && (refinement.is_some()
                        || synthetic
                        || rest
                        || self.types.var_tuple_element(self.locals[outer]) == Some(Type::Str)
                        || self.types.element(self.locals[outer]).is_some_and(|item| {
                            matches!(
                                item,
                                Type::Str
                                    | Type::Bytes
                                    | Type::Int
                                    | Type::Float
                                    | Type::Bool
                                    | Type::Class(_)
                            )
                        })
                        || matches!(
                            self.locals[outer],
                            Type::Callable(_)
                            // Retain the table, never an extra strong key.
                            | Type::WeakKeyDict(_)
                            // Retain the same record in the frame. Rebinding
                            // its name is still excluded by the checks below.
                            | Type::Class(_)
                            | Type::Str
                            | Type::Bytes
                            | Type::Int
                            | Type::Float
                            | Type::Bool
                            | Type::None
                        ))
                    && self.assigned.contains(&outer)
                    && !rebound.contains(&outer)
                    && (synthetic
                        || self.graph.session.stable_enclosing_binding(
                            self.module,
                            definition,
                            &read,
                            refinement.is_some(),
                        ))
                {
                    stable_captures.insert(outer);
                    if let Some(ty) = refinement {
                        helper.narrowed.insert_mut(inner, ty);
                    } else if let Some(&ty) = self.narrowed.get(&outer)
                        && self.types.method_signature(ty) == Some(self.locals[outer])
                    {
                        helper.narrowed.insert_mut(inner, ty);
                    }
                } else if materialize
                    && self.narrowed.get(&outer).is_some_and(|&ty| {
                        self.types.method_signature(ty) == Some(self.locals[outer])
                            && self.types.source_method_site(ty).is_some()
                    })
                {
                    helper
                        .assigned
                        .set_value_source(inner, Some(ValueSource::ReboundMethod));
                }
                helper.names.insert(read, inner);
            } else if let Some(binding) = self.local_functions.get(&read) {
                if binding.function.is_some() && !binding.sites.is_empty() {
                    return Err(error(
                        self.source,
                        &definition,
                        &format!(
                            "captured local function '{read}' may be redefined before the call"
                        ),
                    ));
                }
                let mut binding = binding.clone();
                if let Some(slot) = &mut binding.value_slot {
                    *slot = capture(*slot, &mut helper);
                }
                // An earlier helper can itself close over enclosing slots. Keep
                // their outer identity even if this function shadows their names.
                if let Some(sibling) = &mut binding.function {
                    for slot in &mut sibling.captures {
                        *slot = capture(*slot, &mut helper);
                    }
                }
                helper.local_functions.insert(read, binding);
            }
        }
        // A cold coroutine can start after its caller has returned. Capturing a
        // stable binding preserves cell reads without allocating a heap cell.
        // References to mutable objects still observe changes to their contents.
        if signature.asynchronous
            && let Some(name) = self.local_functions[definition.name().as_str()]
                .later_writes
                .iter()
                .find(|name| {
                    self.names
                        .get(*name)
                        .is_some_and(|slot| captures.contains(slot))
                })
        {
            return Err(error(
                self.source,
                &definition,
                &format!("asynchronous capture '{name}' may be rebound before the coroutine runs"),
            ));
        }
        let capture = match captures.as_slice() {
            [slot]
                if materialize
                    && !signature.asynchronous
                    && stable_captures.contains(slot)
                    && matches!(self.locals[*slot], Type::Callable(_)) =>
            {
                Some(*slot)
            }
            _ => None,
        };
        let bound_capture = capture.is_some() && self.unrepresented.borrow().is_none();
        let mut body = self.inference.is_none().then(Vec::new);
        let falls = helper.function_body(definition, definition.body(), body.as_mut())?;
        signature.returns = helper.returns;
        if let Some(mut returns) = helper.inferred_returns.take() {
            if falls || returns.is_empty() {
                returns.push((Type::None, definition.name().range()));
            }
            let result = returns[0].0;
            if returns.iter().all(|&(ty, _)| ty == result) {
                signature.returns = result;
            } else if !signature.asynchronous
                && definition.returns().is_none()
                && returns.iter().any(|&(ty, _)| ty == Type::None)
                && let Some(payload) = returns
                    .iter()
                    .map(|&(ty, _)| ty)
                    .find(|ty| matches!(ty, Type::Str | Type::Bytes))
                && returns
                    .iter()
                    .all(|&(ty, _)| ty == payload || ty == Type::None)
            {
                // Lower both explicit exits to one optional ABI, preserving
                // expression effects even for an absent return. Implicit
                // fallthrough uses the same conversion below.
                signature.returns = self.types.optional(payload);
                if let Some(body) = &mut body {
                    let mut failed = false;
                    ir::rewrite_statements(body, &mut |stmt| {
                        if let Statement::Return(value) = stmt {
                            let current = std::mem::replace(value, Expr::none());
                            let kind = if current.ty == Type::None {
                                ExprKind::Absent(Box::new(current))
                            } else if current.ty == payload {
                                ExprKind::Present(Box::new(current))
                            } else {
                                failed = true;
                                return;
                            };
                            *value = Expr {
                                ty: signature.returns,
                                kind,
                            };
                        }
                    });
                    if failed {
                        return Err(
                            self.unsupported_builtin("local function return storage", &definition)
                        );
                    }
                }
            } else {
                return Err(self.unsupported_builtin("local function return storage", &definition));
            }
        }
        if box_none {
            // Check the source's return contract before representing each
            // normal exit at the destination ABI. Never evaluate a test
            // at the caller or discard the operand of an explicit return.
            if !captures.is_empty() || signature.returns != Type::None {
                return Err(self.unsupported_builtin("forwarded callback storage", &definition));
            }
            signature.returns = Type::ObjectValue;
            if let Some(body) = &mut body {
                ir::rewrite_statements(body, &mut |stmt| {
                    if let Statement::Return(value) = stmt {
                        *value = std::mem::replace(value, Expr::none()).into_object_value();
                    }
                });
                if falls {
                    body.push(Statement::Return(Expr::none().into_object_value()));
                }
            }
        } else if falls && self.types.payload(signature.returns).is_some() {
            let value = helper.coerce(Expr::none(), signature.returns, &definition)?;
            if let Some(body) = &mut body {
                body.push(Statement::Return(value));
            }
        } else if falls && signature.returns != Type::None {
            return Err(error(
                self.source,
                &definition,
                "not every path returns the declared type",
            ));
        }
        helper.finish_region(Ok(()))?;
        if let Some(item) = generator {
            signature.returns = self.types.cursor(item);
        }
        if let Some(body) = body {
            self.outlined.insert(definition.range());
            if materialize
                && captures.is_empty()
                && !signature.asynchronous
                && signature
                    .params
                    .iter()
                    .all(|p| p.kind.accepts_positional() && p.default.is_none())
            {
                self.helpers
                    .unbound_locals
                    .borrow_mut()
                    .insert(signature.id);
            }
            if bound_capture {
                params.rotate_right(1);
            }
            let target = if let Some(item) = generator {
                let body_id = self.helpers.reserve();
                let arguments = params.iter().map(|&slot| helper.locals[slot]).collect();
                self.helpers.finish(
                    signature.id,
                    self.generator_factory(body_id, arguments, item),
                );
                body_id
            } else {
                signature.id
            };
            self.helpers.finish(
                target,
                comprehensions::Helper {
                    module: self.module,
                    function: ir::Function {
                        params,
                        returns: if generator.is_some() {
                            Type::None
                        } else {
                            signature.returns
                        },
                        locals: helper.locals,
                        body,
                    },
                    calls: helper.calls,
                    binding_reads: helper.binding_reads.into_inner(),
                    source_frame: true,
                },
            );
        }
        // The frame retains each value, including a shared list or record.
        // Mutations stay visible. Rebinding, deletion and nonlocal writes
        // require a shared cell and are excluded by the stability check.
        let frame_capture = if materialize
            && !bound_capture
            && !signature.asynchronous
            && !captures.is_empty()
            && captures.iter().all(|slot| stable_captures.contains(slot))
            && self.unrepresented.borrow().is_none()
        {
            let frame = self
                .types
                .partial_frame(captures.iter().map(|&slot| self.locals[slot]).collect());
            let mut locals = vec![frame];
            let mut args = Vec::new();
            for p in &signature.params {
                args.push(Expr::local(locals.len(), p.ty));
                locals.push(p.ty);
            }
            for (i, &slot) in captures.iter().enumerate() {
                args.push(Expr {
                    ty: self.locals[slot],
                    kind: ExprKind::Field(Box::new(Expr::local(0, frame)), i),
                });
            }
            let call = Expr {
                ty: signature.returns,
                kind: ExprKind::Call(signature.id, ir::CallArgs::positional(args)),
            };
            let adapter = self.returning_adapter(
                locals,
                signature.returns,
                call,
                HashSet::from([signature.id]),
            );
            Some((frame, adapter))
        } else {
            None
        };
        if self.inference.is_none() && (bound_capture || frame_capture.is_some()) {
            let entry = frame_capture.map_or(signature.id, |(_, adapter)| adapter);
            self.types.bind_callable_entry(signature.id, entry, true);
        }
        Ok(Function {
            signature,
            captures,
            bound_capture,
            frame_capture,
            definition: crate::classes::MethodSource::capture(
                &self.graph.modules[self.module],
                definition,
            ),
        })
    }

    pub(super) fn call_local_function(
        &mut self,
        call: ast::ExprCall<'_>,
        function: &Function,
    ) -> Result<Expr, String> {
        let mut scope = calls::ArgumentScope::default();
        let args = self.held_arguments(call, &function.signature.params, None, &mut scope)?;
        Ok(scope.finish(self.call_local_args(call, function, args)?))
    }

    fn call_local_args(
        &mut self,
        call: ast::ExprCall<'_>,
        function: &Function,
        mut args: ir::CallArgs,
    ) -> Result<Expr, String> {
        for &slot in &function.captures {
            if !self.assigned.contains(&slot) {
                return Err(error(
                    self.source,
                    &call,
                    "captured local may be uninitialized at this call",
                ));
            }
            args.order.push(args.values.len());
            args.values.push(self.local(slot));
        }
        if function.bound_capture {
            args.order.rotate_right(1);
        }
        self.calls.insert(function.signature.id);
        Ok(self.call_value(&function.signature, function.signature.returns, args))
    }
}

/// A TypeVar declaration is a compile-time binding; uses as runtime values
/// are rejected by the ordinary uninitialized-global check.
pub(super) fn type_variable(
    graph: &SourceGraph,
    module: ModuleId,
    statement: ast::Stmt<'_>,
) -> bool {
    let ast::StmtKind::Assign(assign) = statement.classify() else {
        return false;
    };
    let Some([ast::ExprKind::Name(target)]) = assign
        .targets()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let ast::ExprKind::Call(call) = assign.value().classify() else {
        return false;
    };
    graph.resolve(module, call.func())
        == Some(crate::modules::Binding::Intrinsic(Intrinsic::TypeVar))
        && matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::StringLiteral(name)]) if name.value().to_str() == target.id())
        && call.arguments().keywords().is_empty()
}
