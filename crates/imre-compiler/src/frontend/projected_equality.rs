//! Compare sorted, purely projected lists directly at cardinality zero or one.

use super::*;

struct Mapped<'a> {
    target: Option<&'a str>,
    mapper: ast::Expr<'a>,
    source: &'a str,
}

fn name(value: ast::Expr<'_>) -> Option<&str> {
    Some(value.as_name_expr()?.id())
}

fn arguments<'a>(
    value: ast::Expr<'a>,
    builtin: &str,
) -> Option<ast::NodeList<'a, ast::kind::Expr>> {
    let call = value.as_call_expr()?;
    (name(call.func()) == Some(builtin) && call.arguments().keywords().is_empty())
        .then_some(call.arguments().args())
}

fn mapped<'a>(checker: &Checker<'_>, statement: ast::Stmt<'a>) -> Option<Mapped<'a>> {
    let assign = statement.as_assign_stmt()?;
    let [target] = assign.targets().as_array()?;
    let mut projection = mapped_value(checker, assign.value())?;
    projection.target = Some(name(target)?);
    Some(projection)
}

fn mapped_value<'a>(checker: &Checker<'_>, value: ast::Expr<'a>) -> Option<Mapped<'a>> {
    if !checker.unshadowed_builtin(value.as_call_expr()?.func(), "sorted") {
        return None;
    }
    let [inner] = arguments(value, "sorted")?.as_array()?;
    let [mapper, source] = arguments(inner, "map")?.as_array()?;
    Some(Mapped {
        target: None,
        mapper,
        source: name(source)?,
    })
}

fn comparison(value: ast::Expr<'_>, left: &str, right: &str) -> Option<ast::CmpOp> {
    let compare = value.as_compare_expr()?;
    let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = compare.ops().as_array() else {
        return None;
    };
    matches!(compare.operands().as_array(), Some([l,r]) if
        (name(l) == Some(left) && name(r) == Some(right))
        || (name(l) == Some(right) && name(r) == Some(left)))
    .then_some(op)
}

fn return_bool(stmt: ast::Stmt<'_>) -> Option<bool> {
    let value = stmt.as_return_stmt()?.value()?;
    Some(value.as_boolean_literal_expr()?.value())
}

struct Answers {
    equal: bool,
    empty: bool,
    different_lengths: Option<bool>,
}

fn zipped_comparison(
    iter: ast::Expr<'_>,
    target: ast::Expr<'_>,
    predicate: ast::Expr<'_>,
    left: &str,
    right: &str,
) -> Option<ast::CmpOp> {
    let [a, b] = arguments(iter, "zip")?.as_array()?;
    let [x, y] = target.as_tuple_expr()?.elts().as_array()?;
    let (x, y) = (name(x)?, name(y)?);
    if name(a)? != left || name(b)? != right || x == y {
        return None;
    }
    comparison(predicate, x, y)
}

