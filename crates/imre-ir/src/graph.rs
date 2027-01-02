use crate::{BlockId, Body, EdgeId, Unwind, Value};

#[derive(Clone, Copy, Default)]
struct Point {
    part: usize,
    order: usize,
}

#[derive(Clone, Copy, Default)]
enum Use {
    #[default]
    Unused,
    Once(Value),
    Shared,
}

/// Success and failure after an invoke are distinct dominance regions.
/// The success-only result lives at the beginning of the continuation.
/// A propagated failure has no local successors, so needs no extra region.
pub struct Graph {
    users: Vec<Use>,
    predecessors: Vec<Vec<EdgeId>>,
    sources: Vec<BlockId>,
    definition: Vec<Point>,
    before: Vec<Point>,
    at_end: Vec<Point>,
    at_edge: Vec<Point>,
    preorder: Vec<usize>,
    limit: Vec<usize>,
}

impl Graph {
    /// No operation, terminator or edge refers to this value.
    pub fn unused(&self, value: Value) -> bool {
        matches!(self.users[value.index()], Use::Unused)
    }

    /// An edge, a terminator, or a second use disqualifies forwarding.
    /// Include structurally present dead rows so the proof survives edits.
    pub fn sole_user(&self, v: Value) -> Option<Value> {
        match self.users[v.index()] {
            Use::Once(user) => Some(user),
            _ => None,
        }
    }

    pub(crate) fn note_use(&mut self, v: Value, user: Option<Value>) {
        let slot = &mut self.users[v.index()];
        *slot = match (*slot, user) {
            (Use::Unused, Some(v)) => Use::Once(v),
            _ => Use::Shared,
        };
    }

    pub fn incoming(&self, b: BlockId) -> &[EdgeId] {
        &self.predecessors[b.index()]
    }
    pub fn source(&self, e: EdgeId) -> BlockId {
        self.sources[e.index()]
    }

    fn dominates(&self, value: Value, point: Point) -> bool {
        let defined = self.definition[value.index()];
        if defined.part == point.part {
            defined.order < point.order
        } else {
            (self.preorder[defined.part]..self.limit[defined.part])
                .contains(&self.preorder[point.part])
        }
    }

    pub fn available_before(&self, value: Value, at: Value) -> bool {
        self.dominates(value, self.before[at.index()])
    }

    pub fn available_on(&self, value: Value, edge: EdgeId) -> bool {
        self.dominates(value, self.at_edge[edge.index()])
    }

    pub fn available_at_end(&self, value: Value, block: BlockId) -> bool {
        self.dominates(value, self.at_end[block.index()])
    }

    // Called only after indices, ownership of edges and arities are checked.
    pub(crate) fn compute(body: &Body) -> Result<Self, String> {
        let blocks = body.blocks().len();
        let mut g = Graph {
            users: vec![Use::Unused; body.values().len()],
            predecessors: vec![vec![]; blocks],
            sources: vec![Body::ENTRY; body.edges().len()],
            definition: vec![Point::default(); body.values().len()],
            before: vec![Point::default(); body.values().len()],
            at_end: vec![Point::default(); blocks],
            at_edge: vec![Point::default(); body.edges().len()],
            preorder: vec![],
            limit: vec![],
        };
        let mut succ = vec![vec![]; blocks];
        for b in body.blocks() {
            let mut pos = Point {
                part: b.index(),
                order: 1,
            };
            for &v in body.params(b) {
                g.definition[v.index()] = Point {
                    part: pos.part,
                    order: 0,
                };
                // Parameters are defined simultaneously on block entry.
                // Availability before a parameter excludes all its peers.
                g.before[v.index()] = g.definition[v.index()];
            }
            for &v in body.ops(b) {
                g.before[v.index()] = pos;
                if let Unwind::Handler(e) = body.inst(v).unwind {
                    g.at_edge[e.index()] = pos;
                    let next = succ.len();
                    succ[pos.part].push(next);
                    succ.push(vec![]);
                    pos = Point {
                        part: next,
                        order: 0,
                    };
                }
                g.definition[v.index()] = pos;
                pos.order += 1;
            }
            g.at_end[b.index()] = pos;
            for e in body.term(b).edges() {
                g.at_edge[e.index()] = pos;
            }
            for e in body.outgoing(b) {
                let target = body.target(e).index();
                succ[g.at_edge[e.index()].part].push(target);
                g.predecessors[target].push(e);
                g.sources[e.index()] = b;
            }
        }
        (g.preorder, g.limit) = dominance(&succ)?;
        Ok(g)
    }
}

/// Cooper, Harvey and Kennedy. Compute immediate dominators in reverse
/// postorder. Dominator tree intervals give constant-time queries with
/// linear space. Both traversals use explicit stacks for large generated CFGs.
fn dominance(succ: &[Vec<usize>]) -> Result<(Vec<usize>, Vec<usize>), String> {
    const UNSEEN: usize = usize::MAX;
    let n = succ.len();
    let mut pred = vec![vec![]; n];
    let mut seen = vec![false; n];
    let mut rpo = Vec::with_capacity(n);
    let mut stack = vec![(0, 0)];
    seen[0] = true;
    while let Some(&mut (node, ref mut index)) = stack.last_mut() {
        if let Some(&child) = succ[node].get(*index) {
            *index += 1;
            pred[child].push(node);
            if !std::mem::replace(&mut seen[child], true) {
                stack.push((child, 0));
            }
        } else {
            rpo.push(node);
            stack.pop();
        }
    }
    if let Some(dead) = seen.iter().position(|&v| !v) {
        return Err(format!("unreachable control region {dead}"));
    }
    rpo.reverse();
    let mut rank = vec![0; n];
    for (i, &v) in rpo.iter().enumerate() {
        rank[v] = i;
    }
    let mut parent = vec![UNSEEN; n];
    parent[0] = 0;
    loop {
        let mut changed = false;
        for &v in &rpo[1..] {
            let mut incoming = pred[v].iter().copied().filter(|&p| parent[p] != UNSEEN);
            let mut common = incoming.next().expect("DFS tree edge precedes child");
            for mut p in incoming {
                while common != p {
                    if rank[common] > rank[p] {
                        common = parent[common];
                    } else {
                        p = parent[p];
                    }
                }
            }
            changed |= parent[v] != common;
            parent[v] = common;
        }
        if !changed {
            break;
        }
    }
    let mut children = pred;
    children.iter_mut().for_each(Vec::clear);
    for (v, &p) in parent.iter().enumerate().skip(1) {
        children[p].push(v);
    }
    let mut start = vec![0; n];
    let mut end = vec![0; n];
    let mut tick = 1;
    stack.push((0, 0));
    while let Some(&mut (node, ref mut index)) = stack.last_mut() {
        if let Some(&child) = children[node].get(*index) {
            *index += 1;
            start[child] = tick;
            tick += 1;
            stack.push((child, 0));
        } else {
            end[node] = tick;
            stack.pop();
        }
    }
    Ok((start, end))
}
