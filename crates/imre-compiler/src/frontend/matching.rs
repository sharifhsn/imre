//! Structural patterns over closed storage, lowered to ordinary owned branches.

use ruff_python_ast::UnaryOp;
use ruff_python_ast::visitor::{Visitor, walk_expr};

use super::*;

use super::assignments::Flow;

struct Capture {
    name: String,
    slot: usize,
    range: TextRange,
}

struct Pattern {
    body: Vec<Statement>,
    captures: Vec<Capture>,
    clear: Vec<usize>,
    /// Projection available only after this pattern succeeds.
    value: Expr,
    /// A failed None pattern proves that the captured subject is present.
    failure: Option<Type>,
}

impl Pattern {
    fn new(value: Expr) -> Self {
        Self {
            body: Vec::new(),
            captures: Vec::new(),
            clear: Vec::new(),
            value,
            failure: None,
        }
    }

    fn child(&mut self, success: Expr, child: Self) {
        self.body
            .push(Statement::If(success, child.body, Vec::new()));
        self.captures.extend(child.captures);
        self.clear.extend(child.clear);
    }
}

fn not(value: Expr) -> Expr {
    Expr::not(value)
}

fn builtin(ty: Type, operation: Builtin, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(operation, args),
    }
}

impl Checker<'_> {
    /// Keep the evaluated subject alive across failed guards, without introducing
    /// a synthetic loop that could intercept a user's break or continue.
    pub(super) fn match_statement(
        &mut self,
        branch: ast::StmtMatch<'_>,
    ) -> Result<(Vec<Statement>, bool), String> {
        // A saved command name only identifies this receiver while patterns and
        // guards leave the local bound to the same immutable namespace.
        let mut dispatch = match branch.subject().classify() {
            ast::ExprKind::Attribute(attr) => attr.value().as_name_expr().map(|name| (attr, name)),
            _ => None,
        };
        for (index, case) in branch.cases().iter().enumerate() {
            let mut captures = imre_ast::executable::case_bindings(
                case,
                self.source,
                index + 1 < branch.cases().len(),
            )
            .map_err(|(range, message)| error(self.source, &range, &message.checked()))?;
            if let Some((_, name)) = dispatch
                && (captures.any(|bound| bound == name.id())
                    || case
                        .guard()
                        .is_some_and(|guard| expression_rebinds(guard, name.id())))
            {
                dispatch = None;
            }
        }
        let dispatch = dispatch.map(|(attr, _)| attr);
        let mut value = self.typed_expr(branch.subject())?;
        let exhaustive = self.enum_exhaustive(value.ty, branch.cases());
        if exhaustive && let ExprKind::Call(_, args) = &mut value.kind {
            args.exhaustive_enum_match = true;
        }
        let mut remaining_pairs = matches!(
            self.types.fields(value.ty).as_deref(),
            Some([Type::Bool, Type::Bool])
        )
        .then_some(0b1111u8);
        let mut pair_locals = remaining_pairs
            .and_then(|_| bool_pair_names(branch.subject()))
            .filter(|names| names.iter().all(|name| self.names.contains_key(*name)));
        // A named subject stores its target before yielding the same value.
        // Track that outer target with the same narrowing rules as a bare name.
        let visible = match branch.subject().classify() {
            ast::ExprKind::Named(named) => &named.target(),
            subject => &subject.view(),
        };
        let mut original = match visible.classify() {
            ast::ExprKind::Name(name) => self.names.get(name.id()).copied(),
            _ => None,
        };
        // Preserve an annotated optional shape even when its current value is
        // known: all pattern syntax and case bodies must still be checked.
        if let Some(slot) = original {
            value = self.coerce(value, self.locals[slot], &branch.subject())?;
        }
        if matches!(
            self.types.payload(value.ty).unwrap_or(value.ty),
            Type::JsonRoot | Type::JsonValue | Type::JsonObject
        ) {
            return Err(error(
                self.source,
                &branch.subject(),
                "match requires an exact type selected from a parsed document",
            ));
        }
        let subject = self.hidden(value.ty);
        let selected = self.hidden(Type::Bool);
        let mut body = vec![
            Statement::Assign(subject, value),
            Statement::Assign(selected, Expr::boolean(false)),
        ];
        let before = Flow::read(self);
        let mut pending = Some(before.clone());
        let mut exits = Vec::new();
        for case in branch.cases() {
            let entering = pending.take().expect("irrefutable cases are last");
            entering.restore(self);
            let success = self.hidden(Type::Bool);
            let value = self.match_subject(subject);
            let mut pattern = self.pattern(case.pattern(), value, success)?;
            if let Some(names) = pair_locals
                && names.iter().any(|name| {
                    pattern.captures.iter().any(|capture| capture.name == *name)
                        || case
                            .guard()
                            .is_some_and(|guard| expression_rebinds(guard, name))
                })
            {
                pair_locals = None;
            }

            let mut failure = entering;
            if let Some(ty) = pattern.failure {
                self.match_fact(subject, original, ty);
                failure.switch_arm(self);
            }
            self.match_fact(subject, original, pattern.value.ty);
            let mut matched = Vec::new();
            for capture in &pattern.captures {
                let mut value = self.local(capture.slot);
                if let Some(&slot) = self.names.get(&capture.name) {
                    value = self.coerce(value, self.locals[slot], &capture.range)?;
                }
                let slot = self.declare(&capture.name, value.ty, &capture.range)?;
                self.assigned_value(slot, &value);
                matched.push(Statement::Assign(slot, value));
                if original == Some(slot) {
                    original = None;
                }
            }

            if let Some(attribute) = dispatch
                && let ast::PatternKind::MatchValue(pattern) = case.pattern().classify()
                && let ast::ExprKind::StringLiteral(text) = pattern.value().classify()
            {
                self.narrow_command(attribute, text.value().to_str());
            }
            let guard = if let Some(guard) = case.guard() {
                let test = self.condition(guard)?;
                if let Some(slot) = original {
                    let name = self
                        .names
                        .iter()
                        .find_map(|(name, &local)| (local == slot).then_some(name.as_str()));
                    if name.is_some_and(|name| expression_rebinds(guard, name)) {
                        original = None;
                    }
                }
                let after_guard = Flow::read(self);
                self.apply_facts(guard, true);
                Some((guard, test, after_guard))
            } else {
                None
            };
            let (case_body, falls) = if remaining_pairs == Some(0)
                && let Some(names) = pair_locals
                && let Some(call) = self.bool_pair_assertion(case, names)
            {
                (vec![self.assert_never(call, true)?], false)
            } else {
                self.block(case.body())?
            };
            if falls && remaining_pairs != Some(0) {
                exits.push(Flow::read(self));
            }
            if case.guard().is_none()
                && let Some(remaining) = &mut remaining_pairs
            {
                *remaining &= !bool_pair_coverage(case.pattern());
            }
            let mut chosen = vec![Statement::Assign(selected, Expr::boolean(true))];
            chosen.extend(case_body);
            if let Some((guard, test, after_guard)) = guard {
                matched.push(Statement::If(test, chosen, Vec::new()));
                after_guard.restore(self);
                self.apply_facts(guard, false);
                let mut next = Flow::read(self);
                if !case.pattern().is_irrefutable() {
                    next.intersect(&failure, self);
                }
                pending = Some(next);
            } else {
                matched.extend(chosen);
                if !case.pattern().is_irrefutable() {
                    pending = Some(failure);
                }
            }
            let mut tests = vec![Statement::Assign(success, Expr::boolean(true))];
            tests.append(&mut pattern.body);
            tests.push(Statement::If(self.local(success), matched, Vec::new()));
            pattern.clear.push(success);
            body.push(Statement::If(
                not(self.local(selected)),
                vec![Statement::Scope {
                    body: tests,
                    clear: pattern.clear,
                }],
                Vec::new(),
            ));
        }
        if !exhaustive && remaining_pairs != Some(0) {
            exits.extend(pending);
        }
        let falls = !exits.is_empty();
        if let Some(mut joined) = exits.pop() {
            for exit in exits {
                joined.intersect(&exit, self);
            }
            joined.restore(self);
        } else {
            before.restore(self);
        }
        self.narrowed.remove_mut(&subject);
        Ok((
            vec![Statement::Scope {
                body,
                clear: vec![subject, selected],
            }],
            falls,
        ))
    }

    /// The wildcard may restate the same unchanged locals after all four cases.
    fn bool_pair_assertion<'a>(
        &self,
        case: ast::MatchCase<'a>,
        names: [&str; 2],
    ) -> Option<ast::ExprCall<'a>> {
        if case.guard().is_none()
            && matches!(case.pattern().classify(), ast::PatternKind::MatchAs(pattern) if pattern.name().is_none() && pattern.pattern().is_none())
            && let Some([ast::StmtKind::Expr(statement)]) = case
                .body()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && let ast::ExprKind::Call(call) = statement.value().classify()
            && self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::AssertNever))
            && let Some([arg]) = call.arguments().args().as_array()
            && bool_pair_names(arg) == Some(names)
        {
            Some(call)
        } else {
            None
        }
    }

    fn match_subject(&self, slot: usize) -> Expr {
        self.read_local(slot)
    }

    fn match_fact(&mut self, subject: usize, original: Option<usize>, ty: Type) {
        for slot in std::iter::once(subject).chain(original) {
            let storage = self.locals[slot];
            let payload = self.types.payload(storage);
            let narrowed_buffer = self.types.text_or_buffer(ty)
                && (storage == Type::ObjectValue
                    || self.types.text_or_buffer(payload.unwrap_or(storage)));
            if narrowed_buffer
                || (storage == Type::ObjectValue && ty == Type::None)
                || payload.is_some_and(|p| ty == Type::None || ty == p)
            {
                self.narrowed.insert_mut(slot, ty);
            }
        }
    }

    /// Capture temporaries are committed only after the entire pattern succeeds.
    /// Python leaves failed-pattern partial bindings unspecified; guard failure,
    /// in contrast, must preserve all successfully committed bindings.
    fn capture(&mut self, pattern: &mut Pattern, name: ast::Identifier<'_>, value: Expr) {
        let slot = self.hidden(value.ty);
        pattern.body.push(Statement::Assign(slot, value));
        pattern.clear.push(slot);
        pattern.captures.push(Capture {
            name: name.to_string(),
            slot,
            range: name.range(),
        });
    }

    fn pattern(
        &mut self,
        node: ast::Pattern<'_>,
        value: Expr,
        success: usize,
    ) -> Result<Pattern, String> {
        if let ast::PatternKind::MatchAs(as_) = node.classify() {
            let mut pattern = if let Some(inner) = &as_.pattern() {
                self.pattern(*inner, value, success)?
            } else {
                Pattern::new(value)
            };
            if let Some(name) = &as_.name() {
                let mut capture = Pattern::new(pattern.value.clone());
                self.capture(&mut capture, *name, pattern.value.clone());
                pattern.child(self.local(success), capture);
            }
            return Ok(pattern);
        }
        if let Some(classes) = self.builtin_pattern_classes(node) {
            // A builtin-only disjunction cannot match None. Unwrap once
            // below, so every alternative sees the same present subject.
            if self.types.payload(value.ty).is_none() {
                return Ok(self.builtin_class_pattern(classes, value, success));
            }
        } else if let ast::PatternKind::MatchOr(or) = node.classify() {
            return self.or_pattern(or, value, success);
        }
        if let ast::PatternKind::MatchSingleton(singleton) = node.classify()
            && singleton.value() == ast::Singleton::None
        {
            let mut pattern = Pattern::new(Expr::none());
            pattern.failure = self.types.payload(value.ty);
            pattern.body.push(Statement::Assign(
                success,
                builtin(Type::Bool, Builtin::IsNone, vec![value]),
            ));
            return Ok(pattern);
        }
        if let Some(payload) = self.types.payload(value.ty) {
            let slot = self.hidden(payload);
            let mut pattern = self.pattern(node, self.local(slot), success)?;
            let mut present = vec![Statement::Assign(
                slot,
                Expr {
                    ty: payload,
                    kind: ExprKind::Unwrap(Box::new(value.clone())),
                },
            )];
            present.append(&mut pattern.body);
            pattern.body = vec![
                Statement::Assign(
                    success,
                    not(builtin(Type::Bool, Builtin::IsNone, vec![value])),
                ),
                Statement::If(self.local(success), present, Vec::new()),
            ];
            pattern.clear.push(slot);
            pattern.failure = None;
            return Ok(pattern);
        }
        let mut pattern = Pattern::new(value.clone());
        match node.classify() {
            ast::PatternKind::MatchValue(literal) => {
                let literal = self.pattern_literal(literal.value())?;
                pattern.body.push(Statement::Assign(
                    success,
                    self.pattern_equal(value, literal),
                ));
            }
            ast::PatternKind::MatchSingleton(singleton) => {
                let test = if value.ty == Type::Bool {
                    pipelines::compare(
                        Compare::Equal,
                        value,
                        Expr::boolean(singleton.value() == ast::Singleton::True),
                    )
                } else {
                    Expr::boolean(false)
                };
                pattern.body.push(Statement::Assign(success, test));
            }
            ast::PatternKind::MatchSequence(sequence) => {
                return self.sequence_pattern(sequence, value, success);
            }
            ast::PatternKind::MatchMapping(mapping) => {
                return self.mapping_pattern(mapping, value, success);
            }
            ast::PatternKind::MatchClass(class) => {
                return self.class_pattern(class, value, success);
            }
            ast::PatternKind::MatchStar(_) => {
                return Err(error(
                    self.source,
                    &node,
                    "a starred pattern requires a sequence",
                ));
            }
            ast::PatternKind::MatchAs(_) | ast::PatternKind::MatchOr(_) => unreachable!(),
        }
        Ok(pattern)
    }

    /// Numeric value patterns use equality: `case 1` matches True, whereas
    /// singleton `case True` only matches a bool. Literal lowering remains shared
    /// with expressions so new scalar types need no separate literal parser.
    fn pattern_equal(&self, mut value: Expr, mut literal: Expr) -> Expr {
        if value.ty != literal.ty {
            value = Self::string_value(value);
            literal = Self::string_value(literal);
        }
        if value.ty == Type::Bool && matches!(literal.ty, Type::Int | Type::Float) {
            value = builtin(Type::Int, Builtin::Int(None), vec![value]);
        }
        if value.ty == literal.ty
            || (matches!(value.ty, Type::Int | Type::Float)
                && matches!(literal.ty, Type::Int | Type::Float))
        {
            pipelines::compare(Compare::Equal, value, literal)
        } else {
            Expr::boolean(false)
        }
    }

    fn pattern_literal(&mut self, literal: ast::Expr<'_>) -> Result<Expr, String> {
        if let Some(member) = self.qualified_member(literal) {
            return Ok(member);
        }
        let allowed = match literal.classify() {
            ast::ExprKind::NumberLiteral(_)
            | ast::ExprKind::StringLiteral(_)
            | ast::ExprKind::BytesLiteral(_)
            | ast::ExprKind::BooleanLiteral(_)
            | ast::ExprKind::NoneLiteral(_) => true,
            ast::ExprKind::UnaryOp(unary) => {
                matches!(unary.op(), ast::UnaryOp::UAdd | ast::UnaryOp::USub)
                    && matches!(unary.operand().classify(), ast::ExprKind::NumberLiteral(_))
            }
            _ => false,
        };
        if !allowed {
            return Err(error(
                self.source,
                &literal,
                "patterns require scalar literals; dynamic value-pattern lookups are unsupported",
            ));
        }
        self.expr(literal)
    }

    fn pattern_join(&self, left: Type, right: Type, node: &impl Ranged) -> Result<Type, String> {
        if left == right || self.types.payload(left) == Some(right) {
            Ok(left)
        } else if self.types.payload(right) == Some(left) {
            Ok(right)
        } else if left == Type::None {
            Ok(self.types.optional(right))
        } else if right == Type::None {
            Ok(self.types.optional(left))
        } else {
            Err(error(
                self.source,
                node,
                "pattern captures require one concrete type or T | None",
            ))
        }
    }

    fn or_pattern(
        &mut self,
        or: ast::PatternMatchOr<'_>,
        value: Expr,
        success: usize,
    ) -> Result<Pattern, String> {
        let mut pattern = Pattern::new(value.clone());
        pattern
            .body
            .push(Statement::Assign(success, Expr::boolean(false)));
        let mut alternatives = Vec::new();
        let mut captures: Vec<(String, Type, TextRange)> = Vec::new();
        let mut matched_type = None;
        for alternative in or.patterns() {
            let ready = self.hidden(Type::Bool);
            let alternative = self.pattern(alternative, value.clone(), ready)?;
            // A projected record is local to one alternative. An outer
            // "as" binds the saved subject after any successful branch,
            // so keep its storage even when two branches test siblings.
            let matched = if matches!(alternative.value.ty, Type::Class(_)) {
                self.types.payload(value.ty).unwrap_or(value.ty)
            } else {
                alternative.value.ty
            };
            matched_type = Some(match matched_type {
                Some(ty) => self.pattern_join(ty, matched, &or)?,
                None => matched,
            });
            pattern.failure = pattern.failure.or(alternative.failure);
            for capture in &alternative.captures {
                let ty = self.locals[capture.slot];
                if let Some((_, previous, _)) = captures
                    .iter_mut()
                    .find(|(name, _, _)| name == &capture.name)
                {
                    *previous = self.pattern_join(*previous, ty, &capture.range)?;
                } else {
                    captures.push((capture.name.clone(), ty, capture.range));
                }
            }
            pattern.clear.push(ready);
            alternatives.push((ready, alternative));
        }
        for (name, ty, range) in captures {
            let slot = self.hidden(ty);
            pattern.clear.push(slot);
            pattern.captures.push(Capture { name, slot, range });
        }
        for (ready, alternative) in alternatives {
            let mut body = vec![Statement::Assign(ready, Expr::boolean(true))];
            body.extend(alternative.body);
            let mut commit = Vec::new();
            for capture in &pattern.captures {
                let source = alternative
                    .captures
                    .iter()
                    .find(|source| source.name == capture.name)
                    .unwrap();
                commit.push(Statement::Assign(
                    capture.slot,
                    self.coerce(
                        self.local(source.slot),
                        self.locals[capture.slot],
                        &capture.range,
                    )?,
                ));
            }
            commit.push(Statement::Assign(success, Expr::boolean(true)));
            body.push(Statement::If(self.local(ready), commit, Vec::new()));
            pattern
                .body
                .push(Statement::If(not(self.local(success)), body, Vec::new()));
            pattern.clear.extend(alternative.clear);
        }
        let ty = matched_type.unwrap();
        pattern.value = if ty == Type::None {
            Expr::none()
        } else if self.types.payload(value.ty) == Some(ty) {
            Expr {
                ty,
                kind: ExprKind::Unwrap(Box::new(value)),
            }
        } else {
            self.coerce(value, ty, &or)?
        };
        Ok(pattern)
    }

    fn sequence_pattern(
        &mut self,
        sequence: ast::PatternMatchSequence<'_>,
        value: Expr,
        success: usize,
    ) -> Result<Pattern, String> {
        let element = self.types.element(value.ty);
        let fields = self.types.fields(value.ty);
        if element.is_none() && fields.is_none() {
            return Err(error(
                self.source,
                &sequence,
                "sequence patterns require a concrete list or fixed tuple",
            ));
        }
        let star = sequence
            .patterns()
            .iter()
            .position(|pattern| matches!(pattern.classify(), ast::PatternKind::MatchStar(_)));
        let mut pattern = Pattern::new(value.clone());
        if let Some(length) = ir::pattern_length(sequence.patterns().len(), star) {
            let matches = if let Some(fields) = &fields {
                if fields.len() < length.required {
                    return Err(error(
                        self.source,
                        &sequence,
                        "sequence pattern exceeds the fixed tuple's declared shape",
                    ));
                }
                Expr::boolean(length.accepts(fields.len()))
            } else {
                pipelines::compare(
                    length.op,
                    builtin(Type::Int, Builtin::Len, vec![value.clone()]),
                    Expr::integer(length.required),
                )
            };
            pattern.body.push(Statement::Assign(success, matches));
        }
        for (index, child) in sequence.patterns().iter().enumerate() {
            if let ast::PatternKind::MatchStar(starred) = child.classify() {
                if let Some(name) = &starred.name() {
                    let suffix = sequence.patterns().len() - index - 1;
                    let rest = if let Some(element) = element {
                        let bound = |value: Option<i64>| Expr {
                            ty: self.types.optional(Type::Int),
                            kind: match value {
                                Some(value) => ExprKind::Present(Box::new(Expr::integer(value))),
                                None => ExprKind::Absent(Box::new(Expr::none())),
                            },
                        };
                        builtin(
                            self.types.list(element),
                            Builtin::Slice,
                            vec![
                                value.clone(),
                                bound(Some(index as i64)),
                                bound((suffix > 0).then_some(-(suffix as i64))),
                                bound(None),
                            ],
                        )
                    } else {
                        let fields = fields.as_ref().unwrap();
                        let remaining = &fields[index..fields.len() - suffix];
                        let context = self.names.get(name.as_str()).and_then(|&slot| {
                            let ty = self.locals[slot];
                            self.types.element(self.types.payload(ty).unwrap_or(ty))
                        });
                        let mut element =
                            context.or(remaining.first().copied()).unwrap_or(Type::Int);
                        if context.is_none() {
                            for &ty in remaining {
                                element = self.pattern_join(element, ty, &starred)?;
                            }
                        }
                        let elements = remaining
                            .iter()
                            .enumerate()
                            .map(|(offset, &ty)| {
                                self.coerce(
                                    Expr {
                                        ty,
                                        kind: ExprKind::Field(
                                            Box::new(value.clone()),
                                            index + offset,
                                        ),
                                    },
                                    element,
                                    &starred,
                                )
                            })
                            .collect::<std::result::Result<Vec<_>, _>>()?;
                        Expr {
                            ty: self.types.list(element),
                            kind: ExprKind::List(elements),
                        }
                    };
                    let mut capture = Pattern::new(rest.clone());
                    self.capture(&mut capture, *name, rest);
                    pattern.child(self.local(success), capture);
                }
                continue;
            }
            let position = if star.is_some_and(|star| index > star) {
                -(sequence.patterns().len() as i64 - index as i64)
            } else {
                index as i64
            };
            let item = if let Some(element) = element {
                builtin(
                    element,
                    Builtin::ListGet(None),
                    vec![value.clone(), Expr::integer(position)],
                )
            } else {
                let fields = fields.as_ref().unwrap();
                let position = if position < 0 {
                    (fields.len() as i64 + position) as usize
                } else {
                    position as usize
                };
                Expr {
                    ty: fields[position],
                    kind: ExprKind::Field(Box::new(value.clone()), position),
                }
            };
            let slot = self.hidden(item.ty);
            let mut child = self.pattern(child, self.local(slot), success)?;
            child.body.insert(0, Statement::Assign(slot, item));
            child.clear.push(slot);
            pattern.child(self.local(success), child);
        }
        Ok(pattern)
    }

    fn mapping_pattern(
        &mut self,
        mapping: ast::PatternMatchMapping<'_>,
        value: Expr,
        success: usize,
    ) -> Result<Pattern, String> {
        let (key_type, value_type) = self.types.mapping(value.ty).ok_or_else(|| {
            error(
                self.source,
                &mapping,
                "mapping patterns require a concrete dictionary",
            )
        })?;
        let mut pattern = Pattern::new(value.clone());
        let mut keys = Vec::new();
        for (key, child) in mapping.key_pattern_pairs() {
            let key = mapping_key(self.pattern_literal(key)?);
            let slot = self.hidden(value_type);
            let mut child = self.pattern(child, self.local(slot), success)?;
            child.body.insert(
                0,
                Statement::Assign(
                    slot,
                    builtin(
                        value_type,
                        Builtin::DictGet,
                        vec![value.clone(), key.clone()],
                    ),
                ),
            );
            child.clear.push(slot);
            if key.ty == key_type {
                pattern.body.push(Statement::If(
                    self.local(success),
                    vec![Statement::Assign(
                        success,
                        builtin(
                            Type::Bool,
                            Builtin::DictContains,
                            vec![key.clone(), value.clone()],
                        ),
                    )],
                    Vec::new(),
                ));
                pattern.child(self.local(success), child);
                keys.push(key);
            } else {
                // A different sealed key domain can never be present. Still
                // check the nested pattern and keep its statically typed binds.
                child.body.clear();
                child
                    .body
                    .push(Statement::Assign(success, Expr::boolean(false)));
                pattern.child(self.local(success), child);
            }
        }
        if let Some(name) = &mapping.rest() {
            let mut rest = self.mapping_rest(value, keys, key_type, value_type);
            let value = rest.value.clone();
            self.capture(&mut rest, *name, value);
            pattern.child(self.local(success), rest);
        }
        Ok(pattern)
    }

    /// Materialize **rest with the existing typed iterator and writes: the copy
    /// preserves insertion order and retains each value before any guard mutates
    /// the source, while contained objects keep their original identities.
    fn mapping_rest(
        &mut self,
        value: Expr,
        keys: Vec<Expr>,
        key_type: Type,
        value_type: Type,
    ) -> Pattern {
        let dictionary = self.types.dict(key_type, value_type);
        let result = self.hidden(dictionary);
        let iterator = self.hidden(Type::Iterator);
        let key = self.hidden(key_type);
        let item = self.hidden(value_type);
        let ready = self.hidden(Type::Bool);
        let mut pattern = Pattern::new(self.local(result));
        pattern.clear.extend([result, iterator, key, item, ready]);
        pattern.body = vec![
            Statement::Assign(
                result,
                Expr {
                    ty: dictionary,
                    kind: ExprKind::Dict(Vec::new()),
                },
            ),
            Statement::Assign(
                iterator,
                builtin(Type::Iterator, Builtin::DictIter(true), vec![value]),
            ),
            Statement::While(
                Expr::boolean(true),
                vec![
                    Statement::IterNext {
                        kind: crate::ir::IterNextKind::Generic,
                        iterator,
                        key,
                        value: Some(item),
                        ready,
                    },
                    Statement::If(not(self.local(ready)), vec![Statement::Break], Vec::new()),
                    Statement::assign_item(self.local(result), self.local(key), self.local(item)),
                    Statement::Clear(key),
                    Statement::Clear(item),
                ],
                Vec::new(),
            ),
        ];
        pattern.body.extend(keys.into_iter().map(|key| {
            Statement::Expr(builtin(
                Type::None,
                Builtin::DeleteItem,
                vec![self.local(result), key],
            ))
        }));
        pattern
    }

    /// Only direct unshadowed builtin lookups without arguments are pure
    /// instance tests. A capture, attribute lookup or field pattern must take
    /// the ordinary ordered path, including the guard and capture lifetimes.
    fn builtin_pattern_classes(&self, node: ast::Pattern<'_>) -> Option<Vec<ir::InstanceType>> {
        match node.classify() {
            ast::PatternKind::MatchClass(class)
                if class.arguments().items().is_empty()
                    && self.builtin_name(class.cls()).is_some() =>
            {
                self.instance_types(class.cls()).ok()
            }
            ast::PatternKind::MatchOr(or) => {
                let mut classes = Vec::new();
                for alternative in or.patterns() {
                    classes.extend(self.builtin_pattern_classes(alternative)?);
                }
                Some(classes)
            }
            _ => None,
        }
    }

    fn builtin_class_pattern(
        &self,
        classes: Vec<ir::InstanceType>,
        value: Expr,
        success: usize,
    ) -> Pattern {
        let mut pattern = Pattern::new(value.clone());
        // Keep bytearray's mutable allocation. Do not acquire a projected
        // payload until the matching arm or its capture is actually entered.
        if value.ty == Type::ObjectValue {
            let accepted = classes
                .iter()
                .map(|class| match *class {
                    ir::InstanceType::Exact(ty) if self.types.text_or_buffer(ty) => Some(ty),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>();
            if let Some(members) = accepted
                && let Some(ty) = self.types.declared_union(&members)
            {
                pattern.value = Self::object_buffer_projection(value.clone(), ty);
            }
        } else if self.types.text_or_buffer(value.ty)
            && let Some(mut members) = self.types.members(value.ty)
        {
            members.retain(|ty| classes.iter().any(|class| class.accepts(*ty, self.types)));
            if let Some(ty) = self.types.declared_union(&members)
                && ty != value.ty
            {
                pattern.value = builtin(ty, Builtin::UnionProject, vec![value.clone()]);
            }
        }
        pattern.body.push(Statement::Assign(
            success,
            builtin(Type::Bool, Builtin::IsInstance(classes), vec![value]),
        ));
        pattern
    }

    /// Test the concrete layout before exposing the declared field prefix.
    /// The subject is a saved local. A failed test must not unbox a payload,
    /// read a field or commit an "as" capture.
    fn record_pattern_subject(
        &mut self,
        class: ast::PatternMatchClass<'_>,
        id: usize,
        subject: Expr,
        success: usize,
    ) -> Result<(Pattern, Expr), String> {
        let records = &self.classes.declarations;
        let target = Type::Class(id);
        if records.instance(id) != target
            || records
                .exceptions
                .contains_key(&records.definitions[id].definition)
        {
            return Err(error(
                self.source,
                &class,
                "class pattern requires an ordinary record layout",
            ));
        }
        let mut plan = Pattern::new(subject.clone());
        if subject.ty == target {
            return Ok((plan, subject));
        }
        let classes = self.instance_types(class.cls())?;
        let test = builtin(
            Type::Bool,
            Builtin::IsInstance(classes),
            vec![subject.clone()],
        );
        if class.arguments().items().is_empty()
            && !matches!(subject.ty, Type::Class(_) | Type::ObjectValue)
            && self
                .types
                .members(subject.ty)
                .is_none_or(|members| !members.iter().any(|ty| matches!(ty, Type::Class(_))))
        {
            plan.body.push(Statement::Assign(success, test));
            return Ok((plan, subject));
        }
        let view = match subject.ty {
            Type::Class(_) => {
                plan.body.push(Statement::Assign(success, test));
                builtin(target, Builtin::RecordView, vec![subject.clone()])
            }
            Type::Union(_) => {
                if self
                    .types
                    .members(subject.ty)
                    .unwrap()
                    .contains(&Type::ObjectValue)
                {
                    return Err(error(
                        self.source,
                        &class,
                        "a class pattern cannot project an erased union member",
                    ));
                }
                plan.body.push(Statement::Assign(success, test));
                builtin(target, Builtin::UnionProject, vec![subject.clone()])
            }
            Type::ObjectValue => {
                // The erased box checks its exact descriptor, not the
                // declared base. Only the matching branch acquires a root.
                let layouts = records.concrete_layouts(id).collect::<Vec<_>>();
                let slot = self.hidden(target);
                plan.clear.push(slot);
                plan.body
                    .push(Statement::Assign(success, Expr::boolean(false)));
                for layout in layouts {
                    let exact = ir::InstanceType::Exact(Type::Class(layout));
                    let check = builtin(
                        Type::Bool,
                        Builtin::IsInstance(vec![exact]),
                        vec![subject.clone()],
                    );
                    let record = builtin(
                        target,
                        Builtin::ObjectRecordProject(layout),
                        vec![subject.clone()],
                    );
                    plan.body.push(Statement::If(
                        check,
                        vec![
                            Statement::Assign(slot, record),
                            Statement::Assign(success, Expr::boolean(true)),
                        ],
                        Vec::new(),
                    ));
                }
                self.local(slot)
            }
            _ => {
                // Unrelated scalars cannot match. Still type-check their
                // unreachable subpatterns using a never-read, safe root.
                let slot = self.hidden(target);
                plan.clear.push(slot);
                plan.body
                    .push(Statement::Assign(success, Expr::boolean(false)));
                self.local(slot)
            }
        };
        if !matches!(subject.ty, Type::Class(known) if self.classes.declarations.subclass(known, id))
        {
            plan.value = view.clone();
        }
        Ok((plan, view))
    }

    fn class_pattern(
        &mut self,
        class: ast::PatternMatchClass<'_>,
        value: Expr,
        success: usize,
    ) -> Result<Pattern, String> {
        let id = match self.resolve(class.cls()) {
            Some(Binding::Definition(definition)) => {
                self.classes.declarations.ids.get(&definition).copied()
            }
            _ => None,
        }
        .ok_or_else(|| {
            error(
                self.source,
                &class,
                "class patterns require a statically resolved declared class",
            )
        })?;
        if self.classes.declarations.definitions[id]
            .enum_members
            .is_some()
        {
            return Err(error(
                self.source,
                &class,
                "StrEnum patterns require qualified member names",
            ));
        }
        // Python looks up the tuple on the pattern class. A subclass of
        // the subject may have a different tuple for its own patterns.
        let positional = class.arguments().iter_positionals().count();
        let names = if positional == 0 {
            None
        } else {
            let binding = self.classes.declarations.definitions[id]
                .static_bindings
                .get("__match_args__");
            let Some(crate::classes::ClassValue::Strings { values, .. }) = binding else {
                return Err(error(
                    self.source,
                    &class,
                    "positional class patterns require an explicit fixed __match_args__ tuple",
                ));
            };
            if positional > values.len() {
                return Err(error(
                    self.source,
                    &class,
                    "too many positional class patterns",
                ));
            }
            Some(values.clone())
        };
        let mut attributes: Vec<(&str, ast::Pattern<'_>)> = Vec::new();
        if let Some(names) = &names {
            for (name, child) in names.iter().zip(class.arguments().iter_positionals()) {
                attributes.push((name.as_str(), child));
            }
        }
        for item in class.arguments().items() {
            if let ast::PatternOrKeyword::Keyword(keyword) = item {
                attributes.push((keyword.attr().as_str(), keyword.pattern()));
            }
        }
        let mut seen = HashSet::new();
        let (mut pattern, value) = self.record_pattern_subject(class, id, value, success)?;
        for (name, subpattern) in attributes {
            if !seen.insert(name) {
                return Err(error(
                    self.source,
                    &subpattern,
                    "class pattern repeats an attribute",
                ));
            }
            let field = self.classes.declarations.definitions[id]
                .fields
                .iter()
                .position(|field| field.name == name)
                .ok_or_else(|| {
                    error(
                        self.source,
                        &subpattern,
                        "class patterns require a declared field",
                    )
                })?;
            if self.classes.children_slot(id, field) {
                return Err(error(
                    self.source,
                    &subpattern,
                    "a recursive child sequence cannot escape its owner",
                ));
            }
            let ty = self.read_field_type(id, field)?;
            let slot = self.hidden(ty);
            let mut child = self.pattern(subpattern, self.local(slot), success)?;
            child.body.insert(
                0,
                Statement::Assign(
                    slot,
                    Expr {
                        ty,
                        kind: ExprKind::Field(Box::new(value.clone()), field),
                    },
                ),
            );
            if let Some(guard) = self.setup_field(Type::Class(id), name) {
                // A missing slot fails the pattern without reading its word.
                child.body = vec![Statement::If(
                    guard.present(self.types, value.clone()),
                    child.body,
                    vec![Statement::Assign(success, Expr::boolean(false))],
                )];
            }
            child.clear.push(slot);
            pattern.child(self.local(success), child);
        }
        Ok(pattern)
    }
}

/// Canonicalize equal numeric keys without introducing a runtime conversion.
/// Fixed precision renders every digit of an integral binary64 value, including
/// values beyond machine integers; shortest decimal formatting would lose that.
fn mapping_key(value: Expr) -> Expr {
    if let ExprKind::Bool(value) = value.kind {
        return Expr::integer(usize::from(value));
    }
    let number = match &value.kind {
        ExprKind::Float(value) => *value,
        ExprKind::Unary(UnaryOp::USub, inner) => match &inner.kind {
            ExprKind::Float(value) => -*value,
            _ => return value,
        },
        _ => return value,
    };
    if let Some(integer) = imre_ast::numbers::integral_float(number) {
        Expr::integer(integer.to_string())
    } else {
        Expr {
            ty: Type::Float,
            kind: ExprKind::Float(number),
        }
    }
}

/// A guard can rebind the visible subject while later cases still inspect the
/// original hidden owner. Never transfer its optional facts onto that new value.
/// Comprehension iteration targets belong to a private scope; only assignment
/// expressions can write the enclosing function's locals from an expression.
fn expression_rebinds(expression: ast::Expr<'_>, name: &str) -> bool {
    struct Stores<'a> {
        name: &'a str,
        found: bool,
    }
    impl<'a> Visitor<'a> for Stores<'_> {
        fn visit_expr(&mut self, expression: ast::Expr<'a>) {
            if let ast::ExprKind::Named(named) = expression.classify()
                && let ast::ExprKind::Name(name) = named.target().classify()
                && name.id() == self.name
            {
                self.found = true;
            }
            walk_expr(self, expression.classify());
        }
    }
    let mut stores = Stores { name, found: false };
    stores.visit_expr(expression);
    stores.found
}

