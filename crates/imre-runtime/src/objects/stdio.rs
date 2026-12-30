//! The sys.stdout binding and the original stream have independent lifetimes.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod getpass;

use super::{Error, Kind, Object, files};
use crate::ObjectOwner;
use crate::Word;
use std::cell::{OnceCell, RefCell};

#[derive(Clone, Default)]
enum Binding {
    #[default]
    Original,
    File(ObjectOwner),
    None,
    Missing,
}

thread_local! {
    static STDOUT: RefCell<Binding> = const { RefCell::new(Binding::Original) };
    static ORIGINAL: OnceCell<ObjectOwner> = const { OnceCell::new() };
    static STDERR: OnceCell<ObjectOwner> = const { OnceCell::new() };
    static STDIN: OnceCell<ObjectOwner> = const { OnceCell::new() };
}

fn original(stderr: bool) -> ObjectOwner {
    let root = if stderr { &STDERR } else { &ORIGINAL };
    root.with(|slot| ObjectOwner::clone(slot.get_or_init(|| files::standard_stream(stderr))))
}

fn binding() -> Binding {
    STDOUT.with_borrow(Clone::clone)
}

fn file(binding: Binding) -> Result<Option<ObjectOwner>, Error> {
    match binding {
        Binding::Original => Ok(Some(original(false))),
        Binding::File(value) => Ok(Some(value)),
        Binding::None => Ok(None),
        Binding::Missing => Err(Error::new(
            Kind::AttributeError,
            "module 'sys' has no attribute 'stdout'",
        )),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_original_output(stderr: u32) -> *const Object {
    ObjectOwner::into_raw(original(stderr != 0))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_has_stdout() -> u32 {
    STDOUT.with_borrow(|b| u32::from(!matches!(b, Binding::Missing)))
}

/// Return an owned alias of the original input stream.
#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_stdin() -> *const Object {
    STDIN.with(|slot| {
        ObjectOwner::into_raw(ObjectOwner::clone(slot.get_or_init(files::standard_input)))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_stdout() -> *const Object {
    match file(binding()) {
        Ok(Some(value)) => ObjectOwner::into_raw(value),
        Ok(None) => std::ptr::null(),
        Err(error) => error.returning(std::ptr::null()),
    }
}

/// # Safety
/// A nonzero optional word points to a rooted Object, and name is a rooted string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_optional_receiver(
    word: Word,
    name: *const super::Str,
) -> *const Object {
    if word != 0 {
        // SAFETY: an optional Object stores its rooted handle directly.
        ObjectOwner::into_raw(unsafe { ObjectOwner::acquire_word(word) })
    } else {
        // SAFETY: the caller roots the attribute's name for the diagnostic.
        let name = unsafe { &*name };
        Error::new(
            Kind::AttributeError,
            format!("'NoneType' object has no attribute '{name}'"),
        )
        .returning(std::ptr::null())
    }
}

/// # Safety
/// A non-null word points to a rooted native text stream; zero denotes None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sys_stdout_set(word: Word) {
    let value = if word == 0 {
        Binding::None
    } else {
        // SAFETY: the caller's live word has the checked TextIO representation.
        Binding::File(unsafe { ObjectOwner::acquire_word(word) })
    };
    drop(STDOUT.replace(value));
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_stdout_del() {
    if matches!(STDOUT.replace(Binding::Missing), Binding::Missing) {
        Error::new(
            Kind::AttributeError,
            "'module' object has no attribute 'stdout'",
        )
        .raise();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_stdout_clear() {
    drop(STDOUT.take());
}

// Return None for the original fast path until an alias has exposed the file's
// close state. Reading or mutating the namespace does not duplicate the OS fd.
fn target() -> Option<Binding> {
    match binding() {
        Binding::Original => ORIGINAL.with(|slot| slot.get().cloned().map(Binding::File)),
        binding => Some(binding),
    }
}

/// # Safety
/// The descriptors, UTF-8 spans and string owners must remain valid until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_print_parts(parts: *const super::StringPart, count: Word) -> u32 {
    if count != 0 && target().is_none() {
        // SAFETY: all inputs of the print have already been evaluated and rooted.
        let pieces = unsafe { std::slice::from_raw_parts(parts, crate::usize_of(count)) };
        // SAFETY: each part borrows one of those rooted UTF-8 inputs.
        if crate::sys::try_print_parts(pieces.iter().map(|p| unsafe { p.as_str().as_bytes() })) {
            return 1;
        }
    }
    // SAFETY: the inputs are still rooted. Preserve the two original writes on
    // redirects, flushes and encoding errors, with the full text as error input.
    let result = unsafe { super::concat_parts(parts, crate::usize_of(count)) }
        .and_then(|line| write_line(&line, || Ok(line.clone())));
    crate::finish(result.map(|()| 1), 0)
}

/// Keep the original streams unwrapped until user code can observe or close
/// them. Input ignores flush errors, including those from closed outputs.
fn flush_for_input(file: Option<&ObjectOwner>, stderr: bool) {
    if let Some(file) = file {
        // SAFETY: the captured stream stays rooted throughout the flush.
        let _ = unsafe { file.0.with_mut(|s| s.file_mut().flush()) };
    } else {
        let _ = crate::sys::flush_standard(stderr);
    }
}

fn input_output() -> Result<Option<ObjectOwner>, Error> {
    let output = match target() {
        None => None,
        Some(Binding::File(file)) => Some(file),
        Some(Binding::Missing | Binding::None) => {
            return Err(Error::new(Kind::RuntimeError, "lost sys.stdout"));
        }
        Some(Binding::Original) => unreachable!(),
    };
    STDERR.with(|slot| flush_for_input(slot.get(), true));
    Ok(output)
}

fn input_line(file: Option<&ObjectOwner>) -> Result<crate::Str, Error> {
    flush_for_input(file, false);
    let closed = STDIN.with(|slot| {
        slot.get().is_some_and(|file| {
            // SAFETY: the thread-local owner roots the input file during this check.
            unsafe { file.0.with_mut(|s| s.file_mut().closed()) }
        })
    });
    if closed {
        return Err(Error::new(
            Kind::ValueError,
            "I/O operation on closed file.",
        ));
    }
    let mut line = crate::sys::read_input_line()?;
    if line.is_empty() {
        return Err(Error::new(Kind::EOFError, "EOF when reading a line"));
    }
    if line.ends_with('\n') {
        line.pop();
    }
    Ok(line)
}

pub(crate) fn input() -> Result<crate::Str, Error> {
    input_line(input_output()?.as_ref())
}

/// Capture stdout before str(prompt), which may replace the binding.
pub(crate) fn select_input_output() -> Result<ObjectOwner, Error> {
    Ok(input_output()?.unwrap_or_else(|| original(false)))
}

pub(crate) fn input_with_output(
    file: ObjectOwner,
    prompt: crate::StrOwner,
) -> Result<crate::Str, Error> {
    // SAFETY: the destination and the exact native string are owned.
    unsafe {
        file.0
            .with_mut(|s| s.file_mut().write_with(&prompt, || Ok(prompt.clone())))?;
    }
    input_line(Some(&file))
}

/// Print to the current binding, retaining a direct string for encoding errors.
pub(crate) fn write_line(
    text: &str,
    input: impl FnOnce() -> crate::Result<crate::StrOwner>,
) -> Result<(), Error> {
    match target() {
        None => crate::sys::write_stdout_with(text, true, input),
        Some(Binding::File(stream)) => {
            // SAFETY: the local owner roots the file; neither write invokes user code.
            unsafe { stream.0.with_mut(|s| s.file_mut().write_line(text, input)) }
        }
        Some(Binding::None) => Ok(()),
        Some(Binding::Missing) => Err(Error::new(Kind::RuntimeError, "lost sys.stdout")),
        Some(Binding::Original) => unreachable!(),
    }
}

fn write_piece(
    stream: Option<&ObjectOwner>,
    text: &str,
    owner: Option<&crate::StrOwner>,
) -> crate::Result<()> {
    let input = || {
        owner
            .cloned()
            .map_or_else(|| crate::sys::error_text(text), Ok)
    };
    match stream {
        None => crate::sys::write_stdout_with(text, false, input),
        Some(file) => {
            // SAFETY: the caller pins this native text file throughout the write.
            unsafe { file.0.with_mut(|s| s.file_mut().write_with(text, input)) }
        }
    }
}

/// Print already-evaluated values to a single destination, committing each piece before
/// formatting the next value so conversion and encoding failures preserve earlier writes.
///
/// # Safety
/// Both arrays cover `count` elements. Each word is rooted and matches the non-nullable kind at its index.
/// A non-null terminator is an exact string rooted for the duration of the print.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_print_values(
    kinds: *const u8,
    words: *const Word,
    count: Word,
    end: *const crate::Str,
    stderr: u32,
) {
    // SAFETY: the generated caller provides the checked kinds and words in argument order.
    let (kinds, words) = unsafe {
        (
            std::slice::from_raw_parts(kinds, crate::usize_of(count)),
            std::slice::from_raw_parts(words, crate::usize_of(count)),
        )
    };
    let stream = if stderr != 0 {
        None
    } else {
        match target() {
            None if end.is_null() && kinds.iter().all(|&k| k == 3) => {
                // Exact strings have no conversion side effects. Batch only if
                // no write can flush or fail to encode. Otherwise commit each
                // value and separator at its original boundary.
                // SAFETY: the caller roots every exact string through the print.
                let bytes = |&word: &Word| unsafe { (&*(word as *const crate::Str)).as_bytes() };
                let printed = if let [a, b] = words {
                    crate::sys::try_print_parts([bytes(a), b" ", bytes(b)].into_iter())
                } else {
                    crate::sys::try_print_parts(
                        words
                            .iter()
                            .flat_map(|word| [b" ".as_slice(), bytes(word)])
                            .skip(1),
                    )
                };
                if printed {
                    return;
                }
                None
            }
            None => Some(original(false)),
            Some(Binding::File(stream)) => Some(stream),
            Some(Binding::None) => return,
            Some(Binding::Missing) => {
                return Error::new(Kind::RuntimeError, "lost sys.stdout").raise();
            }
            Some(Binding::Original) => unreachable!(),
        }
    };
    let write = |text: &str, owner: Option<&crate::StrOwner>| {
        if stderr != 0 {
            crate::sys::write_standard_stream(true, text)
        } else {
            write_piece(stream.as_ref(), text, owner)
        }
    };
    let result = (|| {
        let mut wide_digits = String::new();
        for (i, (&kind, &word)) in kinds.iter().zip(words).enumerate() {
            if i > 0 {
                write(" ", None)?;
            }
            // SAFETY: the caller roots the argument until the write returns.
            let (kind, word) = unsafe {
                super::boxed_values::concrete(super::words::WordKind::new(kind.into()), word)
            };
            let mut digits = itoa::Buffer::new();
            let ascii = match kind.raw() {
                0 => Some("None"),
                1 => Some(if word == 0 { "False" } else { "True" }),
                2 => {
                    // SAFETY: the checked caller roots this integer for the duration of the write.
                    if let Some(value) = unsafe { crate::Int::borrow(word) }.as_small() {
                        Some(digits.format(value))
                    } else {
                        wide_digits.clear();
                        // SAFETY: the checked integer remains rooted while its digits are written.
                        // This formatter also enforces the active integer string conversion limit.
                        if unsafe { super::values::write_int_repr(&mut wide_digits, word) }.is_err()
                        {
                            if super::exceptions::imre_error_pending() != 0 {
                                return Ok(());
                            }
                            return Err(Error::allocation());
                        }
                        Some(wide_digits.as_str())
                    }
                }
                _ => None,
            };
            let borrowed;
            let formatted;
            let (text, owner): (&str, Option<&crate::StrOwner>) = if let Some(text) = ascii {
                (text, None)
            } else if kind.raw() == 3 {
                // SAFETY: the argument pins the string until the write finishes. An
                // encoding error acquires its own reference through write_piece.
                borrowed = std::mem::ManuallyDrop::new(unsafe {
                    crate::StrOwner::from_raw(word as *const crate::Str)
                });
                (&borrowed, Some(&borrowed))
            } else {
                formatted = match super::boxed_values::word_text(kind, word, false) {
                    Ok(text) => text,
                    Err(_) if super::exceptions::imre_error_pending() != 0 => return Ok(()),
                    Err(_) => return Err(Error::allocation()),
                };
                (&formatted, Some(&formatted))
            };
            write(text, owner)?;
        }
        if end.is_null() {
            write("\n", None)
        } else {
            // SAFETY: compilation keeps this owner live through both writes.
            let end = std::mem::ManuallyDrop::new(unsafe { crate::StrOwner::from_raw(end) });
            write(&end, Some(&end))
        }
    })();
    if let Err(error) = result {
        error.raise();
    }
}

/// Pin stdout before repr can replace it. Render a second time only if the original write cannot encode it.
pub(super) fn display(mut render: impl FnMut() -> Option<crate::StrOwner>) -> bool {
    let stream = match target() {
        None => None,
        Some(Binding::File(stream)) => Some(stream),
        Some(Binding::None | Binding::Missing) => {
            return Error::new(Kind::RuntimeError, "lost sys.stdout").returning(false);
        }
        Some(Binding::Original) => unreachable!(),
    };
    // Repr may access and close an initially unexposed original.
    let pinned = || {
        stream
            .clone()
            .or_else(|| ORIGINAL.with(|slot| slot.get().cloned()))
    };
    let write =
        |text: &str, owner: Option<&crate::StrOwner>| write_piece(pinned().as_ref(), text, owner);
    let escape = match render() {
        Some(text) => match write(&text, Some(&text)) {
            Ok(()) => false,
            Err(error) if error.is_kind(Kind::UnicodeEncodeError) => true,
            Err(error) => return error.returning(false),
        },
        None => {
            // PyFile_WriteObject can also receive UnicodeEncodeError from repr itself.
            let pending = super::exceptions::take_pending();
            let encoding_error = pending.as_ref().is_some_and(|e| {
                // SAFETY: the owned pending value is an actual Python exception.
                unsafe {
                    super::exceptions::imre_exception_matches(
                        ObjectOwner::as_ptr(e),
                        Kind::UnicodeEncodeError as u32,
                    ) != 0
                }
            });
            if !encoding_error {
                super::exceptions::replace_pending(pending);
                return false;
            }
            true
        }
    };
    if escape {
        if let Some(file) = pinned() {
            // SAFETY: the owner protects the wrapper while reading retained metadata.
            if !unsafe { file.0.with(|s| s.file().has_encoding()) } {
                return Error::new(Kind::TypeError, "bad argument type for built-in operation")
                    .returning(false);
            }
        }
        let Some(retry) = render() else {
            return false;
        };
        let result = match pinned() {
            None => crate::sys::write_escaped_stdout(&retry),
            Some(file) => {
                // SAFETY: the repr callback finished before this file is borrowed.
                unsafe {
                    file.0
                        .with_mut(|s| s.file_mut().write_escaped_display(&retry))
                }
            }
        };
        if let Err(error) = result {
            return error.returning(false);
        }
    }
    match write("\n", None) {
        Ok(()) => true,
        Err(error) => error.returning(false),
    }
}
