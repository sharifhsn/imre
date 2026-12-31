//! Elide unobserved split lists when their only consumers parse fixed fields.

use crate::ir::{
    Builtin, ChildMut, Expr, ExprKind, FixedOrigin, Module, SplitFieldOrigins, Statement, Type,
    statement_children_mut, walk_expressions, walk_expressions_mut,
};

mod disjoint;
mod edit;
mod output;
mod text;
pub(crate) use text::no_identity_observers;

/// Keep the exact input string in a private local and parse each projection at
/// its original use. A skipped or reordered read must still see the right error.
pub(crate) fn specialize(module: &mut Module) {
    let reusable = no_identity_observers(module);
    for function in module.functions.iter_mut().chain([&mut module.entry]) {
        let mut disjoint = false;
        let mut splits = false;
        walk_expressions(&function.body, &mut |value| {
            disjoint |= matches!(value.kind, ExprKind::Builtin(Builtin::KeyIntersection, _));
            splits |= split(value) || value.byte_split().is_some();
        });
        if disjoint {
            disjoint::emptiness_tests(function, &module.types);
        }
        if !splits {
            continue;
        }
        let (reads, writes) = function.local_uses();
        let mut masks = vec![0u8; reads.len()];
        capture(&mut function.body, &mut |slot, value, following| {
            if !split(value) || writes[slot] != 1 || reads[slot] == 0 {
                return None;
            }
            let (count, mask) = nearby_fields(following, slot);
            if count != reads[slot] {
                return None;
            }
            masks[slot] = mask;
            function.locals[slot] = Type::Str;
            Some(mask)
        });
        walk_expressions_mut(&mut function.body, &mut |value| {
            let Some(field) = field(value) else {
                return;
            };
            let (input, cached) = match &field.source.kind {
                ExprKind::Local(slot) if masks[*slot] != 0 => (
                    Expr::local(*slot, Type::Str),
                    masks[*slot].count_ones() >= 2,
                ),
                ExprKind::Builtin(Builtin::Split, args) if split(field.source) => {
                    (args[0].clone(), false)
                }
                _ => return,
            };
            let origins = Box::new(SplitFieldOrigins {
                index: field.lookup.clone(),
                conversion: field.conversion.clone(),
            });
            let op = if cached {
                Builtin::SplitIntCached(field.index, origins)
            } else {
                Builtin::SplitIntField(field.index, origins)
            };
            value.kind = ExprKind::Builtin(op, vec![input]);
        });
        output::specialize(function, &reads, &writes);
        text::specialize(function, &reads, &writes, reusable);
        if disjoint {
            disjoint::specialize(function, &reads, &writes);
        }
        if reusable {
            text::private_splits(function, &reads, &writes);
            edit::specialize(function);
        }
    }
}

fn split(value: &Expr) -> bool {
    matches!(&value.kind, ExprKind::Builtin(Builtin::Split, inputs)
        if matches!(inputs.as_slice(), [input] if input.ty == Type::Str))
}

struct Field<'a> {
    source: &'a Expr,
    index: u32,
    lookup: &'a Option<Box<FixedOrigin>>,
    conversion: &'a Option<Box<FixedOrigin>>,
}

fn field(value: &Expr) -> Option<Field<'_>> {
    let ExprKind::Builtin(Builtin::Int(conversion), args) = &value.kind else {
        return None;
    };
    let [arg] = args.as_slice() else { return None };
    let ExprKind::Builtin(Builtin::ListGet(lookup), args) = &arg.kind else {
        return None;
    };
    let [source, index] = args.as_slice() else {
        return None;
    };
    let ExprKind::Int(literal) = &index.kind else {
        return None;
    };
    let index = literal.parse().ok()?;
    (arg.ty == Type::Str).then_some(Field {
        source,
        index,
        lookup,
        conversion,
    })
}

/// A retained split list can be cheaper than rescanning a string across a loop.
fn nearby_fields(body: &[Statement], slot: usize) -> (usize, u8) {
    let mut count = 0;
    let mut mask = 0;
    for statement in body.iter().take(8) {
        if !matches!(
            statement,
            Statement::Assign(..) | Statement::Expr(_) | Statement::Return(_)
        ) {
            break;
        }
        let mut found = 0;
        let mut fields = 0;
        let mut scoped = false;
        walk_expressions(std::slice::from_ref(statement), &mut |value| {
            scoped |= matches!(value.kind, ExprKind::Scope { .. });
            if let Some(field) = field(value)
                && field.index < 8
                && matches!(field.source.kind, ExprKind::Local(read) if read == slot)
            {
                found += 1;
                fields |= 1 << field.index;
            }
        });
        if scoped {
            break;
        }
        count += found;
        mask |= fields;
    }
    (count, mask)
}

