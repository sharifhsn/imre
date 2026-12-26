//! Measurement only: which element owners could a type-based effect analysis avoid?
use super::{preserves_operands, projection_root, FunctionBorrows};
use crate::callables::Targets;
use crate::ir::{self, Builtin, Expr, ExprKind, Function, Module, Node, Statement, Type};
use std::collections::{HashMap, HashSet};

/// Types whose owners an operation may drop from existing containers.
#[derive(Clone, Default, PartialEq)]
struct Effect {
    drops: HashSet<Type>,
    unknown: bool,
}

fn reaches(module: &Module, from: Type, found: &dyn Fn(Type) -> bool) -> bool {
    let (mut pending, mut seen) = (vec![from], HashSet::new());
    while let Some(ty) = pending.pop() {
        if !seen.insert(ty) { continue; }
        if found(ty) { return true; }
        match ty {
            Type::Class(class) => {
                pending.extend_from_slice(&module.class_fields[class]);
                pending.extend(module.types.concrete_subclasses(class).iter().copied());
            }
            Type::ObjectValue | Type::Unrepresented => return true,
            Type::Callable(_) | Type::Iterator => {}
            _ => pending.extend(module.types.children(ty)),
        }
    }
    false
}

fn runs_code(ty: Type) -> bool {
    matches!(ty, Type::Callable(_) | Type::Cursor(_) | Type::Coroutine(_) | Type::Task(_) | Type::TaskGroup
        | Type::EventLoop | Type::GeneratorContext | Type::CmpKey(..) | Type::ObjectValue | Type::CacheState(_))
}

fn same(module: &Module, a: Type, b: Type) -> bool {
    let strip = |t| match module.types.payload(t).unwrap_or(t) { Type::StrLiteral(_) => Type::Str, t => t };
    let (a, b) = (strip(a), strip(b));
    let sub = |a, b| matches!((a, b), (Type::Class(x), y) if module.types.concrete_subclasses(x).contains(&y));
    a == b || sub(a, b) || sub(b, a) || matches!(a, Type::Union(_)) || matches!(b, Type::Union(_))
}

fn node_effect(module: &Module, node: Node<'_>, known: &[Effect], init: Option<usize>, targets: &Targets, out: &mut Effect) {
    let mut join = |id: usize| match known.get(id) {
        Some(e) => { out.unknown |= e.unknown; out.drops.extend(e.drops.iter().copied()); }
        None => out.unknown = true,
    };
    match node {
        Node::Statement(Statement::SetItem(_, table, _, value) | Statement::AugmentItem(table, _, _, value)) => {
            let _ = table; out.drops.insert(value.ty);
        }
        Node::Statement(Statement::SetField(receiver, _, value) | Statement::AugmentField(receiver, _, _, value)) => {
            if !matches!(receiver.kind, ExprKind::Local(slot) if Some(slot) == init) { out.drops.insert(value.ty); }
        }
        Node::Statement(_) => {}
        Node::Expression(e) => match &e.kind {
            ExprKind::Call(id, _) => join(*id),
            ExprKind::Construct { initializer, .. } => join(*initializer),
            ExprKind::Invoke { callable, .. } => {
                let found = targets.get(callable.ty);
                if found.is_empty() { out.unknown = true; } else { for t in found { join(t.function); } }
            }
            ExprKind::Builtin(op, args) if !op.contract(args).preserves_owners() => {
                for arg in args {
                    if reaches(module, arg.ty, &runs_code) { out.unknown = true; }
                    if matches!(arg.ty, Type::List(_) | Type::Dict(_) | Type::Set(_) | Type::Deque(_) | Type::ChainMap(_)) {
                        out.drops.extend(module.types.children(arg.ty));
                    }
                    if !matches!(arg.kind, ExprKind::Local(_)) || args.len() == 1 { /* a global slot may be replaced */ }
                }
                if args.is_empty() && !matches!(e.ty, Type::Int | Type::Float | Type::Str | Type::Bool) { out.unknown = true; }
            }
            _ => {}
        },
    }
}

