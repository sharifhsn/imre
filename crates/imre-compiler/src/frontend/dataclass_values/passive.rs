//! Generated equality is optional in a closed program. Python containers
//! compare identical NaN objects by identity first. A machine float has
//! already lost that identity. Only permit a record with such a field
//! when its generated comparison can never run.

use super::*;

pub(super) const FLOAT_EQUALITY: &str = "generated dataclass equality cannot compare float-containing containers; use field(compare=False) or dataclass(eq=False)";

/// Keep records in typed locals, parameters and optional values. Do not
/// allow nested records, containers or erased values to hide comparisons.
/// The IR walk includes calls in handlers and eager expression scopes.
fn passive(
    class: usize,
    classes: &ClassInfo,
    functions: &[ir::Function],
    entry: &ir::Function,
) -> bool {
    let owner = Type::Class(class);
    let types = classes.types;
    let direct = |ty| ty == owner || types.payload(ty) == Some(owner);
    // Shared shapes can have exponentially many paths from the root.
    // Each stored type needs visiting once. Stop on the first escape.
    fn separate(ty: Type, owner: Type, types: &Types, seen: &mut HashSet<Type>) -> bool {
        ty != owner
            && (!seen.insert(ty)
                || types
                    .children(ty)
                    .into_iter()
                    .all(|field| separate(field, owner, types, seen)))
    }
    let mut seen = HashSet::new();
    if !classes
        .fields
        .iter()
        .flatten()
        .all(|&ty| separate(ty, owner, types, &mut seen))
    {
        return false;
    }
    functions.iter().chain([entry]).all(|function| {
        if !function
            .locals
            .iter()
            .chain([&function.returns])
            .all(|&ty| direct(ty) || separate(ty, owner, types, &mut seen))
        {
            return false;
        }
        ir::all_nodes(&function.body, &mut |node, parent| {
            let ir::Node::Expression(value) = node else {
                return true;
            };
            if !direct(value.ty) {
                return separate(value.ty, owner, types, &mut seen);
            }
            let Some(parent) = parent else {
                // Plain statements store, return, discard or branch.
                return true;
            };
            match &parent.kind {
                ExprKind::Field(..)
                | ExprKind::Call(..)
                | ExprKind::Builtin(
                    Builtin::IsNone
                    | Builtin::IsInstance(_)
                    | Builtin::PointerIdentity
                    | Builtin::GlobalSet(_)
                    | Builtin::MutableGlobalSet(_),
                    _,
                ) => true,
                ExprKind::Present(_)
                | ExprKind::Unwrap(_)
                | ExprKind::Conditional(..)
                | ExprKind::Bind(..)
                | ExprKind::Scope { .. } => direct(parent.ty),
                ExprKind::Compare(_, ops) => {
                    ops.iter().all(|op| matches!(op, CmpOp::Is | CmpOp::IsNot))
                }
                _ => false,
            }
        })
    })
}

pub(in crate::frontend) fn validate_uses(
    deferred: &[(usize, usize)],
    classes: &ClassInfo,
    graph: &SourceGraph,
    functions: &[ir::Function],
    entry: &ir::Function,
) -> Result<(), String> {
    let mut checked = HashSet::new();
    for &(class, index) in deferred {
        if checked.insert(class) && !passive(class, classes, functions, entry) {
            let field = &classes.declarations.definitions[class].fields[index];
            return Err(graph.modules[field.module].error(&field.ty, FLOAT_EQUALITY));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::FLOAT_EQUALITY;
    use crate::{CompileOptions, check_file_with_options};

    #[test]
    fn only_defer_provably_unused_container_equality() {
        let workspace = tempfile::tempdir().unwrap();
        let source = workspace.path().join("example.py");
        let header =
            "from dataclasses import dataclass\n@dataclass\nclass Data:\n    values: list[float]\n";
        let options = CompileOptions {
            reachable_only: true,
            ..Default::default()
        };
        let check = |body: &str| {
            std::fs::write(&source, format!("{header}{body}")).unwrap();
            check_file_with_options(&source, None, &options)
        };
        check("value = Data([1.5])\nprint(value.values[0])\n").unwrap();
        assert!(
            crate::check_file(&source, None)
                .unwrap_err()
                .contains(FLOAT_EQUALITY)
        );
        // Membership and list equality can already fail before the closed-world
        // escape check. Also exercise a well-typed nested use that reaches it.
        for (usage, reason) in [
            ("a == b", FLOAT_EQUALITY),
            ("a != b", FLOAT_EQUALITY),
            ("len([a])", FLOAT_EQUALITY),
            (
                "a in [b]",
                "membership requires a concrete dictionary or set",
            ),
            (
                "[a] == [b]",
                "container and optional value comparisons are unsupported",
            ),
        ] {
            let error = check(&format!(
                "x = float('nan')\na = Data([x])\nb = Data([x])\nprint({usage})\n"
            ))
            .unwrap_err();
            assert!(error.contains(reason), "{usage}: {error}");
        }
    }
}
