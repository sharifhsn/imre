//! Pack private lists and append-only tables of integer pairs. Locals sharing a table or
//! borrowing its rows must agree on storage, including across direct calls.
//! Validate and commit each connected group independently.
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::ir::{
    self, Builtin, ChildMut, Expr, ExprKind, Module, PairTableOp as Op, Statement, Type,
};

mod flat;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Local(usize, usize),
    Result(usize),
}

fn source(id: usize, value: &Expr, table: Type) -> Option<Place> {
    match &value.kind {
        ExprKind::Local(slot) => Some(Place::Local(id, *slot)),
        ExprKind::Call(target, _) => Some(Place::Result(*target)),
        ExprKind::Scope { value, .. } => source(id, value, table),
        _ => row_at(value, table).and_then(|(receiver, _)| source(id, receiver, table)),
    }
}

#[derive(Default)]
struct Flow {
    links: HashMap<Place, Vec<Place>>,
    builds: Vec<Place>,
    callers: HashMap<usize, BTreeSet<usize>>,
    indirect: HashSet<usize>,
}

impl Flow {
    fn discover(module: &Module, table: Type, row: Type) -> Self {
        let relevant = |ty| ty == table || ty == row;
        let mut flow = Flow::default();
        for (id, f) in module.functions.iter().chain([&module.entry]).enumerate() {
            ir::walk_nodes(&f.body, &mut |node, _| match node {
                ir::Node::Statement(Statement::Move(dst, src)) if relevant(f.locals[*dst]) => {
                    flow.link(Place::Local(id, *dst), Place::Local(id, *src));
                }
                ir::Node::Statement(Statement::Assign(dst, value)) if relevant(value.ty) => {
                    flow.store(Place::Local(id, *dst), id, value, table);
                }
                ir::Node::Statement(Statement::Return(value)) if relevant(value.ty) => {
                    flow.store(Place::Result(id), id, value, table);
                }
                ir::Node::Expression(expr) => match &expr.kind {
                    ExprKind::Call(target, args)
                        if relevant(expr.ty) || args.values.iter().any(|v| relevant(v.ty)) =>
                    {
                        flow.callers.entry(*target).or_default().insert(id);
                        for (&slot, &arg) in
                            module.functions[*target].params.iter().zip(&args.order)
                        {
                            let value = &args.values[arg];
                            if relevant(value.ty) {
                                flow.store(Place::Local(*target, slot), id, value, table);
                            }
                        }
                    }
                    ExprKind::Callable { function, .. }
                    | ExprKind::Construct {
                        initializer: function,
                        ..
                    }
                    | ExprKind::Builtin(Builtin::StaticFunction(function), _)
                    | ExprKind::Builtin(
                        Builtin::Process(
                            ir::ProcessOperation::Coroutine { function, .. }
                            | ir::ProcessOperation::ContextNew { function },
                            _,
                        ),
                        _,
                    ) => {
                        flow.indirect.insert(*function);
                        // A memoizing callable can expose its original through __wrapped__.
                        flow.indirect
                            .extend(module.types.original_cache_body(*function));
                    }
                    _ => {}
                },
                _ => {}
            });
        }

        flow
    }

    fn link(&mut self, a: Place, b: Place) {
        self.links.entry(a).or_default().push(b);
        self.links.entry(b).or_default().push(a);
    }

    fn components(&self, mut visit: impl FnMut(&HashSet<Place>)) {
        let mut visited = HashSet::new();
        for &build in &self.builds {
            if visited.contains(&build) {
                continue;
            }
            let mut selected = HashSet::new();
            let mut pending = vec![build];
            while let Some(place) = pending.pop() {
                if selected.insert(place)
                    && let Some(links) = self.links.get(&place)
                {
                    pending.extend(links);
                }
            }
            visited.extend(selected.iter().copied());
            visit(&selected);
        }
    }

    /// Discover only supported transfers. The rewrite rejects all other
    /// producers of a selected slot and all other consumers of selected values.
    fn store(&mut self, dst: Place, id: usize, mut value: &Expr, table: Type) {
        while let ExprKind::Scope { value: inner, .. } = &value.kind {
            value = inner;
        }
        if let Some(src) = source(id, value, table) {
            self.link(dst, src);
        } else if value.ty == table && matches!(&value.kind, ExprKind::List(v) if v.is_empty()) {
            self.builds.push(dst);
        }
    }
}

