//! Closed dispatch for visitor methods on the sealed syntax node hierarchy.
//! Keep the CPython traversal in Python and specialize only the method selection.
use super::*;
use crate::classes::MethodKind;
use imre_ast::python_ast::{AstOp as Op, Kind};

fn call(id: usize, values: Vec<Expr>) -> Expr {
    Expr {
        ty: Type::None,
        kind: ExprKind::Call(id, ir::CallArgs::positional(values)),
    }
}

impl Checker<'_> {
    pub(super) fn visit_syntax(
        &mut self,
        site: ast::ExprCall<'_>,
        class: usize,
        receiver: Expr,
        node: Expr,
        generic: bool,
    ) -> Result<Expr, String> {
        let fail = || {
            error(
                self.source,
                &site,
                "syntax traversal requires an ordinary visitor with (self, node) methods returning None",
            )
        };
        let visitor = &self.classes.declarations.definitions[class];
        let shadowed = |name: &str| {
            visitor.static_bindings.contains_key(name)
                || visitor.fields.iter().any(|field| field.name == name)
                || visitor.abstract_methods.contains(name)
        };
        if !self
            .types
            .syntax_subtype(node.ty, python_ast::tree(Kind::Ast))
            || visitor.attribute_delegate.is_some()
            || ["__getattr__", "__getattribute__"]
                .iter()
                .any(|name| shadowed(name) || visitor.concrete_methods.contains(*name))
            || ["visit", "generic_visit"].iter().any(|name| shadowed(name))
        {
            return Err(fail());
        }
        let ast = python_ast::tree(Kind::Ast);
        let node = self.coerce(node, ast, &site)?;
        let walk = self
            .graph
            .bundled_definition(crate::modules::AST_TRAVERSAL, "generic_visit")
            .and_then(|def| self.functions.get(&def))
            .ok_or_else(fail)?;
        let bound = self.types.callable(vec![ast], Type::None);
        if walk.returns != Type::None
            || !matches!(walk.params.as_slice(),
            [arg, cb] if arg.ty == ast && cb.ty == bound)
        {
            return Err(fail());
        }
        let traverse = |id, owner, value| {
            call(
                walk.id,
                vec![
                    value,
                    Expr {
                        ty: bound,
                        kind: ExprKind::Callable {
                            function: id,
                            receiver: Some(Box::new(owner)),
                        },
                    },
                ],
            )
        };
        let owner = Type::Class(class);
        let handler = |name: &str, kind: Kind| -> Result<Option<(usize, Type)>, String> {
            if shadowed(name) {
                return Err(fail());
            }
            if self.classes.source_method(class, name).is_none() {
                return Ok(None);
            }
            self.require_protocol(class, name, &site)?;
            let sig = self.classes.methods[class].get(name).ok_or_else(fail)?;
            let [this, arg] = sig.params.as_slice() else {
                return Err(fail());
            };
            if this.ty != owner
                || sig.returns != Type::None
                || sig.asynchronous
                || !sig
                    .method
                    .is_some_and(|m| m.kind(self.classes.declarations) == MethodKind::Instance)
                || !self.types.syntax_subtype(python_ast::tree(kind), arg.ty)
            {
                return Err(fail());
            }
            Ok(Some((sig.id, arg.ty)))
        };
        if let Some((id, _)) = handler("visit", Kind::Ast)? {
            // A custom visit is called for children of generic_visit.
            self.calls.extend([id, walk.id]);
            return Ok(traverse(id, receiver, node));
        }
        // Each generated entry receives the receiver and the node exactly
        // once. A visit_Foo method matches the precise class name, never
        // an abstract base or a prefix shared by several names.
        let mut body = Vec::new();
        let mut calls = HashSet::new();
        let this = || Expr::local(0, owner);
        let arg = || Expr::local(1, ast);
        for &kind in Kind::ALL {
            if Kind::ALL.iter().any(|child| child.schema().parent == kind) {
                continue;
            }
            let name = format!("visit_{}", kind.schema().name);
            let Some((id, ty)) = handler(&name, kind)? else {
                continue;
            };
            let test = python_ast::operation(
                Op::IsNode,
                Type::Bool,
                vec![arg(), Expr::integer(kind as u8)],
            );
            let value = python_ast::operation(Op::AsNode, ty, vec![arg()]);
            body.push(Statement::If(
                test,
                vec![Statement::Return(call(id, vec![this(), value]))],
                vec![],
            ));
            calls.insert(id);
        }
        let fallback = handler("generic_visit", Kind::Ast)?;
        let entry = self.helpers.reserve();
        let default = if let Some((id, _)) = fallback {
            calls.insert(id);
            call(id, vec![this(), arg()])
        } else {
            calls.insert(walk.id);
            traverse(entry, this(), arg())
        };
        body.push(Statement::Return(default));
        self.helpers.finish(
            entry,
            comprehensions::Helper {
                module: self.module,
                function: ir::Function {
                    params: vec![0, 1],
                    returns: Type::None,
                    locals: vec![owner, ast],
                    body,
                },
                calls,
                binding_reads: HashSet::new(),
                source_frame: false,
            },
        );
        self.calls.insert(entry);
        Ok(if generic {
            self.calls.insert(walk.id);
            traverse(entry, receiver, node)
        } else {
            call(entry, vec![receiver, node])
        })
    }
}
