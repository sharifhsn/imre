//! Raw POSIX spellings. Only ASCII slash and dot are special, including in byte paths.
use crate::Word;
use crate::os_unix::ffi::{OsStrExt, OsStringExt};

use crate::StrOwner;
pub(crate) use imre_ast::posixpath::normalize;
use std::ffi::OsString;
use std::ops::Range;

use super::exceptions::{Error, Kind, sequence_allocation_failed};
use super::{Bytes, Str};

enum Spelling<'a> {
    Text(&'a Str),
    Bytes(&'a Bytes),
}

enum OwnedSpelling {
    WholeText(crate::StrOwner),
    WholeBytes(crate::BytesOwner),
    Text(Str),
    Bytes(Bytes),
}

impl OwnedSpelling {
    fn into_raw(self) -> *const () {
        match self {
            Self::Text(text) => StrOwner::into_raw(StrOwner::new(text)).cast(),
            Self::WholeText(text) => StrOwner::into_raw(text).cast(),
            Self::WholeBytes(bytes) => crate::BytesOwner::into_raw(bytes).cast(),
            Self::Bytes(bytes) => crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes)).cast(),
        }
    }
}

impl<'a> Spelling<'a> {
    /// The compiler tags every rooted handle with its exact static representation.
    unsafe fn borrow(value: *const (), bytes: u32) -> Self {
        if bytes == 0 {
            // SAFETY: tag 0 identifies a rooted Str for this borrow's lifetime.
            Self::Text(unsafe { &*value.cast::<Str>() })
        } else {
            // SAFETY: the caller supplies tag 1 only for a rooted Bytes handle.
            Self::Bytes(unsafe { &*value.cast::<Bytes>() })
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(s) => s.as_bytes(),
            Self::Bytes(b) => b,
        }
    }

    /// All split offsets are adjacent to ASCII delimiters or at an endpoint.
    fn slice(&self, range: Range<usize>) -> Option<OwnedSpelling> {
        if range == (0..self.bytes().len()) {
            // SAFETY: both references originate in rooted owners.
            return Some(unsafe {
                match self {
                    Self::Text(t) => OwnedSpelling::WholeText(StrOwner::acquire_word(
                        std::ptr::from_ref(*t) as Word,
                    )),
                    Self::Bytes(b) => OwnedSpelling::WholeBytes(crate::acquire_bytes(
                        std::ptr::from_ref(*b) as Word,
                    )),
                }
            });
        }
        match self {
            Self::Text(s) => Str::try_new(&s[range]).ok().map(OwnedSpelling::Text),
            Self::Bytes(b) => {
                let part = &b[range];
                let mut copy = Vec::new();
                copy.try_reserve_exact(part.len()).ok()?;
                copy.extend_from_slice(part);
                Some(OwnedSpelling::Bytes(copy))
            }
        }
    }
}

/// Mixed filesystem spellings fail after all arguments have been evaluated.
#[unsafe(no_mangle)]
pub extern "C" fn imre_posix_join_error(path_in_tail: u32) -> *const () {
    let message = if path_in_tail == 0 {
        "Can't mix strings and bytes in path components"
    } else {
        "join() argument must be str, bytes, or os.PathLike object, not 'PosixPath'"
    };
    Error::new(Kind::TypeError, message).raise();
    std::ptr::null()
}

