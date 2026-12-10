//! Lift typed local definitions into native functions. A captured binding is
//! loaded at each direct call, after its explicit arguments, as Python would
//! read the enclosing cell on entry. A stable callable can own a lifted callback’s context.
use ruff_python_ast::visitor::{Visitor, walk_expr};
use std::collections::VecDeque;
use std::rc::Rc;

use super::*;

#[derive(Clone)]
pub(super) struct Function {
    pub signature: Signature,
    pub definition: Rc<ast::StmtFunctionDef>,
    captures: Vec<usize>,
    bound_capture: bool,
    /// The entry and tuple layout of a closure value that owns copies of its captures.
    environment: Option<(usize, Type)>,
    /// Why this capturing function has no closure value, reported where one is read.
    closure_refusal: Option<String>,
}

#[derive(Clone)]
struct Site {
    range: TextRange,
    value_read: bool,
    cmp_input: bool,
    later_writes: HashSet<String>,
    /// Names the enclosing suite binds after a definition that is read as a value.
    rebound_after: HashSet<String>,
}

impl Site {
    fn new(
        function: &ast::StmtFunctionDef,
        following: &[ast::Stmt],
        cmp_input: bool,
        source_contracts: bool,
    ) -> Self {
        let value_read = reads_function_value(
            following,
            |expr| matches!(expr, ast::Expr::Name(n) if n.id == function.name.as_str()),
            None,
            |_| true,
        );
        Self {
            range: function.range,
            cmp_input,
            value_read,
            rebound_after: if value_read {
                narrowing::assigned_names(following)
            } else {
                HashSet::new()
            },
            later_writes: if function.is_async || source_contracts {
                narrowing::assigned_names(following)
            } else {
                HashSet::new()
            },
        }
    }
}

#[derive(Clone)]
struct Comparator {
    definition: Rc<ast::StmtFunctionDef>,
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
    direct_only: bool,
    pub(super) generic: Option<Rc<ast::StmtFunctionDef>>,
    instances: HashMap<Type, Function>,
    later_writes: HashSet<String>,
    rebound_after: HashSet<String>,
    pub(super) value_slot: Option<usize>,
}

