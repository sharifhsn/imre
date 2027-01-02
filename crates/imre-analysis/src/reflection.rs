//! Logical class identity is independent of value representation. The
//! solver, branch refinements and native lowering consult this same relation.
//! A class token has no payload unless the class itself is selected at run time.
use crate::{Hierarchy, Kind, ProjectionKind};
use imre_ir::{Builtin, ErrorClass, Program};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Implicit {
    NoneType,
    Ellipsis,
    NotImplemented,
    Function,
    Method,
    NativeFunction,
    Module,
    View(ProjectionKind),
    Stream(crate::Stream),
    SimpleNamespace,
    Traceback,
    Generator,
    ListIterator,
    TupleIterator,
    SetIterator,
    BytesIterator,
    DictIterator(ProjectionKind),
    TextIterator { ascii: bool },
    RangeIterator { long: bool },
}

impl Implicit {
    pub fn name(self) -> &'static str {
        match self {
            Self::NoneType => "NoneType",
            Self::Ellipsis => "ellipsis",
            Self::NotImplemented => "NotImplementedType",
            Self::Function => "function",
            Self::Method => "method",
            Self::NativeFunction => "builtin_function_or_method",
            Self::Module => "module",
            Self::Stream(kind) => kind.name(),
            Self::SimpleNamespace => "SimpleNamespace",
            Self::Traceback => "traceback",
            Self::Generator => "generator",
            Self::ListIterator => "list_iterator",
            Self::TupleIterator => "tuple_iterator",
            Self::SetIterator => "set_iterator",
            Self::BytesIterator => "bytes_iterator",
            Self::DictIterator(ProjectionKind::Keys) => "dict_keyiterator",
            Self::DictIterator(ProjectionKind::Items) => "dict_itemiterator",
            Self::DictIterator(ProjectionKind::Values) => "dict_valueiterator",
            Self::TextIterator { ascii: true } => "str_ascii_iterator",
            Self::TextIterator { ascii: false } => "str_iterator",
            Self::RangeIterator { long: false } => "range_iterator",
            Self::RangeIterator { long: true } => "longrange_iterator",
            Self::View(ProjectionKind::Keys) => "dict_keys",
            Self::View(ProjectionKind::Values) => "dict_values",
            Self::View(ProjectionKind::Items) => "dict_items",
        }
    }
}

impl crate::Fact {
    /// Join the schema domains of all incoming rows. Recursive visitors can
    /// see e.g. an exact root and descendants from a whole family here.
    pub fn syntax_fields(&self, p: &Program) -> Option<imre_ir::syntax::Domain> {
        let (head, rest) = self.kinds.as_slice()?.split_first()?;
        rest.iter().try_fold(head.syntax_fields(p)?, |domain, k| {
            Some(domain.union(k.syntax_fields(p)?))
        })
    }
}

impl Kind {
    pub fn builtin(b: Builtin) -> Self {
        match b {
            Builtin::Ellipsis => Self::Ellipsis,
            Builtin::NotImplemented => Self::NotImplemented,
            _ => Self::Native(b),
        }
    }

    pub fn syntax_fields(self, p: &Program) -> Option<imre_ir::syntax::Domain> {
        use imre_ir::native::Handle;
        match self {
            Self::Handle(Handle::Node(c) | Handle::Family(c)) => {
                Some(p.syntax_kind(c)?.reflected())
            }
            _ => None,
        }
    }

    /// A replacement must preserve every reader's schema proof. Optional
    /// fields can also reveal their class default through deletion.
    pub fn syntax_edit(
        self,
        p: &Program,
        name: &str,
        value: Option<&crate::Fact>,
        wrap: bool,
    ) -> bool {
        use imre_ir::native::Handle;
        use imre_ir::syntax::Layout;
        let Self::Handle(Handle::Node(c) | Handle::Family(c)) = self else {
            return false;
        };
        let Some((_, field)) = p.syntax_kind(c).and_then(|k| k.field_projection(name)) else {
            return false;
        };
        let Some(value) = value else {
            return field.optional;
        };
        value.kinds.as_slice().is_some_and(|tags| {
            tags.iter().all(|k| match k {
                Kind::None => field.optional,
                Kind::Str => field.layout == Layout::Text,
                Kind::Int => field.layout == Layout::Integer && (wrap || value.interval.word()),
                _ => false,
            })
        })
    }

    pub fn native_projection(self, p: &Program, name: &str) -> Option<imre_ir::native::Projection> {
        match self {
            Self::Handle(h) => p.project_handle(h, name),
            Self::SyntaxType(_) => {
                imre_ir::syntax::Metadata::named(name).map(imre_ir::native::Projection::Names)
            }
            _ => None,
        }
    }

