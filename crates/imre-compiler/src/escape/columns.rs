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
//! - `clear s` and scope cleanup lists;
//! - `g(..., s, ...)` passing `s` to a formal of a direct callee `g` that is
//!   *column-capable* for the same tuple layout (see below).
//!
//! Interprocedural columns. A formal `f` of function `g` is column-capable
//! when `g`'s family containing that parameter is accepted by the same rules
//! (with the parameter as its only external definition). Capability is a
//! least fixpoint over the call graph, starting from "nothing is capable", so
//! recursion through a list parameter stays rejected. A call that passes split
//! families to formals `S` is retargeted to a clone `g_S` whose formals in `S`
//! are replaced by the `k` column lists; the original `g` stays for every
//! other caller (including callers that pass heap-allocated lists). Extra
//! column arguments are plain local reads appended after the written
//! arguments; callers with binding expressions (`:=`) never pass columns, so
//! no argument can rebind them in between.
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
//! - Across calls, the column lists themselves are passed by reference, so the
//!   callee appends to and reads exactly the caller's columns: equal lengths
//!   and mutation visibility hold across the call. A callee can only accept the
//!   columns if its own use of the parameter is non-escaping, which makes the
//!   whole caller/callee family non-escaping.

use std::collections::HashMap;

use crate::ir::{
    Builtin, ChildMut, Expr, ExprKind, Function, Module, Statement, Type, children, children_mut,
    statement_children_mut,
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

/// `[function][formal]`: the tuple layout a formal accepts as columns.
type Capable = Vec<Vec<Option<Vec<Type>>>>;

struct Analysis<'a> {
    member: &'a [bool],
    parent: &'a mut Vec<usize>,
    reject: Vec<usize>,
    /// Members whose truth value is read.
    truth: Vec<usize>,
    capable: &'a Capable,
    /// False when the function has binding expressions; see module docs.
    calls_ok: bool,
    /// Members passed to a capable formal, with the layout that formal needs.
    call_args: Vec<(usize, Vec<Type>)>,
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
            ExprKind::Call(callee, args) => {
                let capable: &Capable = self.capable;
                for (index, value) in args.values.iter().enumerate() {
                    let formal = args.order.iter().position(|&i| i == index);
                    let wanted =
                        formal.and_then(|formal| capable.get(*callee)?.get(formal)?.as_ref());
                    match (local(value), wanted) {
                        (Some(slot), Some(fields)) if self.member[slot] && self.calls_ok => {
                            self.call_args.push((slot, fields.clone()));
                        }
                        _ => self.expression(value),
                    }
                }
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

struct Ctx<'a> {
    types: &'a crate::types::Types,
    class_fields: &'a [Vec<Type>],
    tuple_fields: &'a HashMap<Type, Vec<Type>>,
}

impl Ctx<'_> {
    /// Field layout of a list-of-tuples type that may be split.
    fn layout(&self, ty: Type) -> Option<Vec<Type>> {
        if !matches!(ty, Type::List(_)) {
            return None;
        }
        let fields = self.tuple_fields.get(&self.types.element(ty)?)?;
        (!fields.is_empty() && !self.types.may_own_file(ty, self.class_fields, true))
            .then(|| fields.clone())
    }
}

struct Analyzed {
    member: Vec<bool>,
    parent: Vec<usize>,
    families: HashMap<usize, Family>,
}

impl Analyzed {
    fn accepted(&mut self, slot: usize) -> Option<&Family> {
        if !self.member[slot] {
            return None;
        }
        let root = find(&mut self.parent, slot);
        self.families.get(&root).filter(|family| family.ok)
    }
}

