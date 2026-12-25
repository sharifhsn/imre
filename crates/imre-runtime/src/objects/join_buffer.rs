//! Builds a private string list's final join as its elements arrive.

use super::{Object, Storage, StorageCell, Str, exceptions, object};
use crate::{MAX_STR_CAPACITY, ObjectOwner, StrOwner};
use smallvec::SmallVec;
use std::ptr;

pub(super) struct JoinBuffer {
    separator: StrOwner,
    prefix: Option<StrOwner>,
    // When growing the prefix fails, keep later strings until the original
    // join. An append must not raise just because speculative copying failed.
    rest: SmallVec<StrOwner, 2>,
}

fn checked_append_len(len: usize, extra: usize) -> Option<usize> {
    let total = len.checked_add(extra)?;
    // CompactString may reserve 1.5 times the current length.
    let capacity = total.max(len.saturating_add(len / 2));
    (capacity <= MAX_STR_CAPACITY).then_some(total)
}

impl JoinBuffer {
    fn new(separator: StrOwner) -> Self {
        Self {
            separator,
            prefix: None,
            rest: SmallVec::new(),
        }
    }

    /// Speculatively extend the joined prefix. On failure it is unchanged,
    /// so the caller can queue the part until the original join.
    fn try_append(&mut self, len: usize, write: impl FnOnce(&mut Str)) -> bool {
        if self.rest.is_empty()
            && let Some(prefix) = &mut self.prefix
            && let Some(extra) = self.separator.len().checked_add(len)
            && let Some(total) = checked_append_len(prefix.len(), extra)
        {
            if total != 0
                && let Some(text) = StrOwner::get_mut(prefix)
            {
                if text.try_reserve(extra).is_ok() {
                    text.push_str(&self.separator);
                    write(text);
                    return true;
                }
            } else if let Ok(mut text) = Str::try_with_capacity(total) {
                text.push_str(prefix);
                text.push_str(&self.separator);
                write(&mut text);
                if let Ok(owner) = super::stdlib::own_joined(text) {
                    *prefix = owner;
                    return true;
                }
            }
        }
        false
    }

    fn push(&mut self, part: StrOwner) -> bool {
        self.try_append(part.len(), |text| text.push_str(&part)) || self.queue(part)
    }

    fn push_row(&mut self, row: super::bytes::DecimalRow<'_>) -> bool {
        self.try_append(row.len(), |text| row.append_to(text))
            || row.materialize().is_ok_and(|part| self.queue(part))
    }

    fn queue(&mut self, part: StrOwner) -> bool {
        if self.prefix.is_none() {
            self.prefix = Some(part);
            return true;
        }
        // Like ordinary list.append, only growing the list of owners is fallible here.
        if self.rest.try_reserve(1).is_err() {
            return false;
        }
        self.rest.push(part);
        true
    }

    fn finish(&mut self) -> Option<StrOwner> {
        let Some(prefix) = self.prefix.take() else {
            return super::text::try_owned_string("").ok();
        };
        if self.rest.is_empty() {
            return Some(prefix);
        }
        let parts = std::iter::once(prefix.as_str()).chain(self.rest.iter().map(|s| s.as_str()));
        let joined = super::stdlib::join_native_parts(&self.separator, self.rest.len() + 1, parts)?;
        super::stdlib::own_joined(joined).ok()
    }
}

/// Allocates a private collector for a statically known separator.
///
/// # Safety
/// The caller roots the string. The returned object owns one reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_join_buffer_new(separator: *const Str) -> *const Object {
    // SAFETY: the compiler supplies a rooted exact string.
    let separator = unsafe { StrOwner::acquire_word(separator as usize) };
    let buffer = allocator_api2::boxed::Box::try_new(JoinBuffer::new(separator))
        .ok()
        .and_then(|buffer| {
            ObjectOwner::try_new(Object(StorageCell::new(Storage::JoinBuffer(buffer)))).ok()
        });
    buffer.map_or_else(
        || {
            exceptions::sequence_allocation_failed();
            ptr::null()
        },
        ObjectOwner::into_raw,
    )
}

