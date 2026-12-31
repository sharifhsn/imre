//! Scalarize fixed edits on a private split followed by a join with its original delimiter.
//! A checked, unconditional read must dominate every replacement and its uses.
use super::*;
use crate::ir::{Function, Node, all_nodes};

fn field(e: &Expr, slot: usize) -> Option<u8> {
    let (source, index) = text::projection(e)?;
    index.filter(|_| source == slot)
}

/// Follow only the first eagerly evaluated operand. This projection can bind
/// a scalar at the original index check, even when the enclosing branch is skipped.
fn first(e: &Expr, slot: usize) -> Option<u8> {
    match &e.kind {
        ExprKind::Unary(_, e) => first(e, slot),
        ExprKind::Builtin(Builtin::DictContains | Builtin::SetContains, args) => {
            first(&args[0], slot)
        }
        _ => field(e, slot),
    }
}

fn join(e: &Expr, slot: usize, byte: u8) -> bool {
    matches!(&e.kind, ExprKind::Builtin(Builtin::StringJoin, args)
        if matches!(&args[0].kind, ExprKind::Str(s) if s.as_bytes() == [byte])
            && matches!(args[1].kind, ExprKind::Local(i) if i == slot))
}

fn store(stmt: &Statement, slot: usize) -> Option<u8> {
    if let Statement::SetItem(_, base, key, value) = stmt
        && matches!(base.kind, ExprKind::Local(i) if i == slot)
        && value.ty == Type::Str
        && let ExprKind::Int(n) = &key.kind
    {
        return n.parse::<u8>().ok().filter(|&i| i < 16);
    }
    None
}

#[derive(Default)]
struct Region {
    statements: usize,
    reads: usize,
    checked: u16,
    edited: u16,
}

fn region(slot: usize, byte: u8, body: &[Statement]) -> Option<Region> {
    let mut r = Region::default();
    for stmt in body.iter().take(16) {
        r.statements += 1;
        if let Statement::If(e, ..) | Statement::Assign(_, e) | Statement::Expr(e) = stmt
            && let Some(i) = first(e, slot)
        {
            r.checked |= 1 << i;
        }
        let mut joined = false;
        let safe = all_nodes(std::slice::from_ref(stmt), &mut |node, _| match node {
            Node::Statement(Statement::Assign(dest, value)) => {
                *dest != slot && value.byte_split().is_none()
            }
            Node::Statement(
                Statement::If(..)
                | Statement::SetItem(..)
                | Statement::Expr(_)
                | Statement::Return(_),
            ) => true,
            Node::Statement(_) => false,
            Node::Expression(e) => {
                if let Some(i) = field(e, slot) {
                    r.reads += 1;
                    return r.checked & (1 << i) != 0;
                }
                if join(e, slot, byte) {
                    r.reads += 1;
                    joined = true;
                }
                !matches!(e.kind, ExprKind::Scope { .. } | ExprKind::Bind(..))
            }
        });
        if !safe {
            return None;
        }
        if joined {
            return (r.edited != 0 && store(stmt, slot).is_none()).then_some(r);
        }
        if let Some(i) = store(stmt, slot) {
            if r.checked & (1 << i) == 0 {
                return None;
            }
            r.reads += 1;
            r.edited |= 1 << i;
        }
    }
    None
}

pub(super) fn specialize(f: &mut Function) {
    let (reads, writes) = f.local_uses();
    let mut covered = vec![(0, 0); reads.len()];
    capture(&mut f.body, &mut |slot, value, rest| {
        let (_, byte) = value.byte_split()?;
        let r = region(slot, byte, rest)?;
        covered[slot].0 += r.reads;
        covered[slot].1 += 1;
        None
    });
    // Any alias, nested write, escaping list or use outside a region disqualifies the slot.
    let selected: Vec<_> = covered
        .iter()
        .enumerate()
        .map(|(i, &counts)| counts.1 != 0 && counts == (reads[i], writes[i]))
        .collect();
    if selected.contains(&true) {
        rewrite(&mut f.body, &mut f.locals, &selected);
    }
}

