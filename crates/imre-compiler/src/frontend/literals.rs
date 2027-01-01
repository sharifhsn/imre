use super::*;
use std::result::Result;

/// A literal in a constructor or method can establish the type of an
/// instance field, never its presence. Do not evaluate global initializers
/// or follow aliases. Every actual store still goes through coercion.
pub(super) fn scalar_hint(
    graph: &SourceGraph,
    module: usize,
    value: ast::Expr<'_>,
) -> Option<Type> {
    let value = if value.is_name_expr() {
        let (def, index) = match graph.resolve(module, value)? {
            Binding::Value(def) => (def, None),
            Binding::MemberValue(def, member) => (def, Some(member)),
            _ => return None,
        };
        let source = &graph.modules[def.module];
        if source.rebound_values.contains(&def.statement) {
            return None;
        }
        let store = &source.parsed.syntax().body().at(def.statement);
        if let Some(index) = index {
            crate::modules::literal_members(*store)?.1.get(index)?
        } else {
            let ast::StmtKind::Assign(assign) = store.classify() else {
                return None;
            };
            if !matches!(
                assign
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())),
                Some([ast::ExprKind::Name(_)])
            ) {
                return None;
            }
            assign.value()
        }
    } else {
        value
    };
    match value.classify() {
        ast::ExprKind::BooleanLiteral(_) => Some(Type::Bool),
        ast::ExprKind::StringLiteral(_) => Some(Type::Str),
        ast::ExprKind::BytesLiteral(_) => Some(Type::Bytes),
        ast::ExprKind::NumberLiteral(n) => match n.value() {
            ast::Number::Int(_) => Some(Type::Int),
            ast::Number::Float(_) => Some(Type::Float),
            _ => None,
        },
        _ => signed_number(value, |ty| matches!(ty, Type::Int | Type::Float))
            .map(|expression| expression.ty),
    }
}

/// A direct unpack of a small literal table can project its columns by
/// index. No row or container escapes and none of its entries can raise,
/// call user code, or read a variable changed by an earlier iteration.
pub(super) struct IntegerRows {
    row_type: Type,
    rows: Vec<Vec<i64>>,
}

