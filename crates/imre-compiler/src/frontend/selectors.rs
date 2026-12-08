//! Dynamic dispatch on a universal word. The class of the receiver is read when the
//! program runs; each class that answers the selector then lowers the operation
//! again with its own exact receiver view, so every arm is an ordinary typed call.

use ruff_python_ast as ast;

use super::phase::Result;
use super::{Checker, error};
use crate::ir::{Builtin, Expr, ExprKind, Statement, Type};

/// The refusal a method call on a value of unknown class produced before the
/// dynamic fallback, and still produces under `--strict`.
pub(super) const VALUE_METHODS: &str =
    "supported value methods are typed-list append/pop, dict.get, set.add/discard, and str.split()";

impl Checker<'_> {
    /// The classes that answer a method name and have no ancestor that does. A test
    /// for one of them covers its subclasses, whose overrides the typed call selects.
    pub(super) fn dyn_method_classes(&self, name: &str) -> Vec<usize> {
        let records = &self.classes.declarations;
        let answers = |class: usize| self.classes.methods[class].contains_key(name);
        (0..records.definitions.len())
            .filter(|&class| {
                answers(class)
                    && !(0..records.definitions.len())
                        .any(|base| base != class && records.subclass(class, base) && answers(base))
            })
            .collect()
    }

    /// A method call whose receiver is a universal word. The receiver is evaluated
    /// once; the first class test that passes evaluates the arguments and makes the
    /// call. A receiver of any other class raises AttributeError, before any argument
    /// is evaluated, as the attribute lookup does in Python.
    pub(super) fn dyn_method_call(
        &mut self,
        word: Expr,
        call: &ast::ExprCall,
        attribute: &ast::ExprAttribute,
    ) -> Result<Expr, String> {
        debug_assert_eq!(word.ty, Type::Dyn);
        let name = attribute.attr.as_str();
        let slot = self.hidden(Type::Dyn);
        let mut alternatives = Vec::new();
        for class in self.dyn_method_classes(name) {
            let view = self
                .dyn_cast(self.local(slot), Type::Class(class))
                .expect("a class is a checkable cast");
            alternatives.push((class, self.call_on(call, Some(view))?));
        }
        let Some((_, first)) = alternatives.first() else {
            return Err(error(self.source, call, VALUE_METHODS));
        };
        // One common result keeps its type; differing results travel as the word.
        let result = if alternatives.iter().all(|(_, value)| value.ty == first.ty) {
            first.ty
        } else {
            Type::Dyn
        };
        let mut value = Expr {
            ty: result,
            kind: ExprKind::Builtin(
                Builtin::DynAttributeError(name.to_owned()),
                vec![self.local(slot)],
            ),
        };
        while let Some((class, next)) = alternatives.pop() {
            let next = self.coerce(next, result, call)?;
            let test = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::IsInstance(self.record_instances(class)),
                    vec![self.local(slot)],
                ),
            };
            // A call for its effect has no result to merge.
            value = if result == Type::None {
                Expr::scope(
                    vec![Statement::If(
                        test,
                        vec![Statement::Expr(next)],
                        vec![Statement::Expr(value)],
                    )],
                    Expr::none(),
                    Vec::new(),
                )
            } else {
                Expr {
                    ty: result,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(next), Box::new(value)),
                }
            };
        }
        Ok(Expr::scope(
            vec![Statement::Assign(slot, word)],
            value,
            vec![slot],
        ))
    }
}
