use imre_ir::*;

const S: Span = Span { start: 0, end: 0 };
const ENTRY: BlockId = Body::ENTRY;

fn rejection(b: Builder, text: &str) {
    let body = b.finish().unwrap();
    let Err(error) = verify_body(&body) else {
        panic!("malformed program accepted");
    };
    assert!(error.contains(text), "{error:?} does not contain {text:?}");
}

#[test]
fn compact_headers_do_not_embed_source_or_arguments() {
    assert_eq!(size_of::<Value>(), 4);
    assert_eq!(size_of::<EdgeId>(), 4);
    assert_eq!(size_of::<Span>(), 8);
    assert!(size_of::<Op>() <= 8);
    assert!(size_of::<Instruction>() <= 24);
}

#[test]
fn loop_argument_can_be_attached_after_the_back_edge() {
    let mut b = Builder::new();
    let head = b.block();
    let tail = b.block();
    let exit = b.block();
    let seed = b.param(ENTRY, S);
    let go = b.edge(head, &[seed]);
    b.end(ENTRY, Term::Jump(go), S);
    let phi = b.param(head, S);
    let condition = b.emit(head, Op::Truth, &[phi], S);
    let yes = b.edge(tail, &[]);
    let no = b.edge(exit, &[]);
    b.end(head, Term::Branch { condition, yes, no }, S);
    let next = b.emit(tail, Op::Unary(Unary::Neg), &[phi], S);
    let back = b.edge(head, &[]);
    b.end(tail, Term::Jump(back), S);
    b.argument(back, next);
    b.end(exit, Term::Return(phi), S);
    let body = b.finish().unwrap();
    let graph = verify_body(&body).unwrap();
    assert_eq!(graph.incoming(head), [go, back]);
    assert!(graph.available_before(seed, phi));
    assert!(!graph.available_before(phi, phi));
    assert!(!graph.available_before(next, phi));
    assert!(graph.available_on(next, back));
    assert!(!graph.available_on(next, no));
    assert!(graph.available_at_end(seed, exit));
    assert!(!graph.available_before(condition, condition));
}

#[test]
fn failure_splits_dominance_even_for_a_shared_handler() {
    let mut b = Builder::new();
    let handler = b.block();
    let before = b.param(ENTRY, S);
    let failed = b.edge(handler, &[before]);
    let first = b.invoke(ENTRY, Op::Call, &[before], S, Unwind::Handler(failed));
    let failed_again = b.edge(handler, &[first]);
    let second = b.invoke(ENTRY, Op::Call, &[first], S, Unwind::Handler(failed_again));
    b.end(ENTRY, Term::Return(second), S);
    let live = b.param(handler, S);
    b.emit(handler, Op::Exception, &[], S);
    b.end(handler, Term::Return(live), S);
    let body = b.finish().unwrap();
    let graph = verify_body(&body).unwrap();
    assert!(!graph.available_on(first, failed));
    assert!(graph.available_on(first, failed_again));
    assert!(!graph.available_at_end(first, handler));
    assert!(!graph.available_at_end(second, handler));
    assert!(graph.available_at_end(before, handler));
}

#[test]
fn handler_cannot_read_success_result() {
    for via_edge in [false, true] {
        let mut b = Builder::new();
        let handler = b.block();
        let callee = b.param(ENTRY, S);
        let failure = b.edge(handler, &[]);
        let result = b.invoke(ENTRY, Op::Call, &[callee], S, Unwind::Handler(failure));
        b.end(ENTRY, Term::Return(result), S);
        let returned = if via_edge {
            b.argument(failure, result);
            b.param(handler, S)
        } else {
            result
        };
        b.end(handler, Term::Return(returned), S);
        rejection(b, "does not dominate");
    }
}

#[test]
fn no_use_before_definition_or_claiming_a_call_is_infallible() {
    let mut b = Builder::new();
    let future = b.emit(ENTRY, Op::Truth, &[Value::new(1)], S);
    b.emit(ENTRY, Op::None, &[], S);
    b.end(ENTRY, Term::Return(future), S);
    rejection(b, "dominate");

    let mut b = Builder::new();
    let f = b.param(ENTRY, S);
    let v = b.invoke(ENTRY, Op::Call, &[f], S, Unwind::Infallible);
    b.end(ENTRY, Term::Return(v), S);
    rejection(b, "exception continuation");
}

#[test]
fn checks_arity_and_catches_invalid_identifiers_without_indexing_them() {
    let mut b = Builder::new();
    let join = b.block();
    let phi = b.param(join, S);
    let e = b.edge(join, &[]);
    b.end(ENTRY, Term::Jump(e), S);
    b.end(join, Term::Return(phi), S);
    rejection(b, "argument count");
    let mut b = Builder::new();
    b.end(ENTRY, Term::Jump(EdgeId::new(u32::MAX)), S);
    rejection(b, "invalid edge");
    let mut b = Builder::new();
    let v = b.emit(ENTRY, Op::Binary(Binary::Add), &[], S);
    b.end(ENTRY, Term::Return(v), S);
    rejection(b, "arity");
}

