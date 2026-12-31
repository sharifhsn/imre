//! Typed iteration over a snapshot of a module's own namespace.
//!
//! Only a top-level snapshot whose loop discards every nonmatching
//! binding before it can be observed can use this representation. A live
//! dictionary view has different mutation and iteration semantics.
use super::*;

/// Recover the actual Python class independently of annotation coercions.
/// A literal expression here never installs a second binding or calls back
/// into Python. This also rules out writes hidden in an earlier initializer.
fn kind(value: &ast::Expr, known: &HashMap<&str, Type>) -> Option<Type> {
    use ast::{Expr as E, Number, Operator as Op, UnaryOp};
    match value {
        E::Name(name) => known.get(name.id.as_str()).copied(),
        E::NoneLiteral(_) => Some(Type::None),
        E::BooleanLiteral(_) => Some(Type::Bool),
        E::StringLiteral(_) => Some(Type::Str),
        E::BytesLiteral(_) => Some(Type::Bytes),
        E::NumberLiteral(n) => match n.value {
            Number::Int(_) => Some(Type::Int),
            Number::Float(_) => Some(Type::Float),
            _ => None,
        },
        E::UnaryOp(op) if matches!(op.op, UnaryOp::USub | UnaryOp::UAdd) => {
            let ty = kind(&op.operand, known)?;
            matches!(ty, Type::Int | Type::Float).then_some(ty)
        }
        E::BinOp(op)
            if matches!(
                op.op,
                Op::Add
                    | Op::Sub
                    | Op::Mult
                    | Op::FloorDiv
                    | Op::Mod
                    | Op::BitXor
                    | Op::BitOr
                    | Op::BitAnd
                    | Op::LShift
                    | Op::RShift
            ) && kind(&op.left, known) == Some(Type::Int)
                && kind(&op.right, known) == Some(Type::Int) =>
        {
            Some(Type::Int)
        }
        _ => None,
    }
}

/// A container display is disjoint from each supported exact class. Do
/// not accept calls, expansion, or assignment expressions in its children.
fn data(value: &ast::Expr, known: &HashMap<&str, Type>) -> bool {
    let literal = |expr: &ast::Expr| kind(expr, known).is_some();
    match value {
        ast::Expr::Dict(d) => d
            .items
            .iter()
            .all(|item| item.key.as_ref().is_some_and(literal) && literal(&item.value)),
        ast::Expr::List(l) => l.elts.iter().all(literal),
        ast::Expr::Set(s) => s.elts.iter().all(literal),
        ast::Expr::Tuple(t) => t.elts.iter().all(literal),
        _ => false,
    }
}

mod directory;

// Each consumer checks the names in its own module and lexical scope.
fn snapshot_calls(expression: &ast::Expr) -> Option<(&ast::Expr, &ast::Expr)> {
    let list = expression.as_call_expr()?;
    let [ast::Expr::Call(items)] = list.arguments.args.as_ref() else {
        return None;
    };
    let method = items.func.as_attribute_expr()?;
    let namespace = method.value.as_call_expr()?;
    (list.arguments.keywords.is_empty()
        && method.attr.as_str() == "items"
        && items.arguments.is_empty()
        && namespace.arguments.is_empty())
    .then_some((&list.func, &namespace.func))
}

