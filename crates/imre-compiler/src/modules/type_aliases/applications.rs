//! Applications of legacy unions over generic records. Follow aliases by
//! declaration identity and keep each argument in its own module. The
//! annotation view does not create a class or execute a subscription.

use super::*;

#[derive(Clone, Copy)]
pub(crate) struct RecordArm<'a> {
    pub(crate) record: DefinitionId,
    pub(crate) parameter: DefinitionId,
    pub(crate) module: ModuleId,
    pub(crate) argument: &'a ast::Expr,
}

pub(super) fn variable(
    modules: &[SourceModule],
    module: ModuleId,
    expr: &ast::Expr,
) -> Option<DefinitionId> {
    let name = expr.as_name_expr()?;
    let Binding::Value(id) = resolve_binding(modules, module, expr)? else {
        return None;
    };
    let source = &modules[id.module];
    let ast::Stmt::Assign(def) = source.parsed.suite().get(id.statement)? else {
        return None;
    };
    let [ast::Expr::Name(target)] = def.targets.as_slice() else {
        return None;
    };
    let call = def.value.as_call_expr()?;
    if source.rebound_values.contains(&id.statement)
        || source.bindings.get(target.id.as_str()) != Some(&Binding::Value(id))
        || (module == id.module && (def.end() > expr.start() || name.id != target.id))
        || call.arguments.keywords.len() > 1
        || resolve_binding(modules, id.module, &call.func)
            != Some(Binding::Intrinsic(Intrinsic::TypeVar))
        || !matches!(call.arguments.args.as_slice(), [ast::Expr::StringLiteral(label)]
            if label.value.to_str() == target.id.as_str())
        || !call.arguments.keywords.iter().all(|k| {
            k.arg.as_deref() == Some("bound")
                && matches!(&k.value, ast::Expr::Name(n)
                if matches!(n.id.as_str(), "int" | "str" | "bytes" | "Exception" | "BaseException")
                && !source.bindings.contains_key(n.id.as_str()))
        })
    {
        return None;
    }
    Some(id)
}

fn arguments(expr: &ast::Expr) -> &[ast::Expr] {
    match expr {
        ast::Expr::Tuple(t) => t.elts.as_slice(),
        arg => std::slice::from_ref(arg),
    }
}

fn template<'a>(
    modules: &'a [SourceModule],
    module: ModuleId,
    app: &'a ast::ExprSubscript,
    depth: usize,
) -> Option<Vec<RecordArm<'a>>> {
    if depth == 0 {
        return None;
    }
    match resolve_binding(modules, module, &app.value)? {
        Binding::Intrinsic(Intrinsic::Union) => {
            let args = arguments(&app.slice);
            if args.len() < 2 {
                return None;
            }
            args.iter()
                .map(|arg| {
                    let arm = arg.as_subscript_expr()?;
                    let (record, parameter) = generic_identity(modules, module, arm)?;
                    Some(RecordArm {
                        record,
                        parameter,
                        module,
                        argument: &arm.slice,
                    })
                })
                .collect()
        }
        Binding::TypeAlias(owner, index) => {
            let TypeAlias::Expression(ast::Expr::Subscript(original)) =
                modules[owner].aliases.get(index)?
            else {
                return None;
            };
            let mut arms = template(modules, owner, original, depth - 1)?;
            // Python orders free variables by first occurrence. Substitute
            // simultaneously, so an argument can itself be a free variable
            // or a permutation of the original parameters.
            let mut params = indexmap::IndexSet::new();
            for arm in &arms {
                if let Some(key) = variable(modules, arm.module, arm.argument) {
                    params.insert(key);
                }
            }
            let args = arguments(&app.slice);
            if params.is_empty() || params.len() != args.len() {
                return None;
            }
            for arm in &mut arms {
                if let Some(key) = variable(modules, arm.module, arm.argument) {
                    let pos = params.get_index_of(&key)?;
                    arm.module = module;
                    arm.argument = &args[pos];
                }
            }
            Some(arms)
        }
        _ => None,
    }
}

// Only pure type operands may disappear at module initialization. In
// particular do not infer an alias from a user __class_getitem__ method.
pub(super) fn inert_application(
    modules: &[SourceModule],
    module: ModuleId,
    sub: &ast::ExprSubscript,
) -> bool {
    if !matches!(
        resolve_binding(modules, module, &sub.value),
        Some(Binding::TypeAlias(..))
    ) {
        return false;
    }
    template(modules, module, sub, 32).is_some() && arguments(&sub.slice).iter().all(|arg| {
        if arg.is_none_literal_expr() || variable(modules, module, arg).is_some() {
            return true;
        }
        if let Some(Binding::Definition(id)) = resolve_binding(modules, module, arg) {
            let source = &modules[id.module];
            if ordinary_alias_class(modules, id) {
                return true;
            }
            // Passing a plain subclass of a builtin exception is inert.
            // Its actual bound is checked from the collected class below.
            return matches!(source.parsed.suite().get(id.statement), Some(ast::Stmt::ClassDef(c))
                    if c.decorator_list.is_empty() && c.type_params.is_none()
                    && c.arguments.as_ref().is_some_and(|a| a.keywords.is_empty()
                       && matches!(a.args.as_slice(), [ast::Expr::Name(n)]
                         if matches!(n.id.as_str(), "Exception" | "BaseException")
                            && !source.bindings.contains_key(n.id.as_str()))));
        }
        static_argument(modules, module, arg, true)
    })
}

