//! Bind scalar standard-library calls to their native runtime entry points.

use super::*;
use crate::netstd::{NativeClass, Operand, Param, Preset, Receiver, native_fn};

impl Checker<'_> {
    /// Evaluate the supplied operands in source order, then call the runtime function.
    pub(super) fn native_call(
        &mut self,
        call: &ast::ExprCall,
        key: &'static str,
    ) -> Result<Expr, String> {
        let Some(function) = native_fn(key) else {
            return Err(error(
                self.source,
                call,
                &format!("{key} cannot be called in native code"),
            ));
        };
        let params = self.native_parameters(function.params, function.positional_only);
        let args = self.arguments_with(call, &params, None, |checker, index, node| {
            checker.native_operand(node, function.params[index].operand, key)
        })?;
        Ok(self.ordered_builtin(Builtin::Native(function.symbol), function.returns, args))
    }

    fn native_operand(
        &mut self,
        node: &ast::Expr,
        operand: Operand,
        key: &str,
    ) -> Result<Expr, String> {
        match operand {
            Operand::Float => {
                let value = self.expr(node)?;
                match value.ty {
                    Type::Float => Ok(value),
                    Type::Int | Type::Bool => Ok(Expr {
                        ty: Type::Float,
                        kind: ExprKind::Builtin(Builtin::Float(None), vec![value]),
                    }),
                    _ => Err(error(
                        self.source,
                        node,
                        &format!("{key} requires an integer or float"),
                    )),
                }
            }
            Operand::Path => {
                let value = self.expr(node)?;
                let value = Self::enum_text(value);
                if matches!(value.ty, Type::StrLiteral(_)) {
                    return self.coerce(value, Type::Str, node);
                }
                self.path_text(value, node)
            }
            Operand::StrList => {
                let names = self.types.list(Type::Str);
                self.direct_argument(node, names, false)
            }
            Operand::BytesList => {
                let parts = self.types.list(Type::Bytes);
                self.direct_argument(node, parts, false)
            }
            Operand::Int | Operand::Str | Operand::Bytes | Operand::ByteArray => {
                self.direct_argument(node, operand.ty(), false)
            }
        }
    }

    /// atexit.register(function) for a source function without parameters. The
    /// program runs the registered calls, newest first, when its body finishes.
    pub(super) fn atexit_register(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        self.reject_builtin_keywords(call)?;
        let unsupported = || {
            error(
                self.source,
                call,
                "native atexit.register takes one module function without arguments",
            )
        };
        let [node @ ast::Expr::Name(name)] = call.arguments.args.as_ref() else {
            return Err(unsupported());
        };
        let Some(Binding::Definition(definition)) = self.resolve(node) else {
            return Err(unsupported());
        };
        let Some(signature) = self.functions.get(&definition) else {
            return Err(error(
                self.source,
                name,
                "this atexit callback needs object dispatch",
            ));
        };
        if !signature.params.is_empty() {
            return Err(unsupported());
        }
        let entry = (signature.id, signature.returns);
        let mut callbacks = self.globals.atexit.borrow_mut();
        let index = callbacks
            .iter()
            .position(|known| *known == entry)
            .unwrap_or_else(|| {
                callbacks.push(entry);
                callbacks.len() - 1
            });
        Ok(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                Builtin::Native("imre_net_atexit_register"),
                vec![Expr::integer(index)],
            ),
        })
    }

    /// importlib.resources.files(package) for a package compiled into the program:
    /// the directory of its source, as `__file__` reports it.
    pub(super) fn resource_files(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        self.reject_builtin_keywords(call)?;
        let directory = match call.arguments.args.as_ref() {
            [ast::Expr::StringLiteral(package)] => self
                .graph
                .modules
                .iter()
                .position(|module| module.name == package.value.to_str())
                .and_then(|module| {
                    let file = self.graph.module_filename(module);
                    file.parent()
                        .map(|path| path.to_string_lossy().into_owned())
                }),
            _ => None,
        };
        let Some(directory) = directory else {
            return Err(error(
                self.source,
                call,
                "importlib.resources.files takes the literal name of an imported package",
            ));
        };
        Ok(paths::operation(
            ir::PathOperation::New,
            Type::Path,
            vec![unpacking::string(directory)],
        ))
    }

    /// importlib.resources.as_file(path): a file on disk needs no extraction.
    pub(super) fn resource_context(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        self.reject_builtin_keywords(call)?;
        let [node] = call.arguments.args.as_ref() else {
            return Err(error(self.source, call, "as_file takes one path"));
        };
        let path = self.direct_argument(node, Type::Path, false)?;
        Ok(Expr {
            ty: Type::Native(NativeClass::ResourceContext),
            kind: ExprKind::Builtin(Builtin::Native("imre_net_resource_context"), vec![path]),
        })
    }

    fn resource_protocol(
        &mut self,
        receiver: Expr,
        attr: &ast::ExprAttribute,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let enter = attr.attr.as_str() == "__enter__";
        let arguments = &call.arguments;
        if !arguments.keywords.is_empty()
            || arguments.args.len() != if enter { 0 } else { 3 }
            || !arguments.args.iter().all(ast::Expr::is_none_literal_expr)
        {
            return Err(error(
                self.source,
                call,
                "as_file contexts support __enter__() and __exit__(None, None, None)",
            ));
        }
        let (symbol, ty) = if enter {
            ("imre_net_resource_enter", Type::Path)
        } else {
            ("imre_net_resource_exit", Type::None)
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Native(symbol), vec![receiver]),
        })
    }

    /// calendar.timegm reads the first six fields of an exact integer time tuple.
    pub(super) fn calendar_timegm(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        self.reject_builtin_keywords(call)?;
        let [node] = call.arguments.args.as_ref() else {
            return Err(error(self.source, call, "timegm takes one time tuple"));
        };
        let value = self.expr(node)?;
        let fields = self
            .types
            .fields(value.ty)
            .filter(|fields| fields.len() >= 6 && fields[..6].iter().all(|ty| *ty == Type::Int));
        if fields.is_none() {
            return Err(error(
                self.source,
                node,
                "timegm requires a tuple or struct_time with at least six integer fields",
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let tuple = scope.hold(self, value);
        let parts = (0..6)
            .map(|index| Expr {
                ty: Type::Int,
                kind: ExprKind::Field(Box::new(tuple.clone()), index),
            })
            .collect();
        Ok(scope.finish(Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Native("imre_net_timegm"), parts),
        }))
    }

    /// The builtin warning class a category expression names, with the name to display.
    fn warning_category(&self, node: &ast::Expr) -> Option<(usize, String)> {
        use imre_ast::exceptions::{Kind, WARNING_CATEGORIES};
        let raw = self.exception_category(node)?;
        let declarations = self.types.exception_declarations();
        let declared = declarations.iter().find(|declared| declared.id == raw);
        let (candidates, name): (Vec<u32>, String) = match declared {
            Some(declared) => (
                std::iter::once(declared.base)
                    .chain(declared.ancestors.iter().copied())
                    .collect(),
                declared.name.clone(),
            ),
            None => (vec![raw], Kind::try_from_raw(raw)?.name().to_owned()),
        };
        let positions: Vec<usize> = candidates
            .into_iter()
            .filter_map(Kind::try_from_raw)
            .filter_map(|kind| WARNING_CATEGORIES.iter().position(|known| *known == kind))
            .collect();
        // A subclass of a specific category is filtered as that category.
        let position = positions
            .iter()
            .copied()
            .find(|&position| position != 0)
            .or_else(|| positions.first().copied())?;
        Some((position, name))
    }

    /// warnings.warn(message, category=UserWarning, stacklevel=1, source=None).
    ///
    /// The category must name a warning class. The warning is attributed to this
    /// call site whatever the stack level.
    pub(super) fn warnings_warn(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        let mut category = (3, "UserWarning".to_owned());
        if let Some(node) = call.arguments.find_argument_value("category", 1)
            && !node.is_none_literal_expr()
        {
            category = self.warning_category(node).ok_or_else(|| {
                error(
                    self.source,
                    node,
                    "warnings.warn requires a warning class as its category",
                )
            })?;
        }
        let origin = self.fixed_origin(call.range(), None);
        let (_, line_start) =
            self.graph
                .session
                .source_line_start(self.module, self.source, call.range().start());
        let text = self.source[line_start.to_usize()..]
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        let module = if self.module == self.graph.entry {
            "__main__".to_owned()
        } else {
            self.graph.modules[self.module].name.to_string()
        };
        let constant = |name: &str, value: Expr| {
            ParameterKind::KeywordOnly.parameter(name, value.ty, Some(value))
        };
        let params = [
            ParameterKind::PositionalOrKeyword.parameter("message", Type::Str, None),
            ParameterKind::PositionalOrKeyword.parameter(
                "category",
                Type::Int,
                Some(Expr::integer(category.0)),
            ),
            ParameterKind::PositionalOrKeyword.parameter(
                "stacklevel",
                Type::Int,
                Some(Expr::integer(1)),
            ),
            ParameterKind::PositionalOrKeyword.parameter("source", Type::Int, Some(Expr::integer(0))),
            // Compiler-supplied operands; these names cannot be written as keywords.
            constant(".name", unpacking::string(category.1)),
            constant(".module", unpacking::string(module)),
            constant(".filename", unpacking::string(origin.frame.filename.clone())),
            constant(".line", Expr::integer(origin.line)),
            constant(".text", unpacking::string(text)),
        ];
        let position = category.0;
        let args = self.arguments_with(call, &params, None, |checker, index, node| match index {
            0 => checker.direct_argument(node, Type::Str, false),
            1 => Ok(Expr::integer(position)),
            2 => checker.direct_argument(node, Type::Int, false),
            _ if node.is_none_literal_expr() => Ok(Expr::integer(0)),
            _ => Err(error(
                checker.source,
                node,
                "warnings.warn supports only source=None",
            )),
        })?;
        Ok(self.ordered_builtin(Builtin::Native("imre_net_warn"), Type::None, args))
    }

    fn native_parameters(&self, params: &[Param], positional_only: usize) -> Vec<Parameter> {
        let names = self.types.list(Type::Str);
        params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                let kind = if index < positional_only {
                    ParameterKind::PositionalOnly
                } else {
                    ParameterKind::PositionalOrKeyword
                };
                let preset = param.preset.map(|preset| match preset {
                    Preset::Int(value) => Expr::integer(value),
                });
                let ty = match param.operand {
                    Operand::StrList => names,
                    Operand::BytesList => self.types.list(Type::Bytes),
                    operand => operand.ty(),
                };
                kind.parameter(param.name, ty, preset)
            })
            .collect()
    }

    /// Call a table-described method of a socket or of an opaque runtime object.
    pub(super) fn native_method(
        &mut self,
        kind: Receiver,
        receiver: Expr,
        attr: &ast::ExprAttribute,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        match (kind, attr.attr.as_str()) {
            (Receiver::Class(NativeClass::ResourceContext), "__enter__" | "__exit__") => {
                return self.resource_protocol(receiver, attr, call);
            }
            (Receiver::Class(NativeClass::SslContext), "wrap_socket") => {
                return self.tls_wrap_socket(receiver, call);
            }
            (Receiver::Socket, "selected_alpn_protocol") => {
                return self.tls_optional_text(
                    receiver,
                    call,
                    "selected_alpn_protocol",
                    "imre_net_tls_has_alpn",
                    "imre_net_tls_alpn",
                );
            }
            (Receiver::Socket, "version") => {
                return self.tls_optional_text(
                    receiver,
                    call,
                    "version",
                    "imre_net_tls_has_version",
                    "imre_net_tls_version",
                );
            }
            _ => {}
        }
        let Some(method) = crate::netstd::native_method(kind, attr.attr.as_str()) else {
            let class = match kind {
                Receiver::Socket => "socket",
                Receiver::Bytes => "bytes",
                Receiver::Class(class) => class.name(),
            };
            return Err(error(
                self.source,
                call,
                &format!("unsupported {class} method {}", attr.attr),
            ));
        };
        let params = self.native_parameters(method.params, 0);
        let args = self.arguments_with(call, &params, Some(receiver), |checker, index, node| {
            checker.native_operand(node, method.params[index].operand, method.name)
        })?;
        Ok(self.ordered_builtin(Builtin::Native(method.symbol), method.returns, args))
    }

    /// Read a data attribute of an opaque runtime object.
    pub(super) fn native_attribute(
        &mut self,
        class: NativeClass,
        receiver: Expr,
        attribute: &ast::ExprAttribute,
    ) -> Result<Expr, String> {
        let Some(property) = crate::netstd::native_property(class, attribute.attr.as_str()) else {
            return Err(error(
                self.source,
                attribute,
                &format!("unsupported {} attribute {}", class.name(), attribute.attr),
            ));
        };
        Ok(Expr {
            ty: property.ty,
            kind: ExprKind::Builtin(Builtin::Native(property.getter), vec![receiver]),
        })
    }

    /// A socket timeout as (seconds, is None). The seconds are zero for None.
    fn timeout_operands(
        &mut self,
        scope: &mut calls::ArgumentScope,
        node: &ast::Expr,
        what: &str,
    ) -> Result<(Expr, Expr), String> {
        let float = |value: Expr| {
            if value.ty == Type::Float {
                value
            } else {
                Expr {
                    ty: Type::Float,
                    kind: ExprKind::Builtin(Builtin::Float(None), vec![value]),
                }
            }
        };
        let zero = Expr {
            ty: Type::Float,
            kind: ExprKind::Float(0.0),
        };
        if node.is_none_literal_expr() {
            return Ok((zero, Expr::boolean(true)));
        }
        let value = self.expr(node)?;
        match value.ty {
            Type::None => {
                scope.hold(self, value);
                Ok((zero, Expr::boolean(true)))
            }
            Type::Int | Type::Float | Type::Bool => Ok((float(value), Expr::boolean(false))),
            ty => {
                let Some(payload @ (Type::Int | Type::Float)) = self.types.payload(ty) else {
                    return Err(error(
                        self.source,
                        node,
                        &format!("{what} takes a number of seconds or None"),
                    ));
                };
                let held = scope.hold(self, value);
                let absent = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::IsNone, vec![held.clone()]),
                };
                let present = float(Expr {
                    ty: payload,
                    kind: ExprKind::Unwrap(Box::new(held)),
                });
                let seconds = Expr {
                    ty: Type::Float,
                    kind: ExprKind::Conditional(
                        Box::new(absent.clone()),
                        Box::new(zero),
                        Box::new(present),
                    ),
                };
                Ok((seconds, absent))
            }
        }
    }

    /// socket.settimeout(value) for a number of seconds or None.
    pub(super) fn socket_settimeout(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        self.reject_builtin_keywords(call)?;
        let [value] = call.arguments.args.as_ref() else {
            return Err(error(
                self.source,
                call,
                "settimeout() takes exactly one argument",
            ));
        };
        let mut scope = calls::ArgumentScope::default();
        let receiver = scope.hold(self, receiver);
        let (seconds, blocking) = self.timeout_operands(&mut scope, value, "settimeout()")?;
        Ok(scope.finish(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                Builtin::Native("imre_net_sock_settimeout"),
                vec![receiver, seconds, blocking],
            ),
        }))
    }

    /// socket.gettimeout(): the timeout in seconds, or None for a blocking socket.
    pub(super) fn socket_gettimeout(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        if !call.arguments.is_empty() {
            return Err(error(self.source, call, "gettimeout() takes no arguments"));
        }
        let mut scope = calls::ArgumentScope::default();
        let receiver = scope.hold(self, receiver);
        let optional = self.types.optional(Type::Float);
        let blocking = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(
                Builtin::Native("imre_net_sock_blocking"),
                vec![receiver.clone()],
            ),
        };
        let seconds = Expr {
            ty: Type::Float,
            kind: ExprKind::Builtin(Builtin::Native("imre_net_sock_timeout"), vec![receiver]),
        };
        Ok(scope.finish(Expr {
            ty: optional,
            kind: ExprKind::Conditional(
                Box::new(blocking),
                Box::new(Expr::absent(optional)),
                Box::new(Expr {
                    ty: optional,
                    kind: ExprKind::Present(Box::new(seconds)),
                }),
            ),
        }))
    }

    /// socket.makefile("rb"): the buffered binary reader over a stream socket.
    pub(super) fn socket_makefile(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let binary = call
            .arguments
            .find_argument_value("mode", 0)
            .is_some_and(|mode| {
                matches!(mode, ast::Expr::StringLiteral(text) if text.value.to_str() == "rb")
            });
        if !binary || call.arguments.len() != 1 {
            return Err(error(
                self.source,
                call,
                "socket.makefile supports only the buffered binary reader makefile(\"rb\")",
            ));
        }
        Ok(Expr {
            ty: Type::Native(NativeClass::SocketFile),
            kind: ExprKind::Builtin(Builtin::Native("imre_net_sock_makefile"), vec![receiver]),
        })
    }

    /// socket.getaddrinfo(host, port, family=0, type=0, proto=0, flags=0).
    ///
    /// Rows are (family, type, proto, canonname, (host, port)) with integer family,
    /// type and protocol; an IPv6 address omits its flow information and scope.
    pub(super) fn socket_getaddrinfo(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        let zero = || Some(Expr::integer(0));
        let params = [
            ("host", Type::Str, None),
            ("port", Type::Int, None),
            ("family", Type::Int, zero()),
            ("type", Type::Int, zero()),
            ("proto", Type::Int, zero()),
            ("flags", Type::Int, zero()),
        ]
        .map(|(name, ty, default)| ParameterKind::PositionalOrKeyword.parameter(name, ty, default));
        let args = self.arguments(call, &params, None)?;
        let address = self.types.tuple(vec![Type::Str, Type::Int]);
        let row = self
            .types
            .tuple(vec![Type::Int, Type::Int, Type::Int, Type::Str, address]);
        let rows = self.types.list(row);
        Ok(self.ordered_builtin(Builtin::Native("imre_net_getaddrinfo"), rows, args))
    }

    /// socket.create_connection(address, timeout, source_address) over either family.
    pub(super) fn socket_create_connection(
        &mut self,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let known = call.arguments.keywords.iter().all(|keyword| {
            matches!(
                keyword.arg.as_deref(),
                Some("address" | "timeout" | "source_address")
            )
        });
        let supplied = |name: &str, index: usize| call.arguments.find_argument_value(name, index);
        let Some(address) = supplied("address", 0).filter(|_| known && call.arguments.args.len() <= 3)
        else {
            return Err(error(
                self.source,
                call,
                "socket.create_connection takes address, timeout and source_address",
            ));
        };
        let pair = self.types.tuple(vec![Type::Str, Type::Int]);
        let mut scope = calls::ArgumentScope::default();
        let address = self.expr_expected(address, pair)?;
        let address = scope.hold(self, address);
        let (seconds, blocking, timed) = match supplied("timeout", 1) {
            Some(node) => {
                let (seconds, blocking) =
                    self.timeout_operands(&mut scope, node, "create_connection() timeout")?;
                (seconds, blocking, true)
            }
            None => (
                Expr {
                    ty: Type::Float,
                    kind: ExprKind::Float(0.0),
                },
                Expr::boolean(true),
                false,
            ),
        };
        let mut operands = vec![address, seconds, blocking, Expr::boolean(timed)];
        if let Some(node) = supplied("source_address", 2).filter(|node| !node.is_none_literal_expr())
        {
            let source = self.expr_expected(node, pair)?;
            operands.push(scope.hold(self, source));
        }
        Ok(scope.finish(Expr {
            ty: Type::Socket,
            kind: ExprKind::Builtin(Builtin::Native("imre_net_create_connection"), operands),
        }))
    }

    /// socket.getdefaulttimeout(): the timeout new sockets start with, or None.
    pub(super) fn socket_getdefaulttimeout(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        if !call.arguments.is_empty() {
            return Err(error(
                self.source,
                call,
                "getdefaulttimeout() takes no arguments",
            ));
        }
        let optional = self.types.optional(Type::Float);
        let native = |symbol: &'static str, ty: Type| Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Native(symbol), Vec::new()),
        };
        Ok(Expr {
            ty: optional,
            kind: ExprKind::Conditional(
                Box::new(native("imre_net_defaulttimeout_none", Type::Bool)),
                Box::new(Expr::absent(optional)),
                Box::new(Expr {
                    ty: optional,
                    kind: ExprKind::Present(Box::new(native(
                        "imre_net_defaulttimeout",
                        Type::Float,
                    ))),
                }),
            ),
        })
    }

    /// socket.setdefaulttimeout(value) for a number of seconds or None.
    pub(super) fn socket_setdefaulttimeout(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        self.reject_builtin_keywords(call)?;
        let [value] = call.arguments.args.as_ref() else {
            return Err(error(
                self.source,
                call,
                "setdefaulttimeout() takes exactly one argument",
            ));
        };
        let mut scope = calls::ArgumentScope::default();
        let (seconds, blocking) = self.timeout_operands(&mut scope, value, "setdefaulttimeout()")?;
        Ok(scope.finish(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                Builtin::Native("imre_net_setdefaulttimeout"),
                vec![seconds, blocking],
            ),
        }))
    }

    /// Assign a writable data attribute of an opaque runtime object.
    pub(super) fn native_store(
        &mut self,
        class: NativeClass,
        receiver: Expr,
        attribute: &ast::ExprAttribute,
        value: Expr,
    ) -> Result<Statement, String> {
        let property = crate::netstd::native_property(class, attribute.attr.as_str());
        let Some((setter, ty)) =
            property.and_then(|property| Some((property.setter?, property.ty)))
        else {
            return Err(error(
                self.source,
                attribute,
                &format!(
                    "{} attribute {} cannot be assigned",
                    class.name(),
                    attribute.attr
                ),
            ));
        };
        let value = self.coerce(value, ty, attribute)?;
        // Python evaluates the assigned value before the receiver.
        Ok(Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::Native(setter), vec![value, receiver]),
        }))
    }

    /// SSLContext.wrap_socket(sock, server_hostname=None, do_handshake_on_connect=True)
    /// for a connected client socket. The result is a new socket that speaks TLS
    /// and owns the connection; `sock` is left detached.
    fn tls_wrap_socket(&mut self, receiver: Expr, call: &ast::ExprCall) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let known = call.arguments.keywords.iter().all(|keyword| {
            matches!(
                keyword.arg.as_deref(),
                Some("sock" | "server_hostname" | "do_handshake_on_connect")
            )
        });
        let supplied = |name: &str, index: usize| call.arguments.find_argument_value(name, index);
        let Some(sock) = supplied("sock", 0).filter(|_| known && call.arguments.args.len() <= 1)
        else {
            return Err(error(
                self.source,
                call,
                "SSLContext.wrap_socket takes sock, server_hostname and \
                 do_handshake_on_connect for a client connection",
            ));
        };
        let empty = || Expr {
            ty: Type::Str,
            kind: ExprKind::Str(String::new()),
        };
        let mut scope = calls::ArgumentScope::default();
        let receiver = scope.hold(self, receiver);
        let sock = self.expr_expected(sock, Type::Socket)?;
        let sock = scope.hold(self, sock);
        let (host, named) = match supplied("server_hostname", 4) {
            Some(node) if !node.is_none_literal_expr() => {
                let value = self.expr(node)?;
                match value.ty {
                    Type::None => {
                        scope.hold(self, value);
                        (empty(), Expr::boolean(false))
                    }
                    Type::Str | Type::StrLiteral(_) => {
                        let value = self.coerce(value, Type::Str, node)?;
                        (scope.hold(self, value), Expr::boolean(true))
                    }
                    ty if self.types.payload(ty) == Some(Type::Str) => {
                        let held = scope.hold(self, value);
                        let absent = Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Builtin(Builtin::IsNone, vec![held.clone()]),
                        };
                        let host = Expr {
                            ty: Type::Str,
                            kind: ExprKind::Conditional(
                                Box::new(absent.clone()),
                                Box::new(empty()),
                                Box::new(Expr {
                                    ty: Type::Str,
                                    kind: ExprKind::Unwrap(Box::new(held)),
                                }),
                            ),
                        };
                        (host, Expr::not(absent))
                    }
                    _ => {
                        return Err(error(
                            self.source,
                            node,
                            "server_hostname must be a str or None",
                        ));
                    }
                }
            }
            _ => (empty(), Expr::boolean(false)),
        };
        let handshake = match supplied("do_handshake_on_connect", 2) {
            Some(node) => self.expr_expected(node, Type::Bool)?,
            None => Expr::boolean(true),
        };
        Ok(scope.finish(Expr {
            ty: Type::Socket,
            kind: ExprKind::Builtin(
                Builtin::Native("imre_net_tls_wrap"),
                vec![receiver, sock, host, named, handshake],
            ),
        }))
    }

    /// SSLSocket.selected_alpn_protocol() and version(): a str, or None when the
    /// runtime's `present` call says there is nothing to report.
    fn tls_optional_text(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
        name: &str,
        present: &'static str,
        value: &'static str,
    ) -> Result<Expr, String> {
        if !call.arguments.is_empty() {
            return Err(error(
                self.source,
                call,
                &format!("{name}() takes no arguments"),
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let receiver = scope.hold(self, receiver);
        let optional = self.types.optional(Type::Str);
        let selected = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::Native(present), vec![receiver.clone()]),
        };
        let protocol = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::Native(value), vec![receiver]),
        };
        Ok(scope.finish(Expr {
            ty: optional,
            kind: ExprKind::Conditional(
                Box::new(selected),
                Box::new(Expr {
                    ty: optional,
                    kind: ExprKind::Present(Box::new(protocol)),
                }),
                Box::new(Expr::absent(optional)),
            ),
        }))
    }
}

