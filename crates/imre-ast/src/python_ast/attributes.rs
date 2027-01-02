//! One class schema serves both fixed selectors and reflected names.
//! Integer source-span attributes can coexist with a field of the same
//! name on another node class. Rows never store redundant location data.

use super::{Attribute, Node, Value};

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
