//! Iterators keep their input owners even when other consumers share the cursor.
use crate::Word;

use super::*;
use words::WordKind;

/// A finite or unbounded cursor that retains the same element across pulls.
#[derive(Clone)]
pub(crate) struct Repeat<T> {
    pub(crate) value: T,
    pub(crate) remaining: Option<usize>,
}

impl<T: Clone> Repeat<T> {
    pub(crate) fn new(value: T, times: Option<&Int>) -> crate::Result<Self> {
        let remaining = times.map(ssize).transpose()?.map(|n| n.max(0) as usize);
        Ok(Self { value, remaining })
    }

    pub(crate) fn next(&mut self) -> Option<T> {
        if let Some(remaining) = &mut self.remaining {
            *remaining = remaining.checked_sub(1)?;
        }
        Some(self.value.clone())
    }
}

fn ssize(value: &Int) -> Result<i64, Error> {
    value
        .as_small()
        .or_else(|| value.big().to_i64())
        .ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C ssize_t",
            )
        })
}

/// # Safety
/// The caller roots the iterator and the canonical integer default.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cursor_length_hint(cursor: *const Object, default: Word) -> Word {
    // SAFETY: both arguments remain independently rooted during this read.
    unsafe {
        let default = Int::borrow(default);
        if let Err(error) = ssize(&default) {
            return error.returning(0);
        }
        let remaining = object(cursor).0.with(|storage| match storage {
            Storage::Repeat(repeat) => repeat.remaining.map(Int::from_usize),
            Storage::DequeIterator(iterator) => Some(Int::from_usize(iterator.remaining)),
            Storage::IteratorAdapter(state) => match state.as_ref() {
                Adapter::Progression(progression) => Some(progression.remaining()),
                _ => None,
            },
            _ => None,
        });
        if let Some(remaining) = remaining {
            if let Err(error) = ssize(&remaining) {
                return error.returning(0);
            }
            remaining.into_raw()
        } else {
            (*default).clone().into_raw()
        }
    }
}

/// # Safety
/// The caller roots a value of the exact supplied kind. A nonzero `times`
/// is a rooted canonical integer; zero means that the argument was omitted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_repeat(kind: u32, value: Word, times: Word) -> *const Object {
    // SAFETY: a nonzero count is rooted by the caller throughout conversion.
    let times = (times != 0).then(|| unsafe { Int::borrow(times) });
    // SAFETY: the kind describes the caller's rooted argument.
    let value = unsafe { WordKind::new(kind).acquire(value) };
    match Repeat::new(value, times.as_deref()) {
        Ok(repeat) => crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(
            StorageCell::new(Storage::Repeat(repeat)),
        ))),
        Err(error) => error.returning(std::ptr::null()),
    }
}

mod combinatorial;
mod count;
pub(super) mod erased;
mod tokenizer;
pub(crate) use count::CountValue;
mod counter_elements;
mod heap;
mod record;
mod sources;
mod tee;
use std::cell::{Cell, RefCell};

pub(super) enum Adapter {
    ListChain(ListChain),
    Producer(Rc<contexts::Manager>),
    Record(record::RecordNext),
    Tokenizer(RefCell<Option<Box<tokenizer::Cursor>>>),
    BytesUntil(RefCell<Option<(OwnedWord, OwnedWord)>>),
    CounterElements(RefCell<counter_elements::Elements>),
    Combinatorial(RefCell<combinatorial::Cursor>),
    HeapMerge(RefCell<heap::Merge>),
    Batched(RefCell<Batch>),
    Sequence(sources::Sequence),
    Erased(crate::ObjectOwner),
    Progression(sources::Progression),
    Count {
        current: RefCell<CountValue>,
        step: CountValue,
    },
    Slice(Slice),
    Tee(tee::Fork),
    Cycle(Cycle),
    PathWalk(paths::Walker),
    Format(format_cursors::Cursor),
}

pub(super) fn adapter(state: Adapter) -> crate::ObjectOwner {
    crate::ObjectOwner::new(Object(StorageCell::new(Storage::IteratorAdapter(Rc::new(
        state,
    )))))
}

fn next_item(source: &Object) -> Result<Option<OwnedWord>, Error> {
    mappings::pull(source).map(|next| {
        next.map(|(item, value)| {
            debug_assert!(value.is_none());
            item
        })
    })
}

