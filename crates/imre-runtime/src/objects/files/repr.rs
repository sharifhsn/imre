//! Render sealed files without flushing, seeking, or calling Python while
//! their state is borrowed. Closed streams retain the original open metadata.
use super::{FileKind, FileState, Filename, Object, StrOwner, Stream};
use crate::objects::exceptions::write_quoted_repr;
use crate::objects::values::ReprWriter;
use std::fmt::{self, Write};

/// Metadata belongs to the actual stream, including after close. Looking
/// it up never reads data or changes the position of an underlying file.
///
/// # Safety
/// The caller holds a rooted, untagged native file owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_file_class_text(
    value: *const Object,
    module: bool,
) -> *const super::Str {
    // SAFETY: the immutable kind only selects a pair of static strings.
    let (origin, name) = unsafe {
        super::object(value).0.with(|s| {
            let file = s.file();
            match file.kind {
                FileKind::Text | FileKind::TextWrite => ("_io", "TextIOWrapper"),
                FileKind::TextMemory => ("_io", "StringIO"),
                FileKind::Member => ("zipfile", "ZipExtFile"),
                FileKind::GzipBinaryRead => ("gzip", "GzipFile"),
                _ => file.binary_type_name().split_once('.').unwrap(),
            }
        })
    };
    let text = crate::objects::text::try_owned_string(if module { origin } else { name });
    super::finish(text.map(StrOwner::into_raw), std::ptr::null())
}

impl FileState {
    /// Consumers with a str-only filename contract cannot assume an integer
    /// or bytes path is a decoded Unicode name.
    pub(in crate::objects) fn text_name(&self) -> Option<StrOwner> {
        match self.name.as_ref()? {
            Filename::Str(name) => Some(name.clone()),
            _ => None,
        }
    }

    pub(in crate::objects) fn write_repr(
        &self,
        out: &mut ReprWriter<'_>,
        owner: *const Object,
    ) -> fmt::Result {
        if let Some((name, _)) = self.memory_class() {
            return write!(out, "<{name} object at {owner:p}>");
        }
        let text = matches!(self.kind, FileKind::Text | FileKind::TextWrite);
        match self.kind {
            FileKind::Member if self.closed() => {
                return out.write_str("<zipfile.ZipExtFile [closed]>");
            }
            FileKind::Member => out.write_str("<zipfile.ZipExtFile")?,
            FileKind::GzipBinaryRead if self.closed() => return write!(out, "<gzip on {owner:p}>"),
            FileKind::GzipBinaryRead => out.write_str("<gzip _io.BufferedReader")?,
            FileKind::Text | FileKind::TextWrite => out.write_str("<_io.TextIOWrapper")?,
            _ if self.raw && self.closed() => return out.write_str("<_io.FileIO [closed]>"),
            _ => write!(out, "<{}", self.binary_type_name())?,
        }
        if let Some(name) = &self.name
            && !matches!(&self.stream, Some(Stream::Wrapped(wrapper)) if wrapper.detached())
        {
            out.write_str(" name=")?;
            name.write_repr(out)?;
        }
        if let Some(mode) = &self.mode {
            out.write_str(" mode=")?;
            write_quoted_repr(mode, out)?;
        }
        if text && let Some(encoding) = &self.encoding {
            out.write_str(" encoding=")?;
            write_quoted_repr(encoding, out)?;
        }
        if self.raw {
            let mode = if self.kind == FileKind::BinaryWrite {
                "wb"
            } else {
                "rb"
            };
            write!(out, " mode='{mode}' closefd=True")?;
        }
        if self.kind == FileKind::GzipBinaryRead {
            write!(out, " {owner:p}")?;
        }
        if let Some(Stream::Member(member)) = &self.stream
            && member.deflated()
        {
            out.write_str(" compress_type=deflate")?;
        }
        out.write_char('>')
    }
}