/// # Safety
/// The array contains `count` rooted handles of tag 0 (str) or 1 (bytes).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_posix_join(
    paths: *const *const (),
    count: Word,
    kind: u32,
) -> *const () {
    // SAFETY: the compiler passes an initialized array with exactly count entries.
    let paths = unsafe { std::slice::from_raw_parts(paths, crate::usize_of(count)) };
    if let Some(&last) = paths.last() {
        // SAFETY: every argument has already been evaluated and rooted.
        let final_part = unsafe { Spelling::borrow(last, kind) };
        if final_part.bytes().starts_with(b"/") {
            // An absolute final path replaces the whole prefix. Return one owner
            // of that argument without allocating a copy.
            match final_part {
                // SAFETY: the spelling tag proves the rooted Rc payload type.
                Spelling::Text(_) => unsafe {
                    StrOwner::increment_strong_count(last.cast::<Str>())
                },
                // SAFETY: the spelling tag proves the rooted Rc payload type.
                Spelling::Bytes(_) => unsafe { crate::retain_bytes(last.cast::<Bytes>()) },
            }
            return last;
        }
    }
    let mut output = Vec::new();
    for &path in paths {
        // SAFETY: the compiler rooted each argument and proved a homogeneous tag.
        let part = unsafe { Spelling::borrow(path, kind) };
        let bytes = part.bytes();
        if bytes.starts_with(b"/") {
            output.clear();
        }
        let separator = !output.is_empty() && output.last() != Some(&b'/');
        // A slice is bounded by isize::MAX, so one separator still fits usize.
        if output
            .try_reserve(bytes.len() + usize::from(separator))
            .is_err()
        {
            sequence_allocation_failed();
            return std::ptr::null();
        }
        if separator {
            output.push(b'/');
        }
        output.extend_from_slice(bytes);
    }
    if kind == 0 {
        let text = String::from_utf8(output).expect("ASCII separators preserve UTF-8");
        StrOwner::into_raw(StrOwner::new(Str::from(text))).cast()
    } else {
        crate::BytesOwner::into_raw(crate::BytesOwner::new(output)).cast()
    }
}

/// Split a POSIX spelling without discarding a trailing dot or decoding byte paths.
pub(crate) fn split(spelling: &[u8]) -> (&[u8], &[u8]) {
    let cut = spelling
        .iter()
        .rposition(|&b| b == b'/')
        .map_or(0, |i| i + 1);
    // A directory made entirely of slashes retains them all.
    let end = spelling[..cut]
        .iter()
        .rposition(|&b| b != b'/')
        .map_or(cut, |i| i + 1);
    (&spelling[..end], &spelling[cut..])
}

/// # Safety
/// Root an exact str or bytes handle of the indicated tag. The result owns its spelling.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_posix_component(path: *const (), bytes: u32, head: u32) -> *const () {
    // SAFETY: the caller roots the argument with its exact string or bytes tag.
    let path = unsafe { Spelling::borrow(path, bytes) };
    let spelling = path.bytes();
    let (directory, basename) = split(spelling);
    let range = if head == 0 {
        spelling.len() - basename.len()..spelling.len()
    } else {
        0..directory.len()
    };
    match path.slice(range) {
        Some(result) => result.into_raw(),
        None => {
            sequence_allocation_failed();
            std::ptr::null()
        }
    }
}

/// Byte offset of the last extension, ignoring leading dots in the final component.
pub(crate) fn extension_start(spelling: &[u8]) -> usize {
    let last = spelling.rsplit(|&b| b == b'/').next().unwrap();
    last.iter()
        .rposition(|&b| b == b'.')
        .filter(|&dot| last[..dot].iter().any(|&b| b != b'.'))
        .map_or(spelling.len(), |dot| spelling.len() - last.len() + dot)
}

/// # Safety
/// Root a live str or bytes path of the indicated tag.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_posix_is_kind(path: *const (), bytes: u32, directory: u32) -> u32 {
    // SAFETY: the caller roots the spelling throughout the metadata query.
    let path = unsafe { Spelling::borrow(path, bytes) };
    // Follow symlinks and return false on any stat failure, including embedded NUL.
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(path.bytes()));
    u32::from(if directory != 0 {
        path.is_dir()
    } else {
        path.is_file()
    })
}

