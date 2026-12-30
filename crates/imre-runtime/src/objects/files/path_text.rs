//! Whole-file text conversion uses the same descriptor, buffering, and close path as binary I/O.
use crate::Word;

use super::super::codecs::{Codec, StrEncoder, option_error};
use super::super::{Storage, StorageCell};
use super::{Error, Int, Kind, Object, Result, Str, finish, object, with_path_file};
use crate::{ObjectOwner, StrOwner};

pub(super) fn output_newlines(text: &str, replacement: &str) -> Result<String> {
    let extra = if replacement.len() == 2 {
        text.bytes().filter(|&byte| byte == b'\n').count()
    } else {
        0
    };
    let mut result = String::new();
    let len = text
        .len()
        .checked_add(extra)
        .ok_or_else(Error::allocation)?;
    result
        .try_reserve_exact(len)
        .map_err(|_| Error::allocation())?;
    for part in text.split_inclusive('\n') {
        if let Some(line) = part.strip_suffix('\n') {
            result.push_str(line);
            result.push_str(replacement);
        } else {
            result.push_str(part);
        }
    }
    Ok(result)
}

// open() rejects embedded NULs when converting its string arguments, before
// opening the file. Other invalid newlines and codec names are checked later.
fn check_open_strings(
    encoding: Option<&str>,
    errors: Option<&str>,
    newline: Option<&str>,
) -> Result<()> {
    if [encoding, errors, newline]
        .into_iter()
        .flatten()
        .any(|option| option.contains('\0'))
    {
        return Err(Error::new(Kind::ValueError, "embedded null character"));
    }
    Ok(())
}

fn check_newline(newline: Option<&str>) -> Result<()> {
    if let Some(value) = newline
        && !matches!(value, "" | "\n" | "\r" | "\r\n")
    {
        return Err(option_error(
            Kind::ValueError,
            "illegal newline value: ",
            value,
            "",
        ));
    }
    Ok(())
}

fn options(encoding: Option<&str>, newline: Option<&str>) -> Result<Codec> {
    check_newline(newline)?;
    Codec::lookup(&crate::sys::file_encoding(encoding))
}

// An optional native string is an owned pointer word, or zero for None.
unsafe fn string_option<'a>(word: Word) -> Option<&'a str> {
    // SAFETY: the caller roots each non-null string until its I/O operation returns.
    unsafe { (word as *const Str).as_ref() }.map(Str::as_str)
}

/// Validate string arguments before opening, then let TextIOWrapper validation
/// see the actual descriptor. A bad codec can therefore leave a truncated file.
fn open_text_output(
    path: &StrOwner,
    mode: &str,
    encoding: Option<&str>,
    errors: Option<StrOwner>,
    newline: Option<&str>,
) -> Result<*const Object> {
    check_open_strings(encoding, errors.as_deref().map(Str::as_str), newline)?;
    let mode_spelling = mode;
    let mode = match mode {
        "w" | "wt" | "tw" => 1,
        "a" | "at" | "ta" => 2,
        "x" | "xt" | "tx" => 3,
        _ => unreachable!("compiler checked the text output mode"),
    };
    let spelling = crate::sys::file_encoding(encoding);
    let policy = errors.as_deref().map_or("strict", Str::as_str);
    let mut state =
        super::open_state_with_encoding(path, mode, false, false, Some((&spelling, policy)))?;
    check_newline(newline)?;
    state.mode = Some(super::super::text::try_owned_string(mode_spelling)?);
    let codec = StrEncoder::for_stream(&spelling)?;
    let Some(super::Stream::Write(writer)) = state.stream.as_mut() else {
        unreachable!()
    };
    writer.set_encoding(codec, errors, newline);
    let state = crate::fallible_box::try_box(state).map_err(|_| Error::allocation())?;
    ObjectOwner::try_new(Object(StorageCell::new(Storage::File(state))))
        .map(ObjectOwner::into_raw)
        .map_err(|_| Error::allocation())
}

/// # Safety
/// Root the native path object, literal mode and each nonzero string until open returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_path_open_text_output(
    path: *const Object,
    mode: *const Str,
    encoding: Word,
    errors: Word,
    newline: Word,
) -> *const Object {
    // SAFETY: the caller roots every operand for this synchronous operation.
    let (path, mode, encoding, errors, newline) = unsafe {
        (
            object(path),
            &*mode,
            string_option(encoding),
            (errors != 0).then(|| StrOwner::acquire_word(errors)),
            string_option(newline),
        )
    };
    // SAFETY: opening a file cannot re-enter or mutate the rooted path.
    let result = unsafe {
        path.0
            .with(|s| open_text_output(s.path_text(), mode, encoding, errors, newline))
    };
    finish(result, std::ptr::null())
}

