//! Native ownership boundary for Python syntax. Handles retain the file,
//! never individual children. Only reflection materializes field views.
use super::records::tuples::tuple_from_words;
use super::words::{OwnedWord, WordKind, Words};
use super::{Error, Int, Kind, Object, Storage, StorageCell, Str, object};
use crate::{ObjectOwner, StrOwner, Word, shared::Shared};
use imre_ast::python_ast::{
    self as ast, Arena, AstOp as Op, Literal, Mode, Node, NodeId, Options, Value,
};
use std::cell::RefCell;

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone)]
pub(super) struct View {
    file: Shared<RefCell<Arena>>,
    node: NodeId,
    slot: Slot,
}

#[derive(Clone)]
enum Slot {
    Node,
    Field(u8),
    Item(u8, u32),
    Integer(i64),
    Large(Shared<Literal>),
    Names(ast::Metadata),
    Absent,
    // An optional attribute can be cleared after a read. Its old string
    // still belongs to the reader, independently of subsequent updates.
    Text(StrOwner),
}

fn missing_on(kind: ast::Kind, field: &str) -> Error {
    Error::new(
        Kind::AttributeError,
        format!("'{}' object has no attribute '{field}'", kind.schema().name),
    )
}

fn missing(field: &str) -> Error {
    Error::new(
        Kind::AttributeError,
        format!("AST node has no attribute '{field}'"),
    )
}
fn wrong(message: &'static str) -> Error {
    Error::new(Kind::TypeError, message)
}

fn integer_field(value: Value<'_>, optional: bool) -> Result<Word> {
    match value {
        Value::Integer(n) => Ok(Int::from(n).into_raw()),
        Value::Literal(Literal::BigInteger(n)) => Ok(Int::new((**n).clone()).into_raw()),
        Value::None if optional => Ok(0),
        _ => Err(wrong("expected integer field")),
    }
}

fn owned_text(text: impl Into<Str>) -> Result<StrOwner> {
    StrOwner::try_new(text.into()).map_err(|_| Error::allocation())
}
fn text(text: impl Into<Str>) -> Result<Word> {
    Ok(StrOwner::into_raw(owned_text(text)?) as Word)
}

fn object_word(storage: Storage) -> Result<Word> {
    let object =
        ObjectOwner::try_new(Object(StorageCell::new(storage))).map_err(|_| Error::allocation())?;
    Ok(ObjectOwner::into_raw(object) as Word)
}

fn list(len: usize, kind: u32, values: impl Iterator<Item = Result<Word>>) -> Result<Word> {
    let mut storage = Words::new(kind);
    storage
        .values
        .try_reserve_exact(len)
        .map_err(|_| Error::allocation())?;
    for value in values {
        storage.values.push(value?);
    }
    Ok(ObjectOwner::into_raw(storage.into_object()) as Word)
}

fn names(kind: ast::Kind, key: ast::Metadata) -> Result<Word> {
    let names = key.names(kind);
    let mut values = Vec::with_capacity(names.len());
    for &field in names {
        let name = text(field)?;
        // SAFETY: text() transferred exactly one owned string word.
        values.push(unsafe { OwnedWord::from_owned(name, WordKind::STR) });
    }
    Ok(tuple_from_words(values.into_iter())?.into_word())
}

fn parse(source: &str, filename: &str, mode: &str, minor: i64, comments: bool) -> Result<Word> {
    let mode = match mode {
        "exec" => Mode::Exec,
        "eval" => Mode::Eval,
        "single" => Mode::Single,
        _ => {
            return Err(Error::new(
                Kind::ValueError,
                "expected 'exec', 'eval' or 'single'",
            ));
        }
    };
    let feature_minor = if minor < 0 {
        14
    } else {
        u8::try_from(minor)
            .map_err(|_| Error::new(Kind::OverflowError, "feature version out of range"))?
    };
    let file = ast::parse(
        source,
        Options {
            mode,
            feature_minor,
            type_comments: comments,
        },
    )
    .map_err(|error| {
        let start = error.range.start().to_usize().min(source.len());
        let prefix = &source[..source.floor_char_boundary(start)];
        let preceding = prefix.rfind(['\n', '\r']).map_or(0, |i| i + 1);
        let offset = prefix[preceding..].chars().count() as i64 + 1;
        let line = prefix[..preceding].lines().count() as i64 + 1;
        let text = source[preceding..]
            .split_inclusive('\n')
            .next()
            .unwrap_or_default();
        Error::syntax_issue(
            Kind::SyntaxError,
            imre_ast::tokenizer::Issue {
                kind: "SyntaxError",
                message: error.message,
                line,
                offset,
                text: Some(text.to_owned()),
            },
            filename,
        )
    })?;
    let node = file.root().id();
    let file = Shared::try_new(RefCell::new(file)).map_err(|_| Error::allocation())?;
    View {
        file,
        node,
        slot: Slot::Node,
    }
    .word()
}

