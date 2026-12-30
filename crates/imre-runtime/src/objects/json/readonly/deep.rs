//! Decode standard JSON in postorder without recursing on the Rust stack.
//! Frames contain arena indices, so errors and discarded results unwind iteratively too.
use crate::StrOwner;
use crate::Word;
use std::rc::Rc;

use super::super::ArenaHint;
use super::super::matcher::Markers;
use super::super::syntax::{self, Cursor, Failure};
use super::keys::FieldArena;
use super::{Error, KeyMemo, Kind, Node, Nodes, Object, Str, View, Words, number};

// Imre has one decoder. CPython's pure scanner counts Python calls and its C
// scanner checks the native stack, so their platform-dependent boundaries differ.
const MAX_OPEN_CONTAINERS: usize = 50_000;

enum Frame {
    Array(Vec<usize>),
    Object { start: usize, key: Option<Str> },
}

impl Frame {
    fn close(&self) -> u8 {
        match self {
            Self::Array(_) => b']',
            Self::Object { .. } => b'}',
        }
    }

    fn key<const PLAIN: bool>(&mut self, cursor: &mut Cursor<'_>) -> Result<(), Problem> {
        if let Self::Object { key, .. } = self {
            if cursor.peek() != Some(b'"') {
                return Err((
                    cursor.pos,
                    "Expecting property name enclosed in double quotes",
                )
                    .into());
            }
            *key = Some(string::<PLAIN>(cursor)?);
            cursor.space();
            if cursor.peek() != Some(b':') {
                return Err((cursor.pos, "Expecting ':' delimiter").into());
            }
            cursor.pos += 1;
            cursor.space();
        }
        Ok(())
    }

    fn add(&mut self, value: usize, fields: &mut FieldArena) -> Result<(), Problem> {
        match self {
            Self::Array(items) => push(items, value),
            Self::Object { key, .. } => push(
                &mut fields.pending,
                (key.take().expect("parsed key"), value),
            ),
        }
    }

    fn finish(self, fields: &mut FieldArena) -> Result<Node, Problem> {
        Ok(match self {
            Self::Array(items) => Node::Array(items),
            Self::Object { start, .. } => Node::Object(fields.close(start)?),
        })
    }
}

enum Problem {
    Syntax(Failure),
    String(usize, serde_json::Error),
    Parse(Error),
}

impl From<allocator_api2::alloc::AllocError> for Problem {
    fn from(_: allocator_api2::alloc::AllocError) -> Self {
        Self::Parse(Error::allocation())
    }
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self::Syntax(failure)
    }
}

#[inline]
fn push<T>(items: &mut Vec<T>, value: T) -> Result<(), Problem> {
    items
        .try_reserve(1)
        .map_err(|_| Problem::Parse(Error::allocation()))?;
    items.push(value);
    Ok(())
}

/// Scan one unescaped string. A compact document or a validated span
/// already excludes escapes and forbidden controls. For general input
/// stop at either, leaving the original decoder to validate or diagnose it.
#[inline]
fn plain_string<'a, const PLAIN: bool>(
    cursor: &mut Cursor<'a>,
    marks: &mut Markers,
) -> Option<&'a str> {
    debug_assert_eq!(cursor.peek(), Some(b'"'));
    cursor.pos += 1;
    let start = cursor.pos;
    if PLAIN {
        cursor.pos += memchr::memchr(b'"', &cursor.source.as_bytes()[start..])?;
    } else {
        marks.scan(cursor)?;
        if cursor.peek() != Some(b'"') {
            return None;
        }
    }
    let token = &cursor.source[start..cursor.pos];
    cursor.pos += 1;
    Some(token)
}

