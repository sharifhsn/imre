//! Shared TOML validation for typed records, key iteration and read-only views.
//! Even a single field lookup must reject an invalid document.
use crate::Word;

use crate::StrOwner;
use ::toml::de::{DeTable, DeValue};

use super::*;

const MAX_TOML_DEPTH: usize = 64;

/// An explicit header can replace an implicit parent's key and its span.
/// Child tables are already in source order, so their first key suffices.
fn first_appearance(mut start: usize, mut value: &DeValue<'_>) -> usize {
    while let DeValue::Table(table) = value
        && let Some((key, child)) = table.iter().next()
    {
        start = start.min(key.span().start);
        value = child.get_ref();
    }
    start
}

/// A header can extend the last row of an array of tables. A dotted
/// assignment cannot reach into that row from a parent table.
fn check_row_keys(row: &DeTable<'_>, depth: usize, text: &str) -> Result<(), String> {
    for (key, value) in row {
        if key.span() == value.span()
            && let DeValue::Table(child) = value.get_ref()
        {
            // An implicit table adds one possible dotted key component.
            check_row_keys(child, depth + 1, text)?;
        } else if key.span().end < value.span().start {
            // Only assignments have a value after the key. Lex the prefix
            // to distinguish separators from dots within quoted keys.
            let prefix = text[..key.span().start].rsplit('\n').next().unwrap();
            let dots = toml_parser::Source::new(prefix)
                .lex()
                .filter(|token| token.kind() == toml_parser::lexer::TokenKind::Dot)
                .count();
            if dots > depth {
                return Err("dotted key redefines a TOML array of tables".to_owned());
            }
        }
    }
    Ok(())
}

/// Validate the entire document, including fields that the schema will ignore.
fn validate(value: &mut DeValue<'_>, depth: usize, text: &str) -> Result<(), String> {
    match value {
        DeValue::Array(values) => {
            if depth > MAX_TOML_DEPTH {
                return Err("TOML nesting exceeds 64 containers".to_owned());
            }
            for value in values.iter_mut() {
                validate(value.get_mut(), depth + 1, text)?;
                // Headers are absolute and the root table cannot be reopened.
                if depth > 2
                    && let DeValue::Table(row) = value.get_ref()
                    && text[value.span()].starts_with("[[")
                {
                    check_row_keys(row, 0, text)?;
                }
            }
        }
        DeValue::Table(values) => {
            if depth > MAX_TOML_DEPTH {
                return Err("TOML nesting exceeds 64 containers".to_owned());
            }
            let mut previous = 0;
            let mut ordered = true;
            for (key, value) in values.iter_mut() {
                // Only assigned values start after the key. Table headers and
                // implicit dotted tables have spans that overlap the key.
                let gap = key.span().end..value.span().start;
                if text.get(gap).is_some_and(|gap| gap.contains('\n')) {
                    return Err("TOML key and value must start on the same line".to_owned());
                }
                validate(value.get_mut(), depth + 1, text)?;
                let start = first_appearance(key.span().start, value.get_ref());
                ordered &= previous <= start;
                previous = start;
            }
            if !ordered {
                let mut entries: Vec<_> = std::mem::take(values).into_iter().collect();
                entries.sort_by_cached_key(|(k, v)| first_appearance(k.span().start, v.get_ref()));
                *values = entries.into_iter().collect();
            }
        }
        DeValue::Integer(value) => {
            // The parser can return empty digits or non-decimal digits after an underscore.
            let number = value.as_str();
            let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(value.radix())) {
                return Err("invalid TOML integer".to_owned());
            }
        }
        DeValue::Datetime(value)
            if value.date.is_some_and(|date| date.year == 0)
                || value
                    .time
                    .is_some_and(|time| time.second.is_some_and(|second| second > 59)) =>
        {
            return Err("TOML datetime is outside the supported calendar range".to_owned());
        }
        _ => {}
    }
    Ok(())
}

/// Promote an initialized child to the optional ABI without creating a second owner.
fn optional(value: OwnedWord, schema: &Schema) -> OwnedWord {
    let kind = value.kind.raw();
    let word = value.into_word();
    let word = match kind {
        1 => word + 1,
        7 => Rc::into_raw(Rc::new(f64::from_bits(word as u64))) as Word,
        _ => word,
    };
    // SAFETY: optional scalar encodings are promoted; pointer owners transfer unchanged.
    unsafe { OwnedWord::from_owned(word, schema.storage()) }
}

