//! Peel a pure returning arm from a recursive record walk.
//!
//! The full frame, including its stack-growth boundary, is still entered on
//! a missing edge, an inconclusive equality test or a depth-limit failure.
//! The first returning path requires no proof about the recursive arm.
//! Follow more than one edge only for a separately checked recursive step.
use super::*;

fn local(expr: &Expr, slot: usize) -> bool {
    matches!(expr.kind, ExprKind::Local(id) if id == slot)
}

fn field(expr: &Expr, slot: usize, ty: Type) -> Option<usize> {
    let (object, index) = expr.stored_field()?;
    (expr.ty == ty && local(object, slot)).then_some(index)
}

// A method-initialized attribute is a guarded load in a temporary scope.
// Prove the complete successful path, including which locals it clears.
// Avoid speculating the payload load when the guard is false.
fn edge(expr: &Expr, receiver: usize) -> Option<(Option<usize>, usize)> {
    if let Some(link) = field(expr, receiver, expr.ty) {
        return Some((None, link));
    }
    let ExprKind::Scope { body, value, clear } = &expr.kind else {
        return None;
    };
    if let [Statement::If(ready, yes, _)] = body.as_slice()
        && yes.is_empty()
        && clear.is_empty()
    {
        return Some((
            Some(field(ready, receiver, Type::Bool)?),
            field(value, receiver, expr.ty)?,
        ));
    }
    let [
        Statement::Assign(object, source),
        Statement::If(ready, yes, _),
    ] = body.as_slice()
    else {
        return None;
    };
    let [Statement::Assign(result, payload)] = yes.as_slice() else {
        return None;
    };
    if !local(source, receiver)
        || !local(value, *result)
        || clear.as_slice() != [*object, *result]
        || *object == *result
        || [*object, *result].contains(&receiver)
    {
        return None;
    }
    Some((
        Some(field(ready, *object, Type::Bool)?),
        field(payload, *object, expr.ty)?,
    ))
}

/// Exact forwarding followed only by optional path compression. Calls
/// with defaults, changed arguments, other side effects or a different
/// assignment destination must enter the original Python frame.
fn compresses(
    function: &Function,
    target: usize,
    body: &[Statement],
    child: usize,
    link: usize,
    ready: usize,
) -> bool {
    let [receiver, update] = function.params.as_slice() else {
        return false;
    };
    if function.locals[*update] != Type::Bool || child == *update {
        return false;
    }
    let [
        Statement::Assign(dest, call),
        Statement::If(condition, setters, otherwise),
    ] = body
    else {
        return false;
    };
    let ExprKind::Call(id, args) = &call.kind else {
        return false;
    };
    let [next, flag] = args.values.as_slice() else {
        return false;
    };
    if *id != target
        || args.order.as_slice() != [0, 1]
        || !local(next, child)
        || !local(flag, *update)
        || *dest != child
        || !local(condition, *update)
        || !otherwise.is_empty()
    {
        return false;
    }
    let setters = match setters.as_slice() {
        [Statement::Scope { body, clear }] if clear.is_empty() => body.as_slice(),
        other => other,
    };
    let [
        Statement::SetField(owner, field, value),
        Statement::SetField(holder, guard, yes),
    ] = setters
    else {
        return false;
    };
    local(owner, *receiver)
        && *field == link
        && local(value, child)
        && local(holder, *receiver)
        && *guard == ready
        && matches!(yes.kind, ExprKind::Bool(true))
}

