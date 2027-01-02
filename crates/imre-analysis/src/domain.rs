use crate::Interval;
use imre_ir::{Builtin, Class, Func, Symbol, Value};
use thin_vec::ThinVec;

/// The common case is one inline ID. Exact alternatives never turn into
/// bottom on overflow. Once widened, a set remains unknown until invalidated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Choices<T> {
    #[default]
    Empty,
    One(T),
    /// Sorted and unique. Keep length and capacity out of the inline case.
    Many(ThinVec<T>),
    Unknown,
}

impl<T: Copy + Ord> Choices<T> {
    pub fn as_slice(&self) -> Option<&[T]> {
        match self {
            Self::Empty => Some(&[]),
            Self::One(x) => Some(std::slice::from_ref(x)),
            Self::Many(xs) => Some(xs),
            Self::Unknown => None,
        }
    }
    pub fn only(&self) -> Option<T> {
        if let Self::One(x) = self {
            Some(*x)
        } else {
            None
        }
    }
    pub fn contains(&self, x: T) -> bool {
        self.as_slice().is_none_or(|v| v.contains(&x))
    }

    pub fn join(&mut self, other: &Self) -> bool {
        if *self == *other || matches!(self, Self::Unknown) || matches!(other, Self::Empty) {
            return false;
        }
        if matches!(self, Self::Empty) || matches!(other, Self::Unknown) {
            *self = other.clone();
            return true;
        }
        // Subscription replay commonly delivers a subset. Do not copy,
        // allocate or sort on that path. Choices are bounded and sorted.
        let mut changed = false;
        for &id in other.as_slice().unwrap() {
            let ids = self.as_slice().unwrap();
            let Err(pos) = ids.binary_search(&id) else {
                continue;
            };
            if ids.len() == 16 {
                *self = Self::Unknown;
                return true;
            }
            match self {
                Self::One(prev) => {
                    let mut both = ThinVec::with_capacity(2);
                    both.push(*prev);
                    both.insert(pos, id);
                    *self = Self::Many(both);
                }
                Self::Many(xs) => xs.insert(pos, id),
                _ => unreachable!(),
            }
            changed = true;
        }
        changed
    }

