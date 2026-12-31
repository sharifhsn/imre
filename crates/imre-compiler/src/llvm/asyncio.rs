//! One-shot coroutine and context-manager thunks pass arguments from their
//! captured tuple using the target's native ownership convention.

use super::*;

pub(super) fn adapters(emitter: &mut Emitter<'_, '_>) {
    let units = &mut *emitter.output;
    let resource_types = &emitter.resource_types;
    let attrs = if emitter.sanitize {
        " sanitize_address"
    } else {
        ""
    };
    for (&id, frame) in &emitter.async_frames {
        let function = &emitter.module.functions[id];
        let target = units.function_name(id);
        let thunk = units.async_name(id);
        units.define_function(
            units.function_owner(id),
            &thunk,
            "i64",
            "ptr %frame",
            attrs,
            |output| {
                let args = function
                    .params
                    .iter()
                    .enumerate()
                    .map(|(index, &slot)| {
                        let ty = function.locals[slot];
                        load_arg(output, frame, index, ty, resource_types.contains(&ty))
                    })
                    .collect();
                invoke(output, format!("@{target}"), args, function.returns);
            },
        );
    }
    for (&id, (frame, result)) in &emitter.async_invoke_frames {
        units.define_function(
            units.entry,
            &format!("async_invoke_{id}"),
            "i64",
            "ptr %frame",
            attrs,
            |output| {
                let ty = Type::Callable(id);
                let (params, returns) = emitter.module.types.signature(ty).unwrap();
                // Only cold coroutine adapters consume the callable record.
                // A thread or executor uses the ordinary indirect-call ABI.
                // The frame owns the callable throughout the call, so a bound
                // method may borrow the receiver stored in its second word.
                let cold = matches!(returns, Type::Coroutine(_));
                let callable = load_arg(output, frame, 0, ty, cold);
                writeln!(output, "  %target = load ptr, {callable}").unwrap();
                let first = if cold {
                    callable
                } else {
                    output.push_str(
                        "  %slot = getelementptr ptr, ptr %word0, i64 1
  %context = load ptr, ptr %slot
",
                    );
                    "ptr %context".to_owned()
                };
                let mut args = vec![first];
                args.extend(params.iter().enumerate().map(|(index, &ty)| {
                    load_arg(output, frame, index + 1, ty, resource_types.contains(&ty))
                }));
                invoke(output, "%target".to_owned(), args, *result);
            },
        );
    }
}

fn load_arg(output: &mut String, frame: &str, index: usize, ty: Type, transfer: bool) -> String {
    let llvm = ty.llvm();
    let storage = storage_type(ty);
    writeln!(
        output,
        "  %field{index} = getelementptr %{frame}, ptr %frame, i32 0, i32 {index}"
    )
    .unwrap();
    writeln!(output, "  %word{index} = load {storage}, ptr %field{index}").unwrap();
    if transfer {
        // Move this private frame's owner into the parameter. Rebinding can
        // now finalize it while the body is still running or suspended.
        writeln!(
            output,
            "  store {storage} zeroinitializer, ptr %field{index}"
        )
        .unwrap();
    }
    if storage == llvm {
        format!("{llvm} %word{index}")
    } else {
        writeln!(
            output,
            "  %arg{index} = trunc {storage} %word{index} to {llvm}"
        )
        .unwrap();
        format!("{llvm} %arg{index}")
    }
}

fn invoke(output: &mut String, target: String, args: Vec<String>, result: Type) {
    let ty = result.llvm();
    writeln!(
        output,
        "  %result = call {ty} {target}({})",
        args.join(", ")
    )
    .unwrap();
    if ty == "i64" {
        output.push_str("  ret i64 %result\n");
    } else {
        let op = match ty {
            "ptr" => "ptrtoint",
            "double" => "bitcast",
            _ => "zext",
        };
        writeln!(
            output,
            "  %word = {op} {ty} %result to i64\n  ret i64 %word"
        )
        .unwrap();
    }
}
