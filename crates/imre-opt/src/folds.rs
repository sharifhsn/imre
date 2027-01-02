//! Expand resolved consumers after argument binding, in both native modes.
//! The continuation parameter has the original call value ID, so the
//! surrounding expression, arguments and exceptional exits stay ordered.
use imre_analysis::{Analysis, Fact, Frame, Kind, Place};
use imre_ir::{
    Binary, BlockId, Body, Builder, Builtin, Func, Op, Program, Span, Symbol, Term, Value,
    VerifiedProgram,
};

mod compensated;
use compensated::{Literals, Start};
enum Consumer {
    Sum(Option<Value>, Option<Start>),
    Stop(bool),
}
struct Fold {
    builtin: Builtin,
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
    if !matches!(operation, Builtin::Sum | Builtin::Any | Builtin::All) {
        return None;
    }
    operation.bind_consumer(p, 1 + rest.len(), keys).ok()?;
    let src = frame.fact(source);
    let kind = src.kind()?;
    if !matches!(
        kind,
        Kind::List
            | Kind::Set
            | Kind::Dict
            | Kind::DictView(_)
            | Kind::Range
            | Kind::Tuple(_)
            | Kind::Iterator
            | Kind::Str
            | Kind::Bytes
            | Kind::Argv
    ) {
        return None;
    }
    let empty = empty(a, src);
    let consumer = match operation {
        Builtin::Sum => {
            let initial = rest.first().copied();
            let start = initial.map(|i| frame.fact(i));
            let seed = match start {
                None => Kind::Int,
                Some(f) => f.kind()?,
            };
            if !seed.numeric() {
                return None;
            }
            let compensation = if empty {
                None
            } else {
                let items = a.items(src);
                let kinds = items.kinds.as_slice()?;
                if kinds.is_empty() || !kinds.iter().all(|k| k.numeric()) {
                    return None;
                }
                match seed {
                    Kind::Float => Some(Start::Float),
                    Kind::Int if kinds == [Kind::Float] => {
                        if a.policy.wrap() || start.is_none_or(|f| f.interval.word()) {
                            Some(Start::Word)
                        } else {
                            Some(Start::Checked)
                        }
                    }
                    Kind::Bool if kinds == [Kind::Float] => None,
                    _ if kinds.iter().all(|k| k.integer()) => None,
                    _ => return None,
                }
            };
            Consumer::Sum(initial, compensation)
        }
        Builtin::All | Builtin::Any => Consumer::Stop(operation == Builtin::Any),
        _ => return None,
    };
    Some(Fold {
        builtin: operation,
        source,
        consumer,
        empty,
    })
}

pub(super) fn expand(p: &mut VerifiedProgram, a: &Analysis) -> Result<usize, String> {
    let mut count = 0;
    let mut edits = vec![];
    let constants = Literals::new(p);
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, fr)| fr.reachable()) {
        let f = Func::at(i);
        let body = &p.function(f).body;
        let mut edit = None;
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for &v in body.ops(b).iter().rev() {
                if let Some(fold) = resolve(p, a, frame, body, v) {
                    let builder = edit.get_or_insert_with(|| Builder::edit(body));
                    builder.expand(v, |builder| {
                        let (b, exit) = crate::open_builtin(builder, body, b, v, fold.builtin)?;
                        fold.apply(builder, b, exit, constants, body.span(v));
                        Ok(())
                    })?;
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
    fn apply(self, e: &mut Builder, b: BlockId, exit: BlockId, constants: Literals, loc: Span) {
        let initial = match self.consumer {
            Consumer::Sum(Some(start), _) => start,
            Consumer::Sum(None, _) => e.emit(b, Op::Int(constants.zero), &[], loc),
            Consumer::Stop(stop) => e.emit(b, Op::Bool(!stop), &[], loc),
        };
        let it = e.emit(b, Op::Iter, &[self.source], loc);
        if self.empty {
            jump(e, b, exit, &[initial], loc);
            return;
        }
        if let Consumer::Sum(_, Some(start)) = self.consumer {
            return start.expand(e, b, exit, [it, initial], constants, loc);
        }
        let head = e.block();
        let live = e.block();
        let acc = match self.consumer {
            Consumer::Sum(..) => {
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
            Consumer::Sum(..) => {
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
