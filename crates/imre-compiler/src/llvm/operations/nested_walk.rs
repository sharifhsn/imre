//! Specialize nested integer walks without replaying any Python stores.
//!
//! At each statement boundary in the fast copy all integer locals are
//! immediates. A failed guard resumes the ordinary copy at *that* statement
//! with the same locals and list owners. RHS evaluation in this subset has
//! no callbacks, writes or exceptions until an operation fails its guard.
//! The ordinary emitter then handles promotion, negative indices, errors,
//! traceback locations and reference ownership exactly once.

use super::{Binary, Builtin, Emitter, Expr, ExprKind, Statement, Type, small};
use crate::ir::Function;
use ruff_python_ast::CmpOp;

#[derive(Clone, Copy)]
enum Step<'a> {
    Done,
    Test {
        condition: &'a Expr,
        yes: usize,
        no: usize,
        poll: bool,
    },
    Operation(&'a Statement, usize),
}

#[derive(Clone, Copy)]
struct Edges {
    step: usize,
    exhausted: usize,
    done: usize,
}

struct Plan<'a> {
    steps: Vec<Step<'a>>,
    nested: bool,
    writes: bool,
}

impl<'a> Plan<'a> {
    // Build both copies from the same edges. A loop's else belongs to
    // the enclosing loop, and a break must bypass it.
    fn block(
        &mut self,
        statements: &'a [Statement],
        mut next: usize,
        edges: Option<Edges>,
    ) -> Option<usize> {
        for stmt in statements.iter().rev() {
            if self.steps.len() >= 128 {
                return None;
            }
            next = match stmt {
                Statement::Continue => edges?.step,
                Statement::Exhaust => edges?.exhausted,
                Statement::Break => edges?.done,
                Statement::While(condition, body, other) => {
                    self.nested |= edges.is_some();
                    let no = self.block(other, next, edges)?;
                    let step = self.steps.len();
                    self.steps.push(Step::Done);
                    let inner = Edges {
                        step,
                        exhausted: no,
                        done: next,
                    };
                    let yes = self.block(body, step, Some(inner))?;
                    self.steps[step] = Step::Test {
                        condition,
                        yes,
                        no,
                        poll: true,
                    };
                    step
                }
                Statement::If(condition, body, other) => {
                    let yes = self.block(body, next, edges)?;
                    let no = self.block(other, next, edges)?;
                    self.steps.push(Step::Test {
                        condition,
                        yes,
                        no,
                        poll: false,
                    });
                    self.steps.len() - 1
                }
                Statement::Assign(_, _) | Statement::SetItem(..) | Statement::Return(_) => {
                    self.writes |= edges.is_some() && matches!(stmt, Statement::SetItem(..));
                    self.steps.push(Step::Operation(stmt, next));
                    self.steps.len() - 1
                }
                _ => return None,
            }
        }
        Some(next)
    }
}

fn predicate(op: CmpOp) -> Option<&'static str> {
    Some(match op {
        CmpOp::Eq => "eq",
        CmpOp::NotEq => "ne",
        CmpOp::Lt => "slt",
        CmpOp::LtE => "sle",
        CmpOp::Gt => "sgt",
        CmpOp::GtE => "sge",
        _ => return None,
    })
}

