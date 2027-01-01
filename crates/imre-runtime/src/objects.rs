//! Typed container handles with one representation descriptor per homogeneous buffer.
//!
//! Records have separate compact native allocations. Object handles cover sequences,
//! mappings, iterators, exceptions, and resources. All calls follow the parent's
//! single-threaded, nonreentrant ownership contract. Growable buffers stay private
//! except for compiler-proven fixed-storage views. Displaced owners are dropped
//! only after mutable storage access ends.
use crate::{Word, usize_of};

use crate::StrOwner;
mod annotations;
mod argparse;
mod args;
mod asyncio;
pub(crate) mod base32;
mod base85;
mod binary_struct;
mod binascii;
mod boxed_values;
pub(crate) mod builtin_module_names;
mod builtins;
mod bytes;
mod rows;
mod source_calls;
mod weak_dict;
pub(crate) use bytes::{write_repr as write_bytes_repr, write_repr_to as write_bytes_repr_to};
pub(crate) mod cache_paths;
mod calendar;
mod chainmap;
mod charmaps;
mod codecs;
pub(crate) use codecs::{Codec, StrEncoder};
mod contexts;
mod contextvars;
mod copying;
pub(crate) mod csv;
mod deferred_diff;
mod deque;
mod difflib;
mod digit_sums;
mod errno;
pub(crate) mod exceptions;
mod exit_stack;
mod files;
pub(crate) mod fnmatch;
mod format_cursors;
mod functools;
mod gettext;
mod hashlib;
pub(crate) mod scalar_format;
mod tensor;
pub(crate) use hashlib::hex_text as hash_hex;
pub(crate) mod hmac;
mod inspect;
pub(crate) mod interpreter_stdlib;
mod itertools;
pub(crate) use itertools::Repeat;
pub(crate) mod futex;
mod join_buffer;
mod joined_lines;
mod json;
mod linecache;
pub(crate) mod locks;
pub(crate) mod logging;
pub(crate) use logging::record::{brace_float_field, brace_integer_field};
mod mappings;
mod matching_fields;
mod module_specs;
mod namespaces;
pub(crate) mod numeric;
pub(crate) mod os;
mod pair_tables;
mod patchset;
mod paths;
pub(crate) mod posixpath;
mod processes;
mod python_ast;
mod random;
pub(crate) mod readiness;
pub(crate) mod records;
mod regexes;
mod sequences;
mod shutil;
pub(crate) mod socket;
mod sorted_split_fields;
mod source_modules;
mod split_cursor;
pub(crate) mod stdio;
use sorted_split_fields::SortedSplitFields;
use split_cursor::SplitFields;
mod stdlib;
pub(crate) use stdlib::format_fixed_float;
mod math_reductions;
mod number_sum;
mod sqlite;
mod statistics;
mod string_enums;
mod structs;
mod sumprod;
pub(crate) mod tempdirs;
mod text;
pub(crate) mod threads;
pub(crate) use imre_ast::strings::{is_line_boundary, python_whitespace};
pub(crate) mod time;
pub(crate) use text::{Case, case_map};
mod typing;
pub(crate) use text::{Form, legacy, short_string};
mod unions;
mod values;
pub(crate) mod warnings;
pub(crate) use warnings::runtime_warning;
mod words;
mod zipfile;

pub(crate) use files::{FileState, errno_error, text_prefix};

use super::{
    Bytes, Error, Int, Kind, List, MAX_LIST_LEN, StorageCell, Str, decode_index, fail, finish,
    index,
};
use num_traits::ToPrimitive;
use std::rc::Rc;

/// Methods in the native object dictionary, in insertion order.
pub(crate) const OBJECT_METHODS: &[&str] = &[
    "__new__",
    "__repr__",
    "__hash__",
    "__str__",
    "__getattribute__",
    "__setattr__",
    "__delattr__",
    "__lt__",
    "__le__",
    "__eq__",
    "__ne__",
    "__gt__",
    "__ge__",
    "__init__",
    "__reduce_ex__",
    "__reduce__",
    "__getstate__",
    "__subclasshook__",
    "__init_subclass__",
    "__format__",
    "__sizeof__",
    "__dir__",
];

/// Literal constructors share the same empty and Latin-1 owners as chr and indexing.
pub(crate) fn literal_string(text: &str) -> StrOwner {
    self::text::owned_string(text)
}

use words::{OwnedWord, Words};

fn c_int(word: Word) -> exceptions::Result<libc::c_int> {
    // SAFETY: fixed integer operands are rooted for this conversion.
    unsafe { Int::borrow(word) }.to_c_int()
}

/// An opaque allocation for runtime-managed containers and resource state.
#[repr(transparent)]
pub struct Object(StorageCell<Storage>);

/// Transfer freshly built storage to the caller or raise a catchable error.
#[inline]
fn finish_object(result: Result<Storage, Error>) -> *const Object {
    let owner = result.and_then(|storage| {
        crate::ObjectOwner::try_new(Object(StorageCell::new(storage)))
            .map_err(|_| Error::memory_error())
    });
    exceptions::finish(owner.map(crate::ObjectOwner::into_raw), std::ptr::null())
}

enum Storage {
    Tensor(Box<tensor::Tensor>),
    Thread(Box<threads::Thread>),
    ThreadLock(std::sync::Arc<locks::PrimitiveLock>),
    ThreadRLock(Box<threads::ReentrantLock>),
    ThreadPool(Box<threads::Pool>),
    Future(Box<threads::FutureHandle>),
    Plain,
    WeakProbe(Rc<weak_dict::Probe>),
    WeakKeyDict(Rc<weak_dict::Table>),
    WeakProxy(records::weak::WeakRecord, bool),
    FunctoolsPlaceholder {
        class: bool,
    },
    Context(Rc<contextvars::State>),
    ContextVar(Rc<contextvars::Variable>),
    ContextToken(Rc<contextvars::Token>),
    TokenMissing,
    // Erase the destructor so programs without a connection do not link SQLite.
    Sqlite(Option<Box<dyn std::any::Any>>),
    Socket(Box<socket::Socket>),
    StrDescriptor(u32),
    Sequence(Words),
    JoinBuffer(Box<join_buffer::JoinBuffer>),
    FloatSum(math_reductions::Sum),
    Deque(Box<deque::Deque>),
    DequeIterator(deque::DequeIterator),
    Dictionary(mappings::TableOwner<mappings::Mapping>),
    ChainMap(crate::ObjectOwner),
    FunctionCache(Box<mappings::FunctionCache>),
    Set(mappings::SetOwner),
    WordSet(hashbrown::HashSet<i64>),
    MappingIterator(mappings::MappingIterator),
    StringIterator(sequences::StringIterator),
    RegexIterator(regexes::FindIter),
    Repeat(Repeat<OwnedWord>),
    Accumulate(itertools::Accumulate),
    IntegerAccumulate(itertools::IntegerAccumulate),
    IteratorAdapter(Rc<itertools::Adapter>),
    LineIterator(LineIterator),
    SplitFields(SplitFields),
    BinaryFields(SplitFields<split_cursor::Binary>),
    MatchingFields(matching_fields::MatchingFields),
    BytesIterator(bytes::BytesIterator),
    ByteArray(Vec<u8>),
    FloatArray(crate::Shared<numeric::View>),
    MemoryView(crate::Shared<numeric::View>),
    ByteOutput(bytes::ByteOutput),
    TupleBuffer(Vec<OwnedWord>),
    SimpleNamespace(crate::ObjectOwner),
    SourceModule {
        name: crate::StrOwner,
        filename: crate::StrOwner,
        package: Option<crate::StrOwner>,
    },
    Hash(Box<hashlib::DigestState>),
    Poll(Rc<std::cell::RefCell<readiness::Poll>>),
    NativeModule(errno::Module),
    ModuleNamespace(Rc<errno::Registry>),
    ModuleMember(errno::Member),
    CsvReader(Box<csv::Reader>),
    CsvRow(Box<csv::DictRow>),
    CsvWriter(Box<csv::Writer>),
    CodecInfo(codecs::Codec),
    CodecWriterClass(codecs::writer::WriterClass),
    CodecWriter(Box<codecs::writer::Writer>),
    Exception(exceptions::Exception),
    ObjectValue(OwnedWord),
    File(files::BoxedFile),
    ZipFile(Box<zipfile::Archive>),
    ZipInfo(crate::Shared<zipfile::Info>),
    Popen(Box<processes::Popen>),
    ProcessSelectorClass(bool),
    AsyncProcess(Box<processes::AsyncProcess>),
    AsyncCoroutine(Rc<asyncio::Task>),
    AsyncTask(Rc<asyncio::Task>),
    GeneratorContext(Rc<contexts::Manager>),
    ExitStack(Vec<exit_stack::Callback>),
    DirectoryContext(tempdirs::DirectoryContext),
    Document(json::readonly::document::Value),
    EventLoop(Rc<asyncio::EventLoop>),
    TaskGroup(Rc<asyncio::Group>),
    Semaphore(Rc<asyncio::Semaphore>),
    Path {
        text: paths::PathText,
        name: std::cell::OnceCell<StrOwner>,
    },
    PathInfo(Box<paths::Info>),
    PurePath(Box<paths::PurePath>),
    PathIterator(Box<paths::PathIterator>),
    PatchSet(patchset::PatchSet),
    PatchedFile(patchset::PatchedFile),
    Hunk(patchset::Hunk),
    RegexPattern(Box<regexes::Pattern>),
    Logger(Rc<logging::Logger>),
    LogManager(Option<logging::manager::Manager>),
    HandlerLock(std::sync::Arc<logging::locks::HandlerLock>),
    TimedFileHandler(Box<logging::timed::Handler>),
    Calendar(calendar::Value),
    LogRecord(Box<logging::record::Record>),
    LogFormatter(Box<logging::formatter::Formatter>),
    RegexMatch(regexes::Match),
    RegexBytesMatch(regexes::Match<crate::BytesOwner>),
    Syntax(python_ast::View),
    Json(json::readonly::View),
    JsonPredicate(bool),
    JsonEncoder {
        ensure_ascii: bool,
        allow_nan: bool,
        sort_keys: bool,
    },
    JsonDecoder(crate::ObjectOwner),
    PairTable(Box<pair_tables::Table>),
    SortedSplitFields(Box<SortedSplitFields>),
    RegexPositionIterator(regexes::FindIter, usize),
}

/// Python identity for a rooted native object represented by its allocation address.
#[unsafe(no_mangle)]
pub extern "C" fn imre_pointer_identity(value: *const std::ffi::c_void) -> Word {
    Int::from_usize(value.addr()).into_raw()
}

/// The base object descriptor displays the concrete class and the receiver's Python identity.
pub(crate) fn base_object_repr(class_name: &str, identity: u64) -> impl std::fmt::Display {
    std::fmt::from_fn(move |out| write!(out, "<{class_name} object at {identity:#x}>"))
}

/// Borrows a rooted object for one nonreentrant operation.
unsafe fn object<'a>(pointer: *const Object) -> &'a Object {
    if pointer.is_null() {
        fail("TypeError", "cannot access an absent optional value");
    }
    // SAFETY: the caller roots this allocation for the operation.
    unsafe { &*pointer }
}

impl Storage {
    fn sequence_storage(&self) -> &Words {
        match self {
            Self::Sequence(values) => values,
            _ => fail("SystemError", "expected a sequence object"),
        }
    }
    fn sequence(&self) -> Result<&Words, Error> {
        self.sequence_storage().resolved()
    }
    // The caller owns a concrete sequence whose construction excludes a deferred plan.
    fn concrete_sequence_mut(&mut self) -> &mut Words {
        let Self::Sequence(words) = self else {
            fail("SystemError", "expected a sequence object")
        };
        debug_assert!(words.plan().is_none());
        words.forget_order();
        words
    }
    fn sequence_mut(&mut self) -> Result<&mut Words, Error> {
        let values = self.sequence_storage_mut();
        values.resolve_mut()?;
        values.forget_order();
        Ok(values)
    }
    fn sequence_storage_mut(&mut self) -> &mut Words {
        match self {
            Self::Sequence(values) => values,
            _ => fail("SystemError", "expected a sequence object"),
        }
    }
}

/// # Safety
/// `value` is a live Object handle or an absent nullable value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_retain(value: *const Object) {
    if !value.is_null() {
        // SAFETY: the caller roots this allocation.
        unsafe { crate::ObjectOwner::increment_strong_count(value) };
    }
}

/// # Safety
/// Transfers one Object reference, or accepts null during nullable/partial cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_release(value: *const Object) {
    if !value.is_null() {
        // SAFETY: the caller transfers one live strong reference.
        release_object_owner(unsafe { crate::ObjectOwner::from_raw(value) });
    }
}

/// Give a live Popen's final language owner to subprocess._active before its
/// allocation is destroyed. Unique integer row sequences can instead
/// release their children and keep the empty allocation for another join.
fn release_object_owner(mut owner: crate::ObjectOwner) {
    if crate::ObjectOwner::strong_count(&owner) == 1 {
        if let Some(object) = crate::ObjectOwner::get_mut(&mut owner)
            && let Storage::Sequence(rows) = object.0.0.get_mut()
        {
            if rows.kind.raw() == 4 {
                sequences::rows::recycle(owner);
            }
            return;
        }
        processes::retain_live_owner(&owner);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_seq_new(kind: u32) -> *const Object {
    crate::ObjectOwner::into_raw(Words::new(kind).into_object())
}

/// Remember a mock history's `_CallList` identity across aliases and resets.
/// Copies get the ordinary list representation from their fresh sequence storage.
///
/// # Safety
/// The caller roots a native sequence of recorded mock calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_mock_call_list(value: *const Object, mark: bool) -> bool {
    // SAFETY: the caller roots the list and only the copied flag escapes the borrow.
    unsafe {
        object(value).0.with(|storage| {
            let flag = &storage.sequence_storage().mock_call_list;
            if mark {
                flag.set(true);
            }
            flag.get()
        })
    }
}

/// Tests string membership with the list and needle rooted for the whole read.
///
/// # Safety
/// The caller supplies a live string and an exact list of initialized string owners.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_list_contains(needle: *const Str, list: *const Object) -> u32 {
    // SAFETY: the storage borrow prevents mutation and none of the compared
    // strings can invoke user code or release its live owner during equality.
    unsafe {
        object(list).0.with(|storage| {
            finish(
                storage
                    .sequence()
                    .map(|words| u32::from(words.contains_string(&*needle))),
                0,
            )
        })
    }
}

/// # Safety
/// Both inputs are rooted. The list contains only exact native string owners.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_list_remove(list: *const Object, needle: *const Str) {
    // SAFETY: string equality cannot reenter the list. Remove its first match
    // and publish the new length before dropping the transferred owner.
    let result = unsafe {
        object(list).0.with_mut(|storage| {
            let words = storage.sequence_mut()?;
            let index = words
                .values
                .iter()
                .position(|&word| *(word as *const Str) == *needle)
                .ok_or_else(|| Error::new(Kind::ValueError, "list.remove(x): x not in list"))?;
            let word = words.values.remove(index);
            words.update_header();
            Ok(StrOwner::from_raw(word as *const Str))
        })
    };
    finish(result.map(drop), ());
}

