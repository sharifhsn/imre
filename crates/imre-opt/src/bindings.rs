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
        for v in body.values() {
            if let Op::StoreGlobal(n) = body.op(v)
                && !deletes.contains(&(fun.file, n))
                && !attributes.contains(&n)
                && !(reflective && literals.contains(&n))
            {
                writes.entry(n).or_insert_with(Vec::new).push(v);
            }
        }
        if !fallbacks.iter().any(|(n, _)| writes.contains_key(n)) {
            continue;
        }
        let graph = imre_ir::verify_body(body)?;
        let mut edit = None;
        for (n, v) in fallbacks {
            if let Some(stores) = writes.get(&n)
                && stores.iter().any(|&w| graph.available_before(w, v))
            {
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
