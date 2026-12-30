//! Keep one successful immediate result of a closed, expensive scalar call
//! in its caller's frame. Different call sites never share storage.
//! A tuple can key this lookup by one field only if its other projections
//! are merely copied or discarded before the return expression.
use super::*;
use crate::ir::{Node, ProcessOperation};

#[derive(Clone, Copy, PartialEq)]
enum Origin {
    Tuple,
    Field(usize),
}

fn origin(expr: &Expr, slots: &[Option<Origin>]) -> Option<Origin> {
    match &expr.kind {
        ExprKind::Local(s) => slots[*s],
        ExprKind::Field(base, at) if origin(base, slots)? == Origin::Tuple => {
            Some(Origin::Field(*at))
        }
        _ => None,
    }
}

fn unpack(body: &[Statement], slots: &mut [Option<Origin>]) -> Option<()> {
    for stmt in body {
        match stmt {
            // Tuple unpacking takes its field temporaries through
            // take_pattern_temporary, an empty scope clearing just the
            // local it returns. Track the move and invalidate the source.
            Statement::Assign(
                dst,
                Expr {
                    kind: ExprKind::Scope { body, value, clear },
                    ..
                },
            ) if body.is_empty() => {
                let (ExprKind::Local(src), [cleared]) = (&value.kind, clear.as_slice()) else {
                    return None;
                };
                if src != cleared || src == dst {
                    return None;
                }
                slots[*dst] = Some(slots[*src].take()?);
            }
            Statement::Assign(s, value) => slots[*s] = Some(origin(value, slots)?),
            Statement::Move(dst, src) if dst != src => slots[*dst] = slots[*src].take(),
            Statement::Clear(s) => slots[*s] = None,
            Statement::Scope { body, clear } => {
                unpack(body, slots)?;
                for &s in clear {
                    slots[s] = None;
                }
            }
            _ => return None,
        }
    }
    Some(())
}

fn projection(m: &Module, f: &Function) -> Option<usize> {
    let [parameter] = f.params.as_slice() else {
        return None;
    };
    let ty = f.locals[*parameter];
    if f.returns != Type::Int
        || !m.types.is_plain_tuple(ty)
        || m.types.fields(ty)?.iter().any(|&t| t != Type::Int)
    {
        return None;
    }
    let (Statement::Return(result), prefix) = f.body.split_last()? else {
        return None;
    };
    let mut slots = vec![None; f.locals.len()];
    slots[*parameter] = Some(Origin::Tuple);
    unpack(prefix, &mut slots)?;
    let mut selected = None;
    let valid = ir::all_operand_nodes(result, None, &mut |node, parent| match node {
        Node::Expression(
            expr @ Expr {
                kind: ExprKind::Local(_),
                ..
            },
        ) => {
            let mut input = origin(expr, &slots);
            if input == Some(Origin::Tuple)
                && let Some(
                    parent @ Expr {
                        kind: ExprKind::Field(_, _),
                        ..
                    },
                ) = parent
            {
                input = origin(parent, &slots);
            }
            let Some(Origin::Field(at)) = input else {
                return false;
            };
            *selected.get_or_insert(at) == at
        }
        // Widening an operand to Optional[T] does not introduce another
        // input. The walk still checks its value and every reachable call.
        Node::Expression(Expr {
            kind: ExprKind::Call(..) | ExprKind::Field(..) | ExprKind::Int(_) | ExprKind::Present(_),
            ..
        }) => true,
        _ => false,
    });
    valid.then_some(selected).flatten()
}

