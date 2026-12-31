//! Live iteration over an erased Python value. The input owns its concrete
//! representation until acquisition. Each result has one object-value owner.
use super::*;

enum Source {
    // A checked leaf mode of sources::acquire. No erased cursor can contain
    // another erased cursor through this route.
    Iterable(u32),
    Memory,
}

/// # Safety
/// The caller retains an object-value owner for the duration of acquisition.
pub(super) unsafe fn acquire(source: usize) -> Result<crate::ObjectOwner, Error> {
    // SAFETY: projection borrows the original rooted payload. Read the
    // storage discriminant before choosing a typed acquisition routine.
    let (kind, word) = unsafe { boxed_values::concrete(WordKind::OBJECT, source) };
    let text;
    let mut input = word;
    let origin = match kind.raw() {
        3 => Some(Source::Iterable(1)),
        4 => Some(Source::Iterable(3)),
        5 => {
            // SAFETY: a projected kind-5 word owns a native object. No
            // acquisition or callback runs inside this storage borrow.
            unsafe {
                object(word as *const Object)
                    .0
                    .with(|storage| match storage {
                        Storage::Sequence(_) | Storage::ByteArray(_) => Some(Source::Iterable(4)),
                        Storage::Dictionary(_) => Some(Source::Iterable(6)),
                        Storage::Set(_) => Some(Source::Iterable(7)),
                        Storage::File(file) if file.memory_class().is_some() => {
                            Some(Source::Memory)
                        }
                        _ => None,
                    })
            }
        }
        6 => {
            // SAFETY: the rooted record owns its concrete descriptor. A
            // Python instance is never a sequence of its implementation slots.
            let layout = unsafe { records::descriptor(word as *const usize) };
            layout
                .class_semantics()
                .is_none()
                .then_some(Source::Iterable(5))
        }
        8 => Some(Source::Iterable(2)),
        10 if let Some(value) = string_enums::string_value(word) => {
            text = value;
            input = StrOwner::as_ptr(&text) as usize;
            Some(Source::Iterable(1))
        }
        _ => None,
    };
    let cursor = match origin {
        Some(Source::Iterable(mode)) => {
            // SAFETY: the selected mode describes this live concrete value.
            unsafe { sources::acquire(mode, input)? }
        }
        // A memory stream is its own iterator. Keep the original object
        // for identity comparisons and share its position with every alias.
        // SAFETY: this projected memory stream is rooted by the erased value.
        Some(Source::Memory) => return unsafe { reacquire(word) },
        None => {
            // SAFETY: the original erased value still roots this exact word.
            let name = unsafe { exceptions::word_type_name(kind, word) };
            return Err(Error::new(
                Kind::TypeError,
                format!("'{name}' object is not iterable"),
            ));
        }
    };
    Ok(adapter(Adapter::Erased(cursor)))
}

/// # Safety
/// The caller roots a live cursor, possibly a memory stream.
pub(super) unsafe fn reacquire(word: usize) -> Result<crate::ObjectOwner, Error> {
    // SAFETY: only the closed flag escapes this brief immutable borrow.
    let closed = unsafe {
        object(word as *const Object)
            .0
            .with(|storage| matches!(storage, Storage::File(file) if file.closed()))
    };
    if closed {
        return Err(Error::new(
            Kind::ValueError,
            "I/O operation on closed file.",
        ));
    }
    // SAFETY: acquire an independent owner from the caller's rooted handle.
    Ok(unsafe { crate::ObjectOwner::acquire_word(word) })
}

pub(super) fn next(cursor: &Object) -> ItemResult {
    next_item(cursor)?.map(box_item).transpose()
}