/// Appends one already-evaluated string. Earlier elements are not observable.
///
/// # Safety
/// Both arguments are rooted; the buffer must come from imre_join_buffer_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_join_buffer_append(buffer: *const Object, part: *const Str) -> i32 {
    // SAFETY: only the compiler can create this private buffer. No user code runs here.
    let ok = unsafe {
        object(buffer).0.with_mut(|storage| {
            let Storage::JoinBuffer(buffer) = storage else {
                unreachable!()
            };
            buffer.push(StrOwner::acquire_word(part as usize))
        })
    };
    if !ok {
        exceptions::sequence_allocation_failed();
    }
    i32::from(ok)
}

/// Appends one row after all Python operands have been evaluated.
///
/// # Safety
/// The buffer is private, and all inputs are rooted. Source points to exact Bytes
/// when mutable_source is false, or a distinct ByteArray object otherwise.
/// The slice bounds are rooted optional integer words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_join_buffer_append_decimal(
    buffer: *const Object,
    prefix: *const Str,
    separator: *const Str,
    source: *const (),
    mutable_source: bool,
    start: usize,
    stop: usize,
    suffix: *const Str,
) -> i32 {
    // SAFETY: bounds normalization and copying call no Python code. The
    // compiler-internal collector cannot alias the bytearray it reads.
    let ok = unsafe {
        let append = |data: &[u8]| {
            let data = super::sequences::decimal_slice(data, start, stop);
            let Some(row) = super::bytes::DecimalRow::new(&*prefix, &*separator, data, &*suffix)
            else {
                return false;
            };
            object(buffer).0.with_mut(|storage| {
                let Storage::JoinBuffer(buffer) = storage else {
                    unreachable!()
                };
                buffer.push_row(row)
            })
        };
        if mutable_source {
            object(source.cast()).0.with(|s| append(s.bytearray()))
        } else {
            append(&*source.cast::<crate::Bytes>())
        }
    };
    if !ok {
        exceptions::sequence_allocation_failed();
    }
    i32::from(ok)
}

/// Transfers the joined string at the single final use of the collector.
///
/// # Safety
/// The rooted buffer must have no further uses; its ordinary destructor still runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_join_buffer_finish(buffer: *const Object) -> *const Str {
    // SAFETY: no references escape except the independently owned joined string.
    let joined = unsafe {
        object(buffer).0.with_mut(|storage| {
            let Storage::JoinBuffer(buffer) = storage else {
                unreachable!()
            };
            buffer.finish()
        })
    };
    joined.map_or_else(
        || exceptions::Error::memory_error().returning(ptr::null()),
        StrOwner::into_raw,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speculative_append_checks_both_exact_and_amortized_capacity() {
        let max = MAX_STR_CAPACITY;
        assert_eq!(checked_append_len(1, max - 1), Some(max));
        assert_eq!(checked_append_len(1, max), None);
        assert_eq!(checked_append_len(max - 1, 1), None);
    }

    #[test]
    fn singleton_keeps_its_owner_and_later_appends_cannot_mutate_an_alias() {
        let text = StrOwner::new(Str::new("🐍"));
        let mut buf = JoinBuffer::new(StrOwner::new(Str::new("|")));
        assert!(buf.push(text.clone()));
        assert!(StrOwner::ptr_eq(&buf.finish().unwrap(), &text));
        let mut buf = JoinBuffer::new(StrOwner::new(Str::new("|")));
        for part in [&text, &crate::objects::text::owned_string(""), &text] {
            assert!(buf.push(part.clone()));
        }
        assert_eq!(text.as_str(), "🐍");
        assert_eq!(buf.finish().unwrap().as_str(), "🐍||🐍");
    }

    #[test]
    fn final_join_can_retry_a_prefix_with_later_empty_and_unicode_strings() {
        let mut buf = JoinBuffer::new(StrOwner::new(Str::new("::")));
        assert!(buf.push(StrOwner::new(Str::new("a"))));
        assert!(buf.push(crate::objects::text::owned_string("")));
        // This is the first part that didn't fit in the speculative prefix.
        buf.rest.push(StrOwner::new(Str::new("雪")));
        assert!(buf.push(crate::objects::text::owned_string("")));
        assert_eq!(buf.finish().unwrap().as_str(), "a::::雪::");
    }
}
