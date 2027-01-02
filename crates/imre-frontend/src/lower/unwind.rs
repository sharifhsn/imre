//! Protected regions are lexical. The graph records one exceptional edge
//! per potentially throwing operation. An exit through finally joins only
//! exits with the same destination, so returning a value never requires
//! a hidden object container or a runtime dispatch on the reason for exit.
use super::{Lower, span};
use imre_ir::*;
use ruff_python_ast as ast;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Exit {
    Return,
    Break,
    Continue,
}
pub(super) struct Cleanup {
    loops: usize,
    targets: [Option<BlockId>; 3],
}

impl<'ast> Lower<'_, 'ast, '_> {
    pub(super) fn transfer(&mut self, exit: Exit, value: Option<Value>, at: Span) {
        if let Some(cleanup) = self.cleanup.last_mut()
            && (exit == Exit::Return || self.loops.len() <= cleanup.loops)
        {
            let to = *cleanup.targets[exit as usize].get_or_insert_with(|| self.ssa.block());
            self.ssa.jump(to, value.as_slice(), at);
            return;
        }
        match exit {
            Exit::Return => self.ssa.terminate(Term::Return(value.unwrap()), at),
            Exit::Continue => self.ssa.jump(self.loops.last().unwrap().0, &[], at),
            Exit::Break => {
                let to = *self
                    .loops
                    .last_mut()
                    .unwrap()
                    .1
                    .get_or_insert_with(|| self.ssa.block());
                self.ssa.jump(to, &[], at);
            }
        }
    }

    pub(super) fn assertion(&mut self, a: ast::StmtAssert<'ast>) {
        let at = span(a);
        let yes = self.ssa.block();
        let no = self.ssa.block();
        self.condition(a.test(), yes, no);
        self.ssa.enter(no);
        let class = self.ssa.emit(
            Op::Builtin(Builtin::Error(ErrorClass::AssertionError)),
            &[],
            at,
        );
        let value = if let Some(expr) = a.msg() {
            let msg = self.expr(expr);
            self.ssa.emit(Op::Call, &[class, msg], at)
        } else {
            class
        };
        self.ssa.raise(value, at);
        self.ssa.enter(yes);
    }

    pub(super) fn raise(&mut self, r: ast::StmtRaise<'ast>) {
        let at = span(r);
        let error = if let Some(expr) = r.exc() {
            self.expr(expr)
        } else if let Some(&e) = self.active.last() {
            e
        } else {
            let kind = self.ssa.emit(
                Op::Builtin(Builtin::Error(ErrorClass::RuntimeError)),
                &[],
                at,
            );
            let detail = self.intern("No active exception to reraise");
            let msg = self.ssa.emit(Op::Str(detail), &[], at);
            self.ssa.emit(Op::Call, &[kind, msg], at)
        };
        self.ssa.raise(error, at);
    }

    fn converge(&mut self, join: &mut Option<BlockId>, at: Span) {
        if self.ssa.current.is_some() {
            let target = *join.get_or_insert_with(|| self.ssa.block());
            self.ssa.jump(target, &[], at);
        }
    }

    /// The cleanup runs outside its own protected region. If it redirects
    /// control, discard the incoming exit. An inner loop's break or
    /// continue does not leave the enclosing protected suite.
    fn with_cleanup(
        &mut self,
        at: Span,
        body: impl FnOnce(&mut Self),
        cleanup: impl Fn(&mut Self),
    ) {
        self.cleanup.push(Cleanup {
            loops: self.loops.len(),
            targets: [None; 3],
        });
        self.ssa.protect();
        body(self);
        let handler = self.ssa.handler();
        let exits = self.cleanup.pop().unwrap().targets;
        let mut join = None;
        if self.ssa.current.is_some() {
            cleanup(self);
            self.converge(&mut join, at);
        }
        for reason in [Exit::Return, Exit::Break, Exit::Continue] {
            if let Some(target) = exits[reason as usize] {
                self.ssa.enter(target);
                let result = (reason == Exit::Return).then(|| self.ssa.builder.param(target, at));
                cleanup(self);
                if self.ssa.current.is_some() {
                    self.transfer(reason, result, at);
                }
            }
        }
        if let Some(target) = handler {
            self.ssa.enter(target);
            let pending = self.ssa.emit(Op::Exception, &[], at);
            self.active.push(pending);
            cleanup(self);
            self.active.pop();
            if self.ssa.current.is_some() {
                self.ssa.raise(pending, at);
            }
        }
        if let Some(join) = join {
            self.ssa.enter(join);
        }
    }

    pub(super) fn protected(&mut self, t: ast::StmtTry<'ast>) {
        if t.finalbody().is_empty() {
            self.try_except(t)
        } else {
            self.with_cleanup(
                span(t),
                |this| this.try_except(t),
                |this| this.suite(t.finalbody()),
            )
        }
    }

    fn try_except(&mut self, t: ast::StmtTry<'ast>) {
        if t.handlers().is_empty() {
            self.suite(t.body());
            return;
        }
        let at = span(t);
        self.ssa.protect();
        self.suite(t.body());
        let handler = self.ssa.handler();
        // The else suite cannot transfer to a sibling except clause.
        if self.ssa.current.is_some() {
            self.suite(t.orelse());
        }
        let Some(target) = handler else {
            return;
        };
        let mut join = None;
        self.converge(&mut join, at);
        self.ssa.enter(target);
        let pending = self.ssa.emit(Op::Exception, &[], at);
        self.active.push(pending);
        for h in t.handlers() {
            let here = span(h);
            let next = h.type_().map(|expr| {
                let ty = self.expr(expr);
                let matched = self.ssa.emit(Op::Handles, &[pending, ty], here);
                let yes = self.ssa.block();
                let no = self.ssa.block();
                self.ssa.branch(matched, yes, no, here);
                self.ssa.enter(yes);
                no
            });
            if let Some(name) = h.name() {
                let name = name.as_str();
                self.bind(name, pending, here);
                self.with_cleanup(
                    here,
                    |this| this.suite(h.body()),
                    |this| this.unbind_error(name, here),
                );
            } else {
                self.suite(h.body());
            }
            self.converge(&mut join, here);
            if let Some(other) = next {
                self.ssa.enter(other);
            } else {
                break;
            }
        }
        self.active.pop();
        if self.ssa.current.is_some() {
            self.ssa.raise(pending, at);
        }
        if let Some(join) = join {
            self.ssa.enter(join);
        }
    }

    fn unbind_error(&mut self, name: &str, at: Span) {
        let key = self.intern(name);
        if self.locals.contains(&key) {
            let empty = self.ssa.emit(Op::Unbound(key), &[], at);
            self.ssa.put(key, empty);
        } else {
            // Clear even if user code rebound or deleted the name.
            let value = self.ssa.emit(Op::None, &[], at);
            self.bind(name, value, at);
            if let Some(&cell) = self.cells.get(&key) {
                self.ssa.emit(Op::DeleteCell, &[cell], at);
            } else {
                self.ssa.emit(Op::DeleteGlobal(key), &[], at);
            }
        }
    }
}
