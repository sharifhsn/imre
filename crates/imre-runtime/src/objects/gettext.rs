//! POSIX gettext with two explicitly supported plural rules. No setlocale, native libintl state or directory enumeration.
use super::{
    Str, StrOwner, args,
    exceptions::{Error, Kind, Result},
    finish, processes,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Catalog {
    plain: HashMap<String, StrOwner>,
    forms: HashMap<String, Vec<StrOwner>>,
    zero_form: bool,
}

#[derive(Clone, Copy)]
enum Count {
    Zero,
    One,
    Other,
}

impl Catalog {
    fn find(&self, key: &str, count: Option<Count>) -> Option<&StrOwner> {
        // gettext prefers the plain entry, then the plural entry for one.
        // ngettext never consults the plain entry.
        if count.is_none()
            && let Some(value) = self.plain.get(key)
        {
            return Some(value);
        }
        let index = match (self.zero_form, count.unwrap_or(Count::One)) {
            (false, Count::One) | (true, Count::Zero) => 0,
            (true, Count::Other) => 2,
            _ => 1,
        };
        self.forms.get(key)?.get(index)
    }
}

struct State {
    domain: StrOwner,
    dirs: HashMap<String, StrOwner>,
    catalogs: HashMap<PathBuf, Catalog>,
}
fn string(s: &str) -> StrOwner {
    StrOwner::new(Str::new(s))
}
thread_local! {
    static STATE: RefCell<State> = RefCell::new(State {
        domain: string("messages"), dirs: HashMap::new(), catalogs: HashMap::new()
    });
}
fn unsupported() -> Error {
    Error::new(
        Kind::NotImplementedError,
        "unsupported gettext catalog, domain or locale",
    )
}

fn directory(state: &State, domain: &str, prefix: &str) -> Result<StrOwner> {
    if let Some(dir) = state.dirs.get(domain) {
        return Ok(dir.clone());
    }
    let root = if !prefix.is_empty() {
        PathBuf::from(prefix)
    } else {
        // Standalone builds use Imre's selected interpreter. Never launch it.
        let exe = PathBuf::from(args::python_executable_text())
            .canonicalize()
            .map_err(|_| unsupported())?;
        let bin = exe
            .parent()
            .filter(|p| p.ends_with("bin"))
            .ok_or_else(unsupported)?;
        let root = bin.parent().ok_or_else(unsupported)?;
        if root.join("pyvenv.cfg").exists() || bin.join("pyvenv.cfg").exists() {
            return Err(unsupported());
        }
        root.to_owned()
    };
    Ok(string(
        root.join("share/locale").to_str().ok_or_else(unsupported)?,
    ))
}

// Generated from CPython 3.14.5 locale.normalize for this exact input grammar.
fn expand(tag: &str, names: &mut Vec<String>) -> Result<()> {
    let base = tag.strip_suffix(".UTF-8").unwrap_or(tag).as_bytes();
    let valid = matches!(
        base,
        [b'a'..=b'z', b'a'..=b'z'] | [b'a'..=b'z', b'a'..=b'z', b'_', b'A'..=b'Z', b'A'..=b'Z']
    );
    if !valid && !matches!(tag, "C" | "C.UTF-8" | "C.utf8" | "POSIX") {
        return Err(unsupported());
    }
    let norm = include_str!("gettext_aliases.txt")
        .lines()
        .filter_map(|s| s.split_once(' '))
        .find(|(k, _)| *k == tag)
        .map_or(tag, |(_, v)| v);
    let split = |s: &str, sep: char| s.find(sep).unwrap_or(s.len());
    let (head, modifier) = norm.split_at(split(norm, '@'));
    let (head, encoding) = head.split_at(split(head, '.'));
    let (language, territory) = head.split_at(split(head, '_'));
    for mask in (0..8).rev() {
        let mut variant = language.to_owned();
        for (bit, part) in [(2, territory), (1, encoding), (4, modifier)] {
            if mask & bit != 0 {
                variant.push_str(part);
            }
        }
        if !names.contains(&variant) {
            names.push(variant);
        }
    }
    Ok(())
}

fn languages() -> Result<Vec<String>> {
    let mut names = Vec::new();
    for var in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(raw) = processes::with_environment_value(var.as_bytes(), |s| s.to_vec())
            .filter(|s| !s.is_empty())
        {
            let text = std::str::from_utf8(&raw).map_err(|_| unsupported())?;
            for tag in text.split(':') {
                expand(tag, &mut names)?;
                if names.iter().any(|s| s == "C") {
                    break;
                }
            }
            break;
        }
    }
    Ok(names)
}

