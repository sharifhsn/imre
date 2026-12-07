//! Column (struct-of-arrays) replacement for private lists of tuples.
//!
//! A *family* is a set of list-of-tuple locals connected only by local copies
//! and moves. When no member escapes, the list of `k`-tuples is replaced by `k`
//! parallel lists, one per tuple field. Every family member `s` becomes `k`
//! locals `s_0..s_k`; copies copy all `k` references, so aliases keep sharing
//! the same (column) list objects and mutation through one alias stays visible
//! through all of them.
//!
//! Accepted occurrences of a member `s` (anything else rejects the family):
//! - `s = []` (an empty list display), `s = t`, `move s <- t`, and
//!   `s = scope{ ...; => t }` with `t` in the family;
//! - `len(s)`, and `bool(s)` when some field is not an int;
//! - `s[i][j]` (a field read of a list read; reads column `j` directly);
//! - `s.append((e_0, ..., e_k))` as a statement, with a tuple display argument;
//! - `t = s[i]` (`ListGet` or `SequenceGetInBounds`) where `i` is a local or an
//!   integer literal, so it can be re-read without side effects;
//! - `clear s` and scope cleanup lists.
//!
//! Soundness:
//! - All column lists always have equal length: they are created together
//!   empty, and only `append` (which appends to every column, after every
//!   element was evaluated in source order) grows them. Hence `len` and index
//!   checks on column 0 decide exactly as on the original list, and reads of
//!   the other columns at the same index succeed whenever column 0's did.
//! - The original list never escapes (no call, return, store, iteration,
//!   comparison, display or identity test sees it), so nobody can observe the
//!   missing list object or its tuple elements.
//! - `t = s[i]` produces a tuple display of the column elements. The tuple is
//!   a fresh object rather than the stored one; this is only unobservable
//!   because the family's elements can only be read this way and the tuple
//!   scalarizer only removes `t` when `t` itself never escapes. When `t`
//!   escapes, a fresh equal tuple is still distinguishable by `is` from a
//!   second read of the same slot, so we require `t` to be scalarizable:
//!   its only uses are field reads, `len` and cleanup (checked here).
//! - Element references move into the columns unchanged, so element identity
//!   and mutability are preserved.

use std::collections::HashMap;

use crate::ir::{
    Builtin, ChildMut, Expr, ExprKind, Function, Module, Statement, Type, children,
    children_mut, statement_children_mut,
};

struct Family {
    fields: Vec<Type>,
    ok: bool,
}

/// Union-find over locals.
fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let (a, b) = (find(parent, a), find(parent, b));
    if a != b {
        parent[a] = b;
    }
}

fn local(expression: &Expr) -> Option<usize> {
    match expression.kind {
        ExprKind::Local(slot) => Some(slot),
        _ => None,
    }
}

fn pure_index(expression: &Expr) -> bool {
    matches!(expression.kind, ExprKind::Local(_) | ExprKind::Int(_))
}

fn is_get(builtin: &Builtin) -> bool {
    matches!(builtin, Builtin::ListGet(_) | Builtin::SequenceGetInBounds)
}

struct Analysis<'a> {
    member: &'a [bool],
    parent: &'a mut Vec<usize>,
    reject: Vec<usize>,
    /// Members whose truth value is read.
    truth: Vec<usize>,
}

