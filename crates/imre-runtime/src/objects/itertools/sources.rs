//! Acquire concrete sources at the constructor's specified point. Sequence pulls
//! reread the live length; dictionary and set cursors keep their mutation checks.
use crate::Word;

use super::*;
use std::cell::{Cell, RefCell};

pub(in crate::objects) struct Sequence {
    owner: RefCell<Option<OwnedWord>>,
    index: Cell<usize>,
}

impl Sequence {
    fn new(owner: OwnedWord) -> Self {
        Self {
            owner: RefCell::new(Some(owner)),
            index: Cell::new(0),
        }
    }

    pub(super) fn next(&self) -> Result<Option<OwnedWord>, Error> {
        let index = self.index.get();
        let item = {
            let owner = self.owner.borrow();
            let Some(owner) = owner.as_ref() else {
                return Ok(None);
            };
            Self::item_at(owner, index)?
        };
        if item.is_some() {
            self.index.set(index + 1);
        } else {
            self.owner.take();
        }
        Ok(item)
    }

    pub(super) fn item_at(owner: &OwnedWord, index: usize) -> Result<Option<OwnedWord>, Error> {
        // SAFETY: the constructor roots a list, bytearray or tuple of this
        // kind. Copy or acquire the element before releasing any storage borrow.
        Ok(unsafe {
            match owner.kind.raw() {
                4 => (&*(owner.word as *const List))
                    .0
                    .with(|values| values.get(index).map(|n| WordKind::new(2).acquire(n.0))),
                5 => object(owner.word as *const Object).0.with(|storage| {
                    if let Storage::ByteArray(bytes) = storage {
                        return Ok(bytes.get(index).map(|&byte| {
                            let n = Int::from_usize(usize::from(byte));
                            OwnedWord::from_owned(n.into_raw(), WordKind::new(2))
                        }));
                    }
                    let values = storage.sequence_storage();
                    if let Some(rows) = values.rows() {
                        return (index < rows.len())
                            .then(|| rows.owned_row(index))
                            .transpose();
                    }
                    let values = values.resolved()?;
                    Ok(values.values.get(index).map(|&v| values.kind.acquire(v)))
                })?,
                6 => {
                    let tuple = owner.word as *const Word;
                    let layout = records::descriptor(tuple);
                    (index < layout.len()).then(|| {
                        let kind = WordKind::new(*layout.kinds.add(index));
                        kind.acquire(kind.read_record_field(tuple.add(index)))
                    })
                }
                _ => unreachable!(),
            }
        })
    }
}

/// The compiler supplies a rooted value of the exact selected source form.
pub(super) unsafe fn acquire(mode: u32, source: Word) -> Result<crate::ObjectOwner, Error> {
    // SAFETY: all leaf constructors return one independent owner. A cursor
    // input is already an iterator, so its position and identity are shared.
    unsafe {
        let pointer = match mode {
            0 => return Ok(crate::ObjectOwner::acquire_word(source)),
            1 => sequences::imre_str_iter(source as *const Str),
            2 => bytes::iter(source as *const Bytes),
            3..=5 => {
                let owner = WordKind::new(mode + 1).acquire(source);
                return Ok(adapter(Adapter::Sequence(Sequence::new(owner))));
            }
            6 => mappings::imre_dict_iter(source as *const Object, 0),
            7 => mappings::set_iter(source as *const Object)?,
            8 => return erased::acquire(source),
            _ => fail("SystemError", "invalid iterable representation"),
        };
        Ok(crate::ObjectOwner::from_raw(pointer))
    }
}

/// Collect one source without retaining its iterator past exhaustion or failure.
pub(super) unsafe fn collect(mode: u32, word: Word) -> Result<Vec<OwnedWord>, Error> {
    // SAFETY: caller roots the source with this compiler-selected representation.
    let cursor = unsafe { acquire(mode, word)? };
    let mut items = Vec::new();
    while let Some(item) = next_item(&cursor)? {
        items.try_reserve(1).map_err(|_| Error::memory_error())?;
        items.push(item);
    }
    Ok(items)
}

/// # Safety
/// The mode describes the rooted source. On success the result owns a tuple record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_iterable_tuple(mode: u32, word: Word) -> *const Word {
    // SAFETY: the compiler supplies this source's concrete representation.
    match unsafe { collect(mode, word) }
        .and_then(|items| records::tuples::tuple_from_words(items.into_iter()))
    {
        Ok(tuple) => tuple.into_word() as *const Word,
        Err(error) => error.returning(std::ptr::null()),
    }
}

#[derive(Clone)]
pub(in crate::objects) struct Progression {
    current: RefCell<Int>,
    step: Int,
    stop: Int,
    ascending: bool,
}

impl Progression {
    fn new(start: Int, stop: Int, step: Int) -> crate::Result<Self> {
        let sign = step.cmp(&Int::from_usize(0));
        if sign.is_eq() {
            return Err(Error::new(
                Kind::ValueError,
                "range() arg 3 must not be zero",
            ));
        }
        Ok(Self {
            current: RefCell::new(start),
            step,
            stop,
            ascending: sign.is_gt(),
        })
    }

