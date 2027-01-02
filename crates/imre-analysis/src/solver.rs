use crate::{Analysis, Fact, Kind, Observation as Obs, Place, Site};
use imre_ir::{BlockId, Body, EdgeId, Func, Op, Policy, Program, Symbol, Term, Unwind, Value};
mod comparison;
mod dependencies;
mod predicate;
mod property;
mod protocol;
mod sequence;
mod signature;
use dependencies::{Dependencies, Queue};

mod calls;
mod cardinality;
mod catalog;
mod cursor;
mod native;
mod transfer;

/// A revision owns its subscriptions. Changes inside a solve are monotone.
/// An edit may retract information and must start from fresh affected cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Value(Site),
    Memory(Place),
    PublicNames(imre_ir::File),
    Return(Func),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Task {
    function: Func,
    block: BlockId,
}

enum Pending {
    Import(Symbol),
    Failure,
}

struct Solver<'a> {
    p: &'a Program,
    limits: &'a crate::induction::Limits,
    out: Analysis,
    current: Task,
    instruction: Value,
    queue: Queue,
    subscriptions: Dependencies,
    unresolved: std::collections::BTreeMap<Site, Pending>,
    wildcard_uses: std::collections::BTreeMap<Symbol, Site>,
    local_effects: Vec<std::collections::BTreeSet<Obs>>,
    delegated_maps: std::collections::BTreeSet<(Func, Site)>,
}

pub fn analyze(p: &Program, policy: Policy) -> Result<Analysis, String> {
    imre_ir::verify(p)?;
    solve(p, policy)
}

pub fn analyze_verified(p: &imre_ir::VerifiedProgram, policy: Policy) -> Result<Analysis, String> {
    solve(p, policy)
}

fn solve(p: &Program, policy: Policy) -> Result<Analysis, String> {
    let mut limits = crate::induction::Limits::default();
    let mut out = propagate(p, policy, &limits)?;
    if !out.issues.is_empty() {
        return Ok(out);
    }
    limits = crate::induction::derive(p, &out)?;
    let mut preliminary = 0;
    // An element proof can unlock a comparison on the following pass.
    // Bound the cost of narrowing independently of the number of loops.
    for round in 0..2 {
        let changed = out.stats.widenings != 0 && crate::constraint::cuts(p, &out, &mut limits);
        if limits.is_empty() || (round != 0 && !changed) {
            break;
        }
        preliminary += out.stats.transfers;
        drop(out);
        out = propagate(p, policy, &limits)?;
        if !out.issues.is_empty() {
            break;
        }
    }
    out.stats.preliminary_transfers = preliminary;
    out.stats.bounded_values = limits.values.len();
    out.stats.bounded_results = limits.results.len();
    out.stats.bounded_elements = limits.elements.len();
    out.stats.bounded_builders = limits.builders.len();
    Ok(out)
}

