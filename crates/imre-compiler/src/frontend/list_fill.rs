//! Infer the final element layout of a fully overwritten placeholder list.

use super::*;

impl Checker<'_> {
    /// A private [None] * n followed by an unconditional, increasing fill
    /// needs no nullable element layout. Reserve at the original repeat and
    /// append in order. An exception can leave only the initialized prefix
    /// to release. Restrict this to fresh function locals at outer depth so
    /// neither a handler nor a suspended closure can observe that prefix.
    pub(super) fn list_fill(
        &self,
        statement: &ast::Stmt,
        next: Option<&ast::Stmt>,
    ) -> Option<(TextRange, Expr)> {
        if self.module_scope
            || self.block_depth != 1
            || !self.local_functions.is_empty()
            || !self.named_generators.is_empty()
            || self.interactive_names
        {
            return None;
        }
        let ast::Stmt::Assign(init) = statement else {
            return None;
        };
        let [ast::Expr::Name(output)] = init.targets.as_slice() else {
            return None;
        };
        let ast::Expr::BinOp(repeat) = &*init.value else {
            return None;
        };
        if repeat.op != ast::Operator::Mult || self.names.contains_key(output.id.as_str()) {
            return None;
        }
        let (items, count) = match (&*repeat.left, &*repeat.right) {
            (ast::Expr::List(items), ast::Expr::Name(n))
            | (ast::Expr::Name(n), ast::Expr::List(items)) => (items, n),
            _ => return None,
        };
        let &size = self.names.get(count.id.as_str())?;
        if !matches!(items.elts.as_slice(), [ast::Expr::NoneLiteral(_)])
            || self.locals[size] != Type::Int
            || !self.assigned.contains(&size)
        {
            return None;
        }

        let ast::Stmt::For(fill) = next? else {
            return None;
        };
        let index = fill.target.as_name_expr()?;
        let range = fill.iter.as_call_expr()?;
        if fill.is_async
            || !fill.orelse.is_empty()
            || index.id == output.id
            || !self.unshadowed_builtin(&range.func, "range")
            || !range.arguments.keywords.is_empty()
            || !matches!(range.arguments.args.as_ref(), [ast::Expr::Name(stop)] if stop.id == count.id)
        {
            return None;
        }
        let [ast::Stmt::Assign(write)] = fill.body.as_slice() else {
            return None;
        };
        let [ast::Expr::Subscript(at)] = write.targets.as_slice() else {
            return None;
        };
        if at.value.as_name_expr()?.id != output.id || at.slice.as_name_expr()?.id != index.id {
            return None;
        }

        // A direct native constructor cannot see the private list through
        // its arguments. Validate the constructor normally when lowering
        // the assignment, including keywords and argument evaluation order.
        let call = write.value.as_call_expr()?;
        let class = self.class_reference(&call.func)?;
        let element = Type::Class(class);
        if self.types.is_value_struct(element) {
            return None;
        }
        let simple = |value: &ast::Expr| match value {
            ast::Expr::Name(n) => n.id != output.id,
            ast::Expr::NumberLiteral(_)
            | ast::Expr::BooleanLiteral(_)
            | ast::Expr::StringLiteral(_)
            | ast::Expr::NoneLiteral(_) => true,
            _ => false,
        };
        if !call.arguments.args.iter().all(simple)
            || !call
                .arguments
                .keywords
                .iter()
                .all(|kw| kw.arg.is_some() && simple(&kw.value))
        {
            return None;
        }
        let reserved = Expr {
            ty: self.types.list(element),
            kind: ExprKind::Builtin(Builtin::ListForFill, vec![self.local(size)]),
        };
        Some((at.range(), reserved))
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn typed_fill_requires_a_complete_unobservable_overwrite() {
        let source = include_str!("../../../../tests/fixtures/primitives/private_fill.py");
        let opts = CompileOptions::default();
        let llvm = compile(source, &opts).unwrap();
        assert_eq!(llvm.matches("call ptr @imre_seq_for_fill(").count(), 2);
        for unsafe_fill in [
            source.replace("range(count)", "range(count - 1)"),
            source.replace("cells[i] =", "cells[0] ="),
            source.replace("cells[i] =", "print(cells)\n        cells[i] ="),
        ] {
            if let Ok(llvm) = compile(&unsafe_fill, &opts) {
                assert!(!llvm.contains("call ptr @imre_seq_for_fill("));
            }
        }
    }
}
