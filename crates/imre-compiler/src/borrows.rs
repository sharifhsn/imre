//! Borrows projections only while unchanged caller roots preserve every heap edge.

pub(crate) mod getters;
mod private;
mod record_lists;
pub(crate) mod slices;

use crate::callables::Targets;
use crate::ir::{self, Builtin, Expr, ExprKind, Function, Module, Statement, Type};
use crate::types::Types;

#[derive(Default)]
pub(crate) struct FunctionBorrows {
    /// The transitive call cannot replace an incoming record's list field.
    /// This says nothing about the elements or the backing allocation.
    pub preserves_list_fields: bool,
    /// A set bit guarantees the reachable stores cannot detach an owning
    /// class pointer at this offset. It gives no guarantee about its contents.
    stable_record_fields: u64,
    /// No record list is resized, reordered or replaced across any reachable call.
    pub stable_record_buffers: bool,
    /// Includes stable incoming parameters and their proven local projections.
    pub rooted: Vec<bool>,
    /// These local slots carry borrowed words, never independent owners.
    pub locals: Vec<bool>,
    /// Identity-only aliases of unchanged list parameters in readonly functions.
    /// Clear/Move can reset an alias, so reads must still compare current identity.
    pub length_roots: Vec<Option<usize>>,
}

impl FunctionBorrows {
    pub(crate) fn preserves_record_field(&self, field: usize) -> bool {
        self.stable_record_fields & 1u64.wrapping_shl(field as u32) != 0
    }
}

/// Computes closed-callgraph edge preservation before deriving local roots.
/// The separate initializer summary applies only to a newly allocated receiver.
pub(crate) fn analyze(module: &Module, targets: &Targets) -> Vec<FunctionBorrows> {
    let functions = module.functions.iter().chain([&module.entry]);
    let writes = functions.clone().map(written).collect::<Vec<_>>();
    let private = private::analyze(module, &writes);
    let summaries = summaries(module, targets, &private, &writes);
    let stable_lists = record_lists::stable(module);
    let mut result = Vec::with_capacity(private.len());
    for (id, function) in functions.enumerate() {
        let summary = summaries[id];
        let mut facts = if summary.rows {
            local_roots(
                function,
                module,
                &writes[id],
                if summary.owners {
                    Paths::All
                } else {
                    Paths::DisjointRows
                },
            )
        } else {
            FunctionBorrows {
                preserves_list_fields: false,
                stable_record_fields: 0,
                stable_record_buffers: false,
                rooted: vec![false; function.locals.len()],
                locals: vec![false; function.locals.len()],
                length_roots: vec![None; function.locals.len()],
            }
        };
        if summary.storage {
            facts.length_roots = length_roots(function, &facts, &module.types);
        }
        // This weaker proof protects only the selected local words.
        // In particular it cannot authorize further projections into
        // mutable record fields, or aliases of a list's backing storage.
        if let Some(stable) = &stable_lists
            && stable[id].lists != record_lists::Stability::Unknown
            && function
                .params
                .iter()
                .any(|&slot| record_lists::path_type(&module.types, function.locals[slot]))
        {
            facts.stable_record_buffers = stable[id].lists == record_lists::Stability::Storage;
            let paths = local_roots(function, module, &writes[id], Paths::RecordLists);
            for (borrowed, selected) in facts.locals.iter_mut().zip(paths.locals) {
                *borrowed |= selected;
            }
        }
        if let Some(stable) = &stable_lists {
            facts.stable_record_fields = stable[id].fields;
        }
        borrow_scoped_aliases(function, &module.types, &mut facts.locals);
        result.push(facts);
    }
    result
}

/// Appends can move list storage while preserving all existing owners.
#[derive(Clone, Copy, Default)]
struct Summary {
    owners: bool,
    /// Preserves at least the edges reachable from flat record and text
    /// inputs. Integer arrays and lookup tables may replace their entries.
    rows: bool,
    storage: bool,
    requires_fresh: bool,
}

#[derive(Clone, Copy)]
struct Caller {
    id: usize,
    constructs: bool,
}

/// Every call is a required dependency in both modes. Settle each function
/// once, after all its callees. Cycles and their callers never become ready,
/// so they keep the same conservative result as an unknown target.
fn summaries(
    module: &Module,
    targets: &Targets,
    private: &[Vec<bool>],
    writes: &[Vec<bool>],
) -> Vec<Summary> {
    // Entry may call named functions but is never a valid callee.
    let mut callers = vec![Vec::new(); module.functions.len()];
    let mut pending = vec![0usize; module.functions.len() + 1];
    let mut ready = Vec::new();
    let mut summaries = Vec::with_capacity(pending.len());
    for (id, function) in module.functions.iter().chain([&module.entry]).enumerate() {
        let summary = local_summary(
            function,
            module,
            &private[id],
            &writes[id],
            targets,
            |callee, constructs| {
                if let Some(edges) = callers.get_mut(callee) {
                    edges.push(Caller { id, constructs });
                    pending[id] += 1;
                    true
                } else {
                    false
                }
            },
        );
        summaries.push(summary);
        if id < callers.len() && pending[id] == 0 {
            ready.push(id);
        }
    }
    while let Some(callee) = ready.pop() {
        let summary = summaries[callee];
        for &Caller { id, constructs } in &callers[callee] {
            // Even a bound initializer is an ordinary call on an existing object.
            let allowed = constructs || !summary.requires_fresh;
            summaries[id].owners &= allowed && summary.owners;
            summaries[id].rows &= allowed && summary.rows;
            summaries[id].storage &= allowed && summary.storage;
            pending[id] -= 1;
            if id < callers.len() && pending[id] == 0 {
                ready.push(id);
            }
        }
    }
    for (summary, pending) in summaries.iter_mut().zip(pending) {
        if pending != 0 || summary.requires_fresh {
            *summary = Summary::default();
        }
    }
    summaries
}