fn propagate(
    p: &Program,
    policy: Policy,
    limits: &crate::induction::Limits,
) -> Result<Analysis, String> {
    let entry = Task {
        function: Program::ENTRY,
        block: Body::ENTRY,
    };
    let mut s = Solver {
        p,
        limits,
        out: Analysis::new(p, policy),
        current: entry,
        instruction: Value::at(0),
        queue: Queue::new(p.functions.len()),
        subscriptions: Dependencies::new(p.functions.len()),
        unresolved: Default::default(),
        wildcard_uses: Default::default(),
        local_effects: vec![Default::default(); p.functions.len()],
        delegated_maps: Default::default(),
    };
    s.activate(entry);
    let n = p
        .functions
        .iter()
        .map(|f| f.body.values().len())
        .sum::<usize>();
    let budget = n.saturating_mul(256).max(16384);
    loop {
        while let Some(next) = s.queue.pop() {
            if s.out.stats.transfers > budget {
                return Err(format!(
                    "analysis budget of {budget} block transfers exceeded, no proof published"
                ));
            }
            s.current = next;
            s.out.stats.transfers += 1;
            s.run_block();
        }
        if !s.delegated_maps.is_empty() && s.callback_completions() {
            continue;
        }
        // An import may first be visited before an earlier source module's
        // body is analyzed. Only diagnose an absent alias after propagation
        // settles. Publish uncertainty so subsequent diagnostics remain visible.
        if s.unresolved.is_empty() {
            break;
        }
        for (site, pending) in std::mem::take(&mut s.unresolved) {
            if s.out.value(site).bottom() {
                match pending {
                    Pending::Import(name) => {
                        s.issue(site, format!("unresolved import {}", p.name(name)));
                        s.local_effects[site.function.index()].insert(Obs::Opaque);
                        s.publish(Key::Value(site), &Fact::unknown());
                    }
                    // A provably failing operation has no normal result.
                    // Publish a unit only after all alternatives have settled.
                    Pending::Failure => s.publish(Key::Value(site), &Fact::of(Kind::None)),
                }
            }
        }
    }
    // Delay diagnostics until the target set stops growing. An invalid
    // alternative raises only when selected and after the arguments run.
    for (&(site, target), failure) in &s.out.rejected {
        let body = &p.function(site.function).body;
        let callee = body.args(site.value)[0];
        if s.out.frame(site.function).fact(callee).kind() == Some(target)
            && !matches!(body.inst(site.value).unwind, Unwind::Handler(_))
        {
            s.out.issue_sites.push(site);
            s.out
                .issues
                .push(p.at(site.function, site.value, failure.diagnostic.clone()));
        }
    }
    // A cycle without a grounded return, or an unbound slot read, must
    // never become a vacuous proof. Report the earliest unsatisfied use.
    for (i, f) in p.functions.iter().enumerate() {
        let function = Func::at(i);
        if !s.out.frame(function).reachable() {
            continue;
        }
        for block in f.body.blocks() {
            let frame = s.out.frame(function);
            if !frame.live(block) {
                continue;
            }
            if let Some(&value) = f
                .body
                .params(block)
                .iter()
                .chain(f.body.ops(block))
                .find(|&&v| frame.fact(v).bottom())
            {
                let site = Site::new(function, value);
                s.issue(
                    site,
                    format!(
                        "unresolved {} in {}",
                        describe(p, &f.body, value),
                        p.name(f.name)
                    ),
                );
            }
        }
    }
    // Values, calls and abstract memory determine reachability. Observation
    // sets cannot currently change a transfer or prune an exceptional edge.
    // Close them once before publishing any proof that depends on them.
    for (i, frame) in s
        .out
        .frames
        .iter_mut()
        .enumerate()
        .filter(|(_, fr)| fr.reachable())
    {
        let body = &p.functions[i].body;
        if body.is_generator() {
            let graph = imre_ir::verify_body(body)?;
            frame.suspensions = graph
                .suspensions(body, |e| frame.taken(e))
                .into_boxed_slice();
        }
    }
    s.out.calls = crate::CallGraph::new(&s.out.frames);
    s.out.constructors = crate::classes::constructors(p, &s.out, &s.local_effects);
    s.out.calls.propagate(p, s.local_effects, &mut s.out.frames);
    s.out.unique_functions = crate::frequency::solve(p, &mut s.out.frames);
    s.out.properties.finish(&s.out.frames);
    s.out.exposure = crate::lifetime::summarize(p, &s.out)?;
    for (name, site) in s.wildcard_uses {
        if let Err(reason) = s.out.validate_exports(p, p.modules[&name]) {
            s.out.issue_sites.push(site);
            s.out.issues.push(p.at(site.function, site.value, reason));
        }
    }
    s.out.initialized = crate::presence::summarize(p, &s.out);
    s.out.immutable_cells = crate::bindings::prove(p, &s.out)?;
    Ok(s.out)
}

