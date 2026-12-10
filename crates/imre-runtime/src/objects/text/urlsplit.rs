//! The five URL fields preserve their original spelling except for the explicit scheme.
use super::super::bytes;
use super::super::exceptions::{Error, Kind, Result, finish, string_repr};
use super::url_data as data;
use crate::Word;
use crate::{Bytes, BytesOwner, Int, Str};
use std::{
    borrow::Cow,
    ffi::c_void,
    net::{Ipv4Addr, Ipv6Addr},
};

fn invalid(message: impl Into<String>) -> Error {
    Error::new(Kind::ValueError, message.into())
}

unsafe fn decoded<'a>(word: *const c_void, is_bytes: bool) -> Result<&'a str> {
    // SAFETY: The caller supplies the matching rooted layout for this borrow.
    let raw = unsafe { data(word, is_bytes) };
    if is_bytes && let Some(i) = raw.iter().position(|b| !b.is_ascii()) {
        return Err(bytes::ascii_decode_error(raw, i));
    }
    // SAFETY: bytes were checked for ASCII; string storage is UTF-8.
    Ok(unsafe { std::str::from_utf8_unchecked(raw) })
}

fn owned(value: &str, is_bytes: bool) -> Result<Word> {
    if is_bytes {
        Ok(BytesOwner::into_raw(bytes::owned_input(value.as_bytes())?) as Word)
    } else {
        Ok(
            crate::checked_owned_str(Str::try_new(value).map_err(|_| Error::memory_error())?)?
                as Word,
        )
    }
}

fn copy_text(value: &str) -> Result<String> {
    let mut text = String::new();
    text.try_reserve_exact(value.len())
        .map_err(|_| Error::allocation())?;
    text.push_str(value);
    Ok(text)
}

fn clean(value: &str, scheme: bool) -> Result<Cow<'_, str>> {
    let c0 = |c: char| c <= ' ';
    let value = if scheme {
        value.trim_matches(c0)
    } else {
        value.trim_start_matches(c0)
    };
    if value.contains(['\t', '\n', '\r']) {
        let mut cleaned = copy_text(value)?;
        cleaned.retain(|ch| !matches!(ch, '\t' | '\n' | '\r'));
        Ok(Cow::Owned(cleaned))
    } else {
        Ok(Cow::Borrowed(value))
    }
}

/// Validate an authority shared by the typed and boxed URL parsers.
pub(crate) fn check_netloc(netloc: &str) -> Result<()> {
    match (netloc.contains('['), netloc.contains(']')) {
        (true, false) | (false, true) => return Err(invalid("Invalid IPv6 URL")),
        (true, true) => {
            let hostport = netloc.rsplit('@').next().unwrap();
            let host = if let Some((prefix, rest)) = hostport.split_once('[') {
                let (host, suffix) = rest.split_once(']').unwrap_or((rest, ""));
                if !prefix.is_empty() || (!suffix.is_empty() && !suffix.starts_with(':')) {
                    return Err(invalid("Invalid IPv6 URL"));
                }
                host
            } else {
                hostport.split(':').next().unwrap()
            };
            if let Some(future) = host.strip_prefix('v') {
                if !future.split_once('.').is_some_and(|(v, rest)| {
                    !v.is_empty() && v.bytes().all(|b| b.is_ascii_hexdigit()) && !rest.is_empty()
                }) {
                    return Err(invalid("IPvFuture address is invalid"));
                }
            } else if host.parse::<Ipv4Addr>().is_ok() {
                return Err(invalid("An IPv4 address cannot be in brackets"));
            } else {
                let (ip, scope) = host
                    .split_once('%')
                    .map_or((host, None), |(ip, zone)| (ip, Some(zone)));
                if ip.parse::<Ipv6Addr>().is_err()
                    || scope.is_some_and(|z| z.is_empty() || z.contains('%'))
                {
                    return Err(invalid(format!(
                        "{} does not appear to be an IPv4 or IPv6 address",
                        string_repr(host)
                    )));
                }
            }
        }
        _ => {}
    }
    // The non-ASCII Unicode 16 characters whose NFKC introduces /?#@:.
    // No canonical composition consumes any of those five ASCII characters.
    // Existing delimiters in the authority are allowed. See test_urlsplit_normalization.
    if netloc.chars().any(|c| {
        matches!(
            c,
            '\u{2047}'
                ..='\u{2049}'
                    | '\u{2100}'
                    | '\u{2101}'
                    | '\u{2105}'
                    | '\u{2106}'
                    | '\u{2a74}'
                    | '\u{fe13}'
                    | '\u{fe16}'
                    | '\u{fe55}'
                    | '\u{fe56}'
                    | '\u{fe5f}'
                    | '\u{fe6b}'
                    | '\u{ff03}'
                    | '\u{ff0f}'
                    | '\u{ff1a}'
                    | '\u{ff1f}'
                    | '\u{ff20}'
        )
    }) {
        return Err(invalid(format!(
            "netloc '{netloc}' contains invalid characters under NFKC normalization"
        )));
    }
    Ok(())
}

