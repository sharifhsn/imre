//! Split observed, incompatible argument shapes at actual call edges.
//! Shapes are a cost heuristic, never facts asserted about the new body.
//! Each revision starts its solve at bottom with the real inputs.
//
//! The residual implementation takes every unselected call. Clones share
//! the source body and cover an entire recursive component at a time. A
//! recursive call which changes shape widens inside its own component.

use super::Statistics;
use imre_analysis::{Analysis, Call, Fact, Input, Kind, Place, Site, analyze_verified as analyze};
use imre_ir::{Func, Op, Policy, Program, VerifiedProgram};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy)]
pub struct Budget {
    /// Includes the original residual implementation.
    pub versions_per_source: usize,
    /// Additional instruction, edge and block rows, including dead blocks.
    pub extra_rows: usize,
    /// Bounds repeated whole-program solves on chains of forwarders.
    pub rounds: usize,
}

fn weight(p: &Program, f: Func) -> usize {
    let b = &p.function(f).body;
    b.values().len() + b.edges().len() + b.blocks().len()
}
impl Budget {
    /// Spend up to one extra copy of the reachable program, capped for
    /// large graphs. Small drivers have room for several tiny helpers.
    pub fn for_program(p: &Program, a: &Analysis) -> Self {
        let rows = a
            .frames
            .iter()
            .enumerate()
            .filter(|(_, frame)| frame.reachable())
            .map(|(i, _)| weight(p, Func::at(i)))
            .sum::<usize>();
        Self {
            versions_per_source: 8,
            extra_rows: rows.clamp(1024, 65536),
            rounds: 6,
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Debug)]
enum Shape {
    Kind(Kind),
    Word,
    Flag(bool),
    Keyword(imre_ir::Symbol),
    Text(imre_ir::Symbol),
    Items(Kind, Kind),
}
fn shape(a: &Analysis, value: &Fact) -> Option<Shape> {
    let kind = value.kind()?;
    Some(match kind {
        Kind::Int if value.interval.word() => Shape::Word,
        Kind::Bool => Shape::Flag(value.truth()?),
        Kind::List | Kind::Set | Kind::Dict | Kind::Iterator => a
            .elements(&value.sites)
            .kind()
            .map_or(Shape::Kind(kind), |k| Shape::Items(kind, k)),
        _ => Shape::Kind(kind),
    })
}

type Key = (Func, Vec<Shape>);

/// Follow requested values back through SSA copies and bound arguments.
/// Specialize a literal only where a consumer needs one. Source strings
/// passed alongside a parse mode should remain ordinary data.
fn literal_parameters(p: &Program, a: &Analysis) -> BTreeSet<Site> {
    let mut parameters = BTreeSet::new();
    if a.literal_requests.is_empty() {
        return parameters;
    }
    let mut callers = BTreeMap::<Func, Vec<(Func, &Call)>>::new();
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
        for call in frame.calls.values().flatten() {
            callers
                .entry(call.callee)
                .or_default()
                .push((Func::at(i), call))
        }
    }
    let mut pending: Vec<_> = a.literal_requests.iter().copied().collect();
    while let Some(site) = pending.pop() {
        let f = site.function;
        let param = a.frame(f).origin(site.value);
        let body = &p.function(f).body;
        let Some(index) = body
            .params(imre_ir::Body::ENTRY)
            .iter()
            .position(|&v| v == param)
        else {
            continue;
        };
        if !parameters.insert(Site::new(f, param)) {
            continue;
        }
        for &(caller, call) in callers.get(&f).into_iter().flatten() {
            if let Some(&Input::Value(v)) = call.inputs.get(index) {
                pending.push(Site::new(caller, v));
            }
        }
    }
    parameters
}

