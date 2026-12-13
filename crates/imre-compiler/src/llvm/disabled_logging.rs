//! Skip pure argument construction for disabled native logger levels.
//! The receiver stays eager. All remaining captures must be private, and
//! every operation, including transitive callees, must pass the check.

use super::*;
use ir::{LogOperation, Node};

struct Arguments<'a> {
    module: &'a Module,
    clear: &'a [usize],
    integers: Vec<Expr>,
    budget: usize,
}

// Rebase a callee's field chain at the original argument. An optional
// receiver may only be unwrapped in an unconditional top-level argument.
// Under a branch it might be absent when we test the integer tags.
fn projection(expr: &Expr, param: Option<(usize, &Expr)>) -> Option<Expr> {
    let kind = match &expr.kind {
        ExprKind::Local(slot) => match param {
            Some((id, arg)) if id == *slot => return Some(arg.clone()),
            None => ExprKind::Local(*slot),
            _ => return None,
        },
        ExprKind::Field(owner, index) => {
            ExprKind::Field(Box::new(projection(owner, param)?), *index)
        }
        ExprKind::Unwrap(owner)
            if param.is_none()
                && matches!(owner.kind, ExprKind::Local(_))
                && matches!(expr.ty, Type::Class(_) | Type::Tuple(_)) =>
        {
            return Some(expr.clone());
        }
        _ => return None,
    };
    Some(Expr { ty: expr.ty, kind })
}

impl Arguments<'_> {
    fn pure(&mut self, node: Node<'_>, param: Option<(usize, &Expr)>) -> bool {
        if self.budget == 0 {
            return false;
        }
        self.budget -= 1;
        let expr = match node {
            Node::Statement(Statement::Return(_)) => return true,
            Node::Statement(Statement::If(test, ..)) => return test.ty == Type::Bool,
            Node::Statement(Statement::Assign(slot, _)) => {
                return param.is_some_and(|(id, _)| id != *slot);
            }
            Node::Statement(_) => return false,
            Node::Expression(expr) => expr,
        };
        let module = self.module;
        match &expr.kind {
            ExprKind::Local(slot) => param.is_some() || !self.clear.contains(slot),
            ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Field(..) | ExprKind::Unwrap(_) => {
                true
            }
            ExprKind::Int(_) => expr.tagged_integer_literal().is_some(),
            // Inside a callee we can only speculate on fields rooted at
            // its original parameter. At the call site a conditional might
            // instead protect a local that isn't always initialized.
            ExprKind::Conditional(test, ..) => param.is_some() && test.ty == Type::Bool,
            ExprKind::Scope { clear, .. } => param.is_some_and(|(id, _)| !clear.contains(&id)),
            ExprKind::Binary(Binary::Add, _, _, ..) => expr.ty == Type::Str,
            ExprKind::Builtin(op, args) => match (op, args.as_slice()) {
                (Builtin::StrEnumValue | Builtin::IsNone, [_]) | (Builtin::FormatJoin, _) => true,
                (Builtin::FormatField(_), [s]) => s.ty == Type::Str,
                (Builtin::Bool, [v]) => matches!(
                    module.types.payload(v.ty).unwrap_or(v.ty),
                    Type::Str | Type::StrEnum(_) | Type::Int | Type::Bool
                ),
                (Builtin::Str, [v]) if v.ty == Type::Int => {
                    // Large integers can exceed the decimal digit limit.
                    let Some(field) = projection(v, param) else {
                        return v.tagged_integer_literal().is_some();
                    };
                    self.integers.push(field);
                    true
                }
                _ => false,
            },
            ExprKind::Call(id, args) => {
                // Bound call depth as well as transitive work on shared callees.
                self.budget = self.budget.saturating_sub(16);
                let f = &module.functions[*id];
                let ([arg], [slot]) = (args.values.as_slice(), f.params.as_slice()) else {
                    return false;
                };
                if module.recursive_functions.contains(id)
                    || module.source_frames.get(*id).is_some_and(Option::is_some)
                    || module
                        .class_metadata
                        .iter()
                        .any(|m| m.repr_method == Some(*id))
                {
                    return false;
                }
                let Some(root) = projection(arg, param) else {
                    return false;
                };
                ir::all_nodes(&f.body, &mut |node, _| {
                    self.pure(node, Some((*slot, &root)))
                })
            }
            _ => false,
        }
    }
}

impl Emitter<'_, '_> {
    pub(super) fn filtered_message(
        &mut self,
        body: &[Statement],
        event: &Expr,
        clear: &[usize],
    ) -> bool {
        let ExprKind::Conditional(enabled, emit, no) = &event.kind else {
            return false;
        };
        let ExprKind::Builtin(Builtin::Logging(LogOperation::Enabled), inputs) = &enabled.kind
        else {
            return false;
        };
        let ([Statement::Assign(id, _), args @ ..], [logger, level]) = (body, inputs.as_slice())
        else {
            return false;
        };
        if !matches!(no.kind, ExprKind::None)
            || event.ty != Type::None
            || !matches!(logger.kind, ExprKind::Local(slot) if slot == *id)
            || level.tagged_integer_literal().is_none()
            || args.is_empty()
            || clear.len() != body.len()
        {
            return false;
        }
        let mut proof = Arguments {
            module: self.module,
            clear,
            integers: Vec::new(),
            budget: 512,
        };
        for stmt in args {
            let Statement::Assign(slot, value) = stmt else {
                return false;
            };
            if slot == id
                || !clear.contains(slot)
                || !ir::all_operand_nodes(value, None, &mut |node, _| proof.pure(node, None))
            {
                return false;
            }
        }
        self.emit_block(&body[..1]);
        let eager = self.label();
        let done = self.label();
        let checked = proof.integers.split_first().map(|(first, rest)| {
            let mut bits = self.immediate_projection(first).unwrap().operand;
            for field in rest {
                let word = self.immediate_projection(field).unwrap().operand;
                bits = self.instruction(format!("and i64 {bits}, {word}"));
            }
            let tagged = self.instruction(format!("trunc i64 {bits} to i1"));
            let check = self.label();
            self.branch(&tagged, &check, &eager);
            self.start(&check);
            tagged
        });
        self.branch_condition(enabled, &eager, &done);
        self.start(&eager);
        self.emit_block(args);
        // On the wide-integer path even the enabled cache must be untouched
        // until the original argument evaluations succeed.
        if let Some(checked) = checked {
            let late = self.label();
            let send = self.label();
            self.branch(&checked, &send, &late);
            self.start(&late);
            self.branch_condition(enabled, &send, &done);
            self.start(&send);
        }
        let value = self.expr(emit);
        self.release(&value);
        self.jump(&done);
        self.start(&done);
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn decimal_formatting_is_guarded_before_testing_the_level() {
        let source = include_str!("../../../../tests/fixtures/files/logging_arguments.py");
        let code = crate::compile(source, &crate::CompileOptions::default()).unwrap();
        let test = "call i1 @imre_log_is_enabled(";
        // Two distinct checks bracket the key call. Compact numbers take
        // the first, all others take the second after formatting succeeds.
        assert!(code.split("\ndefine ").any(|function| {
            let Some((before, rest)) = function.split_once(test) else {
                return false;
            };
            let Some((between, _)) = rest.split_once(test) else {
                return false;
            };
            before.contains("trunc i64") && between.contains("call ptr @fn_")
        }));
    }
}