type ItemResult = Result<Option<OwnedWord>, Error>;

enum Advance {
    Pull(crate::ObjectOwner),
    Return(ItemResult),
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let mut source = self.take_source();
        while let Some(cursor) = source {
            let Ok(cursor) = crate::ObjectOwner::try_unwrap(cursor) else {
                break;
            };
            let Storage::IteratorAdapter(state) = cursor.0.into_inner() else {
                break;
            };
            let Ok(mut state) = Rc::try_unwrap(state) else {
                break;
            };
            // Detach the next owner before this adapter's fields are destroyed.
            source = state.take_source();
        }
    }
}

impl Adapter {
    fn take_source(&mut self) -> Option<crate::ObjectOwner> {
        match self {
            Self::ListChain(chain) => chain.tail.get_mut().take(),
            Self::Tee(fork) => fork.take_source(),
            Self::Batched(batch) => batch.get_mut().source.take(),
            Self::Slice(slice) => slice.source.get_mut().take(),
            Self::Cycle(cycle) => cycle.source.get_mut().take(),
            _ => None,
        }
    }

    pub(super) fn write_repr(
        &self,
        output: &mut super::values::ReprWriter<'_>,
        owner: *const Object,
    ) -> std::fmt::Result {
        use std::fmt::Write;
        let name = match self {
            Self::Count { current, step } => {
                write!(output, "count({}", current.borrow())?;
                if !matches!(step, CountValue::Int(n) if n.as_small() == Some(1)) {
                    write!(output, ", {step}")?;
                }
                output.write_char(')')?;
                return Ok(());
            }
            Self::Progression(_) => "range_iterator",
            Self::Batched(_) => "itertools.batched",
            Self::Combinatorial(cursor) => cursor.borrow().name(),
            Self::HeapMerge(_) => return write!(output, "<generator object merge at {owner:p}>"),
            Self::CounterElements(_) | Self::ListChain(_) => "itertools.chain",
            Self::Producer(_) => "generator",
            Self::Record(record) => return record.write_repr(output),
            Self::Tokenizer(_) => "_tokenize.TokenizerIter",
            Self::BytesUntil(_) => "callable_iterator",
            Self::Sequence(_) | Self::Erased(_) => "iterator",
            Self::Tee(_) => "itertools._tee",
            Self::Slice(_) => "itertools.islice",
            Self::Cycle(_) => "itertools.cycle",
            Self::Format(cursor) => cursor.name(),
            Self::PathWalk(walk) => {
                return write!(output, "<generator object {} at {owner:p}>", walk.name());
            }
        };
        write!(output, "<{name} object at {owner:p}>")
    }

    fn advance(&self, item: Option<ItemResult>) -> Advance {
        match self {
            Self::ListChain(chain) => chain.advance(item),
            Self::Tee(fork) => fork.advance(item),
            Self::Batched(batch) => batch.borrow_mut().advance(item),
            Self::Slice(slice) => slice.advance(item),
            Self::Cycle(cycle) => cycle.advance(item),
            _ => unreachable!("only composed cursors request source items"),
        }
    }

    fn next_composed(&self) -> Result<Option<OwnedWord>, Error> {
        let mut nested = smallvec::SmallVec::<[Rc<Self>; 8]>::new();
        let mut step = self.advance(None);
        loop {
            let item = match step {
                Advance::Return(result) => {
                    if nested.pop().is_none() {
                        return result;
                    }
                    result
                }
                Advance::Pull(source) => {
                    // SAFETY: only the adapter owner escapes the storage borrow.
                    let composed = unsafe {
                        source.0.with(|storage| match storage {
                            Storage::IteratorAdapter(state)
                                if matches!(
                                    **state,
                                    Self::Tee(_)
                                        | Self::ListChain(_)
                                        | Self::Slice(_)
                                        | Self::Cycle(_)
                                        | Self::Batched(_)
                                ) =>
                            {
                                Some(Rc::clone(state))
                            }
                            _ => None,
                        })
                    };
                    if let Some(state) = composed {
                        if nested.try_reserve(1).is_ok() {
                            step = state.advance(None);
                            nested.push(state);
                            continue;
                        }
                        Err(Error::allocation())
                    } else {
                        next_item(&source)
                    }
                }
            };
            step = nested.last().map_or(self, Rc::as_ref).advance(Some(item));
        }
    }

