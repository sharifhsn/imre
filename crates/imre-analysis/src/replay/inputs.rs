//! Conditional replay across calls separated by arbitrary user code.
//!
//! A loop invariant can rely on stable borrows within its region. A call
//! result kept across arbitrary steps cannot. Close the transitive effects
//! over only immutable scalar inputs and fresh local state. Track even
//! unused calculations if they can alter control or raise an exception.
use super::*;
use crate::{Fact, Input, RecordRegion};
use imre_ir::Class;
use std::collections::{BTreeMap, BTreeSet};

/// The logical key is independent of scalar representation. Components
/// index exact immutable tuples. Arguments index the bound formals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPart {
    pub argument: usize,
    pub component: Option<u32>,
}

struct Summary {
    required: Box<[u64]>,
    recursive: bool,
}

type Summaries = Vec<Option<Summary>>;

impl Replay<'_> {
    /// An entry means two normal calls with identical keys have the
    /// same scalar result. Never speculate the first evaluation, store a
    /// failure, or infer that the function will return. Require substantial
    /// potential work (currently transitive recursion) to justify a key.
    pub fn keys(
        p: &Program,
        a: &Analysis,
        regions: &[RecordRegion],
    ) -> BTreeMap<Func, Box<[KeyPart]>> {
        let mut keys = BTreeMap::new();
        if !a.issues.is_empty() || !a.calls.order.iter().any(|g| g.recursive) {
            return keys;
        }
        let private: BTreeSet<_> = regions.iter().map(|r| r.class).collect();
        let mut complete: Summaries = (0..a.frames.len()).map(|_| None).collect();
        'groups: for group in &a.calls.order {
            let mut recursive = group.recursive;
            for g in &group.callees {
                for f in &a.calls.order[g.index()].members {
                    let Some(row) = &complete[f.index()] else {
                        continue 'groups;
                    };
                    recursive |= row.recursive;
                }
            }
            // Internal edges import all their operands. Publish summaries
            // together, after every member passed the effect check.
            let Some(rows) = group
                .members
                .iter()
                .map(|&f| Demand::solve(p, a, f, &private, &complete))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            for (&f, required) in group.members.iter().zip(rows) {
                if recursive && let Some(parts) = key(a, f, &p.function(f).body, &required) {
                    keys.insert(f, parts);
                }
                complete[f.index()] = Some(Summary {
                    required,
                    recursive,
                });
            }
        }
        keys
    }
}

/// One-level tuple demand. A wide or uncertain projection conservatively
/// demands the whole operand. Its consumers can then decline the key.
const ALL: u64 = u64::MAX;
fn lane(i: u32) -> u64 {
    1u64.checked_shl(i).unwrap_or(ALL)
}

fn key(a: &Analysis, f: Func, body: &Body, required: &[u64]) -> Option<Box<[KeyPart]>> {
    let frame = a.frame(f);
    if !frame.result.kind()?.integer() {
        return None;
    }
    let mut parts = Vec::new();
    for (argument, (&v, &mask)) in body.params(Body::ENTRY).iter().zip(required).enumerate() {
        let value = frame.fact(v);
        let kind = value.kind()?;
        match kind {
            Kind::None => (),
            Kind::Class(_) | Kind::Function(_) if a.singleton(kind) => (),
            Kind::Int | Kind::Bool => {
                if mask != 0 {
                    parts.push(KeyPart {
                        argument,
                        component: None,
                    });
                }
            }
            Kind::Tuple(n) if n <= 64 => {
                let sites = value.sites.as_slice()?;
                if sites.is_empty() {
                    return None;
                }
                for i in 0..n {
                    // Check even unused slots for imported mutable graphs.
                    if !sites.iter().all(|&s| {
                        a.memory
                            .get(&Place::Component(s, i))
                            .and_then(Fact::kind)
                            .is_some_and(Kind::integer)
                    }) {
                        return None;
                    }
                    if mask & lane(i) != 0 {
                        parts.push(KeyPart {
                            argument,
                            component: Some(i),
                        });
                    }
                }
            }
            _ => return None,
        }
    }
    (!parts.is_empty() && parts.len() <= 4).then(|| parts.into())
}

/// Deduce required inputs backwards over SSA copies and live edges.
/// Projecting an unused component is harmless only for an exact tuple.
struct Demand {
    masks: Vec<u64>,
    incoming: Vec<Vec<(Value, u64)>>,
}

