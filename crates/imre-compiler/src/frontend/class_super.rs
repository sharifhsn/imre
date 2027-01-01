//! A class method selected through super() uses the receiver's class,
//! even when lookup finds an implementation on a different MRO entry.
//! Keep these checked variants separate from the receiver's descriptors.
use super::*;
use crate::classes::MethodKind;
use records::MethodContext;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

fn after(classes: &Classes, receiver: usize, lexical: usize, name: &str) -> Option<MethodContext> {
    let bases = &classes.definitions[receiver].bases;
    let mut mro = std::iter::once(receiver).chain(bases.iter().copied());
    mro.find(|&class| class == lexical)?;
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
            return Some(MethodContext {
                receiver,
                class,
                index,
            });
        }
        // A pruned or unsupported descriptor must not silently resolve to
        // an older implementation. Inherited methods have another origin.
        if owner.static_bindings.contains_key(name) {
            return None;
        }
    }
    None
}

struct Edges<'a, 'src> {
    graph: &'src SourceGraph,
    module: ModuleId,
    classes: &'a Classes<'src>,
    lexical: usize,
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
        if let ast::ExprKind::Call(call) = expr.classify()
            && let Some((method, function)) = crate::classes::super_method(call)
            && self.graph.reads_builtin(self.module, function, "super")
            && let Some(target) = after(
                self.classes,
                self.receiver,
                self.lexical,
                method.attr().as_str(),
            )
            && target.kind(self.classes) == MethodKind::Class
            && !self.pending.contains(&target)
        {
            self.pending.push(target);
        }
        if !expr.is_lambda_expr() {
            walk_expr(self, expr.classify());
        }
    }
}

pub(super) fn variants(info: &ClassInfo, receiver: usize) -> Vec<MethodContext> {
    let classes = info.declarations;
    let mut pending = Vec::new();
    let scan = |class: usize, index: usize, pending: &mut Vec<MethodContext>| {
        let definition = &classes.definitions[class];
        if definition.method_kinds[index] != MethodKind::Class {
            return;
        }
        let origin = definition.method_origins[index];
        Edges {
            graph: info.graph,
            module: origin.module,
            classes,
            lexical: classes.ids[&origin],
            receiver,
            pending,
        }
        .visit_body(definition.methods[index].node().body());
    };
    for index in 0..classes.definitions[receiver].methods.len() {
        scan(receiver, index, &mut pending);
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
    pub(super) fn class_super(
        &mut self,
        call: ast::ExprCall<'_>,
        method: ast::ExprAttribute<'_>,
        lexical: usize,
    ) -> Result<Expr, String> {
        let receiver = self.class.expect("class method receiver");
        let name = method.attr().as_str();
        let classes = self.classes.declarations;
        let target = after(classes, receiver, lexical, name).ok_or_else(|| {
            error(
                self.source,
                &method,
                "super() needs a known parent descriptor",
            )
        })?;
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