/// Write scalar fields straight to their final arena span. Commit a field
/// only after checking its delimiter. On a nested value, escape, long number
/// or malformed token the frame parser resumes at the original key.
fn leaf_fields<const PLAIN: bool>(
    cursor: &mut Cursor<'_>,
    nodes: &mut Vec<Node>,
    fields: &mut FieldArena,
    digit_limit: u32,
) -> Result<Option<Node>, Problem> {
    let first = fields.entries.len();
    let mut candidate = Cursor {
        source: cursor.source,
        pos: cursor.pos,
    };
    let mut marks = Markers::default();
    while candidate.peek() == Some(b'"') {
        let Some(key) = plain_string::<PLAIN>(&mut candidate, &mut marks) else {
            break;
        };
        candidate.space();
        if candidate.peek() != Some(b':') {
            break;
        }
        candidate.pos += 1;
        candidate.space();
        let value = match candidate.peek() {
            Some(b'"') => {
                let Some(s) = plain_string::<PLAIN>(&mut candidate, &mut marks) else {
                    break;
                };
                let text = Str::try_new(s).map_err(|_| Problem::Parse(Error::allocation()))?;
                Node::string(StrOwner::try_new(text)?)
            }
            Some(first @ b'0'..=b'9') => {
                let Some((digits, value)) =
                    crate::short_decimal(candidate.source.as_bytes(), candidate.pos)
                else {
                    break;
                };
                if (digits > 1 && first == b'0')
                    || (digit_limit != 0 && digits > digit_limit as usize)
                {
                    break;
                }
                candidate.pos += digits;
                Node::Integer(crate::Int::from(value))
            }
            _ => break,
        };
        candidate.space();
        let complete = match candidate.peek() {
            Some(b',') => {
                candidate.pos += 1;
                candidate.space();
                if candidate.peek() != Some(b'"') {
                    break;
                }
                false
            }
            Some(b'}') => {
                candidate.pos += 1;
                true
            }
            _ => break,
        };
        let key = Str::try_new(key).map_err(|_| Problem::Parse(Error::allocation()))?;
        push(&mut fields.entries, (key, nodes.len()))?;
        push(nodes, value)?;
        cursor.pos = candidate.pos;
        if complete {
            return Ok(Some(Node::Object(fields.span(first))));
        }
    }
    // An intervening child may install its own span before this object closes.
    fields
        .pending
        .try_reserve(fields.entries.len() - first)
        .map_err(|_| Problem::Parse(Error::allocation()))?;
    fields.pending.extend(fields.entries.drain(first..));
    Ok(None)
}

/// Upper bound for valid JSON. Each container adds at most one first
/// child and each comma another. Punctuation inside strings only adds slack.
fn node_bound(bytes: &[u8]) -> usize {
    1 + memchr::memchr_iter(b'{', bytes).count()
        + memchr::memchr_iter(b'[', bytes).count()
        + memchr::memchr_iter(b',', bytes).count()
}

/// Scan small records in place when the arena is bounded and strings
/// cannot contain escapes or illegal control characters. Large or dense
/// nested arrays keep their lazy spans.
pub(super) fn compact(text: &str) -> Option<ArenaHint> {
    let bytes = text.as_bytes();
    if !(4096..=128 * 1024).contains(&bytes.len()) || bytes[0] != b'{' {
        return None;
    }
    // Short, fixed-size blocks let LLVM count in vector byte lanes while
    // checking for escapes and controls in the same pass.
    let mut nodes = 1;
    for chunk in bytes.chunks(128) {
        let mut count = 0u8;
        let mut invalid = false;
        for &b in chunk {
            count += u8::from(matches!(b, b'{' | b'[' | b','));
            invalid |= b < 32 || b == b'\\';
        }
        if invalid {
            return None;
        }
        nodes += usize::from(count);
    }
    (nodes <= 2048).then_some(ArenaHint {
        nodes,
        fields: nodes,
    })
}

fn string<const PLAIN: bool>(cursor: &mut Cursor<'_>) -> Result<Str, Problem> {
    let start = cursor.pos;
    if PLAIN {
        // The entire document is free of escapes. Either the compact
        // scan or the validation of the deferred span ruled out controls.
        let rest = &cursor.source[start + 1..];
        let end = memchr::memchr(b'"', rest.as_bytes())
            .ok_or((start, "Unterminated string starting at"))?;
        cursor.pos += end + 2;
        return Str::try_new(&rest[..end]).map_err(|_| Problem::Parse(Error::allocation()));
    }
    cursor.pos += 1;
    Markers::default()
        .scan(cursor)
        .ok_or((start, "Unterminated string starting at"))?;
    if cursor.peek() == Some(b'"') {
        let content = &cursor.source[start + 1..cursor.pos];
        cursor.pos += 1;
        return Str::try_new(content).map_err(|_| Problem::Parse(Error::allocation()));
    }
    cursor.pos = start;
    serde_json::from_str::<String>(cursor.scalar()?)
        .map(Str::from)
        .map_err(|e| Problem::String(start, e))
}

