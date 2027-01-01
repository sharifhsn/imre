//! Recognize a pure hash projection of a frozen record. Its fields are checked as
//! immutable JSON object views after nominal annotation resolution.

use super::*;

pub(super) fn toml_fields(
    method: ast::StmtFunctionDef<'_>,
    fields: &[Field],
    graph: &SourceGraph,
    module: usize,
) -> bool {
    let Some(receiver) = method.parameters().iter_positional_or_keyword().next() else {
        return false;
    };
    if method.is_async()
        || !method.decorator_list().is_empty()
        || method.parameters().len() != 1
        || receiver.default().is_some()
        || receiver.name().as_str() != "self"
        || !matches!(method.returns().map(|node|node.classify()), Some(ast::ExprKind::Name(name)) if name.id() == "int")
        || graph.modules[module].bindings.contains_key("int")
    {
        return false;
    }
    let body = method.body();
    let body = if matches!(body.first().map(|node|node.classify()), Some(ast::StmtKind::Expr(stmt)) if matches!(stmt.value().classify(), ast::ExprKind::StringLiteral(_)))
    {
        &body.slice(1..)
    } else {
        &body
    };
    let Some(ast::StmtKind::Return(last)) = body.last().map(|node| node.classify()) else {
        return false;
    };
    let Some(ast::ExprKind::Call(hash)) = last.value().map(|node| node.classify()) else {
        return false;
    };
    let Some([operand]) = hash.arguments().args().as_array() else {
        return false;
    };
    if !graph.reads_builtin(module, hash.func(), "hash") || !hash.arguments().keywords().is_empty()
    {
        return false;
    }
    let value = match body {
        items0 if let Some([_]) = items0.as_array() => operand,
        items0
            if let Some((ast::StmtKind::FunctionDef(helper), _)) = items0
                .as_array()
                .map(|[node0, node1]| (node0.classify(), node1))
                && !helper.is_async()
                && helper.parameters().is_empty()
                && helper.name().as_str() != receiver.name().as_str()
                && helper.type_params().is_none()
                && helper.returns().is_none()
                && helper.decorator_list().len() == 1
                && graph.resolve(module, helper.decorator_list().at(0).expression())
                    == Some(Binding::Intrinsic(Intrinsic::FunctionCache))
                && matches!(operand.classify(), ast::ExprKind::Call(call) if call.arguments().is_empty() && matches!(&call.func().classify(), ast::ExprKind::Name(name) if name.id() == helper.name().id())) =>
        {
            let Some([ast::StmtKind::Return(ret)]) = helper
                .body()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return false;
            };
            let Some(value) = ret.value() else {
                return false;
            };
            value
        }
        _ => return false,
    };
    let ast::ExprKind::Call(dump) = value.classify() else {
        return false;
    };
    let Some([ast::ExprKind::Dict(dictionary)]) = dump
        .arguments()
        .args()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    graph.resolve(module, dump.func()) == Some(Binding::Intrinsic(Intrinsic::TomlDumps))
        && dump.arguments().keywords().is_empty() && dictionary.items().len() == fields.len()
        && dictionary.items().iter().zip(fields).all(|(item, field)| {
            matches!(&item.key.map(|node|node.classify()), Some(ast::ExprKind::StringLiteral(name)) if name.value().to_str() == field.name)
                && matches!(item.value.classify(), ast::ExprKind::Attribute(attr) if attr.attr().as_str() == field.name
                    && matches!(&attr.value().classify(), ast::ExprKind::Name(name) if name.id() == receiver.name().as_str()))
        })
}
