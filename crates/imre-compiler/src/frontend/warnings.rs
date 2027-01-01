//! Bind native warning filters in source order before validating their arguments.
mod display;
use super::*;

use imre_ast::exceptions::WARNING_CATEGORIES;

/// Warning categories have the ordinary, immutable identity of builtin classes.
pub(super) fn is_warning_class(name: &str) -> bool {
    WARNING_CATEGORIES.iter().any(|category| {
        *category != imre_ast::exceptions::Kind::GetPassWarning && category.name() == name
    })
}

impl Checker<'_> {
    /// The decorator runs after Python evaluates all call operands but
    /// before the original method. Keep the binder's permutation and hold
    /// operands in source order across filtering and a possible exception.
    pub(super) fn warn_forwarded_call(
        &mut self,
        signature: &Signature,
        call: ast::ExprCall<'_>,
        args: ir::CallArgs,
        scope: &mut calls::ArgumentScope,
    ) -> ir::CallArgs {
        let Some(method) = signature.method else {
            return args;
        };
        let class = &self.classes.declarations.definitions[method.class];
        let name = class.methods[method.index].name.as_str();
        let Some(message) = class.deprecated_forwards.get(name) else {
            return args;
        };
        self.warn_before_call(message, call.start(), args, scope)
    }

    /// The accessor can be inherited or dispatched through a base
    /// view. Look up the concrete function's own decorator, not the
    /// receiver's class dictionary or the other half of a property.
    pub(super) fn accessor_call(
        &mut self,
        signature: &Signature,
        attribute: ast::ExprAttribute<'_>,
        args: ir::CallArgs,
    ) -> Expr {
        let call = |args| Expr {
            ty: signature.returns,
            kind: ExprKind::Call(signature.id, args),
        };
        let Some(context) = signature.method else {
            return call(args);
        };
        let class = &self.classes.declarations.definitions[context.class];
        let method = &class.methods[context.index];
        let module = class.method_origins[context.index].module;
        let Some((_, message)) =
            crate::classes::property_deprecation(self.graph, module, method.node())
        else {
            return call(args);
        };
        let mut scope = calls::ArgumentScope::default();
        let args = self.warn_before_call(message, attribute.start(), args, &mut scope);
        scope.finish(call(args))
    }

    fn warn_before_call(
        &mut self,
        message: &str,
        start: TextSize,
        mut args: ir::CallArgs,
        scope: &mut calls::ArgumentScope,
    ) -> ir::CallArgs {
        args.values = args
            .values
            .into_iter()
            .map(|arg| scope.hold(self, arg))
            .collect();
        scope.body.push(deprecation(
            self.graph,
            self.types,
            self.module,
            &self.source_filename(),
            self.source_line(start),
            message,
        ));
        args
    }

    /// Bind a warning at its written call. Resolving a static category
    /// does not evaluate a user expression. Root every other operand in
    /// Python source order before inspecting the stack or filter table.
    pub(super) fn emit_warning(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let fields = ["message", "category", "stacklevel", "source"];
        let params = fields
            .iter()
            .map(|&name| Parameter {
                name: name.into(),
                ty: Type::None,
                kind: ParameterKind::PositionalOrKeyword,
                default: match name {
                    "message" => None,
                    "stacklevel" => Some(Expr::integer(1)),
                    _ => Some(Expr::none()),
                },
                sign_only: false,
            })
            .collect::<Vec<_>>();
        let mut category = WARNING_CATEGORIES
            .iter()
            .position(|&c| c == imre_ast::exceptions::Kind::UserWarning)
            .unwrap() as u32;
        let args = self.arguments_with(call, &params, None, |checker, i, node| {
            let value = match fields[i] {
                "message" => {
                    let text = Self::string_value(checker.expr(node)?);
                    if text.ty != Type::Str {
                        return Err(error(
                            checker.source,
                            &node,
                            "warning messages require a string",
                        ));
                    }
                    text
                }
                "category" if node.is_none_literal_expr() => Expr::none(),
                "category" => {
                    category = checker.warning_category(node).ok_or_else(|| {
                        error(
                            checker.source,
                            &node,
                            "warning category requires a known warning class",
                        )
                    })?;
                    Expr::none()
                }
                "stacklevel" => {
                    let value = checker.expr(node)?;
                    if !matches!(value.ty, Type::Int | Type::Bool) {
                        return Err(error(
                            checker.source,
                            &node,
                            "warning stacklevel requires an integer",
                        ));
                    }
                    powers::integer(value)
                }
                "source" if node.is_none_literal_expr() => Expr::none(),
                "source" => {
                    return Err(error(
                        checker.source,
                        &node,
                        "warning source objects require allocation traces",
                    ));
                }
                _ => unreachable!(),
            };
            Ok(value)
        })?;
        let caller = args.values[args.order[2]]
            .tagged_integer_literal()
            .is_none_or(|v| v > 1);
        let mut scope = calls::ArgumentScope::default();
        let held: Vec<_> = args
            .values
            .into_iter()
            .map(|v| scope.hold(self, v))
            .collect();
        let (root, environment) = self.linecache_search();
        let line = self.source_line(call.start());
        Ok(scope.finish(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                Builtin::WarningEmit {
                    category,
                    entry: self.linecache_entry(),
                    environment,
                    caller,
                    line,
                },
                vec![
                    held[args.order[0]].clone(),
                    held[args.order[2]].clone(),
                    unpacking::string(self.runtime_module_name(self.module)),
                    unpacking::string(self.source_filename()),
                    root,
                    unpacking::string("\n"),
                ],
            ),
        }))
    }

    fn warning_category(&self, node: ast::Expr<'_>) -> Option<u32> {
        WARNING_CATEGORIES
            .iter()
            .position(|&kind| {
                if kind == imre_ast::exceptions::Kind::GetPassWarning {
                    self.exception_category(node) == Some(kind as u32)
                } else {
                    self.unshadowed_builtin(node, kind.name())
                }
            })
            .map(|id| id as u32)
    }

    /// Keep the source spelling for CPython's filter deduplication, separately
    /// from the expression that the native regular expression engine consumes.
    fn warning_pattern(
        &mut self,
        node: ast::Expr<'_>,
        message: bool,
        compiled: &mut String,
    ) -> Result<Expr, String> {
        let value = self.expr(node)?;
        if value.ty != Type::Str {
            return Ok(value);
        }
        let ast::ExprKind::StringLiteral(literal) = node.classify() else {
            return Err(error(
                self.source,
                &node,
                "warning filter regex requires a fixed string pattern",
            ));
        };
        let original = literal.value().to_str();
        if !original.is_empty() {
            // The resource emitter's message is ASCII. Python has extra
            // ignore-case pairs across ASCII/Unicode (dotted and dotless I).
            if message
                && (!original.is_ascii() || original.contains(r"\u") || original.contains(r"\U"))
            {
                return Err(error(
                    self.source,
                    &node,
                    "case-insensitive warning message patterns require ASCII literals",
                ));
            }
            *compiled = crate::fixed_regex::translate(original, false)
                .map_err(|reason| {
                    error(
                        self.source,
                        &node,
                        &format!("unsupported warning filter regex: {reason}"),
                    )
                })?
                .source;
        }
        Ok(value)
    }

    /// Share the ordinary positional/keyword binder; native validation runs
    /// after all supplied expressions, including invalid ones, are evaluated.
    pub(super) fn warning_filter(
        &mut self,
        call: ast::ExprCall<'_>,
        simple: bool,
    ) -> Result<Expr, String> {
        let fields: &[&str] = if simple {
            &["action", "category", "lineno", "append"]
        } else {
            &[
                "action", "message", "category", "module", "lineno", "append",
            ]
        };
        let empty = || unpacking::string("");
        let no = Expr::boolean(false);
        let params = fields
            .iter()
            .map(|&name| {
                let default = match name {
                    "action" => None,
                    "message" | "module" => Some(empty()),
                    "append" => Some(no.clone()),
                    _ => Some(Expr::integer(0)),
                };
                Parameter {
                    name: name.into(),
                    ty: default.as_ref().map_or(Type::Str, |v| v.ty),
                    kind: ParameterKind::PositionalOrKeyword,
                    default,
                    sign_only: false,
                }
            })
            .collect::<Vec<_>>();
        let mut category = 0;
        let mut invalid = 0;
        let mut message_re = String::new();
        let mut module_re = String::new();
        let args = self.arguments_with(call, &params, None, |checker, i, arg| {
            let value = match fields[i] {
                "action" => checker.expr_expected(arg, Type::Str)?,
                "message" => checker.warning_pattern(arg, true, &mut message_re)?,
                "module" => checker.warning_pattern(arg, false, &mut module_re)?,
                "category" => {
                    if let Some(id) = checker.warning_category(arg) {
                        category = id;
                        Expr::integer(0)
                    } else if !simple && checker.unshadowed_builtin(arg, "int") {
                        invalid |= 2;
                        Expr::integer(0)
                    } else if !simple {
                        let value = checker.expr(arg)?;
                        if !matches!(value.ty, Type::Int | Type::Bool | Type::Str | Type::None) {
                            return Err(error(
                                checker.source,
                                &arg,
                                "warning category must be a statically known builtin class",
                            ));
                        }
                        invalid |= 2;
                        value
                    } else {
                        return Err(error(
                            checker.source,
                            &arg,
                            "warning category must be a statically known builtin class",
                        ));
                    }
                }
                "lineno" if checker.unshadowed_builtin(arg, "int") => {
                    invalid |= 8;
                    Expr::integer(0)
                }
                "lineno" | "append" => checker.expr(arg)?,
                _ => unreachable!(),
            };
            Ok(value)
        })?;

        let mut scope = calls::ArgumentScope::default();
        let held: Vec<_> = args
            .values
            .into_iter()
            .map(|v| scope.hold(self, v))
            .collect();
        let field = |name| {
            fields
                .iter()
                .position(|f| *f == name)
                .map(|i| held[args.order[i]].clone())
        };
        let mut pattern = |name, bit| match field(name) {
            Some(v) if v.ty == Type::Str => v,
            Some(_) => {
                invalid |= bit;
                empty()
            }
            None => empty(),
        };
        let message = pattern("message", 1);
        let module = pattern("module", 4);
        let line = field("lineno").unwrap();
        let line = if matches!(line.ty, Type::Int | Type::Bool) {
            powers::integer(line)
        } else {
            invalid |= 8;
            Expr::integer(0)
        };
        let append = field("append").unwrap();
        if !matches!(append.ty, Type::Bool | Type::Int) {
            return Err(error(
                self.source,
                &call,
                "warning filter append requires a native bool or int",
            ));
        }
        let append = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::Bool, vec![append]),
        };
        Ok(scope.finish(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                Builtin::WarningFilter { category, invalid },
                vec![
                    field("action").unwrap(),
                    message,
                    unpacking::string(message_re),
                    module,
                    unpacking::string(module_re),
                    line,
                    append,
                ],
            ),
        }))
    }
}

