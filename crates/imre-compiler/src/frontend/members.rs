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

/// Why an operation could not select among the members of a word.
struct MemberRefusal {
    failure: Failure,
    cause: RefusalCause,
}

enum RefusalCause {
    /// The arm for this member of the annotation does not check; another does,
    /// or fails differently.
    Member(Type, Arc<str>),
    /// Every arm fails the same way: the operation is refused whatever the word
    /// holds.
    Every,
    /// The switch itself is refused, or its lowering is not finished.
    Whole,
}

/// The message of a refusal.
fn refusal_text(failure: &Failure) -> Option<String> {
    let mut text = None;
    let _ = failure.clone().map_message(|message| {
        text = Some(message.clone());
        message
    });
    text
}

impl MemberRefusal {
    fn whole(failure: Failure) -> Self {
        Self {
            failure,
            cause: RefusalCause::Whole,
        }
    }

    /// The refusal to report, given what the word itself answered without a
    /// switch. An operation refused for the same reason whatever the word holds
    /// keeps the refusal of the word; otherwise the refusal names the member.
    fn or_unselected(self, unselected: Failure) -> Failure {
        match self.cause {
            RefusalCause::Member(member, annotation) => self.failure.map_message(|message| {
                let member =
                    WordMembers::of(member).map_or_else(String::new, WordMembers::describe);
                format!("{message} (when the value declared `{annotation}` is `{member}`)")
            }),
            RefusalCause::Every => unselected,
            RefusalCause::Whole => self.failure,
        }
    }
}