/// # Safety
/// The list holds nonnullable handles, never packed value structs. Keep both
/// inputs rooted and the selected element live until the caller finishes the
/// read. Zero signals an indexing or materialization error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_borrow(value: *const Object, at: Word) -> Word {
    // SAFETY: both inputs stay rooted. No buffer pointer escapes the
    // shared borrow and no user code runs while reading the word.
    unsafe {
        let at = Int::borrow(at);
        let owner = object(value);
        if let Some(raw) = at.as_small().and_then(|n| isize::try_from(n).ok())
            && let Some(word) = owner.0.with(|storage| {
                let words = storage.sequence_storage();
                if !words.direct() {
                    return None;
                }
                crate::normalized_index(raw, words.values.len()).map(|pos| words.values[pos])
            })
        {
            return word;
        }
        borrow_resolved(owner, &at)
    }
}

/// Keep fallible materialization and index diagnostics off the common
/// borrow path. Oversized indices fail before forcing a deferred sequence.
///
/// # Safety
/// The caller upholds the lifetime and element constraints of imre_seq_borrow.
#[inline(never)]
unsafe fn borrow_resolved(owner: &Object, at: &Int) -> Word {
    let result = crate::list_subscript_index(at).and_then(|at| {
        // SAFETY: only the element word escapes. End the storage borrow
        // before publishing any exception to the caller.
        unsafe {
            owner.0.with(|storage| {
                let words = &storage.sequence()?.values;
                Ok(words[index(at, words.len())?])
            })
        }
    });
    finish(result, 0)
}

/// # Safety
/// Root a sequence and exact canonical Int index. The result owns one value of
/// the sequence's declared kind; pending must be checked before interpreting zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_get(value: *const Object, at: Word) -> Word {
    // SAFETY: the index remains rooted for conversion.
    let at = unsafe { Int::borrow(at) };
    let at = match crate::list_subscript_index(&at) {
        Ok(at) => at,
        Err(error) => return error.returning(0),
    };
    // SAFETY: acquisition cannot reenter and only an owned word escapes.
    let owned = unsafe {
        object(value).0.with(|storage| {
            if let Some(rows) = storage.sequence_storage().rows() {
                return rows.get(index(at, rows.len())?);
            }
            let values = storage.sequence()?;
            Ok(values
                .kind
                .acquire(values.values[index(at, values.values.len())?])
                .into_word())
        })
    };
    finish(owned, 0)
}

/// # Safety
/// `at` is the exact compiler-proven nonnegative native index, not a tagged word.
/// The rooted sequence keeps current bounds checking and returns an owned value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_get_index(value: *const Object, at: Word) -> Word {
    let at = usize_of(at);
    // SAFETY: only an independently acquired value leaves the storage access.
    let owned = unsafe {
        object(value).0.with(|storage| {
            if let Some(rows) = storage.sequence_storage().rows() {
                return rows.get(at);
            }
            let values = storage.sequence()?;
            let word = *values.values.get(at).ok_or_else(Error::index)?;
            if values.kind.raw() == 3 && word != 0 {
                StrOwner::increment_strong_count(word as *const Str);
                return Ok(word);
            }
            Ok(values.kind.acquire(word).into_word())
        })
    };
    finish(owned, 0)
}

/// Transfers a private list slot to its single forward iterator. Unvisited
/// elements are still owned by the normal list destructor on every loop exit.
///
/// # Safety
/// `value` is a rooted, ordinary typed list. No alias may observe a consumed
/// slot and `at` must be a fresh in-bounds native index for this iterator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_take_index_proven(value: *const Object, at: Word) -> Word {
    let at = usize_of(at);
    // SAFETY: the list owns each stored word; zero is the empty destructor state.
    unsafe {
        object(value)
            .0
            .with_mut(|storage| std::mem::take(&mut storage.concrete_sequence_mut().values[at]))
    }
}

/// Exposes an immutable word buffer only for a compiler-proven readonly loop.
/// Empty sequences may return a dangling, aligned pointer that must not be read.
///
/// # Safety
/// `value` is a non-null rooted exact sequence. Keep that same owner alive and
/// prohibit every mutation, reserve, and reentrant access to its storage until
/// the last use of the result. The pointer may exist only as private compiler
/// state, never as a language value or an escaping return/field/container value.
/// Every read must prove its native index below the unchanged current length;
/// consume or acquire each word using the sequence's exact declared element type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_data_readonly(value: *const Object) -> *const Word {
    // SAFETY: this stronger, whole-loop contract deliberately bypasses `with`'s
    // per-call no-buffer-escape rule. Only a raw pointer escapes the short shared
    // storage borrow; the caller keeps its allocation rooted and immutable.
    unsafe {
        let Storage::Sequence(values) = &*(*value).0.0.get() else {
            std::hint::unreachable_unchecked()
        };
        if values.direct() {
            return values.values.as_ptr();
        }
        resolved_data(values)
    }
}

#[inline(never)]
fn resolved_data(values: &Words) -> *const Word {
    finish(
        values.resolved().map(|rows| rows.values.as_ptr()),
        std::ptr::null(),
    )
}

/// One entry for each distinct list in a fixed-storage floating-point loop.
/// The compiler supplies a bounded, initially empty table on its stack.
#[repr(C)]
pub struct FloatWindow {
    owner: *const Object,
    data: *mut Word,
    length: Word,
}

/// Return a writable view of an ordinary list of unboxed doubles. A null
/// result declines specialization without changing the list or raising.
///
/// # Safety
/// Keep every owner rooted and prohibit resizing, concurrent access,
/// callbacks and all storage borrows except through the returned pointers.
/// Pass a single table with `capacity` slots and a live count initialized
/// to zero for the whole region. Only access the checked prefix of each
/// view. All pointers expire together before returning to ordinary code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_window(
    value: *const Object,
    windows: *mut FloatWindow,
    count: *mut Word,
    capacity: Word,
    required: Word,
    exact: bool,
) -> *mut Word {
    let fits = |length| length >= required && (!exact || length == required);
    // SAFETY: the compiler initializes count, then this function publishes
    // each complete entry before increasing it. An alias must reuse the
    // first pointer instead of reborrowing the list's inline storage.
    unsafe {
        for i in 0..usize_of(*count) {
            let view = &*windows.add(i);
            if view.owner == value {
                return if fits(view.length) {
                    view.data
                } else {
                    std::ptr::null_mut()
                };
            }
        }
        if *count >= capacity {
            return std::ptr::null_mut();
        }
        let Storage::Sequence(rows) = &mut *(*value).0.0.get() else {
            return std::ptr::null_mut();
        };
        let length = rows.values.len() as Word;
        if rows.kind.raw() != 7 || !fits(length) {
            return std::ptr::null_mut();
        }
        let data = rows.values.as_mut_ptr();
        windows.add(usize_of(*count)).write(FloatWindow {
            owner: value,
            data,
            length,
        });
        *count += 1;
        data
    }
}

/// Acquires the replacement before any existing container owner can be displaced.
unsafe fn replacement(value: *const Object, word: Word, kind: u32) -> Result<OwnedWord, Error> {
    // SAFETY: only copied descriptor metadata escapes this rooted storage read.
    let actual = unsafe {
        object(value).0.with(|storage| {
            let values = storage.sequence()?;
            values.check_kind(kind);
            Ok(values.kind)
        })
    }?;
    // SAFETY: the compiler supplies a borrowed word of the exact element type.
    Ok(unsafe { actual.acquire(word) })
}

/// # Safety
/// All handles are rooted; the replacement has the sequence's declared kind and
/// preserves the checked ownership graph. Failed indexing leaves the sequence unchanged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_set(value: *const Object, at: Word, word: Word, kind: u32) {
    // SAFETY: the caller roots the exact canonical integer index.
    let at = unsafe { Int::borrow(at) };
    let at = match crate::list_subscript_index(&at) {
        Ok(at) => at,
        Err(error) => return error.raise(),
    };
    // SAFETY: normalize against the current live row count before changing storage.
    if unsafe { structs::set_if_packed(value, |len| crate::assignment_index(at, len), word) } {
        return;
    }
    // SAFETY: the caller roots the checked replacement through acquisition.
    let mut new = Some(match unsafe { replacement(value, word, kind) } {
        Ok(owner) => owner,
        Err(error) => return error.raise(),
    });
    // SAFETY: ownership leaves mutable storage before any displaced value drops.
    let old = unsafe {
        object(value).0.with_mut(|storage| {
            let values = storage.sequence_mut()?;
            let at = crate::assignment_index(at, values.values.len())?;
            Ok(OwnedWord::from_owned(
                std::mem::replace(&mut values.values[at], new.take().unwrap().into_word()),
                values.kind,
            ))
        })
    };
    drop(new);
    finish(old.map(drop), ());
}

/// # Safety
/// As for set, but `at` is an exact nonnegative native index. Bounds are checked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_set_index(value: *const Object, at: Word, word: Word, kind: u32) {
    let at = usize_of(at);
    // SAFETY: the input row is rooted across this immediate copy.
    if unsafe { structs::set_if_packed(value, |_| Ok(at), word) } {
        return;
    }
    // SAFETY: the checked replacement is acquired before replacing its last owner.
    let mut new = Some(match unsafe { replacement(value, word, kind) } {
        Ok(word) => word,
        Err(err) => return err.raise(),
    });
    // SAFETY: no reference escapes; the displaced owner is dropped afterward.
    let old = unsafe {
        object(value).0.with_mut(|storage| {
            let values = storage.sequence_mut()?;
            let slot = values
                .values
                .get_mut(at)
                .ok_or_else(Error::assignment_index)?;
            Ok(OwnedWord::from_owned(
                std::mem::replace(slot, new.take().unwrap().into_word()),
                values.kind,
            ))
        })
    };
    drop(new);
    finish(old.map(drop), ());
}

/// Transfer a word-backed list element on success. On failure, the caller
/// retains the owner for ordinary exception cleanup.
///
/// # Safety
/// The receiver must use ordinary word storage. The rooted element must match
/// its kind and preserve the checked ownership graph. Neither operation can reenter Python.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_append_owned(value: *const Object, word: Word, kind: u32) -> i32 {
    // SAFETY: these element types have ordinary word storage; value-struct rows
    // would copy their argument and therefore cannot take this ownership path.
    let appended = unsafe {
        object(value).0.with_mut(|storage| {
            append_sequence_word::<true>(storage.sequence_mut()?, word, kind)
                .map_err(|_| Error::allocation())
        })
    };
    finish(appended.map(|()| 1), 0)
}

/// Reserve before acquiring or transferring the argument on either entry path.
#[inline]
unsafe fn append_sequence_word<const OWNED: bool>(
    sequence: &mut Words,
    word: Word,
    kind: u32,
) -> Result<(), smallvec::CollectionAllocErr> {
    sequence.check_kind(kind);
    sequence.values.try_reserve(1)?;
    let word = if OWNED {
        word
    } else {
        // SAFETY: word is rooted and agrees with the sequence's declared kind.
        unsafe { sequence.kind.acquire(word) }.into_word()
    };
    sequence.values.push(word);
    sequence.update_header();
    Ok(())
}

/// # Safety
/// The rooted word matches the element kind and can only close a traced record cycle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_append(value: *const Object, word: Word, kind: u32) -> i32 {
    // SAFETY: the borrowed word stays rooted while the backing buffer moves.
    // Acquiring a word cannot call user code or displace any existing owner.
    let appended = unsafe {
        object(value).0.with_mut(|storage| {
            let words = storage.sequence_storage_mut();
            if kind == 6 && words.kind.raw() == 6 && words.values.is_empty() {
                let layout = records::descriptor(word as *const Word);
                if layout.is_value_struct() {
                    *words = Words::from_rows(structs::Rows::new(layout));
                }
            }
            if let Some(rows) = words.rows_mut() {
                let result = rows.append(rows.payload(word as *const Word));
                words.update_header();
                return result;
            }
            append_sequence_word::<false>(storage.sequence_mut()?, word, kind)
                .map_err(|_| Error::allocation())
        })
    };
    finish(appended.map(|()| 1), 0)
}

/// # Safety
/// The caller roots the receiver, integer index and element of the checked kind.
/// The element preserves the checked ownership graph, as for imre_seq_append.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_insert(value: *const Object, index: Word, word: Word, kind: u32) {
    // SAFETY: materializing private storage and moving rooted slots cannot invoke user code.
    let result = unsafe {
        object(value).0.with_mut(|storage| {
            let words = storage.sequence_mut()?;
            let at = crate::insert_index(&Int::borrow(index), words.values.len())?;
            append_sequence_word::<false>(words, word, kind).map_err(|_| Error::allocation())?;
            words.values[at..].rotate_right(1);
            Ok(())
        })
    };
    finish(result, ());
}

/// Publish an empty typed list before releasing the elements of the old buffer.
///
/// # Safety
/// The caller keeps the mutable list rooted for the duration of the operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_clear(value: *const Object) {
    // SAFETY: only the detached buffer escapes; no element destructor runs under the borrow.
    let previous = unsafe {
        object(value).0.with_mut(|storage| {
            let Storage::Sequence(words) = storage else {
                unreachable!("a typed list owns sequence storage")
            };
            if let Some(rows) = words.rows_mut() {
                rows.clear();
                words.update_header();
                return None;
            }
            if words.is_sorting_empty() {
                return None;
            }
            // A deferred diff is a list of strings. Clearing it discards its plan
            // without materializing values that no observer can access.
            let kind = if words.plan().is_some() {
                3
            } else {
                words.kind.raw()
            };
            Some(std::mem::replace(words, Words::new(kind)))
        })
    };
    drop(previous);
}

/// Reverse the owned slots in place without acquiring or releasing them.
///
/// # Safety
/// The caller roots the mutable list for the duration of the operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_reverse(value: *const Object) {
    // SAFETY: resolving the native sequence and swapping slots cannot invoke Python.
    unsafe {
        object(value).0.with_mut(|storage| {
            finish(
                storage.sequence_mut().map(|words| words.values.reverse()),
                (),
            )
        })
    };
}

/// # Safety
/// The sequence is rooted. Success transfers its removed owner's exact word;
/// check pending before interpreting zero, which may also be a valid element.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_pop(value: *const Object) -> Word {
    // SAFETY: only a transferred owner escapes mutable storage.
    let owned = unsafe {
        object(value).0.with_mut(|storage| {
            if let Storage::Sequence(words) = storage
                && let Some(rows) = words.rows_mut()
            {
                let result = rows.pop();
                words.update_header();
                return result;
            }
            let values = storage.sequence_mut()?;
            let word = values
                .values
                .pop()
                .ok_or_else(|| Error::new(Kind::IndexError, "pop from empty list"))?;
            values.update_header();
            Ok(word)
        })
    };
    finish(owned, 0)
}

/// # Safety
/// `value` is a rooted concrete sequence.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_len(value: *const Object) -> Word {
    // SAFETY: only the copied length leaves storage.
    let length = unsafe {
        object(value).0.with(|storage| {
            let words = storage.sequence_storage();
            if let Some(rows) = words.rows() {
                return Ok(rows.len());
            }
            words
                .plan()
                .map_or_else(|| Ok(words.values.len()), deferred_diff::Deferred::len)
        })
    };
    let length = match length {
        Ok(n) => n,
        Err(error) => return error.returning(0),
    };
    debug_assert!(length <= MAX_LIST_LEN);
    ((length as Word) << 1) | 1
}

