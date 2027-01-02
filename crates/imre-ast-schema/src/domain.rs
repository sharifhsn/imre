//! Closed value alternatives of the native syntax boundary. A tag
//! describes a field payload crossing the ABI, never a Python object.
use crate::{Field, Kind, Layout};

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Missing,
    None,
    Node,
    List,
    Text,
    Bytes,
    Bool,
    Integer,
    Wide,
    Float,
    Imaginary,
    Ellipsis,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Domain(u16);

impl Domain {
    pub const fn one(tag: Tag) -> Self {
        Self(1 << tag as u32)
    }
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn has(self, tag: Tag) -> bool {
        self.0 & Self::one(tag).0 != 0
    }
    pub const fn list_item() -> Self {
        Self::one(Tag::Node)
            .union(Self::one(Tag::None))
            .union(Self::one(Tag::Text))
    }
    pub fn tags(self) -> impl Iterator<Item = Tag> {
        use Tag::*;
        [
            None, Node, List, Text, Bytes, Bool, Integer, Wide, Float, Imaginary, Ellipsis,
        ]
        .into_iter()
        .filter(move |&t| self.has(t))
    }
}

impl Field {
    pub fn domain(self) -> Domain {
        use Tag::*;
        let single = Domain::one;
        let base = match self.layout {
            Layout::Nodes(_) | Layout::NullableNodes(_) | Layout::Texts => single(List),
            Layout::Node(_) => single(Node),
            Layout::Text => single(Text),
            Layout::Integer => single(Integer),
            Layout::Constant => [
                None, Ellipsis, Bool, Integer, Wide, Float, Imaginary, Text, Bytes,
            ]
            .into_iter()
            .fold(Domain::default(), |s, t| s.union(single(t))),
        };
        if self.optional {
            base.union(single(None))
        } else {
            base
        }
    }
}

impl Kind {
    /// Names can come from _fields or _attributes and need not come
    /// from this instance. A missing name raises instead of returning a
    /// value. Include only reachable field layouts of the receiver family.
    pub fn reflected(self) -> Domain {
        let mut domain = Domain::default();
        for kind in Kind::ALL.iter().copied().filter(|k| k.is_a(self)) {
            let schema = kind.schema();
            if schema.located {
                domain = domain.union(Domain::one(Tag::Integer));
            }
            for &field in schema.fields {
                domain = domain.union(field.domain());
            }
        }
        domain
    }
}