pub(super) fn returning_arm(
    module: &Module,
    function: &Function,
    target: usize,
    active_frames: bool,
) -> Option<String> {
    let Type::Class(id) = function.returns else {
        return None;
    };
    let receiver = *function.params.first()?;
    if function.locals[receiver] != function.returns
        || module.class_metadata.get(id)?.value_struct
        || !module.types.concrete_subclasses(id).is_empty()
        || !function.params[1..]
            .iter()
            .all(|&slot| matches!(function.locals[slot], Type::Bool | Type::Int | Type::Float))
    {
        return None;
    }
    let [
        Statement::Assign(dest, load),
        Statement::If(test, recursive, otherwise),
        Statement::Return(ret),
    ] = function.body.as_slice()
    else {
        return None;
    };
    if *dest == receiver
        || !otherwise.is_empty()
        || !local(ret, *dest)
        || function.locals[*dest] != function.returns
        || load.ty != function.returns
    {
        return None;
    }
    let (ready, link) = edge(load, receiver)?;
    let fields = module.class_fields.get(id)?;
    if fields.get(link) != Some(&function.returns)
        || !module.class_metadata[id].traced_slots.contains(&link)
        || ready.is_some_and(|r| fields.get(r) != Some(&Type::Bool))
    {
        return None;
    }
    // Equal bits prove equal keys for both layouts. Unequal bits only
    // prove inequality for raw keys or two tagged immediates. Distinct
    // heap owners can represent the same integer.
    let ExprKind::Compare(values, ops) = &test.kind else {
        return None;
    };
    let ([left, right], [CmpOp::NotEq]) = (values.as_slice(), ops.as_slice()) else {
        return None;
    };
    let key = field(left, *dest, Type::Int)?;
    if field(right, receiver, Type::Int)? != key || fields.get(key) != Some(&Type::Int) {
        return None;
    }
    let class = record_name(function.returns);
    let available = if active_frames {
        "active_recursion_available"
    } else {
        "imre_recursion_available"
    };
    // A bounded, read-only prefix can fail without rolling back stores.
    // No references can move during discovery. The original receiver owns
    // the path until a successful walk rewrites links in reverse order.
    let walk = ready.filter(|&flag| {
        active_frames && compresses(function, target, recursive, *dest, link, flag)
    });
    let mut code = String::new();
    let mismatch = if walk.is_some() {
        writeln!(code, "  %path = alloca [16 x ptr]").unwrap();
        "walk_start"
    } else {
        "full_frame"
    };
    if let Some(ready) = ready {
        writeln!(
            code,
            "  %flag = getelementptr inbounds %{class}, ptr %arg0, i32 0, i32 {ready}
  %word = load i64, ptr %flag
  %ready = trunc i64 %word to i1
  br i1 %ready, label %read_link, label %full_frame
read_link:"
        )
        .unwrap();
    }
    writeln!(
        code,
        "  %edge_slot = getelementptr inbounds %{class}, ptr %arg0, i32 0, i32 {link}
  %edge = load ptr, ptr %edge_slot
  %next_slot = getelementptr inbounds %{class}, ptr %edge, i32 0, i32 {key}
  %next_key = load i64, ptr %next_slot
  %own_slot = getelementptr inbounds %{class}, ptr %arg0, i32 0, i32 {key}
  %own_key = load i64, ptr %own_slot
  %same_key = icmp eq i64 %next_key, %own_key
  br i1 %same_key, label %check_depth, label %{mismatch}
check_depth:
  %available = call i1 @{available}()
  br i1 %available, label %return_link, label %full_frame, !prof !1
return_link:
  call void @record_retain_shared(ptr %edge)
  ret ptr %edge"
    )
    .unwrap();
    if let Some(flag) = walk {
        let raw = module.word_field(function.returns, key);
        let steps = include_str!("short_links.ll")
            .replace("RAW", if raw { "true" } else { "false" })
            .replace("CLASS", &class)
            .replace("READY", &flag.to_string())
            .replace("LINK", &link.to_string())
            .replace("KEY", &key.to_string());
        code.push_str(&steps);
    }
    code.push_str("full_frame:\n");
    Some(code)
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn path_compression_requires_exact_forwarding_and_stores() {
        let source = include_str!("../../../../tests/fixtures/classes/recursive_return.py");
        let emits_walk = |program: &str| {
            compile(program, &CompileOptions::default())
                .unwrap()
                .contains("walk_start:")
        };
        assert!(emits_walk(source));
        for changed in [
            source.replace("resolve(update)", "resolve(False)"),
            source.replace("if update:", "if not update:"),
            source.replace("self.edge = next_node", "self.edge = self"),
            source.replace("if update:", "print(update)\n            if update:"),
        ] {
            assert!(!emits_walk(&changed));
        }
    }

    #[test]
    fn word_keys_preserve_recursive_paths_without_testing_their_low_bits() {
        let source = include_str!("../../../../tests/fixtures/classes/recursive_return.py");
        let mut options = CompileOptions::default();
        let tagged = compile(source, &options).unwrap();
        assert!(tagged.contains("%keys_known = or i1 false, %first_small"));
        options.policy.integers = crate::IntegerSemantics::Wrap64;
        let words = compile(source, &options).unwrap();
        assert!(words.contains("%keys_known = or i1 true, %first_small"));
        assert!(words.contains("%key_known = or i1 true, %simple"));
        for unsafe_step in [
            source.replace("next_node.key !=", "next_node.key + 1 !="),
            source.replace("resolve(update)", "resolve(False)"),
            source.replace("if update:", "print(update)\n            if update:"),
        ] {
            assert!(
                !compile(&unsafe_step, &options)
                    .unwrap()
                    .contains("walk_start:")
            );
        }
    }

    #[test]
    fn an_early_record_return_requires_a_pure_equal_key_path() {
        let program = include_str!("../../../../tests/fixtures/classes/recursive_return.py");
        let normal = CompileOptions::default();
        let llvm = compile(program, &normal).unwrap();
        let marker = "br i1 %available, label %return_link";
        assert_eq!(llvm.matches(marker).count(), 1);
        assert!(llvm.contains("call i1 @active_recursion_available()"));
        assert!(llvm.contains("br i1 %ready, label %read_link, label %full_frame"));
        let plain = CompileOptions {
            plain_native: true,
            ..Default::default()
        };
        assert!(!compile(program, &plain).unwrap().contains(marker));
        for altered in [
            program.replace("next_node.key !=", "next_node.key + 1 !="),
            program.replace(
                "next_node = self.edge",
                "print(self.key)\n        next_node = self.edge",
            ),
            program.replace("return next_node", "return self"),
        ] {
            assert!(!compile(&altered, &normal).unwrap().contains(marker));
        }
    }
}
