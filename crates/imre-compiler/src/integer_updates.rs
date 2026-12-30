//! Expose checked integer updates and forward private scalar intermediates.

use crate::ir::{self, Binary, Builtin, Expr, ExprKind, ItemOrder, Module, Statement, Type};

fn inert_int(expr: &Expr) -> bool {
    expr.ty == Type::Int
        && (matches!(expr.kind, ExprKind::Local(_)) || expr.tagged_integer_literal().is_some())
}

/// Shared by scalar and batched dictionary updates. Bare locals are definitely
/// bound. An inert delta can precede an addition without changing the lookup.
pub(crate) fn dictionary_operands<'a>(
    table: &Expr,
    key: &Expr,
    value: &'a Expr,
) -> Option<(Binary, &'a Expr, &'a Expr)> {
    let ExprKind::Binary(op @ (Binary::Add | Binary::Subtract), left, right, ..) = &value.kind
    else {
        return None;
    };
    let (lookup, delta) = if *op == Binary::Add && inert_int(left) {
        (right, left)
    } else {
        (left, right)
    };
    let ExprKind::Builtin(Builtin::DictGetDefault, args) = &lookup.kind else {
        return None;
    };
    let [receiver, index, default] = args.as_slice() else {
        return None;
    };
    let same = |a: &Expr, b: &Expr| {
        a.ty == b.ty
            && matches!((&a.kind, &b.kind), (ExprKind::Local(i), ExprKind::Local(j)) if i == j)
    };
    (same(receiver, table) && same(index, key) && inert_int(default) && inert_int(delta))
        .then_some((*op, default, delta))
}

/// Every read of an elided string must belong to an update immediately
/// following its definition. Range specialization can duplicate the pair
/// into both branches, with the same visible local in each. Read/write
/// counts alone can't distinguish this from an unrelated use after a loop.
pub(crate) fn private_update_keys(
    function: &ir::Function,
    reads: &[usize],
    mut writes: Vec<usize>,
) -> Vec<bool> {
    let mut eligible: Vec<_> = function
        .locals
        .iter()
        .enumerate()
        .map(|(slot, &ty)| ty == Type::Str && writes[slot] != 0 && reads[slot] == 2 * writes[slot])
        .collect();
    if !eligible.iter().any(|&v| v) {
        return eligible;
    }
    fn visit(body: &[Statement], eligible: &[bool], remaining: &mut [usize]) {
        for pair in body.windows(2) {
            if let [
                Statement::Assign(slot, _),
                Statement::SetItem(ItemOrder::Assignment, table, key, value),
            ] = pair
                && eligible[*slot]
                && matches!(key.kind, ExprKind::Local(index) if index == *slot)
                && dictionary_operands(table, key, value).is_some()
            {
                remaining[*slot] -= 1;
            }
        }
        for statement in body {
            statement.suites(|suite| visit(suite, eligible, remaining));
        }
    }
    visit(&function.body, &eligible, &mut writes);
    for (ok, remaining) in eligible.iter_mut().zip(writes) {
        *ok &= remaining == 0;
    }
    eligible
}

pub(crate) fn specialize(module: &mut Module) {
    if !module.source_frames.is_empty() {
        return;
    }
    for f in module.functions.iter_mut().chain([&mut module.entry]) {
        if f.locals
            .iter()
            .any(|ty| matches!(ty, Type::Int | Type::ListInt))
        {
            let private = f.single_use_locals();
            forward(&mut f.body, &private);
        }
    }
}

