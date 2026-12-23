//! Native hash operations for strings, bytes and scalar structs.

use super::*;
use crate::objects::records::descriptor;

fn integer(hash: usize) -> usize {
    let hash = hash as isize as i64;
    Int::small(hash)
        .unwrap_or_else(|| Int::new(hash.into()))
        .into_raw()
}

fn try_integer(hash: usize) -> Result<usize, Error> {
    Int::try_from_i64(hash as isize as i64)
        .map(Int::into_raw)
        .map_err(|_| Error::allocation())
}

/// # Safety
/// The caller roots a live immutable native string owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_string_hash(value: *const Str) -> usize {
    // SAFETY: the caller keeps the string alive for the complete read.
    let owner = ManuallyDrop::new(unsafe { StrOwner::from_raw(value) });
    integer(crate::string_cache::python_hash(&owner) as usize)
}

/// # Safety
/// The caller roots one immutable native bytes object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_hash(value: *const Bytes) -> usize {
    // SAFETY: the caller keeps the bytes alive for the complete read.
    integer(crate::python_hash::bytes(unsafe { &*value }) as usize)
}

/// # Safety
/// The caller roots an initialized scalar struct.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_struct_hash(record: *const usize) -> usize {
    // SAFETY: a value struct owns only initialized scalar words and static metadata.
    unsafe {
        let layout = descriptor(record);
        debug_assert!(layout.is_value_struct());
        let mut hash = 0xcbf29ce484222325_u64;
        for i in 0..layout.length {
            let kind = WordKind::new(*layout.kinds.add(i));
            let word = kind.read_record_field(record.add(i));
            let key = if kind.raw() == 7 {
                crate::objects::structs::float_key(word)
            } else {
                word
            };
            hash = (hash ^ key as u64).wrapping_mul(0x100000001b3);
        }
        crate::finish(try_integer((hash & i64::MAX as u64) as usize), 0)
    }
}
