//! Membership-only tables. The compiler proves the set is private,
//! all keys fit in signed words and neither order nor identity escapes.
//! No key points to Python storage, including either extreme of i64.
use super::super::{Object, Storage, fail, finish_object, object};
use super::Error;
use hashbrown::HashSet;

#[unsafe(no_mangle)]
pub extern "C" fn imre_word_set_new() -> *const Object {
    finish_object(Ok(Storage::WordSet(HashSet::new())))
}

/// # Safety
/// The caller keeps a private signed-word set alive for this operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_word_set_add(value: *const Object, key: i64) -> u32 {
    // SAFETY: The caller roots the set. Integer keys cannot reenter Python.
    let result = unsafe {
        object(value).0.with_mut(|storage| {
            let Storage::WordSet(set) = storage else {
                fail("SystemError", "expected a signed-word set")
            };
            if set.len() == set.capacity() {
                // A duplicate needs no growth, even on a full table.
                if set.contains(&key) {
                    return Ok(1);
                }
                set.try_reserve(1).map_err(|_| Error::allocation())?;
            }
            set.insert(key);
            Ok(1)
        })
    };
    crate::finish(result, 0)
}

/// # Safety
/// The caller keeps a private signed-word set alive for this operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_word_set_contains(value: *const Object, key: i64) -> u32 {
    // SAFETY: Readers keep the table rooted through the probe.
    unsafe {
        object(value).0.with(|storage| {
            let Storage::WordSet(set) = storage else {
                fail("SystemError", "expected a signed-word set")
            };
            u32::from(set.contains(&key))
        })
    }
}

/// # Safety
/// The caller keeps a private signed-word set alive for this operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_word_set_clear(value: *const Object) {
    // SAFETY: No integer removal runs a finalizer or releases a pointer.
    unsafe {
        object(value).0.with_mut(|storage| {
            let Storage::WordSet(set) = storage else {
                fail("SystemError", "expected a signed-word set")
            };
            set.clear();
        })
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::imre_object_release;

    #[test]
    fn every_bit_pattern_is_a_key() {
        let set = imre_word_set_new();
        assert!(!set.is_null());
        let extremes = [i64::MIN, i64::MAX, -1, 0, -2, 1, 2, 1 << 62];
        // SAFETY: This scope owns the only live handle until release.
        unsafe {
            for _ in 0..2 {
                for key in extremes {
                    assert_eq!(imre_word_set_contains(set, key), 0);
                    assert_eq!(imre_word_set_add(set, key), 1);
                    assert_eq!(imre_word_set_add(set, key), 1);
                }
                for i in 0..8192 {
                    assert_eq!(imre_word_set_add(set, i << 26), 1);
                }
                for key in extremes {
                    assert_eq!(imre_word_set_contains(set, key), 1);
                }
                assert_eq!(imre_word_set_contains(set, -3), 0);
                imre_word_set_clear(set);
            }
            imre_object_release(set);
        }
    }
}
