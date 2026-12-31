//! Parsed rows and source spans never move or change. Allocate one sparse
//! table on the first successful edit, including deletion of a present None.
//! Original values remain available to snapshots taken before an edit.

use super::{Arena, Attribute, Kind, Layout, Literal, NodeId, Value};
use std::collections::HashMap;

/// Only scalar writes and deletion currently have native assignment rules.
#[derive(Debug)]
pub enum Edit {
    Delete,
    None,
    Text(Box<str>),
    Integer(i64),
    BigInteger(Box<num_bigint::BigInt>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditError {
    Missing,
    Incompatible,
    Capacity,
}

#[derive(Default)]
pub(super) struct Changes(HashMap<(NodeId, Attribute), Entry>);

enum Entry {
    Deleted,
    Absent,
    Text(Box<str>),
    Integer(i64),
    Large(Literal),
}

impl Attribute {
    /// Optional fields and the two end coordinates have a class default of
    /// None. Deleting the instance value exposes that default. It does not
    /// restore the ability to delete a second time.
    fn defaults_to_none(self, kind: Kind) -> bool {
        match self {
            Self::Field(index) => kind.schema().fields[index].optional,
            Self::Location(index) => index >= 2,
            Self::Metadata(_) => false,
        }
    }
}

impl Entry {
    fn value(&self, key: Attribute, kind: Kind) -> Option<Value<'_>> {
        match self {
            Self::Deleted if !key.defaults_to_none(kind) => None,
            Self::Deleted | Self::Absent => Some(Value::None),
            Self::Text(text) => Some(Value::Text(text)),
            Self::Integer(n) => Some(Value::Integer(*n)),
            Self::Large(literal) => Some(Value::Literal(literal)),
        }
    }
}

impl Changes {
    pub(super) fn get(&self, id: NodeId, key: Attribute, kind: Kind) -> Option<Option<Value<'_>>> {
        self.0.get(&(id, key)).map(|entry| entry.value(key, kind))
    }
}

impl Arena {
    /// Apply a single edit after validating the selector against the runtime
    /// kind. Store stable IDs exclusively. A failed edit leaves no partial row.
    pub fn edit(&mut self, id: NodeId, name: &str, edit: Edit) -> Result<(), EditError> {
        let kind = self.rows.get(id.index()).ok_or(EditError::Missing)?.kind;
        let key = kind.attribute(name).ok_or(EditError::Missing)?;
        let layout = match key {
            Attribute::Field(index) => kind.schema().fields[index].layout,
            Attribute::Location(_) => Layout::Integer,
            Attribute::Metadata(_) => return Err(EditError::Missing),
        };
        let entry = match edit {
            Edit::Delete => {
                if matches!(
                    self.changes.as_ref().and_then(|c| c.0.get(&(id, key))),
                    Some(Entry::Deleted)
                ) {
                    return Err(EditError::Missing);
                }
                Entry::Deleted
            }
            Edit::None if key.defaults_to_none(kind) => Entry::Absent,
            Edit::Text(text) if layout == Layout::Text => Entry::Text(text),
            Edit::Integer(n) if layout == Layout::Integer => Entry::Integer(n),
            Edit::BigInteger(n) if layout == Layout::Integer => {
                Entry::Large(Literal::BigInteger(n))
            }
            _ => return Err(EditError::Incompatible),
        };
        let changes = self.changes.get_or_insert_with(Default::default);
        if let Some(old) = changes.0.get_mut(&(id, key)) {
            *old = entry;
        } else {
            changes.0.try_reserve(1).map_err(|_| EditError::Capacity)?;
            changes.0.insert((id, key), entry);
        }
        Ok(())
    }
}
