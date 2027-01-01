//! super() starts after the lexical owner in the actual receiver's MRO.
//! The selected descriptor still sees the original receiver.
//! Keep these checked variants separate from the receiver's descriptors.
use super::*;
use crate::classes::MethodKind;
use records::MethodContext;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

// Reachability may have pruned the first descriptor. Recover its source
// site instead of silently calling a later implementation.
fn after(
    graph: &SourceGraph,
    classes: &Classes,
    receiver: usize,
    lexical: usize,
    name: &str,
) -> StdResult<Option<MethodContext>, crate::modules::MethodId> {
    let bases = &classes.definitions[receiver].bases;
    let mut mro = std::iter::once(receiver).chain(bases.iter().copied());
    if !mro.any(|class| class == lexical) {
        return Ok(None);
    }
    for class in mro {
        let owner = &classes.definitions[class];
        if let Some(index) = owner
            .methods
            .iter()
            .enumerate()
            .position(|(index, method)| {
                method.name.as_str() == name && owner.method_origins[index] == owner.definition
            })
        {
            return Ok(Some(MethodContext {
                receiver,
                class,
                index,
            }));
        }
        // A pruned or unsupported descriptor must not silently resolve to
        // an older implementation. Inherited methods have another origin.
        if owner.static_bindings.contains_key(name) {
            return Ok(None);
        }
        let module = owner.definition.module;
        if let Some(declared) = owner.node().body().iter().rev().find_map(|stmt| {
            graph
                .runtime_class_item(module, stmt)
                .as_function_def_stmt()
                .filter(|f| f.name().as_str() == name)
        }) {
            if graph.reachable_only() && !graph.includes_method(module, declared) {
                return Err((module, declared.start()));
            }
            return Ok(None);
        }
    }
    Ok(None)
}

struct Edges<'a, 'src> {
    graph: &'src SourceGraph,
    module: ModuleId,
    classes: &'a Classes<'src>,
    lexical: usize,
    class_method: bool,
    receiver: usize,
    pending: &'a mut Vec<MethodContext>,
}

impl<'a> Visitor<'a> for Edges<'_, '_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if !matches!(
            stmt.classify(),
            ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_)
        ) {
            walk_stmt(self, stmt.classify());
        }
    }

    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        if let ast::ExprKind::Attribute(attr) = expr.classify()
            && let Some(proxy) = attr.value().as_call_expr()
            && proxy.arguments().is_empty()
            && self.graph.reads_builtin(self.module, proxy.func(), "super")
            && let Ok(Some(target)) = after(
                self.graph,
                self.classes,
                self.receiver,
                self.lexical,
                attr.attr().as_str(),
            )
            && match (self.class_method, target.kind(self.classes)) {
                (true, MethodKind::Class) | (false, MethodKind::Property) => true,
                (false, MethodKind::Instance) => !attr.attr().as_str().starts_with("__"),
                _ => false,
            }
            && !self.pending.contains(&target)
        {
            self.pending.push(target);
        }
        if !expr.is_lambda_expr() {
            walk_expr(self, expr.classify());
        }
    }
}

/// Getter lookup always dispatches to a concrete receiver. An abstract
/// mixin contributes its declaration and code to descendant layouts but
/// has no receiver of its own. Resolving super() on that nonexistent
/// receiver would use the wrong MRO, possibly ending at an abstract stub.
pub(super) fn visible_getter_target(classes: &Classes, receiver: usize, index: usize) -> bool {
    let layout = &classes.definitions[receiver];
    layout.method_kinds[index] != MethodKind::Property || layout.abstract_methods.is_empty()
}

