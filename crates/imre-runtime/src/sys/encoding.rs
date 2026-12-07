//! Filesystem and standard stream settings captured before user code runs.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) mod langinfo;
pub(crate) mod localeconv;

use crate::objects::Codec;
use crate::os_unix::ffi::OsStrExt;
use std::borrow::Cow;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::io::{self, Write};
use std::sync::{Mutex, Once, OnceLock};

struct Locale {
    coerced_ctype: Option<OsString>,
    codeset: String,
    utf8_mode: bool,
}

impl Locale {
    fn default_text_encoding(&self) -> &str {
        if self.utf8_mode {
            "utf-8"
        } else {
            &self.codeset
        }
    }
}

pub(super) struct Settings {
    pub(super) codec: Codec,
    pub(super) errors: Cow<'static, str>,
    locale: Locale,
    filesystem_codec: OnceLock<Option<Codec>>,
}

impl Settings {
    pub(super) fn filesystem_codec(&self) -> Option<Codec> {
        *self
            .filesystem_codec
            .get_or_init(|| Codec::lookup(self.filesystem_codeset()).ok())
    }

    pub(super) fn filesystem_codeset(&self) -> &str {
        // Apple and Android always encode filesystem paths as UTF-8.
        if cfg!(any(target_vendor = "apple", target_os = "android")) {
            "utf-8"
        } else {
            self.locale.default_text_encoding()
        }
    }
}

/// Explicit `locale` asks for the locale even when UTF-8 mode overrides the file default.
pub(crate) fn file_encoding(name: Option<&str>) -> Cow<'_, str> {
    match name {
        Some("locale") => with_process_locale(current_codeset).into(),
        Some(name) => name.into(),
        None if settings(false, None).locale.utf8_mode => "utf-8".into(),
        None => with_process_locale(current_codeset).into(),
    }
}

/// Return the locale codeset even when UTF-8 mode overrides the default file encoding.
#[unsafe(no_mangle)]
pub extern "C" fn imre_locale_encoding() -> *const crate::Str {
    crate::StrOwner::into_raw(crate::StrOwner::new(crate::Str::new(file_encoding(Some(
        "locale",
    )))))
}

/// Report the captured startup mode used by Python's text-file encoding default.
#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_utf8_mode() -> bool {
    settings(false, None).locale.utf8_mode
}

pub(super) fn settings(isolated: bool, utf8: Option<bool>) -> &'static Settings {
    static SETTINGS: OnceLock<Settings> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        let value = if isolated {
            String::new()
        } else {
            match std::env::var("PYTHONIOENCODING") {
                Ok(setting) => setting,
                Err(std::env::VarError::NotPresent) => String::new(),
                Err(std::env::VarError::NotUnicode(_)) => {
                    fatal("PYTHONIOENCODING is not valid UTF-8")
                }
            }
        };
        let utf8 = utf8.or_else(|| {
            if isolated {
                return None;
            }
            match std::env::var("PYTHONUTF8").as_deref() {
                Ok("1") => Some(true),
                Ok("0") => Some(false),
                Ok("") | Err(_) => None,
                Ok(_) => fatal("PYTHONUTF8 must be 0 or 1"),
            }
        });
        let (locale, locale_errors) = default_encoding(isolated, utf8);
        let (name, errors) = value.split_once(':').unwrap_or((&value, ""));
        let (codec, default_errors) = if name.is_empty() {
            (lookup(locale.default_text_encoding()), locale_errors)
        } else {
            (lookup(name), "strict")
        };
        Settings {
            codec,
            locale,
            filesystem_codec: OnceLock::new(),
            errors: if errors.is_empty() {
                default_errors.into()
            } else {
                errors.to_owned().into()
            },
        }
    })
}

/// Publish locale coercion only in native main, before the program starts workers.
pub(super) fn initialize(isolated: bool, utf8: Option<bool>) {
    static START: Once = Once::new();
    let settings = settings(isolated, utf8);
    START.call_once(|| {
        if let Some(name) = &settings.locale.coerced_ctype {
            // SAFETY: both interpreter entry points initialize before running user code
            // or starting threads. Do not mutate the environment from lazy settings reads.
            unsafe { std::env::set_var("LC_CTYPE", name) };
            with_process_locale(|| {
                // SAFETY: the locale lock serializes this startup update, and the
                // static empty C string selects the environment for all categories.
                unsafe { libc::setlocale(libc::LC_ALL, c"".as_ptr()) };
            });
        }
    });
}

fn lookup(name: &str) -> Codec {
    Codec::lookup(name).unwrap_or_else(|_| fatal(&format!("LookupError: unknown encoding: {name}")))
}

