//! Prove a fresh local keyword mapping is used only for call expansion.

use super::{ModuleId, SourceGraph};
use ruff_python_ast as ast;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_keyword, walk_stmt};
use ruff_text_size::{Ranged, TextSize};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct EmptyKeywords {
    /// Fresh displays and the variable reads that expand their contents.
    positions: HashSet<(ModuleId, TextSize)>,
}

impl EmptyKeywords {
    pub(crate) fn contains(&self, module: ModuleId, expr: &impl Ranged) -> bool {
        self.positions.contains(&(module, expr.start()))
    }

    pub(super) fn collect(graph: &SourceGraph) -> Self {
        let mut result = Self::default();
        for (module, source) in graph.modules.iter().enumerate() {
            if !source.source.contains("**") {
                continue;
            }
            for stmt in source.parsed.syntax().body() {
                let ast::StmtKind::FunctionDef(f) = stmt.classify() else {
                    continue;
                };
                let mut scan = Uses {
                    graph,
                    module,
                    names: HashMap::new(),
                    escaped: HashSet::new(),
                };
                // All parameters, including *args and **kwargs, are bound
                // on entry even when a branch also stores an empty display.
                for p in f.parameters().iter() {
                    scan.escaped.insert(p.name().to_string());
                }
                for statement in f.body() {
                    scan.visit_stmt(statement);
                }
                for (name, (displays, expansions)) in scan.names {
                    if displays.len() == 1
                        && !expansions.is_empty()
                        && !scan.escaped.contains(&name)
                    {
                        result.positions.insert((module, displays[0]));
                        result
                            .positions
                            .extend(expansions.into_iter().map(|start| (module, start)));
                    }
                }
            }
        }
        result
    }
}

struct Uses<'a> {
    graph: &'a SourceGraph,
    module: ModuleId,
    names: HashMap<String, (Vec<TextSize>, Vec<TextSize>)>,
    escaped: HashSet<String>,
}

impl<'a> Uses<'_> {
    fn assignment(&mut self, target: ast::Expr<'a>, value: ast::Expr<'a>) {
        match (target.classify(), value.classify()) {
            (ast::ExprKind::Name(n), ast::ExprKind::Dict(d)) if d.items().is_empty() => {
                self.names
                    .entry(n.id().to_string())
                    .or_default()
                    .0
                    .push(d.start());
            }
            (ast::ExprKind::Tuple(t), ast::ExprKind::Tuple(v))
                if t.elts().len() == v.elts().len() =>
            {
                for (target, value) in t.elts().iter().zip(v.elts()) {
                    self.assignment(target, value);
                }
            }
            _ => {
                self.visit_expr(target);
                self.visit_expr(value);
            }
        }
    }
}

impl<'a> Visitor<'a> for Uses<'_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if self
            .graph
            .entry_profile
            .ranges(self.module)
            .any(|r| r.contains_range(stmt.range()))
        {
            return;
        }
        if matches!(
            stmt.classify(),
            ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
        ) {
            struct Captures<'b>(&'b mut HashSet<String>);
            impl<'a> Visitor<'a> for Captures<'_> {
                fn visit_expr(&mut self, expr: ast::Expr<'a>) {
                    if let ast::ExprKind::Name(n) = expr.classify() {
                        self.0.insert(n.id().to_string());
                    }
                    walk_expr(self, expr.classify());
                }
            }
            Captures(&mut self.escaped).visit_stmt(stmt);
            return;
        }
        if let ast::StmtKind::Assign(a) = stmt.classify()
            && let Some([target]) = a.targets().as_array()
        {
            self.assignment(target, a.value());
        } else {
            walk_stmt(self, stmt.classify());
        }
    }
    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        if let ast::ExprKind::Name(n) = expr.classify() {
            self.escaped.insert(n.id().to_string());
        }
        walk_expr(self, expr.classify());
    }
    fn visit_keyword(&mut self, keyword: ast::Keyword<'a>) {
        if keyword.arg().is_none()
            && let ast::ExprKind::Name(n) = keyword.value().classify()
        {
            self.names
                .entry(n.id().to_string())
                .or_default()
                .1
                .push(n.start());
        } else {
            walk_keyword(self, keyword);
        }
    }
}
