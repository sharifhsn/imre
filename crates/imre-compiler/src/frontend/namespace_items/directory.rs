//! Compute dir() from a sealed, completely initialized module. Builds a
//! normal list at each use, including imported and non-public names.
use super::*;
use ruff_python_ast::visitor::{Visitor, walk_stmt};
use std::collections::BTreeSet;

#[derive(Default)]
struct Changes(bool);

impl<'a> Visitor<'a> for Changes {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if matches!(
            stmt.classify(),
            ast::StmtKind::Global(_) | ast::StmtKind::Delete(_)
        ) {
            self.0 = true;
        } else if !self.0 {
            walk_stmt(self, stmt.classify());
        }
    }
}

fn bind(target: ast::Expr<'_>, names: &mut BTreeSet<String>) -> Option<()> {
    let elements = match target.classify() {
        ast::ExprKind::Name(name) => {
            names.insert(name.id().to_string());
            return Some(());
        }
        ast::ExprKind::Tuple(tuple) => &tuple.elts(),
        ast::ExprKind::List(list) => &list.elts(),
        _ => return None,
    };
    for element in elements.iter() {
        bind(element, names)?;
    }
    Some(())
}

fn definite_iteration(graph: &SourceGraph, module: ModuleId, expr: ast::Expr<'_>) -> bool {
    match expr.classify() {
        ast::ExprKind::Tuple(t) => t.elts().iter().any(|e| !e.is_starred_expr()),
        ast::ExprKind::List(l) => l.elts().iter().any(|e| !e.is_starred_expr()),
        // A module always has the implicit attributes in its namespace.
        _ => snapshot_calls(expr).is_some_and(|(list, namespace)| {
            graph.reads_builtin(module, list, "list")
                && ["globals", "locals", "vars"]
                    .iter()
                    .any(|key| graph.reads_builtin(module, namespace, key))
        }),
    }
}

fn directory(graph: &SourceGraph, module: ModuleId) -> Option<BTreeSet<String>> {
    let source = &graph.modules[module];
    // Importing a submodule adds a name to its package, even after the
    // package initializer returns. There is no fixed name set in that case.
    if source.is_package || source.is_namespace() || source.bundled {
        return None;
    }
    let mut names: BTreeSet<_> = [
        "__builtins__",
        "__cached__",
        "__doc__",
        "__file__",
        "__loader__",
        "__name__",
        "__package__",
        "__spec__",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let suite = source.parsed.suite();
    // Even a later call could change the set of keys through a global
    // declaration. Do not turn a potentially different result into a constant.
    let mut changes = Changes::default();
    changes.visit_body(suite);
    if changes.0
        || ast::helpers::any_over_body(suite, |expr| {
            matches!(expr.classify(), ast::ExprKind::Named(_))
        })
    {
        return None;
    }
    let mut postponed = false;
    let mut annotated = false;
    for stmt in suite {
        match stmt.classify() {
            ast::StmtKind::Import(import) => {
                for alias in import.names() {
                    let name = alias.asname().as_ref().map_or_else(
                        || alias.name().as_str().split('.').next().unwrap(),
                        |alias| alias.as_str(),
                    );
                    names.insert(name.into());
                }
            }
            ast::StmtKind::ImportFrom(import) => {
                for alias in import.names() {
                    if alias.name().as_str() == "*" {
                        return None;
                    }
                    postponed |= import.module().as_deref() == Some("__future__")
                        && alias.name().as_str() == "annotations";
                    names.insert(alias.asname().as_ref().unwrap_or(&alias.name()).to_string());
                }
            }
            ast::StmtKind::Assign(a) => {
                for target in a.targets() {
                    bind(target, &mut names)?;
                }
            }
            ast::StmtKind::AnnAssign(a) if a.simple() => {
                annotated = true;
                if a.value().is_some() {
                    bind(a.target(), &mut names)?;
                }
            }
            ast::StmtKind::FunctionDef(def) => {
                names.insert(def.name().to_string());
            }
            ast::StmtKind::ClassDef(def) => {
                names.insert(def.name().to_string());
            }
            ast::StmtKind::For(loop_)
                if !loop_.is_async()
                    && loop_.orelse().is_empty()
                    && definite_iteration(graph, module, loop_.iter())
                    && crate::narrowing::assigned_names(loop_.body()).is_empty() =>
            {
                bind(loop_.target(), &mut names)?;
            }
            ast::StmtKind::Expr(e) if e.value().is_string_literal_expr() => {}
            ast::StmtKind::Pass(_) => {}
            _ => return None,
        }
    }
    if names.contains("__dir__") || names.contains("__getattr__") {
        return None;
    }
    if annotated {
        names.insert("__conditional_annotations__".into());
        names.insert(
            if postponed {
                "__annotations__"
            } else {
                "__annotate__"
            }
            .into(),
        );
    }
    Some(names)
}

impl Checker<'_> {
    pub(in crate::frontend) fn module_directory(
        &self,
        module: ModuleId,
        call: ast::ExprCall<'_>,
    ) -> Option<Expr> {
        if self.module == module || self.graph.entry == module {
            return None;
        }
        let suite = self.graph.modules[self.module].parsed.suite();
        let statement = suite
            .partition_point(|stmt| stmt.start() <= call.start())
            .checked_sub(1)?;
        let end = self.graph.modules[module].parsed.suite().len();
        // During a cycle a directory could still be missing later bindings.
        let mut complete = false;
        for (id, range) in self.graph.initializers(true) {
            if id == module && range.end == end {
                complete = true;
            }
            if id == self.module && range.contains(&statement) {
                if !complete {
                    return None;
                }
                let names = directory(self.graph, module)?;
                return Some(Expr {
                    ty: self.types.list(Type::Str),
                    kind: ExprKind::List(names.into_iter().map(unpacking::string).collect()),
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn static_directories_require_a_closed_namespace_and_dead_import() {
        let root = tempfile::tempdir().unwrap();
        let entry = root.path().join("main.py");
        let provider = root.path().join("sample.py");
        let read = "import sample as other\nkeys = dir(other)\ndel other\nprint(keys)\n";
        for plain_native in [true, false] {
            let options = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let check = |source: &str, module: &str| {
                std::fs::write(&entry, source).unwrap();
                std::fs::write(&provider, module).unwrap();
                crate::check_file_with_options(&entry, None, &options)
            };
            check(read, "VALUE = 7\n").unwrap();
            assert!(check(&format!("{read}print(other.VALUE)\n"), "VALUE = 7\n").is_err());
            assert!(
                check(
                    read,
                    "def __dir__() -> list[str]:\n    return ['changed']\n"
                )
                .is_err()
            );
        }
    }
}
