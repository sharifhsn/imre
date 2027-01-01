//! Immutable JSON documents for literal-key reads. A view owns its document,
//! so nested values survive the source array; typed scalar results own only
//! their native string or integer. No Python object graph or mutable alias is exposed.
use crate::Word;

use crate::StrOwner;
mod arrays;
mod constants;
mod deep;
mod deep_values;
pub(in crate::objects) mod document;
mod keys;
mod strings;
mod update;
mod values;
mod writer;

pub(in crate::objects) use values::key_order;

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;

use serde::Deserializer;
use serde::de::{Error as _, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use smallvec::SmallVec;

use super::{Key, check_depth};
use crate::objects::words::Words;
use crate::objects::{Object, Storage, object};
use crate::{Error, Int, Kind, StorageCell, Str, finish};
use keys::{KeyMemo, ObjectFields};

#[derive(Clone)]
pub(super) enum Node {
    Null,
    Bool(bool),
    Integer(Int),
    Float(f64),
    /// JSON shares one NaN (None). TOML creates a fresh NaN for each token.
    /// Keep its identity across slices and concatenation for container equality.
    Nan(Option<crate::shared::Shared<f64>>),
    String(strings::JsonString),
    Datetime(Str),
    Array(Vec<usize>),
    Deferred(Rc<arrays::Deferred>),
    Object(ObjectFields),
}

fn copy_entries<T, U>(
    items: &[T],
    mut copy: impl FnMut(&T) -> Result<U, Error>,
) -> Result<Vec<U>, Error> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(items.len())
        .map_err(|_| Error::allocation())?;
    for item in items {
        result.push(copy(item)?);
    }
    Ok(result)
}

fn copy_text(text: &Str) -> Result<Str, Error> {
    Str::try_new(text.as_str()).map_err(|_| Error::allocation())
}

fn append_copy(nodes: &mut Vec<Node>, node: Node) -> Result<usize, Error> {
    nodes.try_reserve(1).map_err(|_| Error::allocation())?;
    let index = nodes.len();
    nodes.push(node);
    Ok(index)
}

impl Node {
    fn string(owner: StrOwner) -> Self {
        Self::String(strings::JsonString::Plain(owner))
    }

    fn truth(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Datetime(_) | Self::Nan(_) => true,
            Self::Bool(value) => *value,
            Self::Array(items) => !items.is_empty(),
            Self::Deferred(array) => array.truth(),
            Self::Integer(value) => value.as_small() != Some(0),
            Self::Float(value) => *value != 0.0,
            Self::String(value) => !value.is_empty(),
            Self::Object(fields) => !fields.is_empty(),
        }
    }

    fn parsed_kind(&self) -> imre_ast::document::ParsedKind {
        use imre_ast::document::ParsedKind as Kind;
        match self {
            Self::Null => Kind::Null,
            // TOML stores the normalized Python ISO representation.
            Self::Datetime(v) if v.contains(' ') => Kind::DateTime,
            Self::Datetime(v) if v.contains(':') => Kind::Time,
            Self::Datetime(_) => Kind::Date,
            Self::Bool(_) => Kind::Bool,
            Self::Integer(_) => Kind::Int,
            Self::Float(_) | Self::Nan(_) => Kind::Float,
            Self::String(_) => Kind::Str,
            Self::Array(_) | Self::Deferred(_) => Kind::List,
            Self::Object(_) => Kind::Dict,
        }
    }

    pub(super) fn kind(&self) -> &'static str {
        self.parsed_kind().name()
    }

    pub(super) fn lookup(&self, key: &str) -> Option<usize> {
        let Self::Object(fields) = self else {
            return None;
        };
        fields
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, index)| *index)
    }

    fn field(&self, key: &str) -> Result<usize, Error> {
        match self {
            Self::Object(_) => self
                .lookup(key)
                .ok_or_else(|| Error::string_key(Str::new(key))),
            Self::Array(_) | Self::Deferred(_) => Err(Error::new(
                Kind::TypeError,
                "list indices must be integers or slices, not str",
            )),
            Self::String(_) => Err(Error::new(
                Kind::TypeError,
                "string indices must be integers, not 'str'",
            )),
            _ => Err(Error::new(
                Kind::TypeError,
                format!("'{}' object is not subscriptable", self.kind()),
            )),
        }
    }
}

#[derive(Clone)]
pub(super) enum Nodes {
    Document(Rc<Vec<Node>>),
    /// Nodes copied from a mutable document share a fallibly allocated owner.
    Snapshot(crate::shared::Shared<Vec<Node>>),
    /// The iterative parser emits every subtree contiguously in postorder.
    Deep(Rc<Vec<Node>>),
    /// Keep aliases of a mutable root array without enlarging every scalar view.
    Root(Rc<Vec<Node>>, crate::ObjectOwner),
    DeepRoot(Rc<Vec<Node>>, crate::ObjectOwner),
    /// Computed scalars and missing defaults do not need a second allocation.
    Single(Node),
}

impl std::ops::Deref for Nodes {
    type Target = [Node];
    fn deref(&self) -> &[Node] {
        match self {
            Self::Document(nodes)
            | Self::Deep(nodes)
            | Self::Root(nodes, _)
            | Self::DeepRoot(nodes, _) => nodes,
            Self::Snapshot(nodes) => nodes,
            Self::Single(node) => std::slice::from_ref(node),
        }
    }
}

impl Nodes {
    pub(super) fn root_items(&self) -> Option<&crate::ObjectOwner> {
        match self {
            Self::Root(_, items) | Self::DeepRoot(_, items) => Some(items),
            _ => None,
        }
    }

    fn child(&self) -> Self {
        match self {
            Self::Root(nodes, _) => Self::Document(Rc::clone(nodes)),
            Self::DeepRoot(nodes, _) => Self::Deep(Rc::clone(nodes)),
            _ => self.clone(),
        }
    }

    fn deep(&self) -> bool {
        matches!(self, Self::Deep(_) | Self::DeepRoot(..))
    }

    fn copied(nodes: Vec<Node>, deep: bool) -> Self {
        if deep {
            Self::Deep(Rc::new(nodes))
        } else {
            Self::Document(Rc::new(nodes))
        }
    }
}

pub(in crate::objects) struct View {
    pub(super) nodes: Nodes,
    pub(super) index: usize,
}

impl View {
    /// Top-level str() differs from repr() for these scalars.
    pub(in crate::objects) fn display_text(&self) -> Option<&str> {
        match &self.nodes[self.index] {
            Node::String(s) => Some(s.as_str()),
            Node::Datetime(t) => Some(t.as_str()),
            _ => None,
        }
    }

    fn single(node: Node) -> Self {
        Self {
            nodes: Nodes::Single(node),
            index: 0,
        }
    }

