//! Apply a resolved descriptor without performing attribute lookup again.
//! Wrapping, publishing and reading a class member are separate events.
//! A later store, or a read from an instance dictionary, does none of them.

use crate::{Choices, Fact, Kind};
use imre_ir::{Builtin, Class, Func};
use ty_python_algorithms::descriptor::{FunctionDescriptor as Wrapper, MethodBinding};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionView {
    Wrap(Wrapper),
    Access { owner: Class, instance: bool },
    Function,
    Receiver,
}

impl Kind {
    /// The defining function determines closure layout, metadata and defaults.
    /// It does not determine the leading argument.
    pub fn definition(self) -> Option<Func> {
        match self {
            Self::Function(f)
            | Self::StaticMethod(f)
            | Self::ClassMethod(f)
            | Self::BoundClass(f, _)
            | Self::Method(f, _) => Some(f),
            _ => None,
        }
    }
}

impl FunctionView {
    pub fn publish(name: &str) -> Self {
        Self::Wrap(Wrapper::implicit(name))
    }

    pub fn constructor(b: Builtin) -> Option<Self> {
        Some(Self::Wrap(match b {
            Builtin::ClassMethod => Wrapper::ClassMethod,
            Builtin::StaticMethod => Wrapper::StaticMethod,
            _ => return None,
        }))
    }

    pub fn attribute(kind: Kind, name: &str) -> Option<Self> {
        match (kind, name) {
            (Kind::ClassMethod(_) | Kind::StaticMethod(_), "__func__" | "__wrapped__")
            | (Kind::Method(..) | Kind::BoundClass(..), "__func__") => Some(Self::Function),
            (Kind::Method(..) | Kind::BoundClass(..), "__self__") => Some(Self::Receiver),
            _ => None,
        }
    }

    /// Bound methods search their own descriptors first, then forward
    /// other reads to the original function. Other built-in descriptors
    /// are reserved: never mistake an unimplemented operation for a
    /// missing dictionary key. A function can have a custom __wrapped__.
    pub fn field(kind: Kind, name: &str) -> Option<Func> {
        let (Kind::Function(f) | Kind::Method(f, _) | Kind::BoundClass(f, _)) = kind else {
            return None;
        };
        if Self::attribute(kind, name).is_some() || kind.metadata(name).is_some() {
            return None;
        }
        match name {
            "__annotate__" | "__annotations__" | "__builtins__" | "__call__" | "__closure__"
            | "__code__" | "__defaults__" | "__delattr__" | "__dict__" | "__dir__" | "__eq__"
            | "__format__" | "__ge__" | "__get__" | "__getattribute__" | "__getstate__"
            | "__globals__" | "__gt__" | "__hash__" | "__init__" | "__init_subclass__"
            | "__kwdefaults__" | "__le__" | "__lt__" | "__ne__" | "__new__" | "__reduce__"
            | "__reduce_ex__" | "__repr__" | "__setattr__" | "__sizeof__" | "__str__"
            | "__subclasshook__" | "__type_params__" => None,
            _ => Some(f),
        }
    }

    /// Absent structural projections of a built-in method wrapper.
    pub fn missing(kind: Kind, name: &str) -> bool {
        kind.definition().is_some()
            && Self::field(kind, name).is_none()
            && matches!(name, "__func__" | "__wrapped__" | "__self__")
            && Self::attribute(kind, name).is_none()
    }

    /// Identity on unrelated alternatives. In particular, a descriptor
    /// returned from another descriptor must not itself be rebound.
    pub fn apply(self, kind: Kind) -> Kind {
        match (self, kind) {
            (Self::Wrap(Wrapper::StaticMethod), Kind::Function(f)) => Kind::StaticMethod(f),
            (Self::Wrap(Wrapper::ClassMethod), Kind::Function(f)) => Kind::ClassMethod(f),
            (Self::Access { owner, instance }, _) => {
                let (wrapper, f) = match kind {
                    Kind::Function(f) => (Wrapper::Function, f),
                    Kind::ClassMethod(f) => (Wrapper::ClassMethod, f),
                    Kind::StaticMethod(f) => (Wrapper::StaticMethod, f),
                    _ => return kind,
                };
                match wrapper.bind(
                    instance.then_some(owner),
                    || Some(owner),
                    std::convert::identity,
                ) {
                    MethodBinding::Original => kind,
                    MethodBinding::Underlying => Kind::Function(f),
                    MethodBinding::Instance(c) => Kind::Method(f, c),
                    MethodBinding::Class(c) => Kind::BoundClass(f, c),
                }
            }
            (Self::Function, _) => kind.definition().map_or(kind, Kind::Function),
            (Self::Receiver, Kind::Method(_, c)) => Kind::Record(c),
            (Self::Receiver, Kind::BoundClass(_, c)) => Kind::Class(c),
            _ => kind,
        }
    }

    pub(crate) fn project(self, mut fact: Fact, instance: Option<&Fact>) -> Fact {
        if self == Self::Wrap(Wrapper::Function) {
            return fact;
        }
        let Some(kinds) = fact.kinds.as_slice() else {
            return fact;
        };
        let mut result = Choices::Empty;
        for &kind in kinds {
            let projected = self.apply(kind);
            if let (Kind::Function(_), Kind::Method(..), Some(receiver)) =
                (kind, projected, instance)
            {
                fact.sites.join(&receiver.sites);
            }
            // Map the original alternatives exactly once. The result of
            // unwrapping a staticmethod may be an input alternative too.
            result.join(&Choices::One(projected));
        }
        fact.kinds = result;
        fact
    }
}
