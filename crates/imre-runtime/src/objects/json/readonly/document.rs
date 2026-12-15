//! Mutable TOML/JSON views reuse native ordered dictionaries and list storage.
//! A subscript or shallow spread retains the same nested container owner.
use crate::Word;

use super::strings::JsonString;
use crate::StrOwner;
use ::toml::de::{DeTable, DeValue};
use imre_ast::document::DocumentOp as Op;
use std::collections::{HashMap, HashSet};

use super::{KeyMemo, Node, Nodes, View};
use crate::objects::mappings::{dict_set, document_map, imre_dict_delete, try_lookup};
use crate::objects::{Error, Int, Kind, Object, Storage, StorageCell, Str, Words, object};

#[derive(Clone)]
pub(in crate::objects) enum Value {
    Null,
    Bool(bool),
    Integer(Int),
    Float(f64),
    // Preserve NaN identity from the source view for container equality.
    Nan(Option<crate::shared::Shared<f64>>),
    String(JsonString),
    Datetime(Str),
    Array(crate::ObjectOwner),
    Table(crate::ObjectOwner),
}

fn snapshot_view(nodes: Vec<Node>, index: usize) -> Result<View, Error> {
    Ok(View {
        nodes: Nodes::Snapshot(
            crate::shared::Shared::try_new(nodes).map_err(|_| Error::allocation())?,
        ),
        index,
    })
}

/// Build the immutable tree directly. The parser validates even unused fields
/// and bounds the nesting depth before this recursive walk.
fn tomllib_view(text: &str) -> Result<View, Error> {
    fn append(nodes: &mut Vec<Node>, value: &DeValue<'_>) -> Result<usize, Error> {
        let node = match value {
            DeValue::Array(values) => {
                Node::Array(super::copy_entries(values, |v| append(nodes, v.get_ref()))?)
            }
            DeValue::Table(table) => {
                let mut fields = Vec::new();
                fields
                    .try_reserve_exact(table.len())
                    .map_err(|_| Error::allocation())?;
                for (key, value) in table {
                    let key = Str::try_new(key.get_ref()).map_err(|_| Error::allocation())?;
                    fields.push((key, append(nodes, value.get_ref())?));
                }
                // tomllib does not intern keys across different tables.
                Node::Object(
                    KeyMemo::default()
                        .fields(fields)
                        .map_err(|_| Error::allocation())?,
                )
            }
            scalar => Value::from_toml(scalar)?.scalar_node()?,
        };
        super::append_copy(nodes, node)
    }
    super::super::toml::with_tomllib(text, |root| {
        let mut nodes = Vec::new();
        let index = append(&mut nodes, &root)?;
        snapshot_view(nodes, index)
    })
}

