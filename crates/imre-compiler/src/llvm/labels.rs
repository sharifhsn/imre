//! Reuse successful, deterministic transforms of short string labels. Work
//! that depends on receiver state, mutates an input, or calls arbitrary Python
//! must still run each time.
use super::*;
use crate::ir::{self, Node};
use std::collections::HashSet;

/// A class alias table must be born from a literal and observed only by
/// non-escaping dictionary reads. A second store or any other read disqualifies it.
fn fixed_tables(m: &Module) -> HashSet<usize> {
    #[derive(Default, Clone)]
    struct Uses {
        writes: usize,
        literal: bool,
        reads: usize,
        lookups: usize,
    }
    let mut slots = vec![Uses::default(); m.globals.len()];
    for f in m.functions.iter().chain([&m.entry]) {
        ir::walk_expressions(&f.body, &mut |e| {
            let ExprKind::Builtin(op, args) = &e.kind else {
                return;
            };
            match op {
                Builtin::GlobalSet(i) => {
                    slots[*i].writes += 1;
                    slots[*i].literal = matches!(&args[0].kind, ExprKind::Dict(items)
                        if items.iter().all(|item|
                            item.key.as_ref().is_some_and(|k| matches!(k.kind, ExprKind::Str(_)))
                            && matches!(&item.value.kind, ExprKind::Str(s) if s.len() <= 64)));
                }
                Builtin::GlobalGet(i) => slots[*i].reads += 1,
                Builtin::DictGetDefault => {
                    let mut source = &args[0];
                    while let ExprKind::Scope { value, .. } = &source.kind {
                        source = value;
                    }
                    if let ExprKind::Builtin(Builtin::GlobalGet(i), _) = source.kind {
                        slots[i].lookups += 1;
                    }
                }
                _ => {}
            }
        });
    }
    slots
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (s.writes == 1 && s.literal && s.reads == s.lookups).then_some(i))
        .collect()
}

/// Bound retained record trees. Equality and repr must not expose identity.
fn immutable(m: &Module, ty: Type, remaining: &mut usize) -> bool {
    if *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    let ty = m.types.payload(ty).unwrap_or(ty);
    match ty {
        Type::None | Type::Str => true,
        Type::Tuple(_) => m
            .types
            .fields(ty)
            .unwrap()
            .iter()
            .all(|&t| immutable(m, t, remaining)),
        Type::Class(i) => {
            let cls = &m.class_metadata[i];
            cls.frozen_initializer.is_some()
                && cls.field_equality
                && cls.dataclass_repr
                && m.class_fields[i]
                    .iter()
                    .all(|&t| immutable(m, t, remaining))
        }
        _ => false,
    }
}

struct Proof<'a> {
    m: &'a Module,
    tables: &'a HashSet<usize>,
    budget: usize,
    splits: usize,
}

