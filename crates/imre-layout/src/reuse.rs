//! A previous successful scalar result lives at the repetition boundary.
//! Never share a slot between activations or two instances of a cursor.
use crate::{Action, Allocation, Layout, Plan, Traversal, Ty, placement::Budget};
use imre_analysis::{Adapter, Input, KeyPart, Kind, Site};
use imre_ir::Func;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReuseSite {
    Call(Site),
    Cursor(Func),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reuse {
    pub callee: Func,
    pub parts: Box<[KeyPart]>,
}

impl Reuse {
    fn cost(&self) -> usize {
        16 + 8 * self.parts.len()
    }
}

fn scalar(p: &Plan<'_>, source: Ty, component: Option<u32>) -> bool {
    match component {
        None => source.integer(),
        Some(i) => matches!(p.types.get(source), Layout::Tuple(parts)
            if parts.get(i as usize).is_some_and(|ty| ty.integer())),
    }
}

type Keys = BTreeMap<Func, Box<[KeyPart]>>;

fn candidates(p: &Plan<'_>, keys: &Keys) -> BTreeMap<ReuseSite, (Func, usize, Reuse)> {
    let a = p.analysis;
    let mut result = BTreeMap::new();
    if keys.is_empty() {
        return result;
    }
    let mut cursors = BTreeMap::new();
    for (&s, adapter) in &a.adapters {
        if let Adapter::Map(apply) = *adapter {
            cursors
                .entry(apply)
                .and_modify(|v| *v = None)
                .or_insert(Some(s));
        }
    }
    for (apply, site) in cursors {
        let (Some(site), Some(parts)) = (site, keys.get(&apply)) else {
            continue;
        };
        let inst = p.body(site.function).inst(site.value);
        let Layout::Iterator {
            source: Traversal::Map {
                apply: f, inputs, ..
            },
            ..
        } = p.types.get(inst.ty)
        else {
            continue;
        };
        if *f != apply
            || !matches!(inst.action, Action::Iterator)
            || !p.body(apply).result.integer()
            || !parts.iter().all(|part| {
                let Some(i) = part.argument.checked_sub(1) else {
                    return false;
                };
                inputs.get(i).is_some_and(|&input| {
                    matches!(p.types.get(input),
                    Layout::Iterator { item, .. } if scalar(p, *item, part.component))
                })
            })
        {
            continue;
        }
        let reuse = Reuse {
            callee: apply,
            parts: parts.clone(),
        };
        let first = if inst.allocation == Allocation::Frame {
            reuse.cost()
        } else {
            0
        };
        result.insert(ReuseSite::Cursor(apply), (site.function, first, reuse));
    }
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
        let f = Func::at(i);
        let body = &p.program.function(f).body;
        if body.is_generator()
            || !frame
                .calls
                .values()
                .flatten()
                .any(|c| keys.contains_key(&c.callee))
        {
            continue;
        }
        for v in frame.repeated_calls(body) {
            let inst = p.body(f).inst(v);
            let Action::Direct(call) = &inst.action else {
                continue;
            };
            let Some(parts) = keys.get(&call.callee) else {
                continue;
            };
            if !matches!(call.target, Kind::Function(_))
                || call.rest.is_some()
                || !p.body(call.callee).result.integer()
                || !parts.iter().all(|part| {
                    matches!(call.inputs.get(part.argument),
                    Some(Input::Value(v)) if scalar(p, p.body(f).ty(*v), part.component))
                })
            {
                continue;
            }
            let reuse = Reuse {
                callee: call.callee,
                parts: parts.clone(),
            };
            result.insert(ReuseSite::Call(Site::new(f, v)), (f, reuse.cost(), reuse));
        }
    }
    result
}

pub(super) fn select(
    p: &Plan<'_>,
    budgets: &mut [Budget],
    keys: &Keys,
) -> BTreeMap<ReuseSite, Reuse> {
    candidates(p, keys)
        .into_iter()
        .filter_map(|(s, (f, cost, reuse))| budgets[f.index()].reserve(cost).then_some((s, reuse)))
        .collect()
}

pub(super) fn valid(p: &Plan<'_>, keys: &Keys) -> bool {
    let available = candidates(p, keys);
    p.reuse.iter().all(|(site, reuse)| {
        available
            .get(site)
            .is_some_and(|(_, _, allowed)| allowed == reuse)
    })
}