/// Check the repeat count even when no placeholder is stored. Convert to
/// a machine index before clipping negative lengths, just like list repeat.
fn list_repeat_count(count: &Int) -> Result<usize, Error> {
    let count = count
        .as_small()
        .and_then(|value| isize::try_from(value).ok())
        .or_else(|| count.big().to_isize())
        .ok_or_else(|| Error::new(Kind::OverflowError, "list repeat count is too large"))?;
    Ok(usize::try_from(count).unwrap_or(0))
}

/// Reserve the storage of a fresh singleton repetition whose placeholders
/// are all overwritten in order. Only completed appends own references.
///
/// # Safety
/// `count` must be a rooted integer. `kind` describes the non-null words
/// the compiler will append before the list can be observed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_for_fill(kind: u32, count: Word) -> *const Object {
    // SAFETY: the caller roots the integer until the allocation completes.
    let count = unsafe { Int::borrow(count) };
    let result = list_repeat_count(&count).and_then(|length| {
        if length > MAX_LIST_LEN {
            return Err(Error::new(Kind::MemoryError, "list is too large"));
        }
        let mut words = Words::new(kind);
        words
            .values
            .try_reserve_exact(length)
            .map_err(|_| Error::allocation())?;
        Ok(crate::ObjectOwner::into_raw(words.into_object()))
    });
    finish(result, std::ptr::null())
}

/// Repetition preserves the element representation and shares referenced objects.
///
/// # Safety
/// Both sequence and canonical integer count remain rooted throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_repeat(value: *const Object, count: Word) -> *const Object {
    // SAFETY: the caller roots the integer count.
    let count = unsafe { Int::borrow(count) };
    let count = match list_repeat_count(&count) {
        Ok(n) => n,
        Err(error) => return error.returning(std::ptr::null()),
    };
    // SAFETY: only independent owned words escape; acquisition cannot reenter.
    let result = unsafe {
        object(value).0.with(|storage| {
            if let Some(rows) = storage.sequence_storage().rows() {
                return rows.repeat(count);
            }
            storage.sequence()?.repeated(count)
        })
    };
    finish(
        result.map(|values| crate::ObjectOwner::into_raw(values.into_object())),
        std::ptr::null(),
    )
}

/// Concatenate two Python strings after both optional operands have been evaluated.
///
/// # Safety
/// Nonzero words are rooted, immutable strings. Zero represents Python None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_optional_str_concat(left: Word, right: Word) -> *const Str {
    let reason = match (left == 0, right == 0) {
        (true, true) => "unsupported operand type(s) for +: 'NoneType' and 'NoneType'",
        (true, false) => "unsupported operand type(s) for +: 'NoneType' and 'str'",
        (false, true) => "can only concatenate str (not \"NoneType\") to str",
        (false, false) => {
            // SAFETY: both non-null string owners are retained by the caller.
            return unsafe { imre_str_concat(left as *const Str, right as *const Str) };
        }
    };
    Error::new(Kind::TypeError, reason).returning(std::ptr::null())
}

/// # Safety
/// Both arguments must be rooted, non-null immutable string handles.
/// Allocation failure raises MemoryError and returns null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_concat(a: *const Str, b: *const Str) -> *const Str {
    // SAFETY: both immutable strings remain rooted for this call.
    let (left, right) = unsafe { (&*a, &*b) };
    if left.is_empty() || right.is_empty() {
        let retained = if left.is_empty() { b } else { a };
        // SAFETY: the caller roots the original immutable string handle.
        return StrOwner::into_raw(unsafe { crate::StrOwner::acquire_word(retained as Word) });
    }
    let Some(mut result) = concatenated_length(left.len(), [right.len()])
        .and_then(|length| Str::try_with_capacity(length).ok())
    else {
        return Error::allocation().returning(std::ptr::null());
    };
    result.push_str(left);
    result.push_str(right);
    finish(
        StrOwner::try_new(result)
            .map(StrOwner::into_raw)
            .map_err(|_| Error::allocation()),
        std::ptr::null(),
    )
}

/// # Safety
/// The caller roots the string and tagged integer until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_repeat(value: *const Str, count: Word) -> *const Str {
    // SAFETY: both arguments remain rooted for this non-reentrant operation.
    let (text, count) = unsafe { (&*value, Int::borrow(count)) };
    let result = repeat_str(text, &count).map(|result| StrOwner::into_raw(StrOwner::new(result)));
    finish(result, std::ptr::null())
}

/// Repeats UTF-8 text with the native sequence length and allocation checks.
pub(crate) fn repeat_str(text: &str, count: &Int) -> Result<Str, Error> {
    let count = bytes::native_size(count)?.max(0) as usize;
    if text.is_empty() || count == 0 {
        return Ok(Str::default());
    }
    let length = text
        .len()
        .checked_mul(count)
        .filter(|length| *length <= isize::MAX as usize)
        .ok_or_else(|| Error::new(Kind::OverflowError, "repeated string is too long"))?;
    if length <= size_of::<String>() {
        let mut result = Str::default();
        for _ in 0..count {
            result.push_str(text);
        }
        return Ok(result);
    }
    let mut result = String::new();
    result
        .try_reserve_exact(length)
        .map_err(|_| Error::new(Kind::MemoryError, ""))?;
    result.push_str(text);
    // Double the initialized prefix. Even the last partial copy contains
    // whole repetitions, so its end is a UTF-8 boundary.
    while result.len() < length {
        let copy = result.len().min(length - result.len());
        result.extend_from_within(..copy);
    }
    Ok(Str::from(result))
}

/// One borrowed concatenation fragment. `usize::MAX` identifies a rooted Str
/// handle; other lengths identify immutable, valid UTF-8 bytes, including
/// compiler literals and caller-owned formatting scratch. A consuming builder
/// also roots fragments borrowed directly from its transferred left operand.
#[repr(C)]
pub struct StringPart {
    data: *const u8,
    length: Word,
}

const _: () = assert!(size_of::<StringPart>() == 16);

impl StringPart {
    /// # Safety
    /// This fragment's handle or byte span remains readable and immutable for
    /// the borrow. Nonempty spans contain valid UTF-8; empty spans may be null.
    unsafe fn as_str(&self) -> &str {
        if self.length == Word::MAX {
            // SAFETY: the sentinel selects a rooted, correctly aligned Str handle.
            unsafe { &*self.data.cast::<Str>() }.as_str()
        } else if self.length == 0 {
            ""
        } else {
            // SAFETY: the caller supplies this immutable, valid UTF-8 span.
            unsafe {
                std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                    self.data,
                    usize_of(self.length),
                ))
            }
        }
    }
}

/// Writes one indexed Unicode scalar as a borrowed fragment without allocating.
/// Returns one on success; zero installs StringGet's error and leaves both
/// outputs untouched. The fragment remains valid after releasing both inputs.
///
/// # Safety
/// The native string owner `value` and canonical integer `at` stay rooted. `buffer`
/// points to four writable bytes and `part` to one aligned writable descriptor;
/// both are disjoint from each other and from every input. Enter with no pending
/// error and check the status before reading either output. Keep the written
/// span immutable until its concatenation finishes; neither input is consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_get_part(
    value: *const Str,
    at: Word,
    buffer: *mut u8,
    part: *mut StringPart,
) -> u32 {
    // SAFETY: the caller roots the immutable string and canonical integer.
    let value = std::mem::ManuallyDrop::new(unsafe { StrOwner::from_raw(value) });
    let character = if at == 1
        && let Some(&first) = value.as_bytes().first()
        && first.is_ascii()
    {
        char::from(first)
    } else {
        // SAFETY: the caller roots the index throughout Unicode indexing.
        let at = unsafe { Int::borrow(at) };
        match sequences::string_character(&value, &at) {
            Ok(character) => character,
            Err(error) => return error.returning(0),
        }
    };
    // SAFETY: the caller provides four disjoint writable bytes, enough for every
    // Unicode scalar. No output is touched before all recoverable checks succeed.
    let buffer_bytes = unsafe { std::slice::from_raw_parts_mut(buffer, 4) };
    let length = character.encode_utf8(buffer_bytes).len();
    // SAFETY: the writable descriptor borrows the caller's initialized UTF-8 span.
    unsafe {
        part.write(StringPart {
            data: buffer,
            length: length as Word,
        });
    }
    1
}

/// Formats directly into the caller's scratch space. Returns null for borrowed
/// digits, an owned string for boxed integers, or address one on a digit-limit error.
///
/// # Safety
/// Root the canonical integer and supply 40 writable bytes and a disjoint writable
/// descriptor. Keep the resulting span or string owner alive through concatenation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_str_part_into(
    value: Word,
    buffer: *mut u8,
    part: *mut StringPart,
) -> *const Str {
    const {
        assert!(size_of::<itoa::Buffer>() <= 40 && align_of::<itoa::Buffer>() == 1);
        assert!(!std::mem::needs_drop::<itoa::Buffer>() && align_of::<Str>() > 1);
    }
    // SAFETY: the caller roots the integer throughout the conversion.
    if let Some(value) = unsafe { Int::borrow(value) }.as_small() {
        // SAFETY: the scratch has the checked size and alignment. Its initialized
        // digits remain in the caller's frame until the concatenation finishes.
        unsafe {
            let formatter = &mut *buffer.cast::<std::mem::MaybeUninit<itoa::Buffer>>();
            let digits = formatter.write(itoa::Buffer::new()).format(value);
            part.write(StringPart {
                data: digits.as_ptr(),
                length: digits.len() as Word,
            });
        }
        return std::ptr::null();
    }
    // SAFETY: the input is rooted. The returned owner keeps the string alive
    // while the caller uses the descriptor.
    let owner = unsafe { super::imre_int_str(value) };
    // SAFETY: the descriptor is writable. Transfer ownership or the error sentinel.
    unsafe { owned_part(owner, part) }
}

/// # Safety
/// part is writable and owner is a transferred string or a pending error.
unsafe fn owned_part(owner: *const Str, part: *mut StringPart) -> *const Str {
    if owner.is_null() {
        return std::ptr::without_provenance(1);
    }
    // SAFETY: the caller provides a writable descriptor.
    unsafe {
        part.write(StringPart {
            data: owner.cast(),
            length: Word::MAX,
        });
    }
    owner
}

/// Joins already evaluated fragments into one owned string without intermediate
/// strings or a temporary fragment vector. Capacity is checked before copying.
///
/// # Safety
/// `parts` is an aligned, readable array of `count` initialized descriptors,
/// or null when `count` is zero. Each handle remains rooted and each byte span
/// remains immutable and valid UTF-8 for this call. The array and spans obey Rust
/// slice size limits. Allocation failure raises MemoryError and returns null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_concat_parts(
    parts: *const StringPart,
    count: Word,
) -> *const Str {
    // For two short byte spans (e.g. a literal and formatting scratch),
    // skip the sizing pass and let the compiler unroll both copies.
    if count == 2 {
        // SAFETY: the caller provides two readable descriptors.
        let pair = unsafe { &*parts.cast::<[StringPart; 2]>() };
        let length = pair[0].length.saturating_add(pair[1].length);
        if (1..=size_of::<String>() as Word).contains(&length) {
            // SAFETY: the sum excludes the handle sentinel and overflow.
            return match unsafe { copy_parts(pair, usize_of(length)) } {
                Some(owner) => StrOwner::into_raw(owner),
                None => Error::memory_error().returning(std::ptr::null()),
            };
        }
    }
    // SAFETY: this entry point has the builder's same fragment-lifetime contract.
    finish(
        unsafe { concat_parts(parts, usize_of(count)) }.map(StrOwner::into_raw),
        std::ptr::null(),
    )
}

/// Appends already evaluated fragments, reusing uniquely owned string storage.
/// Shared strings and suffixes borrowing the left operand use a fresh result;
/// the consumed owner keeps every such borrow alive until copying finishes.
/// CompactString's reservation grows geometrically across repeated appends.
///
/// # Safety
/// `left` transfers exactly one live, non-null StrOwner owner. `parts` obeys the
/// borrowing builder's descriptor and UTF-8 requirements, and its array is
/// disjoint from `left` and its storage. A suffix may borrow `left` directly,
/// through its handle or initialized bytes in its character storage, without
/// acquiring another owner. Other inputs stay rooted, immutable, and disjoint
/// from the transferred Str object's representation throughout the call.
/// On success the returned handle owns one reference. On allocation failure,
/// returns null with MemoryError pending and restores the original left owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_concat_parts_owned(
    left: *const Str,
    parts: *const StringPart,
    count: Word,
) -> *const Str {
    let count = usize_of(count);
    // SAFETY: the caller transfers this exact, live Rc owner once.
    let mut owner = unsafe { StrOwner::from_raw(left) };
    let parts = if count == 0 {
        &[]
    } else {
        // SAFETY: the caller provides this initialized, disjoint descriptor array.
        unsafe { std::slice::from_raw_parts(parts, count) }
    };
    // SAFETY: the caller and the consumed owner root all fragments through the call.
    let Some((length, shared)) = (unsafe { concat_size(owner.len(), parts) }) else {
        return failed_append(owner);
    };
    if let Some(shared) = shared {
        return StrOwner::into_raw(shared);
    }
    if length == owner.len() {
        return StrOwner::into_raw(owner);
    }

    // Raw byte fragments need not acquire an Rc, so strong uniqueness alone is
    // insufficient. Include spare capacity: initialized spans there can also be
    // invalidated by reallocation. No borrowed view survives the mutable access.
    let start = owner.as_ptr() as usize;
    let end = start.saturating_add(owner.capacity());
    let borrows_left = parts.iter().any(|part| {
        if part.length == Word::MAX {
            part.data == left.cast()
        } else {
            let part_start = part.data as usize;
            part.length != 0
                && part_start < end
                && start < part_start.saturating_add(usize_of(part.length))
        }
    });
    if !borrows_left && let Some(value) = StrOwner::get_mut_for_append(&mut owner) {
        if value.try_reserve(length - value.len()).is_err() {
            return failed_append(owner);
        }
        {
            // SAFETY: reservation covers the complete suffix, and alias screening
            // excludes every borrowed source from the storage being mutated. The
            // spare slice begins after the initialized prefix, which stays intact.
            let output = unsafe { value.spare_capacity_mut() }
                .as_mut_ptr()
                .cast::<u8>();
            let mut offset = 0;
            for part in parts {
                // SAFETY: all inputs remain rooted, immutable, and disjoint.
                let text = unsafe { part.as_str() };
                // SAFETY: the checked suffix length bounds every copy. As in the
                // fresh builder, the final inline tag byte is overwritten only
                // with the final byte of complete, initialized UTF-8. Do not read
                // or move the string until its length is published below.
                unsafe {
                    std::ptr::copy_nonoverlapping(text.as_ptr(), output.add(offset), text.len());
                }
                offset += text.len();
            }
        }
        // SAFETY: the original prefix and complete UTF-8 suffix are initialized
        // within the reserved allocation, including a completely full inline one.
        unsafe { value.set_len(length) };
        return StrOwner::into_raw(owner);
    }

    let Ok(mut result) = Str::try_with_capacity(length) else {
        return failed_append(owner);
    };
    result.push_str(&owner);
    for part in parts {
        // SAFETY: all inputs, including self-borrows, remain rooted and unchanged.
        result.push_str(unsafe { part.as_str() });
    }
    finish_shared_append(owner, StrOwner::try_new(result))
}