    pub(super) fn next(&self) -> Result<Option<OwnedWord>, Error> {
        match self {
            Self::Combinatorial(cursor) => cursor.borrow_mut().next(),
            Self::HeapMerge(cursor) => cursor.borrow_mut().next(),
            Self::CounterElements(elements) => elements.borrow_mut().next(),
            Self::Producer(owner) => owner.pull(),
            Self::Record(record) => record.pull(false),
            Self::Tokenizer(state) => tokenizer::pull(state),
            Self::BytesUntil(state) => next_bytes(state),
            Self::Sequence(seq) => seq.next(),
            Self::Erased(cursor) => erased::next(cursor),
            Self::Progression(count) => Ok(count.next()),
            Self::Count { current, step } => {
                let mut value = current.borrow_mut();
                let next = value.successor(step)?;
                Ok(Some(std::mem::replace(&mut *value, next).into_word()))
            }
            Self::Tee(_)
            | Self::ListChain(_)
            | Self::Slice(_)
            | Self::Cycle(_)
            | Self::Batched(_) => self.next_composed(),
            Self::PathWalk(walk) => walk.next(),
            Self::Format(cursor) => cursor.next(),
        }
    }
}

/// # Safety
/// Root a native Callable[[], bytes] record and an exact bytes sentinel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_until(reader: *const (), stop: *const Bytes) -> *const Object {
    // SAFETY: the two checked operands outlive both acquisitions.
    let pair = unsafe {
        (
            WordKind::new(6).acquire(reader as usize),
            WordKind::new(8).acquire(stop as usize),
        )
    };
    crate::ObjectOwner::into_raw(adapter(Adapter::BytesUntil(RefCell::new(Some(pair)))))
}

fn next_bytes(state: &RefCell<Option<(OwnedWord, OwnedWord)>>) -> ItemResult {
    // Retain the callable and stop value across arbitrary reader code. Do
    // not hold a storage or RefCell borrow while invoking the reader.
    let Some((reader, stop)) = state.borrow().clone() else {
        return Ok(None);
    };
    #[repr(C)]
    struct Reader {
        call: unsafe extern "C" fn(*const ()) -> *const Bytes,
        context: *const (),
    }
    // SAFETY: every native callable starts with the entry and context.
    // The compiler checked the nullary bytes return ABI at construction.
    let ptr = unsafe {
        let callback = &*(reader.word as *const Reader);
        (callback.call)(callback.context)
    };
    if ptr.is_null() {
        let done = exceptions::imre_error_matches(Kind::StopIteration as u32) != 0;
        let error = exceptions::take_pending().expect("failed reader sets an exception");
        if !done {
            return Err(Error::raised(error));
        }
    } else {
        // SAFETY: the return transfers one bytes owner.
        let value = unsafe { OwnedWord::from_owned(ptr as usize, WordKind::new(8)) };
        // SAFETY: value and the checked bytes sentinel each retain their
        // buffer while the two immutable byte slices are compared.
        if unsafe { (*ptr).as_slice() != (*(stop.word as *const Bytes)).as_slice() } {
            return Ok(Some(value));
        }
    }
    state.take();
    Ok(None)
}

pub(super) struct ListChain {
    prefix: RefCell<Option<crate::ObjectOwner>>,
    tail: RefCell<Option<crate::ObjectOwner>>,
}

impl ListChain {
    fn advance(&self, item: Option<ItemResult>) -> Advance {
        match item {
            Some(Ok(None)) => {
                // Switch only on exhaustion. An exception leaves the active
                // iterator in place so the next call can retry it.
                if self.prefix.take().is_none() {
                    self.tail.take();
                    return Advance::Return(Ok(None));
                }
            }
            Some(result) => return Advance::Return(result),
            None => {}
        }
        // Keep both borrows out of the actual pull, which can invoke user code.
        let source = self
            .prefix
            .borrow()
            .clone()
            .or_else(|| self.tail.borrow().clone());
        match source {
            Some(source) => Advance::Pull(source),
            None => Advance::Return(Ok(None)),
        }
    }
}