fn effects(module: &Module, targets: &Targets) -> Vec<Effect> {
    let mut inits = HashSet::new();
    for f in module.functions.iter().chain([&module.entry]) {
        ir::walk_expressions(&f.body, &mut |e| if let ExprKind::Construct { initializer, .. } = e.kind { inits.insert(initializer); });
    }
    let mut known = vec![Effect::default(); module.functions.len()];
    loop {
        let mut changed = false;
        for (id, f) in module.functions.iter().enumerate() {
            let mut now = known[id].clone();
            let init = inits.contains(&id).then(|| f.params.first().copied()).flatten();
            ir::walk_nodes(&f.body, &mut |node, _| node_effect(module, node, &known, init, targets, &mut now));
            if now != known[id] { known[id] = now; changed = true; }
        }
        if !changed { return known; }
    }
}

fn counted(module: &Module, ty: Type) -> bool {
    !matches!(module.types.payload(ty).unwrap_or(ty), Type::Int | Type::Float | Type::Bool | Type::None | Type::IntEnum(_)
        | Type::StrEnum(_) | Type::Enum(_) | Type::Iterator) && !module.types.is_value_struct(ty)
}

fn read(e: &Expr) -> Option<&'static str> {
    match &e.kind {
        ExprKind::Field(..) => Some("field"),
        ExprKind::Builtin(Builtin::ListGet(_) | Builtin::SequenceGetInBounds, args)
            if matches!(args[0].ty, Type::List(_)) => Some("element"),
        ExprKind::Unwrap(inner) => read(inner),
        _ => None,
    }
}

fn source(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Field(r, _) | ExprKind::Unwrap(r) => source(r),
        ExprKind::Builtin(Builtin::ListGet(_) | Builtin::SequenceGetInBounds, args) if matches!(args[0].ty, Type::List(_)) => source(&args[0]),
        ExprKind::Local(_) | ExprKind::Builtin(Builtin::GlobalGet(_) | Builtin::MutableGlobalGet(_), _) => Some(e),
        _ => None,
    }
}

fn projects(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Local(_) => true,
        ExprKind::Field(r, _) => projects(r),
        ExprKind::Unwrap(r) => matches!(r.kind, ExprKind::Local(_)),
        ExprKind::Builtin(Builtin::ListGet(_), args) => matches!(args[0].ty, Type::List(_)) && projects(&args[0]) && preserves_operands(&args[1]),
        _ => false,
    }
}

struct Site<'a> { slot: usize, value: &'a Expr, region: &'a [Statement], looped: bool, names: HashSet<usize> }

fn blocks<'a>(body: &'a [Statement], looped: bool, seen: &mut HashSet<*const Statement>, out: &mut Vec<(&'a [Statement], bool)>) {
    if body.is_empty() || !seen.insert(body.as_ptr()) { return; }
    out.push((body, looped));
    for s in body {
        match s {
            Statement::If(_, a, b) => { blocks(a, looped, seen, out); blocks(b, looped, seen, out); }
            Statement::While(_, a, b) | Statement::For { body: a, orelse: b, .. } => { blocks(a, true, seen, out); blocks(b, looped, seen, out); }
            Statement::Scope { body, .. } => blocks(body, looped, seen, out),
            Statement::Try { body, handlers, orelse, finalbody } => {
                for b in [body, orelse, finalbody] { blocks(b, looped, seen, out); }
                for h in handlers { blocks(&h.body, looped, seen, out); }
            }
            _ => {}
        }
    }
    let mut scopes = vec![];
    ir::walk_expressions(body, &mut |e| if let ExprKind::Scope { body, .. } = &e.kind { scopes.push(body); });
    for b in scopes { blocks(b, looped, seen, out); }
}

pub(super) fn report(module: &Module, targets: &Targets, facts: &[FunctionBorrows]) {
    let known = effects(module, targets);
    let mut lines = String::new();
    for (id, f) in module.functions.iter().chain([&module.entry]).enumerate() {
        function(module, targets, &known, &facts[id], f, &mut lines);
    }
    eprint!("{lines}");
}

