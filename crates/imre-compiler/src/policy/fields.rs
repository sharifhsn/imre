//! Select the physical integer storage of isolated fixed records.
//!
//! This runs after the structural passes. The public IR type remains int.
//! A distinct read operation prevents borrowed tagged-integer projections,
//! tuple/list fusions and other shortcuts from seeing a raw i64 as a handle.

use super::words::word_operator;
use crate::ir::{self, Builtin, ExprKind, Module, Node, Statement, Type};

impl ir::Expr {
    /// The same logical field can use tagged or raw physical storage.
    /// This view is for structural proofs, never for choosing ownership.
    pub(crate) fn stored_field(&self) -> Option<(&Self, usize)> {
        match &self.kind {
            ExprKind::Field(owner, index) => Some((owner, *index)),
            ExprKind::Builtin(Builtin::WordField(index), args) if let [owner] = args.as_slice() => {
                Some((owner, *index))
            }
            _ => None,
        }
    }
}

impl ir::ClassMetadata {
    fn word_candidate(&self, index: usize) -> bool {
        index < self.fields.len() || self.late_words.contains(&index)
    }
}

impl Module {
    pub(crate) fn word_field(&self, owner: Type, index: usize) -> bool {
        matches!(owner, Type::Class(id)
            if self.class_metadata.get(id).is_some_and(|meta| meta.word_fields && meta.word_candidate(index))
            && self.class_fields[id].get(index) == Some(&Type::Int))
    }
}

mod bounds;

pub(crate) fn applicable(module: &Module) -> bool {
    module.policy.wraps_integers()
        || (!module.class_metadata.is_empty()
            && module.functions.iter().chain([&module.entry]).any(|f| {
                !ir::all_nodes(&f.body, &mut |node, _| {
                    !matches!(
                        node,
                        Node::Statement(Statement::AugmentField(
                            _,
                            _,
                            ir::Binary::BitXor | ir::Binary::BitAnd | ir::Binary::BitOr,
                            _
                        ))
                    )
                })
            }))
}

