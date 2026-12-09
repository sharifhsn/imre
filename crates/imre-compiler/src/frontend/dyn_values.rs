//! The admitted dynamic fallback: values whose class is not statically known travel
//! as one universal word (`Type::Dyn`) and are operated on through per-selector
//! dispatch. Static resolution always comes first; every site that leaves the static
//! path asks `dynamic_fallback`, which under `--strict` answers no, so the site
//! reports the refusal it produced before the fallback existed.

use ruff_python_ast as ast;
use ruff_text_size::Ranged;

use super::Checker;
use super::phase::Result;
use crate::ir::{Builtin, Expr, ExprKind, InstanceType, Type};
use crate::modules::{DynamicSite, SourceGraph};

/// The refusal an identity test on a boxed value produced before the dynamic
/// fallback, and still produces under `--strict`.
pub(super) const STABLE_IDENTITY: &str =
    "identity comparisons require supported stable object identities";

/// The refusal a class instance outside the boxed object view produced before the
/// dynamic fallback, and still produces under `--strict`.
pub(super) const OBJECT_OPERAND: &str = "operand requires a Python object";

/// The storage of a slot annotated `Any` or `object`: the universal word. Under
/// `--strict` it stays the boxed view, with the admission list that view always had.
pub(super) fn storage(graph: &SourceGraph, ty: Type) -> Type {
    if ty == Type::ObjectValue && !graph.strict() {
        Type::Dyn
    } else {
        ty
    }
}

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

    /// The universal word of an erased value: the word a view was made from, or the
    /// canonical word inside a boxed object value.
    pub(super) fn dyn_word(&self, value: &Expr) -> Option<Expr> {
        if let Some(inner) = Self::dyn_operand(value) {
            return Some(inner.clone());
        }
        (value.ty == Type::ObjectValue && !self.graph.strict())
            .then(|| Self::into_dyn(value.clone()))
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
                    declared: false,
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

    /// Whether one class id answers every listed class of an `isinstance` test.
    pub(super) fn dyn_instance_classes(classes: &[InstanceType]) -> bool {
        classes.iter().all(|class| {
            matches!(
                class,
                InstanceType::ExactText
                    | InstanceType::List
                    | InstanceType::Dict
                    | InstanceType::Set
                    | InstanceType::Tuple
                    | InstanceType::Exact(
                        Type::Class(_)
                            | Type::Int
                            | Type::Bool
                            | Type::Float
                            | Type::Str
                            | Type::Bytes
                            | Type::ByteArray
                            | Type::None
                    )
            )
        })
    }

    /// Records that an erased local failed `isinstance(x, bool)`. The fact is the
    /// local narrowed to its own storage type, which reads exactly as before, so it
    /// follows the same flow as every other narrowing and ends at the next write.
    pub(super) fn dyn_excludes_bool(&mut self, slot: usize, classes: &[InstanceType]) {
        if matches!(classes, [InstanceType::Exact(Type::Bool)])
            && self.narrowed.get(&slot).is_none()
        {
            self.narrowed.insert_mut(slot, self.locals[slot]);
        }
    }

    pub(super) fn dyn_not_bool(&self, slot: usize) -> bool {
        self.narrowed.get(&slot) == Some(&self.locals[slot])
    }

    /// The type a passed `isinstance` or `type(x) is` test proves of a universal word,
    /// when one exact layout holds every value that passes. `isinstance(x, int)` also
    /// passes a bool, which must keep printing as one, so it proves an exact int only
    /// after a bool has been ruled out.
    pub(super) fn dyn_narrowed(&self, classes: &[InstanceType], not_bool: bool) -> Option<Type> {
        match classes {
            [InstanceType::ExactText | InstanceType::Exact(Type::Str)] => Some(Type::Str),
            [InstanceType::Exact(Type::Int)] => not_bool.then_some(Type::Int),
            [InstanceType::Exact(ty @ (Type::Float | Type::Bool | Type::Bytes))] => Some(*ty),
            _ => {
                // One class together with only its subclasses is that class's layout.
                let records = &self.classes.declarations;
                let ids = classes
                    .iter()
                    .map(|class| match class {
                        InstanceType::Exact(Type::Class(id)) => Some(*id),
                        _ => None,
                    })
                    .collect::<Option<Vec<usize>>>()?;
                ids.iter()
                    .copied()
                    .find(|&base| ids.iter().all(|&id| records.subclass(id, base)))
                    .map(Type::Class)
            }
        }
    }

    /// The checked cast of a universal word to `expected`, for the types whose
    /// membership the generated code or the runtime can decide from the word alone.
    pub(super) fn dyn_cast(&self, value: Expr, expected: Type) -> Option<Expr> {
        self.dyn_cast_declared(value, expected, None)
    }

    /// The same cast for a word with declared members: a mismatch names the
    /// annotation that declared them, since the value is none of its members.
    pub(super) fn dyn_cast_declared(
        &self,
        value: Expr,
        expected: Type,
        annotation: Option<&str>,
    ) -> Option<Expr> {
        debug_assert_eq!(value.ty, Type::Dyn);
        let payload = self.types.payload(expected);
        let target = payload.unwrap_or(expected);
        let (classes, name) = match target {
            Type::Int => (Vec::new(), "int".to_owned()),
            Type::Float => (Vec::new(), "float".to_owned()),
            Type::Bool => (Vec::new(), "bool".to_owned()),
            Type::Str => (Vec::new(), "str".to_owned()),
            Type::Bytes => (Vec::new(), "bytes".to_owned()),
            Type::ByteArray if payload.is_none() => (Vec::new(), "bytearray".to_owned()),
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
        let expected_name = if let Some(annotation) = annotation {
            annotation.to_owned()
        } else if target == expected || target == Type::None {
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
                    declared: annotation.is_some(),
                },
                vec![value],
            ),
        })
    }

    /// Whether an instance of this class, or of any subclass, behaves in the boxed
    /// view as it does in Python. The view knows a record by its identity and its text
    /// hooks. Until the universal word consults the other protocol hooks, a class that
    /// defines one, inherits one or has a subclass with one stays outside the word.
    pub(super) fn dyn_plain_family(&self, class: usize) -> bool {
        let all = &self.classes.declarations.definitions;
        let special = |name: &str| name.starts_with("__") && name.ends_with("__");
        let plain = |index: usize| {
            let decl = &all[index];
            decl.dataclass.is_none()
                && decl.enum_members.is_none()
                && !decl.mapping
                && !decl.toml_hash
                // Exception storage has hidden slots the view reads as its own.
                && !decl
                    .fields
                    .iter()
                    .any(|field| special(&field.name) || field.name.starts_with('<'))
                && !decl.static_bindings.keys().any(|name| special(name))
                && decl.node.body.iter().all(|statement| {
                    !matches!(statement, ast::Stmt::FunctionDef(function)
                        if special(&function.name)
                            && !matches!(
                                function.name.as_str(),
                                "__init__" | "__repr__" | "__str__"
                            ))
                })
        };
        all.iter().enumerate().all(|(index, decl)| {
            let related = index == class || decl.bases.contains(&class);
            !related || (plain(index) && decl.bases.iter().all(|&base| plain(base)))
        })
    }

    /// Whether a value of this type may enter the universal word. Every read of the
    /// word is a boxed view an older operation may consume, so the word admits what
    /// the boxed view carries, and the class families the view is faithful for.
    pub(super) fn dyn_admits(&self, ty: Type) -> bool {
        match ty {
            Type::Dyn | Type::ObjectValue | Type::ByteArray => true,
            Type::Class(class) => self.object_value_supported(ty) || self.dyn_plain_family(class),
            Type::List(_)
            | Type::Set(_)
            | Type::Dict(_)
            | Type::Tuple(_)
            | Type::Optional(_)
            | Type::Union(_) => {
                self.object_value_supported(ty)
                    || self
                        .types
                        .children(ty)
                        .into_iter()
                        .all(|child| self.dyn_admits(child))
            }
            _ => self.object_value_supported(ty),
        }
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
            if !self.dyn_admits(value.ty) {
                // The boxed view decides, and reports, what it cannot carry.
                let boxed = self.coerce_static(value, Type::ObjectValue, node)?;
                return Ok(Self::into_dyn(boxed));
            }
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
            && let Some(word) = self.dyn_word(&value)
            && let Some(cast) = self.dyn_cast(word, expected)
        {
            return self.coerce_static(value, expected, node).or(Ok(cast));
        }
        if expected == Type::ObjectValue
            && let Type::Class(class) = value.ty
            && !self.object_value_supported(value.ty)
            && self.dyn_plain_family(class)
            && self.dynamic_fallback(node, OBJECT_OPERAND)
        {
            // The boxed view of a universal word carries an instance of any class.
            return Ok(Self::dyn_object_view(Self::into_dyn(value)));
        }
        self.coerce_static(value, expected, node)
    }
}
