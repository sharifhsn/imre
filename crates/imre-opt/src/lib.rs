//! Verified rewrites over semantic SSA. Neither a parser nor a physical
//! representation enters this crate.
#![forbid(unsafe_code)]

use imre_analysis::{Analysis, analyze_verified as analyze};
use imre_ir::{Func, Policy, VerifiedProgram};

mod copies;
mod folds;
mod guards;
mod specialize;
pub use specialize::{Budget, specialize};
mod reductions;
mod repeat;

#[derive(Default, Debug)]
pub struct Statistics {
    pub expanded_folds: usize,
    pub shortened_reductions: usize,
    pub repeated_regions: usize,
    pub forwarded_copies: usize,
    pub revised_bodies: usize,
    pub versions: usize,
    pub guarded_regions: usize,
    pub extra_rows: usize,
    pub specialization_rounds: usize,
    pub redirected_calls: usize,
    pub reused_calls: usize,
    pub deferred_groups: usize,
}

/// Compute all proofs against the same immutable revision. A rewrite
/// changes data and control dependencies, so discard the previous solve
/// before feeding facts to layout. Never mix value IDs across revisions.
pub fn optimize(p: &mut VerifiedProgram, policy: Policy) -> Result<(Analysis, Statistics), String> {
    let (a, mut report) = specialize(p, policy, None)?;
    if !a.issues.is_empty() {
        return Ok((a, report));
    }
    let mut edits = vec![];
    let replay = imre_analysis::Replay::new(p, &a);
    for index in 0..p.functions.len() {
        let f = Func::at(index);
        if !a.frame(f).reachable() {
            continue;
        }
        let code = &p.function(f).body;
        if !code
            .values()
            .any(|v| matches!(code.op(v), imre_ir::Op::Advance | imre_ir::Op::Call))
        {
            continue;
        }
        let graph = imre_ir::verify_body(code)?;
        let mut revision = None;
        let shortened = reductions::rewrite(p, &a, f, &graph, &mut revision);
        report.shortened_reductions += shortened;
        if shortened == 0 {
            report.repeated_regions += repeat::rewrite(code, &a, &replay, f, &graph, &mut revision);
        }
        report.forwarded_copies += copies::rewrite(code, a.frame(f), &graph, &mut revision)?;
        if let Some(edit) = revision {
            report.revised_bodies += 1;
            edits.push((index, edit.finish()?));
        }
    }
    if edits.is_empty() {
        return Ok((a, report));
    }
    drop(a);
    for (i, body) in edits {
        p.replace_body(Func::at(i), body)?;
    }
    Ok((analyze(p, policy)?, report))
}
