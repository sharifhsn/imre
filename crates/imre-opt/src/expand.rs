//! Bind implicit calls and intrinsic control flow in one reverse walk.
//! Each decision consumes the facts of a single immutable revision. Append
//! new application functions freely, but keep rewritten bodies private
//! until every site is planned. Then invalidate the old analysis.
use crate::{Budget, Statistics, adapters, attributes, folds, inline, protocols};
use imre_analysis::{Analysis, Kind};
use imre_ir::{Alternative, Body, Builder, Func, Op, VerifiedProgram};

pub(super) struct Edit {
    pub function: Func,
    pub body: Body,
    pub cut: bool,
}

enum Expansion {
    Attribute(attributes::Attribute),
    Inline(inline::Inline),
    Protocol(protocols::ProtocolUse, protocols::Literals),
    Format(crate::interpolate::Format),
    Map(adapters::Map),
    Fold(folds::Fold, folds::Literals),
    Select(folds::selection::Selection),
}

/// A protocol or delayed application can expose another hook, and a
/// consumer such as any introduces new truth tests. Numeric folds rely
/// on stable element facts, so defer those until all hooks are explicit.
pub(super) fn prepare(
    p: &mut VerifiedProgram,
    a: &Analysis,
    stats: &mut Statistics,
    budget: &mut Budget,
) -> Result<Vec<Edit>, String> {
    let literals = protocols::Literals::new(p);
    let operations = batch(p, a, stats, budget, literals, None)?;
    if !operations.is_empty() || !a.issues.is_empty() {
        return Ok(operations);
    }
    let constants = folds::Literals::new(p);
    batch(p, a, stats, budget, literals, Some(constants))
}

struct Planner<'a> {
    analysis: &'a Analysis,
    stats: &'a mut Statistics,
    budget: &'a mut Budget,
    literals: protocols::Literals,
    fold: Option<folds::Literals>,
    integrate: bool,
}

struct Request {
    target: Option<Alternative>,
    expansion: Expansion,
}

impl Planner<'_> {
    fn resolve(
        &mut self,
        p: &mut VerifiedProgram,
        f: Func,
        body: &Body,
        v: imre_ir::Value,
        copies: &mut Option<imre_ir::CopyFlow>,
    ) -> Result<Option<Request>, String> {
        let a = self.analysis;
        let fr = a.frame(f);
        if !matches!(body.op(v), Op::Call | Op::CallNamed(_)) {
            if self.fold.is_some() {
                return Ok(None);
            }
            let expansion = if let Some(op) = crate::interpolate::resolve(p, fr, body, v) {
                self.stats.expanded_formats += 1;
                Expansion::Format(op)
            } else if let Some(op) = protocols::resolve(p, a, fr, body, v, None) {
                self.stats.expanded_protocols += 1;
                Expansion::Protocol(op, self.literals)
            } else {
                return Ok(None);
            };
            return Ok(Some(Request {
                target: None,
                expansion,
            }));
        }

        // Peel one recognized alternative per revision. The guard narrows
        // the residual callable on its false edge. Another target can then
        // expand without duplicating argument evaluation.
        let Some(kinds) = fr.fact(body.args(v)[0]).kinds.as_slice() else {
            return Ok(None);
        };
        for &kind in kinds {
            let Kind::Native(id) = kind else {
                continue;
            };
            let expansion = if let Some(constants) = self.fold {
                let Some(op) = folds::resolve(p, a, fr, body, v, id) else {
                    continue;
                };
                self.stats.expanded_folds += 1;
                Expansion::Fold(op, constants)
            } else if let Some(op) = attributes::resolve(fr, body, v, id, copies) {
                self.stats.expanded_attributes += 1;
                Expansion::Attribute(op)
            } else if let Some(op) = adapters::resolve(p, p.function(f).file, id, body, v)? {
                self.stats.expanded_adapters += 1;
                Expansion::Map(op)
            } else if let Some(op) = folds::selection::resolve(p, id, body, v) {
                self.stats.expanded_folds += 1;
                Expansion::Select(op)
            } else if let Some(op) = protocols::resolve(p, a, fr, body, v, Some(id)) {
                self.stats.expanded_protocols += 1;
                Expansion::Protocol(op, self.literals)
            } else {
                continue;
            };
            return Ok(Some(Request {
                target: Some(Alternative::Builtin(id)),
                expansion,
            }));
        }
        if self.fold.is_none()
            && self.integrate
            && self.budget.extra_rows >= 10
            && let [Kind::Function(id)] = kinds
            && let Some(op) = inline::resolve(p, a, f, fr, body, v)
            && op.cost <= self.budget.extra_rows
        {
            self.budget.extra_rows -= op.cost;
            self.stats.extra_rows += op.cost;
            self.stats.integrated_calls += 1;
            return Ok(Some(Request {
                target: Some(Alternative::Function(*id)),
                expansion: Expansion::Inline(op),
            }));
        }
        Ok(None)
    }
}

