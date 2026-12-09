//! Universal words declared by a union of built-in exact types. The annotation
//! fixes the members the word can hold; tests and assignments filter that set on
//! each path, and an operation on a word with several members left selects among
//! them by the tag of the word, one arm per member.

use super::*;
use crate::ir::InstanceType;

/// What is statically known of a value about to enter a declared word.
pub(super) enum WordContent {
    /// One of these members.
    Known(WordMembers),
    /// A value of an exact type that no declared word holds.
    Outside(Type),
    /// A value only the running program knows.
    Unknown,
}

/// An operation dispatches over at most this many members.
const SWITCH_LIMIT: usize = 4;

impl Checker<'_> {
    /// The members a declared word admits. `bool` is an `int` in Python, and the
    /// unwrapping of an `int` member accepts it.
    fn admitted(declared: WordMembers) -> WordMembers {
        match (WordMembers::of(Type::Int), WordMembers::of(Type::Bool)) {
            (Some(int), Some(bool)) if declared.contains(int) => declared.union(bool),
            _ => declared,
        }
    }

    /// A `bool` held by a word that declares `int` and not `bool` is its `int`.
    fn as_declared(declared: WordMembers, members: WordMembers) -> WordMembers {
        match (WordMembers::of(Type::Int), WordMembers::of(Type::Bool)) {
            (Some(int), Some(bool))
                if members.contains(bool) && !declared.contains(bool) && declared.contains(int) =>
            {
                members.without(bool).union(int)
            }
            _ => members,
        }
    }

    fn exact_members(&self, ty: Type) -> Option<WordMembers> {
        if let Some(payload) = self.types.payload(ty) {
            return Some(WordMembers::of(payload)?.union(WordMembers::of(Type::None)?));
        }
        if let Type::Union(_) = ty {
            return self
                .types
                .members(ty)?
                .into_iter()
                .try_fold(WordMembers::EMPTY, |all, member| {
                    Some(all.union(WordMembers::of(member)?))
                });
        }
        WordMembers::of(ty)
    }

    pub(super) fn word_content(&self, value: &Expr) -> WordContent {
        let value = value.without_location();
        match &value.kind {
            ExprKind::Builtin(Builtin::Unrepresented, _) => return WordContent::Unknown,
            ExprKind::Builtin(Builtin::IntoDyn, args) if value.ty == Type::Dyn => {
                return self.word_content(&args[0]);
            }
            ExprKind::Local(slot) if value.ty == Type::Dyn => {
                return self
                    .narrowed
                    .word(*slot)
                    .map_or(WordContent::Unknown, WordContent::Known);
            }
            ExprKind::Conditional(_, first, second) if value.ty == Type::Dyn => {
                return match (self.word_content(first), self.word_content(second)) {
                    (WordContent::Known(first), WordContent::Known(second)) => {
                        WordContent::Known(first.union(second))
                    }
                    (WordContent::Outside(ty), _) | (_, WordContent::Outside(ty)) => {
                        WordContent::Outside(ty)
                    }
                    _ => WordContent::Unknown,
                };
            }
            ExprKind::Scope { value: inner, .. } if value.ty == Type::Dyn => {
                return self.word_content(inner);
            }
            _ => {}
        }
        if let Some(word) = Self::dyn_operand(value) {
            return self.word_content(word);
        }
        match value.ty {
            Type::Dyn | Type::ObjectValue | Type::PythonObject => WordContent::Unknown,
            ty => self
                .exact_members(ty)
                .map_or(WordContent::Outside(ty), WordContent::Known),
        }
    }

    /// Refuses a value whose exact type is none of the members `annotation`
    /// declares. A value only the running program knows is checked where the word
    /// is unwrapped.
    fn check_word_content(
        &self,
        value: &Expr,
        declared: WordMembers,
        annotation: &str,
        at: &impl Ranged,
    ) -> Result<(), String> {
        let actual = match self.word_content(value) {
            WordContent::Unknown => return Ok(()),
            WordContent::Known(members) if Self::admitted(declared).contains(members) => {
                return Ok(());
            }
            WordContent::Known(members) => members.describe(),
            WordContent::Outside(ty) => self.type_name(ty),
        };
        Err(Diagnostic::exact_type(self.source, at, annotation, actual).into())
    }

    /// Checks a value stored in the local `slot` against the members its annotation
    /// declares, if it declares any.
    pub(super) fn check_word_store(
        &self,
        slot: usize,
        value: &Expr,
        at: &impl Ranged,
    ) -> Result<(), String> {
        let Some(annotation) = self.word_annotations.get(&slot) else {
            return Ok(());
        };
        let declared = self
            .narrowed
            .declared(slot)
            .expect("an annotated word has declared members");
        self.check_word_content(value, declared, annotation, at)
    }

    /// Checks an argument against the members the parameter's annotation declares.
    pub(super) fn check_word_argument(
        &self,
        value: &Expr,
        declaration: TypeDeclaration,
        at: TextRange,
    ) -> Result<(), String> {
        let Some((declared, annotation)) = self
            .graph
            .word_members(declaration.module, declaration.annotation)
        else {
            return Ok(());
        };
        self.check_word_content(value, declared, annotation, &at)
    }

    /// An assignment replaces what the declared word in `slot` can hold with what
    /// the assigned value can be.
    pub(super) fn assigned_word(&mut self, slot: usize, value: &Expr) {
        let Some(declared) = self.narrowed.declared(slot) else {
            return;
        };
        if let WordContent::Known(members) = self.word_content(value) {
            let members = Self::as_declared(declared, members);
            if declared.contains(members) {
                self.narrowed.restrict(slot, members);
            }
        }
    }

    /// The local an operation selects on: the receiver of a method call, a
    /// positional argument of a call, the subscripted value or an operand of a
    /// binary operation or comparison, when it is a name bound to a declared word
    /// that can still hold several members. A name reads its local without effect,
    /// so reading it once per test and once in the taken arm changes nothing.
    pub(super) fn member_operand(
        &self,
        expression: &ast::Expr,
    ) -> Option<(usize, WordMembers, bool)> {
        if !self.narrowed.has_words() {
            return None;
        }
        let word = |operand: &ast::Expr| {
            let name = operand.as_name_expr()?;
            let slot = *self.names.get(name.id.as_str())?;
            if self.locals[slot] != Type::Dyn || !self.assigned.contains(&slot) {
                return None;
            }
            let members = self.narrowed.word(slot)?;
            (members.len() > 1
                && !narrowing::expression_assignments(expression).contains(name.id.as_str()))
            .then_some((slot, members))
        };
        let found = match expression {
            ast::Expr::Call(call) => {
                if let ast::Expr::Attribute(attribute) = call.func.as_ref() {
                    if let Some((slot, members)) = word(&attribute.value) {
                        return Some((slot, members, true));
                    }
                }
                call.arguments.args.iter().find_map(word)
            }
            ast::Expr::Subscript(subscript) => word(&subscript.value),
            ast::Expr::BinOp(binary) => word(&binary.left).or_else(|| word(&binary.right)),
            ast::Expr::Compare(compare) => compare.operands.iter().find_map(word),
            _ => None,
        };
        found.map(|(slot, members)| (slot, members, false))
    }

    /// The operand an operation evaluates first, when it is an attribute read: the
    /// receiver of a method call, the first argument of a call of a name, the
    /// subscripted value or the first operand of a binary operation or comparison.
    /// Reading it into a local before the operation keeps the order of evaluation.
    pub(super) fn first_attribute_operand(expression: &ast::Expr) -> Option<&ast::ExprAttribute> {
        match expression {
            ast::Expr::Call(call) => match call.func.as_ref() {
                ast::Expr::Attribute(method) => method.value.as_attribute_expr(),
                ast::Expr::Name(_) => call.arguments.args.first()?.as_attribute_expr(),
                _ => None,
            },
            ast::Expr::Subscript(subscript) => subscript.value.as_attribute_expr(),
            ast::Expr::BinOp(binary) => binary.left.as_attribute_expr(),
            ast::Expr::Compare(compare) => compare.operands.first()?.as_attribute_expr(),
            _ => None,
        }
    }

    /// Selects on a field declared by a union of built-in types, after the word
    /// itself refused the operation: the field is read once into a local that
    /// holds its declared members, and each arm reads that local in its place.
    pub(super) fn member_field_switch(
        &mut self,
        expression: &ast::Expr,
        operand: &ast::ExprAttribute,
        refusal: Failure,
        lower: &mut dyn FnMut(&mut Self) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let Ok(value) = self.expr(&ast::Expr::Attribute(operand.clone())) else {
            return Err(refusal);
        };
        let declared = Self::dyn_operand(&value).and_then(|word| {
            let ExprKind::Field(receiver, _) = &word.without_location().kind else {
                return None;
            };
            let Type::Class(class) = receiver.ty else {
                return None;
            };
            let (field, ty) = self.declared_field(class, operand.attr.as_str())?;
            let field = &self.classes.declarations.definitions[class].fields[field];
            let (members, annotation) = self
                .graph
                .word_members(field.module, field.annotation.range())?;
            (ty == Type::Dyn && members.len() > 1)
                .then(|| (word.clone(), members, Arc::<str>::from(annotation)))
        });
        let Some((word, members, annotation)) = declared else {
            return Err(refusal);
        };
        let slot = self.hidden(Type::Dyn);
        self.assigned.insert(slot);
        self.narrowed.declare(slot, members);
        self.word_annotations.insert(slot, annotation);
        self.member_fields.push((operand.range(), slot));
        let value = self.member_switch(expression, slot, members, Some(refusal), lower);
        self.member_fields.pop();
        Ok(Expr::scope(
            vec![Statement::Assign(slot, word)],
            value?,
            vec![slot],
        ))
    }

    /// The local that stands for the field an enclosing switch selects on.
    pub(super) fn member_field(&self, expression: &ast::Expr) -> Option<usize> {
        let range = expression.range();
        self.member_fields
            .iter()
            .rev()
            .find(|(field, _)| *field == range)
            .map(|(_, slot)| *slot)
    }

    /// Lowers one expression once per member the word in `slot` can hold, each
    /// time as if the word had that exact type, and selects the arm by the tag of
    /// the word. The last arm takes every other layout: its reads unwrap the word
    /// and raise TypeError naming the annotation if it holds none of the members.
    pub(super) fn member_switch(
        &mut self,
        expression: &ast::Expr,
        slot: usize,
        members: WordMembers,
        refusal: Option<Failure>,
        lower: &mut dyn FnMut(&mut Self) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        // The text of a refusal, to tell one a member causes from one it does not.
        let text = |failure: &Failure| {
            let mut text = None;
            let _ = failure.clone().map_message(|message| {
                text = Some(message.clone());
                message
            });
            text
        };
        let unselected = refusal.as_ref().and_then(text);
        let annotation = self
            .word_annotations
            .get(&slot)
            .cloned()
            .expect("a declared word has its annotation");
        if members.len() > SWITCH_LIMIT {
            return Err(error(
                self.source,
                expression,
                &format!(
                    "an operation on a value declared `{annotation}` selects among at most \
                     {SWITCH_LIMIT} types and this value can be any of {}; test it with \
                     isinstance first",
                    members.len()
                ),
            ));
        }
        let mut arms = Vec::new();
        for member in members.iter() {
            let one = WordMembers::of(member).expect("a member is a declared type");
            self.narrowed.restrict(slot, one);
            let arm = lower(self);
            self.narrowed.restrict(slot, members);
            let arm = match arm {
                Ok(arm) => arm,
                // The operation fails the same way whatever the word holds.
                Err(failure) if unselected.is_some() && text(&failure) == unselected => {
                    return Err(refusal.unwrap_or(failure));
                }
                Err(failure) => {
                    return Err(failure.map_message(|message| {
                        format!(
                            "{message} (when the value declared `{annotation}` is `{}`)",
                            one.describe()
                        )
                    }));
                }
            };
            arms.push((member, arm));
        }
        // One common result keeps its type; differing results travel as the word.
        let result = {
            let first = arms[0].1.ty;
            if arms.iter().all(|(_, arm)| arm.ty == first) {
                first
            } else {
                Type::Dyn
            }
        };
        let (_, last) = arms.pop().expect("a switch has several arms");
        let mut value = self.coerce(last, result, expression)?;
        while let Some((member, arm)) = arms.pop() {
            let arm = self.coerce(arm, result, expression)?;
            let test = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::IsInstance(vec![InstanceType::Exact(member)]),
                    vec![self.local(slot)],
                ),
            };
            value = if result == Type::None {
                Expr::scope(
                    vec![Statement::If(
                        test,
                        vec![Statement::Expr(arm)],
                        vec![Statement::Expr(value)],
                    )],
                    Expr::none(),
                    Vec::new(),
                )
            } else {
                Expr {
                    ty: result,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(arm), Box::new(value)),
                }
            };
        }
        Ok(value)
    }
}
