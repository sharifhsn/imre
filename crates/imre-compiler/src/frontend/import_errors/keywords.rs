//! Bind closed keyword groups in the order used by CALL_FUNCTION_EX.
use super::ast;
use crate::frontend::diagnostic_message;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Keywords<'a> {
    pub values: Vec<ast::Expr<'a>>,
    pub fields: [Option<usize>; 3],
    pub init_error: Option<String>,
    pub binding_error: Option<String>,
}

/// Each dictionary is built before its keys are merged into the call. Duplicates
/// inside a display replace the value; duplicates across groups stop evaluation.
pub(super) fn bind<'a>(
    source: &str,
    call: ast::ExprCall<'a>,
    callable: &str,
) -> Result<Keywords<'a>, String> {
    let mut result = Keywords::default();
    let mut seen = HashSet::new();
    let mut kwargs = call.arguments().keywords().iter().peekable();
    while let Some(kw) = kwargs.next() {
        let mut group = Vec::new();
        if let Some(name) = &kw.arg() {
            result.values.push(kw.value());
            group.push((true, name.to_string(), result.values.len()));
            while let Some(next) = kwargs.next_if(|next| next.arg().is_some()) {
                result.values.push(next.value());
                group.push((
                    true,
                    next.arg().as_ref().unwrap().to_string(),
                    result.values.len(),
                ));
            }
        } else if let ast::ExprKind::Dict(display) = kw.value().classify() {
            for item in display.items() {
                let (string, key) = match item.key.as_ref() {
                    items0
                        if let Some(ast::ExprKind::StringLiteral(key)) =
                            items0.map(|node| node.classify()) =>
                    {
                        (true, key.value().to_string())
                    }
                    items0
                        if let Some(ast::ExprKind::NumberLiteral(number)) =
                            items0.map(|node| node.classify())
                            && let ast::Number::Int(n) = &number.value() =>
                    {
                        (false, n.to_string())
                    }
                    _ => {
                        return Err(diagnostic_message(
                            source,
                            &kw,
                            "import exception keyword displays require fixed string or integer keys",
                        ));
                    }
                };
                result.values.push(item.value);
                let index = result.values.len();
                if let Some((_, _, previous)) =
                    group.iter_mut().find(|(s, k, _)| *s == string && *k == key)
                {
                    *previous = index;
                } else {
                    group.push((string, key, index));
                }
            }
        } else {
            let ty = match kw.value().classify() {
                ast::ExprKind::NumberLiteral(number)
                    if matches!(number.value(), ast::Number::Int(_)) =>
                {
                    "int"
                }
                ast::ExprKind::StringLiteral(_) => "str",
                ast::ExprKind::BooleanLiteral(_) => "bool",
                ast::ExprKind::NoneLiteral(_) => "NoneType",
                _ => {
                    return Err(diagnostic_message(
                        source,
                        &kw,
                        "expanded import exception keywords require a fixed dictionary display",
                    ));
                }
            };
            result.values.push(kw.value());
            result.binding_error = Some(format!(
                "{callable}() argument after ** must be a mapping, not {ty}"
            ));
            return Ok(result);
        }
        for (string, key, index) in group {
            if !seen.insert((string, key.clone())) {
                result.binding_error = Some(format!(
                    "{callable}() got multiple values for keyword argument '{key}'"
                ));
                return Ok(result);
            }
            if !string {
                result
                    .init_error
                    .get_or_insert_with(|| "keywords must be strings".to_owned());
                continue;
            }
            match key.as_str() {
                "name" => result.fields[0] = Some(index),
                "path" => result.fields[1] = Some(index),
                "name_from" => result.fields[2] = Some(index),
                _ => {
                    result.init_error.get_or_insert_with(|| {
                        format!("ImportError() got an unexpected keyword argument '{key}'")
                    });
                }
            }
        }
    }
    Ok(result)
}