const MAX_RESERVE: usize = 1 << 16;

pub(super) fn arena_hint(text: &str) -> ArenaHint {
    let sample = &text.as_bytes()[..text.len().min(MAX_RESERVE)];
    let nodes = node_bound(sample);
    let fields = if sample.contains(&b'{') { nodes } else { 0 };
    ArenaHint { nodes, fields }
}

/// Arrays of short records benefit from one pass through the document.
/// This density estimate only selects the decoder. The general lexer
/// checks every byte, including escapes, nesting and integer limits.
/// Keep very large documents and sparse arrays on the deferred path.
pub(super) fn records(text: &str) -> Option<ArenaHint> {
    let bytes = text.as_bytes();
    if !(4096..=1024 * 1024).contains(&bytes.len()) || bytes[0] != b'{' {
        return None;
    }
    let sample = &bytes[..bytes.len().min(8192)];
    if !sample.contains(&b'[') || memchr::memchr_iter(b'{', sample).nth(15).is_none() {
        return None;
    }
    Some(arena_hint(text))
}

/// Materialize an already validated span with the parent document's key
/// identities. Numeric limits were applied when the document was read.
pub(super) fn flat_array(text: &str, keys: &KeyMemo) -> Result<Option<View>, Error> {
    let bytes = text.as_bytes();
    // A nested array may itself need a deferred span.
    if memchr::memchr2(b'[', b'\\', &bytes[1..]).is_some() {
        return Ok(None);
    }
    let mut cursor = Cursor {
        source: text,
        pos: 0,
    };
    let nodes = parse::<true>(&mut cursor, arena_hint(text), keys, 0)
        .map_err(|problem| problem.finish(text, || None))?;
    Ok(Some(View {
        index: nodes.len() - 1,
        nodes: Nodes::Document(Rc::new(nodes)),
    }))
}

fn parse<const PLAIN: bool>(
    cursor: &mut Cursor<'_>,
    hint: ArenaHint,
    keys: &KeyMemo,
    digit_limit: u32,
) -> Result<Vec<Node>, Problem> {
    let mut frames = Vec::new();
    let mut nodes = Vec::new();
    let _ = nodes.try_reserve(hint.nodes.min(MAX_RESERVE));
    let mut fields = FieldArena::new(keys, hint.fields.min(MAX_RESERVE))?;
    loop {
        let mut node = match cursor.peek() {
            Some(open @ (b'[' | b'{')) => {
                if frames.len() >= MAX_OPEN_CONTAINERS {
                    return Err(Problem::Parse(Error::new(
                        Kind::RecursionError,
                        "maximum recursion depth exceeded",
                    )));
                }
                cursor.pos += 1;
                cursor.space();
                let start = fields.pending.len();
                if open == b'{'
                    && let Some(node) =
                        leaf_fields::<PLAIN>(cursor, &mut nodes, &mut fields, digit_limit)?
                {
                    node
                } else {
                    let mut frame = if open == b'[' {
                        Frame::Array(Vec::new())
                    } else {
                        Frame::Object { start, key: None }
                    };
                    if cursor.peek() != Some(frame.close()) {
                        frame.key::<PLAIN>(cursor)?;
                        push(&mut frames, frame)?;
                        continue;
                    }
                    cursor.pos += 1;
                    frame.finish(&mut fields)?
                }
            }
            Some(b'"') => {
                if !PLAIN
                    && let Some((value, len)) =
                        super::strings::JsonString::quoted(&cursor.source[cursor.pos..])
                            .map_err(Problem::Parse)?
                {
                    cursor.pos += len;
                    Node::String(value)
                } else {
                    Node::string(StrOwner::try_new(string::<PLAIN>(cursor)?)?)
                }
            }
            _ => match cursor.scalar()? {
                "true" => Node::Bool(true),
                "false" => Node::Bool(false),
                "null" => Node::Null,
                token => {
                    if digit_limit != 0
                        && token.len() > digit_limit as usize
                        && !token.contains(['.', 'e', 'E'])
                    {
                        let digits = token.strip_prefix('-').unwrap_or(token);
                        crate::integer_text::check_input_digits(digits, digit_limit)
                            .map_err(Problem::Parse)?;
                    }
                    number(token)
                }
            },
        };
        loop {
            let index = nodes.len();
            push(&mut nodes, node)?;
            let Some(frame) = frames.last_mut() else {
                fields.finish();
                return Ok(nodes);
            };
            cursor.space();
            frame.add(index, &mut fields)?;
            match cursor.peek() {
                Some(close) if close == frame.close() => {
                    cursor.pos += 1;
                    node = frames.pop().unwrap().finish(&mut fields)?;
                }
                Some(b',') => {
                    let comma = cursor.pos;
                    cursor.pos += 1;
                    cursor.space();
                    if cursor.peek() == Some(frame.close()) {
                        let message = match frame {
                            Frame::Array(_) => "Illegal trailing comma before end of array",
                            Frame::Object { .. } => "Illegal trailing comma before end of object",
                        };
                        return Err((comma, message).into());
                    }
                    frame.key::<PLAIN>(cursor)?;
                    break;
                }
                _ => return Err((cursor.pos, "Expecting ',' delimiter").into()),
            }
        }
    }
}