pub(crate) fn specialize(module: &mut Module) {
    flat::specialize(module);
    let functions = module.functions.iter().chain([&module.entry]);
    let Some((table, row)) = functions.flat_map(|f| &f.locals).find_map(|&table| {
        let row = module.types.element(table)?;
        let pair = module.types.element(row)?;
        (matches!(table, Type::List(_))
            && matches!(row, Type::List(_))
            && module.types.is_plain_tuple(pair)
            && module.types.fields(pair)?.as_slice() == [Type::Int, Type::Int])
        .then_some((table, row))
    }) else {
        return;
    };
    let flow = Flow::discover(module, table, row);
    flow.components(|selected| rewrite_group(module, &flow, selected, table, row));
}

fn rewrite_group(
    module: &mut Module,
    flow: &Flow,
    selected: &HashSet<Place>,
    table: Type,
    row: Type,
) {
    let mut touched = BTreeSet::new();
    for &place in selected {
        let (Place::Local(id, _) | Place::Result(id)) = place;
        touched.insert(id);
        let f = module.functions.get(id).unwrap_or(&module.entry);
        let ty = match place {
            Place::Local(_, slot) if f.params.contains(&slot) => f.locals[slot],
            Place::Local(..) => continue,
            Place::Result(_) => f.returns,
        };
        // The row index + owner pair cannot cross a function boundary. Table
        // parameters and results require every caller to use the packed layout.
        if ty != table || flow.indirect.contains(&id) {
            return;
        }
        if let Some(callers) = flow.callers.get(&id) {
            touched.extend(callers);
        }
    }
    let mut changes = Vec::new();
    for id in touched {
        let mut f = module.functions.get(id).unwrap_or(&module.entry).clone();
        let mut pass = Rewrite {
            module,
            selected,
            id,
            table,
            row,
            readonly: true,
            owners: vec![None; f.locals.len()],
            locals: &mut f.locals,
        };
        ir::walk_expressions(&f.body, &mut |expr| {
            if let ExprKind::Builtin(Builtin::Append, args) = &expr.kind {
                pass.readonly &= !pass.packed(&args[0]);
            } else if let ExprKind::Call(_, args) = &expr.kind {
                pass.readonly &= !args.values.iter().any(|arg| pass.packed(arg));
            }
        });
        for slot in 0..pass.owners.len() {
            if pass.locals[slot] == row && pass.selected_slot(slot) {
                pass.owners[slot] = Some(pass.temp(table));
                pass.locals[slot] = Type::Int;
            }
        }
        if pass.suite(&mut f.body).is_none() {
            return;
        }
        changes.push((id, f));
    }
    for (id, f) in changes {
        if id == module.functions.len() {
            module.entry = f;
        } else {
            module.functions[id] = f;
        }
    }
}

struct Rewrite<'a> {
    // The table cannot escape through a global or indirect call. An index may
    // borrow its row buffer only if this function cannot mutate or pass it on.
    readonly: bool,
    table: Type,
    row: Type,
    owners: Vec<Option<usize>>,
    locals: &'a mut Vec<Type>,
    id: usize,
    module: &'a Module,
    selected: &'a HashSet<Place>,
}

fn call(op: Op, args: Vec<Expr>, ty: Type) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::PairTable(op), args),
    }
}

fn row_at(value: &Expr, table: Type) -> Option<(&Expr, &Expr)> {
    let ExprKind::Builtin(Builtin::ListGet(_) | Builtin::SequenceGetInBounds, args) = &value.kind
    else {
        return None;
    };
    let [receiver, at] = args.as_slice() else {
        return None;
    };
    (receiver.ty == table && at.ty == Type::Int).then_some((receiver, at))
}

fn local(value: &Expr) -> Option<usize> {
    match value.kind {
        ExprKind::Local(s) => Some(s),
        _ => None,
    }
}

