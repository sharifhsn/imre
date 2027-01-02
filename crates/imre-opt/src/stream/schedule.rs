//! Abstract execution over sequence roles. Every operation in a
//! candidate must consume or produce one of these roles. In particular,
//! an unclassified read, store or escape prevents forwarding a collection.
//! Block arguments copy roles and each back edge must restore them,
//! except for the unique accumulator.
use super::{Apply, Count, Pipeline};
use imre_analysis::{
    Analysis, Call, Frame, Input, Kind, Member, Place, Resolution, loops::CursorLoop,
};
use imre_ir::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Indices(Count),
    Rows,
    Tail,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Dead,
    None,
    Count(Count),
    Builtin(Builtin),
    OneSlot,
    Rows,
    First,
    Suffix,
    Tail,
    Range(Count),
    Cursor(Source),
    Lookup(Op),
    Append,
    Current,
    Fresh,
    Acc,
    Updated,
    Result,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Storage {
    Growing,
    Fixed(Count),
}

#[derive(Default)]
struct Schedule {
    storage: Option<Storage>,
    producer: Option<(Class, Count, Apply)>,
    maps: Vec<Apply>,
    fold: Option<Apply>,
    may_raise: bool,
}
impl Schedule {
    fn phase(&mut self, may_raise: bool) -> Option<()> {
        if self.may_raise && may_raise {
            return None;
        }
        self.may_raise |= may_raise;
        Some(())
    }
}

pub(super) fn prove(p: &Program, a: &Analysis, f: Func, g: &Graph) -> Option<Pipeline> {
    let body = &p.function(f).body;
    if !body
        .values()
        .any(|v| matches!(body.op(v), Op::List | Op::ListBuilder))
        || !body.values().any(|v| body.op(v) == Op::Advance)
    {
        return None;
    }
    let mut s = Schedule::default();
    Scan::new(p, a, f, false)?.walk(g, &mut s)?;
    let (_, bound, build) = s.producer?;
    Some(Pipeline {
        bound,
        build,
        maps: s.maps,
        reduce: s.fold?,
    })
}

struct Scan<'a> {
    p: &'a Program,
    a: &'a Analysis,
    f: Func,
    body: &'a Body,
    fr: &'a Frame,
    values: Vec<Role>,
    helper: bool,
}

impl<'a> Scan<'a> {
    fn new(p: &'a Program, a: &'a Analysis, f: Func, helper: bool) -> Option<Self> {
        let function = p.function(f);
        let body = &function.body;
        if !function.captures.is_empty()
            || a.calls.order[a.calls.component(f)?.index()].recursive
            || body.values().any(|v| {
                body.context(v).is_some() || matches!(body.inst(v).unwind, Unwind::Handler(_))
            })
        {
            return None;
        }
        let fr = a.frame(f);
        let mut values = vec![Role::Dead; body.values().len()];
        if helper {
            let &[arg] = body.params(Body::ENTRY) else {
                return None;
            };
            values[arg.index()] = Role::Rows;
        } else {
            for &v in body.params(Body::ENTRY) {
                if fr.fact(v).kind() == Some(Kind::Int) {
                    values[v.index()] = Role::Count(Count::Parameter(v));
                }
            }
        }
        Some(Self {
            p,
            a,
            f,
            body,
            fr,
            values,
            helper,
        })
    }

    fn read(&self, v: Value) -> Option<Role> {
        let x = self.values[v.index()];
        (x != Role::Dead).then_some(x)
    }
    fn literal(&self, r: Role, n: &str) -> bool {
        matches!(r, Role::Count(Count::Constant(s)) if self.p.name(s)==n)
    }

    fn copy_edge(&mut self, edge: EdgeId) {
        for (&dest, &src) in self
            .body
            .params(self.body.target(edge))
            .iter()
            .zip(self.body.inputs(edge))
        {
            self.values[dest.index()] = self.values[src.index()];
        }
    }
    fn call(&self, v: Value) -> Option<&Call> {
        let [call] = self.fr.calls.get(&v)?.as_slice() else {
            return None;
        };
        // A single user callee can share a dynamic site with a native
        // operation or a non-callable alternative. Require the full target.
        if self.fr.fact(self.body.args(v)[0]).kind() != Some(call.target)
            || self.p.versions.definition(call.callee) != call.callee
            || call.rest.is_some()
            || call
                .inputs
                .iter()
                .any(|i| !matches!(i, Input::Value(_) | Input::Receiver | Input::Instance))
        {
            return None;
        }
        Some(call)
    }

