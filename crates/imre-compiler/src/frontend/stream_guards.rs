//! Infer a one-way stream guard from the outcomes of a direct predicate.
//! The original function still executes, including its exception handlers.
//! A cast alone never supplies evidence about the stream's representation.

use super::*;

#[derive(Default)]
struct Outcomes {
    returns: [bool; 2],
    continues: bool,
}

struct Probe<'a> {
    graph: &'a SourceGraph,
    module: ModuleId,
    stream: &'a str,
    flags: HashMap<&'a str, bool>,
    binary: bool,
}

impl Probe<'_> {
    fn parameter<'a>(&self, expr: ast::Expr<'a>) -> Option<&'a str> {
        let name = expr.as_name_expr()?;
        self.graph
            .session
            .reads_parameter(self.module, expr)
            .then(|| name.id())
    }

    fn method<'a>(
        &self,
        expr: ast::Expr<'a>,
        method: &str,
    ) -> Option<ast::NodeList<'a, ast::kind::Expr>> {
        let call = expr.as_call_expr()?;
        let attr = call.func().as_attribute_expr()?;
        (attr.attr().as_str() == method
            && self.parameter(attr.value())? == self.stream
            && call.arguments().keywords().is_empty())
        .then_some(call.arguments().args())
    }

    /// A successful read determines the payload kind. Failure is accounted
    /// for independently by including every possible handler below.
    fn result(&self, expr: ast::Expr<'_>) -> Option<bool> {
        if let Some(literal) = expr.as_boolean_literal_expr() {
            return Some(literal.value());
        }
        if let Some(name) = self.parameter(expr) {
            return self.flags.get(name).copied();
        }
        let call = expr.as_call_expr()?;
        let [read, class] = call.arguments().args().as_array()?;
        if !self
            .graph
            .reads_builtin(self.module, call.func(), "isinstance")
            || !call.arguments().keywords().is_empty()
            || {
                let args = self.method(read, "read")?;
                !(args.is_empty()
                    || matches!(args.as_array(),Some([arg]) if arg.is_number_literal_expr()))
            }
        {
            return None;
        }
        if self.graph.reads_builtin(self.module, class, "bytes") {
            Some(self.binary)
        } else if self.graph.reads_builtin(self.module, class, "str") {
            Some(!self.binary)
        } else {
            None
        }
    }

    fn suite(&self, body: ast::Suite<'_>, returns: &mut [bool; 2]) -> Option<bool> {
        for statement in body {
            match statement.classify() {
                ast::StmtKind::Pass(_) => {}
                ast::StmtKind::Return(ret) => {
                    let value = self.result(ret.value()?)?;
                    returns[usize::from(value)] = true;
                    return Some(false);
                }
                ast::StmtKind::Expr(expr) => {
                    let binary = match self.method(expr.value(), "write")? {
                        items0
                            if let Some([ast::ExprKind::BytesLiteral(_)]) = items0
                                .as_array()
                                .map(|nodes| nodes.map(|node| node.classify())) =>
                        {
                            true
                        }
                        items0
                            if let Some([ast::ExprKind::StringLiteral(_)]) = items0
                                .as_array()
                                .map(|nodes| nodes.map(|node| node.classify())) =>
                        {
                            false
                        }
                        _ => return None,
                    };
                    // A mismatched write always raises. A matching one can
                    // either succeed or raise (closed, wrong mode, etc.).
                    if self.binary != binary {
                        return Some(false);
                    }
                }
                ast::StmtKind::Try(block)
                    if !block.handlers().iter().any(|handler| handler.is_star())
                        && block.orelse().is_empty()
                        && block.finalbody().is_empty() =>
                {
                    let mut next = self.suite(block.body(), returns)?;
                    for handler in block.handlers() {
                        if handler.name().is_some()
                            || handler.type_().is_some_and(|ty| {
                                !self.graph.reads_builtin(self.module, ty, "Exception")
                                    && !self.graph.reads_builtin(self.module, ty, "BaseException")
                            })
                        {
                            return None;
                        }
                        next |= self.suite(handler.body(), returns)?;
                    }
                    if !next {
                        return Some(false);
                    }
                }
                _ => return None,
            }
        }
        Some(true)
    }

    fn outcomes(&mut self, body: ast::Suite<'_>, binary: bool) -> Option<Outcomes> {
        self.binary = binary;
        let mut exits = Outcomes::default();
        exits.continues = self.suite(body, &mut exits.returns)?;
        Some(exits)
    }
}

