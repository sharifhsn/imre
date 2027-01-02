//! Expand resolved consumers after argument binding, in both native modes.
//! The continuation parameter has the original call value ID, so the
//! surrounding expression, arguments and exceptional exits stay ordered.
use imre_analysis::{Analysis, Fact, Frame, Kind, Place};
use imre_ir::{
    Binary, BlockId, Body, Builder, Builtin, Func, Op, Program, Span, Symbol, Term, Unwind, Value,
    VerifiedProgram,
};

enum Consumer {
    Sum(Option<Value>),
    Stop(bool),
}
struct Fold {
    source: Value,
    consumer: Consumer,
    empty: bool,
}

fn empty(a: &Analysis, src: &Fact) -> bool {
    match src.kind() {
        Some(Kind::Tuple(0)) => true,
        Some(Kind::List | Kind::Range) => src.sites.as_slice().is_some_and(|sites| {
            !sites.is_empty()
                && sites
                    .iter()
                    .all(|&s| a.slot(Place::Length(s)).exact_int() == Some(0))
        }),
        _ => false,
    }
}

fn resolve(p: &Program, a: &Analysis, frame: &Frame, body: &Body, v: Value) -> Option<Fold> {
    if matches!(body.inst(v).unwind, Unwind::Handler(_)) {
        return None;
    }
    let keys: &[Symbol] = match body.op(v) {
        Op::Call => &[],
        Op::CallNamed(names) => &p.keywords[names.index()],
        _ => return None,
    };
    let &[callee, source, ref rest @ ..] = body.args(v) else {
        return None;
    };
    let Kind::Native(operation) = frame.fact(callee).kind()? else {
        return None;
    };
    let src = frame.fact(source);
    let kind = src.kind()?;
    if !matches!(
        kind,
        Kind::List | Kind::Range | Kind::Tuple(_) | Kind::Iterator | Kind::Str | Kind::Argv
    ) {
        return None;
    }
    let empty = empty(a, src);
    let consumer = match operation {
        Builtin::Sum
            if rest.len() <= 1
                && (keys.is_empty()
                    || (rest.len() == 1 && matches!(keys,[name] if p.name(*name)=="start"))) =>
        {
            let initial = rest.first().copied();
            if initial.is_some_and(|i| frame.fact(i).kind() != Some(Kind::Int))
                || !(empty || a.elements(&src.sites).kind().is_some_and(Kind::integer))
            {
                return None;
            }
            Consumer::Sum(initial)
        }
        Builtin::All | Builtin::Any if rest.is_empty() && keys.is_empty() => {
            Consumer::Stop(operation == Builtin::Any)
        }
        _ => return None,
    };
    Some(Fold {
        source,
        consumer,
        empty,
    })
}

pub(super) fn expand(p: &mut VerifiedProgram, a: &Analysis) -> Result<usize, String> {
    let mut count = 0;
    let mut edits = vec![];
    let zero = p.intern("0");
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, fr)| fr.reachable()) {
        let f = Func::at(i);
        let body = &p.function(f).body;
        let mut edit = None;
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for &v in body.ops(b).iter().rev() {
                if let Some(fold) = resolve(p, a, frame, body, v) {
                    let builder = edit.get_or_insert_with(|| Builder::edit(body));
                    let exit = builder.open_call(b, v)?;
                    fold.apply(builder, b, exit, zero, body.span(v));
                    count += 1;
                }
            }
        }
        if let Some(edit) = edit {
            edits.push((f, edit.finish()?));
        }
    }
    for (f, body) in edits {
        p.replace_body(f, body)?;
    }
    Ok(count)
}

fn jump(e: &mut Builder, b: BlockId, to: BlockId, args: &[Value], loc: Span) {
    let next = e.edge(to, args);
    e.end(b, Term::Jump(next), loc);
}

impl Fold {
    fn apply(self, e: &mut Builder, b: BlockId, exit: BlockId, zero: Symbol, loc: Span) {
        let initial = match self.consumer {
            Consumer::Sum(Some(start)) => start,
            Consumer::Sum(None) => e.emit(b, Op::Int(zero), &[], loc),
            Consumer::Stop(stop) => e.emit(b, Op::Bool(!stop), &[], loc),
        };
        if self.empty {
            jump(e, b, exit, &[initial], loc);
            return;
        }
        let it = e.emit(b, Op::Iter, &[self.source], loc);
        let head = e.block();
        let live = e.block();
        let acc = match self.consumer {
            Consumer::Sum(_) => {
                jump(e, b, head, &[initial], loc);
                e.param(head, loc)
            }
            Consumer::Stop(_) => {
                jump(e, b, head, &[], loc);
                initial
            }
        };
        let step = e.emit(head, Op::Advance, &[it], loc);
        let condition = e.emit(head, Op::Ready, &[step], loc);
        let yes = e.edge(live, &[]);
        let no = e.edge(exit, &[acc]);
        e.end(head, Term::Branch { condition, yes, no }, loc);
        let item = e.emit(live, Op::Item, &[step], loc);
        match self.consumer {
            Consumer::Sum(_) => {
                let add = e.emit(live, Op::Binary(Binary::Add), &[acc, item], loc);
                jump(e, live, head, &[add], loc)
            }
            Consumer::Stop(stop) => {
                let condition = e.emit(live, Op::Truth, &[item], loc);
                let done = e.edge(exit, &[condition]);
                let again = e.edge(head, &[]);
                let (yes, no) = if stop { (done, again) } else { (again, done) };
                e.end(live, Term::Branch { condition, yes, no }, loc)
            }
        }
    }
}