    fn walk(mut self, g: &Graph, s: &mut Schedule) -> Option<()> {
        let mut block = Body::ENTRY;
        let mut seen = vec![false; self.body.blocks().len()];
        loop {
            if std::mem::replace(&mut seen[block.index()], true) {
                return None;
            }
            for &v in self.body.ops(block) {
                self.values[v.index()] = self.outside(v, s)?;
            }
            match self.body.term(block) {
                Term::Return(x) if self.read(x)? == Role::Result && seen.iter().all(|&b| b) => {
                    return Some(());
                }
                Term::Jump(edge) => {
                    let header = self.body.target(edge);
                    let loop_ = CursorLoop::discover(self.body, g, self.a, self.f, header)?;
                    let &[row] = loop_.order.as_slice() else {
                        return None;
                    };
                    let &[back] = loop_.back.as_slice() else {
                        return None;
                    };
                    let Term::Branch { condition, yes, .. } = self.body.term(header) else {
                        return None;
                    };
                    if loop_.enter != edge
                        || self.body.ops(header) != [loop_.advance, condition]
                        || self.body.term(row) != Term::Jump(back)
                        || std::mem::replace(&mut seen[header.index()], true)
                        || std::mem::replace(&mut seen[row.index()], true)
                    {
                        return None;
                    }
                    self.copy_edge(edge);
                    self.iteration(&loop_, yes, back, row, s)?;
                    self.copy_edge(loop_.exit);
                    block = self.body.target(loop_.exit);
                }
                _ => return None,
            }
        }
    }

    fn global(&self, n: Symbol) -> Option<Role> {
        self.a
            .initialized
            .contains(&Place::Global(self.p.function(self.f).file, n))
            .then_some(Role::Lookup(Op::LoadGlobal(n)))
    }

    fn outside(&self, v: Value, s: &mut Schedule) -> Option<Role> {
        let body = self.body;
        let args = body.args(v);
        let op = body.op(v);
        Some(match op {
            Op::Unbound(_) => Role::Dead,
            Op::ReadLocal(_) => self.read(args[0])?,
            Op::None => Role::None,
            Op::Builtin(b) => Role::Builtin(b),
            Op::Int(n) => Role::Count(Count::Constant(n)),
            Op::LoadGlobal(n) if args.is_empty() => self.global(n)?,
            Op::List if args.len() == 1 && self.read(args[0])? == Role::None => Role::OneSlot,
            Op::List
                if args.is_empty()
                    && !self.helper
                    && s.storage.replace(Storage::Growing).is_none() =>
            {
                Role::Rows
            }
            Op::ListBuilder
                if !self.helper
                    && matches!(self.read(args[0])?, Role::Range(_))
                    && s.storage.replace(Storage::Growing).is_none() =>
            {
                Role::Rows
            }
            Op::Binary(Binary::Mul) if !self.helper => {
                let bound = match (self.read(args[0])?, self.read(args[1])?) {
                    (Role::OneSlot, Role::Count(n)) | (Role::Count(n), Role::OneSlot) => n,
                    _ => return None,
                };
                if s.storage.replace(Storage::Fixed(bound)).is_some() {
                    return None;
                }
                Role::Rows
            }
            Op::Call => match self.read(args[0])? {
                Role::Builtin(Builtin::Range) if args.len() == 2 => {
                    let Role::Count(n) = self.read(args[1])? else {
                        return None;
                    };
                    Role::Range(n)
                }
                Role::Builtin(Builtin::Slice)
                    if args.len() == 4
                        && self.literal(self.read(args[1])?, "1")
                        && self.read(args[2])? == Role::None
                        && self.read(args[3])? == Role::None =>
                {
                    Role::Suffix
                }
                Role::Lookup(Op::LoadGlobal(_))
                    if !self.helper
                        && args.len() == 2
                        && self.read(args[1])? == Role::Rows
                        && s.producer.is_some()
                        && s.fold.is_none() =>
                {
                    let call = self.call(v)?;
                    if !matches!(call.target, Kind::Function(_))
                        || self.p.function(call.callee).file != self.p.function(self.f).file
                    {
                        return None;
                    }
                    let helper = Self::new(self.p, self.a, call.callee, true)?;
                    let graph = verify_body(helper.body).ok()?;
                    helper.walk(&graph, s)?;
                    Role::Result
                }
                _ => return None,
            },
            Op::Index
                if self.read(args[0])? == Role::Rows
                    && s.producer.is_some()
                    && s.fold.is_none() =>
            {
                let index = self.read(args[1])?;
                if self.literal(index, "0") {
                    Role::First
                } else if index == Role::Suffix {
                    Role::Tail
                } else {
                    return None;
                }
            }
            Op::Iter => Role::Cursor(match self.read(args[0])? {
                Role::Range(n) => Source::Indices(n),
                Role::Rows if s.producer.is_some() => Source::Rows,
                Role::Tail => Source::Tail,
                _ => return None,
            }),
            _ => return None,
        })
    }

