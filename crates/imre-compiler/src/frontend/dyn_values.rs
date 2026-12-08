//! The admitted dynamic fallback: values whose class is not statically known travel
//! as one universal word (`Type::Dyn`) and are operated on through per-selector
//! dispatch stubs. Static resolution always comes first; every site that leaves the
//! static path asks `admit_dynamic`, which under `--strict` returns the refusal the
//! site produced before the fallback existed.

use ruff_text_size::Ranged;

use super::phase::{Kind, Result};
use super::{Checker, error};
use crate::ir::{Builtin, Expr, ExprKind, Type};
use crate::modules::DynamicSite;

impl Checker<'_> {
    /// Whether a dynamic fallback may be used at `node`. Under `--strict` the answer
    /// is no and the caller reports its existing diagnostic unchanged. An admitted
    /// site is recorded on the graph with the refusal it replaces.
    pub(super) fn dynamic_fallback(&self, node: &impl Ranged, legacy: &'static str) -> bool {
        if self.graph.strict() {
            return false;
        }
        let prefix = &self.source[..usize::from(node.range().start())];
        let line = prefix.bytes().filter(|&byte| byte == b'\n').count() + 1;
        let column = prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        self.graph.dynamic_sites.borrow_mut().insert(DynamicSite {
            path: self.graph.modules[self.module].path.clone(),
            line,
            column,
            reason: legacy,
        });
        true
    }

    /// Returns Ok(()) when a dynamic fallback may be used at `node`; under `--strict`
    /// returns the diagnostic this site produced before stage 4.
    pub(super) fn admit_dynamic(
        &self,
        node: &impl Ranged,
        legacy: &'static str,
        kind: Kind,
    ) -> Result<(), String> {
        if self.dynamic_fallback(node, legacy) {
            Ok(())
        } else {
            Err(error(self.source, node, legacy).classify(kind))
        }
    }

    /// The universal word behind an `object value` view of it.
    pub(super) fn dyn_operand(value: &Expr) -> Option<&Expr> {
        match &value.without_location().kind {
            ExprKind::Builtin(Builtin::DynCast { .. }, args)
                if value.ty == Type::ObjectValue
                    && matches!(args.as_slice(), [inner] if inner.ty == Type::Dyn) =>
            {
                Some(&args[0])
            }
            _ => None,
        }
    }

    /// Views a universal word as the boxed `object value` every fixed operation on an
    /// erased value already takes. A consumer that understands the word reads it back
    /// with `dyn_operand`, so the box is only made where an older operation needs it.
    pub(super) fn dyn_object_view(value: Expr) -> Expr {
        debug_assert_eq!(value.ty, Type::Dyn);
        Expr {
            ty: Type::ObjectValue,
            kind: ExprKind::Builtin(
                Builtin::DynCast {
                    classes: Vec::new(),
                    expected: "object".to_owned(),
                },
                vec![value],
            ),
        }
    }

    /// Moves any value into the universal word. Nothing is checked: every value has one.
    pub(super) fn into_dyn(value: Expr) -> Expr {
        if value.ty == Type::Dyn {
            return value;
        }
        if let Some(inner) = Self::dyn_operand(&value) {
            return inner.clone();
        }
        Expr {
            ty: Type::Dyn,
            kind: ExprKind::Builtin(Builtin::IntoDyn, vec![value]),
        }
    }

    /// The checked cast of a universal word to `expected`, for the types whose
    /// membership the generated code or the runtime can decide from the word alone.
    pub(super) fn dyn_cast(&self, value: Expr, expected: Type) -> Option<Expr> {
        debug_assert_eq!(value.ty, Type::Dyn);
        let target = self.types.payload(expected).unwrap_or(expected);
        let (classes, name) = match target {
            Type::Int => (Vec::new(), "int".to_owned()),
            Type::Float => (Vec::new(), "float".to_owned()),
            Type::Bool => (Vec::new(), "bool".to_owned()),
            Type::Str => (Vec::new(), "str".to_owned()),
            Type::Bytes => (Vec::new(), "bytes".to_owned()),
            Type::None => (Vec::new(), "None".to_owned()),
            Type::Class(class) => {
                let records = &self.classes.declarations;
                (
                    (0..records.definitions.len())
                        .filter(|&id| records.subclass(id, class))
                        .collect(),
                    records.definitions[class].name.clone(),
                )
            }
            _ => return None,
        };
        let expected_name = if target == expected || target == Type::None {
            name
        } else {
            format!("{name} or None")
        };
        Some(Expr {
            ty: expected,
            kind: ExprKind::Builtin(
                Builtin::DynCast {
                    classes,
                    expected: expected_name,
                },
                vec![value],
            ),
        })
    }

    /// Converts a value to the type a slot, parameter or result expects. Every value
    /// converts to the universal word. A universal word converts to a concrete type
    /// through a checked cast, and only after the fixed conversions decline it.
    pub(super) fn coerce(
        &self,
        value: Expr,
        expected: Type,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if expected == Type::Dyn {
            if matches!(&value.kind, ExprKind::Builtin(Builtin::Unrepresented, _))
                || value.ty == Type::PythonObject
            {
                return self.coerce_static(value, expected, node);
            }
            self.keep_module_list_layout(&value);
            return Ok(Self::into_dyn(value));
        }
        if value.ty == Type::Dyn {
            if expected == Type::ObjectValue {
                return Ok(Self::dyn_object_view(value));
            }
            return match self.dyn_cast(value.clone(), expected) {
                Some(cast) => Ok(cast),
                None => self.coerce_static(Self::dyn_object_view(value), expected, node),
            };
        }
        if expected != Type::ObjectValue
            && let Some(inner) = Self::dyn_operand(&value)
            && let Some(cast) = self.dyn_cast(inner.clone(), expected)
        {
            return self.coerce_static(value, expected, node).or(Ok(cast));
        }
        self.coerce_static(value, expected, node)
    }
}