impl Problem {
    fn finish(self, text: &str, owner: impl FnOnce() -> Option<StrOwner>) -> Error {
        let (at, message) = match self {
            Problem::Parse(error) => return error,
            Problem::Syntax((at, message)) => (at, std::borrow::Cow::Borrowed(message)),
            Problem::String(start, error) => {
                let message = error.to_string();
                let message = message
                    .rsplit_once(" at line ")
                    .map_or(message.as_str(), |(msg, _)| msg);
                (
                    text.floor_char_boundary(start + error.column().saturating_sub(1)),
                    std::borrow::Cow::Owned(message.to_owned()),
                )
            }
        };
        owner().map_or_else(Error::allocation, |doc| syntax::at_error(doc, at, &message))
    }
}

pub(super) fn validated_nodes<const PLAIN: bool>(
    text: &str,
    owner: impl FnOnce() -> Option<StrOwner>,
    hint: ArenaHint,
) -> Result<Vec<Node>, Error> {
    let mut cursor = Cursor {
        source: text,
        pos: 0,
    };
    cursor.space();
    parse::<PLAIN>(
        &mut cursor,
        hint,
        &KeyMemo::default(),
        crate::integer_text::decimal_digit_limit(),
    )
    .and_then(|nodes| {
        cursor.space();
        if cursor.pos == text.len() {
            Ok(nodes)
        } else {
            Err((cursor.pos, "Extra data").into())
        }
    })
    .map_err(|problem| problem.finish(text, owner))
}

