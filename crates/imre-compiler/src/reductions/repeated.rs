//! Reuse an invariant, private numeric computation across a counted loop.
//!
//! Run the original prefix on first entry, including all its exception
//! edges. Subsequent iterations start at the scalar consumer. The outer
//! target, interrupt checks and floating-point reduction order are intact.
use crate::callables::Targets;
use crate::ir::{self, Binary, Builtin, Expr, ExprKind, Function, Module, Node, Statement, Type};
use crate::types::Types;

mod additive;
mod periodic;
mod queries;

#[derive(Clone, Copy)]
enum Branch {
    Then,
    Else,
    TryBody,
}

struct Plan {
    function: usize,
    branches: Vec<(usize, Branch)>,
    index: usize,
    end: usize,
}

/// A range scope owns its control slots. The guard is local to one dynamic
/// entry into that scope. Never lift computations out of a zero-trip loop.
pub(crate) fn specialize(module: &mut Module, targets: &Targets) {
    if !module.source_frames.is_empty()
        || module.has_threads()
        || !crate::split_fields::no_identity_observers(module)
    {
        return;
    }
    periodic::specialize(module);
    additive::specialize(module);
    let mut proofs = Proofs {
        module,
        targets,
        pure: vec![None; module.functions.len()],
    };
    let mut plans = Vec::new();
    for (id, function) in module.functions.iter().enumerate() {
        for (index, statement) in function.body.iter().enumerate() {
            if let Some(end) = proofs.invariant_prefix(function, statement) {
                plans.push(Plan {
                    function: id,
                    branches: Vec::new(),
                    index,
                    end,
                });
            }
        }
        proofs.queries(id, &function.body, &mut Vec::new(), &mut plans);
    }
    for plan in plans {
        let function = &mut module.functions[plan.function];
        let first = function.locals.len();
        function.locals.push(Type::Bool);
        let mut statements = &mut function.body;
        for (i, branch) in plan.branches {
            statements = match (branch, &mut statements[i]) {
                (Branch::Then, Statement::If(_, yes, _)) => yes,
                (Branch::Else, Statement::If(_, _, no)) => no,
                (Branch::TryBody, Statement::Try { body, .. }) => body,
                _ => unreachable!(),
            };
        }
        let Statement::Scope { body: scope, .. } = &mut statements[plan.index] else {
            unreachable!()
        };
        let Statement::For { body, .. } = scope.last_mut().unwrap() else {
            unreachable!()
        };
        let mut prefix: Vec<_> = body.drain(..plan.end).collect();
        prefix.push(Statement::Assign(first, Expr::boolean(false)));
        body.insert(
            0,
            Statement::If(Expr::local(first, Type::Bool), prefix, Vec::new()),
        );
        scope.insert(0, Statement::Assign(first, Expr::boolean(true)));
    }
}

fn scalar(ty: Type) -> bool {
    matches!(ty, Type::Int | Type::Float | Type::Bool)
}

fn numeric(types: &Types, ty: Type) -> bool {
    scalar(ty)
        || matches!(ty, Type::ListInt)
        || (matches!(ty, Type::List(_)) && types.element(ty).is_some_and(scalar))
}

fn inert(types: &Types, ty: Type) -> bool {
    numeric(types, ty)
        || matches!(ty, Type::None | Type::Range | Type::Callable(_))
        || types
            .fields(ty)
            .is_some_and(|fields| fields.iter().all(|&t| numeric(types, t)))
}

struct Proofs<'a> {
    module: &'a Module,
    targets: &'a Targets,
    pure: Vec<Option<bool>>,
}

