//! Read ordered typed records in one pass. A miss discards every partial
//! owner and defers the complete input to the general decoder. Keep the
//! accepted grammar small enough to check depth and syntax during the walk.
use super::{
    DecodeState, Error, INTEGER, Int, LIST, OwnedWord, RECORD, RecordBatch, STRING, Schema, Seed,
    StringSlots, Visitor, Word, Words, matcher::Markers, store, syntax::Cursor,
};

// Leave deeply nested data to the regular decoder and its full depth check.
const LIMIT: usize = 16;

pub(super) fn decode(text: &str, schema: &Schema) -> Result<Option<OwnedWord>, Error> {
    if text.len() < size_of::<StringSlots>() || !matches!(schema.kind, RECORD | LIST) {
        return Ok(None);
    }
    if schema.kind == LIST && schema.child().kind != RECORD {
        return Ok(None);
    }
    let mut allocation = None;
    let mut strings = [const { None }; 64];
    let mut state = DecodeState {
        text,
        checked: false,
        allocation: &mut allocation,
        strings: Some(&mut strings),
        records: None,
    };
    let mut parser = Reader {
        cursor: Cursor {
            source: text,
            pos: 0,
        },
        markers: Markers::default(),
    };
    parser.cursor.space();
    let value = parser.value(schema, &mut state, 0);
    parser.cursor.space();
    if let Some(error) = state.allocation.take() {
        return Err(error);
    }
    Ok(value.filter(|_| parser.cursor.pos == text.len()))
}

struct Reader<'a> {
    cursor: Cursor<'a>,
    markers: Markers,
}

impl<'a> Reader<'a> {
    #[inline]
    fn take(&mut self, expected: u8) -> bool {
        if self.cursor.peek() != Some(expected) {
            return false;
        }
        self.cursor.pos += 1;
        true
    }