/// Appends a compiler-pooled literal, retaining its root for an empty prefix.
///
/// # Safety
/// The caller transfers one left owner. The root points to a live Str handle
/// containing exactly the immutable, program-lifetime UTF-8 span in data.
/// A null result restores the original left owner with MemoryError pending.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_append_literal_owned(
    left: *const Str,
    root: *const *const Str,
    data: *const u8,
    length: Word,
) -> *const Str {
    let length = usize_of(length);
    if length == 0 {
        return left;
    }
    // SAFETY: the caller transfers this exact owner. Static bytes cannot
    // overlap a writable heap buffer.
    let mut owner = unsafe { StrOwner::from_raw(left) };
    // SAFETY: the nonempty static span is disjoint from writable heap storage.
    if unsafe { append_reserved(&mut owner, data, length) } {
        return StrOwner::into_raw(owner);
    }
    // SAFETY: the program owns the literal root throughout the call.
    let literal = unsafe { root.read() };
    let part = StringPart {
        data: literal.cast(),
        length: Word::MAX,
    };
    // SAFETY: the descriptor stays live and the left owner transfers.
    unsafe { imre_str_concat_parts_owned(StrOwner::into_raw(owner), &part, 1) }
}

/// Surround an owned string with immutable literal text. Insertion invalidates
/// cached character offsets, unlike append-only changes.
///
/// # Safety
/// `middle` transfers one live strong owner on success. Both spans are immutable
/// UTF-8 disjoint from that owner and its storage. Empty spans may be null.
/// On allocation failure, returns null and restores the original input owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_surround_owned(
    middle: *const Str,
    prefix: *const u8,
    prefix_len: Word,
    suffix: *const u8,
    suffix_len: Word,
) -> *const Str {
    // SAFETY: the caller transfers this reference and both literal spans
    // outlive the builder, even when the string allocation moves.
    let mut owner = unsafe { StrOwner::from_raw(middle) };
    let Some(total) =
        concatenated_length(owner.len(), [usize_of(prefix_len), usize_of(suffix_len)])
    else {
        return failed_append(owner);
    };
    let prefix = StringPart {
        data: prefix,
        length: prefix_len,
    };
    let suffix = StringPart {
        data: suffix,
        length: suffix_len,
    };
    // SAFETY: the checked total excludes the handle sentinel.
    let (prefix, suffix) = unsafe { (prefix.as_str(), suffix.as_str()) };
    if let Some(text) = StrOwner::get_mut(&mut owner) {
        if text.try_reserve(total - text.len()).is_err() {
            return failed_append(owner);
        }
        text.insert_str(0, prefix);
        text.push_str(suffix);
        return StrOwner::into_raw(owner);
    }
    let Ok(mut result) = Str::try_with_capacity(total) else {
        return failed_append(owner);
    };
    result.push_str(prefix);
    result.push_str(&owner);
    result.push_str(suffix);
    finish_shared_append(owner, StrOwner::try_new(result))
}

/// Appends one disjoint UTF-8 span, retaining unique string storage and growing
/// it geometrically only when the existing capacity cannot hold the suffix.
///
/// # Safety
/// `left` transfers exactly one live, non-null StrOwner owner. `data` points to
/// `length` immutable valid UTF-8 bytes disjoint from both the Str object and
/// its character allocation, including spare capacity. The span obeys Rust
/// slice size limits and remains readable until return; it may be null only
/// when `length` is zero. On success the returned handle owns one reference.
/// On allocation failure, returns null and restores the original left owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_append_utf8_owned(
    left: *const Str,
    data: *const u8,
    length: Word,
) -> *const Str {
    let length = usize_of(length);
    if length == 0 {
        return left;
    }
    // SAFETY: the caller transfers this exact live owner, including on copying.
    let mut owner = unsafe { StrOwner::from_raw(left) };
    // SAFETY: the caller supplies a disjoint nonempty span.
    if unsafe { append_reserved(&mut owner, data, length) } {
        return StrOwner::into_raw(owner);
    }
    // SAFETY: the unchanged owner and nonempty disjoint UTF-8 span are transferred.
    unsafe { append_utf8_slow(owner, data, length) }
}

/// # Safety
/// The readable nonempty UTF-8 span must be disjoint from a writable heap buffer.
#[inline]
unsafe fn append_reserved(owner: &mut StrOwner, data: *const u8, length: usize) -> bool {
    if let Some(value) = StrOwner::get_mut_for_append(owner)
        && value.is_heap_allocated()
    {
        let initial = value.len();
        if length <= value.capacity() - initial {
            // SAFETY: the capacity bound proves the total fits both usize and
            // the live allocation. The complete suffix is disjoint and valid
            // UTF-8; its heap destination cannot overwrite the Str's inline tag.
            unsafe {
                let output = value.as_mut_ptr().add(initial);
                std::ptr::copy_nonoverlapping(data, output, length);
                value.set_len(initial + length);
            }
            return true;
        }
    }
    false
}

/// Keeps inline/static storage, growth, and shared-owner copying outside the
/// common append into a uniquely owned, already reserved heap buffer.
///
/// # Safety
/// `length` is nonzero and the span obeys `imre_str_append_utf8_owned`'s contract.
#[cold]
#[inline(never)]
unsafe fn append_utf8_slow(mut owner: StrOwner, data: *const u8, length: usize) -> *const Str {
    let Some(total) = concatenated_length(owner.len(), [length]) else {
        return failed_append(owner);
    };
    if let Some(value) = StrOwner::get_mut_for_append(&mut owner) {
        if value.capacity() < total && value.try_reserve(length).is_err() {
            return failed_append(owner);
        }
        // SAFETY: capacity covers the checked total and the caller guarantees
        // a disjoint initialized suffix. Do not inspect or move the string after
        // copying its final inline tag byte until the complete length is set.
        unsafe {
            let output = value.spare_capacity_mut().as_mut_ptr().cast::<u8>();
            std::ptr::copy_nonoverlapping(data, output, length);
            value.set_len(total);
        }
        StrOwner::into_raw(owner)
    } else {
        // SAFETY: the validated nonempty UTF-8 span remains readable and disjoint.
        let suffix =
            unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(data, length)) };
        let Ok(mut result) = Str::try_with_capacity(total) else {
            return failed_append(owner);
        };
        result.push_str(&owner);
        result.push_str(suffix);
        finish_shared_append(owner, StrOwner::try_new(result))
    }
}

fn finish_shared_append(
    owner: StrOwner,
    result: Result<StrOwner, std::alloc::AllocError>,
) -> *const Str {
    match result {
        Ok(result) => StrOwner::into_raw(result),
        Err(_) => failed_append(owner),
    }
}

/// Give the unmodified reference back to the caller's existing slot.
#[cold]
fn failed_append(owner: StrOwner) -> *const Str {
    let _ = StrOwner::into_raw(owner);
    Error::allocation().returning(std::ptr::null())
}

/// Checks both arithmetic overflow and Rust's maximum contiguous allocation size.
fn concatenated_length(initial: usize, lengths: impl IntoIterator<Item = usize>) -> Option<usize> {
    lengths
        .into_iter()
        .try_fold(initial, usize::checked_add)
        .filter(|&length| length <= isize::MAX as usize)
}

/// Returns a retained owner when its bytes make up the entire result.
///
/// # Safety
/// All fragments obey the rooted handle and borrowed UTF-8 span contracts.
unsafe fn concat_size(initial: usize, parts: &[StringPart]) -> Option<(usize, Option<StrOwner>)> {
    let mut handle = None;
    let length = concatenated_length(
        initial,
        parts.iter().map(|part| {
            // SAFETY: the caller roots every handle and byte span through the call.
            let size = unsafe { part.as_str() }.len();
            if initial == 0 && size != 0 && part.length == Word::MAX {
                handle = Some((part.data, size));
            }
            size
        }),
    )?;
    let shared = handle.filter(|&(_, size)| size == length).map(|(data, _)| {
        // SAFETY: the sentinel selected a live Str handle which the caller roots.
        unsafe { crate::StrOwner::acquire_word(data as Word) }
    });
    Some((length, shared))
}

/// Builds a complete concatenation before publishing it or accessing a writer.
///
/// # Safety
/// The descriptors, handles, and spans obey `imre_str_concat_parts`'s contract.
unsafe fn concat_parts(parts: *const StringPart, count: usize) -> Result<StrOwner, Error> {
    let parts = if count == 0 {
        &[]
    } else {
        // SAFETY: the compiler supplies a readable descriptor array of this length.
        unsafe { std::slice::from_raw_parts(parts, count) }
    };
    // SAFETY: all descriptor sources remain rooted through this call.
    let (length, shared) = unsafe { concat_size(0, parts) }.ok_or_else(Error::memory_error)?;
    if let Some(shared) = shared {
        return Ok(shared);
    }
    if length == 0 {
        return text::try_owned_string("");
    }
    // SAFETY: concat_size checked the total length of these rooted parts.
    unsafe { copy_parts(parts, length) }.ok_or_else(Error::memory_error)
}

/// # Safety
/// All descriptors obey `imre_str_concat_parts`'s contract. Their actual
/// byte lengths must sum to `length`.
#[inline(always)]
unsafe fn copy_parts(parts: &[StringPart], length: usize) -> Option<StrOwner> {
    let mut result = crate::try_str_buffer(length)?;
    {
        // SAFETY: the fresh result has capacity for the checked total. We fill
        // its spare bytes without reading or moving it, then publish length once.
        // At the inline capacity, the final byte also holds the tag: sequential
        // prefixes overwrite it only with the final byte of complete valid UTF-8.
        let output = unsafe { result.spare_capacity_mut() }
            .as_mut_ptr()
            .cast::<u8>();
        let mut offset = 0;
        for part in parts {
            // SAFETY: no immutable input has changed since the capacity pass.
            let text = unsafe { part.as_str() };
            // SAFETY: the checked total bounds every prefix, and the fresh result
            // cannot overlap any borrowed input. No uninitialized byte is read.
            unsafe {
                std::ptr::copy_nonoverlapping(text.as_ptr(), output.add(offset), text.len());
            }
            offset += text.len();
        }
    }
    // SAFETY: exactly `length` bytes were initialized within capacity; joining
    // complete UTF-8 fragments preserves UTF-8, including the full-inline case.
    unsafe { result.set_len(length) };
    StrOwner::try_new(result).ok()
}

/// Removes a trailing set of Unicode scalars, or Python whitespace for null.
///
/// # Safety
/// `value` roots a live string and `chars` is either another rooted string or
/// null. The returned string owns an independent reference, including no-ops.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_rstrip(value: *const Str, chars: *const Str) -> *const Str {
    // SAFETY: the fixed trailing-strip entry has the same rooted string operands.
    unsafe { text::imre_str_strip(value, chars, 2) }
}

/// Borrow nonempty fields of a default split. Python counts the four ASCII
/// information separators and vertical tab as whitespace too.
pub(super) fn whitespace_words(text: &str) -> impl Iterator<Item = &str> {
    let ascii = text.is_ascii();
    let mut bytes = text
        .as_bytes()
        .split(|byte| matches!(byte, b'\t'..=b'\r' | 0x1c..=b' '));
    let mut unicode = text.split(python_whitespace);
    std::iter::from_fn(move || {
        if ascii {
            let part = bytes.find(|word| !word.is_empty())?;
            // SAFETY: every byte of the input passed the ASCII check.
            Some(unsafe { std::str::from_utf8_unchecked(part) })
        } else {
            unicode.find(|word| !word.is_empty())
        }
    })
}

/// Splits with Python's no-separator whitespace rules, omitting empty fields.
///
/// # Safety
/// `value` must be a rooted, non-null string handle. The returned Object is an
/// owned sequence of strings and must use the generic sequence ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_split_whitespace(value: *const Str) -> *const Object {
    // SAFETY: the caller roots the immutable string throughout the split.
    let value = unsafe { std::mem::ManuallyDrop::new(StrOwner::from_raw(value)) };
    let mut result = Words::new(3);
    for part in whitespace_words(&value) {
        if result.values.len() == result.values.inline_size() {
            // Once the split spills, leave some space for the rest of a
            // typical line. Failure still permits single-element growth.
            let _ = result.values.try_reserve((value.len() / 6).min(32));
        }
        text::push_part(&mut result, &value, part);
    }
    crate::ObjectOwner::into_raw(result.into_object())
}

/// Visit separator offsets in input order until the last required field ends.
/// Batch short fields near the start of a record. For long lines, let memchr
/// search the remaining bytes with the platform's widest available vectors.
fn field_boundaries(bytes: &[u8], sep: u8, mut visit: impl FnMut(usize) -> bool) {
    #[cfg(target_arch = "x86_64")]
    let offset = {
        use std::arch::x86_64::*;
        let (blocks, _) = bytes[..bytes.len().min(1024)].as_chunks::<16>();
        for (i, block) in blocks.iter().enumerate() {
            // SAFETY: SSE2 is part of x86-64 and the block has exactly 16 bytes.
            let mut mask = unsafe {
                let data = _mm_loadu_si128(block.as_ptr().cast());
                _mm_movemask_epi8(_mm_cmpeq_epi8(data, _mm_set1_epi8(sep as i8))) as u32
            };
            while mask != 0 {
                if !visit(16 * i + mask.trailing_zeros() as usize) {
                    return;
                }
                mask &= mask - 1;
            }
        }
        blocks.len() * 16
    };
    #[cfg(not(target_arch = "x86_64"))]
    let offset = 0;
    for i in memchr::memchr_iter(sep, &bytes[offset..]) {
        if !visit(offset + i) {
            return;
        }
    }
}

/// Record a split's length and the byte spans of its first observed fields.
///
/// # Safety
/// The caller roots the source and provides space for the tagged count followed
/// by `fields` pairs of offsets and lengths. The separator is ASCII or -1
/// for whitespace splitting.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_field_spans(
    value: *const Str,
    output: *mut Word,
    fields: u32,
    separator: i32,
    count_all: bool,
) {
    // SAFETY: the caller supplies the whole rooted string and span table.
    unsafe { scan_spans(&*value, |i| i, output, fields, separator, count_all) }
}

/// Split after trimming a literal ASCII character. Offsets still refer to value.
///
/// # Safety
/// The source and output must satisfy the same contract as imre_str_field_spans.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_split_spans(
    value: *const Str,
    output: *mut usize,
    fields: u32,
    separator: i32,
    count_all: bool,
    strip: i32,
) {
    // SAFETY: the source is rooted for this scan.
    let owner = unsafe { &*value };
    let source = crate::strip_split_source(owner, strip);
    let base = source.as_ptr() as usize - owner.as_ptr() as usize;
    // SAFETY: source is a substring of owner and output is the caller's span table.
    unsafe { scan_spans(source, |i| base + i, output, fields, separator, count_all) }
}

