//! CPython's public _ast data contract, independent of the parser,
//! code generator and runtime. Node kind discriminants index the same
//! table in compiler declarations and in the native arena.
#![forbid(unsafe_code)]
mod domain;
pub use domain::{Domain, Tag};

/// Layouts of CPython fields. The only polymorphic scalar is a literal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    Node(Kind),
    Nodes(Kind),
    NullableNodes(Kind),
    Text,
    Texts,
    Integer,
    Constant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Field {
    pub name: &'static str,
    pub layout: Layout,
    pub optional: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Schema {
    pub name: &'static str,
    pub parent: Kind,
    pub located: bool,
    pub fields: &'static [Field],
    pub field_names: &'static [&'static str],
}

macro_rules! kinds {
    ($($kind:ident, $name:literal, $base:ident, $located:literal,
      [$($field:literal => $layout:ident $(($item:expr))? $nullable:literal),*];)*) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        #[repr(u8)]
        pub enum Kind { $($kind,)* }

        impl Kind {
            pub const ALL: &'static [Self] = &[$(Kind::$kind,)*];
            pub fn named(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Kind::$kind),)*
                    _ => None,
                }
            }
            pub fn schema(self) -> &'static Schema {
                static SCHEMAS: &[Schema] = &[$(Schema {
                    name: $name,
                    parent: Kind::$base,
                    located: $located,
                    field_names: &[$($field,)*],
                    fields: &[$(Field {
                        name: $field,
                        layout: Layout::$layout $(($item))?,
                        optional: $nullable,
                    },)*],
                },)*];
                &SCHEMAS[self as usize]
            }
        }
    }
}
include!("generated.rs");

impl Kind {
    pub fn is_a(self, base: Kind) -> bool {
        self == base || base == Self::Ast || self.schema().parent == base
    }
    pub fn field_index(self, name: &str) -> Option<usize> {
        self.schema()
            .fields
            .iter()
            .position(|field| field.name == name)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Metadata {
    Fields,
    Attributes,
}

impl Metadata {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "_fields" | "__match_args__" => Some(Self::Fields),
            "_attributes" => Some(Self::Attributes),
            _ => None,
        }
    }

    pub fn names(self, kind: Kind) -> &'static [&'static str] {
        match self {
            Self::Fields => kind.schema().field_names,
            Self::Attributes if kind.schema().located => &LOCATION_NAMES,
            Self::Attributes => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Attribute {
    Field(usize),
    Location(usize),
    Metadata(Metadata),
}

impl Kind {
    /// A base-class annotation can use a direct arena slot only when every
    /// concrete parser result agrees on both slot and layout. Keep the base
    /// class's own _fields and reflection descriptors unchanged.
    pub fn field_projection(self, name: &str) -> Option<(usize, Field)> {
        let direct = |kind: Kind| {
            let i = kind.field_index(name)?;
            Some((i, kind.schema().fields[i]))
        };
        if self == Self::Ast || !self.schema().fields.is_empty() {
            return direct(self);
        }
        let mut children = Self::ALL
            .iter()
            .copied()
            .filter(|&k| k.schema().parent == self);
        let common = direct(children.next()?)?;
        children
            .all(|child| direct(child) == Some(common))
            .then_some(common)
    }

    /// Resolve declared fields first. TypeIgnore.lineno, for example, is
    /// the line of a comment and has no associated location column.
    pub fn attribute(self, name: &str) -> Option<Attribute> {
        if let Some(index) = self.field_index(name) {
            return Some(Attribute::Field(index));
        }
        if self.schema().located
            && let Some(index) = location_index(name)
        {
            return Some(Attribute::Location(index));
        }
        Metadata::named(name).map(Attribute::Metadata)
    }
}

pub fn location_index(name: &str) -> Option<usize> {
    LOCATION_NAMES.iter().position(|&n| n == name)
}

impl Attribute {
    /// Optional fields and the two end coordinates have a class default of
    /// None. Deleting the instance value exposes that default. It does not
    /// restore the ability to delete a second time.
    pub fn defaults_to_none(self, kind: Kind) -> bool {
        match self {
            Self::Field(index) => kind.schema().fields.get(index).is_some_and(|f| f.optional),
            Self::Location(index) => matches!(index, 2 | 3),
            Self::Metadata(_) => false,
        }
    }
}