impl Analysis<'_> {
    fn bad(&mut self, slot: usize) {
        if self.member[slot] {
            self.reject.push(slot);
        }
    }

    /// Any occurrence of a member in a general expression position escapes.
    fn expression(&mut self, expression: &Expr) {
        match &expression.kind {
            ExprKind::Local(slot) => self.bad(*slot),
            ExprKind::Bind(slot, value) => {
                self.bad(*slot);
                self.expression(value);
            }
            ExprKind::Scope { body, value, .. } => {
                self.block(body);
                self.expression(value);
            }
            ExprKind::Builtin(Builtin::Len, args)
                if args.len() == 1 && local(&args[0]).is_some_and(|s| self.member[s]) => {}
            ExprKind::Builtin(Builtin::Bool, args)
                if args.len() == 1 && local(&args[0]).is_some_and(|s| self.member[s]) =>
            {
                self.truth.push(local(&args[0]).unwrap());
            }
            ExprKind::Field(receiver, _)
                if let ExprKind::Builtin(builtin, args) = &receiver.kind
                    && is_get(builtin)
                    && args.len() == 2
                    && local(&args[0]).is_some_and(|s| self.member[s]) =>
            {
                self.expression(&args[1]);
            }
            _ => children(expression, |child| self.expression(child)),
        }
    }

    fn block(&mut self, body: &[Statement]) {
        for statement in body {
            self.statement(statement);
        }
    }

    fn statement(&mut self, statement: &Statement) {
        match statement {
            Statement::Assign(target, value) if self.member[*target] => match &value.kind {
                ExprKind::List(items) if items.is_empty() => {}
                ExprKind::Local(source) if self.member[*source] => {
                    union(self.parent, *target, *source);
                }
                ExprKind::Scope { body, value, .. }
                    if local(value).is_some_and(|s| self.member[s]) =>
                {
                    union(self.parent, *target, local(value).unwrap());
                    self.block(body);
                }
                _ => {
                    self.bad(*target);
                    self.expression(value);
                }
            },
            Statement::Assign(_, value) => match &value.kind {
                ExprKind::Builtin(builtin, args)
                    if is_get(builtin)
                        && args.len() == 2
                        && local(&args[0]).is_some_and(|s| self.member[s])
                        && pure_index(&args[1]) =>
                {
                    self.expression(&args[1]);
                }
                _ => self.expression(value),
            },
            Statement::Move(target, source) => {
                if self.member[*target] && self.member[*source] {
                    union(self.parent, *target, *source);
                } else {
                    self.bad(*target);
                    self.bad(*source);
                }
            }
            Statement::Clear(_) => {}
            Statement::Expr(value) => match &value.kind {
                ExprKind::Builtin(Builtin::Append, args)
                    if args.len() == 2
                        && local(&args[0]).is_some_and(|s| self.member[s])
                        && matches!(args[1].kind, ExprKind::Tuple(_)) =>
                {
                    self.expression(&args[1]);
                }
                _ => self.expression(value),
            },
            Statement::IterNext {
                iterator,
                key,
                value,
                ready,
                ..
            } => {
                for slot in [Some(*iterator), Some(*key), *value, Some(*ready)]
                    .into_iter()
                    .flatten()
                {
                    self.bad(slot);
                }
            }
            Statement::For { target, .. } => {
                self.bad(*target);
                self.children(statement);
            }
            Statement::ContainerFor(input) => {
                self.bad(input.target);
                for slot in input.slots {
                    self.bad(slot);
                }
                self.children(statement);
            }
            Statement::Match(_, cases) => {
                for case in cases {
                    for &slot in &case.captures {
                        self.bad(slot);
                    }
                }
                self.children(statement);
            }
            Statement::With { binding, .. } => {
                if let Some(binding) = binding {
                    self.bad(binding.entered);
                }
                self.children(statement);
            }
            Statement::Try { handlers, .. } => {
                for handler in handlers {
                    if let Some(slot) = handler.name {
                        self.bad(slot);
                    }
                }
                self.children(statement);
            }
            _ => self.children(statement),
        }
    }

    fn children(&mut self, statement: &Statement) {
        statement.operands(|value| self.expression(value));
        statement.suites(|body| self.block(body));
    }
}