impl Emitter<'_, '_> {
    /// Enter only at function start, before a non-parameter local can own
    /// anything other than its initial zero. Restrict duplication to loops
    /// with nested or repeated traversals and writes through stable views.
    pub(super) fn nested_integer_walk(
        &mut self,
        f: &Function,
        immediate_exit: Option<&str>,
    ) -> bool {
        if self.plain_native
            || self.uses_threads
            || self.has_extensions
            || !self.int_buffers.is_empty()
            || !f.locals.contains(&Type::ListInt)
            || f.locals
                .iter()
                .any(|ty| !matches!(ty, Type::Bool | Type::Int | Type::ListInt))
        {
            return false;
        }
        // A later call, resize or complex return expression cannot affect
        // a region that has already finished. Neither version is allowed
        // to keep a borrowed address across that boundary.
        let Some(last) = f
            .body
            .iter()
            .rposition(|s| matches!(s, Statement::While(..)))
        else {
            return false;
        };
        // Include the scalar epilogue when the same storage proof holds
        // through return. End before any resize, callback or complex result.
        let mut end = last + 1;
        let slots = if let Some((0, slots)) = self.int_buffer_region(f, &f.body) {
            end = f.body.len();
            slots
        } else if let Some((0, slots)) = self.int_buffer_region(f, &f.body[..end]) {
            slots
        } else {
            return false;
        };
        let (prefix, tail) = f.body.split_at(end);
        let mut plan = Plan {
            steps: vec![Step::Done],
            nested: false,
            writes: false,
        };
        let Some(first) = plan.block(prefix, 0, None) else {
            return false;
        };
        if !plan.writes {
            return false;
        }
        let view = if plan.nested {
            "imre_list_walk_view"
        } else if slots.len() == 1
            && prefix
                .iter()
                .filter(|s| matches!(s, Statement::While(..)))
                .take(2)
                .count()
                == 2
        {
            // A second traversal can compress an indexed chain. Reuse
            // an existing tag proof, never scan the entire backing list.
            "imre_list_cached_walk"
        } else {
            return false;
        };
        debug_assert!(
            slots
                .iter()
                .all(|&slot| self.borrowed_params[slot] && !self.fixed_int_lists[slot])
        );
        // The sign bit signals a buffer containing a heap integer, or
        // one for which a scan would be too costly. Mask it off before
        // either path uses the length. The owner caches only the tag
        // proof, never an address or length across calls.
        let mut status = None;
        for &slot in &slots {
            let list = self.borrow_slot(slot);
            let count = self.entry_alloca("i64");
            let data = self.instruction(format!(
                "call ptr @{view}(ptr {}, ptr {count})",
                list.operand
            ));
            let result = self.instruction(format!("load i64, ptr {count}"));
            let len = self.instruction(format!("and i64 {result}, {}", i64::MAX));
            self.int_buffers.insert(slot, (data, len));
            self.fixed_int_lists[slot] = true;
            status = Some(match status {
                Some(prev) => self.instruction(format!("or i64 {prev}, {result}")),
                None => result,
            });
        }
        let fast: Vec<_> = plan
            .steps
            .iter()
            .map(|_| format!("walk.{}", self.label()))
            .collect();
        let slow: Vec<_> = plan
            .steps
            .iter()
            .map(|_| format!("resume.{}", self.label()))
            .collect();
        let status = status.expect("a walk requires a fixed list");
        let valid = self.instruction(format!("icmp sge i64 {status}, 0"));
        self.walk_guard(&valid, &slow[first]);
        let mut tags = None;
        for &slot in &f.params {
            if self.locals[slot] == Type::Int {
                let arg = self.borrow_slot(slot).operand;
                tags = Some(match tags {
                    Some(previous) => self.instruction(format!("and i64 {previous}, {arg}")),
                    None => arg,
                });
            }
        }
        if let Some(tags) = tags {
            self.require_immediate(&tags, &slow[first]);
        }
        self.jump(&fast[first]);
        for (index, step) in plan.steps.iter().copied().enumerate().rev() {
            let resume = &slow[index];
            self.start(&fast[index]);
            match step {
                Step::Done => self.jump(resume),
                Step::Operation(stmt, next) => {
                    if let Statement::Return(result) = stmt
                        && let Some(exit) = immediate_exit
                        && let Some(word) = self.walk_word(result, resume)
                    {
                        // Every input and every successful local assignment
                        // on this path has been checked for the integer tag.
                        self.line(format!("store i64 {word}, ptr %function_return"));
                        self.jump(exit);
                    } else if self.word_step(stmt, resume).is_some() {
                        self.jump(&fast[next]);
                    } else {
                        self.jump(resume);
                    }
                }
                Step::Test {
                    condition,
                    yes,
                    no,
                    poll,
                } => {
                    if poll {
                        // A pending signal goes through the regular loop's
                        // check before evaluating this test.
                        let signal = self.instruction(
                            "load atomic i8, ptr @imre_signal_tripped monotonic, align 1",
                        );
                        let clear = self.instruction(format!("icmp eq i8 {signal}, 0"));
                        self.walk_guard(&clear, resume);
                    }
                    self.word_branch(condition, &fast[yes], &fast[no], resume);
                }
            }
        }
        for (index, step) in plan.steps.into_iter().enumerate().rev() {
            self.start(&slow[index]);
            match step {
                // Step zero is emitted last. Normal exits of both copies
                // join here with the same locals and cleanup obligations.
                Step::Done => debug_assert_eq!(index, 0),
                Step::Operation(stmt, next) => {
                    // The ordinary path can store BigInts directly into
                    // the borrowed buffer. Invalidate the owner before
                    // every such write, even through an aliased formal.
                    if let Statement::SetItem(_, list, ..) = stmt
                        && let Some(slot) = self.fixed_int_buffer_slot(list)
                    {
                        let owner = self.borrow_slot(slot);
                        self.line(format!(
                            "call void @imre_list_end_walk(ptr {})",
                            owner.operand
                        ));
                    }
                    self.emit_statement(stmt);
                    self.jump_open(&slow[next]);
                }
                Step::Test {
                    condition,
                    yes,
                    no,
                    poll,
                } => {
                    if poll {
                        self.check_interrupt();
                    }
                    self.branch_condition(condition, &slow[yes], &slow[no]);
                }
            }
        }
        for slot in slots {
            self.int_buffers.remove(&slot);
            self.fixed_int_lists[slot] = false;
        }
        self.emit_block(tail);
        true
    }