    pub fn filtered(&self, test: impl Fn(T) -> bool) -> Self {
        let Some(ids) = self.as_slice() else {
            return Self::Unknown;
        };
        let mut result = Self::Empty;
        for &id in ids {
            if test(id) {
                result.join(&Self::One(id));
            }
        }
        result
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Site {
    pub function: Func,
    pub value: Value,
    product: bool,
}
impl Site {
    pub const fn new(function: Func, value: Value) -> Self {
        Self {
            function,
            value,
            product: false,
        }
    }
    /// A tuple produced by an adapter has its own fields and identity,
    /// independent of the producing cursor and the SSA consumer(s).
    pub(crate) fn product(self) -> Self {
        Self {
            product: true,
            ..self
        }
    }
    pub(crate) fn producer(self) -> Option<Self> {
        self.product.then_some(Self::new(self.function, self.value))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adapter {
    File(crate::Stream),
    Parts(crate::SpanMethod),
    Generator(Func),
    Enumerate,
    Zip(u32),
    Map(Func),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProjectionKind {
    Keys,
    Values,
    Items,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CursorOp {
    Iter,
    Next,
    Send,
    Throw,
    Close,
}
impl CursorOp {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "__iter__" => Self::Iter,
            "__next__" => Self::Next,
            "send" => Self::Send,
            "throw" => Self::Throw,
            "close" => Self::Close,
            _ => return None,
        })
    }
    pub fn arity(self) -> usize {
        usize::from(matches!(self, Self::Send | Self::Throw))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Member {
    File(crate::FileMethod),
    Cursor(CursorOp),
    View(ProjectionKind),
    DictGet,
    DictSetDefault,
    Span(crate::SpanMethod),
    Append,
    Sort,
    Pop,
    Clear,
    Add,
    Copy,
    Extend,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Unbound,
    Exception,
    Traceback,
    /// A class selected by the tag of a caught exception.
    ExceptionType,
    /// The family is known but the class token is a native row tag.
    SyntaxType(Class),
    /// A Python class lacking a named constructor in builtins.
    Implicit(crate::Implicit),
    Object,
    Ellipsis,
    NotImplemented,
    None,
    Bool,
    Int,
    Float,
    Complex,
    Str,
    Bytes,
    Range,
    Iterator,
    Step,
    List,
    Set,
    Tuple(u32),
    Slice,
    Dict,
    DictView(ProjectionKind),
    Cell,
    Argv,
    Class(Class),
    Record(Class),
    Handle(imre_ir::native::Handle),
    Function(Func),
    /// Raw wrappers can escape into variables before or after class creation.
    Property(crate::Property),
    PropertyEditor(crate::Property, imre_ir::Accessor),
    StaticMethod(Func),
    ClassMethod(Func),
    /// The owner is statically carried by the target alternative.
    BoundClass(Func, Class),
    /// Target function and concrete receiver. The defining class may differ.
    Method(Func, Class),
    Native(Builtin),
    Member(Member),
    Module(Symbol),
    Namespace(imre_ir::DataId),
    /// The shared import namespace. Access capabilities are selected per key.
    ModuleRegistry,
}

impl Kind {
    /// Exact builtin values whose call protocol always raises TypeError.
    /// A record may define __call__ on its class and needs resolution.
    pub fn noncallable(self) -> Option<&'static str> {
        Some(match self {
            Self::Object => "object",
            Self::Property(_) => "property",
            Self::ClassMethod(_) => "classmethod",
            Self::Ellipsis => "ellipsis",
            Self::NotImplemented => "NotImplementedType",
            Self::None => "NoneType",
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::Complex => "complex",
            Self::Str => "str",
            Self::Bytes => "bytes",
            Self::Range => "range",
            Self::List | Self::Argv => "list",
            Self::Tuple(_) => "tuple",
            Self::Slice => "slice",
            Self::Set => "set",
            Self::Dict | Self::ModuleRegistry => "dict",
            Self::DictView(ProjectionKind::Keys) => "dict_keys",
            Self::DictView(ProjectionKind::Values) => "dict_values",
            Self::DictView(ProjectionKind::Items) => "dict_items",
            Self::Module(_) => "module",
            _ => return None,
        })
    }

    /// Closed builtin values with no iteration or sequence protocol.
    /// Absence on a user-defined class requires separate class analysis.
    pub fn noniterable(self) -> Option<&'static str> {
        match self {
            Self::None
            | Self::Object
            | Self::Ellipsis
            | Self::NotImplemented
            | Self::Bool
            | Self::Int
            | Self::Float
            | Self::Complex
            | Self::Slice
            | Self::Module(_) => self.noncallable(),
            Self::Function(_) => Some("function"),
            Self::Property(_) => Some("property"),
            Self::StaticMethod(_) => Some("staticmethod"),
            Self::ClassMethod(_) => Some("classmethod"),
            Self::Method(..) | Self::BoundClass(..) => Some("method"),
            _ => None,
        }
    }

    /// Unique within this program, with equality determined by identity.
    /// Class storage additionally requires a single-visit proof in layout.
    /// Repeatable function definitions do not qualify.
    pub fn singleton(self) -> bool {
        matches!(
            self,
            Self::Module(_)
                | Self::ModuleRegistry
                | Self::Namespace(_)
                | Self::Class(_)
                | Self::Native(_)
                | Self::Implicit(_)
                | Self::Ellipsis
                | Self::NotImplemented
        )
    }
    pub fn integer(self) -> bool {
        matches!(self, Self::Int | Self::Bool)
    }
    pub fn span(self) -> bool {
        matches!(self, Self::Str | Self::Bytes)
    }
    pub fn numeric(self) -> bool {
        self.integer() || self == Self::Float
    }
}

/// One or two distinct interned values, sorted by ID. The pool is
/// selected by the str/bytes tag in Fact. Mixed pools always lose the
/// refinement. Store the smaller ID plus one to leave a niche for top
/// without growing every value in the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Literal {
    first: std::num::NonZeroU32,
    last: u32,
}

impl Literal {
    fn one(id: u32) -> Option<Self> {
        Some(Self {
            first: std::num::NonZeroU32::new(id.checked_add(1)?)?,
            last: id,
        })
    }

    // A reversed interval cannot denote one or two sorted interned
    // values. Reserve it for a finite, schema-defined pool of names.
    const SYNTAX_NAMES: Self = Self {
        first: std::num::NonZeroU32::new(2).unwrap(),
        last: 0,
    };

    fn first(self) -> u32 {
        self.first.get() - 1
    }

    fn only(self) -> Option<u32> {
        (self.first() == self.last).then_some(self.last)
    }

    fn union(self, rhs: Self) -> Option<Self> {
        if self == Self::SYNTAX_NAMES || rhs == Self::SYNTAX_NAMES {
            return (self == rhs).then_some(self);
        }
        let pair = Self {
            first: self.first.min(rhs.first),
            last: self.last.max(rhs.last),
        };
        // Both middle endpoints must also belong to the result.
        [self.first().max(rhs.first()), self.last.min(rhs.last)]
            .iter()
            .all(|&id| id == pair.first() || id == pair.last)
            .then_some(pair)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fact {
    pub kinds: Choices<Kind>,
    pub sites: Choices<Site>,
    /// Bounds on integer alternatives only. Other tags do not erase them.
    pub interval: Interval,
    /// Enclosure of the float alternatives, independent of integer tags.
    pub reals: crate::Real,
    /// Bounded set of contents for a single str or bytes pool. Other
    /// alternatives (e.g. None) need not erase it.
    pub literal: Option<Literal>,
}

impl Fact {
    /// All possible real values at this use are exactly representable
    /// as binary64. Large integers require an integral comparison.
    pub fn lossless_real(&self) -> bool {
        match self.kind() {
            Some(Kind::Float | Kind::Bool) => true,
            Some(Kind::Int) => {
                self.interval.min.is_some_and(|x| x >= -(1 << 53))
                    && self.interval.max.is_some_and(|x| x <= 1 << 53)
            }
            _ => false,
        }
    }
    pub fn is_syntax_name(&self) -> bool {
        self.kind() == Some(Kind::Str) && self.literal == Some(Literal::SYNTAX_NAMES)
    }
    pub(crate) fn syntax_name() -> Self {
        Self {
            literal: Some(Literal::SYNTAX_NAMES),
            ..Self::of(Kind::Str)
        }
    }
    pub fn string(id: Symbol) -> Self {
        Self {
            literal: Literal::one(id.raw()),
            ..Self::of(Kind::Str)
        }
    }

    pub fn bytes(id: imre_ir::Blob) -> Self {
        Self {
            literal: Literal::one(id.raw()),
            ..Self::of(Kind::Bytes)
        }
    }

    /// The percent formatter treats a tuple as positional arguments.
    /// Mapping support matters for named fields and *unused* operands,
    /// including lists and bytes, which have a CPython mapping slot.
    pub fn format_input(&self, mapping: bool) -> Option<imre_ir::FormatInput> {
        use imre_ir::FormatInput;
        let classify = |k| match k {
            Kind::Tuple(n) => Some(FormatInput::Tuple(n)),
            _ if !mapping => Some(FormatInput::Single),
            Kind::Dict => Some(FormatInput::Dict),
            Kind::Range | Kind::List | Kind::Bytes | Kind::Argv => Some(FormatInput::Sequence),
            Kind::Str
            | Kind::None
            | Kind::Float
            | Kind::Int
            | Kind::Bool
            | Kind::Complex
            | Kind::Set
            | Kind::Iterator => Some(FormatInput::NonMapping),
            _ => None,
        };
        let (first, rest) = self.kinds.as_slice()?.split_first()?;
        let expected = classify(*first)?;
        rest.iter()
            .all(|&k| classify(k) == Some(expected))
            .then_some(expected)
    }

    pub fn text(&self) -> Option<Symbol> {
        (self.kind()? == Kind::Str).then_some(Symbol::new(self.literal?.only()?))
    }

    pub fn contents<'p>(&self, p: &'p imre_ir::Program) -> Option<&'p [u8]> {
        let id = self.literal?.only()?;
        match self.kind()? {
            Kind::Str => Some(p.name(Symbol::new(id)).as_bytes()),
            Kind::Bytes => Some(p.bytes.get(imre_ir::Blob::new(id))),
            _ => None,
        }
    }

    /// A comparison may be constant even when neither side is unique.
    /// Only a unanimous answer over the Cartesian product is usable. For
    /// tuple comparisons the ordering itself must be known before skipping
    /// an element. For scalar equality the two unequal orders can agree.
    pub(crate) fn compare_literals<T: Eq>(
        &self,
        other: &Self,
        p: &imre_ir::Program,
        project: impl Fn(std::cmp::Ordering) -> Option<T>,
    ) -> Option<T> {
        let kind = self.kind()?;
        if kind != other.kind()? || !kind.span() {
            return None;
        }
        let values = |id| match kind {
            Kind::Str => p.name(Symbol::new(id)).as_bytes(),
            Kind::Bytes => p.bytes.get(imre_ir::Blob::new(id)),
            _ => unreachable!(),
        };
        // UTF-8 byte order preserves Unicode scalar ordering.
        let compare = |i, j| project(values(i).cmp(values(j)));
        let (a, b) = (self.literal?, other.literal?);
        if a == Literal::SYNTAX_NAMES || b == Literal::SYNTAX_NAMES {
            return None;
        }
        let result = compare(a.first(), b.first())?;
        if a.only().is_none() && compare(a.last, b.first())? != result {
            return None;
        }
        if b.only().is_none()
            && (compare(a.first(), b.last)? != result
                || (a.only().is_none() && compare(a.last, b.last)? != result))
        {
            return None;
        }
        Some(result)
    }
    pub fn octet() -> Self {
        Self::int(Interval::new(0, 255))
    }
    fn may_span(&self) -> bool {
        self.has(Kind::Str) || self.has(Kind::Bytes)
    }

    pub fn bottom(&self) -> bool {
        self.kinds == Choices::Empty
    }
    pub fn unknown() -> Self {
        Self {
            kinds: Choices::Unknown,
            sites: Choices::Unknown,
            ..Self::default()
        }
    }
    pub fn of(kind: Kind) -> Self {
        Self {
            kinds: Choices::One(kind),
            ..Self::default()
        }
    }
    pub fn object(kind: Kind, site: Site) -> Self {
        Self {
            sites: Choices::One(site),
            ..Self::of(kind)
        }
    }
    pub fn int(interval: Interval) -> Self {
        Self {
            interval,
            ..Self::of(Kind::Int)
        }
    }
    pub fn boolean(value: Option<bool>) -> Self {
        Self {
            interval: value.map_or_else(|| Interval::new(0, 1), |x| Interval::point(i64::from(x))),
            ..Self::of(Kind::Bool)
        }
    }
    pub fn kind(&self) -> Option<Kind> {
        self.kinds.only()
    }
    pub fn has(&self, kind: Kind) -> bool {
        self.kinds.contains(kind)
    }
    pub fn may_int(&self) -> bool {
        self.has(Kind::Int) || self.has(Kind::Bool)
    }
    pub fn exact_int(&self) -> Option<i64> {
        if self.kind().is_some_and(Kind::integer) {
            self.interval.single()
        } else {
            None
        }
    }
    pub fn truth(&self) -> Option<bool> {
        match self.kind()? {
            Kind::None => Some(false),
            Kind::Exception
            | Kind::Traceback
            | Kind::ExceptionType
            | Kind::Implicit(_)
            | Kind::Ellipsis
            | Kind::Object => Some(true),
            Kind::Int | Kind::Bool => {
                if self.interval.excludes(0) {
                    Some(true)
                } else {
                    self.interval.single().map(|x| x != 0)
                }
            }
            Kind::Tuple(n) => Some(n != 0),
            Kind::Class(_)
            | Kind::Slice
            | Kind::Function(_)
            | Kind::Property(_)
            | Kind::PropertyEditor(..)
            | Kind::StaticMethod(_)
            | Kind::ClassMethod(_)
            | Kind::BoundClass(..)
            | Kind::Method(..)
            | Kind::Native(_)
            | Kind::Member(_)
            | Kind::Module(_)
            | Kind::Namespace(_)
            | Kind::ModuleRegistry
            | Kind::Iterator => Some(true),
            _ => None,
        }
    }
    pub fn without(&self, kind: Kind) -> Self {
        let mut out = self.clone();
        out.kinds = self.kinds.filtered(|k| k != kind);
        if out.bottom() {
            return Self::default();
        }
        out
    }

    pub fn join(&mut self, other: &Self, widen: bool, wrap: bool) -> bool {
        if other.bottom() {
            return false;
        }
        if self.bottom() {
            *self = other.clone();
            return true;
        }
        let mut changed = false;
        if other.may_int() {
            let range = if self.may_int() {
                self.interval.union(other.interval, widen, wrap)
            } else {
                other.interval
            };
            changed |= self.interval != range;
            self.interval = range;
        }
        if other.has(Kind::Float) {
            let mut reals = if self.has(Kind::Float) {
                self.reals.union(other.reals)
            } else {
                other.reals
            };
            if widen && self.has(Kind::Float) && self.reals != reals {
                reals = crate::Real::UNKNOWN;
            }
            changed |= self.reals != reals;
            self.reals = reals;
        }
        if other.may_span() {
            let literal = if !self.may_span() {
                other.literal
            } else if self.has(Kind::Str) == other.has(Kind::Str)
                && self.has(Kind::Bytes) == other.has(Kind::Bytes)
                && let (Some(a), Some(b)) = (self.literal, other.literal)
            {
                a.union(b)
            } else {
                None
            };
            changed |= self.literal != literal;
            self.literal = literal;
        }
        changed | self.kinds.join(&other.kinds) | self.sites.join(&other.sites)
    }
}

/// A list result is either a new, shallow sequence or another reference
/// to the left object. Reflected integer multiplication always allocates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListOp {
    Concat,
    Extend,
    Repeat,
    ReflectedRepeat,
    RepeatInPlace,
}
impl ListOp {
    pub fn resolve(op: imre_ir::Op, left: Kind, right: Kind) -> Option<Self> {
        use Kind::List;
        use imre_ir::{
            Binary::{Add, Mul},
            Op::{Augment, Binary},
        };
        Some(match (op, left, right) {
            (Binary(Add), List, List) => Self::Concat,
            (Augment(Add), List, List) => Self::Extend,
            (Binary(Mul), List, n) if n.integer() => Self::Repeat,
            (Augment(Mul), List, n) if n.integer() => Self::RepeatInPlace,
            (Binary(Mul) | Augment(Mul), n, List) if n.integer() => Self::ReflectedRepeat,
            _ => return None,
        })
    }
    pub fn in_place(self) -> bool {
        matches!(self, Self::Extend | Self::RepeatInPlace)
    }
    pub fn both(self) -> bool {
        matches!(self, Self::Extend | Self::Concat)
    }
    pub fn source(self) -> usize {
        usize::from(self == Self::ReflectedRepeat)
    }
}

impl From<imre_ir::Alternative> for Kind {
    fn from(tag: imre_ir::Alternative) -> Self {
        match tag {
            imre_ir::Alternative::Unbound => Self::Unbound,
            imre_ir::Alternative::Record(c) => Self::Record(c),
            imre_ir::Alternative::Function(f) => Self::Function(f),
            imre_ir::Alternative::Builtin(b) => Self::builtin(b),
        }
    }
}