/// Run the registered atexit calls after the program body, however it ends.
pub(super) fn run_exit_callbacks(entry: &mut ir::Function, callbacks: &[(usize, Type)]) {
    if callbacks.is_empty() {
        return;
    }
    let native = |symbol, ty| Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::Native(symbol), Vec::new()),
    };
    let index = entry.locals.len();
    entry.locals.push(Type::Int);
    let mut suite = vec![Statement::Assign(
        index,
        native("imre_net_atexit_pop", Type::Int),
    )];
    for (position, &(function, returns)) in callbacks.iter().enumerate() {
        let selected = Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(
                vec![Expr::local(index, Type::Int), Expr::integer(position)],
                vec![ast::CmpOp::Eq],
            ),
        };
        let invoke = Statement::Expr(Expr {
            ty: returns,
            kind: ExprKind::Call(function, ir::CallArgs::positional(Vec::new())),
        });
        suite.push(Statement::If(selected, vec![invoke], Vec::new()));
    }
    let pending = native("imre_net_atexit_pending", Type::Bool);
    let drain = Statement::While(pending, suite, Vec::new());
    let body = std::mem::take(&mut entry.body);
    entry.body = vec![Statement::Try {
        body,
        handlers: Vec::new(),
        orelse: Vec::new(),
        finalbody: vec![drain],
    }];
}