impl Rewrite<'_> {
    fn selected_slot(&self, slot: usize) -> bool {
        self.selected.contains(&Place::Local(self.id, slot))
    }

    fn packed(&self, value: &Expr) -> bool {
        (value.ty == self.table || value.ty == self.row)
            && source(self.id, value, self.table)
                .is_some_and(|place| self.selected.contains(&place))
    }

    fn temp(&mut self, ty: Type) -> usize {
        let slot = self.locals.len();
        self.locals.push(ty);
        slot
    }

    fn owner(&self, slot: usize) -> Option<usize> {
        self.owners.get(slot).copied().flatten()
    }

    fn clear(&self, slots: &mut Vec<usize>) {
        slots.extend(
            slots
                .iter()
                .filter_map(|&s| self.owner(s))
                .collect::<Vec<_>>(),
        );
    }

    fn suite(&mut self, body: &mut Vec<Statement>) -> Option<()> {
        let mut i = 0;
        while i < body.len() {
            if let Some(replacement) = self.unpack(&body[i..]) {
                body.splice(i..i + 4, replacement);
                i += 3;
                continue;
            }
            let statement = &mut body[i];
            match statement {
                Statement::Assign(slot, value) if self.owner(*slot).is_some() => {
                    let (receiver, at) = row_at(value, self.table)?;
                    let (mut receiver, mut at) = (receiver.clone(), at.clone());
                    self.expression(&mut receiver, true)?;
                    self.expression(&mut at, false)?;
                    let temp = self.temp(self.table);
                    let owner = self.owner(*slot)?;
                    // Keep the original receiver through index evaluation and commit both
                    // parts of the row binding only after the bounds check succeeds.
                    *statement = Statement::Scope {
                        body: vec![
                            Statement::Assign(temp, receiver),
                            Statement::Assign(
                                *slot,
                                call(
                                    if self.readonly {
                                        Op::Snapshot(*slot)
                                    } else {
                                        Op::Index
                                    },
                                    vec![Expr::local(temp, self.table), at],
                                    Type::Int,
                                ),
                            ),
                            Statement::Move(owner, temp),
                        ],
                        clear: vec![temp],
                    };
                }
                Statement::Assign(slot, value) => {
                    self.expression(value, self.selected_slot(*slot))?
                }
                Statement::Return(value) => {
                    self.expression(value, self.selected.contains(&Place::Result(self.id)))?
                }
                Statement::Clear(slot) if self.owner(*slot).is_some() => {
                    *statement = Statement::Scope {
                        body: Vec::new(),
                        clear: vec![*slot, self.owner(*slot)?],
                    };
                }
                Statement::Move(dst, src)
                    if self.owner(*dst).is_some()
                        || self.owner(*src).is_some()
                        || self.selected_slot(*dst) != self.selected_slot(*src) =>
                {
                    return None;
                }
                Statement::IterNext {
                    iterator,
                    key,
                    value,
                    ready,
                    ..
                } if [Some(*iterator), Some(*key), *value, Some(*ready)]
                    .into_iter()
                    .flatten()
                    .any(|s| self.selected_slot(s)) =>
                {
                    return None;
                }
                _ => {
                    if let Statement::Scope { clear, .. } = statement {
                        self.clear(clear);
                    }
                    let mut ok = Some(());
                    ir::statement_children_mut(statement, |child| {
                        if ok.is_some() {
                            ok = match child {
                                ChildMut::Expression(v) => self.expression(v, false),
                                ChildMut::Suite(b) => self.suite(b),
                            }
                        }
                    });
                    ok?;
                }
            }
            i += 1;
        }
        Some(())
    }

    /// Only remove the compiler's immediate complete tuple unpack. No tuple can
    /// be stored, compared by identity, or passed to another function here.
    fn unpack(&self, body: &[Statement]) -> Option<[Statement; 3]> {
        let [
            Statement::Assign(tmp, element),
            Statement::Assign(a, first),
            Statement::Assign(b, second),
            Statement::Clear(done),
            ..,
        ] = body
        else {
            return None;
        };
        let ExprKind::Builtin(Builtin::SequenceGetInBounds, args) = &element.kind else {
            return None;
        };
        let [row, at] = args.as_slice() else {
            return None;
        };
        let r = local(row)?;
        let owner = self.owner(r)?;
        let cursor = local(at)?;
        if done != tmp || cursor == *a || cursor == *b || row.ty != self.row || at.ty != Type::Int {
            return None;
        }
        let field = |e: &Expr, i| matches!(&e.kind, ExprKind::Field(record,n) if *n == i && local(record) == Some(*tmp));
        if !field(first, 0) || !field(second, 1) {
            return None;
        }
        let get = |i| {
            call(
                if self.readonly {
                    Op::ViewField(r, i)
                } else {
                    Op::Field(i)
                },
                vec![
                    Expr::local(owner, self.table),
                    Expr::local(r, Type::Int),
                    at.clone(),
                ],
                Type::Int,
            )
        };
        Some([
            Statement::Assign(*a, get(0)),
            Statement::Assign(*b, get(1)),
            Statement::Clear(*tmp),
        ])
    }

    fn expression(&mut self, value: &mut Expr, expect_packed: bool) -> Option<()> {
        if (expect_packed && value.ty != self.table) || (!expect_packed && self.packed(value)) {
            return None;
        }
        match &mut value.kind {
            ExprKind::Local(slot) if expect_packed => {
                return self.selected_slot(*slot).then_some(());
            }
            ExprKind::List(items) if expect_packed && items.is_empty() => {
                *value = call(Op::New, Vec::new(), self.table);
                return Some(());
            }
            ExprKind::Call(target, args) => {
                if expect_packed != self.selected.contains(&Place::Result(*target)) {
                    return None;
                }
                // Inspect the binding permutation without reordering evaluation.
                let module = self.module;
                for (&slot, &index) in module.functions[*target].params.iter().zip(&args.order) {
                    let packed = self.selected.contains(&Place::Local(*target, slot));
                    self.expression(&mut args.values[index], packed)?;
                }
                return Some(());
            }
            ExprKind::Scope {
                body,
                value: result,
                clear,
            } => {
                self.clear(clear);
                self.suite(body)?;
                return self.expression(result, expect_packed);
            }
            ExprKind::Builtin(Builtin::Append, args) => {
                let [receiver, item] = args.as_mut_slice() else {
                    return None;
                };
                if receiver.ty == self.table && self.packed(receiver) {
                    if !matches!(&item.kind, ExprKind::List(v) if v.is_empty() && item.ty == self.row)
                    {
                        return None;
                    }
                    self.expression(receiver, true)?;
                    *value = call(Op::AddRow, vec![receiver.clone()], Type::None);
                    return Some(());
                }
                if receiver.ty == self.row && self.packed(receiver) {
                    let ExprKind::Tuple(fields) = &mut item.kind else {
                        return None;
                    };
                    let [x, y] = fields.as_mut_slice() else {
                        return None;
                    };
                    let (source, index) = row_at(receiver, self.table)?;
                    let (mut source, mut index) = (source.clone(), index.clone());
                    self.expression(&mut source, true)?;
                    self.expression(&mut index, false)?;
                    self.expression(x, false)?;
                    self.expression(y, false)?;
                    let direct = local(&source).is_some_and(|slot| {
                        [&index, &*x, &*y]
                            .into_iter()
                            .all(|arg| ir::expression_preserves_local(arg, slot))
                    });
                    let temp = (!direct).then(|| self.temp(self.table));
                    let table = temp.map_or_else(|| source.clone(), |s| Expr::local(s, self.table));
                    let at = call(Op::Index, vec![table.clone(), index], Type::Int);
                    let push = call(Op::Push, vec![table, at, x.clone(), y.clone()], Type::None);
                    *value = if let Some(temp) = temp {
                        Expr {
                            ty: Type::None,
                            kind: ExprKind::Scope {
                                body: vec![Statement::Assign(temp, source)],
                                value: Box::new(push),
                                clear: vec![temp],
                            },
                        }
                    } else {
                        push
                    };
                    return Some(());
                }
            }
            ExprKind::Builtin(Builtin::Len, args) => {
                let [source] = args.as_mut_slice() else {
                    return None;
                };
                if source.ty == self.table && self.packed(source) {
                    self.expression(source, true)?;
                    *value = call(Op::Len, vec![source.clone()], Type::Int);
                    return Some(());
                }
                if source.ty == self.row && self.packed(source) {
                    let r = local(source)?;
                    *value = call(
                        if self.readonly {
                            Op::ViewLen(r)
                        } else {
                            Op::RowLen
                        },
                        vec![
                            Expr::local(self.owner(r)?, self.table),
                            Expr::local(r, Type::Int),
                        ],
                        Type::Int,
                    );
                    return Some(());
                }
            }
            ExprKind::BooleanValue(_, _, _, Some(predicate))
                if self.selected_slot(predicate.receiver) =>
            {
                return None;
            }
            ExprKind::Bind(slot, _) if self.selected_slot(*slot) => {
                return None;
            }
            _ => {}
        }
        if expect_packed {
            return None;
        }
        let mut ok = Some(());
        ir::children_mut(value, |child| {
            if ok.is_some() {
                ok = self.expression(child, false);
            }
        });
        ok
    }
}