fn deprecation(
    graph: &SourceGraph,
    types: &Types,
    module: ModuleId,
    filename: &str,
    line: u32,
    message: &str,
) -> Statement {
    let message = unpacking::string(message.to_owned());
    let module = if module == graph.entry {
        "__main__"
    } else {
        graph.modules[module].name.as_str()
    };
    let test = Expr {
        ty: Type::Bool,
        kind: ExprKind::Builtin(
            Builtin::CheckDeprecation { line },
            vec![unpacking::string(module), message.clone()],
        ),
    };
    let (root, environment) = linecache::search(graph);
    let text = Expr {
        ty: Type::Str,
        kind: ExprKind::Builtin(
            Builtin::WarningFormat {
                entry: linecache::entry(types),
                environment,
            },
            vec![
                message,
                unpacking::string("DeprecationWarning"),
                unpacking::string(filename.to_owned()),
                unpacking::string(line.to_string()),
                Expr::integer(line),
                Expr::none(),
                root,
                unpacking::string("\n"),
            ],
        ),
    };
    let emit = Statement::Expr(Expr {
        ty: Type::None,
        kind: ExprKind::Builtin(
            Builtin::WarningWrite { stdout: false },
            vec![Expr::none(), text],
        ),
    });
    Statement::If(test, vec![emit], vec![])
}