    fn handle(nodes: &Nodes, index: usize) -> *const Object {
        Self {
            nodes: nodes.child(),
            index,
        }
        .into_handle()
    }

    fn try_handle(storage: Storage) -> Result<*const Object, Error> {
        crate::ObjectOwner::try_new(Object(StorageCell::new(storage)))
            .map(crate::ObjectOwner::into_raw)
            .map_err(|_| Error::allocation())
    }

    fn into_handle(self) -> *const Object {
        crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
            Storage::Json(self),
        ))))
    }

    fn try_resolved(&self, index: usize) -> Result<(&Self, usize), Error> {
        match &self.nodes[index] {
            Node::Deferred(array) => {
                let view = array.try_view()?;
                Ok((view, view.index))
            }
            _ => Ok((self, index)),
        }
    }

    /// Snapshot the current elements when an array projected to a native list
    /// is used as an immutable value again. Its aliases may have mutated it.
    fn snapshot_root(&self) -> Result<Option<Self>, Error> {
        if self.nodes.root_items().is_none() {
            return Ok(None);
        }
        let mut nodes = Vec::new();
        let index = self.copy_to(self.index, &mut nodes)?;
        Ok(Some(Self {
            nodes: Nodes::copied(nodes, self.nodes.deep()),
            index,
        }))
    }

    fn get_receiver(&self) -> Result<&Node, Error> {
        let node = &self.nodes[self.index];
        if matches!(node, Node::Object(_)) {
            Ok(node)
        } else {
            Err(Error::new(
                Kind::AttributeError,
                format!("'{}' object has no attribute 'get'", node.kind()),
            ))
        }
    }

    fn get_index(&self, key: &str) -> Result<Option<usize>, Error> {
        Ok(self.get_receiver()?.lookup(key))
    }

    /// Preserve nested array elements and object lookups when concatenating
    /// values borrowed from two independently owned documents.
    fn copy_to(&self, index: usize, destination: &mut Vec<Node>) -> Result<usize, Error> {
        if self.nodes.deep() && !(index == self.index && self.nodes.root_items().is_some()) {
            return deep_values::copy(self, index, destination);
        }
        let node = match (&self.nodes[index], self.nodes.root_items()) {
            (Node::Array(_), Some(items)) if index == self.index => {
                // SAFETY: the list roots all immutable JSON views while their children are copied.
                Node::Array(unsafe {
                    items.0.with(|storage| {
                        copy_entries(&storage.sequence_storage().values, |&word| {
                            with_view(word as *const Object, |child| {
                                child.copy_to(child.index, destination)
                            })
                        })
                    })
                }?)
            }
            (Node::Array(items), _) => {
                Node::Array(copy_entries(items, |&i| self.copy_to(i, destination))?)
            }
            (Node::Object(fields), _) => {
                Node::Object(fields.with_entries(copy_entries(fields, |(key, index)| {
                    Ok((copy_text(key)?, self.copy_to(*index, destination)?))
                })?))
            }
            (Node::Datetime(text), _) => Node::Datetime(copy_text(text)?),
            (scalar, _) => scalar.clone(),
        };
        append_copy(destination, node)
    }

    fn add(&self, other: &Self) -> Result<Self, Error> {
        if let Some(root) = self.snapshot_root()? {
            return root.add(other);
        }
        if let Some(root) = other.snapshot_root()? {
            return self.add(&root);
        }
        if let Node::Deferred(array) = &self.nodes[self.index] {
            return array.try_view()?.add(other);
        }
        if let Node::Deferred(array) = &other.nodes[other.index] {
            return self.add(array.try_view()?);
        }
        let left = &self.nodes[self.index];
        let right = &other.nodes[other.index];
        let integer = |node: &Node| match node {
            Node::Bool(v) => Int::small(i64::from(*v)),
            Node::Integer(v) => Some(v.clone()),
            _ => None,
        };
        let float = |node: &Node| match node {
            Node::Float(v) => Some(Ok(*v)),
            Node::Nan(v) => Some(Ok(v.as_deref().copied().unwrap_or(f64::NAN))),
            _ => integer(node).map(|v| crate::floats::int_to_float(&v)),
        };
        let node = if let (Some(a), Some(b)) = (integer(left), integer(right)) {
            // SAFETY: both owned integer handles are live. Addition returns an owned integer.
            Node::Integer(Int(unsafe { crate::imre_int_binary(a.0, b.0, 0) }))
        } else if let (Some(a), Some(b)) = (float(left), float(right)) {
            Node::Float(a? + b?)
        } else if let (Node::String(a), Node::String(b)) = (left, right) {
            let mut s = a.as_ref().clone();
            s.push_str(b);
            Node::string(StrOwner::new(s))
        } else if let (Node::Array(a), Node::Array(b)) = (left, right) {
            let mut nodes = Vec::new();
            let len = a.len().checked_add(b.len()).ok_or_else(Error::allocation)?;
            let mut items = Vec::new();
            items
                .try_reserve_exact(len)
                .map_err(|_| Error::allocation())?;
            for &index in a {
                items.push(self.copy_to(index, &mut nodes)?);
            }
            for &index in b {
                items.push(other.copy_to(index, &mut nodes)?);
            }
            let index = append_copy(&mut nodes, Node::Array(items))?;
            return Ok(Self {
                nodes: Nodes::copied(nodes, self.nodes.deep() || other.nodes.deep()),
                index,
            });
        } else {
            let message = match left {
                Node::String(_) => {
                    format!("can only concatenate str (not \"{}\") to str", right.kind())
                }
                Node::Array(_) => format!(
                    "can only concatenate list (not \"{}\") to list",
                    right.kind()
                ),
                _ => format!(
                    "unsupported operand type(s) for +: '{}' and '{}'",
                    left.kind(),
                    right.kind()
                ),
            };
            return Err(Error::new(Kind::TypeError, message));
        };
        Ok(Self::single(node))
    }

    fn array(&self, children: &[usize]) -> Result<*const Object, Error> {
        if let Some(items) = self.nodes.root_items() {
            return Ok(crate::ObjectOwner::into_raw(crate::ObjectOwner::clone(
                items,
            )));
        }
        Self::children(&self.nodes, children.iter().copied())
    }

    fn children(
        nodes: &Nodes,
        children: impl ExactSizeIterator<Item = usize>,
    ) -> Result<*const Object, Error> {
        let mut result = Words::new(5);
        result
            .values
            .try_reserve_exact(children.len())
            .map_err(|_| Error::allocation())?;
        for index in children {
            let child = Self {
                nodes: nodes.child(),
                index,
            };
            result
                .values
                .push(Self::try_handle(Storage::Json(child))? as Word);
        }
        Self::try_handle(result.into_storage())
    }

    fn select(&self, mut path: &[u8], mode: u32, literal: Option<&Str>) -> Result<Word, Error> {
        let mut index = self.index;
        while !path.is_empty() {
            let (size, tail) = path.split_at(4);
            let (key, tail) = tail.split_at(u32::from_le_bytes(size.try_into().unwrap()) as usize);
            // SAFETY: the compiler encoded a UTF-8 string literal and its exact length.
            index = self.nodes[index].field(unsafe { std::str::from_utf8_unchecked(key) })?;
            path = tail;
        }
        self.project(index, mode, literal)
    }

    #[inline]
    fn project(&self, index: usize, mode: u32, literal: Option<&Str>) -> Result<Word, Error> {
        if let (2 | 258, Node::String(text)) = (mode, &self.nodes[index]) {
            return Ok(StrOwner::into_raw(StrOwner::clone(text)) as Word);
        }
        self.project_other(index, mode, literal)
    }

    fn project_other(&self, index: usize, mode: u32, literal: Option<&Str>) -> Result<Word, Error> {
        let node = &self.nodes[index];
        if mode & 256 != 0 && matches!(node, Node::Null) {
            return Ok(0);
        }
        let optional = mode & 256 != 0;
        let mode = mode & !256;
        match (mode, node) {
            (0, _) | (1, Node::Object(_)) if index == self.index => Ok(Self {
                nodes: self.nodes.clone(),
                index,
            }
            .into_handle()
                as Word),
            (0, _) | (1, Node::Object(_)) => Ok(Self::handle(&self.nodes, index) as Word),
            (3, Node::Integer(integer)) => Ok(integer.clone().into_raw()),
            (4, _) => Ok(Word::from(
                matches!(node, Node::String(text) if Some(text.as_ref()) == literal),
            )),
            (5 | 6, Node::Deferred(array)) => {
                let view = array.try_view()?;
                view.project(view.index, mode, literal)
            }
            (5 | 6, Node::Array(children)) => {
                let items = if index == self.index {
                    self.array(children)
                } else {
                    Self::children(&self.nodes, children.iter().copied())
                }?;
                Ok(items as Word)
            }
            (7, Node::Bool(value)) => Ok(Word::from(*value) + Word::from(optional)),
            (8, Node::Float(_) | Node::Nan(_)) => {
                let value = match node {
                    Node::Float(v) => *v,
                    Node::Nan(Some(v)) => **v,
                    _ => f64::NAN,
                };
                Ok(if optional {
                    Rc::into_raw(Rc::new(value)) as Word
                } else {
                    value.to_bits() as Word
                })
            }
            (2, _) if literal.is_some() => Err(Error::new(
                Kind::AttributeError,
                format!(
                    "'{}' object has no attribute '{}'",
                    node.kind(),
                    literal.unwrap()
                ),
            )),
            (1..=3 | 5..=8, _) => {
                let expected = [
                    "", "dict", "str", "int", "", "list", "list", "bool", "float",
                ][mode as usize];
                Err(Error::new(
                    Kind::TypeError,
                    format!("expected {expected}, got {} from document", node.kind()),
                ))
            }
            _ => unreachable!("checked JSON selection mode"),
        }
    }
}

