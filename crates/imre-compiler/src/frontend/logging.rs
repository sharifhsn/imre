//! Bind the standard logger registry and keep message conversion behind the level check.
use super::calls::parameter;
use super::*;
use ir::LogOperation as Log;

fn operation(op: Log, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::Logging(op), args),
    }
}

fn text(value: &str) -> Expr {
    Expr {
        ty: Type::Str,
        kind: ExprKind::Str(value.to_owned()),
    }
}

/// Recognize a full version-1 configuration whose object definitions the native
/// logger registry cannot construct. Later duplicate keys replace earlier ones.
fn defines_logging_objects(config: ast::ExprDict<'_>) -> bool {
    let Some(fields) = config
        .items()
        .iter()
        .map(|item| {
            let key = item.key.as_ref()?.as_string_literal_expr()?;
            Some((key.value().to_str(), item.value))
        })
        .collect::<Option<HashMap<_, _>>>()
    else {
        return false;
    };
    let Some(ast::ExprKind::NumberLiteral(version)) =
        fields.get("version").map(|node| node.classify())
    else {
        return false;
    };
    if !matches!(&version.value(), ast::Number::Int(n) if n.as_i64() == Some(1))
        || fields
            .get("incremental")
            .is_some_and(|flag| !ast::helpers::is_const_false(*flag))
    {
        return false;
    }
    ["handlers", "formatters", "filters"].iter().any(|name| {
        fields
            .get(name)
            .and_then(|section| section.as_dict_expr())
            .is_some_and(|dict| dict.items().iter().any(|item| item.key.is_some()))
    })
}