/// Insert warnings only for concrete class factories selected by the
/// checked program. A shorter positional view and the full constructor
/// can have different ABIs. Compare the actual adapter, never its result
/// type or the bound context of a function with the same signature.
pub(super) fn warn_factory_invocations(
    graph: &SourceGraph,
    classes: &Classes,
    types: &Types,
    targets: &crate::callables::TargetCollector,
    functions: &mut [ir::Function],
    owners: &[ModuleId],
    entry: &mut ir::Function,
) -> StdResult<(), Report> {
    let mut warnings = HashMap::<Type, Vec<_>>::new();
    for (&key, &ty) in &targets.constructors {
        let class = &classes.definitions[key.0];
        if let Some(message) = class.deprecated_forwards.get("__init__") {
            warnings
                .entry(ty)
                .or_default()
                .push((types.constructor_global(key), message, class));
        }
    }
    if warnings.is_empty() {
        return Ok(());
    }
    for (f, &module) in functions
        .iter_mut()
        .zip(owners)
        .chain([(entry, &graph.entry)])
    {
        let original_locals = f.locals.len();
        let mut error = None;
        ir::walk_expressions_mut(&mut f.body, &mut |value| {
            let ExprKind::Invoke { callable, args } = &value.kind else {
                return;
            };
            let Some(cases) = warnings.get(&callable.ty) else {
                return;
            };
            // The walker enters an expression before visiting its operands.
            // The replacement invocation reads the fresh rooted target.
            if matches!(callable.kind, ExprKind::Local(id) if id >= original_locals) {
                return;
            }
            let Some(origin) = args.site.fixed() else {
                let class = cases[0].2;
                error.get_or_insert_with(|| {
                    graph.modules[class.definition.module].diagnostic(
                        &class.node(),
                        "a deprecated factory callback needs a positioned call site",
                    )
                });
                return;
            };
            let returns = value.ty;
            let line = origin.line;
            let filename = origin.frame.filename.clone();
            let ExprKind::Invoke { callable, mut args } =
                std::mem::replace(value, Expr::none()).kind
            else {
                unreachable!()
            };
            let mut scope = calls::ArgumentScope::default();
            let mut hold = |arg: Expr| {
                let slot = f.locals.len();
                let ty = arg.ty;
                f.locals.push(ty);
                scope.body.push(Statement::Assign(slot, arg));
                scope.clear.push(slot);
                Expr::local(slot, ty)
            };
            let target = hold(*callable);
            args.values = args.values.into_iter().map(hold).collect();
            for &(slot, message, _) in cases {
                scope.body.push(Statement::If(
                    Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(Builtin::IsFactorySlot(slot), vec![target.clone()]),
                    },
                    vec![deprecation(graph, types, module, &filename, line, message)],
                    vec![],
                ));
            }
            *value = scope.finish(Expr {
                ty: returns,
                kind: ExprKind::Invoke {
                    callable: Box::new(target),
                    args,
                },
            });
        });
        if let Some(error) = error {
            return Err(error);
        }
    }
    Ok(())
}
