//! Expand resolved consumers after argument binding, in both native modes.
//! The continuation parameter has the original call value ID, so the
//! surrounding expression, arguments and exceptional exits stay ordered.
use imre_analysis::{Analysis, Fact, Frame, Kind, Place};
use imre_ir::{Binary, BlockId, Body, Builder, Builtin, Op, Program, Span, Symbol, Term, Value};

mod compensated;
pub(super) mod selection;

struct Walker<'a> {
    e: &'a mut Builder,
    loc: Span,
}
impl Walker<'_> {
    fn step(
        &mut self,
        b: BlockId,
        it: Value,
        exhausted: BlockId,
        args: &[Value],
    ) -> (BlockId, Value) {
        let s = self.e.emit(b, Op::Advance, &[it], self.loc);
        let condition = self.e.emit(b, Op::Ready, &[s], self.loc);
        let live = self.e.block();
        let yes = self.e.edge(live, &[]);
        let no = self.e.edge(exhausted, args);
        self.e.end(b, Term::Branch { condition, yes, no }, self.loc);
        let item = self.e.emit(live, Op::Item, &[s], self.loc);
        (live, item)
    }
}

pub(super) use compensated::Literals;
use compensated::Start;
enum Consumer {
    Sum(Option<Value>, Option<Start>),
    Stop(bool),
}
pub(super) struct Fold {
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

pub(super) fn resolve(
    p: &Program,
    a: &Analysis,
    frame: &Frame,
    body: &Body,
    v: Value,
    operation: Builtin,
) -> Option<Fold> {
    let keys: &[Symbol] = match body.op(v) {
        Op::Call => &[],
        Op::CallNamed(names) => &p.keywords[names.index()],
        _ => return None,
    };
    let &[_, source, ref rest @ ..] = body.args(v) else {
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
        source,
        consumer,
        empty,
    })
}

fn jump(e: &mut Builder, b: BlockId, to: BlockId, args: &[Value], loc: Span) {
    let next = e.edge(to, args);
    e.end(b, Term::Jump(next), loc);
}

impl Fold {
    pub(super) fn apply(
        self,
        e: &mut Builder,
        b: BlockId,
        exit: BlockId,
        constants: Literals,
        loc: Span,
    ) {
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
        let (live, item) = Walker { e, loc }.step(head, it, exit, &[acc]);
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