/// Only local scalar computation and reads of privately constructed
/// records. Constructors may initialize fresh storage, never an input.
/// No catch blocks, global state, callback, or earlier failure can affect
/// the next result. Visit each reachable body once, including recursive SCCs.
fn closed(m: &Module, root: usize) -> bool {
    let mut seen = HashSet::new();
    let mut work = vec![root];
    let mut recursive = false;
    let mut remaining = 512usize;
    while let Some(id) = work.pop() {
        if !seen.insert(id) {
            continue;
        }
        recursive |= m.recursive_functions.contains(&id);
        if !ir::all_nodes(&m.functions[id].body, &mut |node, _| {
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            let expr = match node {
                Node::Statement(s) => {
                    return matches!(
                        s,
                        Statement::Assign(..)
                            | Statement::Move(..)
                            | Statement::Clear(_)
                            | Statement::Scope { .. }
                            | Statement::If(..)
                            | Statement::Return(_)
                            | Statement::Raise(Some(_))
                    );
                }
                Node::Expression(e) => e,
            };
            match &expr.kind {
                ExprKind::Int(_)
                | ExprKind::Str(_)
                | ExprKind::Bool(_)
                | ExprKind::None
                | ExprKind::Local(_)
                | ExprKind::Scope { .. }
                | ExprKind::Conditional(..)
                | ExprKind::Absent(_)
                | ExprKind::Present(_)
                | ExprKind::Unwrap(_)
                | ExprKind::Field(..)
                | ExprKind::Exception { .. }
                | ExprKind::Builtin(Builtin::IsNone, _) => true,
                ExprKind::Tuple(_) => m.types.is_plain_tuple(expr.ty),
                ExprKind::Compare(values, _) => values.iter().all(|e| e.ty == Type::Int),
                ExprKind::Binary(Binary::Add | Binary::Subtract | Binary::Multiply, a, b, _) => {
                    a.ty == Type::Int && b.ty == Type::Int
                }
                ExprKind::Call(target, _) => {
                    work.push(*target);
                    true
                }
                ExprKind::Construct { initializer, args } => {
                    matches!(expr.ty,Type::Class(class) if m.field_initializer(class,*initializer,args))
                }
                _ => false,
            }
        }) {
            return false;
        }
    }
    recursive
}

pub(super) fn candidates(m: &Module) -> HashMap<usize, usize> {
    let mut candidates: HashMap<_, _> = m
        .functions
        .iter()
        .enumerate()
        .filter_map(|(id, f)| {
            let field = projection(m, f)?;
            closed(m, id).then_some((id, field))
        })
        .collect();
    // A lowered limit can make even a previously successful call fail.
    if !candidates.is_empty()
        && m.functions.iter().chain([&m.entry]).any(|f| {
            !ir::all_nodes(&f.body, &mut |node, _| {
                !matches!(
                    node,
                    Node::Expression(Expr {
                        kind: ExprKind::Builtin(Builtin::SysSetRecursionLimit, _),
                        ..
                    })
                )
            })
        })
    {
        candidates.clear();
    }
    candidates
}

/// A suspended generator may resume with a different caller depth.
pub(super) fn stable_frame(f: &Function) -> bool {
    ir::all_nodes(&f.body, &mut |node, _| {
        !matches!(
            node,
            Node::Expression(Expr {
                kind: ExprKind::Builtin(
                    Builtin::GeneratorFrameEnter(_)
                        | Builtin::GeneratorFrameLeave
                        | Builtin::Process(
                            ProcessOperation::GeneratorYield
                                | ProcessOperation::ContextYield
                                | ProcessOperation::Await,
                            _
                        ),
                    _
                ),
                ..
            })
        )
    })
}