impl IntegerRows {
    pub(super) fn from_input(target: ast::Expr<'_>, input: &Iteration) -> Option<Self> {
        let Iteration::Container {
            iterable,
            items: false,
        } = input
        else {
            return None;
        };
        let (ExprKind::List(rows) | ExprKind::Tuple(rows)) = &iterable.kind else {
            return None;
        };
        let fields = pattern_elements(target)?;
        if !(1..=8).contains(&rows.len())
            || !(1..=4).contains(&fields.len())
            || !fields.iter().all(ast::Expr::is_name_expr)
        {
            return None;
        }
        let row_type = rows[0].ty;
        if !matches!(row_type, Type::Tuple(_)) {
            return None;
        }
        let rows = rows
            .iter()
            .map(|row| {
                let ExprKind::Tuple(values) = &row.kind else {
                    return None;
                };
                if row.ty != row_type || fields.len() != values.len() {
                    return None;
                }
                values
                    .iter()
                    .map(|entry| {
                        if entry.ty != Type::Int {
                            return None;
                        }
                        entry.tagged_integer_literal()
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { row_type, rows })
    }

    fn projection(&self, index: usize) -> Expr {
        let (last, prefix) = self.rows.split_last().unwrap();
        let items = last
            .iter()
            .enumerate()
            .map(|(column, &fallback)| {
                let mut selected = Expr::integer(fallback);
                for (i, row) in prefix.iter().enumerate().rev() {
                    selected = Expr {
                        ty: Type::Int,
                        kind: ExprKind::Conditional(
                            Box::new(pipelines::compare(
                                Compare::Equal,
                                Expr::local(index, Type::Int),
                                Expr::integer(i),
                            )),
                            Box::new(Expr::integer(row[column])),
                            Box::new(selected),
                        ),
                    };
                }
                selected
            })
            .collect();
        Expr {
            ty: self.row_type,
            kind: ExprKind::Tuple(items),
        }
    }
}

impl Checker<'_> {
    pub(super) fn integer_row_loop(
        &mut self,
        loop_: ast::StmtFor<'_>,
        rows: IntegerRows,
        emit: bool,
    ) -> super::Result<statements::Block> {
        let index = self.hidden(Type::Int);
        let before = self.assigned.clone();
        let mut facts = self.narrowed.clone();
        let mut body = Vec::new();
        // Use the ordinary parallel assignment for target writes, including
        // duplicate targets, instead of declaring or updating names here.
        unpacking::bind_input(
            self,
            loop_.target(),
            rows.projection(index),
            None,
            &mut body,
        )?;
        assignments::forget_binding_writes(&mut facts, &body);
        self.loop_breaks.push(None);
        let emit = emit && !self.discarded_function_body();
        let depth = self.regex_guards.len();
        self.lower_block(loop_.body(), emit.then_some(&mut body))?;
        self.regex_guards.truncate(depth);
        let breaks = self.loop_breaks.pop().unwrap();
        self.assigned.after_iteration(before);
        self.narrowed = facts;
        let (orelse, falls) = self.loop_else(loop_.orelse(), breaks, true)?;
        if !emit || self.discarded_function_body() {
            return Ok((Vec::new(), falls));
        }
        let cursor = self.hidden(Type::Int);
        let stop = self.hidden(Type::Int);
        let step = self.hidden(Type::Int);
        let output = pipelines::scoped_loop(
            Vec::new(),
            vec![index, cursor, stop, step],
            orelse,
            |orelse| Statement::For {
                target: index,
                cursor,
                stop,
                step,
                args: vec![Expr::integer(rows.rows.len())],
                body,
                orelse,
            },
        );
        Ok((output, falls))
    }
}

pub(super) fn unsigned_scalar(
    expression: ast::Expr<'_>,
    source: &str,
) -> Result<Option<Expr>, String> {
    let Some(literal) = expression.as_literal_expr() else {
        return Ok(None);
    };
    if let ast::LiteralExpression::StringLiteral(string) = literal {
        check_string(string, source)?;
    }
    let Some(kind) = scalar(literal) else {
        return Ok(None);
    };
    Ok(kind.scalar_literal_type().map(|ty| Expr { ty, kind }))
}

pub(super) fn scalar(literal: ast::LiteralExpression<'_>) -> Option<ExprKind> {
    use ast::LiteralExpression as Literal;
    Some(match literal {
        Literal::NumberLiteral(number) => number_literal(&number.value(), false)?,
        Literal::BooleanLiteral(value) => ExprKind::Bool(value.value()),
        Literal::StringLiteral(value) => {
            ExprKind::Str(value.value().iter().map(|part| part.as_str()).collect())
        }
        Literal::BytesLiteral(value) => ExprKind::Bytes(value.value().bytes().collect()),
        Literal::NoneLiteral(_) => ExprKind::None,
        Literal::EllipsisLiteral(_) => return None,
    })
}

fn number_literal(number: &ast::Number, minus: bool) -> Option<ExprKind> {
    Some(match number {
        ast::Number::Int(n) => {
            let mut text = n.to_string();
            if minus && text != "0" {
                text.insert(0, '-');
            }
            ExprKind::Int(text)
        }
        ast::Number::Float(n) => ExprKind::Float(if minus { -*n } else { *n }),
        ast::Number::Complex { .. } => return None,
    })
}

/// A literal sign cannot dispatch to a Python override.
pub(super) fn signed_number(
    node: ast::Expr<'_>,
    accepts: impl FnOnce(Type) -> bool,
) -> Option<Expr> {
    let unary = node.as_unary_op_expr()?;
    if !matches!(unary.op(), ast::UnaryOp::UAdd | ast::UnaryOp::USub) {
        return None;
    }
    let literal = unary.operand().as_number_literal_expr()?;
    let ty = match literal.value() {
        ast::Number::Int(_) => Type::Int,
        ast::Number::Float(_) => Type::Float,
        ast::Number::Complex { .. } => Type::Unrepresented,
    };
    if !accepts(ty) {
        return None;
    }
    Some(Expr {
        ty,
        kind: number_literal(&literal.value(), unary.op() == ast::UnaryOp::USub)?,
    })
}

/// Use the parser's canonical integer magnitude. A leading minus is
/// syntax rather than a second domain value for zero. No machine-width
/// conversion is involved, even for constants outside the tagged range.
pub(crate) fn integer_text(expression: ast::Expr<'_>) -> Option<String> {
    let (number, negative) = match expression.classify() {
        ast::ExprKind::NumberLiteral(n) => (n, false),
        ast::ExprKind::UnaryOp(unary)
            if matches!(unary.op(), ast::UnaryOp::USub | ast::UnaryOp::UAdd) =>
        {
            (
                unary.operand().as_number_literal_expr()?,
                unary.op() == ast::UnaryOp::USub,
            )
        }
        _ => return None,
    };
    let ast::Number::Int(_) = &number.value() else {
        return None;
    };
    let ExprKind::Int(text) = number_literal(&number.value(), negative)? else {
        return None;
    };
    Some(text)
}

pub(super) fn annotation(
    slice: ast::Expr<'_>,
    types: &Types,
    source: &str,
) -> Result<Type, String> {
    let arguments = imre_ast::ExpressionSequence::subscript(slice);
    if arguments.is_empty() {
        return Err(diagnostic_message(
            source,
            &slice,
            "Literal requires at least one constant",
        ));
    }
    // bool is a distinct literal domain even though False == 0 in
    // Python. A domain containing both singletons is simply bool.
    // Literal[X, None] has exactly the same domain as Literal[X] | None.
    // Keep the literal payload so wrong constants still fail validation.
    let values = arguments.iter().filter(|e| !e.is_none_literal_expr());
    let Some(first) = values.clone().next() else {
        return Ok(Type::None);
    };
    let nullable = arguments.iter().any(ast::Expr::is_none_literal_expr);
    let result = |ty| if nullable { types.optional(ty) } else { ty };
    if let ast::ExprKind::BooleanLiteral(first) = first.classify()
        && values
            .clone()
            .all(|e| matches!(e.classify(), ast::ExprKind::BooleanLiteral(_)))
    {
        return Ok(result(
            if values
                .clone()
                .all(|e| matches!(e.classify(), ast::ExprKind::BooleanLiteral(b) if b.value() == first.value()))
            {
                Type::BoolLiteral(first.value())
            } else {
                Type::Bool
            },
        ));
    }
    if let Some(integers) = values.clone().map(integer_text).collect::<Option<Vec<_>>>() {
        return Ok(result(types.integer_literal(integers)));
    }
    let mut strings = Vec::with_capacity(arguments.len());
    for argument in values {
        let ast::ExprKind::StringLiteral(string) = argument.classify() else {
            return Err(diagnostic_message(
                source,
                &argument,
                "Literal requires fixed string values or fixed integer values",
            ));
        };
        check_string(string, source)?;
        strings.push(string.value().to_string());
    }
    Ok(result(types.string_literal(strings)))
}

/// A literal may flow to a wider declared domain only when every possible
/// value is accepted. Unconstrained strings and integers need a proof.
pub(super) fn accepts(types: &Types, expected: Type, value: &Expr) -> bool {
    if let Type::BoolLiteral(required) = expected {
        return value.ty == expected || matches!(&value.kind, ExprKind::Bool(b) if *b == required);
    }
    if let Some(choices) = types.literal_integers(expected) {
        match &value.kind {
            ExprKind::Int(text) => return choices.binary_search(text).is_ok(),
            ExprKind::Unary(op @ (ast::UnaryOp::USub | ast::UnaryOp::UAdd), inner) => {
                if let ExprKind::Int(text) = &inner.kind {
                    let signed = if text == "0" || *op == ast::UnaryOp::UAdd {
                        text.clone()
                    } else {
                        format!("-{text}")
                    };
                    return choices.binary_search(&signed).is_ok();
                }
            }
            _ => {}
        }
    }
    if let ExprKind::Str(text) = &value.kind
        && let Some(choices) = types.literal_strings(expected)
    {
        return choices.binary_search(text).is_ok();
    }
    domain_fits(types, value.ty, expected)
}

pub(super) fn domain_fits(types: &Types, actual: Type, expected: Type) -> bool {
    if matches!(actual, Type::BoolLiteral(_)) {
        return expected == Type::Bool || expected == actual;
    }
    if let Some(integers) = types.literal_integers(actual) {
        return expected == Type::Int
            || types.literal_integers(expected).is_some_and(|choices| {
                integers
                    .iter()
                    .all(|value| choices.binary_search(value).is_ok())
            });
    }
    let Some(actual) = types.literal_strings(actual) else {
        return false;
    };
    expected == Type::Str
        || types.literal_strings(expected).is_some_and(|choices| {
            actual
                .iter()
                .all(|text| choices.binary_search(text).is_ok())
        })
}

/// Select a singleton member only from an actual boolean constant.
/// The runtime uses the ordinary bool union encoding in either case.
pub(super) fn bool_member(types: &Types, expected: Type, value: &Expr) -> Option<Type> {
    let ExprKind::Bool(b) = &value.kind else {
        return None;
    };
    let literal = Type::BoolLiteral(*b);
    types
        .members(expected)?
        .contains(&literal)
        .then_some(literal)
}

pub(super) fn view(value: Expr, ty: Type) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::LiteralView, vec![value]),
    }
}

