//! Dynamic dispatch on a universal word. The class of the receiver is read when the
//! program runs; each class that answers the selector then lowers the operation
//! again with its own exact receiver view, so every arm is an ordinary typed
//! operation. A receiver of any other class raises AttributeError.

use ruff_python_ast as ast;
use ruff_text_size::Ranged;

use super::phase::Result;
use super::{Checker, error};
use crate::ir::{Builtin, Expr, ExprKind, Statement, Type};

/// The refusal a method call on a value of unknown class produced before the
/// dynamic fallback, and still produces under `--strict`.
pub(super) const VALUE_METHODS: &str =
    "supported value methods are typed-list append/pop, dict.get, set.add/discard, and str.split()";

/// The refusal an attribute read or write on a value of unknown class produced.
pub(super) const FIXED_CLASS_FIELD: &str = "field access requires a fixed class instance";

/// The refusal `hasattr`, `getattr` and `setattr` on such a value produced.
pub(super) const UNSUPPORTED_BUILTIN: &str = "unknown function or unsupported builtin arguments";

impl Checker<'_> {
    /// The classes that satisfy `answers` and have no ancestor that does. A test
    /// for one of them covers its subclasses, whose overrides the typed view selects.
    fn dyn_roots(&self, answers: impl Fn(usize) -> bool) -> Vec<usize> {
        let records = &self.classes.declarations;
        let count = records.definitions.len();
        (0..count)
            .filter(|&class| {
                answers(class)
                    && !(0..count)
                        .any(|base| base != class && records.subclass(class, base) && answers(base))
            })
            .collect()
    }

    /// The root classes that define a method, property or other callable member.
    pub(super) fn dyn_method_classes(&self, name: &str) -> Vec<usize> {
        self.dyn_roots(|class| self.classes.methods[class].contains_key(name))
    }

    /// The root classes whose instances have an attribute of this name.
    pub(super) fn dyn_member_classes(&self, name: &str) -> Vec<usize> {
        self.dyn_roots(|class| {
            self.declared_field(class, name).is_some()
                || self.classes.methods[class].contains_key(name)
                || self.classes.declarations.definitions[class]
                    .static_bindings
                    .contains_key(name)
        })
    }

    /// The root classes that store a field of this name.
    pub(super) fn dyn_field_classes(&self, name: &str) -> Vec<usize> {
        self.dyn_roots(|class| self.declared_field(class, name).is_some())
    }

    /// Whether a stored field of this class takes a write from outside its methods.
    fn dyn_writable(&self, class: usize, name: &str) -> bool {
        let declaration = &self.classes.declarations.definitions[class];
        !declaration
            .dataclass
            .as_ref()
            .is_some_and(|options| options.frozen)
            && !self.classes.methods[class].contains_key(name)
            && !self.classes.parsers.namespace(class)
            && !self.native_mock(class)
    }

    /// The word in `slot` viewed as an instance of `class`, after its test passed.
    fn dyn_view(&self, slot: usize, class: usize) -> Expr {
        self.dyn_cast(self.local(slot), Type::Class(class))
            .expect("a class is a checkable cast")
    }

    /// Whether the word in `slot` is an instance of one of the classes.
    fn dyn_class_test(&self, word: Expr, classes: &[usize]) -> Expr {
        let mut instances = Vec::new();
        for &class in classes {
            instances.extend(self.record_instances(class));
        }
        Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsInstance(instances), vec![word]),
        }
    }

    /// Continues only when the word in `slot` certainly lacks the attribute.
    fn dyn_absent(&self, slot: usize, name: &str) -> Expr {
        Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::DynAbsent(name.to_owned()), vec![self.local(slot)]),
        }
    }

    fn dyn_attribute_error(&self, slot: usize, name: &str, ty: Type) -> Expr {
        Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::DynAttributeError(name.to_owned()),
                vec![self.local(slot)],
            ),
        }
    }

    /// A value for a field of type `ty`: converted where the types allow it, and
    /// otherwise checked when the program runs, raising TypeError on a mismatch.
    fn dyn_checked(&self, value: Expr, ty: Type, at: &impl Ranged) -> Result<Expr, String> {
        self.coerce(value.clone(), ty, at)
            .or_else(|refusal| self.dyn_cast(Self::into_dyn(value), ty).ok_or(refusal))
    }

    /// Selects among the arms by the class of the word in `slot`. Without a `miss`
    /// value a receiver no arm takes raises AttributeError.
    fn dyn_select(
        &mut self,
        slot: usize,
        mut alternatives: Vec<(usize, Expr)>,
        miss: Option<Expr>,
        name: &str,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        // One common result keeps its type; differing results travel as the word.
        let result = {
            let mut types = alternatives
                .iter()
                .map(|(_, value)| value.ty)
                .chain(miss.iter().map(|value| value.ty));
            match types.next() {
                Some(first) if types.all(|ty| ty == first) => first,
                Some(_) => Type::Dyn,
                None => Type::None,
            }
        };
        let mut value = match miss {
            Some(miss) => self.coerce(miss, result, at)?,
            None => self.dyn_attribute_error(slot, name, result),
        };
        while let Some((class, next)) = alternatives.pop() {
            let next = self.coerce(next, result, at)?;
            let test = self.dyn_class_test(self.local(slot), &[class]);
            // An operation for its effect has no result to merge.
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
        Ok(value)
    }

    /// A method call whose receiver is a universal word. The receiver is evaluated
    /// once; the first class test that passes evaluates the arguments and makes the
    /// call. A receiver of any other class raises AttributeError before any argument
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
            let view = self.dyn_view(slot, class);
            alternatives.push((class, self.call_on(call, Some(view))?));
        }
        if alternatives.is_empty() {
            return Err(error(self.source, call, VALUE_METHODS));
        }
        let value = self.dyn_select(slot, alternatives, None, name, call)?;
        Ok(Expr::scope(
            vec![Statement::Assign(slot, word)],
            value,
            vec![slot],
        ))
    }

    /// An attribute read whose receiver is a universal word: a field, a property or
    /// a bound member of the class the word holds.
    pub(super) fn dyn_attribute(
        &mut self,
        word: Expr,
        attribute: &ast::ExprAttribute,
    ) -> Result<Expr, String> {
        debug_assert_eq!(word.ty, Type::Dyn);
        let name = attribute.attr.as_str();
        let slot = self.hidden(Type::Dyn);
        let mut alternatives = Vec::new();
        for class in self.dyn_member_classes(name) {
            let view = self.dyn_view(slot, class);
            alternatives.push((class, self.union_member_attribute(attribute, view)?));
        }
        let value = self.dyn_select(slot, alternatives, None, name, attribute)?;
        Ok(Expr::scope(
            vec![Statement::Assign(slot, word)],
            value,
            vec![slot],
        ))
    }

    /// A write to the field `name` of a universal word. The class that stores the
    /// field checks the value against the field type. Any other receiver raises: a
    /// builtin value AttributeError, and a class without a writable field of that
    /// name TypeError, because Python would add the attribute to the instance.
    pub(super) fn dyn_store(
        &mut self,
        word: Expr,
        name: &str,
        value: Expr,
        value_first: bool,
        at: &impl Ranged,
    ) -> Result<Statement, String> {
        debug_assert_eq!(word.ty, Type::Dyn);
        let slot = self.hidden(Type::Dyn);
        let held = self.hidden(value.ty);
        let mut statement = Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                Builtin::DynStoreError(name.to_owned()),
                vec![self.local(slot)],
            ),
        });
        for class in self.dyn_field_classes(name).into_iter().rev() {
            if !self.dyn_writable(class, name) {
                continue;
            }
            let (field, ty) = self
                .declared_field(class, name)
                .expect("a field class declares the field");
            let stored = self.dyn_checked(self.local(held), ty, at)?;
            let store = Statement::set_field(self.dyn_view(slot, class), field, stored);
            let test = self.dyn_class_test(self.local(slot), &[class]);
            statement = Statement::If(test, vec![store], vec![statement]);
        }
        // An assignment evaluates its right-hand side before the target; a call
        // evaluates its arguments in order.
        let mut body = vec![
            Statement::Assign(slot, word),
            Statement::Assign(held, value),
        ];
        if value_first {
            body.swap(0, 1);
        }
        body.push(statement);
        Ok(Statement::Scope {
            body,
            clear: vec![held, slot],
        })
    }

    /// `hasattr`, `getattr` and `setattr` with a constant name on a universal word.
    /// Returns None where the fixed refusal still applies.
    pub(super) fn dyn_attribute_builtin(
        &mut self,
        call: &ast::ExprCall,
        name: &str,
        args: &[Expr],
    ) -> Result<Option<Expr>, String> {
        if !matches!(
            (name, args.len()),
            ("getattr", 2 | 3) | ("hasattr", 2) | ("setattr", 3)
        ) || !call.arguments.keywords.is_empty()
            || !self.unshadowed_builtin(&call.func, name)
        {
            return Ok(None);
        }
        let ExprKind::Str(member) = &args[1].without_location().kind else {
            return Ok(None);
        };
        let member = member.as_str();
        let Some(word) = self.dyn_word(&args[0]) else {
            return Ok(None);
        };
        match name {
            "hasattr" => {
                if !self.dynamic_fallback(call, UNSUPPORTED_BUILTIN) {
                    return Ok(None);
                }
                let slot = self.hidden(Type::Dyn);
                let classes = self.dyn_member_classes(member);
                let test = self.dyn_class_test(self.local(slot), &classes);
                // No class of the program answers: the runtime decides the rest.
                let miss = Expr::scope(
                    vec![Statement::Expr(self.dyn_absent(slot, member))],
                    Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Bool(false),
                    },
                    Vec::new(),
                );
                let found = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Bool(true),
                };
                Ok(Some(Expr::scope(
                    vec![Statement::Assign(slot, word)],
                    Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Conditional(
                            Box::new(test),
                            Box::new(found),
                            Box::new(miss),
                        ),
                    },
                    vec![slot],
                )))
            }
            "getattr" => {
                let classes = self.dyn_member_classes(member);
                // Stored fields and properties are read by name. A method value or
                // class data keeps the refusal.
                if classes.iter().any(|&class| {
                    self.declared_field(class, member).is_none()
                        && !self.has_property(class, member)
                }) || (args.len() == 2 && classes.is_empty())
                    || !self.dynamic_fallback(call, UNSUPPORTED_BUILTIN)
                {
                    return Ok(None);
                }
                let slot = self.hidden(Type::Dyn);
                let mut body = vec![Statement::Assign(slot, word)];
                let mut clear = vec![slot];
                // The default is an argument: it is evaluated before the lookup.
                let miss = args.get(2).map(|default| {
                    let held = self.hidden(default.ty);
                    body.push(Statement::Assign(held, default.clone()));
                    clear.push(held);
                    // The default answers only for a value that lacks the attribute.
                    Expr::scope(
                        vec![Statement::Expr(self.dyn_absent(slot, member))],
                        self.local(held),
                        Vec::new(),
                    )
                });
                let mut alternatives = Vec::new();
                for class in classes {
                    let view = self.dyn_view(slot, class);
                    let value = match self.declared_field(class, member) {
                        Some((field, ty)) => Expr {
                            ty,
                            kind: ExprKind::Field(Box::new(view), field),
                        },
                        None => self.record_primitive(view, member, &[], call)?,
                    };
                    alternatives.push((class, value));
                }
                let value = self.dyn_select(slot, alternatives, miss, member, call)?;
                clear.reverse();
                Ok(Some(Expr::scope(body, value, clear)))
            }
            _ => {
                if self.dyn_field_classes(member).is_empty()
                    || !self.dynamic_fallback(call, UNSUPPORTED_BUILTIN)
                {
                    return Ok(None);
                }
                let store = self.dyn_store(word, member, args[2].clone(), false, call)?;
                Ok(Some(Expr::scope(vec![store], Expr::none(), Vec::new())))
            }
        }
    }
}
