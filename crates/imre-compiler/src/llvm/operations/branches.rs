//! Branch plans and ownership transfers for short-circuit expressions.
use super::{Emitter, Operand, Ownership, Value, ValueJoin};
use crate::ir::control::{Context, Depth, Step, Steps, Target, needs_truth_plan, steps};
use crate::ir::{Expr, ExprKind, TruthPredicate, Type};
/// A logical plan owns the short-circuit edges and the selected value join.
struct Logical {
    labels: Vec<String>,
    result: ResultEdges,
}

enum ResultEdges {
    Branch(String, String),
    Value {
        done: String,
        join: ValueJoin,
        result_type: Type,
    },
}

impl Logical {
    fn branch(code: &mut Emitter, steps: Steps<'_>, yes: &str, no: &str) {
        Self::emit(
            code,
            steps,
            ResultEdges::Branch(yes.to_owned(), no.to_owned()),
        );
    }

    fn value(code: &mut Emitter, steps: Steps<'_>, result_type: Type) -> Value {
        let done = code.body().name("logical");
        Self::emit(
            code,
            steps,
            ResultEdges::Value {
                done,
                join: ValueJoin::default(),
                result_type,
            },
        )
        .expect("a selected operand reaches the join")
    }

    /// Request each input on its own CFG edge. The last operand in value context
    /// is returned directly, without a truth callback.
    fn emit(code: &mut Emitter, steps: Steps<'_>, result: ResultEdges) -> Option<Value> {
        let body = code.body();
        let labels = (1..steps.0.len()).map(|_| body.name("logical")).collect();
        let mut logical = Self { labels, result };
        for (i, step) in steps.0.iter().enumerate().rev() {
            if let Some(block) = logical.labels.get(i) {
                code.body().start(block);
            }
            logical.accept(code, step);
        }
        match logical.result {
            ResultEdges::Branch(..) => None,
            ResultEdges::Value { done, join, .. } => {
                let body = code.body();
                body.start(&done);
                join.finish(body)
            }
        }
    }

    fn accept(&mut self, code: &mut Emitter, input: &Step<'_>) {
        let (t, f) = (input.yes, input.no);
        let label = |target, yes, no| match target {
            Target::Step(i) => self.labels[i].as_str(),
            Target::Yes => yes,
            Target::No => no,
        };
        let (done, join, result_type) = match &mut self.result {
            ResultEdges::Branch(yes, no) => {
                let bit = match input.predicate {
                    None => code.test_operand(input.value),
                    Some(predicate) => {
                        let (value, bit) = code.logical_operand(input.value, Some(predicate));
                        code.release_operand(&value);
                        bit
                    }
                };
                code.body()
                    .branch(&bit, label(t, yes, no), label(f, yes, no));
                return;
            }
            ResultEdges::Value {
                done,
                join,
                result_type,
            } => (done, join, result_type),
        };
        let yes = label(t, done, done);
        let no = label(f, done, done);
        if yes == done && no == done {
            let value = code.expr(input.value);
            code.forget(&value);
            join.jump(code.body(), done, value);
            return;
        }
        let take = yes == done;
        let (value, truth) = code.logical_operand(input.value, input.predicate);
        if yes != done && no != done {
            code.release_operand(&value);
            code.body().branch(&truth, yes, no);
            return;
        }
        code.forget(&value.value);
        let next = if take { no } else { yes };
        // A pure i1 can enter the join directly; there is no cleanup on its
        // continuation. Other values transfer ownership exclusively on selection.
        if value.value.ty == Type::Bool && *result_type == Type::Bool {
            let owned = code.own_operand(value);
            join.incoming(code.body(), owned);
            code.body().branch(&truth, yes, no);
            return;
        }
        let discard = code.body().name("logical");
        let keep = code.body().name("logical");
        if take {
            code.body().branch(&truth, &keep, &discard);
        } else {
            code.body().branch(&truth, &discard, &keep);
        }
        code.body().start(&discard);
        code.release_operand(&value);
        code.body().jump(next);
        code.body().start(&keep);
        let input = code.own_operand(value);
        let value = code.selected_operand(input, *result_type, take);
        code.forget(&value);
        join.jump(code.body(), done, value);
    }
}

