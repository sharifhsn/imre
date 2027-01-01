//! Static binding and field selection for Python's sealed ast module.
use super::*;
use crate::ir::InstanceType;
use imre_ast::python_ast::{AstOp as Op, AstType as Shape, Kind, Layout, Metadata, location_index};

pub(super) const FIELD: Type = Type::PythonAst(Shape::Field);

pub(super) const fn tree(kind: Kind) -> Type {
    Type::PythonAst(Shape::Node(kind))
}

pub(super) fn operation(op: Op, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::PythonAst(op), args),
    }
}

pub(super) fn class_name(value: Expr) -> Expr {
    operation(Op::ClassName, Type::Str, vec![value])
}

/// Direct writes hold their RHS before the receiver. Reflective calls
/// already evaluate receiver, name and value in that order.
pub(super) fn assignment(ty: Type) -> Option<Op> {
    Some(match ty {
        Type::Str => Op::SetText,
        Type::Int => Op::SetInt,
        Type::None => Op::SetNone,
        _ => return None,
    })
}

pub(super) fn reflection(name: &str, args: &[Expr], types: &Types) -> Option<(Op, Type)> {
    let [receiver, key, rest @ ..] = args else {
        return None;
    };
    if !matches!(receiver.ty, Type::PythonAst(_)) || key.ty != Type::Str {
        return None;
    }
    // Every schema uses integer line and column numbers. With a known
    // name and integer default the checked result can keep that type.
    // Supplying a default does not replace an inherited None.
    if name == "getattr"
        && let [fallback] = rest
        && fallback.ty == Type::Int
        && let ExprKind::Str(name) = &key.kind
        && let Some(index) = location_index(name)
    {
        return Some(if index >= 2 {
            (Op::OptionalPositionOrInt, types.optional(Type::Int))
        } else {
            (Op::PositionOrInt, Type::Int)
        });
    }
    Some(match (name, rest) {
        ("getattr", []) => (Op::Get, FIELD),
        ("getattr", [fallback]) => (
            match fallback.ty {
                Type::None => Op::GetDefaultNone,
                Type::Str => Op::GetDefaultText,
                Type::Int => Op::GetDefaultInt,
                _ => return None,
            },
            FIELD,
        ),
        ("hasattr", []) => (Op::Has, Type::Bool),
        ("delattr", []) => (Op::Delete, Type::None),
        ("setattr", [value]) => (assignment(value.ty)?, Type::None),
        _ => return None,
    })
}

pub(super) fn delete(receiver: Expr, name: &str) -> Statement {
    Statement::Expr(operation(
        Op::Delete,
        Type::None,
        vec![receiver, unpacking::string(name)],
    ))
}

pub(super) fn coerce(value: &Expr, expected: Type, types: &Types) -> Option<Expr> {
    let Type::PythonAst(from) = value.ty else {
        return None;
    };
    if value.ty == expected {
        return None;
    }
    let op = match (from, expected) {
        _ if types.syntax_subtype(value.ty, expected) => Op::AsNode,
        (_, Type::ObjectValue) => Op::AsObject,
        (Shape::Field, Type::Str) => Op::AsText,
        (Shape::Field, Type::Int) => Op::AsInt,
        _ => return None,
    };
    Some(operation(op, expected, vec![value.clone()]))
}

// Reuse the ordinary control-flow facts. A dynamic field still carries
// its arena and selector until an individual read needs a concrete value.
pub(super) fn refine(storage: Type, classes: &[InstanceType], types: &Types) -> Option<Type> {
    match (storage, classes) {
        (FIELD, [InstanceType::List]) => Some(types.list(FIELD)),
        (FIELD, [InstanceType::Exact(Type::Str)]) => Some(Type::Str),
        (FIELD, [InstanceType::Exact(ty @ Type::PythonAst(Shape::Node(_)))]) => Some(*ty),
        (_, [InstanceType::Exact(ty)]) if types.syntax_subtype(*ty, storage) => Some(*ty),
        _ => None,
    }
}

pub(super) fn project(view: Expr, ty: Type, types: &Types) -> Expr {
    if ty == view.ty {
        return view;
    }
    let op = if types.element(ty) == Some(FIELD) {
        Op::Elements
    } else if ty == Type::Str {
        Op::AsText
    } else {
        debug_assert!(types.syntax_subtype(ty, tree(Kind::Ast)));
        Op::AsNode
    };
    operation(op, ty, vec![view])
}

