//! Versioned native syntax boundary. One opaque owner per parse. No
//! callback or exception crosses the ABI. The host keeps the owner alive
//! through the last use of every row ID, child sequence and borrowed span.
mod fields;
use imre_ast::python_ast::{self as ast, Arena, Mode, Options, Sequence, Value};

/// The representation is private. Only a pointer crosses the boundary.
pub struct File(Result<Arena, Failure>);

struct Failure {
    indentation: bool,
    message: String,
}
impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self {
            indentation: false,
            message: message.to_owned(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    data: *const u8,
    len: usize,
}

impl From<&str> for Bytes {
    fn from(s: &str) -> Self {
        Self {
            data: s.as_ptr(),
            len: s.len(),
        }
    }
}

impl Bytes {
    unsafe fn read<'a>(self) -> Option<&'a str> {
        if self.len == 0 {
            return Some("");
        }
        if self.data.is_null() || self.len > isize::MAX as usize {
            return None;
        }
        // SAFETY: By the entry contract, the host lent this span for the call.
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(self.data, self.len) }).ok()
    }
}

#[repr(C)]
pub struct Parsed {
    owner: *mut File,
    message: Bytes,
    reserved: usize,
    root: u32,
    indentation: u32,
}

fn parse(
    source: &str,
    filename: &str,
    mode: u32,
    minor: i64,
    comments: u8,
) -> Result<Arena, Failure> {
    if source.as_bytes().contains(&0) {
        return Err("source code string cannot contain null bytes".into());
    }
    let mode = match mode {
        0 => Mode::Exec,
        1 => Mode::Eval,
        2 => Mode::Single,
        _ => return Err("invalid parse mode".into()),
    };
    let options = Options {
        mode,
        // Newer target versions do not enable future grammar on 3.14.
        feature_minor: if (0..=14).contains(&minor) {
            minor as u8
        } else {
            14
        },
        type_comments: comments != 0,
    };
    ast::parse(source, options).map_err(|e| {
        let before = &source[..source.floor_char_boundary(e.range.start().to_u32() as usize)];
        let line = 1 + before
            .bytes()
            .enumerate()
            .filter(|&(i, b)| {
                b == b'\n' || (b == b'\r' && before.as_bytes().get(i + 1) != Some(&b'\n'))
            })
            .count();
        Failure {
            message: format!("{} ({filename}, line {line})", e.message),
            indentation: e.indentation,
        }
    })
}

/// # Safety
/// Nonempty input spans must be readable throughout this call. Free the
/// returned owner exactly once even on a syntax error (root equals zero).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_syntax_v1_parse(
    source: Bytes,
    filename: Bytes,
    mode: u32,
    minor: i64,
    comments: u8,
) -> Parsed {
    // SAFETY: Required by the input span contract. No input reference escapes.
    let inputs = unsafe { (source.read(), filename.read()) };
    let result = match inputs {
        (Some(source), Some(filename)) => parse(source, filename, mode, minor, comments),
        _ => Err("invalid UTF-8 input".into()),
    };
    let file = Box::new(File(result));
    let (root, message, reserved, indentation) = match &file.0 {
        Ok(tree) => (
            tree.root().id().get(),
            Bytes::from(""),
            tree.reserved_bytes(),
            0,
        ),
        Err(e) => (
            0,
            Bytes::from(e.message.as_str()),
            0,
            u32::from(e.indentation),
        ),
    };
    Parsed {
        owner: Box::into_raw(file),
        message,
        reserved,
        root,
        indentation,
    }
}

/// # Safety
/// The argument is a live owner from parse, with no outstanding borrows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_syntax_v1_free(owner: *mut File) {
    // SAFETY: The host returns the unique box allocated by parse.
    drop(unsafe { Box::from_raw(owner) });
}

impl File {
    fn node(&self, id: u32) -> Option<ast::Node<'_>> {
        self.0.as_ref().ok()?.view(id)
    }
    fn field(&self, id: u32, slot: u32) -> Option<Value<'_>> {
        self.node(id)?.at(slot as usize)
    }
    fn sequence(&self, id: u32, slot: u32) -> Option<Sequence<'_>> {
        match self.field(id, slot)? {
            Value::List(items) => Some(items),
            _ => None,
        }
    }
}