/// Raw number tokens preserve the spelling and precision which a binary64 DOM
/// would discard. Array children stay in the same immutable document arena.
#[derive(Clone, Copy)]
struct Source<'a> {
    refused: &'a Cell<bool>,
    text: &'a str,
    original: Option<(&'a str, &'a Rc<String>)>,
    shared: Option<(&'a StrOwner, usize)>,
    keys: &'a KeyMemo,
}

impl Source<'_> {
    fn token<'a>(&'a self, raw: &'a str) -> &'a str {
        if let Some((original, _)) = self.original {
            let offset = raw.as_ptr().addr() - self.text.as_ptr().addr();
            &original[offset..offset + raw.len()]
        } else {
            raw
        }
    }
}

fn allocation_error<E: serde::de::Error>(refused: &Cell<bool>) -> E {
    refused.set(true);
    E::custom("JSON storage allocation failed")
}

fn push<T, E: serde::de::Error>(
    items: &mut Vec<T>,
    item: T,
    refused: &Cell<bool>,
) -> Result<(), E> {
    items
        .try_reserve(1)
        .map_err(|_| allocation_error::<E>(refused))?;
    items.push(item);
    Ok(())
}

/// A deferred span has already passed JSON and Unicode validation. Its encoded
/// byte length bounds the decoded string, including UTF-16 surrogate pairs.
fn string(raw: &RawValue, source: Source<'_>) -> Result<Str, serde_json::Error> {
    let token = raw.get();
    let text = &token[1..token.len() - 1];
    if !text.as_bytes().contains(&b'\\') {
        return Str::try_new(text).map_err(|_| allocation_error(source.refused));
    }
    if source.shared.is_none() {
        return serde_json::from_str::<String>(token).map(Str::from);
    }
    let mut out = String::new();
    out.try_reserve_exact(text.len())
        .map_err(|_| allocation_error::<serde_json::Error>(source.refused))?;
    let mut rest = text;
    while let Some((plain, escaped)) = rest.split_once('\\') {
        out.push_str(plain);
        let (ch, used) = match escaped.as_bytes()[0] {
            b'/' => ('/', 1),
            b'u' => {
                let first = u16::from_str_radix(&escaped[1..5], 16).unwrap();
                if (0xd800..=0xdbff).contains(&first) {
                    let second = u16::from_str_radix(&escaped[7..11], 16).unwrap();
                    (
                        char::decode_utf16([first, second]).next().unwrap().unwrap(),
                        11,
                    )
                } else {
                    (char::from_u32(u32::from(first)).unwrap(), 5)
                }
            }
            b => (
                char::from(super::quoted::short_escape(b).expect("validated JSON escape")),
                1,
            ),
        };
        out.push(ch);
        rest = &escaped[used..];
    }
    out.push_str(rest);
    Ok(Str::from(out))
}

fn push_node(
    nodes: &mut Vec<Node>,
    raw: &RawValue,
    source: Source<'_>,
) -> Result<usize, serde_json::Error> {
    let token = raw;
    let raw = token.get();
    let node = match raw.as_bytes()[0] {
        b'{' => Node::Object(
            source
                .keys
                .fields(
                    serde_json::Deserializer::from_str(raw)
                        .deserialize_map(Fields(nodes, source))?,
                )
                .map_err(|_| allocation_error::<serde_json::Error>(source.refused))?,
        ),
        b'[' => match arrays::Deferred::new(raw, source)? {
            Some(array) => Node::Deferred(array),
            None => push_array(nodes, raw, source)?,
        },
        b'"' => Node::string(
            StrOwner::try_new(string(token, source)?)
                .map_err(|_| allocation_error::<serde_json::Error>(source.refused))?,
        ),
        b't' => Node::Bool(true),
        b'f' => Node::Bool(false),
        b'n' => Node::Null,
        _ => number(source.token(raw)),
    };
    let index = nodes.len();
    push(nodes, node, source.refused)?;
    Ok(index)
}