    /// `type(value)` is an ordinary Python value. For example the class
    /// of an integer can be called, stored and compared with `int`.
    pub fn python_type(self) -> Option<Kind> {
        use Builtin as B;
        use Implicit as I;
        Some(match self {
            Self::Object => Self::Native(B::Object),
            Self::None => Self::Implicit(I::NoneType),
            Self::Ellipsis => Self::Implicit(I::Ellipsis),
            Self::NotImplemented => Self::Implicit(I::NotImplemented),
            Self::Bool => Self::Native(B::Bool),
            Self::Int => Self::Native(B::Int),
            Self::Float => Self::Native(B::Float),
            Self::Complex => Self::Native(B::Complex),
            Self::Str => Self::Native(B::Str),
            Self::Bytes => Self::Native(B::Bytes),
            Self::Range => Self::Native(B::Range),
            Self::List | Self::Argv => Self::Native(B::List),
            Self::Tuple(_) | Self::Handle(imre_ir::native::Handle::Names) => Self::Native(B::Tuple),
            Self::Set => Self::Native(B::Set),
            Self::Slice => Self::Native(B::Slice),
            Self::Dict | Self::ModuleRegistry => Self::Native(B::Dict),
            Self::DictView(k) => Self::Implicit(I::View(k)),
            Self::Record(c) | Self::Handle(imre_ir::native::Handle::Node(c)) => Self::Class(c),
            Self::Handle(
                imre_ir::native::Handle::Children(_) | imre_ir::native::Handle::Items(_),
            ) => Self::Native(B::List),
            Self::Handle(imre_ir::native::Handle::Family(c)) => Self::SyntaxType(c),
            Self::SyntaxType(_) => Self::Native(B::Type),
            Self::Exception => Self::ExceptionType,
            Self::Traceback => Self::Implicit(I::Traceback),
            Self::Function(_) => Self::Implicit(I::Function),
            Self::Method(..) | Self::BoundClass(..) => Self::Implicit(I::Method),
            Self::Property(_) => Self::Native(B::Property),
            Self::PropertyEditor(..) => Self::Implicit(I::NativeFunction),
            Self::StaticMethod(_) => Self::Native(B::StaticMethod),
            Self::ClassMethod(_) => Self::Native(B::ClassMethod),
            Self::Module(_) => Self::Implicit(I::Module),
            Self::Native(b) if b.class_name().is_none() => Self::Implicit(I::NativeFunction),
            Self::Member(_) => Self::Implicit(I::NativeFunction),
            Self::Class(_) | Self::Native(_) | Self::Implicit(_) | Self::ExceptionType => {
                Self::Native(B::Type)
            }
            Self::Namespace(_) => Self::Implicit(I::SimpleNamespace),
            Self::Unbound | Self::Step | Self::Iterator | Self::Cell => {
                return None;
            }
        })
    }

