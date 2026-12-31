//! Python's syntax tree interface. Each parsed file owns a single arena.
//! Edges are 1-based row IDs. Zero denotes an absent child or empty list.
//! Traversal needs neither the parser's recursive tree nor a Python heap.
use ruff_text_size::TextRange;
use std::num::NonZeroU32;

mod attributes;
pub use attributes::{Attribute, Metadata, location_index};
mod lower;
mod operations;
pub use lower::{Mode, Options, ParseError, parse};
pub use operations::{AstOp, AstType};

/// Layouts of CPython fields. The only polymorphic scalar is a literal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    Node(Kind),
    Nodes(Kind),
    Text,
    Texts,
    Integer,
    Constant,
}

#[derive(Clone, Copy, Debug)]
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

/// IDs are meaningful only within the arena that issued them.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub struct NodeId(NonZeroU32);

impl NodeId {
    pub fn get(self) -> u32 {
        self.0.get()
    }
    fn index(self) -> usize {
        self.get() as usize - 1
    }
}

#[derive(Debug)]
pub enum Literal {
    None,
    Ellipsis,
    Boolean(bool),
    Integer(u64),
    BigInteger(Box<num_bigint::BigInt>),
    Float(f64),
    Imaginary(f64),
    Text(Box<str>),
    Bytes(Box<[u8]>),
}

// Most nodes have at most three fields. Large records store a slice of
// the same overflow pool used for variable-length child lists.
#[derive(Clone, Copy)]
struct Row {
    words: [u32; 3],
    kind: Kind,
}

const _: () = {
    assert!(size_of::<Row>() == 16);
    assert!(size_of::<Option<NodeId>>() == 4);
    assert!(size_of::<TextRange>() == 8);
};

/// Source ranges are a cold parallel column, not part of each row.
pub struct Arena {
    root: NodeId,
    rows: Vec<Row>,
    ranges: Vec<TextRange>,
    extra: Vec<u32>,
    strings: String,
    ends: Vec<u32>,
    literals: Vec<Literal>,
    lines: Vec<u32>,
}

#[derive(Clone, Copy)]
pub struct Node<'a> {
    arena: &'a Arena,
    id: NodeId,
}

#[derive(Clone, Copy)]
pub struct Sequence<'a> {
    arena: &'a Arena,
    words: &'a [u32],
    strings: bool,
}

