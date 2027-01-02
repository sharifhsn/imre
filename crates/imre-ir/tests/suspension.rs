use imre_ir::*;

const S: Span = Span { start: 0, end: 0 };
const E: BlockId = Body::ENTRY;
fn point(
    b: &mut Builder,
    src: BlockId,
    item: Value,
    resume: BlockId,
    args: &[Value],
) -> (EdgeId, EdgeId, EdgeId) {
    let throw = b.block();
    let close = b.block();
    let next = b.edge(resume, args);
    let error = b.edge(throw, &[]);
    let exit = b.edge(close, &[]);
    b.end(
        src,
        Term::Yield {
            value: item,
            resume: next,
            throw: error,
            close: exit,
        },
        S,
    );
    for block in [throw, close] {
        let value = b.emit(block, Op::Exception, &[], S);
        b.end(
            block,
            Term::Raise {
                value,
                handler: None,
            },
            S,
        );
    }
    (next, error, exit)
}

#[test]
fn dead_yields_still_require_a_factory_after_edits() {
    let mut b = Builder::new();
    b.mark_generator();
    let a = b.param(E, S);
    b.end(E, Term::Return(a), S);
    let body = b.finish_source().unwrap();
    let body = Builder::edit(&body).finish().unwrap();
    let g = verify_body(&body).unwrap();
    assert!(body.is_generator());
    assert!(g.suspensions(&body, |_| true).is_empty());
    assert!(body.guard_index(a, 100).unwrap().is_none());
}

#[test]
fn across_two_suspensions_only_hold_outstanding_inputs() {
    let mut b = Builder::new();
    let first = b.param(E, S);
    let second = b.param(E, S);
    let third = b.param(E, S);
    let one = b.block();
    let two = b.block();
    point(&mut b, E, first, one, &[second, second]);
    let value = b.param(one, S);
    b.param(one, S);
    let (_, error, exit) = point(&mut b, one, value, two, &[]);
    b.end(two, Term::Return(third), S);
    let body = b.finish().unwrap();
    let g = verify_body(&body).unwrap();
    assert_eq!(
        g.suspensions(&body, |_| true),
        [
            Suspension {
                block: E,
                saved: vec![second, third]
            },
            Suspension {
                block: one,
                saved: vec![third]
            },
        ]
    );
    // Retain only the exceptional continuations of the second yield.
    let live = |e| e == error || e == exit || g.source(e) == E;
    let points = g.suspensions(&body, live);
    assert_eq!(points[0].saved, [second]);
    assert!(points[1].saved.is_empty());
}

#[test]
fn loop_carries_reused_inputs_and_kills_fresh_definitions() {
    let mut b = Builder::new();
    let base = b.param(E, S);
    let loop_head = b.block();
    let resume = b.block();
    let enter = b.edge(loop_head, &[]);
    b.end(E, Term::Jump(enter), S);
    let item = b.emit(loop_head, Op::Call, &[base], S);
    point(&mut b, loop_head, item, resume, &[]);
    b.emit(resume, Op::Sent, &[], S);
    let back = b.edge(loop_head, &[]);
    b.end(resume, Term::Jump(back), S);
    let body = b.finish().unwrap();
    let g = verify_body(&body).unwrap();
    assert_eq!(g.suspensions(&body, |_| true)[0].saved, [base]);
}

#[test]
fn implicit_exception_context_and_failure_snapshot_survive_resume() {
    let mut b = Builder::new();
    let before = b.param(E, S);
    let fun = b.param(E, S);
    let inside = b.block();
    let resume = b.block();
    let failed = b.block();
    let h = b.edge(inside, &[]);
    let start = b.invoke(E, Op::Call, &[fun], S, Unwind::Handler(h));
    b.end(E, Term::Return(start), S);
    let err = b.emit(inside, Op::Exception, &[], S);
    let item = b.emit(inside, Op::None, &[], S);
    point(&mut b, inside, item, resume, &[]);
    let e = b.edge(failed, &[before]);
    let call = b.invoke(resume, Op::Call, &[fun], S, Unwind::Handler(e));
    b.set_context(call, err);
    b.end(resume, Term::Return(call), S);
    let fallback = b.param(failed, S);
    b.end(failed, Term::Return(fallback), S);
    let body = b.finish().unwrap();
    let g = verify_body(&body).unwrap();
    assert_eq!(g.suspensions(&body, |_| true)[0].saved, [before, fun, err]);
    assert_eq!(g.suspensions(&body, |edge| edge != e)[0].saved, [fun, err]);
}

#[test]
fn exception_before_the_yield_does_not_extend_liveness() {
    let mut b = Builder::new();
    let before = b.param(E, S);
    let handler = b.block();
    let resume = b.block();
    let h = b.edge(handler, &[before]);
    let item = b.invoke(E, Op::Call, &[before], S, Unwind::Handler(h));
    let old = b.param(handler, S);
    b.end(handler, Term::Return(old), S);
    point(&mut b, E, item, resume, &[]);
    let sent = b.emit(resume, Op::Sent, &[], S);
    b.end(resume, Term::Return(sent), S);
    let body = b.finish().unwrap();
    let g = verify_body(&body).unwrap();
    assert!(g.suspensions(&body, |_| true)[0].saved.is_empty());
}
