//! Verified rewrites over semantic SSA. Neither a parser nor a physical
//! representation enters this crate.
#![forbid(unsafe_code)]

use imre_analysis::{Analysis, analyze};
use imre_ir::{Func, Policy, Program, verify_body};

mod loops;
mod specialize;
pub use specialize::{Budget, specialize};
mod reductions;

#[derive(Default, Debug)]
pub struct Statistics {
    pub shortened_reductions: usize,
    pub revised_bodies: usize,
    pub versions: usize,
    pub extra_rows: usize,
    pub specialization_rounds: usize,
    pub redirected_calls: usize,
    pub reused_calls: usize,
    pub deferred_groups: usize,
}

/// Compute all proofs against the same immutable revision. A rewrite
/// changes data and control dependencies, so discard the previous solve
/// before feeding facts to layout. Never mix value IDs across revisions.
pub fn optimize(p: &mut Program, policy: Policy) -> Result<(Analysis, Statistics), String> {
    let (a, mut report) = specialize(p, policy, None)?;
    if !a.issues.is_empty() {
        return Ok((a, report));
    }
    let mut edits = vec![];
    for (index, fun) in p.functions.iter().enumerate() {
        let f = Func::at(index);
        if !a.frame(f).reachable() {
            continue;
        }
        if let Some((body, n)) = reductions::rewrite(p, &a, f)? {
            verify_body(&body)
                .map_err(|e| format!("after reduction in {}: {e}", p.name(fun.name)))?;
            edits.push((index, body));
            report.revised_bodies += 1;
            report.shortened_reductions += n;
        }
    }
    if edits.is_empty() {
        return Ok((a, report));
    }
    drop(a);
    for (i, body) in edits {
        p.functions[i].body = body.into();
    }
    Ok((analyze(p, policy)?, report))
}