impl Value {
    pub(in crate::objects) fn object(self) -> crate::ObjectOwner {
        crate::ObjectOwner::new(Object(StorageCell::new(Storage::Document(self))))
    }
    fn word(self) -> Word {
        crate::ObjectOwner::into_raw(self.object()) as Word
    }
    fn array(
        values: impl ExactSizeIterator<Item = Result<crate::ObjectOwner, Error>>,
    ) -> Result<Self, Error> {
        let mut storage = Words::new(5);
        storage
            .values
            .try_reserve_exact(values.len())
            .map_err(|_| Error::allocation())?;
        for value in values {
            storage
                .values
                .push(crate::ObjectOwner::into_raw(value?) as Word);
        }
        Ok(Self::Array(storage.into_object()))
    }
    fn table(
        pairs: impl Iterator<Item = Result<(StrOwner, crate::ObjectOwner), Error>>,
    ) -> Result<Self, Error> {
        document_map(pairs).map(Self::Table)
    }
    pub(in crate::objects) fn items(source: &Object) -> Vec<(StrOwner, crate::ObjectOwner)> {
        // SAFETY: this operation copies all owners before traversing child values.
        unsafe { source.0.with(|v| v.dictionary().document_pairs()) }
    }
    pub(in crate::objects) fn elements(source: &Object) -> Vec<crate::ObjectOwner> {
        // SAFETY: only native list[document value] owners enter this path.
        unsafe {
            source.0.with(|s| {
                s.sequence_storage()
                    .values
                    .iter()
                    .map(|&word| crate::ObjectOwner::acquire_word(word))
                    .collect()
            })
        }
    }
    fn scalar_node(&self) -> Result<Node, Error> {
        Ok(match self {
            Self::Null => Node::Null,
            Self::Bool(x) => Node::Bool(*x),
            Self::Integer(x) => Node::Integer(x.clone()),
            Self::Float(x) if x.is_nan() => Node::Nan(Some(
                crate::shared::Shared::try_new(*x).map_err(|_| Error::allocation())?,
            )),
            Self::Float(x) => Node::Float(*x),
            Self::Nan(v) => Node::Nan(v.clone()),
            Self::String(x) => Node::String(x.clone()),
            Self::Datetime(x) => Node::Datetime(super::copy_text(x)?),
            Self::Array(_) | Self::Table(_) => unreachable!("container requires child nodes"),
        })
    }
    fn snapshot(
        &self,
        nodes: &mut Vec<Node>,
        shared: &mut HashMap<(*const Object, usize), usize>,
        depth: usize,
    ) -> Result<usize, Error> {
        if depth >= super::super::MAX_DEPTH && matches!(self, Self::Array(_) | Self::Table(_)) {
            return Err(Error::new(
                Kind::ValueError,
                "document nesting exceeds 128 containers",
            ));
        }
        // Including the depth keeps the nesting check valid along every incoming path.
        let identity = match self {
            Self::Array(owner) | Self::Table(owner) => {
                Some((crate::ObjectOwner::as_ptr(owner), depth))
            }
            _ => None,
        };
        if let Some(index) = identity.and_then(|key| shared.get(&key)) {
            return Ok(*index);
        }
        let node = match self {
            Self::Array(owner) => {
                // SAFETY: the document roots its exact list and every child throughout the snapshot.
                let children = unsafe {
                    owner.0.with(|s| {
                        let words = &s.sequence_storage().values;
                        let mut children = Vec::new();
                        children
                            .try_reserve_exact(words.len())
                            .map_err(|_| Error::allocation())?;
                        for &word in words {
                            let value = Self::read(object(word as *const Object));
                            children.push(value.snapshot(nodes, shared, depth + 1)?);
                        }
                        Ok::<_, Error>(children)
                    })
                }?;
                Node::Array(children)
            }
            Self::Table(owner) => {
                let mut fields = Vec::new();
                // SAFETY: the source stays rooted and immutable while child indices are collected.
                unsafe {
                    owner.0.with(|s| {
                        for (name, word) in s.dictionary().document_entries() {
                            fields.try_reserve(1).map_err(|_| Error::allocation())?;
                            let key =
                                Str::try_new(name.as_str()).map_err(|_| Error::allocation())?;
                            let value = Self::read(object(word as *const Object));
                            fields.push((key, value.snapshot(nodes, shared, depth + 1)?));
                        }
                        Ok::<_, Error>(())
                    })
                }?;
                Node::Object(
                    KeyMemo::default()
                        .fields(fields)
                        .map_err(|_| Error::allocation())?,
                )
            }
            scalar => scalar.scalar_node()?,
        };
        let index = super::append_copy(nodes, node)?;
        if let Some(key) = identity {
            shared.try_reserve(1).map_err(|_| Error::allocation())?;
            shared.insert(key, index);
        }
        Ok(index)
    }
    pub(in crate::objects) fn view(&self) -> Result<View, Error> {
        let mut nodes = Vec::new();
        let index = self.snapshot(&mut nodes, &mut HashMap::new(), 0)?;
        snapshot_view(nodes, index)
    }
    /// A writable result needs all descendants. Scan once, then publish native
    /// containers directly from the validated arena, with no read-only handles.
    fn parse_json(text: &str, owner: impl FnOnce() -> Option<StrOwner>) -> Result<Self, Error> {
        let nodes =
            super::deep::validated_nodes::<false>(text, owner, super::deep::arena_hint(text))?;
        Self::from_nodes(&nodes, nodes.len() - 1, 0)
    }

