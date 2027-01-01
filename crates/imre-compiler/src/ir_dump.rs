//! Compact diagnostic output for the native and managed IR pipelines.

use std::fmt::Write;

use crate::ir::{Binary, Builtin, Expr, ExprKind, Function, Module, Statement, Type, children};

fn ty(t: Type) -> String {
    format!("{t:?}")
}

fn op_name(op: Binary) -> String {
    let prefix = if matches!(op, Binary::Wrap64(_)) {
        "wrap64"
    } else {
        ""
    };
    format!("{prefix}{}", op.protocol())
}

// The compact printer is deliberately lossy. Use readable names for
// operations at the integer and container representation boundaries.
fn builtin(b: &Builtin) -> String {
    match b {
        Builtin::Random(op) => return format!("random.{op:?}"),
        Builtin::WordField(i) => return format!("word_field[{i}]"),
        Builtin::Len => "len",
        Builtin::Int(_) => "int",
        Builtin::IntBounded { .. } => "int_bounded",
        Builtin::ListGet(_) => "list_get",
        Builtin::ListGetI32(_) => "list_get_i32",
        Builtin::ListGetStable(_) => "list_get_stable",
        Builtin::ListGetBounded { .. } => "list_get_bounded",
        Builtin::ListGetBoundedInBounds { .. } => "list_get_bounded_in_bounds",
        Builtin::SequenceGetInBounds => "sequence_get_in_bounds",
        Builtin::SequenceTakeInBounds => "sequence_take_in_bounds",
        Builtin::ListReserveRange => "reserve_range",
        Builtin::ListForFill => "list_for_fill",
        Builtin::Append => "append",
        Builtin::SetAdd => "set_add",
        Builtin::SetContains => "set_contains",
        _ => return format!("B{:?}", std::mem::discriminant(b)),
    }
    .to_owned()
}

pub(crate) fn expr(e: &Expr) -> String {
    let mut out = String::new();
    match &e.kind {
        ExprKind::Int(v) => out.push_str(v),
        ExprKind::Str(v) => {
            let _ = write!(out, "{v:?}");
        }
        ExprKind::Local(s) => {
            let _ = write!(out, "%{s}");
        }
        ExprKind::Bind(s, v) => {
            let _ = write!(out, "(%{s} := {})", expr(v));
        }
        ExprKind::Scope { body, value, clear } => {
            let _ = write!(out, "scope{{ ");
            for s in body {
                let _ = write!(out, "{}; ", stmt_line(s));
            }
            let _ = write!(out, "=> {} clear{clear:?} }}", expr(value));
        }
        ExprKind::Tuple(xs) => {
            let _ = write!(out, "tuple({})", list(xs));
        }
        ExprKind::List(xs) => {
            let _ = write!(out, "list[{}]", list(xs));
        }
        ExprKind::Call(id, args) => {
            let _ = write!(out, "call f{id}({})", list(&args.values));
        }
        ExprKind::Construct { initializer, args } => {
            let _ = write!(out, "new i{initializer}({})", list(&args.values));
        }
        ExprKind::Field(r, i) => {
            let _ = write!(out, "{}.{i}", expr(r));
        }
        ExprKind::Builtin(b, args) => {
            let _ = write!(out, "{}({})", builtin(b), list(args));
        }
        ExprKind::Binary(op, a, b, _) => {
            let _ = write!(out, "({} {} {})", expr(a), op_name(*op), expr(b));
        }
        other => {
            let name = match other {
                ExprKind::Compare(..) => "cmp",
                ExprKind::Boolean(..) => "bool",
                ExprKind::BooleanValue(..) => "boolv",
                ExprKind::Conditional(..) => "cond",
                ExprKind::Unary(..) => "un",
                ExprKind::Invoke { .. } => "invoke",
                ExprKind::Callable { .. } => "callable",
                ExprKind::Dict(..) => "dict",
                ExprKind::Set { .. } => "set",
                ExprKind::Present(..) => "present",
                ExprKind::Absent(..) => "absent",
                ExprKind::Unwrap(..) => "unwrap",
                ExprKind::Exception { .. } => "exc",
                _ => "lit",
            };
            let mut parts = Vec::new();
            children(e, |c| parts.push(expr(c)));
            let _ = write!(out, "{name}({})", parts.join(", "));
        }
    }
    out
}

fn list(xs: &[Expr]) -> String {
    xs.iter().map(expr).collect::<Vec<_>>().join(", ")
}

fn stmt_line(s: &Statement) -> String {
    let mut out = String::new();
    stmt(s, 0, &mut out);
    out.trim().replace('\n', " ")
}

fn block(body: &[Statement], depth: usize, out: &mut String) {
    for s in body {
        stmt(s, depth, out);
    }
}

