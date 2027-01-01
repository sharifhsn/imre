//! Use concrete containers when a literal or declaration proves their layout.
//! Runtime tables of unknown shape use the native read-only document tree.

use super::*;
use toml::de::{DeTable, DeValue};

/// Only schemas whose Python representations agree with tomllib. In
/// particular, never turn a table into a record or a date into a string.
fn supported(types: &Types, ty: Type) -> bool {
    match ty {
        Type::Bool | Type::Int | Type::Float | Type::Str | Type::ListInt => true,
        Type::List(_) => supported(types, types.element(ty).unwrap()),
        Type::Dict(_) => {
            let (key, value) = types.mapping(ty).unwrap();
            key == Type::Str && ty == types.dict(key, value) && supported(types, value)
        }
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Layer {
    List,
    Dict,
    Scalar(Type),
}

/// Siblings share one concrete element type at each level. This also
/// resolves empty containers from nonempty siblings regardless of order.
fn infer(
    value: &DeValue<'_>,
    layers: &mut Vec<Layer>,
    depth: usize,
) -> StdResult<(), &'static str> {
    let layer = match value {
        DeValue::String(_) => Layer::Scalar(Type::Str),
        DeValue::Integer(_) => Layer::Scalar(Type::Int),
        DeValue::Float(_) => Layer::Scalar(Type::Float),
        DeValue::Boolean(_) => Layer::Scalar(Type::Bool),
        DeValue::Datetime(_) => return Err("typed TOML containers cannot hold dates or times"),
        DeValue::Array(_) => Layer::List,
        DeValue::Table(_) => Layer::Dict,
    };
    if layers.len() == depth {
        layers.push(layer);
    } else if layers[depth] != layer {
        return Err("typed TOML containers require homogeneous values");
    }
    match value {
        DeValue::Array(values) => {
            for value in values {
                infer(value.get_ref(), layers, depth + 1)?;
            }
        }
        DeValue::Table(values) => {
            for value in values.values() {
                infer(value.get_ref(), layers, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn literal_type(
    types: &Types,
    text: &str,
    path: &[String],
    hint: Option<Type>,
) -> StdResult<Option<Type>, &'static str> {
    // A malformed document or missing key raises at runtime. It has no
    // successful result from which to infer a layout.
    let Ok(table) = DeTable::parse(text) else {
        return Ok(hint);
    };
    let root = DeValue::Table(table.into_inner());
    let mut value = &root;
    for key in path {
        let DeValue::Table(table) = value else {
            return Err("tomllib literal key paths require tables");
        };
        let Some(child) = table.get(key.as_str()) else {
            return Ok(hint);
        };
        value = child.get_ref();
    }
    let mut layers = Vec::new();
    if let Err(reason) = infer(value, &mut layers, 0) {
        return if hint.is_some() {
            Err(reason)
        } else {
            Ok(None)
        };
    }
    let Some(&Layer::Scalar(mut ty)) = layers.last() else {
        // The deepest containers are all empty. Check that the declared
        // schema agrees with every container we could observe.
        let Some(annotation) = hint else {
            return Ok(None);
        };
        let mut ty = annotation;
        for layer in layers {
            ty = match layer {
                Layer::List => types.element(ty),
                Layer::Dict => types.mapping(ty).map(|(_, v)| v),
                Layer::Scalar(_) => unreachable!(),
            }
            .ok_or("empty TOML container does not match annotation")?;
        }
        return Ok(hint);
    };
    layers.pop();
    for layer in layers.into_iter().rev() {
        ty = match layer {
            Layer::List => types.list(ty),
            Layer::Dict => types.dict(Type::Str, ty),
            Layer::Scalar(_) => unreachable!(),
        }
    }
    Ok(Some(ty))
}

impl Checker<'_> {
    pub(super) fn tomllib_input(
        &mut self,
        call: ast::ExprCall<'_>,
        op: Intrinsic,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([input]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "expected one positional TOML input",
            ));
        };
        if op == Intrinsic::TomllibLoads {
            return self.expr_expected(input, Type::Str);
        }
        let stream = self.expr_expected(input, Type::BinaryIO)?;
        let bytes = Expr {
            ty: Type::Bytes,
            kind: ExprKind::Builtin(Builtin::BinaryRead, vec![stream]),
        };
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::Decode, vec![bytes]),
        })
    }

    pub(super) fn tomllib_expression(
        &mut self,
        expr: ast::Expr<'_>,
        hint: Option<Type>,
    ) -> Result<Option<Expr>, String> {
        let mut receiver = expr;
        while let ast::ExprKind::Subscript(subscript) = receiver.classify() {
            if !matches!(
                subscript.slice().classify(),
                ast::ExprKind::StringLiteral(_)
            ) {
                return Ok(None);
            }
            receiver = subscript.value();
        }
        let ast::ExprKind::Call(call) = receiver.classify() else {
            return Ok(None);
        };
        let Some(Binding::Intrinsic(op @ (Intrinsic::TomllibLoad | Intrinsic::TomllibLoads))) =
            self.resolve(call.func())
        else {
            return Ok(None);
        };
        let mut path = Vec::new();
        let mut next = expr;
        while let ast::ExprKind::Subscript(subscript) = next.classify() {
            let key = subscript.slice().as_string_literal_expr().unwrap();
            check_string(key, self.source)?;
            path.push(key.value().to_str().to_owned());
            next = subscript.value();
        }
        path.reverse();
        self.tomllib_select(call, op, path, hint).map(Some)
    }

    pub(super) fn tomllib_select(
        &mut self,
        call: ast::ExprCall<'_>,
        op: Intrinsic,
        path: Vec<String>,
        hint: Option<Type>,
    ) -> Result<Expr, String> {
        let text = self.tomllib_input(call, op)?;
        let literal = match (call.arguments().args().at(0).classify(), op) {
            (ast::ExprKind::StringLiteral(s), Intrinsic::TomllibLoads) => {
                Some(Cow::Borrowed(s.value().to_str()))
            }
            (ast::ExprKind::Call(io), Intrinsic::TomllibLoad)
                if self.resolve(io.func()) == Some(Binding::Intrinsic(Intrinsic::BytesIo))
                    && let Some([ast::ExprKind::BytesLiteral(s)]) = io
                        .arguments()
                        .args()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                String::from_utf8(s.value().bytes().collect())
                    .ok()
                    .map(Cow::Owned)
            }
            _ => None,
        };
        // A dict[str, Any] root uses the same immutable parsed table as an
        // unannotated heterogeneous document. Do not infer a homogeneous
        // layout even if this particular text happens to be a literal.
        if path.is_empty() && hint == Some(Type::JsonObject) {
            return Ok(documents::op(
                ir::DocumentOp::ParseTomllib,
                Type::JsonObject,
                vec![text],
            ));
        }
        let ty = match literal {
            Some(s) => literal_type(self.types, &s, &path, hint)
                .map_err(|msg| error(self.source, &call, msg))?,
            None => hint,
        };
        let Some(ty) = ty else {
            let root = documents::op(ir::DocumentOp::ParseTomllib, Type::JsonObject, vec![text]);
            return Ok(if path.is_empty() {
                root
            } else {
                Expr {
                    ty: Type::JsonValue,
                    kind: ExprKind::Builtin(Builtin::JsonSelect(path), vec![root]),
                }
            });
        };
        if !supported(self.types, ty) || (path.is_empty() && !matches!(ty, Type::Dict(_))) {
            return Err(error(
                self.source,
                &call,
                "tomllib requires dict[str, T] tables with str, bool, int, float, list or nested table values",
            ));
        }
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::TomllibSelect(path), vec![text]),
        })
    }
}