/// Families of list-of-tuple locals; `allowed` parameters may be members.
fn analyze(function: &Function, allowed: &[usize], ctx: &Ctx, capable: &Capable) -> Analyzed {
    let n = function.locals.len();
    let mut member = vec![false; n];
    let mut fields_of = vec![None; n];
    for (slot, &ty) in function.locals.iter().enumerate() {
        if function.params.contains(&slot) && !allowed.contains(&slot) {
            continue;
        }
        if let Some(fields) = ctx.layout(ty) {
            member[slot] = true;
            fields_of[slot] = Some(fields);
        }
    }
    for &slot in allowed {
        debug_assert!(member[slot], "seeded parameters have a splittable layout");
    }
    let mut parent = (0..n).collect::<Vec<_>>();
    let mut families: HashMap<usize, Family> = HashMap::new();
    if !member.iter().any(|&m| m) {
        return Analyzed {
            member,
            parent,
            families,
        };
    }
    let mut analysis = Analysis {
        member: &member,
        parent: &mut parent,
        reject: Vec::new(),
        truth: Vec::new(),
        capable,
        calls_ok: !function.has_expression_bindings(),
        call_args: Vec::new(),
    };
    analysis.block(&function.body);
    let Analysis {
        reject,
        truth,
        call_args,
        ..
    } = analysis;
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
    // A capable formal accepts exactly its own layout.
    for (slot, fields) in call_args {
        let root = find(&mut parent, slot);
        let family = families.get_mut(&root).unwrap();
        family.ok &= family.fields == fields;
    }
    // Reads must feed scalarizable tuple locals of the same layout.
    let mut reads = Vec::new();
    collect_reads(&function.body, &member, &mut reads);
    for (target, list) in reads {
        let root = find(&mut parent, list);
        if !matches!(function.locals[target], Type::Tuple(_)) || tuple_escapes(function, target) {
            families.get_mut(&root).unwrap().ok = false;
        }
    }
    Analyzed {
        member,
        parent,
        families,
    }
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

/// Least fixpoint of column-capable formals.
fn capabilities(functions: &[Function], ctx: &Ctx) -> Capable {
    let mut capable: Capable = functions
        .iter()
        .map(|function| vec![None; function.params.len()])
        .collect();
    loop {
        let mut changed = false;
        for (id, function) in functions.iter().enumerate() {
            for (formal, &slot) in function.params.iter().enumerate() {
                if capable[id][formal].is_some() || ctx.layout(function.locals[slot]).is_none() {
                    continue;
                }
                let mut analyzed = analyze(function, &[slot], ctx, &capable);
                if let Some(family) = analyzed.accepted(slot) {
                    capable[id][formal] = Some(family.fields.clone());
                    changed = true;
                }
            }
        }
        if !changed {
            return capable;
        }
    }
}

/// Formals of `args` fed by split members, with those members' columns.
fn split_formals(
    args: &crate::ir::CallArgs,
    columns: &[Option<Vec<usize>>],
) -> Vec<(usize, Vec<usize>)> {
    args.order
        .iter()
        .enumerate()
        .filter_map(|(formal, &index)| {
            let slot = local(&args.values[index])?;
            Some((formal, columns.get(slot)?.clone()?))
        })
        .collect()
}

fn calls_needing_clones(
    body: &[Statement],
    columns: &[Option<Vec<usize>>],
    out: &mut Vec<(usize, Vec<usize>)>,
) {
    crate::ir::walk_expressions(body, &mut |value| {
        if let ExprKind::Call(callee, args) = &value.kind {
            let formals = split_formals(args, columns)
                .into_iter()
                .map(|(formal, _)| formal)
                .collect::<Vec<_>>();
            if !formals.is_empty() {
                out.push((*callee, formals));
            }
        }
    });
}

struct Plan {
    /// Parameter slots replaced by columns (clones only), with their columns.
    seeds: Vec<(usize, Vec<usize>)>,
}

pub(super) struct Stats {
    pub(super) families: usize,
    pub(super) clones: usize,
}

/// Decide the columns of every accepted member. Seeded members use the given
/// parameter columns; every other member of an accepted family gets fresh ones.
fn assign_columns(
    function: &mut Function,
    seeds: &[(usize, Vec<usize>)],
    ctx: &Ctx,
    capable: &Capable,
) -> (Vec<Option<Vec<usize>>>, HashMap<usize, Type>, usize) {
    let allowed = seeds.iter().map(|(slot, _)| *slot).collect::<Vec<_>>();
    let mut analyzed = analyze(function, &allowed, ctx, capable);
    let n = function.locals.len();
    let mut columns: Vec<Option<Vec<usize>>> = vec![None; n];
    let mut elements_of = HashMap::new();
    let mut split = 0;
    let mut roots_done = std::collections::HashSet::new();
    for &(slot, ref cols) in seeds {
        let family = analyzed
            .accepted(slot)
            .expect("a capable formal's family is accepted in its clone");
        for (&c, &field) in cols.iter().zip(&family.fields) {
            elements_of.insert(c, field);
        }
        roots_done.insert(find(&mut analyzed.parent, slot));
        columns[slot] = Some(cols.clone());
        function.locals[slot] = Type::None;
    }
    for slot in 0..n {
        if columns[slot].is_some() {
            continue;
        }
        let Some(fields) = analyzed.accepted(slot).map(|family| family.fields.clone()) else {
            continue;
        };
        if roots_done.insert(find(&mut analyzed.parent, slot)) {
            split += 1;
        }
        columns[slot] = Some(
            fields
                .into_iter()
                .map(|field| {
                    function.locals.push(ctx.types.list(field));
                    elements_of.insert(function.locals.len() - 1, field);
                    function.locals.len() - 1
                })
                .collect(),
        );
        function.locals[slot] = Type::None;
    }
    (columns, elements_of, split)
}

/// Disjoint mutable pieces of the module that cloning touches.
struct Sink<'a> {
    functions: &'a mut Vec<Function>,
    source_frames: &'a mut Vec<Option<crate::ir::SourceFrame>>,
    recursive_functions: &'a mut std::collections::HashSet<usize>,
}

