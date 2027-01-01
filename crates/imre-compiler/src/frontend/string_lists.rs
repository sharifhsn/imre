//! Bulk operations whose exact string elements cannot invoke user callbacks.

use imre_ast::comprehension::{Output, Plan};

use super::*;

fn same_name(expr: ast::Expr<'_>, name: &str) -> bool {
    matches!(expr.classify(), ast::ExprKind::Name(variable) if variable.id() == name)
}

fn membership_keys<'a>(test: ast::Expr<'a>, name: &str) -> Option<ast::Expr<'a>> {
    let test = test.as_compare_expr()?;
    let Some((item, keys @ ast::ExprKind::Name(_))) = test
        .operands()
        .as_array()
        .map(|[node0, node1]| (node0, node1.classify()))
    else {
        return None;
    };
    (test.ops().as_array() == Some([ast::CmpOp::In])
        && same_name(item, name)
        && !same_name(keys.view(), name))
    .then_some(keys.view())
}

/// The number of leading Unicode code points skipped by `item[n:]`.
fn suffix(expr: ast::Expr<'_>, name: &str) -> Option<u32> {
    if same_name(expr, name) {
        return Some(0);
    }
    let ast::ExprKind::Subscript(index) = expr.classify() else {
        return None;
    };
    let ast::ExprKind::Slice(slice) = index.slice().classify() else {
        return None;
    };
    if !same_name(index.value(), name) || slice.step().is_some() || slice.upper().is_some() {
        return None;
    }
    let ast::ExprKind::NumberLiteral(number) = (slice.lower()?).classify() else {
        return None;
    };
    let ast::Number::Int(n) = &number.value() else {
        return None;
    };
    n.to_string().parse().ok()
}

fn prefix_argument<'a>(expr: ast::Expr<'a>, name: &str) -> Option<ast::Expr<'a>> {
    let ast::ExprKind::Call(call) = expr.classify() else {
        return None;
    };
    let ast::ExprKind::Attribute(method) = call.func().classify() else {
        return None;
    };
    let [arg] = call.arguments().args().as_array()?;
    (method.attr().as_str() == "startswith"
        && same_name(method.value(), name)
        && call.arguments().keywords().is_empty())
    .then_some(arg)
}

/// Both bulk filters implement exactly one synchronous pull guarded by one
/// predicate. Inspect the executable plan before replacing that loop.
fn filtered_item<'a>(plan: &Plan<'a>) -> Option<(&'a str, ast::Expr<'a>)> {
    let [clause] = plan.clauses.as_array()?;
    match (clause.target().classify(), clause.ifs(), clause.is_async()) {
        (ast::ExprKind::Name(target), items0, false) if let Some([test]) = items0.as_array() => {
            Some((target.id(), test))
        }
        _ => None,
    }
}

