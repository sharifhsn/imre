//! Check the factory at the boundary of a native defaultdict constructor call.

use super::*;

impl Checker<'_> {
    /// A local named like the import (or its module) remains a normal callable.
    pub(super) fn is_defaultdict_constructor(&self, func: ast::Expr<'_>) -> bool {
        self.collection_binding(func) == Some(Binding::Intrinsic(Intrinsic::DefaultDict))
    }

    pub(super) fn default_list_factory(&self, call: ast::ExprCall<'_>) -> bool {
        matches!(call.arguments().args().as_array(), Some([factory]) if self.unshadowed_builtin(factory, "list"))
            && call.arguments().keywords().is_empty()
    }

    /// Construct even empty argument containers before raising. Their elements
    /// cannot be read by a constructor that rejects the factory.
    fn defaultdict_argument(&mut self, arg: ast::Expr<'_>) -> Result<Expr, String> {
        match arg.classify() {
            ast::ExprKind::Dict(value) if value.items().is_empty() => {
                self.expr_expected(arg, self.types.dict(Type::Str, Type::Int))
            }
            ast::ExprKind::List(value) if value.elts().is_empty() => {
                self.expr_expected(arg, Type::ListInt)
            }
            _ => self.expr(arg),
        }
    }

    /// Issue CPython's constructor TypeError only for a known non-callable
    /// factory. Evaluating a later argument can raise before factory validation.
    pub(super) fn defaultdict_factory_error(
        &mut self,
        call: ast::ExprCall<'_>,
        (factory, rest): (ast::Expr<'_>, ast::NodeList<'_, ast::kind::Expr>),
        result: Type,
    ) -> Result<Option<Expr>, String> {
        match factory.classify() {
            ast::ExprKind::NoneLiteral(_)
            | ast::ExprKind::Lambda(_)
            | ast::ExprKind::Starred(_) => {
                return Ok(None);
            }
            ast::ExprKind::Name(name) if !self.names.contains_key(name.id()) => return Ok(None),
            ast::ExprKind::Attribute(_) if self.resolve(factory).is_some() => return Ok(None),
            _ => {}
        }
        let first = self.defaultdict_argument(factory)?;
        let invalid = match first.ty {
            Type::Bool
            | Type::Int
            | Type::Float
            | Type::Str
            | Type::StrLiteral(_)
            | Type::Bytes
            | Type::ListInt
            | Type::List(_)
            | Type::Tuple(_)
            | Type::Dict(_)
            | Type::Set(_)
            | Type::Deque(_)
            | Type::PlainObject => true,
            Type::Class(class) => {
                !self.classes.has_concrete_subclasses(class) && !self.classes.declares_call(class)
            }
            _ => false,
        };
        if !invalid {
            return Ok(None);
        }
        calls::reject_unpacking(call, self.source)?;
        let mut inputs = vec![first];
        for value in rest {
            inputs.push(self.defaultdict_argument(value)?);
        }
        for kw in call.arguments().keywords() {
            inputs.push(self.defaultdict_argument(kw.value())?);
        }
        inputs.push(Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("TypeError").unwrap(),
                message: Some(Box::new(unpacking::string(
                    "first argument must be callable or None",
                ))),
            },
        });
        self.graph.checked_overload(self.module, call.range());
        Ok(Some(Expr {
            ty: result,
            kind: ExprKind::Builtin(Builtin::RaiseException, inputs),
        }))
    }
}