fn copy_string(value: &str, allocation: &mut Option<Error>) -> Result<crate::StrOwner, String> {
    Str::try_new(value)
        .ok()
        .and_then(|text| StrOwner::try_new(text).ok())
        .ok_or_else(|| {
            *allocation = Some(Error::allocation());
            String::new()
        })
}

fn convert(
    value: &DeValue<'_>,
    schema: &Schema,
    allocation: &mut Option<Error>,
) -> Result<OwnedWord, String> {
    if schema.kind == OPTIONAL {
        return convert(value, schema.child(), allocation).map(|value| optional(value, schema));
    }
    let word = match (schema.kind, value) {
        (INTEGER, DeValue::Integer(value)) => {
            let digits = value.as_str();
            let radix = value.radix();
            let integer = i64::from_str_radix(digits, radix)
                .ok()
                .and_then(Int::small)
                .or_else(|| num_bigint::BigInt::parse_bytes(digits.as_bytes(), radix).map(Int::new))
                .ok_or("invalid TOML integer")?;
            integer.into_raw()
        }
        (STRING, DeValue::String(value)) => {
            StrOwner::into_raw(copy_string(value, allocation)?) as Word
        }
        (BOOLEAN, DeValue::Boolean(value)) => Word::from(*value),
        (FLOAT, DeValue::Float(value)) => value
            .as_str()
            .parse::<f64>()
            .expect("parser validated and normalized the TOML float")
            .to_bits() as Word,
        (LIST, DeValue::Array(values)) => {
            let child = schema.child();
            let mut allocation_error = || {
                *allocation = Some(Error::allocation());
                String::new()
            };
            if schema.word_kind == 4 {
                let mut result = Vec::new();
                result
                    .try_reserve_exact(values.len())
                    .map_err(|_| allocation_error())?;
                for value in values {
                    result.push(Int(convert(value.get_ref(), child, allocation)?.into_word()));
                }
                crate::new_list(result) as Word
            } else {
                let mut result = Words::new(child.word_kind);
                result
                    .values
                    .try_reserve_exact(values.len())
                    .map_err(|_| allocation_error())?;
                for value in values {
                    result
                        .values
                        .push(convert(value.get_ref(), child, allocation)?.into_word());
                }
                crate::ObjectOwner::into_raw(result.into_object()) as Word
            }
        }
        (DICTIONARY, DeValue::Table(values)) => {
            let child = schema.child();
            let mut result = super::super::mappings::Mapping::new(3, child.word_kind);
            for (name, value) in values {
                let value = convert(value.get_ref(), child, allocation)?;
                let word = StrOwner::into_raw(copy_string(name.get_ref(), allocation)?) as Word;
                // SAFETY: the key transfers one newly allocated string owner.
                let key = unsafe { OwnedWord::from_owned(word, WordKind::new(3)) };
                assert!(
                    result.insert_unique(key, value).map_err(|error| {
                        *allocation = Some(error);
                        String::new()
                    })?,
                    "parser rejected duplicate keys"
                );
            }
            crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
                Storage::Dictionary(crate::objects::mappings::TableOwner::new(result)),
            )))) as Word
        }
        (RECORD, DeValue::Table(values)) => {
            let fields = schema.fields();
            // SAFETY: compiler-proved record metadata outlives each decoded value.
            let pointer = unsafe { imre_record_new(schema.record) };
            // SAFETY: zeroed fields are cleanup-safe until initialized below.
            let owner = unsafe { OwnedWord::from_owned(pointer as Word, schema.storage()) };
            for (index, field) in fields.iter().enumerate() {
                let value = if let Some(value) = values.get(field.name()) {
                    convert(value.get_ref(), field.schema(), allocation).map_err(|error| {
                        if allocation.is_some() {
                            error
                        } else {
                            format!("field {:?}: {error}", field.name())
                        }
                    })?
                } else {
                    field
                        .missing::<serde_json::Error>(allocation)
                        .map_err(|error| error.to_string())?
                };
                // SAFETY: each field is written once with its exact owned representation.
                unsafe { store(pointer.add(index), value) };
            }
            return Ok(owner);
        }
        (_, DeValue::Datetime(_)) => {
            return Err("TOML date and time values cannot be exposed by a schema".to_owned());
        }
        _ => return Err("TOML value does not match schema".to_owned()),
    };
    // SAFETY: each successful branch constructs exactly the selected schema storage.
    Ok(unsafe { OwnedWord::from_owned(word, schema.storage()) })
}

