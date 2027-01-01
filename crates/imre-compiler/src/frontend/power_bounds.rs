//! Prove an exponent of the form `end - index` nonnegative from a
//! positive-step range and single-assignment integer names. This is a
//! type decision, so decline if an override or a write is uncertain.
use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr};

fn literal(value: ast::Expr<'_>) -> Option<i64> {
    if let ast::ExprKind::NumberLiteral(n) = value.classify()
        && let ast::Number::Int(i) = &n.value()
    {
        return i.as_i64();
    }
    None
}

struct Invocations<'a> {
    name: &'a str,
    omitted: usize,
    calls: HashSet<TextRange>,
}

impl<'a> Visitor<'a> for Invocations<'_> {
    fn visit_expr(&mut self, value: ast::Expr<'a>) {
        if let ast::ExprKind::Call(call) = value.classify()
            && let ast::ExprKind::Name(callee) = call.func().classify()
            && callee.id() == self.name
            && call.arguments().args().len() <= self.omitted
            && call.arguments().keywords().is_empty()
            && !calls::has_unpacking(call)
        {
            self.calls.insert(callee.range());
        }
        walk_expr(self, value.classify());
    }
}

/// In a single closed module, every reference to the function must be a
/// direct call omitting this parameter. Scan tokens for imports, captures
/// and any other bindings that the expression visitor cannot see.
fn fixed_default(checker: &Checker<'_>, f: ast::StmtFunctionDef<'_>, at: usize) -> Option<i64> {
    let params = &f.parameters();
    let value = literal(
        imre_ast::positional_or_keyword(*params)
            .get(at)?
            .default()?,
    )?;
    let graph = checker.graph;
    let unit = &graph.modules[checker.module];
    if checker.module != graph.entry
        || !unit.source.is_ascii()
        || !f.decorator_list().is_empty()
        || params.any_positional_only()
        || params.first_vararg().is_some()
        || params.last_kwarg().is_some()
        || graph
            .modules
            .iter()
            .filter(|m| m.is_program_source())
            .count()
            != 1
    {
        return None;
    }
    let mut uses = Invocations {
        name: f.name().as_str(),
        omitted: at,
        calls: HashSet::new(),
    };
    uses.visit_body(unit.parsed.syntax().body());
    if uses.calls.is_empty() {
        return None;
    }
    for token in graph.session.tokens(&unit.parsed).iter() {
        let range = token.range();
        let text = &unit.source[usize::from(range.start())..usize::from(range.end())];
        if (text == uses.name && range != f.name().range() && !uses.calls.contains(&range))
            || matches!(
                text,
                "globals"
                    | "locals"
                    | "exec"
                    | "eval"
                    | "getattr"
                    | "vars"
                    | "__dict__"
                    | "__defaults__"
            )
        {
            return None;
        }
    }
    Some(value)
}

struct Facts<'a, 'b> {
    checker: &'a Checker<'b>,
    function: ast::StmtFunctionDef<'a>,
    writes: HashMap<String, usize>,
    prefix: ast::Suite<'a>,
    budget: usize,
}

/// One unknown base and an exact integer offset. A base is never
/// reevaluated, even if its initializing expression is a call.
#[derive(PartialEq)]
struct Bound<'a>(Option<&'a str>, i64);

impl<'a> Facts<'a, '_> {
    fn bound(&mut self, expr: ast::Expr<'a>, before: usize) -> Option<Bound<'a>> {
        self.budget = self.budget.checked_sub(1)?;
        if let Some(n) = literal(expr) {
            return Some(Bound(None, n));
        }
        if let ast::ExprKind::BinOp(bin) = expr.classify() {
            let a = self.bound(bin.left(), before)?;
            let b = self.bound(bin.right(), before)?;
            return match bin.op() {
                ast::Operator::Add if a.0.is_none() || b.0.is_none() => {
                    Some(Bound(a.0.or(b.0), a.1.checked_add(b.1)?))
                }
                ast::Operator::Sub if b.0.is_none() => Some(Bound(a.0, a.1.checked_sub(b.1)?)),
                _ => None,
            };
        }
        let name = expr.as_name_expr()?.id();
        if self.checker.locals[*self.checker.names.get(name)?] != Type::Int {
            return None;
        }
        let writes = self.writes.get(name).copied().unwrap_or_default();
        if let Some(i) = self
            .function
            .parameters()
            .iter_positional_or_keyword()
            .position(|p| p.name().as_str() == name)
        {
            if writes != 0 {
                return None;
            }
            return Some(
                if let Some(k) = fixed_default(self.checker, self.function, i) {
                    Bound(None, k)
                } else {
                    Bound(Some(name), 0)
                },
            );
        }
        if writes != 1 {
            return None;
        }
        for (i, s) in self.prefix.slice(..before).iter().enumerate() {
            if let ast::StmtKind::Assign(assign) = s.classify()
                && let Some([ast::ExprKind::Name(target)]) = assign
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && target.id() == name
            {
                if matches!(
                    assign.value().classify(),
                    ast::ExprKind::BinOp(_)
                        | ast::ExprKind::NumberLiteral(_)
                        | ast::ExprKind::Name(_)
                ) {
                    return self.bound(assign.value(), i);
                }
                return Some(Bound(Some(name), 0));
            }
        }
        None
    }
}