struct Parts<'a> {
    scheme: Cow<'a, str>,
    netloc: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

fn split<'a>(mut url: &'a str, default_scheme: &'a str, fragments: bool) -> Result<Parts<'a>> {
    let mut scheme = Cow::Borrowed(default_scheme);
    if let Some((prefix, rest)) = url.split_once(':')
        && prefix
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        && prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
    {
        let mut lower = copy_text(prefix)?;
        lower.make_ascii_lowercase();
        scheme = Cow::Owned(lower);
        url = rest;
    }
    let netloc = if let Some(rest) = url.strip_prefix("//") {
        let (authority, remainder) =
            rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        url = remainder;
        check_netloc(authority)?;
        Some(authority)
    } else {
        None
    };
    let (url, fragment) = if fragments {
        url.split_once('#')
            .map_or((url, None), |(u, f)| (u, Some(f)))
    } else {
        (url, None)
    };
    let (path, query) = url
        .split_once('?')
        .map_or((url, None), |(p, q)| (p, Some(q)));
    Ok(Parts {
        scheme,
        netloc,
        path,
        query,
        fragment,
    })
}

/// Borrow the five cleaned fields until the caller has copied them to its result.
pub(crate) fn with_split_fields<T>(
    url: &str,
    scheme: &str,
    fragments: bool,
    store: impl FnOnce([&str; 5]) -> Result<T>,
) -> Result<T> {
    let url = clean(url, false)?;
    let scheme = clean(scheme, true)?;
    let parts = split(&url, &scheme, fragments)?;
    store([
        parts.scheme.as_ref(),
        parts.netloc.unwrap_or_default(),
        parts.path,
        parts.query.unwrap_or_default(),
        parts.fragment.unwrap_or_default(),
    ])
}

/// # Safety
/// Both input pointers match their flags and stay rooted. The output is a
/// zero-initialized five-field record; its caller owns any fields written before an error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_url_split(
    url: *const c_void,
    is_bytes: i32,
    scheme: *const c_void,
    scheme_bytes: i32,
    fragments: i32,
    out: *mut Word,
) {
    let (is_bytes, scheme_bytes) = (is_bytes != 0, scheme_bytes != 0);
    finish(
        (|| {
            // SAFETY: The scheme remains rooted with the layout identified by scheme_bytes.
            if is_bytes != scheme_bytes && !unsafe { data(scheme, scheme_bytes) }.is_empty() {
                return Err(Error::new(
                    Kind::TypeError,
                    "Cannot mix str and non-str arguments",
                ));
            }
            // SAFETY: The generated caller roots the URL through the allocation of its result.
            let url = unsafe { decoded(url, is_bytes)? };
            if !is_bytes && scheme_bytes {
                return Err(Error::new(
                    Kind::TypeError,
                    "a bytes-like object is required, not 'str'",
                ));
            }
            // SAFETY: The scheme remains rooted until the fields have been copied.
            let scheme = unsafe { decoded(scheme, scheme_bytes)? };
            with_split_fields(url, scheme, fragments != 0, |fields| {
                for (i, field) in fields.into_iter().enumerate() {
                    // SAFETY: split returns exactly five fields, each written once to the zeroed record.
                    unsafe { out.add(i).write(owned(field, is_bytes)?) };
                }
                Ok(())
            })
        })(),
        (),
    );
}

fn port(word: &[u8], is_bytes: bool) -> Result<u16> {
    if !word.iter().all(u8::is_ascii_digit) {
        let mut repr = String::new();
        if is_bytes {
            bytes::write_repr(&mut repr, word);
        } else {
            repr = string_repr(std::str::from_utf8(word).unwrap()).to_string();
        }
        return Err(invalid(format!(
            "Port could not be cast to integer value as {repr}"
        )));
    }
    let number = std::str::from_utf8(word).unwrap().trim_start_matches('0');
    if !crate::integer_text::decimal_digits_allowed(word.len()) {
        return Err(invalid(format!(
            "Exceeds the limit ({} digits) for integer string conversion: value has {} digits; use sys.set_int_max_str_digits() to increase the limit",
            crate::integer_text::decimal_digit_limit(),
            word.len()
        )));
    }
    let n = if number.is_empty() {
        0
    } else {
        number
            .parse::<u16>()
            .map_err(|_| invalid("Port out of range 0-65535"))?
    };
    Ok(n)
}