#[cfg(test)]
mod tests {
    fn compile(source: &str) -> String {
        crate::compile(source, &crate::CompileOptions::default()).unwrap()
    }

    #[test]
    fn flat_rows_keep_a_snapshot_only_for_single_field_observers() {
        let source = r#"
def total(n: int) -> int:
    items: list[tuple[int, int]] = []
    for i in range(n):
        items.append((-i, i + 2))
    a = items
    a.sort(reverse=True)
    value = 0
    for row in items:
        value += row[1]
    return value
print(total(3))
"#;
        let op = "@imre_pair_table_sort_row(";
        let packed = compile(source);
        assert!(packed.contains(&format!("call i32 {op}")));
        assert!(packed.contains("call i64 @imre_pair_table_field("));
        for action in [
            "value += row[0] + row[1]",
            "print(row[1], row)",
            "print(row[1], a[0])",
        ] {
            let escaped = compile(&source.replace("value += row[1]", action));
            assert!(!escaped.contains(&format!("call i32 {op}")), "{action}");
        }
    }

    #[test]
    fn independent_rows_can_be_unused_or_live_across_calls() {
        let source = r#"
def count(row: list[tuple[int, int]]) -> int:
    return len(row)

def read(table: list[list[tuple[int, int]]]) -> int:
    scratch: list[tuple[int, int]] = []
    scratch.append((3, 4))
    total = count(scratch)
    for a, b in table[0]:
        total += a + b
    return total

def main() -> None:
    unused: list[tuple[int, int]] = []
    table: list[list[tuple[int, int]]] = []
    table.append([])
    table[0].append((1, 2))
    print(read(table))
main()
"#;
        let llvm = compile(source);
        assert_eq!(llvm.matches("call ptr @imre_pair_table_new(").count(), 1);
        assert!(llvm.contains("call i64 @imre_pair_table_view("));
        // An ordinary row can cross this boundary, but a packed row cannot.
        let escaped = source.replace(
            "total = count(scratch)",
            "total = count(scratch)\n    if total > 0:\n        total += count(table[0])",
        );
        assert!(!compile(&escaped).contains("call ptr @imre_pair_table_new("));
    }

