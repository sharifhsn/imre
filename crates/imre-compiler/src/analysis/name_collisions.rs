//! When source spellings alone cannot identify a Python binding.

use crate::modules::SourceModule;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::source_order::{SourceOrderVisitor, TraversalSignal};
use ty_python_core::scope::{NodeWithScopeKind, ScopeKind};

use super::*;

// Use parsed identifiers rather than token text to respect Unicode normalization.
struct Locations<'a, 'db> {
    names: HashMap<&'a str, Vec<TextRange>>,
    annotated: HashSet<Option<FileScopeId>>,
    deletes: HashMap<(FileScopeId, &'a str), Vec<TextRange>>,
    skipped: &'a [TextRange],
    index: &'db ty_python_core::SemanticIndex<'db>,
}

impl<'a> SourceOrderVisitor<'a> for Locations<'a, '_> {
    fn enter_node(&mut self, node: ast::AnyNode<'a>) -> TraversalSignal {
        let name = match node {
            ast::AnyNode::ExprName(n) => n.id(),
            ast::AnyNode::Identifier(n) => n.as_str(),
            ast::AnyNode::StmtAnnAssign(s) => {
                self.annotated
                    .insert(self.index.try_expression_scope_id(&s.target()));
                return TraversalSignal::Traverse;
            }
            ast::AnyNode::Keyword(k) => {
                self.visit_expr(k.value());
                return TraversalSignal::Skip;
            }
            ast::AnyNode::ExprAttribute(a) => {
                self.visit_expr(a.value());
                return TraversalSignal::Skip;
            }
            _ => return TraversalSignal::Traverse,
        };
        if name.starts_with('_')
            && name.contains("__")
            && !self
                .skipped
                .iter()
                .any(|r| r.contains_range(node.syntax_node().range()))
        {
            if let ast::AnyNode::ExprName(n) = node
                && n.ctx().is_del()
                && let Some(scope) = self.index.try_expression_scope_id(&Expr::from(n))
            {
                self.deletes
                    .entry((scope, name))
                    .or_default()
                    .push(n.range());
            }
            self.names
                .entry(name)
                .or_default()
                .push(node.syntax_node().range());
        }
        TraversalSignal::Skip
    }
}

impl Session {
    pub(crate) fn check_name_collisions(
        &self,
        module: usize,
        source: &SourceModule,
        skipped: &[TextRange],
    ) -> Result<(), (TextRange, String)> {
        let file = self.files[module];
        let parsed = &source.parsed;
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let locations = std::cell::LazyCell::new(|| {
            let mut names = Locations {
                names: HashMap::new(),
                deletes: HashMap::new(),
                annotated: HashSet::new(),
                skipped,
                index,
            };
            names.visit_body(parsed.suite());
            names
        });
        for scope in index.scope_ids() {
            let scope = scope.file_scope_id(&self.db);
            let table = index.place_table(scope);
            let region = std::cell::LazyCell::new(|| {
                index
                    .ancestor_scopes(scope)
                    .find_map(|(_, s)| match s.node() {
                        NodeWithScopeKind::Class(c) => {
                            let c = c.node(parsed);
                            Some(TextRange::new(c.body().at(0).start(), c.end()))
                        }
                        NodeWithScopeKind::Function(f) => Some(f.node(parsed).range()),
                        _ => None,
                    })
                    .unwrap_or_else(|| parsed.syntax().range())
            });
            let site = |name: &str| {
                let ranges = locations.names.get(name)?;
                let first = ranges.partition_point(|r| r.start() < region.start());
                ranges.get(first).filter(|&&r| region.contains_range(r))
            };
            for symbol in table.symbols() {
                let key = symbol.name().as_str();
                if source.fixed_loader_binding(key)
                    && symbol.is_bound()
                    && (scope.is_global() || symbol.is_global())
                {
                    let id = table.symbol_id(key).unwrap();
                    let stores = name_lookup::stores_to(&self.db, index, scope, id)
                        .map(|kind| kind.target_range(parsed));
                    // Ty records that a deletion unbinds the symbol, without
                    // retaining the syntax as a definition.
                    let deletes = locations
                        .deletes
                        .get(&(scope, key))
                        .into_iter()
                        .flatten()
                        .copied();
                    if let Some(at) = stores.chain(deletes).find(|&range| {
                        !skipped.iter().any(|r| r.contains_range(range))
                            && !source.type_guards.iter().any(|&i| {
                                let stmt = &parsed.suite().at(i);
                                stmt.is_if_stmt() && stmt.range().contains_range(range)
                            })
                    }) {
                        return Err((at, crate::modules::immutable_loader_binding(key)));
                    }
                }
                let lookup = || name_lookup::lookup(index, scope, table.symbol_id(key).unwrap());
                let generated = match key {
                    "__classdict__" | "__conditional_annotations__"
                        if name_lookup::class_closure(index, scope, key).is_some() =>
                    {
                        true
                    }
                    // Python creates annotation state when entering the namespace.
                    "__conditional_annotations__" | "__annotate__" | "__annotations__"
                        if lookup() != NameLookup::Slot =>
                    {
                        let annotated = &locations.annotated;
                        annotated.contains(&Some(FileScopeId::global()))
                            || annotated.contains(&None)
                            || (index.scope(scope).kind() == ScopeKind::Class
                                && annotated.contains(&Some(scope)))
                    }
                    _ => false,
                };
                if generated && let Some(at) = site(key) {
                    return Err((
                        *at,
                        format!(
                            "'{key}' needs a Python-created binding that has no native representation"
                        ),
                    ));
                }
                // This ty revision indexes lexical spellings. Python
                // transforms private identifiers using the innermost
                // enclosing class, including in methods and closures.
                let raw = key;
                if !raw.starts_with("__") || raw.ends_with("__") {
                    continue;
                }
                let Some(owner) =
                    index
                        .ancestor_scopes(scope)
                        .find_map(|(_, frame)| match frame.node() {
                            NodeWithScopeKind::Class(owner) => {
                                Some(owner.node(parsed).name().as_str())
                            }
                            _ => None,
                        })
                else {
                    continue;
                };
                let Some(runtime) = crate::classes::private_field(owner, raw) else {
                    continue;
                };
                let key = runtime.as_str();
                let Some(at) = site(raw) else {
                    continue;
                };
                // Method bindings and attribute uses are canonicalized by
                // class collection. Keep rejecting bare references, writes
                // and duplicate spellings in the same class namespace.
                if let NodeWithScopeKind::Class(owner) = index.scope(scope).node()
                    && site(key).is_none()
                    && owner.node(parsed).body().iter().any(|statement| {
                        matches!(statement.classify(), ast::StmtKind::FunctionDef(method)
                            if method.name().range() == *at)
                    })
                    && locations.names[raw]
                        .iter()
                        .filter(|&&range| region.contains_range(range))
                        .count()
                        == 1
                {
                    continue;
                }
                if lookup() != NameLookup::Slot {
                    let message = format!(
                        "class-private name '{raw}' requires lookup as '{key}', which Imre cannot represent"
                    );
                    return Err((*at, message));
                }
                // A closure can spell an outer binding differently. Until
                // native slots use canonical names, refuse mixed spellings.
                if locations.names.contains_key(key) {
                    let message =
                        format!("'{raw}' and '{key}' can be two spellings of the same binding");
                    return Err((*at, message));
                }
            }
        }
        Ok(())
    }
}
