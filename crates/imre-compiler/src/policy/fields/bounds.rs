//! Proof for raw record fields under unbounded Python integer semantics.
//!
//! Nonnegative signed words are closed under &, | and ^. The proof is over
//! all writers in the module, not a sample of observed values. Only classes
//! already accepted by the isolated-layout check are candidates. No caller
//! contract, overflowing instruction or speculative guard is needed.
use crate::ir::{
    self, Binary, Builtin, Expr, ExprKind, Function, Module, Node, RandomOperation, Statement, Type,
};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

type LocalUses = (Vec<usize>, Vec<usize>);

type Field = (usize, usize);

fn field(e: &Expr) -> Option<Field> {
    let ExprKind::Field(owner, index) = &e.kind else {
        return None;
    };
    let Type::Class(id) = owner.ty else {
        return None;
    };
    Some((id, *index))
}

fn literal(expr: &Expr) -> bool {
    matches!(&expr.kind, ExprKind::Int(text) if text.parse::<i64>().is_ok_and(|n| n >= 0))
}

/// A positive bounded stop proves every successful draw is in range.
/// A zero stop still raises, since we never replace the call. Only accept
/// the direct [0, stop, 1] overload and the evaluated argument temporary.
fn element(e: &Expr) -> bool {
    if e.ty != Type::Int {
        return false;
    }
    if literal(e) {
        return true;
    }
    let (body, value) = match &e.kind {
        ExprKind::Scope { body, value, .. } => (body.as_slice(), value.as_ref()),
        _ => (&[][..], e),
    };
    let ExprKind::Builtin(Builtin::Random(RandomOperation::RandrangeOne), args) = &value.kind
    else {
        return false;
    };
    let [start, stop, step] = args.as_slice() else {
        return false;
    };
    if !matches!(&start.kind, ExprKind::Int(n) if n == "0")
        || !matches!(&step.kind, ExprKind::Int(n) if n == "1")
    {
        return false;
    }
    literal(stop)
        || matches!((body, &stop.kind), ([Statement::Assign(s, value)], ExprKind::Local(t)) if s == t && literal(value))
}

/// Admit a fresh list literal or a comprehension whose private builder
/// can only be appended to and then moved into its destination. Count
/// uses over the entire function, including clears and implicit aliases.
fn fresh_list(e: &Expr, f: &Function, uses: &OnceCell<LocalUses>) -> bool {
    if e.ty != Type::ListInt {
        return false;
    }
    if let ExprKind::List(items) = &e.kind {
        return items.iter().all(element);
    }
    let ExprKind::Scope { body, value, clear } = &e.kind else {
        return false;
    };
    let ExprKind::Local(slot) = value.kind else {
        return false;
    };
    if !clear.contains(&slot)
        || !matches!(body.first(), Some(Statement::Assign(s, list))
            if *s == slot && matches!(&list.kind, ExprKind::List(items) if items.is_empty()))
    {
        return false;
    }
    let (reads, writes) = uses.get_or_init(|| f.local_uses());
    if writes[slot] != 2 {
        return false;
    }
    let mut allowed = 1;
    ir::walk_expressions(body, &mut |expr| {
        if let ExprKind::Builtin(Builtin::Append, args) = &expr.kind
            && let [list, item] = args.as_slice()
            && matches!(list.kind, ExprKind::Local(s) if s == slot)
            && element(item)
        {
            allowed += 1;
        }
    });
    reads[slot] == allowed
}

fn indexed(e: &Expr) -> Option<&Expr> {
    let ExprKind::Builtin(
        Builtin::ListGet(_) | Builtin::ListGetStable(_) | Builtin::SequenceGetInBounds,
        args,
    ) = &e.kind
    else {
        return None;
    };
    let [list, _] = args.as_slice() else {
        return None;
    };
    (e.ty == Type::Int && list.ty == Type::ListInt).then_some(list)
}

fn lists(module: &Module, isolated: &[bool]) -> HashSet<Field> {
    let mut seeded = HashSet::new();
    let mut excluded = HashSet::new();
    for f in module.functions.iter().chain([&module.entry]) {
        let uses = OnceCell::new();
        ir::walk_nodes(&f.body, &mut |node, parent| match node {
            Node::Statement(
                stmt @ (Statement::SetField(owner, index, value)
                | Statement::AugmentField(owner, index, _, value)),
            ) if let Type::Class(id) = owner.ty
                && isolated[id]
                && *index < module.class_metadata[id].fields.len()
                && module.class_fields[id][*index] == Type::ListInt =>
            {
                let key = (id, *index);
                if matches!(stmt, Statement::SetField(..)) && fresh_list(value, f, &uses) {
                    seeded.insert(key);
                } else {
                    excluded.insert(key);
                }
            }
            Node::Expression(expr)
                if expr.ty == Type::ListInt
                    && let Some(key) = field(expr)
                    && !parent
                        .and_then(indexed)
                        .is_some_and(|obj| std::ptr::eq(obj, expr)) =>
            {
                // Returning the list, passing it through an alias or even
                // storing it into another field can introduce a wide item.
                excluded.insert(key);
            }
            _ => {}
        });
    }
    seeded.retain(|key| !excluded.contains(key));
    seeded
}

