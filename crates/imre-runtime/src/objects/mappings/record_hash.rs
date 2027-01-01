//! Prepare pure custom hashes before borrowing or changing a native hash table.
use crate::Word;

use super::*;
use crate::objects::records::descriptor;

fn integer(hash: i64) -> Word {
    Int::small(hash)
        .unwrap_or_else(|| Int::new(hash.into()))
        .into_raw()
}

fn try_integer(hash: i64) -> Result<Word, Error> {
    Int::try_from_i64(hash)
        .map(Int::into_raw)
        .map_err(|_| Error::allocation())
}

/// # Safety
/// The caller roots a live immutable native string owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_string_hash(value: *const Str) -> Word {
    // SAFETY: the caller keeps the string alive for the complete read.
    let owner = ManuallyDrop::new(unsafe { StrOwner::from_raw(value) });
    integer(crate::string_cache::python_hash(&owner))
}

/// # Safety
/// The caller roots one immutable native bytes object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_hash(value: *const Bytes) -> Word {
    // SAFETY: the caller keeps the bytes alive for the complete read.
    integer(crate::python_hash::bytes(unsafe { &*value }))
}

/// # Safety
/// The record and all comparison fields are initialized, rooted and immutable.
unsafe fn prepare(record: *const Word) -> Result<(), Error> {
    // SAFETY: the root pins its static layout and all recursive field owners.
    let layout = unsafe { descriptor(record) };
    if layout.identity_key() {
        return Ok(());
    }
    let length = layout.len();
    if layout.has_toml_hash() {
        // SAFETY: exactly these layouts own one extra zero-initialized cache word.
        let cache = unsafe { record.add(length).cast_mut() };
        // SAFETY: this layout has an allocated cache slot and only initialized object fields.
        let immutable_cached = unsafe {
            cache.read() != 0
                && !(0..length).any(|i| {
                    object(*record.add(i) as *const Object)
                        .0
                        .with(|storage| matches!(storage, Storage::Document(_)))
                })
        };
        if immutable_cached {
            return Ok(());
        }
        let mut text = String::new();
        // SAFETY: projected records always have a static dataclass descriptor.
        let semantics = unsafe { &*layout.semantics };
        for index in 0..length {
            // SAFETY: the checked projection lists every exact JSON field and its UTF-8 name.
            let field = unsafe { &*semantics.fields.add(index) };
            // SAFETY: the compiler emits UTF-8 field names with their byte lengths.
            let name = unsafe {
                std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                    field.name,
                    crate::usize_of(field.name_len),
                ))
            };
            // SAFETY: every projected field is an initialized JSON/document object.
            let field = unsafe { object(*record.add(index) as *const Object) };
            if index != 0 {
                text.try_reserve(1).map_err(|_| Error::allocation())?;
                text.push('\n');
            }
            // SAFETY: the rooted immutable JSON view cannot mutate while rendering.
            unsafe {
                field.0.with(|storage| match storage {
                    Storage::Json(view) => view.toml_table(name, &mut text),
                    Storage::Document(value) => value.view()?.toml_table(name, &mut text),
                    _ => unreachable!("checked TOML projection"),
                })
            }?;
        }
        // SAFETY: only this single-threaded record runtime reads or writes the private word.
        unsafe { cache.write((crate::python_hash::text(&text) as Word).wrapping_add(1)) };
    } else {
        // SAFETY: the static descriptor or null outlives the rooted record.
        let semantics = unsafe { layout.semantics.as_ref() };
        for i in 0..length {
            // SAFETY: descriptors and initialized field words remain rooted during recursion.
            unsafe {
                if semantics.is_some_and(|s| s.kind == 0 && (*s.fields.add(i)).flags & 1 == 0) {
                    continue;
                }
                let kind = WordKind::new(*layout.kinds.add(i));
                if kind.raw() & !NULLABLE == 6 {
                    let child = kind.read_record_field(record.add(i));
                    if child != 0 {
                        prepare(child as *const Word)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// # Safety
/// The caller roots the initialized, exact tuple or frozen record until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_prepare_record_key(record: *const Word) {
    // SAFETY: the compiler established the immutable key shape.
    crate::finish(unsafe { prepare(record) }, ());
}

/// # Safety
/// The caller roots an exact scalar struct or frozen dataclass with a validated TOML hash projection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_projected_hash(record: *const Word) -> Word {
    // SAFETY: a value struct owns only initialized scalar words and static metadata.
    unsafe {
        let layout = descriptor(record);
        if layout.is_value_struct() {
            let mut hash = 0xcbf29ce484222325_u64;
            for i in 0..layout.len() {
                let kind = WordKind::new(*layout.kinds.add(i));
                let word = kind.read_record_field(record.add(i));
                let key = if kind.raw() == 7 {
                    crate::objects::structs::float_key(word)
                } else {
                    word
                };
                hash = (hash ^ key as u64).wrapping_mul(0x100000001b3);
            }
            return crate::finish(try_integer((hash & i64::MAX as u64) as i64), 0);
        }
    }
    // SAFETY: preparation initializes the extra word before the successful read.
    crate::finish(
        unsafe {
            prepare(record).and_then(|()| {
                try_integer((*record.add(descriptor(record).len())).wrapping_sub(1) as i64)
            })
        },
        0,
    )
}

// CPython 3.14 tuplehash. The hash table's private probe hash has a
// different contract. Python observes this signed result directly.
const PRIME1: u64 = 11_400_714_785_074_694_791;
const PRIME2: u64 = 14_029_467_366_897_019_727;
const PRIME5: u64 = 2_870_177_450_012_600_261;

fn lane(acc: u64, hash: i64) -> u64 {
    acc.wrapping_add((hash as u64).wrapping_mul(PRIME2))
        .rotate_left(31)
        .wrapping_mul(PRIME1)
}

fn finish_tuple(acc: u64, len: usize) -> i64 {
    let result = acc.wrapping_add(len as u64 ^ (PRIME5 ^ 3_527_539));
    if result == u64::MAX {
        1_546_275_796
    } else {
        result as i64
    }
}

/// # Safety
/// The root owns fully initialized tuples with compiler-checked scalar
/// leaves. They cannot contain back edges, invoke Python or mutate here.
unsafe fn tuple_hash(root: *const Word) -> Result<i64, Error> {
    // Never recurse on the native stack. Borrow children from the live
    // root and accumulate each child's final hash as a single parent lane.
    let mut parents = smallvec::SmallVec::<[_; 4]>::new();
    let (mut value, mut index, mut acc) = (root, 0, PRIME5);
    'tuple: loop {
        // SAFETY: each child is a rooted tuple with a matching descriptor.
        let layout = unsafe { descriptor(value) };
        while index < layout.len() {
            // SAFETY: index is in bounds for the kinds and their live fields.
            let mut kind = WordKind::new(unsafe { *layout.kinds.add(index) });
            // SAFETY: this kind describes the exact slot being read.
            let mut word = unsafe { kind.read_record_field(value.add(index)) };
            index += 1;
            let nullable = kind.raw() & NULLABLE != 0;
            if kind.base() == 0 || (nullable && word == 0) {
                acc = lane(acc, 0xfca8_6420);
                continue;
            }
            if nullable && kind.base() == 1 {
                // Optional booleans reserve zero for absence.
                word -= 1;
            }
            if kind.base() == 9 {
                (word, kind) = crate::objects::unions::member(word);
            }
            // SAFETY: only the following immutable kinds are admitted.
            // All handles remain borrowed from the argument throughout.
            let hash = unsafe {
                match kind.base() {
                    1 => word as i64,
                    2 => crate::python_hash::integer_hash(&Int::borrow(word)),
                    3 => crate::string_cache::python_hash(&StrOwner::borrow(word)),
                    6 => {
                        parents.try_reserve(1).map_err(|_| Error::memory_error())?;
                        parents.push((value, index, acc));
                        value = word as *const Word;
                        index = 0;
                        acc = PRIME5;
                        continue 'tuple;
                    }
                    8 => crate::python_hash::bytes(&*(word as *const Bytes)),
                    _ => unreachable!("compiler checked the tuple hash projection"),
                }
            };
            acc = lane(acc, hash);
        }
        let hash = finish_tuple(acc, layout.len());
        let Some((parent, next, saved)) = parents.pop() else {
            return Ok(hash);
        };
        (value, index, acc) = (parent, next, lane(saved, hash));
    }
}

/// # Safety
/// The compiler roots an immutable tuple of the kinds accepted by tuple_hash.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_hash(value: *const Word) -> Word {
    // SAFETY: this helper has the same preconditions as tuple_hash.
    crate::finish(unsafe { tuple_hash(value) }.and_then(try_integer), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuple_mixing_matches_cpython() {
        assert_eq!(finish_tuple(PRIME5, 0), 5_740_354_900_026_072_187);
        assert_eq!(
            finish_tuple(lane(lane(PRIME5, 3), 3), 2),
            5_972_319_052_856_130_739
        );
        assert_eq!(
            finish_tuple(lane(lane(PRIME5, -3), -3), 2),
            -3_109_635_571_688_166_519
        );
        let special = u64::MAX.wrapping_sub(1 ^ (PRIME5 ^ 3_527_539));
        assert_eq!(finish_tuple(special, 1), 1_546_275_796);
    }
}