impl Checker<'_> {
    fn snapshot_source(&self, expression: &ast::Expr) -> bool {
        snapshot_calls(expression).is_some_and(|(list, namespace)| {
            self.unshadowed_builtin(list, "list")
                && matches!(
                    self.builtin_name(namespace),
                    Some("globals" | "vars" | "locals")
                )
        })
    }

    /// Obtain the exact selected class, leaving the actual test and the
    /// body to normal checking. In particular bool entries never match int.
    fn selected_class(&self, loop_: &ast::StmtFor, value: &str) -> Option<Type> {
        let [ast::Stmt::If(guard), rest @ ..] = loop_.body.as_slice() else {
            return None;
        };
        if !guard.elif_else_clauses.is_empty() {
            return None;
        }
        let (left, op, right) = self.identity_test(&guard.test)?;
        match op {
            ast::CmpOp::Is if rest.is_empty() => {}
            ast::CmpOp::IsNot if matches!(guard.body.as_slice(), [ast::Stmt::Continue(_)]) => {}
            _ => return None,
        }
        let (call, target) = if let Some(call) = left.as_call_expr() {
            (call, right)
        } else {
            (right.as_call_expr()?, left)
        };
        if !self.unshadowed_builtin(&call.func, "type")
            || !call.arguments.keywords.is_empty()
            || !matches!(call.arguments.args.as_ref(), [ast::Expr::Name(n)] if n.id == value)
        {
            return None;
        }
        // The implicit loader and annotation bindings can contain strings
        // and None, but never exact instances of the four classes below.
        match self.builtin_name(target)? {
            "int" => Some(Type::Int),
            "bool" => Some(Type::Bool),
            "float" => Some(Type::Float),
            "bytes" => Some(Type::Bytes),
            _ => None,
        }
    }

    pub(super) fn namespace_iteration(
        &self,
        loop_: &ast::StmtFor,
    ) -> Result<Option<Iteration>, String> {
        if !self.module_scope || !self.snapshot_source(&loop_.iter) {
            return Ok(None);
        }
        let ast::Expr::Tuple(pair) = loop_.target.as_ref() else {
            return Ok(None);
        };
        let [ast::Expr::Name(key), ast::Expr::Name(value)] = pair.elts.as_slice() else {
            return Ok(None);
        };
        let Some(selected) = self.selected_class(loop_, value.id.as_str()) else {
            return Ok(None);
        };
        let module = &self.graph.modules[self.module];
        let suite = module.parsed.suite();
        let index = suite.partition_point(|stmt| stmt.start() < loop_.start());
        if suite
            .get(index)
            .is_none_or(|stmt| stmt.range() != loop_.range())
        {
            return Ok(None);
        }

        // The unmatched writes to the loop targets have to be dead. For
        // example, CPython can leave a final dictionary in the second
        // target even if the last *selected* binding held an integer.
        let targets = [key.id.as_str(), value.id.as_str()];
        let observes = |body: &[ast::Stmt]| {
            ast::helpers::any_over_body(body, |expr| {
                expr.as_name_expr()
                    .is_some_and(|n| targets.contains(&n.id.as_str()))
            })
        };
        if targets[0] == targets[1]
            || targets.iter().any(|&name| {
                name.starts_with("__")
                    || self.names.contains_key(name)
                    || module.bindings.contains_key(name)
                    || matches!(name, "type" | "int" | "float" | "bool" | "bytes")
            })
            || observes(&suite[index + 1..])
            || observes(&loop_.orelse)
        {
            return Ok(None);
        }

        let pair = self.types.tuple(vec![Type::Str, selected]);
        let mut known = HashMap::new();
        let mut seen = HashSet::new();
        let mut values = Vec::new();
        for (statement, stmt) in suite[..index].iter().enumerate() {
            match stmt {
                ast::Stmt::Expr(expr) if expr.value.is_string_literal_expr() => continue,
                ast::Stmt::Pass(_) => continue,
                ast::Stmt::Import(import)
                    if import.names.iter().all(|alias| {
                        let name = alias.asname.as_ref().unwrap_or(&alias.name).as_str();
                        matches!(module.bindings.get(name), Some(Binding::IntrinsicModule(_)))
                            && seen.insert(name)
                    }) =>
                {
                    continue;
                }
                ast::Stmt::ImportFrom(from)
                    if from.names.iter().all(|alias| {
                        let name = alias.asname.as_ref().unwrap_or(&alias.name).as_str();
                        // Only sealed, non-scalar declarations can be elided.
                        matches!(
                            module.bindings.get(name),
                            Some(Binding::Intrinsic(
                                Intrinsic::Final
                                    | Intrinsic::FutureAnnotations
                                    | Intrinsic::FutureFeature
                                    | Intrinsic::Optional
                                    | Intrinsic::Union
                                    | Intrinsic::Literal
                                    | Intrinsic::Callable
                                    | Intrinsic::Any
                                    | Intrinsic::ClassVar
                            ))
                        ) && seen.insert(name)
                    }) =>
                {
                    continue;
                }
                _ => {}
            }
            let Some(([ast::Expr::Name(target)], rhs)) = imre_ast::assignment_parts(stmt) else {
                return Ok(None);
            };
            let name = target.id.as_str();
            if name.starts_with("__") || !seen.insert(name) {
                return Ok(None);
            }
            let Some(actual) = kind(rhs, &known) else {
                if data(rhs, &known) {
                    continue;
                }
                return Ok(None);
            };
            known.insert(name, actual);
            if actual != selected {
                continue;
            }
            let id = DefinitionId {
                module: self.module,
                statement,
            };
            let item = if let Some(&slot) = self.names.get(name)
                && self.assigned.contains(&slot)
            {
                self.local(slot)
            } else if module.bindings.get(name) == Some(&Binding::Value(id))
                && !module.rebound_values.contains(&statement)
            {
                self.read_module_value(id, None, loop_.iter.as_ref())?
            } else {
                return Ok(None);
            };
            if item.ty != selected {
                return Ok(None);
            }
            values.push(Expr {
                ty: pair,
                kind: ExprKind::Tuple(vec![unpacking::string(name), item]),
            });
        }
        // Capture every selected binding in insertion order before the
        // first body effect. Distinct names can refer to the same value.
        Ok(Some(Iteration::Container {
            iterable: Expr {
                ty: self.types.list(pair),
                kind: ExprKind::List(values),
            },
            items: false,
        }))
    }
}