    fn iteration(
        &mut self,
        region: &CursorLoop,
        yes: EdgeId,
        back: EdgeId,
        row: BlockId,
        s: &mut Schedule,
    ) -> Option<()> {
        let body = self.body;
        let cursor = body.args(region.advance)[0];
        let Role::Cursor(source) = self.read(cursor)? else {
            return None;
        };
        let params = body.params(region.header);
        if s.fold.is_some() {
            return None;
        }
        match source {
            Source::Indices(_) if self.helper || s.producer.is_some() => return None,
            Source::Rows if self.helper || s.producer.is_none() => return None,
            Source::Tail => {
                let mut seed = None;
                for &v in params {
                    if self.values[v.index()] == Role::First && seed.replace(v).is_some() {
                        return None;
                    }
                }
                self.values[seed?.index()] = Role::Acc;
            }
            _ => (),
        }
        self.copy_edge(yes);
        let mut effect = Stage::default();
        for &v in body.ops(row) {
            let args = body.args(v);
            let value = match body.op(v) {
                Op::Item if args == [region.advance] => Role::Current,
                Op::ReadLocal(_) => self.read(args[0])?,
                Op::LoadGlobal(n) if args.is_empty() => self.global(n)?,
                Op::Get(n) => match (source, self.read(args[0])?) {
                    (Source::Indices(_), Role::Rows)
                        if self.fr.fact(v).kind() == Some(Kind::Member(Member::Append)) =>
                    {
                        Role::Append
                    }
                    (Source::Rows, Role::Current) | (Source::Tail, Role::Acc) => {
                        let (c, _, _) = s.producer?;
                        if self.a.memory.contains_key(&Place::Field(c, n)) {
                            return None;
                        }
                        let Resolution::Fixed(key) = self.a.special(self.p, c, self.p.name(n))
                        else {
                            return None;
                        };
                        let Some(Kind::Function(f)) = self.a.slot(key).kind() else {
                            return None;
                        };
                        if self.fr.fact(v).kind() != Some(Kind::Method(f, c)) {
                            return None;
                        }
                        Role::Lookup(Op::Get(n))
                    }
                    _ => return None,
                },
                Op::SetIndex
                    if matches!(source,Source::Indices(n) if s.storage?==Storage::Fixed(n))
                        && self.read(args[0])? == Role::Rows
                        && self.read(args[1])? == Role::Current
                        && self.read(args[2])? == Role::Fresh =>
                {
                    effect.store()?
                }
                Op::Call => self.application(v, source, s, &mut effect)?,
                _ => return None,
            };
            self.values[v.index()] = value;
        }
        for (&param, &src) in params.iter().zip(body.inputs(back)) {
            let start = self.values[param.index()];
            let next = self.values[src.index()];
            if start == Role::Acc && next == Role::Updated {
                self.values[param.index()] = Role::Result;
            } else if start != next || start == Role::Acc {
                return None;
            }
        }
        match source {
            Source::Indices(_) if !effect.stored || s.producer.is_none() => return None,
            Source::Tail if s.fold.is_none() => return None,
            _ => (),
        }
        s.phase(effect.may_raise)
    }

    fn application(
        &self,
        v: Value,
        source: Source,
        s: &mut Schedule,
        effect: &mut Stage,
    ) -> Option<Role> {
        let (target, operands) = self.body.args(v).split_first()?;
        let origin = self.read(*target)?;
        if origin == Role::Append
            && matches!(source, Source::Indices(_))
            && s.storage? == Storage::Growing
            && operands.len() == 1
            && self.read(operands[0])? == Role::Fresh
        {
            return effect.store();
        }
        let Role::Lookup(lookup) = origin else {
            return None;
        };
        let call = self.call(v)?;
        let op = Apply {
            lookup,
            loc: self.body.span(v),
        };
        let method = matches!(lookup, Op::Get(_));
        let expected: &[Role] = match (source, method) {
            (Source::Rows, true) => &[],
            (Source::Tail, false) => &[Role::Acc, Role::Current],
            _ => &[Role::Current],
        };
        if expected.len() != operands.len()
            || operands
                .iter()
                .zip(expected)
                .any(|(&arg, &role)| self.read(arg) != Some(role))
        {
            return None;
        }
        let (class, records) = match source {
            Source::Indices(n) => {
                let Kind::Class(c) = call.target else {
                    return None;
                };
                if method
                    || s.producer.replace((c, n, op)).is_some()
                    || self.a.special(self.p, c, "__new__") != Resolution::Absent
                    || self.a.frame(call.callee).result.kind() != Some(Kind::None)
                {
                    return None;
                }
                let Resolution::Fixed(key) = self.a.special(self.p, c, "__init__") else {
                    return None;
                };
                if self.a.slot(key).kind() != Some(Kind::Function(call.callee)) {
                    return None;
                }
                (c, 1)
            }
            Source::Rows | Source::Tail => {
                let (class, _, _) = s.producer?;
                if !matches!(
                    (method, call.target),
                    (true, Kind::Method(..)) | (false, Kind::Function(_))
                ) {
                    return None;
                }
                (class, if source == Source::Tail { 2 } else { 1 })
            }
        };
        let summary = self.a.local_fields(self.p, call.callee, class, records)?;
        effect.may_raise |= summary.may_raise;
        Some(match source {
            Source::Indices(_) => Role::Fresh,
            Source::Rows => {
                s.maps.push(op);
                Role::Dead
            }
            Source::Tail if summary.returns_first && s.fold.replace(op).is_none() => Role::Updated,
            _ => return None,
        })
    }
}

#[derive(Default)]
struct Stage {
    stored: bool,
    may_raise: bool,
}
impl Stage {
    fn store(&mut self) -> Option<Role> {
        if std::mem::replace(&mut self.stored, true) {
            return None;
        }
        Some(Role::Dead)
    }
}
