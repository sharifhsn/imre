use imre_ir::*;
const S: Span = Span { start: 0, end: 0 };
const ENTRY: BlockId = Body::ENTRY;

fn finish(b: Builder) -> Body {
    let body = b.finish_source().unwrap();
    verify_body(&body).unwrap();
    body
}

#[test]
fn join_keeps_disagreement_and_branch_projections() {
    let mut b = Builder::new();
    let subject = b.param(ENTRY, S);
    let other = b.param(ENTRY, S);
    let read = b.emit(ENTRY, Op::ReadLocal(Symbol::new(0)), &[subject], S);
    let condition = b.emit(ENTRY, Op::Truth, &[read], S);
    let left = b.block();
    let right = b.block();
    let join = b.block();
    let yes = b.edge(left, &[subject, other]);
    let no = b.edge(right, &[subject, other]);
    b.end(ENTRY, Term::Branch { condition, yes, no }, S);
    let mut incoming = vec![];
    for arm in [left, right] {
        let test = b.param(arm, S);
        let common = b.param(arm, S);
        let alternative = b.emit(arm, Op::Bool(arm == left), &[], S);
        let edge = b.edge(join, &[common, test, alternative]);
        incoming.push(edge);
        b.end(arm, Term::Jump(edge), S);
    }
    let args = [b.param(join, S), b.param(join, S), b.param(join, S)];
    let span = Span::new(5, 8);
    let result = b.emit(join, Op::Call, &args, span);
    b.end(join, Term::Return(result), S);
    let body = finish(b);
    for edge in [yes, no] {
        assert_eq!(body.inputs(edge), [subject]);
        assert_eq!(body.params(body.target(edge)).len(), 1);
    }
    for edge in incoming {
        assert_eq!(body.inputs(edge).len(), 2);
    }
    let result = body.term(join).operand().unwrap();
    assert_eq!(body.span(result), span);
    assert_eq!(body.args(result)[0], other);
    assert_eq!(&body.args(result)[1..], body.params(join));
}

#[test]
fn invariant_crosses_a_loop_without_erasing_induction() {
    let mut b = Builder::new();
    let initial = b.param(ENTRY, S);
    let stable = b.param(ENTRY, S);
    let head = b.block();
    let tail = b.block();
    let exit = b.block();
    let go = b.edge(head, &[initial, stable]);
    b.end(ENTRY, Term::Jump(go), S);
    let i = b.param(head, S);
    let invariant = b.param(head, S);
    let condition = b.emit(head, Op::Truth, &[i], S);
    let yes = b.edge(tail, &[invariant]);
    let no = b.edge(exit, &[invariant]);
    b.end(head, Term::Branch { condition, yes, no }, S);
    let carried = b.param(tail, S);
    let next = b.emit(tail, Op::Binary(Binary::Add), &[i, carried], S);
    let back = b.edge(head, &[next, carried]);
    b.end(tail, Term::Jump(back), S);
    let returned = b.param(exit, S);
    b.end(exit, Term::Return(returned), S);
    let body = finish(b);
    assert_eq!(body.inputs(go), [initial]);
    assert_eq!(body.inputs(back), body.ops(tail));
    assert_eq!(body.args(body.ops(tail)[0]), [body.params(head)[0], stable]);
    assert!(body.params(tail).is_empty());
    assert!(body.inputs(no).is_empty());
    assert_eq!(body.term(exit), Term::Return(stable));
}

#[test]
fn failure_snapshots_are_distinct_and_calls_keep_active_exception() {
    let mut b = Builder::new();
    let stable = b.param(ENTRY, S);
    let before = b.param(ENTRY, S);
    let handler = b.block();
    let failed = b.edge(handler, &[stable, before]);
    let first = b.invoke(ENTRY, Op::Call, &[before], S, Unwind::Handler(failed));
    let failed_again = b.edge(handler, &[stable, first]);
    let second = b.invoke(ENTRY, Op::Call, &[first], S, Unwind::Handler(failed_again));
    b.end(ENTRY, Term::Return(second), S);
    let copy = b.param(handler, S);
    let live = b.param(handler, S);
    let error = b.emit(handler, Op::Exception, &[], S);
    let observe = b.emit(handler, Op::Call, &[copy, live], S);
    b.set_context(observe, error);
    b.end(handler, Term::Return(observe), S);
    let body = finish(b);
    assert_eq!(body.inputs(failed), [before]);
    assert_eq!(body.inputs(failed_again), [first]);
    let ops = body.ops(handler);
    assert_eq!(body.context(ops[1]), Some(ops[0]));
    assert_eq!(body.args(ops[1]), [stable, body.params(handler)[0]]);
}

