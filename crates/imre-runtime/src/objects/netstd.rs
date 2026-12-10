//! Native entry points for the scalar standard-library functions used by HTTP clients.
//!
//! Every function takes rooted operands in the fixed calling convention and reports
//! failure through the pending error, so generated code checks it after each call.

use crate::Word;
use super::exceptions::{Error, Kind, Result, finish};
use super::{Bytes, Str};
use crate::{BytesOwner, Int, StrOwner};
use std::ptr;

mod files;
mod zlib;
pub(crate) use files::{SocketFile, State, new_object};

fn text(value: &str) -> Result<*const Str> {
    let value = Str::try_new(value).map_err(|_| Error::memory_error())?;
    crate::checked_owned_str(value)
}

fn bytes(value: Vec<u8>) -> Result<*const Bytes> {
    BytesOwner::try_new(value)
        .map(BytesOwner::into_raw)
        .map_err(|_| Error::memory_error())
}

fn integer(word: Word, what: &str) -> Result<i64> {
    // SAFETY: fixed integer operands are rooted for this conversion.
    unsafe { Int::borrow(word) }.to_i64().ok_or_else(|| {
        Error::new(
            Kind::OverflowError,
            format!("{what} is too large to convert to a C integer"),
        )
    })
}

fn integer_word(value: i64) -> Word {
    Int::new(num_bigint::BigInt::from(value)).into_raw()
}

/// threading.get_ident(): the calling thread's identifier, as CPython reports it.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_get_ident() -> Word {
    // SAFETY: pthread_self has no preconditions.
    let ident = unsafe { libc::pthread_self() } as u64;
    Int::new(num_bigint::BigInt::from(ident)).into_raw()
}

/// importlib.resources.as_file(path): the context is the path it will yield.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_resource_context(path: &super::Object) -> *const super::Object {
    // SAFETY: the rooted operand is a live object; the result owns this new reference.
    unsafe { crate::ObjectOwner::increment_strong_count(path) };
    path
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_resource_enter(context: &super::Object) -> *const super::Object {
    imre_net_resource_context(context)
}

/// Nothing was extracted, so leaving the context has nothing to remove.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_resource_exit(_context: &super::Object) {}

/// atexit registrations as indices into the program's callback table.
static AT_EXIT: std::sync::Mutex<Vec<i64>> = std::sync::Mutex::new(Vec::new());

