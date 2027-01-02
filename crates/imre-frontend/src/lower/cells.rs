//! Lexical names are resolved in ty. Project only the environment needed
//! at each callable boundary into the compiler's interned symbol space.
use imre_ir::{Names, Symbol};
use std::collections::{BTreeSet, HashMap};
use ty_python_core::{FileScopeId, SemanticIndex, scope::ScopeKind};

#[derive(Default)]
pub(super) struct Lexical {
    pub owned: BTreeSet<Symbol>,
    pub free: BTreeSet<Symbol>,
}
pub(super) fn collect(
    index: &SemanticIndex<'_>,
    names: &mut Names,
) -> HashMap<FileScopeId, Lexical> {
    let mut scopes = HashMap::<FileScopeId, Lexical>::new();
    for capture in index.lexical_captures() {
        if !matches!(
            index.scope(capture.owner).kind(),
            ScopeKind::Function | ScopeKind::Lambda | ScopeKind::Comprehension
        ) {
            continue;
        }
        let mut captured = None;
        // Intermediate factories must forward a reference even when they
        // have no direct lexical use. A class namespace is not a closure.
        for (id, scope) in index.ancestor_scopes(capture.scope) {
            if id == capture.owner {
                break;
            }
            if matches!(scope.kind(), ScopeKind::Function | ScopeKind::Lambda) {
                let name = *captured.get_or_insert_with(|| names.intern(capture.name.as_str()));
                scopes.entry(id).or_default().free.insert(name);
            }
        }
        // Eager comprehensions and class bodies can directly use the
        // surrounding SSA values. Only a crossing callable requires storage.
        if let Some(name) = captured {
            scopes.entry(capture.owner).or_default().owned.insert(name);
        }
    }
    scopes
}
