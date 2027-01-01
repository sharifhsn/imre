//! A string list used only to assemble a final join does not expose its item boundaries.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

fn name(expr: ast::Expr<'_>) -> Option<&str> {
    if let ast::ExprKind::Name(n) = expr.classify() {
        Some(n.id())
    } else {
        None
    }
}

fn skip_header(expr: ast::Expr<'_>) -> Option<&str> {
    let ast::ExprKind::Subscript(index) = expr.classify() else {
        return None;
    };
    let ast::ExprKind::Slice(slice) = index.slice().classify() else {
        return None;
    };
    let ast::ExprKind::NumberLiteral(n) = (slice.lower()?).classify() else {
        return None;
    };
    (slice.upper().is_none()
        && slice.step().is_none()
        && matches!(&n.value(), ast::Number::Int(i) if i.as_u64() == Some(1)))
    .then(|| name(index.value()))
    .flatten()
}

fn binding(stmt: ast::Stmt<'_>) -> Option<(&str, ast::Expr<'_>)> {
    match stmt.classify() {
        ast::StmtKind::Assign(assign) => {
            let [target] = assign.targets().as_array()?;
            Some((name(target)?, assign.value()))
        }
        ast::StmtKind::AnnAssign(assign) => Some((name(assign.target())?, assign.value()?)),
        _ => None,
    }
}

struct Uses<'a> {
    out: &'a str,
    escapes: bool,
    initialized: bool,
    writes: HashSet<TextRange>,
    sources: HashMap<String, TextRange>,
    consumed: HashSet<String>,
    observed: HashSet<String>,
}

impl<'ast> Visitor<'ast> for Uses<'_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
        // Nested scopes and pattern/exception target names have different binding rules.
        if matches!(
            stmt.classify(),
            ast::StmtKind::FunctionDef(_)
                | ast::StmtKind::ClassDef(_)
                | ast::StmtKind::Try(_)
                | ast::StmtKind::Match(_)
                | ast::StmtKind::Import(_)
                | ast::StmtKind::ImportFrom(_)
                | ast::StmtKind::TypeAlias(_)
                | ast::StmtKind::Global(_)
                | ast::StmtKind::Nonlocal(_)
        ) {
            self.escapes = true;
            return;
        }
        if let Some((var, expr)) = binding(stmt)
            && let Some(call) = expr.as_call_expr()
            && self.initialized
            && var != self.out
            && call.arguments().is_empty()
            && matches!(call.func().classify(), ast::ExprKind::Attribute(attr) if attr.attr().as_str() == "splitlines")
        {
            if self.sources.insert(var.to_owned(), call.range()).is_some() {
                self.observed.insert(var.to_owned());
            }
            self.visit_expr(expr);
            return;
        }
        walk_stmt(self, stmt.classify());
    }

    fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
        if consuming_lists::may_observe_locals(expr) {
            self.escapes = true;
            return;
        }
        if self.initialized
            && let ast::ExprKind::Call(call) = expr.classify()
            && let ast::ExprKind::Attribute(method) = call.func().classify()
            && name(method.value()) == Some(self.out)
            && matches!(method.attr().as_str(), "append" | "extend")
            && call.arguments().keywords().is_empty()
            && let Some([arg]) = call.arguments().args().as_array()
        {
            self.writes.insert(call.range());
            if method.attr().as_str() == "extend"
                && let Some(var) = skip_header(arg)
            {
                if var == self.out {
                    self.escapes = true;
                }
                self.consumed.insert(var.to_owned());
            } else {
                self.visit_expr(arg);
            }
            return;
        }
        if let Some(var) = name(expr) {
            self.escapes |= var == self.out;
            self.observed.insert(var.to_owned());
        }
        walk_expr(self, expr.classify());
    }
}

#[derive(Default)]
pub(super) struct Plan {
    pub(super) splits: HashMap<TextRange, String>,
    buffer: Option<Buffer>,
    active: bool,
}

struct Buffer {
    init: TextRange,
    finish: TextRange,
    writes: HashSet<TextRange>,
    separator: String,
}

impl Plan {
    /// Enable the recorded writes only after the checker confirms this exact list[str] initializer.
    pub(super) fn start_buffer(&mut self, at: TextRange) -> Option<String> {
        let buffer = self.buffer.as_ref().filter(|b| b.init == at)?;
        self.active = true;
        Some(buffer.separator.clone())
    }

    pub(super) fn writes_buffer(&self, at: TextRange) -> bool {
        self.active && self.buffer.as_ref().is_some_and(|b| b.writes.contains(&at))
    }