fn decode_toml(
    text: &str,
    schema: &Schema,
    allocation: &mut Option<Error>,
) -> Result<OwnedWord, String> {
    let table = DeTable::parse(text).map_err(|error| tomllib_parse_error(text, error))?;
    let mut value = DeValue::Table(table.into_inner());
    validate(&mut value, 1, text)?;
    convert(&value, schema, allocation)
}

/// CPython 3.14 reads TOML 1.0. The native parser also accepts four 1.1
/// extensions; inspect its tokens so punctuation inside a string or comment
/// cannot alter which grammar is accepted.
fn tomllib_syntax(text: &str) -> Result<(), &'static str> {
    use toml_parser::lexer::TokenKind::*;
    if text.starts_with('\u{feff}') {
        return Err("unexpected byte order mark");
    }
    // The parser has already validated TOML 1.1. Each extension excluded
    // by 1.0 needs an inline table, an escape, or a colon followed by a
    // minute digit. Only tokenize again if one of those may be present.
    let bytes = text.as_bytes();
    if !memchr::memchr3_iter(b'{', b'\\', b':', bytes)
        .any(|i| bytes[i] != b':' || bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    {
        return Ok(());
    }
    let source = toml_parser::Source::new(text);
    let mut brackets = Vec::new();
    let mut previous = None;
    for token in source.lex() {
        let kind = token.kind();
        let raw = &text[token.span().start()..token.span().end()];
        match kind {
            LeftCurlyBracket | LeftSquareBracket => brackets.push(kind),
            RightCurlyBracket | RightSquareBracket => {
                if kind == RightCurlyBracket && previous == Some(Comma) {
                    return Err("trailing comma in inline table");
                }
                brackets.pop();
            }
            Newline if brackets.last() == Some(&LeftCurlyBracket) => {
                return Err("newline in inline table");
            }
            BasicString | MlBasicString => {
                let mut bytes = raw.bytes();
                while let Some(byte) = bytes.next() {
                    if byte == b'\\' && matches!(bytes.next(), Some(b'e' | b'x')) {
                        return Err("invalid string escape");
                    }
                }
            }
            Atom => {
                let time = raw.rsplit(['T', 't']).next().unwrap().as_bytes();
                if time.get(2) == Some(&b':') && time.get(5) != Some(&b':') {
                    return Err("time requires seconds");
                }
            }
            Whitespace | Comment => continue,
            _ => {}
        }
        previous = Some(kind);
    }
    Ok(())
}

/// Report the parser diagnosis and its position without rendering the input line.
fn tomllib_parse_error(text: &str, error: ::toml::de::Error) -> String {
    let title = error.message();
    let end = title.floor_char_boundary(256);
    let message = &title[..end];
    let omitted = if end < title.len() { "…" } else { "" };
    let Some(span) = error.span() else {
        return format!("{message}{omitted}");
    };
    let (message, mut at) = match message {
        "unclosed table, expected `]`" => {
            ("Expected ']' at the end of a table declaration", span.start)
        }
        "unclosed array table, expected `]]`" => (
            "Expected ']]' at the end of an array declaration",
            span.start,
        ),
        "unclosed array table, expected `]`" => (
            "Expected ']]' at the end of an array declaration",
            span.start.saturating_sub(1),
        ),
        _ => (message, span.start),
    };
    while matches!(text.as_bytes().get(at), Some(b' ' | b'\t')) {
        at += 1;
    }
    if at == text.len() {
        return format!("{message}{omitted} (at end of document)");
    }
    let prefix = &text[..at];
    let line = 1 + memchr::memchr_iter(b'\n', prefix.as_bytes()).count();
    let column = 1 + prefix
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count();
    format!("{message}{omitted} (at line {line}, column {column})")
}

/// Enforce CPython 3.14 syntax on the whole document even when only
/// a subset of values will be materialized.
fn parse_tomllib(text: &str) -> Result<DeValue<'_>, Error> {
    let parse = || -> Result<_, String> {
        let table = DeTable::parse(text).map_err(|err| tomllib_parse_error(text, err))?;
        tomllib_syntax(text)?;
        let mut root = DeValue::Table(table.into_inner());
        validate(&mut root, 1, text)?;
        Ok(root)
    };
    parse().map_err(|error| Error::new(Kind::TomlDecodeError, error))
}