impl Proofs<'_> {
    /// Indirect calls must have a nonempty, closed target set. A cycle or
    /// an unproved target invalidates the caller. Bound the proof's stack.
    fn callee(&mut self, id: usize, depth: usize) -> bool {
        if let Some(result) = self.pure[id] {
            return result;
        }
        if depth >= 16 {
            return false;
        }
        self.pure[id] = Some(false);
        let module = self.module;
        let f = &module.functions[id];
        let mut private = vec![true; f.locals.len()];
        for &slot in &f.params {
            private[slot] = false;
        }
        // Only assignments can bind a list in the accepted subset. Scope
        // cleanup clears a slot without giving it another list owner.
        ir::walk_writes(&f.body, |slot, value| {
            if let Some(value) = value {
                private[slot] &= matches!(value.kind, ExprKind::List(_));
            }
        });
        let result = self.readonly(f, &f.body, &private, depth + 1);
        self.pure[id] = Some(result);
        result
    }

    /// Arithmetic and checked reads may raise. After one successful
    /// execution they see the same immutable inputs. A callee may build
    /// its own result, but may never write through an incoming edge.
    fn readonly(
        &mut self,
        f: &Function,
        body: &[Statement],
        private: &[bool],
        depth: usize,
    ) -> bool {
        let module = self.module;
        let targets = self.targets;
        let types = &module.types;
        let allowed = |ty| inert(types, ty) || (depth > 0 && queries::input(module, ty));
        // Fusing adjacent zip sums can leave unused tuple slots in a
        // callee's frame. Check its parameters and each actual binding
        // and read. The outer prefix is only a fragment of its function,
        // so keep the conservative frame-wide check there.
        if (depth == 0 && !f.locals.iter().all(|&ty| allowed(ty)))
            || (depth > 0 && !f.params.iter().all(|&i| allowed(f.locals[i])))
        {
            return false;
        }
        ir::all_nodes(body, &mut |node, _| match node {
            Node::Statement(s) => match s {
                Statement::Assign(i, _) => allowed(f.locals[*i]),
                Statement::Clear(_)
                | Statement::Scope { .. }
                | Statement::Expr(_)
                | Statement::If(..)
                | Statement::While(..)
                | Statement::Exhaust
                | Statement::For { .. } => true,
                // Tuple unpacking in a zip consumer moves the checked
                // values into their final slots. Both slots participate
                // in the preservation check through walk_writes. Never
                // move a list past the private-allocation proof.
                Statement::Move(target, source) => [target, source].into_iter().all(|&i| {
                    scalar(f.locals[i]) || (depth > 0 && matches!(f.locals[i], Type::Class(_)))
                }),
                Statement::Break | Statement::Continue => depth > 0,
                Statement::Try {
                    handlers,
                    orelse,
                    finalbody,
                    ..
                } => {
                    // Frame tracking leaves a try/finally around a generator
                    // step. If frames are unobservable the frontend replaces
                    // both markers with None but keeps the exception region.
                    // Never skip an actual cleanup or catch an arbitrary error.
                    depth > 0
                        && orelse.is_empty()
                        && match finalbody.as_slice() {
                            [] => queries::stop_iteration(handlers),
                            [
                                Statement::Expr(Expr {
                                    kind: ExprKind::None,
                                    ..
                                }),
                            ] => handlers.is_empty(),
                            _ => false,
                        }
                }
                // A checked iterator can exhaust normally or reject a
                // length mismatch. Neither path resumes at a later trip.
                Statement::Raise(Some(raised)) => {
                    (raised.cause.is_none()
                        || (depth > 0
                            && raised.cause.as_ref().is_some_and(|cause| {
                                matches!(cause.kind, ExprKind::Builtin(Builtin::ActiveException, _))
                            })))
                        && matches!(raised.exception.kind, ExprKind::Exception { .. })
                }
                Statement::Return(_) => depth > 0,
                _ => false,
            },
            Node::Expression(e) => {
                // A constructor with an arbitrary __init__ can observe how
                // often it runs. The shared field proof admits only plain
                // stores to the new record. Check all operands as usual.
                if let (Type::Class(class), ExprKind::Construct { initializer, args }) =
                    (e.ty, &e.kind)
                {
                    return depth > 0
                        && queries::flat_result(module, e.ty)
                        && module.field_initializer(class, *initializer, args);
                }
                // Cold strict-zip errors and the cause of the compiler's
                // StopIteration conversion never feed a successful result.
                if matches!(e.kind, ExprKind::Exception { .. } | ExprKind::Str(_))
                    || (depth > 0
                        && matches!(e.kind, ExprKind::Builtin(Builtin::ActiveException, _)))
                {
                    return true;
                }
                allowed(e.ty)
                    && match &e.kind {
                        ExprKind::Int(_)
                        | ExprKind::Float(_)
                        | ExprKind::Bool(_)
                        | ExprKind::Local(_)
                        | ExprKind::List(_)
                        | ExprKind::Tuple(_)
                        | ExprKind::None
                        | ExprKind::Scope { .. }
                        | ExprKind::Callable { receiver: None, .. } => true,
                        ExprKind::Field(row, _) => {
                            matches!(row.ty, Type::Tuple(_))
                                || (depth > 0 && matches!(row.ty, Type::Class(_)) && scalar(e.ty))
                        }
                        ExprKind::Present(_)
                        | ExprKind::Absent(_)
                        | ExprKind::Unwrap(_)
                        | ExprKind::Boolean(..)
                        | ExprKind::Conditional(..) => depth > 0,
                        ExprKind::Unary(_, operand) => scalar(operand.ty),
                        ExprKind::Compare(args, ops) => {
                            args.iter().all(|v| scalar(v.ty))
                                && ops.iter().all(|op| {
                                    !matches!(
                                        op,
                                        ruff_python_ast::CmpOp::Is | ruff_python_ast::CmpOp::IsNot
                                    )
                                })
                        }
                        ExprKind::Binary(op, left, right, _) => {
                            (scalar(left.ty) && scalar(right.ty))
                                || (*op == Binary::Multiply
                                    && matches!(left.kind, ExprKind::List(_))
                                    && right.ty == Type::Int)
                        }
                        ExprKind::Call(id, _) => self.callee(*id, depth),
                        ExprKind::Invoke { callable, .. } => {
                            let candidates = targets.get(callable.ty);
                            !candidates.is_empty()
                                && candidates.iter().all(|target| {
                                    let target_fn = &module.functions[target.function];
                                    // A bound receiver is an implicit argument.
                                    // Check its layout as well as every effect
                                    // of the method, including calls it makes.
                                    (!target.bound
                                        || target_fn.params.first().is_some_and(|&i| {
                                            matches!(target_fn.locals[i], Type::Class(_))
                                                && queries::input(module, target_fn.locals[i])
                                        }))
                                        && self.callee(target.function, depth)
                                })
                        }
                        ExprKind::Builtin(op, args) => match op {
                            Builtin::GlobalGet(_) => scalar(e.ty),
                            Builtin::StaticFunction(_) => true,
                            Builtin::Bool => args.iter().all(|arg| scalar(arg.ty)),
                            Builtin::IsNone => depth > 0,
                            Builtin::Len
                            | Builtin::ListGet(_)
                            | Builtin::SequenceGetInBounds
                            | Builtin::TupleGet
                            | Builtin::Float(_) => true,
                            Builtin::Append | Builtin::ListReserveRange => {
                                matches!(args[0].kind, ExprKind::Local(index) if private.get(index) == Some(&true))
                            }
                            _ => false,
                        },
                        _ => false,
                    }
            }
        })
    }

    fn invariant_prefix(&mut self, f: &Function, statement: &Statement) -> Option<usize> {
        let Statement::Scope { body: scope, .. } = statement else {
            return None;
        };
        let Statement::For {
            body,
            target,
            cursor,
            stop,
            step,
            orelse,
            ..
        } = scope.last()?
        else {
            return None;
        };
        // Focus on costly nested work. Do not split an arbitrary chain
        // of scalar assignments or a single reduction.
        let end = body.iter().position(|statement| {
            matches!(statement,
            Statement::Scope { body, .. } if matches!(body.last(), Some(Statement::For { .. })))
        })? + 1;
        let (prefix, tail) = body.split_at(end);
        if tail.is_empty() || !orelse.is_empty() || !self.readonly(f, body, &[], 0) {
            return None;
        }
        let mut defined = vec![true; f.locals.len()];
        for &control in [target, cursor, stop, step] {
            defined[control] = false;
        }
        ir::walk_writes(body, |i, _| defined[i] = false);
        if !independent(prefix, &mut defined.clone()) {
            return None;
        }
        let mut produced = vec![false; f.locals.len()];
        ir::walk_writes(prefix, |slot, _| produced[slot] = true);
        // A range rebinds its target on each trip even if the prefix
        // overwrote it. Such a store must not disappear on later trips.
        let mut preserved = [target, cursor, stop, step]
            .into_iter()
            .all(|&slot| !produced[slot]);
        ir::walk_writes(tail, |slot, _| preserved &= !produced[slot]);
        // No caller, sibling statement or return may observe the identity
        // of scratch objects from separate iterations. Scalar reductions
        // may leave the loop normally.
        for other in &f.body {
            if !std::ptr::eq(other, statement) {
                ir::walk_nodes(std::slice::from_ref(other), &mut |node, _| {
                    if let Node::Expression(Expr {
                        kind: ExprKind::Local(slot),
                        ..
                    })
                    | Node::Statement(Statement::Move(_, slot)) = node
                    {
                        preserved &= scalar(f.locals[*slot]) || defined[*slot];
                    }
                });
            }
        }
        preserved.then_some(end)
    }
}