fn signature(
    p: &Program,
    a: &Analysis,
    site: Site,
    call: &Call,
    literals: &BTreeSet<Site>,
) -> Option<Key> {
    let frame = a.frame(site.function);
    let body = &p.function(site.function).body;
    let callee = body.args(site.value)[0];
    let shape_of = |input| match input {
        Input::Value(v) => shape(a, frame.fact(v)),
        Input::Default(n) => shape(
            a,
            &a.slot(Place::Default(p.versions.definition(call.callee), n)),
        ),
        Input::Receiver => match frame.fact(callee).kind()? {
            Kind::Method(_, c) => Some(Shape::Kind(Kind::Record(c))),
            Kind::BoundClass(_, c) => Some(Shape::Kind(Kind::Class(c))),
            _ => None,
        },
        Input::Instance => match frame.fact(callee).kind()? {
            Kind::Class(c) => Some(Shape::Kind(Kind::Record(c))),
            _ => None,
        },
        Input::Varargs | Input::Kwargs => None,
    };
    let target = p.function(call.callee);
    let mut args = Vec::with_capacity(call.inputs.len());
    for (&param, &input) in target
        .body
        .params(imre_ir::Body::ENTRY)
        .iter()
        .zip(&call.inputs)
    {
        match input {
            Input::Value(_) if a.frame(call.callee).erased_return() == Some(param) => (),
            Input::Varargs | Input::Kwargs if target.unused_pack(param) => (),
            Input::Varargs => {
                args.push(Shape::Kind(Kind::Tuple(call.positional().len() as u32)));
                for &x in call.positional() {
                    args.push(shape_of(x)?);
                }
            }
            Input::Kwargs => {
                for &(k, v) in call.keywords() {
                    args.push(Shape::Keyword(k));
                    args.push(shape(a, frame.fact(v))?);
                }
            }
            _ if literals.contains(&Site::new(call.callee, param)) => {
                let literal = match input {
                    Input::Value(v) => frame.fact(v).text(),
                    Input::Default(n) => a
                        .slot(Place::Default(p.versions.definition(call.callee), n))
                        .text(),
                    _ => None,
                };
                args.push(if let Some(s) = literal {
                    Shape::Text(s)
                } else {
                    shape_of(input)?
                })
            }
            _ => args.push(shape_of(input)?),
        }
    }
    Some((call.callee, args))
}

#[derive(Default)]
struct Entries {
    /// All routes lacking a fixed target and shape stay on the residual.
    residual: bool,
    keys: BTreeMap<Key, Vec<Site>>,
}

fn inputs(p: &Program, a: &Analysis) -> Vec<Entries> {
    let literals = literal_parameters(p, a);
    let mut groups: Vec<_> = a.calls.order.iter().map(|_| Entries::default()).collect();
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, s)| s.reachable()) {
        let f = Func::at(i);
        let owner = a.calls.component(f);
        let body = &p.function(f).body;
        for (&v, calls) in &frame.calls {
            for call in calls {
                let group = a
                    .calls
                    .component(call.callee)
                    .expect("a bound call targets a live function");
                if Some(group) == owner {
                    continue;
                }
                let site = Site::new(f, v);
                let row = &mut groups[group.index()];
                if calls.len() == 1
                    && matches!(body.op(v), Op::Call | Op::CallNamed(_))
                    && let Some(key) = signature(p, a, site, call, &literals)
                {
                    row.keys.entry(key).or_default().push(site);
                } else {
                    row.residual = true;
                }
            }
        }
    }
    groups
}

/// Clone internal calls as a unit. A later-discovered target without a
/// route naturally falls back to the original definition.
fn copy_group(
    p: &mut VerifiedProgram,
    a: &Analysis,
    members: &[Func],
    entry: Func,
    sites: &[Site],
) -> Result<Func, String> {
    let versions = members
        .iter()
        .map(|&f| (f, p.fork_function(f)))
        .collect::<BTreeMap<_, _>>();
    for (&f, &version) in &versions {
        for (&v, calls) in &a.frame(f).calls {
            for call in calls {
                if let Some(&target) = versions.get(&call.callee) {
                    p.redirect(version, v, target)?;
                }
            }
        }
    }
    for site in sites {
        p.redirect(site.function, site.value, versions[&entry])?;
    }
    Ok(versions[&entry])
}