/// Tuple-local uses other than field reads, `len` and cleanup escape.
fn tuple_escapes(function: &Function, slot: usize) -> bool {
    let mut escapes = false;
    fn visit(expression: &Expr, slot: usize, escapes: &mut bool) {
        match &expression.kind {
            ExprKind::Local(s) if *s == slot => *escapes = true,
            ExprKind::Bind(s, _) if *s == slot => *escapes = true,
            ExprKind::Field(receiver, _) if local(receiver) == Some(slot) => {}
            ExprKind::Builtin(Builtin::Len, args)
                if args.len() == 1 && local(&args[0]) == Some(slot) => {}
            ExprKind::Scope { body, value, .. } => {
                for statement in body {
                    statement_visit(statement, slot, escapes);
                }
                visit(value, slot, escapes);
            }
            _ => children(expression, |child| visit(child, slot, escapes)),
        }
    }
    fn statement_visit(statement: &Statement, slot: usize, escapes: &mut bool) {
        match statement {
            Statement::Move(a, b) if *a == slot || *b == slot => *escapes = true,
            Statement::IterNext {
                iterator,
                key,
                value,
                ready,
                ..
            } if [*iterator, *key, *ready].contains(&slot) || *value == Some(slot) => {
                *escapes = true
            }
            Statement::For { target, .. } if *target == slot => *escapes = true,
            Statement::ContainerFor(input) if input.target == slot => *escapes = true,
            _ => {}
        }
        statement.operands(|value| visit(value, slot, escapes));
        statement.suites(|body| {
            for statement in body {
                statement_visit(statement, slot, escapes);
            }
        });
    }
    for statement in &function.body {
        statement_visit(statement, slot, &mut escapes);
    }
    escapes || function.params.contains(&slot)
}

/// Returns the number of families split in this function.
fn function(
    function: &mut Function,
    types: &crate::types::Types,
    class_fields: &[Vec<Type>],
    tuple_fields: &HashMap<Type, Vec<Type>>,
) -> usize {
    let n = function.locals.len();
    let mut member = vec![false; n];
    let mut fields_of = vec![None; n];
    for (slot, &ty) in function.locals.iter().enumerate() {
        if function.params.contains(&slot) || !matches!(ty, Type::List(_)) {
            continue;
        }
        let Some(element) = types.element(ty) else {
            continue;
        };
        let Some(fields) = tuple_fields.get(&element) else {
            continue;
        };
        if fields.is_empty() || types.may_own_file(ty, class_fields, true) {
            continue;
        }
        member[slot] = true;
        fields_of[slot] = Some(fields.clone());
    }
    if !member.iter().any(|&m| m) {
        return 0;
    }
    let mut parent = (0..n).collect::<Vec<_>>();
    let mut analysis = Analysis {
        member: &member,
        parent: &mut parent,
        reject: Vec::new(),
        truth: Vec::new(),
    };
    analysis.block(&function.body);
    let Analysis { reject, truth, .. } = analysis;
    let mut families: HashMap<usize, Family> = HashMap::new();
    for slot in (0..n).filter(|&s| member[s]) {
        let root = find(&mut parent, slot);
        let fields = fields_of[slot].clone().unwrap();
        let family = families.entry(root).or_insert(Family {
            fields: fields.clone(),
            ok: true,
        });
        family.ok &= family.fields == fields;
    }
    for slot in reject {
        let root = find(&mut parent, slot);
        families.get_mut(&root).unwrap().ok = false;
    }
    // Truth tests read a generic (non-int) column; see `truth_column`.
    for slot in truth {
        let root = find(&mut parent, slot);
        let family = families.get_mut(&root).unwrap();
        family.ok &= family.fields.iter().any(|&field| field != Type::Int);
    }
    // Reads must feed scalarizable tuple locals of the same layout.
    {
        let mut reads = Vec::new();
        collect_reads(&function.body, &member, &mut reads);
        for (target, list) in reads {
            let root = find(&mut parent, list);
            if !matches!(function.locals[target], Type::Tuple(_))
                || tuple_escapes(function, target)
            {
                families.get_mut(&root).unwrap().ok = false;
            }
        }
    }
    // Columns per member of an accepted family.
    let mut columns: Vec<Option<Vec<usize>>> = vec![None; n];
    let mut elements_of = HashMap::new();
    let mut split = 0;
    let mut roots_done = std::collections::HashSet::new();
    for slot in 0..n {
        if !member[slot] {
            continue;
        }
        let root = find(&mut parent, slot);
        let family = &families[&root];
        if !family.ok {
            continue;
        }
        if roots_done.insert(root) {
            split += 1;
        }
        let fields = family.fields.clone();
        columns[slot] = Some(
            fields
                .into_iter()
                .map(|field| {
                    function.locals.push(types.list(field));
                    elements_of.insert(function.locals.len() - 1, field);
                    function.locals.len() - 1
                })
                .collect(),
        );
        function.locals[slot] = Type::None;
    }
    if split > 0 {
        rewrite_block(&mut function.body, &mut function.locals, &columns, &elements_of);
    }
    split
}