#[derive(Clone, Copy)]
pub enum Value<'a> {
    None,
    Integer(i64),
    Names(Kind, Metadata),
    Literal(&'a Literal),
    Text(&'a str),
    Node(Node<'a>),
    List(Sequence<'a>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

impl Arena {
    fn empty(source: &str) -> Self {
        let mut lines = vec![0];
        for (i, &b) in source.as_bytes().iter().enumerate() {
            if b == b'\n' || (b == b'\r' && source.as_bytes().get(i + 1) != Some(&b'\n')) {
                lines.push((i + 1) as u32);
            }
        }
        Self {
            root: NodeId(NonZeroU32::MIN),
            rows: Vec::new(),
            ranges: Vec::new(),
            extra: Vec::new(),
            strings: String::new(),
            ends: vec![0],
            literals: Vec::new(),
            lines,
        }
    }

    pub fn root(&self) -> Node<'_> {
        Node {
            arena: self,
            id: self.root,
        }
    }
    pub fn node_count(&self) -> usize {
        self.rows.len()
    }

    /// Validate external IDs at the boundary. Internal edges were checked
    /// when their parent was built, and point only at earlier rows.
    pub fn view(&self, id: u32) -> Option<Node<'_>> {
        let id = NodeId(NonZeroU32::new(id)?);
        self.rows.get(id.index()).map(|_| Node { arena: self, id })
    }

    fn position(&self, offset: u32) -> Position {
        let line = self.lines.partition_point(|start| *start <= offset);
        Position {
            line: line as u32,
            column: offset - self.lines[line - 1],
        }
    }

    fn string(&self, id: u32) -> &str {
        let n = id as usize;
        &self.strings[self.ends[n - 1] as usize..self.ends[n] as usize]
    }

    fn sequence(&self, id: u32, strings: bool) -> Sequence<'_> {
        let words = if id == 0 {
            &[][..]
        } else {
            let i = id as usize;
            &self.extra[i..i + self.extra[i - 1] as usize]
        };
        Sequence {
            arena: self,
            words,
            strings,
        }
    }

    fn word(&self, row: &Row, index: usize) -> u32 {
        if row.kind.schema().fields.len() <= row.words.len() {
            row.words[index]
        } else {
            self.extra[row.words[0] as usize + index]
        }
    }

    /// Clear an optional text field in place. Sibling handles share the
    /// mutation. An absent string and an empty string have distinct IDs.
    pub fn clear_text(&mut self, id: NodeId, name: &str) -> bool {
        let Some(row) = self.rows.get_mut(id.index()) else {
            return false;
        };
        let Some(Attribute::Field(index)) = row.kind.attribute(name) else {
            return false;
        };
        let fields = row.kind.schema().fields;
        if !fields[index].optional || fields[index].layout != Layout::Text {
            return false;
        }
        if fields.len() <= row.words.len() {
            row.words[index] = 0;
        } else {
            self.extra[row.words[0] as usize + index] = 0;
        }
        true
    }
}

impl<'a> Node<'a> {
    pub fn id(self) -> NodeId {
        self.id
    }
    pub fn kind(self) -> Kind {
        self.arena.rows[self.id.index()].kind
    }
    pub fn range(self) -> Option<TextRange> {
        self.kind()
            .schema()
            .located
            .then(|| self.arena.ranges[self.id.index()])
    }
    pub fn locations(self) -> Option<(Position, Position)> {
        let range = self.range()?;
        Some((
            self.arena.position(range.start().to_u32()),
            self.arena.position(range.end().to_u32()),
        ))
    }
    pub fn field(self, name: &str) -> Option<Value<'a>> {
        self.at(self.kind().field_index(name)?)
    }
    pub fn at(self, index: usize) -> Option<Value<'a>> {
        let row = &self.arena.rows[self.id.index()];
        let layout = row.kind.schema().fields.get(index)?.layout;
        let word = self.arena.word(row, index);
        Some(match layout {
            Layout::Node(_) => self.arena.view(word).map_or(Value::None, Value::Node),
            Layout::Nodes(_) | Layout::Texts => {
                Value::List(self.arena.sequence(word, layout == Layout::Texts))
            }
            Layout::Integer => Value::Integer(i64::from(word as i32)),
            Layout::Constant => Value::Literal(self.arena.literals.get(word as usize)?),
            Layout::Text if word == 0 => Value::None,
            Layout::Text => Value::Text(self.arena.string(word)),
        })
    }
    pub fn fields(self) -> impl ExactSizeIterator<Item = (&'static str, Value<'a>)> {
        self.kind()
            .schema()
            .fields
            .iter()
            .enumerate()
            .map(move |(i, f)| (f.name, self.at(i).expect("schema index")))
    }
}

impl<'a> Sequence<'a> {
    pub fn len(self) -> usize {
        self.words.len()
    }
    pub fn is_empty(self) -> bool {
        self.words.is_empty()
    }
    pub fn get(self, index: usize) -> Option<Value<'a>> {
        let &word = self.words.get(index)?;
        Some(if self.strings {
            Value::Text(self.arena.string(word))
        } else {
            self.arena.view(word).map_or(Value::None, Value::Node)
        })
    }
    pub fn values(self) -> impl ExactSizeIterator<Item = Value<'a>> {
        (0..self.words.len()).map(move |i| self.get(i).expect("list index"))
    }
}

#[cfg(test)]
mod tests;