/// # Safety
/// The caller roots a list of the supplied mode and a cursor of the same
/// element type. Neither source is advanced by construction.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_chain(mode: u32, prefix: usize, tail: usize) -> *const Object {
    debug_assert!(matches!(mode, 3 | 4));
    // SAFETY: list acquisition retains its owner and reads its live length
    // on each pull. Mode zero acquires the original iterator at its position.
    let prefix = match unsafe { sources::acquire(mode, prefix) } {
        Ok(source) => source,
        Err(error) => return error.returning(std::ptr::null()),
    };
    // SAFETY: tail is a rooted iterator, as required by the caller contract.
    let tail = unsafe { crate::ObjectOwner::acquire_word(tail) };
    crate::ObjectOwner::into_raw(adapter(Adapter::ListChain(ListChain {
        prefix: RefCell::new(Some(prefix)),
        tail: RefCell::new(Some(tail)),
    })))
}

#[derive(Clone, Copy)]
enum Incomplete {
    Emit,
    Reject,
    Drop,
    StrictZip,
}

pub(super) struct Batch {
    source: Option<crate::ObjectOwner>,
    size: usize,
    incomplete: Incomplete,
    pending: Vec<OwnedWord>,
}

impl Batch {
    fn advance(&mut self, item: Option<ItemResult>) -> Advance {
        match item {
            Some(Ok(Some(value))) => self.pending.push(value),
            Some(end) => {
                self.source.take();
                if end.is_err() || self.pending.is_empty() {
                    self.pending.clear();
                    return Advance::Return(end);
                }
                match self.incomplete {
                    Incomplete::Emit => {}
                    Incomplete::Drop => {
                        self.pending.clear();
                        return Advance::Return(Ok(None));
                    }
                    Incomplete::Reject => {
                        self.pending.clear();
                        return Advance::Return(Err(Error::new(
                            Kind::ValueError,
                            "batched(): incomplete batch",
                        )));
                    }
                    Incomplete::StrictZip => {
                        let count = self.pending.len();
                        self.pending.clear();
                        let previous = if count == 1 {
                            "argument 1".to_owned()
                        } else {
                            format!("arguments 1-{count}")
                        };
                        return Advance::Return(Err(Error::new(
                            Kind::ValueError,
                            format!("zip() argument {} is shorter than {previous}", count + 1),
                        )));
                    }
                }
            }
            None if self.source.is_none() => return Advance::Return(Ok(None)),
            None if self.pending.try_reserve_exact(self.size).is_err() => {
                return Advance::Return(Err(Error::allocation()));
            }
            None => {}
        }
        if let Some(source) = &self.source
            && self.pending.len() < self.size
        {
            return Advance::Pull(source.clone());
        }
        Advance::Return(records::tuples::tuple_from_words(self.pending.drain(..)).map(Some))
    }
}

/// # Safety
/// The source has the supplied cursor mode and n is a rooted canonical int.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_batched(
    mode: u32,
    source: Word,
    n: Word,
    strict: u32,
) -> *const Object {
    // SAFETY: the caller roots both operands through iterator acquisition.
    let result = unsafe {
        ssize(&Int::borrow(n)).and_then(|n| {
            if n < 1 {
                return Err(Error::new(Kind::ValueError, "n must be at least one"));
            }
            Ok(adapter(Adapter::Batched(RefCell::new(Batch {
                source: Some(sources::acquire(mode, source)?),
                size: n as usize,
                incomplete: if strict != 0 {
                    Incomplete::Reject
                } else {
                    Incomplete::Emit
                },
                pending: Vec::new(),
            }))))
        })
    };
    finish(result.map(crate::ObjectOwner::into_raw), std::ptr::null())
}

/// # Safety
/// The caller roots a value of the selected iterable representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_iterable_cursor(mode: u32, source: usize) -> *const Object {
    // SAFETY: acquire an independent owner while the operand remains live.
    let result = unsafe {
        if mode == 0 {
            erased::reacquire(source)
        } else {
            sources::acquire(mode, source)
        }
    };
    finish(result.map(crate::ObjectOwner::into_raw), std::ptr::null())
}

/// # Safety
/// The caller provides one rooted native iterator and a canonical integer
/// count. A nonpositive count leaves zip with no inputs and no rows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_shared_zip(
    mode: u32,
    source: usize,
    times: usize,
    strict: u32,
) -> *const Object {
    // SAFETY: the compiler checked the iterator identity and both roots.
    let result = unsafe {
        ssize(&Int::borrow(times)).and_then(|times| {
            let size = times.max(0) as usize;
            let source = (size != 0)
                .then(|| sources::acquire(mode, source))
                .transpose()?;
            Ok(adapter(Adapter::Batched(RefCell::new(Batch {
                source,
                size,
                incomplete: if strict != 0 {
                    Incomplete::StrictZip
                } else {
                    Incomplete::Drop
                },
                pending: Vec::new(),
            }))))
        })
    };
    finish(result.map(crate::ObjectOwner::into_raw), std::ptr::null())
}