/// A direct call can target a lifted helper. Every other read of the name
/// must see the same callable object for this execution of its definition.
/// Skip one defining store and the callee of each supported call.
pub(super) fn reads_function_value(
    body: &[ast::Stmt],
    identifies: impl Fn(&ast::Expr) -> bool,
    binding: Option<TextRange>,
    accepts: impl Fn(&ast::ExprCall) -> bool,
) -> bool {
    struct Read<N, F> {
        identifies: N,
        binding: Option<TextRange>,
        accepts: F,
        observed: bool,
    }
    impl<'a, N: Fn(&ast::Expr) -> bool, F: Fn(&ast::ExprCall) -> bool> Visitor<'a> for Read<N, F> {
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if self.observed || Some(expr.range()) == self.binding {
                return;
            }
            match expr {
                ast::Expr::Call(call) if (self.identifies)(&call.func) && (self.accepts)(call) => {
                    self.visit_arguments(&call.arguments)
                }
                _ if (self.identifies)(expr) => self.observed = true,
                _ => walk_expr(self, expr),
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

/// Admit independent call-site layouts when every read has a supported operation.
fn callback_parameter(def: &ast::StmtFunctionDef) -> bool {
    let mut params = def.parameters.iter_non_variadic_params();
    let Some(param) = params.next() else {
        return false;
    };
    if def.is_async
        || params.next().is_some()
        || !def.parameters.kwonlyargs.is_empty()
        || def.parameters.vararg.is_some()
        || def.parameters.kwarg.is_some()
        || param.annotation().is_some()
        || param.default.is_some()
    {
        return false;
    }
    struct Use<'n>(&'n str, bool);
    impl<'a> Visitor<'a> for Use<'_> {
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            match expr {
                ast::Expr::BinOp(b)
                    if b.op == ast::Operator::Mod
                        && matches!(&*b.left, ast::Expr::StringLiteral(s) if single_dispatch::text_conversion(s.value.to_str()))
                        && matches!(&*b.right, ast::Expr::Tuple(t) if matches!(t.elts.as_slice(), [ast::Expr::Name(n)] if n.id == self.0)) =>
                    {}
                ast::Expr::Name(n)
                    if n.id == self.0
                        || matches!(n.id.as_str(), "locals" | "vars" | "eval" | "exec") =>
                {
                    self.1 = true
                }
                ast::Expr::Attribute(a)
                    if matches!(a.attr.as_str(), "_getframe" | "currentframe" | "f_locals") =>
                {
                    self.1 = true
                }
                _ if !self.1 => walk_expr(self, expr),
                _ => (),
            }
        }
    }
    let mut used = Use(param.name().as_str(), false);
    used.visit_body(&def.body);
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
                .is_some_and(|f| comprehensions::function_reads(f).contains(name))
    }

    /// A plain nested definition read only at direct calls owns no value in the caller.
    pub(super) fn direct_definition(&self) -> Option<usize> {
        self.function
            .as_ref()
            .filter(|_| self.direct_only)
            .map(|function| function.signature.id)
    }

    /// Why the bound function cannot be read as a closure value, when that is known.
    pub(super) fn closure_refusal(&self) -> Option<&str> {
        self.function.as_ref()?.closure_refusal.as_deref()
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
        let capturing =
            !self.captures.is_empty() && !self.bound_capture && self.environment.is_none();
        if capturing && let Some(reason) = &self.closure_refusal {
            return Err(reason.clone());
        }
        if capturing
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
                "local callbacks must be noncapturing and have positional parameters",
            ));
        }
        Ok(Expr {
            ty: types.callable(
                self.signature.params.iter().map(|p| p.ty).collect(),
                if self.signature.asynchronous {
                    types.coroutine(self.signature.returns)
                } else {
                    self.signature.returns
                },
            ),
            kind: if let Some((entry, layout)) = self.environment {
                // The closure owns the values its captures hold at this definition.
                ExprKind::Callable {
                    function: entry,
                    receiver: Some(Box::new(Expr {
                        ty: layout,
                        kind: ExprKind::Tuple(
                            self.captures
                                .iter()
                                .map(|&slot| checker.local(slot))
                                .collect(),
                        ),
                    })),
                }
            } else {
                ExprKind::Callable {
                    function: self.signature.id,
                    receiver: self
                        .bound_capture
                        .then(|| Box::new(checker.local(self.captures[0]))),
                }
            },
        })
    }
}