impl<'a> Solver<'a> {
    fn site(&self, value: Value) -> Site {
        Site::new(self.current.function, value)
    }
    fn activate(&mut self, key: Task) {
        let frame = &mut self.out.frames[key.function.index()];
        if !frame.reachable() {
            debug_assert_eq!(key.block, Body::ENTRY);
            let body = &self.p.function(key.function).body;
            frame.allocate(body);
            self.subscriptions.enter(key.function, body);
            self.queue.enter(key.function, body);
        }
        let live = &mut frame.blocks[key.block.index()];
        if !*live {
            *live = true;
            self.queue.schedule(key, &mut self.out.stats);
        }
    }
    fn watch(&mut self, key: Key) {
        let list = &mut self.subscriptions.cell(key).users;
        if !list.contains(&self.current) {
            list.push(self.current);
            self.out.stats.subscriptions += 1;
        }
    }
    fn notify(&mut self, key: Key) {
        self.out.stats.changes += 1;
        for &task in &self.subscriptions.cell(key).users {
            self.queue.schedule(task, &mut self.out.stats);
        }
    }

    fn publish(&mut self, key: Key, fact: &Fact) {
        if fact.bottom() {
            return;
        }
        let wrap = self.out.policy.wrap();
        let old = match key {
            Key::Value(v) => &mut self.out.frames[v.function.index()].values[v.value.index()],
            Key::Memory(slot) => self.out.memory.entry(slot).or_default(),
            Key::PublicNames(_) => unreachable!("export sets grow on publication"),
            Key::Return(f) => &mut self.out.frames[f.index()].result,
        };
        let mut bounded;
        let fact = if !self.limits.is_empty()
            && let Some(&interval) = (match key {
                Key::Value(site) => self.limits.values.get(&site),
                Key::Return(f) => self.limits.results.get(&f),
                Key::Memory(Place::Element(site)) => self.limits.elements.get(&site),
                _ => None,
            })
            && fact.kind() == Some(Kind::Int)
        {
            // This interval encloses every concrete visit. Publish the
            // entire bound at once so widening cannot later erase it.
            bounded = fact.clone();
            bounded.interval = interval;
            &bounded
        } else {
            fact
        };
        let first = old.bottom();
        let previous = old.interval;
        let reals = old.reals;
        if old.join(fact, false, wrap) {
            // Only joins can close a dependency cycle. Widening at a
            // user of a widened input (e.g. a subtract or read) can
            // discard the very bound that makes the loop safe.
            if previous != old.interval
                && !matches!(key, Key::Value(site) if self.p.function(site.function).body.op(site.value) != Op::Param)
            {
                let [lo, hi] = &mut self.subscriptions.cell(key).expansions;
                let widened = previous.widen_storage(old.interval, wrap);
                // A moving lower end must never consume the budget of
                // a stable upper end, or vice versa.
                for (before, next, cut, count) in [
                    (previous.min, &mut old.interval.min, widened.min, lo),
                    (previous.max, &mut old.interval.max, widened.max, hi),
                ] {
                    if before != *next {
                        if *count >= 5 {
                            *next = cut;
                            self.out.stats.widenings += 1;
                        } else {
                            *count += 1;
                        }
                    }
                }
            }
            if old.reals != reals
                && !matches!(key, Key::Value(site) if self.p.function(site.function).body.op(site.value) != Op::Param)
            {
                let count = &mut self.subscriptions.cell(key).float_expansions;
                if *count >= 5 {
                    old.reals = crate::Real::UNKNOWN;
                    self.out.stats.widenings += 1;
                } else {
                    *count += 1;
                }
            }
            self.notify(key);
            if first
                && let Key::Memory(Place::Global(file, n)) = key
                && matches!(self.p.star_sources.get(&file), Some(None))
                && !self.p.name(n).starts_with('_')
            {
                // A new name can change a downstream wildcard even when
                // its module operand and every previous name are stable.
                self.out.public_names.entry(file).or_default().push(n);
                self.notify(Key::PublicNames(file));
            }
        }
    }