/// The typecodes a native array stores: every integer and floating-point code.
fn array_class(code: char) -> Option<NativeClass> {
    match code {
        'b' | 'B' | 'h' | 'H' | 'i' | 'I' | 'l' | 'L' | 'q' | 'Q' => Some(NativeClass::IntArray),
        'f' | 'd' => Some(NativeClass::FloatArray),
        _ => None,
    }
}

/// An integer or float literal, possibly negated.
fn numeric_literal(node: &ast::Expr) -> Option<NumericConstant> {
    match node {
        ast::Expr::NumberLiteral(number) => match &number.value {
            ast::Number::Int(value) => value
                .as_u64()
                .map(|n| NumericConstant::Int(i128::from(n)))
                .or_else(|| {
                    value
                        .to_string()
                        .parse::<i128>()
                        .ok()
                        .map(NumericConstant::Int)
                }),
            ast::Number::Float(value) => Some(NumericConstant::Float(*value)),
            ast::Number::Complex { .. } => None,
        },
        ast::Expr::UnaryOp(op) if op.op == ast::UnaryOp::USub => {
            match numeric_literal(&op.operand)? {
                NumericConstant::Int(value) => Some(NumericConstant::Int(-value)),
                NumericConstant::Float(value) => Some(NumericConstant::Float(-value)),
            }
        }
        _ => None,
    }
}