#[test]
fn only_successful_steps_have_items() {
    for valid in [true, false] {
        let mut b = Builder::new();
        let iter = b.param(ENTRY, S);
        let step = b.emit(ENTRY, Op::Advance, &[iter], S);
        let condition = b.emit(ENTRY, Op::Ready, &[step], S);
        let yes_block = b.block();
        let no_block = b.block();
        let yes = b.edge(yes_block, &[]);
        let no = b.edge(no_block, &[]);
        b.end(ENTRY, Term::Branch { condition, yes, no }, S);
        for block in [yes_block, no_block] {
            let val = if (block == yes_block) == valid {
                b.emit(block, Op::Item, &[step], S)
            } else {
                b.emit(block, Op::None, &[], S)
            };
            b.end(block, Term::Return(val), S);
        }
        if valid {
            verify_body(&b.finish().unwrap()).unwrap();
        } else {
            rejection(b, "item without success");
        }
    }
}

#[test]
fn generator_resume_throw_and_close_are_distinct() {
    let mut b = Builder::new();
    let value = b.param(ENTRY, S);
    let normal = b.block();
    let error = b.block();
    let done = b.block();
    let resume = b.edge(normal, &[]);
    let throw = b.edge(error, &[]);
    let close = b.edge(done, &[]);
    b.end(
        ENTRY,
        Term::Yield {
            value,
            resume,
            throw,
            close,
        },
        S,
    );
    let sent = b.emit(normal, Op::Sent, &[], S);
    b.end(normal, Term::Return(sent), S);
    let exception = b.emit(error, Op::Exception, &[], S);
    b.end(
        error,
        Term::Raise {
            value: exception,
            handler: None,
        },
        S,
    );
    b.end(done, Term::Return(value), S);
    verify_body(&b.finish().unwrap()).unwrap();
}

#[test]
fn deep_graph_analysis_uses_an_explicit_stack() {
    let mut b = Builder::new();
    let value = b.param(ENTRY, S);
    let mut block = ENTRY;
    for _ in 0..20000 {
        let dest = b.block();
        let edge = b.edge(dest, &[]);
        b.end(block, Term::Jump(edge), S);
        block = dest;
    }
    b.end(block, Term::Return(value), S);
    verify_body(&b.finish().unwrap()).unwrap();
}

#[test]
fn policies_are_explicit_and_separate() {
    let wrap: Policy = "int-overflow=wrap64".parse().unwrap();
    let python: Policy = "int-overflow=python".parse().unwrap();
    assert_eq!(python, Policy::default());
    assert_ne!(wrap.fingerprint(), python.fingerprint());
    assert!("int-overflow=undefined".parse::<Policy>().is_err());
}

#[test]
fn active_exception_must_be_a_dominating_handler_input() {
    let mut b = Builder::new();
    let other = b.emit(ENTRY, Op::None, &[], S);
    let call = b.emit(ENTRY, Op::Call, &[other], S);
    b.set_context(call, other);
    b.end(ENTRY, Term::Return(call), S);
    rejection(b, "active exception unavailable");
}

#[test]
fn expansion_clones_the_exception_snapshot_for_each_failure() {
    let mut b = Builder::new();
    let handler = b.block();
    let before = b.param(ENTRY, S);
    let failed = b.edge(handler, &[before]);
    let call = b.invoke(ENTRY, Op::Call, &[before], S, Unwind::Handler(failed));
    b.end(ENTRY, Term::Return(call), S);
    let live = b.param(handler, S);
    b.emit(handler, Op::Exception, &[], S);
    b.end(handler, Term::Return(live), S);
    assert!(b.open_call(ENTRY, call).is_err());
    b.expand(call, |b| {
        let dest = b.open_call(ENTRY, call)?;
        let first = b.emit(ENTRY, Op::Call, &[before], S);
        let second = b.emit(ENTRY, Op::Truth, &[first], S);
        let edge = b.edge(dest, &[second]);
        b.end(ENTRY, Term::Jump(edge), S);
        Ok(())
    })
    .unwrap();
    let body = b.finish().unwrap();
    let graph = verify_body(&body).unwrap();
    assert_eq!(graph.incoming(handler).len(), 2);
    for &edge in graph.incoming(handler) {
        assert_eq!(body.inputs(edge), [before]);
    }
}

#[test]
fn inactive_or_missing_instruction_cannot_carry_a_handler_input() {
    for v in [Value::at(0), Value::at(50)] {
        let mut b = Builder::new();
        let arg = b.param(ENTRY, S);
        b.set_context(v, arg);
        b.end(ENTRY, Term::Return(arg), S);
        rejection(b, "active exception unavailable");
    }
}

#[test]
fn completion_requires_the_exact_delegated_exhaustion_edge() {
    for mode in 0..4 {
        let mut b = Builder::new();
        let it = b.param(ENTRY, S);
        let nil = b.emit(ENTRY, Op::None, &[], S);
        let step = if mode == 1 {
            b.emit(ENTRY, Op::Advance, &[it], S)
        } else {
            b.emit(ENTRY, Op::Delegate(Resume::Send), &[it, nil], S)
        };
        let other = if mode == 2 {
            b.emit(ENTRY, Op::Delegate(Resume::Send), &[it, nil], S)
        } else {
            step
        };
        let condition = b.emit(ENTRY, Op::Ready, &[other], S);
        let some = b.block();
        let end = b.block();
        let yes = b.edge(some, &[]);
        let no = b.edge(end, &[]);
        b.end(ENTRY, Term::Branch { condition, yes, no }, S);
        for block in [some, end] {
            let value = if (block == end) == (mode != 3) {
                b.emit(block, Op::Completion, &[step], S)
            } else {
                nil
            };
            b.end(block, Term::Return(value), S);
        }
        if mode == 0 {
            verify_body(&b.finish().unwrap()).unwrap();
        } else {
            rejection(b, "completion without delegation exhaustion");
        }
    }
}