fn stmt(s: &Statement, d: usize, out: &mut String) {
    let pad = "  ".repeat(d);
    match s {
        Statement::UnpackSplitInts {
            input,
            length,
            items,
            ..
        } => {
            let _ = writeln!(
                out,
                "{pad}%{length}, {items:?} = unpack_split_ints {}",
                expr(input)
            );
        }
        Statement::Assign(slot, v) => {
            let _ = writeln!(out, "{pad}%{slot} = {}", expr(v));
        }
        Statement::Move(a, b) => {
            let _ = writeln!(out, "{pad}move %{a} <- %{b}");
        }
        Statement::Clear(a) => {
            let _ = writeln!(out, "{pad}clear %{a}");
        }
        Statement::Scope { body, clear } => {
            let _ = writeln!(out, "{pad}scope clear{clear:?}:");
            block(body, d + 1, out);
        }
        Statement::SetItem(_, a, b, c) => {
            let _ = writeln!(out, "{pad}{}[{}] = {}", expr(a), expr(b), expr(c));
        }
        Statement::AugmentItem(a, b, op, c) => {
            let _ = writeln!(
                out,
                "{pad}{}[{}] {}= {}",
                expr(a),
                expr(b),
                op_name(*op),
                expr(c)
            );
        }
        Statement::SetField(a, f, b) => {
            let _ = writeln!(out, "{pad}{}.{} = {}", expr(a), *f, expr(b));
        }
        Statement::AugmentField(a, f, op, b) => {
            let _ = writeln!(out, "{pad}{}.{} {}= {}", expr(a), *f, op_name(*op), expr(b));
        }
        Statement::Expr(v) => {
            let _ = writeln!(out, "{pad}{}", expr(v));
        }
        Statement::Return(v) => {
            let _ = writeln!(out, "{pad}return {}", expr(v));
        }
        Statement::If(c, y, n) => {
            let _ = writeln!(out, "{pad}if {}:", expr(c));
            block(y, d + 1, out);
            let _ = writeln!(out, "{pad}else:");
            block(n, d + 1, out);
        }
        Statement::While(c, b, e) => {
            let _ = writeln!(out, "{pad}while {}:", expr(c));
            block(b, d + 1, out);
            let _ = writeln!(out, "{pad}while-else:");
            block(e, d + 1, out);
        }
        Statement::For {
            target,
            cursor,
            args,
            body,
            orelse,
            ..
        } => {
            let _ = writeln!(
                out,
                "{pad}for %{target} (cursor %{cursor}) in range({}):",
                list(args)
            );
            block(body, d + 1, out);
            let _ = writeln!(out, "{pad}for-else:");
            block(orelse, d + 1, out);
        }
        Statement::IterNext {
            kind,
            iterator,
            key,
            value,
            ready,
        } => {
            let k = match kind {
                crate::ir::IterNextKind::Generic => "generic",
                _ => "other",
            };
            let _ = writeln!(
                out,
                "{pad}iternext[{k}] %{iterator} -> %{key} %{value:?} ready %{ready}"
            );
        }
        Statement::Break => {
            let _ = writeln!(out, "{pad}break");
        }
        Statement::Continue => {
            let _ = writeln!(out, "{pad}continue");
        }
        Statement::Exhaust => {
            let _ = writeln!(out, "{pad}exhaust");
        }
        Statement::Try {
            body,
            handlers,
            orelse,
            finalbody,
        } => {
            let _ = writeln!(out, "{pad}try:");
            block(body, d + 1, out);
            for h in handlers {
                let _ = writeln!(out, "{pad}except as {:?}:", h.name);
                block(&h.body, d + 1, out);
            }
            let _ = writeln!(out, "{pad}try-else:");
            block(orelse, d + 1, out);
            let _ = writeln!(out, "{pad}finally:");
            block(finalbody, d + 1, out);
        }
        Statement::Raise(_) => {
            let _ = writeln!(out, "{pad}raise");
        }
    }
}

pub(crate) fn function(id: &str, f: &Function) -> String {
    let mut out = String::new();
    let locals = f
        .locals
        .iter()
        .enumerate()
        .map(|(i, t)| format!("%{i}:{}", ty(*t)))
        .collect::<Vec<_>>()
        .join(" ");
    let _ = writeln!(
        out,
        "fn {id} params{:?} -> {}\n  locals {locals}",
        f.params,
        ty(f.returns)
    );
    block(&f.body, 1, &mut out);
    out
}

pub(crate) fn module(m: &Module, stage: &str) {
    let mut out = format!("==== IR {stage} ====\n");
    for (i, f) in m.functions.iter().enumerate() {
        out.push_str(&function(&format!("f{i}"), f));
    }
    out.push_str(&function("entry", &m.entry));
    eprintln!("{out}");
}