impl Checker<'_> {
    /// A validated list comprehension over an exact string's split words can
    /// probe a string set without allocating a list or owning each word.
    pub(super) fn join_set_words(
        &mut self,
        separator: &Expr,
        comp: ast::ExprListComp<'_>,
    ) -> Option<Expr> {
        fn method(expr: ast::Expr<'_>) -> Option<(&str, ast::Expr<'_>)> {
            let call = expr.as_call_expr()?;
            let method = call.func().as_attribute_expr()?;
            (call.arguments().args().is_empty() && call.arguments().keywords().is_empty())
                .then_some((method.attr().as_str(), method.value()))
        }
        let [clause] = comp.generators().as_array()?;
        let name = clause.target().as_name_expr()?.id();
        let ("split", mut text) = method(clause.iter())? else {
            return None;
        };
        // Default split already discards boundary whitespace.
        if let Some(("strip" | "lstrip" | "rstrip", input)) = method(text) {
            text = input;
        }
        if clause.is_async() || !text.is_name_expr() {
            return None;
        }
        let (test, replacement) = match (comp.elt().classify(), clause.ifs()) {
            (word, items0)
                if let Some([test]) = items0.as_array()
                    && same_name(word.view(), name) =>
            {
                (test, None)
            }
            (ast::ExprKind::If(choice), items0)
                if let Some([]) = items0.as_array()
                    && same_name(choice.body(), name)
                    && choice.orelse().is_string_literal_expr() =>
            {
                (choice.test(), Some(choice.orelse()))
            }
            _ => return None,
        };
        let keys = membership_keys(test, name)?;
        let text = self.expr(text).ok()?;
        let keys = self.expr(keys).ok()?;
        // An empty split never reads the keys. Hoist only a bound local with
        // no observable lookup, conversion, or unbound-variable check.
        if text.ty != Type::Str
            || !matches!(keys.kind, ExprKind::Local(_))
            || self.types.set_element(keys.ty) != Some(Type::Str)
        {
            return None;
        }
        let mut args = vec![separator.clone(), text, keys];
        if let Some(replacement) = replacement {
            args.push(self.expr(replacement).ok()?);
        }
        Some(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::JoinSetWords, args),
        })
    }

    /// In UTF-8, only the corresponding single-byte character can contain an
    /// ASCII byte. Thus `sum(c in "..." for c in text)` can scan bytes when
    /// the literal is ASCII, even if the input contains other code points.
    pub(super) fn ascii_character_sum(
        &mut self,
        generator: ast::ExprGenerator<'_>,
    ) -> Result<Option<Expr>, String> {
        let plan = Plan::generator(generator);
        if let Some([clause]) = plan.clauses.as_array()
            && !clause.is_async()
            && clause.ifs().is_empty()
            && let ast::ExprKind::Name(target) = clause.target().classify()
            && let ast::ExprKind::Compare(test) = plan.output.value().classify()
            && test.ops().as_array() == Some([ast::CmpOp::In])
            && let Some((item, ast::ExprKind::StringLiteral(keys))) = test
                .operands()
                .as_array()
                .map(|[node0, node1]| (node0, node1.classify()))
            && same_name(item, target.id())
            && keys.value().to_str().is_ascii()
            && let ast::ExprKind::Name(source) = plan.outer.classify()
            && let Some(&slot) = self.names.get(source.id())
            && self.locals[slot] == Type::Str
        {
            let text = self.expr(plan.outer)?;
            self.expect(Type::Str, text.ty, &plan.outer)?;
            return Ok(Some(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(
                    Builtin::CountAscii(keys.value().to_str().to_owned()),
                    vec![text],
                ),
            }));
        }
        Ok(None)
    }

    /// Recognize `{c for c in text if c in keys}`, optionally including `ord(c) < n`.
    pub(super) fn character_set_filter(
        &mut self,
        plan: &Plan<'_>,
        expected: Option<Type>,
        text: &mut Expr,
    ) -> Result<Option<Expr>, String> {
        let Some((name, condition)) = filtered_item(plan) else {
            return Ok(None);
        };
        let ty = self.types.set(Type::Str);
        if !same_name(plan.output.value(), name)
            || expected.is_some_and(|t| t != ty)
            || text.ty != Type::Str
        {
            return Ok(None);
        }
        let Some((keys, below)) = self.character_filter_operands(condition, name) else {
            return Ok(None);
        };
        let keys = self.expr(keys)?;
        if !matches!(keys.ty, Type::Set(_) | Type::FrozenStrings)
            || self.types.readable_set_element(keys.ty) != Some(Type::Str)
        {
            return Ok(None);
        }
        let text = std::mem::replace(text, Expr::none());
        let source = self.hidden(Type::Str);
        let selected = Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::FilterCharacterSet(crate::ir::CharacterFilter {
                    below,
                    ascii_keys: None,
                }),
                vec![self.local(source), keys],
            ),
        };
        // An empty input never evaluates the membership operand.
        let nonempty = self.truth_value(self.local(source));
        Ok(Some(Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(source, text)],
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Conditional(
                        Box::new(nonempty),
                        Box::new(selected),
                        Box::new(Expr {
                            ty,
                            kind: ExprKind::Set {
                                element: Type::Str,
                                values: Vec::new(),
                            },
                        }),
                    ),
                }),
                clear: vec![source],
            },
        }))
    }

    /// The set expression must be invariant for this iteration target. An
    /// optional second operand may only call the unshadowed builtin `ord`.
    fn character_filter_operands<'a>(
        &self,
        condition: ast::Expr<'a>,
        name: &str,
    ) -> Option<(ast::Expr<'a>, u32)> {
        let (membership, below) = if let ast::ExprKind::BoolOp(or) = condition.classify() {
            let Some((membership, ast::ExprKind::Compare(bound))) = or
                .values()
                .as_array()
                .map(|[node0, node1]| (node0, node1.classify()))
            else {
                return None;
            };
            let Some(
                [
                    ast::ExprKind::Call(call),
                    ast::ExprKind::NumberLiteral(limit),
                ],
            ) = bound
                .operands()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return None;
            };
            let ast::Number::Int(limit) = &limit.value() else {
                return None;
            };
            let [arg] = call.arguments().args().as_array()?;
            if or.op() != ast::BoolOp::Or
                || bound.ops().as_array() != Some([ast::CmpOp::Lt])
                || !self.unshadowed_builtin(call.func(), "ord")
                || !same_name(arg, name)
                || !call.arguments().keywords().is_empty()
            {
                return None;
            }
            (membership, limit.to_string().parse().ok()?)
        } else {
            (condition, 0)
        };
        Some((membership_keys(membership, name)?, below))
    }

    /// Pure string expressions may depend on fixed scalar locals but never on
    /// the iteration target. Evaluate them at the first item so even overflow
    /// in string repetition follows the empty-input behavior of the comprehension.
    fn invariant_prefix(&self, expr: ast::Expr<'_>, target: &str) -> bool {
        match expr.classify() {
            ast::ExprKind::StringLiteral(_) => true,
            ast::ExprKind::NumberLiteral(n) => matches!(n.value(), ast::Number::Int(_)),
            ast::ExprKind::Name(name) if name.id() != target => {
                self.names.get(name.id()).is_some_and(|&slot| {
                    self.assigned.contains(&slot)
                        && matches!(
                            self.locals[slot],
                            Type::Int | Type::Str | Type::StrLiteral(_)
                        )
                })
            }
            ast::ExprKind::BinOp(bin)
                if matches!(bin.op(), ast::Operator::Add | ast::Operator::Mult) =>
            {
                self.invariant_prefix(bin.left(), target)
                    && self.invariant_prefix(bin.right(), target)
            }
            _ => false,
        }
    }

    /// Lowers one eager, side-effect-free prefix filter on an exact string list.
    pub(super) fn string_list_filter(
        &mut self,
        plan: &Plan<'_>,
        element: Option<Type>,
        checked: Option<&mut Expr>,
    ) -> Result<Option<Expr>, String> {
        let Some((name, condition)) = filtered_item(plan) else {
            return Ok(None);
        };
        let Some(strip) = suffix(plan.output.value(), name) else {
            return Ok(None);
        };
        if element.is_some_and(|ty| ty != Type::Str) {
            return Ok(None);
        }
        let (include, exclude) = match condition.classify() {
            ast::ExprKind::BoolOp(test) if test.op() == ast::BoolOp::And => {
                let Some((pos, ast::ExprKind::UnaryOp(neg))) = test
                    .values()
                    .as_array()
                    .map(|[node0, node1]| (node0, node1.classify()))
                else {
                    return Ok(None);
                };
                if neg.op() != ast::UnaryOp::Not {
                    return Ok(None);
                }
                let Some(exclude @ ast::ExprKind::StringLiteral(_)) =
                    prefix_argument(neg.operand(), name).map(|node| node.classify())
                else {
                    return Ok(None);
                };
                (pos, Some(exclude.view()))
            }
            _ => (condition, None),
        };
        let Some(arg) = prefix_argument(include, name) else {
            return Ok(None);
        };
        let (prefix, alternate) = match arg.classify() {
            ast::ExprKind::Tuple(pair) => {
                let Some(
                    [
                        a @ ast::ExprKind::StringLiteral(_),
                        b @ ast::ExprKind::StringLiteral(_),
                    ],
                ) = pair
                    .elts()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                else {
                    return Ok(None);
                };
                (a.view(), Some(b.view()))
            }
            _ if self.invariant_prefix(arg, name) => (arg, None),
            _ => return Ok(None),
        };
        // Eager displays already own this operand in their outer iteration.
        let mut outer;
        let list = match checked {
            Some(iterable) => iterable,
            None if matches!(
                plan.outer.classify(),
                ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
            ) =>
            {
                outer = self.expr(plan.outer)?;
                &mut outer
            }
            None => return Ok(None),
        };
        if self.types.element(list.ty) != Some(Type::Str) {
            return Ok(None);
        }
        let list = std::mem::replace(list, Expr::none());
        let ty = list.ty;
        let source = self.hidden(ty);
        let mut optional = |expr: Option<ast::Expr<'_>>| {
            let optional = self.types.optional(Type::Str);
            if let Some(expr) = expr {
                self.expr_expected(expr, optional)
            } else {
                Ok(Expr::absent(optional))
            }
        };
        let alt = optional(alternate)?;
        let exclude = optional(exclude)?;
        let prefix_value = self.expr_expected(prefix, Type::Str)?;
        let selected = Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::StringListFilter(strip),
                vec![self.local(source), prefix_value, alt, exclude],
            ),
        };
        let value = if matches!(prefix.classify(), ast::ExprKind::StringLiteral(_)) {
            selected
        } else {
            let nonempty = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::StringListNonempty, vec![self.local(source)]),
            };
            Expr {
                ty,
                kind: ExprKind::Conditional(
                    Box::new(nonempty),
                    Box::new(selected),
                    Box::new(Expr {
                        ty,
                        kind: ExprKind::List(Vec::new()),
                    }),
                ),
            }
        };
        let mut body = vec![Statement::Assign(source, list)];
        let mut clear = vec![source];
        let value = if matches!(plan.output, Output::Generator(_)) {
            let result = self.hidden(ty);
            body.push(self.generator_frame(vec![Statement::Assign(result, value)]));
            clear.push(result);
            self.local(result)
        } else {
            value
        };
        Ok(Some(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(value),
                clear,
            },
        }))
    }

    /// A pure suffix key permits sorting directly over immutable string views.
    /// A delegated list iterator runs its original prelude once at first pull.
    pub(super) fn string_list_sorted_suffix(
        &mut self,
        call: ast::ExprCall<'_>,
        element: Option<Type>,
    ) -> Result<Option<Expr>, String> {
        let Some([key]) = call.arguments().keywords().as_array() else {
            return Ok(None);
        };
        if key.arg().as_ref().is_none_or(|name| name.as_str() != "key")
            || element.is_some_and(|ty| ty != Type::Str)
            || !matches!(
                call.arguments().args().at(0).classify(),
                ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
            )
        {
            return Ok(None);
        }
        let ast::ExprKind::Lambda(lambda) = key.value().classify() else {
            return Ok(None);
        };
        let Some(params) = &lambda.parameters() else {
            return Ok(None);
        };
        if params.first_vararg().is_some()
            || params.last_kwarg().is_some()
            || !params.iter_keyword_only().next().is_none()
        {
            return Ok(None);
        }
        let mut positional = params.iter_non_variadic();
        let Some(arg) = positional.next() else {
            return Ok(None);
        };
        if arg.default().is_some() || positional.next().is_some() {
            return Ok(None);
        }
        let Some(skip) = suffix(lambda.body(), arg.name().as_str()) else {
            return Ok(None);
        };
        let mut source = self.expr(call.arguments().args().at(0))?;
        if let Type::Class(class) = source.ty {
            if !self.classes.has_record_iterator(class) {
                return Ok(None);
            }
            source = self.record_primitive(source, "__iter__", &[], &call)?;
        }
        if self.types.element(source.ty) != Some(Type::Str) {
            return Ok(None);
        }
        Ok(Some(Expr {
            ty: self.types.list(Type::Str),
            kind: ExprKind::Builtin(Builtin::StringListSortSuffix(skip), vec![source]),
        }))
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn joined_word_filter_requires_default_split_and_pure_membership() {
        for (items, fused) in [
            ("w if w in keys else '?' for w in s.strip().split()", true),
            ("w for w in s.split() if w in keys", true),
            ("w for w in s.split(' ') if w in keys", false),
            ("w for w in s.strip('!').split() if w in keys", false),
            ("w if w in keys else w.upper() for w in s.split()", false),
            ("w for w in s.split() if w in w", false),
        ] {
            let source = format!(
                "def select(s: str, keys: set[str]) -> str:\n    return ' '.join([{items}])\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_join_set_words("),
                fused,
                "{items}"
            );
        }
    }

    #[test]
    fn character_set_filter_requires_exact_strings_and_a_pure_predicate() {
        for (element, condition, fused) in [
            ("c", "c in keys", true),
            ("c", "c in keys or ord(c) < 128", true),
            ("c", "c in keys and ord(c) < 128", false),
            ("c", "c in keys or ord(c) <= 128", false),
            ("c", "c in keys or ord(c) < limit", false),
            ("c.upper()", "c in keys", false),
        ] {
            let source = format!(
                "def select(text: str, keys: set[str], limit: int) -> set[str]:\n    return {{{element} for c in text if {condition}}}\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(llvm.contains("call ptr @imre_filter_character_set("), fused);
        }

        let source = "def ord(c: str) -> int:\n    print(c)\n    return 0\ndef select(text: str, keys: set[str]) -> set[str]:\n    return {c for c in text if c in keys or ord(c) < 32}\n";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(!llvm.contains("call ptr @imre_filter_character_set("));
    }
}
