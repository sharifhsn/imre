//! Preserve presence separately from a forwarded option's default value.
//! Restrict observation to a fresh, unaliased **pack. The caller counts
//! every pack read in the original method, including uses after super.
use super::*;

pub(super) fn prefix(
    builder: &mut ast::Builder,
    body: ast::Suite<'_>,
    options: &mut Vec<Parameter>,
    pack: &str,
    reads: usize,
    inert: impl Fn(ast::Expr<'_>) -> bool,
) -> Option<Vec<syntax::StmtId>> {
    let mut visitor = Observations {
        options,
        pack,
        inert: &inert,
        seen: HashSet::new(),
        count: 0,
    };
    let prefix = body
        .iter()
        .map(|s| builder.rewrite_node(s, &mut visitor))
        .collect();
    // One read belongs to each replacement. A mutation, escape, dynamic
    // key, residual key, other scope or later read cancels the split.
    if visitor.count != reads {
        return None;
    }
    let seen = visitor.seen;
    let mut native = Vec::with_capacity(options.len() + seen.len());
    for option in options.drain(..) {
        let flag = seen.contains(&option.name).then(|| {
            ParameterKind::ForwardedPresence.parameter(
                &presence(&option.name),
                Type::Bool,
                Some(Expr::boolean(false)),
            )
        });
        native.push(option);
        native.extend(flag);
    }
    *options = native;
    Some(prefix)
}

struct Observations<'a> {
    options: &'a [Parameter],
    pack: &'a str,
    inert: &'a dyn Fn(ast::Expr<'_>) -> bool,
    seen: HashSet<String>,
    count: usize,
}

fn presence(key: &str) -> String {
    format!("@present:{key}")
}

impl Observations<'_> {
    fn reads_pack(&self, value: ast::Expr<'_>) -> bool {
        value
            .as_name_expr()
            .is_some_and(|name| name.id() == self.pack && name.ctx() == ast::ExprContext::Load)
    }
}

impl ast::Rewriter for Observations<'_> {
    fn replace_expr(
        &mut self,
        b: &mut ast::Builder,
        expr: ast::Expr<'_>,
    ) -> Option<syntax::ExprId> {
        let range = expr.range();
        let (key, fallback, negate) = match expr.classify() {
            ast::ExprKind::Call(call) => {
                let attr = call.func().as_attribute_expr()?;
                if !self.reads_pack(attr.value())
                    || attr.attr().as_str() != "get"
                    || !call.arguments().keywords().is_empty()
                {
                    return None;
                }
                let args = call.arguments().args();
                // Python evaluates the fallback even on a hit. Only a
                // non-raising immutable constant can be made conditional.
                if let Some([key]) = args.as_array() {
                    (key, Some(None), false)
                } else if let Some([key, fallback]) = args.as_array()
                    && (self.inert)(fallback)
                {
                    (key, Some(Some(fallback)), false)
                } else {
                    return None;
                }
            }
            ast::ExprKind::Compare(compare) => {
                let [key, dict] = compare.operands().as_array()?;
                if !self.reads_pack(dict) {
                    return None;
                }
                let [op] = compare.ops().as_array()?;
                let negate = match op {
                    ast::CmpOp::In => false,
                    ast::CmpOp::NotIn => true,
                    _ => return None,
                };
                (key, None, negate)
            }
            _ => return None,
        };
        let name = key.as_string_literal_expr()?.value().to_str();
        if !self.options.iter().any(|p| p.name == name) {
            return None;
        }
        self.seen.insert(name.into());
        self.count += 1;
        let test = syntax::load(b, range, &presence(name));
        Some(if let Some(fallback) = fallback {
            let body = syntax::load(b, range, name);
            let orelse = match fallback {
                Some(value) => b.copy_node(value),
                None => b.add(ast::build::ExprNoneLiteral { range }).into(),
            };
            b.add(ast::build::ExprIf {
                range,
                test,
                body,
                orelse,
            })
            .into()
        } else if negate {
            b.add(ast::build::ExprUnaryOp {
                range,
                op: ast::UnaryOp::Not,
                operand: test,
            })
            .into()
        } else {
            test
        })
    }
}