pub(super) fn read(
    path: &str,
    encoding: Option<&str>,
    errors: Option<&str>,
    newline: Option<&str>,
) -> Result<Str> {
    check_open_strings(encoding, errors, newline)?;
    // Known-valid options need no codec lookup or buffered stream. Resolve
    // locale-dependent defaults and report invalid options after open as usual.
    if encoding == Some("utf-8") && matches!(errors, None | Some("strict")) && newline.is_none() {
        return super::read_path(path, |data| super::decode_text(data, false, false));
    }
    with_path_file(path, 0, true, |file| {
        let codec = options(encoding, newline)?;
        let data = file.input()?.read_bytes(None)?;
        // Transfer the whole buffer for strict UTF-8. Validation and newline
        // translation can use the same allocation as the original read.
        if matches!(codec, Codec::Utf8 { signature: false })
            && matches!(errors, None | Some("strict"))
        {
            return super::decode_text(data, newline.is_some(), false);
        }
        Ok(Str::from(codec.decode_stream(
            &data,
            errors,
            newline.is_none(),
        )?))
    })
}

/// # Safety
/// Root the path and each nonzero optional string through the read and close.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_path_read_text_options(
    path: *const Object,
    encoding: Word,
    errors: Word,
    newline: Word,
) -> *const Str {
    // SAFETY: the path and options remain immutably rooted for synchronous I/O.
    let (path, encoding, errors, newline) = unsafe {
        (
            object(path),
            string_option(encoding),
            string_option(errors),
            string_option(newline),
        )
    };
    // SAFETY: no language callback can mutate the rooted path during file I/O.
    let result = unsafe {
        path.0
            .with(|storage| read(storage.path(), encoding, errors, newline))
    };
    finish(
        result.map(|text| StrOwner::into_raw(StrOwner::new(text))),
        std::ptr::null(),
    )
}

/// # Safety
/// Root the path, text and each nonzero optional string through the write and close.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_path_write_text_options(
    path: *const Object,
    text_handle: *const Str,
    encoding: Word,
    errors: Word,
    newline: Word,
) -> Word {
    // SAFETY: the path, data and options remain immutably rooted for synchronous I/O.
    let (path, text, encoding, errors, newline) = unsafe {
        (
            object(path),
            &*text_handle,
            string_option(encoding),
            string_option(errors),
            string_option(newline),
        )
    };
    // SAFETY: no language callback can mutate the rooted path during file I/O.
    let result = unsafe {
        path.0.with(|storage| {
            check_open_strings(encoding, errors, newline)?;
            with_path_file(storage.path(), 1, true, |file| {
                let codec = options(encoding, newline)?;
                let converted;
                let value = if let Some(replacement @ ("\r" | "\r\n")) = newline {
                    converted = output_newlines(text, replacement)?;
                    &converted
                } else {
                    text.as_str()
                };
                file.write_bytes(&codec.encode(value, errors, || {
                    if value == text.as_str() {
                        // The string borrow covers the value. Its original allocation
                        // handle also covers the reference count that we increment.
                        Ok(StrOwner::acquire_word(text_handle as Word))
                    } else {
                        StrOwner::try_new(Str::try_new(value).map_err(|_| Error::allocation())?)
                            .map_err(|_| Error::allocation())
                    }
                })?)?;
                Ok(Int::from_usize(text.chars().count()).into_raw())
            })
        })
    };
    finish(result, 0)
}

/// # Safety
/// The diagnostic string stays rooted until the pending TypeError owns its message.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_path_write_type_error(message: *const Str) -> Word {
    // SAFETY: the compiler supplies an immutable rooted string.
    finish(
        Err(Error::new(Kind::TypeError, unsafe { &*message }.as_str())),
        0,
    )
}

/// # Safety
/// The data is a rooted optional str/bytes union; tag zero is str and tag one is bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_path_write_bytes_union(path: *const Object, data: Word) -> Word {
    if data & 7 == 1 {
        // SAFETY: removing the tag restores the rooted bytes pointer.
        return unsafe {
            super::super::paths::imre_path_write_bytes(path, (data & !7) as *const _)
        };
    }
    let actual = if data == 0 { "NoneType" } else { "str" };
    finish(
        Err(Error::new(
            Kind::TypeError,
            format!("memoryview: a bytes-like object is required, not '{actual}'"),
        )),
        0,
    )
}

/// # Safety
/// The path, optional str/bytes word, and text options stay rooted through this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_path_write_text_union(
    path: *const Object,
    data: Word,
    encoding: Word,
    errors: Word,
    newline: Word,
) -> Word {
    if data != 0 && data & 7 == 0 {
        // SAFETY: the nonzero untagged word is the rooted string.
        return unsafe {
            imre_path_write_text_options(path, data as *const Str, encoding, errors, newline)
        };
    }
    let actual = if data == 0 { "NoneType" } else { "bytes" };
    finish(
        Err(Error::new(
            Kind::TypeError,
            format!("data must be str, not {actual}"),
        )),
        0,
    )
}
