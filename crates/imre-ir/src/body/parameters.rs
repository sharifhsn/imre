//! Remove redundant edge arguments before publishing stable value IDs.
//! A block parameter can carry a predicate refinement even on a single
//! predecessor. Keep those projection points for the solver.
use super::{Body, Builder, Op, Term, Value};

/// During construction guarded
/// parameters are definitions and local reads can raise. Later, a
/// consumer of a successful read can also ask which SSA value it carries.
/// Edges refer to actual operands, never names or allocation sites.
pub struct CopyFlow {
    heads: Vec<u32>,
    links: Vec<(Value, u32)>,
}
impl CopyFlow {
    fn new(n: usize) -> Self {
        Self {
            heads: vec![u32::MAX; n],
            links: Vec::new(),
        }
    }
    fn forward(&mut self, from: Value, to: Value) {
        let entry = u32::try_from(self.links.len()).expect("too many copy operands");
        assert_ne!(entry, u32::MAX);
        self.links
            .push((from, std::mem::replace(&mut self.heads[to.index()], entry)));
    }
    fn forwarded(&self, v: Value) -> bool {
        self.heads[v.index()] != u32::MAX
    }
    fn inputs(&self, v: Value) -> impl Iterator<Item = Value> + '_ {
        let mut link = self.heads[v.index()];
        std::iter::from_fn(move || {
            if link == u32::MAX {
                return None;
            }
            let (v, next) = self.links[link as usize];
            link = next;
            Some(v)
        })
    }
    /// Collect the terminal SSA producers of a successful copy, following
    /// all edge inputs, even through cycles and unreachable predecessors.
    /// A bound on examined edges prevents a large merge from turning a
    /// local query into a traversal of the entire graph at every use.
    pub fn definitions(&self, value: Value, mut budget: usize) -> Option<Vec<Value>> {
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = vec![value];
        let mut result = Vec::new();
        while let Some(next) = pending.pop() {
            if !seen.insert(next) {
                continue;
            }
            if self.forwarded(next) {
                for input in self.inputs(next) {
                    budget = budget.checked_sub(1)?;
                    pending.push(input);
                }
            } else {
                result.push(next);
            }
        }
        (!result.is_empty()).then_some(result)
    }
    /// All members of a cycle carry the same value if every external
    /// definition agrees. Multiple origins and unseeded cycles remain
    /// opaque. The graph is visited once, including nested loops.
    fn solve(self) -> Vec<Value> {
        let n = self.heads.len();
        let mut origin: Vec<_> = (0..n).map(Value::at).collect();
        let mut inside = vec![false; n];
        crate::components(
            n,
            (0..n).map(Value::at).filter(|&v| self.forwarded(v)),
            Value::index,
            |v| self.inputs(v).filter(|&u| self.forwarded(u)),
            |group| {
                for &v in group {
                    inside[v.index()] = true;
                }
                let mut inputs = group
                    .iter()
                    .flat_map(|&v| self.inputs(v))
                    .filter(|&v| !inside[v.index()])
                    .map(|v| origin[v.index()]);
                let source = inputs.next().filter(|&first| inputs.all(|v| v == first));
                for &v in group {
                    inside[v.index()] = false;
                    if let Some(input) = source {
                        origin[v.index()] = input;
                    }
                }
            },
        );
        origin
    }
}

impl Body {
    /// A successful projection from a freshly constructed immutable
    /// tuple forwards its input. Do not infer this from arity alone.
    pub fn tuple_input(&self, value: Value) -> Option<Value> {
        let Op::Project(index) = self.op(value) else {
            return None;
        };
        let unpack = self.args(value)[0];
        let Op::Unpack(n) = self.op(unpack) else {
            return None;
        };
        let tuple = self.args(unpack)[0];
        if self.op(tuple) != Op::Tuple || n as usize != self.args(tuple).len() {
            return None;
        }
        self.args(tuple).get(index as usize).copied()
    }

    /// Identity of the value on a successful path in a verified body.
    /// A fact about a narrowed parameter still belongs to that parameter.
    /// The origin alone cannot justify erasing a read or an exception.
    pub fn origins(&self) -> Vec<Value> {
        self.copy_flow().solve()
    }

    /// Build only on demand when a consumer needs every reaching
    /// definition in addition to the canonical identity of each value.
    pub fn copy_flow(&self) -> CopyFlow {
        let mut copies = CopyFlow::new(self.values().len());
        for edge in self.edges() {
            for (&v, &param) in self.inputs(edge).iter().zip(self.params(self.target(edge))) {
                copies.forward(v, param);
            }
        }
        for v in self.values() {
            if matches!(self.op(v), Op::ReadLocal(_) | Op::ReadName(_)) {
                copies.forward(self.args(v)[0], v);
            } else if let Some(input) = self.tuple_input(v) {
                copies.forward(input, v);
            }
        }
        copies
    }
}

impl Builder {
    /// Source construction only. Value IDs are private to the draft until
    /// this returns. Later optimization uses finish to preserve published IDs.
    pub fn finish_source(mut self) -> Result<Body, String> {
        if self.blocks.iter().skip(1).any(|b| !b.params.is_empty()) {
            self.simplify_parameters()?;
        }
        self.finish()
    }