pub(super) struct Slice {
    source: RefCell<Option<crate::ObjectOwner>>,
    position: Cell<usize>,
    next_index: Cell<usize>,
    stop: Option<usize>,
    step: usize,
}

impl Slice {
    fn advance(&self, item: Option<ItemResult>) -> Advance {
        if let Some(item) = item {
            let Ok(Some(item)) = item else {
                self.source.take();
                return Advance::Return(item);
            };
            let position = self.position.get();
            self.position.set(position + 1);
            if position >= self.next_index.get() {
                let next = self.next_index.get().saturating_add(self.step);
                self.next_index
                    .set(self.stop.map_or(next, |stop| next.min(stop)));
                return Advance::Return(Ok(Some(item)));
            }
        }
        let position = self.position.get();
        if position >= self.next_index.get() && self.stop.is_some_and(|stop| position >= stop) {
            self.source.take();
        }
        match self.source.borrow().as_ref() {
            Some(source) => Advance::Pull(crate::ObjectOwner::clone(source)),
            None => Advance::Return(Ok(None)),
        }
    }
}

/// # Safety
/// The mode describes the rooted source. Each nonzero bound is a rooted
/// integer; zero represents an omitted bound or None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_islice(
    mode: u32,
    source: Word,
    start: Word,
    stop: Word,
    step: Word,
) -> *const Object {
    let bound = |word: Word| {
        (word != 0).then(|| {
            // SAFETY: nonzero bounds are rooted canonical integers.
            let n = unsafe { Int::borrow(word) };
            n.as_small().or_else(|| n.big().to_i64()).unwrap_or(-1)
        })
    };
    let start = bound(start).unwrap_or(0);
    let stop = bound(stop);
    let step = bound(step).unwrap_or(1);
    let message = if stop == Some(-1) {
        Some("Stop argument for islice() must be None or an integer: 0 <= x <= sys.maxsize.")
    } else if start < 0 || stop.is_some_and(|n| n < 0) {
        Some("Indices for islice() must be None or an integer: 0 <= x <= sys.maxsize.")
    } else if step < 1 {
        Some("Step for islice() must be a positive integer or None.")
    } else {
        None
    };
    if let Some(message) = message {
        return Error::new(Kind::ValueError, message).returning(std::ptr::null());
    }
    // SAFETY: the caller roots the exact source through validation and acquisition.
    let source = match unsafe { sources::acquire(mode, source) } {
        Ok(source) => source,
        Err(error) => return error.returning(std::ptr::null()),
    };
    crate::ObjectOwner::into_raw(adapter(Adapter::Slice(Slice {
        source: RefCell::new(Some(source)),
        position: Cell::new(0),
        next_index: Cell::new(start as usize),
        stop: stop.map(|n| n as usize),
        step: step as usize,
    })))
}

pub(super) struct IntegerAccumulate {
    list: Option<crate::ListOwner>,
    total: Option<Int>,
    index: usize,
}

impl IntegerAccumulate {
    fn collect_remaining(&mut self) -> crate::Result<Vec<Int>> {
        let Some(list) = &self.list else {
            return Ok(Vec::new());
        };
        // SAFETY: exact integer addition cannot reenter or mutate the rooted list.
        let result = unsafe {
            list.0.with(|items| {
                if self.index == usize::MAX {
                    return crate::integer_prefixes(items, self.total.as_ref());
                }
                let remaining = items.get(self.index..).unwrap_or_default();
                match (&self.total, remaining.split_first()) {
                    (Some(previous), Some((next, rest))) => {
                        crate::integer_prefixes(rest, Some(&previous.add(next)))
                    }
                    _ => crate::integer_prefixes(remaining, None),
                }
            })
        }?;
        if let Some(last) = result.last() {
            self.total = Some(last.clone());
        }
        self.list = None;
        self.index = 0;
        Ok(result)
    }