fn collect_reads(body: &[Statement], member: &[bool], out: &mut Vec<(usize, usize)>) {
    crate::ir::walk_statements(body, &mut |statement| {
        if let Statement::Assign(target, value) = statement
            && let ExprKind::Builtin(builtin, args) = &value.kind
            && is_get(builtin)
            && args.len() == 2
            && let Some(list) = local(&args[0])
            && member[list]
        {
            out.push((*target, list));
        }
    });
}

fn rewrite_block(
    body: &mut Vec<Statement>,
    locals: &mut Vec<Type>,
    columns: &[Option<Vec<usize>>],
    elements_of: &HashMap<usize, Type>,
) {
    let mut output = Vec::with_capacity(body.len());
    for mut statement in std::mem::take(body) {
        statement_children_mut(&mut statement, |child| match child {
            ChildMut::Expression(value) => rewrite_expression(value, locals, columns, elements_of),
            ChildMut::Suite(body) => rewrite_block(body, locals, columns, elements_of),
        });
        if let Statement::Scope { clear, .. } = &mut statement {
            expand_clear(clear, columns);
        }
        match statement {
            Statement::Assign(target, value) if let Some(cols) = &columns[target] => {
                match value.kind {
                    ExprKind::List(_) => {
                        for &c in cols {
                            output.push(Statement::Assign(
                                c,
                                Expr {
                                    ty: locals[c],
                                    kind: ExprKind::List(Vec::new()),
                                },
                            ));
                        }
                    }
                    ExprKind::Local(source) => {
                        let sources = columns[source].as_ref().unwrap();
                        for (&c, &s) in cols.iter().zip(sources) {
                            output.push(Statement::Assign(c, Expr::local(s, locals[s])));
                        }
                    }
                    ExprKind::Scope {
                        mut body,
                        value,
                        clear,
                    } => {
                        let source = local(&value).unwrap();
                        let sources = columns[source].as_ref().unwrap();
                        for (&c, &s) in cols.iter().zip(sources) {
                            body.push(Statement::Assign(c, Expr::local(s, locals[s])));
                        }
                        output.push(Statement::Scope { body, clear });
                    }
                    _ => unreachable!("checked family definition"),
                }
            }
            Statement::Move(target, source) if let Some(cols) = &columns[target] => {
                let sources = columns[source].as_ref().unwrap();
                for (&c, &s) in cols.iter().zip(sources) {
                    output.push(Statement::Move(c, s));
                }
            }
            Statement::Clear(slot) if let Some(cols) = &columns[slot] => {
                output.extend(cols.iter().map(|&c| Statement::Clear(c)));
            }
            Statement::Expr(Expr {
                kind: ExprKind::Builtin(Builtin::Append, args),
                ty,
            }) if local(&args[0]).is_some_and(|s| columns[s].is_some()) => {
                let cols = columns[local(&args[0]).unwrap()].clone().unwrap();
                let [_, tuple] = <[Expr; 2]>::try_from(args).ok().unwrap();
                let ExprKind::Tuple(elements) = tuple.kind else {
                    unreachable!("checked tuple append")
                };
                // Evaluate every element (source order) before any append.
                let mut staged = Vec::new();
                let mut temps = Vec::new();
                for element in elements {
                    let temp = locals.len();
                    locals.push(element.ty);
                    temps.push(temp);
                    staged.push(Statement::Assign(temp, element));
                }
                for (&c, &t) in cols.iter().zip(&temps) {
                    staged.push(Statement::Expr(Expr {
                        ty,
                        kind: ExprKind::Builtin(
                            Builtin::Append,
                            vec![Expr::local(c, locals[c]), Expr::local(t, locals[t])],
                        ),
                    }));
                }
                output.push(Statement::Scope {
                    body: staged,
                    clear: temps,
                });
            }
            Statement::Assign(target, ref value)
                if let ExprKind::Builtin(builtin, args) = &value.kind
                    && is_get(builtin)
                    && args.len() == 2
                    && local(&args[0]).is_some_and(|s| columns[s].is_some()) =>
            {
                let cols = columns[local(&args[0]).unwrap()].as_ref().unwrap();
                let elements = cols
                    .iter()
                    .map(|&c| {
                        let column_ty = locals[c];
                        Expr {
                            ty: elements_of[&c],
                            kind: ExprKind::Builtin(
                                column_get(builtin, column_ty),
                                vec![Expr::local(c, column_ty), args[1].clone()],
                            ),
                        }
                    })
                    .collect::<Vec<_>>();
                let ty = value.ty;
                output.push(Statement::Assign(
                    target,
                    Expr {
                        ty,
                        kind: ExprKind::Tuple(elements),
                    },
                ));
            }
            statement => output.push(statement),
        }
    }
    *body = output;
}