// The host supplies a shared borrow of the owner for each access. IDs
// and offsets are checked before use. No reference to a node escapes.
#[unsafe(no_mangle)]
pub extern "C" fn imre_syntax_v1_kind(file: &File, id: u32) -> u32 {
    file.node(id).map_or(u32::MAX, |n| n.kind() as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_syntax_v1_len(file: &File, id: u32, slot: u32) -> i64 {
    file.sequence(id, slot)
        .map_or(-1, |items| items.len() as i64)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_syntax_v1_node(file: &File, id: u32, slot: u32, index: i64) -> u32 {
    let value = if index < 0 {
        file.field(id, slot)
    } else {
        file.sequence(id, slot).and_then(|s| s.get(index as usize))
    };
    match value {
        Some(Value::Node(n)) => n.id().get(),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_syntax_v1_location(file: &File, id: u32, slot: u32) -> i64 {
    let Some((start, end)) = file.node(id).and_then(|n| n.locations()) else {
        return -1;
    };
    match slot {
        0 => i64::from(start.line),
        1 => i64::from(start.column),
        2 => i64::from(end.line),
        3 => i64::from(end.column),
        _ => -1,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_syntax_v1_name(tag: u32) -> Bytes {
    Bytes::from(
        ast::Kind::ALL
            .get(tag as usize)
            .map_or("", |kind| kind.schema().name),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_syntax_v1_is_a(tag: u32, base: u32) -> u8 {
    let kinds = ast::Kind::ALL;
    match (kinds.get(tag as usize), kinds.get(base as usize)) {
        (Some(&k), Some(&b)) => u8::from(k.is_a(b)),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_file(source: &str, f: impl FnOnce(&File, &Parsed)) {
        // SAFETY: Both strings outlive the call. Take ownership immediately.
        let p = unsafe { imre_syntax_v1_parse(source.into(), "test.py".into(), 0, -1, 1) };
        // SAFETY: This is the single box returned by the previous call.
        let owner = unsafe { Box::from_raw(p.owner) };
        f(&owner, &p)
    }

    #[test]
    fn borrow_rows_without_exporting_addresses() {
        with_file("α=2\npass", |file, p| {
            assert_ne!(p.root, 0);
            assert!(p.reserved > 0);
            assert_eq!(imre_syntax_v1_len(file, p.root, 0), 2);
            let first = imre_syntax_v1_node(file, p.root, 0, 0);
            assert_eq!(imre_syntax_v1_kind(file, first), ast::Kind::Assign as u32);
            assert_eq!(imre_syntax_v1_location(file, first, 3), 4);
            assert_eq!(imre_syntax_v1_node(file, p.root, 0, 2), 0);
            assert_eq!(imre_syntax_v1_kind(file, 0), u32::MAX);
            assert_eq!(imre_syntax_v1_len(file, u32::MAX, 0), -1);
            assert_eq!(imre_syntax_v1_location(file, p.root, 0), -1);
        });
    }

    #[test]
    fn borrowed_fields_validate_names_and_wide_limb_counts() {
        use ast::Tag;
        use fields::*;
        with_file("18446744073709551616\n", |file, p| {
            let expr = imre_syntax_v1_node(file, p.root, 0, 0);
            let c = imre_syntax_v1_node(file, expr, 0, -1);
            assert_ne!(c, 0);
            let key = Bytes::from("value");
            // SAFETY: All name literals and the invalid UTF-8 byte outlive the calls.
            let invalid = [0xff];
            let bad = Bytes {
                data: invalid.as_ptr(),
                len: 1,
            };
            let x = unsafe { imre_syntax_v1_find(file, c, key) };
            assert_eq!(x.tag, Tag::Wide);
            assert_eq!((x.bits, x.span.len), (0, 2));
            assert_eq!(
                unsafe { imre_syntax_v1_find(file, c, bad) }.tag,
                Tag::Missing
            );
            assert_eq!(imre_syntax_v1_field(file, c, x.slot, -2).tag, Tag::Missing);
            assert_eq!(imre_syntax_v1_field(file, p.root, 0, 1).tag, Tag::Missing);
            let mut limbs = [4, 5];
            // SAFETY: Each non-null destination has sufficient aligned storage.
            unsafe {
                assert_eq!(
                    imre_syntax_v1_limbs(file, c, x.slot, std::ptr::null_mut(), 2),
                    0
                );
                assert_eq!(
                    imre_syntax_v1_limbs(file, c, x.slot, limbs.as_mut_ptr(), 1),
                    0
                );
                assert_eq!(limbs, [4, 5]);
                assert_eq!(
                    imre_syntax_v1_limbs(file, c, x.slot, limbs.as_mut_ptr(), 2),
                    1
                );
            }
            assert_eq!(limbs, [0, 1]);
        });
    }

    #[test]
    fn failure_retains_diagnostics_but_no_rows() {
        with_file(" a", |file, p| {
            assert_eq!(p.root, 0);
            assert_eq!(p.indentation, 1);
            assert_eq!(imre_syntax_v1_kind(file, 1), u32::MAX);
            // SAFETY: file still owns the returned error text.
            let msg = unsafe { p.message.read() }.unwrap();
            assert_eq!(msg, "unexpected indent (test.py, line 1)");
        })
    }
}