/// A private copy can share the original local's owner until scope cleanup.
/// This does not prove anything about the receiver's fields: a call can
/// replace any of them. In particular the borrowed copy is not a new root.
fn borrow_scoped_aliases(function: &Function, types: &Types, borrowed: &mut [bool]) {
    let mut uses = None;
    ir::walk_statements(&function.body, &mut |stmt| {
        let Statement::Scope { body, clear } = stmt else {
            return;
        };
        for (i, stmt) in body.iter().enumerate() {
            let Statement::Assign(alias, value) = stmt else {
                continue;
            };
            let ExprKind::Local(owner) = value.kind else {
                continue;
            };
            let alias = *alias;
            if alias == owner
                || borrowed[alias]
                || !matches!(value.ty, Type::Class(_))
                || types.is_value_struct(value.ty)
                || !clear.contains(&alias)
            {
                continue;
            }
            let (reads, writes) = uses.get_or_insert_with(|| function.local_uses());
            // Exactly one initialization and this scope's implicit clear.
            // Move, parameter initialization and writes in expressions count too.
            if writes[alias] != 2 {
                continue;
            }
            let rest = &body[i + 1..];
            let mut intact = true;
            ir::walk_writes(rest, |slot, _| intact &= slot != owner);
            if !intact {
                continue;
            }
            let mut inside = 0;
            let local = ir::all_nodes(rest, &mut |node, _| {
                match node {
                    ir::Node::Statement(Statement::Return(_)) => return false,
                    ir::Node::Expression(Expr {
                        kind: ExprKind::Local(slot),
                        ..
                    }) if *slot == alias => inside += 1,
                    _ => {}
                }
                true
            });
            borrowed[alias] = local && reads[alias] == inside;
        }
    });
}

/// Records every local writer, including cleanup and hidden iterator outputs.
pub(crate) fn written(function: &Function) -> Vec<bool> {
    written_except(function, |_| false)
}

pub(crate) fn written_except(function: &Function, permitted: impl Fn(&Expr) -> bool) -> Vec<bool> {
    let mut written = vec![false; function.locals.len()];
    ir::walk_writes(&function.body, |slot, value| {
        written[slot] |= !value.is_some_and(&permitted);
    });
    written
}

fn local_summary(
    function: &Function,
    module: &Module,
    private: &[bool],
    written: &[bool],
    targets: &Targets,
    mut require: impl FnMut(usize, bool) -> bool,
) -> Summary {
    let fields = &module.class_fields;
    let table = |ty: Type| {
        matches!(
            module.types.mapping(ty),
            Some((Type::Str | Type::Int, Type::Int))
        )
    };
    let mut rows_only = false;
    let receiver = function
        .params
        .first()
        .copied()
        .filter(|&slot| !written[slot]);
    let mut safe = true;
    let mut requires_fresh = false;
    ir::walk_statements(&function.body, &mut |statement| {
        safe &= match statement {
            Statement::SetItem(_, receiver, ..) | Statement::AugmentItem(receiver, ..) => {
                rows_only = true;
                receiver.ty == Type::ListInt || table(receiver.ty)
            }
            // A write to an unboxed scalar cannot replace an owning edge.
            // Use the destination layout. A scalar RHS can be coerced into a
            // nullable box, and even an integer may have a heap owner.
            Statement::SetField(value, field, _) | Statement::AugmentField(value, field, _, _)
                if matches!(value.ty, Type::Class(class)
                    if matches!(fields.get(class).and_then(|row| row.get(*field)), Some(Type::Float | Type::Bool))) =>
            {
                true
            }
            Statement::AugmentField(value, _, _, _) => {
                matches!(value.kind, ExprKind::Local(slot) if private[slot])
            }
            Statement::SetField(value, _, _) => match value.kind {
                ExprKind::Local(slot) if private[slot] => true,
                ExprKind::Local(slot) if Some(slot) == receiver => {
                    requires_fresh = true;
                    true
                }
                _ => false,
            },
            _ => true,
        };
    });
    let mut storage = true;
    ir::walk_expressions(&function.body, &mut |expression| {
        safe &= match &expression.kind {
            ExprKind::Call(id, _) => require(*id, false),
            ExprKind::Invoke { callable, .. } => {
                let candidates = targets.get(callable.ty);
                !candidates.is_empty()
                    && candidates
                        .iter()
                        .all(|target| require(target.function, false))
            }
            ExprKind::Construct { initializer, .. } => require(*initializer, true),
            ExprKind::Builtin(operation, args) => {
                let contract = operation.contract(args);
                let stable = contract.preserves_list_storage()
                    || (matches!(
                        operation,
                        Builtin::SetAdd | Builtin::Append | Builtin::ListReserveRange
                    ) && matches!(args[0].kind, ExprKind::Local(slot) if private[slot]));
                storage &= stable;
                if stable || contract.preserves_owners() {
                    true
                } else {
                    rows_only = true;
                    match operation {
                        Builtin::Pop => args[0].ty == Type::ListInt,
                        Builtin::DictIter(_) | Builtin::DictInsertInt => table(args[0].ty),
                        _ => false,
                    }
                }
            }
            // A binding can replace an earlier borrowed operand during evaluation.
            ExprKind::Bind(..) => false,
            _ => true,
        };
    });
    Summary {
        owners: safe && !rows_only,
        rows: safe,
        storage: safe && storage && !rows_only,
        requires_fresh,
    }
}

/// Returns the local anchoring a nonallocating projection, independently of
/// whether that local has a proven caller root. Optional float boxes are owned.
pub(crate) fn projection_root(
    expression: &Expr,
    types: &Types,
    functions: &[Function],
) -> Option<usize> {
    if types.payload(expression.ty) == Some(Type::Float) || expression.ty == Type::ActivePopen {
        return None;
    }
    match &expression.kind {
        ExprKind::Local(slot) => Some(*slot),
        ExprKind::Call(..) => Some(getters::selected(expression, functions)?.root),
        ExprKind::Field(receiver, _) => projection_root(receiver, types, functions),
        ExprKind::Builtin(Builtin::SequenceGetInBounds, args)
            if !types.is_value_struct(expression.ty) =>
        {
            projection_root(&args[0], types, functions)
        }
        ExprKind::Present(value) if value.ty != Type::Float => {
            projection_root(value, types, functions)
        }
        ExprKind::Unwrap(value) if types.payload(value.ty) != Some(Type::Float) => {
            projection_root(value, types, functions)
        }
        ExprKind::Scope { value, .. } => projection_root(value, types, functions),
        _ => None,
    }
}

