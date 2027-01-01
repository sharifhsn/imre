//! Receiver-local method aliases installed by a final initializer hook.
//!
//! Forming a bound method does not call it. Keep that distinction only for
//! ordinary methods and prove that the bound value cannot be invoked or
//! published before construction finishes. The runtime traces the resulting
//! cycle through the real bound method and partial records.
use super::*;

#[derive(Default)]
pub(super) struct Captures {
    hook: Option<usize>,
    bound: HashSet<TextRange>,
    pub(super) slots: HashMap<String, TextRange>,
}

impl Captures {
    pub(super) fn binds(&self, method: usize, value: ast::Expr<'_>) -> bool {
        self.hook == Some(method) && self.bound.contains(&value.range())
    }

    pub(super) fn discover(
        graph: &SourceGraph,
        owner: DefinitionId,
        init: ast::StmtFunctionDef<'_>,
        methods: &[ClassMethod],
        kinds: &[MethodKind],
        origins: &[DefinitionId],
    ) -> Option<Self> {
        let receiver = init
            .parameters()
            .iter_non_variadic()
            .next()?
            .name()
            .as_str();
        let hook = init_hooks::called_method(init.body().last()?, receiver)?;
        let index = methods.iter().position(|m| m.name.as_str() == hook)?;
        let method = &methods[index];
        if hook == "__init__" || origins[index] != owner || kinds[index] != MethodKind::Instance {
            return None;
        }
        let this = method
            .node()
            .parameters()
            .iter_non_variadic()
            .next()?
            .name()
            .as_str();
        let mut result = Self {
            hook: Some(index),
            ..Self::default()
        };
        let mut aliases = HashSet::new();
        let mut allowed = HashSet::new();
        let assigned = crate::narrowing::assigned_names(method.node().body());
        for stmt in method.node().body() {
            let Some((target, value)) = initializer_slot(method.node(), stmt) else {
                continue;
            };
            if let Some(name) = receiver_field(value, this)
                && let Some(i) = methods.iter().position(|m| m.name.as_str() == name)
                && kinds[i] == MethodKind::Instance
                && methods[i].node().decorator_list().is_empty()
                && !name.starts_with("__")
            {
                if let ast::ExprKind::Name(local) = target.classify() {
                    if local.id() == this || !aliases.insert(local.id()) {
                        return None;
                    }
                    allowed.insert(local.range());
                } else {
                    let field = receiver_field(target, this)?;
                    result.slots.insert(field.to_owned(), target.range());
                }
                result.bound.insert(value.range());
            } else if let ast::ExprKind::Call(call) = value.classify()
                && let Some([ast::ExprKind::Name(local)]) = call
                    .arguments()
                    .args()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && aliases.contains(local.id())
                && let ast::ExprKind::Name(function) = call.func().classify()
                && !assigned.contains(function.id())
                && function.id() != this
                && graph.resolve(owner.module, call.func())
                    == Some(Binding::Intrinsic(Intrinsic::Partial))
                && call
                    .arguments()
                    .keywords()
                    .iter()
                    .all(|kw| kw.arg().is_some())
            {
                let field = receiver_field(target, this)?;
                result.slots.insert(field.to_owned(), target.range());
                allowed.insert(local.range());
            }
        }
        // Reject an extra read, rebind or closure capture, even one following
        // the last store. Locals may only supply partial's target. A callback
        // field cannot be read back inside the hook or its constructor.
        if result.slots.is_empty()
            || ast::helpers::any_over_body(method.node().body(), |expr| match expr.classify() {
                ast::ExprKind::Name(n) => aliases.contains(n.id()) && !allowed.contains(&n.range()),
                ast::ExprKind::Attribute(a) => result
                    .slots
                    .get(a.attr().as_str())
                    .is_some_and(|&range| range != a.range()),
                _ => false,
            })
            || ast::helpers::any_over_body(
                init.body(),
                |expr| matches!(expr.classify(), ast::ExprKind::Attribute(a) if result.slots.contains_key(a.attr().as_str())),
            )
        {
            return None;
        }
        Some(result)
    }
}
