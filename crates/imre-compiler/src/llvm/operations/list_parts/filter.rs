//! A list used only by a length predicate and its successful yield need
//! not exist on a rejected iteration. Probe a short concatenation using
//! lengths alone. A failed guard resumes before the original assignment.
use super::predicate::{Fold, Input, Predicate, guard, local};
use super::{Builtin, Emitter, Expr, ExprKind, Part, Type, collect, omitted};
use crate::ir::{self, Function, Module, ProcessOperation, Statement};

fn filtered(assignment: &Statement, branch: &Statement) -> Option<usize> {
    let Statement::Assign(dst, expr) = assignment else {
        return None;
    };
    let Statement::If(test, yes, no) = branch else {
        return None;
    };
    let ExprKind::Call(_, args) = &test.kind else {
        return None;
    };
    if !matches!(expr.ty, Type::List(_))
        || !no.is_empty()
        || !local(&args.values[*args.order.first()?], *dst)
    {
        return None;
    }
    let [Statement::If(resume, _, _)] = yes.as_slice() else {
        return None;
    };
    let ExprKind::Builtin(Builtin::Process(ProcessOperation::GeneratorYield, _), values) =
        &resume.kind
    else {
        return None;
    };
    matches!(values.as_slice(),[row] if local(row,*dst)).then_some(*dst)
}

/// Every observation must belong to an adjacent assignment, direct test
/// and conditional yield. Counting the whole function catches aliases,
/// captured locals, reads in cleanup and reads on a subsequent iteration.
pub(in crate::llvm) fn filtered_lists(m: &Module, f: &Function) -> Vec<bool> {
    if !f
        .locals
        .iter()
        .any(|&ty| matches!(ty, Type::List(_)) && m.types.element(ty) == Some(Type::ListInt))
    {
        return Vec::new();
    }
    let mut pairs = vec![0usize; f.locals.len()];
    let mut count = |body: &[Statement]| {
        for adjacent in body.windows(2) {
            if let Some(dst) = filtered(&adjacent[0], &adjacent[1]) {
                pairs[dst] += 1;
            }
        }
    };
    count(&f.body);
    ir::walk_statements(&f.body, &mut |statement| match statement {
        Statement::Scope { body, .. } => count(body),
        Statement::If(_, body, orelse)
        | Statement::While(_, body, orelse)
        | Statement::For { body, orelse, .. } => {
            count(body);
            count(orelse);
        }
        _ => {}
    });
    if pairs.iter().all(|&n| n == 0) {
        return Vec::new();
    }
    let (reads, _) = f.local_uses();
    pairs
        .into_iter()
        .zip(reads)
        .map(|(n, uses)| n > 0 && uses == 2 * n)
        .collect()
}

enum Bound {
    Edge,
    Value(Input, i32),
}

impl Bound {
    fn parse(expr: &Expr) -> Option<Self> {
        if omitted(expr) {
            return Some(Self::Edge);
        }
        let ExprKind::Present(v) = &expr.kind else {
            return None;
        };
        // Both operands must pass the signed 32-bit checks below.
        if let Some((slot, offset)) = v.guarded_local_offset() {
            return Some(Self::Value(Input::Local(slot), offset.try_into().ok()?));
        }
        Some(Self::Value(Input::parse(v)?, 0))
    }

    fn emit(&self, code: &mut Emitter<'_, '_>, edge: &str, slow: &str) -> String {
        let Self::Value(value, offset) = self else {
            return edge.into();
        };
        let n = value.emit(code, slow);
        if *offset == 0 {
            n
        } else {
            code.instruction(format!("add nsw i64 {n}, {offset}"))
        }
    }
}

enum Segment {
    Rows(usize, Bound, Bound),
    Row { items: usize, lists: Vec<usize> },
}

impl Segment {
    fn plan(expr: &Expr) -> Option<Vec<Self>> {
        let mut pieces = Vec::new();
        if !collect(expr, Type::ListInt, &mut pieces) || pieces.is_empty() || pieces.len() > 4 {
            return None;
        }
        let mut segments = Vec::new();
        for part in pieces {
            let segment = match part {
                Part::List(Expr {
                    kind: ExprKind::Local(s),
                    ..
                }) => Self::Rows(*s, Bound::Edge, Bound::Edge),
                Part::Slice(
                    Expr {
                        kind: ExprKind::Local(s),
                        ..
                    },
                    a,
                    b,
                ) => Self::Rows(*s, Bound::parse(a)?, Bound::parse(b)?),
                Part::Item(row) => {
                    let mut inner = Vec::new();
                    if !collect(row, Type::Int, &mut inner) {
                        return None;
                    }
                    let mut lists = Vec::new();
                    let mut items = 0;
                    for component in inner {
                        match component {
                            Part::Item(x) if Input::parse(x).is_some() => items += 1,
                            Part::List(Expr {
                                kind: ExprKind::Local(s),
                                ..
                            }) => lists.push(*s),
                            _ => return None,
                        }
                    }
                    Self::Row { lists, items }
                }
                _ => return None,
            };
            segments.push(segment);
        }
        Some(segments)
    }

