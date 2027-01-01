//! A generic record has one physical layout per checked program. Gather
//! evidence before fixing its field and method ABIs, then check each use
//! against the selected layout. Bounds still use their declared storage.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr};

pub(super) fn collect(graph: &SourceGraph, classes: &Classes, types: &Types) {
    if !graph.has_record_aliases() {
        return;
    }
    struct Inputs<'a, 'syntax> {
        graph: &'a SourceGraph,
        classes: &'a Classes<'syntax>,
        types: &'a Types,
        module: ModuleId,
        seen: HashSet<(ModuleId, usize)>,
        choices: indexmap::IndexMap<(DefinitionId, DefinitionId), Vec<Type>>,
    }
    impl<'ast> Visitor<'ast> for Inputs<'_, '_> {
        fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
            let graph = self.graph;
            if let ast::ExprKind::Subscript(sub) = expr.classify()
                && let Some(arms) = graph.record_application(self.module, sub)
            {
                for arm in arms {
                    if graph.record_argument_bound(self.classes, &arm).is_none()
                        && let Ok(ty) = annotation_in_class(
                            arm.argument,
                            graph,
                            arm.module,
                            self.classes,
                            self.types,
                            None,
                        )
                        && ty != Type::ObjectValue
                    {
                        let choices = self.choices.entry((arm.record, arm.parameter)).or_default();
                        if !choices.contains(&ty) {
                            choices.push(ty);
                        }
                    }
                }
                return;
            }
            if let Some(Binding::TypeAlias(owner, index)) = graph.resolve_type(self.module, expr)
                && self.seen.insert((owner, index))
            {
                let source = &graph.modules[owner];
                if let Some(value) = source.aliases[index].annotation_value(source) {
                    let old = std::mem::replace(&mut self.module, owner);
                    self.visit_expr(value);
                    self.module = old;
                }
            }
            walk_expr(self, expr.classify());
        }
    }
    let mut inputs = Inputs {
        graph,
        classes,
        types,
        module: graph.entry,
        seen: HashSet::new(),
        choices: Default::default(),
    };
    let mut signature = |module, f: ast::StmtFunctionDef<'_>| {
        inputs.module = module;
        for item in f
            .parameters()
            .iter()
            .filter_map(|p| p.annotation())
            .chain(f.returns())
        {
            inputs.visit_expr(item);
        }
    };
    for (module, unit) in graph.modules.iter().enumerate() {
        for (statement, node) in unit.parsed.suite().iter().enumerate() {
            if !graph.includes(DefinitionId { module, statement }) {
                continue;
            }
            match node.classify() {
                ast::StmtKind::FunctionDef(f) => signature(module, f),
                ast::StmtKind::ClassDef(c) => {
                    for stmt in c.body() {
                        if let ast::StmtKind::FunctionDef(f) = stmt.classify()
                            && graph.includes_method(module, f)
                        {
                            signature(module, f);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for ((record, parameter), choices) in inputs.choices {
        if let Some(ty) = annotation_union(types, classes, choices) {
            types.bind_record_argument(record, parameter, ty);
        }
    }
}