/// Clone the unmodified `pristine[callee]` with the formals in `formals`
/// replaced by column parameters.
fn make_clone(
    sink: &mut Sink,
    pristine: &[Function],
    types: &crate::types::Types,
    callee: usize,
    formals: &[usize],
    capable: &Capable,
) -> (usize, Plan) {
    let mut clone = pristine[callee].clone();
    let mut params = Vec::new();
    let mut seeds = Vec::new();
    for (formal, &slot) in pristine[callee].params.iter().enumerate() {
        if formals.contains(&formal) {
            let fields = capable[callee][formal].clone().expect("capable formal");
            let cols = fields
                .into_iter()
                .map(|field| {
                    clone.locals.push(types.list(field));
                    clone.locals.len() - 1
                })
                .collect::<Vec<_>>();
            params.extend(&cols);
            seeds.push((slot, cols));
        } else {
            params.push(slot);
        }
    }
    clone.params = params;
    let id = sink.functions.len();
    sink.functions.push(clone);
    // Frames are empty or one per function followed by the entry frame.
    if !sink.source_frames.is_empty() {
        let frame = match &sink.source_frames[callee] {
            None => None,
            Some(crate::ir::SourceFrame::Depth) => Some(crate::ir::SourceFrame::Depth),
            Some(crate::ir::SourceFrame::Module(name)) => {
                Some(crate::ir::SourceFrame::Module(name.clone()))
            }
        };
        sink.source_frames.insert(id, frame);
    }
    if sink.recursive_functions.contains(&callee) {
        sink.recursive_functions.insert(id);
    }
    (id, Plan { seeds })
}

struct Rewrite<'a> {
    columns: &'a [Option<Vec<usize>>],
    elements_of: &'a HashMap<usize, Type>,
    clones: &'a HashMap<(usize, Vec<usize>), usize>,
}