pub(super) fn nonnegative(checker: &Checker<'_>, site: TextRange) -> Option<()> {
    let unit = &checker.graph.modules[checker.module];
    let ast::StmtKind::FunctionDef(function) = (unit
        .parsed
        .syntax()
        .body()
        .iter()
        .find(|s| s.range().contains_range(site))?)
    .classify() else {
        return None;
    };
    let pos = function
        .body()
        .iter()
        .position(|s| s.range().contains_range(site))?;
    let ast::StmtKind::For(loop_) = function.body().at(pos).classify() else {
        return None;
    };
    let ast::StmtKind::Assign(assign) = (loop_.body().first()?).classify() else {
        return None;
    };
    let ast::ExprKind::BinOp(power) = assign.value().classify() else {
        return None;
    };
    let ast::ExprKind::BinOp(difference) = power.right().classify() else {
        return None;
    };
    let index = loop_.target().as_name_expr()?.id();
    let iter = loop_.iter().as_call_expr()?;
    if loop_.is_async()
        || power.op() != ast::Operator::Pow
        || power.range() != site
        || difference.op() != ast::Operator::Sub
        || difference.right().as_name_expr()?.id() != index
        || !checker.unshadowed_builtin(iter.func(), "range")
        || !iter.arguments().keywords().is_empty()
        || calls::has_unpacking(iter)
    {
        return None;
    }
    let stop = match iter.arguments().args() {
        items if matches!(items.len(), 1 | 2) => items.last()?,
        items0
            if let Some([_, stop, step]) = items0.as_array()
                && literal(step)? > 0 =>
        {
            stop
        }
        _ => return None,
    };
    // Exclude closures, deletions and rebinding via import. Other writes,
    // including walruses in loop conditions, are counted across the body.
    for token in checker.graph.session.tokens(&unit.parsed).iter() {
        let range = token.range();
        if function.range().contains_range(range)
            && range.start() > function.name().range().end()
            && matches!(
                &unit.source[usize::from(range.start())..usize::from(range.end())],
                "def" | "class" | "lambda" | "import" | "global" | "nonlocal" | "del"
            )
        {
            return None;
        }
    }
    let mut writes = HashMap::new();
    if narrowing::visit_assignments(function.body(), &mut |name, _| {
        *writes.entry(name.to_owned()).or_insert(0) += 1
    }) {
        return None;
    }
    if writes.get(index) != Some(&1) {
        return None;
    }
    let mut facts = Facts {
        checker,
        function,
        writes,
        prefix: function.body().slice(..pos),
        budget: 32,
    };
    let end = facts.bound(difference.left(), pos)?;
    let until = facts.bound(stop, pos)?;
    // The loop reaches only indices strictly below its stop.
    (end.0 == until.0 && end.1 >= until.1.saturating_sub(1)).then_some(())
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn exclusive_upper_bounds_prove_whole_number_exponents() {
        let positive = include_str!("../../../../tests/fixtures/primitives/loop_powers.py");
        compile(positive, &CompileOptions::default()).unwrap();
        let source = "def f(n: int, pad = 1):\n    stop = n + 1\n    end = n + pad\n    for i in range(0, stop):\n        term = 2 ** (end - i)\n        print(term)\nf(5)\n";
        compile(source, &CompileOptions::default()).unwrap();
        for changed in [
            source.replace("n + 1", "n + 3"),
            source.replace("n + pad", "n - 1"),
            source.replace("range(0, stop)", "range(12, stop, -1)"),
            source.replace("    stop =", "    pad = -7\n    stop ="),
            source.replace("    end =", "    n -= 8\n    end ="),
            source.replace(
                "        print(term)",
                "        print(term)\n        end -= 10",
            ),
            source.replace("f(5)", "f(5, -2)"),
            source.replace("f(5)", "f(5, pad=-3)"),
            source.replace("f(5)", "other = f\nother(5, -3)"),
        ] {
            assert!(
                compile(&changed, &CompileOptions::default()).is_err(),
                "{changed}"
            );
        }
    }
}