fn partition(input: &[u8], sep: u8) -> (&[u8], Option<&[u8]>) {
    input
        .iter()
        .position(|&b| b == sep)
        .map_or((input, None), |i| (&input[..i], Some(&input[i + 1..])))
}

pub(crate) enum NetlocValue<'a> {
    Text(Cow<'a, [u8]>),
    Port(u16),
}

/// Read a derived authority field. Port validation happens only on access.
pub(crate) fn netloc_property(
    netloc: super::UrlInput<'_>,
    property: u32,
) -> Result<Option<NetlocValue<'_>>> {
    let is_bytes = matches!(netloc, super::UrlInput::Bytes(_));
    let netloc = netloc.as_bytes();
    let (info, host) = netloc
        .iter()
        .rposition(|&b| b == b'@')
        .map_or((None, netloc), |i| (Some(&netloc[..i]), &netloc[i + 1..]));
    if property <= 1 {
        return Ok(info
            .and_then(|info| {
                let (user, pass) = partition(info, b':');
                if property == 0 { Some(user) } else { pass }
            })
            .map(|s| NetlocValue::Text(Cow::Borrowed(s))));
    }
    let (hostname, port_bytes) = if let Some(bracketed) = partition(host, b'[').1 {
        let (name, suffix) = partition(bracketed, b']');
        (name, suffix.and_then(|s| partition(s, b':').1))
    } else {
        partition(host, b':')
    };
    if property == 3 {
        return port_bytes
            .filter(|p| !p.is_empty())
            .map(|p| port(p, is_bytes).map(NetlocValue::Port))
            .transpose();
    }
    debug_assert_eq!(property, 2);
    if hostname.is_empty() {
        return Ok(None);
    }
    let (name, zone) = partition(hostname, b'%');
    let lower = if is_bytes {
        let mut lower = Vec::new();
        lower
            .try_reserve_exact(hostname.len())
            .map_err(|_| Error::allocation())?;
        lower.extend_from_slice(hostname);
        lower[..name.len()].make_ascii_lowercase();
        lower
    } else {
        let mut lower = super::case_map(std::str::from_utf8(name).unwrap(), super::Case::Lower)?;
        if let Some(zone) = zone {
            lower
                .try_reserve(1 + zone.len())
                .map_err(|_| Error::allocation())?;
            lower.push('%');
            lower.push_str(std::str::from_utf8(zone).unwrap());
        }
        lower.into_string().into_bytes()
    };
    Ok(Some(NetlocValue::Text(Cow::Owned(lower))))
}

/// # Safety
/// The authority is rooted and has the layout selected by the flag. The optional
/// result is a nullable owned string/bytes pointer or a tagged port integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_url_property(
    netloc: *const c_void,
    is_bytes: i32,
    property: u32,
) -> Word {
    // SAFETY: The compiler projects the rooted netloc field with its known layout.
    let netloc = unsafe {
        if is_bytes != 0 {
            super::UrlInput::Bytes(data(netloc, true))
        } else {
            super::UrlInput::Text(&*netloc.cast::<Str>())
        }
    };
    finish(
        netloc_property(netloc, property).and_then(|value| match value {
            None => Ok(0),
            Some(NetlocValue::Port(n)) => Ok(Int::from(i64::from(n)).into_raw()),
            Some(NetlocValue::Text(v)) if is_bytes != 0 => {
                Ok(BytesOwner::into_raw(bytes::owned_input(&v)?) as Word)
            }
            Some(NetlocValue::Text(v)) => owned(std::str::from_utf8(&v).unwrap(), false),
        }),
        0,
    )
}

/// # Safety
/// The input is a rooted five-field result of the receiver's declared type. The
/// fresh output record owns initialized fields on both normal and exception exits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_url_transcode(
    input: *const Word,
    encode: i32,
    encoding: *const Str,
    errors: *const Str,
    out: *mut Word,
) {
    use super::super::codecs::{Codec, encoded_bytes};
    // SAFETY: Both bound keyword or positional arguments have exact string types.
    let (encoding, errors) = unsafe { (&*encoding, &*errors) };
    finish(
        (|| {
            if encoding.contains('\0') || errors.contains('\0') {
                return Err(invalid("embedded null character"));
            }
            let codec = Codec::lookup(encoding)?;
            for i in 0..5 {
                // SAFETY: each source word is still rooted by the input record.
                let word = unsafe { *input.add(i) };
                let converted = if encode != 0 {
                    // SAFETY: encode is emitted only for the five string fields of SplitResult.
                    let text = unsafe { &*(word as *const Str) };
                    let data = codec.encode(text, Some(errors), || {
                        // SAFETY: The input result keeps this string alive if the codec needs an error owner.
                        Ok(unsafe { crate::StrOwner::acquire_word(word) })
                    })?;
                    encoded_bytes(data)? as Word
                } else {
                    // SAFETY: decode is emitted only for the five byte fields of SplitResultBytes.
                    let data = unsafe { &*(word as *const Bytes) };
                    let text = codec.decode(data, Some(errors))?;
                    crate::checked_owned_str(text.into())? as Word
                };
                // SAFETY: The five-slot output receives a new owned word exactly once per iteration.
                unsafe { out.add(i).write(converted) };
            }
            Ok(())
        })(),
        (),
    );
}