/// CPython normalizes source line endings before decoding string escapes.
/// Keep borrowed syntax nodes alive until the caller has projected its result.
pub(super) fn with_tomllib<T>(
    text: &str,
    project: impl FnOnce(DeValue<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    let mut normalized = String::new();
    let text = if text.contains('\r') {
        normalized
            .try_reserve_exact(text.len())
            .map_err(|_| Error::allocation())?;
        let mut start = 0;
        for i in memchr::memchr_iter(b'\r', text.as_bytes()) {
            if text.as_bytes().get(i + 1) != Some(&b'\n') {
                return Err(Error::new(Kind::TomlDecodeError, "bare carriage return"));
            }
            normalized.push_str(&text[start..i]);
            start = i + 1;
        }
        normalized.push_str(&text[start..]);
        normalized.as_str()
    } else {
        text
    };
    project(parse_tomllib(text)?)
}

fn select(text: &str, path: &[u8], schema: &Schema) -> Result<Word, Error> {
    with_tomllib(text, |root| select_field(&root, path, schema))
}

fn select_field(mut value: &DeValue<'_>, mut path: &[u8], schema: &Schema) -> Result<Word, Error> {
    while !path.is_empty() {
        let (size, tail) = path.split_at(4);
        let (key, tail) = tail.split_at(u32::from_le_bytes(size.try_into().unwrap()) as usize);
        let key = std::str::from_utf8(key).expect("compiler emitted a UTF-8 key");
        let DeValue::Table(table) = value else {
            return Err(Error::new(
                Kind::TypeError,
                "TOML key path requires a table",
            ));
        };
        value = table
            .get(key)
            .ok_or_else(|| Error::string_key(Str::new(key)))?
            .get_ref();
        path = tail;
    }
    let mut allocation = None;
    convert(value, schema, &mut allocation)
        .map(OwnedWord::into_word)
        .map_err(|message| allocation.unwrap_or_else(|| Error::new(Kind::TypeError, message)))
}

/// Parse TOML 1.0 and return an owned value with the requested layout.
///
/// # Safety
/// The caller roots the string, supplies a valid length-prefixed UTF-8 key
/// path and keeps the exact ABI schema alive throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tomllib_select(
    text: *const Str,
    path: *const u8,
    len: Word,
    schema: *const Schema,
) -> Word {
    // SAFETY: all three inputs are rooted and immutable.
    let result = unsafe {
        select(
            &*text,
            std::slice::from_raw_parts(path, crate::usize_of(len)),
            &*schema,
        )
    };
    finish(result, 0)
}

/// Parse all values, including those under keys that callers never inspect.
/// The root dictionary cannot escape this projection, so its immutable view
/// needs only an insertion-ordered native key table.
///
/// # Safety
/// The caller roots the exact UTF-8 string for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_toml_keys(text: *const Str) -> *const Object {
    // SAFETY: the compiler checked and rooted the input.
    let text = unsafe { &*text };
    let result = with_tomllib(text, |root| {
        let DeValue::Table(table) = root else {
            unreachable!()
        };
        // SAFETY: this is one fresh set owner.
        let keys = unsafe { crate::ObjectOwner::from_raw(super::super::mappings::imre_set_new(3)) };
        for (name, _) in table {
            let text = Str::try_new(name.get_ref()).map_err(|_| Error::allocation())?;
            let string = StrOwner::try_new(text).map_err(|_| Error::allocation())?;
            // SAFETY: the set has string key storage and insertion retains the rooted key.
            unsafe {
                super::super::mappings::set_add(
                    crate::ObjectOwner::as_ptr(&keys),
                    StrOwner::as_ptr(&string) as Word,
                )
            }?;
        }
        Ok(crate::ObjectOwner::into_raw(keys))
    });
    finish(result, std::ptr::null())
}