#[test]
fn copies_across_suspend_do_not_merge_the_three_continuations() {
    let mut b = Builder::new();
    let seed = b.param(ENTRY, S);
    let suspend = b.block();
    let go = b.edge(suspend, &[seed]);
    b.end(ENTRY, Term::Jump(go), S);
    let copy = b.param(suspend, S);
    let value = b.emit(suspend, Op::Truth, &[copy], S);
    let next = b.block();
    let error = b.block();
    let done = b.block();
    let resume = b.edge(next, &[copy]);
    let throw = b.edge(error, &[]);
    let close = b.edge(done, &[copy]);
    b.end(
        suspend,
        Term::Yield {
            value,
            resume,
            throw,
            close,
        },
        S,
    );
    let normal = b.param(next, S);
    b.emit(next, Op::Sent, &[], S);
    b.end(next, Term::Return(normal), S);
    let exc = b.emit(error, Op::Exception, &[], S);
    b.end(
        error,
        Term::Raise {
            value: exc,
            handler: None,
        },
        S,
    );
    let on_close = b.param(done, S);
    b.end(done, Term::Return(on_close), S);
    let body = finish(b);
    assert_eq!(
        body.term(suspend),
        Term::Yield {
            value: body.ops(suspend)[0],
            resume,
            throw,
            close
        }
    );
    assert_eq!(body.term(next), Term::Return(seed));
    assert_eq!(body.term(done), Term::Return(seed));
}

#[test]
fn invalid_sources_are_rejected_before_renumbering() {
    for args in [&[][..], &[Value::new(999)][..]] {
        let mut b = Builder::new();
        let exit = b.block();
        let end = b.edge(exit, args);
        b.end(ENTRY, Term::Jump(end), S);
        let v = b.param(exit, S);
        b.end(exit, Term::Return(v), S);
        assert!(b.finish_source().is_err());
    }
}

#[test]
fn conflicting_seeds_in_a_copy_cycle_remain_distinct() {
    for same in [false, true] {
        let mut b = Builder::new();
        let left = b.param(ENTRY, S);
        let right = if same { left } else { b.param(ENTRY, S) };
        let flag = b.param(ENTRY, S);
        let loop_head = b.block();
        let exit = b.block();
        let go = b.edge(loop_head, &[left, right]);
        b.end(ENTRY, Term::Jump(go), S);
        let a = b.param(loop_head, S);
        let c = b.param(loop_head, S);
        let yes = b.edge(loop_head, &[c, a]);
        let no = b.edge(exit, &[]);
        b.end(
            loop_head,
            Term::Branch {
                condition: flag,
                yes,
                no,
            },
            S,
        );
        b.end(exit, Term::Return(a), S);
        let body = finish(b);
        assert_eq!(body.params(loop_head).len(), if same { 0 } else { 2 });
        assert_eq!(body.term(exit), Term::Return(if same { left } else { a }));
        if !same {
            let sources = body.copy_flow();
            assert!(sources.definitions(a, 3).is_none());
            let mut defs = sources.definitions(a, 4).unwrap();
            defs.sort_unstable();
            assert_eq!(defs, [left, right]);
        }
    }
}

#[test]
fn origins_can_cross_a_checked_read_without_making_it_discardable() {
    let mut b = Builder::new();
    let input = b.param(ENTRY, S);
    let x = b.emit(ENTRY, Op::ReadLocal(Symbol::new(0)), &[input], S);
    let condition = b.emit(ENTRY, Op::Truth, &[x], S);
    let done = b.block();
    let yes = b.edge(done, &[x]);
    let no = b.edge(done, &[input]);
    b.end(ENTRY, Term::Branch { condition, yes, no }, S);
    let copy = b.param(done, S);
    b.end(done, Term::Return(copy), S);
    let body = finish(b);
    let origin = body.origins();
    assert_eq!(origin[x.index()], input);
    assert_eq!(origin[copy.index()], input);
    assert_eq!(body.inst(x).unwind, Unwind::Propagate);
    assert_eq!(body.params(done), [copy]);
}

#[test]
fn immutable_tuple_copies_require_matching_unpack_arity_and_input() {
    for (constructor, n, matches) in [
        (Op::Tuple, 2, true),
        (Op::Tuple, 3, false),
        (Op::List, 2, false),
    ] {
        let mut b = Builder::new();
        let x = b.param(ENTRY, S);
        let y = b.param(ENTRY, S);
        let pair = b.emit(ENTRY, constructor, &[x, y], S);
        let unpack = b.emit(ENTRY, Op::Unpack(n), &[pair], S);
        let result = b.emit(ENTRY, Op::Project(1), &[unpack], S);
        b.end(ENTRY, Term::Return(result), S);
        let body = finish(b);
        assert_eq!(body.tuple_input(result), matches.then_some(y));
        let source = if matches { y } else { result };
        assert_eq!(body.origins()[result.index()], source);
        assert_eq!(body.copy_flow().definitions(result, 1), Some(vec![source]));
    }
}