/// CPython's initial `urllib.parse.uses_netloc` list, in public iteration order.
pub(crate) const USES_NETLOC: &[&str] = &[
    "",
    "ftp",
    "http",
    "gopher",
    "nntp",
    "telnet",
    "imap",
    "wais",
    "file",
    "mms",
    "https",
    "shttp",
    "snews",
    "prospero",
    "rtsp",
    "rtsps",
    "rtspu",
    "rsync",
    "svn",
    "svn+ssh",
    "sftp",
    "nfs",
    "git",
    "git+ssh",
    "ws",
    "wss",
    "itms-services",
];

fn uses_netloc(scheme: &str) -> bool {
    USES_NETLOC.contains(&scheme)
}

fn unsplit(
    scheme: &str,
    netloc: Option<&str>,
    path: &str,
    query: Option<&str>,
    fragment: Option<&str>,
) -> Result<String> {
    let mut text = String::new();
    let size = [
        scheme,
        netloc.unwrap_or_default(),
        path,
        query.unwrap_or_default(),
        fragment.unwrap_or_default(),
    ]
    .iter()
    .try_fold(6usize, |sum, field| sum.checked_add(field.len()))
    .ok_or_else(Error::allocation)?;
    text.try_reserve_exact(size)
        .map_err(|_| Error::allocation())?;
    if !scheme.is_empty() {
        text.push_str(scheme);
        text.push(':');
    }
    if let Some(netloc) = netloc {
        text.push_str("//");
        text.push_str(netloc);
        if !path.is_empty() && !path.starts_with('/') {
            text.push('/');
        }
    } else if path.starts_with("//") {
        text.push_str("//");
    }
    text.push_str(path);
    if let Some(query) = query {
        text.push('?');
        text.push_str(query);
    }
    if let Some(fragment) = fragment {
        text.push('#');
        text.push_str(fragment);
    }
    Ok(text)
}

/// Recombine the five public split fields, omitting empty query and fragment delimiters.
pub(crate) fn join_fields(fields: [&str; 5], scheme_uses_netloc: bool) -> Result<String> {
    let [scheme, netloc, path, query, fragment] = fields;
    join_parse_fields(
        [scheme, netloc, path, "", query, fragment],
        scheme_uses_netloc,
    )
}

/// The presence of an empty authority is decided before restoring path parameters.
pub(crate) fn join_parse_fields(fields: [&str; 6], scheme_uses_netloc: bool) -> Result<String> {
    let [scheme, netloc, path, params, query, fragment] = fields;
    let netloc = (!netloc.is_empty()
        || (scheme_uses_netloc
            && !scheme.is_empty()
            && (path.is_empty() || path.starts_with('/'))))
    .then_some(netloc);
    let with_params;
    let path = if params.is_empty() {
        path
    } else {
        with_params = format!("{path};{params}");
        &with_params
    };
    unsplit(
        scheme,
        netloc,
        path,
        (!query.is_empty()).then_some(query),
        (!fragment.is_empty()).then_some(fragment),
    )
}

pub(crate) mod join;

/// # Safety
/// The rooted record has five fields of the same string/bytes layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_url_geturl(
    result: *const crate::Word,
    is_bytes: i32,
) -> *const c_void {
    let is_bytes = is_bytes != 0;
    finish(
        (|| {
            let mut fields = [""; 5];
            for (i, field) in fields.iter_mut().enumerate() {
                // SAFETY: The source has five live same-layout fields throughout reconstruction.
                *field = unsafe { decoded(*result.add(i).cast::<*const c_void>(), is_bytes)? };
            }
            let text = join_fields(fields, uses_netloc(fields[0]))?;
            Ok(owned(&text, is_bytes)? as *const c_void)
        })(),
        std::ptr::null(),
    )
}