// Read revision zero GNU MO descriptors, checking every byte range before use.
fn parse(data: &[u8]) -> Result<Catalog> {
    let little = match data.get(..4) {
        Some([0xde, 0x12, 0x04, 0x95]) => true,
        Some([0x95, 0x04, 0x12, 0xde]) => false,
        _ => return Err(unsupported()),
    };
    let word = |i: usize| -> Result<usize> {
        let b = data
            .get(i..)
            .and_then(|s| s.first_chunk::<4>())
            .ok_or_else(unsupported)?;
        Ok(if little {
            u32::from_le_bytes(*b)
        } else {
            u32::from_be_bytes(*b)
        } as usize)
    };
    let n = word(8)?;
    if word(4)? != 0 || n > 65536 {
        return Err(unsupported());
    }
    let table = |start: usize| -> Result<&[u8]> {
        data.get(word(start)?..)
            .and_then(|s| s.get(..8 * n))
            .ok_or_else(unsupported)
    };
    table(12)?;
    table(16)?;
    let item = |start: usize, i: usize| -> Result<&str> {
        let p = word(start)? + 8 * i;
        let len = word(p)?;
        let bytes = data
            .get(word(p + 4)?..)
            .filter(|s| s.get(len) == Some(&0))
            .and_then(|s| s.get(..len))
            .ok_or_else(unsupported)?;
        std::str::from_utf8(bytes).map_err(|_| unsupported())
    };
    let mut map = Catalog::default();
    let mut utf8 = false;
    for i in 0..n {
        let id = item(12, i)?;
        let text = item(16, i)?;
        if id.is_empty() {
            for line in text.lines() {
                if let Some((key, value)) = line.split_once(':') {
                    if key.trim().eq_ignore_ascii_case("content-type") {
                        let (_, charset) = value.split_once("charset=").ok_or_else(unsupported)?;
                        utf8 = charset.trim().eq_ignore_ascii_case("UTF-8");
                        if !utf8 && !charset.trim().eq_ignore_ascii_case("ASCII") {
                            return Err(unsupported());
                        }
                    }
                    if key.trim().eq_ignore_ascii_case("plural-forms") {
                        map.zero_form = match value.trim() {
                            "nplurals=2; plural=(n != 1);" | "nplurals=2; plural=n != 1;" => false,
                            "nplurals=3; plural=(n == 0 ? 0 : n == 1 ? 1 : 2);" => true,
                            _ => {
                                return Err(Error::new(
                                    Kind::NotImplementedError,
                                    "unsupported gettext Plural-Forms",
                                ));
                            }
                        };
                    }
                }
            }
        }
        if !utf8 && !(id.is_ascii() && text.is_ascii()) {
            return Err(unsupported());
        }
        if let Some((one, more)) = id.split_once('\0') {
            let forms: Vec<_> = text.splitn(4, '\0').map(string).collect();
            if more.contains('\0') || forms.len() > if map.zero_form { 3 } else { 2 } {
                return Err(unsupported());
            }
            map.forms.insert(one.to_owned(), forms);
        } else {
            if text.contains('\0') {
                return Err(unsupported());
            }
            map.plain.insert(id.to_owned(), string(text));
        }
    }
    Ok(map)
}