fn number(raw: &str) -> Node {
    match raw {
        "NaN" => Node::Nan(None),
        "Infinity" => Node::Float(f64::INFINITY),
        "-Infinity" => Node::Float(f64::NEG_INFINITY),
        _ if raw.contains(['.', 'e', 'E']) => {
            Node::Float(raw.parse().expect("validated JSON float"))
        }
        _ => Node::Integer(
            raw.parse::<i64>()
                .ok()
                .and_then(Int::small)
                .unwrap_or_else(|| {
                    Int::new(
                        num_bigint::BigInt::parse_bytes(raw.as_bytes(), 10)
                            .expect("validated JSON integer"),
                    )
                }),
        ),
    }
}

fn push_array(
    nodes: &mut Vec<Node>,
    raw: &str,
    source: Source<'_>,
) -> Result<Node, serde_json::Error> {
    serde_json::Deserializer::from_str(raw).deserialize_seq(Array(nodes, source))
}

struct Array<'a, 'b>(&'a mut Vec<Node>, Source<'b>);
impl<'de> Visitor<'de> for Array<'_, '_> {
    type Value = Node;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
        let mut indices = Vec::new();
        while let Some(raw) = seq.next_element::<&RawValue>()? {
            let index = push_node(self.0, raw, self.1).map_err(A::Error::custom)?;
            push(&mut indices, index, self.1.refused)?;
        }
        Ok(Node::Array(indices))
    }
}

struct Fields<'a, 'b>(&'a mut Vec<Node>, Source<'b>);
impl<'de> Visitor<'de> for Fields<'_, '_> {
    type Value = Vec<(Str, usize)>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut fields = Vec::new();
        while let Some(key) = map.next_key::<&RawValue>()? {
            let raw = map.next_value::<&RawValue>()?;
            let key = string(key, self.1).map_err(A::Error::custom)?;
            let index = push_node(self.0, raw, self.1).map_err(A::Error::custom)?;
            push(&mut fields, (key, index), self.1.refused)?;
        }
        Ok(fields)
    }
}

/// Keep only borrowed spans until the complete object and its trailing input are valid.
/// Wider objects use whole-document validation before their fields are materialized.
struct RootSpans;

impl<'de> Visitor<'de> for RootSpans {
    type Value = SmallVec<[(&'de RawValue, &'de RawValue); 8]>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut spans = Self::Value::new();
        while let Some(key) = map.next_key()? {
            if spans.len() == spans.inline_size() {
                return Err(A::Error::custom("too many fields to index inline"));
            }
            spans.push((key, map.next_value()?));
        }
        Ok(spans)
    }
}

fn root_fields(source: Source<'_>, nodes: &mut Vec<Node>) -> Option<Vec<(Str, usize)>> {
    let mut parser = serde_json::Deserializer::from_str(source.text);
    let spans = parser.deserialize_map(RootSpans).ok()?;
    parser.end().ok()?;
    spans
        .into_iter()
        .map(|(key, raw)| {
            let key = serde_json::Deserializer::from_str(key.get())
                .deserialize_str(Key)
                .ok()?;
            Some((Str::new(key.as_ref()), push_node(nodes, raw, source).ok()?))
        })
        .collect()
}

fn build(source: Source<'_>) -> Result<*const Object, serde_json::Error> {
    let text = source.text;
    let trimmed = text.trim_start_matches([' ', '\n', '\r', '\t']);
    if !trimmed.starts_with('[') {
        let mut nodes = Vec::new();
        let index = if trimmed.starts_with('{')
            && let Some(fields) = root_fields(source, &mut nodes)
        {
            let index = nodes.len();
            nodes.push(Node::Object(source.keys.fields(fields).map_err(|_| {
                allocation_error::<serde_json::Error>(source.refused)
            })?));
            index
        } else {
            if source.refused.get() {
                return Err(allocation_error(source.refused));
            }
            // Preserve the original error location if a validated field cannot be decoded.
            nodes.clear();
            let raw = serde_json::from_str::<&RawValue>(text)?;
            push_node(&mut nodes, raw, source)?
        };
        return Ok(View {
            nodes: Nodes::Document(Rc::new(nodes)),
            index,
        }
        .into_handle());
    }
    let raw: Vec<&RawValue> = serde_json::from_str(text)?;
    let mut nodes = Vec::new();
    let roots = raw
        .into_iter()
        .map(|item| push_node(&mut nodes, item, source))
        .collect::<Result<Vec<_>, _>>()?;
    let index = nodes.len();
    nodes.push(Node::Array(Vec::new()));
    let nodes = Rc::new(nodes);
    let children = Nodes::Document(Rc::clone(&nodes));
    let mut result = Words::new(5);
    result.values.extend(
        roots
            .into_iter()
            .map(|index| View::handle(&children, index) as Word),
    );
    Ok(View {
        nodes: Nodes::Root(nodes, result.into_object()),
        index,
    }
    .into_handle())
}

/// Every run longer than the limit crosses a multiple of it. Check those offsets
/// before using the eager parser, which validates integers even in unused fields.
fn has_long_digit_run(text: &str, limit: usize) -> bool {
    if limit == 0 || text.len() <= limit {
        return false;
    }
    let bytes = text.as_bytes();
    (limit..bytes.len()).step_by(limit).any(|i| {
        if !bytes[i].is_ascii_digit() {
            return false;
        }
        let before = bytes[i - limit..i]
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_digit())
            .count();
        bytes[i..]
            .get(..=limit - before)
            .is_some_and(|tail| tail.iter().all(u8::is_ascii_digit))
    })
}

pub(super) fn loads(
    text: &str,
    owner: impl FnOnce() -> Option<StrOwner>,
) -> Result<*const Object, Error> {
    if let Some(hint) = deep::compact(text) {
        return deep::loads::<true>(text, owner, hint);
    }
    if let Some(hint) = deep::records(text) {
        return deep::loads::<false>(text, owner, hint);
    }
    match check_depth(text) {
        // No lazy descendants. Build in postorder, scanning each field
        // once instead of reparsing a raw span at each nesting level.
        Ok(Some(hint)) => return deep::loads::<false>(text, owner, hint),
        Err(_) => return deep::loads::<false>(text, owner, Default::default()),
        Ok(None) => {}
    }
    if has_long_digit_run(text, crate::integer_text::decimal_digit_limit() as usize) {
        return deep::loads::<false>(text, owner, Default::default());
    }
    let keys = KeyMemo::default();
    let refused = Cell::new(false);
    build(Source {
        refused: &refused,
        text,
        original: None,
        shared: None,
        keys: &keys,
    })
    .or_else(|error| {
        if refused.get() {
            return Err(Error::allocation());
        }
        if let Some(patched) = constants::normalize(text, &error)? {
            let patched = Rc::new(patched);
            build(Source {
                refused: &refused,
                text: &patched,
                original: Some((text, &patched)),
                shared: None,
                keys: &keys,
            })
            .map_err(|error| {
                if refused.get() {
                    Error::allocation()
                } else {
                    super::syntax::decode_error(text, error, owner)
                }
            })
        } else {
            Err(super::syntax::decode_error(text, error, owner))
        }
    })
}