/// The positional callback contract fixes the stream and fallback slots.
/// The false branch need not prove anything (a closed binary file may
/// take it). Only the true branch can demand a binary representation.
pub(super) fn binary_predicate(
    graph: &SourceGraph,
    types: &Types,
    id: DefinitionId,
    signature: &Signature,
) -> bool {
    let Some(function) = graph.modules[id.module]
        .parsed
        .suite()
        .get(id.statement)
        .and_then(ast::Stmt::as_function_def_stmt)
    else {
        return false;
    };
    let [stream, flag] = signature.params.as_slice() else {
        return false;
    };
    if signature.returns != Type::Bool
        || signature.method.is_some()
        || signature.asynchronous
        || !(types.is_io_union(stream.ty) || types.stream_records(stream.ty).is_some())
        || flag.ty != Type::Bool
        || !function.decorator_list().is_empty()
        || function.type_params().is_some()
        || function.parameters().first_vararg().is_some()
        || function.parameters().last_kwarg().is_some()
        || !function.parameters().iter_keyword_only().next().is_none()
    {
        return false;
    }
    let mut probe = Probe {
        graph,
        module: id.module,
        stream: &stream.name,
        flags: HashMap::from([(flag.name.as_str(), false)]),
        binary: false,
    };
    let start = usize::from(docstring_literal(function.body()).is_some());
    let body = &function.body().slice(start..);
    probe
        .outcomes(*body, false)
        .is_some_and(|exit| !exit.returns[1])
        && probe
            .outcomes(*body, true)
            .is_some_and(|exit| exit.returns[1])
}

impl Checker<'_> {
    /// A subclass with ordinary text read/write methods cannot succeed at
    /// the binary probe. Overrides and arbitrary proxies give no such proof.
    fn probed_stream(&self, storage: Type) -> bool {
        self.types.is_io_union(storage)
            || self.types.stream_records(storage).is_some_and(|ids| {
                ids.iter().all(|&id| {
                    self.inherited_stream_member(id, "write")
                        && self.inherited_stream_member(id, "read")
                })
            })
    }

    /// Only original, directly bound parameters participate. A nonliteral
    /// fallback, a spread or a saved callback cannot prove a narrowing here.
    pub(super) fn stream_guard(
        &self,
        call: ast::ExprCall<'_>,
        truth: bool,
    ) -> Option<(String, Type)> {
        if !call
            .arguments()
            .args()
            .iter()
            .chain(call.arguments().keywords().iter().map(|k| k.value()))
            .any(|expr| {
                expr.as_name_expr()
                    .and_then(|n| self.names.get(n.id()))
                    .is_some_and(|&slot| self.probed_stream(self.locals[slot]))
            })
        {
            return None;
        }
        if truth
            && let Some(name) = call.func().as_name_expr()
            && let Some(&slot) = self.names.get(name.id())
            && self.types.predicate_signature(self.locals[slot]).is_some()
            && self
                .graph
                .session
                .operand_types(self.module)
                .unconditional_parameter(call.func())
                .is_some()
            && call.arguments().keywords().is_empty()
            && let Some(
                [
                    ast::ExprKind::Name(argument),
                    ast::ExprKind::BooleanLiteral(flag),
                ],
            ) = call
                .arguments()
                .args()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && !flag.value()
            && let Some(&source) = self.names.get(argument.id())
            && self.types.is_io_union(self.locals[source])
        {
            return Some((argument.id().to_string(), Type::BinaryIO));
        }
        let Binding::Definition(id) = self.resolve(call.func())? else {
            return None;
        };
        let signature = self.functions.get(&id)?;
        if signature.returns != Type::Bool
            || signature.method.is_some()
            || signature.asynchronous
            || calls::has_unpacking(call)
            || self
                .graph
                .session
                .operand_types(self.module)
                .function_declaration(call.func())
                != Some(id)
        {
            return None;
        }
        let function = self.graph.modules[id.module]
            .parsed
            .suite()
            .get(id.statement)?
            .as_function_def_stmt()?;
        if !function.decorator_list().is_empty()
            || function.parameters().first_vararg().is_some()
            || function.parameters().last_kwarg().is_some()
            || function.type_params().is_some()
        {
            return None;
        }
        let mut stream = None;
        let mut flags = HashMap::new();
        for (index, param) in function.parameters().iter_non_variadic().enumerate() {
            let formal = signature.params.get(index)?;
            let name = param.name().as_str();
            let actual = formal.kind.known_argument(call.arguments(), index, name);
            if (self.types.is_io_union(formal.ty) || self.types.stream_records(formal.ty).is_some())
                && stream.is_none()
            {
                let argument = actual?.as_name_expr()?.id();
                let slot = *self.names.get(argument)?;
                if !self.probed_stream(self.locals[slot]) {
                    return None;
                }
                stream = Some((name, argument, self.types.is_io_union(self.locals[slot])));
            } else if formal.ty == Type::Bool {
                let value = actual
                    .or(param.default())?
                    .as_boolean_literal_expr()?
                    .value();
                flags.insert(name, value);
            } else {
                return None;
            }
        }
        let (stream, argument, plain) = stream?;
        let mut probe = Probe {
            graph: self.graph,
            module: id.module,
            stream,
            flags,
            binary: false,
        };
        let start = usize::from(docstring_literal(function.body()).is_some());
        let body = &function.body().slice(start..);
        let possible =
            |exit: Outcomes| exit.returns[usize::from(truth)] || (!truth && exit.continues);
        let text = possible(probe.outcomes(*body, false)?);
        let binary = possible(probe.outcomes(*body, true)?);
        let arm = match (text, binary) {
            (true, false) if plain => Type::TextIO,
            (false, true) => Type::BinaryIO,
            _ => return None,
        };
        Some((argument.to_owned(), arm))
    }
}