/// Decode TOML 1.1 into an exact compiler-proved record or dictionary schema.
///
/// # Safety
/// `text` is rooted, and `schema` plus all transitive metadata is immutable,
/// acyclic, ABI-valid, and live for every returned owner. Root schemas use a
/// reference representation. Failure returns null with ValueError set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_toml_decode(text: *const Str, schema: *const Schema) -> *const Word {
    // SAFETY: caller roots the string and supplies live, compiler-checked metadata.
    let (text, schema) = unsafe { (&*text, &*schema) };
    let mut allocation = None;
    let result = decode_toml(text, schema, &mut allocation)
        .map(|value| value.into_word() as *const Word)
        .map_err(|error| {
            allocation.take().unwrap_or_else(|| {
                Error::new(Kind::ValueError, format!("invalid typed TOML: {error}"))
            })
        });
    finish(result, std::ptr::null())
}

pub(super) fn datetimes_equal(left: &str, right: &str) -> bool {
    left == right || utc_instant(left).is_some_and(|instant| Some(instant) == utc_instant(right))
}

fn utc_instant(text: &str) -> Option<(i64, u8, u32)> {
    use toml_datetime::{Datetime, Offset};

    let value: Datetime = text.parse().ok()?;
    let (date, time) = (value.date?, value.time?);
    let offset = match value.offset? {
        Offset::Z => 0,
        Offset::Custom { minutes } => i64::from(minutes),
    };

    // Count days from March so leap days fall at the end of the year.
    let year = i64::from(date.year) - i64::from(date.month <= 2);
    let month = (i64::from(date.month) + 9) % 12;
    let days = 365 * year + year / 4 - year / 100
        + year / 400
        + (153 * month + 2) / 5
        + i64::from(date.day);
    let minutes = (days * 24 + i64::from(time.hour)) * 60 + i64::from(time.minute) - offset;
    Some((
        minutes,
        time.second.unwrap_or(0),
        time.nanosecond.unwrap_or(0),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tomllib_rejects_each_grammar_extension_but_accepts_the_same_bytes_in_text() {
        for doc in [
            "\u{feff}a=1",
            "a={b=1,}",
            "a={b=1\n}",
            r#"a="\e""#,
            r#"a="\x61""#,
            "a=12:34",
            "a=2026-01-01 12:34",
            "a=2026-01-01t12:34Z",
        ] {
            assert!(parse_tomllib(doc).is_err(), "{doc}");
            assert!(
                parse_tomllib(&format!("value='''{doc}'''")).is_ok(),
                "{doc}"
            );
        }
    }

    #[test]
    fn tomllib_checks_the_exact_runtime_layout() {
        let integer = Schema {
            kind: INTEGER,
            word_kind: 2,
            element: std::ptr::null(),
            record: std::ptr::null(),
            field_count: 0,
            fields: std::ptr::null(),
        };
        let list = Schema {
            kind: LIST,
            word_kind: 4,
            element: &integer,
            ..integer
        };
        let field = b"\x01\0\0\0x";
        for text in ["x = 0", "x = [99999999999999999999, true]", "x = [1.0]"] {
            assert!(
                select(text, field, &list)
                    .unwrap_err()
                    .is_kind(Kind::TypeError)
            );
        }
    }

    #[test]
    fn parse_errors_omit_long_source_lines() {
        let text = format!("a ={}?", " ".repeat(8192));
        let error = DeTable::parse(&text).unwrap_err();
        let message = tomllib_parse_error(&text, error);
        assert!(message.len() < 128, "{message}");
        assert!(message.ends_with("(at line 1, column 8196)"), "{message}");
    }

    #[test]
    fn offset_datetimes_compare_by_instant() {
        for (left, right, expected) in [
            (
                "2000-01-01 00:00:00+00:00",
                "1999-12-31 23:30:00-00:30",
                true,
            ),
            (
                "2000-03-01 00:01:00+00:15",
                "2000-02-29 23:46:00+00:00",
                true,
            ),
            (
                "1900-03-01 00:01:00+00:15",
                "1900-02-28 23:46:00+00:00",
                true,
            ),
            (
                "2000-01-01 00:00:00.000001+00:00",
                "1999-12-31 23:30:00-00:30",
                false,
            ),
            ("2000-01-01 00:00:00", "2000-01-01 00:00:00+00:00", false),
            ("2000-01-01", "2000-01-01", true),
            ("12:00:00", "12:00:01", false),
        ] {
            assert_eq!(datetimes_equal(left, right), expected, "{left} / {right}");
            assert_eq!(datetimes_equal(right, left), expected, "{right} / {left}");
        }
    }
}