impl Proof<'_> {
    fn pure(&mut self, id: usize, outer: bool) -> bool {
        let f = &self.m.functions[id];
        if self.m.recursive_functions.contains(&id)
            || self.m.source_frames.get(id).is_some_and(Option::is_some)
            || !immutable(self.m, f.returns, &mut 16)
        {
            return false;
        }
        // Only the string contributes to the result. Methods may pass an
        // opaque receiver on to other checked methods but cannot read fields.
        let Some((&s, receiver)) = f.params.split_last() else {
            return false;
        };
        if f.locals[s] != Type::Str
            || !(receiver.is_empty()
                || matches!(receiver, [r]
            if matches!(f.locals[*r], Type::Class(c) if self.m.class_metadata[c].frozen_initializer.is_none())))
        {
            return false;
        }
        for statement in &f.body {
            let suite = if let Statement::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } = statement
            {
                // An error path may log, but it must unconditionally leave
                // this parser without a result. Null is never cached.
                if !outer
                    || !orelse.is_empty()
                    || !finalbody.is_empty()
                    || !handlers.iter().all(|h| {
                        matches!(h.body.as_slice(), [prefix @ .., Statement::Return(v)]
                        if ir::omitted(v) && prefix.iter().all(|s| matches!(s,Statement::Expr(_))))
                    })
                {
                    return false;
                }
                body
            } else {
                std::slice::from_ref(statement)
            };
            if !ir::all_nodes(suite, &mut |node, _| self.node(node)) {
                return false;
            }
        }
        true
    }

    fn node(&mut self, node: Node<'_>) -> bool {
        if self.budget == 0 {
            return false;
        }
        self.budget -= 1;
        let e = match node {
            Node::Statement(s) => {
                return matches!(
                    s,
                    Statement::Assign(..)
                        | Statement::Expr(_)
                        | Statement::Return(_)
                        | Statement::If(..)
                );
            }
            Node::Expression(e) => e,
        };
        match &e.kind {
            ExprKind::Str(s) => s.len() <= 64,
            ExprKind::Local(_)
            | ExprKind::Scope { .. }
            | ExprKind::Conditional(..)
            | ExprKind::Tuple(_)
            | ExprKind::None
            | ExprKind::Int(_)
            | ExprKind::Present(_)
            | ExprKind::Absent(_) => true,
            ExprKind::Compare(values, _) => {
                values.iter().all(|v| matches!(v.ty, Type::Int | Type::Str))
            }
            ExprKind::Call(id, _) => {
                self.budget = self.budget.saturating_sub(16);
                self.pure(*id, false)
            }
            ExprKind::Construct { initializer, args } => matches!(e.ty, Type::Class(i)
                if self.m.class_metadata[i].frozen_initializer == Some(*initializer) && records::field_initializer(self.m,i,*initializer,args)),
            ExprKind::Builtin(op, args) => match op {
                Builtin::GlobalGet(i) => self.tables.contains(i),
                Builtin::Len | Builtin::ListGet(_) | Builtin::Slice => {
                    matches!(args[0].ty, Type::List(_) | Type::Str)
                }
                Builtin::DictGetDefault | Builtin::SplitTextLen | Builtin::SplitTextField(..) => {
                    true
                }
                Builtin::StringJoin => matches!(&args[0].kind, ExprKind::Str(s) if s.len() <= 1),
                _ if e.byte_split().is_some()
                    || matches!(op, Builtin::SplitTextSource { byte: Some(_), .. }) =>
                {
                    self.splits += 1;
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }
}

pub(crate) fn parsers(m: &Module) -> HashSet<usize> {
    let mut candidates = HashSet::new();
    for (id, f) in m.functions.iter().enumerate() {
        if matches!(
            m.types.payload(f.returns).unwrap_or(f.returns),
            Type::Tuple(_) | Type::Class(_)
        ) && f.params.last().is_some_and(|&s| f.locals[s] == Type::Str)
        {
            candidates.insert(id);
        }
    }
    if candidates.is_empty() || !crate::split_fields::no_identity_observers(m) {
        return HashSet::new();
    }
    let tables = fixed_tables(m);
    candidates.retain(|&id| {
        let mut proof = Proof {
            m,
            tables: &tables,
            budget: 256,
            splits: 0,
        };
        proof.pure(id, true) && proof.splits > 0
    });
    candidates
}

#[cfg(test)]
mod tests {
    #[test]
    fn share_only_immutable_results_of_deterministic_parsers() {
        let cached = |src: &str| {
            crate::compile(src, &crate::CompileOptions::default())
                .unwrap()
                .contains("call i64 @imre_label_lookup(")
        };
        let source = include_str!("../../../../tests/fixtures/tuple_keys/parsed_records.py");
        assert!(cached(source));
        assert!(!cached(&source.replace("frozen=True", "frozen=False")));
        assert!(!cached(&format!(
            "{source}\nReader.ALIASES['e'] = 'west'\n"
        )));
        assert!(!cached(
            &source.replace("return Region", "print(text)\n        return Region")
        ));
        assert!(!cached(
            &source.replace("return None", "return Site(Region(''), '')")
        ));
        assert!(!cached(&format!(
            "{source}\nprint(first.region is first.region)\n"
        )));
        assert!(!cached(
            "from typing import TextIO
class Reader:
    file: TextIO
    def __init__(self, file: TextIO):
        self.file = file
    def parse(self, line: str) -> tuple[str,str]:
        xs = line.split('-')
        return xs[0], xs[1]
"
        ));
    }
}