    fn walk_guard(&mut self, condition: &str, resume: &str) {
        let next = self.label();
        self.body.conditional(condition, &next, resume, Some(true));
        self.start(&next);
    }

    fn require_immediate(&mut self, word: &str, resume: &str) {
        let bit = self.instruction(format!("trunc i64 {word} to i1"));
        self.walk_guard(&bit, resume);
    }

    fn word_step(&mut self, stmt: &Statement, resume: &str) -> Option<()> {
        match stmt {
            Statement::Assign(slot, rhs) if self.locals[*slot] == Type::Int => {
                let value = self.walk_word(rhs, resume)?;
                self.line(format!("store i64 {value}, ptr %local{slot}"));
            }
            Statement::Assign(slot, rhs) if self.locals[*slot] == Type::Bool => {
                let value = self.word_predicate(rhs, resume)?;
                self.line(format!("store i1 {value}, ptr %local{slot}"));
            }
            Statement::SetItem(_, list, index, rhs) => {
                // The entry proof covers every displaced word. Only
                // immediate writes can stay on this path, even via aliases.
                let value = self.walk_word(rhs, resume)?;
                let ptr = self.walk_pointer(list, index, resume)?;
                self.line(format!("store i64 {value}, ptr {ptr}"));
            }
            _ => return None,
        }
        Some(())
    }

    fn walk_pointer(&mut self, list: &Expr, index: &Expr, resume: &str) -> Option<String> {
        let slot = self.fixed_int_buffer_slot(list)?;
        let (data, len) = self.int_buffers[&slot].clone();
        let at = if let Some((local, offset)) = index.local_integer_offset() {
            // Two signed 63-bit values sum in a signed 64-bit register.
            // Only a nonnegative, in-bounds sum reaches the GEP. The
            // ordinary copy still computes the exact index on an error.
            let tagged = self.borrow_slot(local).operand;
            let base = self.instruction(format!("ashr i64 {tagged}, 1"));
            self.instruction(format!("add nsw i64 {base}, {offset}"))
        } else {
            let word = self.walk_word(index, resume)?;
            self.instruction(format!("ashr i64 {word}, 1"))
        };
        let valid = self.instruction(format!("icmp ult i64 {at}, {len}"));
        self.walk_guard(&valid, resume);
        Some(self.instruction(format!("getelementptr inbounds i64, ptr {data}, i64 {at}")))
    }

