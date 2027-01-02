//! Integrate a small straight-line helper only when its formal has
//! widened beyond the finite domain but a caller still has a precise
//! argument. No policy, annotation or source name is a proof of identity.

use imre_analysis::{Analysis, Choices, Frame, Input, Kind};
use imre_ir::{BlockId, Body, Builder, Func, Op, Program, Span, Term, Unwind, Value};
use std::sync::Arc;

pub(super) struct Inline {
    source: Arc<Body>,
    inputs: Vec<Value>,
    result: Value,
    same_file: bool,
    pub cost: usize,
}

pub(super) fn resolve(
    p: &Program,
    a: &Analysis,
    caller: Func,
    frame: &Frame,
    body: &Body,
    v: Value,
) -> Option<Inline> {
    if !matches!(body.op(v), Op::Call | Op::CallNamed(_)) {
        return None;
    }
    let Kind::Function(target) = frame.fact(body.args(v)[0]).kind()? else {
        return None;
    };
    let [call] = frame.calls.get(&v)?.as_slice() else {
        return None;
    };
    if call.callee != target
        || call.rest.is_some()
        || a.calls.order[a.calls.component(target)?.index()].recursive
    {
        return None;
    }
    let summary = a.frame(target);
    let def = p.function(target);
    let src = &def.body;
    if summary.erased_return().is_some()
        || !def.captures.is_empty()
        || !def.defaults.is_empty()
        || src.is_generator()
        || src.blocks().len() != 1
        || src.values().len() > 16
    {
        return None;
    }
    let Term::Return(result) = src.term(Body::ENTRY) else {
        return None;
    };
    let mut useful = false;
    let mut inputs = Vec::with_capacity(call.inputs.len());
    for (arg, &param) in call.inputs.iter().zip(src.params(Body::ENTRY)) {
        let &Input::Value(actual) = arg else {
            return None;
        };
        let formal = summary.fact(param);
        let value = frame.fact(actual);
        useful |= matches!(formal.kinds, Choices::Unknown) && value.kind().is_some()
            || matches!(formal.sites, Choices::Unknown)
                && value.sites.as_slice().is_some_and(|s| s.len() == 1);
        inputs.push(actual);
    }
    if !useful || inputs.len() != src.params(Body::ENTRY).len() {
        return None;
    }
    // Guard and residual call add three values, three blocks and four
    // edges. Each inserted failure may need its own edge to the handler.
    let protected = matches!(body.inst(v).unwind, Unwind::Handler(_));
    let mut cost = 10;
    for &op in src.ops(Body::ENTRY) {
        if !matches!(
            src.op(op),
            Op::None
                | Op::Bool(_)
                | Op::Int(_)
                | Op::Float(_)
                | Op::Str(_)
                | Op::Bytes(_)
                | Op::ReadLocal(_)
                | Op::Get(_)
                | Op::Set(_)
                | Op::Delete(_)
                | Op::Index
                | Op::SetIndex
                | Op::DeleteIndex
        ) {
            return None;
        }
        cost += 1 + usize::from(protected && src.op(op).fallible());
    }
    Some(Inline {
        source: src.clone(),
        inputs,
        result,
        same_file: def.file == p.function(caller).file,
        cost,
    })
}

impl Inline {
    pub(super) fn apply(self, e: &mut Builder, b: BlockId, exit: BlockId, loc: Span) {
        let src = &self.source;
        // A single verified block has no forward references. Operands
        // are already evaluated in the caller, including named arguments.
        let mut map = vec![None; src.values().len()];
        for (&param, value) in src.params(Body::ENTRY).iter().zip(self.inputs) {
            map[param.index()] = Some(value);
        }
        let mut args = Vec::new();
        for &v in src.ops(Body::ENTRY) {
            args.clear();
            args.extend(src.args(v).iter().map(|x| map[x.index()].unwrap()));
            let at = if self.same_file { src.span(v) } else { loc };
            map[v.index()] = Some(e.emit(b, src.op(v), &args, at));
        }
        let done = e.edge(exit, &[map[self.result.index()].unwrap()]);
        e.end(b, Term::Jump(done), loc);
    }
}