impl Emitter<'_, '_> {
    pub(super) fn projected_result(
        &mut self,
        id: usize,
        input: &Value,
        field: usize,
        args: &CallArgs,
    ) -> Value {
        let key = self.body.name("%last_key");
        let result = self.body.name("%last_result");
        self.body.entry_slot(&key, "i64", Some("0"));
        self.body.entry_slot(&result, "i64", Some("0"));
        let address = self.field_pointer(input, field);
        let value = self.field_value(&address, Type::Int).operand;
        let old = self.instruction(format!("load i64, ptr {key}"));
        let cached = self.instruction(format!("load i64, ptr {result}"));
        let same = self.instruction(format!("icmp eq i64 {old}, {value}"));
        let signal =
            self.instruction("load atomic i8, ptr @imre_signal_tripped monotonic, align 1");
        let ready = self.instruction(format!("icmp eq i8 {signal}, 0"));
        let hit = self.instruction(format!("and i1 {same}, {ready}"));
        let (start, miss, end) = (self.body.current.clone(), self.label(), self.label());
        self.branch(&hit, &end, &miss);
        self.start(&miss);
        let fresh = self.user_call(id, Type::Int, &[input], false, args.site.fixed());
        // Never retain a borrowed pointer. A heap key or result clears the
        // entry. Zero is neither a valid integer pointer nor an immediate.
        let bits = self.instruction(format!("and i64 {value}, {}", fresh.operand));
        let small = self.instruction(format!("trunc i64 {bits} to i1"));
        let next = self.instruction(format!("select i1 {small}, i64 {value}, i64 0"));
        let saved = self.instruction(format!("select i1 {small}, i64 {}, i64 0", fresh.operand));
        self.line(format!("store i64 {next}, ptr {key}"));
        self.line(format!("store i64 {saved}, ptr {result}"));
        self.forget(&fresh);
        let slow = self.body.current.clone();
        self.jump(&end);
        self.start(&end);
        let operand = self.instruction(format!(
            "phi i64 [{cached}, %{start}], [{}, %{slow}]",
            fresh.operand
        ));
        self.owned(Value {
            operand,
            ty: Type::Int,
            small_integer: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn a_fresh_record_can_flow_to_an_optional_parameter() {
        let fixture = include_str!("../../../../tests/fixtures/classes/earlier_links.py");
        let (defs, _) = fixture.split_once("def exercise()").unwrap();
        let source = format!(
            r#"{defs}
def observe(n: int) -> int:
    print(n)
    return n

def total(n: int) -> int:
    rows: list[tuple[int, int]] = []
    for i in range(n):
        rows.append((i, i // 5))
    return sum(map(estimate, rows))
print(weight(tree(3)))
print(total(32))
"#
        );
        let matches = |source: &str| {
            compile(source, &CompileOptions::default())
                .unwrap()
                .contains("%last_key")
        };
        assert!(matches(&source));
        assert!(!matches(
            &source.replace("factory(depth)", "factory(depth + _tag)")
        ));
        assert!(!matches(
            &source.replace("factory(depth)", "factory(observe(depth))")
        ));
    }

    #[test]
    fn reuse_only_expensive_closed_operations_with_a_single_key() {
        let source = include_str!("../../../../tests/fixtures/callables/projected_calls.py");
        let optimized = compile(source, &CompileOptions::default()).unwrap();
        let count = |llvm: &str| {
            llvm.lines()
                .filter(|s| s.contains("%last_key") && s.contains(" = alloca i64"))
                .count()
        };
        // The last range loop has two copies in the generated code. Check
        // each source call independently by making its other field live.
        assert_eq!(count(&optimized), 4);
        let mut all_fields = source.to_owned();
        for (one, both, sites) in [
            ("return expand(depth)", "return expand(depth + _key)", 1),
            ("return check(depth)", "return check(depth + _key)", 1),
            ("return wide(x)", "return wide(x + _y)", 2),
        ] {
            let changed = source.replace(one, both);
            let llvm = compile(&changed, &CompileOptions::default()).unwrap();
            assert_eq!(count(&llvm), 4 - sites, "{one}");
            all_fields = all_fields.replace(one, both);
        }
        let llvm = compile(&all_fields, &CompileOptions::default()).unwrap();
        assert_eq!(count(&llvm), 0);
        let plain = compile(
            source,
            &CompileOptions {
                plain_native: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert_eq!(count(&plain), 0);
        let limited = format!("import sys\nsys.setrecursionlimit(50)\n{source}");
        let llvm = compile(&limited, &CompileOptions::default()).unwrap();
        assert_eq!(count(&llvm), 0);
    }
}
