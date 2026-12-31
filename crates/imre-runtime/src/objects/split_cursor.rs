//! Immediately consumed splits with a one-byte separator.
use super::exceptions::{Error, Result};
use super::{Object, OwnedWord, Storage, bytes, finish_object, owned_split_field, words::WordKind};
use crate::{Bytes, BytesOwner, Str, StrOwner};
use std::ops::Range;

pub(super) struct SplitFields<S = StrOwner> {
    input: S,
    start: usize,
    separator: u8,
}

const MIN_CAPACITY: usize = 32;
const MAX_CAPACITY: usize = 512;
const SIZES: usize = 1 + (MAX_CAPACITY / MIN_CAPACITY).ilog2() as usize;

/// The loop variable can still own the preceding field when it asks for
/// the next one, so keep two per size. Separate sizes prevent an escaping
/// short field from pinning a much larger allocation.
#[derive(Default)]
struct RecentFields([[Option<BytesOwner>; 2]; SIZES]);

pub(super) struct Binary {
    source: BytesOwner,
    recent: Option<Box<RecentFields>>,
}

type Pull = Result<Option<(OwnedWord, Option<OwnedWord>)>>;

#[inline]
fn pull(
    start: &mut usize,
    separator: u8,
    data: &[u8],
    field: impl FnOnce(Range<usize>) -> Result<OwnedWord>,
) -> Pull {
    let Some(tail) = data.get(*start..) else {
        return Ok(None);
    };
    let end = memchr::memchr(separator, tail).map_or(data.len(), |i| *start + i);
    let word = field(*start..end)?;
    // A trailing separator leaves a final empty field.
    *start = end + 1;
    Ok(Some((word, None)))
}

impl SplitFields {
    pub(super) fn next(&mut self) -> Pull {
        let s = &self.input;
        pull(&mut self.start, self.separator, s.as_bytes(), |r| {
            owned_split_field(s, r)
        })
    }
}

impl SplitFields<Binary> {
    pub(super) fn next(&mut self) -> Pull {
        let Binary { source, recent } = &mut self.input;
        pull(&mut self.start, self.separator, source, |r| {
            let field = &source[r];
            // Whole, empty and singleton fields keep their eager split identities.
            let ordinary = (2..MAX_CAPACITY).contains(&field.len()) && field.len() < source.len();
            let bytes = match recent {
                Some(cache) if ordinary => cache.copy(field)?,
                _ => bytes::split_field(source, field)?,
            };
            let ptr = BytesOwner::into_raw(bytes);
            // SAFETY: the word takes ownership of this bytes reference.
            Ok(unsafe { OwnedWord::from_owned(ptr as usize, WordKind::new(8)) })
        })
    }
}

impl RecentFields {
    fn copy(&mut self, field: &[u8]) -> Result<BytesOwner> {
        // Select the smallest power-of-two capacity with room for a terminator.
        let index = usize::BITS - (field.len() / MIN_CAPACITY).leading_zeros();
        let recent = &mut self.0[index as usize];
        recent.swap(0, 1);
        let slot = &mut recent[0];
        // get_mut excludes any field still held by Python or C.
        if let Some(prior) = slot
            && let Some(buf) = BytesOwner::get_mut(prior)
        {
            buf.edit(|v| {
                v.clear();
                if v.capacity() <= field.len() {
                    grow(v, MIN_CAPACITY << index, field.len())?;
                }
                v.extend_from_slice(field);
                Ok::<_, Error>(())
            })?;
            Ok(prior.clone())
        } else {
            Ok(slot.insert(bytes::owned_input(field)?).clone())
        }
    }
}

#[cold]
fn grow(buf: &mut Vec<u8>, preferred: usize, required: usize) -> Result<()> {
    // The size class includes room for a C terminator. An exact fit
    // still works if the larger reservation fails.
    buf.try_reserve_exact(preferred)
        .or_else(|_| buf.try_reserve_exact(required))
        .map_err(|_| Error::memory_error())
}

impl<S> SplitFields<S> {
    fn new(input: S, separator: u8) -> Self {
        Self {
            input,
            separator,
            start: 0,
        }
    }
}

/// # Safety
/// The caller roots the string for this call and passes an ASCII separator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_split_byte_iter(
    value: *const Str,
    separator: u8,
) -> *const Object {
    // SAFETY: the cursor acquires the rooted input.
    let source = unsafe { StrOwner::acquire_word(value as usize) };
    finish_object(Ok(Storage::SplitFields(SplitFields::new(
        source, separator,
    ))))
}

/// # Safety
/// The caller roots the immutable bytes for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_split_byte_iter(
    value: *const Bytes,
    separator: u8,
) -> *const Object {
    // SAFETY: the cursor acquires the rooted input.
    let source = unsafe { BytesOwner::acquire(value) };
    // Avoid allocating a cache larger than the input.
    let recent = if source.len() >= size_of::<RecentFields>() {
        crate::fallible_box::try_box(RecentFields::default()).ok()
    } else {
        None
    };
    let fields = Binary { source, recent };
    finish_object(Ok(Storage::BinaryFields(SplitFields::new(
        fields, separator,
    ))))
}
