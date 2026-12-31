//! POSIX path expansions use the shared process environment. Delimiters
//! and unbraced names are ASCII in both the text and byte grammars.

use super::{Error, Kind, Spelling, owned_path};
use crate::objects::{StrEncoder, exceptions::Result, processes::with_environment_value};
use std::ffi::{CStr, CString};
use std::ptr;

fn encoded_name(name: &[u8], bytes: bool) -> Result<Vec<u8>> {
    if bytes || name.is_ascii() {
        return Ok(name.to_vec());
    }
    // A slice of a text spelling between ASCII delimiters is valid UTF-8.
    let name = std::str::from_utf8(name).expect("text path contains valid UTF-8");
    StrEncoder::Registered(crate::sys::filesystem_codec()?)
        .encode_str(name, crate::sys::FILESYSTEM_ERRORS)
}

fn decoded_value(value: Vec<u8>, bytes: bool) -> Result<Vec<u8>> {
    if bytes {
        return Ok(value);
    }
    crate::sys::filesystem_codec()?
        .decode(&value, Some(crate::sys::FILESYSTEM_ERRORS))
        .map(String::into_bytes)
}

fn variable(name: &[u8], bytes: bool) -> Result<Option<Vec<u8>>> {
    let key = encoded_name(name, bytes)?;
    with_environment_value(&key, <[u8]>::to_vec)
        .map(|value| decoded_value(value, bytes))
        .transpose()
}

/// Return None if no substitution was made. Never rescan substituted text.
fn variables(path: &[u8], bytes: bool) -> Result<Option<Vec<u8>>> {
    let mut result = Vec::new();
    let (mut at, mut copied) = (0, 0);
    while let Some(offset) = path[at..].iter().position(|&b| b == b'$') {
        let start = at + offset;
        at = start + 1;
        let name = if path.get(at) == Some(&b'{') {
            let from = at + 1;
            let Some(end) = path[from..].iter().position(|&b| b == b'}') else {
                // An unmatched brace consumes the remaining spelling.
                break;
            };
            at = from + end + 1;
            &path[from..at - 1]
        } else {
            let from = at;
            while path
                .get(at)
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            {
                at += 1;
            }
            if from == at {
                continue;
            }
            &path[from..at]
        };
        if let Some(value) = variable(name, bytes)? {
            result
                .try_reserve(start - copied + value.len())
                .map_err(|_| Error::allocation())?;
            result.extend_from_slice(&path[copied..start]);
            result.extend_from_slice(&value);
            copied = at;
        }
    }
    if copied == 0 {
        return Ok(None);
    }
    result
        .try_reserve(path.len() - copied)
        .map_err(|_| Error::allocation())?;
    result.extend_from_slice(&path[copied..]);
    Ok(Some(result))
}

/// The reentrant POSIX lookups place the returned directory in our buffer.
/// Copy it before freeing the buffer or making another lookup.
fn account_home(name: Option<&[u8]>) -> Result<Option<Vec<u8>>> {
    let name = name
        .map(CString::new)
        .transpose()
        .map_err(|_| Error::new(Kind::ValueError, "embedded null byte"))?;
    let mut buffer = Vec::<libc::c_char>::new();
    let mut size = 1024;
    loop {
        buffer
            .try_reserve_exact(size)
            .map_err(|_| Error::allocation())?;
        let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut result = ptr::null_mut();
        // SAFETY: the record and result are writable, the buffer has at
        // least size bytes of capacity, and the optional name is terminated.
        let status = unsafe {
            match &name {
                Some(name) => libc::getpwnam_r(
                    name.as_ptr(),
                    record.as_mut_ptr(),
                    buffer.as_mut_ptr(),
                    size,
                    &mut result,
                ),
                None => libc::getpwuid_r(
                    libc::getuid(),
                    record.as_mut_ptr(),
                    buffer.as_mut_ptr(),
                    size,
                    &mut result,
                ),
            }
        };
        if status == libc::ERANGE {
            size = size.checked_mul(2).ok_or_else(Error::allocation)?;
            continue;
        }
        if status != 0 || result.is_null() {
            return Ok(None);
        }
        // SAFETY: success and a non-null result provide an initialized
        // record. The directory is a terminated string in the live buffer.
        let home = unsafe { (*result).pw_dir };
        if home.is_null() {
            return Ok(None);
        }
        // SAFETY: both the record and the buffer are still alive.
        return Ok(Some(unsafe { CStr::from_ptr(home) }.to_bytes().to_vec()));
    }
}

/// Pathlib expands only the first component. Lookup and filesystem decoding
/// must agree with os.path.expanduser, including changes to HOME.
pub(in crate::objects) fn home_text(component: &str) -> Result<Option<String>> {
    Ok(home(component.as_bytes(), false)?
        .map(|text| String::from_utf8(text).expect("decoded text home is UTF-8")))
}

fn home(path: &[u8], bytes: bool) -> Result<Option<Vec<u8>>> {
    if !path.starts_with(b"~") {
        return Ok(None);
    }
    let end = path.iter().position(|&b| b == b'/').unwrap_or(path.len());
    let directory = if end == 1 {
        match with_environment_value(b"HOME", <[u8]>::to_vec) {
            Some(value) => Some(value),
            None => account_home(None)?,
        }
    } else {
        account_home(Some(&encoded_name(&path[1..end], bytes)?))?
    };
    let Some(directory) = directory else {
        return Ok(None);
    };
    let mut output = decoded_value(directory, bytes)?;
    while output.last() == Some(&b'/') {
        output.pop();
    }
    output
        .try_reserve((path.len() - end).max(1))
        .map_err(|_| Error::allocation())?;
    output.extend_from_slice(&path[end..]);
    if output.is_empty() {
        output.push(b'/');
    }
    Ok(Some(output))
}

/// # Safety
/// The compiler supplies a rooted str (tag 0) or bytes (tag 1) handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_posix_expand(value: *const (), bytes: u32, user: u32) -> *const () {
    // SAFETY: the borrowed spelling remains rooted for the entire operation.
    let path = unsafe { Spelling::borrow(value, bytes) };
    let expand = if user == 0 { variables } else { home };
    match expand(path.bytes(), bytes != 0) {
        Ok(Some(output)) => owned_path(output, bytes),
        Ok(None) => path.retain().into_raw(),
        Err(err) => err.returning(ptr::null()),
    }
}
