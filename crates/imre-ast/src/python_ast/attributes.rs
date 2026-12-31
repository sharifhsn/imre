//! One class schema serves both fixed selectors and reflected names.
//! Integer source-span attributes can coexist with a field of the same
//! name on another node class. Rows never store redundant location data.

use super::{Field, Kind, LOCATION_NAMES, Node, Value};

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

impl<'a> Node<'a> {
    /// A selector belongs to its schema. Resolve by name on the receiver's
    /// actual kind at polymorphic sites, including static base-class reads.
    pub fn attribute(self, name: &str) -> Option<Value<'a>> {
        self.lookup(name).map(|(_, value)| value)
    }

    pub fn lookup(self, name: &str) -> Option<(Attribute, Value<'a>)> {
        let selector = self.kind().attribute(name)?;
        Some((selector, self.select(selector)?))
    }

    pub(super) fn select(self, selector: Attribute) -> Option<Value<'a>> {
        if let Some(changes) = &self.arena.changes
            && let Some(replacement) = changes.get(self.id, selector, self.kind())
        {
            return replacement;
        }
        let value = match selector {
            Attribute::Field(index) => self.parsed_at(index)?,
            Attribute::Location(index) => {
                let (start, end) = self.locations()?;
                let value = [start.line, start.column, end.line, end.column][index];
                Value::Integer(i64::from(value))
            }
            Attribute::Metadata(key) => Value::Names(self.kind(), key),
        };
        Some(value)
    }
}