enum NumericConstant {
    Int(i128),
    Float(f64),
}

impl Checker<'_> {
    /// array(typecode, literal sequence): the elements are laid out as one constant.
    pub(super) fn array_new(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        self.reject_builtin_keywords(call)?;
        let unsupported = |checker: &Self, message: &str| error(checker.source, call, message);
        let (code, initial) = match call.arguments.args.as_ref() {
            [code] => (code, None),
            [code, initial] => (code, Some(initial)),
            _ => return Err(unsupported(self, "array takes a typecode and an optional initializer")),
        };
        let ast::Expr::StringLiteral(code) = code else {
            return Err(unsupported(self, "array requires a literal typecode"));
        };
        let spelling = code.value.to_str();
        let mut letters = spelling.chars();
        let (Some(letter), None) = (letters.next(), letters.next()) else {
            return Err(unsupported(self, "array typecode must be a single character"));
        };
        let Some(class) = array_class(letter) else {
            return Err(unsupported(self, "this array typecode is not supported natively"));
        };
        let mut blob = Vec::new();
        if let Some(initial) = initial {
            let elements = match initial {
                ast::Expr::Tuple(tuple) => &tuple.elts,
                ast::Expr::List(list) => &list.elts,
                _ => {
                    return Err(unsupported(self, "array requires a literal sequence initializer"));
                }
            };
            for element in elements {
                match (class, numeric_literal(element)) {
                    (NativeClass::IntArray, Some(NumericConstant::Int(value))) => {
                        blob.extend_from_slice(&value.to_le_bytes());
                    }
                    (NativeClass::FloatArray, Some(NumericConstant::Float(value))) => {
                        blob.extend_from_slice(&value.to_le_bytes());
                    }
                    (NativeClass::FloatArray, Some(NumericConstant::Int(value))) => {
                        blob.extend_from_slice(&(value as f64).to_le_bytes());
                    }
                    _ => {
                        return Err(error(
                            self.source,
                            element,
                            "array elements must be numeric literals of the typecode's kind",
                        ));
                    }
                }
            }
        }
        let output = self.hidden(Type::Native(class));
        let created = Expr {
            ty: Type::Native(class),
            kind: ExprKind::Builtin(
                Builtin::Native("imre_net_array_new"),
                vec![Expr::integer(i64::from(u32::from(letter)))],
            ),
        };
        let mut body = vec![Statement::Assign(output, created)];
        if !blob.is_empty() {
            body.push(Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::Native("imre_net_array_extend_constants"),
                    vec![
                        self.local(output),
                        Expr {
                            ty: Type::Bytes,
                            kind: ExprKind::Bytes(blob),
                        },
                    ],
                ),
            }));
        }
        Ok(Expr {
            ty: Type::Native(class),
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(output)),
                clear: Vec::new(),
            },
        })
    }

    /// array[index] with CPython's negative indices and IndexError.
    pub(super) fn array_item(
        &mut self,
        class: NativeClass,
        array: Expr,
        slice: &ast::Expr,
    ) -> Result<Expr, String> {
        let index = self.integer_index(slice)?;
        let (symbol, ty) = if class == NativeClass::IntArray {
            ("imre_net_array_getitem", Type::Int)
        } else {
            ("imre_net_array_getitem_float", Type::Float)
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Native(symbol), vec![array, index]),
        })
    }

    /// bisect.bisect_left/right(array, x) when the first argument is a named native array.
    pub(super) fn array_bisect(
        &mut self,
        name: &str,
        call: &ast::ExprCall,
    ) -> Result<Option<Expr>, String> {
        let [first @ ast::Expr::Name(_), value] = call.arguments.args.as_ref() else {
            return Ok(None);
        };
        if !call.arguments.keywords.is_empty() {
            return Ok(None);
        }
        let array = self.expr(first)?;
        let Type::Native(class @ (NativeClass::IntArray | NativeClass::FloatArray)) = array.ty
        else {
            return Ok(None);
        };
        let (symbol, element) = if class == NativeClass::IntArray {
            ("imre_net_array_bisect", Type::Int)
        } else {
            ("imre_net_array_bisect_float", Type::Float)
        };
        let value = self.expr_expected(value, element)?;
        let right = i64::from(name == "bisect.bisect_right");
        Ok(Some(Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(
                Builtin::Native(symbol),
                vec![array, value, Expr::integer(right)],
            ),
        }))
    }
}
