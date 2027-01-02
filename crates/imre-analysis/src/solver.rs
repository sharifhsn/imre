use crate::{Analysis, Fact, Kind, Observation as Obs, Place, Site};
use imre_ir::{BlockId, Body, EdgeId, Func, Op, Policy, Program, Symbol, Term, Unwind, Value};
mod dependencies;
use dependencies::{Dependencies, Queue};

mod calls;
mod transfer;

/// A revision owns its subscriptions. Changes inside a solve are monotone.
/// An edit may retract information and must start from fresh affected cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Value(Site),
    Memory(Place),
    Return(Func),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Task {
    function: Func,
    block: BlockId,
}

enum Pending {
    Import(Symbol),
    Cell,
}

struct Solver<'a> {
    p: &'a Program,
    limits: crate::induction::Limits,
    out: Analysis,
    current: Task,
    instruction: Value,
    queue: Queue,
    subscriptions: Dependencies,
    unresolved: std::collections::BTreeMap<Site, Pending>,
    local_effects: Vec<std::collections::BTreeSet<Obs>>,
}

pub fn analyze(p: &Program, policy: Policy) -> Result<Analysis, String> {
    imre_ir::verify(p)?;
    solve(p, policy)
}

pub fn analyze_verified(p: &imre_ir::VerifiedProgram, policy: Policy) -> Result<Analysis, String> {
    solve(p, policy)
}

fn solve(p: &Program, policy: Policy) -> Result<Analysis, String> {
    let coarse = propagate(p, policy, Default::default())?;
    if policy.wrap() || !coarse.issues.is_empty() {
        return Ok(coarse);
    }
    let limits = crate::induction::derive(p, &coarse)?;
    if limits.is_empty() {
        return Ok(coarse);
    }
    let preliminary_transfers = coarse.stats.transfers;
    let bounded_values = limits.values.len();
    let bounded_elements = limits.elements.len();
    drop(coarse);
    // Recompute dependent effects, liveness, slots and return values
    // from bottom, with the same immutable program and policy.
    let mut out = propagate(p, policy, limits)?;
    out.stats.preliminary_transfers = preliminary_transfers;
    out.stats.bounded_values = bounded_values;
    out.stats.bounded_elements = bounded_elements;
    Ok(out)
}

fn propagate(
    p: &Program,
    policy: Policy,
    limits: crate::induction::Limits,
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
        local_effects: vec![Default::default(); p.functions.len()],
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
                    // A read with no possible store fails before producing a
                    // value. Keep a unit result on its unreachable normal edge.
                    Pending::Cell => s.publish(Key::Value(site), &Fact::of(Kind::None)),
                }
            }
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
                let site = Site { function, value };
                s.issue(
                    site,
                    format!("unresolved {:?} in {}", f.body.op(value), p.name(f.name)),
                );
            }
        }
    }
    // Values, calls and abstract memory determine reachability. Observation
    // sets cannot currently change a transfer or prune an exceptional edge.
    // Close them once before publishing any proof that depends on them.
    s.out.calls = crate::CallGraph::new(&s.out.frames);
    s.out.calls.propagate(s.local_effects, &mut s.out.frames);
    s.out.unique_functions = crate::frequency::solve(p, &mut s.out.frames);
    s.out.exposure = crate::lifetime::summarize(p, &s.out)?;
    s.out.initialized = crate::presence::summarize(p, &s.out);
    s.out.immutable_cells = crate::bindings::prove(p, &s.out)?;
    Ok(s.out)
}

