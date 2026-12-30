//! The glob module preserves POSIX spellings, including leading "./" and
//! repeated separators in literal prefixes. A traversal snapshots one directory
//! at a time and follows symlinked directories, unlike pathlib's default.

use super::{Error, Kind, Object, Pattern, Result, Str, finish};
use crate::objects::{os, posixpath, words::Words};
use crate::{Bytes, BytesOwner, ObjectOwner, StrOwner};
use rustix::fs::FileType;
use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

fn magic(path: &[u8]) -> bool {
    path.iter().any(|b| matches!(b, b'*' | b'?' | b'['))
}

fn joined(directory: &[u8], name: &[u8]) -> Vec<u8> {
    if directory.is_empty() || name.starts_with(b"/") {
        return name.to_vec();
    }
    let mut out = directory.to_vec();
    if !directory.ends_with(b"/") {
        out.push(b'/');
    }
    out.extend_from_slice(name);
    out
}

fn directory(path: &[u8]) -> bool {
    fs::metadata(OsStr::from_bytes(path)).is_ok_and(|stat| stat.is_dir())
}

/// Give the existing character matcher exactly one code point per byte in
/// byte patterns. Text patterns match Unicode scalars instead.
fn letters(name: &[u8], bytes: bool) -> Result<Cow<'_, str>> {
    if bytes && !name.is_ascii() {
        return Ok(Cow::Owned(name.iter().copied().map(char::from).collect()));
    }
    std::str::from_utf8(name).map(Cow::Borrowed).map_err(|_| {
        Error::new(
            Kind::UnicodeDecodeError,
            "directory entry is not valid UTF-8",
        )
    })
}

struct Query<'a> {
    root: &'a [u8],
    bytes: bool,
    recursive: bool,
    hidden: bool,
}

impl Query<'_> {
    fn children(&self, parent: &[u8], dot: bool, only_dirs: bool) -> Result<Vec<(Vec<u8>, bool)>> {
        let path = joined(self.root, parent);
        if path.contains(&0) {
            return Err(Error::new(
                Kind::ValueError,
                "scandir: embedded null character in path",
            ));
        }
        let scan = if path.is_empty() {
            b"."
        } else {
            path.as_slice()
        };
        let mut result = Vec::new();
        // Directory access errors are ignored, including ENOENT and EACCES.
        for (entry, kind) in os::directory_entry_types_bytes(scan).unwrap_or_default() {
            let name = entry.into_vec();
            if !self.hidden && !dot && name.starts_with(b".") {
                continue;
            }
            let is_dir = match kind {
                FileType::Directory => true,
                FileType::Symlink | FileType::Unknown => directory(&joined(scan, &name)),
                _ => false,
            };
            if !only_dirs || is_dir {
                result.push((name, is_dir));
            }
        }
        Ok(result)
    }

    fn descendants(&self, parent: &[u8], only_dirs: bool, out: &mut Vec<Vec<u8>>) -> Result<()> {
        let start = joined(self.root, parent);
        if start.is_empty() || directory(&start) {
            out.push(joined(parent, b""));
        }
        // Yield each entry before visiting its children. Reverse the snapshot
        // on push to preserve scandir order without recursive Rust calls.
        let mut pending = vec![(parent.to_vec(), true)];
        let mut first = true;
        while let Some((path, descend)) = pending.pop() {
            if !first {
                out.push(path.clone());
            }
            first = false;
            if descend {
                for (name, dir) in self.children(&path, false, only_dirs)?.into_iter().rev() {
                    pending.push((joined(&path, &name), dir));
                }
            }
        }
        Ok(())
    }

    fn select(&self, pathname: &[u8]) -> Result<Vec<Vec<u8>>> {
        if pathname.is_empty() {
            return Ok(Vec::new());
        }
        if !magic(pathname) {
            let exists = if pathname.ends_with(b"/") {
                directory(&joined(self.root, posixpath::split(pathname).0))
            } else {
                fs::symlink_metadata(OsStr::from_bytes(&joined(self.root, pathname))).is_ok()
            };
            return Ok(if exists {
                vec![pathname.to_vec()]
            } else {
                Vec::new()
            });
        }

        // Split from the right only as long as a directory contains magic.
        // This is distinct from normalizing the whole pattern up front.
        let mut base = pathname;
        let mut components = Vec::new();
        while magic(base) {
            let (dir, leaf) = posixpath::split(base);
            components.push(leaf);
            base = dir;
        }
        let mut dirs = vec![base.to_vec()];
        while let Some(leaf) = components.pop() {
            let only_dirs = !components.is_empty();
            let recursive = self.recursive && leaf == b"**";
            let pattern = if !recursive && magic(leaf) {
                Some(Pattern::component(&letters(leaf, self.bytes)?))
            } else {
                None
            };
            let mut selected = Vec::new();
            for parent in dirs {
                if recursive {
                    self.descendants(&parent, only_dirs, &mut selected)?;
                } else if let Some(pattern) = &pattern {
                    for (name, _) in self.children(&parent, leaf.starts_with(b"."), only_dirs)? {
                        if pattern.matches(&letters(&name, self.bytes)?) {
                            selected.push(joined(&parent, &name));
                        }
                    }
                } else {
                    let path = joined(self.root, &parent);
                    let exists = if leaf.is_empty() {
                        directory(&path)
                    } else {
                        fs::symlink_metadata(OsStr::from_bytes(&joined(&path, leaf))).is_ok()
                    };
                    if exists {
                        selected.push(joined(&parent, leaf));
                    }
                }
            }
            dirs = selected;
        }
        Ok(dirs)
    }

    fn names(&self, pattern: &[u8]) -> Result<ObjectOwner> {
        let mut names = Words::new(if self.bytes { 8 } else { 3 });
        for (i, name) in self.select(pattern)?.into_iter().enumerate() {
            if i == 0 && name.is_empty() && self.recursive && pattern.starts_with(b"**") {
                continue;
            }
            names
                .values
                .try_reserve(1)
                .map_err(|_| Error::allocation())?;
            names.values.push(if self.bytes {
                BytesOwner::into_raw(BytesOwner::new(name)) as usize
            } else {
                let text = String::from_utf8(name).map_err(|_| {
                    Error::new(
                        Kind::UnicodeDecodeError,
                        "directory entry is not valid UTF-8",
                    )
                })?;
                StrOwner::into_raw(StrOwner::new(Str::from(text))) as usize
            });
        }
        Ok(names.into_object())
    }
}

/// # Safety
/// The pattern and any non-null root are rooted handles of the same
/// checked layout. Tag zero denotes text and tag one denotes bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_glob_pattern(
    pattern: *const (),
    root: *const (),
    bytes: u32,
    recursive: u32,
    hidden: u32,
) -> *const Object {
    let read = |handle: *const ()| -> &[u8] {
        if handle.is_null() {
            return b"";
        }
        // SAFETY: the compiler proves the tag and keeps both inputs rooted.
        unsafe {
            if bytes != 0 {
                &*handle.cast::<Bytes>()
            } else {
                (&*handle.cast::<Str>()).as_bytes()
            }
        }
    };
    let query = Query {
        root: read(root),
        bytes: bytes != 0,
        recursive: recursive != 0,
        hidden: hidden != 0,
    };
    finish(
        query.names(read(pattern)).map(ObjectOwner::into_raw),
        std::ptr::null(),
    )
}