fn fatal(message: &str) -> ! {
    let _ = writeln!(io::stderr().lock(), "{message}");
    std::process::exit(1);
}

fn default_encoding(isolated: bool, utf8: Option<bool>) -> (Locale, &'static str) {
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|key| std::env::var_os(key).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "C".into());
    // Select LC_CTYPE and read its codeset under the same lock. Probing with a
    // temporary locale first would load the same locale data twice at startup.
    let (coerced_ctype, codeset, legacy) = locked_locale(|| {
        let charset = install_ctype(&locale);
        let c_locale = locale == "C" || charset.is_none();
        let legacy = c_locale || locale == "POSIX";
        let coerce = (c_locale || (cfg!(target_os = "linux") && locale == "POSIX"))
            && std::env::var_os("LC_ALL").is_none_or(|s| s.is_empty())
            && (isolated || std::env::var("PYTHONCOERCECLOCALE").as_deref() != Ok("0"));
        if coerce {
            for name in ["C.UTF-8", "C.utf8", "UTF-8"] {
                if let Some(codeset) = install_ctype(name) {
                    return (Some(OsString::from(name)), codeset, legacy);
                }
            }
        }
        let codeset = charset
            .or_else(|| install_ctype("C"))
            .unwrap_or_else(|| "utf-8".to_owned());
        (None, codeset, legacy)
    });
    let utf8_mode = utf8.unwrap_or(legacy);
    let errors =
        if utf8_mode || legacy || matches!(locale.to_str(), Some("C.UTF-8" | "C.utf8" | "UTF-8")) {
            "surrogateescape"
        } else {
            "strict"
        };
    (
        Locale {
            coerced_ctype,
            codeset,
            utf8_mode,
        },
        errors,
    )
}

/// Install the startup character locale and copy its codeset while holding the locale lock.
fn install_ctype(name: impl AsRef<OsStr>) -> Option<String> {
    unsafe extern "C" {
        fn imre_use_process_locale() -> libc::locale_t;
    }
    let name = CString::new(name.as_ref().as_bytes()).ok()?;
    // SAFETY: the caller holds the locale lock and the name lives through setlocale.
    if unsafe { libc::setlocale(libc::LC_CTYPE, name.as_ptr()) }.is_null() {
        return None;
    }
    // Native callers may have installed a private thread locale. Copy the process
    // codeset before restoring it, since uselocale can invalidate libc's pointer.
    // SAFETY: the saved handle belongs to this thread and is restored below.
    unsafe {
        let previous = imre_use_process_locale();
        if previous.is_null() {
            return None;
        }
        let codeset = libc::nl_langinfo(libc::CODESET);
        let codeset = (!codeset.is_null())
            .then(|| CStr::from_ptr(codeset).to_str().ok())
            .flatten()
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        libc::uselocale(previous);
        codeset
    }
}

fn locked_locale<T>(operation: impl FnOnce() -> T) -> T {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    operation()
}

/// Serialize process-locale queries and consumers with locale changes.
pub(crate) fn with_process_locale<T>(operation: impl FnOnce() -> T) -> T {
    settings(false, None);
    locked_locale(operation)
}

fn current_codeset() -> String {
    // SAFETY: the caller holds the process-locale lock while copying libc's storage.
    let name = unsafe { libc::nl_langinfo(libc::CODESET) };
    if name.is_null() {
        return "utf-8".to_owned();
    }
    // SAFETY: the non-null NUL-terminated encoding name remains valid under the lock.
    let name = unsafe { CStr::from_ptr(name) };
    if name.to_bytes().is_empty() {
        "utf-8".to_owned()
    } else {
        name.to_string_lossy().into_owned()
    }
}

/// Consume libc's errno message while the active locale and message storage are stable.
pub(crate) fn with_errno_message<T>(
    code: i32,
    consume: impl FnOnce(&CStr) -> crate::Result<T>,
) -> crate::Result<T> {
    with_process_locale(|| {
        // SAFETY: strerror accepts any C int and returns a borrowed, terminated message or null.
        let message = unsafe { libc::strerror(code) };
        if message.is_null() {
            return Err(crate::Error::new(
                crate::Kind::ValueError,
                "strerror() argument out of range",
            ));
        }
        // SAFETY: consume borrows the message only for the duration of this locked call.
        consume(unsafe { CStr::from_ptr(message) })
    })
}

/// Decode the errno message using the active locale and CPython's surrogateescape policy.
pub(crate) fn strerror(code: i32) -> crate::Result<Vec<u32>> {
    with_errno_message(code, |message| decode_locale_points(message, true))
}