/// A file can reach the generic cursor protocol only as an erased memory
/// stream. Its next line is boxed at the same boundary as a container item.
pub(in crate::objects) fn next_line(file: &mut files::FileState) -> ItemResult {
    let (word, kind) = match file.memory_class() {
        Some((_, 19)) => {
            let line = file.read_line_bytes()?;
            if line.is_empty() {
                return Ok(None);
            }
            let bytes = crate::BytesOwner::try_new(line).map_err(|_| Error::allocation())?;
            (
                crate::BytesOwner::into_raw(bytes) as usize,
                WordKind::new(8),
            )
        }
        Some((_, 20)) => {
            let line = file.readline()?;
            if line.is_empty() {
                return Ok(None);
            }
            let text = StrOwner::try_new(line).map_err(|_| Error::allocation())?;
            (StrOwner::into_raw(text) as usize, WordKind::STR)
        }
        _ => unreachable!("expected a memory stream cursor"),
    };
    // SAFETY: the line transfers its one owned word of the matching kind.
    box_item(unsafe { OwnedWord::from_owned(word, kind) }).map(Some)
}

fn box_item(value: OwnedWord) -> Result<OwnedWord, Error> {
    // SAFETY: this item roots its concrete payload through normalization,
    // including optional fields and union members with their original tags.
    let data = unsafe {
        let (kind, word) = boxed_values::concrete(value.kind, value.word);
        kind.acquire(word)
    };
    let boxed = crate::ObjectOwner::try_new(Object(StorageCell::new(Storage::ObjectValue(data))))
        .map_err(|_| Error::allocation())?;
    // SAFETY: the box owns its payload independently of the raw field.
    Ok(unsafe {
        OwnedWord::from_owned(
            crate::ObjectOwner::into_raw(boxed) as usize,
            WordKind::OBJECT,
        )
    })
}

#[test]
fn bytearray_cursor_sees_appends_until_exhaustion() {
    let array = crate::ObjectOwner::new(Object(StorageCell::new(Storage::ByteArray(vec![7]))));
    // SAFETY: the array is rooted through boxing. The cursor acquires it below.
    let view = unsafe {
        crate::ObjectOwner::from_raw(boxed_values::imre_box_value(
            5,
            crate::ObjectOwner::as_ptr(&array) as usize,
        ))
    };
    // SAFETY: the view roots the checked bytearray.
    let cursor = unsafe { acquire(crate::ObjectOwner::as_ptr(&view) as usize) }
        .ok()
        .unwrap();
    drop(view);
    let pull = || {
        let item = next_item(&cursor).ok().unwrap()?;
        // SAFETY: the item owns the boxed byte through inspection.
        let (tag, word) = unsafe { exceptions::exit_word(item.word as *const Object) };
        assert_eq!(tag.raw(), 2);
        Some(word)
    };
    // SAFETY: pushes run on the owning thread between pulls, after each
    // storage borrow has ended. No buffer pointer or reference escapes.
    let push = |n| unsafe {
        array.0.with_mut(|storage| {
            let Storage::ByteArray(bytes) = storage else {
                unreachable!()
            };
            bytes.push(n);
        })
    };
    assert_eq!(pull(), Some(Int::small(7).unwrap().0));
    push(255);
    assert_eq!(pull(), Some(Int::small(255).unwrap().0));
    assert_eq!(pull(), None);
    push(11);
    assert_eq!(pull(), None);
}

#[test]
fn erased_cursor_owns_input_and_each_result_after_source_release() {
    let bytes = crate::BytesOwner::new(vec![0, 255]);
    // SAFETY: the bytes owner remains live until the view retains it.
    let view = unsafe {
        crate::ObjectOwner::from_raw(boxed_values::imre_box_value(
            8,
            crate::BytesOwner::as_ptr(&bytes) as usize,
        ))
    };
    // SAFETY: acquisition borrows the rooted view and takes its own reference.
    let cursor = unsafe { acquire(crate::ObjectOwner::as_ptr(&view) as usize) }
        .ok()
        .unwrap();
    drop(view);
    drop(bytes);
    let first = next_item(&cursor).ok().flatten().unwrap();
    let second = next_item(&cursor).ok().flatten().unwrap();
    assert!(next_item(&cursor).ok().unwrap().is_none());
    drop(cursor);
    for (item, expected) in [(first, 0), (second, 255)] {
        assert_eq!(item.kind, WordKind::OBJECT);
        // SAFETY: each result still owns its boxed integer after exhaustion.
        let (tag, word) = unsafe { exceptions::exit_word(item.word as *const Object) };
        assert_eq!(tag.raw(), 2);
        assert_eq!(word, Int::small(expected).unwrap().0);
    }
}
