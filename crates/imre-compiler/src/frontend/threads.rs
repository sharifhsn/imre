//! Native `threading`: Thread handles whose target and arguments are bound at
//! construction, and Lock/RLock. The runtime runs targets under one global
//! interpreter lock (`imre-runtime/src/objects/threads.rs`).
//!
//! `concurrent.futures.ThreadPoolExecutor` uses the same machinery: submit
//! binds the callable and its arguments into a frame, as Thread does, and a
//! pool worker runs it; the Future's result type is the callable's return.
use super::*;
use crate::ir::ProcessOperation as Op;

fn operation(op: Op, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::process(op), args),
    }
}

fn float(value: f64) -> Expr {
    Expr {
        ty: Type::Float,
        kind: ExprKind::Float(value),
    }
}

impl Checker<'_> {
    /// `threading.Thread(target=f, args=(...), name=..., daemon=...)`.
    pub(super) fn thread_constructor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        if !call.arguments().args().is_empty() {
            return Err(error(
                self.source,
                &call,
                "threading.Thread takes keyword arguments (target=, args=, name=, daemon=)",
            ));
        }
        let mut target = None;
        let mut arguments: ast::NodeList<'_, ast::kind::Expr> = Default::default();
        let mut name = None;
        let mut daemon = None;
        for keyword in call.arguments().keywords() {
            match keyword.arg().as_deref() {
                Some("target") => target = Some(keyword.value()),
                Some("args") => {
                    arguments = match keyword.value().classify() {
                        ast::ExprKind::Tuple(tuple) => tuple.elts(),
                        ast::ExprKind::List(list) => list.elts(),
                        other => {
                            return Err(error(
                                self.source,
                                &other,
                                "Thread args must be a tuple or list display",
                            ));
                        }
                    };
                }
                Some("kwargs") if keyword.value().is_none_literal_expr() => {}
                Some("group") if keyword.value().is_none_literal_expr() => {}
                Some("name") if keyword.value().is_none_literal_expr() => {}
                Some("name") => name = Some(keyword.value()),
                Some("daemon") if keyword.value().is_none_literal_expr() => {}
                Some("daemon") => daemon = Some(keyword.value()),
                _ => {
                    return Err(error(
                        self.source,
                        &keyword,
                        "threading.Thread supports target, args, name and daemon",
                    ));
                }
            }
        }
        let Some(target) = target else {
            return Err(error(
                self.source,
                &call,
                "threading.Thread needs target=; subclassing Thread is not supported",
            ));
        };
        let callable = self.expr(target)?;
        let (params, returns) = self.types.signature(callable.ty).ok_or_else(|| {
            error(
                self.source,
                &target,
                "a Thread target must be a function with an exact signature",
            )
        })?;
        if matches!(returns, Type::Coroutine(_)) {
            return Err(error(
                self.source,
                &target,
                "a Thread target cannot be an async function",
            ));
        }
        if arguments.len() != params.len() {
            return Err(error(
                self.source,
                &call,
                &format!(
                    "Thread target takes {} positional arguments but args has {}",
                    params.len(),
                    arguments.len()
                ),
            ));
        }
        let mut fields = vec![callable];
        for (argument, &ty) in arguments.iter().zip(&params) {
            fields.push(self.expr_expected(argument, ty)?);
        }
        let target_name = match target.classify() {
            ast::ExprKind::Name(name) => Some(name.id().to_string()),
            ast::ExprKind::Attribute(attribute) => Some(attribute.attr().to_string()),
            _ => None,
        };
        let name = name
            .map(|name| self.expr_expected(name, Type::Str))
            .transpose()?;
        let daemon = match daemon {
            Some(daemon) => self.expr_expected(daemon, Type::Bool)?,
            None => Expr::boolean(false),
        };
        let signature = fields[0].ty;
        let op = Op::ThreadNew {
            signature,
            result: returns,
            named: name.is_some(),
            target_named: target_name.is_some(),
        };
        let mut frame = self.framed_call(op, Type::Thread, fields);
        let ExprKind::Builtin(_, operands) = &mut frame.kind else {
            unreachable!()
        };
        operands.extend(name);
        operands.extend(target_name.map(|text| Expr {
            ty: Type::Str,
            kind: ExprKind::Str(text),
        }));
        operands.push(daemon);
        Ok(frame)
    }

    pub(super) fn lock_constructor(
        &mut self,
        call: ast::ExprCall<'_>,
        reentrant: bool,
    ) -> Result<Expr, String> {
        if !call.arguments().args().is_empty() || !call.arguments().keywords().is_empty() {
            return Err(error(self.source, &call, "Lock() takes no arguments"));
        }
        Ok(operation(
            Op::LockNew { reentrant },
            Type::ThreadLock,
            vec![],
        ))
    }

    pub(super) fn thread_function(
        &mut self,
        call: ast::ExprCall<'_>,
        intrinsic: Intrinsic,
    ) -> Result<Expr, String> {
        if !call.arguments().args().is_empty() || !call.arguments().keywords().is_empty() {
            return Err(error(
                self.source,
                &call,
                "this threading function takes no arguments",
            ));
        }
        let (op, ty) = match intrinsic {
            Intrinsic::ThreadCurrent => (Op::ThreadCurrent, Type::Thread),
            Intrinsic::ThreadGetIdent => (Op::ThreadGetIdent, Type::Int),
            _ => (Op::ThreadActiveCount, Type::Int),
        };
        Ok(operation(op, ty, vec![]))
    }

    /// A lock-acquire timeout: a number, or None (-1, CPython's "no limit").
    fn seconds(&mut self, value: Option<ast::Expr<'_>>, name: &str) -> Result<Expr, String> {
        self.timeout(value, name, -1.0)
    }

    /// A join or result timeout: None waits forever (encoded as infinity);
    /// the runtime treats a negative number as zero, as CPython does.
    fn wait_seconds(&mut self, value: Option<ast::Expr<'_>>, name: &str) -> Result<Expr, String> {
        self.timeout(value, name, f64::INFINITY)
    }

    fn timeout(
        &mut self,
        value: Option<ast::Expr<'_>>,
        name: &str,
        none: f64,
    ) -> Result<Expr, String> {
        match value {
            None => Ok(float(none)),
            Some(value) if value.is_none_literal_expr() => Ok(float(none)),
            Some(value) => {
                let seconds = self.expr(value)?;
                match seconds.ty {
                    Type::Float => Ok(seconds),
                    Type::Int | Type::Bool => Ok(Expr {
                        ty: Type::Float,
                        kind: ExprKind::Builtin(Builtin::Float(None), vec![seconds]),
                    }),
                    _ => Err(error(
                        self.source,
                        &value,
                        &format!("{name} must be a number of seconds"),
                    )),
                }
            }
        }
    }

    pub(super) fn thread_method(
        &mut self,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let method = attr.attr().as_str();
        let argument = |index: usize, keyword: &str| {
            call.arguments().args().get(index).or_else(|| {
                call.arguments()
                    .keywords()
                    .iter()
                    .find(|kw| kw.arg().as_deref() == Some(keyword))
                    .map(|kw| kw.value())
            })
        };
        let arity = call.arguments().args().len() + call.arguments().keywords().len();
        let none = |args: usize| {
            if arity > args {
                Err(error(
                    self.source,
                    &call,
                    &format!("{method}() takes at most {args} arguments"),
                ))
            } else {
                Ok(())
            }
        };
        match (receiver.ty, method) {
            (Type::Thread, "start") => {
                none(0)?;
                Ok(operation(Op::ThreadStart, Type::None, vec![receiver]))
            }
            (Type::Thread, "join") => {
                none(1)?;
                let timeout = self.wait_seconds(argument(0, "timeout"), "join timeout")?;
                Ok(operation(
                    Op::ThreadJoin,
                    Type::None,
                    vec![receiver, timeout],
                ))
            }
            (Type::Thread, "is_alive") => {
                none(0)?;
                Ok(operation(Op::ThreadIsAlive, Type::Bool, vec![receiver]))
            }
            (Type::Thread, "getName") => {
                none(0)?;
                Ok(operation(Op::ThreadName, Type::Str, vec![receiver]))
            }
            (Type::Thread, "isDaemon") => {
                none(0)?;
                Ok(operation(Op::ThreadDaemon, Type::Bool, vec![receiver]))
            }
            (Type::ThreadLock, "acquire") => {
                none(2)?;
                let blocking = match argument(0, "blocking") {
                    Some(value) => self.expr_expected(value, Type::Bool)?,
                    None => Expr::boolean(true),
                };
                let timeout = self.seconds(argument(1, "timeout"), "acquire timeout")?;
                Ok(operation(
                    Op::LockAcquire,
                    Type::Bool,
                    vec![receiver, blocking, timeout],
                ))
            }
            (Type::ThreadLock, "release") => {
                none(0)?;
                Ok(operation(Op::LockRelease, Type::None, vec![receiver]))
            }
            (Type::ThreadLock, "locked") => {
                none(0)?;
                Ok(operation(Op::LockLocked, Type::Bool, vec![receiver]))
            }
            _ => Err(error(
                self.source,
                &attr,
                &format!("unsupported threading method {method}"),
            )),
        }
    }

    pub(super) fn thread_attribute(
        &self,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        let (op, ty) = match attr.attr().as_str() {
            "name" => (Op::ThreadName, Type::Str),
            "daemon" => (Op::ThreadDaemon, Type::Bool),
            "ident" => (Op::ThreadIdent { native: false }, Type::Int),
            "native_id" => (Op::ThreadIdent { native: true }, Type::Int),
            other => {
                return Err(error(
                    self.source,
                    &attr,
                    &format!("unsupported threading.Thread attribute {other}"),
                ));
            }
        };
        Ok(operation(op, ty, vec![receiver]))
    }

    /// `ThreadPoolExecutor(max_workers=None, thread_name_prefix="")`.
    pub(super) fn pool_constructor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let mut max_workers = call.arguments().args().first();
        let mut prefix = None;
        if call.arguments().args().len() > 2 {
            return Err(error(
                self.source,
                &call,
                "ThreadPoolExecutor takes max_workers and thread_name_prefix",
            ));
        }
        if let Some(value) = call.arguments().args().get(1) {
            prefix = Some(value);
        }
        for keyword in call.arguments().keywords() {
            match keyword.arg().as_deref() {
                Some("max_workers") => max_workers = Some(keyword.value()),
                Some("thread_name_prefix") => prefix = Some(keyword.value()),
                Some("initializer" | "initargs") if keyword.value().is_none_literal_expr() => {}
                _ => {
                    return Err(error(
                        self.source,
                        &keyword,
                        "ThreadPoolExecutor supports max_workers and thread_name_prefix",
                    ));
                }
            }
        }
        let workers = match max_workers {
            Some(value) if !value.is_none_literal_expr() => self.expr_expected(value, Type::Int)?,
            _ => Expr::integer(0),
        };
        let prefix = prefix
            .filter(|value| !value.is_none_literal_expr())
            .map(|value| self.expr_expected(value, Type::Str))
            .transpose()?;
        let op = Op::PoolNew {
            prefixed: prefix.is_some(),
        };
        let mut args = vec![workers];
        args.extend(prefix);
        Ok(operation(op, Type::ThreadPool, args))
    }

    /// Executor and Future methods.
    pub(super) fn pool_method(
        &mut self,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let method = attr.attr().as_str();
        let keyword = |name: &str| {
            call.arguments()
                .keywords()
                .iter()
                .find(|kw| kw.arg().as_deref() == Some(name))
                .map(|kw| kw.value())
        };
        match (receiver.ty, method) {
            (Type::ThreadPool, "submit") => {
                if !call.arguments().keywords().is_empty() {
                    return Err(error(
                        self.source,
                        &call,
                        "submit takes positional arguments for the callable",
                    ));
                }
                let Some((target, arguments)) = call.arguments().args().split_first() else {
                    return Err(error(self.source, &call, "submit needs a callable"));
                };
                let callable = self.expr(target)?;
                let (params, returns) = self.types.signature(callable.ty).ok_or_else(|| {
                    error(
                        self.source,
                        &target,
                        "a submitted callable must be a function with an exact signature",
                    )
                })?;
                if matches!(returns, Type::Coroutine(_)) {
                    return Err(error(
                        self.source,
                        &target,
                        "submit cannot run an async function",
                    ));
                }
                if arguments.len() != params.len() {
                    return Err(error(
                        self.source,
                        &call,
                        &format!(
                            "the submitted callable takes {} positional arguments but {} were given",
                            params.len(),
                            arguments.len()
                        ),
                    ));
                }
                let mut fields = vec![callable];
                for (argument, &ty) in arguments.iter().zip(&params) {
                    fields.push(self.expr_expected(argument, ty)?);
                }
                let signature = fields[0].ty;
                let future = self.types.future(returns);
                let op = Op::PoolSubmit {
                    signature,
                    result: returns,
                };
                let mut frame = self.framed_call(op, future, fields);
                let ExprKind::Builtin(_, operands) = &mut frame.kind else {
                    unreachable!()
                };
                operands.push(receiver);
                Ok(frame)
            }
            (Type::ThreadPool, "shutdown") => {
                let wait = call.arguments().args().first().or_else(|| keyword("wait"));
                let wait = match wait {
                    None => true,
                    items0
                        if let Some(ast::ExprKind::BooleanLiteral(literal)) =
                            items0.map(|node| node.classify()) =>
                    {
                        literal.value()
                    }
                    Some(other) => {
                        return Err(error(
                            self.source,
                            &other,
                            "shutdown(wait=) must be True or False",
                        ));
                    }
                };
                match keyword("cancel_futures") {
                    None => {}
                    items0
                        if let Some(ast::ExprKind::BooleanLiteral(literal)) =
                            items0.map(|node| node.classify())
                            && !literal.value() => {}
                    Some(other) => {
                        return Err(error(
                            self.source,
                            &other,
                            "shutdown(cancel_futures=True) is not supported",
                        ));
                    }
                }
                Ok(operation(
                    Op::PoolShutdown { wait },
                    Type::None,
                    vec![receiver],
                ))
            }
            (Type::Future(_), "result") => {
                if call.arguments().args().len() + call.arguments().keywords().len() > 1 {
                    return Err(error(
                        self.source,
                        &call,
                        "result() takes at most 1 argument",
                    ));
                }
                let timeout = call
                    .arguments()
                    .args()
                    .first()
                    .or_else(|| keyword("timeout"));
                let timeout = self.wait_seconds(timeout, "result timeout")?;
                let ty = self.types.future_result(receiver.ty).unwrap();
                Ok(operation(Op::FutureResult, ty, vec![receiver, timeout]))
            }
            (Type::Future(_), "done") => {
                if !call.arguments().args().is_empty() || !call.arguments().keywords().is_empty() {
                    return Err(error(self.source, &call, "done() takes no arguments"));
                }
                Ok(operation(Op::FutureDone, Type::Bool, vec![receiver]))
            }
            _ => Err(error(
                self.source,
                &attr,
                &format!("unsupported concurrent.futures method {method}"),
            )),
        }
    }
}
