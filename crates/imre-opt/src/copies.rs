//! Forward a short-lived shallow copy only if its one observation is a
//! read of the original contents. The arguments are still evaluated in
//! order. No intervening operation may mutate or publish the source.
use imre_analysis::{Frame, Kind, Member};
use imre_ir::{Body, Builder, Builtin, Graph, Op, Unwind, Value};

fn origin(body: &Body, frame: &Frame, v: Value) -> Option<Value> {
    if body.op(v) != Op::Call
        || matches!(body.inst(v).unwind, Unwind::Handler(_))
        || frame.fact(v).kind() != Some(Kind::List)
    {
        return None;
    }
    let args = body.args(v);
    let target = args[0];
    let source = match (frame.fact(target).kind()?, args) {
        (Kind::Native(Builtin::List), [_, src]) => *src,
        (Kind::Member(Member::Copy), [_]) if matches!(body.op(target), Op::Get(_)) => {
            body.args(target)[0]
        }
        _ => return None,
    };
    (frame.fact(source).kind() == Some(Kind::List)).then_some(source)
}

fn read(body: &Body, frame: &Frame, copy: Value, v: Value) -> bool {
    match (body.op(v), body.args(v)) {
        (Op::Truth, [x]) => *x == copy,
        (Op::Index, [x, index]) => {
            *x == copy && frame.fact(*index).kind().is_some_and(Kind::integer)
        }
        (Op::Call, [callee, x]) if *x == copy => matches!(
            frame.fact(*callee).kind(),
            Some(Kind::Native(Builtin::Len | Builtin::Bool))
        ),
        _ => false,
    }
}

pub(super) fn rewrite(
    body: &Body,
    frame: &Frame,
    graph: &Graph,
    edit: &mut Option<Builder>,
) -> Result<usize, String> {
    let mut n = 0;
    for b in body.blocks().filter(|&b| frame.live(b)) {
        let ops = body.ops(b);
        for (i, &v) in ops.iter().enumerate() {
            let Some(source) = origin(body, frame, v) else {
                continue;
            };
            let Some(consumer) = graph.sole_user(v) else {
                continue;
            };
            if !read(body, frame, v, consumer) {
                continue;
            }
            let next = ops[i + 1..]
                .iter()
                .copied()
                .find(|&x| x == consumer || !frame.discardable(body, x));
            if next != Some(consumer) {
                continue;
            }
            let e = edit.get_or_insert_with(|| Builder::edit(body));
            e.forward(v, source, consumer)?;
            n += 1;
        }
    }
    Ok(n)
}