    fn walk_word(&mut self, expr: &Expr, resume: &str) -> Option<String> {
        if let Some(n) = expr.tagged_integer_literal() {
            return Some(small(n).operand);
        }
        if expr.ty != Type::Int {
            return None;
        }
        match &expr.kind {
            ExprKind::Local(slot) if self.locals[*slot] == Type::Int => {
                Some(self.borrow_slot(*slot).operand)
            }
            ExprKind::Builtin(Builtin::ListGet(_), args) => {
                let [list, index] = args.as_slice() else {
                    return None;
                };
                let ptr = self.walk_pointer(list, index, resume)?;
                Some(self.instruction(format!("load i64, ptr {ptr}")))
            }
            ExprKind::Binary(op, left, right, _) => {
                let left = self.walk_word(left, resume)?;
                let right = self.walk_word(right, resume)?;
                match op {
                    Binary::BitAnd => Some(self.instruction(format!("and i64 {left}, {right}"))),
                    Binary::BitOr => Some(self.instruction(format!("or i64 {left}, {right}"))),
                    Binary::BitXor => {
                        let bits = self.instruction(format!("xor i64 {left}, {right}"));
                        Some(self.instruction(format!("or i64 {bits}, 1")))
                    }
                    Binary::Add | Binary::Subtract => {
                        // Strip exactly one tag. The checked signed operation
                        // then overflows precisely at the immediate limits.
                        let op = if *op == Binary::Add { "sadd" } else { "ssub" };
                        let even = self.instruction(format!("and i64 {right}, -2"));
                        let pair = self.instruction(format!(
                            "call {{ i64, i1 }} @llvm.{op}.with.overflow.i64(i64 {left}, i64 {even})"
                        ));
                        let over =
                            self.instruction(format!("extractvalue {{ i64, i1 }} {pair}, 1"));
                        let ok = self.instruction(format!("xor i1 {over}, true"));
                        self.walk_guard(&ok, resume);
                        Some(self.instruction(format!("extractvalue {{ i64, i1 }} {pair}, 0")))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Short-circuit boolean terms. A guard miss may restart the entire
    /// condition because the checked terms only read stable scalar storage.
    fn word_branch(&mut self, expr: &Expr, yes: &str, no: &str, resume: &str) {
        if let ExprKind::Boolean(and, values) = &expr.kind
            && let Some((last, prefix)) = values.split_last()
        {
            for term in prefix {
                let next = self.label();
                if *and {
                    self.word_branch(term, &next, no, resume);
                } else {
                    self.word_branch(term, yes, &next, resume);
                }
                self.start(&next);
            }
            self.word_branch(last, yes, no, resume);
        } else if let Some(bit) = self.word_predicate(expr, resume) {
            self.branch(&bit, yes, no);
        } else {
            self.jump(resume);
        }
    }

    fn word_predicate(&mut self, expr: &Expr, resume: &str) -> Option<String> {
        match &expr.kind {
            ExprKind::Bool(value) => Some(value.to_string()),
            ExprKind::Local(slot) if self.locals[*slot] == Type::Bool => {
                Some(self.borrow_slot(*slot).operand)
            }
            ExprKind::Compare(args, ops) => {
                let ([left, right], [op]) = (args.as_slice(), ops.as_slice()) else {
                    return None;
                };
                let op = predicate(*op)?;
                let left = self.walk_word(left, resume)?;
                let right = self.walk_word(right, resume)?;
                Some(self.instruction(format!("icmp {op} i64 {left}, {right}")))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn nested_writes_resume_at_the_current_statement() {
        let source = include_str!("../../../../../tests/fixtures/primitives/nested_updates.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("label %walk."));
        assert!(llvm.contains("label %resume."));
        assert!(llvm.contains("call ptr @imre_list_walk_view("));
        assert!(llvm.contains("call void @imre_list_end_walk("));
        assert!(llvm.contains("call { i64, i1 } @llvm.ssub.with.overflow.i64"));
        let plain = compile(
            source,
            &CompileOptions {
                plain_native: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!plain.contains("label %walk."));
    }

    #[test]
    fn final_stores_share_the_walk_view_and_fast_return_rejoins_frame_exit() {
        let source = r#"
def write(xs: list[int], size: int) -> int:
    i = 0
    while i < size:
        j = 0
        while j < size:
            xs[j] = xs[j] + i
            j += 1
        i += 1
    xs[0] = i
    if i == size or xs[size] != 0:
        return xs[0]
    return i - 1

print(write([2, 4], 2))
"#;
        // Acyclic programs can omit depth tracking. Making the limit observable
        // must send the immediate and cleanup paths through one shared leave.
        for (prefix, depth) in [("", 0), ("import sys\nsys.setrecursionlimit(50)\n", 1)] {
            let llvm = compile(&format!("{prefix}{source}"), &CompileOptions::default()).unwrap();
            let body = llvm
                .split_once("define internal i64 @fn_0(")
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            let (before, exit) = body.split_once("walk.return:").unwrap();
            assert!(before.contains("br label %walk.return"));
            assert!(!body.contains("call i32 @imre_list_set("));
            assert_eq!(
                before.matches("call void @imre_recursion_enter()").count(),
                depth
            );
            assert!(!before.contains("call void @imre_recursion_leave()"));
            assert_eq!(
                exit.matches("call void @imre_recursion_leave()").count(),
                depth
            );
            assert_eq!(exit.matches("ret i64 ").count(), 1);
        }
    }

    #[test]
    fn a_resize_after_the_walk_never_reads_the_old_buffer() {
        let source = r#"
def finish(xs: list[int], size: int) -> int:
    i = 0
    while i < size:
        j = 0
        while j < size:
            xs[j] = xs[j] + i
            j += 1
        i += 1
    xs.append(xs[0])
    return xs[size]

print(finish([2, 4], 2))
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("label %walk."));
        // The append may take an owned value from the preceding read.
        let body = llvm
            .split_once("define internal i64 @fn_0(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        let (_, after) = body
            .split_once("call i32 @imre_list_append")
            .expect("resize");
        assert!(after.contains("call i64 @imre_list_get"));
    }

    #[test]
    fn a_resize_inside_the_walk_requires_fresh_views() {
        let source = r#"
def grow(xs: list[int], limit: int) -> int:
    i = 0
    while i < limit:
        n = i
        while n > 0:
            xs.append(n)
            xs[0] = n
            n -= 1
        i += 1
    return xs[0]

print(grow([0], 20))
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(!llvm.contains("label %walk."));
    }
}