/// A saved copy of a field from the same layout stays within the
/// invariant, even if the field itself changes before restoration.
fn snapshots(f: &Function) -> HashMap<usize, Field> {
    let mut snapshots = HashMap::new();
    ir::walk_statements(&f.body, &mut |stmt| {
        if let Statement::Assign(slot, value) = stmt
            && let Some(source) = field(value)
        {
            snapshots.insert(*slot, source);
        }
    });
    if !snapshots.is_empty() {
        let (_, writes) = f.local_uses();
        snapshots.retain(|slot, _| writes[*slot] == 1);
    }
    snapshots
}

pub(super) fn restrict(module: &Module, selected: &mut [bool]) {
    let lists = lists(module, selected);
    let mut updated = vec![false; selected.len()];
    let mut seeds = HashSet::new();
    for f in module.functions.iter().chain([&module.entry]) {
        let mut copies = None;
        ir::walk_nodes(&f.body, &mut |node, _| {
            let Node::Statement(
                stmt @ (Statement::SetField(owner, index, value)
                | Statement::AugmentField(owner, index, _, value)),
            ) = node
            else {
                return;
            };
            let Type::Class(id) = owner.ty else { return };
            if !selected[id]
                || *index >= module.class_metadata[id].fields.len()
                || module.class_fields[id][*index] != Type::Int
            {
                return;
            }
            let dest = (id, *index);
            let bounded = literal(value)
                || indexed(value)
                    .and_then(field)
                    .is_some_and(|key| lists.contains(&key));
            match stmt {
                Statement::SetField(..) if bounded => {
                    seeds.insert(dest);
                }
                Statement::SetField(..)
                    if let ExprKind::Local(slot) = value.kind
                        && copies.get_or_insert_with(|| snapshots(f)).get(&slot) == Some(&dest) => {
                }
                Statement::AugmentField(
                    _,
                    _,
                    Binary::BitXor | Binary::BitOr | Binary::BitAnd,
                    _,
                ) if bounded => {
                    updated[id] = true;
                }
                _ => selected[id] = false,
            }
        });
    }
    // Avoid changing storage for records that only contain simple constants.
    for (id, keep) in selected.iter_mut().enumerate() {
        *keep = *keep
            && updated[id]
            && module.class_metadata[id]
                .fields
                .iter()
                .enumerate()
                .all(|(idx, _)| {
                    module.class_fields[id][idx] != Type::Int || seeds.contains(&(id, idx))
                });
    }
}

#[cfg(test)]
mod tests {
    fn optimized(provider: &str, mutation: &str, operation: &str) -> bool {
        let source = format!(
            "class Table:
    def __init__(self):
        self.values = {provider}

    def __repr__(self) -> str:
        return 'table'

class Accumulator:
    def __init__(self):
        self.bits = 0

    def update(self, table: Table, pos: int):
        self.bits {operation} table.values[pos]

values = Table()
bits = Accumulator()
{mutation}
bits.update(values, 0)
print(bits.bits)
"
        );
        let graph = crate::modules::SourceGraph::single(&source).unwrap();
        let mut module = crate::frontend::lower(&graph).unwrap();
        super::super::specialize(&mut module);
        crate::verify::module(&module).unwrap();
        module.class_metadata.iter().any(|meta| meta.word_fields)
    }

    #[test]
    fn bounded_updates_require_every_writer_and_no_list_escape() {
        assert!(optimized("[7, 9223372036854775807]", "", "^="));
        assert!(optimized("[5 for n in range(2)]", "", "|="));
        assert!(!optimized("[7, 9223372036854775808]", "", "^="));
        assert!(!optimized("[7, 9]", "alias = values.values", "^="));
        assert!(!optimized("[7, 9]", "values.values[0] = 1 << 80", "^="));
        assert!(!optimized("[7, 9]", "bits.bits = 1 << 85", "^="));
        assert!(!optimized("[7, 9]", "", "+="));
    }
}