pub(crate) fn json_bom_error(doc: StrOwner) -> Error {
    super::syntax::at_error(doc, 0, "Unexpected UTF-8 BOM (decode using utf-8-sig)")
}

/// # Safety
/// The caller roots the input string. Success transfers a checked document owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_loads(text: *const Str) -> *const Object {
    // SAFETY: text is a live immutable string for the entire parse.
    let source = unsafe { &*text };
    // SAFETY: the caller roots this immutable string while the error takes its own reference.
    let owner = || unsafe { StrOwner::acquire_word(text as Word) };
    let result = reject_text_bom(source, owner).and_then(|()| loads(source, || Some(owner())));
    finish(result, std::ptr::null())
}

/// Apply only to str. Binary decoding has already consumed its encoding marker.
fn reject_text_bom(source: &str, retain: impl FnOnce() -> StrOwner) -> Result<(), Error> {
    if source.starts_with('\u{feff}') {
        Err(json_bom_error(retain()))
    } else {
        Ok(())
    }
}

thread_local! {
    // Ordinary reference-counted owners let moves, copies, and exceptional
    // cleanup share the exact same code as a materialized document.
    static PREDICATES: [crate::ObjectOwner; 2] = [false, true].map(|value| {
        crate::ObjectOwner::new(Object(StorageCell::new(Storage::JsonPredicate(value))))
    });
}

fn predicate(matched: bool) -> *const Object {
    PREDICATES.with(|values| crate::ObjectOwner::into_raw(values[matched as usize].clone()))
}

/// A private file line needs only an emptiness test and a JSON comparison.
/// Keep the full text on decline, so even a syntax error waits for json.loads.
///
/// # Safety
/// Root the text file, provide writable tag storage and immutable UTF-8
/// key and comparison bytes. The returned owner and tag travel together.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_readline(
    file: *const Object,
    tag: *mut Word,
    key: *const u8,
    key_len: Word,
    literal: *const u8,
    literal_len: Word,
) -> *const Str {
    // SAFETY: the file and compiler constants outlive the read. No borrowed
    // line escapes the callback and a failed read never touches the tag.
    let result = unsafe {
        let key = std::str::from_utf8_unchecked(std::slice::from_raw_parts(
            key,
            crate::usize_of(key_len),
        ));
        let literal = std::str::from_utf8_unchecked(std::slice::from_raw_parts(
            literal,
            crate::usize_of(literal_len),
        ));
        super::super::files::map_text_line(object(file), |line| {
            if let Some(matched) = super::try_match(&line, key, literal) {
                tag.write(1 + matched as Word);
                std::ptr::null()
            } else {
                tag.write(Word::from(!line.is_empty()));
                StrOwner::into_raw(StrOwner::new(Str::from(line)))
            }
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// Pass a live owner or null and its corresponding tag from imre_json_readline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_load_line(raw: *const Str, tag: Word) -> *const Object {
    if raw.is_null() {
        debug_assert!(matches!(tag, 1 | 2));
        predicate(tag == 2)
    } else {
        // SAFETY: the private line slot still roots the complete string.
        unsafe { imre_json_loads(raw) }
    }
}

/// # Safety
/// The caller roots text and supplies immutable UTF-8 key and literal bytes.
/// Its only read of the result is a mode-4 selection with this key and literal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_loads_predicate(
    text: *const Str,
    key: *const u8,
    key_len: Word,
    literal: *const u8,
    literal_len: Word,
) -> *const Object {
    // SAFETY: the input and compiler-emitted byte slices live through this call.
    let matched = unsafe {
        super::try_match(
            &*text,
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                key,
                crate::usize_of(key_len),
            )),
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                literal,
                crate::usize_of(literal_len),
            )),
        )
    };
    if let Some(matched) = matched {
        predicate(matched)
    } else {
        // A missing key must raise at selection. A malformed document must
        // raise here, even if the selection is conditional.
        // SAFETY: the caller still roots the original text.
        unsafe { imre_json_loads(text) }
    }
}

/// # Safety
/// The caller roots the JSON handle and any comparison string or method name. The compiler
/// supplies one complete immutable length-prefixed path and the exact result mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_select(
    value: *const Object,
    path: *const u8,
    len: Word,
    mode: u32,
    literal: *const Str,
) -> Word {
    let len = crate::usize_of(len);
    // SAFETY: all borrows end before an error is published; selected owners are independent.
    let result = unsafe {
        object(value).0.with(|storage| {
            if let Storage::JsonPredicate(matched) = storage {
                debug_assert_eq!(mode, 4);
                return Ok(Word::from(*matched));
            }
            let Storage::Json(view) = storage else {
                unreachable!("typed JSON owner")
            };
            // Narrowing an argument to a read-only object changes no data.
            // Reuse its handle after the same kind check as a projection.
            if len == 0 && mode == 1 && matches!(view.nodes[view.index], Node::Object(_)) {
                crate::ObjectOwner::increment_strong_count(value);
                return Ok(value as Word);
            }
            view.select(
                std::slice::from_raw_parts(path, len),
                mode,
                literal.as_ref(),
            )
        })
    };
    finish(result, 0)
}

/// Bind a field without allocating an intermediate view. The immutable
/// document remains rooted by the caller. Missing optional fields use -1.
///
/// # Safety
/// The caller roots a JSON object and supplies a literal UTF-8 key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_field_index(
    value: *const Object,
    key: *const u8,
    len: Word,
    required: u32,
) -> Word {
    // SAFETY: both inputs remain live and immutable throughout the lookup.
    let result = unsafe {
        with_view(value, |view| {
            let key = std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                key,
                crate::usize_of(len),
            ));
            let index = if required != 0 {
                view.nodes[view.index].field(key)? as i64
            } else {
                view.get_index(key)?.map_or(-1, |index| index as i64)
            };
            // The index is bounded by isize::MAX / size_of::<Node>().
            Ok(Int::small(index).expect("arena index").into_raw())
        })
    };
    finish(result, 0)
}