    /// Collect a nonempty range of tagged integers in a single allocation.
    pub(super) fn collect_small(&self) -> Option<crate::Result<Vec<Int>>> {
        let mut current = self.current.borrow_mut();
        // SAFETY: all three integer owners remain live throughout the calculation.
        let count = unsafe { crate::small_range_trips(current.0, self.stop.0, self.step.0) }?;
        let mut values = Vec::new();
        if values.try_reserve_exact(count).is_err() {
            return Some(Err(Error::allocation()));
        }
        // Every yielded value lies between the tagged endpoints. A tagged word
        // is 2*n + 1, so clearing the step's tag gives the stride in words.
        let mut word = current.0;
        let stride = self.step.0 & !1;
        values.extend((0..count).map(|_| {
            let value = Int(word);
            word = word.wrapping_add(stride);
            value
        }));
        // The successor of the last element may require a heap integer.
        *current = values.last().unwrap().add(&self.step);
        Some(Ok(values))
    }

    pub(super) fn remaining(&self) -> Int {
        range_length(&self.current.borrow(), &self.stop, &self.step)
    }

    fn next_int(&self) -> Option<Int> {
        let mut current = self.current.borrow_mut();
        let order = current.cmp(&self.stop);
        if (self.ascending && order.is_ge()) || (!self.ascending && order.is_le()) {
            return None;
        }
        let next = current.add(&self.step);
        Some(std::mem::replace(&mut *current, next))
    }

    pub(super) fn next(&self) -> Option<OwnedWord> {
        let n = self.next_int()?;
        // SAFETY: transfer the cursor's previous integer to the matching word kind.
        Some(unsafe { OwnedWord::from_owned(n.into_raw(), WordKind::new(2)) })
    }
}

fn range_length(current: &Int, stop: &Int, step: &Int) -> Int {
    // SAFETY: all three components are rooted for the duration of the calculation.
    if let Some(count) = unsafe { crate::small_range_trips(current.0, stop.0, step.0) } {
        return Int::from_usize(count);
    }
    let step = step.big();
    let (distance, stride) = if step.sign() == num_bigint::Sign::Plus {
        (
            stop.big().as_ref() - current.big().as_ref(),
            step.into_owned(),
        )
    } else {
        (current.big().as_ref() - stop.big().as_ref(), -step.as_ref())
    };
    if distance.sign() != num_bigint::Sign::Plus {
        Int::from_usize(0)
    } else {
        Int::new((distance - 1u8) / stride + 1u8)
    }
}

/// # Safety
/// The four integer operands are rooted and range construction checked the step.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_range_index(
    start: Word,
    stop: Word,
    step: Word,
    index: Word,
) -> Word {
    // SAFETY: borrow the caller's owners without retaining or transferring them.
    let (start, stop, step, index) = unsafe {
        (
            Int::borrow(start),
            Int::borrow(stop),
            Int::borrow(step),
            Int::borrow(index),
        )
    };
    let len = range_length(&start, &stop, &step);
    let zero = Int::from_usize(0);
    let adjusted;
    let index = if index.cmp(&zero).is_lt() {
        adjusted = len.add(&index);
        &adjusted
    } else {
        &*index
    };
    if index.cmp(&zero).is_lt() || !index.cmp(&len).is_lt() {
        return Error::new(Kind::IndexError, "range object index out of range").returning(0);
    }
    match crate::integer_binary(index, &step, 2) {
        Ok(offset) => start.add(&offset).into_raw(),
        Err(error) => error.returning(0),
    }
}

/// # Safety
/// Arguments are rooted canonical integers. A zero stop means an unbounded count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_progression(start: Word, stop: Word, step: Word) -> *const Object {
    // SAFETY: acquire the integer arguments before returning the independent cursor.
    let (start, stop, step) = unsafe {
        (
            (*Int::borrow(start)).clone(),
            (stop != 0).then(|| (*Int::borrow(stop)).clone()),
            (*Int::borrow(step)).clone(),
        )
    };
    let Some(stop) = stop else {
        return crate::ObjectOwner::into_raw(adapter(Adapter::Count {
            current: RefCell::new(CountValue::Int(start)),
            step: CountValue::Int(step),
        }));
    };
    match Progression::new(start, stop, step) {
        Ok(range) => crate::ObjectOwner::into_raw(adapter(Adapter::Progression(range))),
        Err(error) => error.returning(std::ptr::null()),
    }
}

/// Uses the same failure markers as the integer-list join.
///
/// # Safety
/// The caller roots an exact string and three canonical integer arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_join_int_range(
    separator: *const Str,
    start: usize,
    stop: usize,
    step: usize,
) -> *const Str {
    // SAFETY: the separator and the integer operands stay rooted for this call.
    let (separator, range) = unsafe {
        (
            &*separator,
            Progression::new(
                (*Int::borrow(start)).clone(),
                (*Int::borrow(stop)).clone(),
                (*Int::borrow(step)).clone(),
            ),
        )
    };
    match range {
        // Cloning the closure copies the cursor, so rendering can replay it.
        Ok(range) => stdlib::join_decimal(separator, std::iter::from_fn(move || range.next_int())),
        Err(error) => error.returning(std::ptr::null()),
    }
}

#[test]
fn decimal_join_replays_a_descending_range_across_the_tagged_boundary() {
    let n = crate::MAX_SMALL;
    let [start, stop, step] = [n + 1, n - 1, -1].map(|v| Int::new(v.into()));
    let separator = Str::new("雪\0");
    // SAFETY: all four owners remain live through the call.
    let raw = unsafe { imre_str_join_int_range(&separator, start.0, stop.0, step.0) };
    assert!(raw.addr() > 1);
    // SAFETY: success transfers one string owner.
    let result = unsafe { StrOwner::from_raw(raw) };
    assert_eq!(result.as_str(), format!("{}雪\0{n}", n + 1));
}