fn rewrite_block(body: &mut Vec<Statement>, locals: &mut Vec<Type>, rw: &Rewrite) {
    let columns = rw.columns;
    let elements_of = rw.elements_of;
    let mut output = Vec::with_capacity(body.len());
    for mut statement in std::mem::take(body) {
        statement_children_mut(&mut statement, |child| match child {
            ChildMut::Expression(value) => rewrite_expression(value, locals, rw),
            ChildMut::Suite(body) => rewrite_block(body, locals, rw),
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

fn rewrite_expression(expression: &mut Expr, locals: &mut Vec<Type>, rw: &Rewrite) {
    let columns = rw.columns;
    let elements_of = rw.elements_of;
    match &mut expression.kind {
        ExprKind::Scope { body, value, clear } => {
            rewrite_block(body, locals, rw);
            rewrite_expression(value, locals, rw);
            expand_clear(clear, columns);
        }
        // Pass split families to the column clone: column 0 takes the written
        // argument's place; columns 1.. are appended as plain local reads.
        ExprKind::Call(callee, args) => {
            for value in &mut args.values {
                rewrite_expression(value, locals, rw);
            }
            let split = split_formals(args, columns);
            if !split.is_empty() {
                let key = (
                    *callee,
                    split.iter().map(|(formal, _)| *formal).collect::<Vec<_>>(),
                );
                *callee = rw.clones[&key];
                let mut order = Vec::new();
                for (formal, &index) in args.order.clone().iter().enumerate() {
                    order.push(index);
                    if let Some((_, cols)) = split.iter().find(|(f, _)| *f == formal) {
                        args.values[index] = Expr::local(cols[0], locals[cols[0]]);
                        for &c in &cols[1..] {
                            order.push(args.values.len());
                            args.values.push(Expr::local(c, locals[c]));
                        }
                    }
                }
                args.order = order;
            }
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
            let ExprKind::Builtin(builtin, args) =
                std::mem::replace(&mut receiver.kind, ExprKind::None)
            else {
                unreachable!()
            };
            let [_, mut index] = <[Expr; 2]>::try_from(args).ok().unwrap();
            rewrite_expression(&mut index, locals, rw);
            let column_ty = locals[c];
            expression.kind = ExprKind::Builtin(
                column_get(&builtin, column_ty),
                vec![Expr::local(c, column_ty), index],
            );
        }
        _ => children_mut(expression, |child| rewrite_expression(child, locals, rw)),
    }
}

fn expand_clear(clear: &mut Vec<usize>, columns: &[Option<Vec<usize>>]) {
    *clear = clear
        .iter()
        .flat_map(|&slot| columns[slot].clone().unwrap_or_else(|| vec![slot]))
        .collect();
}

const ENTRY: usize = usize::MAX;

/// Split every accepted family in the module, cloning column-capable callees
/// on demand. Original functions keep their signatures.
pub(super) fn split(module: &mut Module) -> Stats {
    let Module {
        functions,
        entry,
        types,
        class_fields,
        source_frames,
        recursive_functions,
        ..
    } = module;
    let tuple_fields = types.tuples().into_iter().collect::<HashMap<_, _>>();
    let ctx = Ctx {
        types: &*types,
        class_fields: &*class_fields,
        tuple_fields: &tuple_fields,
    };
    let capable = capabilities(functions, &ctx);
    let originals = functions.len();
    // Clones copy bodies as written, before any of this pass's rewriting.
    let pristine = if capable.iter().flatten().any(Option::is_some) {
        functions.clone()
    } else {
        Vec::new()
    };
    let mut sink = Sink {
        functions,
        source_frames,
        recursive_functions,
    };
    let mut queue: Vec<usize> = (0..originals).chain([ENTRY]).collect();
    let mut plans: HashMap<usize, Plan> = HashMap::new();
    let mut clones: HashMap<(usize, Vec<usize>), usize> = HashMap::new();
    let mut results = Vec::new();
    let mut families = 0;
    let mut next = 0;
    while next < queue.len() {
        let id = queue[next];
        next += 1;
        let function = if id == ENTRY {
            &mut *entry
        } else {
            &mut sink.functions[id]
        };
        let seeds = plans
            .get(&id)
            .map(|plan| plan.seeds.clone())
            .unwrap_or_default();
        let (columns, elements_of, split) = assign_columns(function, &seeds, &ctx, &capable);
        if id == ENTRY || id < originals {
            families += split;
        }
        let mut needed = Vec::new();
        calls_needing_clones(&function.body, &columns, &mut needed);
        for key in needed {
            if !clones.contains_key(&key) {
                let (clone, plan) =
                    make_clone(&mut sink, &pristine, ctx.types, key.0, &key.1, &capable);
                plans.insert(clone, plan);
                clones.insert(key, clone);
                queue.push(clone);
            }
        }
        results.push((id, columns, elements_of));
    }
    for (id, columns, elements_of) in results {
        if columns.iter().all(Option::is_none) {
            continue;
        }
        let function = if id == ENTRY {
            &mut *entry
        } else {
            &mut sink.functions[id]
        };
        let rw = Rewrite {
            columns: &columns,
            elements_of: &elements_of,
            clones: &clones,
        };
        let mut body = std::mem::take(&mut function.body);
        rewrite_block(&mut body, &mut function.locals, &rw);
        function.body = body;
    }
    Stats {
        families,
        clones: clones.len(),
    }
}
