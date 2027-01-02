//! A binding can be copied into a closure if one store initializes it
//! exactly once per activation and reaches every use of the reference.
//! A store through a different function's capture invalidates the proof.
use crate::{Analysis, Site};
use imre_ir::{Body, Func, Op, Program, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn prove(p: &Program, a: &Analysis) -> Result<BTreeMap<Site, Value>, String> {
    if !a
        .memory
        .keys()
        .any(|k| matches!(k, crate::Place::Capture(..)))
    {
        return Ok(BTreeMap::new());
    }
    let mut candidates = BTreeMap::new();
    let mut invalid = BTreeSet::new();
    for (index, frame) in a.frames.iter().enumerate().filter(|(_, fr)| fr.reachable()) {
        let function = Func::at(index);
        let body = &p.function(function).body;
        let mut graph = None;
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for &write in body.ops(b) {
                if !matches!(body.op(write), Op::StoreCell | Op::DeleteCell) {
                    continue;
                }
                let handle = body.args(write)[0];
                let Some(roots) = frame.fact(handle).sites.as_slice() else {
                    // Loss of the target set could affect every binding.
                    return Ok(BTreeMap::new());
                };
                for &root in roots {
                    if root.function != function
                        || root.value != handle
                        || !matches!(body.op(handle), Op::Cell(_))
                        || body.op(write) == Op::DeleteCell
                        || invalid.contains(&root)
                        || candidates.contains_key(&root)
                    {
                        invalid.insert(root);
                        continue;
                    }
                    // Entry runs once per invocation unless it has a back
                    // edge. Even a dominating store can recur inside a loop.
                    if b != Body::ENTRY || body.edges().any(|e| body.target(e) == Body::ENTRY) {
                        invalid.insert(root);
                        continue;
                    }
                    if graph.is_none() {
                        graph = Some(imre_ir::verify_body(body)?);
                    }
                    let graph = graph.as_ref().unwrap();
                    let dominated = body
                        .blocks()
                        .filter(|&b| frame.live(b))
                        .flat_map(|b| body.ops(b))
                        .all(|&v| {
                            v == write
                                || !body.args(v).contains(&handle)
                                || graph.available_before(write, v)
                        });
                    if dominated {
                        candidates.insert(root, write);
                    } else {
                        invalid.insert(root);
                    }
                }
            }
        }
    }
    candidates.retain(|root, _| !invalid.contains(root));
    Ok(candidates)
}