    fn effect(&mut self, effect: Obs) {
        if let Obs::Delete(key) = effect
            && self.out.deleted.insert(key)
            && matches!(key, Place::ClassMember(..))
        {
            self.notify(Key::Memory(key));
        }
        if !matches!(
            effect,
            Obs::Read(_) | Obs::Allocate(_) | Obs::Raise | Obs::RaiseStop
        ) {
            let origin = self.site(self.instruction);
            if effect.barrier(origin) {
                self.out.barriers.insert(origin);
            }
        }
        self.local_effects[self.current.function.index()].insert(effect);
    }

    fn read(&mut self, slot: Place) -> Fact {
        self.watch(Key::Memory(slot));
        self.effect(Obs::Read(slot));
        self.out.slot(slot)
    }
    fn write(&mut self, slot: Place, fact: &Fact) {
        if let Place::Field(..) = slot {
            let writer = self.site(self.instruction);
            self.out
                .field_writers
                .entry(slot)
                .or_default()
                .insert(writer);
        }
        if let Place::Element(root) = slot {
            let writer = self.site(self.instruction);
            if root != writer && root.producer() != Some(writer) {
                self.out
                    .element_writers
                    .entry(root)
                    .or_default()
                    .insert(writer);
            }
        }
        self.effect(Obs::Write(slot));
        self.publish(Key::Memory(slot), fact);
    }
    fn operand(&mut self, v: Value) -> Fact {
        let site = self.site(v);
        self.watch(Key::Value(site));
        self.out.value(site).clone()
    }
    /// A convex interval can include impossible intermediate settings.
    /// For a demanding consumer, follow successful copies to their SSA
    /// definitions and subscribe to *each* one. A new predecessor can
    /// invalidate the proof even if the joined bounds do not change.
    fn all_integers(&mut self, v: Value, test: impl Fn(i64) -> bool) -> bool {
        let input = self.operand(v);
        if let Some(x) = input.exact_int() {
            return test(x);
        }
        if !input.kind().is_some_and(Kind::integer) {
            return false;
        }
        let body = &self.p.function(self.current.function).body;
        let Some(defs) = body.copy_flow().definitions(v, 64) else {
            return false;
        };
        let mut seen = false;
        for d in defs {
            let fact = self.operand(d);
            if fact.bottom() {
                continue;
            }
            if !fact.exact_int().is_some_and(&test) {
                return false;
            }
            seen = true;
        }
        seen
    }
    fn issue(&mut self, site: Site, message: impl Into<String>) {
        if !std::mem::replace(
            &mut self.subscriptions.cell(Key::Value(site)).diagnosed,
            true,
        ) {
            self.out.issue_sites.push(site);
            self.out
                .issues
                .push(self.p.at(site.function, site.value, message));
        }
    }
    // A still-implicit operation needs a new IR revision before its
    // result is known. Publishing top here can feed back through a loop,
    // destroying the very receiver facts needed to expand the operation.
    // Keep the diagnostic and opaque effects until expansion succeeds.
    fn needs_expansion(&mut self, site: Site, message: impl Into<String>) -> Fact {
        self.issue(site, message);
        self.effect(Obs::Opaque);
        Fact::default()
    }
    fn unknown(&mut self, site: Site, message: impl Into<String>) -> Fact {
        self.issue(site, message);
        self.effect(Obs::Opaque);
        Fact::unknown()
    }