/// # Safety
/// Output has room for a count and fields pairs. offset maps into the rooted owner.
// A generic offset keeps base out of the field_boundaries closure for ordinary splits.
#[inline(always)]
unsafe fn scan_spans(
    source: &str,
    offset: impl Fn(usize) -> usize,
    output: *mut usize,
    fields: u32,
    separator: i32,
    count_all: bool,
) {
    let mut count = 0;
    let mut visit = |start: usize, len: usize| {
        if count < fields as usize {
            // SAFETY: the caller provides two words for each requested span.
            unsafe {
                output.add(1 + 2 * count).write(offset(start) as Word);
                output.add(2 + 2 * count).write(len as Word);
            }
        }
        count += 1;
        count_all || count < fields as usize
    };
    if separator >= 0 {
        // A bounded scan keeps the suffix intact for rejoining and records
        // min(actual length, fields + 1) for fixed-threshold comparisons.
        let mut start = 0;
        field_boundaries(source.as_bytes(), separator as u8, |end| {
            let more = visit(start, end - start);
            start = end + 1;
            more
        });
        visit(start, source.len() - start);
    } else {
        for field in whitespace_words(source) {
            let start = field.as_ptr() as usize - source.as_ptr() as usize;
            if !visit(start, field.len()) {
                break;
            }
        }
    }
    if count > MAX_LIST_LEN {
        fail("MemoryError", "sequence allocation failed");
    }
    // SAFETY: the first word belongs to the count even for an empty split.
    unsafe { output.write(((count as Word) << 1) | 1) };
}

/// The caller provides an initialized span table and a requested field index.
unsafe fn field_range(fields: *const Word, index: u32) -> Option<std::ops::Range<usize>> {
    let i = index as usize;
    // SAFETY: a requested field below the recorded count has an initialized span.
    unsafe {
        if i as Word >= fields.read() >> 1 {
            return None;
        }
        let start = fields.add(1 + 2 * i).read();
        let len = fields.add(2 + 2 * i).read();
        Some(crate::usize_of(start)..crate::usize_of(start + len))
    }
}

/// Compare a field at the original subscription without constructing a string.
///
/// # Safety
/// The caller roots both strings and passes the source's initialized span
/// table. The index is below the number of spans requested at the split.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_field_eq(
    value: *const Str,
    fields: *const Word,
    index: u32,
    literal: *const Str,
) -> i32 {
    // SAFETY: both strings and the span table are live at this projection.
    let (source, literal, range) = unsafe { (&*value, &*literal, field_range(fields, index)) };
    let Some(range) = range else {
        return Error::index().returning(-1);
    };
    i32::from(&source.as_bytes()[range] == literal.as_bytes())
}

unsafe fn field_text(source: &str, fields: *const usize, index: u32) -> crate::Result<&str> {
    // SAFETY: the caller passes this source's initialized table and an
    // index below the number of requested spans.
    let range = unsafe { field_range(fields, index) }.ok_or_else(Error::index)?;
    Ok(&source[range])
}

/// # Safety
/// Root the source and pass its initialized field table. The index must
/// be below the number of spans requested at the split.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_field_int(
    value: *const Str,
    fields: *const Word,
    index: u32,
) -> Word {
    // SAFETY: index is below the table capacity and value is rooted.
    let field = unsafe { field_text(&*value, fields, index) };
    crate::finish(field.and_then(crate::decimal_word), 1)
}

/// Parse a delimited list inside an existing column, without copying it.
///
/// # Safety
/// Root the source and pass its initialized field table. The index must
/// be below the number of spans requested at the split.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_field_int_list(
    value: *const Str,
    fields: *const usize,
    index: u32,
    sep: u32,
    strip: i32,
) -> *const crate::List {
    // SAFETY: the caller supplies the initialized spans and live source.
    let field = unsafe { field_text(&*value, fields, index) };
    crate::finish(
        field.and_then(|text| crate::split_int_list(text, sep as u8, strip)),
        std::ptr::null(),
    )
}

/// Materialize a split field at the original subscription, preserving its bounds error.
///
/// # Safety
/// The caller roots the original source and passes its initialized span table.
/// The index is below the number of spans requested at the split.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_field_at(
    value: *const Str,
    fields: *const Word,
    index: u32,
) -> *const Str {
    // SAFETY: the source and its span table remain live at this projection.
    let (source, range) = unsafe { (&*value, field_range(fields, index)) };
    let Some(range) = range else {
        return Error::index().returning(std::ptr::null());
    };
    if range.len() == source.len() {
        // SAFETY: a full slice shares the rooted input just as the split list does.
        unsafe { StrOwner::increment_strong_count(value) };
        return value;
    }
    StrOwner::into_raw(text::owned_string(&source[range]))
}

/// Borrow unchanged text between two replaced fields of a private split.
/// Field numbers are one-based. Zero denotes the corresponding end of the string.
///
/// # Safety
/// The caller roots the original string through consumption of the part and
/// supplies its span table. Every nonzero endpoint was successfully indexed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_field_gap(
    value: *const Str,
    fields: *const Word,
    left: u32,
    right: u32,
    part: *mut StringPart,
) {
    // SAFETY: the checked projections establish initialized spans. A split
    // on an ASCII byte produces only UTF-8 boundaries.
    unsafe {
        let source = &*value;
        let start = if left == 0 {
            0
        } else {
            let i = 2 * left as usize;
            fields.add(i - 1).read() + fields.add(i).read()
        };
        let end = if right == 0 {
            source.len()
        } else {
            crate::usize_of(fields.add(2 * right as usize - 1).read())
        };
        let gap = &source.as_bytes()[crate::usize_of(start)..end];
        part.write(StringPart {
            data: gap.as_ptr(),
            length: gap.len() as Word,
        });
    }
}

/// Skip printable ASCII blocks with a reduction the compiler can vectorize.
fn plain_ascii_prefix(bytes: &[u8]) -> usize {
    let mut at = 0;
    for block in bytes.as_chunks::<64>().0 {
        if !block.iter().fold(true, |ok, b| ok & (32..128).contains(b)) {
            break;
        }
        at += 64;
    }
    let (blocks, tail) = bytes[at..].as_chunks::<8>();
    for block in blocks {
        // A subtraction can borrow only after a byte below 0x20. The first
        // high bit therefore identifies the first control or non-ASCII byte.
        let word = u64::from_le_bytes(*block);
        let mask = (word | word.wrapping_sub(0x2020_2020_2020_2020)) & 0x8080_8080_8080_8080;
        if mask != 0 {
            return at + mask.trailing_zeros() as usize / 8;
        }
        at += 8;
    }
    at + tail.iter().take_while(|&&b| (32..128).contains(&b)).count()
}

/// Scan printable ASCII lines in one pass. Only classify the remaining
/// input when another control or a multibyte character first appears.
#[derive(Default)]
struct LineOffsets {
    start: usize,
    boundaries: Boundaries,
}

#[derive(Default)]
enum Boundaries {
    #[default]
    Ascii,
    CrLf,
    Unicode,
}

impl LineOffsets {
    /// Bulk operations need to know in advance whether only CR/LF can split.
    fn new(value: &str) -> Self {
        let bytes = value.as_bytes();
        let boundaries = if memchr::memchr3(0x0b, 0x0c, 0x1c, bytes).is_none()
            && memchr::memchr2(0x1d, 0x1e, bytes).is_none()
            && !memchr::memchr2_iter(0xc2, 0xe2, bytes).any(|at| {
                matches!(
                    &bytes[at..],
                    [0xc2, 0x85, ..] | [0xe2, 0x80, 0xa8 | 0xa9, ..]
                )
            }) {
            Boundaries::CrLf
        } else {
            Boundaries::Unicode
        };
        Self {
            start: 0,
            boundaries,
        }
    }

    fn next(&mut self, value: &str) -> Option<std::ops::Range<usize>> {
        let start = self.start;
        if start == value.len() {
            return None;
        }
        let remaining = &value[start..];
        let boundary = match self.boundaries {
            Boundaries::Ascii => {
                let at = plain_ascii_prefix(remaining.as_bytes());
                match remaining.as_bytes().get(at) {
                    None => None,
                    Some(b'\r' | b'\n') => Some((at, 1)),
                    Some(_) => {
                        self.boundaries = Self::new(&remaining[at..]).boundaries;
                        self.start += at;
                        return self.next(value).map(|line| start..line.end);
                    }
                }
            }
            Boundaries::CrLf => {
                memchr::memchr2(b'\r', b'\n', remaining.as_bytes()).map(|at| (at, 1))
            }
            Boundaries::Unicode => remaining
                .char_indices()
                .find_map(|(at, c)| is_line_boundary(u32::from(c)).then_some((at, c.len_utf8()))),
        };
        let Some((offset, length)) = boundary else {
            self.start = value.len();
            return Some(start..self.start);
        };
        let end = start + offset;
        self.start = end + length;
        if value.as_bytes()[end] == b'\r' && value.as_bytes().get(self.start) == Some(&b'\n') {
            self.start += 1;
        }
        Some(start..end)
    }
}

struct LineIterator {
    owner: StrOwner,
    offsets: LineOffsets,
}

/// Turns a range in a rooted split source into an independently owned string word.
fn owned_split_field(source: &StrOwner, range: std::ops::Range<usize>) -> Result<OwnedWord, Error> {
    let field = owned_line(source, range)?;
    // SAFETY: the owned field transfers one string reference to the caller.
    Ok(
        unsafe {
            OwnedWord::from_owned(StrOwner::into_raw(field) as Word, words::WordKind::new(3))
        },
    )
}

fn owned_line(source: &StrOwner, range: std::ops::Range<usize>) -> Result<StrOwner, Error> {
    text::split_part(source, &source[range]).map_err(|_| Error::memory_error())
}

impl LineIterator {
    fn next(&mut self) -> Result<Option<(OwnedWord, Option<OwnedWord>)>, Error> {
        let Some(range) = self.offsets.next(&self.owner) else {
            return Ok(None);
        };
        let line = owned_line(&self.owner, range)?;
        // SAFETY: the new string transfers one owner of the exact element kind.
        let line = unsafe {
            OwnedWord::from_owned(StrOwner::into_raw(line) as Word, words::WordKind::new(3))
        };
        Ok(Some((line, None)))
    }
}

/// Creates a line cursor for an immediately iterated split. The source is read
/// before the loop, and each step returns an independently owned Python string.
///
/// # Safety
/// The caller roots a live string handle, and releases the iterator on every exit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_splitlines_iter(value: *const Str) -> *const Object {
    // SAFETY: acquire a strong reference while the caller still roots the input.
    let owner: StrOwner = unsafe { crate::StrOwner::acquire_word(value as Word) };
    let offsets = LineOffsets::default();
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::LineIterator(LineIterator { owner, offsets }),
    ))))
}

/// Splits Python line boundaries without retaining separators. CRLF is one
/// boundary; a final boundary creates no extra item, and U+001F is not a boundary.
///
/// # Safety
/// `value` must be rooted. Returns an owned string sequence or null on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_splitlines(value: *const Str) -> *const Object {
    // SAFETY: the receiver stays rooted through the default collector.
    unsafe { split_string_lines::<false>(value) }
}

/// Splits at the same boundaries as the no-argument and fused paths. The
/// caller truth-tests the flag before entering the collector.
///
/// # Safety
/// The immutable receiver stays rooted throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_splitlines_options(
    value: *const Str,
    keep: u32,
) -> *const Object {
    // SAFETY: both paths use the same rooted source and return a fresh list.
    unsafe {
        if keep == 0 {
            imre_str_splitlines(value)
        } else {
            split_string_lines::<true>(value)
        }
    }
}

/// Reuse the collector and its ownership logic for either boundary policy.
/// The caller roots `value` until the list owns every returned slice.
unsafe fn split_string_lines<const KEEP: bool>(value: *const Str) -> *const Object {
    // SAFETY: the caller roots the immutable string throughout the split.
    let value = unsafe { std::mem::ManuallyDrop::new(StrOwner::from_raw(value)) };
    if !KEEP {
        match deferred_diff::Deferred::split_lines(&value) {
            Ok(Some(lines)) => return lines,
            Ok(None) => {}
            Err(error) => return finish(Err(error), std::ptr::null()),
        }
    }
    finish(
        split_lines(&value, |mut range| {
            // The shared scanner has already found the boundary. Its first
            // scalar supplies the width; only CRLF has two scalars. This
            // branch disappears from the legacy no-argument specialization.
            if KEEP && let Some(ending) = value[range.end..].chars().next() {
                range.end += ending.len_utf8();
                if ending == '\r' && value.as_bytes().get(range.end) == Some(&b'\n') {
                    range.end += 1;
                }
            }
            owned_line(&value, range)
        }),
        std::ptr::null(),
    )
}

/// Visit line fields using the same scanner as native str.splitlines.
pub(crate) fn visit_line_fields<'a>(
    value: &'a str,
    keep_ends: bool,
    mut visit: impl FnMut(&'a str),
) {
    let mut offsets = LineOffsets::default();
    while let Some(mut range) = offsets.next(value) {
        if keep_ends {
            range.end = offsets.start;
        }
        visit(&value[range]);
    }
}