impl Checker<'_> {
    pub(super) fn local_function_binding(&self, value: &ast::Expr) -> Option<&Binding> {
        self.local_functions.get(value.as_name_expr()?.id.as_str())
    }

    pub(super) fn local_cached_value(&self, expression: &ast::Expr) -> Option<Expr> {
        let slot = self.local_function_binding(expression)?.value_slot?;
        self.types
            .cached_function(self.locals[slot])
            .map(|_| self.local(slot))
    }

    pub(super) fn local_callback(
        &self,
        binding: &Binding,
        value: &ast::Expr,
    ) -> Result<Expr, String> {
        if let Some(slot) = binding.value_slot {
            Ok(self.local(slot))
        } else {
            Ok(binding.target(self.source, value)?.callback(self, value)?)
        }
    }

    /// Only an unconditional definition in the enclosing function's suite can
    /// introduce a fixed call target. Reserve its spelling throughout the suite.
    pub(super) fn collect_local_definitions(&mut self, stmts: &[ast::Stmt]) -> Result<(), String> {
        self.collect_suite_definitions(stmts, true)
    }

    pub(super) fn collect_suite_definitions(
        &mut self,
        stmts: &[ast::Stmt],
        include_classes: bool,
    ) -> Result<(), String> {
        if self.registered_local_start.is_some() {
            return Ok(());
        }
        let mut cmp_inputs = None;
        let mut suite_functions = HashSet::new();
        for (index, statement) in stmts.iter().enumerate() {
            let (name, cmp_input) = match statement {
                ast::Stmt::ClassDef(class) if include_classes => (class.name.as_str(), false),
                ast::Stmt::FunctionDef(function) => {
                    let name = function.name.as_str();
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
            if let ast::Stmt::FunctionDef(function) = statement
                && !suite_functions.insert(name)
            {
                let binding = self.local_functions.get_mut(name).unwrap();
                binding.sites.push_back(Site::new(
                    function,
                    &stmts[index + 1..],
                    cmp_input,
                    self.graph.modules[self.module].checks_source_contracts(),
                ));
                continue;
            }
            if reserved(name) && self.graph.modules[self.module].is_program_source() {
                return Err(
                    self.scoped_builtin_error("a local definition shadowing a builtin", statement)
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
                    statement,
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
                        &stmts[index + 1..],
                        cmp_input,
                        self.graph.modules[self.module].checks_source_contracts(),
                    )]),
                    active_comparator: None,
                    comparators: HashMap::new(),
                    overload_stub: false,
                    function: None,
                    direct_only: false,
                    generic: None,
                    value_slot: None,
                    instances: HashMap::new(),
                    later_writes: HashSet::new(),
                    rebound_after: HashSet::new(),
                },
            );
        }
        Ok(())
    }

    pub(super) fn define_local_function(
        &mut self,
        definition: &ast::StmtFunctionDef,
    ) -> Result<Option<Statement>, String> {
        let name = definition.name.as_str();
        let Some(site) = self
            .local_functions
            .get_mut(name)
            .filter(|binding| {
                binding
                    .sites
                    .front()
                    .is_some_and(|s| s.range == definition.range)
            })
            .and_then(|binding| binding.sites.pop_front())
        else {
            if self.module_scope && self.graph.command_startup.is_some() {
                return Err(
                    self.scoped_builtin_error("conditional function definition", definition)
                );
            }
            return Err(error(
                self.source,
                definition,
                "local definitions must appear directly in the enclosing function's suite",
            ));
        };
        let overload = matches!(definition.decorator_list.as_slice(),[d] if self.resolve(&d.expression) == Some(crate::modules::Binding::Intrinsic(Intrinsic::Overload)));
        let plain;
        let definition = if overload {
            plain = {
                let mut def = definition.clone();
                typing::strip_overload(&mut def);
                def
            };
            &plain
        } else {
            definition
        };
        {
            let old = self.local_functions.get_mut(name).unwrap();
            old.function = None;
            old.active_comparator = None;
            old.generic = None;
            old.instances.clear();
            old.value_slot = None;
            old.overload_stub = overload;
            old.later_writes = site.later_writes;
            old.rebound_after = site.rebound_after;
        }
        if site.cmp_input {
            if comprehensions::function_reads(definition)
                .iter()
                .any(|n| self.names.contains_key(n) || self.local_functions.contains_key(n))
            {
                return Err(error(
                    self.source,
                    definition,
                    "deferred local comparators must be noncapturing",
                ));
            }
            let offset = u32::from(definition.range.start());
            let binding = self.local_functions.get_mut(name).unwrap();
            binding.active_comparator = Some(offset);
            binding.comparators.insert(
                offset,
                Comparator {
                    definition: Rc::new(definition.clone()),
                    instances: HashMap::new(),
                },
            );
            return Ok(None);
        }
        let boxed = callback_parameter(definition);
        if !boxed
            && definition.type_params.is_none()
            && definition
                .parameters
                .iter_non_variadic_params()
                .any(|p| p.annotation().is_none())
        {
            return Err(self.scoped_builtin_error("local function argument binding", definition));
        }
        let wraps = match definition.decorator_list.as_slice() {
            [decorator] => decorator.expression.as_call_expr().filter(|call| {
                self.resolve(&call.func)
                    == Some(crate::modules::Binding::Intrinsic(Intrinsic::Wraps))
            }),
            _ => None,
        };
        if wraps.is_none() && self.generic_awaitable_wrapper(definition) {
            self.local_functions.get_mut(name).unwrap().generic = Some(Rc::new(definition.clone()));
            return Ok(None);
        }
        if definition.type_params.is_some() {
            return Err(self.scoped_builtin_error("a generic local function", definition));
        }
        let policy = self.local_cache_policy(definition)?;
        let decorator = self.local_dispatch_decorator(definition)?;
        let mut raw;
        let implementation = if wraps.is_some() {
            raw = definition.clone();
            raw.decorator_list.clear();
            &raw
        } else {
            definition
        };
        // The local cache and dispatch decorators have already been resolved.
        let decorators = if policy.is_some() || decorator.is_some() {
            &[]
        } else {
            implementation.decorator_list.as_slice()
        };
        // A local generator suspends on its own frame; its captures are taken at the call.
        let produced = if definition.decorator_list.is_empty() {
            native_generators::item_type(
                implementation,
                self.graph,
                self.module,
                self.classes,
                self.types,
                None,
                false,
            )?
        } else {
            None
        };
        let producer;
        let implementation = if produced.is_some() {
            if site.value_read {
                return Err(error(
                    self.source,
                    definition,
                    "a local generator function can only be called directly",
                ));
            }
            producer = {
                let mut def = implementation.clone();
                native_generators::expand_delegations(&mut def);
                let range = def.returns.as_ref().unwrap().range();
                def.returns = Some(Box::new(ast::Expr::NoneLiteral(ast::ExprNoneLiteral {
                    range,
                    node_index: ast::AtomicNodeIndex::NONE,
                })));
                def
            };
            &producer
        } else {
            implementation
        };
        let mut signature = signature(
            implementation,
            decorators,
            self.graph,
            keyword_forwarding::Defaults::local(self.module),
            self.classes,
            None,
            &inference::Inference::default(),
        )?;
        if boxed {
            signature.params[0].ty = self.types.callback_argument();
        }
        let function = self.lift_local(
            implementation,
            signature,
            site.value_read && !overload && definition.decorator_list.is_empty(),
            produced,
        )?;
        let value = if let Some(config) = wraps {
            let (scope, wrapped) = self.wraps_config(config)?;
            let wrapper = function.callback(self, definition)?;
            Some(scope.finish(self.attach_wrapped(wrapper, wrapped, config)?))
        } else if let Some(policy) = policy {
            let raw = function.callback(self, definition)?;
            let origin = self.local_annotation_origin(&function);
            Some(self.owned_cache(raw, policy, Some(origin), definition)?)
        } else if let Some(decorator) = decorator {
            let target = function.callback(self, definition)?;
            Some(self.decorate_dispatch(decorator, target, definition)?)
        } else if site.value_read || overload {
            function.callback(self, definition).ok().map(|value| {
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
                .runtime_overload(self.module, definition.name.range());
        }
        if overload && object.is_none() {
            return Err(error(
                self.source,
                definition,
                "overloaded local functions must be plain noncapturing declarations",
            ));
        }
        let binding = self.local_functions.get_mut(name).unwrap();
        // The Python frame creates the callable and evaluates its defaults.
        // A direct helper with only constant defaults has no binding effects to carry.
        binding.direct_only = !site.value_read
            && object.is_none()
            && function.captures.is_empty()
            && !function.signature.asynchronous
            && definition.decorator_list.is_empty()
            && function
                .signature
                .params
                .iter()
                .all(|param| param.default.as_ref().is_none_or(ir::Constant::is_constant));
        binding.function = Some(function);
        binding.value_slot = object.as_ref().map(|(slot, _)| *slot);
        Ok(object.map(|(slot, value)| Statement::Assign(slot, value)))
    }

    pub(super) fn deferred_comparator(&self, argument: &ast::Expr) -> Option<(usize, u32)> {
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
        let definition = Rc::clone(&comparator.definition);
        let params = definition
            .parameters
            .iter_non_variadic_params()
            .zip([left, right])
            .enumerate()
            .map(|(i, (p, ty))| Parameter {
                name: p.name().to_string(),
                ty,
                kind: if i < definition.parameters.posonlyargs.len() {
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
            word_parameters: Arc::default(),
            id: 0,
            physical_frame: false,
            asynchronous: false,
            method: None,
            returns: Type::None,
            params,
        };
        let function = self.lift_local(&definition, signature, false, None)?;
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

    fn generic_awaitable_wrapper(&self, definition: &ast::StmtFunctionDef) -> bool {
        let [parameter] = definition.parameters.args.as_ref() else {
            return false;
        };
        let Some(result) = &definition.returns else {
            return false;
        };
        let Some(ast::Expr::Subscript(expected)) = parameter.annotation() else {
            return false;
        };
        let Some(crate::modules::Binding::Value(id)) = self.graph.resolve_type(self.module, result)
        else {
            return false;
        };
        definition.is_async
            && definition.parameters.posonlyargs.is_empty()
            && definition.parameters.kwonlyargs.is_empty()
            && definition.parameters.vararg.is_none()
            && definition.parameters.kwarg.is_none()
            && parameter.default.is_none()
            && self.graph.resolve_type(self.module, &expected.value)
                == Some(crate::modules::Binding::Intrinsic(Intrinsic::Awaitable))
            && self.graph.resolve_type(self.module, &expected.slice)
                == Some(crate::modules::Binding::Value(id))
            && type_variable(
                self.graph,
                id.module,
                &self.graph.modules[id.module].parsed.syntax().body[id.statement],
            )
    }

    pub(super) fn call_generic_awaitable(
        &mut self,
        call: &ast::ExprCall,
        definition: &ast::StmtFunctionDef,
    ) -> Result<Expr, String> {
        let [argument] = call.arguments.args.as_ref() else {
            return Err(error(
                self.source,
                call,
                "awaitable wrapper requires one argument",
            ));
        };
        self.reject_builtin_keywords(call)?;
        let value = self.expr(argument)?;
        let result = self
            .types
            .awaited(value.ty)
            .ok_or_else(|| error(self.source, argument, "expected a typed awaitable"))?;
        let name = definition.name.as_str();
        let function = if let Some(existing) = self.local_functions[name].instances.get(&value.ty) {
            existing.clone()
        } else {
            let signature = Signature {
                parameter_declarations: Arc::default(),
                word_parameters: Arc::default(),
                id: 0,
                physical_frame: false,
                asynchronous: true,
                method: None,
                returns: result,
                params: vec![Parameter {
                    name: definition.parameters.args[0].name().to_string(),
                    ty: value.ty,
                    kind: ParameterKind::PositionalOrKeyword,
                    default: None,
                    sign_only: false,
                }],
            };
            let function = self.lift_local(definition, signature, false, None)?;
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
        definition: &ast::StmtFunctionDef,
        mut signature: Signature,
        materialize: bool,
        produced: Option<Type>,
    ) -> Result<Function, String> {
        signature.id = self.helpers.reserve();
        if let Some(element) = produced {
            self.types.set_local_producer(signature.id, element);
        }
        self.types.bind_function_site(
            self.module,
            definition.name.range().start().to_u32(),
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
        helper.frame = LexicalFrame::Named(definition.name.id.clone());
        helper.omitted_assert_free = omitted_free;
        helper.inference = self.inference;
        helper.returns = signature.returns;
        helper.inferred_returns =
            (definition.returns.is_none() && !annotations::inert_body(definition)).then(Vec::new);
        helper.asynchronous = signature.asynchronous;
        helper.generator_item = produced;
        let mut params = Vec::new();
        for (index, (parameter, layout)) in closed_calls::parameters(&definition.parameters)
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
        let later_writes = self.local_functions.get(definition.name.as_str());
        let rebound: HashSet<_> = later_writes
            .into_iter()
            .flat_map(|binding| &binding.later_writes)
            .filter_map(|name| self.names.get(name).copied())
            .collect();
        let mut stable_callbacks = HashSet::new();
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
                if self.loop_breaks.is_empty()
                    && matches!(self.locals[outer], Type::Callable(_))
                    && self.assigned.contains(&outer)
                    && !rebound.contains(&outer)
                    && self
                        .graph
                        .session
                        .stable_enclosing_binding(self.module, definition, &read)
                {
                    stable_callbacks.insert(outer);
                    if let Some(&ty) = self.narrowed.get(&outer)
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
                        definition,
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
        if (signature.asynchronous || produced.is_some())
            && let Some(name) = self.local_functions[definition.name.as_str()]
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
                definition,
                &format!(
                    "{} capture '{name}' may be rebound before the {} runs",
                    if produced.is_some() { "generator" } else { "asynchronous" },
                    if produced.is_some() { "generator" } else { "coroutine" },
                ),
            ));
        }
        let capture = match captures.as_slice() {
            [slot] if materialize && !signature.asynchronous && stable_callbacks.contains(slot) => {
                Some(*slot)
            }
            _ => None,
        };
        // A native callable owns its stable captured callable. A registered enclosing
        // frame instead uses the original Python closure cell.
        let bound_capture = capture.is_some()
            && !self.graph.registered_startup
            && self.registered_local_start.is_none()
            && self.unrepresented.borrow().is_none();
        let captured_method = !bound_capture
            && capture
                .and_then(|slot| self.narrowed.get(&slot))
                .and_then(|&ty| self.saved_method(ty))
                .is_some_and(|(method, _)| !method.asynchronous);
        let python_frame =
            self.inference.is_none() && (self.unrepresented.borrow().is_some() || captured_method);
        let first_helper = self.helpers.len();
        if python_frame {
            helper.checked_call_contracts = captured_method;
            helper.registered = Some(self.graph.modules[self.module].registered_values(&self.graph.session));
            helper.registered_local_start = Some(signature.params.len());
            for &slot in &params {
                helper.locals[slot] = Type::PythonObject;
            }
        }
        let mut body = self.inference.is_none().then(Vec::new);
        let falls = helper.function_body(definition, &definition.body, body.as_mut(), None)?;
        if let Some(mut returns) = helper.inferred_returns.take() {
            if falls || returns.is_empty() {
                returns.push(Type::None);
            }
            let result = returns[0];
            if !returns.iter().all(|&ty| ty == result) {
                return Err(self.scoped_builtin_error("local function return storage", definition));
            }
            signature.returns = result;
        }
        if falls && self.types.payload(signature.returns).is_some() {
            let value = helper.coerce(Expr::none(), signature.returns, definition)?;
            if let Some(body) = &mut body {
                body.push(Statement::Return(value));
            }
        } else if falls && signature.returns != Type::None {
            return Err(error(
                self.source,
                definition,
                "not every path returns the declared type",
            ));
        }
        helper.finish_region(Ok(()))?;
        let emitted = body.is_some();
        if python_frame && let Some(statements) = body.take() {
            // The Python binder installs only source parameters. Captured names use the
            // original closure cells each time the checked body reads or assigns them.
            params.truncate(signature.params.len());
            let mut names = helper.namespace_bindings;
            names.extend(helper.names.into_iter().map(|(name, slot)| {
                (
                    slot,
                    registered::LocalBinding {
                        name,
                        namespace: None,
                    },
                )
            }));
            if helper.calls.is_empty()
                && self.helpers.len() == first_helper
                && let Some(function) = registered::RegisteredFunction::from_checked_body(
                    ir::Function {
                        params,
                        returns: signature.returns,
                        locals: helper.locals,
                        body: statements,
                    },
                    names,
                    helper.frame_arguments,
                )
            {
                self.graph
                    .register_function(self.module, definition.start(), function);
            }
        } else if let Some(mut body) = body {
            helper.fault_frame(&mut body, definition.name.as_str(), definition.start());
            if bound_capture {
                params.rotate_right(1);
            }
            self.helpers.finish(
                signature.id,
                comprehensions::Helper {
                    module: self.module,
                    function: ir::Function {
                        params,
                        returns: signature.returns,
                        locals: helper.locals,
                        body,
                    },
                    calls: helper.calls,
                    class_reads: helper.class_reads.into_inner(),
                    source_frame: true,
                },
            );
        }
        // A definition whose captures cannot be copied keeps every direct call; only
        // reading it as a value reports the reason.
        let (environment, closure_refusal) = if materialize
            && !captures.is_empty()
            && !bound_capture
            && !python_frame
            && !signature.asynchronous
            && produced.is_none()
            && signature.params.iter().all(|p| {
                !matches!(
                    p.kind,
                    ParameterKind::KeywordOnly | ParameterKind::KeywordRest
                )
            }) {
            match self.closure_entry(definition, &signature, &captures, emitted) {
                Ok(environment) => (Some(environment), None),
                Err(reason) => (None, Some(reason)),
            }
        } else {
            (None, None)
        };
        Ok(Function {
            signature,
            captures,
            bound_capture,
            environment,
            closure_refusal,
            definition: Rc::new(definition.clone()),
        })
    }

    /// A capturing local function read as a value becomes a callable that owns a
    /// tuple of its captures. Python closes over the variables, not their values,
    /// so each capture must be bound when the definition runs and never again.
    fn closure_entry(
        &mut self,
        definition: &ast::StmtFunctionDef,
        signature: &Signature,
        captures: &[usize],
        emit: bool,
    ) -> std::result::Result<(usize, Type), String> {
        let name_of = |slot: usize| {
            self.names
                .iter()
                .find(|(_, bound)| **bound == slot)
                .map_or("a local function", |(name, _)| name.as_str())
                .to_owned()
        };
        if !self.loop_breaks.is_empty() {
            return Err(diagnostic_message(
                self.source,
                definition,
                "a closure value defined inside a loop needs a cell for each iteration",
            ));
        }
        let binding = &self.local_functions[definition.name.as_str()];
        for &slot in captures {
            let name = name_of(slot);
            if !self.assigned.contains(&slot) {
                return Err(diagnostic_message(
                    self.source,
                    definition,
                    &format!("closure capture '{name}' is not bound when the function is defined"),
                ));
            }
            if binding.rebound_after.contains(&name) {
                return Err(diagnostic_message(
                    self.source,
                    definition,
                    &format!("closure capture '{name}' is rebound after the function is defined"),
                ));
            }
        }
        let layout = self
            .types
            .tuple(captures.iter().map(|&slot| self.locals[slot]).collect());
        let entry = self.helpers.reserve();
        if emit {
            // entry(environment, explicit...) = function(explicit..., captures...)
            let mut locals = vec![layout];
            locals.extend(signature.params.iter().map(|p| p.ty));
            let local = |slot: usize, ty: Type| Expr {
                ty,
                kind: ExprKind::Local(slot),
            };
            let mut arguments: Vec<_> = signature
                .params
                .iter()
                .enumerate()
                .map(|(index, p)| local(index + 1, p.ty))
                .collect();
            arguments.extend(captures.iter().enumerate().map(|(index, &slot)| Expr {
                ty: self.locals[slot],
                kind: ExprKind::Field(Box::new(local(0, layout)), index),
            }));
            let call = Expr {
                ty: signature.returns,
                kind: ExprKind::Call(signature.id, ir::CallArgs::positional(arguments)),
            };
            let body = if signature.returns == Type::None {
                vec![Statement::Expr(call)]
            } else {
                vec![Statement::Return(call)]
            };
            self.helpers.finish(
                entry,
                comprehensions::Helper {
                    module: self.module,
                    function: ir::Function {
                        params: (0..locals.len()).collect(),
                        returns: signature.returns,
                        locals,
                        body,
                    },
                    calls: HashSet::from([signature.id]),
                    class_reads: HashSet::new(),
                    source_frame: false,
                },
            );
        }
        Ok((entry, layout))
    }

    pub(super) fn call_local_function(
        &mut self,
        call: &ast::ExprCall,
        function: &Function,
    ) -> Result<Expr, String> {
        let mut scope = calls::ArgumentScope::default();
        let args = self.held_arguments(call, &function.signature.params, None, &mut scope)?;
        Ok(scope.finish(self.call_local_args(call, function, args)?))
    }

    fn call_local_args(
        &mut self,
        call: &ast::ExprCall,
        function: &Function,
        mut args: ir::CallArgs,
    ) -> Result<Expr, String> {
        for &slot in &function.captures {
            if !self.assigned.contains(&slot) {
                return Err(error(
                    self.source,
                    call,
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
pub(super) fn type_variable(graph: &SourceGraph, module: ModuleId, statement: &ast::Stmt) -> bool {
    let ast::Stmt::Assign(assign) = statement else {
        return false;
    };
    let [ast::Expr::Name(target)] = assign.targets.as_slice() else {
        return false;
    };
    let ast::Expr::Call(call) = &*assign.value else {
        return false;
    };
    graph.resolve(module, &call.func)
        == Some(crate::modules::Binding::Intrinsic(Intrinsic::TypeVar))
        && matches!(call.arguments.args.as_ref(), [ast::Expr::StringLiteral(name)] if name.value.to_str() == target.id.as_str())
        && call.arguments.keywords.is_empty()
}
