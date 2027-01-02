//! Refine a conditional lookup before resolving call targets. ty decides
//! *which* namespace the name uses. A store on the normal path proves a
//! value exists there, even if a callback replaced the original value.
//! Keep the actual load. Propagating the stored value would be unsound.

use imre_ir::{Builder, Builtin, Func, Op, VerifiedProgram};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn resolve(p: &mut VerifiedProgram) -> Result<usize, String> {
    let mut deletes = BTreeSet::new();
    let mut attributes = BTreeSet::new();
    // The attribute rewrite can expose a Delete after this pass, even
    // through an alias of builtins.delattr. Every name accepted by that
    // rewrite has a literal producer somewhere in the original program.
    let mut literals = BTreeSet::new();
    let mut reflective = p.names.find("delattr").is_some();
    let mut candidates = vec![];
    for (i, fun) in p.functions.iter().enumerate() {
        let body = &fun.body;
        let mut fallbacks = vec![];
        for v in body.values() {
            match body.op(v) {
                Op::Builtin(Builtin::DelAttr) => reflective = true,
                Op::Str(n) => {
                    literals.insert(n);
                }
                Op::DeleteGlobal(n) => {
                    deletes.insert((fun.file, n));
                }
                // A module alias can flow through arbitrary calls. No
                // receiver information is required for this exclusion.
                Op::Delete(n) => {
                    attributes.insert(n);
                }
                Op::LoadGlobal(n) if !body.args(v).is_empty() => fallbacks.push((n, v)),
                _ => {}
            }
        }
        if !fallbacks.is_empty() {
            candidates.push((Func::at(i), fallbacks));
        }
    }
    let mut revised = 0;
    for (f, fallbacks) in candidates {
        let fun = p.function(f);
        let body = &fun.body;
        let mut writes = BTreeMap::new();
        let mut local = BTreeSet::new();
        let mut proven = BTreeSet::new();
        for b in body.blocks() {
            // A store also establishes local presence until the next
            // possible callback, even when a deletion is possible in
            // another function. Only the normal continuation inherits
            // it. Class publishes already evaluated bases and members.
            local.clear();
            for &v in body.ops(b) {
                match body.op(v) {
                    Op::StoreGlobal(n) => {
                        local.insert(n);
                        if !deletes.contains(&(fun.file, n))
                            && !attributes.contains(&n)
                            && !(reflective && literals.contains(&n))
                        {
                            writes.entry(n).or_insert_with(Vec::new).push(v);
                        }
                    }
                    Op::LoadGlobal(n) => {
                        if !body.args(v).is_empty() && local.contains(&n) {
                            proven.insert(v);
                        }
                    }
                    Op::DeleteGlobal(n) => {
                        local.remove(&n);
                    }
                    Op::Class(_) | Op::Tuple => {}
                    op if op.fallible() => local.clear(),
                    _ => {}
                }
            }
        }
        let mut graph = None;
        let mut edit = None;
        for (n, v) in fallbacks {
            let mut required = proven.contains(&v);
            if !required && let Some(stores) = writes.get(&n) {
                if graph.is_none() {
                    graph = Some(imre_ir::verify_body(body)?);
                }
                required = stores
                    .iter()
                    .any(|&w| graph.as_ref().unwrap().available_before(w, v));
            }
            if required {
                edit.get_or_insert_with(|| Builder::edit(body))
                    .require_global(v)?;
            }
        }
        if let Some(edit) = edit {
            p.replace_body(f, edit.finish()?)?;
            revised += 1;
        }
    }
    Ok(revised)
}