/// Restrict the entire graph reachable through projections, not just the
/// incoming list. A row containing an integer array can share that array
/// with an argument to a mutating helper. Its elements can own BigInts.
fn disjoint_from_integer_tables(module: &Module, ty: Type) -> bool {
    let field = |ty| {
        matches!(ty, Type::Str | Type::Int | Type::Float | Type::Bool)
            || module.types.element(ty) == Some(Type::Str)
    };
    match module.types.element(ty).unwrap_or(ty) {
        Type::Class(i) => module.class_fields[i].iter().copied().all(field),
        Type::Str => true,
        _ => false,
    }
}

#[derive(Clone, Copy)]
enum Paths {
    All,
    DisjointRows,
    RecordLists,
}

/// A local is borrowed only if all its definitions preserve an incoming root.
/// Elimination rejects mixed owned definitions; reachability rejects rootless cycles.
fn local_roots(
    function: &Function,
    module: &Module,
    written: &[bool],
    paths: Paths,
) -> FunctionBorrows {
    let types = &module.types;
    let functions = &module.functions;
    let mut parameters = vec![false; function.locals.len()];
    let mut roots = parameters.clone();
    for &slot in &function.params {
        parameters[slot] = true;
        roots[slot] = !written[slot]
            && match paths {
                Paths::All => true,
                Paths::DisjointRows => disjoint_from_integer_tables(module, function.locals[slot]),
                Paths::RecordLists => record_lists::path_type(types, function.locals[slot]),
            };
    }
    let mut dependencies = vec![Vec::new(); function.locals.len()];
    let mut candidates = function
        .locals
        .iter()
        .map(|&ty| {
            !matches!(ty, Type::Float | Type::Bool | Type::None | Type::Iterator)
                && types.payload(ty) != Some(Type::Float)
        })
        .collect::<Vec<_>>();
    ir::walk_statements(&function.body, &mut |statement| match statement {
        Statement::Assign(slot, value) => {
            let owner = match paths {
                Paths::All | Paths::DisjointRows => projection_root(value, types, functions),
                Paths::RecordLists => record_lists::root(value, types),
            };
            if let Some(source) = owner {
                dependencies[*slot].push(source);
            } else {
                candidates[*slot] = false;
            }
        }
        Statement::Move(target, source) => dependencies[*target].push(*source),
        Statement::UnpackSplitInts { length, items, .. } => {
            candidates[*length] = false;
            for &slot in items {
                candidates[slot] = false;
            }
        }
        Statement::For {
            target,
            cursor,
            stop,
            step,
            ..
        } => {
            for &slot in [target, cursor, stop, step] {
                candidates[slot] = false;
            }
        }
        Statement::IterNext {
            key, value, ready, ..
        } => {
            candidates[*key] = false;
            candidates[*ready] = false;
            if let Some(slot) = value {
                candidates[*slot] = false;
            }
        }
        Statement::Try { handlers, .. } => {
            for handler in handlers {
                if let Some(slot) = handler.name {
                    candidates[slot] = false;
                }
            }
        }
        _ => {}
    });
    for slot in 0..candidates.len() {
        candidates[slot] &= !parameters[slot] && !dependencies[slot].is_empty();
    }
    loop {
        let mut changed = false;
        for slot in 0..candidates.len() {
            if candidates[slot]
                && dependencies[slot]
                    .iter()
                    .any(|&source| !roots[source] && !candidates[source])
            {
                candidates[slot] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    loop {
        let mut changed = false;
        for slot in 0..candidates.len() {
            if candidates[slot]
                && !roots[slot]
                && dependencies[slot].iter().any(|&source| roots[source])
            {
                roots[slot] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // A candidate may have one rooted definition and a second definition from
    // a disconnected cycle. Every possible source must itself retain a root.
    loop {
        let mut changed = false;
        for slot in 0..candidates.len() {
            if candidates[slot]
                && roots[slot]
                && dependencies[slot].iter().any(|&source| !roots[source])
            {
                roots[slot] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for slot in 0..candidates.len() {
        candidates[slot] &= roots[slot];
    }
    FunctionBorrows {
        // Only functions with the settled row-preservation proof reach here.
        preserves_list_fields: true,
        stable_record_fields: 0,
        stable_record_buffers: false,
        rooted: roots,
        locals: candidates,
        length_roots: vec![None; function.locals.len()],
    }
}

/// Keeps only exact list identities. A field projection or a new allocation
/// cannot reuse its enclosing parameter's length. Resets remain guarded at use.
fn length_roots(function: &Function, facts: &FunctionBorrows, types: &Types) -> Vec<Option<usize>> {
    let mut roots = vec![None; function.locals.len()];
    for &slot in &function.params {
        // A Popen finalizer can append to the shared _active list even in a
        // function that contains no Python list mutation.
        if facts.rooted[slot]
            && matches!(function.locals[slot], Type::ListInt | Type::List(_))
            && types.element(function.locals[slot]) != Some(Type::ActivePopen)
        {
            roots[slot] = Some(slot);
        }
    }
    let mut dependencies = vec![Vec::new(); function.locals.len()];
    let mut eligible = facts.locals.clone();
    for (slot, eligible) in eligible.iter_mut().enumerate() {
        *eligible &= matches!(function.locals[slot], Type::ListInt | Type::List(_));
    }
    ir::walk_statements(&function.body, &mut |statement| match statement {
        Statement::Assign(slot, value) => {
            if let ExprKind::Local(source) = value.kind {
                dependencies[*slot].push(source);
            } else {
                eligible[*slot] = false;
            }
        }
        Statement::Move(target, source) => dependencies[*target].push(*source),
        _ => {}
    });
    loop {
        let mut changed = false;
        for slot in 0..roots.len() {
            if !eligible[slot] || roots[slot].is_some() {
                continue;
            }
            let Some(root) = dependencies[slot].first().and_then(|&source| roots[source]) else {
                continue;
            };
            if dependencies[slot]
                .iter()
                .all(|&source| roots[source] == Some(root))
            {
                roots[slot] = Some(root);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::CallArgs;

    fn analyze(module: &Module) -> Vec<FunctionBorrows> {
        super::analyze(module, &Targets::analyze(module))
    }

    fn function(params: Vec<usize>, locals: Vec<Type>, body: Vec<Statement>) -> Function {
        Function {
            params,
            returns: Type::None,
            locals,
            body,
        }
    }

    fn module(functions: Vec<Function>) -> Module {
        Module {
            types: Types::default(),
            class_fields: vec![vec![Type::Class(0)]],
            class_metadata: Vec::new(),
            policy: crate::OptimizationPolicy::default(),
            command_flags: None,
            json_records: Vec::new(),
            globals: Vec::new(),
            source_frames: Vec::new(),
            recursive_functions: Default::default(),
            functions,
            entry: function(Vec::new(), Vec::new(), Vec::new()),
        }
    }

    #[test]
    fn scoped_aliases_require_a_live_local_throughout_their_uses() {
        let ty = Type::Class(0);
        let module = module(vec![]);
        let alias = |mut statements: Vec<Statement>, outside| {
            let mut body = vec![Statement::Assign(1, Expr::local(0, ty))];
            body.append(&mut statements);
            body.push(Statement::Expr(Expr::local(1, ty)));
            let mut suite = vec![Statement::Scope {
                body,
                clear: vec![1],
            }];
            if outside {
                suite.push(Statement::Expr(Expr::local(1, ty)));
            }
            let mut borrowed = vec![false; 3];
            let f = function(vec![0, 2], vec![ty; 3], suite);
            borrow_scoped_aliases(&f, &module.types, &mut borrowed);
            borrowed[1]
        };
        assert!(alias(vec![], false));
        assert!(!alias(vec![], true));
        assert!(!alias(vec![Statement::Move(0, 2)], false));
        assert!(!alias(vec![Statement::Clear(0)], false));
        assert!(!alias(
            vec![Statement::Assign(1, Expr::local(2, ty))],
            false
        ));
        let rebound = Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(0, Expr::local(2, ty))],
                value: Box::new(Expr::local(0, ty)),
                clear: vec![],
            },
        };
        assert!(!alias(vec![Statement::Expr(rebound)], false));
    }

    #[test]
    fn every_definition_must_reach_a_stable_parameter() {
        let ty = Type::Class(0);
        let function = function(
            vec![0],
            vec![ty; 7],
            vec![
                Statement::Assign(1, Expr::local(0, ty)),
                Statement::Move(2, 1),
                Statement::Assign(3, Expr::local(4, ty)),
                Statement::Assign(4, Expr::local(3, ty)),
                // One rooted definition cannot legitimize the disconnected cycle.
                Statement::Assign(5, Expr::local(0, ty)),
                Statement::Assign(5, Expr::local(3, ty)),
                Statement::Assign(6, Expr::local(5, ty)),
                Statement::Clear(2),
            ],
        );
        let facts = analyze(&module(vec![function]));
        assert_eq!(
            facts[0].rooted,
            [true, true, true, false, false, false, false]
        );
        assert_eq!(
            facts[0].locals,
            [false, true, true, false, false, false, false]
        );
    }

    #[test]
    fn unknown_callbacks_disable_projection_and_buffer_borrows() {
        let ty = Type::Class(0);
        let callback = Type::Callable(0);
        let function = function(
            vec![0, 1],
            vec![ty, callback, ty],
            vec![
                Statement::Assign(2, Expr::local(0, ty)),
                Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Invoke {
                        callable: Box::new(Expr::local(1, callback)),
                        args: CallArgs::positional(vec![Expr::local(2, ty)]),
                    },
                }),
            ],
        );
        let facts = analyze(&module(vec![function]));
        assert!(facts[0].locals.iter().all(|&borrowed| !borrowed));
        assert!(facts[0].length_roots.iter().all(Option::is_none));
    }

    #[test]
    fn callback_target_joins_distinguish_edge_preservation_from_readonly() {
        let list = Type::ListInt;
        let callback = Type::Callable(0);
        let mut module = module(vec![
            function(vec![0], vec![list], Vec::new()),
            function(vec![0], vec![list], Vec::new()),
            function(
                vec![0, 1],
                vec![list, callback, list],
                vec![
                    Statement::Assign(2, Expr::local(0, list)),
                    Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Invoke {
                            callable: Box::new(Expr::local(1, callback)),
                            args: CallArgs::positional(vec![Expr::local(2, list)]),
                        },
                    }),
                ],
            ),
        ]);
        module.entry.body = [0, 1]
            .into_iter()
            .map(|function| {
                Statement::Expr(Expr {
                    ty: callback,
                    kind: ExprKind::Callable {
                        function,
                        receiver: None,
                    },
                })
            })
            .collect();
        let facts = analyze(&module);
        assert!(facts[2].locals[2]);
        assert_eq!(facts[2].length_roots[2], Some(0));

        let integer = Expr::integer(1);
        module.functions[1].body = vec![Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::Append, vec![Expr::local(0, list), integer.clone()]),
        })];
        let facts = analyze(&module);
        assert!(facts[2].locals[2]);
        assert!(facts[2].length_roots.iter().all(Option::is_none));

        module.functions[1].body = vec![Statement::assign_item(
            Expr::local(0, list),
            integer.clone(),
            integer,
        )];
        let facts = analyze(&module);
        assert!(facts[2].rooted.iter().all(|&rooted| !rooted));
        assert!(facts[2].length_roots.iter().all(Option::is_none));
    }

    #[test]
    fn expression_scopes_include_definitions_and_parameter_cleanup() {
        let ty = Type::Class(0);
        let scoped = |clear| Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(1, Expr::local(0, ty))],
                value: Box::new(Expr::local(1, ty)),
                clear,
            },
        };
        let facts = analyze(&module(vec![
            function(
                vec![0],
                vec![ty; 3],
                vec![Statement::Assign(2, scoped(vec![1]))],
            ),
            function(
                vec![0],
                vec![ty; 3],
                vec![Statement::Assign(2, scoped(vec![0, 1]))],
            ),
        ]));
        assert_eq!(facts[0].locals, [false, true, true]);
        assert!(!facts[1].rooted.iter().any(|&rooted| rooted));
    }

    #[test]
    fn fresh_initialization_does_not_authorize_calls_on_existing_receivers() {
        let ty = Type::Class(0);
        let initializer = function(
            vec![0, 1],
            vec![ty; 2],
            vec![Statement::set_field(
                Expr::local(0, ty),
                0,
                Expr::local(1, ty),
            )],
        );
        let fresh = function(
            vec![0],
            vec![ty; 2],
            vec![
                Statement::Assign(1, Expr::local(0, ty)),
                Statement::Expr(Expr {
                    ty,
                    kind: ExprKind::Construct {
                        initializer: 0,
                        args: CallArgs::positional(vec![Expr::local(0, ty)]),
                    },
                }),
            ],
        );
        let ordinary = function(
            vec![0],
            vec![ty; 2],
            vec![
                Statement::Assign(1, Expr::local(0, ty)),
                Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Call(
                        0,
                        CallArgs::positional(vec![Expr::local(0, ty), Expr::local(0, ty)]),
                    ),
                }),
            ],
        );
        let callback = Type::Callable(0);
        let indirect = function(
            vec![0, 1],
            vec![ty, callback, ty],
            vec![
                Statement::Expr(Expr {
                    ty: callback,
                    kind: ExprKind::Callable {
                        function: 0,
                        receiver: Some(Box::new(Expr::local(0, ty))),
                    },
                }),
                Statement::Assign(2, Expr::local(0, ty)),
                Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Invoke {
                        callable: Box::new(Expr::local(1, callback)),
                        args: CallArgs::positional(vec![Expr::local(0, ty)]),
                    },
                }),
            ],
        );
        let module = module(vec![initializer, fresh, ordinary, indirect]);
        let facts = analyze(&module);
        assert!(facts[1].locals[1]);
        assert!(!facts[0].rooted.iter().any(|&rooted| rooted));
        assert!(!facts[2].rooted.iter().any(|&rooted| rooted));
        assert!(!facts[3].rooted.iter().any(|&rooted| rooted));
    }

    #[test]
    fn mutation_in_transitive_expression_scope_and_constructor_arguments_is_seen() {
        let ty = Type::Class(0);
        let mutating = function(
            vec![0],
            vec![ty],
            vec![Statement::set_field(
                Expr::local(0, ty),
                0,
                Expr::local(0, ty),
            )],
        );
        let nested = Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Call(0, CallArgs::positional(vec![Expr::local(0, ty)])),
                })],
                value: Box::new(Expr::local(0, ty)),
                clear: Vec::new(),
            },
        };
        let caller = function(
            vec![0],
            vec![ty; 2],
            vec![
                Statement::Assign(1, Expr::local(0, ty)),
                Statement::Expr(Expr {
                    ty,
                    kind: ExprKind::Construct {
                        initializer: 0,
                        args: CallArgs::positional(vec![nested]),
                    },
                }),
            ],
        );
        let facts = analyze(&module(vec![mutating, caller]));
        assert!(!facts[1].rooted.iter().any(|&rooted| rooted));
    }

    #[test]
    fn optional_float_boxes_and_fresh_local_sources_keep_owners() {
        let types = Types::default();
        let optional = types.optional(Type::Float);
        let boxed = Expr {
            ty: optional,
            kind: ExprKind::Present(Box::new(Expr::local(0, Type::Float))),
        };
        assert_eq!(projection_root(&boxed, &types, &[]), None);
        assert_eq!(
            projection_root(&Expr::local(0, optional), &types, &[]),
            None
        );
        let function = function(
            vec![0],
            vec![Type::Str; 3],
            vec![
                Statement::Assign(
                    1,
                    Expr {
                        ty: Type::Str,
                        kind: ExprKind::Str("fresh".into()),
                    },
                ),
                Statement::Assign(2, Expr::local(1, Type::Str)),
            ],
        );
        let facts = analyze(&module(vec![function]));
        assert_eq!(facts[0].locals, [false, false, false]);
    }

    /// Exercises the same finalized IR that LLVM sees after pipeline scalarization.
    fn lower(source: &str) -> Module {
        let graph = crate::modules::SourceGraph::single(source).unwrap();
        let mut module = crate::frontend::lower(&graph).unwrap();
        crate::tuples::scalarize(&mut module);
        crate::list_bounds::specialize(&mut module);
        crate::list_specialization::specialize(&mut module);
        crate::range_specialization::specialize(&mut module);
        crate::reductions::specialize(&mut module);
        module
    }

    fn emitted_body(module: &Module, id: usize) -> String {
        let ranges = crate::ranges::analyze(module);
        let llvm = crate::llvm::emit(module, &ranges, false).unwrap();
        llvm.split_once(&format!("@fn_{id}("))
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0
            .to_owned()
    }

    #[test]
    fn only_appends_to_a_fresh_private_list_preserve_the_input_length() {
        let module = lower(include_str!(
            "../../../tests/fixtures/containers/fresh_list_length.py"
        ));
        let facts = analyze(&module);
        assert_eq!(facts[0].length_roots[0], Some(0));
        assert_eq!(facts[1].length_roots[0], None);
    }

    #[test]
    fn only_private_accumulators_preserve_incoming_list_elements() {
        let module = lower(
            r#"
class Row:
    value: int
    def __init__(self, value: int) -> None:
        self.value = value

def private(rows: list[Row]) -> Row:
    acc = Row(0)
    for row in rows:
        acc.value += row.value
    return acc

def stored(rows: list[Row]) -> Row:
    acc = Row(0)
    rows.append(acc)
    acc.value += 1
    return acc

"#,
        );
        let facts = analyze(&module);
        let scans = module
            .functions
            .iter()
            .zip(facts)
            .filter(|(f, _)| f.params.len() == 1 && matches!(f.locals[f.params[0]], Type::List(_)))
            .map(|(f, facts)| (facts.rooted[f.params[0]], facts.length_roots[f.params[0]]))
            .collect::<Vec<_>>();
        assert_eq!(scans, [(true, Some(0)), (false, None)]);
    }

    #[test]
    fn a_constructor_that_publishes_its_receiver_cannot_create_private_state() {
        let ty = Type::Class(0);
        let initializer = function(
            vec![0, 1],
            vec![ty; 2],
            vec![Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::Append,
                    vec![Expr::local(1, ty), Expr::local(0, ty)],
                ),
            })],
        );
        let caller = function(
            vec![0],
            vec![ty; 2],
            vec![
                Statement::Assign(
                    1,
                    Expr {
                        ty,
                        kind: ExprKind::Construct {
                            initializer: 0,
                            args: CallArgs::positional(vec![Expr::local(0, ty)]),
                        },
                    },
                ),
                Statement::Return(Expr::local(1, ty)),
            ],
        );
        let module = module(vec![initializer, caller]);
        let writes = module
            .functions
            .iter()
            .chain([&module.entry])
            .map(written)
            .collect::<Vec<_>>();
        assert!(!private::analyze(&module, &writes)[1][1]);
    }

    #[test]
    fn scalar_table_updates_keep_disjoint_rows_but_never_snapshot_storage() {
        let source = r#"
class Row:
    name: str
    labels: list[str]
    def __init__(self, name: str, labels: list[str]) -> None:
        self.name = name
        self.labels = labels

def update(work: list[int]) -> None:
    work[0] += 1
    work.append(work.pop())

def scan(rows: list[Row], work: list[int]) -> int:
    index: dict[str, int] = {}
    for i, row in enumerate(rows):
        index[row.name] = i
        update(work)
    size = 0
    for name, n in index.items():
        size += len(name) + n
    return size
"#;
        for (case, expected) in [
            (source.to_owned(), true),
            (source.replace("list[str]", "list[int]"), false),
            (source.replace("update(work)", "rows.pop()"), false),
            (
                source.replace("update(work)", "row.name = 'changed'"),
                false,
            ),
        ] {
            let module = lower(&case);
            let id = module
                .functions
                .iter()
                .position(|f| f.returns == Type::Int)
                .unwrap();
            let all = analyze(&module);
            let facts = &all[id];
            assert_eq!(facts.rooted[0], expected, "{case}");
            assert!(!facts.rooted[1]);
            assert!(facts.length_roots.iter().all(Option::is_none));
            assert_eq!(
                module.functions[id]
                    .locals
                    .iter()
                    .enumerate()
                    .any(|(i, ty)| matches!(ty, Type::Class(_)) && facts.locals[i]),
                expected
            );
            if expected {
                let body = emitted_body(&module, id);
                assert!(!body.contains("call void @imre_record_retain"), "{body}");
            }
        }
    }

    #[test]
    fn scalarized_zip_scan_borrows_records_through_expression_scopes() {
        let module = lower(
            r#"
class Row:
    value: int
    def __init__(self, value: int) -> None:
        self.value = value

def scan(left: list[Row], right: list[Row]) -> int:
    return sum(a.value - b.value for a, b in zip(left, right, strict=True))
"#,
        );
        let id = module
            .functions
            .iter()
            .position(|function| function.returns == Type::Int)
            .unwrap();
        let facts = analyze(&module);
        assert!(
            module.functions[id]
                .locals
                .iter()
                .enumerate()
                .any(|(slot, ty)| { matches!(ty, Type::Class(_)) && facts[id].locals[slot] })
        );
        let body = emitted_body(&module, id);
        assert!(body.contains("call ptr @imre_seq_data_readonly"), "{body}");
        assert!(body.contains("call i64 @imre_seq_borrow_index_proven_fast("));
        assert!(!body.contains("call void @imre_record_retain"), "{body}");
        assert!(!body.contains("call void @imre_record_release"), "{body}");
    }

    #[test]
    fn returning_a_borrowed_record_acquires_an_independent_owner() {
        let module = lower(
            r#"
class Row:
    value: int
    def __init__(self, value: int) -> None:
        self.value = value

def first(rows: list[Row]) -> Row:
    for row in (item for item in rows):
        return row
    raise ValueError("empty")
"#,
        );
        let id = module
            .functions
            .iter()
            .position(|function| matches!(function.returns, Type::Class(_)))
            .unwrap();
        let body = emitted_body(&module, id);
        assert_eq!(
            body.matches("call void @imre_record_retain").count(),
            1,
            "{body}"
        );
        assert!(!body.contains("call void @imre_record_release"), "{body}");
    }

    #[test]
    fn exception_and_finally_paths_keep_caller_roots_without_local_owners() {
        let module = lower(
            r#"
class Row:
    value: int
    def __init__(self, value: int) -> None:
        self.value = value

def total(rows: list[Row], fail: bool) -> int:
    result = 0
    try:
        for row in (item for item in rows):
            if fail:
                raise ValueError("failed")
            result += row.value
    finally:
        for row in (item for item in rows):
            result += row.value
    return result
"#,
        );
        let id = module
            .functions
            .iter()
            .position(|function| function.returns == Type::Int)
            .unwrap();
        let facts = analyze(&module);
        assert!(
            module.functions[id]
                .locals
                .iter()
                .enumerate()
                .any(|(slot, ty)| { matches!(ty, Type::Class(_)) && facts[id].locals[slot] })
        );
        let body = emitted_body(&module, id);
        assert!(body.contains("call void @imre_exception_raise"));
        assert!(!body.contains("call void @imre_record_retain"), "{body}");
        assert!(!body.contains("call void @imre_record_release"), "{body}");
    }

    #[test]
    fn borrowed_to_owned_move_acquires_before_releasing_the_old_slot() {
        let mut function = function(
            vec![0],
            vec![Type::Str; 3],
            vec![
                Statement::Assign(1, Expr::local(0, Type::Str)),
                Statement::Assign(
                    2,
                    Expr {
                        ty: Type::Str,
                        kind: ExprKind::Str("owned".into()),
                    },
                ),
                Statement::Move(2, 1),
                Statement::Return(Expr::local(2, Type::Str)),
            ],
        );
        function.returns = Type::Str;
        let module = module(vec![function]);
        let facts = analyze(&module);
        assert_eq!(facts[0].locals, [false, true, false]);
        let body = emitted_body(&module, 0);
        let source = body
            .lines()
            .find(|line| line.contains("load ptr, ptr %local1"))
            .unwrap()
            .trim()
            .split_once(" = ")
            .unwrap()
            .0;
        let acquisition = body
            .find(&format!("call void @imre_str_retain(ptr {source})"))
            .unwrap();
        let replacement = body[acquisition..]
            .find("call void @str_release_if_present")
            .unwrap();
        assert!(
            body[acquisition..acquisition + replacement]
                .contains(&format!("store ptr {source}, ptr %local2"))
        );
    }

    #[test]
    fn record_list_proof_follows_recursive_calls_and_rejects_breaking_writes() {
        let mut module = module(vec![]);
        let record = Type::Class(0);
        let rows = module.types.list(record);
        module.class_fields[0] = vec![rows, Type::Int, record];
        let call = |id| {
            Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Call(
                    id,
                    CallArgs::positional(vec![Expr::local(0, record), Expr::local(1, Type::Int)]),
                ),
            })
        };
        let field = |id, ty| Expr {
            ty,
            kind: ExprKind::Field(Box::new(Expr::local(0, record)), id),
        };
        let get = |list| Expr {
            ty: record,
            kind: ExprKind::Builtin(
                Builtin::ListGet(None),
                vec![list, Expr::local(1, Type::Int)],
            ),
        };
        let locals = vec![record, Type::Int, rows, record, record, record, record];
        let mut body = vec![
            Statement::Assign(2, field(0, rows)),
            Statement::Assign(3, get(Expr::local(2, rows))),
            Statement::Assign(4, get(field(0, rows))),
            Statement::Assign(5, field(2, record)),
            Statement::Assign(6, Expr::local(3, record)),
            Statement::Assign(6, field(2, record)),
        ];
        body.push(call(1));
        let effects = vec![
            Statement::SetField(Expr::local(0, record), 1, Expr::local(1, Type::Int)),
            Statement::SetField(Expr::local(0, record), 2, Expr::local(0, record)),
            call(0),
        ];
        module.functions = vec![
            function(vec![0, 1], locals, body),
            function(vec![0, 1], vec![record, Type::Int], effects),
        ];
        let result = analyze(&module);
        assert_eq!(
            result[0].locals,
            [false, false, true, true, true, false, false]
        );
        assert!(!result[0].rooted.iter().any(|&x| x));
        assert!(!result[0].preserves_list_fields);
        assert!(result[0].stable_record_buffers);
        for ty in [Type::Int, rows] {
            let optional = module.types.optional(ty);
            module.class_fields[0].push(optional);
            module.functions[1].body.push(Statement::SetField(
                Expr::local(0, record),
                3,
                Expr::absent(optional),
            ));
            let cleared = analyze(&module);
            assert_eq!(cleared[0].stable_record_buffers, ty == Type::Int);
            assert_eq!(cleared[0].locals[2], ty == Type::Int);
            module.functions[1].body.pop();
            module.class_fields[0].pop();
        }
        module.functions[1].body.push(Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                Builtin::Append,
                vec![field(0, rows), Expr::local(0, record)],
            ),
        }));
        let appended = analyze(&module);
        assert_eq!(result[0].locals, appended[0].locals);
        assert!(!appended[0].stable_record_buffers);
        module.functions[1].body.pop();
        for mutation in [
            Statement::SetField(Expr::local(0, record), 0, field(0, rows)),
            Statement::SetItem(
                ir::ItemOrder::Assignment,
                field(0, rows),
                Expr::local(1, Type::Int),
                Expr::local(0, record),
            ),
            call(99),
        ] {
            module.functions[1].body.push(mutation);
            let result = analyze(&module);
            assert!(!result[0].locals.iter().any(|&x| x));
            assert!(!result[0].stable_record_buffers);
            module.functions[1].body.pop();
        }
    }

    #[test]
    fn unknown_or_recursive_calls_keep_the_owned_fallback() {
        for callee in [0, 99] {
            let ty = Type::Class(0);
            let function = function(
                vec![0],
                vec![ty; 2],
                vec![
                    Statement::Assign(1, Expr::local(0, ty)),
                    Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Call(
                            callee,
                            CallArgs::positional(vec![Expr::local(0, ty)]),
                        ),
                    }),
                ],
            );
            let facts = analyze(&module(vec![function]));
            assert!(!facts[0].rooted.iter().any(|&rooted| rooted));
        }
    }

    fn length(slot: usize, ty: Type) -> Expr {
        Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Len, vec![Expr::local(slot, ty)]),
        }
    }

    fn sequence_read(slot: usize, cursor: usize, ty: Type) -> Expr {
        Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(
                Builtin::SequenceGetInBounds,
                vec![Expr::local(slot, ty), Expr::local(cursor, Type::Int)],
            ),
        }
    }

    #[test]
    fn readonly_sequence_views_share_nested_loops_but_not_sibling_branches() {
        let mut module = module(Vec::new());
        let ty = module.types.list(Type::Str);
        let read = Statement::Expr(sequence_read(0, 2, ty));
        let inner = Statement::While(
            Expr::local(1, Type::Bool),
            vec![read.clone(), Statement::Break],
            Vec::new(),
        );
        let outer = Statement::While(
            Expr::local(1, Type::Bool),
            vec![read.clone(), inner, Statement::Break],
            Vec::new(),
        );
        module.functions.push(function(
            vec![0, 1],
            vec![ty, Type::Bool, Type::Int],
            vec![
                Statement::Assign(2, Expr::integer(0)),
                Statement::If(Expr::local(1, Type::Bool), vec![outer.clone()], vec![outer]),
                read,
            ],
        ));
        let body = emitted_body(&module, 0);
        // Each sibling preheader owns a view; its nested loop reuses that view.
        assert_eq!(
            body.matches("call ptr @imre_seq_data_readonly").count(),
            2,
            "{body}"
        );
        // The read after the branches cannot reuse either branch's SSA pointer.
        assert_eq!(
            body.matches("call i64 @imre_seq_borrow_index_proven_fast(")
                .count(),
            1,
            "{body}"
        );
        assert!(!body.contains("icmp eq ptr"), "{body}");
    }

    #[test]
    fn list_length_snapshots_are_shared_only_by_dominated_nested_loops() {
        let read = Statement::Expr(length(0, Type::ListInt));
        let inner = Statement::While(
            Expr::local(1, Type::Bool),
            vec![read.clone(), Statement::Break],
            Vec::new(),
        );
        let outer = Statement::While(
            Expr::local(1, Type::Bool),
            vec![read.clone(), inner, Statement::Break],
            Vec::new(),
        );
        let function = function(
            vec![0, 1],
            vec![Type::ListInt, Type::Bool],
            vec![
                Statement::If(Expr::local(1, Type::Bool), vec![outer.clone()], vec![outer]),
                // This read is outside the conditional snapshot's dominance.
                read,
            ],
        );
        let module = module(vec![function]);
        let body = emitted_body(&module, 0);
        assert_eq!(body.matches("call i64 @imre_list_len").count(), 3, "{body}");
        assert!(!body.contains("icmp eq ptr"));
    }

    #[test]
    fn cleared_and_moved_alias_lengths_keep_identity_guards_and_original_fallbacks() {
        for reset in [Statement::Clear(1), Statement::Move(2, 1)] {
            let mut module = module(Vec::new());
            let ty = module.types.list(Type::Str);
            module.functions.push(function(
                vec![0],
                vec![ty, ty, ty, Type::Int],
                vec![
                    Statement::Assign(1, Expr::local(0, ty)),
                    Statement::Assign(3, Expr::integer(0)),
                    Statement::While(
                        Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Bool(true),
                        },
                        vec![
                            reset,
                            Statement::Expr(length(1, ty)),
                            Statement::Expr(sequence_read(1, 3, ty)),
                            Statement::Break,
                        ],
                        Vec::new(),
                    ),
                ],
            ));
            let facts = analyze(&module);
            assert_eq!(facts[0].length_roots[1], Some(0));
            let body = emitted_body(&module, 0);
            // One preheader snapshot and one original read of the current alias.
            assert_eq!(body.matches("call i64 @imre_seq_len").count(), 2, "{body}");
            let guard = body.find("icmp eq ptr").unwrap();
            let fallback = body[guard..].find("call i64 @imre_seq_len").unwrap();
            let merged = body[guard..].find("phi i64").unwrap();
            assert!(fallback < merged, "{body}");
            assert!(body[guard..guard + fallback].contains("br i1"), "{body}");
            assert_eq!(
                body.matches("call ptr @imre_seq_data_readonly").count(),
                1,
                "{body}"
            );
            let (_, read_guard) = body.rsplit_once("icmp eq ptr").unwrap();
            let cached = read_guard.find("getelementptr inbounds i64").unwrap();
            let fallback = read_guard
                .find("call i64 @imre_seq_borrow_index_proven_fast(")
                .unwrap();
            let merged = read_guard.find("phi i64").unwrap();
            assert!(cached < fallback && fallback < merged, "{body}");
            assert!(read_guard[..cached].contains("br i1"), "{body}");
        }
    }

    #[test]
    fn transitive_generator_append_keeps_live_sequence_reads() {
        let module = lower(
            "def grow(values: list[str]) -> bool:\n    values.append('added')\n    return True\n\ndef scan(values: list[str]) -> bool:\n    return any(value for value in values if grow(values))\n",
        );
        let facts = analyze(&module);
        assert!(facts[1].rooted[0]);
        assert!(facts[1].length_roots.iter().all(Option::is_none));
        let body = emitted_body(&module, 1);
        assert!(!body.contains("call ptr @imre_seq_data_readonly"), "{body}");
        assert!(
            body.contains("call i64 @imre_seq_borrow_index_proven_fast("),
            "{body}"
        );
    }

    #[test]
    fn transitive_append_keeps_borrowing_but_disables_length_snapshots() {
        let append = function(
            vec![0],
            vec![Type::ListInt],
            vec![Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::Append,
                    vec![Expr::local(0, Type::ListInt), Expr::integer(1)],
                ),
            })],
        );
        let caller = function(
            vec![0],
            vec![Type::ListInt; 2],
            vec![
                Statement::Assign(1, Expr::local(0, Type::ListInt)),
                Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Scope {
                        body: vec![Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Call(
                                0,
                                CallArgs::positional(vec![Expr::local(1, Type::ListInt)]),
                            ),
                        })],
                        value: Box::new(Expr {
                            ty: Type::None,
                            kind: ExprKind::None,
                        }),
                        clear: Vec::new(),
                    },
                }),
            ],
        );
        let facts = analyze(&module(vec![append, caller]));
        assert!(facts[1].locals[1]);
        assert_eq!(facts[1].length_roots, [None, None]);
    }

    #[test]
    fn different_parameter_aliases_and_bytes_lengths_are_not_snapshotted() {
        let function = function(
            vec![0, 1, 2],
            vec![Type::ListInt, Type::ListInt, Type::Bytes, Type::ListInt],
            vec![
                Statement::Assign(3, Expr::local(0, Type::ListInt)),
                Statement::Assign(3, Expr::local(1, Type::ListInt)),
            ],
        );
        let facts = analyze(&module(vec![function]));
        assert!(facts[0].locals[3]);
        assert_eq!(facts[0].length_roots, [Some(0), Some(1), None, None]);
    }
}