    fn emit(&self, code: &mut Emitter<'_, '_>, fold: &Fold<'_>, slow: &str) {
        let Self::Rows(src, lo, hi) = self else {
            let Self::Row { items, lists } = self else {
                unreachable!()
            };
            let mut width = items.to_string();
            for &slot in lists {
                let list = code.borrow_slot(slot).operand;
                let n = row_width(code, &list, slow);
                width = code.instruction(format!("add nuw i64 {width}, {n}"));
            }
            let fits = code.instruction(format!("icmp ule i64 {width}, 2147483647"));
            guard(code, fits, slow);
            fold.add(code, &width);
            return;
        };
        let seq = code.borrow_slot(*src).operand;
        code.uses_sequence_layout = true;
        let raw = code.instruction(format!("call i64 @imre_seq_len_fast(ptr {seq})"));
        let n = code.instruction(format!("lshr i64 {raw}, 1"));
        let first = lo.emit(code, "0", slow);
        let stop = hi.emit(code, &n, slow);
        // Unsigned comparisons also exclude negative subscripts. The
        // original concatenation handles clipping and negative endpoints.
        let limit = code.instruction(format!("icmp ule i64 {n}, 64"));
        guard(code, limit, slow);
        let ordered = code.instruction(format!("icmp ule i64 {first}, {stop}"));
        guard(code, ordered, slow);
        let inside = code.instruction(format!("icmp ule i64 {stop}, {n}"));
        guard(code, inside, slow);
        let ptr = code.instruction(format!("call ptr @imre_seq_data_readonly_fast(ptr {seq})"));
        let index = code.entry_alloca("i64");
        code.line(format!("store i64 {first}, ptr {index}"));
        let (head, body, end) = (code.label(), code.label(), code.label());
        code.jump(&head);
        code.start(&head);
        let at = code.instruction(format!("load i64, ptr {index}"));
        let more = code.instruction(format!("icmp ult i64 {at}, {stop}"));
        code.branch(&more, &body, &end);
        code.start(&body);
        let addr = code.instruction(format!("getelementptr inbounds i64, ptr {ptr}, i64 {at}"));
        let word = code.instruction(format!("load i64, ptr {addr}"));
        let row = code.instruction(format!("inttoptr i64 {word} to ptr"));
        let width = row_width(code, &row, slow);
        fold.add(code, &width);
        let next = code.instruction(format!("add nuw i64 {at}, 1"));
        code.line(format!("store i64 {next}, ptr {index}"));
        code.jump(&head);
        code.start(&end);
    }
}

fn row_width(code: &mut Emitter<'_, '_>, row: &str, slow: &str) -> String {
    let raw = code.instruction(format!("call i64 @imre_list_len(ptr {row})"));
    let n = code.instruction(format!("lshr i64 {raw}, 1"));
    let small = code.instruction(format!("icmp ule i64 {n}, 2147483647"));
    guard(code, small, slow);
    n
}

impl Emitter<'_, '_> {
    pub(in crate::llvm) fn filter_row_parts(
        &mut self,
        assign: &Statement,
        branch: &Statement,
    ) -> bool {
        if self.uses_threads || self.has_extensions || self.filtered_lists.is_empty() {
            return false;
        }
        let Some(slot) = filtered(assign, branch) else {
            return false;
        };
        let Statement::Assign(_, expr) = assign else {
            unreachable!()
        };
        let Statement::If(test, yes, _) = branch else {
            unreachable!()
        };
        let ExprKind::Call(id, args) = &test.kind else {
            unreachable!()
        };
        if !self.filtered_lists[slot]
            || self.module.types.element(expr.ty) != Some(Type::ListInt)
            || self.borrowed_locals[slot]
        {
            return false;
        }
        let Some(pieces) = Segment::plan(expr) else {
            return false;
        };
        let Some(predicate) = Predicate::analyze(&self.module.functions[*id], args, slot) else {
            return false;
        };

        let (slow, build, check, accept, end) = (
            self.label(),
            self.label(),
            self.label(),
            self.label(),
            self.label(),
        );
        let known = self.entry_alloca("i1");
        // An interrupt or exhausted recursion budget must still visit
        // the original call site, including its normal traceback path.
        let available = self.instruction("call i1 @imre_recursion_available()");
        guard(self, available, &slow);
        let fold = predicate.begin(self, &slow);
        for piece in pieces {
            piece.emit(self, &fold, &slow);
        }
        let keep = fold.finish(self);
        let signal =
            self.instruction("load atomic i8, ptr @imre_signal_tripped monotonic, align 1");
        let ready = self.instruction(format!("icmp eq i8 {signal}, 0"));
        guard(self, ready, &slow);
        self.line(format!("store i1 true, ptr {known}"));
        self.branch(&keep, &build, &end);

        self.start(&slow);
        self.line(format!("store i1 false, ptr {known}"));
        self.jump(&build);
        self.start(&build);
        self.emit_statement(assign);
        let decided = self.instruction(format!("load i1, ptr {known}"));
        self.branch(&decided, &accept, &check);
        self.start(&check);
        self.branch_condition(test, &accept, &end);
        self.start(&accept);
        self.emit_block(yes);
        self.jump_open(&end);
        self.start(&end);
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn defer_only_private_rows_with_length_only_consumers() {
        let source = include_str!("../../../../../../tests/fixtures/containers/filtered_rows.py");
        let optimized = compile(source, &CompileOptions::default()).unwrap();
        let guard = "call i1 @imre_recursion_available()";
        assert_eq!(optimized.matches(guard).count(), 3);
        let mut wrapping = CompileOptions::default();
        wrapping.policy.integers = crate::IntegerSemantics::Wrap64;
        let wrapped = compile(source, &wrapping).unwrap();
        assert_eq!(wrapped.matches(guard).count(), 3);
        assert_eq!(optimized.matches("call ptr @imre_seq_parts(").count(), 5);
        let plain = compile(
            source,
            &CompileOptions {
                plain_native: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert!(!plain.contains(guard));
    }
}