fn forward(body: &mut Vec<Statement>, private: &[bool]) {
    for stmt in body.iter_mut() {
        // Normalize before selecting a single update, fixed view or repeated
        // scatter. Both spellings must be allocation-free literals. A computed
        // RHS could raise or change the list after the initial bounds check.
        if let Statement::AugmentItem(list, _, op, rhs) = stmt
            && list.ty == Type::ListInt
            && *op == Binary::Subtract
            && rhs.ty == Type::Int
            && let Some(value) = rhs.tagged_integer_literal()
            && let Some(delta) = ir::tagged_integer(-value)
        {
            *op = Binary::Add;
            *rhs = Expr::integer(delta);
        }
        ir::statement_children_mut(stmt, |child| {
            if let ir::ChildMut::Suite(suite) = child {
                forward(suite, private);
            }
        });
    }
    // Walk backwards from an update to absorb adjacent private definitions.
    body.reverse();
    body.dedup_by(|prev, next| {
        let Statement::Assign(slot, value) = prev else {
            return false;
        };
        if !private[*slot] || value.ty != Type::Int {
            return false;
        }
        let rhs = match next {
            Statement::SetItem(ItemOrder::Assignment, table, _, rhs)
                if matches!(table.ty, Type::Dict(_)) =>
            {
                rhs
            }
            Statement::Assign(_, rhs)
                if matches!(
                    rhs.kind,
                    ExprKind::Binary(Binary::BitAnd | Binary::Modulo, ..)
                ) =>
            {
                rhs
            }
            _ => return false,
        };
        forward_first(rhs, *slot, value)
    });
    body.reverse();
}

/// Keep the producer first. Only cross eager integer operations, commuting
/// operands when necessary. Limit nesting even on long chains of assignments.
fn forward_first(mut rhs: &mut Expr, slot: usize, value: &mut Expr) -> bool {
    for _ in 0..16 {
        if rhs.ty != Type::Int {
            break;
        }
        if matches!(rhs.kind, ExprKind::Local(i) if i == slot) {
            std::mem::swap(rhs, value);
            return true;
        }
        let ExprKind::Binary(op, left, right, ..) = &mut rhs.kind else {
            break;
        };
        match op {
            Binary::Add | Binary::Multiply | Binary::BitAnd | Binary::BitOr | Binary::BitXor => {
                if inert_int(left) && matches!(right.kind, ExprKind::Local(i) if i == slot) {
                    std::mem::swap(left, right);
                    std::mem::swap(left.as_mut(), value);
                    return true;
                }
            }
            Binary::Subtract | Binary::LeftShift | Binary::Modulo => {}
            _ => break,
        }
        if !inert_int(right) {
            break;
        }
        rhs = left;
    }
    false
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn intermediate_products_batch_only_when_unobservable() {
        let src = r#"
def mix(x: int, n: int) -> int:
    for i in range(n):
        factor = x * 4 + 1
        product = x * factor + i
        x = (product ^ 7) & 281474976710655
    return x
"#;
        let batches = |source: &str| {
            compile(source, &CompileOptions::default())
                .unwrap()
                .contains("%masked_state")
        };
        assert!(batches(src));
        assert!(!batches(&src.replace(
            "    return x",
            "        print(product)\n    return x"
        )));
        assert!(!batches(&src.replace("product ^ 7", "product >> 7")));
        assert!(!batches(&src.replace("x * factor", "x - factor")));
    }

    #[test]
    fn forward_only_private_integer_values() {
        for (body, combined) in [
            ("d[k] = n + d.get(k, 0)", true),
            (
                "v = d.get(k, 0)\n    w = v\n    count = n + w\n    d[k] = count",
                true,
            ),
            ("v = d.get(k, n)\n    d[k] = v - n", true),
            ("v = d.get(k, n)\n    d[k] = n - v", false),
            ("v = d.get(k, n)\n    d[k] = v + 1\n    print(v)", false),
            ("v = d.get(k, n)\n    d[k] = d.pop(k) + v", false),
            ("v = d.get(k, n)\n    d[k] = v + d.pop(k)", false),
            (
                "v = 0\n    try:\n        v = d.get(k, n)\n        d[k] = v + 1\n    finally:\n        print(v)",
                false,
            ),
        ] {
            let source =
                format!("def update(d: dict[str, int], k: str, n: int) -> None:\n    {body}\n");
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call void @imre_dict_accumulate_default("),
                combined,
                "{body}"
            );
        }
    }

    #[test]
    fn private_lookup_keeps_batched_word_counting_available() {
        let source = "def count(words: list[str], d: dict[str, int], n: int) -> None:\n    for k in words:\n        v = d.get(k, 0)\n        d[k] = n + v\n";
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = compile(source, &options).unwrap();
            assert_eq!(
                llvm.contains("call i64 @imre_dict_count_strings("),
                !plain_native
            );
        }
    }
}
