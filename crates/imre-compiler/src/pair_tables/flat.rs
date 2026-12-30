//! Sorted private lists can use one row of the packed table. Snapshot a
//! projected integer at the original read, so sorting, appending and alias
//! reassignment cannot change a value already extracted from the list.
use super::{Flow, Op, Place, call, local, row_at};
use crate::ir::{self, Builtin, ChildMut, Expr, ExprKind, Module, SortKeys, Statement, Type};
use std::collections::{HashMap, HashSet};

pub(super) fn specialize(module: &mut Module) {
    let Some((list, pair)) = module
        .functions
        .iter()
        .chain([&module.entry])
        .flat_map(|f| &f.locals)
        .find_map(|&ty| {
            let element = module.types.element(ty)?;
            (matches!(ty, Type::List(_))
                && module.types.is_plain_tuple(element)
                && module.types.fields(element)?.as_slice() == [Type::Int, Type::Int])
            .then_some((ty, element))
        })
    else {
        return;
    };
    let flow = Flow::discover(module, list, pair);
    flow.components(|selected| {
        let _ = rewrite(module, list, pair, selected);
    });
}

fn rewrite(module: &mut Module, list: Type, pair: Type, selected: &HashSet<Place>) -> Option<()> {
    let Place::Local(id, _) = *selected.iter().next()? else {
        return None;
    };
    let f = module.functions.get(id).unwrap_or(&module.entry);
    let mut lists = HashSet::new();
    let mut fields = HashMap::new();
    for &place in selected {
        let Place::Local(owner, slot) = place else {
            return None;
        };
        if owner != id || f.params.contains(&slot) {
            return None;
        }
        match f.locals[slot] {
            ty if ty == list => {
                lists.insert(slot);
            }
            ty if ty == pair => {
                fields.insert(slot, None);
            }
            _ => return None,
        }
    }
    if fields.is_empty() {
        return None;
    }
    // One scalar per observed tuple local. Multiple projections, an escape
    // of the tuple or any unsupported owner use keep the ordinary layout.
    let mut valid = true;
    let mut sorted = false;
    ir::walk_expressions(&f.body, &mut |expr| match &expr.kind {
        ExprKind::Field(row, at) => {
            if let Some(field) = local(row).and_then(|slot| fields.get_mut(&slot)) {
                valid &= *field.get_or_insert(*at) == *at;
            }
        }
        ExprKind::Builtin(Builtin::SortByKeys(SortKeys::Stored), args)
            if local(&args[0]).is_some_and(|s| lists.contains(&s)) =>
        {
            sorted = true
        }
        _ => {}
    });
    if !valid || !sorted || fields.values().any(Option::is_none) {
        return None;
    }
    let table = module.types.list(list);
    let mut f = f.clone();
    for &slot in &lists {
        f.locals[slot] = table;
    }
    for &slot in fields.keys() {
        f.locals[slot] = Type::Int;
    }
    let mut pass = Flat {
        lists,
        fields,
        list,
        table,
        locals: &mut f.locals,
    };
    pass.suite(&mut f.body)?;
    if id == module.functions.len() {
        module.entry = f;
    } else {
        module.functions[id] = f;
    }
    Some(())
}

struct Flat<'a> {
    lists: HashSet<usize>,
    fields: HashMap<usize, Option<usize>>,
    list: Type,
    table: Type,
    locals: &'a mut Vec<Type>,
}

impl Flat<'_> {
    fn selected(&self, slot: usize) -> bool {
        self.lists.contains(&slot) || self.fields.contains_key(&slot)
    }

    fn table(&self, expr: &Expr) -> Option<Expr> {
        let slot = local(expr)?;
        self.lists
            .contains(&slot)
            .then(|| Expr::local(slot, self.table))
    }

    fn new_list(&mut self) -> Expr {
        // Keep both allocations private until the row exists. A failing
        // append of the empty row must leave the original variable intact.
        let temp = self.locals.len();
        self.locals.push(self.table);
        let table = Expr::local(temp, self.table);
        Expr {
            ty: self.table,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(temp, call(Op::New, vec![], self.table)),
                    Statement::Expr(call(Op::AddRow, vec![table.clone()], Type::None)),
                ],
                value: Box::new(table),
                clear: vec![temp],
            },
        }
    }

    fn suite(&mut self, body: &mut [Statement]) -> Option<()> {
        for statement in body {
            match statement {
                Statement::Assign(slot, expr) if self.lists.contains(slot) => {
                    *expr = if matches!(&expr.kind, ExprKind::List(items) if items.is_empty()) {
                        self.new_list()
                    } else {
                        self.table(expr)?
                    };
                }
                Statement::Assign(slot, expr) if self.fields.contains_key(slot) => {
                    let (receiver, index) = row_at(expr, self.list)?;
                    let table = self.table(receiver)?;
                    let mut at = index.clone();
                    self.expression(&mut at)?;
                    let field = self.fields[slot]?;
                    *expr = call(
                        Op::Field(field),
                        vec![table, Expr::integer(0), at],
                        Type::Int,
                    );
                }
                Statement::Move(dst, src)
                    if self.fields.contains_key(dst)
                        || self.fields.contains_key(src)
                        || self.lists.contains(dst) != self.lists.contains(src) =>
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
                    .any(|s| self.selected(s)) =>
                {
                    return None;
                }
                _ => {
                    let mut ok = Some(());
                    ir::statement_children_mut(statement, |child| {
                        if ok.is_some() {
                            ok = match child {
                                ChildMut::Expression(v) => self.expression(v),
                                ChildMut::Suite(s) => self.suite(s),
                            };
                        }
                    });
                    ok?;
                }
            }
        }
        Some(())
    }

    fn expression(&mut self, value: &mut Expr) -> Option<()> {
        match &mut value.kind {
            ExprKind::Local(slot) | ExprKind::Bind(slot, _) if self.selected(*slot) => return None,
            ExprKind::BooleanValue(_, _, _, Some(test)) if self.selected(test.receiver) => {
                return None;
            }
            ExprKind::Scope { body, value, .. } => {
                self.suite(body)?;
                return self.expression(value);
            }
            ExprKind::Field(row, _) if local(row).is_some_and(|i| self.fields.contains_key(&i)) => {
                *value = Expr::local(local(row)?, Type::Int);
                return Some(());
            }
            ExprKind::Builtin(op, args) => {
                if let Some(table) = args.first().and_then(|arg| self.table(arg)) {
                    *value = match (op, args.as_mut_slice()) {
                        (Builtin::Len, [_]) => {
                            call(Op::RowLen, vec![table, Expr::integer(0)], Type::Int)
                        }
                        (Builtin::Append, [_, item]) => {
                            let ExprKind::Tuple(parts) = &mut item.kind else {
                                return None;
                            };
                            let [a, b] = parts.as_mut_slice() else {
                                return None;
                            };
                            self.expression(a)?;
                            self.expression(b)?;
                            call(
                                Op::Push,
                                vec![table, Expr::integer(0), a.clone(), b.clone()],
                                Type::None,
                            )
                        }
                        (Builtin::SortByKeys(SortKeys::Stored), [values, keys, reverse])
                            if local(values) == local(keys) =>
                        {
                            self.expression(reverse)?;
                            call(
                                Op::SortRow,
                                vec![table, Expr::integer(0), reverse.clone()],
                                Type::None,
                            )
                        }
                        _ => return None,
                    };
                    return Some(());
                }
            }
            _ => {}
        }
        let mut ok = Some(());
        ir::children_mut(value, |child| {
            if ok.is_some() {
                ok = self.expression(child);
            }
        });
        ok
    }
}