    pub(super) fn next(&mut self) -> Option<OwnedWord> {
        if self.index == usize::MAX {
            self.index = 0;
        } else {
            let list = self.list.as_ref()?;
            // SAFETY: adding two exact integers cannot reenter the borrowed list.
            let next = unsafe {
                list.0.with(|items| {
                    items.get(self.index).map(|n| match &self.total {
                        Some(previous) => previous.add(n),
                        None => n.clone(),
                    })
                })
            };
            let Some(next) = next else {
                self.list = None;
                return None;
            };
            self.index += 1;
            self.total = Some(next);
        }
        let word = self.total.as_ref().unwrap().clone().into_raw();
        // SAFETY: the reference being yielded owns this integer independently.
        Some(unsafe { OwnedWord::from_owned(word, WordKind::new(2)) })
    }
}

/// Materialize a typed integer cursor. A live accumulator can fold its suffix
/// under one source borrow. Other cursors retain their ordinary pull semantics.
///
/// # Safety
/// The caller roots a cursor whose successful pulls transfer exact integer words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_collect_int_cursor(cursor: *const Object) -> *const crate::List {
    // SAFETY: the caller roots this cursor for the full call.
    let cursor = unsafe { object(cursor) };
    // SAFETY: the fast paths borrow exact integers and cannot reenter either cursor.
    let bulk = unsafe {
        cursor.0.with_mut(|s| match s {
            Storage::IntegerAccumulate(scan) => Some(scan.collect_remaining()),
            Storage::IteratorAdapter(state) => match &**state {
                Adapter::Progression(range) => range.collect_small(),
                _ => None,
            },
            Storage::Repeat(Repeat {
                value,
                remaining: Some(count),
            }) => {
                let mut result = Vec::new();
                Some(
                    result
                        .try_reserve_exact(*count)
                        .map_err(|_| crate::Error::allocation())
                        .map(|()| {
                            // The typed cursor owns one integer independent of all yielded copies.
                            result.resize_with(*count, || (*Int::borrow(value.word)).clone());
                            *count = 0;
                            result
                        }),
                )
            }
            _ => None,
        })
    };
    let values = bulk.unwrap_or_else(|| {
        let mut values = Vec::new();
        while let Some((item, _)) = mappings::pull(cursor)? {
            values
                .try_reserve(1)
                .map_err(|_| crate::Error::allocation())?;
            values.push(Int(item.into_word()));
        }
        Ok(values)
    });
    crate::finish(
        values.and_then(|values| {
            crate::ListOwner::try_new(crate::List::new(values))
                .map(crate::ListOwner::into_raw)
                .map_err(|_| crate::Error::allocation())
        }),
        std::ptr::null(),
    )
}

pub(super) struct Accumulate {
    source: OwnedWord,
    total: OwnedWord,
    // No live sequence index reaches usize::MAX. This position yields the initial value.
    index: usize,
}

impl Accumulate {
    pub(super) fn next(&mut self) -> ItemResult {
        if self.index == usize::MAX {
            self.index = 0;
            return Ok(Some(self.total.clone()));
        }
        if self.source.kind.raw() == 0 {
            return Ok(None);
        }
        let next = sources::Sequence::item_at(&self.source, self.index)?.map(|item| {
            if self.total.kind.raw() == 0 {
                return item;
            }
            let word = if item.kind == WordKind::new(2) {
                // SAFETY: the homogeneous numeric sequence roots both integer operands.
                unsafe {
                    Int::borrow(self.total.word)
                        .add(&Int::borrow(item.word))
                        .into_raw()
                }
            } else {
                let sum = f64::from_bits(self.total.word as u64) + f64::from_bits(item.word as u64);
                sum.to_bits() as Word
            };
            // SAFETY: addition returned an owned word of the same numeric kind.
            unsafe { OwnedWord::from_owned(word, item.kind) }
        });
        let Some(next) = next else {
            self.source = OwnedWord {
                word: 0,
                kind: WordKind::new(0),
            };
            return Ok(None);
        };
        self.index += 1;
        self.total = next;
        Ok(Some(self.total.clone()))
    }
}