    fn simplify_parameters(&mut self) -> Result<(), String> {
        let n = self.body.insts.len();
        let mut budget = n;
        for (target, args) in &self.edges {
            let Some(block) = self.blocks.get(target.index()) else {
                return Err("invalid block parameter target".into());
            };
            if args.len() != block.params.len()
                || *target == Body::ENTRY
                || args.iter().any(|v| v.index() >= n)
            {
                return Err("invalid source edge arguments".into());
            }
            budget = budget.saturating_add(args.len());
        }
        // Before dense renumbering, reject dangling IDs rather than
        // accidentally making an invalid reference name an unrelated row.
        if self.body.pool.iter().any(|v| v.index() >= n)
            || self
                .body
                .contexts
                .iter()
                .any(|&(v, c)| v.index() >= n || c.index() >= n)
            || self.blocks.iter().filter_map(|b| b.end).any(|(t, _)| {
                t.operand().is_some_and(|v| v.index() >= n)
                    || t.edges().any(|e| e.index() >= self.edges.len())
            })
        {
            return Err("invalid source operand".into());
        }
        let guarded = self.keep_predicates(budget.saturating_mul(4))?;
        let mut copies = CopyFlow::new(n);
        for (target, args) in &self.edges {
            for (&v, &param) in args.iter().zip(&self.blocks[target.index()].params) {
                if !guarded[param.index()] {
                    copies.forward(v, param);
                }
            }
        }
        let aliases = copies.solve();
        if self.body.values().any(|v| aliases[v.index()] != v) {
            self.apply_aliases(aliases);
        }
        Ok(())
    }

    /// Branch facts apply to edge inputs, including aliases of local
    /// reads. Keep dependencies of the condition, stopping at parameters.
    /// No memory read is repeated or equated by name.
    fn keep_predicates(&self, mut budget: usize) -> Result<Vec<bool>, String> {
        let n = self.body.insts.len();
        let mut guarded = vec![false; n];
        let mut visited = vec![usize::MAX; n];
        let mut todo = Vec::new();
        for (color, block) in self.blocks.iter().enumerate() {
            let Some((Term::Branch { condition, yes, no }, _)) = block.end else {
                continue;
            };
            if self.edges[yes.index()].1.is_empty() && self.edges[no.index()].1.is_empty() {
                continue;
            }
            todo.push(condition);
            while let Some(v) = todo.pop() {
                if budget == 0 {
                    // Highly shared conditions. Conservatively keep the
                    // remaining projections without rewalking the DAG.
                    todo.clear();
                    break;
                }
                budget -= 1;
                if std::mem::replace(&mut visited[v.index()], color) != color {
                    todo.extend_from_slice(self.body.args(v));
                }
            }
            for edge in [yes, no] {
                let (target, args) = &self.edges[edge.index()];
                for (&param, &input) in self.blocks[target.index()].params.iter().zip(args) {
                    let mut v = input;
                    while budget > 0
                        && matches!(self.body.op(v), Op::ReadLocal(_) | Op::ReadName(_))
                    {
                        let [arg] = self.body.args(v) else {
                            return Err("invalid source read".into());
                        };
                        v = *arg;
                        budget -= 1;
                    }
                    guarded[param.index()] |= budget == 0 || visited[v.index()] == color;
                }
            }
        }
        Ok(guarded)
    }

    /// The operand pool contains instruction arguments only until finish.
    /// Edge ordinals, block IDs and instruction order stay unchanged.
    fn apply_aliases(&mut self, aliases: Vec<Value>) {
        let kept: Vec<_> = self
            .body
            .values()
            .map(|v| aliases[v.index()] == v)
            .collect();
        let mut next = 0;
        let mut dense: Vec<_> = kept
            .iter()
            .map(|&keep| {
                let id = Value::at(next);
                next += usize::from(keep);
                id
            })
            .collect();
        for v in self.body.values() {
            let source = aliases[v.index()];
            debug_assert_eq!(aliases[source.index()], source);
            dense[v.index()] = dense[source.index()];
        }
        let rewrite = |v: &mut Value| *v = dense[v.index()];
        for (target, args) in &mut self.edges {
            let mut params = self.blocks[target.index()].params.iter();
            args.retain(|_| kept[params.next().unwrap().index()]);
            args.iter_mut().for_each(rewrite);
        }
        for block in &mut self.blocks {
            block.params.retain(|v| kept[v.index()]);
            block
                .params
                .iter_mut()
                .chain(&mut block.ops)
                .for_each(rewrite);
            if let Some((term, _)) = &mut block.end {
                match term {
                    Term::Jump(_) => {}
                    Term::Return(v)
                    | Term::Branch { condition: v, .. }
                    | Term::Raise { value: v, .. }
                    | Term::Yield { value: v, .. } => rewrite(v),
                }
            }
        }
        for (v, context) in &mut self.body.contexts {
            rewrite(v);
            rewrite(context);
        }
        self.body.pool.iter_mut().for_each(rewrite);
        let mut instructions = kept.iter();
        self.body.insts.retain(|_| *instructions.next().unwrap());
        let mut locations = kept.iter();
        self.body.locations.retain(|_| *locations.next().unwrap());
    }
}