pub(super) fn loads<const PLAIN: bool>(
    text: &str,
    owner: impl FnOnce() -> Option<StrOwner>,
    hint: ArenaHint,
) -> Result<*const Object, Error> {
    let mut nodes = validated_nodes::<PLAIN>(text, owner, hint)?;
    let index = nodes.len() - 1;
    // A standard root list, unlike its nested views, may be mutated by its caller.
    if let Node::Array(children) = &mut nodes[index] {
        let children = std::mem::take(children);
        let nodes = Rc::new(nodes);
        let document = Nodes::Deep(nodes.clone());
        let mut result = Words::new(5);
        result
            .values
            .try_reserve_exact(children.len())
            .map_err(|_| Error::allocation())?;
        result.values.extend(
            children
                .into_iter()
                .map(|i| View::handle(&document, i) as Word),
        );
        Ok(View {
            nodes: Nodes::DeepRoot(nodes, result.into_object()),
            index,
        }
        .into_handle())
    } else {
        Ok(View {
            nodes: Nodes::Deep(Rc::new(nodes)),
            index,
        }
        .into_handle())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_strings_across_scan_blocks() {
        for pad in 0..130 {
            let prefix = format!(r#""{}{}"#, "x".repeat(pad), r#"\\\"β\"\""#.repeat(10));
            for tail in [r#"\"""#, r#"\\é""#, r#"\t\uD834\uDD1E""#] {
                let token = format!("{prefix}{tail}");
                let source = format!("{token},0");
                let mut cursor = Cursor {
                    source: &source,
                    pos: 0,
                };
                let decoded = string::<false>(&mut cursor).ok().unwrap();
                assert_eq!(cursor.pos, token.len());
                assert_eq!(decoded, serde_json::from_str::<String>(&token).unwrap());
            }
            for tail in ["", "\\", "\t\"", r#"\q""#, r#"\u12""#] {
                let source = format!("{prefix}{tail}");
                let mut cursor = Cursor {
                    source: &source,
                    pos: 0,
                };
                let expected = cursor.scalar().unwrap_err();
                cursor.pos = 0;
                assert!(
                    matches!(string::<false>(&mut cursor), Err(Problem::Syntax(e)) if e == expected)
                );
            }
        }
    }

    #[test]
    fn scalar_fields_resume_at_a_nested_or_noncanonical_field() {
        let row = r#"{
            "tag": "π", "k": 98765432, "n": 0, "k": 12, "raw": "a\tb",
            "long": 123456789012, "nested": {"child": 15}, "ratio": 3.5,
            "last": 21
        }"#;
        let text = format!(r#"{{"values": [{}]}}"#, vec![row; 40].join(","));
        let hint = records(&text).unwrap();
        let nodes = validated_nodes::<false>(&text, || None, hint).ok().unwrap();
        let root = nodes.last().unwrap();
        let Node::Array(items) = &nodes[root.lookup("values").unwrap()] else {
            panic!("array expected");
        };
        assert_eq!(items.len(), 40);
        for &i in items {
            let field = |key| &nodes[nodes[i].lookup(key).unwrap()];
            for (name, value) in [("k", 12), ("n", 0), ("long", 123456789012), ("last", 21)] {
                assert!(matches!(field(name), Node::Integer(n) if n.as_small() == Some(value)));
            }
            assert!(matches!(field("tag"), Node::String(s) if s.as_str() == "π"));
            assert!(matches!(field("raw"), Node::String(s) if s.as_str() == "a\tb"));
            assert!(matches!(field("ratio"), Node::Float(3.5)));
            let child = &nodes[field("nested").lookup("child").unwrap()];
            assert!(matches!(child, Node::Integer(n) if n.as_small() == Some(15)));
        }
        assert!(records(&format!(r#"{{"values":[{}0]}}"#, "1,".repeat(9000))).is_none());
    }

    #[test]
    fn scalar_field_scanner_rejects_partial_tokens_and_controls() {
        for pad in 0..80 {
            for bad in [
                "00",
                "12e",
                "12.",
                "1 3",
                "3,",
                "0x10",
                "\"a\nb\"",
                "\"x\u{0}y\"",
            ] {
                let text = format!(r#"{{"id": 2,"k":"{}", "v": {bad}}}"#, "z".repeat(pad));
                let result = validated_nodes::<false>(
                    &text,
                    || Some(StrOwner::new(Str::new(&text))),
                    Default::default(),
                );
                assert!(result.is_err(), "{text}");
            }
        }
    }

    #[test]
    fn compact_scan_only_admits_bounded_unescaped_records() {
        let text = format!(r#"{{"rows":[{{"name":"{}π[]"}}]}}"#, "x".repeat(4096));
        assert!(compact(&text).is_some());
        assert!(compact(&text.replace('π', "\\t")).is_none());
        assert!(compact(&text.replace('π', "\t")).is_none());
        assert!(compact(&format!(r#"{{"rows":[{}0]}}"#, "0,".repeat(2048))).is_none());
        // A missing closing quote still reports the original character offset.
        let truncated = &text[..text.rfind('"').unwrap()];
        let err = loads::<true>(
            truncated,
            || Some(StrOwner::new(Str::new(truncated))),
            compact(truncated).unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            err.json_decode_fields(),
            Some(("Unterminated string starting at", truncated, 17))
        );
    }

    #[test]
    fn compact_fields_preserve_nested_spans_duplicate_keys_and_errors() {
        let source = r#"{"a":"first","child":{"a":"π","a":"é"},"a": "last"}"#;
        let mut cursor = Cursor { source, pos: 0 };
        let nodes = parse::<true>(&mut cursor, Default::default(), &KeyMemo::default(), 0)
            .ok()
            .unwrap();
        let root = nodes.last().unwrap();
        let child = &nodes[root.lookup("child").unwrap()];
        let field = |n: &Node| match &nodes[n.lookup("a").unwrap()] {
            Node::String(text) => text.as_str(),
            _ => panic!(),
        };
        assert_eq!(field(root), "last");
        assert_eq!(field(child), "é");
        for source in [
            r#"{"a":"π",}"#,
            r#"{"a":"π","b":"c"}x"#,
            r#"{"a":"π","b":}"#,
        ] {
            let owner = || Some(StrOwner::new(Str::new(source)));
            let compact = loads::<true>(source, owner, Default::default()).unwrap_err();
            let ordinary = loads::<false>(source, owner, Default::default()).unwrap_err();
            assert_eq!(compact.json_decode_fields(), ordinary.json_decode_fields());
        }
    }

    #[test]
    fn materialized_rows_preserve_key_identity_and_exact_numbers() {
        let keys = KeyMemo::default();
        let field = Str::new("value");
        let parent = keys.fields(vec![(field.clone(), 0)]).unwrap();
        let view = flat_array(
            r#"[{"value":18446744073709551615,"value":1e999,"name":"π"}]"#,
            &keys,
        )
        .ok()
        .unwrap()
        .unwrap();
        assert!(matches!(&view.nodes[0], Node::Integer(n) if n.big().as_ref() == &u64::MAX.into()));
        assert!(matches!(view.nodes[1], Node::Float(n) if n == f64::INFINITY));
        let Node::Object(child) = &view.nodes[3] else {
            panic!()
        };
        assert!(child.is_shadowed(0));
        assert!(StrOwner::ptr_eq(
            &parent.owner(&field).ok().unwrap(),
            &child.owner(&field).ok().unwrap()
        ));
        assert!(flat_array("[0,[1]]", &keys).ok().unwrap().is_none());
    }

    #[test]
    fn prefix_decodes_constants_and_overflow_and_ends_before_whitespace() {
        let text = "π{ \"x\" : [ NaN, Infinity, -Infinity, 1e999 ] }   tail";
        let mut cursor = Cursor {
            source: text,
            pos: "π".len(),
        };
        let Ok(nodes) = parse::<false>(&mut cursor, ArenaHint::default(), &KeyMemo::default(), 0)
        else {
            panic!("valid JSON prefix")
        };
        assert_eq!(&text[cursor.pos..], "   tail");
        assert_eq!(nodes.last().unwrap().lookup("x"), Some(4));
        assert!(matches!(nodes[0], Node::Nan(None)));
        assert!(matches!(nodes[1], Node::Float(f64::INFINITY)));
        assert!(matches!(nodes[2], Node::Float(f64::NEG_INFINITY)));
        assert!(matches!(nodes[3], Node::Float(f64::INFINITY)));
    }

    #[test]
    fn prefix_preserves_error_positions() {
        for (text, at) in [("π null", 1), ("π[ { \"x\" :  ?} ]", 12)] {
            let mut cursor = Cursor {
                source: text,
                pos: "π".len(),
            };
            let Err(problem) =
                parse::<false>(&mut cursor, ArenaHint::default(), &KeyMemo::default(), 0)
            else {
                panic!("invalid JSON prefix")
            };
            let error = problem.finish(text, || Some(StrOwner::new(Str::new(text))));
            assert_eq!(
                error.json_decode_fields(),
                Some(("Expecting value", text, at))
            );
        }
    }
}