fn batch(
    p: &mut VerifiedProgram,
    a: &Analysis,
    stats: &mut Statistics,
    budget: &mut Budget,
    literals: protocols::Literals,
    fold: Option<folds::Literals>,
) -> Result<Vec<Edit>, String> {
    let mut edits = vec![];
    // Only replace calls before any version routes have been installed.
    let integrate = budget.rounds != 0 && p.versions.iter().next().is_none();
    let mut planner = Planner {
        analysis: a,
        stats,
        budget,
        literals,
        fold,
        integrate,
    };
    for (i, fr) in a.frames.iter().enumerate().filter(|(_, fr)| fr.reachable()) {
        let f = Func::at(i);
        let fun = p.function(f);
        let body = fun.body.clone();
        let mut edit = None;
        let mut cut = false;
        let mut copies = None;
        for b in body.blocks().filter(|&b| fr.live(b)) {
            for &v in body.ops(b).iter().rev() {
                let Some(Request { target, expansion }) =
                    planner.resolve(p, f, &body, v, &mut copies)?
                else {
                    continue;
                };
                cut |= matches!(&expansion,Expansion::Format(op) if op.error.is_some());
                let e = edit.get_or_insert_with(|| Builder::edit(&body));
                e.expand(v, |e| {
                    let args = body.args(v);
                    let loc = body.span(v);
                    let (b, exit) = if let Some(target) = target {
                        open_guarded_call(e, &body, b, v, target)?
                    } else {
                        (b, e.open_operation(b, v)?)
                    };
                    match expansion {
                        Expansion::Format(op) => op.apply(e, b, exit, loc),
                        Expansion::Select(op) => op.apply(e, b, exit, args, loc),
                        Expansion::Attribute(op) => op.apply(e, b, exit, loc),
                        Expansion::Inline(op) => op.apply(e, b, exit, loc),
                        Expansion::Protocol(op, k) => op.apply(e, b, exit, k, loc),
                        Expansion::Map(op) => op.apply(e, b, exit, args, loc),
                        Expansion::Fold(op, k) => op.apply(e, b, exit, k, loc),
                    }
                    Ok(())
                })?;
            }
        }
        if let Some(e) = edit {
            edits.push(Edit {
                function: f,
                body: e.finish()?,
                cut,
            });
        }
    }
    Ok(edits)
}

/// Keep the callable operand of every expanded call alive. In
/// particular, an implicit call discovered in another edit can write
/// a different function to a global. A literal or a stable binding
/// leaves only the successful arm after analysis.
fn open_guarded_call(
    e: &mut imre_ir::Builder,
    body: &imre_ir::Body,
    block: imre_ir::BlockId,
    value: imre_ir::Value,
    target: Alternative,
) -> Result<(imre_ir::BlockId, imre_ir::BlockId), String> {
    use imre_ir::{Op, Term};
    let exit = e.open_call(block, value)?;
    let mut args = body.args(value).to_vec();
    let loc = body.span(value);
    if matches!(target, Alternative::Builtin(b) if body.op(args[0])==Op::Builtin(b)) {
        return Ok((block, exit));
    }
    let success = e.block();
    let other = e.block();
    let condition = e.emit(block, Op::matches(target), &args[..1], loc);
    let yes = e.edge(success, &[]);
    let no = e.edge(other, &args[..1]);
    e.end(block, Term::Branch { condition, yes, no }, loc);
    args[0] = e.param(other, loc);
    let result = e.emit(other, body.op(value), &args, loc);
    let done = e.edge(exit, &[result]);
    e.end(other, Term::Jump(done), loc);
    Ok((success, exit))
}