impl Demand {
    fn solve(
        p: &Program,
        a: &Analysis,
        f: Func,
        private: &BTreeSet<Class>,
        complete: &Summaries,
    ) -> Option<Box<[u64]>> {
        let body = &p.function(f).body;
        let frame = a.frame(f);
        if body.is_generator()
            || a.needs_environment(p, f)
            || frame.observes_handler()
            || !frame.resumes.is_empty()
        {
            return None;
        }
        let n = body.values().len();
        let mut demand = Self {
            masks: vec![0; n],
            incoming: vec![vec![]; n],
        };
        for e in body.edges().filter(|&e| frame.taken(e)) {
            for (&dst, &src) in body.params(body.target(e)).iter().zip(body.inputs(e)) {
                demand.incoming[dst.index()].push((src, 0));
            }
        }
        for b in body.blocks().filter(|&b| frame.live(b)) {
            if matches!(body.term(b), Term::Raise { .. } | Term::Yield { .. }) {
                return None;
            }
            if let Some(v) = body.term(b).operand() {
                demand.masks[v.index()] = ALL;
            }
            for &v in body.ops(b) {
                let args = body.args(v);
                let op = body.op(v);
                let site = Site::new(f, v);
                if matches!(body.inst(v).unwind, Unwind::Handler(_))
                    || a.barriers.contains(&site) && !matches!(op, Op::Set(_))
                {
                    return None;
                }
                let tuple = |x| match frame.fact(x).kind() {
                    Some(Kind::Tuple(n)) => Some(n),
                    _ => None,
                };
                match op {
                    Op::ReadLocal(_) if !frame.fact(args[0]).has(Kind::Unbound) => {
                        demand.incoming[v.index()].push((args[0], 0));
                        continue;
                    }
                    Op::Unpack(n) if tuple(args[0]) == Some(n) => {
                        demand.incoming[v.index()].push((args[0], 0));
                        continue;
                    }
                    Op::Project(i) if i < tuple(args[0])? => {
                        demand.incoming[v.index()].push((args[0], lane(i)));
                        continue;
                    }
                    Op::Index => {
                        let n = i64::from(tuple(args[0])?);
                        let i = frame.fact(args[1]).exact_int()?;
                        if !(-n..n).contains(&i) {
                            return None;
                        }
                        demand.incoming[v.index()].push((args[0], lane(i.rem_euclid(n) as u32)));
                        continue;
                    }
                    Op::LoadGlobal(name) => {
                        let place = Place::Global(p.function(f).file, name);
                        let kind = frame.fact(v).kind()?;
                        if !a.initialized.contains(&place)
                            || !a.singleton(kind)
                            || !matches!(kind, Kind::Class(_) | Kind::Function(_))
                        {
                            return None;
                        }
                    }
                    Op::Call | Op::CallNamed(_) => {
                        let [call] = frame.calls.get(&v)?.as_slice() else {
                            return None;
                        };
                        if frame.fact(args[0]).kind() != Some(call.target)
                            || !a.singleton(call.target)
                            || call.rest.is_some()
                            || !matches!(call.target, Kind::Function(_) | Kind::Class(_))
                            || matches!(call.target, Kind::Class(c) if !private.contains(&c))
                        {
                            return None;
                        }
                        let callee = complete[call.callee.index()].as_ref();
                        demand.masks[args[0].index()] = ALL;
                        for (i, input) in call.inputs.iter().enumerate() {
                            match *input {
                                Input::Value(x) => {
                                    demand.masks[x.index()] |=
                                        callee.map_or(ALL, |row| row.required[i]);
                                }
                                Input::Default(name) => {
                                    let def = p.versions.definition(call.callee);
                                    let k = a.memory.get(&Place::Default(def, name))?.kind()?;
                                    if !a.unique_functions.contains(&def)
                                        || !(matches!(k, Kind::None | Kind::Int | Kind::Bool)
                                            || matches!(k, Kind::Function(_) | Kind::Class(_))
                                                && a.singleton(k))
                                    {
                                        return None;
                                    }
                                }
                                Input::Instance => (),
                                _ => return None,
                            }
                        }
                        continue;
                    }
                    Op::Get(name) | Op::Set(name) => {
                        // A read of an inherited value could observe
                        // class mutation between calls. Require a populated
                        // instance field on every non-null alternative.
                        let kinds = frame.fact(args[0]).kinds.as_slice()?;
                        if kinds.is_empty()
                            || !kinds.iter().all(|&k| match k {
                                Kind::None => matches!(op, Op::Get(_)),
                                Kind::Record(c) => {
                                    private.contains(&c)
                                        && a.initialized.contains(&Place::Field(c, name))
                                }
                                _ => false,
                            })
                        {
                            return None;
                        }
                    }
                    Op::Compare(Compare::Is | Compare::IsNot)
                        if args
                            .iter()
                            .any(|&v| frame.fact(v).kind() == Some(Kind::None)) => {}
                    Op::Compare(Compare::Is | Compare::IsNot) => return None,
                    Op::Compare(_) | Op::Unary(_) | Op::Binary(_) | Op::Augment(_)
                        if args
                            .iter()
                            .all(|&x| frame.fact(x).kind().is_some_and(Kind::integer))
                            && frame.fact(v).kind().is_some_and(Kind::integer) => {}
                    Op::None
                    | Op::Int(_)
                    | Op::Bool(_)
                    | Op::Unbound(_)
                    | Op::Tuple
                    | Op::Truth
                    | Op::IsUnbound
                    | Op::IsFunction(_)
                    | Op::IsRecord(_)
                    | Op::IsBuiltin(_)
                    | Op::FitsIndex(_) => (),
                    _ => return None,
                }
                for &arg in args {
                    demand.masks[arg.index()] = ALL;
                }
            }
        }
        let mut todo: Vec<_> = body
            .values()
            .filter(|v| demand.masks[v.index()] != 0)
            .collect();
        while let Some(v) = todo.pop() {
            for &(src, select) in &demand.incoming[v.index()] {
                let mask = if select == 0 {
                    demand.masks[v.index()]
                } else {
                    select
                };
                let old = &mut demand.masks[src.index()];
                if *old | mask != *old {
                    *old |= mask;
                    todo.push(src);
                }
            }
        }
        Some(
            body.params(Body::ENTRY)
                .iter()
                .map(|v| demand.masks[v.index()])
                .collect(),
        )
    }
}
