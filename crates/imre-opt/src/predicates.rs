//! Combine scalar producers and their sole predicate observer. Never
//! move a potential failure across a call, handler or context boundary.
use imre_analysis::{Frame, Kind};
use imre_ir::{Body, Builder, Builtin, Compare, Graph, Op, Unwind};

pub(super) fn rewrite(
    body: &Body,
    frame: &Frame,
    graph: &Graph,
    edit: &mut Option<Builder>,
) -> Result<usize, String> {
    use Compare::*;
    let mut changed = 0;
    for b in body.blocks().filter(|&b| frame.live(b)) {
        let ops = body.ops(b);
        for (i, &call) in ops.iter().enumerate() {
            let (Op::Call, [target, input]) = (body.op(call), body.args(call)) else {
                continue;
            };
            if frame.fact(*target).kind() != Some(Kind::Native(Builtin::Abs))
                || frame.fact(*input).kind() != Some(Kind::Complex)
            {
                continue;
            }
            let Some(test) = graph.sole_user(call) else {
                continue;
            };
            let (Op::Compare(op @ (Lt | Le | Eq | Ne | Ge | Gt)), [a, b]) =
                (body.op(test), body.args(test))
            else {
                continue;
            };
            let (op, limit) = if *a == call {
                (op, *b)
            } else {
                (
                    match op {
                        Lt => Gt,
                        Le => Ge,
                        Gt => Lt,
                        Ge => Le,
                        c => c,
                    },
                    *a,
                )
            };
            if !frame.fact(limit).lossless_real()
                || [call, test]
                    .iter()
                    .any(|&v| body.inst(v).unwind != Unwind::Propagate || body.context(v).is_some())
            {
                continue;
            }
            // Either the limit is already live or it is a pure literal.
            // Requiring adjacency also bounds the cost of this proof.
            let tail = &ops[i + 1..];
            if tail.first() != Some(&test)
                && !(tail.get(1) == Some(&test)
                    && tail[0] == limit
                    && matches!(body.op(limit), Op::Int(_) | Op::Float(_) | Op::Bool(_)))
            {
                continue;
            }
            let e = edit.get_or_insert_with(|| Builder::edit(body));
            if e.op(call) != body.op(call) || e.op(test) != body.op(test) {
                continue;
            }
            e.fuse_predicate(call, test, Op::Magnitude(op))?;
            changed += 1;
        }
    }
    Ok(changed)
}