/// # Safety
/// The caller roots the same immutable object used to obtain the tagged
/// index, the optional literal and the checked scalar selection mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_project_index(
    value: *const Object,
    index: Word,
    mode: u32,
    literal: *const Str,
) -> Word {
    // SAFETY: the index comes from imre_json_field_index and the owner
    // cannot be rebound between selection and projection.
    let result = unsafe {
        with_view(value, |view| {
            let index = Int::borrow(index).as_small().expect("arena index");
            if index == -1 {
                if mode & 256 != 0 {
                    return Ok(0);
                }
                return View::single(Node::Null).project(0, mode, literal.as_ref());
            }
            view.project(index as usize, mode, literal.as_ref())
        })
    };
    finish(result, 0)
}

/// # Safety
/// The caller roots a JSON view for the nonreentrant truth test.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_truth(value: *const Object) -> u32 {
    // SAFETY: only a scalar result escapes the borrowed storage.
    unsafe {
        object(value).0.with(|storage| {
            let Storage::Json(view) = storage else {
                unreachable!("typed JSON owner")
            };
            u32::from(view.nodes.root_items().map_or_else(
                || view.nodes[view.index].truth(),
                |items| {
                    items
                        .0
                        .with(|storage| !storage.sequence_storage().values.is_empty())
                },
            ))
        })
    }
}

/// # Safety
/// The caller roots a JSON view for the nonreentrant identity test.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_null(value: *const Object) -> u32 {
    // SAFETY: only a scalar result escapes the borrowed storage.
    unsafe {
        object(value).0.with(|storage| {
            let Storage::Json(view) = storage else {
                unreachable!("typed JSON owner")
            };
            u32::from(matches!(view.nodes[view.index], Node::Null))
        })
    }
}

/// # Safety
/// The caller roots a JSON view. All storage references must remain inside
/// the closure, which must not mutate or invoke user code.
unsafe fn with_view<T>(value: *const Object, run: impl FnOnce(&View) -> T) -> T {
    // SAFETY: the compiler only passes live immutable JSON owners.
    unsafe {
        object(value).0.with(|storage| match storage {
            Storage::Json(view) => run(view),
            _ => unreachable!("typed JSON owner"),
        })
    }
}

/// # Safety
/// The caller roots a JSON view throughout attribute resolution. Success returns
/// the same receiver with an independently owned reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_get_receiver(value: *const Object) -> *const Object {
    // SAFETY: the read-only borrow ends before the independently owned result escapes.
    let result = unsafe {
        with_view(value, |v| {
            v.get_receiver()?;
            crate::ObjectOwner::increment_strong_count(value);
            Ok(value)
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// Both inputs are rooted immutable JSON views; the result transfers an owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_add(a: *const Object, b: *const Object) -> *const Object {
    // SAFETY: both simultaneous storage borrows are immutable, including on alias.
    let result = unsafe { with_view(a, |left| with_view(b, |right| left.add(right))) };
    finish(result.map(View::into_handle), std::ptr::null())
}

/// # Safety
/// The compiler roots both JSON operands for the duration of the comparison.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_equal(left: *const Object, right: *const Object) -> u32 {
    // SAFETY: both views admit simultaneous immutable borrows, including on alias.
    let result = unsafe { with_view(left, |a| with_view(right, |b| a.equal_operand(b))) };
    finish(result.map(u32::from), 0)
}

/// # Safety
/// A non-null operand is a rooted document view. An absent optional
/// handle and a parsed null are both Python None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_is_instance(value: *const Object, mask: u32) -> u32 {
    let kind = if value.is_null() {
        imre_ast::document::ParsedKind::Null
    } else {
        // SAFETY: only the scalar tag escapes the borrow.
        unsafe { with_view(value, |v| v.nodes[v.index].parsed_kind()) }
    };
    u32::from(mask & kind.bit() != 0)
}

/// # Safety
/// The compiler roots the receiver, UTF-8 key bytes, and tagged fallback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_get(
    value: *const Object,
    key: *const u8,
    len: Word,
    mode: u32,
    kind: u32,
    word: Word,
) -> Word {
    let len = crate::usize_of(len);
    // SAFETY: the receiver and any fallback handle stay live throughout this borrow.
    let result = unsafe {
        with_view(value, |view| {
            let key = std::str::from_utf8_unchecked(std::slice::from_raw_parts(key, len));
            if let Some(index) = view.get_index(key)? {
                return view.project(index, mode, None);
            }
            let fallback = match kind {
                0 => Node::Null,
                1 => Node::Array(Vec::new()),
                2 => Node::Integer((*Int::borrow(word)).clone()),
                3 => {
                    let text = word as *const Str;
                    StrOwner::increment_strong_count(text);
                    Node::string(StrOwner::from_raw(text))
                }
                4 => Node::Bool(word != 0),
                5 => Node::Float(f64::from_bits(word as u64)),
                6 => empty_object()?,
                _ => unreachable!("checked JSON fallback type"),
            };
            View::single(fallback).project(0, mode, None)
        })
    };
    finish(result, 0)
}

/// # Safety
/// The compiler supplies a rooted JSON owner, two immutable UTF-8 keys with
/// their exact lengths, and two rooted nonzero integer fallback words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_add_fields(
    value: *const Object,
    a: *const u8,
    a_len: Word,
    a_default: Word,
    b: *const u8,
    b_len: Word,
    b_default: Word,
) -> *const Object {
    let (a_len, b_len) = (crate::usize_of(a_len), crate::usize_of(b_len));
    // SAFETY: the immutable view and key/default arguments live for the whole sum.
    let result = unsafe {
        with_view(value, |view| {
            let get = |p, len, fallback| {
                let key = std::str::from_utf8_unchecked(std::slice::from_raw_parts(p, len));
                Ok::<_, Error>(match view.get_index(key)? {
                    Some(index) => View {
                        nodes: view.nodes.child(),
                        index,
                    },
                    None => View::single(Node::Integer((*Int::borrow(fallback)).clone())),
                })
            };
            get(a, a_len, a_default)?.add(&get(b, b_len, b_default)?)
        })
    };
    finish(result.map(View::into_handle), std::ptr::null())
}

fn empty_object() -> Result<Node, Error> {
    KeyMemo::default()
        .fields(Vec::new())
        .map(Node::Object)
        .map_err(|_| Error::allocation())
}

/// Creates one separate read-only dictionary for a dataclass default factory.
#[unsafe(no_mangle)]
pub extern "C" fn imre_json_empty_object() -> *const Object {
    finish(
        empty_object().map(|node| View::single(node).into_handle()),
        std::ptr::null(),
    )
}

