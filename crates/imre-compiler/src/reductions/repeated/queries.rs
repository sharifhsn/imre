//! A scalar query on stable inputs can feed a repeated reduction. Test
//! both arms of a dispatch, including calls reachable through the query.
//! Retain all range updates and the original order of the accumulator.
use super::{
    Branch, Builtin, ExprKind, Function, Module, Node, Plan, Proofs, Statement, Type, ir, scalar,
};

fn result(module: &Module, ty: Type) -> bool {
    scalar(ty) || module.types.payload(ty).is_some_and(scalar)
}

/// An immutable use of a flat result may read numbers and presence bits.
/// No mutable edge can escape via one of these fields.
pub(super) fn flat_result(module: &Module, ty: Type) -> bool {
    matches!(ty, Type::Class(i) if module.class_fields[i].iter().all(|&t| result(module, t)))
}

pub(super) fn input(module: &Module, ty: Type) -> bool {
    let item = module.types.element(ty).unwrap_or(ty);
    result(module, ty)
        || matches!(item, Type::Class(i) if module.class_fields[i].iter().copied().all(scalar))
}

/// Recognize the generator conversion and the two local map/filter
/// exhaustion paths. None can export the exception as a successful value.
pub(super) fn stop_iteration(handlers: &[ir::ExceptHandler]) -> bool {
    matches!(handlers, [ir::ExceptHandler {
        matcher: ir::ExceptionMatcher::Categories(kinds),
        name: None, body,
    }] if kinds.as_slice() == [crate::frontend::exception_kind("StopIteration").unwrap()]
        && matches!(body.as_slice(),
            [Statement::Raise(Some(_))]
            | [Statement::Clear(_), Statement::Break]
            | [Statement::Assign(_, ir::Expr { kind: ExprKind::Bool(false), .. })]))
}

fn destination(statement: &Statement) -> Option<usize> {
    match statement {
        Statement::Assign(i, value) if matches!(value.kind, ExprKind::Call(..)) => Some(*i),
        Statement::If(_, yes, no) => {
            let ([left @ Statement::Assign(..)], [right @ Statement::Assign(..)]) =
                (yes.as_slice(), no.as_slice())
            else {
                return None;
            };
            let slot = destination(left)?;
            (destination(right)? == slot).then_some(slot)
        }
        _ => None,
    }
}

/// A destructuring assignment first saves its tuple, projects the fields
/// into temporaries and drops the tuple before rebinding any source name.
/// Only the scalar destinations may survive this scope.
fn unpack<'a>(m: &Module, f: &Function, head: &'a Statement) -> Option<&'a [Statement]> {
    let Statement::Scope { body, clear } = head else {
        return None;
    };
    let [first @ Statement::Assign(tuple, call), rest @ ..] = body.as_slice() else {
        return None;
    };
    if !matches!(call.kind, ExprKind::Call(..))
        || !clear.contains(tuple)
        || !matches!(call.ty, Type::Tuple(_))
        || !m.types.fields(call.ty)?.iter().copied().all(scalar)
    {
        return None;
    }
    let mut projected = vec![false; f.locals.len()];
    let mut live = true;
    for s in rest {
        match s {
            Statement::Assign(i, value) if scalar(f.locals[*i]) => match &value.kind {
                ExprKind::Field(row, _)
                    if live
                        && clear.contains(i)
                        && matches!(row.kind, ExprKind::Local(t) if t == *tuple) =>
                {
                    projected[*i] = true;
                }
                ExprKind::Scope {
                    body,
                    value,
                    clear: release,
                } if !live
                    && body.is_empty()
                    && !clear.contains(i)
                    && matches!(value.kind, ExprKind::Local(j)
                        if projected[j] && release.as_slice() == [j]) => {}
                _ => return None,
            },
            Statement::Clear(i) if *i == *tuple && live => live = false,
            _ => return None,
        }
    }
    (!live).then_some(std::slice::from_ref(first))
}