/// The result is terminal, so neither sorted list nor either zip target escapes.
/// Other lengths retain the complete reduction, including zip truncation.
fn tail<'a>(
    checker: &Checker<'_>,
    stmts: ast::Suite<'a>,
) -> Option<(usize, Mapped<'a>, Mapped<'a>, Answers)> {
    if let Some((_, (ast::StmtKind::Return(ret),))) = stmts
        .split_last_chunk()
        .map(|(tail, [node0])| (tail, (node0.classify(),)))
        && let Some(compare) = ret.value()?.as_compare_expr()
        && let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = compare.ops().as_array()
        && let Some([left, right]) = compare.operands().as_array()
        && let (Some(a), Some(b)) = (mapped_value(checker, left), mapped_value(checker, right))
    {
        let equal = op == ast::CmpOp::Eq;
        return Some((
            stmts.len() - 1,
            a,
            b,
            Answers {
                equal,
                empty: equal,
                different_lengths: Some(!equal),
            },
        ));
    }
    if let Some((_, (a, b, ast::StmtKind::Return(ret)))) = stmts
        .split_last_chunk()
        .map(|(tail, [node0, node1, node2])| (tail, (node0, node1, node2.classify())))
        && let (Some(a), Some(b), Some(value)) =
            (mapped(checker, a), mapped(checker, b), ret.value())
        && let Some(call) = value.as_call_expr()
        && let Some(reducer @ ("any" | "all")) = name(call.func())
        && checker.unshadowed_builtin(call.func(), reducer)
        && call.arguments().keywords().is_empty()
        && let Some([ast::ExprKind::Generator(generator)]) = call
            .arguments()
            .args()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        && let Some([clause]) = generator.generators().as_array()
        && !clause.is_async()
        && clause.ifs().is_empty()
        && let Some(op) = zipped_comparison(
            clause.iter(),
            clause.target(),
            generator.elt(),
            a.target?,
            b.target?,
        )
    {
        return Some((
            stmts.len() - 3,
            a,
            b,
            Answers {
                equal: op == ast::CmpOp::Eq,
                empty: reducer == "all",
                different_lengths: None,
            },
        ));
    }
    let Some((_, (a, b, ast::StmtKind::For(loop_), result))) =
        stmts
            .split_last_chunk()
            .map(|(tail, [node0, node1, node2, node3])| {
                (tail, (node0, node1, node2.classify(), node3))
            })
    else {
        return None;
    };
    let (a, b) = (mapped(checker, a)?, mapped(checker, b)?);
    let Some([ast::StmtKind::If(test)]) = loop_
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let [found] = test.body().as_array()?;
    if loop_.is_async() || !loop_.orelse().is_empty() || !test.elif_else_clauses().is_empty() {
        return None;
    }
    let op = zipped_comparison(
        loop_.iter(),
        loop_.target(),
        test.test(),
        a.target?,
        b.target?,
    )?;
    let (hit, empty) = (return_bool(found)?, return_bool(result)?);
    (hit != empty).then_some((
        stmts.len() - 4,
        a,
        b,
        Answers {
            equal: if op == ast::CmpOp::Eq { hit } else { empty },
            empty,
            different_lengths: None,
        },
    ))
}
struct Input {
    mapper: usize,
    list: Expr,
    item: Type,
    // Each path ends in a scalar, in Python tuple field order.
    fields: Vec<(Type, Vec<(usize, Type)>)>,
    result: Type,
}