impl SourceGraph {
    pub(crate) fn has_record_aliases(&self) -> bool {
        self.modules.iter().enumerate().any(|(module, unit)|
            unit.aliases.iter().any(|alias| matches!(alias,
                TypeAlias::Expression(ast::Expr::Subscript(sub))
                    if matches!(resolve_binding(&self.modules, module, &sub.value), Some(Binding::Intrinsic(Intrinsic::Union)))
                    && template(&self.modules, module, sub, 1).is_some())))
    }

    pub(crate) fn record_application<'a>(
        &'a self,
        module: ModuleId,
        sub: &'a ast::ExprSubscript,
    ) -> Option<Vec<RecordArm<'a>>> {
        if !matches!(
            self.resolve_type(module, &sub.value),
            Some(Binding::TypeAlias(..))
        ) {
            return None;
        }
        let arms = template(&self.modules, module, sub, 32)?;
        for arm in &arms {
            let parameter = arm.parameter;
            let (name, _) = self.parameter_declaration(
                parameter.module,
                &self.modules[parameter.module].parsed.suite()[parameter.statement],
            )?;
            if self.session.needs_mutable_slot(parameter.module, name) {
                return None;
            }
        }
        Some(arms)
    }

    /// Some parameters have a fixed representation (e.g. Exception).
    /// Unbound parameters require a concrete storage proof at the consumer.
    pub(crate) fn record_argument_bound(
        &self,
        classes: &crate::classes::Classes<'_>,
        arm: &RecordArm<'_>,
    ) -> Option<bool> {
        let parameter = arm.parameter;
        let (_, _, declaration) = self.checked_parameter(
            parameter.module,
            &self.modules[parameter.module].parsed.suite()[parameter.statement],
        )?;
        declaration
            .arguments
            .keywords
            .iter()
            .any(|kw| kw.arg.as_deref() == Some("bound"))
            .then(|| self.fits_bound(classes, arm.module, arm.argument, parameter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = r#"from typing import Generic, TypeVar, Union
T = TypeVar("T")
E = TypeVar("E", bound=Exception)
class Data(Generic[T]):
    def __init__(self, item: T):
        self.item = item
class Failed(Generic[E]):
    def __init__(self, error: E):
        self.error = error
Outcome = Union[Data[T], Failed[E]]
"#;

    const USER: &str = r#"from typing import TypeVar
from responses import Outcome, Data, Failed
class Fault(Exception):
    pass
T = TypeVar("T")
Partial = Outcome[T, Fault]
Items = Partial[list[int]]
def get(flag: bool, items: list[int]) -> Items:
    if flag:
        return Data(items)
    return Failed(Fault("bad"))
print(isinstance(get(True, [2]), Data))
"#;

    #[test]
    fn partial_arguments_keep_their_owner_and_validate_both_layouts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let entry = root.join("main.py");
        std::fs::write(root.join("responses.py"), MODEL).unwrap();
        for reachable_only in [false, true] {
            let options = crate::CompileOptions {
                reachable_only,
                ..Default::default()
            };
            let check = |src: &str| {
                std::fs::write(&entry, src).unwrap();
                crate::check_file_with_options(&entry, Some(root), &options)
            };
            check(USER).unwrap();
            let error = check(&USER.replace("Data(items)", "Data('bad')")).unwrap_err();
            assert!(error.contains("expected list[int], got str"), "{error}");
            let error = check(&USER.replace("Outcome[T, Fault]", "Outcome[T, int]")).unwrap_err();
            assert!(error.contains("declared bound"), "{error}");
            for bad in [
                USER.replace("Outcome[T, Fault]", "Outcome[T]"),
                USER.replace("Partial[list[int]]", "Partial[int, str]"),
                USER.replace("Partial =", "T = 0\nPartial ="),
            ] {
                assert!(check(&bad).is_err(), "{bad}");
            }
        }
    }

    #[test]
    fn custom_subscription_is_never_erased() {
        let src = MODEL.replace(
            "    def __init__(self, item",
            "    def __class_getitem__(cls, arg):\n        print(arg)\n    def __init__(self, item",
        );
        if let Ok(graph) = SourceGraph::single(&src) {
            assert!(!matches!(
                graph.modules[graph.entry].bindings.get("Outcome"),
                Some(Binding::TypeAlias(..))
            ));
        }
    }
}
