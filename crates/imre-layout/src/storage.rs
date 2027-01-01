use imre_analysis::Kind;
use imre_ir::Class;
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
pub enum Layout {
    /// Static data such as a unique direct call target.
    Erased,
    None,
    Bool,
    Word,
    Integer,
    Float,
    Text,
    Argv,
    Unbound,
    Record(Class),
    Nullable(Class),
    Tuple(Vec<Ty>),
    List(Ty),
    Set(Ty),
    Dict(Ty, Ty),
    Range(Ty),
    Iterator {
        source: Ty,
        item: Ty,
    },
    Step(Ty),
    Variant(Vec<(Kind, Ty)>),
}

#[derive(Debug)]
pub struct Types {
    rows: Vec<Layout>,
    intern: HashMap<Layout, Ty>,
}

impl Default for Types {
    fn default() -> Self {
        let mut types = Self {
            rows: vec![],
            intern: HashMap::new(),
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
        ] {
            types.insert(layout);
        }
        types
    }
}

impl Types {
    pub fn get(&self, id: Ty) -> &Layout {
        &self.rows[id.index()]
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

    /// A concrete conversion must account for every possible source tag.
    /// Narrowing variants and word extraction require a checked projection.
    pub fn bridge(&self, src: Ty, dst: Ty) -> Option<Conversion> {
        use Conversion::*;
        if src == dst {
            return Some(Same);
        }
        match (self.get(src), self.get(dst)) {
            (Layout::Word, Layout::Integer) => Some(Widen),
            (Layout::Integer, Layout::Word) => Some(CheckedWord),
            (Layout::None, Layout::Nullable(_)) => Some(Null),
            (Layout::Record(c), Layout::Nullable(d)) if c == d => Some(Nullable),
            (Layout::Nullable(c), Layout::Record(d)) if c == d => Some(CheckedPresent),
            (Layout::Nullable(_), Layout::None) => Some(CheckedAbsent),
            (Layout::Variant(_), _) | (_, Layout::Variant(_)) => Some(Dispatch),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conversion {
    Same,
    Widen,
    CheckedWord,
    Null,
    Nullable,
    CheckedPresent,
    CheckedAbsent,
    Dispatch,
}