/// # Safety
/// The caller roots the concrete numeric sequence and any supplied integer or float.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_accumulate_cursor(
    mode: u32,
    source: Word,
    initial_kind: u32,
    initial: Word,
) -> *const Object {
    // The initial value occupies the position before the first live sequence index.
    let index = if initial_kind == 0 { 0 } else { usize::MAX };
    // SAFETY: mode 3 borrows an integer list. The other modes describe exact
    // homogeneous numeric sequences. The supplied seed has that element's kind.
    let storage = unsafe {
        if mode == 3 {
            Storage::IntegerAccumulate(IntegerAccumulate {
                list: Some(crate::ListOwner::acquire_word(source)),
                total: (initial_kind != 0).then(|| (*Int::borrow(initial)).clone()),
                index,
            })
        } else {
            Storage::Accumulate(Accumulate {
                source: WordKind::new(mode + 1).acquire(source),
                total: WordKind::new(initial_kind).acquire(initial),
                index,
            })
        }
    };
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(storage))))
}

pub(super) struct Cycle {
    source: RefCell<Option<crate::ObjectOwner>>,
    saved: RefCell<Vec<OwnedWord>>,
    index: Cell<usize>,
}

impl Cycle {
    fn advance(&self, item: Option<ItemResult>) -> Advance {
        match item {
            Some(Ok(Some(item))) => {
                let mut saved = self.saved.borrow_mut();
                if saved.try_reserve(1).is_err() {
                    return Advance::Return(Err(Error::allocation()));
                }
                saved.push(item.clone());
                return Advance::Return(Ok(Some(item)));
            }
            Some(Ok(None)) => {
                self.source.take();
            }
            Some(Err(error)) => return Advance::Return(Err(error)),
            None => {}
        }
        if let Some(source) = self.source.borrow().as_ref() {
            return Advance::Pull(crate::ObjectOwner::clone(source));
        }
        let saved = self.saved.borrow();
        let index = self.index.get();
        let item = saved.get(index).cloned();
        if item.is_some() {
            self.index.set(if index + 1 == saved.len() {
                0
            } else {
                index + 1
            });
        }
        Advance::Return(Ok(item))
    }
}

/// # Safety
/// The caller roots a source of the selected concrete mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cycle(mode: u32, source: Word) -> *const Object {
    // SAFETY: the caller provides the exact representation until acquisition completes.
    let source = match unsafe { sources::acquire(mode, source) } {
        Ok(source) => source,
        Err(error) => return error.returning(std::ptr::null()),
    };
    crate::ObjectOwner::into_raw(adapter(Adapter::Cycle(Cycle {
        source: RefCell::new(Some(source)),
        saved: RefCell::new(Vec::new()),
        index: Cell::new(0),
    })))
}

/// # Safety
/// The step is a rooted exact int (kind 2) or an unboxed float (kind 7).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_count(start: f64, kind: u32, step: Word) -> *const Object {
    let step = if kind == 2 {
        // SAFETY: the caller roots its exact integer until acquisition completes.
        CountValue::Int(unsafe { (*Int::borrow(step)).clone() })
    } else {
        CountValue::Float(f64::from_bits(step as u64))
    };
    crate::ObjectOwner::into_raw(adapter(Adapter::Count {
        current: RefCell::new(CountValue::Float(start)),
        step,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advancing_deep_adapters_returns_the_leaf_item() {
        // SAFETY: both immediate integers are rooted canonical integer words.
        let leaf = unsafe { imre_repeat(2, Int::small(11).unwrap().0, Int::small(1).unwrap().0) };
        // SAFETY: the constructor transferred its owner.
        let mut cursor = unsafe { crate::ObjectOwner::from_raw(leaf) };
        for _ in 0..32_768 {
            // SAFETY: mode zero acquires the live iterator cursor.
            let next = unsafe { imre_cycle(0, crate::ObjectOwner::as_ptr(&cursor) as Word) };
            // SAFETY: the constructor transferred a new owner.
            cursor = unsafe { crate::ObjectOwner::from_raw(next) };
        }
        let Ok(Some((item, None))) = mappings::pull(&cursor) else {
            panic!("expected the repeated integer");
        };
        assert_eq!(item.word, Int::small(11).unwrap().0);
    }

    #[test]
    fn releasing_deep_adapters_stops_at_a_shared_cursor() {
        let cycle = |source| {
            adapter(Adapter::Cycle(Cycle {
                source: RefCell::new(source),
                saved: RefCell::default(),
                index: Cell::new(0),
            }))
        };
        let shared = cycle(None);
        let mut cursor = crate::ObjectOwner::clone(&shared);
        for _ in 0..65_536 {
            cursor = cycle(Some(cursor));
        }
        drop(cursor);
        assert_eq!(crate::ObjectOwner::strong_count(&shared), 1);
    }
}