impl View {
    fn read(obj: &Object) -> Self {
        // SAFETY: only the typed ABI creates these handles. No storage
        // reference escapes and cloning the owner cannot invoke callbacks.
        unsafe {
            obj.0.with(|storage| match storage {
                Storage::Syntax(view) => view.clone(),
                _ => unreachable!("expected syntax handle"),
            })
        }
    }

    fn word(self) -> Result<Word> {
        object_word(Storage::Syntax(self))
    }

    fn node_word(&self, node: Node<'_>) -> Result<Word> {
        Self {
            file: self.file.clone(),
            node: node.id(),
            slot: Slot::Node,
        }
        .word()
    }

    fn select(&self, value: Value<'_>, path: Slot) -> Result<Word> {
        let slot = match value {
            Value::Node(node) => return self.node_word(node),
            Value::Text(s) => Slot::Text(owned_text(s)?),
            Value::Integer(n) => Slot::Integer(n),
            Value::Literal(Literal::BigInteger(n)) => Slot::Large(
                Shared::try_new(Literal::BigInteger(n.clone())).map_err(|_| Error::allocation())?,
            ),
            Value::Names(_, key) => Slot::Names(key),
            Value::None => Slot::Absent,
            _ => path,
        };
        Self {
            file: self.file.clone(),
            node: self.node,
            slot,
        }
        .word()
    }

    fn resolve<'a>(&'a self, file: &'a Arena) -> Value<'a> {
        let node = file.view(self.node.get()).expect("checked arena node");
        match &self.slot {
            Slot::Node => Value::Node(node),
            Slot::Integer(n) => Value::Integer(*n),
            Slot::Large(value) => Value::Literal(value),
            Slot::Names(key) => Value::Names(node.kind(), *key),
            Slot::Absent => Value::None,
            Slot::Field(i) => node.parsed_at(*i as usize).expect("checked field"),
            Slot::Item(i, j) => {
                let Some(Value::List(list)) = node.parsed_at(*i as usize) else {
                    unreachable!("checked list")
                };
                list.get(*j as usize).expect("checked list index")
            }
            Slot::Text(s) => Value::Text(s.as_str()),
        }
    }

    pub(super) fn representation(&self) -> Result<Str> {
        repr(self.resolve(&self.file.borrow()))
    }

    pub(super) fn class_name(&self) -> &'static str {
        class_name(self.resolve(&self.file.borrow()))
    }

    // Cross an explicit object boundary using the same closed scalar tags
    // as native expressions. The syntax arena stores no per-field objects.
    fn materialize(&self, value: Value<'_>) -> Result<Word> {
        let (tag, word) = match value {
            Value::None | Value::Literal(Literal::None) => (0, 0),
            Value::Integer(n) => (2, Int::from(n).into_raw()),
            Value::Text(s) => (3, text(s)?),
            Value::Literal(Literal::Text(s)) => (3, text(s.as_ref())?),
            Value::Literal(Literal::Integer(n)) => (2, Int::new((*n).into()).into_raw()),
            Value::Literal(Literal::BigInteger(n)) => (2, Int::new((**n).clone()).into_raw()),
            Value::Literal(Literal::Boolean(v)) => (1, Word::from(*v)),
            Value::Literal(Literal::Float(f)) => (7, f.to_bits() as Word),
            Value::Literal(Literal::Bytes(b)) => (
                8,
                crate::BytesOwner::into_raw(super::bytes::try_copied_bytes(b)?) as Word,
            ),
            Value::List(_) => (5, self.elements(value)?),
            Value::Names(kind, key) => (6, names(kind, key)?),
            // Nodes keep their arena identity. These literals have no
            // independent machine word in the scalar ABI.
            Value::Node(_) | Value::Literal(Literal::Imaginary(_) | Literal::Ellipsis) => {
                (5, self.clone().word()?)
            }
        };
        // SAFETY: each arm transfers one fresh owned word of the stated
        // representation, or a non-owning scalar with that representation.
        let owned = unsafe { OwnedWord::from_owned(word, WordKind::new(tag)) };
        object_word(Storage::ObjectValue(owned))
    }

    fn elements(&self, value: Value<'_>) -> Result<Word> {
        let (Slot::Field(field), Value::List(values)) = (&self.slot, value) else {
            return Err(wrong("expected a list field"));
        };
        list(
            values.len(),
            5,
            values
                .values()
                .enumerate()
                .map(|(i, item)| self.select(item, Slot::Item(*field, i as u32))),
        )
    }
}

