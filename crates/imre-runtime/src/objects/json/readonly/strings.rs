//! A long, already canonical string can survive a JSON round trip verbatim.
//! Cloned nodes share one decoded owner, including after scalar projection.
use std::cell::{OnceCell, RefCell};
use std::ops::Deref;

use super::super::{encode, quoted};
use crate::{Error, Shared, Str, StrOwner};

#[derive(Clone)]
pub(in crate::objects) enum JsonString {
    Plain(StrOwner),
    Quoted(Shared<Quoted>),
}

pub(in crate::objects) struct Quoted {
    token: RefCell<Option<StrOwner>>,
    value: OnceCell<StrOwner>,
}

impl JsonString {
    pub(super) fn quoted(source: &str) -> Result<Option<(Self, usize)>, Error> {
        const MIN_BYTES: usize = 256;
        let rest = &source.as_bytes()[1..];
        if rest.len() < MIN_BYTES
            || memchr::memchr2(b'\\', b'"', rest).is_none_or(|i| rest[i] != b'\\')
        {
            return Ok(None);
        }
        let Some(end) = quoted::canonical_ascii_end(rest).filter(|&end| end >= MIN_BYTES) else {
            return Ok(None);
        };
        let len = end + 2;
        let token = Str::try_new(&source[..len]).map_err(|_| Error::allocation())?;
        let token = StrOwner::try_new(token).map_err(|_| Error::allocation())?;
        let shared = Shared::try_new(Quoted {
            token: RefCell::new(Some(token)),
            value: OnceCell::new(),
        })
        .map_err(|_| Error::allocation())?;
        Ok(Some((Self::Quoted(shared), len)))
    }

    pub(in crate::objects::json) fn write(
        &self,
        out: &mut String,
        ascii: bool,
    ) -> Result<(), Error> {
        if let Self::Quoted(shared) = self
            && let Some(token) = shared.token.borrow().as_ref()
        {
            return encode::write_fragment(out, token);
        }
        encode::write_string(out, self, ascii)
    }
}

impl From<StrOwner> for JsonString {
    fn from(owner: StrOwner) -> Self {
        Self::Plain(owner)
    }
}

impl From<JsonString> for StrOwner {
    fn from(s: JsonString) -> Self {
        match s {
            JsonString::Plain(owner) => owner,
            quoted => Self::clone(&quoted),
        }
    }
}

impl Deref for JsonString {
    type Target = StrOwner;

    fn deref(&self) -> &StrOwner {
        match self {
            Self::Plain(value) => value,
            Self::Quoted(shared) => shared.value.get_or_init(|| {
                // The encoded owner never escapes. Strip the outer quotes
                // and each escape prefix without allocating a second string.
                let mut token = shared.token.take().expect("undecoded JSON token");
                let text = StrOwner::get_mut(&mut token).expect("private JSON token");
                // SAFETY: canonical_ascii_end validated every source byte as
                // ASCII. Copies and decoded short escapes also write only ASCII.
                let bytes = unsafe { text.as_mut_str().as_bytes_mut() };
                let end = bytes.len() - 1;
                let (mut start, mut out) = (1, 0);
                while let Some(n) = memchr::memchr(b'\\', &bytes[start..end]) {
                    let slash = start + n;
                    bytes.copy_within(start..slash, out);
                    bytes[out + n] = quoted::short_escape(bytes[slash + 1]).unwrap();
                    out += n + 1;
                    start = slash + 2;
                }
                bytes.copy_within(start..end, out);
                text.truncate(out + (end - start));
                token
            }),
        }
    }
}

#[test]
fn round_trip_preserves_the_spelling_and_projects_one_shared_owner() {
    let expected = concat!(r#"a\"""\\b"#, "\n\r\t\x08\x0c").repeat(80);
    let encoded = serde_json::to_string(&expected).unwrap();
    let (text, end) = JsonString::quoted(&format!("{encoded},42"))
        .ok()
        .flatten()
        .unwrap();
    assert_eq!(end, encoded.len());
    let alias = text.clone();
    let mut out = String::new();
    text.write(&mut out, true).ok().unwrap();
    assert_eq!(out, encoded);
    let JsonString::Quoted(storage) = &text else {
        unreachable!()
    };
    assert!(storage.value.get().is_none());
    let original = storage.token.borrow().as_ref().unwrap().as_str().as_ptr();
    assert_eq!(alias.as_str(), expected);
    assert_eq!(alias.as_str().as_ptr(), original);
    assert!(StrOwner::ptr_eq(&alias, &text));
    assert!(storage.token.borrow().is_none());
    out.clear();
    text.write(&mut out, false).ok().unwrap();
    assert_eq!(out, encoded);
}
