//! Native file operations have a typed cursor. Opening policy belongs
//! to the call, not the cursor layout. Two text files with different
//! newline policies can still share a parameter and an iterator ABI.
use crate::{Adapter, Analysis, Fact, Kind, Site};
use imre_ir::{Program, Symbol};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stream {
    Text,
    Reader,
    Writer,
}

impl Stream {
    pub fn item(self) -> Kind {
        if self == Self::Text {
            Kind::Str
        } else {
            Kind::Bytes
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "TextIOWrapper",
            Self::Reader => "BufferedReader",
            Self::Writer => "BufferedWriter",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileMethod {
    Enter,
    Exit,
    Close,
    Flush,
    Write,
    Read,
    ReadLine,
    Readable,
    Writable,
}
impl FileMethod {
    pub fn named(name: &str) -> Option<Self> {
        use FileMethod::*;
        Some(match name {
            "__enter__" => Enter,
            "__exit__" => Exit,
            "close" => Close,
            "flush" => Flush,
            "write" => Write,
            "read" => Read,
            "readline" => ReadLine,
            "readable" => Readable,
            "writable" => Writable,
            _ => return None,
        })
    }
    pub fn accepts(self, n: usize) -> bool {
        match self {
            Self::Exit => n == 3,
            Self::Write => n == 1,
            Self::Read | Self::ReadLine => n <= 1,
            _ => n == 0,
        }
    }
    pub fn result(self, stream: Stream) -> Kind {
        use FileMethod::*;
        match self {
            Enter => Kind::Iterator,
            Exit | Close | Flush => Kind::None,
            Read | ReadLine => stream.item(),
            Write => Kind::Int,
            Readable | Writable => Kind::Bool,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Utf8,
    Latin1,
    Ascii,
    Binary,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endings {
    Translate,
    Universal,
    Lf,
    Cr,
    CrLf,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileOpen {
    pub access: u8,
    pub codec: Codec,
    pub endings: Endings,
}

impl FileOpen {
    pub fn stream(self) -> Stream {
        if self.codec != Codec::Binary {
            Stream::Text
        } else if self.access == b'r' {
            Stream::Reader
        } else {
            Stream::Writer
        }
    }
    pub fn resolve(p: &Program, args: &[Fact], keys: &[Symbol]) -> Result<Self, String> {
        let [
            file,
            mode,
            buffering,
            encoding,
            errors,
            newline,
            closefd,
            opener,
        ] = imre_ir::native::OPEN.bind(p, args, keys)?;
        if file.and_then(Fact::kind) != Some(Kind::Str) {
            return Err("open requires a text path".into());
        }
        if buffering.is_some_and(|x| x.exact_int() != Some(-1))
            || closefd.is_some_and(|x| x.exact_int() != Some(1))
            || opener.is_some_and(|x| x.kind() != Some(Kind::None))
        {
            return Err("non-default file buffering, ownership or opener".into());
        }
        let string = |x: &Fact| {
            x.text()
                .map(|s| p.name(s))
                .ok_or("open options require known strings")
        };
        let optional = |v: Option<&Fact>| {
            v.filter(|x| x.kind() != Some(Kind::None))
                .map(string)
                .transpose()
        };
        let mode = mode.map(string).transpose()?.unwrap_or("r");
        let mut access = None;
        let mut binary = None;
        for ch in mode.bytes() {
            match ch {
                b'r' | b'w' | b'a' | b'x' if access.is_none() => access = Some(ch),
                b'b' | b't' if binary.is_none() => binary = Some(ch == b'b'),
                _ => return Err(format!("unsupported file mode {mode:?}")),
            }
        }
        let access = access.ok_or("missing file access mode")?;
        let encoding = optional(encoding)?;
        let newline = optional(newline)?;
        let errors = optional(errors)?;
        if binary == Some(true) {
            if encoding.is_some() || newline.is_some() || errors.is_some() {
                return Err("text options on a binary stream".into());
            }
            return Ok(Self {
                access,
                codec: Codec::Binary,
                endings: Endings::Lf,
            });
        }
        let codec = match encoding
            .unwrap_or("utf-8")
            .to_ascii_lowercase()
            .replace('_', "-")
            .as_str()
        {
            "utf-8" | "utf8" | "u8" => Codec::Utf8,
            "latin1" | "latin-1" | "iso-8859-1" | "iso8859-1" => Codec::Latin1,
            "ascii" | "us-ascii" => Codec::Ascii,
            _ => return Err("unsupported file encoding".into()),
        };
        if errors.is_some_and(|e| e != "strict") {
            return Err("only strict stream decoding is available".into());
        }
        let endings = match newline {
            None => Endings::Translate,
            Some("") => Endings::Universal,
            Some("\n") => Endings::Lf,
            Some("\r") => Endings::Cr,
            Some("\r\n") => Endings::CrLf,
            _ => return Err("invalid file newline".into()),
        };
        Ok(Self {
            access,
            codec,
            endings,
        })
    }
}

impl Analysis {
    pub fn stream(&self, source: &Fact) -> Option<Stream> {
        let (root, others) = source.sites.as_slice()?.split_first()?;
        let Adapter::File(kind) = *self.adapters.get(root)? else {
            return None;
        };
        others
            .iter()
            .all(|s| self.adapters.get(s) == Some(&Adapter::File(kind)))
            .then_some(kind)
    }
    pub fn file_open(&self, site: Site) -> Option<FileOpen> {
        self.files.get(&site).copied()
    }
}
