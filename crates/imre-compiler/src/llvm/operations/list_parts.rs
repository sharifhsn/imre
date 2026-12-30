//! Collapse a concatenation of local lists, contiguous slices and displays
//! when delaying the shallow copies cannot observe a later mutation.

mod filter;
mod predicate;
pub(in crate::llvm) use filter::filtered_lists;

use super::{Binary, Builtin, Emitter, Expr, ExprKind, Operand, Type, Value};
use crate::ir::omitted;
use crate::llvm::representation_kind;

// Bound scratch storage in the entry block, including inside recursive calls.
const MAX_PARTS: usize = 16;

enum Part<'a> {
    List(&'a Expr),
    Slice(&'a Expr, &'a Expr, &'a Expr),
    Item(&'a Expr),
}

/// Restrict all delayed reads to expressions without a call, binding, or
/// arbitrary conversion. A later callback can mutate a previously sliced
/// list, even through a different local. Non-unit steps stay checked too.
fn stable(value: &Expr) -> bool {
    match &value.kind {
        ExprKind::Local(_)
        | ExprKind::Int(_)
        | ExprKind::Bool(_)
        | ExprKind::Float(_)
        | ExprKind::Bytes(_) => true,
        ExprKind::Present(n) if n.ty == Type::Int => stable(n),
        ExprKind::Absent(_) => omitted(value),
        ExprKind::Binary(Binary::Add | Binary::Subtract, a, b, ..)
            if value.ty == Type::Int && a.ty == Type::Int && b.ty == Type::Int =>
        {
            stable(a) && stable(b)
        }
        ExprKind::Binary(Binary::Add, a, b, ..) if value.ty == Type::ListInt => {
            stable(a) && stable(b)
        }
        ExprKind::List(items) if value.ty == Type::ListInt => items.iter().all(stable),
        _ => value.tagged_integer_literal().is_some(),
    }
}

fn collect<'a>(expr: &'a Expr, element: Type, parts: &mut Vec<Part<'a>>) -> bool {
    if parts.len() >= MAX_PARTS {
        return false;
    }
    match &expr.kind {
        ExprKind::Binary(Binary::Add, a, b, ..) if a.ty == expr.ty && b.ty == expr.ty => {
            return collect(a, element, parts) && collect(b, element, parts);
        }
        ExprKind::List(items) if items.len() <= MAX_PARTS - parts.len() => {
            for item in items {
                if item.ty != element || !stable(item) {
                    return false;
                }
                parts.push(Part::Item(item));
            }
        }
        ExprKind::Local(_) => parts.push(Part::List(expr)),
        ExprKind::Builtin(Builtin::Slice, args) => match args.as_slice() {
            [list] if stable(list) => parts.push(Part::List(list)),
            [list, first, stop, step]
                if (omitted(step)
                    || matches!(&step.kind, ExprKind::Present(n) if n.tagged_integer_literal() == Some(1)))
                    && stable(list)
                    && stable(first)
                    && stable(stop) =>
            {
                parts.push(Part::Slice(list, first, stop));
            }
            _ => return false,
        },
        _ => return false,
    }
    true
}

impl Emitter<'_, '_> {
    pub(super) fn join_list_parts(&mut self, expr: &Expr) -> Option<Value> {
        let element = self.module.types.element(expr.ty)?;
        if !matches!(
            element,
            Type::Int | Type::Bool | Type::Float | Type::Bytes | Type::ListInt
        ) {
            return None;
        }
        let mut parts = Vec::new();
        if !collect(expr, element, &mut parts) || parts.is_empty() {
            return None;
        }
        let count = parts.len();
        let scratch = self.entry_alloca(format!("[{count} x {{ ptr, i64, i64 }}]"));
        let mut roots = Vec::new();
        for (offset, part) in parts.into_iter().enumerate() {
            let (list, first, stop) = match part {
                Part::Item(item) => ("null".into(), self.part_word(item, &mut roots), "0".into()),
                Part::List(list) | Part::Slice(list, ..) => {
                    let input = self.operand(list);
                    let ptr = input.value.operand.clone();
                    roots.push(input);
                    match part {
                        Part::Slice(_, first, stop) => (
                            ptr,
                            self.part_word(first, &mut roots),
                            self.part_word(stop, &mut roots),
                        ),
                        _ => (ptr, "0".into(), "0".into()),
                    }
                }
            };
            for (field, ty, value) in [(0, "ptr", list), (1, "i64", first), (2, "i64", stop)] {
                let address = self.instruction(format!(
                    "getelementptr inbounds {{ ptr, i64, i64 }}, ptr {scratch}, i64 {offset}, i32 {field}"
                ));
                self.line(format!("store {ty} {value}, ptr {address}"));
            }
        }
        let call = if expr.ty == Type::ListInt {
            format!("call ptr @imre_list_parts(ptr {scratch}, i64 {count})")
        } else {
            let kind = representation_kind(element, &self.module.types);
            format!("call ptr @imre_seq_parts(ptr {scratch}, i64 {count}, i32 {kind})")
        };
        let result = Value {
            ty: expr.ty,
            operand: self.checked_pointer(call),
            small_integer: false,
        };
        let result = self.owned(result);
        for root in &roots {
            self.release_operand(root);
        }
        Some(result)
    }

    fn part_word(&mut self, expr: &Expr, roots: &mut Vec<Operand>) -> String {
        if omitted(expr) {
            return "0".into();
        }
        let value = self.operand(expr);
        let word = self.word(&value.value);
        roots.push(value);
        word
    }
}