/// Schemes whose last path segment may carry `;parameters`.
const USES_PARAMS: &[&str] = &[
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu", "sip",
    "sips", "mms", "sftp", "tel",
];

/// Separate the parameters of the last path segment, as urllib.parse._splitparams does.
fn split_params<'a>(scheme: &str, path: &'a str) -> (&'a str, &'a str) {
    if !USES_PARAMS.contains(&scheme) {
        return (path, "");
    }
    let from = path.rfind('/').unwrap_or(0);
    match path[from..].find(';') {
        Some(offset) => (&path[..from + offset], &path[from + offset + 1..]),
        None => (path, ""),
    }
}

fn with_parse_fields<T>(
    url: &str,
    scheme: &str,
    fragments: bool,
    store: impl FnOnce([&str; 6]) -> Result<T>,
) -> Result<T> {
    with_split_fields(url, scheme, fragments, |[scheme, netloc, path, query, fragment]| {
        let (path, params) = split_params(scheme, path);
        store([scheme, netloc, path, params, query, fragment])
    })
}

/// urllib.parse.urlparse into a zero-initialized six-field record.
///
/// # Safety
/// Both input pointers match their flags and stay rooted. The caller owns any
/// fields written before an error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_net_url_parse(
    url: *const c_void,
    is_bytes: i32,
    scheme: *const c_void,
    scheme_bytes: i32,
    fragments: i32,
    out: *mut Word,
) {
    let (is_bytes, scheme_bytes) = (is_bytes != 0, scheme_bytes != 0);
    finish(
        (|| {
            // SAFETY: The scheme remains rooted with the layout identified by scheme_bytes.
            if is_bytes != scheme_bytes && !unsafe { data(scheme, scheme_bytes) }.is_empty() {
                return Err(Error::new(
                    Kind::TypeError,
                    "Cannot mix str and non-str arguments",
                ));
            }
            // SAFETY: The generated caller roots the URL through the allocation of its result.
            let url = unsafe { decoded(url, is_bytes)? };
            if !is_bytes && scheme_bytes {
                return Err(Error::new(
                    Kind::TypeError,
                    "a bytes-like object is required, not 'str'",
                ));
            }
            // SAFETY: The scheme remains rooted until the fields have been copied.
            let scheme = unsafe { decoded(scheme, scheme_bytes)? };
            with_parse_fields(url, scheme, fragments != 0, |fields| {
                for (i, field) in fields.into_iter().enumerate() {
                    // SAFETY: each of the six fields is written once to the zeroed record.
                    unsafe { out.add(i).write(owned(field, is_bytes)?) };
                }
                Ok(())
            })
        })(),
        (),
    );
}

/// urllib.parse.urlunparse for a record of six same-layout fields.
///
/// # Safety
/// The rooted record has six fields of the string or bytes layout named by the flag.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_net_url_unparse(
    result: *const *const c_void,
    is_bytes: i32,
) -> *const c_void {
    let is_bytes = is_bytes != 0;
    finish(
        (|| {
            let mut fields = [""; 6];
            for (i, field) in fields.iter_mut().enumerate() {
                // SAFETY: The source has six live same-layout fields throughout reconstruction.
                *field = unsafe { decoded(*result.add(i), is_bytes)? };
            }
            let text = join_parse_fields(fields, uses_netloc(fields[0]))?;
            Ok(owned(&text, is_bytes)? as *const c_void)
        })(),
        std::ptr::null(),
    )
}

/// urllib.parse.urldefrag into a zero-initialized (url, fragment) record.
///
/// # Safety
/// The input pointer matches its flag and stays rooted. The caller owns any
/// field written before an error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_net_url_defrag(url: *const c_void, is_bytes: i32, out: *mut Word) {
    let is_bytes = is_bytes != 0;
    finish(
        (|| {
            // SAFETY: The generated caller roots the URL through the allocation of its result.
            let url = unsafe { decoded(url, is_bytes)? };
            let (defragmented, fragment) = if url.contains('#') {
                // Like urlsplit and _urlunsplit: an empty authority, query or
                // parameter that is present in the URL stays in the result.
                let url = clean(url, false)?;
                let parts = split(&url, "", true)?;
                let text = unsplit(&parts.scheme, parts.netloc, parts.path, parts.query, None)?;
                (text, copy_text(parts.fragment.unwrap_or_default())?)
            } else {
                (copy_text(url)?, String::new())
            };
            // SAFETY: both fields are written once to the zeroed record.
            unsafe {
                out.write(owned(&defragmented, is_bytes)?);
                out.add(1).write(owned(&fragment, is_bytes)?);
            }
            Ok(())
        })(),
        (),
    );
}