impl Checker<'_> {
    /// Bound compile-time work on literal input. Splitting on CR and LF
    /// separately and retaining the trailing field can only add an empty
    /// string to this domain. The real iteration, including CRLF handling,
    /// always runs. Nothing here implies a specific number of iterations.
    pub(super) fn line_domain(&self, input: &Iteration) -> Option<Type> {
        let Iteration::Container {
            iterable:
                Expr {
                    kind: ExprKind::Builtin(Builtin::SplitLines, args),
                    ..
                },
            items: false,
        } = input
        else {
            return None;
        };
        let [text] = args.as_slice() else { return None };
        let contents = self.globals.string_constant(self.types, text).or_else(|| {
            let ValueSource::LiteralStrings(domain) = self.value_source(text)? else {
                return None;
            };
            let values = self.types.literal_strings(domain)?;
            let [literal] = &*values else { return None };
            Some(literal.clone())
        })?;
        if contents.len() > 65536 {
            return None;
        }
        let lines: Vec<_> = contents
            .split(|c: char| imre_ast::strings::is_line_boundary(c as u32))
            .take(129)
            .map(str::to_owned)
            .collect();
        (lines.len() <= 128).then(|| self.types.string_literal(lines))
    }

    /// Fixed unpacking stores its targets only after both arity checks.
    /// A line with the wrong width can still raise, but cannot contribute
    /// a value to any target on the successful path.
    pub(super) fn split_domains(&self, value: &Expr, width: usize) -> Option<Vec<Type>> {
        let ExprKind::Builtin(Builtin::Split, args) = &value.kind else {
            return None;
        };
        let [text] = args.as_slice() else { return None };
        if !(1..=16).contains(&width) {
            return None;
        }
        let ValueSource::LiteralStrings(domain) = self.value_source(text)? else {
            return None;
        };
        let mut columns = vec![Vec::new(); width];
        for line in self.types.literal_strings(domain)?.iter() {
            let words: Vec<_> = line
                .split(imre_ast::strings::python_whitespace)
                .filter(|word| !word.is_empty())
                .take(width + 1)
                .collect();
            if words.len() == width {
                for (column, word) in columns.iter_mut().zip(words) {
                    column.push(word.to_owned());
                }
            }
        }
        if columns[0].is_empty() {
            return None;
        }
        Some(
            columns
                .into_iter()
                .map(|values| self.types.string_literal(values))
                .collect(),
        )
    }

    /// Equality with a constant proves the value of an exact scalar local.
    /// Field reads and comparisons with other expressions can observe mutation.
    pub(super) fn apply_literal_fact(&mut self, test: ast::Expr<'_>, truth: bool) {
        let ast::ExprKind::Compare(compare) = test.classify() else {
            return;
        };
        if !matches!(
            (compare.ops().as_array(), truth),
            (Some([ast::CmpOp::Eq]), true) | (Some([ast::CmpOp::NotEq]), false)
        ) {
            return;
        }
        if let Some([left, right]) = compare.operands().as_array() {
            for (name, constant) in [(left, right), (right, left)] {
                if let Some(name) = name.as_name_expr()
                    && let Some(&slot) = self.names.get(name.id())
                    && matches!(self.locals[slot], Type::Int | Type::IntLiteral(_))
                    && let Some(text) = integer_text(constant)
                {
                    self.narrowed
                        .insert_mut(slot, self.types.integer_literal(vec![text]));
                    return;
                }
            }
        }
        let (name, text) = match imre_ast::expr_pair(compare.operands()) {
            Some(
                [
                    ast::ExprKind::Attribute(attr),
                    ast::ExprKind::StringLiteral(text),
                ],
            )
            | Some(
                [
                    ast::ExprKind::StringLiteral(text),
                    ast::ExprKind::Attribute(attr),
                ],
            ) => {
                self.narrow_command(attr, text.value().to_str());
                return;
            }
            Some(
                [
                    ast::ExprKind::Name(name),
                    ast::ExprKind::StringLiteral(text),
                ],
            )
            | Some(
                [
                    ast::ExprKind::StringLiteral(text),
                    ast::ExprKind::Name(name),
                ],
            ) => (name, text),
            _ => return,
        };
        if let Some(&slot) = self.names.get(name.id())
            && matches!(self.locals[slot], Type::Str | Type::StrLiteral(_))
        {
            let ty = self.types.string_literal(vec![text.value().to_string()]);
            self.narrowed.insert_mut(slot, ty);
        }
    }
}
