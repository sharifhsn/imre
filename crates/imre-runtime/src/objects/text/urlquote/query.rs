//! URL-encoded forms keep the order and byte/string layout of each pair.
use super::*;
use crate::Word;
use crate::objects::{
    Object, Storage, StorageCell, bytes,
    codecs::encoded_bytes,
    exceptions::string_repr,
    mappings::{Mapping, TableOwner},
    records::{RecordDescriptor, allocate_record},
    words::{OwnedWord, WordKind, Words},
};
use crate::{Int, ObjectOwner};

fn component(input: &[u8], bytes: bool, encoding: &str, errors: &str) -> Result<OwnedWord> {
    let mut input = Cow::Borrowed(input);
    if input.contains(&b'+') {
        let mut spaced = Vec::new();
        spaced
            .try_reserve_exact(input.len())
            .map_err(|_| Error::allocation())?;
        spaced.extend(input.iter().map(|&b| if b == b'+' { b' ' } else { b }));
        input = Cow::Owned(spaced);
    }
    let (word, kind) = if bytes {
        (encoded_bytes(unquoted(&input)?)? as Word, 8)
    } else {
        let text = if input.contains(&b'%') {
            // The UTF-8 input was split on whole scalars and ASCII delimiters.
            let text = std::str::from_utf8(&input).unwrap();
            let decoded = decode_component(UrlInput::Text(text), Some(encoding), Some(errors))?;
            crate::checked_owned_str(decoded.into())?
        } else {
            // SAFETY: A text component has only been split on whole scalars and ASCII delimiters.
            let raw = unsafe { std::str::from_utf8_unchecked(&input) };
            StrOwner::into_raw(crate::objects::text::try_owned_string(raw)?)
        };
        (text as Word, 3)
    };
    // SAFETY: The allocation above has transferred one owner of the selected kind.
    Ok(unsafe { OwnedWord::from_owned(word, WordKind::new(kind)) })
}

/// Build parse_qs buckets as fields arrive, without allocating intermediate pairs.
fn group(groups: &mut Mapping, key: OwnedWord, value: OwnedWord) -> Result<()> {
    if let Some(bucket) = groups.subscript_value(&key)? {
        // SAFETY: Only this parser populates the mapping, and each bucket is
        // an owned native list with the same element representation as value.
        unsafe {
            let list = &*(bucket.word as *const Object);
            list.0.with_mut(|storage| {
                let words = storage.sequence_mut()?;
                words
                    .values
                    .try_reserve(1)
                    .map_err(|_| Error::allocation())?;
                words.values.push(value.into_word());
                words.update_header();
                Ok(())
            })
        }
    } else {
        let mut words = Words::new(value.kind.raw());
        words.values.push(value.into_word());
        let list = ObjectOwner::try_new(Object(StorageCell::new(words.into_storage())))
            .map_err(|_| Error::allocation())?;
        // SAFETY: Transfer this fresh Object owner to the mapping.
        let bucket =
            unsafe { OwnedWord::from_owned(ObjectOwner::into_raw(list) as Word, WordKind::new(5)) };
        groups.insert_unique(key, bucket)?;
        Ok(())
    }
}

/// # Safety
/// The caller roots all non-null inputs. A null pair descriptor selects a
/// dictionary of lists. Otherwise it describes two str or bytes fields and
/// must be permanent. A zero max word denotes None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_parse_query(
    query: *const c_void,
    is_bytes: i32,
    keep: i32,
    strict: i32,
    encoding: *const Str,
    errors: *const Str,
    max: Word,
    separator: *const c_void,
    separator_bytes: i32,
    pair_layout: *const RecordDescriptor,
) -> *const Object {
    let bytes = is_bytes != 0;
    let result = (|| {
        let mut pairs = Words::new(6);
        let mut groups = pair_layout
            .is_null()
            .then(|| Mapping::new(if bytes { 8 } else { 3 }, 5));
        let sep = if separator.is_null() {
            &[][..]
        } else {
            // SAFETY: Non-null separators carry their rooted str/bytes layout.
            unsafe { url_data(separator, separator_bytes != 0) }
        };
        if sep.is_empty() {
            return Err(Error::new(
                Kind::ValueError,
                "Separator must be of type string or bytes.",
            ));
        }
        if !query.is_null() {
            if bytes != (separator_bytes != 0) && !sep.is_ascii() {
                if bytes {
                    // SAFETY: A mixed separator for bytes input is a rooted str.
                    let text = unsafe { &*separator.cast::<Str>() };
                    Codec::Ascii.encode(text, Some("strict"), || {
                        // SAFETY: The encode error retains the same rooted str separator.
                        Ok(unsafe { StrOwner::acquire_word(separator as Word) })
                    })?;
                } else {
                    Codec::Ascii.decode(sep, Some("strict"))?;
                }
            }
            // SAFETY: The query and optional scalar strings are all rooted for the call.
            let (source, encoding, errors) = unsafe {
                (
                    url_data(query, bytes),
                    encoding.as_ref().map_or("utf-8", Str::as_str),
                    errors.as_ref().map_or("replace", Str::as_str),
                )
            };
            if !source.is_empty() {
                let finder = memchr::memmem::Finder::new(sep);
                if max != 0 {
                    let count = Int::from_usize(1 + finder.find_iter(source).count());
                    // SAFETY: Nonzero max borrows a live arbitrary precision integer.
                    if unsafe { Int::borrow(max) }.cmp(&count).is_lt() {
                        return Err(Error::new(
                            Kind::ValueError,
                            "Max number of fields exceeded",
                        ));
                    }
                }
                let mut start = 0;
                for end in finder
                    .find_iter(source)
                    .chain(std::iter::once(source.len()))
                {
                    let field = &source[start..end];
                    start = end.saturating_add(sep.len());
                    let equals = memchr::memchr(b'=', field);
                    if equals.is_none() && strict != 0 {
                        let repr = if bytes {
                            bytes::repr(field)?
                        } else {
                            // SAFETY: A str query was split only on a valid text separator.
                            string_repr(unsafe { std::str::from_utf8_unchecked(field) })
                        };
                        return Err(Error::new(
                            Kind::ValueError,
                            format!("bad query field: {}", repr.as_str()),
                        ));
                    }
                    let (name, value) =
                        equals.map_or((field, &[][..]), |i| (&field[..i], &field[i + 1..]));
                    if field.is_empty() || (value.is_empty() && keep == 0) {
                        continue;
                    }
                    let key = component(name, bytes, encoding, errors)?;
                    let value = component(value, bytes, encoding, errors)?;
                    if let Some(groups) = &mut groups {
                        group(groups, key, value)?;
                        continue;
                    }
                    pairs
                        .values
                        .try_reserve(1)
                        .map_err(|_| Error::allocation())?;
                    // SAFETY: The permanent tuple descriptor matches both initialized owners.
                    unsafe {
                        let pair = allocate_record(pair_layout);
                        if pair.is_null() {
                            return Err(Error::allocation());
                        }
                        key.initialize_record_field(pair);
                        value.initialize_record_field(pair.add(1));
                        pairs.values.push(pair as Word);
                    }
                }
            }
        }
        let storage = match groups {
            Some(groups) => Storage::Dictionary(TableOwner::try_new(groups)?),
            None => pairs.into_storage(),
        };
        ObjectOwner::try_new(Object(StorageCell::new(storage)))
            .map(ObjectOwner::into_raw)
            .map_err(|_| Error::allocation())
    })();
    finish(result, std::ptr::null())
}
