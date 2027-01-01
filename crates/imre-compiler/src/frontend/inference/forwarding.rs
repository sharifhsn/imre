//! Break a cycle between a first-class function and its caller. While
//! discovering layouts, an unresolved function reference can wait for
//! the other positional operands. Only the regular binder emits calls.
use super::*;

impl Inference {
    /// Limit deferral to loads of fixed definitions. An arbitrary callable
    /// expression could raise or change the value of a following operand.
    pub(super) fn can_defer(
        &self,
        checker: &Checker<'_>,
        call: ast::ExprCall<'_>,
        signature: &Signature,
        node: ast::Expr<'_>,
        target: usize,
    ) -> bool {
        node.is_name_expr()
            && call.arguments().keywords().is_empty()
            && !calls::has_unpacking(call)
            && call.arguments().args().len() == signature.params.len()
            && signature.params.iter().all(|p| p.kind.accepts_positional())
            && matches!(checker.resolve(node), Some(Binding::Definition(def))
                if checker.functions.get(&def).is_some_and(|s| s.id == target && !s.asynchronous))
    }

    /// Project known parameter layouts through a direct callback invocation.
    /// A single comprehension contributes one local element binding. Calls
    /// that compute an argument, multiple binders and shadowing stay pending.
    /// The ordinary function check still validates each argument and result.
    pub(super) fn forwarded_inputs(
        &self,
        checker: &Checker<'_>,
        binding: Option<Binding>,
        signature: &Signature,
        callback: usize,
        target: usize,
    ) -> Option<()> {
        let Binding::Definition(def) = binding? else {
            return None;
        };
        if checker.functions.get(&def)?.id != signature.id || signature.asynchronous {
            return None;
        }
        let definition = checker.graph.modules[def.module]
            .parsed
            .suite()
            .at(def.statement)
            .as_function_def_stmt()?;
        let Some([ast::StmtKind::Return(ret)]) = checker
            .function_statements(definition)
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let parameter = |name: &str| signature.params.iter().position(|p| p.name == name);
        let known = |name: &str| {
            self.parameter(signature.id, parameter(name)?)
                .filter(|&ty| ty != Type::Unrepresented)
        };
        let (call, element) = match (ret.value()?).classify() {
            ast::ExprKind::Call(call) => (call, None),
            ast::ExprKind::ListComp(comp) => {
                let [clause] = comp.generators().as_array()?;
                let name = clause.target().as_name_expr()?.id();
                if clause.is_async() || !clause.ifs().is_empty() || parameter(name).is_some() {
                    return None;
                }
                let ty = match clause.iter().classify() {
                    ast::ExprKind::Name(n) => checker.types.element(known(n.id())?)?,
                    ast::ExprKind::Call(c)
                        if c.func().as_name_expr()?.id() == "range"
                            && parameter("range").is_none()
                            && checker.graph.resolve(def.module, c.func()).is_none() =>
                    {
                        Type::Int
                    }
                    _ => return None,
                };
                (comp.elt().as_call_expr()?, Some((name, ty)))
            }
            _ => return None,
        };
        if parameter(call.func().as_name_expr()?.id())? != callback
            || !call.arguments().keywords().is_empty()
            || calls::has_unpacking(call)
            || self.pending.borrow()[target].params.len() != call.arguments().args().len()
        {
            return None;
        }
        let layout = |arg: ast::Expr<'_>| {
            let name = arg.as_name_expr()?.id();
            match element {
                Some((local, ty)) if name == local => Some(ty),
                _ => known(name),
            }
        };
        let inputs = call
            .arguments()
            .args()
            .iter()
            .map(|arg| {
                if let ast::ExprKind::Tuple(tuple) = arg.classify() {
                    let fields = tuple
                        .elts()
                        .iter()
                        .map(layout)
                        .collect::<Option<Vec<_>>>()?;
                    Some(checker.types.tuple(fields))
                } else {
                    layout(arg)
                }
            })
            .collect::<Option<Vec<_>>>()?;
        for (index, ty) in inputs.into_iter().enumerate() {
            self.learn_parameter(target, index, ty);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn infer_higher_order_inputs_from_checked_sibling_operands() {
        crate::check(include_str!(
            "../../../../../tests/fixtures/primitives/forwarded_inputs.py"
        ))
        .unwrap();
        for source in [
            "def apply(f, x):\n    return f(x)\ndef twice(n):\n    return n + n\nprint(apply(twice, 3))\n",
            "def each(op, xs):\n    return [op(x) for x in xs]\ndef inc(x):\n    return x + 1\nprint(each(inc, [4, 8]))\n",
            "def visit(op, xs):\n    return [op((k, xs)) for k in range(len(xs))]\ndef get(p):\n    i, data = p\n    return data[i]\ndef neg(p):\n    i, data = p\n    return -data[i]\nprint(visit(neg, visit(get, [1.0, 3.0])))\n",
        ] {
            crate::check(source).unwrap();
        }
    }

    #[test]
    fn forwarding_still_checks_explicit_contracts() {
        let source = "def apply(f, x):\n    return f(x)\ndef twice(n: str):\n    return n + n\nprint(apply(twice, 3))\n";
        assert!(crate::check(source).is_err());
    }
}