pub(super) fn keys(fields: &[(Str, usize)]) -> impl Iterator<Item = &Str> {
    let mut seen = std::collections::HashSet::new();
    fields
        .iter()
        .filter_map(move |(name, _)| seen.insert(name).then_some(name))
}

/// Collect the first occurrence of each key in insertion order. Typed
/// mapping iteration returns strings; unknown JSON containers yield views.
fn collect_keys<const STRINGS: bool>(fields: &ObjectFields) -> Result<*const Object, Error> {
    let mut items = Words::new(if STRINGS { 3 } else { 5 });
    let mut seen = std::collections::HashSet::new();
    for (name, _) in fields.iter() {
        if seen.contains(name) {
            continue;
        }
        seen.try_reserve(1).map_err(|_| Error::allocation())?;
        seen.insert(name);
        items
            .values
            .try_reserve(1)
            .map_err(|_| Error::allocation())?;
        let owner = fields.owner(name)?;
        items.values.push(if STRINGS {
            crate::StrOwner::into_raw(owner) as Word
        } else {
            View::single(Node::string(owner)).into_handle() as Word
        });
    }
    Ok(crate::ObjectOwner::into_raw(items.into_object()))
}

/// # Safety
/// The caller roots an immutable JSON object view whose keys are strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_object_keys(value: *const Object) -> *const Object {
    // SAFETY: the source is a rooted JSON view. Array element types can
    // be projected lazily, so check the mapping before exposing string keys.
    let result = unsafe {
        with_view(value, |view| match &view.nodes[view.index] {
            Node::Object(fields) => collect_keys::<true>(fields),
            node => Err(Error::new(
                Kind::TypeError,
                format!("expected dict, got {} from document", node.kind()),
            )),
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// The caller roots the checked document. Iteration transfers an owned list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_iter(value: *const Object) -> *const Object {
    // SAFETY: iteration only borrows the immutable document to construct a rooted sequence.
    let result = unsafe {
        with_view(value, |view| {
            let view = view.try_resolved(view.index)?.0;
            let mut items = Words::new(5);
            match &view.nodes[view.index] {
                Node::Array(children) => return view.array(children),
                Node::Object(fields) => return collect_keys::<false>(fields),
                Node::String(text) => items.values.extend(text.chars().map(|ch| {
                    View::single(Node::string(StrOwner::new(Str::new(
                        ch.encode_utf8(&mut [0; 4]),
                    ))))
                    .into_handle() as Word
                })),
                node => {
                    return Err(Error::new(
                        Kind::TypeError,
                        format!("'{}' object is not iterable", node.kind()),
                    ));
                }
            }
            Ok(crate::ObjectOwner::into_raw(items.into_object()))
        })
    };
    finish(result, std::ptr::null())
}

/// Sort a private projection of an immutable array, borrowing each literal
/// string key from the source. Other shapes run the ordinary native sort so
/// missing fields, mixed keys and mutable roots retain their usual behavior.
///
/// # Safety
/// The caller roots the JSON view and supplies the compiler's UTF-8 key bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_sorted_field(
    value: *const Object,
    key: *const u8,
    len: Word,
    reverse: u32,
) -> *const Object {
    // SAFETY: no callbacks run and only a fresh list of owned views escapes.
    let result = unsafe {
        with_view(value, |view| {
            let (view, index) = view.try_resolved(view.index)?;
            let Node::Array(rows) = &view.nodes[index] else {
                return Ok(std::ptr::null());
            };
            if view.nodes.root_items().is_some() {
                return Ok(std::ptr::null());
            }
            let key = std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                key,
                crate::usize_of(len),
            ));
            let mut keys = SmallVec::<[&str; 4]>::new();
            keys.try_reserve_exact(rows.len())
                .map_err(|_| Error::allocation())?;
            for &row in rows {
                let Some(index) = view.nodes[row].lookup(key) else {
                    return Ok(std::ptr::null());
                };
                let Node::String(text) = &view.nodes[index] else {
                    return Ok(std::ptr::null());
                };
                keys.push(text.as_str());
            }
            let order =
                crate::objects::stdlib::ordered_indices(rows.len(), reverse != 0, |a, b| {
                    keys[a].cmp(keys[b])
                })
                .ok_or_else(Error::allocation)?;
            View::children(&view.nodes, order.into_iter().map(|i| rows[i]))
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// The caller roots the checked document through the length operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_len(value: *const Object) -> Word {
    // SAFETY: no document borrow escapes the scalar result.
    let result = unsafe {
        with_view(value, |view| {
            let len = match &view.nodes[view.index] {
                Node::Deferred(array) => array.len(),
                Node::Array(children) => view.nodes.root_items().map_or(children.len(), |items| {
                    items
                        .0
                        .with(|storage| storage.sequence_storage().values.len())
                }),
                Node::Object(fields) => keys(fields).count(),
                Node::String(text) => crate::string_cursor::length(text),
                node => {
                    return Err(Error::new(
                        Kind::TypeError,
                        format!("object of type '{}' has no len()", node.kind()),
                    ));
                }
            };
            Ok(Int::from_usize(len).into_raw())
        })
    };
    finish(result, 0)
}

/// # Safety
/// The JSON receiver and its nullable integer slice bounds remain rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_slice(
    value: *const Object,
    start: Word,
    stop: Word,
    step: Word,
) -> *const Object {
    use crate::objects::sequences::{SliceIndices, imre_seq_slice, imre_str_slice};

    // SAFETY: only independent string, list or view owners escape the borrow.
    let result = unsafe {
        with_view(value, |view| {
            let view = view.try_resolved(view.index)?.0;
            let sliced = match &view.nodes[view.index] {
                Node::String(text) => {
                    let ptr = imre_str_slice(StrOwner::as_ptr(text), start, stop, step);
                    if ptr.is_null() {
                        return Ok(std::ptr::null()); // The slice already raised.
                    }
                    View::single(Node::string(StrOwner::from_raw(ptr)))
                }
                Node::Array(children) => {
                    // A projected root list may have changed since parsing.
                    // Nested arrays need views only for the selected children.
                    let ptr = if let Some(items) = view.nodes.root_items() {
                        imre_seq_slice(crate::ObjectOwner::as_ptr(items), start, stop, step)
                    } else {
                        let slice = SliceIndices::new(children.len(), start, stop, step)?;
                        View::children(&view.nodes, slice.map(|i| children[i]))?
                    };
                    if ptr.is_null() {
                        return Ok(std::ptr::null());
                    }
                    let items = crate::ObjectOwner::from_raw(ptr);
                    let nodes = Rc::new(vec![Node::Array(Vec::new())]);
                    View {
                        nodes: if view.nodes.deep() {
                            Nodes::DeepRoot(nodes, items)
                        } else {
                            Nodes::Root(nodes, items)
                        },
                        index: 0,
                    }
                }
                node => {
                    return Err(Error::new(
                        Kind::TypeError,
                        format!(
                            "JSON slicing requires a string or list, got {}",
                            node.kind()
                        ),
                    ));
                }
            };
            View::try_handle(Storage::Json(sliced))
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// Both the checked document and the canonical integer key are rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_index(value: *const Object, key: Word) -> *const Object {
    // SAFETY: child handles are acquired before their parent borrow ends.
    let result = unsafe { with_view(value, |view| integer_index(view, &Int::borrow(key))) };
    finish(result, std::ptr::null())
}

fn integer_index(view: &View, key: &Int) -> Result<*const Object, Error> {
    // SAFETY: both borrows root the input until the selected child or error has its own owner.
    unsafe {
        let view = view.try_resolved(view.index)?.0;

        let at = || {
            crate::decode_index(key).map_err(|_| {
                Error::new(
                    Kind::IndexError,
                    "cannot fit 'int' into an index-sized integer",
                )
            })
        };
        if let Some(items) = view.nodes.root_items() {
            return items.0.with(|storage| {
                let items = storage.sequence_storage();
                let index = crate::index(at()?, items.values.len())?;
                Ok(items.kind.acquire(items.values[index]).into_word() as *const Object)
            });
        }
        match &view.nodes[view.index] {
            Node::Array(children) => {
                let index = crate::index(at()?, children.len())?;
                Ok(View::handle(&view.nodes, children[index]))
            }
            Node::String(text) => {
                let ch = crate::objects::sequences::string_character(text, key)?;
                Ok(View::single(Node::string(StrOwner::new(Str::new(
                    ch.encode_utf8(&mut [0; 4]),
                ))))
                .into_handle())
            }
            Node::Object(_) => Err(Error::key(super::WordKind::new(2).acquire(key.0))),
            node => Err(Error::new(
                Kind::TypeError,
                format!("'{}' object is not subscriptable", node.kind()),
            )),
        }
    }
}

fn field(view: &View, name: &str) -> Result<*const Object, Error> {
    let index = view.nodes[view.index].field(name)?;
    Ok(View::handle(&view.nodes, index))
}

/// # Safety
/// The caller roots a JSON view and a native string through this lookup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_key(value: *const Object, key: *const Str) -> *const Object {
    // SAFETY: field acquires its result before the borrow ends.
    finish(
        unsafe { with_view(value, |view| field(view, &*key)) },
        std::ptr::null(),
    )
}

/// # Safety
/// The caller roots both JSON views. The selected child owns a document reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_subscript(
    value: *const Object,
    key: *const Object,
) -> *const Object {
    // SAFETY: read-only borrows may alias. No Python callbacks can run here.
    let result = unsafe {
        with_view(value, |view| {
            with_view(key, |index| {
                let key_node = &index.nodes[index.index];
                match key_node {
                    Node::String(s) => return field(view, s),
                    Node::Integer(i) => return integer_index(view, i),
                    Node::Bool(b) if !matches!(view.nodes[view.index], Node::Object(_)) => {
                        return integer_index(view, &Int::from(i64::from(*b)));
                    }
                    _ => {}
                }
                let kind = key_node.kind();
                let message = match &view.nodes[view.index] {
                    Node::Object(_)
                        if matches!(
                            key_node,
                            Node::Array(_) | Node::Deferred(_) | Node::Object(_)
                        ) =>
                    {
                        format!("cannot use '{kind}' as a dict key (unhashable type: '{kind}')")
                    }
                    Node::Object(_) => {
                        return Err(Error::key(super::WordKind::OBJECT.acquire(key as Word)));
                    }
                    Node::Array(_) | Node::Deferred(_) => {
                        format!("list indices must be integers or slices, not {kind}")
                    }
                    Node::String(_) => format!("string indices must be integers, not '{kind}'"),
                    node => format!("'{}' object is not subscriptable", node.kind()),
                };
                Err(Error::new(Kind::TypeError, message))
            })
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// The caller roots a string needle and a JSON view for a read-only test.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_contains(key: *const Str, value: *const Object) -> u32 {
    // SAFETY: even if a projected root list has changed, it holds JSON views.
    // Each child stays rooted while we inspect its scalar type.
    let result = unsafe {
        with_view(value, |view| {
            let view = view.try_resolved(view.index)?.0;
            let key = (*key).as_str();
            let matches = |node: &Node| matches!(node, Node::String(s) if s.as_str() == key);
            if let Some(items) = view.nodes.root_items() {
                return Ok(items.0.with(|s| {
                    s.sequence_storage().values.iter().any(|&word| {
                        with_view(word as *const Object, |item| {
                            matches(&item.nodes[item.index])
                        })
                    })
                }));
            }
            match &view.nodes[view.index] {
                node @ Node::Object(_) => Ok(node.lookup(key).is_some()),
                Node::Array(items) => Ok(items.iter().any(|&index| matches(&view.nodes[index]))),
                Node::String(s) => Ok(s.contains(key)),
                node => Err(Error::new(
                    Kind::TypeError,
                    format!(
                        "argument of type '{}' is not a container or iterable",
                        node.kind()
                    ),
                )),
            }
        })
    };
    u32::from(finish(result, false))
}

/// # Safety
/// The caller roots a JSON view through the integer conversion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_int_parse_hex(value: *const Object) -> Word {
    // SAFETY: only the parsed integer or conversion error escapes the borrow.
    let result = unsafe {
        with_view(value, |view| {
            let Node::String(text) = &view.nodes[view.index] else {
                return Err(Error::new(
                    Kind::TypeError,
                    "int() can't convert non-string with explicit base",
                ));
            };
            crate::integer_text::parse_radix(text.as_str(), 16)
        })
    };
    finish(result.map(Int::into_raw), 1)
}

/// # Safety
/// The caller roots a JSON view. Top-level strings display without quotes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_text(value: *const Object) -> *const Str {
    // SAFETY: the caller roots an object. Share the printer's checked scalar display.
    unsafe {
        crate::objects::boxed_values::checked_text(super::WordKind::OBJECT, value as Word, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrowing_an_object_acquires_the_existing_view() {
        let ptr = loads("{}", || None).ok().unwrap();
        // SAFETY: both operations transfer a strong reference, and the
        // original owner roots the receiver during the empty-path selection.
        unsafe {
            let original = crate::ObjectOwner::from_raw(ptr);
            let narrowed = imre_json_select(ptr, b"".as_ptr(), 0, 1, std::ptr::null());
            assert_eq!(narrowed, ptr as usize);
            let narrowed = crate::ObjectOwner::from_raw(narrowed as *const Object);
            drop(original);
            assert_eq!(crate::ObjectOwner::strong_count(&narrowed), 1);
        }
    }
}