fn capture(
    body: &mut [Statement],
    private: &mut impl FnMut(usize, &Expr, &[Statement]) -> Option<u8>,
) {
    let mut remaining = body;
    while let Some((statement, rest)) = remaining.split_first_mut() {
        remaining = rest;
        if let Statement::Assign(slot, value) = statement
            && let Some(mask) = private(*slot, value, remaining)
            && let ExprKind::Builtin(_, inputs) = &mut value.kind
        {
            let source = inputs.pop().unwrap();
            *value = if mask.count_ones() >= 2 {
                Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::SplitIntSource(mask), vec![source]),
                }
            } else {
                source
            };
        } else {
            statement_children_mut(statement, |child| {
                if let ChildMut::Suite(body) = child {
                    capture(body, private);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_numbers_from_an_existing_column_only_if_the_split_is_private() {
        let source = "def blocks(row: str) -> list[int]:\n    cols = row.rstrip('!').split('|')\n    return [int(x) for x in cols[1].rstrip(',').split(',')]\n";
        let render = |body: &str| crate::compile(body, &crate::CompileOptions::default()).unwrap();
        let llvm = render(source);
        let call = "call ptr @imre_str_field_int_list(";
        assert!(llvm.contains(call));
        assert!(!llvm.contains("call ptr @imre_str_field_at("));
        assert!(!llvm.contains("call ptr @imre_str_strip("));
        let escaped = source.replace("return", "print(cols)\n    return");
        assert!(!render(&escaped).contains(call));
    }

    #[test]
    fn repeated_labels_require_private_lists_and_unobserved_field_identity() {
        let cached = |input: &str| {
            crate::compile(input, &crate::CompileOptions::default())
                .unwrap()
                .contains("call ptr @imre_str_split_private(")
        };
        let input = "def field(s: str) -> str:\n    xs = s.split('-')\n    print(xs[-1])\n    return xs[-1]\n";
        assert!(cached(&format!("{input}print(field('a-name'))")));
        for extra in ["xs.append('x')", "xs[0] = 'x'", "alias = xs"] {
            assert!(!cached(
                &input.replace("    print(", &format!("    {extra}\n    print("))
            ));
        }
        assert!(!cached(&format!(
            "{input}print(field('a-name') is field('a-name'))"
        )));
        assert!(!cached(&format!(
            "{input}error = RuntimeError(field('a-name'))\nprint(error.args[0] is field('a-name'))"
        )));
    }

    /// Count actual typed operations rather than their always-declared ABI symbols.
    fn operations(body: &str) -> (usize, usize, usize, usize) {
        let graph = crate::modules::SourceGraph::single(body).unwrap();
        let mut module = crate::frontend::lower(&graph).unwrap();
        specialize(&mut module);
        let mut counts = (0, 0, 0, 0);
        for function in module.functions.iter().chain([&module.entry]) {
            walk_expressions(&function.body, &mut |value| match value.kind {
                ExprKind::Builtin(Builtin::Split, _) => counts.0 += 1,
                ExprKind::Builtin(Builtin::SplitIntField(..), _) => counts.1 += 1,
                ExprKind::Builtin(Builtin::SplitIntCached(..), _) => counts.2 += 1,
                ExprKind::Builtin(Builtin::SplitTextSource { .. }, _) => counts.3 += 1,
                _ => {}
            });
        }
        counts
    }

    #[test]
    fn repeated_set_keys_and_nested_record_loops_share_column_spans() {
        let records = r#"selected = {"read"}
missing = {"gap"}
for row in ["read|a b"]:
    fields = row.split("|")
    for node in fields[1].split(" "):
        if "cut" in node:
            missing.add(fields[0])
for row in ["read|5"]:
    fields = row.split("|")
    if int(fields[1]) > 2 and fields[0] in selected and fields[0] not in missing:
        print(row)
"#;
        assert_eq!(operations(records).3, 2);
        for extra in [
            "alias = fields",
            "fields[0] = row",
            "fields = [row, row]",
            "print(row is fields[0])",
            "for i in range(2):\n        print(fields[1])",
        ] {
            let changed = records.replace("    if int", &format!("    {extra}\n    if int"));
            assert_eq!(operations(&changed).3, 0, "{extra}");
        }
    }

    #[test]
    fn replaces_only_private_projections_with_bounded_indices() {
        assert_eq!(
            operations(
                "def row(s: str) -> str:\n    a, b = s.rstrip().split()\n    return a + b\n"
            ),
            (0, 0, 0, 1)
        );
        assert_eq!(
            operations("def row(s: str) -> str:\n    a, *b = s.split()\n    return a\n"),
            (1, 0, 0, 0)
        );
        assert_eq!(
            operations(
                "def fields(s: str) -> int:\n    f = s.split()\n    return int(f[2]) - int(f[1])\n"
            ),
            (0, 0, 2, 0)
        );
        assert_eq!(
            operations("def one(s: str) -> int:\n    return int(s.split()[3])\n"),
            (0, 1, 0, 0)
        );
        // Both producers can share text spans. The second changes the
        // separator, so the whitespace-specific integer path must stay off.
        assert_eq!(
            operations(
                "def mixed(s: str) -> int:\n    f = s.split()\n    f = s.split(',')\n    return int(f[0])\n"
            ),
            (0, 0, 0, 2)
        );
        // A borrowed integer parse can reuse a field's span across loop iterations.
        assert_eq!(
            operations(
                "def repeated(s: str) -> int:\n    f = s.split()\n    n = 0\n    for i in range(3):\n        n += int(f[0])\n    return n\n"
            ),
            (0, 0, 0, 1)
        );
        for body in [
            "f = s.split()\n    a = f\n    a[0] = '9'\n    return int(f[0])",
            "f = s.split()\n    f = s.split(', ')\n    return int(f[0])",
            "f = s.split()\n    n = 0\n    for i in range(3):\n        n += len(f[0])\n    return n",
            "f = s.split()\n    return int(f[100])",
            "f = s.split()\n    return int(f[-1])",
        ] {
            let (splits, direct, cached, spans) =
                operations(&format!("def f1(s: str) -> int:\n    {body}\n"));
            assert!(splits > 0, "{body}");
            assert_eq!((direct, cached, spans), (0, 0, 0), "{body}");
        }
    }
}