    #[test]
    fn a_shared_parameter_links_only_its_own_callers_and_aliases() {
        let source = r#"
def use(left: list[list[tuple[int, int]]], right: list[list[tuple[int, int]]]) -> int:
    saved = right[0]
    print(saved is right[0])
    return len(left)

def main() -> None:
    a: list[list[tuple[int, int]]] = []
    b: list[list[tuple[int, int]]] = []
    alias = a
    alias.append([])
    b.append([])
    print(use(right=b, left=a))
main()
"#;
        assert_eq!(
            compile(source)
                .matches("call ptr @imre_pair_table_new(")
                .count(),
            1
        );
        let joined = source.replace(
            "print(use(right=b, left=a))",
            "print(use(right=b, left=a))\n    print(use(b, alias))",
        );
        assert!(!compile(&joined).contains("call ptr @imre_pair_table_new("));
        let shared_row = source.replace("b.append([])", "b.append(alias[0])");
        assert!(!compile(&shared_row).contains("call ptr @imre_pair_table_new("));
    }

    #[test]
    fn an_indirect_caller_keeps_the_result_layout_ordinary() {
        let source = r#"
from typing import Callable

def fresh() -> list[list[tuple[int, int]]]:
    table: list[list[tuple[int, int]]] = []
    table.append([])
    return table

def indirect(make: Callable[[], list[list[tuple[int, int]]]]) -> int:
    return len(make())

def main() -> None:
    table = fresh()
    print(len(table), indirect(fresh))
main()
"#;
        assert!(!compile(source).contains("call ptr @imre_pair_table_new("));
    }

    #[test]
    fn escaping_rows_keep_normal_identity_and_readers_use_a_stable_view() {
        let packed = compile(include_str!(
            "../../../tests/fixtures/containers/packed_pair_table.py"
        ));
        assert!(packed.contains("call ptr @imre_pair_table_new("));
        assert!(packed.contains("call i64 @imre_pair_table_view("));
        let escaped = compile(include_str!(
            "../../../tests/fixtures/containers/pair_table_identity.py"
        ));
        assert!(!escaped.contains("call ptr @imre_pair_table_new("));
    }
}
