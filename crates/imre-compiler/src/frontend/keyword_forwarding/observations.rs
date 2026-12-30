//! Preserve presence separately from a forwarded option's default value.
//! Restrict observation to a fresh, unaliased **pack. The caller counts
//! every pack read in the original method, including uses after super.
use super::*;
use ruff_python_ast::visitor::transformer::{self, Transformer};
use std::cell::{Cell, RefCell};

pub(super) fn prefix(
    body: &[ast::Stmt],
    options: &mut Vec<Parameter>,
    pack: &str,
    reads: usize,
    inert: impl Fn(&ast::Expr) -> bool,
) -> Option<Vec<ast::Stmt>> {
    let visitor = Observations {
        options,
        pack,
        inert: &inert,
        seen: RefCell::default(),
        count: Cell::new(0),
    };
    let mut prefix = body.to_vec();
    for stmt in &mut prefix {
        visitor.visit_stmt(stmt);
    }
    // One read belongs to each replacement. A mutation, escape, dynamic
    // key, residual key, other scope or later read cancels the split.
    if visitor.count.get() != reads {
        return None;
    }
    let seen = visitor.seen.into_inner();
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
    inert: &'a dyn Fn(&ast::Expr) -> bool,
    seen: RefCell<HashSet<String>>,
    count: Cell<usize>,
}

fn presence(key: &str) -> String {
    format!("@present:{key}")
}

fn load(name: &str, range: TextRange) -> ast::Expr {
    ast::Expr::Name(ast::ExprName {
        range,
        node_index: ast::AtomicNodeIndex::NONE,
        id: name.into(),
        ctx: ast::ExprContext::Load,
    })
}

impl Observations<'_> {
    fn reads_pack(&self, value: &ast::Expr) -> bool {
        value
            .as_name_expr()
            .is_some_and(|name| name.id.as_str() == self.pack && name.ctx == ast::ExprContext::Load)
    }

    fn replace(&self, expr: &ast::Expr) -> Option<ast::Expr> {
        let range = expr.range();
        let node_index = ast::AtomicNodeIndex::NONE;
        let (key, fallback, negate) = match expr {
            ast::Expr::Call(call) => {
                let attr = call.func.as_attribute_expr()?;
                if !self.reads_pack(&attr.value)
                    || attr.attr.as_str() != "get"
                    || !call.arguments.keywords.is_empty()
                {
                    return None;
                }
                let (key, fallback) = match call.arguments.args.as_ref() {
                    [key] => (
                        key,
                        ast::Expr::NoneLiteral(ast::ExprNoneLiteral {
                            range,
                            node_index: ast::AtomicNodeIndex::NONE,
                        }),
                    ),
                    // Python evaluates the fallback even on a hit. Only a
                    // non-raising immutable constant can be made conditional.
                    [key, fallback] if (self.inert)(fallback) => (key, fallback.clone()),
                    _ => return None,
                };
                (key, Some(fallback), false)
            }
            ast::Expr::Compare(compare) => {
                let [key, dict] = compare.operands.as_ref() else {
                    return None;
                };
                if !self.reads_pack(dict) {
                    return None;
                }
                let negate = match compare.ops.as_ref() {
                    [ast::CmpOp::In] => false,
                    [ast::CmpOp::NotIn] => true,
                    _ => return None,
                };
                (key, None, negate)
            }
            _ => return None,
        };
        let name = key.as_string_literal_expr()?.value.to_str();
        if !self.options.iter().any(|p| p.name == name) {
            return None;
        }
        self.seen.borrow_mut().insert(name.into());
        self.count.set(self.count.get() + 1);
        let test = load(&presence(name), range);
        Some(if let Some(fallback) = fallback {
            ast::Expr::If(ast::ExprIf {
                node_index,
                range,
                test: Box::new(test),
                body: Box::new(load(name, range)),
                orelse: Box::new(fallback),
            })
        } else if negate {
            ast::Expr::UnaryOp(ast::ExprUnaryOp {
                node_index,
                range,
                op: ast::UnaryOp::Not,
                operand: Box::new(test),
            })
        } else {
            test
        })
    }
}

impl Transformer for Observations<'_> {
    fn visit_expr(&self, expr: &mut ast::Expr) {
        if let Some(replacement) = self.replace(expr) {
            *expr = replacement;
        } else {
            transformer::walk_expr(self, expr);
        }
    }
}
