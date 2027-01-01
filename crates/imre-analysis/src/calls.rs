//! The actual call graph after binding. An edge exists for every possible
//! target at a reachable call, including constructors and module imports.
//! SCCs are computed iteratively so large import chains do not need Rust
//! stack space proportional to the number of modules.
use crate::{Frame, Observation};
use imre_ir::Func;
use std::{collections::BTreeSet, fmt, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Group(u32);
impl Group {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Debug)]
pub struct Component<N = Func> {
    pub members: Vec<N>,
    pub callees: Vec<Group>,
    pub recursive: bool,
}

pub type CallGraph = Components<Func>;

#[derive(Clone, Debug)]
pub struct Components<N> {
    /// Callee groups always precede caller groups.
    pub order: Vec<Component<N>>,
    owner: Vec<Option<Group>>,
}

impl<N> Default for Components<N> {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            owner: Vec::new(),
        }
    }
}

impl<N: Copy + Ord> Components<N> {
    pub(super) fn build(
        nodes: impl Iterator<Item = N>,
        targets: &[Vec<N>],
        index: fn(N) -> usize,
    ) -> Self {
        let mut callers = vec![vec![]; targets.len()];
        let nodes: Vec<N> = nodes.collect();
        for &node in &nodes {
            for &next in &targets[index(node)] {
                callers[index(next)].push(node);
            }
        }
        // Traverse the reverse graph first to obtain sink-first components.
        let mut seen = vec![false; targets.len()];
        let mut finish = vec![];
        let mut stack = vec![];
        for node in nodes {
            if seen[index(node)] {
                continue;
            }
            stack.push((node, false));
            while let Some((f, leaving)) = stack.pop() {
                if leaving {
                    finish.push(f);
                } else if !std::mem::replace(&mut seen[index(f)], true) {
                    stack.push((f, true));
                    stack.extend(callers[index(f)].iter().map(|&g| (g, false)));
                }
            }
        }
        let mut owner = vec![None; targets.len()];
        let mut order = vec![];
        let mut search = vec![];
        for root in finish.into_iter().rev() {
            if owner[index(root)].is_some() {
                continue;
            }
            let group = Group(u32::try_from(order.len()).unwrap());
            let mut members = vec![];
            let mut callees = vec![];
            search.push(root);
            while let Some(f) = search.pop() {
                if let Some(existing) = owner[index(f)] {
                    if existing != group {
                        callees.push(existing);
                    }
                    continue;
                }
                owner[index(f)] = Some(group);
                members.push(f);
                search.extend(&targets[index(f)]);
            }
            let recursive = members.len() > 1 || targets[index(root)].contains(&root);
            members.sort_unstable();
            callees.sort_unstable();
            callees.dedup();
            order.push(Component {
                members,
                callees,
                recursive,
            });
        }
        Self { order, owner }
    }
}

impl CallGraph {
    pub fn component(&self, f: Func) -> Option<Group> {
        self.owner[f.index()]
    }

    pub(super) fn new(frames: &[Frame]) -> Self {
        let mut targets = vec![vec![]; frames.len()];
        for (i, frame) in frames
            .iter()
            .enumerate()
            .filter(|(_, frame)| frame.reachable())
        {
            let callees = &mut targets[i];
            callees.extend(frame.calls.values().flatten().map(|call| call.callee));
            callees.sort_unstable();
            callees.dedup();
        }
        Self::build(
            frames
                .iter()
                .enumerate()
                .filter(|(_, f)| f.reachable())
                .map(|(i, _)| Func::at(i)),
            &targets,
            Func::index,
        )
    }

    /// Solve E(f) = local(f) ∪ ⋃ E(callee) on the condensation DAG.
    /// Effects in this lattice describe possible observations. No conclusion
    /// about termination follows from the absence of observations.
    pub(super) fn propagate(&self, mut direct: Vec<BTreeSet<Observation>>, frames: &mut [Frame]) {
        let mut scratch = vec![];
        for component in &self.order {
            scratch.clear();
            for f in &component.members {
                scratch.extend(std::mem::take(&mut direct[f.index()]));
            }
            for g in &component.callees {
                let child = self.order[g.index()].members[0];
                scratch.extend_from_slice(&frames[child.index()].effects.0);
            }
            scratch.sort_unstable();
            scratch.dedup();
            let summary = Effects(Arc::from(&scratch[..]));
            for f in &component.members {
                frames[f.index()].effects = summary.clone();
            }
        }
    }
}

/// All members of a recursive component share one sorted, immutable row.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Effects(Arc<[Observation]>);

impl Effects {
    pub fn contains(&self, e: &Observation) -> bool {
        self.0.binary_search(e).is_ok()
    }
    pub fn iter(&self) -> std::slice::Iter<'_, Observation> {
        self.0.iter()
    }
}

impl fmt::Debug for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl<'a> IntoIterator for &'a Effects {
    type Item = &'a Observation;
    type IntoIter = std::slice::Iter<'a, Observation>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
