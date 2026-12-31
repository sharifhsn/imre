//! Resolve integer attributes using the existing class descriptor. The
//! compiler selects records with N integer fields, N presence flags, and
//! one nullable owner for names not known at compile time.
use super::{Object, Word, WordKind, descriptor};
use crate::Str;
use crate::objects::{
    exceptions::{Error, Kind},
    mappings,
};

const INT: u32 = 2;

enum Location {
    Declared { value: *mut Word, ready: *mut Word },
    Extra(*mut Word),
}

/// # Safety
/// Both inputs stay rooted. The compiler proved the integer layout for
/// every possible receiver class, including an inherited initializer.
unsafe fn locate(record: *mut Word, name: &str) -> Location {
    // SAFETY: record is a live payload with immutable compiler metadata.
    let layout = unsafe { descriptor(record) };
    let info = layout.class_semantics().expect("class descriptor");
    assert_ne!(info.flags & (1 << 16), 0, "integer attribute layout");
    let count = layout.len() / 2;
    debug_assert_eq!(layout.len(), 2 * count + 1);
    for i in 0..count {
        // SAFETY: every declared name is an immutable UTF-8 byte slice.
        let field = unsafe { &*info.fields.add(i) };
        if crate::usize_of(field.name_len) == name.len()
            // SAFETY: the length check above matches the descriptor's static name.
            && unsafe { std::slice::from_raw_parts(field.name, name.len()) } == name.as_bytes()
        {
            // SAFETY: the declaration and presence indices are in bounds.
            return unsafe {
                Location::Declared {
                    value: record.add(i),
                    ready: record.add(count + i),
                }
            };
        }
    }
    // SAFETY: the trailing dictionary owner is initially zero.
    Location::Extra(unsafe { record.add(2 * count) })
}

/// # Safety
/// A rooted payload of a class with the integer attribute layout.
unsafe fn class_name(record: *const Word) -> &'static str {
    // SAFETY: compiler-generated class names are permanent UTF-8 literals.
    unsafe {
        let info = descriptor(record)
            .class_semantics()
            .expect("class descriptor");
        let name = std::slice::from_raw_parts(info.name, crate::usize_of(info.name_len));
        std::str::from_utf8(name).expect("class name")
    }
}

/// # Safety
/// Root the typed receiver and exact string. The returned optional integer
/// is owned. Zero means absent, never the integer zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_find_int_attribute(
    record: *mut Word,
    key: *const Str,
) -> Word {
    // SAFETY: the caller keeps all inputs rooted during the lookup.
    unsafe {
        match locate(record, (*key).as_str()) {
            Location::Declared { value, ready } => {
                if ready.read() == 0 {
                    return 0;
                }
                WordKind::new(INT).acquire(value.read()).into_word()
            }
            Location::Extra(slot) => {
                let dict = slot.read() as *const Object;
                if dict.is_null() {
                    return 0;
                }
                mappings::lookup(dict, key as Word).map_or(0, |v| v.into_word())
            }
        }
    }
}

/// # Safety
/// Root the typed receiver, exact string and encoded integer. No Python
/// callback or suspension is possible while replacing an integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_set_int_attribute(
    record: *mut Word,
    key: *const Str,
    word: Word,
) -> u8 {
    // SAFETY: the caller guarantees a rooted native string.
    let name = unsafe { (*key).as_str() };
    match name {
        "__class__" => {
            return Error::new(
                Kind::TypeError,
                "__class__ must be set to a class, not 'int' object",
            )
            .returning(0);
        }
        "__dict__" => {
            return Error::new(
                Kind::TypeError,
                "__dict__ must be set to a dictionary, not a 'int'",
            )
            .returning(0);
        }
        "__weakref__" => {
            // SAFETY: the class and its descriptor are rooted.
            let owner = unsafe { class_name(record) };
            return Error::new(
                Kind::AttributeError,
                format!("attribute '__weakref__' of '{owner}' objects is not writable"),
            )
            .returning(0);
        }
        _ => {}
    }
    // SAFETY: both integer locations and the typed mapping own their
    // contents. Acquire before replacing in case of a self-assignment.
    unsafe {
        match locate(record, name) {
            Location::Declared { value, ready } => {
                let kind = WordKind::new(INT);
                kind.retain(word);
                let old = value.replace(word);
                ready.write(1);
                kind.release(old);
            }
            Location::Extra(slot) => {
                let mut dict = slot.read() as *const Object;
                if dict.is_null() {
                    dict = mappings::imre_dict_new(WordKind::STR.raw(), INT);
                    slot.write(dict as Word);
                }
                if let Err(error) = mappings::dict_set(dict, key as Word, word) {
                    return error.returning(0);
                }
            }
        }
    }
    0
}

/// # Safety
/// The receiver has the selected layout. Root both inputs through deletion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_delete_int_attribute(
    record: *mut Word,
    key: *const Str,
) -> u8 {
    // SAFETY: exact strings and integers do not invoke user code. No owner
    // can disappear between the presence test and removal.
    unsafe {
        let name = (*key).as_str();
        match locate(record, name) {
            Location::Declared { value, ready } if ready.read() != 0 => {
                ready.write(0);
                WordKind::new(INT).release(value.replace(0));
                return 0;
            }
            Location::Extra(slot) => {
                let dict = slot.read() as *const Object;
                if !dict.is_null() {
                    match mappings::contains_key(dict, key as Word) {
                        Ok(true) => {
                            mappings::imre_dict_delete(dict, key as Word);
                            return 0;
                        }
                        Err(error) => return error.returning(0),
                        Ok(false) => {}
                    }
                }
            }
            _ => {}
        }
        let owner = class_name(record);
        Error::new(
            Kind::AttributeError,
            format!("'{owner}' object has no attribute '{name}'"),
        )
        .returning(0)
    }
}