impl Checker<'_> {
    fn handler_type(&self) -> Option<Type> {
        let id = self.graph.logging_definition("Handler")?;
        Some(Type::Class(*self.classes.declarations.ids.get(&id)?))
    }

    /// Register the completed record so a shutdown callback cannot observe uninitialized fields.
    pub(super) fn register_logging_handler(&self, class: usize, record: Expr) -> Expr {
        if let Some(Type::Class(base)) = self.handler_type()
            && (class == base
                || self.classes.declarations.definitions[class]
                    .bases
                    .contains(&base))
            && let Some(shutdown) = self.graph.logging_definition("_shutdown_handler")
        {
            return operation(
                Log::HandlerRegister(self.functions[&shutdown].id),
                record.ty,
                vec![record],
            );
        }
        record
    }

    pub(super) fn text_output_method(
        &mut self,
        stream: Expr,
        attribute: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        if matches!(attribute.attr().as_str(), "close" | "fileno") {
            let file = operation(Log::StreamFile, Type::TextIO, vec![stream]);
            let args = self.arguments(call, &[], Some(file))?;
            let (builtin, ty) = if attribute.attr().as_str() == "close" {
                (Builtin::TextClose, Type::None)
            } else {
                (Builtin::FileFileno, Type::Int)
            };
            return Ok(self.ordered_builtin(builtin, ty, args));
        }
        let (op, ty, params) = match attribute.attr().as_str() {
            "write" => (
                Log::WriteStream,
                self.types.optional(Type::Int),
                vec![parameter("s", Type::Str, None)],
            ),
            "flush" => (Log::FlushStream, Type::None, vec![]),
            _ => {
                return Err(error(
                    self.source,
                    &attribute,
                    "writable text stream supports write, flush, close and fileno",
                ));
            }
        };
        let args = self.arguments(call, &params, Some(stream))?;
        Ok(self.ordered_builtin(Builtin::Logging(op), ty, args))
    }

    /// Bind the private operations used by the public handler implementation.
    pub(super) fn handler_operation(
        &mut self,
        symbol: Intrinsic,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let source = &self.graph.modules[self.module];
        let Some(Binding::Definition(def)) = source.bindings.get("Handler") else {
            return Err(error(
                self.source,
                &call,
                "missing logging.Handler definition",
            ));
        };
        let handler = Type::Class(self.classes.declarations.ids[def]);
        let optional_name = self.types.optional(Type::Str);
        let (op, result, params) = match symbol {
            Intrinsic::HandlerFallback => (
                Log::Emit,
                Type::None,
                vec![
                    parameter("logger", Type::Logger, None),
                    parameter("level", Type::Int, None),
                    parameter("record", Type::LogRecord, None),
                    parameter("found", Type::Bool, None),
                ],
            ),
            Intrinsic::HandlerRename => (
                Log::HandlerRename,
                Type::None,
                vec![
                    parameter("handler", handler, None),
                    parameter("old", optional_name, None),
                    parameter("new", optional_name, None),
                ],
            ),
            Intrinsic::HandlerLookup => (
                Log::HandlerLookup,
                self.types.optional(handler),
                vec![parameter("name", Type::Str, None)],
            ),
            Intrinsic::HandlerNames => (Log::HandlerNames, Type::FrozenStrings, vec![]),
            Intrinsic::FileEncodingUsesUtf8 => (Log::FileEncodingUsesUtf8, Type::Bool, vec![]),
            Intrinsic::PrintActiveException => (Log::PrintActiveException, Type::None, vec![]),
            _ => unreachable!(),
        };
        let args = self.arguments(call, &params, None)?;
        Ok(self.ordered_builtin(Builtin::Logging(op), result, args))
    }

    /// A configuration literal can contain differently typed values. Give each
    /// nested map and list its ordered, mutable document layout at construction.
    pub(super) fn logging_dictionary_config(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let parameters = [parameter("config", documents::MAP, None)];
        let mut scalar = None;
        let mut needs_objects = false;
        let mut args = self.arguments_with(call, &parameters, None, |checker, _, argument| {
            if let ast::ExprKind::Dict(config) = argument.classify() {
                needs_objects = defines_logging_objects(config);
                return checker.expr_expected(argument, documents::MAP);
            }
            let value = checker.expr(argument)?;
            if let Some((Type::Str, ty)) = checker.types.mapping(value.ty) {
                scalar = match ty {
                    Type::None => Some(0),
                    Type::Bool => Some(1),
                    Type::Int => Some(2),
                    Type::Str => Some(3),
                    Type::Float => Some(7),
                    _ => None,
                };
                if scalar.is_some() {
                    return Ok(value);
                }
            }
            checker.document_coerce(value, documents::MAP, &argument)
        })?;
        if needs_objects {
            return Err(self.unsupported_builtin("logging.config.dictConfig", &call));
        }
        let op = if let Some(kind) = scalar {
            args.order.push(args.values.len());
            args.values.push(Expr::integer(kind));
            Log::DictConfigTyped
        } else {
            Log::DictConfig
        };
        Ok(self.ordered_builtin(Builtin::Logging(op), Type::None, args))
    }

    pub(super) fn logging_shutdown(&self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        if !call.arguments().is_empty() {
            return Err(error(
                self.source,
                &call,
                "native lowering of logging.shutdown supports only the no-argument form",
            ));
        }
        Err(self.unsupported_builtin("logging.shutdown", &call))
    }

    /// Read the configuration path only after evaluating all call arguments.
    pub(super) fn logging_file_config(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let parameters = [
            parameter("fname", Type::Str, None),
            parameter("defaults", Type::None, Some(Expr::none())),
            parameter(
                "disable_existing_loggers",
                Type::Bool,
                Some(Expr::boolean(true)),
            ),
            parameter(
                "encoding",
                self.types.optional(Type::Str),
                Some(Expr::absent(self.types.optional(Type::Str))),
            ),
        ];
        let mut needs_objects = calls::has_unpacking(call);
        if !needs_objects {
            let args = self.arguments_with(call, &parameters, None, |checker, index, node| {
                let expected = parameters[index].ty;
                // A defaults literal can mix value types. Check its entries as a document.
                if index == 1 && matches!(node.classify(), ast::ExprKind::Dict(_)) {
                    needs_objects = true;
                    return checker.expr_expected(node, documents::MAP);
                }
                let value = checker.expr_expected_if(node, expected, |_, _| true)?;
                Ok(checker.coerce(value, expected, &node).unwrap_or_else(|_| {
                    needs_objects = true;
                    // This argument list will be discarded after checking the remaining inputs.
                    Expr::none()
                }))
            })?;
            if !needs_objects {
                return Ok(self.ordered_builtin(
                    Builtin::Logging(Log::FileConfig),
                    Type::None,
                    args,
                ));
            }
        }
        Err(self.unsupported_builtin("logging.config.fileConfig", &call))
    }

    pub(super) fn logging_level_map(&self, names: bool) -> Expr {
        let (op, key, value) = if names {
            (Log::Names, Type::Str, Type::Int)
        } else {
            (Log::Numbers, Type::Int, Type::Str)
        };
        operation(op, self.types.dict(key, value), vec![])
    }

    pub(super) fn logging_levels(
        &mut self,
        symbol: Intrinsic,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let (op, ty, args) = match symbol {
            Intrinsic::AddLevelName => (
                Log::AddLevel,
                Type::None,
                self.arguments(
                    call,
                    &[
                        parameter("level", Type::Int, None),
                        parameter("levelName", Type::Str, None),
                    ],
                    None,
                )?,
            ),
            Intrinsic::LoggingDisable => {
                let params = [parameter("level", Type::Int, Some(Expr::integer(50)))];
                (
                    Log::Disable,
                    Type::None,
                    self.arguments_with(call, &params, None, |checker, _, arg| {
                        checker.checked_logging_level(arg)
                    })?,
                )
            }
            Intrinsic::LevelNamesMapping => (
                Log::NamesCopy,
                self.types.dict(Type::Str, Type::Int),
                self.arguments(call, &[], None)?,
            ),
            Intrinsic::GetLevelName => {
                let args = self.arguments_with(
                    call,
                    &[parameter("level", Type::Int, None)],
                    None,
                    |checker, _, arg| Ok(Self::string_value(checker.expr(arg)?)),
                )?;
                let (op, ty) = match args.values[0].ty {
                    Type::Int => (Log::LevelName, Type::Str),
                    Type::Str => (Log::LevelForName, self.types.string_or_int()),
                    _ => {
                        return Err(error(
                            self.source,
                            &call,
                            "expected a string or integer logging level",
                        ));
                    }
                };
                (op, ty, args)
            }
            _ => unreachable!(),
        };
        Ok(self.ordered_builtin(Builtin::Logging(op), ty, args))
    }

    pub(super) fn root_logger(&self) -> Expr {
        operation(
            Log::Get,
            Type::Logger,
            vec![Expr::absent(self.types.optional(Type::Str))],
        )
    }

    pub(super) fn get_logger(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let name = self.types.optional(Type::Str);
        let params = [parameter("name", name, Some(Expr::absent(name)))];
        let args = self.arguments(call, &params, None)?;
        Ok(self.ordered_builtin(Builtin::Logging(Log::Get), Type::Logger, args))
    }

    /// Validate the level inside the constructor, after all caller expressions ran.
    pub(super) fn new_logger(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let params = [
            parameter("name", Type::Str, None),
            parameter("level", Type::Int, Some(Expr::integer(0))),
        ];
        let mut scope = calls::ArgumentScope::default();
        let args = self.bind_supplied(
            call,
            &params,
            None,
            Some(&mut scope),
            &mut |checker, index, arg| {
                if index == 0 {
                    arg.checked(checker, Type::Str, false, None)
                } else {
                    Ok(Self::string_value(arg.value(checker)?))
                }
            },
        )?;
        let name = args.values[args.order[0]].clone();
        let level = self.checked_level_value(args.values[args.order[1]].clone(), &call)?;
        Ok(scope.finish(operation(Log::New, Type::Logger, vec![name, level])))
    }

    /// Invoke the bundled implementation after binding the caller's arguments in source order.
    fn logging_source_call(
        &mut self,
        name: &str,
        args: ir::CallArgs,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let sig = self
            .graph
            .logging_definition(name)
            .and_then(|def| self.functions.get(&def))
            .ok_or_else(|| {
                error(
                    self.source,
                    at,
                    &format!("missing native logging function {name}"),
                )
            })?;
        self.calls.insert(sig.id);
        Ok(self.call_value(sig, sig.returns, args))
    }

    pub(super) fn configure_logging(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let level = self.types.optional(Type::Int);
        let string = self.types.optional(Type::Str);
        let output = self.types.optional(Type::TextOutput);
        let handler = self
            .handler_type()
            .ok_or_else(|| error(self.source, &call, "missing logging.Handler"))?;
        let list = self.types.list(handler);
        let handlers = self.types.optional(list);
        let filename = self
            .types
            .union(&[Type::Str, Type::Path, Type::None])
            .expect("optional filename");
        let default_errors = self.coerce(text("backslashreplace"), string, &call)?;
        let kw = ParameterKind::KeywordOnly;
        let mut params = vec![
            kw.parameter("level", level, Some(Expr::absent(level))),
            kw.parameter("format", string, Some(Expr::absent(string))),
            kw.parameter("datefmt", string, Some(Expr::absent(string))),
            kw.parameter("force", Type::Bool, Some(Expr::boolean(false))),
            kw.parameter("stream", output, Some(Expr::absent(output))),
            kw.parameter("style", Type::Str, Some(text("%"))),
            kw.parameter("handlers", handlers, Some(Expr::absent(handlers))),
            kw.parameter("filename", filename, Some(Expr::absent(filename))),
            kw.parameter("filemode", Type::Str, Some(text("a"))),
            kw.parameter("encoding", string, Some(Expr::absent(string))),
            kw.parameter("errors", string, Some(default_errors)),
        ];
        let known = params.len();
        let mut unused = Vec::new();
        let mut unused_with_handlers = Vec::new();
        for keyword in call.arguments().keywords() {
            let Some(name) = keyword.arg().as_ref().map(|name| name.as_str()) else {
                continue;
            };
            if !params[..known].iter().any(|p| p.name == name) {
                unused.push(name);
                unused_with_handlers.push(name);
                if !params[known..].iter().any(|p| p.name == name) {
                    params.push(kw.parameter(name, Type::None, None));
                }
            } else if name == "filemode" {
                unused_with_handlers.push(name);
            }
        }
        let mut name = false;
        let mut args = self.arguments_with(call, &params, None, |checker, index, arg| {
            if index == 0 {
                let value = Self::string_value(checker.expr(arg)?);
                if value.ty == Type::Str {
                    name = true;
                    return checker.coerce(value, string, &arg);
                }
                return checker.coerce(value, level, &arg);
            }
            if index >= known {
                return checker.expr(arg);
            }
            if index == 6
                && !matches!(
                    arg.classify(),
                    ast::ExprKind::List(_) | ast::ExprKind::ListComp(_)
                )
            {
                let value = checker.expr(arg)?;
                // The private helper only reads this list. Preserve the original list and
                // its evaluation order without widening the caller's mutable list contract.
                if let (Some(Type::Class(child)), Type::Class(base)) =
                    (checker.types.element(value.ty), handler)
                    && checker.classes.declarations.definitions[child]
                        .bases
                        .contains(&base)
                {
                    let view = Expr {
                        ty: list,
                        kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
                    };
                    return checker.coerce(view, handlers, &arg);
                }
                return checker.coerce(value, handlers, &arg);
            }
            checker.expr_expected(arg, params[index].ty)
        })?;
        let mut scope = calls::ArgumentScope::default();
        if !unused.is_empty() {
            // Hold every operand in call order, including the options used only
            // for their names. Pass the known parameters to the bundled function.
            let held: Vec<_> = args
                .values
                .into_iter()
                .map(|v| scope.hold(self, v))
                .collect();
            args.values = args.order[..known]
                .iter()
                .map(|&i| held[i].clone())
                .collect();
            args.order = (0..known).collect();
        }
        let extra = args.values.len();
        if name {
            args.order.push(args.order[0]);
            args.order[0] = extra;
            args.values.push(Expr::absent(level));
        } else {
            args.order.push(extra);
            args.values.push(Expr::absent(string));
        }
        let supplied = |s| {
            call.arguments()
                .keywords()
                .iter()
                .any(|k| k.arg().as_ref().is_some_and(|n| n.as_str() == s))
        };
        for flag in [
            !supplied("format"),
            supplied("stream"),
            supplied("filename"),
        ] {
            args.order.push(args.values.len());
            args.values.push(Expr::boolean(flag));
        }
        // Whether these options conflict depends on the live root. The native
        // binder has already checked the type of every argument expression.
        let runtime_options = !unused.is_empty()
            || (supplied("filename") && supplied("stream"))
            || (supplied("handlers")
                && ["filename", "stream", "filemode"]
                    .iter()
                    .any(|s| supplied(s)));
        for names in [unused, unused_with_handlers] {
            args.order.push(args.values.len());
            args.values.push(text(&names.join(", ")));
        }
        let result = self.logging_source_call("_basic_config", args, &call)?;
        if runtime_options {
            self.graph.checked_overload(self.module, call.range());
        }
        Ok(scope.finish(result))
    }

    /// Share _checkLevel between global suppression and logger thresholds.
    fn checked_logging_level(&mut self, arg: ast::Expr<'_>) -> Result<Expr, String> {
        let value = Self::string_value(self.expr(arg)?);
        self.checked_level_value(value, &arg)
    }

    fn checked_level_value(&mut self, value: Expr, arg: &impl Ranged) -> Result<Expr, String> {
        match value.ty {
            Type::Int => Ok(value),
            Type::Bool => Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
            }),
            Type::Str => {
                let level = self.coerce(value, self.types.string_or_int(), arg)?;
                self.logging_source_call("_checkLevel", ir::CallArgs::positional(vec![level]), arg)
            }
            ty if dataclass_values::can_format(ty, self.types, self.classes)
                && !matches!(ty, Type::Class(_)) =>
            {
                let description = Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::Repr, vec![value]),
                };
                Ok(operation(Log::InvalidLevel, Type::Int, vec![description]))
            }
            _ => Err(error(
                self.source,
                arg,
                "unable to represent this invalid logging level",
            )),
        }
    }

    pub(super) fn new_log_manager(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let root = self.types.optional(Type::Logger);
        let args = self.arguments(call, &[parameter("rootnode", root, None)], None)?;
        Ok(self.ordered_builtin(Builtin::Logging(Log::NewManager), Type::LogManager, args))
    }

    pub(super) fn log_manager_attribute(
        &self,
        manager: Expr,
        attr: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        let (op, ty) = match attr.attr().as_str() {
            "root" => (Log::ManagerRoot, self.types.optional(Type::Logger)),
            "disable" => (Log::ManagerDisable, Type::Int),
            _ => {
                return Err(error(
                    self.source,
                    &attr,
                    "unsupported logging.Manager attribute",
                ));
            }
        };
        Ok(operation(op, ty, vec![manager]))
    }

    /// The property validates its argument after both assignment expressions have run.
    pub(super) fn set_manager_disable(
        &mut self,
        manager: Expr,
        value: Expr,
        target: ast::Expr<'_>,
    ) -> Result<Statement, String> {
        let mut scope = calls::ArgumentScope::default();
        let value = scope.hold(self, Self::string_value(value));
        let manager = scope.hold(self, manager);
        let level = self.checked_level_value(value, &target)?;
        Ok(Statement::Expr(scope.finish(operation(
            Log::SetManagerDisable,
            Type::None,
            vec![manager, level],
        ))))
    }

    pub(super) fn logger_attribute(
        &self,
        logger: Expr,
        attribute: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        match attribute.attr().as_str() {
            "_cache" => Ok(operation(
                Log::EnabledCache,
                self.types.dict(Type::Int, Type::Bool),
                vec![logger],
            )),
            "handlers" => {
                let handler = self.handler_type().ok_or_else(|| {
                    error(
                        self.source,
                        &attribute,
                        "missing logging.Handler definition",
                    )
                })?;
                Ok(operation(
                    Log::Handlers,
                    self.types.list(handler),
                    vec![logger],
                ))
            }
            "disabled" => Ok(operation(Log::Disabled, Type::Bool, vec![logger])),
            "manager" => Ok(operation(Log::Manager, Type::LogManager, vec![logger])),
            "propagate" => Ok(operation(Log::Propagate, Type::Bool, vec![logger])),
            "root" => Ok(operation(Log::Root, Type::Logger, vec![logger])),
            "parent" => Ok(operation(
                Log::Parent,
                self.types.optional(Type::Logger),
                vec![logger],
            )),
            "name" => Ok(operation(Log::Name, Type::Str, vec![logger])),
            "level" => Ok(operation(Log::Level, Type::Int, vec![logger])),
            _ => Err(error(
                self.source,
                &attribute,
                "supported logger attributes are name, level, parent and root",
            )),
        }
    }

    pub(super) fn logger_method(
        &mut self,
        logger: Expr,
        attribute: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        if name == "makeRecord" {
            return self.logger_make_record(logger, call);
        }
        if matches!(name, "addHandler" | "removeHandler") {
            let handler = self.handler_type().ok_or_else(|| {
                error(
                    self.source,
                    &attribute,
                    "missing logging.Handler definition",
                )
            })?;
            let args = self.arguments(call, &[parameter("hdlr", handler, None)], Some(logger))?;
            let op = if name == "addHandler" {
                Log::AddHandler
            } else {
                Log::RemoveHandler
            };
            return Ok(self.ordered_builtin(Builtin::Logging(op), Type::None, args));
        }
        if matches!(name, "setLevel" | "isEnabledFor") {
            let params = [parameter("level", Type::Int, None)];
            let (op, ty, args) = if name == "setLevel" {
                let args =
                    self.arguments_with(call, &params, Some(logger), |checker, _, arg| {
                        checker.checked_logging_level(arg)
                    })?;
                (Log::SetLevel, Type::None, args)
            } else {
                (
                    Log::Enabled,
                    Type::Bool,
                    self.arguments(call, &params, Some(logger))?,
                )
            };
            return Ok(self.ordered_builtin(Builtin::Logging(op), ty, args));
        }
        let (op, ty) = match name {
            "hasHandlers" => (Log::HasHandlers, Type::Bool),
            "getChildren" => (Log::Children, self.types.set(Type::Logger)),
            "getEffectiveLevel" => (Log::EffectiveLevel, Type::Int),
            _ => {
                let level = match name {
                    "log" => None,
                    "debug" => Some(10),
                    "info" => Some(20),
                    "warning" => Some(30),
                    "error" => Some(40),
                    "critical" | "fatal" => Some(50),
                    _ => {
                        return Err(error(
                            self.source,
                            &call,
                            "unsupported logger method or argument count",
                        ));
                    }
                };
                return self.log_message(logger, level, false, call);
            }
        };
        let args = self.arguments(call, &[], Some(logger))?;
        Ok(self.ordered_builtin(Builtin::Logging(op), ty, args))
    }

    pub(super) fn root_log(
        &mut self,
        level: Option<u8>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        self.log_message(self.root_logger(), level, true, call)
    }

    /// Bind an inherited adapter logging method at its original call site.
    pub(super) fn adapter_event(
        &mut self,
        class: usize,
        receiver: &Expr,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let method_level = match name {
            "log" => None,
            "debug" => Some(10),
            "info" => Some(20),
            "warning" => Some(30),
            "error" => Some(40),
            "critical" => Some(50),
            _ => return Ok(None),
        };
        let Some(base) = self
            .graph
            .logging_definition("LoggerAdapter")
            .and_then(|def| self.classes.declarations.ids.get(&def))
            .copied()
        else {
            return Ok(None);
        };
        if class != base
            && !self.classes.declarations.definitions[class]
                .bases
                .contains(&base)
        {
            return Ok(None);
        }
        if name != "log" && self.classes.methods[class].contains_key("log") {
            return Err(error(
                self.source,
                &call,
                "forwarding adapter methods to an overridden log signature is unsupported",
            ));
        }
        let receiver = self.coerce(receiver.clone(), Type::Class(base), &call)?;
        self.log_message(receiver, method_level, false, call)
            .map(Some)
    }

    fn log_message(
        &mut self,
        logger: Expr,
        implicit_level: Option<u8>,
        root: bool,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let adapter = logger.ty != Type::Logger;
        let params = [
            parameter("level", Type::Int, None),
            parameter("msg", Type::None, None),
            ParameterKind::Variadic.parameter("args", Type::None, None),
            ParameterKind::KeywordOnly.parameter("extra", Type::None, Some(Expr::none())),
        ];
        let skip = usize::from(implicit_level.is_some());
        let mut scope = calls::ArgumentScope::default();
        let logger = scope.hold(self, logger);
        let mut record_types = Ok(());
        let args = self.arguments_with(call, &params[skip..], None, |checker, index, node| {
            let value = match index + skip {
                0 => {
                    let level = checker.expr_expected(node, Type::Int)?;
                    if level.tagged_integer_literal().is_some() {
                        return Ok(level);
                    }
                    level
                }
                1 | 2 => {
                    let value = if adapter && index + skip == 1 {
                        checker.expr_expected(node, Type::Str)?
                    } else {
                        checker.expr(node)?
                    };
                    // Diagnose the argument expressions before rejecting a record layout.
                    if record_types.is_ok() {
                        record_types = checker.check_record_value_type(value.ty, &node);
                    }
                    value
                }
                _ if adapter => {
                    let fields = checker.types.dict(Type::Str, Type::Str);
                    let value = if matches!(node.classify(), ast::ExprKind::Dict(_)) {
                        checker.expr_expected(node, fields)?
                    } else {
                        checker.expr(node)?
                    };
                    checker.coerce(value, checker.types.optional(fields), &node)?
                }
                _ => checker.logging_extra(node)?,
            };
            Ok(scope.hold(checker, value))
        })?;
        record_types?;
        let bound = |index: usize| args.values[args.order[index - skip]].clone();
        let level = implicit_level
            .map(Expr::integer)
            .unwrap_or_else(|| bound(0));
        let original = bound(1);
        let arguments = bound(2);
        let extra = bound(3);
        let extra = (extra.ty != Type::None).then_some(extra);
        // Module-level convenience functions install the default handler after
        // evaluating the message arguments, even when the root filters the event.
        if root {
            scope.body.push(Statement::Expr(self.logging_source_call(
                "_auto_config",
                ir::CallArgs::positional(Vec::new()),
                &call,
            )?));
        }
        let event = if adapter {
            let enabled = self.logging_source_call(
                "_adapter_enabled",
                ir::CallArgs::positional(vec![logger.clone(), level.clone()]),
                &call,
            )?;
            let has_extra = Expr::boolean(extra.is_some());
            let context = self.types.optional(self.types.dict(Type::Str, Type::Str));
            let processed = self.logging_source_call(
                "_adapter_process",
                ir::CallArgs::positional(vec![
                    logger,
                    original,
                    extra.unwrap_or_else(|| Expr::absent(context)),
                    has_extra,
                ]),
                &call,
            )?;
            let mut prepared = calls::ArgumentScope::default();
            let held = prepared.hold(self, processed);
            let field = |index, ty| Expr {
                ty,
                kind: ExprKind::Field(Box::new(held.clone()), index),
            };
            let forwarded = self.log_event(
                field(0, Type::Logger),
                level,
                field(1, Type::Str),
                arguments,
                Some(field(2, context)),
                call,
            )?;
            when_enabled(enabled, prepared.finish(forwarded))
        } else {
            self.log_event(logger, level, original, arguments, extra, call)?
        };
        Ok(scope.finish(event))
    }

    fn log_event(
        &mut self,
        logger: Expr,
        level: Expr,
        original: Expr,
        arguments: Expr,
        extra: Option<Expr>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let enabled = operation(
            Log::Enabled,
            Type::Bool,
            vec![logger.clone(), level.clone()],
        );
        let path = text(
            self.graph.modules[self.module]
                .path
                .to_string_lossy()
                .as_ref(),
        );
        let line = self.source[..usize::from(call.start())]
            .bytes()
            .filter(|&b| b == b'\n')
            .count()
            + 1;
        let lineno = Expr::integer(line);
        let caller = caller_name(
            self.graph.modules[self.module].parsed.syntax().body(),
            call.range(),
        );
        let record = logging_records::op(
            ir::LogRecordOperation::New,
            Type::LogRecord,
            vec![
                operation(Log::Name, Type::Str, vec![logger.clone()]),
                level.clone(),
                path,
                lineno,
                original,
                arguments,
                Expr::none(),
                text(caller),
                Expr::none(),
            ],
        );
        let record = if let Some(extra) = extra {
            self.record_with_extra(record, extra)
        } else {
            record
        };
        let emit = self.logging_source_call(
            "_deliver",
            ir::CallArgs::positional(vec![logger, level, record]),
            &call,
        )?;
        Ok(when_enabled(enabled, emit))
    }
}