impl Checker<'_> {
    pub(super) fn python_ast_parse(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let mut scope = calls::ArgumentScope::default();
        let mut values: [Option<Expr>; 5] = std::array::from_fn(|_| None);
        let mut root = Kind::Module;
        for (i, input) in call.arguments().args().iter().enumerate() {
            if i >= 3 || matches!(input.classify(), ast::ExprKind::Starred(_)) {
                return Err(error(
                    self.source,
                    &input,
                    "ast.parse accepts at most three positional arguments",
                ));
            }
            let value = self.expr_expected(input, Type::Str)?;
            if i == 2 {
                root = parse_kind(&value);
            }
            values[i] = Some(scope.hold(self, value));
        }
        for keyword in call.arguments().keywords() {
            let input = &keyword.value();
            let Some(key) = keyword.arg() else {
                return Err(error(
                    self.source,
                    input,
                    "ast.parse requires named keyword arguments",
                ));
            };
            let i = match key.as_str() {
                "source" => 0,
                "filename" => 1,
                "mode" => 2,
                "feature_version" => 3,
                "type_comments" => 4,
                _ => {
                    return Err(error(
                        self.source,
                        &keyword,
                        "unsupported ast.parse keyword",
                    ));
                }
            };
            if values[i].is_some() {
                return Err(error(self.source, &keyword, "duplicate ast.parse argument"));
            }
            let value = match i {
                0..=2 => self.expr_expected(*input, Type::Str)?,
                3 => {
                    let version = self.expr(*input)?;
                    match version.ty {
                        Type::None => {
                            scope.hold(self, version);
                            Expr::integer(-1)
                        }
                        Type::Int => version,
                        ty if self.types.fields(ty).as_deref() == Some(&[Type::Int; 2]) => {
                            let pair = scope.hold(self, version);
                            let part = |i| Expr {
                                ty: Type::Int,
                                kind: ExprKind::Field(Box::new(pair.clone()), i),
                            };
                            operation(Op::Version, Type::Int, vec![part(0), part(1)])
                        }
                        _ => {
                            return Err(error(
                                self.source,
                                input,
                                "feature_version requires an integer or a pair of integers",
                            ));
                        }
                    }
                }
                _ => self.expr_expected(*input, Type::Bool)?,
            };
            if i == 2 {
                root = parse_kind(&value);
            }
            values[i] = Some(scope.hold(self, value));
        }
        let [source, filename, mode, version, comments] = values;
        let Some(source) = source else {
            return Err(error(self.source, &call, "ast.parse requires source"));
        };
        let operands = vec![
            source,
            filename.unwrap_or_else(|| unpacking::string("<unknown>")),
            mode.unwrap_or_else(|| unpacking::string("exec")),
            version.unwrap_or_else(|| Expr::integer(-1)),
            comments.unwrap_or_else(|| Expr::boolean(false)),
        ];
        scope.clear.reverse();
        Ok(scope.finish(operation(Op::Parse, tree(root), operands)))
    }

    pub(super) fn python_ast_attribute(
        &self,
        shape: Shape,
        value: Expr,
        attribute: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        let field = attribute.attr().as_str();
        if let Some(key) = Metadata::named(field) {
            return Ok(operation(
                match key {
                    Metadata::Fields => Op::Fields,
                    Metadata::Attributes => Op::Attributes,
                },
                self.types.var_tuple(Type::Str),
                vec![value],
            ));
        }
        let projection = match shape {
            Shape::Node(kind) => kind.field_projection(field),
            Shape::Alternatives(id) => {
                self.types
                    .members(Type::Union(id as usize))
                    .and_then(|members| {
                        let select = |ty| match ty {
                            Type::PythonAst(Shape::Node(kind)) => kind.field_projection(field),
                            _ => None,
                        };
                        let mut arms = members.into_iter();
                        let common = select(arms.next()?)?;
                        arms.all(|arm| select(arm) == Some(common))
                            .then_some(common)
                    })
            }
            Shape::Field => None,
        };
        if projection.is_none()
            && let Some(position) = location_index(field)
        {
            let (op, ty) = if position >= 2 {
                (Op::OptionalPosition, self.types.optional(Type::Int))
            } else {
                (Op::Position, Type::Int)
            };
            return Ok(operation(op, ty, vec![value, Expr::integer(position)]));
        }
        if let Some((index, spec)) = projection {
            let (op, ty) = match spec.layout {
                Layout::Node(base) => (Op::ReadNode, tree(base)),
                Layout::Text if spec.optional => (Op::ReadOptionalText, Type::Str),
                Layout::Text => (Op::ReadText, Type::Str),
                Layout::Integer if spec.optional => (Op::ReadOptionalInt, Type::Int),
                Layout::Integer => (Op::ReadInt, Type::Int),
                Layout::Nodes(base) => (Op::ReadNodes, self.types.list(tree(base))),
                Layout::Texts => (Op::ReadTexts, self.types.list(Type::Str)),
                Layout::NullableNodes(_) | Layout::Constant => {
                    return Ok(operation(
                        Op::Get,
                        FIELD,
                        vec![value, unpacking::string(field)],
                    ));
                }
            };
            let ty = if spec.optional {
                self.types.optional(ty)
            } else {
                ty
            };
            return Ok(operation(op, ty, vec![value, Expr::integer(index)]));
        }
        if Kind::ALL.iter().any(|k| k.field_index(field).is_some()) {
            return Ok(operation(
                Op::Get,
                FIELD,
                vec![value, unpacking::string(field)],
            ));
        }
        Err(error(self.source, &attribute, "unknown AST attribute"))
    }

    pub(super) fn python_ast_instance(&self, value: Expr, classes: ast::Expr<'_>) -> Option<Expr> {
        if let Some(Binding::Intrinsic(Intrinsic::AstClass(kind))) = self.resolve(classes) {
            return Some(operation(
                Op::IsNode,
                Type::Bool,
                vec![value, Expr::integer(kind as u8)],
            ));
        }
        for (name, op) in [
            ("str", Op::IsStr),
            ("list", Op::IsList),
            ("int", Op::IsInt),
            ("bool", Op::IsBool),
            ("float", Op::IsFloat),
            ("bytes", Op::IsBytes),
        ] {
            if self.unshadowed_builtin(classes, name) {
                return Some(operation(op, Type::Bool, vec![value]));
            }
        }
        None
    }
}

fn parse_kind(mode: &Expr) -> Kind {
    match &mode.kind {
        ExprKind::Str(s) => match s.as_str() {
            "eval" => Kind::Expression,
            "exec" => Kind::Module,
            "single" => Kind::Interactive,
            _ => Kind::Ast,
        },
        _ => Kind::Ast,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn projections_and_mutations_work_without_narrowing_the_receiver() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/expressions");
        for name in ["python_ast_mutation.py", "python_ast_projections.py"] {
            for plain_native in [false, true] {
                let options = crate::CompileOptions {
                    plain_native,
                    ..Default::default()
                };
                crate::check_file_with_options(&root.join(name), None, &options).unwrap();
            }
        }
    }
}