impl<'a> Solver<'a> {
    fn site(&self, value: Value) -> Site {
        Site {
            function: self.current.function,
            value,
        }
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
            Key::Return(f) => &mut self.out.frames[f.index()].result,
        };
        let mut bounded;
        let fact = if !self.limits.is_empty()
            && let Some(&interval) = (match key {
                Key::Value(site) => self.limits.values.get(&site),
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
        let count = &mut self.subscriptions.cell(key).expansions;
        // Only a cell with repeatedly expanding integer bounds pays the
        // widening cost. A late type or slot must still propagate.
        let previous = old.interval;
        let widen = *count >= 5;
        if old.join(fact, widen, wrap) {
            if old.interval != previous {
                *count = count.saturating_add(1);
                if widen {
                    self.out.stats.widenings += 1;
                }
            }
            self.notify(key);
        }
    }

    fn effect(&mut self, effect: Obs) {
        if let Obs::Delete(key) = effect
            && self.out.deleted.insert(key)
            && matches!(key, Place::ClassMember(..))
        {
            self.notify(Key::Memory(key));
        }
        self.local_effects[self.current.function.index()].insert(effect);
    }

    fn read(&mut self, slot: Place) -> Fact {
        self.watch(Key::Memory(slot));
        self.effect(Obs::Read(slot));
        self.out.slot(slot)
    }
    fn write(&mut self, slot: Place, fact: &Fact) {
        if let Place::Element(root) = slot {
            let writer = self.site(self.instruction);
            if root != writer {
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
    fn issue(&mut self, site: Site, message: impl Into<String>) {
        if !std::mem::replace(
            &mut self.subscriptions.cell(Key::Value(site)).diagnosed,
            true,
        ) {
            self.out
                .issues
                .push(self.p.at(site.function, site.value, message));
        }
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
                    Unwind::Handler(e) => self.take(body, e, None),
                    Unwind::Propagate if self.can_fail(inst.op, &args) => self.effect(Obs::Raise),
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
            Term::Raise(_) => self.effect(Obs::Raise),
            Term::Yield {
                value,
                resume,
                throw,
                close,
            } => {
                self.effect(Obs::Suspend);
                let fact = self.operand(value);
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
        for (&input, &param) in body.inputs(edge).iter().zip(body.params(target)) {
            let mut fact = self.operand(input);
            if let Some((condition, truth)) = test {
                self.refine(body, input, &mut fact, condition, truth);
            }
            self.publish(Key::Value(self.site(param)), &fact);
        }
        self.activate(Task {
            function: f,
            block: target,
        });
    }

    /// Restrict only SSA aliases of the tested subject. Loading the same
    /// mutable attribute again would require a separate memory-version proof.
    fn refine(
        &mut self,
        body: &Body,
        input: Value,
        fact: &mut Fact,
        mut test: Value,
        mut truth: bool,
    ) {
        use imre_ir::{Compare, Unary};
        while matches!(body.op(test), Op::Truth | Op::Unary(Unary::Not)) {
            if body.op(test) == Op::Unary(Unary::Not) {
                truth = !truth;
            }
            test = body.args(test)[0];
        }
        let same = |mut v: Value| {
            while let Op::ReadLocal(_) = body.op(v) {
                if v == input {
                    return true;
                }
                v = body.args(v)[0];
            }
            v == input
        };
        if truth
            && let Op::FitsIndex(limit) = body.op(test)
            && same(body.args(test)[0])
            && fact.kind() == Some(Kind::Int)
        {
            // This finite domain is valid for every visit to the edge,
            // even when the unguarded fact widens during a later solve.
            fact.interval = crate::Interval::new(0, i64::from(limit));
        } else if truth && same(test) {
            *fact = fact.without(Kind::None).without(Kind::Unbound);
        } else if let Op::Compare(op @ (Compare::Is | Compare::IsNot)) = body.op(test) {
            let args = body.args(test);
            if (same(args[0]) && body.op(args[1]) == Op::None)
                || (same(args[1]) && body.op(args[0]) == Op::None)
            {
                if truth == (op == Compare::Is) {
                    *fact = Fact::of(Kind::None);
                } else {
                    *fact = fact.without(Kind::None);
                }
            }
        }
    }

    fn observe_functions(&mut self, fact: &Fact) {
        for &k in crate::alternatives(fact) {
            if let Kind::Function(f) | Kind::Method(f, _) = k {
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

    fn can_fail(&self, op: Op, args: &[Fact]) -> bool {
        match op {
            Op::ReadLocal(_) => args[0].has(Kind::Unbound),
            Op::Truth => !args[0].kinds.as_slice().is_some_and(|kinds| {
                kinds
                    .iter()
                    .all(|k| matches!(k, Kind::Int | Kind::Bool | Kind::Float | Kind::None))
            }),
            Op::StoreGlobal(_) => false,
            // An ordinary resolved function contributes its own raises via
            // the call edge. Native, constructor and dynamic binding can
            // additionally fail in the caller.
            Op::Call | Op::CallNamed(_) => !matches!(args[0].kind(), Some(Kind::Function(_))),
            _ => true,
        }
    }
}