/// Decode a C string using the active character locale, while holding the locale lock.
fn decode_locale_points(value: &CStr, surrogateescape: bool) -> crate::Result<Vec<u32>> {
    unsafe extern "C" {
        fn imre_decode_locale_name(
            name: *const libc::c_char,
            length: usize,
            points: *mut u32,
            count: *mut usize,
            surrogateescape: libc::c_int,
        ) -> usize;
    }
    let bytes = value.to_bytes();
    let mut points = vec![0; bytes.len()];
    let mut count = 0;
    // SAFETY: name is NUL-terminated; each decoded scalar uses at least one input
    // byte. The C helper owns its mbstate_t and validates scalars under the locale lock.
    let start = unsafe {
        imre_decode_locale_name(
            value.as_ptr(),
            bytes.len(),
            points.as_mut_ptr(),
            &mut count,
            i32::from(surrogateescape),
        )
    };
    if start == bytes.len() {
        points.truncate(count);
        return Ok(points);
    }
    let byte = bytes[start];
    Err(crate::Error::unicode_decode(
        "locale",
        crate::BytesOwner::new(bytes.to_vec()),
        start..start + 1,
        "decoding error",
        format!(
            "'locale' codec can't decode byte 0x{byte:02x} in position {start}: decoding error"
        ),
    ))
}

fn decode_locale(value: &CStr) -> crate::Result<String> {
    Ok(decode_locale_points(value, false)?
        .into_iter()
        .map(|point| char::from_u32(point).expect("strict locale decoder emits scalar values"))
        .collect())
}

/// Copy and decode the selected category before another change can invalidate its name.
pub(crate) fn set_locale(
    category: libc::c_int,
    name: Option<&CStr>,
) -> Option<crate::Result<String>> {
    with_process_locale(|| {
        // SAFETY: a null name queries the category, otherwise the CString is live.
        let value =
            unsafe { libc::setlocale(category, name.map_or(std::ptr::null(), CStr::as_ptr)) };
        if value.is_null() {
            return None;
        }
        // SAFETY: a successful setlocale returns a NUL-terminated name.
        let value = unsafe { CStr::from_ptr(value) };
        Some(decode_locale(value))
    })
}

/// Use the selected character locale on this thread and restore the previous locale.
fn with_ctype_locale<T>(name: impl AsRef<OsStr>, op: impl FnOnce() -> T) -> Option<T> {
    let name = CString::new(name.as_ref().as_bytes()).ok()?;
    // SAFETY: the locale handle is owned here. Only this thread selects it, the
    // callback runs while it is live, and the previous locale is restored.
    unsafe {
        let local = libc::newlocale(libc::LC_CTYPE_MASK, name.as_ptr(), std::ptr::null_mut());
        if local.is_null() {
            return None;
        }
        let previous = libc::uselocale(local);
        if previous.is_null() {
            libc::freelocale(local);
            return None;
        }
        let result = op();
        libc::uselocale(previous);
        libc::freelocale(local);
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{Codec, current_codeset, decode_locale, locked_locale, with_ctype_locale};

    #[test]
    fn locale_decoder_reports_the_first_invalid_character() {
        let cases = [
            (c"abc\xf4\x90\x80\x80abc", 3),
            (c"a\xf4\x90\x80\x80\xff", 1),
            (c"xx\xe2\x82", 2),
        ];
        let check = || {
            for (name, start) in cases {
                let error = decode_locale(name).unwrap_err();
                let args = error.decode_args().expect("UnicodeDecodeError");
                assert_eq!(args.encoding, "locale");
                assert_eq!(args.object, name.to_bytes());
                assert_eq!((args.start, args.end), (start, start + 1));
            }
        };
        with_ctype_locale("C", || {
            #[cfg(target_vendor = "apple")]
            for (name, _) in cases {
                let expected: String = name.to_bytes().iter().copied().map(char::from).collect();
                assert_eq!(decode_locale(name).ok().unwrap(), expected);
            }
            #[cfg(not(target_vendor = "apple"))]
            check();
        })
        .expect("C character locale");
        let utf8_locale = ["C.UTF-8", "C.utf8", "UTF-8", "en_US.UTF-8"]
            .into_iter()
            .find(|name| {
                with_ctype_locale(name, || {
                    if !matches!(
                        Codec::lookup(&locked_locale(current_codeset)),
                        Ok(Codec::Utf8 { signature: false })
                    ) {
                        return false;
                    }
                    check();
                    true
                })
                .unwrap_or(false)
            });
        assert!(utf8_locale.is_some(), "required UTF-8 character locale");
    }
}