impl Emitter<'_, '_> {
    pub(in crate::llvm) fn test_operand(&mut self, expr: &Expr) -> String {
        if let ExprKind::Bool(value) = expr.kind {
            return value.to_string();
        }
        let value = self.operand(expr);
        let bit = self.operand_truth(&value.value);
        self.release_operand(&value);
        bit
    }

    fn operand_truth(&mut self, value: &Value) -> String {
        if value.ty == Type::Bool {
            value.operand.clone()
        } else {
            self.truth(value).operand
        }
    }

    pub(in crate::llvm) fn select_value(
        &mut self,
        branch: impl FnOnce(&mut Self, &str, &str),
        yes: impl FnOnce(&mut Self) -> Value,
        no: impl FnOnce(&mut Self) -> Value,
    ) -> Value {
        ValueJoin::select(
            self,
            Self::body,
            branch,
            |code| {
                let value = yes(code);
                code.forget(&value);
                value
            },
            |code| {
                let value = no(code);
                code.forget(&value);
                value
            },
        )
        .expect("expression has a normal result")
    }

    pub(crate) fn branch_condition(&mut self, expr: &Expr, yes: &str, no: &str) {
        if let Some(value) = self.native_boolean(expr) {
            let bit = self.operand_truth(&value);
            self.release(&value);
            self.body().branch(&bit, yes, no);
            return;
        }
        if !needs_truth_plan(expr) {
            let bit = self.test_operand(expr);
            self.body().branch(&bit, yes, no);
            return;
        }
        let depth = Self::logical_depth(expr);
        Logical::branch(self, steps(expr, Context::Condition, depth), yes, no);
    }

    fn logical_operand(
        &mut self,
        expr: &Expr,
        predicate: Option<&TruthPredicate>,
    ) -> (Operand, String) {
        let value = self.operand(expr);
        let Some(predicate) = predicate else {
            let truth = self.operand_truth(&value.value);
            return (value, truth);
        };
        let slot = predicate.receiver;
        let receiver = self.own_operand(value);
        debug_assert_eq!(receiver.ty, self.locals[slot]);
        self.push_slot_cleanup(&[slot]);
        self.store(slot, &receiver);
        let truth = self.expr(&predicate.condition);
        self.cleanups.pop();
        (
            Operand {
                value: self.take_slot(slot),
                ownership: Ownership::Owned,
            },
            truth.operand,
        )
    }

    fn logical_depth(expr: &Expr) -> Depth {
        if expr.ty == Type::Bool && matches!(&expr.kind, ExprKind::Boolean(..)) {
            Depth::Root
        } else {
            Depth::All
        }
    }

    fn logical_value(&mut self, expr: &Expr) -> Value {
        Logical::value(
            self,
            steps(expr, Context::Value, Self::logical_depth(expr)),
            expr.ty,
        )
    }

    pub(super) fn conditional_value(&mut self, test: &Expr, yes: &Expr, no: &Expr) -> Value {
        if !self.plain_native
            && let Some(value) = self.absolute_choice(test, yes, no)
        {
            return value;
        }
        self.select_value(
            |code, t, f| code.branch_condition(test, t, f),
            |code| code.expr(yes),
            |code| code.expr(no),
        )
    }

    fn native_boolean(&mut self, expr: &Expr) -> Option<Value> {
        match &expr.kind {
            ExprKind::BooleanValue(and, left, right, None) => {
                let truth = self.module.types.truthiness(left.ty)?;
                let value = self.operand(left);
                if truth == *and {
                    self.release_operand(&value);
                    return Some(self.expr(right));
                }
                let owned = self.own_operand(value);
                Some(self.selected_operand(owned, expr.ty, truth))
            }
            ExprKind::Boolean(and, values) if !self.plain_native => {
                self.boolean_specialization(*and, values)
            }
            _ => None,
        }
    }

    pub(super) fn boolean_expression(&mut self, expr: &Expr) -> Value {
        self.native_boolean(expr)
            .unwrap_or_else(|| self.logical_value(expr))
    }
}
