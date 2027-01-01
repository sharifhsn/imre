//! Lower exact socket receivers and IPv4 address tuples without exposing raw fds.
use super::*;
use crate::ir::SocketOp;

pub(super) fn constant(name: &'static str) -> Expr {
    Expr {
        ty: Type::Int,
        kind: ExprKind::Builtin(Builtin::Socket(SocketOp::Constant(name)), vec![]),
    }
}

impl Checker<'_> {
    /// Only the bundled enter/exit pair has the non-suppressing
    /// server_close contract. A subclass can specialize server_close,
    /// but must not silently lose a Python context method override.
    pub(super) fn inherits_tcpserver_context(&self, class: usize) -> bool {
        let definitions = &self.classes.declarations.definitions;
        let Some(base) = std::iter::once(&class)
            .chain(&definitions[class].bases)
            .map(|&id| &definitions[id])
            .find(|record| {
                record.name == "TCPServer"
                    && self.graph.modules[record.definition.module].is_bundled("socketserver")
            })
        else {
            return false;
        };
        self.classes
            .declarations
            .concrete_layouts(class)
            .all(|actual| {
                ["__enter__", "__exit__"].into_iter().all(|name| {
                    !definitions[actual].static_bindings.contains_key(name)
                        && self
                            .classes
                            .source_method(actual, name)
                            .is_some_and(|(origin, _)| origin == base.definition)
                })
            })
    }

    /// TCPServer's non-suppressing context delegates to the concrete server_close.
    pub(super) fn tcpserver_context_exit(
        &mut self,
        class: usize,
        receiver: Expr,
        site: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        self.dispatch_record(class, receiver, &site, |checker, actual, receiver| {
            let close = &checker.classes.methods[actual]["server_close"];
            if close.params.len() != 1 || close.returns != Type::None {
                return Err(error(
                    checker.source,
                    &site,
                    "TCPServer context requires a zero-argument server_close",
                ));
            }
            checker.calls.insert(close.id);
            Ok(Expr {
                ty: Type::None,
                kind: ExprKind::Call(close.id, ir::CallArgs::positional(vec![receiver])),
            })
        })
    }

    pub(super) fn socket_constructor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        if call.arguments().args().len() >= 4
            || call
                .arguments()
                .args()
                .iter()
                .any(ast::Expr::is_starred_expr)
            || call
                .arguments()
                .keywords()
                .iter()
                .any(|kw| matches!(kw.arg().as_deref(), None | Some("fileno")))
        {
            return Err(self.unsupported_builtin("socket.socket(fileno)", &call));
        }
        let params = [
            ("family", constant("af_inet")),
            ("type", constant("sock_stream")),
            ("proto", Expr::integer(0)),
        ]
        .map(|(name, default)| Parameter {
            name: name.into(),
            ty: Type::Int,
            kind: ParameterKind::PositionalOrKeyword,
            default: Some(default),
            sign_only: false,
        });
        let args = self.arguments(call, &params, None)?;
        Ok(self.ordered_builtin(Builtin::Socket(SocketOp::New), Type::Socket, args))
    }

    pub(super) fn socket_gethostbyname(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let params = [ParameterKind::PositionalOnly.parameter("hostname", Type::Str, None)];
        let args = self.arguments(call, &params, None)?;
        Ok(self.ordered_builtin(Builtin::Socket(SocketOp::GetHostByName), Type::Str, args))
    }

    /// IPv4 rows only: each address is a typed (str, int) tuple.
    pub(super) fn socket_getaddrinfo(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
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
        Ok(self.ordered_builtin(Builtin::Socket(SocketOp::GetAddrInfo), rows, args))
    }

    /// IPv4 TCP connection; `timeout` is a number of seconds or None.
    pub(super) fn socket_create_connection(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let supplied = |index: usize, name: &str| {
            call.arguments().args().get(index).or_else(|| {
                call.arguments()
                    .keywords()
                    .iter()
                    .find(|kw| kw.arg().as_deref() == Some(name))
                    .map(|kw| kw.value())
            })
        };
        if call.arguments().args().len() > 2
            || call
                .arguments()
                .args()
                .iter()
                .any(ast::Expr::is_starred_expr)
            || call
                .arguments()
                .keywords()
                .iter()
                .any(|kw| !matches!(kw.arg().as_deref(), Some("address" | "timeout")))
        {
            return Err(error(
                self.source,
                &call,
                "socket.create_connection supports address and timeout only",
            ));
        }
        let timed = supplied(1, "timeout").is_some_and(|t| !t.is_none_literal_expr());
        let address = self.types.tuple(vec![Type::Str, Type::Int]);
        let params = [
            ParameterKind::PositionalOrKeyword.parameter("address", address, None),
            ParameterKind::PositionalOrKeyword.parameter(
                "timeout",
                Type::Float,
                Some(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Float(0.0),
                }),
            ),
        ];
        let args = self.arguments_with(call, &params, None, |checker, index, arg| {
            if index == 1 && arg.is_none_literal_expr() {
                return Ok(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Float(0.0),
                });
            }
            if index == 1 {
                return math::number(checker.expr(arg)?, Type::Float).ok_or_else(|| {
                    error(
                        checker.source,
                        &arg,
                        "socket.create_connection timeout must be a number or None",
                    )
                });
            }
            checker.direct_argument(arg, params[index].ty, params[index].sign_only)
        })?;
        Ok(self.ordered_builtin(
            Builtin::Socket(SocketOp::CreateConnection { timed }),
            Type::Socket,
            args,
        ))
    }

    pub(super) fn socket_method(
        &mut self,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        use SocketOp::*;
        let address = self.types.tuple(vec![Type::Str, Type::Int]);
        let int = Type::Int;
        let zero = || Some(Expr::integer(0));
        let (op, ty, params): (_, _, Vec<(&str, Type, Option<Expr>)>) = match attr.attr().as_str() {
            "bind" => (Bind, Type::None, vec![("address", address, None)]),
            "connect" => (Connect, Type::None, vec![("address", address, None)]),
            "shutdown" => (Shutdown, Type::None, vec![("how", int, None)]),
            "listen" => (
                Listen,
                Type::None,
                vec![("backlog", int, Some(constant("default_backlog")))],
            ),
            "getsockname" => (SockName, address, vec![]),
            "accept" => (
                Accept,
                self.types.tuple(vec![Type::Socket, address]),
                vec![],
            ),
            "recv" => (
                Recv,
                Type::Bytes,
                vec![("bufsize", int, None), ("flags", int, zero())],
            ),
            name @ ("send" | "sendall") => (
                if name == "send" { Send } else { SendAll },
                if name == "send" {
                    Type::Int
                } else {
                    Type::None
                },
                vec![("data", Type::Bytes, None), ("flags", int, zero())],
            ),
            "close" => (Close, Type::None, vec![]),
            "fileno" => (Fileno, int, vec![]),
            "settimeout" => {
                let Some([value]) = &call.arguments().args().slice(..).as_array() else {
                    return Err(error(
                        self.source,
                        &call,
                        "settimeout() takes exactly one argument",
                    ));
                };
                if !call.arguments().keywords().is_empty() {
                    return Err(error(
                        self.source,
                        &call,
                        "settimeout() takes no keyword arguments",
                    ));
                }
                if value.is_none_literal_expr() {
                    return Ok(self.ordered_builtin(
                        Builtin::Socket(ClearTimeout),
                        Type::None,
                        ir::CallArgs::positional(vec![receiver]),
                    ));
                }
                let seconds = math::number(self.expr(*value)?, Type::Float).ok_or_else(|| {
                    error(
                        self.source,
                        value,
                        "settimeout() takes a number of seconds or None",
                    )
                })?;
                return Ok(self.ordered_builtin(
                    Builtin::Socket(SetTimeout),
                    Type::None,
                    ir::CallArgs::positional(vec![receiver, seconds]),
                ));
            }
            "setblocking" => (SetBlocking, Type::None, vec![("flag", int, None)]),
            "getblocking" => (GetBlocking, Type::Bool, vec![]),
            "dup" => (Dup, Type::Socket, vec![]),
            "get_inheritable" => (GetInheritable, Type::Bool, vec![]),
            "set_inheritable" => (SetInheritable, Type::None, vec![("inheritable", int, None)]),
            "getsockopt" => (
                GetSockOpt,
                int,
                vec![("level", int, None), ("optname", int, None)],
            ),
            "setsockopt" => (
                SetSockOpt,
                Type::None,
                vec![
                    ("level", int, None),
                    ("optname", int, None),
                    ("value", int, None),
                ],
            ),
            "connect_ex" => return Err(self.unsupported_builtin("socket.connect_ex", &call)),
            "sendfile" => {
                return Err(self.unsupported_builtin("socket.sendfile", &call));
            }
            "detach" => return Err(self.unsupported_builtin("socket.detach", &call)),
            _ => return Err(error(self.source, &call, "unsupported socket method")),
        };
        let params: Vec<_> = params
            .into_iter()
            .map(|(name, ty, default)| Parameter {
                name: name.into(),
                ty,
                kind: if op == SetInheritable {
                    ParameterKind::PositionalOrKeyword
                } else {
                    ParameterKind::PositionalOnly
                },
                default,
                sign_only: false,
            })
            .collect();
        let args = self.arguments_with(call, &params, Some(receiver), |checker, index, arg| {
            // The syscall takes the integer value of the public MsgFlag member.
            if params[index].name == "flags"
                && checker.resolve(arg) == Some(Binding::Intrinsic(Intrinsic::SOCKET_MSG_PEEK))
            {
                return Ok(constant("msg_peek"));
            }
            if params[index].ty == Type::Int {
                let value = checker.expr(arg)?;
                if op == SetSockOpt && index == 2 && value.ty == Type::Bytes {
                    return Ok(value);
                }
                if value.ty == Type::Bool {
                    return Ok(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                    });
                }
                checker.coerce(value, Type::Int, &arg)
            } else {
                checker.expr_expected(arg, params[index].ty)
            }
        })?;
        Ok(self.ordered_builtin(Builtin::Socket(op), ty, args))
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn native_address_and_timeout_calls_match_the_runtime_abi() {
        // Only inspect lowering. No external service is needed.
        let source = r#"
import socket

def inspect_address(name: str, port: int) -> None:
    host = socket.gethostbyname(name)
    print(len(socket.getaddrinfo(host, port)))
    first = socket.create_connection((host, port), timeout=2)
    first.settimeout(0.5)
    first.settimeout(port)
    first.settimeout(False)
    first.settimeout(None)
    first.close()
    second = socket.create_connection((host, port), None)
    second.close()

inspect_address("127.0.0.1", 1)
"#;
        let ir = compile(source, &CompileOptions::default()).unwrap();
        for (result, name, count) in [
            ("ptr", "gethostbyname", 1),
            ("ptr", "getaddrinfo", 1),
            ("ptr", "create_connection", 2),
            ("void", "settimeout", 3),
            ("void", "cleartimeout", 1),
        ] {
            let call = format!("call {result} @imre_socket_{name}(");
            assert_eq!(ir.matches(&call).count(), count, "{name}");
        }
    }
}