fn split_lines(
    value: &str,
    own: impl Fn(std::ops::Range<usize>) -> Result<StrOwner, Error>,
) -> Result<*const Object, Error> {
    let mut offsets = LineOffsets::default();
    let mut result = Words::new(3);
    while let Some(range) = offsets.next(value) {
        result
            .values
            .try_reserve(1)
            .map_err(|_| Error::allocation())?;
        result.values.push(StrOwner::into_raw(own(range)?) as Word);
    }
    Ok(crate::ObjectOwner::into_raw(result.into_object()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::Shared;

    #[test]
    fn split_spans_cross_block_boundaries_and_keep_empty_fields() {
        for padding in [0, 15, 16, 17, 1023, 1024, 1025] {
            let text = Str::from(format!("{}||é|a|b|", "x".repeat(padding)));
            for full in [false, true] {
                let mut spans = [0; 7];
                // SAFETY: text is live and spans holds the count and three pairs.
                unsafe { imre_str_field_spans(&text, spans.as_mut_ptr(), 3, 124, full) };
                assert_eq!(spans[0] >> 1, if full { 6 } else { 4 });
                assert_eq!(spans[1..], [0, padding, padding + 1, 0, padding + 2, 2]);
            }
        }
    }

    #[test]
    fn trimmed_split_offsets_refer_to_the_original_owner() {
        for (mode, expected) in [
            (0, [5, 2, 2, 5, 1]),
            (1, [5, 2, 2, 5, 3]),
            (2, [5, 0, 4, 5, 1]),
        ] {
            for (text, sep) in [("::é|a::", 124), ("::é a::", -1)] {
                let owner = Str::new(text);
                let mut spans = [0; 5];
                let strip = (mode << 8) | i32::from(b':');
                // SAFETY: owner is live and spans holds the count and two pairs.
                unsafe { imre_str_split_spans(&owner, spans.as_mut_ptr(), 2, sep, true, strip) };
                assert_eq!(spans, expected);
            }
        }
    }

    #[test]
    fn repetition_preserves_whole_utf8_fragments() {
        for text in ["", "a", "é\0", "🪲", "é漢🙂"] {
            for n in [0, 1, 3, 6, 8, 24, 25, 257, 4093] {
                let result = repeat_str(text, &Int::from_usize(n)).ok().unwrap();
                assert_eq!(result.as_str(), text.repeat(n));
            }
        }
    }

    #[test]
    fn partial_split_releases_earlier_string_owners() {
        let first = StrOwner::new(Str::new("first"));
        let result = split_lines("first\nsecond", |range| {
            if range.start == 0 {
                Ok(first.clone())
            } else {
                Err(Error::allocation())
            }
        });
        assert!(result.is_err());
        assert_eq!(StrOwner::strong_count(&first), 1);
    }

    #[test]
    fn concatenation_retains_the_only_nonempty_string_handle() {
        let text = StrOwner::new(Str::new("a heap-backed concatenation operand"));
        let empty = StrOwner::new(Str::new(""));
        let parts = [
            StringPart {
                data: StrOwner::as_ptr(&empty).cast(),
                length: Word::MAX,
            },
            StringPart {
                data: StrOwner::as_ptr(&text).cast(),
                length: Word::MAX,
            },
            StringPart {
                data: StrOwner::as_ptr(&empty).cast(),
                length: Word::MAX,
            },
        ];
        // SAFETY: both input owners root all three descriptors through each call.
        unsafe {
            for result in [
                imre_str_concat(StrOwner::as_ptr(&text), StrOwner::as_ptr(&empty)),
                imre_str_concat(StrOwner::as_ptr(&empty), StrOwner::as_ptr(&text)),
                imre_str_concat_parts(parts.as_ptr(), 2),
                imre_str_concat_parts(parts.as_ptr(), parts.len()),
            ] {
                assert!(StrOwner::ptr_eq(&StrOwner::from_raw(result), &text));
            }
        }
        assert_eq!(StrOwner::strong_count(&text), 1);

        let literal = "static bytes that exceed inline capacity";
        // SAFETY: the literal has static storage. Each call transfers one owner.
        let handle =
            unsafe { crate::imre_str_static_literal(literal.as_ptr(), literal.len() as Word) };
        let part = StringPart {
            data: handle.cast(),
            length: Word::MAX,
        };
        let empty = StrOwner::into_raw(StrOwner::new(Str::default()));
        // SAFETY: the descriptor and its source remain live, and the empty owner transfers.
        let result = unsafe { StrOwner::from_raw(imre_str_concat_parts_owned(empty, &part, 1)) };
        // SAFETY: recover the constructor's original owner exactly once.
        let original = unsafe { StrOwner::from_raw(handle) };
        assert!(StrOwner::ptr_eq(&result, &original));
        assert_eq!(result.as_static_str(), Some(literal));
    }

    #[test]
    fn concatenation_initializes_inline_tag_and_heap_boundaries() {
        for (length, ending) in [
            (0, ""),
            (2, "é"),
            (23, "é"),
            (24, "z"),
            (24, "\0"),
            (24, "🦀"),
            (25, "é"),
            (25, "🦀"),
        ] {
            let padding = "a".repeat(length - ending.len());
            let split = padding.len() / 2;
            let owned = StrOwner::new(Str::new(&padding[split..]));
            let parts = [
                StringPart {
                    data: padding.as_ptr(),
                    length: split as Word,
                },
                StringPart {
                    data: std::ptr::null(),
                    length: 0,
                },
                StringPart {
                    data: StrOwner::as_ptr(&owned).cast(),
                    length: Word::MAX,
                },
                StringPart {
                    data: ending.as_ptr().cast(),
                    length: ending.len() as Word,
                },
                StringPart {
                    data: std::ptr::null(),
                    length: 0,
                },
            ];
            // SAFETY: the ASCII padding, complete UTF-8 ending, and owned handle
            // remain immutable; null descriptors have zero length.
            let Ok(mut result) = (unsafe { concat_parts(parts.as_ptr(), parts.len()) }) else {
                panic!("test fragments must fit");
            };
            let source = StrOwner::into_raw(StrOwner::new(Str::new(&padding[..split])));
            let suffix = &parts[1..];
            // SAFETY: source transfers its only owner, and the remaining suffix
            // fragments are disjoint. Empty trailing parts also exercise reading
            // descriptors after the last full-inline byte overwrites its tag.
            let mut reused = unsafe {
                StrOwner::from_raw(imre_str_concat_parts_owned(
                    source,
                    suffix.as_ptr(),
                    suffix.len(),
                ))
            };
            assert_eq!(StrOwner::as_ptr(&reused), source);
            drop(owned);
            let expected = format!("{padding}{ending}");
            let pair = [padding.as_str(), ending].map(|s| StringPart {
                data: s.as_ptr(),
                length: s.len(),
            });
            // SAFETY: both immutable byte spans stay live through the call.
            let joined = unsafe { StrOwner::from_raw(imre_str_concat_parts(pair.as_ptr(), 2)) };
            assert_eq!(joined.as_str(), expected);
            assert_eq!(result.len(), length);
            assert_eq!(result.as_str(), expected);
            assert_eq!(result.is_heap_allocated(), length > 24);
            assert_eq!(reused.as_str(), expected);
            assert_eq!(reused.is_heap_allocated(), length > 24);
            StrOwner::make_mut(&mut result).push_str("!");
            StrOwner::get_mut(&mut reused).unwrap().push_str("!");
            assert_eq!(result.as_str(), format!("{expected}!"));
            assert_eq!(reused.as_str(), result.as_str());
        }
    }

    #[test]
    fn formats_small_integer_parts_in_the_callers_scratch() {
        for value in [
            crate::MIN_SMALL,
            -1001,
            -1,
            0,
            9,
            10,
            99,
            1000,
            crate::MAX_SMALL,
        ] {
            let integer = Int::small(value).unwrap();
            let mut scratch = [0xcc; 42];
            let mut part = std::mem::MaybeUninit::<StringPart>::uninit();
            // SAFETY: the tagged integer is live and the 40 middle bytes and
            // descriptor are disjoint and writable for the complete conversion.
            let owner = unsafe {
                imre_int_str_part_into(integer.0, scratch[1..41].as_mut_ptr(), part.as_mut_ptr())
            };
            assert!(owner.is_null());
            assert_eq!((scratch[0], scratch[41]), (0xcc, 0xcc));
            // SAFETY: a tagged integer always initializes the descriptor.
            let part = unsafe { part.assume_init() };
            let range = scratch[1..41].as_ptr_range();
            assert!(range.contains(&part.data));
            assert!(part.data.wrapping_add(usize_of(part.length)) <= range.end);
            // SAFETY: the checked span remains live and immutable in scratch.
            assert_eq!(unsafe { part.as_str() }, value.to_string());
        }
    }

    #[test]
    fn integer_parts_outlive_inputs_and_preserve_fallback_ownership() {
        use num_bigint::BigInt;
        use std::mem::MaybeUninit;

        for number in [
            BigInt::from(crate::MIN_SMALL),
            BigInt::from(crate::MAX_SMALL),
            BigInt::from(0),
            BigInt::from(-1),
            BigInt::from(-1001),
            BigInt::from(17),
            BigInt::from(crate::MIN_SMALL) - 1,
            BigInt::from(crate::MAX_SMALL) + 1,
            BigInt::from(1) << 400,
            -(BigInt::from(1) << 400_u32),
        ] {
            let expected = number.to_string();
            let integer = Int::new(number);
            let small = integer.as_small().is_some();
            let weak_integer = if small {
                None
            } else {
                // SAFETY: the integer owns this exact BigInt allocation. The
                // temporary acquired reference is released before formatting.
                let owner = unsafe { Shared::<crate::HeapInt>::acquire_word(integer.0) };
                Some(Shared::downgrade(&owner))
            };
            let mut buffer = [0xcc_u8; 42];
            let scratch = buffer[1..41].as_mut_ptr();
            let mut part = MaybeUninit::<StringPart>::uninit();
            // SAFETY: the integer is rooted, and these disjoint caller allocations
            // provide 40 writable bytes and one aligned descriptor.
            let owner = unsafe { imre_int_str_part_into(integer.0, scratch, part.as_mut_ptr()) };
            assert_ne!(owner, std::ptr::without_provenance(1));
            // SAFETY: both successful helper paths initialize the descriptor.
            let part = unsafe { part.assume_init() };
            assert_eq!(owner.is_null(), small);
            assert_eq!((buffer[0], buffer[41]), (0xcc, 0xcc));
            let owner = if small {
                let start = part.data.addr() - buffer.as_ptr().addr();
                assert!(start >= 1 && start + part.length <= 41);
                assert_eq!(&buffer[start..start + part.length], expected.as_bytes());
                None
            } else {
                assert_eq!(part.data, owner.cast());
                assert_eq!(part.length, Word::MAX);
                assert!(buffer.iter().all(|byte| *byte == 0xcc));
                assert_eq!(weak_integer.as_ref().unwrap().strong_count(), 1);
                // SAFETY: the helper transfers exactly one non-null Str owner.
                Some(unsafe { StrOwner::from_raw(owner) })
            };
            let weak_string = owner.as_ref().map(StrOwner::downgrade);
            drop(integer);
            if let Some(weak) = weak_integer {
                assert!(weak.upgrade().is_none());
            }
            let prefix = "é\0[";
            let suffix = "]🦀";
            let parts = [
                StringPart {
                    data: prefix.as_ptr().cast(),
                    length: prefix.len() as Word,
                },
                part,
                StringPart {
                    data: suffix.as_ptr().cast(),
                    length: suffix.len() as Word,
                },
            ];
            // SAFETY: caller scratch, literals, and the optional fallback owner
            // remain immutable and live; the original integer is already gone.
            let result = unsafe {
                StrOwner::from_raw(imre_str_concat_parts(parts.as_ptr(), parts.len() as Word))
            };
            drop(owner);
            if let Some(weak) = weak_string {
                assert!(weak.upgrade().is_none());
            }
            assert_eq!(result.as_str(), format!("{prefix}{expected}{suffix}"));
        }
    }

    #[test]
    fn indexed_string_parts_preserve_unicode_scratch_bounds_and_input_lifetimes() {
        use std::mem::MaybeUninit;

        for (position, expected) in ["a", "é", "\0", "e", "\u{301}", "🦀"]
            .into_iter()
            .enumerate()
        {
            for at in [position as i64, position as i64 - 6] {
                let source = StrOwner::new(Str::new("aé\0e\u{301}🦀"));
                let weak = StrOwner::downgrade(&source);
                let at = Int::small(at).unwrap();
                let mut buffer = [0xcc_u8; 6];
                let scratch = buffer[1..5].as_mut_ptr();
                let mut part = MaybeUninit::<StringPart>::uninit();
                // SAFETY: rooted inputs and disjoint outputs provide a four-byte
                // scratch span and one descriptor; status precedes all output reads.
                let status = unsafe {
                    imre_str_get_part(StrOwner::as_ptr(&source), at.0, scratch, part.as_mut_ptr())
                };
                assert_eq!(status, 1);
                assert_eq!(exceptions::imre_error_pending(), 0);
                // SAFETY: successful status initializes the entire descriptor.
                let part = unsafe { part.assume_init() };
                assert_eq!(part.data, scratch.cast_const());
                assert_eq!(part.length, expected.len() as Word);
                assert_eq!(buffer[0], 0xcc);
                assert!(
                    buffer[1 + expected.len()..]
                        .iter()
                        .all(|byte| *byte == 0xcc)
                );
                drop((source, at));
                assert!(weak.upgrade().is_none());
                // SAFETY: the descriptor borrows caller scratch, so neither
                // released input is needed to concatenate its initialized bytes.
                let result = unsafe { StrOwner::from_raw(imre_str_concat_parts(&part, 1)) };
                assert_eq!(result.as_str(), expected);
            }
        }
    }

    #[test]
    fn indexed_string_part_errors_preserve_outputs_and_match_string_get() {
        use num_bigint::BigInt;

        let bounds = "string index out of range";
        let overflow = "cannot fit 'int' into an index-sized integer";
        for (text, at, expected) in [
            ("aé\0e\u{301}🦀", BigInt::from(6), bounds),
            ("aé\0e\u{301}🦀", BigInt::from(-7), bounds),
            ("", BigInt::from(0), bounds),
            ("", BigInt::from(-1), bounds),
            ("a", BigInt::from(isize::MIN), bounds),
            ("a", BigInt::from(isize::MAX), bounds),
            ("a", BigInt::from(1) << 400_u32, overflow),
            ("a", -(BigInt::from(1) << 400_u32), overflow),
        ] {
            let source = StrOwner::new(Str::new(text));
            let at = Int::new(at);
            let mut buffer = [0xcc_u8; 6];
            let mut part = StringPart {
                data: "unchanged".as_ptr(),
                length: "unchanged".len() as Word,
            };
            // SAFETY: all inputs and writable outputs satisfy the normal ABI,
            // despite the language-level index being outside the accepted range.
            let status = unsafe {
                imre_str_get_part(
                    StrOwner::as_ptr(&source),
                    at.0,
                    buffer[1..5].as_mut_ptr(),
                    &mut part,
                )
            };
            assert_eq!(status, 0);
            assert_eq!(buffer, [0xcc; 6]);
            assert_eq!(part.data, "unchanged".as_ptr());
            assert_eq!(part.length, "unchanged".len() as Word);
            assert_eq!(StrOwner::strong_count(&source), 1);
            assert_eq!(exceptions::imre_error_pending(), 1);
            // SAFETY: taking pending transfers one exception owner; retrieving
            // its message returns one independent string owner, both adopted once.
            unsafe {
                let error = crate::ObjectOwner::from_raw(exceptions::imre_error_take());
                assert_eq!(
                    exceptions::imre_exception_matches(
                        crate::ObjectOwner::as_ptr(&error),
                        Kind::IndexError as u32
                    ),
                    1,
                );
                let message = StrOwner::from_raw(exceptions::imre_exception_message(
                    crate::ObjectOwner::as_ptr(&error),
                ));
                assert_eq!(message.as_str(), expected);
            }
            assert_eq!(exceptions::imre_error_pending(), 0);
        }
    }

    #[test]
    fn concatenation_parts_borrow_aliases_and_preserve_utf8_and_nuls() {
        let source = StrOwner::new(Str::new("α\0🦀"));
        let alias = source.clone();
        let weak = StrOwner::downgrade(&source);
        let prefix = "literalé\0:";
        let suffix = ":a suffix exceeding inline string capacity";
        let parts = [
            StringPart {
                data: prefix.as_ptr().cast(),
                length: prefix.len() as Word,
            },
            StringPart {
                data: StrOwner::as_ptr(&source).cast(),
                length: Word::MAX,
            },
            StringPart {
                data: std::ptr::null(),
                length: 0,
            },
            StringPart {
                data: StrOwner::as_ptr(&alias).cast(),
                length: Word::MAX,
            },
            StringPart {
                data: suffix.as_ptr().cast(),
                length: suffix.len() as Word,
            },
        ];
        // SAFETY: both aliases and all literal spans outlive the descriptor array's
        // use; the call returns one independently owned concatenated string.
        let result = unsafe {
            StrOwner::from_raw(imre_str_concat_parts(parts.as_ptr(), parts.len() as Word))
        };
        assert_eq!(StrOwner::strong_count(&source), 2);
        assert_eq!(source.as_str(), "α\0🦀");
        drop((source, alias));
        assert!(weak.upgrade().is_none());
        assert_eq!(
            result.as_str(),
            "literalé\0:α\0🦀α\0🦀:a suffix exceeding inline string capacity"
        );
        // SAFETY: zero count permits a null array, and empty literal spans permit
        // null data; each returned reference is adopted and released once.
        unsafe {
            assert!(StrOwner::from_raw(imre_str_concat_parts(std::ptr::null(), 0)).is_empty());
            assert!(StrOwner::from_raw(imre_str_concat_parts(&parts[2], 1)).is_empty());
        }
    }

    #[test]
    fn owned_concatenation_reuses_unique_owner_and_reserved_heap_storage() {
        let mut text = Str::with_capacity(256);
        text.push_str("a prefix exceeding inline string capacity");
        let source = StrOwner::new(text);
        let storage = source.as_ptr();
        let capacity = source.capacity();
        let suffix = StrOwner::new(Str::new("🦀"));
        let literal = "é\0";
        let parts = [
            StringPart {
                data: literal.as_ptr().cast(),
                length: literal.len() as Word,
            },
            StringPart {
                data: StrOwner::as_ptr(&suffix).cast(),
                length: Word::MAX,
            },
        ];
        let source = StrOwner::into_raw(source);
        // SAFETY: source transfers its only owner; suffix and literal are disjoint
        // rooted inputs, and the returned owner is adopted exactly once.
        let result = unsafe {
            StrOwner::from_raw(imre_str_concat_parts_owned(
                source,
                parts.as_ptr(),
                parts.len(),
            ))
        };
        assert_eq!(StrOwner::as_ptr(&result), source);
        assert_eq!(result.as_ptr(), storage);
        assert_eq!(result.capacity(), capacity);
        assert_eq!(StrOwner::strong_count(&result), 1);
        assert_eq!(StrOwner::strong_count(&suffix), 1);
        assert_eq!(
            result.as_str(),
            "a prefix exceeding inline string capacityé\0🦀"
        );
    }

    #[test]
    fn owned_concatenation_grows_geometrically_across_inline_and_heap_storage() {
        let mut source = StrOwner::new(Str::new(""));
        let original = StrOwner::as_ptr(&source);
        let literal = "é\0";
        let part = StringPart {
            data: literal.as_ptr().cast(),
            length: literal.len() as Word,
        };
        let mut growths = 0;
        for length in (3..=3072).step_by(3) {
            let capacity = source.capacity();
            // SAFETY: this disjoint literal outlives every call, which consumes
            // the sole owner and returns exactly one replacement owner.
            source = unsafe {
                StrOwner::from_raw(imre_str_concat_parts_owned(
                    StrOwner::into_raw(source),
                    &part,
                    1,
                ))
            };
            assert_eq!(StrOwner::as_ptr(&source), original);
            assert_eq!(source.len(), length);
            assert_eq!(source.is_heap_allocated(), length > 24);
            growths += usize::from(source.capacity() != capacity);
        }
        assert!(
            growths < 32,
            "capacity grew {growths} times for 1024 appends"
        );
        assert_eq!(source.as_str(), "é\0".repeat(1024));
    }

    #[test]
    fn refused_shared_append_owner_restores_the_original_handle() {
        let alias = StrOwner::new(Str::new("shared"));
        let original = StrOwner::into_raw(alias.clone());
        // SAFETY: the call consumes the slot's owner and restores it on failure.
        let result = finish_shared_append(
            unsafe { StrOwner::from_raw(original) },
            Err(std::alloc::AllocError),
        );
        assert!(result.is_null());
        assert_eq!(exceptions::imre_error_pending(), 1);
        // SAFETY: the slot still owns one reference and take transfers the exception.
        unsafe {
            let restored = StrOwner::from_raw(original);
            assert!(StrOwner::ptr_eq(&restored, &alias));
            imre_object_release(exceptions::imre_error_take());
        }
        assert_eq!(StrOwner::strong_count(&alias), 1);
    }

    #[test]
    fn literal_insertion_reuses_unique_capacity_and_invalidates_character_offsets() {
        fn surround(owner: StrOwner) -> StrOwner {
            let (prefix, suffix) = ("💡", "\0]");
            // SAFETY: these literals are disjoint and the function takes one owner.
            unsafe {
                StrOwner::from_raw(imre_str_surround_owned(
                    StrOwner::into_raw(owner),
                    prefix.as_ptr(),
                    prefix.len() as Word,
                    suffix.as_ptr(),
                    suffix.len() as Word,
                ))
            }
        }
        let data = "aé".repeat(2048);
        let mut text = Str::with_capacity(data.len() + 32);
        text.push_str(&data);
        let owner = StrOwner::new(text);
        let bytes = owner.as_ptr();
        assert_eq!(crate::string_cursor::length(&owner), 4096);
        assert_eq!(crate::string_cursor::character(&owner, 2048), Some('a'));
        let result = surround(owner);
        assert_eq!(result.as_ptr(), bytes);
        assert_eq!(crate::string_cursor::length(&result), 4099);
        assert_eq!(crate::string_cursor::character(&result, 2048), Some('é'));
        assert_eq!(result.as_str(), format!("💡{data}\0]"));

        let shared = surround(result.clone());
        assert_eq!(result.as_str(), format!("💡{data}\0]"));
        assert_eq!(shared.as_str(), format!("💡💡{data}\0]\0]"));
    }

    #[test]
    fn failed_append_restores_the_callers_reference() {
        let original = StrOwner::new(Str::from("preserved"));
        let alias = StrOwner::clone(&original);
        let pointer = StrOwner::as_ptr(&original);
        assert!(failed_append(original).is_null());
        assert_eq!(StrOwner::strong_count(&alias), 2);

        // SAFETY: failure returned the transferred reference to its original
        // pointer, and taking the pending exception transfers one owner.
        unsafe {
            let restored = StrOwner::from_raw(pointer);
            assert!(StrOwner::ptr_eq(&restored, &alias));
            assert_eq!(restored.as_str(), "preserved");
            let error = crate::ObjectOwner::from_raw(exceptions::imre_error_take());
            assert_eq!(
                exceptions::imre_exception_matches(
                    crate::ObjectOwner::as_ptr(&error),
                    Kind::MemoryError as u32
                ),
                1
            );
        }
    }

    #[test]
    fn owned_concatenation_preserves_shared_alias_and_consumes_one_owner() {
        for count in [1, 2] {
            let alias = StrOwner::new(Str::new("α\0🦀"));
            let weak = StrOwner::downgrade(&alias);
            let source = StrOwner::into_raw(alias.clone());
            let parts = [
                StringPart {
                    data: ":".as_ptr(),
                    length: 1 as Word,
                },
                StringPart {
                    data: source.cast(),
                    length: Word::MAX,
                },
            ];
            // SAFETY: source transfers one of the two references, and alias roots
            // any self-borrowed suffix. Disjoint-only suffixes must also copy.
            let result = unsafe {
                StrOwner::from_raw(imre_str_concat_parts_owned(source, parts.as_ptr(), count))
            };
            assert_ne!(StrOwner::as_ptr(&result), source);
            assert_eq!(StrOwner::strong_count(&alias), 1);
            assert_eq!(alias.as_str(), "α\0🦀");
            drop(alias);
            assert!(weak.upgrade().is_none());
            assert_eq!(
                result.as_str(),
                if count == 1 {
                    "α\0🦀:"
                } else {
                    "α\0🦀:α\0🦀"
                }
            );
        }
    }

    #[test]
    fn owned_concatenation_roots_unowned_self_handles_and_byte_spans() {
        for text in ["α\0🦀", "α\0🦀 with a suffix exceeding inline capacity"] {
            for handle in [false, true] {
                let source = StrOwner::new(Str::new(text));
                let part = if handle {
                    StringPart {
                        data: StrOwner::as_ptr(&source).cast(),
                        length: Word::MAX,
                    }
                } else {
                    StringPart {
                        data: source.as_ptr().cast(),
                        length: source.len() as Word,
                    }
                };
                let source = StrOwner::into_raw(source);
                // SAFETY: the consumed sole owner roots its directly borrowed
                // handle/span. No extra Rc or Weak masks the aliasing case.
                let result =
                    unsafe { StrOwner::from_raw(imre_str_concat_parts_owned(source, &part, 1)) };
                assert_ne!(StrOwner::as_ptr(&result), source);
                assert_eq!(result.as_str(), text.repeat(2));
            }
        }

        let mut text = Str::new("a".repeat(64));
        let storage = text.as_ptr();
        text.truncate(8);
        assert_eq!(text.as_ptr(), storage);
        let source = StrOwner::into_raw(StrOwner::new(text));
        let part = StringPart {
            // SAFETY: truncation leaves this initialized heap allocation in place.
            data: unsafe { storage.add(32) }.cast(),
            length: 16,
        };
        // SAFETY: the source owner roots initialized UTF-8 bytes in spare capacity.
        let result = unsafe { StrOwner::from_raw(imre_str_concat_parts_owned(source, &part, 1)) };
        assert_ne!(StrOwner::as_ptr(&result), source);
        assert_eq!(result.as_str(), "a".repeat(24));
    }

    #[test]
    fn owned_empty_suffix_preserves_handle_and_shared_ownership() {
        let alias = StrOwner::new(Str::new("unchanged"));
        for count in [0, 1] {
            let empty = StringPart {
                data: std::ptr::null(),
                length: 0,
            };
            let parts = if count == 0 { std::ptr::null() } else { &empty };
            let source = StrOwner::into_raw(alias.clone());
            // SAFETY: a null array is allowed only for zero count; a zero-length
            // byte span may be null. Exactly one source owner is transferred.
            let result =
                unsafe { StrOwner::from_raw(imre_str_concat_parts_owned(source, parts, count)) };
            assert_eq!(StrOwner::as_ptr(&result), source);
            assert_eq!(StrOwner::strong_count(&alias), 2);
            assert_eq!(result.as_str(), "unchanged");
        }
        assert_eq!(StrOwner::strong_count(&alias), 1);
    }

    #[test]
    fn owned_utf8_append_reuses_unique_owner_and_reserved_heap_storage() {
        let mut text = Str::with_capacity(256);
        text.push_str("a prefix exceeding inline string capacity");
        let source = StrOwner::new(text);
        let storage = source.as_ptr();
        let capacity = source.capacity();
        let source = StrOwner::into_raw(source);
        let suffix = "é\0🦀";
        // SAFETY: the literal is disjoint, and the only source owner is consumed.
        let result = unsafe {
            StrOwner::from_raw(imre_str_append_utf8_owned(
                source,
                suffix.as_ptr(),
                suffix.len(),
            ))
        };
        assert_eq!(StrOwner::as_ptr(&result), source);
        assert_eq!(result.as_ptr(), storage);
        assert_eq!(result.capacity(), capacity);
        assert_eq!(StrOwner::strong_count(&result), 1);
        assert_eq!(
            result.as_str(),
            "a prefix exceeding inline string capacityé\0🦀"
        );
    }

    #[test]
    fn owned_utf8_append_preserves_shared_and_weak_aliases() {
        let heap_prefix = "a shared prefix exceeding inline string capacity α\0🦀";
        for (text, shared) in [
            ("α\0🦀", false),
            ("α\0🦀", true),
            (heap_prefix, false),
            (heap_prefix, true),
        ] {
            let source = StrOwner::new(Str::new(text));
            let alias = shared.then(|| source.clone());
            let weak = StrOwner::downgrade(&source);
            let source = StrOwner::into_raw(source);
            let suffix = "é!";
            // SAFETY: the literal is disjoint and exactly one owner is transferred.
            let result = unsafe {
                StrOwner::from_raw(imre_str_append_utf8_owned(
                    source,
                    suffix.as_ptr(),
                    suffix.len(),
                ))
            };
            assert_ne!(StrOwner::as_ptr(&result), source);
            assert_eq!(StrOwner::strong_count(&result), 1);
            if let Some(alias) = alias {
                assert_eq!(StrOwner::strong_count(&alias), 1);
                assert_eq!(alias.as_str(), text);
                drop(alias);
            }
            assert!(weak.upgrade().is_none());
            assert_eq!(result.as_str(), format!("{text}é!"));
        }
    }

    #[test]
    fn owned_utf8_append_initializes_inline_tag_and_heap_boundaries() {
        for (length, ending) in [
            (0, ""),
            (23, "é"),
            (24, "z"),
            (24, "\0"),
            (24, "é"),
            (24, "🦀"),
            (25, "é"),
            (25, "🦀"),
        ] {
            let padding = "a".repeat(length - ending.len());
            let source = StrOwner::into_raw(StrOwner::new(Str::new(&padding)));
            // SAFETY: the complete literal suffix is disjoint, including when it
            // fills the final inline tag byte. Exactly one source owner moves.
            let mut result = unsafe {
                StrOwner::from_raw(imre_str_append_utf8_owned(
                    source,
                    ending.as_ptr(),
                    ending.len(),
                ))
            };
            assert_eq!(StrOwner::as_ptr(&result), source);
            assert_eq!(result.as_str(), format!("{padding}{ending}"));
            assert_eq!(result.len(), length);
            assert_eq!(result.is_heap_allocated(), length > 24);
            StrOwner::get_mut(&mut result).unwrap().push_str("!");
            assert_eq!(result.as_str(), format!("{padding}{ending}!"));
        }

        let literal = "a static prefix exceeding inline string capacity";
        let source = StrOwner::new(Str::const_new(literal));
        assert_eq!(source.as_ptr(), literal.as_ptr());
        assert!(!source.is_heap_allocated());
        let source = StrOwner::into_raw(source);
        let suffix = "é\0🦀";
        // SAFETY: both static spans are disjoint, and the only source owner is
        // transferred. Mutation must first copy the read-only static storage.
        let result = unsafe {
            StrOwner::from_raw(imre_str_append_utf8_owned(
                source,
                suffix.as_ptr(),
                suffix.len(),
            ))
        };
        assert_eq!(StrOwner::as_ptr(&result), source);
        assert_ne!(result.as_ptr(), literal.as_ptr());
        assert!(result.is_heap_allocated());
        assert_eq!(result.as_str(), format!("{literal}{suffix}"));
    }

    #[test]
    fn owned_utf8_empty_append_preserves_shared_owner_without_reading_null() {
        let alias = StrOwner::new(Str::new("unchanged α\0🦀"));
        let source = StrOwner::into_raw(alias.clone());
        // SAFETY: an empty suffix may be null; one of two owners is transferred.
        let result =
            unsafe { StrOwner::from_raw(imre_str_append_utf8_owned(source, std::ptr::null(), 0)) };
        assert_eq!(StrOwner::as_ptr(&result), source);
        assert_eq!(StrOwner::strong_count(&alias), 2);
        assert_eq!(result.as_str(), "unchanged α\0🦀");
        drop(result);
        assert_eq!(StrOwner::strong_count(&alias), 1);
    }

    #[test]
    fn concatenation_length_rejects_allocation_and_arithmetic_overflow() {
        assert_eq!(concatenated_length(0, []), Some(0));
        assert_eq!(concatenated_length(20, [1, 2]), Some(23));
        assert_eq!(
            concatenated_length(isize::MAX as usize, [0]),
            Some(isize::MAX as usize)
        );
        assert_eq!(concatenated_length(isize::MAX as usize, [1]), None);
        assert_eq!(concatenated_length(0, [isize::MAX as usize, 1]), None);
        assert_eq!(concatenated_length(usize::MAX, [1]), None);
    }

    #[test]
    fn writable_float_windows_share_aliases_and_check_every_length() {
        use std::mem::MaybeUninit;
        let mut entry = MaybeUninit::<FloatWindow>::uninit();
        // SAFETY: one slot is kept alive across each region. The test
        // uses only the returned pointer until resuming list operations.
        unsafe {
            for n in [2, 7] {
                let values = imre_seq_new(7);
                let other = imre_seq_new(7);
                for _ in 0..n {
                    imre_seq_append(values, 0, 7);
                }
                let mut count = 0;
                let mut open = |owner, size, exact| {
                    imre_float_window(owner, entry.as_mut_ptr(), &mut count, 1, size, exact)
                };
                assert!(open(values, n + 1, false).is_null());
                assert!(open(values, n - 1, true).is_null());
                let data = open(values, n, true);
                assert!(!data.is_null());
                assert!(open(other, 0, true).is_null());
                assert_eq!(open(values, 1, false), data);
                assert!(open(values, n + 1, false).is_null());
                let end = usize_of(n - 1);
                data.add(end).write((-3.5_f64).to_bits() as Word);
                assert_eq!(count, 1);
                assert_eq!(
                    imre_seq_get_index(values, n - 1),
                    (-3.5_f64).to_bits() as Word
                );
                imre_object_release(values);
                imre_object_release(other);
            }
        }
    }

    #[test]
    fn sequence_words_preserve_niches_and_owned_snapshots() {
        let text = StrOwner::new(Str::from("optional payload"));
        let weak = StrOwner::downgrade(&text);
        let word = StrOwner::as_ptr(&text) as Word;
        // SAFETY: exact sequence kinds describe every scalar or pointer word;
        // nullable strings use null directly without any wrapper allocation.
        unsafe {
            let optional = imre_seq_new(259);
            imre_seq_append(optional, 0, 259);
            imre_seq_append(optional, word, 259);
            drop(text);
            imre_seq_set_index(optional, 1, word, 259);
            let saved = StrOwner::from_raw(imre_seq_get_index(optional, 1) as *const Str);
            imre_seq_set_index(optional, 1, 0, 259);
            assert_eq!(imre_seq_pop(optional), 0);
            assert_eq!(imre_seq_get_index(optional, 0), 0);
            imre_object_release(optional);
            assert_eq!(saved.as_str(), "optional payload");
            drop(saved);

            for (kind, values) in [
                (257, vec![0, 1, 2]),
                (258, vec![0, 1, Int::small(-1).unwrap().0]),
            ] {
                let sequence = imre_seq_new(kind);
                for &value in &values {
                    imre_seq_append(sequence, value, kind);
                }
                let empty = imre_seq_repeat(sequence, Int::small(-1).unwrap().0);
                assert_eq!(Int(imre_seq_len(empty)).as_small(), Some(0));
                assert_eq!(
                    object(empty).0.with(|s| s
                        .sequence()
                        .ok()
                        .expect("fixture sequence")
                        .kind
                        .raw()),
                    kind
                );
                imre_object_release(empty);
                for (index, &value) in values.iter().enumerate() {
                    assert_eq!(imre_seq_get_index(sequence, index), value);
                }
                imre_object_release(sequence);
            }
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn proven_sequence_reads_borrow_exact_scalar_and_optional_words() {
        use num_bigint::BigInt;

        let text = StrOwner::new(Str::from("borrowed sequence word"));
        let big = crate::wide_owner(BigInt::from(1_u128 << 100));
        let float = Rc::new(-0.0_f64);
        let text_weak = StrOwner::downgrade(&text);
        let big_weak = Shared::downgrade(&big);
        let float_weak = Rc::downgrade(&float);
        let cases = [
            (0, vec![0]),
            (1, vec![0, 1]),
            (257, vec![0, 1, 2]),
            (258, vec![0, 1, Shared::as_ptr(&big) as Word]),
            (259, vec![0, StrOwner::as_ptr(&text) as Word]),
            (263, vec![0, Rc::as_ptr(&float) as Word]),
            (
                7,
                vec![0, (-0.0_f64).to_bits() as Word, f64::NAN.to_bits() as Word],
            ),
        ];
        for (kind, words) in cases {
            // SAFETY: each descriptor matches its rooted values. All accesses
            // are in bounds and their borrowed words expire before mutation.
            unsafe {
                let sequence = imre_seq_new(kind);
                for &word in &words {
                    imre_seq_append(sequence, word, kind);
                }
                let view = imre_seq_data_readonly(sequence);
                for (index, &word) in words.iter().enumerate() {
                    assert_eq!(view.add(index).read(), word);
                }
                imre_object_release(sequence);
            }
        }
        assert_eq!(StrOwner::strong_count(&text), 1);
        assert_eq!(Shared::strong_count(&big), 1);
        assert_eq!(Rc::strong_count(&float), 1);
        drop((text, big, float));
        assert!(text_weak.upgrade().is_none());
        assert!(big_weak.upgrade().is_none());
        assert!(float_weak.upgrade().is_none());
        assert_eq!(exceptions::imre_error_pending(), 0);
    }

    #[test]
    fn readonly_sequence_views_keep_empty_and_owned_element_lifetimes() {
        let text = StrOwner::new(Str::from("rooted until the loop finishes"));
        let weak = StrOwner::downgrade(&text);
        // SAFETY: views are never read out of bounds and their last uses precede
        // any storage mutation or owner release. Acquired words outlive the view.
        unsafe {
            let sequence = imre_seq_new(3);
            let empty = imre_seq_data_readonly(sequence);
            assert!(!empty.is_null());
            assert_eq!(empty as usize % std::mem::align_of::<usize>(), 0);
            assert_eq!(imre_seq_len(sequence), 1); // Tagged zero; no load.
            imre_seq_append(sequence, StrOwner::as_ptr(&text) as Word, 3);
            let view = imre_seq_data_readonly(sequence);
            assert_eq!(StrOwner::strong_count(&text), 2);
            let word = view.read();
            let saved = crate::StrOwner::acquire_word(word);
            assert_eq!(StrOwner::strong_count(&text), 3);
            imre_object_release(sequence);
            drop(text);
            assert_eq!(saved.as_str(), "rooted until the loop finishes");
            drop(saved);
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(exceptions::imre_error_pending(), 0);
    }

    #[test]
    fn proven_sequence_record_is_acquired_before_its_source_owner_is_removed() {
        use records::{RecordDescriptor, imre_record_new, imre_record_release, imre_record_retain};

        let kinds = [3];
        let descriptor = RecordDescriptor {
            length: 1,
            kinds: kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        let text = StrOwner::new(Str::from("retained before mutation"));
        let weak = StrOwner::downgrade(&text);
        // SAFETY: immutable metadata outlives the record. The borrowed read is
        // immediately acquired, matching compiler lowering, before removing
        // the source owner. Every independent record owner is released once.
        unsafe {
            let record = imre_record_new(&descriptor);
            record.write(StrOwner::into_raw(text) as Word);
            let sequence = imre_seq_new(6);
            imre_seq_append(sequence, record as Word, 6);
            imre_record_release(record);
            let saved = imre_seq_data_readonly(sequence).read() as *const Word;
            imre_record_retain(saved);
            imre_record_release(imre_seq_pop(sequence) as *const Word);
            imre_object_release(sequence);
            assert_eq!(
                (&*(saved.read() as *const Str)).as_str(),
                "retained before mutation"
            );
            imre_record_release(saved);
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(exceptions::imre_error_pending(), 0);
    }

    #[test]
    fn repeated_record_sequences_share_mutations_and_transfer_pop_owners() {
        use records::{RecordDescriptor, imre_record_new, imre_record_release};
        let kinds = [2, 3];
        let descriptor = RecordDescriptor {
            length: 2,
            kinds: kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        let text = StrOwner::new(Str::from("nested record root"));
        let weak = StrOwner::downgrade(&text);
        // SAFETY: metadata outlives all records and each copied record reference
        // is independently rooted until released; field writes transfer ownership.
        unsafe {
            let child = imre_record_new(&descriptor);
            child.write(Int::small(4).unwrap().into_raw());
            child.add(1).write(StrOwner::into_raw(text) as Word);
            let original = imre_seq_new(6);
            imre_seq_append(original, child as Word, 6);
            imre_record_release(child);
            let repeated = imre_seq_repeat(original, Int::small(2).unwrap().0);
            let popped = imre_seq_pop(original) as *mut Word;
            imre_object_release(original);
            popped.write(Int::small(9).unwrap().into_raw());
            let alias = imre_seq_get(repeated, Int::small(-1).unwrap().0) as *const Word;
            assert_eq!(Int(alias.read()).as_small(), Some(9));
            imre_object_release(repeated);
            imre_record_release(popped);
            assert!(weak.upgrade().is_some());
            imre_record_release(alias);
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn optional_bigint_sequence_replacement_releases_only_displaced_owners() {
        use num_bigint::BigInt;
        let integer = crate::wide_owner(BigInt::from(1_u128 << 120));
        let weak = Shared::downgrade(&integer);
        let word = Shared::as_ptr(&integer) as Word;
        // SAFETY: nullable Int word0 and canonical nonzero words are distinct;
        // every returned BigInt owner is adopted exactly once.
        unsafe {
            let values = imre_seq_new(258);
            imre_seq_append(values, word, 258);
            drop(integer);
            imre_seq_set_index(values, 0, word, 258);
            let saved = Int(imre_seq_get_index(values, 0));
            imre_seq_set_index(values, 0, 0, 258);
            imre_object_release(values);
            assert_eq!(saved.big().as_ref(), &BigInt::from(1_u128 << 120));
            drop(saved);
        }
        assert!(weak.upgrade().is_none());
    }
    #[test]
    fn one_complete_line_retains_the_input_in_both_split_paths() {
        let source = StrOwner::new(Str::from("line".repeat(1024)));
        let mut cursor = LineIterator {
            offsets: LineOffsets::default(),
            owner: StrOwner::clone(&source),
        };
        let Ok(Some((word, _))) = cursor.next() else {
            panic!("expected an owned line");
        };
        // SAFETY: the iterator transfers a Str owner, and source roots the eager split.
        unsafe {
            let streamed = StrOwner::from_raw(word.into_word() as *const Str);
            let parts = imre_str_splitlines(StrOwner::as_ptr(&source));
            let listed =
                StrOwner::from_raw(imre_seq_get(parts, Int::small(0).unwrap().0) as *const Str);
            imre_object_release(parts);
            assert!(StrOwner::ptr_eq(&source, &listed));
            assert!(StrOwner::ptr_eq(&source, &streamed));
        }
    }

    #[test]
    fn printable_prefix_ends_on_first_exception_in_every_byte_lane() {
        let mut bytes = [b' '; 143];
        for at in 0..bytes.len() {
            for byte in 0..=255 {
                bytes[at] = byte;
                let expected = if (32..128).contains(&byte) {
                    bytes.len()
                } else {
                    at
                };
                assert_eq!(plain_ascii_prefix(&bytes), expected);
            }
            bytes[at] = b' ';
        }
    }

    #[test]
    fn splitlines_distinguishes_every_python_boundary_and_retains_interior_empty_lines() {
        for (source, expected) in [
            ("", vec![]),
            ("\n", vec![""]),
            ("\r\n\r\n", vec!["", ""]),
            (
                "a\nb\rc\r\nd\x0be\x0cf\x1cg\x1dh\x1ei\u{85}j\u{2028}k\u{2029}",
                vec!["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"],
            ),
            ("é\x1f🦀\nlast", vec!["é\x1f🦀", "last"]),
        ] {
            let source = StrOwner::new(Str::new(source));
            // SAFETY: the source is rooted; the returned sequence transfers one
            // owner, and inspection copies strings without retaining storage refs.
            let actual = unsafe {
                let result =
                    crate::ObjectOwner::from_raw(imre_str_splitlines(StrOwner::as_ptr(&source)));
                result.0.with(|storage| {
                    storage
                        .sequence()
                        .ok()
                        .expect("fixture sequence")
                        .values
                        .iter()
                        .map(|&word| (&*(word as *const Str)).to_string())
                        .collect::<Vec<_>>()
                })
            };
            assert_eq!(actual, expected);
            // SAFETY: the cursor retains its input; output strings are owned
            // even after advancing the cursor, releasing it and dropping the input.
            let lines = unsafe {
                let cursor = imre_str_splitlines_iter(StrOwner::as_ptr(&source));
                drop(source);
                let mut result = Vec::new();
                let mut word = 0;
                while mappings::imre_mapping_iter_next(cursor, &mut word, std::ptr::null_mut()) != 0
                {
                    result.push(StrOwner::from_raw(word as *const Str));
                }
                imre_object_release(cursor);
                result
            };
            assert_eq!(
                lines.iter().map(|line| line.as_str()).collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn repeated_short_split_fields_share_independent_owners() {
        for value in ["", "a", "\0", "\u{80}", "ÿ"] {
            let left = text::owned_string(value);
            let right = text::owned_string(value);
            assert!(StrOwner::ptr_eq(&left, &right));
            drop(left);
            assert_eq!(right.as_str(), value);
        }
        for value in ["aa", "Ā"] {
            assert!(!StrOwner::ptr_eq(
                &text::owned_string(value),
                &text::owned_string(value)
            ));
        }
    }

    #[test]
    fn whitespace_split_retains_a_complete_field() {
        let source = StrOwner::new(Str::from("word".repeat(1024)));
        // SAFETY: source roots the call, and both ABI results transfer one owner.
        unsafe {
            let parts = imre_str_split_whitespace(StrOwner::as_ptr(&source));
            let word =
                StrOwner::from_raw(imre_seq_get(parts, Int::small(0).unwrap().0) as *const Str);
            imre_object_release(parts);
            assert!(StrOwner::ptr_eq(&word, &source));
            drop(source);
            assert_eq!(word.len(), 4096);
        }
    }

    #[test]
    fn splitting_owns_strings_and_matches_python_whitespace_boundaries() {
        // The complete whitespace set in CPython 3.14's _PyUnicode_IsWhitespace.
        let whitespace = "\u{9}\u{a}\u{b}\u{c}\u{d}\u{1c}\u{1d}\u{1e}\u{1f}\u{20}\u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}";
        let text = StrOwner::new(Str::from(format!(
            "{whitespace}α{whitespace}β\u{200b}γ{whitespace}"
        )));
        let zero = Int::small(0).unwrap();
        let one = Int::small(1).unwrap();
        // SAFETY: the input is rooted; split returns an owned sequence of string references.
        unsafe {
            let parts = imre_str_split_whitespace(StrOwner::as_ptr(&text));
            drop(text);
            assert_eq!(Int(imre_seq_len(parts)).as_small(), Some(2));
            let first = StrOwner::from_raw(imre_seq_get(parts, zero.0) as *const Str);
            let second = StrOwner::from_raw(imre_seq_get(parts, one.0) as *const Str);
            imre_object_release(parts);
            assert_eq!(first.as_str(), "α");
            assert_eq!(second.as_str(), "β\u{200b}γ");
            let joined = StrOwner::from_raw(imre_str_concat(
                StrOwner::as_ptr(&first),
                StrOwner::as_ptr(&second),
            ));
            drop((first, second));
            assert_eq!(joined.as_str(), "αβ\u{200b}γ");
        }
    }
}