    fn run_block(&mut self) {
        let Task { function, block } = self.current;
        let body = &self.p.function(function).body;
        for &value in body.ops(block) {
            let site = self.site(value);
            let args: Vec<_> = body.args(value).iter().map(|&v| self.operand(v)).collect();
            if args.iter().any(Fact::bottom) {
                // Wait for the data dependency, not an entire basic block.
                // A later independent write can ground a memory read in an
                // earlier call. This only computes a conservative type. The
                // presence analysis and execution still follow source order.
                continue;
            }
            let inst = body.inst(value);
            self.instruction = value;
            let fact = self.transfer(site, inst.op, &args);
            if inst.op.fallible() {
                match inst.unwind {
                    Unwind::Handler(e) if crate::may_unwind(inst.op, args.first()) => {
                        self.take(body, e, None)
                    }
                    // Ordinary function bodies contribute transitive effects through
                    // the call graph. A local catch must still keep the call edge.
                    Unwind::Propagate
                        if crate::may_unwind(inst.op, args.first())
                            && !(matches!(inst.op, Op::Call | Op::CallNamed(_))
                                && matches!(args[0].kind(), Some(Kind::Function(_)))) =>
                    {
                        self.effect(Obs::Raise)
                    }
                    _ => (),
                }
            }
            if !fact.bottom() {
                self.publish(Key::Value(site), &fact);
            }
        }
        match body.term(block) {
            Term::Jump(e) => self.take(body, e, None),
            Term::Branch { condition, yes, no } => {
                let cond = self.operand(condition);
                if cond.bottom() {
                    return;
                }
                if cond.truth() != Some(false) {
                    self.take(body, yes, Some((condition, true)));
                }
                if cond.truth() != Some(true) {
                    self.take(body, no, Some((condition, false)));
                }
            }
            Term::Return(v) => {
                let result = self.operand(v);
                self.publish(Key::Return(function), &result);
            }
            Term::Raise {
                handler: Some(e), ..
            } => self.take(body, e, None),
            Term::Raise { handler: None, .. } => {
                self.effect(Obs::Raise);
                self.effect(Obs::RaiseStop);
            }
            Term::Yield {
                value,
                resume,
                throw,
                close,
            } => {
                self.effect(Obs::Suspend);
                let fact = self.operand(value);
                self.publish(Key::Memory(Place::Yielded(function)), &fact);
                self.observe_roots(&fact, Obs::Escape);
                for e in [resume, throw, close] {
                    self.take(body, e, None);
                }
            }
        }
    }

    fn take(&mut self, body: &Body, edge: EdgeId, test: Option<(Value, bool)>) {
        let f = self.current.function;
        let target = body.target(edge);
        self.out.frames[f.index()].edges[edge.index()] = true;
        let guard = test.and_then(|(condition, truth)| self.class_guard(body, condition, truth));
        for (&input, &param) in body.inputs(edge).iter().zip(body.params(target)) {
            let mut fact = self.operand(input);
            if let Some((condition, truth)) = test {
                crate::constraint::refine(
                    |v| self.operand(v),
                    body,
                    input,
                    &mut fact,
                    condition,
                    truth,
                );
            }
            if let Some(g) = &guard {
                g.refine(self.p, &self.out.hierarchy, body, input, &mut fact);
            }
            self.publish(Key::Value(self.site(param)), &fact);
        }
        self.activate(Task {
            function: f,
            block: target,
        });
    }

    fn observe_functions(&mut self, fact: &Fact) {
        for &k in crate::alternatives(fact) {
            if let Some(f) = k.definition() {
                self.out.observed_functions.insert(f);
            }
        }
    }

    fn observe_roots(&mut self, fact: &Fact, which: fn(Site) -> Obs) {
        if let Some(roots) = fact.sites.as_slice() {
            for &root in roots {
                self.effect(which(root));
            }
        } else {
            self.effect(Obs::Opaque);
        }
    }
}

fn describe(p: &Program, body: &Body, value: Value) -> String {
    let display = |op: Op| match op {
        Op::LoadGlobal(n) => format!("global `{}`", p.name(n)),
        Op::ReadLocal(n) | Op::ReadName(n) | Op::Unbound(n) => format!("local `{}`", p.name(n)),
        Op::Cell(n) | Op::Capture(n) => format!("cell `{}`", p.name(n)),
        Op::Import(n) | Op::ImportChild(n) => format!("module `{}`", p.name(n)),
        Op::Get(n) | Op::From(n) => format!("attribute `{}`", p.name(n)),
        Op::Unsupported(n) => p.name(n).to_string(),
        other => format!("{other:?}"),
    };
    match body.op(value) {
        Op::Call | Op::CallNamed(_) => format!("call to {}", display(body.op(body.args(value)[0]))),
        op => display(op),
    }
}
