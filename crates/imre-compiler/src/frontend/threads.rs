//! Native `threading`: Thread handles whose target and arguments are bound at
//! construction, and Lock/RLock. The runtime runs targets under one global
//! interpreter lock (`imre-runtime/src/objects/threads.rs`).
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
    pub(super) fn thread_constructor(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        if !call.arguments.args.is_empty() {
            return Err(error(
                self.source,
                call,
                "threading.Thread takes keyword arguments (target=, args=, name=, daemon=)",
            ));
        }
        let mut target = None;
        let mut arguments: &[ast::Expr] = &[];
        let mut name = None;
        let mut daemon = None;
        for keyword in &call.arguments.keywords {
            match keyword.arg.as_deref() {
                Some("target") => target = Some(&keyword.value),
                Some("args") => {
                    arguments = match &keyword.value {
                        ast::Expr::Tuple(tuple) => &tuple.elts,
                        ast::Expr::List(list) => &list.elts,
                        other => {
                            return Err(error(
                                self.source,
                                other,
                                "Thread args must be a tuple or list display",
                            ));
                        }
                    };
                }
                Some("kwargs") if keyword.value.is_none_literal_expr() => {}
                Some("group") if keyword.value.is_none_literal_expr() => {}
                Some("name") if keyword.value.is_none_literal_expr() => {}
                Some("name") => name = Some(&keyword.value),
                Some("daemon") if keyword.value.is_none_literal_expr() => {}
                Some("daemon") => daemon = Some(&keyword.value),
                _ => {
                    return Err(error(
                        self.source,
                        keyword,
                        "threading.Thread supports target, args, name and daemon",
                    ));
                }
            }
        }
        let Some(target) = target else {
            return Err(error(
                self.source,
                call,
                "threading.Thread needs target=; subclassing Thread is not supported",
            ));
        };
        let callable = self.expr(target)?;
        let (params, returns) = self.types.signature(callable.ty).ok_or_else(|| {
            error(
                self.source,
                target,
                "a Thread target must be a function with an exact signature",
            )
        })?;
        if matches!(returns, Type::Coroutine(_)) {
            return Err(error(
                self.source,
                target,
                "a Thread target cannot be an async function",
            ));
        }
        if arguments.len() != params.len() {
            return Err(error(
                self.source,
                call,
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
        let target_name = match target {
            ast::Expr::Name(name) => Some(name.id.to_string()),
            ast::Expr::Attribute(attribute) => Some(attribute.attr.to_string()),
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
        call: &ast::ExprCall,
        reentrant: bool,
    ) -> Result<Expr, String> {
        if !call.arguments.args.is_empty() || !call.arguments.keywords.is_empty() {
            return Err(error(self.source, call, "Lock() takes no arguments"));
        }
        Ok(operation(Op::LockNew { reentrant }, Type::ThreadLock, vec![]))
    }

    pub(super) fn thread_function(
        &mut self,
        call: &ast::ExprCall,
        intrinsic: Intrinsic,
    ) -> Result<Expr, String> {
        if !call.arguments.args.is_empty() || !call.arguments.keywords.is_empty() {
            return Err(error(self.source, call, "this threading function takes no arguments"));
        }
        let (op, ty) = match intrinsic {
            Intrinsic::ThreadCurrent => (Op::ThreadCurrent, Type::Thread),
            Intrinsic::ThreadGetIdent => (Op::ThreadGetIdent, Type::Int),
            _ => (Op::ThreadActiveCount, Type::Int),
        };
        Ok(operation(op, ty, vec![]))
    }

    /// A seconds argument: a number, or None (encoded as -1, no limit).
    fn seconds(&mut self, value: Option<&ast::Expr>, name: &str) -> Result<Expr, String> {
        match value {
            None => Ok(float(-1.0)),
            Some(value) if value.is_none_literal_expr() => Ok(float(-1.0)),
            Some(value) => {
                let seconds = self.expr(value)?;
                if !matches!(seconds.ty, Type::Int | Type::Float | Type::Bool) {
                    return Err(error(
                        self.source,
                        value,
                        &format!("{name} must be a number of seconds"),
                    ));
                }
                self.coerce(seconds, Type::Float, value)
            }
        }
    }

    pub(super) fn thread_method(
        &mut self,
        receiver: Expr,
        attr: &ast::ExprAttribute,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let method = attr.attr.as_str();
        let argument = |index: usize, keyword: &str| {
            call.arguments.args.get(index).or_else(|| {
                call.arguments
                    .keywords
                    .iter()
                    .find(|kw| kw.arg.as_deref() == Some(keyword))
                    .map(|kw| &kw.value)
            })
        };
        let arity = call.arguments.args.len() + call.arguments.keywords.len();
        let none = |args: usize| {
            if arity > args {
                Err(error(
                    self.source,
                    call,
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
                let timeout = self.seconds(argument(0, "timeout"), "join timeout")?;
                Ok(operation(Op::ThreadJoin, Type::None, vec![receiver, timeout]))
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
                attr,
                &format!("unsupported threading method {method}"),
            )),
        }
    }

    pub(super) fn thread_attribute(
        &self,
        receiver: Expr,
        attr: &ast::ExprAttribute,
    ) -> Result<Expr, String> {
        let (op, ty) = match attr.attr.as_str() {
            "name" => (Op::ThreadName, Type::Str),
            "daemon" => (Op::ThreadDaemon, Type::Bool),
            "ident" => (Op::ThreadIdent { native: false }, Type::Int),
            "native_id" => (Op::ThreadIdent { native: true }, Type::Int),
            other => {
                return Err(error(
                    self.source,
                    attr,
                    &format!("unsupported threading.Thread attribute {other}"),
                ));
            }
        };
        Ok(operation(op, ty, vec![receiver]))
    }
}