fn lookup(
    state: &mut State,
    key_text: &str,
    count: Option<Count>,
    fallback: StrOwner,
    prefix: &str,
) -> Result<StrOwner> {
    let domain = state.domain.as_str();
    if domain.contains(['/', '\0']) {
        return Err(unsupported());
    }
    let names = languages()?;
    let mut answer = None;
    for lang in names.into_iter().take_while(|s| s != "C") {
        let dir = directory(state, domain, prefix)?;
        let path = Path::new(dir.as_str())
            .join(lang)
            .join("LC_MESSAGES")
            .join(format!("{domain}.mo"));
        if !path.exists() {
            continue;
        }
        let key = std::path::absolute(&path).map_err(|_| unsupported())?;
        if !state.catalogs.contains_key(&key) {
            let Ok(file) = fs::File::open(&path) else {
                return Ok(fallback);
            };
            if !file.metadata().is_ok_and(|m| m.is_file()) {
                return Err(unsupported());
            }
            let mut buf = Vec::new();
            const LIMIT: u64 = 8 * 1024 * 1024;
            if file.take(LIMIT + 1).read_to_end(&mut buf).is_err() {
                return Ok(fallback);
            }
            if buf.len() as u64 > LIMIT {
                return Err(unsupported());
            }
            state.catalogs.insert(key.clone(), parse(&buf)?);
        }
        if answer.is_none() {
            answer = state.catalogs[&key].find(key_text, count).cloned();
        }
    }
    Ok(answer.unwrap_or(fallback))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_gettext_domain() -> *const Str {
    STATE.with_borrow(|s| StrOwner::into_raw(s.domain.clone()))
}

/// # Safety
/// All three text pointers and the tagged integer remain rooted for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_ngettext(
    one: *const Str,
    many: *const Str,
    n: usize,
    prefix: *const Str,
) -> *const Str {
    // SAFETY: the checked integer is borrowed. Values outside i64 cannot be zero or one.
    let count = match unsafe { crate::Int::borrow(n) }.to_i64() {
        Some(0) => Count::Zero,
        Some(1) => Count::One,
        _ => Count::Other,
    };
    let fallback = if matches!(count, Count::One) {
        one
    } else {
        many
    };
    // SAFETY: use the singular id for every lookup and retain the exact fallback object.
    let result = STATE.with_borrow_mut(|s| unsafe {
        lookup(
            s,
            (&*one).as_str(),
            Some(count),
            StrOwner::acquire_word(fallback as usize),
            (&*prefix).as_str(),
        )
    });
    finish(result.map(StrOwner::into_raw), std::ptr::null())
}

/// # Safety
/// The input string remains rooted until the retained result is returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_gettext_select(domain: *const Str) -> *const Str {
    // SAFETY: the compiler roots the argument for the duration of this call.
    let value = unsafe { StrOwner::acquire_word(domain as usize) };
    STATE.with_borrow_mut(|s| s.domain = value.clone());
    StrOwner::into_raw(value)
}

/// # Safety
/// Both inputs are rooted strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_gettext_bind(domain: *const Str, dir: *const Str) -> *const Str {
    // SAFETY: both arguments are rooted. Retain the binding and its result.
    let (name, value) = unsafe {
        (
            (&*domain).as_str().to_owned(),
            StrOwner::acquire_word(dir as usize),
        )
    };
    STATE.with_borrow_mut(|s| s.dirs.insert(name, value.clone()));
    StrOwner::into_raw(value)
}

/// # Safety
/// Both inputs are rooted strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_gettext_directory(
    domain: *const Str,
    prefix: *const Str,
) -> *const Str {
    // SAFETY: the compiler roots both arguments through directory selection.
    let result =
        STATE.with_borrow(|s| unsafe { directory(s, (&*domain).as_str(), (&*prefix).as_str()) });
    finish(result.map(StrOwner::into_raw), std::ptr::null())
}

/// # Safety
/// Both inputs are rooted strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_gettext(message: *const Str, prefix: *const Str) -> *const Str {
    // SAFETY: retain an independent owner of the original for missing messages.
    let result = STATE.with_borrow_mut(|s| unsafe {
        lookup(
            s,
            (&*message).as_str(),
            None,
            StrOwner::acquire_word(message as usize),
            (&*prefix).as_str(),
        )
    });
    finish(result.map(StrOwner::into_raw), std::ptr::null())
}
