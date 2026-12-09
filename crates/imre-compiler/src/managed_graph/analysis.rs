//! Static analyses (can_fail, inline/mutation checks, small returns) and helpers.
use super::*;

pub(super) fn const_i64(expr: Option<&Expr>) -> Option<i64> {
    let expr = expr?.without_location();
    match &expr.kind {
        E::Int(n) => n.parse::<i64>().ok(),
        E::Unary(ast::UnaryOp::USub, inner) => {
            if let E::Int(n) = &inner.without_location().kind {
                n.parse::<i128>()
                    .ok()
                    .and_then(|v| v.checked_neg())
                    .and_then(|v| i64::try_from(v).ok())
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn slice_step_const(expr: &Expr) -> Option<i64> {
    if matches!(expr.without_location().kind, E::None) {
        Some(1)
    } else {
        const_i64(Some(expr))
    }
}

pub(super) fn expr_mutates_local(expr: &Expr) -> bool {
    match &expr.without_location().kind {
        E::Int(_) | E::Float(_) | E::Bool(_) | E::Str(_) | E::Bytes(_) | E::None | E::Local(_) => {
            false
        }
        E::Bind(..) | E::Scope { .. } => true,
        E::Present(x) | E::Absent(x) | E::Unwrap(x) | E::Unary(_, x) | E::Field(x, _) => {
            expr_mutates_local(x)
        }
        E::Binary(_, a, b) => expr_mutates_local(a) || expr_mutates_local(b),
        E::List(xs)
        | E::Tuple(xs)
        | E::Set { values: xs, .. }
        | E::Compare(xs, _)
        | E::Boolean(_, xs)
        | E::Builtin(_, xs) => xs.iter().any(expr_mutates_local),
        E::BooleanValue(_, left, right, predicate) => {
            predicate.is_some() || expr_mutates_local(left) || expr_mutates_local(right)
        }
        E::Dict(entries) => entries.iter().any(|entry| {
            entry.key.as_ref().is_some_and(expr_mutates_local) || expr_mutates_local(&entry.value)
        }),
        E::Conditional(c, a, b) => {
            expr_mutates_local(c) || expr_mutates_local(a) || expr_mutates_local(b)
        }
        E::Call(_, args) | E::Construct { args, .. } => {
            args.values.iter().any(expr_mutates_local)
        }
        E::Exception { message, .. } => message.as_deref().is_some_and(expr_mutates_local),
        _ => true,
    }
}

/// True only if lowering `expr` emits zero CIL roots, cannot mutate locals or
/// heap state, and cannot produce a Python `Failure`.
pub(super) fn is_inline_expr(expr: &Expr) -> bool {
    match &expr.without_location().kind {
        E::Int(_) | E::Bool(_) | E::Str(_) | E::Bytes(_) | E::None | E::Local(_) => true,
        E::Present(x) | E::Unwrap(x) => is_inline_expr(x),
        E::Field(obj, _) if !matches!(obj.ty, ir::Type::Tuple(_)) => is_inline_expr(obj),
        E::Unary(ast::UnaryOp::USub | ast::UnaryOp::Not | ast::UnaryOp::Invert | ast::UnaryOp::UAdd, x) => {
            is_inline_expr(x)
        }
        E::Binary(
            ir::Binary::Add
            | ir::Binary::Subtract
            | ir::Binary::BitAnd
            | ir::Binary::BitOr
            | ir::Binary::BitXor,
            a,
            b,
        ) => is_inline_expr(a) && is_inline_expr(b),
        E::Binary(ir::Binary::Multiply, a, b) => {
            a.ty == ir::Type::Int && b.ty == ir::Type::Int && is_inline_expr(a) && is_inline_expr(b)
        }
        E::Compare(args, ops) if ops.len() == 1 => args.iter().all(is_inline_expr),
        E::Builtin(b, args) => {
            args.iter().all(is_inline_expr)
                && (matches!(
                    b,
                    Builtin::ActiveException
                        | Builtin::GlobalGet(_)
                        | Builtin::UnionInject
                        | Builtin::UnionProject
                        | Builtin::ExceptionCause
                        | Builtin::ExceptionSuppressContext
                        | Builtin::Encode
                        | Builtin::Str
                        | Builtin::Bool
                        | Builtin::FormatField(_)
                        | Builtin::SysArgv
                        | Builtin::Text(ir::TextOperation::StartsWith | ir::TextOperation::Strip(_))
                        | Builtin::RStrip
                        | Builtin::StringIter
                        | Builtin::Split
                        | Builtin::SplitLines
                        | Builtin::Len
                        | Builtin::SequenceGetInBounds
                        | Builtin::ListGetBoundedInBounds { .. }
                        | Builtin::IntBounded { .. }
                        | Builtin::TryDigitSums(_)
                        | Builtin::ByteArrayNew
                        | Builtin::DictTryGet(_)
                        | Builtin::DictGetDefault
                        | Builtin::DictContains
                        | Builtin::SetContains
                ) || matches!(b, Builtin::IsInstance(kinds) if kinds.len() <= 1)
                    || (matches!(b, Builtin::FormatJoin) && args.len() <= 4))
        }
        _ => false,
    }
}


pub(super) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub(super) fn exception_name(k: u32) -> Result<&'static str> {
    imre_ast::exceptions::Kind::try_from_raw(k)
        .map(|v| v.name())
        .ok_or_else(|| format!("unknown exception category {k}"))
}

pub(super) fn integer_comparison_method(op: ast::CmpOp) -> Option<&'static str> {
    Some(match op {
        ast::CmpOp::Eq => "Eq",
        ast::CmpOp::NotEq => "Ne",
        ast::CmpOp::Lt => "Lt",
        ast::CmpOp::LtE => "Le",
        ast::CmpOp::Gt => "Gt",
        ast::CmpOp::GtE => "Ge",
        _ => return None,
    })
}

pub(super) fn ordered_comparison_method(op: ast::CmpOp) -> Option<&'static str> {
    Some(match op {
        ast::CmpOp::Lt => "Lt",
        ast::CmpOp::LtE => "Le",
        ast::CmpOp::Gt => "Gt",
        ast::CmpOp::GtE => "Ge",
        _ => return None,
    })
}



pub(super) fn analyze_can_fail(
    module: &ir::Module,
    functions: &[&ir::Function],
    ranges: &[crate::ranges::RangeFacts<'_>],
    local_types: &[Vec<Type>],
) -> Vec<bool> {
    let mut can_fail = vec![false; functions.len()];
    loop {
        let mut changed = false;
        for (i, &f) in functions.iter().enumerate() {
            if !can_fail[i]
                && suite_can_fail(&f.body, module, &ranges[i], &local_types[i], &can_fail)
            {
                can_fail[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    can_fail
}

fn suite_can_fail(
    ss: &[S],
    module: &ir::Module,
    ranges: &crate::ranges::RangeFacts<'_>,
    local_types: &[Type],
    can_fail: &[bool],
) -> bool {
    ss.iter()
        .any(|s| stmt_can_fail(s, module, ranges, local_types, can_fail))
}

fn stmt_can_fail(
    s: &S,
    module: &ir::Module,
    ranges: &crate::ranges::RangeFacts<'_>,
    local_types: &[Type],
    can_fail: &[bool],
) -> bool {
    match s {
        S::Position(..)
        | S::Clear(_)
        | S::Move(_, _)
        | S::Break(_)
        | S::Continue(_)
        | S::Exhaust => false,
        S::Assign(_, x) | S::Return(x) | S::Expr(x) => {
            expr_can_fail(x, module, ranges, local_types, can_fail)
        }
        S::Scope { body, .. } => suite_can_fail(body, module, ranges, local_types, can_fail),
        S::SetItem(_, table, key, value) => {
            !matches!(table.ty, ir::Type::Dict(_))
                || expr_can_fail(table, module, ranges, local_types, can_fail)
                || expr_can_fail(key, module, ranges, local_types, can_fail)
                || expr_can_fail(value, module, ranges, local_types, can_fail)
        }
        S::AugmentItem(..) => true,
        S::SetField(obj, _, value) => {
            expr_can_fail(obj, module, ranges, local_types, can_fail)
                || expr_can_fail(value, module, ranges, local_types, can_fail)
        }
        S::AugmentField(obj, f, op, rhs) => {
            let ir::Type::Class(class) = obj.ty else {
                return true;
            };
            let field_ty = module.class_fields[class][f.slot()];
            expr_can_fail(obj, module, ranges, local_types, can_fail)
                || expr_can_fail(rhs, module, ranges, local_types, can_fail)
                || binary_op_can_fail(*op, field_ty, rhs.ty, Some(rhs), ranges)
        }
        S::If(cond, yes, no) => {
            expr_can_fail(cond, module, ranges, local_types, can_fail)
                || suite_can_fail(yes, module, ranges, local_types, can_fail)
                || suite_can_fail(no, module, ranges, local_types, can_fail)
        }
        S::For {
            cursor,
            stop,
            step,
            args,
            body,
            orelse,
            ..
        } => {
            if args
                .iter()
                .any(|a| expr_can_fail(a, module, ranges, local_types, can_fail))
            {
                return true;
            }
            let explicit_step = args.len() == 3;
            let step_nonzero = if !explicit_step {
                true
            } else if let Some(range) = ranges.integer(&args[2]) {
                range.min > 0 || range.max < 0
            } else {
                const_i64(Some(&args[2])).is_some_and(|v| v != 0)
            };
            let native_i64 = ranges.range_cursor(s).is_some()
                && local_types[*cursor] == I64
                && local_types[*stop] == I64
                && local_types[*step] == I64;
            (!native_i64 && !step_nonzero)
                || suite_can_fail(body, module, ranges, local_types, can_fail)
                || suite_can_fail(orelse, module, ranges, local_types, can_fail)
        }
        S::IterNext { kind, .. } => matches!(kind, ir::IterNextKind::Generic),
        S::While(cond, body, otherwise) => {
            expr_can_fail(cond, module, ranges, local_types, can_fail)
                || suite_can_fail(body, module, ranges, local_types, can_fail)
                || suite_can_fail(otherwise, module, ranges, local_types, can_fail)
        }
        S::Raise(_) => true,
        S::Try {
            body,
            handlers,
            orelse,
            finalbody,
        } => {
            if !finalbody.is_empty() {
                return true;
            }
            let catches_all = handlers
                .iter()
                .any(|h| matches!(h.matcher, ir::ExceptionMatcher::Any));
            (!catches_all && suite_can_fail(body, module, ranges, local_types, can_fail))
                || handlers
                    .iter()
                    .any(|h| suite_can_fail(&h.body, module, ranges, local_types, can_fail))
                || suite_can_fail(orelse, module, ranges, local_types, can_fail)
        }
        _ => true,
    }
}

fn expr_can_fail(
    expr: &Expr,
    module: &ir::Module,
    ranges: &crate::ranges::RangeFacts<'_>,
    local_types: &[Type],
    can_fail: &[bool],
) -> bool {
    match &expr.without_location().kind {
        E::Local(_) | E::Int(_) | E::Str(_) | E::Bytes(_) | E::Bool(_) | E::None => false,
        E::Bind(_, rhs)
        | E::Present(rhs)
        | E::Unwrap(rhs)
        | E::Absent(rhs)
        | E::Unary(_, rhs) => expr_can_fail(rhs, module, ranges, local_types, can_fail),
        E::Binary(op, a, b) => {
            expr_can_fail(a, module, ranges, local_types, can_fail)
                || expr_can_fail(b, module, ranges, local_types, can_fail)
                || binary_op_can_fail(*op, a.ty, b.ty, Some(b), ranges)
        }
        E::Compare(args, _) | E::Boolean(_, args) | E::List(args) | E::Tuple(args) => args
            .iter()
            .any(|a| expr_can_fail(a, module, ranges, local_types, can_fail)),
        E::BooleanValue(_, left, right, predicate) => {
            expr_can_fail(left, module, ranges, local_types, can_fail)
                || expr_can_fail(right, module, ranges, local_types, can_fail)
                || predicate
                    .as_ref()
                    .is_some_and(|p| expr_can_fail(&p.condition, module, ranges, local_types, can_fail))
        }
        E::Conditional(c, a, b) => {
            expr_can_fail(c, module, ranges, local_types, can_fail)
                || expr_can_fail(a, module, ranges, local_types, can_fail)
                || expr_can_fail(b, module, ranges, local_types, can_fail)
        }
        E::Scope { body, value, .. } => {
            suite_can_fail(body, module, ranges, local_types, can_fail)
                || expr_can_fail(value, module, ranges, local_types, can_fail)
        }
        E::Call(index, args) | E::Construct { initializer: index, args } => {
            can_fail.get(*index).copied().unwrap_or(true)
                || args
                    .values
                    .iter()
                    .any(|a| expr_can_fail(a, module, ranges, local_types, can_fail))
        }
        E::Field(obj, _) => {
            matches!(obj.ty, ir::Type::Tuple(_))
                || expr_can_fail(obj, module, ranges, local_types, can_fail)
        }
        E::Dict(entries) => entries.iter().any(|entry| {
            entry
                .key
                .as_ref()
                .is_some_and(|k| expr_can_fail(k, module, ranges, local_types, can_fail))
                || expr_can_fail(&entry.value, module, ranges, local_types, can_fail)
        }),
        E::Set { values, .. } => values.iter().any(|item| {
            let target = item.spread_operand().unwrap_or(item);
            expr_can_fail(target, module, ranges, local_types, can_fail)
        }),
        E::Exception { message, .. } => message
            .as_deref()
            .is_some_and(|m| expr_can_fail(m, module, ranges, local_types, can_fail)),
        E::Builtin(b, args) => {
            builtin_can_fail(b, args)
                || args
                    .iter()
                    .any(|a| expr_can_fail(a, module, ranges, local_types, can_fail))
        }
        _ => true,
    }
}

fn binary_op_can_fail(
    op: ir::Binary,
    a_ty: ir::Type,
    b_ty: ir::Type,
    b_expr: Option<&Expr>,
    ranges: &crate::ranges::RangeFacts<'_>,
) -> bool {
    let integers = a_ty == ir::Type::Int && b_ty == ir::Type::Int;
    match op {
        ir::Binary::Add
        | ir::Binary::Subtract
        | ir::Binary::BitAnd
        | ir::Binary::BitOr
        | ir::Binary::BitXor => false,
        ir::Binary::Multiply => !integers,
        ir::Binary::FloorDivide | ir::Binary::Modulo => {
            if !integers {
                return true;
            }
            let b_nonzero = const_i64(b_expr).is_some_and(|c| c != 0)
                || b_expr
                    .and_then(|e| ranges.integer(e))
                    .is_some_and(|r| r.min > 0 || r.max < 0);
            !b_nonzero
        }
        _ => true,
    }
}

fn builtin_can_fail(b: &Builtin, args: &[Expr]) -> bool {
    match b {
        Builtin::ActiveException
        | Builtin::GlobalSet(_)
        | Builtin::GlobalGet(_)
        | Builtin::IsInstance(_)
        | Builtin::UnionInject
        | Builtin::UnionProject
        | Builtin::DictTryGet(_)
        | Builtin::DictGetDefault
        | Builtin::DictSetDefault
        | Builtin::DictCopy
        | Builtin::DictContains
        | Builtin::DictClear
        | Builtin::DictUpdate
        | Builtin::DictIter(_)
        | Builtin::SetAdd
        | Builtin::SetDiscard
        | Builtin::SetContains
        | Builtin::SetIter
        | Builtin::KeySet
        | Builtin::KeyUnion
        | Builtin::KeyIntersection
        | Builtin::KeyDifference
        | Builtin::BeginListAppends(_)
        | Builtin::FinishListAppends(_)
        | Builtin::RStrip
        | Builtin::ByteArrayNew
        | Builtin::ByteArrayReverse
        | Builtin::ListExtendBuffer
        | Builtin::ListExtendSnapshot
        | Builtin::ListExtendUnhinted
        | Builtin::ExceptionCause
        | Builtin::ExceptionSuppressContext
        | Builtin::Encode
        | Builtin::Append
        | Builtin::Str
        | Builtin::FormatField(_)
        | Builtin::Bool
        | Builtin::IsNone
        | Builtin::FormatJoin
        | Builtin::SysArgv
        | Builtin::Print
        | Builtin::Text(ir::TextOperation::StartsWith | ir::TextOperation::Strip(_))
        | Builtin::StringIter
        | Builtin::TextEnter
        | Builtin::Split
        | Builtin::SplitIntSource(_)
        | Builtin::SplitTextSource(_)
        | Builtin::SplitTextLen
        | Builtin::SplitLines
        | Builtin::Len
        | Builtin::SequenceGetInBounds
        | Builtin::ListGetBoundedInBounds { .. }
        | Builtin::IntBounded { .. }
        | Builtin::TryDigitSums(_) => false,
        Builtin::Slice | Builtin::ListSliceSum if args.len() == 4 => {
            slice_step_const(&args[3]).is_none_or(|s| s == 0)
        }
        Builtin::DictPop => args.len() != 3,
        _ => true,
    }
}

pub(super) fn returns_all_small(f: &ir::Function, ranges: &crate::ranges::RangeFacts<'_>) -> bool {
    let mut found_return = false;
    let mut all_small = true;
    crate::ir::walk_statements(&f.body, &mut |stmt| {
        if let S::Return(expr) = stmt {
            found_return = true;
            if ranges.integer(expr).is_none() {
                all_small = false;
            }
        }
    });
    found_return && all_small
}

pub(super) fn function_has_try(f: &ir::Function) -> bool {
    let mut found = false;
    crate::ir::walk_statements(&f.body, &mut |stmt| {
        if matches!(stmt, S::Try { .. }) {
            found = true;
        }
    });
    found
}