fn bool_pair_names(expression: ast::Expr<'_>) -> Option<[&str; 2]> {
    if let ast::ExprKind::Tuple(pair) = expression.classify()
        && let Some([ast::ExprKind::Name(left), ast::ExprKind::Name(right)]) = pair
            .elts()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
    {
        Some([left.id(), right.id()])
    } else {
        None
    }
}

/// Bits 0 through 3 represent FF, FT, TF and TT for an exact tuple[bool, bool].
fn bool_pair_coverage(pattern: ast::Pattern<'_>) -> u8 {
    match pattern.classify() {
        ast::PatternKind::MatchOr(or) => or
            .patterns()
            .iter()
            .fold(0, |bits, pattern| bits | bool_pair_coverage(pattern)),
        ast::PatternKind::MatchSequence(pair) => {
            let Some(
                [
                    ast::PatternKind::MatchSingleton(left),
                    ast::PatternKind::MatchSingleton(right),
                ],
            ) = pair
                .patterns()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return 0;
            };
            use ast::Singleton::{False, True};
            match (left.value(), right.value()) {
                (False, False) => 0b0001,
                (False, True) => 0b0010,
                (True, False) => 0b0100,
                (True, True) => 0b1000,
                _ => 0,
            }
        }
        _ => 0,
    }
}
