use imre_analysis::Kind;
use imre_ir::{Class, Func};
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ty(u32);

impl Ty {
    pub const ERASED: Self = Self(0);
    pub const NONE: Self = Self(1);
    pub const BOOL: Self = Self(2);
    pub const WORD: Self = Self(3);
    pub const INTEGER: Self = Self(4);
    pub const FLOAT: Self = Self(5);
    pub const TEXT: Self = Self(6);
    pub const ARGV: Self = Self(7);
    pub const UNBOUND: Self = Self(8);
    pub const BYTES: Self = Self(9);
    pub const EXCEPTION: Self = Self(10);
    pub const COMPLEX: Self = Self(11);
    pub const ERROR_TOKEN: Self = Self(12);

    pub fn span(self) -> bool {
        matches!(self, Self::TEXT | Self::BYTES)
    }
    pub fn span_receiver(method: imre_analysis::SpanMethod) -> Self {
        if method.binary {
            Self::BYTES
        } else {
            Self::TEXT
        }
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
    pub fn integer(self) -> bool {
        matches!(self, Self::BOOL | Self::WORD | Self::INTEGER)
    }
    pub fn numeric(self) -> bool {
        self.integer() || self == Self::FLOAT
    }
    pub fn small(self) -> bool {
        self == Self::BOOL || self == Self::WORD
    }
    pub fn empty(self) -> bool {
        matches!(self, Self::ERASED | Self::NONE | Self::UNBOUND)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Traversal {
    File(imre_analysis::Stream),
    Parts(imre_analysis::SpanMethod),
    Generator(Func),
    Sequence(Ty),
    Enumerate {
        input: Ty,
        counter: Ty,
    },
    Zip(Box<[Ty]>),
    Map {
        apply: Func,
        callback: Ty,
        strict: Option<bool>,
        inputs: Box<[Ty]>,
    },
}
impl Traversal {
    pub fn inputs(&self) -> &[Ty] {
        match self {
            Self::Sequence(t) | Self::Enumerate { input: t, .. } => std::slice::from_ref(t),
            Self::Parts(_) | Self::File(_) | Self::Generator(_) => &[],
            Self::Zip(inputs) | Self::Map { inputs, .. } => inputs,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Layout {
    /// Static data such as a unique direct call target.
    Erased,
    /// The identity is static. Only the payload crosses the ABI. A
    /// tagged union of distinct targets supplies any needed selector.
    Target(Kind, Ty),
    Cell(Ty),
    /// Stored once before any read or escape. Copy the payload by value.
    Frozen(Ty),
    /// An opaque pointer breaks cycles between recursive closures and
    /// their own bindings. Fields use the solved per-declaration slots.
    Environment(Func),
    /// Only a method backed by an environment needs both words.
    Bound {
        receiver: Ty,
        env: Ty,
    },
    None,
    Bool,
    Word,
    Integer,
    Float,
    Complex,
    Text,
    Bytes,
    Exception,
    /// Pointer to immutable nominal metadata, only for observed types.
    ErrorToken,
    Argv,
    Unbound,
    Record(Class),
    Handle(imre_ir::native::Handle),
    Nullable(Class),
    Tuple(Vec<Ty>),
    Slice(Vec<Ty>),
    List(Ty, Extent),
    Set(Ty),
    Dict(Ty, Ty, Order),
    DictView {
        table: Ty,
        projection: imre_analysis::ProjectionKind,
        item: Ty,
        identity: bool,
    },
    Range(Ty),
    Iterator {
        class: Option<imre_analysis::ClassShape>,
        source: Traversal,
        item: Ty,
    },
    /// Readiness selects the active payload. Loop consumers discard
    /// completion, so ordinary iteration retains a flag and one item.
    Step {
        item: Ty,
        completion: Ty,
    },
    Variant(Vec<(Kind, Ty)>),
}

impl Layout {
    /// An exact logical kind when no discriminant or external metadata
    /// is needed. The integer representation is deliberately invisible.
    pub fn exact_kind(&self) -> Option<Kind> {
        Some(match self {
            Self::None => Kind::None,
            Self::Unbound => Kind::Unbound,
            Self::Bool => Kind::Bool,
            Self::Word | Self::Integer => Kind::Int,
            Self::Float => Kind::Float,
            Self::Complex => Kind::Complex,
            Self::Text => Kind::Str,
            Self::Bytes => Kind::Bytes,
            Self::Exception => Kind::Exception,
            Self::Argv => Kind::Argv,
            Self::Target(k, _) => *k,
            Self::Slice(_) => Kind::Slice,
            Self::Tuple(parts) => Kind::Tuple(parts.len().try_into().ok()?),
            Self::List(..) => Kind::List,
            Self::Set(_) => Kind::Set,
            Self::Dict(..) => Kind::Dict,
            Self::DictView { projection, .. } => Kind::DictView(*projection),
            Self::Range(_) => Kind::Range,
            Self::Record(class) => Kind::Record(*class),
            Self::Handle(h) => Kind::Handle(*h),
            Self::Iterator { .. } => Kind::Iterator,
            _ => return None,
        })
    }
}

#[derive(Debug)]
pub struct Types {
    rows: Vec<Layout>,
    intern: HashMap<Layout, Ty>,
    pub(crate) direct_env: HashMap<Func, Ty>,
    pub(crate) syntax: HashMap<Class, imre_ir::syntax::Kind>,
    pub(crate) syntax_items: Option<Ty>,
    pub(crate) properties: HashMap<imre_analysis::Property, crate::PropertyShape>,
}

impl Default for Types {
    fn default() -> Self {
        let mut types = Self {
            rows: vec![],
            intern: HashMap::new(),
            direct_env: HashMap::new(),
            syntax: HashMap::new(),
            syntax_items: None,
            properties: HashMap::new(),
        };
        for layout in [
            Layout::Erased,
            Layout::None,
            Layout::Bool,
            Layout::Word,
            Layout::Integer,
            Layout::Float,
            Layout::Text,
            Layout::Argv,
            Layout::Unbound,
            Layout::Bytes,
            Layout::Exception,
            Layout::Complex,
            Layout::ErrorToken,
        ] {
            types.insert(layout);
        }
        types
    }
}

impl Types {
    pub fn syntax_items(&self) -> Option<Ty> {
        self.syntax_items
    }
    pub fn get(&self, id: Ty) -> &Layout {
        &self.rows[id.index()]
    }
    /// Only total orders whose comparisons cannot call Python, raise,
    /// or mutate the input qualify for in-place native sorting. A bottom
    /// slot is the element layout of a list that stays empty.
    pub(crate) fn sortable(&self, list: Ty) -> bool {
        fn total(types: &Types, item: Ty) -> bool {
            match types.get(item) {
                Layout::Bool | Layout::Word | Layout::Integer | Layout::Text | Layout::Bytes => {
                    true
                }
                Layout::Tuple(parts) => parts.iter().all(|&ty| total(types, ty)),
                Layout::List(..) => types.sortable(item),
                _ => false,
            }
        }
        matches!(self.get(list),Layout::List(item,_) if *item==Ty::ERASED || total(self,*item))
    }
    pub fn payload(&self, ty: Ty) -> Ty {
        match self.get(ty) {
            Layout::Target(_, payload) => *payload,
            _ => ty,
        }
    }
    pub fn receiver(&self, ty: Ty) -> Ty {
        if let Layout::Target(Kind::BoundClass(_, owner), _) = self.get(ty) {
            return self
                .lookup(&Layout::Target(Kind::Class(*owner), Ty::ERASED))
                .expect("owner interned with class method");
        }
        let payload = self.payload(ty);
        match self.get(payload) {
            Layout::Bound { receiver, .. } => *receiver,
            _ => payload,
        }
    }
    pub fn lookup(&self, key: &Layout) -> Option<Ty> {
        self.intern.get(key).copied()
    }
    pub fn rows(&self) -> impl Iterator<Item = (Ty, &Layout)> {
        self.rows
            .iter()
            .enumerate()
            .map(|(i, row)| (Ty(i as u32), row))
    }
    pub(crate) fn insert(&mut self, layout: Layout) -> Ty {
        if let Some(&id) = self.intern.get(&layout) {
            return id;
        }
        let id = Ty(self
            .rows
            .len()
            .try_into()
            .expect("too many representations"));
        self.rows.push(layout.clone());
        self.intern.insert(layout, id);
        id
    }

    /// If both a native family and a more specific class occur at a
    /// join, an exact tag wins over any optional widening or narrowing.
    pub fn injection(&self, src: Ty, arms: &[(Kind, Ty)]) -> Option<usize> {
        if let Some(i) = arms.iter().position(|&(_, t)| t == src) {
            return Some(i);
        }
        // A checked downcast may overlap a lossless upcast. Do not let
        // that turn an otherwise total injection into a rejected edge.
        if let Some(i) = arms
            .iter()
            .position(|&(_, t)| self.bridge(src, t) == Some(Conversion::Same))
        {
            return Some(i);
        }
        let mut choices = arms
            .iter()
            .enumerate()
            .filter(|(_, (_, ty))| self.bridge(src, *ty).is_some());
        let (index, _) = choices.next()?;
        choices.next().is_none().then_some(index)
    }

    /// A concrete conversion must account for every possible source tag.
    /// Narrowing variants and word extraction require a checked projection.
    pub fn bridge(&self, src: Ty, dst: Ty) -> Option<Conversion> {
        use Conversion::*;
        use imre_ir::native::Handle::{Family, Node};
        if src == dst {
            return Some(Same);
        }
        match (self.get(src), self.get(dst)) {
            (Layout::Handle(Node(a) | Family(a)), Layout::Handle(Family(b)))
                if self.syntax.get(a)?.is_a(*self.syntax.get(b)?) =>
            {
                Some(Same)
            }
            (Layout::Handle(Family(a)), Layout::Handle(Node(b) | Family(b)))
                if self.syntax.get(b)?.is_a(*self.syntax.get(a)?) =>
            {
                Some(CheckedSyntax(*self.syntax.get(b)? as u8))
            }
            (Layout::Word, Layout::Integer) => Some(Widen),
            (Layout::Integer, Layout::Word) => Some(CheckedWord),
            (Layout::None, Layout::Nullable(_)) => Some(Null),
            (Layout::Record(c), Layout::Nullable(d)) if c == d => Some(Nullable),
            (Layout::Nullable(c), Layout::Record(d)) if c == d => Some(CheckedPresent),
            (Layout::Nullable(_), Layout::None) => Some(CheckedAbsent),
            // A guarded projection may drop impossible alternatives but
            // must retain at least one valid mapping. A single logical
            // target has exactly one injection into a wider union.
            (Layout::Variant(arms), _) => arms
                .iter()
                .any(|&(_, part)| self.bridge(part, dst).is_some())
                .then_some(Dispatch),
            (Layout::Nullable(c), Layout::Variant(_)) => {
                let record = self.lookup(&Layout::Record(*c))?;
                (self.bridge(Ty::NONE, dst).is_some() || self.bridge(record, dst).is_some())
                    .then_some(Dispatch)
            }
            (_, Layout::Variant(arms)) => self.injection(src, arms).map(|_| Dispatch),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conversion {
    Same,
    Widen,
    CheckedWord,
    CheckedSyntax(u8),
    Null,
    Nullable,
    CheckedPresent,
    CheckedAbsent,
    Dispatch,
}

/// A probe is an equality query, never an assignment into the table.
/// Lossy key conversion would alias unrelated values or raise on a miss.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Direct,
    Promote,
    Boolean,
    Word,
    IntegralFloat,
    Miss,
}
impl Ty {
    pub fn probe(self, needle: Self) -> Option<Probe> {
        use Probe::*;
        let scalar = |t: Ty| t.numeric() || t.span() || t == Ty::NONE;
        match (self, needle) {
            (table, key) if table == key => Some(Direct),
            (Self::BOOL, key) if key.numeric() => Some(Boolean),
            (Self::WORD, Self::INTEGER) => Some(Word),
            (table, Self::FLOAT) if table.integer() => Some(IntegralFloat),
            (table, key) if table.integer() && key.integer() => Some(Promote),
            (table, key)
                if scalar(key)
                    && (table == Self::ERASED
                        || table.span()
                        || (table.integer() && !key.numeric())) =>
            {
                Some(Miss)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Order {
    Unobserved,
    Insertion,
}
/// Occupancy is part of the storage plan. The implicit zero bucket has
/// no address and is only legal for a set, never a dictionary value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Occupancy {
    Flag,
    ZeroWithSideBit,
    Index,
}

impl Layout {
    pub fn iterator_checks_size(&self) -> bool {
        matches!(self, Self::Dict(..) | Self::DictView { .. } | Self::Set(_))
    }
    pub fn table(&self) -> Option<(Ty, Option<Ty>, Occupancy)> {
        Some(match *self {
            Self::Set(Ty::WORD) => (Ty::WORD, None, Occupancy::ZeroWithSideBit),
            Self::Set(key) => (key, None, Occupancy::Flag),
            Self::Dict(key, value, Order::Unobserved) => (key, Some(value), Occupancy::Flag),
            Self::Dict(key, value, Order::Insertion) => (key, Some(value), Occupancy::Index),
            _ => return None,
        })
    }
}

/// A fixed payload shares its owner's identity. It has no spare capacity,
/// data pointer or mutable count. The choice holds for a whole alias group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Extent {
    Resizable,
    /// Logical word reads, proven compact elements across all writes.
    Narrow(WordStorage),
    Inline(u32),
}

/// Integer payloads of sufficiently large or runtime-built lists. No
/// arithmetic is done in these narrow types. The load promotes to a
/// signed machine word and the proof covers every value ever stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WordStorage {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
}

impl Extent {
    pub fn word_storage(self) -> Option<WordStorage> {
        match self {
            Self::Narrow(width) => Some(width),
            _ => None,
        }
    }
}

impl WordStorage {
    pub(super) fn bytes(self) -> usize {
        use WordStorage::*;
        match self {
            U8 | I8 => 1,
            U16 | I16 => 2,
            U32 | I32 => 4,
        }
    }

    pub(super) fn permits(self, a: &imre_analysis::Analysis, s: imre_analysis::Site) -> bool {
        use imre_analysis::{Kind, Place};
        let Some(values) = a.memory.get(&Place::Element(s)) else {
            return false;
        };
        if values.kind() != Some(Kind::Int) || !a.exposure.get(&s).is_some_and(|x| !x.unknown) {
            return false;
        }
        let (Some(lo), Some(hi)) = (values.interval.min, values.interval.max) else {
            return false;
        };
        let bits = self.bytes() * 8;
        let signed = matches!(self, Self::I8 | Self::I16 | Self::I32);
        let span = 1_i64 << (bits - usize::from(signed));
        lo >= if signed { -span } else { 0 } && hi < span
    }

    pub(super) fn select(
        p: &imre_ir::Program,
        a: &imre_analysis::Analysis,
        sites: &[imre_analysis::Site],
    ) -> Option<Self> {
        use WordStorage::*;
        use imre_analysis::Place;
        // Small literals already fit in the local buffer. Reserve distinct
        // payload ABIs for bulk construction, or an observed large extent.
        if !sites.iter().any(|&s| {
            matches!(
                p.function(s.function).body.op(s.value),
                imre_ir::Op::ListBuilder
            ) || a
                .memory
                .get(&Place::Length(s))
                .and_then(|v| v.interval.max)
                .is_some_and(|n| (64..i64::MAX).contains(&n))
        }) {
            return None;
        }
        [U8, I8, U16, I16, U32, I32]
            .into_iter()
            .find(|w| sites.iter().all(|&s| w.permits(a, s)))
    }
}