    #[inline]
    fn string(&mut self) -> Option<&'a str> {
        if !self.take(b'"') {
            return None;
        }
        let start = self.cursor.pos;
        // Stop on the first quote, escape or control. Strings requiring
        // unescaping follow the ordinary path, even for ignored keys.
        self.markers.scan(&mut self.cursor)?;
        let end = self.cursor.pos;
        if !self.take(b'"') {
            return None;
        }
        self.cursor.source.get(start..end)
    }

    #[inline]
    fn integer(&mut self) -> Option<Int> {
        let negative = self.take(b'-');
        let start = self.cursor.pos;
        let mut value = i64::from(self.cursor.peek()?.checked_sub(b'0')?);
        if value > 9 {
            return None;
        }
        self.cursor.pos += 1;
        // The caller must see a delimiter next. This also rejects leading
        // zeroes, decimal points and exponents in an integer field.
        if value != 0 {
            while let Some(b @ b'0'..=b'9') = self.cursor.peek() {
                if self.cursor.pos - start >= 18 {
                    return None;
                }
                value = value * 10 + i64::from(b - b'0');
                self.cursor.pos += 1;
            }
        }
        Int::small(if negative { -value } else { value })
    }

    #[inline]
    fn value(
        &mut self,
        schema: &Schema,
        state: &mut DecodeState<'a>,
        depth: usize,
    ) -> Option<OwnedWord> {
        match schema.kind {
            INTEGER => {
                let word = self.integer()?.into_raw();
                // SAFETY: the checked schema expects an owned integer.
                Some(unsafe { OwnedWord::from_owned(word, schema.storage()) })
            }
            STRING => Seed(schema, state)
                .visit_str::<serde_json::Error>(self.string()?)
                .ok(),
            RECORD if depth < LIMIT => self.record(schema, state, depth + 1),
            LIST if depth < LIMIT && schema.child().kind == RECORD => {
                self.array(schema, state, depth + 1)
            }
            _ => None,
        }
    }

    fn record(
        &mut self,
        schema: &Schema,
        state: &mut DecodeState<'a>,
        depth: usize,
    ) -> Option<OwnedWord> {
        if !self.take(b'{') {
            return None;
        }
        let fields = schema.fields();
        let owner = super::record_owner(schema, state);
        let mut next = 0;
        self.cursor.space();
        if !self.take(b'}') {
            loop {
                let key = self.string()?;
                self.cursor.space();
                if !self.take(b':') {
                    return None;
                }
                self.cursor.space();
                if let Some(index) = schema.field_index(fields, key, next) {
                    if index != next {
                        return None;
                    }
                    let item = self.value(fields[index].schema(), state, depth)?;
                    // SAFETY: only the next uninitialized slot can be written.
                    // The schema selects its exact representation.
                    unsafe { store((owner.word as *mut Word).add(index), item) };
                    next += 1;
                } else if self.cursor.peek() == Some(b'"') {
                    self.string()?;
                } else {
                    self.integer()?;
                }
                self.cursor.space();
                if self.take(b'}') {
                    break;
                }
                if !self.take(b',') {
                    return None;
                }
                self.cursor.space();
            }
        }
        // Defaults, reordered fields and missing-field errors use serde.
        (next == fields.len()).then_some(owner)
    }

    fn array(
        &mut self,
        schema: &Schema,
        state: &mut DecodeState<'a>,
        depth: usize,
    ) -> Option<OwnedWord> {
        if !self.take(b'[') {
            return None;
        }
        let child = schema.child();
        let outer = state.records.take();
        let mut values = Words::new(child.word_kind);
        self.cursor.space();
        if !self.take(b']') {
            loop {
                let item = self.value(child, state, depth)?;
                if values.values.try_reserve(1).is_err() {
                    *state.allocation = Some(Error::allocation());
                    return None;
                }
                values.values.push(item.into_word());
                if values.values.len() == values.values.inline_size() + 1 {
                    // SAFETY: this array's child schema is a record, and the
                    // compiler-owned descriptor outlives every array owner.
                    state.records = RecordBatch::new(unsafe { &*child.record });
                }
                self.cursor.space();
                if self.take(b']') {
                    break;
                }
                if !self.take(b',') {
                    return None;
                }
                self.cursor.space();
            }
        }
        state.records = outer;
        let pointer = crate::ObjectOwner::into_raw(values.into_object()) as Word;
        // SAFETY: this list owns each initialized record exactly once.
        Some(unsafe { OwnedWord::from_owned(pointer, schema.storage()) })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Field, RecordDescriptor};
    use super::*;
    use std::ptr::null;

    fn field(name: &'static str, schema: &Schema) -> Field {
        Field {
            name: name.as_ptr(),
            name_len: name.len() as Word,
            schema,
            default_kind: 0,
            default_json: null(),
            default_len: 0,
        }
    }

    #[test]
    fn accept_only_complete_documents_in_declared_order() {
        let integer = Schema {
            kind: INTEGER,
            word_kind: 2,
            element: null(),
            record: null(),
            field_count: 0,
            fields: null(),
        };
        let string = Schema {
            kind: STRING,
            word_kind: 3,
            ..integer
        };
        let fields = [field("key", &string), field("n", &integer)];
        let kinds = [3, 2];
        let descriptor = RecordDescriptor {
            length: fields.len() as Word,
            kinds: kinds.as_ptr(),
            semantics: null(),
        };
        let record = Schema {
            kind: RECORD,
            word_kind: 6,
            element: null(),
            record: &descriptor,
            field_count: fields.len() as Word,
            fields: fields.as_ptr(),
        };
        let list = Schema {
            kind: LIST,
            word_kind: 5,
            element: &record,
            ..integer
        };
        let pad = " ".repeat(size_of::<StringSlots>());
        let accepts = |input: &str, schema: &Schema| {
            decode(&format!("{pad}{input}"), schema)
                .ok()
                .flatten()
                .is_some()
        };
        let row = r#"{"key":"ñ😸","skip":1,"n":-123,"more":"ab"}"#;
        let text = format!("{pad}{row}\r\n\t");
        let owner = decode(&text, &record)
            .ok()
            .flatten()
            .expect("complete record");
        // SAFETY: the live descriptor and owner above supply two initialized
        // slots. The second is a tagged immediate integer and owns no storage.
        unsafe {
            let slots = owner.word as *const Word;
            assert_eq!((&*(*slots as *const super::super::Str)).as_str(), "ñ😸");
            assert_eq!(*slots.add(1), Int::small(-123).unwrap().into_raw());
        }
        // Exercise allocation from a batch and destruction on a late miss.
        let many = vec![row; 128].join(",\n");
        assert!(accepts(&format!("[{many}]"), &list));
        assert!(!accepts(&format!("[{many},{row},]"), &list));
        assert!(!accepts(
            &format!("[{many},{{\"key\":\"unfinished\""),
            &list
        ));
        assert!(accepts("[]", &list));
        for (end, _) in row.char_indices() {
            assert!(!accepts(&row[..end], &record), "truncated at {end}");
        }
        for document in [
            r#"{"key":"a","n":-0}"#,
            r#"{"key":"a","n":999999999999999999}"#,
            r#"{ "key" : "a" , "n" : 10 }"#,
        ] {
            assert!(accepts(document, &record), "{document}");
        }
        for document in [
            r#"{"key":"a","n":0}{}"#,
            r#"{"key":"a","n":00}"#,
            r#"{"key":"a","n":+1}"#,
            r#"{"key":"a","n":-}"#,
            r#"{"key":"a","n":1.0}"#,
            r#"{"key":"a","n":1e1}"#,
            r#"{"key":"a","n":123456789012345678901234567890}"#,
            r#"{"key":"a","n":false}"#,
            r#"{"key":"a","n":1,"ignored":01}"#,
            r#"{"key":"a","n":1,"ignored":"\q"}"#,
            r#"{"key":"a","n":1,"key":"b"}"#,
            r#"{"n":1,"key":"a"}"#,
            r#"{"key":"a\n","n":1}"#,
            r#"{"k\u0065y":"a","n":1}"#,
            r#"{"key":"a","n":1,}"#,
            r#"{"key":"a"}"#,
            "{\"key\":\"\u{001f}\",\"n\":1}",
        ] {
            assert!(!accepts(document, &record), "{document}");
        }
    }
}