/// # Safety
/// Root a str or bytes handle and a fresh zeroed two-field tuple of the corresponding type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_posix_split(
    path: *const (),
    bytes: u32,
    extension: u32,
    out: *mut *const (),
) {
    // SAFETY: the caller roots the argument with its exact string or bytes tag.
    let path = unsafe { Spelling::borrow(path, bytes) };
    let spelling = path.bytes();
    let (end, start) = if extension != 0 {
        let cut = extension_start(spelling);
        (cut, cut)
    } else {
        let (head, tail) = split(spelling);
        (head.len(), spelling.len() - tail.len())
    };
    // Keep both slices owned here until the complete tuple can be published.
    let parts = path.slice(0..end).and_then(|head| {
        let tail = path.slice(start..spelling.len())?;
        Some((head, tail))
    });
    if let Some((head, tail)) = parts {
        // SAFETY: the fresh tuple has two pointer-width slots and takes both owners.
        unsafe {
            out.write(head.into_raw());
            out.add(1).write(tail.into_raw());
        }
    } else {
        sequence_allocation_failed();
    }
}

fn parts(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.split(|&b| b == b'/')
        .filter(|p| !p.is_empty() && *p != b".")
}

/// Shorten a normalized component prefix. Dot-dot is an ordinary component
/// in commonpath: callers choose whether to resolve it with normpath first.
fn intersect(prefix: &mut Vec<u8>, path: &[u8], absolute: bool) {
    let root = usize::from(absolute);
    let mut len = root;
    let mut right = parts(path);
    for left in parts(prefix) {
        if right.next() != Some(left) {
            break;
        }
        len += usize::from(len > root) + left.len();
    }
    prefix.truncate(len);
}

/// Compare exact OS spellings. All type mixing is detected before an
/// absolute/relative conflict, matching the order of CPython's split and check.
///
/// # Safety
/// Root the typed list (or null for None). Kind 0/1/2/3 selects str, bytes,
/// their tagged union, or native paths. The result transfers one owned word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_posix_commonpath(list: *const super::Object, kind: u32) -> Word {
    use super::exceptions::{Result, finish};
    if list.is_null() {
        return Error::new(Kind::TypeError, "'NoneType' object is not iterable").returning(0);
    }
    let compute = |storage: &super::Storage| -> Result<Word> {
        let values = &storage.sequence()?.values;
        let Some(&first) = values.first() else {
            return Err(Error::new(
                Kind::ValueError,
                "commonpath() arg is an empty sequence",
            ));
        };
        let bytes = kind == 1 || (kind == 2 && first & 7 == 1);
        if kind == 2 && values.iter().any(|&word| (word & 7 == 1) != bytes) {
            return Err(Error::new(
                Kind::TypeError,
                "Can't mix strings and bytes in path components",
            ));
        }
        let mut prefix = Vec::new();
        let mut absolute = false;
        for (i, &word) in values.iter().enumerate() {
            let mut step = |path: &[u8]| -> Result<()> {
                if i == 0 {
                    absolute = path.starts_with(b"/");
                    prefix
                        .try_reserve_exact(path.len())
                        .map_err(|_| Error::allocation())?;
                    if absolute {
                        prefix.push(b'/');
                    }
                    for part in parts(path) {
                        if prefix.len() > usize::from(absolute) {
                            prefix.push(b'/');
                        }
                        prefix.extend_from_slice(part);
                    }
                } else {
                    if path.starts_with(b"/") != absolute {
                        return Err(Error::new(
                            Kind::ValueError,
                            "Can't mix absolute and relative paths",
                        ));
                    }
                    intersect(&mut prefix, path, absolute);
                }
                Ok(())
            };
            if kind == 3 {
                // SAFETY: a homogeneous Path list roots the fixed path object during the borrow.
                unsafe {
                    super::object(word as *const super::Object)
                        .0
                        .with(|s| step(s.path().as_bytes()))
                }?;
            } else {
                let pointer = if kind == 2 { word & !7 } else { word };
                // SAFETY: the static element kind or verified uniform tag gives the exact representation.
                let spelling = unsafe { Spelling::borrow(pointer as *const (), u32::from(bytes)) };
                step(spelling.bytes())?;
            }
        }
        if bytes {
            let owner = crate::BytesOwner::into_raw(crate::BytesOwner::new(prefix)) as Word;
            Ok(owner | Word::from(kind == 2))
        } else {
            let value = std::str::from_utf8(&prefix).expect("joined UTF-8 path components");
            Ok(StrOwner::into_raw(StrOwner::new(
                Str::try_new(value).map_err(|_| Error::allocation())?,
            )) as Word)
        }
    };
    // SAFETY: the caller roots the list and each member; no callback can reenter the borrow.
    let result = unsafe { super::object(list).0.with(compute) };
    finish(result, 0)
}