    fn from_json(view: &View, depth: usize) -> Result<Self, Error> {
        let snapshot = view.snapshot_root()?;
        let source = snapshot.as_ref().unwrap_or(view);
        Self::from_nodes(&source.nodes, source.index, depth)
    }

    fn from_nodes(nodes: &[Node], index: usize, depth: usize) -> Result<Self, Error> {
        if depth >= super::super::MAX_DEPTH
            && matches!(&nodes[index], Node::Array(_) | Node::Object(_))
        {
            return Err(Error::new(
                Kind::ValueError,
                "document nesting exceeds 128 containers",
            ));
        }
        Ok(match &nodes[index] {
            Node::Deferred(array) => {
                let child = array.try_view()?;
                Self::from_json(child, depth)?
            }
            Node::Null => Self::Null,
            Node::Bool(x) => Self::Bool(*x),
            Node::Integer(x) => Self::Integer(x.clone()),
            Node::Float(x) => Self::Float(*x),
            Node::Nan(v) => Self::Nan(v.clone()),
            Node::String(x) => Self::String(x.clone()),
            Node::Datetime(x) => Self::Datetime(x.clone()),
            Node::Array(a) => Self::array(
                a.iter()
                    .map(|&index| Self::from_nodes(nodes, index, depth + 1).map(Self::object)),
            )?,
            Node::Object(t) => Self::table(t.iter().map(|(key, index)| {
                Ok((
                    t.owner(key)?,
                    Self::from_nodes(nodes, *index, depth + 1)?.object(),
                ))
            }))?,
        })
    }
    fn from_toml(node: &DeValue<'_>) -> Result<Self, Error> {
        fn string(value: &str) -> Result<StrOwner, Error> {
            let text = Str::try_new(value).map_err(|_| Error::allocation())?;
            StrOwner::try_new(text).map_err(|_| Error::allocation())
        }

        Ok(match node {
            DeValue::String(value) => Self::String(string(value.as_ref())?.into()),
            DeValue::Integer(value) => Self::Integer(Int::new(
                num_bigint::BigInt::parse_bytes(value.as_str().as_bytes(), value.radix())
                    .ok_or_else(|| Error::new(Kind::TomlDecodeError, "invalid integer"))?,
            )),
            DeValue::Float(value) => Self::Float(
                value
                    .as_str()
                    .parse()
                    .map_err(|_| Error::new(Kind::TomlDecodeError, "invalid float"))?,
            ),
            DeValue::Boolean(value) => Self::Bool(*value),
            DeValue::Datetime(value) => {
                use std::fmt::Write;
                let mut iso = String::new();
                if let Some(date) = value.date {
                    write!(iso, "{date}").unwrap();
                }
                if let Some(time) = value.time {
                    if value.date.is_some() {
                        iso.push(' ');
                    }
                    let second = time.second.unwrap_or(0);
                    if second > 59 {
                        return Err(Error::new(Kind::TomlDecodeError, "second must be in 0..59"));
                    }
                    write!(iso, "{:02}:{:02}:{second:02}", time.hour, time.minute).unwrap();
                    let micros = time.nanosecond.unwrap_or(0) / 1000;
                    if micros != 0 {
                        write!(iso, ".{micros:06}").unwrap();
                    }
                }
                if let Some(offset) = value.offset {
                    let offset = offset.to_string();
                    iso.push_str(if offset == "Z" { "+00:00" } else { &offset });
                }
                Self::Datetime(Str::new(iso))
            }
            DeValue::Array(values) => Self::array(
                values
                    .iter()
                    .map(|v| Self::from_toml(v.get_ref()).map(Self::object)),
            )?,
            DeValue::Table(table) => {
                Self::table(table.iter().map(|(k, v)| {
                    Ok((string(k.get_ref())?, Self::from_toml(v.get_ref())?.object()))
                }))?
            }
        })
    }
    pub(in crate::objects) fn read(obj: &Object) -> Self {
        // SAFETY: callers hold a typed document owner. No storage borrow escapes.
        unsafe {
            obj.0.with(|storage| match storage {
                Storage::Document(node) => node.clone(),
                _ => unreachable!("expected document"),
            })
        }
    }
    fn list(&self) -> Result<crate::ObjectOwner, Error> {
        if let Self::Array(v) = self {
            Ok(v.clone())
        } else {
            Err(Error::new(Kind::TypeError, "expected a document list"))
        }
    }
    fn map(&self) -> Result<crate::ObjectOwner, Error> {
        if let Self::Table(v) = self {
            Ok(v.clone())
        } else {
            Err(Error::new(
                Kind::TypeError,
                "expected a document dictionary",
            ))
        }
    }
    fn item_target(self, assignment: bool) -> Result<crate::ObjectOwner, Error> {
        let message = match self {
            Self::Table(t) => return Ok(t),
            Self::Array(_) => "list indices must be integers or slices, not str".to_owned(),
            Self::String(_) if !assignment => {
                "string indices must be integers, not 'str'".to_owned()
            }
            scalar => {
                let kind = scalar.scalar_node()?.kind();
                if assignment {
                    format!("'{kind}' object does not support item assignment")
                } else {
                    format!("'{kind}' object is not subscriptable")
                }
            }
        };
        Err(Error::new(Kind::TypeError, message))
    }
    pub(in crate::objects) fn display_text(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            Self::Datetime(d) => Some(d.as_str()),
            _ => None,
        }
    }
    pub(in crate::objects) fn truth(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Integer(i) => i.as_small() != Some(0),
            Self::Float(f) => *f != 0.0,
            Self::String(s) => !s.is_empty(),
            Self::Datetime(_) | Self::Nan(_) => true,
            // SAFETY: these owners keep the list or table alive for the length read.
            Self::Array(a) => unsafe { a.0.with(|s| !s.sequence_storage().values.is_empty()) },
            // SAFETY: this owner pins a native dictionary with its original storage.
            Self::Table(t) => unsafe { t.0.with(|s| !s.dictionary().is_empty()) },
        }
    }
    fn check_acyclic(&self, target: &crate::ObjectOwner) -> Result<(), Error> {
        let (Self::Array(root) | Self::Table(root)) = self else {
            return Ok(());
        };
        let mut current = root.clone();
        let mut pending = Vec::new();
        let mut seen = HashSet::new();
        loop {
            if crate::ObjectOwner::ptr_eq(&current, target) {
                return Err(Error::new(
                    Kind::ValueError,
                    "cyclic document mutation is unsupported",
                ));
            }
            // SAFETY: the source graph roots every child throughout this read-only
            // traversal. Its array and table words are exact document owners.
            unsafe {
                current.0.with(|storage| {
                    let mut visit = |word| {
                        let (Self::Array(child) | Self::Table(child)) =
                            Self::read(object(word as *const Object))
                        else {
                            return Ok(());
                        };
                        let id = crate::ObjectOwner::as_ptr(&child);
                        if !seen.contains(&id) {
                            seen.try_reserve(1).map_err(|_| Error::allocation())?;
                            pending.try_reserve(1).map_err(|_| Error::allocation())?;
                            seen.insert(id);
                            pending.push(child);
                        }
                        Ok(())
                    };
                    match storage {
                        Storage::Sequence(items) => {
                            items.values.iter().copied().try_for_each(visit)
                        }
                        Storage::Dictionary(map) => {
                            map.document_entries().try_for_each(|(_, word)| visit(word))
                        }
                        _ => unreachable!("expected a document container"),
                    }
                })?;
            }
            let Some(next) = pending.pop() else {
                return Ok(());
            };
            current = next;
        }
    }
}