/// A use may only depend on a loop input that never changes or a local
/// already initialized on this traversal. A nested range may execute zero
/// times, so its writes cannot establish definitions at the merge.
fn independent(suite: &[Statement], known: &mut [bool]) -> bool {
    for statement in suite {
        let reads = |value: &Expr| {
            let mut valid = true;
            ir::walk_operand_expressions(value, &mut |e| match e.kind {
                ExprKind::Local(i) => valid &= known[i],
                ExprKind::Scope { .. } => valid = false,
                _ => {}
            });
            valid
        };
        match statement {
            Statement::Assign(i, value) if reads(value) => known[*i] = true,
            Statement::Clear(i) => known[*i] = false,
            Statement::Scope { body, clear } => {
                if !independent(body, known) {
                    return false;
                }
                for &slot in clear {
                    known[slot] = false;
                }
            }
            Statement::For {
                args,
                body,
                target,
                orelse,
                ..
            } if orelse.is_empty() && args.iter().all(reads) => {
                let mut inner = known.to_vec();
                inner[*target] = true;
                if !independent(body, &mut inner) {
                    return false;
                }
                for (slot, after) in known.iter_mut().zip(inner) {
                    *slot &= after;
                }
            }
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn changed(source: &str) -> usize {
        let graph = crate::modules::SourceGraph::single(source).unwrap();
        let mut module = crate::frontend::lower(&graph).unwrap();
        let targets = Targets::analyze(&module);
        // Match the order in the native pipeline. The raw zip writes
        // tuple temporaries. Only the scalarized form is eligible.
        crate::loop_fusion::specialize(&mut module);
        crate::tuples::scalarize(&mut module);
        let slots = |m: &Module| m.functions.iter().map(|f| f.locals.len()).sum::<usize>();
        let before = slots(&module);
        specialize(&mut module, &targets);
        crate::verify::module(&module).unwrap();
        slots(&module) - before
    }

    #[test]
    fn share_only_unobserved_records_with_field_initializers() {
        let records = include_str!("../../../../tests/fixtures/primitives/invariant_record.py");
        assert_eq!(changed(records), 1);
        let zipped = records.replace(
            "    total = 0",
            "    low = sum(a.value - b.value for a, b in zip(rows, rows, strict=True))
    high = sum(a.value + b.value for a, b in zip(rows, rows, strict=True))
    total = low + high",
        );
        assert_eq!(changed(&zipped), 1);
        // A tuple parameter stays live even after local scalarization.
        let live = records
            .replace(
                "def collect(rows:",
                "def collect(pair: tuple[Sample, Sample], rows:",
            )
            .replace("    total = 0", "    total = pair[0].value")
            .replace(
                "    snapshot = Totals",
                "    pair = (Sample(1), Sample(2))\n    snapshot = Totals",
            )
            .replace("snapshot = collect(rows,", "snapshot = collect(pair, rows,");
        assert_eq!(changed(&live), 0);
        for change in ["snapshot.amount += 1", "rows[0].value += 1"] {
            let source =
                records.replace("checksum +=", &format!("{change}\n            checksum +="));
            assert_eq!(changed(&source), 0);
        }
        // The initializer must use assignment syntax, but its right-hand
        // side can still call a function with observable side effects.
        let logging = records
            .replace(
                "class Totals:",
                "def observed(x: int) -> int:\n    print(x)\n    return x\n\nclass Totals:",
            )
            .replace("self.amount = amount", "self.amount = observed(amount)");
        assert_eq!(changed(&logging), 0);
    }

    #[test]
    fn unpack_requires_pure_dispatch_and_unmodified_results() {
        let unpack = include_str!("../../../../tests/fixtures/primitives/invariant_unpack.py");
        assert_eq!(changed(unpack), 1);
        assert_eq!(
            changed(&unpack.replace("score +=", "total += i\n            score +=")),
            0
        );
        // A possible second dispatch target mutates its receiver, even
        // though the receiver used by the loop is itself read-only.
        // Bind both targets before the first module-level call.
        let (defs, calls) = unpack.split_at(unpack.find("offset = Value(").unwrap());
        assert_eq!(
            changed(&format!(
                "{defs}
class Other:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def shift(self, item: Value) -> int:
        self.value += 1
        return self.value + item.n

print(count([Value(0)], Other(1).shift))
{calls}
"
            )),
            0
        );
    }

    #[test]
    fn query_requires_stable_inputs_and_no_cleanup_effects() {
        let queries = include_str!("../../../../tests/fixtures/primitives/invariant_query.py");
        assert_eq!(changed(queries), 2);
        for change in ["a[0].value += 1", "print(a[0].value)", "a = b"] {
            let impure =
                queries.replace("    return any(", &format!("    {change}\n    return any("));
            // Rebinding an incoming parameter inside the callee is local.
            assert_eq!(changed(&impure), if change == "a = b" { 2 } else { 1 });
        }
        let with_cleanup = queries
            .replace("    return any(", "    try:\n        return any(")
            .replace(
                "def same(",
                "    finally:\n        print(len(a))\n\ndef same(",
            );
        assert_eq!(changed(&with_cleanup), 1);
        assert_eq!(
            changed(&queries.replace("result += 1", "flag = False\n                result += 1")),
            1
        );
    }

    #[test]
    fn repeat_only_private_independent_numeric_work() {
        let fixture = include_str!("../../../../tests/fixtures/primitives/invariant_prefix.py");
        let callback = &fixture[fixture.find("def apply_all").unwrap()..];
        assert_eq!(changed(callback), 1);
        // The proof must close over every target, including calls through
        // a signature forwarded to a comprehension.
        assert_eq!(
            changed(&callback.replace("return numbers[i]", "print(i)\n    return numbers[i]")),
            0
        );
        let source = "def reduce(n: int) -> int:
    total = 0
    for i in range(n):
        x = 1
        for j in range(4):
            x = x * 3 + j
        total += x + i
    return total
print(reduce(7))
";
        assert_eq!(changed(source), 1);
        for edit in [
            "x = i",
            "x = total",
            "x = 1\n        i = 1",
            "print(i)\n        x = 1",
        ] {
            assert_eq!(changed(&source.replace("x = 1", edit)), 0, "{edit}");
        }
        assert_eq!(
            changed(&source.replace("total += x + i", "x += i\n        total += x")),
            0
        );
    }
}