fn class_name(value: Value<'_>) -> &'static str {
    match value {
        Value::None | Value::Literal(Literal::None) => "NoneType",
        Value::List(_) => "list",
        Value::Names(..) => "tuple",
        Value::Node(n) => n.kind().schema().name,
        Value::Text(_) | Value::Literal(Literal::Text(_)) => "str",
        Value::Integer(_) | Value::Literal(Literal::Integer(_) | Literal::BigInteger(_)) => "int",
        Value::Literal(Literal::Float(_)) => "float",
        Value::Literal(Literal::Imaginary(_)) => "complex",
        Value::Literal(Literal::Boolean(_)) => "bool",
        Value::Literal(Literal::Ellipsis) => "ellipsis",
        Value::Literal(Literal::Bytes(_)) => "bytes",
    }
}

fn repr(value: Value<'_>) -> Result<Str> {
    render(value, 3, false)
}

// CPython 3.14 bounds AST.__repr__ at three node levels and shows the
// endpoints of long sequence fields. A list on its own shows every item.
fn render(value: Value<'_>, depth: u8, abbreviate: bool) -> Result<Str> {
    Ok(match value {
        Value::None | Value::Literal(Literal::None) => Str::new("None"),
        Value::Text(s) => super::exceptions::string_repr(s),
        Value::Integer(n) => Str::from(n.to_string()),
        Value::Names(kind, key) => {
            // The generated schema contains only identifier spellings.
            let names = key.names(kind);
            let mut out = String::from("(");
            for (i, name) in names.iter().enumerate() {
                if i != 0 {
                    out.push_str(", ");
                }
                out.push('\'');
                out.push_str(name);
                out.push('\'');
            }
            if names.len() == 1 {
                out.push(',');
            }
            out.push(')');
            Str::from(out)
        }
        Value::Literal(lit) => match lit {
            Literal::Text(s) => super::exceptions::string_repr(s),
            Literal::Bytes(b) => super::bytes::repr(b)?,
            Literal::Boolean(b) => Str::new(if *b { "True" } else { "False" }),
            Literal::Integer(i) => Str::from(i.to_string()),
            Literal::BigInteger(i) => Str::from(i.to_string()),
            Literal::Float(f) => imre_ast::numbers::float_repr(*f),
            Literal::Imaginary(f) => imre_ast::numbers::complex_repr(0.0, *f).into(),
            Literal::Ellipsis => Str::new("Ellipsis"),
            Literal::None => unreachable!(),
        },
        Value::Node(node) => {
            let mut result = String::from(node.kind().schema().name);
            if depth == 0 {
                result.push_str("(...)");
            } else {
                result.push('(');
                // repr requests every declared field. ast.iter_fields, in
                // contrast, skips required fields deleted from the instance.
                for (i, &name) in node.kind().schema().field_names.iter().enumerate() {
                    let field = node.at(i).ok_or_else(|| missing_on(node.kind(), name))?;
                    if i != 0 {
                        result.push_str(", ");
                    }
                    result.push_str(name);
                    result.push('=');
                    result.push_str(render(field, depth - 1, true)?.as_str());
                }
                result.push(')');
            }
            Str::from(result)
        }
        Value::List(items) => {
            let mut result = String::from("[");
            let short = abbreviate && items.len() > 2;
            for i in 0..if short { 2 } else { items.len() } {
                if i != 0 {
                    result.push_str(if short { ", ..., " } else { ", " });
                }
                let index = if short && i == 1 { items.len() - 1 } else { i };
                let item = items.get(index).expect("checked sequence index");
                result.push_str(render(item, depth, false)?.as_str());
            }
            result.push(']');
            Str::from(result)
        }
    })
}

macro_rules! export_operations {
    ($($op:ident => $symbol:expr,)*) => {
        $(const _: () = {
            #[unsafe(export_name = $symbol)]
            unsafe extern "C" fn call(a:Word,b:Word,c:Word,d:Word,e:Word)->Word{
                // SAFETY: lowering supplies the rooted operands for this operation.
                crate::finish(unsafe{execute(Op::$op,a,b,c,d,e)},0)
            }
        };)*
    };
}
imre_ast::python_ast_operations!(export_operations);

#[inline(always)]
unsafe fn execute(op: Op, a: Word, b: Word, c: Word, d: Word, e: Word) -> Result<Word> {
    // SAFETY: each operation has a fixed ABI, with all operands kept live
    // until return. Copies of views own their file before any mutation.
    unsafe {
        let string = |w: Word| (&*(w as *const Str)).as_str();
        let int = |w: Word| {
            Int::borrow(w)
                .as_small()
                .ok_or_else(|| Error::new(Kind::OverflowError, "integer out of range"))
        };
        let read = |w: Word| View::read(object(w as *const Object));
        if op == Op::Parse {
            return parse(string(a), string(b), string(c), int(d)?, e != 0);
        }
        if op == Op::Version {
            if int(a)? != 3 {
                return Err(Error::new(Kind::AssertionError, "major version must be 3"));
            }
            return Ok(Int::from(int(b)?).into_raw());
        }
        let view = read(a);
        if op == Op::AsNode {
            if !matches!(view.slot, Slot::Node) {
                return Err(wrong("expected AST node"));
            }
            ObjectOwner::increment_strong_count(a as *const Object);
            return Ok(a);
        }
        if op == Op::Same {
            let other = read(b);
            return Ok(Word::from(
                matches!(view.slot, Slot::Node)
                    && matches!(other.slot, Slot::Node)
                    && view.node == other.node
                    && Shared::ptr_eq(&view.file, &other.file),
            ));
        }
        if matches!(op, Op::SetNone | Op::SetText | Op::SetInt | Op::Delete) {
            if !matches!(view.slot, Slot::Node) {
                return Err(wrong("expected an AST node"));
            }
            let name = string(b);
            let edit = match op {
                Op::SetText => ast::Edit::Text(string(c).into()),
                Op::SetInt => {
                    let number = Int::borrow(c);
                    if let Some(n) = number.to_i64() {
                        ast::Edit::Integer(n)
                    } else {
                        ast::Edit::BigInteger(Box::new(number.big().into_owned()))
                    }
                }
                Op::SetNone => ast::Edit::None,
                Op::Delete => ast::Edit::Delete,
                _ => unreachable!(),
            };
            let mut file = view.file.borrow_mut();
            return match file.edit(view.node, name, edit) {
                Ok(()) => Ok(0),
                Err(ast::EditError::Missing) => Err(missing_on(
                    file.view(view.node.get()).expect("live node").kind(),
                    name,
                )),
                Err(ast::EditError::Incompatible) => Err(wrong("incompatible AST field type")),
                Err(ast::EditError::Capacity) => Err(Error::allocation()),
            };
        }
        let file = view.file.borrow();
        let value = view.resolve(&file);
        let node = || {
            if let Value::Node(n) = value {
                Ok(n)
            } else {
                Err(wrong("expected an AST node"))
            }
        };
        let field = || {
            let node = node()?;
            let index = int(b)? as usize;
            let name = node
                .kind()
                .schema()
                .field_names
                .get(index)
                .ok_or_else(|| missing("field"))?;
            node.at(index).ok_or_else(|| missing_on(node.kind(), name))
        };
        match op {
            Op::ClassName => text(class_name(value)),
            Op::Fields => names(node()?.kind(), ast::Metadata::Fields),
            Op::Attributes => names(node()?.kind(), ast::Metadata::Attributes),
            Op::Has => Ok(Word::from(node()?.attribute(string(b)).is_some())),
            Op::Get | Op::GetDefaultNone | Op::GetDefaultText | Op::GetDefaultInt => {
                let name = string(b);
                let node = node()?;
                let Some((attribute, selected)) = node.lookup(name) else {
                    // All three arguments have already run. The default
                    // applies only to absence, never a stored or inherited None.
                    let large;
                    let fallback = match op {
                        Op::GetDefaultNone => Value::None,
                        Op::GetDefaultText => Value::Text(string(c)),
                        Op::GetDefaultInt => {
                            let number = Int::borrow(c);
                            if let Some(n) = number.to_i64() {
                                Value::Integer(n)
                            } else {
                                large = Literal::BigInteger(Box::new(number.big().into_owned()));
                                Value::Literal(&large)
                            }
                        }
                        _ => return Err(missing_on(node.kind(), name)),
                    };
                    return view.select(fallback, Slot::Absent);
                };
                let path = match attribute {
                    ast::Attribute::Field(index) => Slot::Field(index as u8),
                    // Metadata and positions are captured by value.
                    ast::Attribute::Metadata(_) | ast::Attribute::Location(_) => Slot::Absent,
                };
                view.select(selected, path)
            }
            Op::PositionOrInt | Op::OptionalPositionOrInt => {
                if let Some(value) = node()?.attribute(string(b)) {
                    integer_field(value, op == Op::OptionalPositionOrInt)
                } else {
                    Ok((*Int::borrow(c)).clone().into_raw())
                }
            }
            Op::Position | Op::OptionalPosition => {
                let name = ast::LOCATION_NAMES
                    .get(int(b)? as usize)
                    .ok_or_else(|| missing("location"))?;
                let node = node()?;
                integer_field(
                    node.attribute(name)
                        .ok_or_else(|| missing_on(node.kind(), name))?,
                    op == Op::OptionalPosition,
                )
            }
            Op::ReadNode => match field()? {
                Value::Node(child) => view.node_word(child),
                Value::None => Ok(0),
                _ => Err(wrong("expected node field")),
            },
            Op::ReadNodes | Op::ReadTexts => {
                let Value::List(items) = field()? else {
                    return Err(wrong("expected sequence of fields"));
                };
                if op == Op::ReadNodes {
                    list(
                        items.len(),
                        5,
                        items.values().map(|v| match v {
                            Value::Node(n) => view.node_word(n),
                            _ => Err(wrong("expected a list of nodes")),
                        }),
                    )
                } else {
                    list(
                        items.len(),
                        3,
                        items.values().map(|v| match v {
                            Value::Text(s) => text(s),
                            _ => Err(wrong("expected a list of strings")),
                        }),
                    )
                }
            }
            Op::ReadText | Op::ReadOptionalText => match field()? {
                Value::Text(s) => text(s),
                Value::None if op == Op::ReadOptionalText => Ok(0),
                _ => Err(wrong("expected text field")),
            },
            Op::ReadInt | Op::ReadOptionalInt => integer_field(field()?, op == Op::ReadOptionalInt),
            Op::IsNode => {
                let base = ast::Kind::ALL[int(b)? as usize];
                Ok(Word::from(
                    matches!(value,Value::Node(n) if n.kind().is_a(base)),
                ))
            }
            Op::IsList => Ok(Word::from(matches!(value, Value::List(_)))),
            Op::IsNone => Ok(Word::from(matches!(
                value,
                Value::None | Value::Literal(Literal::None)
            ))),
            Op::IsStr => Ok(Word::from(class_name(value) == "str")),
            Op::IsInt => Ok(Word::from(matches!(class_name(value), "int" | "bool"))),
            Op::IsBool => Ok(Word::from(class_name(value) == "bool")),
            Op::IsFloat => Ok(Word::from(class_name(value) == "float")),
            Op::IsBytes => Ok(Word::from(class_name(value) == "bytes")),
            Op::AsText => match value {
                Value::Text(s) => text(s),
                Value::Literal(Literal::Text(s)) => text(s.as_ref()),
                _ => Err(wrong("expected str")),
            },
            Op::AsInt => Ok(match value {
                Value::Integer(n) => Int::from(n),
                Value::Literal(Literal::Integer(n)) => Int::new((*n).into()),
                Value::Literal(Literal::BigInteger(n)) => Int::new((**n).clone()),
                Value::Literal(Literal::Boolean(v)) => Int::from(i64::from(*v)),
                _ => return Err(wrong("expected int")),
            }
            .into_raw()),
            Op::Elements => view.elements(value),
            Op::AsObject => view.materialize(value),
            Op::Repr => text(repr(value)?),
            Op::Parse
            | Op::Version
            | Op::AsNode
            | Op::Same
            | Op::SetText
            | Op::SetInt
            | Op::SetNone
            | Op::Delete => unreachable!(),
        }
    }
}
