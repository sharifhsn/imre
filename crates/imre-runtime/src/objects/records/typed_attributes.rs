//! Resolve homogeneous scalar attributes using the class descriptor.
//! Each of N fields has a presence flag. Only layouts which can gain new
//! names have an additional, lazily initialized dictionary owner.
use super::{Object, Word, WordKind, descriptor};
use crate::Str;
use crate::objects::{
    exceptions::{Error, Kind},
    mappings,
};

/// Convert a retained concrete scalar to the compiler's Optional ABI.
/// In particular, zero bits are valid for both False and 0.0.
fn present(value: super::super::words::OwnedWord) -> Word {
    match value.kind.raw() {
        1 => value.into_word() + 1,
        7 => crate::floats::imre_float_box(f64::from_bits(value.into_word() as u64)),
        _ => value.into_word(),
    }
}

fn scalar_name(kind: WordKind) -> &'static str {
    match kind.raw() {
        1 => "bool",
        2 => "int",
        3 => "str",
        7 => "float",
        8 => "bytes",
        _ => unreachable!("invalid typed attribute descriptor"),
    }
}

enum Location {
    Declared { value: *mut Word, ready: *mut Word },
    Extra(*mut Word),
    Missing,
}

/// # Safety
/// Both inputs stay rooted. The compiler proved the homogeneous layout for
/// every possible receiver class, including an inherited initializer.
unsafe fn locate(record: *mut Word, name: &str) -> (WordKind, Location) {
    // SAFETY: record is a live payload with immutable compiler metadata.
    let layout = unsafe { descriptor(record) };
    let info = layout.class_semantics().expect("class descriptor");
    let kind = WordKind::new(info.flags >> 16);
    debug_assert!(matches!(kind.raw(), 1..=3 | 7 | 8));
    let count = layout.len() / 2;
    for i in 0..count {
        // SAFETY: every declared name is an immutable UTF-8 byte slice.
        let field = unsafe { &*info.fields.add(i) };
        if crate::usize_of(field.name_len) == name.len()
            // SAFETY: the length check above matches the descriptor's static name.
            && unsafe { std::slice::from_raw_parts(field.name, name.len()) } == name.as_bytes()
        {
            // SAFETY: the declaration and presence indices are in bounds.
            return (kind, unsafe {
                Location::Declared {
                    value: record.add(i),
                    ready: record.add(count + i),
                }
            });
        }
    }
    if layout.len() == 2 * count {
        return (kind, Location::Missing);
    }
    // SAFETY: only the odd-length layout has a trailing dictionary owner.
    (kind, Location::Extra(unsafe { record.add(2 * count) }))
}

/// # Safety
/// A rooted payload of a class with the typed attribute layout.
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
/// Root the typed receiver and exact string. The returned optional payload
/// is owned. Zero means absent, never a present scalar.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_find_typed_attribute(
    record: *mut Word,
    key: *const Str,
) -> Word {
    // SAFETY: the caller keeps all inputs rooted during the lookup.
    unsafe {
        let (kind, location) = locate(record, (*key).as_str());
        match location {
            Location::Declared { value, ready } => {
                if ready.read() == 0 {
                    return 0;
                }
                present(kind.acquire(kind.read_record_field(value)))
            }
            Location::Missing => 0,
            Location::Extra(slot) => {
                let dict = slot.cast::<*const Object>().read();
                if dict.is_null() {
                    return 0;
                }
                mappings::lookup(dict, key as Word).map_or(0, present)
            }
        }
    }
}

/// # Safety
/// Root the typed receiver, exact string and concrete scalar. No Python
/// callback or suspension is possible while replacing a scalar.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_set_typed_attribute(
    record: *mut Word,
    key: *const Str,
    word: Word,
) -> u8 {
    // SAFETY: the caller guarantees a rooted native string.
    let name = unsafe { (*key).as_str() };
    // SAFETY: the receiver is rooted and carries a checked descriptor.
    let (kind, location) = unsafe { locate(record, name) };
    match name {
        "__class__" => {
            return Error::new(
                Kind::TypeError,
                format!(
                    "__class__ must be set to a class, not '{}' object",
                    scalar_name(kind)
                ),
            )
            .returning(0);
        }
        "__dict__" => {
            return Error::new(
                Kind::TypeError,
                format!(
                    "__dict__ must be set to a dictionary, not a '{}'",
                    scalar_name(kind)
                ),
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
    // SAFETY: both scalar locations and the typed mapping own their
    // contents. Acquire before replacing in case of a self-assignment.
    unsafe {
        match location {
            Location::Declared { value, ready } => {
                let incoming = kind.acquire(word);
                let old = kind.read_record_field(value);
                incoming.initialize_record_field(value);
                ready.write(1);
                kind.release(old);
            }
            // A checked store either names a declared field on every
            // possible receiver or required an extra slot on this layout.
            Location::Missing => unreachable!("missing attribute storage for checked write"),
            Location::Extra(slot) => {
                let mut dict = slot.cast::<*const Object>().read();
                if dict.is_null() {
                    dict = mappings::imre_dict_new(WordKind::STR.raw(), kind.raw());
                    slot.cast::<*const Object>().write(dict);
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
pub unsafe extern "C" fn imre_record_delete_typed_attribute(
    record: *mut Word,
    key: *const Str,
) -> u8 {
    // SAFETY: exact strings and scalars do not invoke user code. No owner
    // can disappear between the presence test and removal.
    unsafe {
        let name = (*key).as_str();
        let (kind, location) = locate(record, name);
        match name {
            "__class__" => {
                return Error::new(Kind::TypeError, "can't delete __class__ attribute")
                    .returning(0);
            }
            "__dict__" => {
                // A mutable instance dictionary cannot be exported by these
                // layouts. All declared values and extras become absent.
                let count = descriptor(record).len() / 2;
                for i in 0..count {
                    let field = record.add(i);
                    let old = kind.read_record_field(field);
                    field.write(0);
                    record.add(i + count).write(0);
                    kind.release(old);
                }
                if let Location::Extra(slot) = location {
                    let dict = slot.cast::<*const Object>().replace(std::ptr::null());
                    WordKind::OBJECT.release(dict as Word);
                }
                return 0;
            }
            "__weakref__" => {
                // SAFETY: the class and its descriptor are rooted.
                let owner = class_name(record);
                return Error::new(
                    Kind::AttributeError,
                    format!("attribute '__weakref__' of '{owner}' objects is not writable"),
                )
                .returning(0);
            }
            _ => {}
        }
        match location {
            Location::Declared { value, ready } if ready.read() != 0 => {
                ready.write(0);
                let old = kind.read_record_field(value);
                value.write(0);
                kind.release(old);
                return 0;
            }
            Location::Extra(slot) => {
                let dict = slot.cast::<*const Object>().read();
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
