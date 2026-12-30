//! Prove the receiver of a byte-returning callback before projecting a stream
//! attribute. Sharing the positional ABI does not imply the same Python owner.

use super::*;

/// Values of a call in evaluation order, or a suspended frame in formal order.
struct Inputs<'a> {
    caller: usize,
    values: &'a [Expr],
    order: Option<&'a [usize]>,
}

/// Follow only checked direct calls, ordinary local stores and transparent
/// views. A function used as a value can receive calls outside that set.
/// Keep this check specific to the observed operand, so an unrelated bound
/// method with the same signature cannot invalidate a proven stream read.
pub(super) fn validate(
    functions: &[ir::Function],
    entry: &ir::Function,
    types: &Types,
    plain_source: impl Fn(usize) -> bool,
) -> StdResult<(), String> {
    let observed_type = |ty| matches!(ty, Type::Callable(_) | Type::BinaryIO);
    let mut observations = Vec::new();
    let mut direct: HashMap<usize, Vec<Inputs<'_>>> = HashMap::new();
    let mut indirect = HashSet::new();
    let mut stores: HashMap<(usize, usize), Vec<Option<&Expr>>> = HashMap::new();
    for (id, function) in functions.iter().chain([entry]).enumerate() {
        ir::walk_nodes(&function.body, &mut |node, _| match node {
            ir::Node::Statement(Statement::Assign(slot, value)) => {
                if observed_type(function.locals[*slot]) {
                    stores.entry((id, *slot)).or_default().push(Some(value));
                }
            }
            // A scope's clear releases a temporary. It cannot introduce a
            // new receiver. Count it separately from value-producing writes.
            ir::Node::Statement(Statement::Scope { clear, .. })
            | ir::Node::Expression(Expr {
                kind: ExprKind::Scope { clear, .. },
                ..
            }) => {
                for &slot in clear {
                    if observed_type(function.locals[slot]) {
                        stores.entry((id, slot)).or_default().push(None);
                    }
                }
            }
            ir::Node::Statement(Statement::Clear(slot)) => {
                if observed_type(function.locals[*slot]) {
                    stores.entry((id, *slot)).or_default().push(None);
                }
            }
            ir::Node::Expression(value) => match &value.kind {
                ExprKind::Call(target, args) => direct.entry(*target).or_default().push(Inputs {
                    caller: id,
                    values: &args.values,
                    order: Some(&args.order),
                }),
                ExprKind::Builtin(
                    Builtin::Process(
                        ir::ProcessOperation::ContextNew { function: target }
                        | ir::ProcessOperation::Coroutine {
                            function: target, ..
                        },
                        _,
                    ),
                    args,
                ) => {
                    // The frame builder already evaluated each operand and
                    // permuted its private tuple into native formal order.
                    if let [
                        Expr {
                            kind: ExprKind::Tuple(fields),
                            ..
                        },
                    ] = args.as_slice()
                    {
                        direct.entry(*target).or_default().push(Inputs {
                            caller: id,
                            values: fields,
                            order: None,
                        });
                    } else {
                        indirect.insert(*target);
                    }
                }
                ExprKind::Callable { function, .. } => {
                    indirect.insert(*function);
                }
                ExprKind::Builtin(Builtin::BinaryReaderName, args) => {
                    observations.push((id, &args[0]));
                }
                _ => {}
            },
            _ => {}
        });
    }
    let diagnostic = || {
        "cannot establish __self__.name for this callback. Keep the method's receiver type or use a binary reader with a known text path".to_owned()
    };
    let mut writes = HashMap::new();
    let mut seen = HashSet::new();
    while let Some((id, value)) = observations.pop() {
        // A sealed memory stream has no name. Any binary file with a
        // str-only projection must instead prove the type of its open
        // operand. An integer descriptor or bytes name is a real value,
        // never a missing attribute.
        if value.ty == Type::BytesIO {
            continue;
        }
        match &value.kind {
            ExprKind::Local(slot) => {
                if !seen.insert((id, *slot)) {
                    continue;
                }
                let function = functions.get(id).unwrap_or(entry);
                let param = function.params.iter().position(|s| s == slot);
                let assigned = stores.get(&(id, *slot)).map_or(&[][..], Vec::as_slice);
                // A move, iteration target, walrus or any other unaccounted
                // writer invalidates the origin proof, even on another path.
                let count = writes.entry(id).or_insert_with(|| function.local_uses().1)[*slot];
                if (param.is_none() && assigned.iter().all(Option::is_none))
                    || count != assigned.len() + usize::from(param.is_some())
                {
                    return Err(format!(
                        "{} A local has an unsupported writer.",
                        diagnostic()
                    ));
                }
                observations.extend(assigned.iter().flatten().map(|&expr| (id, expr)));
                if let Some(index) = param {
                    if !plain_source(id) || indirect.contains(&id) {
                        return Err(diagnostic());
                    }
                    for call in direct.get(&id).ok_or_else(diagnostic)? {
                        let offset = match call.order {
                            Some(order) => *order.get(index).ok_or_else(diagnostic)?,
                            None => index,
                        };
                        observations
                            .push((call.caller, call.values.get(offset).ok_or_else(diagnostic)?));
                    }
                }
            }
            ExprKind::Callable {
                function,
                receiver: Some(context),
            } if types.binary_reader_layout(*function, value.ty, context.ty) => {
                let ExprKind::Tuple(fields) = &context.kind else {
                    return Err(diagnostic());
                };
                let [stream] = fields.as_slice() else {
                    return Err(diagnostic());
                };
                observations.push((id, stream));
            }
            ExprKind::Builtin(
                Builtin::BinaryOpen(_) | Builtin::GzipOpen | Builtin::DynamicOpen,
                args,
            ) if value.ty == Type::BinaryIO => {
                if !args.first().is_some_and(|file| {
                    matches!(file.ty, Type::Str | Type::Path | Type::PurePath(_))
                }) {
                    return Err("a binary reader's __self__.name requires a proven text path. Bytes paths and descriptor names are unsupported here".into());
                }
            }
            // A plain source function really has no __self__. The runtime
            // raises AttributeError, which callers can observe and catch.
            ExprKind::Callable {
                function,
                receiver: None,
            } if plain_source(*function) => {}
            ExprKind::Builtin(Builtin::RecordView | Builtin::StaticFunction(_), args)
                if args.len() == 1 =>
            {
                observations.push((id, &args[0]))
            }
            ExprKind::Conditional(_, yes, no) => {
                observations.push((id, yes));
                observations.push((id, no));
            }
            ExprKind::Scope { value, .. } => observations.push((id, value)),
            _ => return Err(diagnostic()),
        }
    }
    Ok(())
}