/// Truth tests take a generic list operand: the first non-int column.
fn truth_column(cols: &[usize], elements_of: &HashMap<usize, Type>) -> usize {
    *cols
        .iter()
        .find(|c| elements_of[c] != Type::Int)
        .expect("checked: family has a non-int field")
}

/// The in-bounds read contract covers generic lists only; an int column
/// (`ListInt`) uses the checked read, which cannot fail at an index that was
/// already in bounds for column 0 (all columns have equal length).
fn column_get(builtin: &Builtin, column: Type) -> Builtin {
    match builtin {
        Builtin::SequenceGetInBounds if column == Type::ListInt => Builtin::ListGet(None),
        other => other.clone(),
    }
}

fn rewrite_expression(
    expression: &mut Expr,
    locals: &mut Vec<Type>,
    columns: &[Option<Vec<usize>>],
    elements_of: &HashMap<usize, Type>,
) {
    match &mut expression.kind {
        ExprKind::Scope { body, value, clear } => {
            rewrite_block(body, locals, columns, elements_of);
            rewrite_expression(value, locals, columns, elements_of);
            expand_clear(clear, columns);
        }
        ExprKind::Builtin(Builtin::Len, args)
            if args.len() == 1 && local(&args[0]).is_some_and(|s| columns[s].is_some()) =>
        {
            let c = columns[local(&args[0]).unwrap()].as_ref().unwrap()[0];
            args[0] = Expr::local(c, locals[c]);
        }
        ExprKind::Builtin(Builtin::Bool, args)
            if args.len() == 1 && local(&args[0]).is_some_and(|s| columns[s].is_some()) =>
        {
            let cols = columns[local(&args[0]).unwrap()].as_ref().unwrap();
            let c = truth_column(cols, elements_of);
            args[0] = Expr::local(c, locals[c]);
        }
        // `s[i][j]` reads column j directly; `i` is evaluated once, as before,
        // and the read fails exactly when the original read would (equal lengths).
        ExprKind::Field(receiver, field)
            if let ExprKind::Builtin(builtin, args) = &receiver.kind
                && is_get(builtin)
                && args.len() == 2
                && local(&args[0]).is_some_and(|s| columns[s].is_some()) =>
        {
            let c = columns[local(&args[0]).unwrap()].as_ref().unwrap()[*field];
            let ExprKind::Builtin(builtin, args) = std::mem::replace(&mut receiver.kind, ExprKind::None)
            else {
                unreachable!()
            };
            let [_, mut index] = <[Expr; 2]>::try_from(args).ok().unwrap();
            rewrite_expression(&mut index, locals, columns, elements_of);
            let column_ty = locals[c];
            expression.kind = ExprKind::Builtin(
                column_get(&builtin, column_ty),
                vec![Expr::local(c, column_ty), index],
            );
        }
        _ => children_mut(expression, |child| {
            rewrite_expression(child, locals, columns, elements_of)
        }),
    }
}

fn expand_clear(clear: &mut Vec<usize>, columns: &[Option<Vec<usize>>]) {
    *clear = clear
        .iter()
        .flat_map(|&slot| columns[slot].clone().unwrap_or_else(|| vec![slot]))
        .collect();
}

/// Split every accepted family in the module. Returns families split.
pub(super) fn split(module: &mut Module) -> usize {
    let tuple_fields = module.types.tuples().into_iter().collect::<HashMap<_, _>>();
    let mut total = 0;
    for f in module.functions.iter_mut().chain([&mut module.entry]) {
        total += function(f, &module.types, &module.class_fields, &tuple_fields);
    }
    total
}
