use super::*;
use crate::ir::{FdOperation, ProcessOperation};

mod copy_file_range;
mod credentials;

impl Checker<'_> {
    /// Evaluate every argument before binding a fixed positional POSIX signature.
    fn posix_positional(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &str,
        size: usize,
        returns: Type,
        lower: impl FnOnce(&mut Self, &mut calls::ArgumentScope, Vec<Expr>) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let mut scope = calls::ArgumentScope::default();
        let mut supplied = Vec::new();
        let mut excess = Vec::new();
        for arg in call.arguments().args() {
            let before = supplied.len();
            if let ast::ExprKind::Starred(spread) = arg.classify() {
                supplied.extend(scope.spread(self, spread)?);
            } else {
                let value = self.expr(arg)?;
                supplied.push(scope.hold(self, value));
            }
            if supplied.len() > size && supplied.len() > before {
                excess.push(arg.range());
            }
        }
        for keyword in call.arguments().keywords() {
            if keyword.arg().is_none() {
                return Err(error(
                    self.source,
                    &keyword,
                    "expanded keyword arguments are unsupported",
                ));
            }
            let value = self.expr(keyword.value())?;
            scope.hold(self, value);
        }
        let count = supplied.len();
        let message = if !call.arguments().keywords().is_empty() {
            Some(format!("posix.{name}() takes no keyword arguments"))
        } else if size == count {
            None
        } else {
            Some(match size {
                0 => format!("posix.{name}() takes no arguments ({count} given)"),
                1 => format!("posix.{name}() takes exactly one argument ({count} given)"),
                _ => format!("{name} expected {size} arguments, got {count}"),
            })
        };
        if let Some(message) = message {
            // Mark only the bad binding sites; errors inside evaluated operands remain visible.
            if count < size {
                self.graph
                    .checked_missing_argument(self.module, call.range());
            }
            for range in excess {
                self.graph.checked_excess_argument(self.module, range);
            }
            for keyword in call.arguments().keywords() {
                self.graph
                    .checked_positional_keyword(self.module, keyword.range());
            }
            self.graph.checked_keywords(
                self.module,
                call.arguments().keywords().iter().map(|node| node.range()),
            );
            return Ok(scope.finish(posix_type_error(returns, message)));
        }
        let value = lower(self, &mut scope, supplied)?;
        Ok(scope.finish(value))
    }

    pub(super) fn fd_call(
        &mut self,
        call: ast::ExprCall<'_>,
        op: FdOperation,
    ) -> Result<Expr, String> {
        use FdOperation::*;

        if op == CopyFileRange {
            return self.copy_file_range(call);
        }
        let pair = match op {
            Read => Some(("read", Type::Bytes)),
            Write => Some(("write", Type::Int)),
            TcSetPgrp => Some(("tcsetpgrp", Type::None)),
            _ => None,
        };
        if let Some((name, returns)) = pair {
            return self.posix_positional(call, name, 2, returns, |checker, scope, args| {
                let Ok([fd, data]) = <[Expr; 2]>::try_from(args) else {
                    unreachable!()
                };
                checker.graph.checked_overload(checker.module, call.range());
                for argument in call.arguments().args() {
                    checker
                        .graph
                        .checked_argument_type(checker.module, argument.range());
                }
                let index = checker.index_word(fd, call.func(), false)?;
                // Convert the descriptor before applying the second argument's protocol.
                let fd = scope.hold(
                    checker,
                    Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(
                            Builtin::process(ProcessOperation::Fd(TransferFd)),
                            vec![index],
                        ),
                    },
                );
                let data = if op != Write {
                    checker.index_word(data, call.func(), false)?
                } else if data.ty == Type::Bytes {
                    data
                } else {
                    let owner = checker.known_nonbuffer_type(data.ty).ok_or_else(|| {
                        error(
                            checker.source,
                            &call,
                            "os.write requires a known native bytes-like argument",
                        )
                    })?;
                    return Ok(posix_type_error(
                        returns,
                        format!("a bytes-like object is required, not '{owner}'"),
                    ));
                };
                Ok(Expr {
                    ty: returns,
                    kind: ExprKind::Builtin(
                        Builtin::process(ProcessOperation::Fd(op)),
                        vec![fd, data],
                    ),
                })
            });
        }
        if op == PtsName {
            return self.posix_positional(call, "ptsname", 1, Type::Str, |checker, _, args| {
                let value = args.into_iter().next().expect("one bound ptsname argument");
                let fd = match value.ty {
                    Type::Int | Type::Bool => value,
                    Type::TextIO | Type::BinaryIO => Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::FileFileno, vec![value]),
                    },
                    _ => {
                        return Err(
                            checker.unsupported_builtin("os.ptsname file descriptor", &call)
                        );
                    }
                };
                let mut args = vec![fd];
                if args[0].ty == Type::Bool {
                    args.push(unpacking::string(
                        checker.runtime_module_name(checker.module),
                    ));
                    args.push(unpacking::string(checker.source_filename()));
                    args.push(Expr::integer(i64::from(checker.source_line(call.start()))));
                }
                Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::process(ProcessOperation::Fd(op)), args),
                })
            });
        }
        let indexed = match op {
            Pipe2 => Some(("pipe2", self.types.tuple(vec![Type::Int; 2]))),
            TcGetPgrp => Some(("tcgetpgrp", Type::Int)),
            _ => None,
        };
        if let Some((name, returns)) = indexed {
            return self.posix_positional(call, name, 1, returns, |checker, _, args| {
                let value = args.into_iter().next().expect("one bound argument");
                checker.graph.checked_overload(checker.module, call.range());
                let index = checker.index_word(value, call.func(), false)?;
                Ok(Expr {
                    ty: returns,
                    kind: ExprKind::Builtin(
                        Builtin::process(ProcessOperation::Fd(op)),
                        vec![index],
                    ),
                })
            });
        }
        if matches!(op, Access | Stat | Lstat | Chmod | Rename | Replace) {
            return self.os_entry(call, op);
        }
        if matches!(op, Open | Chdir | Unlink | Remove) {
            return self.os_path_at(call, op);
        }
        let param = |name: &str| Parameter {
            name: name.into(),
            kind: if matches!(op, Close | DeviceEncoding | Dup2) {
                ParameterKind::PositionalOrKeyword
            } else {
                ParameterKind::PositionalOnly
            },
            ty: Type::Int,
            default: None,
            sign_only: false,
        };
        let mut params = if matches!(op, Pipe | OpenPty) {
            vec![]
        } else {
            vec![param("fd")]
        };
        match op {
            Seek => params.extend([param("position"), param("whence")]),
            SetBlocking => params.push(param("blocking")),
            SetInheritable => params.push(param("inheritable")),
            Dup2 => {
                params.push(param("fd2"));
                let mut inherit = param("inheritable");
                inherit.default = Some(Expr::integer(1));
                params.push(inherit);
            }
            _ => {}
        }
        let args = self.arguments_with(call, &params, None, |checker, index, arg| {
            let mut value = checker.expr(arg)?;
            if op == DeviceEncoding {
                return checker.index_word(value, arg, false);
            }
            if (op == SetBlocking && index == 1) || (op == Dup2 && index == 2) {
                value = checker.truth_value(value);
            }
            if value.ty == Type::Bool {
                Ok(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                })
            } else {
                checker.coerce(value, Type::Int, &arg)
            }
        })?;
        let returns = match op {
            PathExists | PathIsFile | PathIsDir | Access | Stat | Lstat | Chmod | Rename
            | Replace => {
                unreachable!("path entry binding returned above")
            }
            Close | SetBlocking | SetInheritable | Chdir | Unlink | Remove => Type::None,
            TransferFd | Write | Open | Seek | Dup | Dup2 => Type::Int,
            CopyFileRange | CheckCopyCount | CheckCopyOffset => {
                unreachable!("copy_file_range has its own argument conversion")
            }
            Read => Type::Bytes,
            Pipe | Pipe2 | OpenPty => self.types.tuple(vec![Type::Int, Type::Int]),
            Isatty | GetBlocking | GetInheritable => Type::Bool,
            DeviceEncoding => self.types.optional(Type::Str),
            PtsName | TcGetPgrp | TcSetPgrp => unreachable!("terminal call handled above"),
        };
        Ok(self.ordered_builtin(Builtin::process(ProcessOperation::Fd(op)), returns, args))
    }

    /// Resolve a literal function lookup immediately consumed by a call.
    /// Only immutable target exports with ordinary positional calling
    /// conventions can go through the direct binder. A default would
    /// require its own evaluation before any of the outer arguments.
    pub(super) fn os_function_lookup(&self, node: ast::Expr<'_>) -> Option<&'static str> {
        use crate::modules::IntrinsicModule;
        let lookup = node.as_call_expr()?;
        let [owner, key] = lookup.arguments().args().as_array()?;
        if !lookup.arguments().keywords().is_empty()
            || !self.unshadowed_builtin(lookup.func(), "getattr")
            || self.resolve(owner) != Some(Binding::IntrinsicModule(IntrinsicModule::Os))
        {
            return None;
        }
        match IntrinsicModule::Os.symbol(key.as_string_literal_expr()?.value().to_str())? {
            Binding::Intrinsic(Intrinsic::Credential(name)) => Some(name),
            _ => None,
        }
    }

    /// A known descriptor constant is a load from the target runtime. A
    /// default is eager even if the attribute exists. Only platform flags
    /// known to be absent may resolve to a default at compile time.
    pub(super) fn os_flag_lookup(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        use crate::modules::IntrinsicModule;
        let getattr = self.unshadowed_builtin(call.func(), "getattr");
        let hasattr = self.unshadowed_builtin(call.func(), "hasattr");
        let Some(((module, ast::ExprKind::StringLiteral(key)), rest)) = call
            .arguments()
            .args()
            .split_first_chunk()
            .map(|([node0, node1], tail)| ((node0, node1.classify()), tail))
        else {
            return Ok(None);
        };
        if !(getattr || hasattr)
            || !call.arguments().keywords().is_empty()
            || rest.len() > usize::from(getattr)
            || rest.iter().any(ast::Expr::is_starred_expr)
            || self.resolve(module) != Some(Binding::IntrinsicModule(IntrinsicModule::Os))
        {
            return Ok(None);
        }
        let key = key.value().to_str();
        let constant = match IntrinsicModule::Os.symbol(key) {
            Some(Binding::Intrinsic(Intrinsic::Credential(_))) if hasattr => {
                return Ok(Some(Expr::boolean(true)));
            }
            Some(Binding::Intrinsic(Intrinsic::DescriptorConstant(name))) => Some(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(
                    Builtin::process(ProcessOperation::DescriptorConstant(name)),
                    vec![],
                ),
            }),
            Some(Binding::Intrinsic(Intrinsic::IntConstant(n))) if key.starts_with("O_") => {
                Some(Expr::integer(n))
            }
            None if cfg!(unix)
                && matches!(
                    key,
                    "O_BINARY"
                        | "O_TEXT"
                        | "O_TEMPORARY"
                        | "O_NOINHERIT"
                        | "O_SHORT_LIVED"
                        | "O_RANDOM"
                        | "O_SEQUENTIAL"
                ) =>
            {
                None
            }
            _ => return Ok(None),
        };
        if hasattr {
            return Ok(Some(Expr::boolean(constant.is_some())));
        }
        let Some(default) = rest.first() else {
            return Ok(constant);
        };
        let default = self.expr(default)?;
        let Some(value) = constant else {
            return Ok(Some(default));
        };
        let mut scope = calls::ArgumentScope::default();
        scope.hold(self, default);
        Ok(Some(scope.finish(value)))
    }

    /// These predicates accept the same optional, tagged names exposed by
    /// OSError.filename. The runtime distinguishes a missing entry from an
    /// invalid argument and checks int descriptors without taking ownership.
    pub(super) fn filename_test(
        &self,
        value: Expr,
        node: ast::Expr<'_>,
        op: FdOperation,
    ) -> Result<Expr, String> {
        let value = self.filename_operand(value, node)?;
        Ok(Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::process(ProcessOperation::Fd(op)), vec![value]),
        })
    }

    fn filename_operand(&self, value: Expr, node: ast::Expr<'_>) -> Result<Expr, String> {
        let value = if matches!(value.ty, Type::PurePath(_)) {
            self.fspath_value(value, node)?
        } else {
            value
        };
        let ty = self.types.optional(self.types.filename());
        self.coerce(value, ty, &node)
    }

    /// Bind path operations without converting a raw name to pathlib.Path.
    /// Normalization would lose a trailing slash and change OS errors.
    fn os_entry(&mut self, call: ast::ExprCall<'_>, op: FdOperation) -> Result<Expr, String> {
        use FdOperation::*;
        let dir_fd = self.types.optional(Type::Int);
        let kw = ParameterKind::KeywordOnly;
        let directory = |name| kw.parameter(name, dir_fd, Some(Expr::absent(dir_fd)));
        let path = |name| parameter(name, Type::Str, None);
        let (params, returns, names) = match op {
            Access => (
                vec![
                    path("path"),
                    parameter("mode", Type::Int, None),
                    directory("dir_fd"),
                    kw.parameter("effective_ids", Type::Bool, Some(Expr::boolean(false))),
                    kw.parameter("follow_symlinks", Type::Bool, Some(Expr::boolean(true))),
                ],
                Type::Bool,
                1,
            ),
            Stat | Lstat => {
                let mut params = vec![path("path")];
                if op == Stat {
                    params.push(kw.parameter(
                        "follow_symlinks",
                        Type::Bool,
                        Some(Expr::boolean(true)),
                    ));
                }
                (params, self.types.stat_result(), 1)
            }
            Chmod => (
                vec![
                    path("path"),
                    parameter("mode", Type::Int, None),
                    directory("dir_fd"),
                ],
                Type::None,
                1,
            ),
            Rename | Replace => (
                vec![
                    path("src"),
                    path("dst"),
                    directory("src_dir_fd"),
                    directory("dst_dir_fd"),
                ],
                Type::None,
                2,
            ),
            _ => unreachable!(),
        };
        let args = self.arguments_with(call, &params, None, |checker, i, node| {
            if matches!(op, Stat | Lstat) && i == 0 {
                let value = checker.expr(node)?;
                if checker.types.members(value.ty).is_some() {
                    return Ok(value);
                }
                checker.fspath_value(value, node)
            } else if op == Access && i == 0 {
                let value = checker.expr(node)?;
                checker.filename_operand(value, node)
            } else if i < names {
                checker.fspath_argument(node)
            } else {
                checker.expr_expected(node, params[i].ty)
            }
        })?;
        if matches!(op, Stat | Lstat) && self.types.members(args.values[args.order[0]].ty).is_some()
        {
            // Path spellings have different native syscall encodings. Root all
            // the operands in source order before selecting a concrete ABI.
            let mut scope = calls::ArgumentScope::default();
            let mut rooted = args;
            for value in &mut rooted.values {
                *value = scope.hold(self, std::mem::replace(value, Expr::none()));
            }
            let path = rooted.values[rooted.order[0]].clone();
            return Ok(scope.finish(self.stat_path_arms(op, &rooted, path, call.func())?));
        }
        Ok(self.ordered_builtin(Builtin::process(ProcessOperation::Fd(op)), returns, args))
    }

    fn stat_path_arms(
        &mut self,
        op: FdOperation,
        args: &ir::CallArgs,
        path: Expr,
        at: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if let Some(result) = self.map_path_protocol_arms(&path, at, |checker, arm| {
            checker.stat_path_arms(op, args, arm, at)
        })? {
            return Ok(result);
        }
        let mut args = args.clone();
        args.values[args.order[0]] = self.fspath_value(path, at)?;
        Ok(self.ordered_builtin(
            Builtin::process(ProcessOperation::Fd(op)),
            self.types.stat_result(),
            args,
        ))
    }

    fn os_path_at(&mut self, call: ast::ExprCall<'_>, op: FdOperation) -> Result<Expr, String> {
        let dir_fd = self.types.optional(Type::Int);
        let mut params = vec![("path", Type::Str, None)];
        if op == FdOperation::Open {
            params.extend([
                ("flags", Type::Int, None),
                ("mode", Type::Int, Some(Expr::integer(511))),
            ]);
        }
        if op != FdOperation::Chdir {
            params.push(("dir_fd", dir_fd, Some(Expr::none())));
        }
        let params: Vec<_> = params
            .into_iter()
            .map(|(name, ty, default)| Parameter {
                name: name.into(),
                ty,
                default,
                sign_only: false,
                kind: if name == "dir_fd" {
                    ParameterKind::KeywordOnly
                } else {
                    ParameterKind::PositionalOrKeyword
                },
            })
            .collect();
        let args = self.arguments_with(call, &params, None, |checker, index, arg| {
            if index == 0 {
                checker.fspath_argument(arg)
            } else {
                checker.expr_expected(arg, params[index].ty)
            }
        })?;
        Ok(self.ordered_builtin(
            Builtin::process(ProcessOperation::Fd(op)),
            if op == FdOperation::Open {
                Type::Int
            } else {
                Type::None
            },
            args,
        ))
    }
}

fn posix_type_error(ty: Type, message: String) -> Expr {
    let exception = Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind("TypeError").unwrap(),
            message: Some(Box::new(unpacking::string(message))),
        },
    };
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::RaiseException, vec![exception]),
    }
}