fn caller_name(body: ast::Suite<'_>, call: TextRange) -> &str {
    use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

    struct Caller<'a> {
        call: TextRange,
        name: &'a str,
    }
    impl<'a> Visitor<'a> for Caller<'a> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            if !stmt.range().contains_range(self.call) {
                return;
            }
            let scope = match stmt.classify() {
                ast::StmtKind::FunctionDef(f) => Some((f.name().as_str(), &f.body())),
                ast::StmtKind::ClassDef(c) => Some((c.name().as_str(), &c.body())),
                _ => None,
            };
            if let Some((name, body)) = scope
                && body.iter().any(|s| s.range().contains_range(self.call))
            {
                self.name = name;
                self.visit_body(*body);
            } else {
                walk_stmt(self, stmt.classify());
            }
        }

        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            if !expr.range().contains_range(self.call) {
                return;
            }
            match expr.classify() {
                ast::ExprKind::Lambda(f) if f.body().range().contains_range(self.call) => {
                    self.name = "<lambda>"
                }
                ast::ExprKind::Generator(g)
                    if !g
                        .generators()
                        .at(0)
                        .iter()
                        .range()
                        .contains_range(self.call) =>
                {
                    self.name = "<genexpr>"
                }
                _ => {}
            }
            walk_expr(self, expr.classify());
        }
    }
    let mut caller = Caller {
        call,
        name: "<module>",
    };
    caller.visit_body(body);
    caller.name
}

fn when_enabled(enabled: Expr, event: Expr) -> Expr {
    Expr {
        ty: Type::None,
        kind: ExprKind::Conditional(Box::new(enabled), Box::new(event), Box::new(Expr::none())),
    }
}