    pub fn is_class(self) -> bool {
        match self {
            Self::Class(_) | Self::Implicit(_) | Self::SyntaxType(_) | Self::ExceptionType => true,
            Self::Native(b) => b.class_name().is_some(),
            _ => false,
        }
    }
    pub fn class_name(self, p: &Program) -> Option<&str> {
        match self {
            Self::Native(b) => b.class_name(),
            Self::Implicit(i) => Some(i.name()),
            Self::Class(c) => Some(p.name(p.class(c).name)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassTest {
    Known(bool),
    /// One or both operands are selected by a caught exception.
    DerivedFrom(ErrorClass),
    BaseOf(ErrorClass),
    Dynamic,
    /// One or both classes are selected by a parsed node.
    Syntax,
    InvalidSubject,
    InvalidTarget,
    Unknown,
}
impl ClassTest {
    pub fn value(self) -> Option<bool> {
        if let Self::Known(b) = self {
            Some(b)
        } else {
            None
        }
    }
}

impl Hierarchy {
    /// One element of classinfo. Tuple order, short circuiting and the
    /// evaluation of the expressions producing the tuple are separate.
    pub fn check(&self, subject: Kind, target: Kind, subclass: bool) -> ClassTest {
        use ClassTest::*;
        use Kind::{Class, ExceptionType, Native};
        let class = if subclass {
            if !subject.is_class() {
                return InvalidSubject;
            }
            subject
        } else if let Some(class) = subject.python_type() {
            class
        } else {
            return Unknown;
        };
        if !target.is_class() {
            return InvalidTarget;
        }
        match (class, target) {
            (_, Native(Builtin::Object)) => Known(true),
            (Kind::SyntaxType(a), Class(b)) if self.order(a).contains(&b) => Known(true),
            (Kind::SyntaxType(_), Class(_) | Kind::SyntaxType(_))
            | (Class(_), Kind::SyntaxType(_)) => Syntax,
            (ExceptionType, ExceptionType) => Dynamic,
            (ExceptionType, Native(Builtin::Error(e))) => DerivedFrom(e),
            (Native(Builtin::Error(e)), ExceptionType) => BaseOf(e),
            (Native(Builtin::Error(a)), Native(Builtin::Error(b))) => Known(a.is_a(b)),
            (Class(a), Class(_)) if self.order(a).is_empty() => Unknown,
            (Class(a), Class(b)) => Known(self.order(a).contains(&b)),
            (Native(Builtin::Bool), Native(Builtin::Int)) => Known(true),
            _ => Known(class == target),
        }
    }
}

/// Intrinsic data descriptors with no runtime dictionary. User descriptors
/// or changes to the class of an instance need distinct semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metadata {
    Class,
    Name,
    QualifiedName,
    Module,
}

impl Kind {
    pub fn has_name(self) -> bool {
        self.is_class() || self.definition().is_some()
    }

    pub fn metadata(self, label: &str) -> Option<Metadata> {
        match label {
            "__class__" if self == Self::Iterator || self.python_type().is_some() => {
                Some(Metadata::Class)
            }
            "__name__" if self.has_name() => Some(Metadata::Name),
            "__qualname__" if self.has_name() => Some(Metadata::QualifiedName),
            "__module__" if self.has_name() => Some(Metadata::Module),
            _ => None,
        }
    }
}

impl Metadata {
    pub fn result(self, kind: Kind) -> Option<Kind> {
        match self {
            Self::Class => kind.python_type(),
            Self::Name | Self::QualifiedName | Self::Module => kind.has_name().then_some(Kind::Str),
        }
    }
    pub fn text(self, kind: Kind, p: &Program) -> Option<&str> {
        match kind {
            Kind::Function(f)
            | Kind::Method(f, _)
            | Kind::BoundClass(f, _)
            | Kind::ClassMethod(f)
            | Kind::StaticMethod(f) => {
                let def = p.function(p.versions.definition(f));
                let qualified = p.name(def.name);
                match self {
                    Self::Name => qualified.rsplit('.').next(),
                    Self::QualifiedName => Some(qualified),
                    Self::Module => p.module_name(def.file),
                    Self::Class => None,
                }
            }
            Kind::SyntaxType(_) => (self == Self::Module).then_some("ast"),
            Kind::Class(c) => {
                let def = p.class(c);
                match self {
                    Self::Name => Some(p.name(def.name)),
                    Self::QualifiedName => Some(p.name(def.qualname)),
                    Self::Module => def
                        .native
                        .map(imre_ir::NativeClass::module)
                        .or_else(|| p.module_name(def.file)),
                    Self::Class => None,
                }
            }
            Kind::Native(Builtin::Error(e)) if self == Self::Module => Some(e.module()),
            k if k.is_class() => match self {
                Self::Name | Self::QualifiedName => k.class_name(p),
                Self::Module if matches!(k, Kind::Implicit(Implicit::Stream(_))) => Some("_io"),
                Self::Module => Some(if k == Kind::Implicit(Implicit::SimpleNamespace) {
                    "types"
                } else {
                    "builtins"
                }),
                Self::Class => None,
            },
            _ => None,
        }
    }
    pub fn resolve(label: &str, subject: &crate::Fact) -> Option<Self> {
        let alternatives = subject.kinds.as_slice()?;
        let first = alternatives.first()?.metadata(label)?;
        alternatives
            .iter()
            .all(|k| k.metadata(label) == Some(first))
            .then_some(first)
    }
}

/// A cursor can have two Python classes even when it has one item ABI.
/// Retain this fact only for sources reaching a class observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClassShape {
    Fixed(Kind),
    Text,
    Range,
}

impl ClassShape {
    pub fn alternatives(self) -> (Kind, Option<Kind>) {
        match self {
            Self::Fixed(k) => (k, None),
            Self::Text => (
                Kind::Implicit(Implicit::TextIterator { ascii: true }),
                Some(Kind::Implicit(Implicit::TextIterator { ascii: false })),
            ),
            Self::Range => (
                Kind::Implicit(Implicit::RangeIterator { long: false }),
                Some(Kind::Implicit(Implicit::RangeIterator { long: true })),
            ),
        }
    }
    pub fn combine(self, other: Self) -> Option<Self> {
        if self == other {
            return Some(self);
        }
        for candidate in [Self::Text, Self::Range] {
            let (x, y) = candidate.alternatives();
            let compatible =
                |k| k == Self::Fixed(x) || Some(k) == y.map(Self::Fixed) || k == candidate;
            if compatible(self) && compatible(other) {
                return Some(candidate);
            }
        }
        None
    }
}

impl Metadata {
    /// Validate every live alternative, including class choices that need
    /// cursor provenance in addition to the ordinary kind discriminant.
    pub fn covers(self, a: &crate::Analysis, source: &crate::Fact, result: &crate::Fact) -> bool {
        let Some(tags) = source.kinds.as_slice() else {
            return false;
        };
        for &k in tags {
            if k == Kind::Iterator && self == Self::Class {
                let Some(sites) = source.sites.as_slice() else {
                    return false;
                };
                let mut found = false;
                for &s in sites.iter().filter(|&&s| a.value(s).has(k)) {
                    let Some(shape) = a.cursor_classes.get(&s) else {
                        return false;
                    };
                    let (first, second) = shape.alternatives();
                    if !result.has(first) || second.is_some_and(|b| !result.has(b)) {
                        return false;
                    }
                    found = true;
                }
                if !found {
                    return false;
                }
            } else if !self.result(k).is_some_and(|r| result.has(r)) {
                return false;
            }
        }
        !tags.is_empty()
    }
}