fn split(
    p: &mut VerifiedProgram,
    a: &Analysis,
    budget: &mut Budget,
    stats: &mut Statistics,
    cache: &mut BTreeMap<Key, Func>,
) -> Result<bool, String> {
    let mut counts = vec![1usize; p.functions.len()];
    for (_, root) in p.versions.iter() {
        counts[root.index()] += 1;
    }
    let mut frozen = vec![false; p.functions.len()];
    frozen[Program::ENTRY.index()] = true;
    for m in p.modules.values() {
        frozen[m.init.index()] = true;
    }
    let mut changed = false;
    for (component, mut group) in a.calls.order.iter().zip(inputs(p, a)) {
        // A forwarding caller can become precise only after an earlier
        // split. Reuse the already selected source shape even if the
        // residual now has just one remaining call site.
        let mut redirects = Vec::new();
        group.keys.retain(|(entry, shapes), sites| {
            if cache.is_empty() {
                return true;
            }
            let key = (p.versions.definition(*entry), shapes.clone());
            let Some(&existing) = cache.get(&key) else {
                return true;
            };
            if existing == *entry {
                group.residual = true;
            } else {
                for site in sites.iter() {
                    redirects.push((*site, existing));
                }
                changed = true;
                stats.reused_calls += sites.len();
            }
            false
        });
        for (site, existing) in redirects {
            p.redirect(site.function, site.value, existing)?;
        }
        if group.keys.len() < 2 && (!group.residual || group.keys.is_empty()) {
            continue;
        }
        // Every published class currently owns one static namespace.
        // Duplicating its creation requires a fresh class context as well.
        if component.members.iter().any(|&f| {
            let b = &p.function(f).body;
            frozen[f.index()]
                || b.values()
                    .any(|v| matches!(b.op(v), Op::Class(_) | Op::Function(_) | Op::Map(_)))
        }) {
            continue;
        }
        // Distinct entry points alone give no evidence of a type conflict.
        let mut conflicts = group.residual;
        let mut previous = None;
        for &(entry, _) in group.keys.keys() {
            conflicts |= previous == Some(entry);
            previous = Some(entry);
        }
        if !conflicts {
            continue;
        }
        let mut entries = group.keys.into_iter().collect::<Vec<_>>();
        if !group.residual {
            // Keep the largest equivalent group in the original body.
            let largest = entries
                .iter()
                .enumerate()
                .max_by_key(|(_, (_, sites))| sites.len())
                .unwrap()
                .0;
            entries.remove(largest);
        }
        let weight = component
            .members
            .iter()
            .map(|&f| weight(p, f))
            .sum::<usize>();
        let mut per_source = BTreeMap::<usize, usize>::new();
        for &f in &component.members {
            *per_source
                .entry(p.versions.definition(f).index())
                .or_default() += 1;
        }
        for ((entry, shapes), sites) in entries {
            if weight > budget.extra_rows
                || per_source
                    .iter()
                    .any(|(&i, &n)| counts[i].saturating_add(n) > budget.versions_per_source)
            {
                stats.deferred_groups += 1;
                continue;
            }
            let key = (p.versions.definition(entry), shapes);
            let target = copy_group(p, a, &component.members, entry, &sites)?;
            cache.insert(key, target);
            for (&i, &n) in &per_source {
                counts[i] += n;
            }
            budget.extra_rows -= weight;
            stats.extra_rows += weight;
            stats.versions += component.members.len();
            stats.redirected_calls += sites.len();
            changed = true;
        }
    }
    Ok(changed)
}

pub fn specialize(
    p: &mut VerifiedProgram,
    policy: Policy,
    budget: Option<Budget>,
) -> Result<(Analysis, Statistics), String> {
    let mut stats = Statistics {
        revised_bodies: crate::bindings::resolve(p)?,
        ..Statistics::default()
    };
    let mut a = analyze(p, policy)?;
    let mut budget = budget.unwrap_or_else(|| Budget::for_program(p, &a));
    let mut cache = BTreeMap::new();
    let mut guarded = false;
    loop {
        if !a.required_modules.is_empty() {
            break;
        }
        // Plan implicit calls against the original bodies. On an incomplete
        // graph, partitioning already-resolved calls need not wait for
        // unrelated missing bindings. It copies only the input revision,
        // never partially edited bodies. New versions can expand their own
        // calls with more precise information on the next iteration.
        let previous = stats.integrated_calls;
        let edits = crate::expand::prepare(p, &a, &mut stats, &mut budget)?;
        if edits.is_empty() && !guarded {
            guarded = true;
            crate::guards::specialize(p, &mut a, &mut budget, &mut stats)?;
            if stats.guarded_regions != 0 {
                continue;
            }
        }
        // A replaced call is now a continuation parameter. Do not
        // select a version for the old call in this same revision.
        let changed = previous == stats.integrated_calls
            && (edits.is_empty() || !a.issues.is_empty())
            && stats.specialization_rounds < budget.rounds
            && split(p, &a, &mut budget, &mut stats, &mut cache)?;
        if !changed && edits.is_empty() {
            break;
        }
        stats.specialization_rounds += usize::from(changed);
        for edit in edits {
            if edit.cut {
                p.replace_cut_body(edit.function, edit.body)?;
            } else {
                p.replace_body(edit.function, edit.body)?;
            }
        }
        drop(a);
        a = analyze(p, policy)?;
    }
    Ok((a, stats))
}