impl Checker<'_> {
    /// Whether a word that declares `declared` holds a value of the exact type
    /// `member`. `bool` is an `int` in Python, and the unwrapping of an `int`
    /// member accepts it.
    pub(super) fn word_admits(declared: WordMembers, member: Type) -> bool {
        let has = |ty| WordMembers::of(ty).is_some_and(|one| declared.contains(one));
        has(member) || member == Type::Bool && has(Type::Int)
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
        if let Some((members, _)) = self.declared_value(value) {
            return WordContent::Known(members);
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
    pub(super) fn check_word_content(
        &self,
        value: &Expr,
        declared: WordMembers,
        annotation: &str,
        at: &impl Ranged,
    ) -> Result<(), String> {
        let actual = match self.word_content(value) {
            WordContent::Unknown => return Ok(()),
            WordContent::Known(members)
                if members
                    .iter()
                    .all(|member| Self::word_admits(declared, member)) =>
            {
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
    /// the assigned value can be: every member the value can be is a member of
    /// the union, as `union_member` answers for a single store.
    pub(super) fn assigned_word(&mut self, slot: usize, value: &Expr) {
        let Some(declared) = self.narrowed.declared(slot) else {
            self.inferred_word(slot, value);
            return;
        };
        if let WordContent::Known(members) = self.word_content(value)
            && members.iter().all(|member| self.union_member(slot, member))
        {
            self.narrowed
                .restrict(slot, Self::as_declared(declared, members));
        }
    }

    /// The members and the annotation of a value that some annotation declares as a
    /// word: a field, or the result of a function or method.
    pub(super) fn declared_value(&self, value: &Expr) -> Option<(WordMembers, Arc<str>)> {
        let word = Self::dyn_operand(value).unwrap_or(value);
        if word.ty != Type::Dyn {
            return None;
        }
        let (members, annotation) = match &word.without_location().kind {
            ExprKind::Call(function, _) => self.graph.word_return(*function)?,
            ExprKind::Field(receiver, index) => {
                let Type::Class(class) = receiver.ty else {
                    return None;
                };
                let field = self.classes.declarations.definitions[class]
                    .fields
                    .get(*index)?;
                if self.classes.fields[class].get(*index) != Some(&Type::Dyn) {
                    return None;
                }
                self.graph
                    .word_members(field.module, field.annotation.range())?
            }
            _ => return None,
        };
        Some((members, Arc::from(annotation)))
    }

    /// The members of a value that is a word, with the annotation that declares
    /// them, or the members themselves as an annotation spells them.
    pub(super) fn carried_members(&self, value: &Expr) -> Option<(WordMembers, Arc<str>)> {
        if let Some(declared) = self.declared_value(value) {
            return Some(declared);
        }
        let word = Self::dyn_operand(value).unwrap_or(value);
        match self.word_content(word) {
            WordContent::Known(members) if word.ty == Type::Dyn => {
                Some((members, Arc::from(members.describe())))
            }
            _ => None,
        }
    }

    /// The two arms of a conditional as words, when one is a word and both can
    /// only be members: the conditional is then a word of those members.
    pub(super) fn word_arms(&self, yes: &Expr, no: &Expr) -> Option<(Expr, Expr)> {
        let word = |value: &Expr| Self::dyn_operand(value).unwrap_or(value).clone();
        let (yes, no) = (word(yes), word(no));
        let known = |value: &Expr| matches!(self.word_content(value), WordContent::Known(_));
        ((yes.ty == Type::Dyn || no.ty == Type::Dyn)
            && yes.ty != Type::ObjectValue
            && no.ty != Type::ObjectValue
            && known(&yes)
            && known(&no))
        .then_some((yes, no))
    }

    /// The word behind a value that can be any of several members. A local bound
    /// to it holds the word, and `inferred_word` records the members.
    pub(super) fn carried_word(&self, value: &Expr) -> Option<Expr> {
        if self.module_scope {
            return None;
        }
        let (members, _) = self.carried_members(value)?;
        (members.len() > 1).then(|| Self::dyn_operand(value).unwrap_or(value).clone())
    }

    /// An unannotated local that holds a word holds, until it is bound again,
    /// the members of the value it was bound to.
    fn inferred_word(&mut self, slot: usize, value: &Expr) {
        if self.module_scope || self.locals.get(slot) != Some(&Type::Dyn) {
            return;
        }
        if let WordContent::Known(members) = self.word_content(value) {
            self.narrowed.infer(slot, members);
        }
    }

    /// The annotation the word in `slot` is read against: the one written for a
    /// declared word, or the members an unannotated word was last bound to.
    pub(super) fn word_annotation(&self, slot: usize) -> Option<Arc<str>> {
        self.word_annotations.get(&slot).cloned().or_else(|| {
            self.narrowed
                .inferred(slot)
                .map(|members| Arc::from(members.describe()))
        })
    }

    /// The local an operation selects on: the receiver of a method call, a
    /// positional argument of a call, the subscripted value or an operand of a
    /// binary operation or comparison, when it is a name bound to a declared word
    /// that can still hold several members. A name reads its local without effect,
    /// so reading it once per test and once in the taken arm changes nothing.
    ///
    /// The flag says whether the operation selects before it asks the word. An
    /// operation whose result depends on the member does, so that each arm keeps
    /// its exact result. A call that passes the word on, a test of what the word
    /// holds and a built-in that reads any value ask the word first.
    fn member_operand(&self, expression: &ast::Expr) -> Option<(usize, WordMembers, bool)> {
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
        match expression {
            ast::Expr::Call(call) => {
                if let ast::Expr::Attribute(attribute) = call.func.as_ref() {
                    if let Some((slot, members)) = word(&attribute.value) {
                        return Some((slot, members, true));
                    }
                }
                if ["isinstance", "issubclass"]
                    .into_iter()
                    .any(|test| self.unshadowed_builtin(&call.func, test))
                {
                    return None;
                }
                let converts = [
                    "str",
                    "bytes",
                    "bytearray",
                    "int",
                    "float",
                    "type",
                    "ord",
                    "list",
                    "tuple",
                    "sorted",
                ]
                .into_iter()
                .any(|name| self.unshadowed_builtin(&call.func, name));
                let (slot, members) = call.arguments.args.iter().find_map(word)?;
                Some((slot, members, converts))
            }
            ast::Expr::Subscript(subscript) => {
                let (slot, members) = word(&subscript.value)?;
                Some((slot, members, true))
            }
            ast::Expr::BinOp(binary) => {
                let (slot, members) = word(&binary.left).or_else(|| word(&binary.right))?;
                Some((slot, members, true))
            }
            ast::Expr::Compare(compare)
                if !compare
                    .ops
                    .iter()
                    .any(|op| matches!(op, CmpOp::Is | CmpOp::IsNot)) =>
            {
                let (slot, members) = compare.operands.iter().find_map(word)?;
                Some((slot, members, false))
            }
            _ => None,
        }
    }

    /// Whether lowering `expression` as an operation may select among the members
    /// of a declared word: only in a program that declares one.
    pub(super) fn may_select(&self, expression: &ast::Expr) -> bool {
        self.graph.declares_words()
            && (self.member_operand(expression).is_some()
                || Self::first_declared_operand(expression).is_some())
    }

    /// Lowers one operation, selecting on a declared word among its operands where
    /// the operation depends on what the word holds.
    pub(super) fn selected_operation(&mut self, expression: &ast::Expr) -> Result<Expr, String> {
        let lower = &mut |checker: &mut Self| checker.fixed_operation(expression);
        if let Some((slot, members, select_first)) = self.member_operand(expression) {
            let state = self.local_state();
            if !select_first {
                let unselected = match self.fixed_operation(expression) {
                    Err(unselected @ Failure::Diagnostic(_)) => unselected,
                    done => return done,
                };
                self.restore_state(state);
                return self
                    .member_switch(expression, slot, members, lower)
                    .map_err(|refusal| refusal.or_unselected(unselected));
            }
            let refusal = match self.member_switch(expression, slot, members, lower) {
                Ok(value) => return Ok(value),
                Err(refusal) if !matches!(refusal.failure, Failure::Diagnostic(_)) => {
                    return Err(refusal.failure);
                }
                Err(refusal) => refusal,
            };
            // The word itself may still answer for every value it holds.
            self.restore_state(state);
            return match self.fixed_operation(expression) {
                Err(unselected @ Failure::Diagnostic(_)) => Err(refusal.or_unselected(unselected)),
                done => done,
            };
        }
        let Some(field) = Self::first_declared_operand(expression) else {
            return self.fixed_operation(expression);
        };
        let state = self.local_state();
        match self.fixed_operation(expression) {
            Err(unselected @ Failure::Diagnostic(_)) if !self.graph.strict() => {
                self.restore_state(state);
                self.member_field_switch(expression, field, unselected, lower)
            }
            done => done,
        }
    }

    /// The operand an operation evaluates first, when it is an attribute read: the
    /// receiver of a method call, the first argument of a call of a name, the
    /// subscripted value or the first operand of a binary operation or comparison.
    /// Reading it into a local before the operation keeps the order of evaluation.
    pub(super) fn first_declared_operand(expression: &ast::Expr) -> Option<&ast::Expr> {
        let first = match expression {
            ast::Expr::Call(call) => match call.func.as_ref() {
                ast::Expr::Attribute(method) => &*method.value,
                ast::Expr::Name(_) => call.arguments.args.first()?,
                _ => return None,
            },
            ast::Expr::Subscript(subscript) => &*subscript.value,
            ast::Expr::BinOp(binary) => &*binary.left,
            ast::Expr::Compare(compare) => compare.operands.first()?,
            _ => return None,
        };
        // A field or property read or a call, which an annotation can declare, or
        // a subscript, whose result can differ by member.
        matches!(
            first,
            ast::Expr::Attribute(_) | ast::Expr::Call(_) | ast::Expr::Subscript(_)
        )
        .then_some(first)
    }

    /// Selects on a field declared by a union of built-in types, after the word
    /// itself refused the operation: the field is read once into a local that
    /// holds its declared members, and each arm reads that local in its place.
    pub(super) fn member_field_switch(
        &mut self,
        expression: &ast::Expr,
        operand: &ast::Expr,
        refusal: Failure,
        lower: &mut dyn FnMut(&mut Self) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let Ok(value) = self.expr(operand) else {
            return Err(refusal);
        };
        let declared = self
            .carried_members(&value)
            .filter(|(members, _)| members.len() > 1);
        let Some((members, annotation)) = declared else {
            return Err(refusal);
        };
        let word = Self::dyn_operand(&value).unwrap_or(&value).clone();
        let slot = self.hidden(Type::Dyn);
        self.assigned.insert(slot);
        self.narrowed.declare(slot, members);
        self.word_annotations.insert(slot, annotation);
        self.member_fields.push((operand.range(), slot));
        let value = self.member_switch(expression, slot, members, lower);
        self.member_fields.pop();
        let value = value.map_err(|selected| selected.or_unselected(refusal))?;
        Ok(Expr::scope(
            vec![Statement::Assign(slot, word)],
            value,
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

    /// A loop over a name bound to a word of several members is lowered once per
    /// member, as if the word had that exact type, and the tag of the word selects
    /// the loop. The loops share the locals they bind, so the members have to
    /// yield one type; a body that defines a function, yields or awaits is lowered
    /// once only, with the word as it is.
    pub(super) fn member_iteration(
        &mut self,
        loop_: &ast::StmtFor,
    ) -> Result<Option<statements::Block>, String> {
        let ast::Expr::Name(name) = &*loop_.iter else {
            return Ok(None);
        };
        if loop_.is_async || self.registered.is_some() {
            return Ok(None);
        }
        let Some(&slot) = self.names.get(name.id.as_str()) else {
            return Ok(None);
        };
        if self.locals[slot] != Type::Dyn || !self.assigned.contains(&slot) {
            return Ok(None);
        }
        let Some(members) = self
            .narrowed
            .word(slot)
            .filter(|members| (2..=SWITCH_LIMIT).contains(&members.len()))
        else {
            return Ok(None);
        };
        if lowered_once(&loop_.body) || lowered_once(&loop_.orelse) {
            return Ok(None);
        }
        let members: Vec<Type> = members.iter().collect();
        let annotation = self
            .word_annotation(slot)
            .expect("a word with members has its annotation");
        self.member_loops(loop_, slot, &members, &annotation)
            .map(Some)
    }

    fn member_loops(
        &mut self,
        loop_: &ast::StmtFor,
        slot: usize,
        members: &[Type],
        annotation: &str,
    ) -> Result<statements::Block, String> {
        let (&member, rest) = members.split_first().expect("a loop has a member");
        let one = WordMembers::of(member).expect("a member is a declared type");
        let named = |failure: Failure| {
            failure.map_message(|message| {
                format!(
                    "{message} (when the value declared `{annotation}` is `{}`)",
                    one.describe()
                )
            })
        };
        if rest.is_empty() {
            self.narrowed.restrict(slot, one);
            return self.iteration(loop_, true).map_err(named);
        }
        let before = self.local_state();
        let mut joined = None;
        self.narrowed.restrict(slot, one);
        let (taken, falls) = self.iteration(loop_, true).map_err(named)?;
        if falls {
            self.merge_exit(&mut joined);
        }
        self.restore_state(before);
        let others = rest.iter().fold(WordMembers::EMPTY, |all, other| {
            all.union(WordMembers::of(*other).expect("a member is a declared type"))
        });
        self.narrowed.restrict(slot, others);
        let (other, other_falls) = self.member_loops(loop_, slot, rest, annotation)?;
        if other_falls {
            self.merge_exit(&mut joined);
        }
        let falls = joined.is_some();
        if let Some(joined) = joined {
            self.restore_state(joined);
        }
        let test = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(
                Builtin::IsInstance(vec![InstanceType::Exact(member)]),
                vec![self.local(slot)],
            ),
        };
        Ok((vec![Statement::If(test, taken, other)], falls))
    }

    /// Lowers one expression once per member the word in `slot` can hold, each
    /// time as if the word had that exact type, and selects the arm by the tag of
    /// the word. The last arm takes every other layout: its reads unwrap the word
    /// and raise TypeError naming the annotation if it holds none of the members.
    fn member_switch(
        &mut self,
        expression: &ast::Expr,
        slot: usize,
        members: WordMembers,
        lower: &mut dyn FnMut(&mut Self) -> Result<Expr, String>,
    ) -> StdResult<Expr, MemberRefusal> {
        let annotation = self
            .word_annotation(slot)
            .expect("a word with members has its annotation");
        if members.len() > SWITCH_LIMIT {
            return Err(MemberRefusal::whole(error(
                self.source,
                expression,
                &format!(
                    "an operation on a value declared `{annotation}` selects among at most \
                     {SWITCH_LIMIT} types and this value can be any of {}; test it with \
                     isinstance first",
                    members.len()
                ),
            )));
        }
        let mut arms = Vec::new();
        let mut refused: Vec<(Type, Failure)> = Vec::new();
        for member in members.iter() {
            let one = WordMembers::of(member).expect("a member is a declared type");
            self.narrowed.restrict(slot, one);
            let arm = lower(self);
            self.narrowed.restrict(slot, members);
            match arm {
                Ok(arm) => arms.push((member, arm)),
                // The other arms tell a refusal of this member from one of the
                // operation.
                Err(failure @ Failure::Diagnostic(_)) => refused.push((member, failure)),
                Err(pending) => return Err(MemberRefusal::whole(pending)),
            }
        }
        if !refused.is_empty() {
            let text = refusal_text(&refused[0].1);
            let every = arms.is_empty()
                && refused
                    .iter()
                    .all(|(_, failure)| refusal_text(failure) == text);
            let (member, failure) = refused.swap_remove(0);
            return Err(MemberRefusal {
                failure,
                cause: if every {
                    RefusalCause::Every
                } else {
                    RefusalCause::Member(member, annotation)
                },
            });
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
        let whole = MemberRefusal::whole;
        let (_, last) = arms.pop().expect("a switch has several arms");
        let mut value = self.coerce(last, result, expression).map_err(whole)?;
        while let Some((member, arm)) = arms.pop() {
            let arm = self.coerce(arm, result, expression).map_err(whole)?;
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

/// Whether a loop body holds what is lowered once only: a definition, or a point
/// where the function suspends.
fn lowered_once(body: &[ast::Stmt]) -> bool {
    use ast::visitor::{Visitor, walk_expr, walk_stmt};

    struct Finder(bool);
    impl<'a> Visitor<'a> for Finder {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            if matches!(stmt, ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)) {
                self.0 = true;
            } else {
                walk_stmt(self, stmt);
            }
        }

        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if matches!(
                expr,
                ast::Expr::Lambda(_)
                    | ast::Expr::Yield(_)
                    | ast::Expr::YieldFrom(_)
                    | ast::Expr::Await(_)
            ) {
                self.0 = true;
            } else {
                walk_expr(self, expr);
            }
        }
    }
    let mut finder = Finder(false);
    finder.visit_body(body);
    finder.0
}
