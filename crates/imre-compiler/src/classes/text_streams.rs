//! A TextIOWrapper subclass owns a sealed native stream as its first slot.

use super::*;

/// The runtime can flush and detach without executing user code while the
/// enclosing record is being destroyed. Prove this exact cleanup contract,
/// including the exception type and receiver, even for pruned methods.
pub(super) fn detach_finalizer(
    graph: &SourceGraph,
    module: usize,
    method: &ast::StmtFunctionDef,
) -> bool {
    let params = &method.parameters;
    let [receiver] = params.args.as_slice() else {
        return false;
    };
    let [ast::Stmt::Try(guard)] = method.body.as_slice() else {
        return false;
    };
    let [ast::Stmt::Expr(statement)] = guard.body.as_slice() else {
        return false;
    };
    let [ast::ExceptHandler::ExceptHandler(handler)] = guard.handlers.as_slice() else {
        return false;
    };
    let Some(call) = statement.value.as_call_expr() else {
        return false;
    };
    !method.is_async
        && method.decorator_list.is_empty()
        && method.type_params.is_none()
        && params.len() == 1
        && receiver.default.is_none()
        && !guard.is_star
        && guard.orelse.is_empty()
        && guard.finalbody.is_empty()
        && call.arguments.is_empty()
        && receiver_field(&call.func, receiver.name().as_str()) == Some("detach")
        && handler.name.is_none()
        && handler
            .type_
            .as_deref()
            .is_some_and(|expr| graph.reads_builtin(module, expr, "Exception"))
        && matches!(handler.body.as_slice(), [ast::Stmt::Pass(_)])
}

pub(super) fn validate_members(
    module: &SourceModule,
    node: &ast::StmtClassDef,
    fields: &[Field],
    members: &HashSet<String>,
    methods: &HashSet<String>,
) -> Result<(), Report> {
    // These descriptors and virtual operations are used by native I/O and
    // finalization. Independent overrides such as isatty keep normal dispatch.
    for name in [
        "buffer",
        "closed",
        "encoding",
        "errors",
        "line_buffering",
        "write_through",
        "name",
        "detach",
        "flush",
        "close",
        "__slots__",
    ] {
        if members.contains(name)
            || methods.contains(name)
            || fields.iter().any(|field| field.name == name)
        {
            return Err(module.diagnostic(
                node,
                &format!("a native text stream cannot override {name}"),
            ));
        }
    }
    Ok(())
}