    pub(super) fn finishes_buffer(&self, at: TextRange) -> bool {
        self.active && self.buffer.as_ref().is_some_and(|b| b.finish == at)
    }
}

/// A split can group its tail only if every use of that local extends the same
/// private output by exactly [1:]. The only read of the output is the final
/// literal join. Any escape or alternative binding keeps the ordinary lists.
pub(super) fn find(stmts: ast::Suite<'_>) -> Plan {
    let Some((ast::StmtKind::Return(ret), prefix)) = stmts
        .split_last()
        .map(|(stmt, prefix)| (stmt.classify(), prefix))
    else {
        return Plan::default();
    };
    let Some(ast::ExprKind::Call(call)) = ret.value().map(|node| node.classify()) else {
        return Plan::default();
    };
    let ast::ExprKind::Attribute(method) = call.func().classify() else {
        return Plan::default();
    };
    let ast::ExprKind::StringLiteral(separator) = method.value().classify() else {
        return Plan::default();
    };
    let Some([arg]) = call.arguments().args().as_array() else {
        return Plan::default();
    };
    let Some(out) = name(arg) else {
        return Plan::default();
    };
    if method.attr().as_str() != "join" || !call.arguments().keywords().is_empty() {
        return Plan::default();
    }
    let Some((init, value)) =
        prefix
            .iter()
            .enumerate()
            .find_map(|(i, stmt)| match binding(stmt)? {
                (var, item)
                    if var == out
                        && item
                            .as_list_expr()
                            .is_some_and(|list| list.elts().is_empty()) =>
                {
                    Some((i, item.range()))
                }
                _ => None,
            })
    else {
        return Plan::default();
    };
    let mut scan = Uses {
        out,
        escapes: false,
        initialized: false,
        writes: HashSet::new(),
        sources: HashMap::new(),
        consumed: HashSet::new(),
        observed: HashSet::new(),
    };
    scan.visit_body(prefix.slice(..init));
    scan.initialized = true;
    scan.visit_body(prefix.slice(init + 1..));
    if scan.escapes {
        return Plan::default();
    }
    let separator = separator.value().to_str();
    // The checker enables these sites only after confirming the initializer is an
    // exact list[str]. All of the collector's other uses are writes to this instance.
    let buffer = (!scan.writes.is_empty()).then(|| Buffer {
        init: value,
        finish: call.range(),
        writes: scan.writes,
        separator: separator.to_owned(),
    });
    let splits = scan
        .sources
        .into_iter()
        .filter(|(var, _)| scan.consumed.contains(var) && !scan.observed.contains(var))
        .map(|(_, range)| (range, separator.to_owned()))
        .collect();
    Plan {
        splits,
        buffer,
        active: false,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn indirect_reads_keep_the_original_list() {
        for read in [
            "locals",
            "sys._getframe()",
            "inspect.currentframe()",
            "frame.f_locals",
        ] {
            let text = format!(
                "def f():\n    rows = []\n    rows.append('x')\n    saved = {read}\n    return ''.join(rows)\n"
            );
            let parsed = ruff_python_parser::parse_module(&text).unwrap();
            let function = parsed.suite().at(0).as_function_def_stmt().unwrap();
            assert!(super::find(function.body()).buffer.is_none(), "{read}");
        }
    }

    #[test]
    fn only_the_unobserved_collector_can_transfer_its_joined_string() {
        let text = include_str!("../../../../tests/fixtures/containers/joined_strings.py");
        let llvm = crate::compile(text, &crate::CompileOptions::default()).unwrap();
        assert_eq!(llvm.matches("call ptr @imre_join_buffer_new(").count(), 1);
        assert_eq!(
            llvm.matches("call ptr @imre_join_buffer_finish(").count(),
            1
        );
        // A direct append, a generator extend, and a list extend keep their order.
        assert_eq!(
            llvm.matches("call i32 @imre_join_buffer_append(").count(),
            3
        );
    }

    #[test]
    fn only_private_joined_outputs_can_coalesce_boundaries() {
        let llvm = crate::compile(
            include_str!("../../../../tests/fixtures/containers/joined_splitlines.py"),
            &crate::CompileOptions::default(),
        )
        .unwrap();
        // Two independent split producers in join_two, one in lines_only, none
        // in the alias or rebinding cases that observe individual lines.
        assert_eq!(
            llvm.matches("call ptr @imre_splitlines_joined_tail(")
                .count(),
            3
        );
    }
}