pub(crate) fn specialize(module: &mut Module) {
    let wrapping = module.policy.wraps_integers();
    let mut selected: Vec<_> = module
        .class_metadata
        .iter()
        .enumerate()
        .map(|(id, meta)| {
            meta.tuple_type.is_none()
                && !meta.value_struct
                && !meta.field_equality
                && !meta.dataclass_repr
                && meta.initializer_fields.is_none()
                && meta.frozen_initializer.is_none()
                && meta.enum_members.is_empty()
                && meta.http_members.is_empty()
                && meta.attribute_type.is_none()
                && !meta.fields.iter().any(|field| field.name.starts_with('<'))
                && !meta.toml_hash
                && (!meta.late_words.is_empty()
                    || module.class_fields[id]
                        .iter()
                        .take(meta.fields.len())
                        .any(|ty| *ty == Type::Int || (!wrapping && *ty == Type::ListInt)))
        })
        .collect();
    // A base view and every concrete subclass must agree about each
    // slot in their shared prefix. Retain the existing layout for both.
    for id in 0..selected.len() {
        for &descendant in module.types.concrete_subclasses(id).iter() {
            selected[id] = false;
            if let Type::Class(child) = descendant {
                selected[child] = false;
            }
        }
    }
    for schema in &module.json_records {
        selected[schema.class] = false;
    }
    if !selected.contains(&true) {
        return;
    }

    let mut constructed = vec![false; selected.len()];
    let fields = &module.class_fields;
    let metadata = &module.class_metadata;
    let mut exclude = |ty| {
        if let Type::Class(id) = ty {
            selected[id] = false;
        }
    };
    for f in module.functions.iter().chain([&module.entry]) {
        ir::all_nodes(&f.body, &mut |node, _| {
            let int_field = |ty, index: usize| {
                matches!(ty,Type::Class(id)
                if metadata[id].word_candidate(index) && fields[id][index]==Type::Int)
            };
            match node {
                Node::Statement(Statement::SetField(receiver, index, rhs))
                    if int_field(receiver.ty, *index) && rhs.ty != Type::Int =>
                {
                    exclude(receiver.ty)
                }
                Node::Statement(Statement::AugmentField(receiver, index, op, rhs))
                    if int_field(receiver.ty, *index)
                        && (rhs.ty != Type::Int || !word_operator(*op)) =>
                {
                    exclude(receiver.ty)
                }
                Node::Expression(expr) => match &expr.kind {
                    ExprKind::Construct { .. } => {
                        if let Type::Class(id) = expr.ty {
                            constructed[id] = true;
                        }
                    }
                    ExprKind::Field(receiver, index)
                        if int_field(receiver.ty, *index) && expr.ty != Type::Int =>
                    {
                        exclude(receiver.ty)
                    }
                    ExprKind::Builtin(op, args) => {
                        // Opaque runtime operations can inspect or manufacture
                        // records without going through a typed field access.
                        // Plain owner transfers and identity comparisons
                        // only need the receiver, never its stored integers.
                        if !matches!(
                            op,
                            Builtin::GlobalGet(_)
                                | Builtin::MutableGlobalGet(_)
                                | Builtin::ListGet(_)
                                | Builtin::ListGetStable(_)
                                | Builtin::SequenceGetInBounds
                                | Builtin::UnionProject
                                | Builtin::UnionInject
                                | Builtin::IsNone
                                | Builtin::NominalIdentity
                                | Builtin::PointerIdentity
                                | Builtin::ExactRecord(_)
                        ) && !matches!((op, args.as_slice()), (Builtin::Append, [list, item])
                            if matches!(item.ty, Type::Class(_))
                                && module.types.element(list.ty) == Some(item.ty))
                        {
                            exclude(expr.ty);
                            for arg in args {
                                exclude(arg.ty);
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
            true
        });
    }
    if !wrapping {
        bounds::restrict(module, &mut selected);
    }
    for ((meta, ok), created) in module
        .class_metadata
        .iter_mut()
        .zip(selected)
        .zip(constructed)
    {
        // Explicit display methods are compiled functions. Like other
        // checked users they participate in both the all-uses proof and
        // the field rewrite below. Generated runtime display, equality
        // and other opaque readers were excluded above.
        meta.word_fields = ok && created;
    }
    let metadata = &module.class_metadata;
    if !metadata.iter().any(|m| m.word_fields) {
        return;
    }
    for function in module.functions.iter_mut().chain([&mut module.entry]) {
        ir::walk_expressions_mut(&mut function.body, &mut |e| {
            if let ExprKind::Field(receiver, index) = &mut e.kind
                && let Type::Class(id) = receiver.ty
                && metadata[id].word_fields
                && metadata[id].word_candidate(*index)
                && fields[id][*index] == Type::Int
            {
                let receiver = std::mem::replace(receiver.as_mut(), ir::Expr::none());
                e.kind = ExprKind::Builtin(Builtin::WordField(*index), vec![receiver]);
            }
        });
    }
}

/// A local can carry a value between raw fields across arbitrary calls.
/// Count all source reads and writes, including implicit writes on cleanup.
/// Parameter bindings, aliases that escape, or even one tagged use prevent
/// the projection. Never substitute a later re-read for the saved value.
pub(crate) fn snapshots(module: &Module, f: &ir::Function) -> Vec<bool> {
    if !f.locals.contains(&Type::Int) {
        return Vec::new();
    }
    let (mut reads, mut writes) = f.local_uses();
    let mut selected = vec![false; reads.len()];
    ir::walk_nodes(&f.body, &mut |node, _| match node {
        Node::Statement(Statement::Assign(slot, expr))
            if matches!(expr.kind, ExprKind::Builtin(Builtin::WordField(_), _)) =>
        {
            writes[*slot] -= 1;
            selected[*slot] = true;
        }
        Node::Statement(
            Statement::SetField(owner, index, value)
            | Statement::AugmentField(owner, index, _, value),
        ) if module.word_field(owner.ty, *index)
            && let ExprKind::Local(slot) = value.kind =>
        {
            reads[slot] -= 1;
        }
        _ => {}
    });
    for (i, allowed) in selected.iter_mut().enumerate() {
        *allowed &= reads[i] == 0 && writes[i] == 0;
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lower(source: &str) -> Module {
        let graph = crate::modules::SourceGraph::single(source).unwrap();
        let mut module = crate::frontend::lower(&graph).unwrap();
        assert!(module.class_metadata.iter().all(|m| !m.word_fields));
        module.policy.integers = crate::policy::IntegerSemantics::Wrap64;
        module.policy.normalize(&mut module);
        specialize(&mut module);
        crate::verify::module(&module).unwrap();
        module
    }

    #[test]
    fn optional_presence_never_borrows_an_integer_payload_bit() {
        let source = r#"
class Cell:
    def __init__(self, name: str):
        self.name = name

    def store(self, value: int) -> None:
        self.count = value

def run(cell: Cell, value: int) -> bool:
    cell.store(value)
    return cell.count == value
print(run(Cell("a"), 0))
"#;
        for wrapping in [false, true] {
            let mut graph = crate::modules::SourceGraph::single(source).unwrap();
            if wrapping {
                graph.policy.integers = crate::policy::IntegerSemantics::Wrap64;
            }
            let mut module = crate::frontend::lower(&graph).unwrap();
            module.policy.integers = graph.policy.integers;
            module.policy.normalize(&mut module);
            specialize(&mut module);
            crate::verify::module(&module).unwrap();
            let id = module
                .class_fields
                .iter()
                .position(|slots| slots.first() == Some(&Type::Str))
                .unwrap();
            let slots = &module.class_fields[id];
            let meta = &module.class_metadata[id];
            if wrapping {
                let &[slot] = &*meta.late_words else {
                    panic!("missing payload")
                };
                assert_eq!(slots[slot - 1], Type::Bool);
                assert!(module.word_field(Type::Class(id), slot));
                assert!(!module.word_field(Type::Class(id), slot - 1));
            } else {
                assert!(meta.late_words.is_empty());
                assert!(
                    slots
                        .iter()
                        .any(|&ty| module.types.payload(ty) == Some(Type::Int))
                );
            }
        }
    }

    #[test]
    fn isolated_record_reads_have_no_borrowed_owner() {
        let module = lower(
            "class Counter:
    def __init__(self, n: int):
        self.n = n

def bump(c: Counter, value: int) -> int:
    c.n += value
    return c.n

print(bump(Counter(1), 2))
",
        );
        assert!(module.class_metadata.iter().any(|m| m.word_fields));
        let mut reads = 0;
        for f in &module.functions {
            ir::walk_expressions(&f.body, &mut |e| {
                if matches!(&e.kind, ExprKind::Builtin(Builtin::WordField(0), _)) {
                    reads += 1;
                }
            });
        }
        assert!(reads > 0);
    }

    #[test]
    fn only_field_to_field_snapshots_remain_raw() {
        let module = lower(
            "class Cell:
    def __init__(self, value: int):
        self.value = value

def save(cell: Cell, replacement: int) -> int:
    old = cell.value
    observed = cell.value
    cell.value = replacement
    cell.value += old
    return observed

print(save(Cell(5), 17))
",
        );
        assert_eq!(
            module
                .functions
                .iter()
                .flat_map(|f| snapshots(&module, f))
                .filter(|v| *v)
                .count(),
            1
        );
    }

    #[test]
    fn typed_lists_and_checked_display_share_the_selected_layout() {
        let module = lower(
            "class Cell:
    def __init__(self, n: int):
        self.n = n

    def __repr__(self) -> str:
        return str(self.n)

def show(n: int) -> None:
    items: list[Cell] = []
    items.append(Cell(n))
    print(items)

show(-7)
",
        );
        let class = module
            .class_metadata
            .iter()
            .find(|m| m.repr_method.is_some())
            .unwrap();
        assert!(class.word_fields);
        let repr = &module.functions[class.repr_method.unwrap()];
        assert!(!ir::all_nodes(&repr.body, &mut |node, _| {
            !matches!(node, Node::Expression(expr) if matches!(expr.kind, ExprKind::Builtin(Builtin::WordField(_), _)))
        }));
    }

    #[test]
    fn inherited_prefixes_keep_their_common_abi() {
        let module = lower(
            "class Base:
    def __init__(self, value: int):
        self.value = value

class Child(Base):
    pass

def read(x: Base) -> int:
    return x.value

print(read(Base(5)), read(Child(7)))
",
        );
        assert!(module.class_metadata.iter().all(|m| !m.word_fields));
    }
}