fn rewrite(body: &mut [Statement], locals: &mut Vec<Type>, selected: &[bool]) {
    let mut remaining = body;
    while let Some((stmt, rest)) = remaining.split_first_mut() {
        remaining = rest;
        if let Statement::Assign(slot, value) = stmt
            && selected.get(*slot) == Some(&true)
            && let Some((source, byte)) = value.byte_split()
        {
            let slot = *slot;
            let r = region(slot, byte, remaining).expect("proved private split");
            let width = 16 - r.checked.leading_zeros() as u8;
            *value = Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(
                    Builtin::SplitTextSource {
                        fields: width,
                        byte: Some(byte),
                        // Rejoining reads gaps up to the end of the source.
                        strip: None,
                        count_all: false,
                    },
                    vec![source.clone()],
                ),
            };
            locals[slot] = Type::Str;
            let mut fields = [None; 16];
            for stmt in &mut remaining[..r.statements] {
                walk_expressions_mut(std::slice::from_mut(stmt), &mut |e| {
                    if let Some(i) = field(e, slot) {
                        let cache = &mut fields[i as usize];
                        if let Some(id) = *cache {
                            *e = Expr::local(id, Type::Str);
                        } else {
                            let id = locals.len();
                            locals.push(Type::Str);
                            *cache = Some(id);
                            let ExprKind::Builtin(Builtin::ListGet(origin), _) = &mut e.kind else {
                                unreachable!()
                            };
                            let read = Expr {
                                ty: Type::Str,
                                kind: ExprKind::Builtin(
                                    Builtin::SplitTextField(i, origin.take()),
                                    vec![Expr::local(slot, Type::Str)],
                                ),
                            };
                            e.kind = ExprKind::Bind(id, Box::new(read));
                        }
                    } else if join(e, slot, byte) {
                        let gap = |left, right| Expr {
                            ty: Type::Str,
                            kind: ExprKind::Builtin(
                                Builtin::SplitTextGap(left, right),
                                vec![Expr::local(slot, Type::Str)],
                            ),
                        };
                        let mut parts = Vec::new();
                        let mut left = 0;
                        for i in 0..width {
                            if r.edited & (1 << i) != 0 {
                                parts.push(gap(left, i + 1));
                                parts.push(Expr::local(fields[i as usize].unwrap(), Type::Str));
                                left = i + 1;
                            }
                        }
                        parts.push(gap(left, 0));
                        e.kind = ExprKind::Builtin(Builtin::FormatJoin, parts);
                    }
                });
                if let Some(i) = store(stmt, slot)
                    && let Statement::SetItem(_, _, _, value) = stmt
                {
                    *stmt = Statement::Assign(fields[i as usize].unwrap(), value.clone());
                }
            }
            forward_formats(&mut remaining[..r.statements]);
        } else {
            statement_children_mut(stmt, |child| {
                if let ChildMut::Suite(body) = child {
                    rewrite(body, locals, selected);
                }
            });
        }
    }
}

/// Consecutive integer replacements can use the concatenation formatter's
/// stack buffers. Move only independent conversions, in their original order,
/// across a load of the local output stream and unchanged source spans.
fn forward_formats(region: &mut [Statement]) {
    let Some((Statement::Expr(call), edits)) = region.split_last_mut() else {
        return;
    };
    let ExprKind::Builtin(Builtin::TextWrite, args) = &mut call.kind else {
        return;
    };
    if !matches!(args[0].kind, ExprKind::Local(_)) {
        return;
    }
    let text = match &mut args[1].kind {
        ExprKind::Binary(crate::ir::Binary::Add, left, right, ..)
            if matches!(right.kind, ExprKind::Str(_)) =>
        {
            &mut left.kind
        }
        other => other,
    };
    let ExprKind::Builtin(Builtin::FormatJoin, parts) = text else {
        return;
    };
    // Only our alternating gaps and replacement slots have this shape.
    if !matches!(
        parts[0].kind,
        ExprKind::Builtin(Builtin::SplitTextGap(..), _)
    ) {
        return;
    }
    for (stmt, part) in edits
        .iter_mut()
        .rev()
        .zip(parts.iter_mut().rev().skip(1).step_by(2))
    {
        let Statement::Assign(id, value) = stmt else {
            break;
        };
        let ExprKind::Builtin(Builtin::Str(_), args) = &value.kind else {
            break;
        };
        if !matches!(part.kind, ExprKind::Local(i) if i == *id) || args[0].ty != Type::Int {
            break;
        }
        match &args[0].kind {
            ExprKind::Local(_) => {}
            ExprKind::Builtin(Builtin::DictGet, lookup)
                if matches!(lookup[0].kind, ExprKind::Local(_))
                    && matches!(lookup[1].kind, ExprKind::Local(i) if i == *id) => {}
            _ => break,
        }
        *part = value.clone();
        *stmt = Statement::Expr(Expr::none());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn private_edits_require_a_dominating_read_and_the_original_delimiter() {
        let source = "def edit(s: str) -> str:\n    p = s.split('|')\n    a = p[1]\n    p[1] = a + '!'\n    return '|'.join(p)\nprint(edit('a|b'))\n";
        let optimized = |s: &str| {
            crate::compile(s, &crate::CompileOptions::default())
                .unwrap()
                .contains("call void @imre_str_field_gap(")
        };
        assert!(optimized(source));
        for (from, to) in [
            ("'|'.join", "':'.join"),
            ("a = p[1]", "a = p[1] if s else ''"),
            ("a = p[1]", "alias = p\n    print(alias)\n    a = p[1]"),
            ("p[1] = a", "if s:\n        p[1] = a"),
        ] {
            assert!(!optimized(&source.replace(from, to)));
        }
    }
}