pub(super) fn variants(info: &ClassInfo, receiver: usize) -> Vec<MethodContext> {
    let classes = info.declarations;
    let mut pending = Vec::new();
    let scan = |class: usize, index: usize, pending: &mut Vec<MethodContext>| {
        let definition = &classes.definitions[class];
        let kind = definition.method_kinds[index];
        if definition.bases.is_empty()
            || kind == MethodKind::Static
            || definition.initializer == Some(index)
        {
            return;
        }
        let origin = definition.method_origins[index];
        Edges {
            graph: info.graph,
            module: origin.module,
            classes,
            lexical: classes.ids[&origin],
            class_method: kind == MethodKind::Class,
            receiver,
            pending,
        }
        .visit_body(definition.methods[index].node().body());
    };
    for index in 0..classes.definitions[receiver].methods.len() {
        if visible_getter_target(classes, receiver, index) {
            scan(receiver, index, &mut pending);
        }
    }
    // Each edge advances in the same finite MRO. A shared parent body
    // reached by several overrides is emitted only once per receiver.
    let mut cursor = 0;
    while let Some(&context) = pending.get(cursor) {
        cursor += 1;
        scan(context.class, context.index, &mut pending);
    }
    pending
}

impl Checker<'_> {
    fn after_super(
        &self,
        receiver: usize,
        lexical: usize,
        attr: ast::ExprAttribute<'_>,
    ) -> Result<MethodContext, String> {
        let missing = || {
            error(
                self.source,
                &attr,
                "super() needs a known parent descriptor",
            )
        };
        after(
            self.graph,
            self.classes.declarations,
            receiver,
            lexical,
            attr.attr().as_str(),
        )
        .map_err(|site| missing().classify(Kind::MissingMethod(site)))?
        .ok_or_else(missing)
    }

    pub(super) fn super_property(
        &mut self,
        attr: ast::ExprAttribute<'_>,
        function: ast::Expr<'_>,
        lexical: usize,
    ) -> Result<Expr, String> {
        let receiver = self.class.expect("instance receiver");
        if self
            .graph
            .session
            .class_cell(self.module, &function)
            .is_none()
            || !self.assigned.contains(&0)
            || self.local(0).ty != Type::Class(receiver)
        {
            return Err(error(
                self.source,
                &attr,
                "super() needs the defining class and a bound instance",
            ));
        }
        let target = self.after_super(receiver, lexical, attr)?;
        if target.kind(self.classes.declarations) != MethodKind::Property {
            return Err(error(
                self.source,
                &attr,
                "super() attribute access needs a parent property",
            ));
        }
        let Some(signature) = self.classes.super_methods.get(&target) else {
            return Err(error(
                self.source,
                &attr,
                "missing parent property specialization",
            ));
        };
        self.read_property(signature, attr, self.local(0))
    }

    pub(super) fn instance_super(
        &mut self,
        call: ast::ExprCall<'_>,
        method: ast::ExprAttribute<'_>,
        lexical: usize,
    ) -> Result<Expr, String> {
        let receiver = self.class.expect("instance receiver");
        if !self.assigned.contains(&0) || self.local(0).ty != Type::Class(receiver) {
            return Err(error(
                self.source,
                &method,
                "super() requires a bound first argument",
            ));
        }
        let target = self.after_super(receiver, lexical, method)?;
        if target.kind(self.classes.declarations) != MethodKind::Instance {
            return Err(error(
                self.source,
                &method,
                "super() requires a known base instance method",
            ));
        }
        let Some(signature) = self.classes.super_methods.get(&target).cloned() else {
            return Err(error(
                self.source,
                &method,
                "missing parent method specialization",
            ));
        };
        self.source_call(call, &signature, Some(self.local(0)), 1)
    }

    pub(super) fn class_super(
        &mut self,
        call: ast::ExprCall<'_>,
        method: ast::ExprAttribute<'_>,
        lexical: usize,
    ) -> Result<Expr, String> {
        let receiver = self.class.expect("class method receiver");
        let name = method.attr().as_str();
        let classes = self.classes.declarations;
        let target = self.after_super(receiver, lexical, method)?;
        let (signature, owner) = match target.kind(classes) {
            MethodKind::Class => (
                self.classes.super_methods.get(&target),
                Some(self.record_class_object(receiver)),
            ),
            MethodKind::Static => (self.classes.methods[target.class].get(name), None),
            _ => (None, None),
        };
        let Some(signature) = signature.cloned() else {
            return Err(error(
                self.source,
                &method,
                "super() needs a parent class or static method",
            ));
        };
        let skip = usize::from(owner.is_some());
        self.source_call(call, &signature, owner, skip)
    }
}