impl Proofs<'_> {
    /// No handler, enclosing loop or suspended expression can revisit
    /// part of the guarded computation. On an error the range exits
    /// before any enclosing handler gains control.
    pub(super) fn queries(
        &mut self,
        function: usize,
        suite: &[Statement],
        branches: &mut Vec<(usize, Branch)>,
        plans: &mut Vec<Plan>,
    ) {
        for (index, statement) in suite.iter().enumerate() {
            match statement {
                Statement::If(_, yes, no) => {
                    for (positive, branch) in [(Branch::Then, yes), (Branch::Else, no)] {
                        branches.push((index, positive));
                        self.queries(function, branch, branches, plans);
                        branches.pop();
                    }
                }
                Statement::Try { body, .. } => {
                    branches.push((index, Branch::TryBody));
                    self.queries(function, body, branches, plans);
                    branches.pop();
                }
                Statement::Scope { body, .. } if self.query_loop(function, body) => {
                    plans.push(Plan {
                        function,
                        index,
                        branches: branches.clone(),
                        end: 1,
                    });
                }
                _ => {}
            }
        }
    }

    fn query_loop(&mut self, id: usize, scope: &[Statement]) -> bool {
        let [
            Statement::For {
                body,
                target,
                cursor,
                stop,
                step,
                orelse,
                ..
            },
        ] = scope
        else {
            return false;
        };
        let [head, tail @ ..] = body.as_slice() else {
            return false;
        };
        let m = self.module;
        let f = &m.functions[id];
        let prefix = std::slice::from_ref(head);
        let saved = destination(head);
        let record = saved.filter(|&i| flat_result(m, f.locals[i]));
        let arguments = match saved {
            Some(i) if result(m, f.locals[i]) => prefix,
            Some(_) if record.is_some() => prefix,
            None if matches!(head, Statement::Scope { .. }) => {
                let Some(call) = unpack(m, f, head) else {
                    return false;
                };
                call
            }
            _ => return false,
        };
        let mut produced = vec![false; f.locals.len()];
        ir::walk_writes(prefix, |i, _| produced[i] = true);
        if tail.is_empty()
            || !orelse.is_empty()
            || [target, cursor, stop, step]
                .into_iter()
                .any(|&i| produced[i])
        {
            return false;
        }

        // All prefix operands must be untouched for the entire trip,
        // including the implicit writes to the induction slots.
        let mut written = vec![false; f.locals.len()];
        ir::walk_writes(scope, |slot, _| written[slot] = true);
        if !ir::all_nodes(arguments, &mut |node, _| match node {
            Node::Statement(s) => matches!(s, Statement::If(..) | Statement::Assign(..)),
            Node::Expression(e) => match &e.kind {
                ExprKind::Local(i) => !written[*i],
                ExprKind::Int(_) | ExprKind::Bool(_) | ExprKind::Float(_) | ExprKind::Str(_) => {
                    true
                }
                ExprKind::Compare(args, _) => {
                    args.iter().all(|a| scalar(a.ty) || a.ty == Type::Str)
                }
                ExprKind::Call(i, _) => {
                    (result(m, e.ty)
                        || matches!(e.ty, Type::Tuple(_))
                        || record.is_some_and(|slot| e.ty == f.locals[slot]))
                        && self.callee(*i, 0)
                }
                _ => false,
            },
        }) {
            return false;
        }

        // Nothing in the consumer may write through an alias, replace the
        // saved result or perform an indirect call. Recompute the scalar
        // updates on every trip, even for a constant true predicate.
        ir::all_nodes(tail, &mut |node, _| match node {
            Node::Statement(Statement::If(..)) => true,
            Node::Statement(Statement::Assign(i, _)) => !produced[*i] && scalar(f.locals[*i]),
            Node::Statement(_) => false,
            Node::Expression(e) => {
                if let ExprKind::Local(i) = e.kind
                    && Some(i) == record
                {
                    return true;
                }
                if let ExprKind::Field(parent, _) = &e.kind {
                    return result(m, e.ty)
                        && matches!(parent.kind, ExprKind::Local(i) if Some(i) == record);
                }
                if let ExprKind::Compare(args, _) = &e.kind {
                    return args.iter().all(|a| result(m, a.ty));
                }
                result(m, e.ty)
                    && matches!(
                        &e.kind,
                        ExprKind::Local(_)
                            | ExprKind::Int(_)
                            | ExprKind::Float(_)
                            | ExprKind::Bool(_)
                            | ExprKind::Binary(..)
                            | ExprKind::Unary(..)
                            | ExprKind::Unwrap(_)
                            | ExprKind::Builtin(Builtin::IsNone, _)
                    )
            }
        })
    }
}