impl Checker<'_> {
    /// Validates the complete ordinary implementation even when a fast exit
    /// applies. Earlier statements (including any length checks) still run first.
    pub(super) fn lower_function_suite(
        &mut self,
        definition: ast::StmtFunctionDef<'_>,
        stmts: ast::Suite<'_>,
        mut output: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        self.collect_local_definitions(stmts)?;
        if self.graph.plain_native || self.returns != Type::Bool {
            return self.lower_suite(stmts, output, Suite::Function(definition));
        }
        let Some((at, a, b, answers)) = tail(self, stmts) else {
            return self.lower_suite(stmts, output, Suite::Function(definition));
        };
        let prefix_falls = self.lower_block(stmts.slice(..at), output.as_deref_mut())?;
        let reachable = self.reachable;
        self.reachable &= prefix_falls;
        if let Some(body) = output.as_deref_mut()
            && (a.target.is_none() || a.target != b.target)
            && a.target.is_none_or(|name| !self.names.contains_key(name))
            && b.target.is_none_or(|name| !self.names.contains_key(name))
            && let (Some(a), Some(b)) = (self.projected_input(a), self.projected_input(b))
            && a.result == b.result
            && a.fields.len() == b.fields.len()
        {
            // Reading the scalar fields directly also skips the two Python mapper calls.
            let untracked = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::CanElideMapperFrames([a.mapper, b.mapper]),
                    Vec::new(),
                ),
            };
            body.push(Statement::If(
                untracked,
                self.short_projected_comparison(a, b, answers),
                Vec::new(),
            ));
        }
        let suffix_falls = self.lower_block(stmts.slice(at..), output)?;
        self.reachable = reachable;
        Ok(prefix_falls && suffix_falls)
    }

    fn projected_input(&self, mapped: Mapped<'_>) -> Option<Input> {
        let &list = self.names.get(mapped.source)?;
        if !self.assigned.contains(&list) {
            return None;
        }
        let list = self.local(list);
        let item = self.types.element(list.ty)?;
        if self.local_cached_value(mapped.mapper).is_some() {
            return None;
        }
        let (signature, def) = if let Some(local) = self.local_function_binding(mapped.mapper) {
            let function = local.target(self.source, &mapped.mapper).ok()?;
            (&function.signature, function.definition.node())
        } else {
            let Binding::Definition(id) = self.resolve(mapped.mapper)? else {
                return None;
            };
            (
                self.functions.get(&id)?,
                self.graph.modules[id.module]
                    .parsed
                    .syntax()
                    .body()
                    .at(id.statement)
                    .as_function_def_stmt()?,
            )
        };
        let [param] = signature.params.as_slice() else {
            return None;
        };
        let Some([ast::StmtKind::Return(ret)]) = def
            .body()
            .as_array()
            .map(|nodes| nodes.map(|n| n.classify()))
        else {
            return None;
        };
        if param.ty != item {
            return None;
        }
        let expression = ret.value()?;
        let values = imre_ast::ExpressionSequence::subscript(expression);
        let mut fields = Vec::new();
        for value in values.iter() {
            let mut chain = Vec::new();
            let text = arguments(value, "str");
            let mut current = match text {
                Some(items0) if let Some([arg]) = items0.as_array() => arg,
                Some(_) => return None,
                None => value,
            };
            while let ast::ExprKind::Attribute(attr) = current.classify() {
                chain.push(attr.attr().as_str());
                current = attr.value();
            }
            if name(current) != Some(param.name.as_str()) {
                return None;
            }
            let mut ty = item;
            let mut path = Vec::new();
            for attr in chain.into_iter().rev() {
                let Type::Class(id) = ty else { return None };
                let index = self.classes.declarations.definitions[id]
                    .fields
                    .iter()
                    .position(|f| f.name == attr)?;
                ty = self.classes.fields[id][index];
                path.push((index, ty));
            }
            // Exclude projections with callbacks, nullable access, coercions,
            // floats (boxed NaN identity), or structural comparisons.
            if text.is_some() {
                if !matches!(ty, Type::Path | Type::Str) {
                    return None;
                }
                ty = Type::Str;
            } else if !self.types.ordered_key(ty) || matches!(ty, Type::Tuple(_)) {
                return None;
            }
            fields.push((ty, path));
        }
        let field_types = fields.iter().map(|(ty, _)| *ty).collect::<Vec<_>>();
        let result = signature.returns;
        let compatible = match expression.classify() {
            ast::ExprKind::Tuple(_) => self.types.fields(result).as_ref() == Some(&field_types),
            _ => field_types == [result],
        };
        (compatible && !fields.is_empty()).then_some(Input {
            mapper: signature.id,
            list,
            item,
            fields,
            result,
        })
    }

    fn short_projected_comparison(
        &mut self,
        a: Input,
        b: Input,
        answers: Answers,
    ) -> Vec<Statement> {
        let length = |list: &Expr| pipelines::collection_length(list.clone());
        let mut branches = Vec::new();
        if let Some(result) = answers.different_lengths {
            branches.push(Statement::If(
                pipelines::compare(Compare::NotEqual, length(&a.list), length(&b.list)),
                vec![Statement::Return(Expr::boolean(result))],
                vec![],
            ));
        }
        let both_len = |n| {
            let checks = [&a, &b]
                .into_iter()
                .map(|v| {
                    let len = length(&v.list);
                    pipelines::compare(Compare::Equal, len, Expr::integer(n))
                })
                .collect();
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Boolean(true, checks),
            }
        };
        let both_one = both_len(1);
        let both_empty = both_len(0);
        let mut setup = Vec::new();
        let mut clear = Vec::new();
        let mut project = |input: Input| {
            let root = self.hidden(input.item);
            let item = pipelines::indexed_item(input.list, Expr::integer(0), input.item, false);
            setup.push(Statement::Assign(root, item));
            clear.push(root);
            input
                .fields
                .into_iter()
                .map(|(_, path)| {
                    path.into_iter()
                        .fold(self.local(root), |expr, (i, ty)| Expr {
                            ty,
                            kind: ExprKind::Field(Box::new(expr), i),
                        })
                })
                .collect::<Vec<_>>()
        };
        let left = project(a);
        let right = project(b);
        let equal = left
            .into_iter()
            .zip(right)
            .map(|(l, r)| {
                // Native POSIX paths compare by the exact text returned by str().
                // Only materialize a projection when the opposite leaf is a str.
                let text = |v: Expr| {
                    if v.ty == Type::Path {
                        paths::operation(ir::PathOperation::Text, Type::Str, vec![v])
                    } else {
                        v
                    }
                };
                if l.ty == r.ty {
                    pipelines::compare(Compare::Equal, l, r)
                } else {
                    pipelines::compare(Compare::Equal, text(l), text(r))
                }
            })
            .collect();
        let mut value = Expr {
            ty: Type::Bool,
            kind: ExprKind::Scope {
                body: setup,
                clear,
                value: Box::new(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Boolean(true, equal),
                }),
            },
        };
        if !answers.equal {
            value = Expr::not(value);
        }
        branches.extend([
            Statement::If(both_one, vec![Statement::Return(value)], vec![]),
            Statement::If(
                both_empty,
                vec![Statement::Return(Expr::boolean(answers.empty))],
                vec![],
            ),
        ]);
        branches
    }
}
