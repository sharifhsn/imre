//! Sparse liveness for resumable control flow. Only a generator needs
//! this pass. A value is carried over a yield exactly when a reachable
//! continuation reads it before its next definition. Edge moves have
//! not executed at suspension, so count their sources at that point.
use crate::{BlockId, Body, EdgeId, Graph, Term, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspension {
    pub block: BlockId,
    /// Sorted, unique SSA values. A yielded operand used nowhere else
    /// is consumed by the caller and needs no persistent storage.
    pub saved: Vec<Value>,
}

impl Graph {
    /// Use a verified body and its executable edge set from the same
    /// revision. A structural pass can conservatively accept every edge.
    pub fn suspensions(&self, body: &Body, taken: impl Fn(EdgeId) -> bool) -> Vec<Suspension> {
        if !body.is_generator() {
            return vec![];
        }
        let active = |b| b == Body::ENTRY || self.incoming(b).iter().copied().any(&taken);
        let mut points = Vec::new();
        let mut at = vec![None; body.edges().len()];
        for b in body.blocks().filter(|&b| active(b)) {
            let t = body.term(b);
            if !matches!(t, Term::Yield { .. }) {
                continue;
            }
            let mut saved = vec![];
            for e in t.edges().filter(|&e| taken(e)) {
                at[e.index()] = Some(points.len());
                saved.extend_from_slice(body.inputs(e));
            }
            points.push(Suspension { block: b, saved });
        }
        if points.is_empty() {
            return points;
        }

        // Group upward-exposed uses by value. A walk only needs one
        // mark per block, reusable on the next value. No blocks x values
        // bitmap, per-edge bitset unions, or recursive loop traversal.
        let mut def = vec![Body::ENTRY; body.values().len()];
        for b in body.blocks() {
            for &v in body.params(b).iter().chain(body.ops(b)) {
                def[v.index()] = b;
            }
        }
        let mut users = vec![Vec::new(); def.len()];
        for b in body.blocks().filter(|&b| active(b)) {
            let mut use_at = |v: Value| {
                let row = &mut users[v.index()];
                if def[v.index()] != b && row.last() != Some(&b) {
                    row.push(b);
                }
            };
            for &v in body.ops(b) {
                body.args(v).iter().copied().for_each(&mut use_at);
                if let Some(context) = body.context(v) {
                    use_at(context);
                }
            }
            if let Some(v) = body.term(b).operand() {
                use_at(v);
            }
            for e in body.outgoing(b).filter(|&e| taken(e)) {
                body.inputs(e).iter().copied().for_each(&mut use_at);
            }
        }
        let mut seen = vec![usize::MAX; body.blocks().len()];
        for (id, mut todo) in users.into_iter().enumerate() {
            while let Some(b) = todo.pop() {
                if seen[b.index()] == id {
                    continue;
                }
                seen[b.index()] = id;
                for e in self.incoming(b).iter().copied().filter(|&e| taken(e)) {
                    if let Some(index) = at[e.index()] {
                        points[index].saved.push(Value::at(id));
                    }
                    let source = self.source(e);
                    if source != def[id] {
                        todo.push(source);
                    }
                }
            }
        }
        for point in &mut points {
            point.saved.sort_unstable();
            point.saved.dedup();
            debug_assert!(
                point
                    .saved
                    .iter()
                    .all(|&v| self.available_at_end(v, point.block))
            );
        }
        points
    }
}