macro_rules! export_operations {
    ($($op:ident => $symbol:expr,)*) => {
        $(const _: () = {
            #[unsafe(export_name = $symbol)]
            unsafe extern "C" fn call(a: Word, b: Word, c: Word) -> Word {
                // SAFETY: lowering supplies the rooted words for this operation.
                crate::finish(unsafe { execute(Op::$op, a, b, c) }, 0)
            }
        };)*
    };
}
imre_ast::document_operations!(export_operations);

// Inline into each export so that branches for other operations disappear.
#[inline(always)]
unsafe fn execute(op: Op, a: Word, b: Word, c: Word) -> Result<Word, Error> {
    // SAFETY: the operation determines the concrete ABI types for raw inputs.
    unsafe {
        let object = |word: Word| object(word as *const Object);
        let doc = |word| Value::read(object(word));
        let str_ = |word| &*(word as *const Str);
        let ptr = |v: crate::ObjectOwner| crate::ObjectOwner::into_raw(v) as Word;
        Ok(match op {
            Op::Null => Value::Null.word(),
            Op::EmptyMap => Value::table(std::iter::empty())?.word(),
            Op::EmptyList => Value::array(std::iter::empty())?.word(),
            Op::FromStr => Value::String(crate::StrOwner::acquire_word(a).into()).word(),
            Op::FromBool => Value::Bool(a != 0).word(),
            Op::FromInt => Value::Integer((*Int::borrow(a)).clone()).word(),
            Op::FromFloat => Value::Float(f64::from_bits(a as u64)).word(),
            Op::ParseJson => {
                let owner = || StrOwner::acquire_word(a);
                super::reject_text_bom(str_(a), owner)?;
                Value::parse_json(str_(a), || Some(owner()))?.word()
            }
            Op::ParseJsonBytes => {
                let bytes = crate::acquire_bytes(a);
                let text = super::super::binary::decode(&bytes)?;
                Value::parse_json(&text, || {
                    Str::try_new(text.as_ref()).ok().map(StrOwner::new)
                })?
                .word()
            }
            Op::FromJson => object(a).0.with(|s| {
                let Storage::Json(view) = s else {
                    unreachable!()
                };
                Value::from_json(view, 0).map(Value::word)
            })?,
            Op::WrapList => Value::Array(crate::ObjectOwner::acquire_word(a)).word(),
            Op::WrapMap => Value::Table(crate::ObjectOwner::acquire_word(a)).word(),
            Op::MapView => ptr(doc(a).map()?),
            Op::ListView => ptr(doc(a).list()?),
            Op::AsStr => {
                let Value::String(s) = doc(a) else {
                    return Err(Error::new(Kind::TypeError, "expected a document string"));
                };
                StrOwner::into_raw(s.into()) as Word
            }
            Op::RequireMap | Op::RequireList => {
                if op == Op::RequireMap {
                    doc(a).map()?;
                } else {
                    doc(a).list()?;
                }
                ptr(crate::ObjectOwner::acquire_word(a))
            }
            Op::IsNull => Word::from(matches!(doc(a), Value::Null)),
            Op::IsMap => Word::from(matches!(doc(a), Value::Table(_))),
            Op::IsList => Word::from(matches!(doc(a), Value::Array(_))),
            Op::IsStr => Word::from(matches!(doc(a), Value::String(_))),
            Op::Repr => {
                let mut repr = String::new();
                doc(a)
                    .view()?
                    .try_write_repr(&mut crate::objects::values::ReprWriter(&mut repr))?;
                crate::checked_owned_str(Str::from(repr))? as Word
            }
            Op::Truth => Word::from(doc(a).truth()),
            Op::ParseToml => {
                let parsed = DeTable::parse(str_(a))
                    .map_err(|e| Error::new(Kind::TomlDecodeError, e.to_string()))?;
                Value::from_toml(&DeValue::Table(parsed.into_inner()))?.word()
            }
            Op::DumpToml | Op::WriteToml => {
                let view = doc(a).view()?;
                let mut text = String::new();
                let result = view.table(view.index, "", false, &mut text);
                if op == Op::WriteToml {
                    object(b).0.with_mut(|s| {
                        let Storage::File(f) = s else { unreachable!() };
                        f.write_bytes(text.as_bytes())
                    })?;
                }
                result?;
                if op == Op::DumpToml {
                    StrOwner::into_raw(
                        StrOwner::try_new(Str::from(text)).map_err(|_| Error::allocation())?,
                    ) as Word
                } else {
                    0
                }
            }
            Op::UpdateMap => {
                let target = doc(a).map()?;
                let source = doc(b).map()?;
                for (key, val) in Value::items(&source) {
                    dict_set(
                        crate::ObjectOwner::as_ptr(&target),
                        StrOwner::as_ptr(&key) as Word,
                        crate::ObjectOwner::as_ptr(&val) as Word,
                    )?;
                }
                ptr(crate::ObjectOwner::acquire_word(a))
            }
            // pop(key, default) and setdefault(key, default) both probe
            // after evaluating the default, which may have changed this map.
            Op::PopDefault | Op::SetDefault => {
                let value = doc(a);
                if op == Op::PopDefault && matches!(value, Value::Array(_)) {
                    return Err(Error::new(
                        Kind::TypeError,
                        "pop expected at most 1 argument, got 2",
                    ));
                }
                let target = value.map()?;
                let map = crate::ObjectOwner::as_ptr(&target);
                if let Some(old) = try_lookup(map, b)? {
                    if op == Op::PopDefault {
                        imre_dict_delete(map, b);
                    }
                    old.into_word()
                } else {
                    if op == Op::SetDefault {
                        doc(c).check_acyclic(&target)?;
                        dict_set(map, b, c)?;
                    }
                    ptr(crate::ObjectOwner::acquire_word(c))
                }
            }
            Op::ReplaceItems => {
                let target = doc(b).list()?;
                let values = Value::elements(object(a));
                for value in &values {
                    Value::read(value).check_acyclic(&target)?;
                }
                let old = target.0.with_mut(|s| {
                    let words = s.concrete_sequence_mut();
                    let new = values
                        .into_iter()
                        .map(|v| crate::ObjectOwner::into_raw(v) as Word)
                        .collect();
                    let old = std::mem::replace(&mut words.values, new);
                    words.update_header();
                    old
                });
                for word in old {
                    drop(crate::ObjectOwner::from_raw(word as *const Object));
                }
                0
            }
            Op::SetItem => {
                let target = doc(b).item_target(true)?;
                doc(a).check_acyclic(&target)?;
                dict_set(crate::ObjectOwner::as_ptr(&target), c, a)?;
                0
            }
            Op::BoxNullMap => Value::table(
                object(a)
                    .0
                    .with(|s| s.dictionary().document_null_keys())
                    .into_iter()
                    .map(|s| Ok((s, Value::Null.object()))),
            )?
            .word(),
            Op::FreezeMap => doc(a).view()?.into_handle() as Word,
            Op::ParseTomllib => View::try_handle(Storage::Json(tomllib_view(str_(a))?))? as Word,
            // Resolve the method before the caller evaluates its arguments.
            Op::GetReceiver | Op::SetDefaultReceiver | Op::ItemsReceiver | Op::PopReceiver => {
                let value = doc(a);
                if !(matches!(value, Value::Table(_))
                    || op == Op::PopReceiver && matches!(value, Value::Array(_)))
                {
                    let kind = match value {
                        Value::Array(_) => "list",
                        scalar => scalar.scalar_node()?.kind(),
                    };
                    let method = match op {
                        Op::GetReceiver => "get",
                        Op::SetDefaultReceiver => "setdefault",
                        Op::ItemsReceiver => "items",
                        _ => "pop",
                    };
                    return Err(Error::new(
                        Kind::AttributeError,
                        format!("'{kind}' object has no attribute '{method}'"),
                    ));
                }
                ptr(crate::ObjectOwner::acquire_word(a))
            }
            Op::EqualsStr => Word::from(matches!(doc(a), Value::String(text) if text.as_str() == str_(b))),
            Op::GetItem => {
                let target = doc(a).item_target(false)?;
                crate::objects::mappings::imre_dict_get(crate::ObjectOwner::as_ptr(&target), b)
            }
            Op::ContainsStr => Word::from(match doc(b) {
                Value::Table(t) => {
                    crate::objects::mappings::imre_dict_contains(crate::ObjectOwner::as_ptr(&t), a)
                        != 0
                }
                Value::String(s) => s.contains(str_(a).as_str()),
                Value::Array(t) => t.0.with(|s| {
                    s.sequence_storage()
                        .values
                        .iter()
                        .any(|&item| matches!(doc(item), Value::String(text) if text.as_str() == str_(a)))
                }),
                scalar => {
                    return Err(Error::new(
                        Kind::TypeError,
                        format!(
                            "argument of type '{}' is not a container or iterable",
                            scalar.scalar_node()?.kind()
                        ),
                    ));
                }
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tomllib_view_preserves_order_and_validates_unread_values() {
        let view = tomllib_view("z = 2\na = ['text', false, 2026-01-02]")
            .ok()
            .expect("mixed TOML array");
        let Node::Object(fields) = &view.nodes[view.index] else {
            panic!()
        };
        assert_eq!(fields[0].0, "z");
        assert_eq!(fields[1].0, "a");
        let Node::Array(items) = &view.nodes[fields[1].1] else {
            panic!()
        };
        assert!(matches!(view.nodes[items[0]], Node::String(_)));
        assert!(matches!(view.nodes[items[1]], Node::Bool(false)));
        assert!(matches!(view.nodes[items[2]], Node::Datetime(_)));
        for data in ["z = 2\na = {q = 1,}", "z = 2\na = 04:10"] {
            assert!(tomllib_view(data).is_err_and(|e| e.is_kind(Kind::TomlDecodeError)));
        }
    }

    #[test]
    fn cycle_check_traverses_deep_shared_children_once() {
        let mut owners = vec![Words::new(5).into_object()];
        for _ in 0..8192 {
            let child = Value::Array(owners.last().unwrap().clone()).object();
            let mut parent = Words::new(5);
            parent
                .values
                .push(crate::ObjectOwner::into_raw(child.clone()) as Word);
            parent
                .values
                .push(crate::ObjectOwner::into_raw(child) as Word);
            owners.push(parent.into_object());
        }
        let root = Value::Array(owners.last().unwrap().clone());
        assert!(root.check_acyclic(&Words::new(5).into_object()).is_ok());
        assert!(root.check_acyclic(&owners[0]).is_err());
        drop(root);
        // Release parents before their independently rooted children.
        while owners.pop().is_some() {}
    }

    #[test]
    fn shared_children_reuse_the_same_snapshot_node() {
        let mut value = Value::array(std::iter::empty()).ok().expect("empty array");
        for _ in 0..22 {
            let child = value.object();
            value = Value::array([child.clone(), child].into_iter().map(Ok))
                .ok()
                .expect("two children");
        }
        let Ok(view) = value.view() else {
            panic!("shallow shared graph must fit")
        };
        let nodes = &*view.nodes;
        assert_eq!(nodes.len(), 23);
        for node in &nodes[1..] {
            assert!(matches!(node, Node::Array(items) if items.len() == 2 && items[0] == items[1]));
        }
    }

    #[test]
    fn a_shorter_cached_path_cannot_hide_excess_depth() {
        let mut shared = Value::Null;
        for _ in 0..80 {
            shared = Value::array(std::iter::once(Ok(shared.object())))
                .ok()
                .expect("one child");
        }
        let shared = shared.object();
        let mut long = shared.clone();
        for _ in 0..60 {
            long = Value::array(std::iter::once(Ok(long)))
                .ok()
                .expect("one child")
                .object();
        }
        let root = Value::array([shared, long].into_iter().map(Ok))
            .ok()
            .expect("two children");
        assert!(root.view().is_err());
    }

    #[test]
    fn mutable_snapshot_checks_container_depth() {
        let mut value = Value::Null;
        for _ in 0..super::super::super::MAX_DEPTH {
            value = Value::array(std::iter::once(Ok(value.object())))
                .ok()
                .expect("one child");
        }
        assert!(value.view().is_ok());
        let too_deep = Value::table(std::iter::once(Ok((
            StrOwner::new(Str::new("child")),
            value.object(),
        ))))
        .ok()
        .expect("one field");
        assert!(too_deep.view().is_err());
    }
}
