//! Bounded reuse for private splits and immutable records parsed from short labels.
use super::*;
use crate::Word;
use crate::objects::words::{OwnedWord, WordKind};
use std::hash::BuildHasher;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Operation {
    Split(u8),
    Parser(usize),
}

type Entry = (StrOwner, Operation, OwnedWord);

thread_local! {
    static CACHE: std::cell::RefCell<[Option<Entry>; 256]> =
        const { std::cell::RefCell::new([const { None }; 256]) };
    static HASH: hashbrown::DefaultHashBuilder = hashbrown::DefaultHashBuilder::default();
    static DECIMAL: std::cell::RefCell<(Word, Option<StrOwner>)> =
        const { std::cell::RefCell::new((0, None)) };
}

/// Repeated parameters often label a batch of records. Keep one decimal
/// spelling, taking an extra owner only after a small integer repeats.
///
/// # Safety
/// The argument is a rooted tagged integer. String identity is unobserved.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_str_repeated(value: Word) -> *const Str {
    // SAFETY: boxed integers stay rooted and always take the checked path.
    if unsafe { Int::borrow(value) }.as_small().is_none() {
        // SAFETY: the original root lasts through the conversion.
        return unsafe { crate::imre_int_str(value) };
    }
    DECIMAL.with_borrow_mut(|(last, owner)| {
        if *last == value
            && let Some(text) = owner
        {
            return StrOwner::into_raw(text.clone());
        }
        // SAFETY: this integer is immediate. A successful conversion gives
        // the caller one owner and permits acquiring a second for the cache.
        unsafe {
            let text = crate::imre_int_str(value);
            *owner =
                (*last == value && !text.is_null()).then(|| StrOwner::acquire_word(text as Word));
            *last = value;
            text
        }
    })
}

impl Operation {
    fn slot(self, source: &Str) -> Option<u8> {
        (source.capacity() <= 64).then(|| HASH.with(|h| h.hash_one((self, source.as_str())) as u8))
    }

    fn get(self, slot: u8, source: &Str) -> Option<Word> {
        CACHE.with_borrow(|slots| {
            // Two adjacent choices avoid churn when hot labels collide.
            for i in [slot, slot ^ 1] {
                let (previous, op, owner) = slots[usize::from(i)].as_ref()?;
                if self == *op && **previous == *source {
                    // SAFETY: the entry owns this nonzero word of the stored kind.
                    return Some(unsafe { owner.kind.acquire(owner.word) }.into_word());
                }
            }
            None
        })
    }

    /// Both the string and nonzero word of the operation's kind are rooted.
    unsafe fn store(self, slot: u8, source: *const Str, result: Word) {
        let kind = match self {
            Self::Split(_) => WordKind::OBJECT,
            Self::Parser(_) => WordKind::new(6),
        };
        // SAFETY: both handles are borrowed. Cache eviction can only release
        // immutable strings, records and private sequences of strings.
        let entry = unsafe {
            (
                StrOwner::acquire_word(source as Word),
                self,
                kind.acquire(result),
            )
        };
        CACHE.with_borrow_mut(|slots| {
            let mut i = usize::from(slot);
            if slots[i].is_some() && slots[i ^ 1].is_none() {
                i ^= 1;
            }
            slots[i] = Some(entry);
        });
    }
}

/// # Safety
/// Same ABI as imre_str_split. The separator is one byte, with no limit or
/// reverse. The list cannot escape and field identities are unobserved.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_split_private(
    value: *const Str,
    separator: *const Str,
    maxsplit: Word,
    reverse: u32,
) -> *const Object {
    // SAFETY: the compiler supplies a rooted source and one-byte separator.
    let (source, byte) = unsafe { (&*value, (*separator).as_bytes()[0]) };
    debug_assert_eq!((maxsplit, reverse), (Word::MAX, 0));
    let op = Operation::Split(byte);
    let slot = op.slot(source);
    if let Some(word) = slot.and_then(|s| op.get(s, source)) {
        return word as *const Object;
    }
    // SAFETY: the original operands remain rooted. A successful split returns
    // a fresh sequence, for which the cache can take a second owner.
    unsafe {
        let list = imre_str_split(value, separator, maxsplit, reverse);
        if let Some(slot) = slot
            && !list.is_null()
        {
            op.store(slot, value, list as Word);
        }
        list
    }
}

/// # Safety
/// The input remains rooted. The parser address identifies an exact record
/// descriptor. A hit transfers one owner to the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_label_lookup(parser: *const (), value: *const Str) -> Word {
    let op = Operation::Parser(parser as usize);
    // SAFETY: the parsing function borrows its string argument.
    let source = unsafe { &*value };
    op.slot(source)
        .and_then(|slot| op.get(slot, source))
        .unwrap_or(0)
}

/// # Safety
/// A nonzero result must be a rooted record of the parser's layout. All
/// fields are immutable values or string lists proven private and read-only.
/// Missing and failed parses leave no cache entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_label_store(parser: *const (), value: *const Str, result: Word) {
    let op = Operation::Parser(parser as usize);
    // SAFETY: the caller holds both owners until the parser returns.
    unsafe {
        if result != 0
            && let Some(slot) = op.slot(&*value)
        {
            op.store(slot, value, result);
        }
    }
}
