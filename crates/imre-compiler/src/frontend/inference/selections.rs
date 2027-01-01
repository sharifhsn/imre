//! Layout hints for choosing an element and a score while iterating a
//! concrete list. No presence, alias or value facts come from this scan.
//! Each expression is evaluated and checked at its original source site.

use super::*;

fn operand<'a>(statement: ast::Stmt<'a>, name: &str) -> Option<ast::Expr<'a>> {
    let ast::StmtKind::Assign(a) = statement.classify() else {
        return None;
    };
    let [target] = a.targets().as_array()?;
    let writes = |e: ast::Expr<'_>| e.as_name_expr().is_some_and(|n| n.id() == name);
    if writes(target) {
        return Some(a.value());
    }
    let targets = &target.as_tuple_expr()?.elts();
    let values = &a.value().as_tuple_expr()?.elts();
    if targets.len() != values.len() {
        return None;
    }
    values.get(targets.iter().position(writes)?)
}

impl Checker<'_> {
    pub(in crate::frontend) fn selection_layout(
        &self,
        name: &str,
        initial: ast::Expr<'_>,
        later: ast::Suite<'_>,
    ) -> Option<Type> {
        if self.module_scope
            || !(initial.is_none_literal_expr()
                || matches!(initial.classify(), ast::ExprKind::NumberLiteral(n) if matches!(n.value(), ast::Number::Int(_)))
                || literals::signed_number(initial, |t| t == Type::Int).is_some())
        {
            return None;
        }
        // Look only past simple, independent accumulator initializations.
        let ast::StmtKind::For(loop_) = (later.iter().take(4).find(|stmt| {
            !matches!(stmt.classify(),
            ast::StmtKind::Assign(a) if matches!(a.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)]) if n.id() != name)
                && (a.value().is_none_literal_expr() || a.value().is_number_literal_expr()))
        })?).classify()
        else {
            return None;
        };
        let iter = &loop_.iter();
        let rows = if let Some(field) = iter.as_attribute_expr() {
            let Type::Class(owner) = self.known_storage(field.value())? else {
                return None;
            };
            let (slot, _) = self.declared_field(owner, field.attr().as_str())?;
            self.read_field_type(owner, slot).ok()?
        } else {
            self.known_storage(*iter)?
        };
        let item = self.types.element(rows)?;
        let Type::Class(class) = self.types.payload(item).unwrap_or(item) else {
            return None;
        };
        let local = loop_.target().as_name_expr()?.id();
        let direct = |e: ast::Expr<'_>| e.as_name_expr().is_some_and(|n| n.id() == local);
        for statement in loop_.body() {
            let ast::StmtKind::If(branch) = statement.classify() else {
                continue;
            };
            for rhs in branch.body().iter().filter_map(|s| operand(s, name)) {
                if initial.is_none_literal_expr() && direct(rhs) {
                    return Some(self.types.optional(Type::Class(class)));
                }
                if !initial.is_none_literal_expr()
                    && let Some(call) = rhs.as_call_expr()
                    && let Some(method) = call.func().as_attribute_expr()
                    && direct(method.value())
                    && let Some(sig) = self.classes.methods[class].get(method.attr().as_str())
                    && self.published_return(sig) == Type::Float
                {
                    return Some(self.types.int_or_float());
                }
            }
        }
        None
    }
}
