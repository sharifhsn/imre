//! A higher-order cursor keeps its own traversal state. Apply the callback
//! in a real semantic frame so argument binding, dispatch, exceptional
//! edges, specialization and effects have a single implementation.
use imre_analysis::{Frame, Kind};
use imre_ir::{
    BlockId, Body, Builder, Builtin, File, Func, Function, Op, Param, ParamMode, Span, Term, Value,
    VerifiedProgram,
};

fn application(
    p: &mut VerifiedProgram,
    file: File,
    at: Span,
    count: usize,
) -> Result<Func, String> {
    let mut e = Builder::new();
    let args: Vec<_> = (0..count).map(|_| e.param(Body::ENTRY, at)).collect();
    let result = e.emit(Body::ENTRY, Op::Call, &args, at);
    e.end(Body::ENTRY, Term::Return(result), at);
    let name = p.intern("<map application>");
    let params = (0..count)
        .map(|i| Param {
            name: p.intern(&format!("<operand {i}>")),
            mode: ParamMode::PositionalOnly,
        })
        .collect();
    p.append_function(Function {
        file,
        name,
        params,
        defaults: vec![],
        captures: vec![],
        body: e.finish()?.into(),
    })
}

pub(super) struct Map {
    apply: Func,
    end: usize,
}
pub(super) fn resolve(
    p: &mut VerifiedProgram,
    file: File,
    frame: &Frame,
    body: &Body,
    v: Value,
) -> Result<Option<Map>, String> {
    let keys = match body.op(v) {
        Op::Call => &[][..],
        Op::CallNamed(k) => p.keywords[k.index()].as_slice(),
        _ => return Ok(None),
    };
    let args = body.args(v);
    if frame.fact(args[0]).kind() != Some(Kind::Native(Builtin::Map))
        || Builtin::Map.bind_consumer(p, args.len() - 1, keys).is_err()
    {
        return Ok(None);
    }
    let end = args.len() - keys.len();
    Ok(Some(Map {
        apply: application(p, file, body.span(v), end - 1)?,
        end,
    }))
}

impl Map {
    pub(super) fn apply(
        self,
        e: &mut Builder,
        b: BlockId,
        exit: BlockId,
        args: &[Value],
        at: Span,
    ) {
        let strict = if self.end == args.len() {
            e.emit(b, Op::Bool(false), &[], at)
        } else {
            e.emit(b, Op::Truth, &args[self.end..], at)
        };
        let mut payload = vec![args[1], strict];
        for &source in &args[2..self.end] {
            payload.push(e.emit(b, Op::Iter, &[source], at));
        }
        let cursor = e.emit(b, Op::Map(self.apply), &payload, at);
        let next = e.edge(exit, &[cursor]);
        e.end(b, Term::Jump(next), at);
    }
}

/// Immutable producers with no visible list may supply a private cursor.
/// One use in a different block is insufficient: a back edge there can
/// request a fresh iteration of the same list on every pass. Adjacency
/// also keeps intervening edits and suspension out of the proof.
pub(super) fn pull(
    body: &Body,
    frame: &Frame,
    graph: &imre_ir::Graph,
    edit: &mut Option<Builder>,
) -> Result<usize, String> {
    use imre_analysis::{Member, SpanResult};
    let mut n = 0;
    for b in body.blocks().filter(|&b| frame.live(b)) {
        for pair in body.ops(b).windows(2) {
            let (call, it) = (pair[0], pair[1]);
            if body.op(it) != Op::Iter
                || !matches!(body.op(call), Op::Call | Op::CallNamed(_))
                || graph.sole_user(call) != Some(it)
                || frame.fact(call).kind() != Some(Kind::List)
            {
                continue;
            }
            let Some(Kind::Member(Member::Span(m))) = frame.fact(body.args(call)[0]).kind() else {
                continue;
            };
            if m.op.result() != SpanResult::Parts {
                continue;
            }
            let e = edit.get_or_insert_with(|| Builder::edit(body));
            if e.op(it) == Op::Iter && e.op(call) == body.op(call) {
                e.pull(call)?;
                n += 1;
            }
        }
    }
    Ok(n)
}