fn at_exit() -> std::sync::MutexGuard<'static, Vec<i64>> {
    AT_EXIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_atexit_register(index: Word) {
    if let Ok(index) = integer(index, "callback index") {
        at_exit().push(index);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_atexit_pending() -> bool {
    !at_exit().is_empty()
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_atexit_pop() -> Word {
    integer_word(at_exit().pop().unwrap_or(-1))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_punycode_encode(value: &Str) -> *const Bytes {
    finish(
        bytes(super::codecs::idna::punycode_encode(value.as_str())),
        ptr::null(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_punycode_decode(data: &Bytes) -> *const Str {
    finish(
        super::codecs::idna::punycode_decode(data).and_then(|decoded| text(&decoded)),
        ptr::null(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_bytes_isascii(value: &Bytes) -> bool {
    value.is_ascii()
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_bytes_lower(value: &Bytes) -> *const Bytes {
    finish(bytes(value.to_ascii_lowercase()), ptr::null())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_bytes_upper(value: &Bytes) -> *const Bytes {
    finish(bytes(value.to_ascii_uppercase()), ptr::null())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_bytes_startswith(value: &Bytes, prefix: &Bytes) -> bool {
    value.starts_with(prefix)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_bytes_endswith(value: &Bytes, suffix: &Bytes) -> bool {
    value.ends_with(suffix)
}

/// bytes.join for an exact list[bytes].
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_bytes_join(separator: &Bytes, parts: &super::Object) -> *const Bytes {
    let result = (|| {
        // SAFETY: the rooted list and its bytes are only read while copied out.
        let joined = unsafe {
            parts.0.with(|storage| -> Result<Vec<u8>> {
                let values = &storage.sequence()?.values;
                let part = |word| &**(word as *const Bytes);
                let length = values
                    .iter()
                    .try_fold(0_usize, |total, &word| {
                        total.checked_add(part(word).len())
                    })
                    .and_then(|total| {
                        let between = values.len().saturating_sub(1);
                        total.checked_add(separator.len().checked_mul(between)?)
                    })
                    .ok_or_else(Error::memory_error)?;
                let mut joined = super::bytes::allocate(length)?;
                for (index, &word) in values.iter().enumerate() {
                    if index != 0 {
                        joined.extend_from_slice(separator);
                    }
                    joined.extend_from_slice(part(word));
                }
                Ok(joined)
            })
        }?;
        bytes(joined)
    })();
    finish(result, ptr::null())
}

/// time.monotonic() and time.perf_counter(): seconds on the monotonic clock.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_monotonic() -> f64 {
    finish(
        super::time::monotonic_time()
            .map(|elapsed| elapsed.as_secs_f64())
            .map_err(super::errno_error),
        0.0,
    )
}

fn file_type(path: &Str) -> Option<std::fs::FileType> {
    // An embedded NUL cannot name a file; CPython reports False for it as well.
    if path.as_bytes().contains(&0) {
        return None;
    }
    std::fs::metadata(path.as_str()).ok().map(|m| m.file_type())
}

/// os.path.isfile(path) for a string path.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_isfile(path: &Str) -> bool {
    file_type(path).is_some_and(|kind| kind.is_file())
}

/// os.path.isdir(path) for a string path.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_isdir(path: &Str) -> bool {
    file_type(path).is_some_and(|kind| kind.is_dir())
}

/// No user database without Unix (WASI has no pwd module): `~` expands only from HOME.
#[cfg(not(unix))]
fn home_of(_user: Option<&str>) -> Option<String> {
    None
}

#[cfg(unix)]
fn home_of(user: Option<&str>) -> Option<String> {
    let mut buffer = vec![0_u8; 1024];
    loop {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found = ptr::null_mut();
        // SAFETY: the entry and buffer outlive the lookup, and the name is NUL-terminated.
        let status = unsafe {
            match user {
                Some(user) => {
                    let name = std::ffi::CString::new(user).ok()?;
                    libc::getpwnam_r(
                        name.as_ptr(),
                        entry.as_mut_ptr(),
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                        &mut found,
                    )
                }
                None => libc::getpwuid_r(
                    libc::getuid(),
                    entry.as_mut_ptr(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    &mut found,
                ),
            }
        };
        if status == libc::ERANGE && buffer.len() < (1 << 20) {
            buffer.resize(buffer.len() * 4, 0);
            continue;
        }
        if status != 0 || found.is_null() {
            return None;
        }
        // SAFETY: a successful lookup points pw_dir into the live buffer.
        let home = unsafe { std::ffi::CStr::from_ptr((*found).pw_dir) };
        return home.to_str().ok().map(str::to_owned);
    }
}

/// An environment variable as text, read under the lock that guards setenv.
///
/// The outer None means the variable is unset. A value that is not UTF-8 has no
/// str form in compiled code and is the inner None.
fn environment_text(name: &str) -> Option<Option<String>> {
    super::processes::with_environment_value(name.as_bytes(), |value| {
        std::str::from_utf8(value).ok().map(str::to_owned)
    })
}

fn expanduser(path: &str) -> String {
    if !path.starts_with('~') {
        return path.to_owned();
    }
    let end = path.find('/').unwrap_or(path.len());
    let home = if end == 1 {
        match environment_text("HOME") {
            Some(home) => home,
            None => home_of(None),
        }
    } else {
        home_of(Some(&path[1..end]))
    };
    let Some(home) = home else {
        return path.to_owned();
    };
    let expanded = format!("{}{}", home.trim_end_matches('/'), &path[end..]);
    if expanded.is_empty() {
        "/".to_owned()
    } else {
        expanded
    }
}

/// os.path.expanduser(path) for a string path.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_expanduser(path: &Str) -> *const Str {
    finish(text(&expanduser(path.as_str())), ptr::null())
}

fn expandvars(path: &str) -> String {
    if !path.contains('$') {
        return path.to_owned();
    }
    let source = path.as_bytes();
    let mut output = String::with_capacity(path.len());
    let mut at = 0;
    while at < source.len() {
        if source[at] != b'$' {
            let next = source[at..]
                .iter()
                .position(|&b| b == b'$')
                .map_or(source.len(), |offset| at + offset);
            output.push_str(&path[at..next]);
            at = next;
            continue;
        }
        let start = at + 1;
        // ${name} takes everything up to the closing brace; $name takes ASCII word characters.
        let (name, end) = if source.get(start) == Some(&b'{') {
            match source[start..].iter().position(|&b| b == b'}') {
                Some(close) => (&path[start + 1..start + close], start + close + 1),
                // An unclosed brace leaves the rest of the path as it is.
                None => {
                    output.push_str(&path[at..]);
                    break;
                }
            }
        } else {
            let length = source[start..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count();
            (&path[start..start + length], start + length)
        };
        match (!name.is_empty())
            .then(|| environment_text(name).flatten())
            .flatten()
        {
            Some(value) => output.push_str(&value),
            None if end == start => {
                output.push('$');
                at = start;
                continue;
            }
            None => output.push_str(&path[at..end]),
        }
        at = end;
    }
    output
}

/// os.path.expandvars(path) for a string path.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_expandvars(path: &Str) -> *const Str {
    finish(text(&expandvars(path.as_str())), ptr::null())
}

/// os.urandom(size): bytes from the system's cryptographic random source.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_urandom(size: Word) -> *const Bytes {
    let result = (|| {
        let size = integer(size, "size")?;
        let size = usize::try_from(size)
            .map_err(|_| Error::new(Kind::ValueError, "negative argument not allowed"))?;
        let mut data = super::bytes::allocate(size)?;
        data.resize(size, 0);
        getrandom::fill(&mut data).map_err(|error| super::files::errno_error(error.into()))?;
        bytes(data)
    })();
    finish(result, ptr::null())
}

/// random.uniform(a, b) on the module generator shared with random.random().
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_uniform(low: f64, high: f64) -> f64 {
    low + (high - low) * super::random::imre_random_float()
}

/// binascii.hexlify(data) without a separator.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_hexlify(data: &Bytes) -> *const Bytes {
    let result = (|| {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let length = data
            .len()
            .checked_mul(2)
            .ok_or_else(Error::memory_error)?;
        let mut encoded = super::bytes::allocate(length)?;
        for &byte in data.iter() {
            encoded.push(DIGITS[usize::from(byte >> 4)]);
            encoded.push(DIGITS[usize::from(byte & 15)]);
        }
        bytes(encoded)
    })();
    finish(result, ptr::null())
}

/// Days from 0001-01-01 (ordinal 1) to the first day of a proleptic Gregorian month.
fn month_ordinal(year: i64, month: i64) -> i64 {
    const BEFORE: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let previous = year - 1;
    previous * 365 + previous / 4 - previous / 100
        + previous / 400
        + BEFORE[(month - 1) as usize]
        + i64::from(leap && month > 2)
        + 1
}

/// calendar.timegm for the first six fields of a time tuple.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_timegm(
    year: Word,
    month: Word,
    day: Word,
    hour: Word,
    minute: Word,
    second: Word,
) -> Word {
    let result = (|| {
        let year = integer(year, "year")?;
        let month = integer(month, "month")?;
        if !(1..=9999).contains(&year) {
            return Err(Error::new(
                Kind::ValueError,
                format!("year must be in 1..9999, not {year}"),
            ));
        }
        if !(1..=12).contains(&month) {
            return Err(Error::new(
                Kind::ValueError,
                format!("month must be in 1..12, not {month}"),
            ));
        }
        const EPOCH_ORDINAL: i64 = 719_163;
        let overflow = || Error::new(Kind::OverflowError, "timestamp out of range");
        let days = (month_ordinal(year, month) - EPOCH_ORDINAL)
            .checked_add(integer(day, "day")?)
            .and_then(|days| days.checked_sub(1))
            .ok_or_else(overflow)?;
        let mut total = days;
        for (scale, part) in [(24, hour), (60, minute), (60, second)] {
            total = total
                .checked_mul(scale)
                .and_then(|value| value.checked_add(integer(part, "time field").ok()?))
                .ok_or_else(overflow)?;
        }
        Ok(integer_word(total))
    })();
    finish(result, 1)
}

/// urllib.parse.unquote_plus(string) with the default UTF-8 replacement policy.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_unquote_plus(value: &Str) -> *const Str {
    let result = (|| {
        let spaced = if value.contains('+') {
            StrOwner::new(Str::try_new(&value.replace('+', " ")).map_err(|_| Error::memory_error())?)
        } else {
            StrOwner::new(Str::try_new(value.as_str()).map_err(|_| Error::memory_error())?)
        };
        // SAFETY: the temporary owner roots the input for the whole call; the result is owned.
        let decoded = unsafe { super::text::imre_str_unquote(StrOwner::as_ptr(&spaced)) };
        if decoded.is_null() {
            return Err(Error::memory_error());
        }
        Ok(decoded)
    })();
    finish(result, ptr::null())
}

/// re.escape(pattern) for a string pattern.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_re_escape(pattern: &Str) -> *const Str {
    let mut escaped = String::with_capacity(pattern.len() + 8);
    for ch in pattern.chars() {
        if matches!(
            ch,
            '(' | ')' | '[' | ']' | '{' | '}' | '?' | '*' | '+' | '-' | '|' | '^' | '$' | '\\'
                | '.' | '&' | '~' | '#' | ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    finish(text(&escaped), ptr::null())
}

/// warnings.warn(message, category, stacklevel) at a compiled call site.
///
/// The compiler supplies the category index, its displayed name and the location of
/// the call. A stacklevel other than one still reports this call site.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_warn(
    message: &Str,
    category: Word,
    stacklevel: Word,
    _source: Word,
    name: &Str,
    module: &Str,
    filename: &Str,
    line: Word,
    text: &Str,
) {
    let result = (|| {
        integer(stacklevel, "stacklevel")?;
        let category = integer(category, "category")? as u32;
        let line = integer(line, "line")? as isize;
        super::warnings::source_warning(
            category,
            name.as_str(),
            module.as_str(),
            filename.as_str(),
            line,
            message.as_str(),
            text.as_str(),
        )
    })();
    finish(result, ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expandvars_follows_posixpath() {
        // SAFETY: tests in this module do not read these names concurrently.
        unsafe {
            std::env::set_var("IMRE_NETSTD_A", "one");
            std::env::remove_var("IMRE_NETSTD_MISSING");
        }
        assert_eq!(expandvars("$IMRE_NETSTD_A/x"), "one/x");
        assert_eq!(expandvars("${IMRE_NETSTD_A}x"), "onex");
        assert_eq!(expandvars("$IMRE_NETSTD_MISSING/x"), "$IMRE_NETSTD_MISSING/x");
        assert_eq!(expandvars("a$"), "a$");
        assert_eq!(expandvars("${IMRE_NETSTD_A"), "${IMRE_NETSTD_A");
        assert_eq!(expandvars("a${$IMRE_NETSTD_A"), "a${$IMRE_NETSTD_A");
        assert_eq!(expandvars("${}$IMRE_NETSTD_A"), "${}one");
        assert_eq!(expandvars("$$IMRE_NETSTD_A"), "$one");
    }

    #[test]
    fn month_ordinal_matches_the_epoch() {
        assert_eq!(month_ordinal(1970, 1), 719_163);
        assert_eq!(month_ordinal(2000, 3) - month_ordinal(2000, 2), 29);
        assert_eq!(month_ordinal(1900, 3) - month_ordinal(1900, 2), 28);
    }
}
