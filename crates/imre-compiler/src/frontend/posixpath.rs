//! Static POSIX calls expose a native Path through the same boundary as os.fspath.
use super::*;
use crate::ir::PosixPathOperation;
use std::result::Result;

impl Checker<'_> {
    /// Consume a concrete path sequence once. Display elements use the closed
    /// str/bytes union when needed, so mixed types reach Python's runtime error.
    fn posix_commonpath(&mut self, expression: ast::Expr<'_>) -> phase::Result<Expr, String> {
        let expression = if let ast::ExprKind::Call(call) = expression.classify()
            && self.unshadowed_builtin(call.func(), "iter")
            && call.arguments().keywords().is_empty()
            && let Some([sequence]) = call.arguments().args().as_array()
        {
            sequence
        } else {
            expression
        };
        let elements = match expression.classify() {
            ast::ExprKind::List(s) => Some(s.elts()),
            ast::ExprKind::Tuple(s) => Some(s.elts()),
            _ => None,
        };
        let value = if let Some(elements) = elements {
            let values = elements
                .iter()
                .map(|item| self.fspath_argument(item))
                .collect::<Result<Vec<_>, _>>()?;
            let ty = if values.is_empty() || values.iter().all(|v| v.ty == Type::Str) {
                Type::Str
            } else if values.iter().all(|v| v.ty == Type::Bytes) {
                Type::Bytes
            } else {
                self.types.union(&[Type::Str, Type::Bytes]).unwrap()
            };
            let values = values
                .into_iter()
                .zip(elements)
                .map(|(v, e)| self.coerce(v, ty, &e))
                .collect::<Result<Vec<_>, _>>()?;
            Expr {
                ty: self.types.list(ty),
                kind: ExprKind::List(values),
            }
        } else {
            self.expr(expression)?
        };
        let ty = if value.ty == Type::None {
            Type::Str
        } else {
            match self.types.element(value.ty) {
                Some(Type::Path) => Type::Str,
                Some(ty @ (Type::Str | Type::Bytes)) => ty,
                Some(ty)
                    if self
                        .types
                        .members(ty)
                        .is_some_and(|parts| parts == [Type::Str, Type::Bytes]) =>
                {
                    ty
                }
                _ => {
                    return Err(error(
                        self.source,
                        &expression,
                        "commonpath requires a list of str, bytes or pathlib.Path",
                    ));
                }
            }
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::PosixPath(PosixPathOperation::Commonpath),
                vec![value],
            ),
        })
    }

    pub(super) fn posix_path(
        &mut self,
        call: ast::ExprCall<'_>,
        operation: PosixPathOperation,
    ) -> phase::Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        if operation == PosixPathOperation::Relpath {
            let params = [
                ParameterKind::PositionalOrKeyword.parameter("path", Type::Str, None),
                ParameterKind::PositionalOrKeyword.parameter(
                    "start",
                    Type::Str,
                    Some(Expr::none()),
                ),
            ];
            let args = self.arguments_with(call, &params, None, |checker, index, node| {
                let value = checker.expr(node)?;
                if index == 1 && value.ty == Type::None {
                    Ok(value)
                } else {
                    checker.fspath_value(value, node)
                }
            })?;
            let ty = args.values[args.order[0]].ty;
            return Ok(self.ordered_builtin(Builtin::PosixPath(operation), ty, args));
        }
        let join = operation == PosixPathOperation::Join;
        let param = match operation {
            PosixPathOperation::Commonpath => "paths",
            PosixPathOperation::Join => "a",
            PosixPathOperation::Realpath => "filename",
            PosixPathOperation::ExpandUser
            | PosixPathOperation::ExpandVars
            | PosixPathOperation::Normpath
            | PosixPathOperation::Abspath
            | PosixPathOperation::IsFile => "path",
            PosixPathOperation::IsDir => "s",
            _ => "p",
        };
        let written = match (call.arguments().args(), call.arguments().keywords()) {
            (args, keywords)
                if !args.is_empty() && keywords.is_empty() && (join || args.len() == 1) =>
            {
                args.at(0)
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([keyword]) = items1.as_array()
                    && keyword
                        .arg()
                        .as_ref()
                        .is_some_and(|name| name.as_str() == param) =>
            {
                keyword.value()
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    if join {
                        "os.path.join requires a path and fixed positional components"
                    } else {
                        "the os.path function requires one path"
                    },
                ));
            }
        };
        if operation == PosixPathOperation::Commonpath {
            return self.posix_commonpath(written);
        }
        let mut operands = call_arguments(call, |arg| self.expr(arg))?;
        if matches!(
            operation,
            PosixPathOperation::Basename
                | PosixPathOperation::Dirname
                | PosixPathOperation::Split
                | PosixPathOperation::Splitext
                | PosixPathOperation::ExpandUser
                | PosixPathOperation::ExpandVars
        ) {
            // Resolve __fspath__ once, before selecting the native text or
            // bytes operation. Each component has its input spelling type.
            let at = written;
            let path = Self::string_value(self.fspath(operands.remove(0), at)?);
            // Typeshed's homogeneous PathLike overloads do not describe a
            // user method whose checked result can be either str or bytes.
            self.graph.checked_overload(self.module, call.range());
            let pair = matches!(
                operation,
                PosixPathOperation::Split | PosixPathOperation::Splitext
            );
            let component = |types: &Types, value: Expr| Expr {
                ty: if pair {
                    types.tuple(vec![value.ty; 2])
                } else {
                    value.ty
                },
                kind: ExprKind::Builtin(Builtin::PosixPath(operation), vec![value]),
            };
            if self.types.is_text_bytes_union(path.ty)
                && let Some(result) = self.map_path_protocol_arms(&path, at, |checker, arm| {
                    let spelling = arm.ty;
                    let parts = component(checker.types, arm);
                    if !pair {
                        return Ok(parts);
                    }
                    // Both elements have the selected spelling. Join
                    // immutable tuple fields, never mutable containers.
                    let mut scope = calls::ArgumentScope::default();
                    let local = scope.hold(checker, parts);
                    let mut fields = Vec::with_capacity(2);
                    for i in 0..2 {
                        let field = Expr {
                            ty: spelling,
                            kind: ExprKind::Field(Box::new(local.clone()), i),
                        };
                        fields.push(checker.coerce(field, path.ty, &at)?);
                    }
                    Ok(scope.finish(Expr {
                        ty: checker.types.tuple(vec![path.ty; 2]),
                        kind: ExprKind::Tuple(fields),
                    }))
                })?
            {
                return Ok(result);
            }
            if !matches!(path.ty, Type::Str | Type::Bytes) {
                return Err(error(
                    self.source,
                    &at,
                    "path component requires a text or bytes spelling",
                ));
            }
            return Ok(component(self.types, path));
        }
        if matches!(
            operation,
            PosixPathOperation::IsDir | PosixPathOperation::IsFile
        ) && matches!(
            operands[0].ty,
            Type::Int | Type::Union(_) | Type::Optional(_) | Type::None
        ) {
            let op = if operation == PosixPathOperation::IsDir {
                ir::FdOperation::PathIsDir
            } else {
                ir::FdOperation::PathIsFile
            };
            return self.filename_test(operands.remove(0), written, op);
        }
        if (join || operation == PosixPathOperation::Abspath)
            && operands.iter().any(|value| value.ty == Type::Unrepresented)
        {
            return Err(self.unsupported_call(call));
        }
        let bytes = operands[0].ty == Type::Bytes;
        let mixed = join
            && operands
                .iter()
                .any(|value| (value.ty == Type::Bytes) != bytes);
        // CPython's mixed-type diagnostic inspects the unconverted tail even
        // when the component that first failed appears earlier in the call.
        let path_in_tail = operands[1..].iter().any(|value| value.ty == Type::Path);
        let mut args = Vec::with_capacity(operands.len());
        for (index, (value, expression)) in operands
            .into_iter()
            .zip(imre_ast::argument_values(call.arguments()))
            .enumerate()
        {
            let value = if mixed
                && index > 0
                && self
                    .types
                    .members(value.ty)
                    .is_some_and(|members| members == [Type::Str, Type::Path])
            {
                value
            } else if join && matches!(value.ty, Type::Union(_) | Type::JsonRoot | Type::JsonValue)
            {
                self.path_text(value, &expression)?
            } else {
                let value = if !join && operation != PosixPathOperation::Normpath {
                    self.require_text_path(value)
                } else {
                    value
                };
                self.fspath_value(value, expression)?
            };
            args.push(value);
        }
        if join && args.len() == 1 {
            return Ok(args.pop().unwrap());
        }
        let ty = args[0].ty;
        if operation == PosixPathOperation::Realpath && ty != Type::Str {
            return Err(error(self.source, &call, "realpath requires a text path"));
        }
        let operation = if mixed {
            PosixPathOperation::MixedJoin { path_in_tail }
        } else {
            operation
        };
        let ty = match operation {
            PosixPathOperation::IsFile | PosixPathOperation::IsDir => Type::Bool,
            _ => ty,
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::PosixPath(operation), args),
        })
    }
}