/// # Safety
/// The caller roots an exact str (tag 0) or bytes (tag 1). Both operations return
/// an owned handle of the input's type, or null with a pending exception.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_posix_normalize(
    path: *const (),
    bytes: u32,
    absolute: u32,
) -> *const () {
    // SAFETY: the caller keeps the spelling of the indicated type alive.
    let spelling = unsafe { Spelling::borrow(path, bytes) };
    let path = spelling.bytes();
    let cwd = if absolute != 0 && !path.starts_with(b"/") {
        match std::env::current_dir() {
            Ok(cwd) => Some(cwd),
            Err(error) => return super::files::errno_error(error).returning(std::ptr::null()),
        }
    } else {
        None
    };
    let Ok(output) = normalize(path, cwd.as_ref().map(|p| p.as_os_str().as_bytes())) else {
        super::exceptions::sequence_allocation_failed();
        return std::ptr::null();
    };
    owned_path(output, bytes)
}

fn owned_path(output: Vec<u8>, bytes: u32) -> *const () {
    if bytes != 0 {
        crate::BytesOwner::into_raw(crate::BytesOwner::new(output)).cast()
    } else {
        // An undecodable cwd component canceled by `..` never reaches the text result.
        match super::paths::path_utf8(OsString::from_vec(output)) {
            Ok(text) => StrOwner::into_raw(StrOwner::new(text)).cast(),
            Err(error) => error.returning(std::ptr::null()),
        }
    }
}

/// Compute a relative path lexically. Neither endpoint has to exist.
fn relative_path(path: &[u8], start: &[u8]) -> super::exceptions::Result<Vec<u8>> {
    let cwd = if path.starts_with(b"/") && start.starts_with(b"/") {
        None
    } else {
        Some(std::env::current_dir().map_err(super::files::errno_error)?)
    };
    let absolute = |name: &[u8]| {
        let prefix = cwd.as_ref().filter(|_| !name.starts_with(b"/"));
        normalize(name, prefix.map(|p| p.as_os_str().as_bytes())).map_err(|_| Error::allocation())
    };
    let path = absolute(path)?;
    let start = absolute(start)?;
    let mut target = parts(&path).peekable();
    let mut source = parts(&start).peekable();
    while source.peek().is_some() && source.peek() == target.peek() {
        source.next();
        target.next();
    }
    let mut result = Vec::new();
    for part in source.map(|_| b"..".as_slice()).chain(target) {
        result
            .try_reserve(part.len() + 1)
            .map_err(|_| Error::allocation())?;
        if !result.is_empty() {
            result.push(b'/');
        }
        result.extend_from_slice(part);
    }
    if result.is_empty() {
        result.push(b'.');
    }
    Ok(result)
}

/// # Safety
/// Root both operands for the call. Each tag selects bytes or str. A null
/// start denotes the current directory in the target's spelling domain.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_posix_relpath(
    path: *const (),
    bytes: u32,
    start: *const (),
    start_bytes: u32,
) -> *const () {
    // SAFETY: the caller supplies a rooted spelling matching the tag.
    let path = unsafe { Spelling::borrow(path, bytes) };
    if path.bytes().is_empty() {
        return Error::new(Kind::ValueError, "no path specified").returning(std::ptr::null());
    }
    let spelling;
    let start = if start.is_null() {
        b".".as_slice()
    } else if bytes != start_bytes {
        return Error::new(
            Kind::TypeError,
            "Can't mix strings and bytes in path components",
        )
        .returning(std::ptr::null());
    } else {
        // SAFETY: the caller roots the non-null start with its declared tag.
        spelling = unsafe { Spelling::borrow(start, start_bytes) };
        spelling.bytes()
    };
    match relative_path(path.bytes(), start) {
        Ok(output) => owned_path(output, bytes),
        Err(error) => error.returning(std::ptr::null()),
    }
}