fn verdict(module: &Module, e: &Effect, root: Option<Type>, x: Type) -> Option<String> {
    if e.unknown { return Some("unknown code runs".into()); }
    let _ = root;
    e.drops.iter().any(|&d| reaches(module, d, &|t| same(module, t, x))).then(|| "a store may drop it".into())
}

fn function(module: &Module, targets: &Targets, known: &[Effect], facts: &FunctionBorrows, f: &Function, lines: &mut String) {
    let mut found = vec![];
    blocks(&f.body, false, &mut HashSet::new(), &mut found);
    let mut emit = |kind: &str, x: Type, looped: bool, verdict: &str| {
        let family = match module.types.payload(x).unwrap_or(x) { Type::Str | Type::StrLiteral(_) => "text", Type::Class(_) => "object", Type::List(_) | Type::ListInt => "list", Type::Tuple(_) | Type::VarTuple(_) => "tuple", _ => "other" };
        lines.push_str(&format!("CENSUS|{kind}|{family}|{}|{verdict}\n", if looped { "loop" } else { "once" }));
    };
    // Saved elements and their copies.
    let mut sites = vec![];
    for &(body, looped) in &found {
        for (i, s) in body.iter().enumerate() {
            if let Statement::Assign(slot, value) = s && read(value).is_some() && counted(module, value.ty) {
                let region = &body[i + 1..];
                let mut names = HashSet::from([*slot]);
                ir::walk_statements(region, &mut |s| match s {
                    Statement::Assign(to, Expr { kind: ExprKind::Local(from), .. }) | Statement::Move(to, from) if names.contains(from) => { names.insert(*to); }
                    _ => {}
                });
                sites.push(Site { slot: *slot, value, region, looped, names });
            }
        }
    }
    let mut covered: HashMap<usize, HashSet<*const Expr>> = HashMap::new();
    for s in &sites {
        ir::walk_expressions(s.region, &mut |e| if let ExprKind::Local(l) = e.kind && s.names.contains(&l) { covered.entry(l).or_default().insert(e); });
    }
    let aliases: HashSet<usize> = sites.iter().flat_map(|s| s.names.iter().copied()).collect();
    let mut mixed: HashSet<usize> = f.params.iter().copied().collect();
    ir::walk_statements(&f.body, &mut |s| match s {
        Statement::Assign(slot, v) if read(v).is_none() && !matches!(v.kind, ExprKind::Local(l) if aliases.contains(&l)) => { mixed.insert(*slot); }
        Statement::Move(slot, from) if !aliases.contains(from) => { mixed.insert(*slot); }
        Statement::IterNext { key, value, .. } => { mixed.insert(*key); mixed.extend(value); }
        _ => {}
    });
    let mut outside = HashSet::new();
    ir::walk_expressions(&f.body, &mut |e| if let ExprKind::Local(l) = e.kind && aliases.contains(&l) && !covered.get(&l).is_some_and(|c| c.contains(&std::ptr::from_ref(e))) { outside.insert(l); });
    for s in &sites {
        let kind = format!("saved {}", read(s.value).unwrap());
        let x = s.value.ty;
        if s.names.iter().all(|&n| facts.locals[n]) { emit(&kind, x, s.looped, "already skipped"); continue; }
        let Some(root) = source(s.value) else { emit(&kind, x, s.looped, "no: container is temporary"); continue; };
        let mut effect = Effect::default();
        ir::walk_nodes(s.region, &mut |node, _| node_effect(module, node, known, None, targets, &mut effect));
        let mut rebound = false;
        if let ExprKind::Local(r) = root.kind { ir::walk_writes(s.region, |slot, _| rebound |= slot == r); }
        let why = if let Some(w) = verdict(module, &effect, Some(root.ty), x) { Some(w) }
            else if rebound { Some("container variable changes".into()) }
            else if s.names.iter().any(|n| mixed.contains(n)) { Some("variable also holds new objects".into()) }
            else if s.names.iter().any(|n| outside.contains(n)) { Some("used after this stretch".into()) }
            else { None };
        let _ = s.slot;
        emit(&kind, x, s.looped, &why.map_or("provable".to_owned(), |w| format!("no: {w}")));
    }
    // Reads consumed inside one statement.
    let saved: HashSet<*const Expr> = sites.iter().map(|s| std::ptr::from_ref(s.value)).collect();
    for &(body, looped) in &found {
        for s in body {
            let mut own = |top: &Expr, direct: bool| {
                let mut effect = Effect::default();
                ir::walk_operand_nodes(top, &mut |n, _| node_effect(module, n, known, None, targets, &mut effect));
                let mut stack: Vec<(&Expr, Option<&Expr>)> = vec![];
                let mut inside = HashSet::new();
                ir::walk_operand_nodes(top, &mut |n, p| if let Node::Expression(e) = n {
                    if let ExprKind::Scope { body, .. } = &e.kind { ir::walk_expressions(body, &mut |e| { inside.insert(std::ptr::from_ref(e)); }); }
                    stack.push((e, p));
                });
                for (e, p) in stack {
                    if inside.contains(&std::ptr::from_ref(e)) || saved.contains(&std::ptr::from_ref(e)) || !counted(module, e.ty) { continue; }
                    let Some(kind) = read(e) else { continue };
                    if matches!(e.kind, ExprKind::Unwrap(_)) { continue; }
                    let step = p.is_some_and(|p| match &p.kind {
                        ExprKind::Field(..) | ExprKind::Unwrap(_) | ExprKind::Present(_) | ExprKind::Absent(_) => true,
                        ExprKind::Builtin(Builtin::Len | Builtin::Bool, _) => true,
                        ExprKind::Builtin(Builtin::ListGet(_), args) => std::ptr::eq(&args[0], e),
                        _ => false });
                    let kept = p.map_or(direct, |p| matches!(p.kind, ExprKind::List(_) | ExprKind::Tuple(_) | ExprKind::Dict(_) | ExprKind::Set { .. } | ExprKind::Bind(..) | ExprKind::Conditional(..) | ExprKind::BooleanValue(..))
                        || matches!(&p.kind, ExprKind::Builtin(Builtin::Append | Builtin::SetAdd, args) if std::ptr::eq(&args[1], e)));
                    let name = format!("{} {kind}", if step { "one-step" } else if kept { "kept" } else { "passed" });
                    let rooted = projection_root(e, &module.types, &module.functions).is_some_and(|r| facts.rooted[r]);
                    fn plain(e: &Expr) -> bool { match &e.kind { ExprKind::Field(r, _) => plain(r), ExprKind::Local(_) | ExprKind::Str(_) | ExprKind::Int(_) | ExprKind::Bool(_) | ExprKind::None => true, ExprKind::Unwrap(r) => matches!(r.kind, ExprKind::Local(_)), _ => false } }
                    let probed = p.is_some_and(|p| match &p.kind { ExprKind::Compare(v, ops) => ops.len() == 1 && v.iter().all(plain), ExprKind::Builtin(_, args) => args.iter().all(plain), _ => false });
                    let v = if kept { "needed".to_owned() }
                        else if rooted || probed || (step && projects(e)) { "already skipped".to_owned() }
                        else if source(e).is_none() { "no: container is temporary".to_owned() }
                        else { verdict(module, &effect, None, e.ty).map_or("provable".to_owned(), |w| format!("no: {w}")) };
                    emit(&name, e.ty, looped, &v);
                }
            };
            match s {
                Statement::Assign(_, v) | Statement::Expr(v) => own(v, matches!(s, Statement::Assign(..))),
                Statement::Return(v) => own(v, true),
                Statement::SetItem(_, a, b, c) => { own(a, false); own(b, false); own(c, true); }
                Statement::AugmentItem(a, b, _, c) => { own(a, false); own(b, false); own(c, false); }
                Statement::SetField(a, _, c) => { own(a, false); own(c, true); }
                Statement::AugmentField(a, _, _, c) => { own(a, false); own(c, false); }
                Statement::If(t, ..) | Statement::While(t, ..) => own(t, false),
                Statement::For { args, .. } => for a in args { own(a, false) },
                _ => {}
            }
        }
    }
}
