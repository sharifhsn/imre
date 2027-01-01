//! Explicit language errors; no Rust unwind crosses the generated-code ABI.
//!
//! Pending and dynamically active errors own independent references. Their
//! Explicit causes form an immutable chain: the compiler attaches them only to
//! freshly constructed, unescaped exceptions. No traceback or mutable exception
//! attributes can introduce ownership cycles.
use crate::Word;

use crate::StrOwner;
mod arguments;
mod imports;
mod traceback;
pub(crate) use imports::keyword_suggestion;
pub(super) use imports::{imre_exception_field_repr, type_name as word_type_name};
mod tree;
pub(super) use tree::append_tree_entries;

use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::rc::Rc;

pub(crate) use imre_ast::exceptions::Kind;
use ruff_python_literal::escape::{Escape, UnicodeEscape};

use super::words::{OwnedWord, WordKind};
use super::{Object, Storage, StorageCell, Str, fail, object};

mod os;
pub(super) use os::Filename;

/// Borrow the codec name, input and half-open range retained by a native Unicode error.
#[cfg(test)]
pub(crate) struct CodecErrorArgs<'a, T> {
    pub(crate) encoding: &'a str,
    pub(crate) object: T,
    pub(crate) start: i64,
    pub(crate) end: i64,
}

#[repr(C)]
pub struct NamedDescriptor {
    name: *const u8,
    length: Word,
    kinds: *const u32,
    count: Word,
    base: u32,
}

impl NamedDescriptor {
    fn qualified_name(&self) -> &str {
        // SAFETY: the compiler emits a static UTF-8 class name with this length.
        unsafe {
            let bytes = std::slice::from_raw_parts(self.name, crate::usize_of(self.length));
            std::str::from_utf8_unchecked(bytes)
        }
    }

    fn mro(&self) -> &[u32] {
        // SAFETY: the compiler emits count entries in C3 order in static storage.
        unsafe { std::slice::from_raw_parts(self.kinds, crate::usize_of(self.count)) }
    }
}

fn kind_from_raw(kind: u32) -> Kind {
    Kind::try_from_raw(kind).unwrap_or_else(|| fail("SystemError", "invalid exception kind"))
}

#[derive(Clone)]
pub(super) struct Exception {
    kind: Kind,
    payload: Payload,
    suppress_context: bool,
    details: Option<crate::Shared<ExceptionDetails>>,
}

#[derive(Clone, Default)]
struct ExceptionDetails {
    cause: Option<crate::ObjectOwner>,
    display_context: Option<(crate::ObjectOwner, bool)>,
    origins: Vec<RaiseOrigin>,
    named: Option<&'static NamedDescriptor>,
    layout: Option<Rc<NamedPayload>>,
    directories: Option<Rc<DirectoryFrame>>,
    args: Option<arguments::Cached>,
}

#[derive(Clone)]
struct RaiseOrigin {
    file: &'static str,
    name: &'static str,
    line: u32,
    span: Option<[u32; 3]>,
}

type Formatter = unsafe extern "C" fn(*const Word) -> *const Str;
struct NamedPayload {
    record: OwnedWord,
    text: Option<Formatter>,
    repr: Option<Formatter>,
    dataclass_repr: bool,
    takes_record_owner: bool,
}
struct DirectoryFrame {
    managers: Vec<crate::ObjectOwner>,
    outer: Option<Rc<DirectoryFrame>>,
}

impl Drop for DirectoryFrame {
    fn drop(&mut self) {
        let mut outer = self.outer.take();
        while let Some(mut frame) = outer.and_then(Rc::into_inner) {
            outer = frame.outer.take();
        }
    }
}

#[derive(Clone)]
enum Payload {
    Empty,
    Message(StrOwner),
    /// Some builtins render a human message that differs from their original arguments.
    Arguments(Box<BuiltinArguments>),
    Syntax(Rc<SyntaxDiagnostic>),
    Json(Rc<JsonError>),
    Tree(Rc<tree::Errors>),
    Key(OwnedWord),
    Exit(Option<OwnedWord>),
    /// With multiple positional inputs the exit code is the argument tuple itself.
    ExitArguments(imports::Positional),
    Import(Box<imports::Import>),
    Positional(imports::Positional),
    Process(Box<super::processes::ProcessError>),
    Timeout(Box<super::processes::TimeoutError>),
    Group(std::boxed::Box<[GroupMember]>),
}

/// Indirect so retaining several arguments does not grow every Object allocation.
#[derive(Clone)]
struct BuiltinArguments {
    message: StrOwner,
    args: smallvec::SmallVec<[OwnedWord; 5]>,
    os_paths: Option<Box<os::Filenames>>,
}

struct SyntaxDiagnostic {
    filename: Str,
    msg: StrOwner,
    line: i64,
    offset: i64,
    location: Option<OwnedWord>,
}

struct JsonError {
    msg: StrOwner,
    doc: StrOwner,
    pos: usize,
    lineno: usize,
    colno: usize,
}

impl From<StrOwner> for Payload {
    fn from(message: StrOwner) -> Self {
        Self::Message(message)
    }
}

/// A member raised explicitly from its owning group needs both observable
/// directions without an Rc cycle. A weak identity is enough while anyone
/// holds the child. If only the group survives, its immutable value can be
/// materialized again; simultaneous projections preserve object identity.
#[derive(Clone)]
enum GroupMember {
    Strong(crate::ObjectOwner),
    Caused(Rc<CausedMember>),
}

struct CausedMember {
    live: RefCell<crate::WeakObject>,
    value: Exception,
}

impl GroupMember {
    fn get(&self, owner: &crate::ObjectOwner) -> crate::ObjectOwner {
        match self {
            Self::Strong(child) => child.clone(),
            Self::Caused(entry) => {
                if let Some(child) = entry.live.borrow().upgrade() {
                    return child;
                }
                let mut value = entry.value.clone();
                value.set_explicit_cause(Some(owner.clone()));
                let child =
                    crate::ObjectOwner::new(Object(StorageCell::new(Storage::Exception(value))));
                *entry.live.borrow_mut() = crate::ObjectOwner::downgrade(&child);
                child
            }
        }
    }
}

impl Exception {
    /// Retain the code before releasing the exception storage. An omitted argument stays absent.
    fn exit_code_snapshot(&self) -> std::result::Result<Option<OwnedWord>, Kind> {
        match &self.payload {
            Payload::Exit(code) => Ok(code.clone()),
            Payload::ExitArguments(args) => Ok(Some(args.0.clone())),
            _ => Err(self.kind),
        }
    }

    /// Own every argument before invoking a formatter that can reinitialize the exception.
    fn display_snapshot(&self) -> Result<Self> {
        fn boxed<T>(value: T) -> Result<Box<T>> {
            crate::fallible_box::try_box(value).map_err(|_| Error::allocation())
        }

        let payload = match &self.payload {
            Payload::Arguments(arguments) => {
                let mut args = smallvec::SmallVec::new();
                args.try_reserve_exact(arguments.args.len())
                    .map_err(|_| Error::allocation())?;
                args.extend(arguments.args.iter().cloned());
                let os_paths = arguments
                    .os_paths
                    .as_deref()
                    .cloned()
                    .map(boxed)
                    .transpose()?;
                Payload::Arguments(boxed(BuiltinArguments {
                    message: arguments.message.clone(),
                    args,
                    os_paths,
                })?)
            }
            Payload::Import(value) => Payload::Import(boxed((**value).clone())?),
            Payload::Process(value) => Payload::Process(boxed((**value).clone())?),
            Payload::Timeout(value) => Payload::Timeout(boxed((**value).clone())?),
            Payload::Group(members) => {
                let mut copy = Vec::new();
                copy.try_reserve_exact(members.len())
                    .map_err(|_| Error::allocation())?;
                copy.extend_from_slice(members);
                Payload::Group(copy.into_boxed_slice())
            }
            Payload::Empty
            | Payload::Message(_)
            | Payload::Syntax(_)
            | Payload::Json(_)
            | Payload::Tree(_)
            | Payload::Key(_)
            | Payload::Exit(_)
            | Payload::ExitArguments(_)
            | Payload::Positional(_) => self.payload.clone(),
        };
        Ok(Self {
            kind: self.kind,
            payload,
            suppress_context: self.suppress_context,
            details: self.details.clone(),
        })
    }

    fn attach_directory_frame(&mut self, mut details: crate::Shared<ExceptionDetails>) {
        if let Some(previous) = self.details.as_deref() {
            let fresh = crate::Shared::get_mut(&mut details).unwrap();
            fresh.cause.clone_from(&previous.cause);
            fresh.display_context.clone_from(&previous.display_context);
            fresh.origins.clone_from(&previous.origins);
            fresh.named = previous.named;
            fresh.layout.clone_from(&previous.layout);
            fresh.args.clone_from(&previous.args);
            Rc::get_mut(fresh.directories.as_mut().unwrap())
                .unwrap()
                .outer = previous.directories.clone();
        }
        self.details = Some(details);
    }

    fn try_details_mut(&mut self) -> Result<&mut ExceptionDetails> {
        if self
            .details
            .as_mut()
            .and_then(crate::Shared::get_mut)
            .is_none()
        {
            let copy = self.details.as_deref().cloned().unwrap_or_default();
            self.details = Some(crate::Shared::try_new(copy).map_err(|_| Error::allocation())?);
        }
        Ok(crate::Shared::get_mut(self.details.as_mut().unwrap()).unwrap())
    }

    fn details_mut(&mut self) -> &mut ExceptionDetails {
        self.try_details_mut().unwrap_or_else(|_| {
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<ExceptionDetails>())
        })
    }

    fn push_origin(&mut self, origin: RaiseOrigin) {
        if let Ok(details) = self.try_details_mut()
            && details.origins.try_reserve(1).is_ok()
        {
            details.origins.push(origin);
        }
    }

    fn cause(&self) -> Option<&crate::ObjectOwner> {
        self.details.as_deref()?.cause.as_ref()
    }

    fn display_context(&self) -> Option<&(crate::ObjectOwner, bool)> {
        self.details.as_deref()?.display_context.as_ref()
    }

    fn set_explicit_cause(&mut self, cause: Option<crate::ObjectOwner>) {
        if cause.is_some() || self.cause().is_some() || self.display_context().is_some() {
            let details = self.details_mut();
            details.cause = cause;
            details.display_context = None;
        }
        self.suppress_context = true;
    }

    fn take_cause(&mut self) -> Option<crate::ObjectOwner> {
        // A shared snapshot retains its own metadata and keeps the cause rooted.
        let details = crate::Shared::try_unwrap(self.details.take()?).ok()?;
        details
            .cause
            .or_else(|| details.display_context.map(|(parent, _)| parent))
    }

    /// KeyError uses repr for one key unless an earlier builtin in the MRO overrides str.
    fn quotes_single_key(&self) -> bool {
        let Some(descriptor) = self.named() else {
            return self.kind == Kind::KeyError;
        };
        for &kind in descriptor.mro() {
            if kind == Kind::KeyError as u32 {
                return true;
            }
            if [
                Kind::OSError as u32,
                Kind::ImportError as u32,
                Kind::UnicodeEncodeError as u32,
            ]
            .contains(&kind)
            {
                return false;
            }
        }
        false
    }

    fn named(&self) -> Option<&'static NamedDescriptor> {
        self.details.as_deref()?.named
    }

    fn name(&self) -> &str {
        // The shared kind table also contains qualified names. Use a
        // single projection for builtins, library and user-defined types.
        self.diagnostic_name().rsplit('.').next().unwrap()
    }

    /// Builtins use a bare identifier in the native class table. For a
    /// named exception the descriptor omits a module only for the entry
    /// script, whose traceback suppresses the __main__ prefix.
    pub(super) fn nominal_name(&self) -> std::borrow::Cow<'static, str> {
        let name = self.diagnostic_name();
        if self.named().is_some() && !name.contains('.') {
            std::borrow::Cow::Owned(format!("__main__.{name}"))
        } else {
            std::borrow::Cow::Borrowed(name)
        }
    }

    /// Python tracebacks qualify standard-library exceptions with their defining module.
    fn diagnostic_name(&self) -> &'static str {
        if let Some(descriptor) = self.named() {
            return descriptor.qualified_name();
        }
        match self.kind {
            Kind::ShutilError => "shutil.Error",
            Kind::SameFileError => "shutil.SameFileError",
            Kind::SpecialFileError => "shutil.SpecialFileError",
            Kind::SubprocessError => "subprocess.SubprocessError",
            Kind::CalledProcessError => "subprocess.CalledProcessError",
            Kind::TimeoutExpired => "subprocess.TimeoutExpired",
            Kind::BadGzipFile => "gzip.BadGzipFile",
            Kind::CsvError => "_csv.Error",
            Kind::GaiError => "socket.gaierror",
            Kind::ZstdError => "compression.zstd.ZstdError",
            Kind::LzmaError => "_lzma.LZMAError",
            Kind::ZlibError => "zlib.error",
            Kind::TomlDecodeError => "tomllib.TOMLDecodeError",
            Kind::JsonDecodeError => "json.decoder.JSONDecodeError",
            Kind::StatisticsError => "statistics.StatisticsError",
            Kind::SqliteError => "sqlite3.Error",
            Kind::SqliteDatabaseError => "sqlite3.DatabaseError",
            Kind::SqliteProgrammingError => "sqlite3.ProgrammingError",
            Kind::SqliteOperationalError => "sqlite3.OperationalError",
            Kind::SqliteIntegrityError => "sqlite3.IntegrityError",
            Kind::SqliteDataError => "sqlite3.DataError",
            Kind::StructError => "struct.error",
            Kind::PatternError => "re.PatternError",
            Kind::GetPassWarning => "getpass.GetPassWarning",
            Kind::PickleError => "_pickle.PickleError",
            Kind::PicklingError => "_pickle.PicklingError",
            Kind::UnpicklingError => "_pickle.UnpicklingError",
            Kind::CancelledError => "asyncio.exceptions.CancelledError",
            Kind::BadZipFile => "zipfile.BadZipFile",
            Kind::IllegalMonthError => "calendar.IllegalMonthError",
            Kind::IllegalWeekdayError => "calendar.IllegalWeekdayError",
            Kind::PackageNotFoundError => "importlib.metadata.PackageNotFoundError",
            Kind::UnsupportedOperation => "io.UnsupportedOperation",
            kind => kind.name(),
        }
    }
}

impl Drop for Exception {
    /// Release uniquely owned cause tails iteratively, including very long chains.
    fn drop(&mut self) {
        let mut next = self.take_cause();
        while let Some(cause) = next {
            let Ok(object) = crate::ObjectOwner::try_unwrap(cause) else {
                break;
            };
            let Storage::Exception(mut exception) = object.0.into_inner() else {
                unreachable!("exception causes have exact exception storage");
            };
            next = exception.take_cause();
        }
    }
}

/// An owned error returned from a storage access before pending state is changed.
pub(crate) struct Error {
    kind: Kind,
    // A missing payload uses the preallocated MemoryError when raised.
    payload: Option<Payload>,
    cause: Option<ErrorOwner>,
}

enum ErrorOwner {
    Cause(crate::ObjectOwner),
    Raised(crate::ObjectOwner),
}

impl Error {
    /// Carry an already raised callback exception through fallible cursor
    /// composition without turning a failed pull into ordinary exhaustion.
    pub(super) fn raised(owner: crate::ObjectOwner) -> Self {
        Self {
            kind: kind_of(&owner),
            payload: None,
            cause: Some(ErrorOwner::Raised(owner)),
        }
    }

    pub(super) fn exit_status(status: i32) -> Self {
        let word = crate::Int::small(i64::from(status)).unwrap().into_raw();
        // SAFETY: the tagged integer transfers its owned word to the exception.
        let code = unsafe { OwnedWord::from_owned(word, WordKind::new(2)) };
        Self {
            kind: Kind::SystemExit,
            payload: Some(Payload::Exit(Some(code))),
            cause: None,
        }
    }

    pub(crate) fn new(kind: Kind, message: impl Into<Str>) -> Self {
        Self {
            kind,
            payload: Some(Payload::Message(StrOwner::new(message.into()))),
            cause: None,
        }
    }

    /// Preserve a single object argument while displaying its Python representation.
    pub(super) fn object_argument(kind: Kind, message: String, argument: OwnedWord) -> Self {
        Self {
            kind,
            payload: Some(Payload::Arguments(Box::new(BuiltinArguments {
                message: StrOwner::new(message.into()),
                args: smallvec::smallvec![argument],
                os_paths: None,
            }))),
            cause: None,
        }
    }

    pub(super) fn negative_geometric_input(value: OwnedWord, repr: String) -> Self {
        const MESSAGE: &str = "No negative inputs allowed";
        Self {
            kind: Kind::StatisticsError,
            payload: Some(Payload::Arguments(Box::new(BuiltinArguments {
                message: StrOwner::new(format!("('{MESSAGE}', {repr})").into()),
                args: smallvec::smallvec![Self::string_arg(MESSAGE), value],
                os_paths: None,
            }))),
            cause: None,
        }
    }

    /// SyntaxError distinguishes the rendered location from the message
    /// and from its positional arguments. An unexpected EOF carries line
    /// attributes even when the exception has only one argument.
    pub(super) fn tokenizer_issue(kind: Kind, issue: imre_ast::tokenizer::Issue) -> Self {
        Self::syntax_issue(kind, issue, "<string>")
    }

    pub(super) fn syntax_issue(
        kind: Kind,
        issue: imre_ast::tokenizer::Issue,
        filename: &str,
    ) -> Self {
        if kind == Kind::OverflowError {
            return Self::new(kind, issue.message);
        }
        let location = if let Some(text) = issue.text {
            let end = |n| {
                if kind == Kind::SyntaxError {
                    Self::int_arg(crate::Int::from(n))
                } else {
                    // SAFETY: the None word is always zero and has no owner.
                    unsafe { OwnedWord::from_owned(0, WordKind::new(0)) }
                }
            };
            let fields = [
                Self::string_arg(filename),
                Self::int_arg(crate::Int::from(issue.line)),
                Self::int_arg(crate::Int::from(issue.offset)),
                Self::string_arg(text),
                end(issue.line),
                end(issue.offset),
            ];
            match super::records::tuples::tuple_from_words(fields.into_iter()) {
                Ok(word) => Some(word),
                Err(error) => return error,
            }
        } else {
            None
        };
        Self {
            kind,
            payload: Some(Payload::Syntax(Rc::new(SyntaxDiagnostic {
                filename: Str::new(filename),
                msg: StrOwner::new(issue.message.into()),
                line: issue.line,
                offset: issue.offset,
                location,
            }))),
            cause: None,
        }
    }

    fn string_arg(text: impl Into<Str>) -> OwnedWord {
        let word = StrOwner::into_raw(StrOwner::new(text.into())) as Word;
        // SAFETY: kind 3 owns the transferred string allocation.
        unsafe { OwnedWord::from_owned(word, WordKind::new(3)) }
    }

    fn int_arg(value: crate::Int) -> OwnedWord {
        // SAFETY: kind 2 owns an integer word, whether tagged or allocated.
        unsafe { OwnedWord::from_owned(value.into_raw(), WordKind::new(2)) }
    }

    /// Store errno and strerror in args and retain original path values separately.
    pub(super) fn from_errno(
        kind: Kind,
        errno: i32,
        description: &str,
        filename: Option<Filename>,
        filename2: Option<Filename>,
    ) -> Self {
        let message = format!("[Errno {errno}] {description}");
        let os_paths = filename.map(|first| {
            Box::new(os::Filenames {
                first,
                second: filename2,
            })
        });
        Self::errno_arguments(kind, errno, description, message, os_paths, None)
    }

    /// Float power reports the platform range error as two OverflowError arguments.
    pub(crate) fn range_overflow() -> Self {
        let code = libc::ERANGE;
        let description = errno::Errno(code).to_string();
        let message = format!("({code}, {})", string_repr(&description).as_str());
        Self::errno_arguments(Kind::OverflowError, code, &description, message, None, None)
    }

    pub(super) fn blocked_write(errno: i32, accepted: usize) -> Self {
        let description = crate::BlockedWrite::DESCRIPTION;
        Self::errno_arguments(
            Kind::BlockingIOError,
            errno,
            description,
            format!("[Errno {errno}] {description}"),
            None,
            Some(accepted),
        )
    }

    fn errno_arguments(
        kind: Kind,
        errno: i32,
        description: &str,
        message: String,
        os_paths: Option<Box<os::Filenames>>,
        accepted: Option<usize>,
    ) -> Self {
        let mut args = smallvec::smallvec![
            Self::int_arg(crate::Int::small(i64::from(errno)).unwrap()),
            Self::string_arg(description),
        ];
        if let Some(count) = accepted {
            args.push(Self::int_arg(crate::Int::from_usize(count)));
        }
        Self {
            kind,
            payload: Some(Payload::Arguments(Box::new(BuiltinArguments {
                message: StrOwner::new(message.into()),
                args,
                os_paths,
            }))),
            cause: None,
        }
    }

    /// Codecs expose the original object and half-open character or byte interval in args.
    fn unicode_codec(
        kind: Kind,
        codec: &str,
        object: OwnedWord,
        bounds: std::ops::Range<usize>,
        reason: &str,
        message: String,
    ) -> Self {
        let args = smallvec::smallvec![
            Self::string_arg(codec),
            object,
            Self::int_arg(crate::Int::from_usize(bounds.start)),
            Self::int_arg(crate::Int::from_usize(bounds.end)),
            Self::string_arg(reason),
        ];
        Self {
            kind,
            payload: Some(Payload::Arguments(Box::new(BuiltinArguments {
                message: StrOwner::new(message.into()),
                args,
                os_paths: None,
            }))),
            cause: None,
        }
    }

    pub(crate) fn unicode_decode(
        codec: &str,
        bytes: crate::BytesOwner,
        bounds: std::ops::Range<usize>,
        reason: &str,
        message: String,
    ) -> Self {
        // SAFETY: kind 8 owns the immutable input of the failed decode.
        let object = unsafe {
            OwnedWord::from_owned(crate::BytesOwner::into_raw(bytes) as Word, WordKind::new(8))
        };
        Self::unicode_codec(
            Kind::UnicodeDecodeError,
            codec,
            object,
            bounds,
            reason,
            message,
        )
    }

    pub(super) fn unicode_encode(
        codec: &str,
        text: crate::StrOwner,
        bounds: std::ops::Range<usize>,
        reason: &str,
        message: String,
    ) -> Self {
        // SAFETY: kind 3 owns the Unicode input of the failed encode.
        let object =
            unsafe { OwnedWord::from_owned(StrOwner::into_raw(text) as Word, WordKind::new(3)) };
        Self::unicode_codec(
            Kind::UnicodeEncodeError,
            codec,
            object,
            bounds,
            reason,
            message,
        )
    }

    pub(super) fn is_os_error(&self) -> bool {
        self.kind.matches(Kind::OSError)
    }

    pub(super) fn is_kind(&self, kind: Kind) -> bool {
        self.kind == kind
    }

    /// Read the parser's description, document, and character offset.
    #[cfg(test)]
    pub(crate) fn json_decode_fields(&self) -> Option<(&str, &str, usize)> {
        match &self.payload {
            Some(Payload::Json(error)) => Some((&error.msg, &error.doc, error.pos)),
            _ => None,
        }
    }

    pub(super) fn json_decode(
        msg: &str,
        doc: StrOwner,
        pos: usize,
        lineno: usize,
        colno: usize,
    ) -> Self {
        Self {
            kind: Kind::JsonDecodeError,
            payload: Some(Payload::Json(Rc::new(JsonError {
                msg: StrOwner::new(Str::from(msg)),
                doc,
                pos,
                lineno,
                colno,
            }))),
            cause: None,
        }
    }

    pub(crate) fn allocation() -> Self {
        Self {
            kind: Kind::MemoryError,
            payload: None,
            cause: None,
        }
    }

    /// Installs a constant diagnostic, preserving a catchable error if either owner cannot grow.
    pub(crate) fn return_static_message<T>(kind: Kind, message: &'static str, sentinel: T) -> T {
        Self::return_checked_message(kind, Str::const_new(message), sentinel)
    }

    pub(crate) fn return_checked_message<T>(kind: Kind, message: Str, sentinel: T) -> T {
        let error = StrOwner::try_new(message).and_then(|message| {
            crate::ObjectOwner::try_new(exception_object(kind, Payload::Message(message), None))
        });
        match error {
            Ok(error) => publish_raised(error),
            Err(_) => Self::memory_error().raise(),
        }
        sentinel
    }

    /// Fall back to a reserved, argument-free MemoryError if the message owner cannot grow.
    pub(crate) fn memory_error_with_message(message: &'static str) -> Self {
        let payload =
            StrOwner::try_new(Str::const_new(message)).map_or(Payload::Empty, Payload::Message);
        Self {
            payload: Some(payload),
            ..Self::memory_error()
        }
    }

    pub(super) fn without_args(kind: Kind) -> Self {
        Self {
            kind,
            payload: Some(Payload::Empty),
            cause: None,
        }
    }

    /// Use Python's argument-free MemoryError when an operation exhausts memory.
    pub(crate) fn memory_error() -> Self {
        Self::without_args(Kind::MemoryError)
    }

    pub(super) fn key(key: OwnedWord) -> Self {
        Self {
            kind: Kind::KeyError,
            payload: Some(Payload::Key(key)),
            cause: None,
        }
    }

    pub(super) fn string_key(key: Str) -> Self {
        let word = StrOwner::into_raw(StrOwner::new(key)) as Word;
        // SAFETY: the new string contributes one owned reference of exact kind 3.
        Self::key(unsafe { OwnedWord::from_owned(word, WordKind::new(3)) })
    }

    pub(crate) fn assignment_index() -> Self {
        Self::new(Kind::IndexError, "list assignment index out of range")
    }

    pub(crate) fn index() -> Self {
        Self::new(Kind::IndexError, "list index out of range")
    }

    #[cfg(test)]
    pub(crate) fn decode_args(&self) -> Option<CodecErrorArgs<'_, &[u8]>> {
        self.codec_args(Kind::UnicodeDecodeError, 8, |word| {
            // SAFETY: codec_args checked the bytes tag and self retains the object.
            unsafe { (&*(word as *const crate::Bytes)).as_slice() }
        })
    }

    #[cfg(test)]
    fn codec_args<T>(
        &self,
        kind: Kind,
        tag: u32,
        input: impl FnOnce(Word) -> T,
    ) -> Option<CodecErrorArgs<'_, T>> {
        let Some(Payload::Arguments(arguments)) = &self.payload else {
            return None;
        };
        let [encoding, object, start, end, reason] = arguments.args.as_slice() else {
            return None;
        };
        if self.kind != kind
            || [encoding, object, start, end, reason].map(|arg| arg.kind.raw()) != [3, tag, 2, 2, 3]
        {
            return None;
        }
        // SAFETY: the checked tags and owned arguments root these borrows for the life of self.
        unsafe {
            Some(CodecErrorArgs {
                encoding: (&*(encoding.word as *const Str)).as_str(),
                object: input(object.word),
                start: crate::Int::borrow(start.word).to_i64()?,
                end: crate::Int::borrow(end.word).to_i64()?,
            })
        }
    }

    pub(crate) fn os_errno(&self) -> Option<i64> {
        if !self.kind.matches(Kind::OSError) {
            return None;
        }
        let Some(Payload::Arguments(arguments)) = &self.payload else {
            return None;
        };
        let [code, description] = arguments.args.as_slice() else {
            return None;
        };
        if code.kind.raw() != 2 || description.kind.raw() != 3 {
            return None;
        }
        // SAFETY: the checked code argument is an owned integer.
        unsafe { crate::Int::borrow(code.word).to_i64() }
    }

    /// Copytree aggregates only OS failures; language errors still escape intact.
    pub(super) fn into_os_message(self) -> Result<StrOwner> {
        if !self.kind.matches(Kind::OSError) {
            return Err(self);
        }
        let error = self.into_object();
        // SAFETY: this fresh exception owns its payload throughout the read.
        unsafe { error.0.with(Storage::exception_message) }.map_err(|_| Error::allocation())
    }

    /// Retain the original exception when a native operation translates an error.
    pub(super) fn with_cause(mut self, cause: Self) -> Self {
        self.cause = Some(ErrorOwner::Cause(cause.into_object()));
        self
    }

    pub(crate) fn with_pending_cause(mut self) -> Self {
        self.cause = take_pending().map(ErrorOwner::Cause);
        self
    }

    fn into_object(self) -> crate::ObjectOwner {
        let cause = match self.cause {
            Some(ErrorOwner::Raised(owner)) => return owner,
            Some(ErrorOwner::Cause(owner)) => Some(owner),
            None => None,
        };
        match self.payload {
            Some(payload @ (Payload::Empty | Payload::Message(_)))
                if self.kind == Kind::MemoryError && cause.is_none() =>
            {
                if matches!(payload, Payload::Message(_))
                    && let Ok(error) =
                        crate::ObjectOwner::try_new(exception_object(self.kind, payload, None))
                {
                    return error;
                }
                MEMORY_ERRORS.with(|errors| memory_error_slot(errors).borrow().clone())
            }
            Some(payload) => exception_with_cause(self.kind, payload, cause),
            None => SEQUENCE_ALLOCATION_ERROR.with_borrow(crate::ObjectOwner::clone),
        }
    }

    pub(super) fn into_exception(self) -> crate::ObjectOwner {
        self.into_object()
    }

    /// Installs this error only after any runtime storage access has ended.
    /// Keep exception allocation and cleanup out of successful access paths.
    #[cold]
    #[inline(never)]
    pub(crate) fn raise(self) {
        // Allocation failures use reserved exception owners and cannot retain a handler.
        // A callback exception already has its original context.
        if self.kind == Kind::MemoryError || matches!(self.cause, Some(ErrorOwner::Raised(_))) {
            replace_pending(Some(self.into_object()));
        } else {
            publish_raised(self.into_object());
        }
    }

    /// Returns a failure sentinel after installing the owned exception.
    #[cold]
    #[inline(never)]
    pub(crate) fn returning<T>(self, sentinel: T) -> T {
        self.raise();
        sentinel
    }
}

pub(crate) type Result<T> = std::result::Result<T, Error>;

/// Converts an internal Result at the ABI boundary, after storage borrows end.
/// Inline the success path so callers can return the value directly.
#[inline(always)]
pub(crate) fn finish<T>(result: Result<T>, sentinel: T) -> T {
    result.unwrap_or_else(|error| error.returning(sentinel))
}

// CPython reserves sixteen distinct errors and uses one last-resort instance
// while all sixteen are still observable by callers.
const MEMORY_ERROR_RESERVE: usize = 16;
const SEQUENCE_ALLOCATION_MESSAGE: &str = "sequence allocation failed";

thread_local! {
    static MEMORY_ERRORS: [RefCell<crate::ObjectOwner>; MEMORY_ERROR_RESERVE + 1] =
        std::array::from_fn(|_| RefCell::new(new_exception(Kind::MemoryError, Payload::Empty)));
    static RECORD_ALLOCATION_ERROR: RefCell<crate::ObjectOwner> = RefCell::new(new_exception(
        Kind::MemoryError, StrOwner::new(Str::new("record allocation failed")),
    ));
    static SEQUENCE_ALLOCATION_ERROR: RefCell<crate::ObjectOwner> = RefCell::new(new_exception(
        Kind::MemoryError, StrOwner::new(Str::new(SEQUENCE_ALLOCATION_MESSAGE)),
    ));
    static PENDING: RefCell<Option<crate::ObjectOwner>> = const { RefCell::new(None) };
    static ACTIVE: RefCell<Option<crate::ObjectOwner>> = const { RefCell::new(None) };
    // The non-Drop mirror lets successful calls query one TLS byte without
    // initializing or checking the owning cell's destructor/borrow state.
    // Only replace_pending/take_pending mutate the owner; both synchronize this
    // flag before dropping displaced owners. The single-thread, no-callback
    // contract makes the brief interval between owner and flag writes unobservable.
    static PENDING_PRESENT: Cell<bool> = const { Cell::new(false) };
}

/// Prepare allocation errors and exception state before generated code starts.
#[unsafe(no_mangle)]
pub extern "C" fn imre_record_error_init() {
    MEMORY_ERRORS.with(|_| ());
    RECORD_ALLOCATION_ERROR.with(|_| ());
    SEQUENCE_ALLOCATION_ERROR.with(|_| ());
    PENDING.with(|_| ());
    ACTIVE.with(|_| ());
}

#[cold]
pub(super) fn record_allocation_failed() {
    RECORD_ALLOCATION_ERROR
        .with_borrow(|error| replace_pending(Some(crate::ObjectOwner::clone(error))));
}

#[cold]
pub(crate) fn sequence_allocation_failed() {
    SEQUENCE_ALLOCATION_ERROR
        .with_borrow(|error| replace_pending(Some(crate::ObjectOwner::clone(error))));
}

/// # Safety
/// The compiler supplies its current optional frame owner and a rooted nullable manager.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_prepare_directory_frame(
    frame: *const Object,
    manager: *const Object,
    count: Word,
) -> *const Object {
    // SAFETY: the caller roots the nullable manager while checking its cleanup state.
    if !frame.is_null() || !unsafe { armed_directory(manager) } {
        return frame;
    }
    let mut error = SEQUENCE_ALLOCATION_ERROR.with_borrow(|template| {
        // SAFETY: the template is a live immutable exception.
        unsafe { template.0.with(|storage| storage.exception().clone()) }
    });
    error.details = Some(crate::Shared::new(ExceptionDetails {
        directories: Some(Rc::new(DirectoryFrame {
            managers: Vec::with_capacity(crate::usize_of(count)),
            outer: None,
        })),
        ..ExceptionDetails::default()
    }));
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::Exception(error),
    ))))
}

unsafe fn armed_directory(manager: *const Object) -> bool {
    if manager.is_null() {
        return false;
    }
    // SAFETY: the compiled local roots the present manager.
    unsafe {
        object(manager).0.with(|storage|
            matches!(storage, Storage::DirectoryContext(context) if context.needs_cleanup()))
    }
}

/// # Safety
/// The compiler owns the unpublished frame and visits at most its reserved number
/// of nullable directory-manager slots before transferring the frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_error_frame_keep_directory(
    frame: *const Object,
    manager: *const Object,
) {
    // SAFETY: the frame still owns each generated local it visits.
    if unsafe { armed_directory(manager) } {
        // SAFETY: frame is an exclusive, unpublished traceback shell.
        unsafe {
            object(frame).0.with_mut(|storage| {
                let Storage::Exception(error) = storage else {
                    unreachable!()
                };
                let roots = &mut Rc::get_mut(error.details_mut().directories.as_mut().unwrap())
                    .unwrap()
                    .managers;
                if !roots
                    .iter()
                    .any(|root| crate::ObjectOwner::as_ptr(root) == manager)
                {
                    roots.push(crate::ObjectOwner::acquire_word(manager as Word));
                }
            })
        }
    }
}

/// # Safety
/// The caller transfers its single prepared frame reference after recording its managers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_error_attach_directory_frame(frame: *const Object) {
    // SAFETY: this consumes the compiler's one reserved frame owner.
    let frame = unsafe { crate::ObjectOwner::from_raw(frame) };
    // SAFETY: the frame is still private to this unwind.
    let details = unsafe {
        frame.0.with_mut(|storage| {
            let Storage::Exception(error) = storage else {
                unreachable!()
            };
            error.details.take().unwrap()
        })
    };
    if details.directories.as_ref().unwrap().managers.is_empty() {
        return;
    }
    PENDING.with_borrow(|slot| {
        let Some(pending) = slot.as_ref() else { return };
        let rotate = |template: &RefCell<crate::ObjectOwner>| {
            if !crate::ObjectOwner::ptr_eq(&template.borrow(), pending) {
                return false;
            }
            // Move the spare into the cache. Existing aliases keep the exact pending
            // exception and its traceback, including an alias saved before a re-raise.
            // SAFETY: the cached allocation error has an immutable message payload.
            let mut pristine = unsafe { pending.0.with(|storage| storage.exception().clone()) };
            pristine.details = None;
            pristine.suppress_context = false;
            // SAFETY: the consumed frame shell is still unpublished.
            unsafe {
                frame
                    .0
                    .with_mut(|storage| *storage = Storage::Exception(pristine))
            };
            template.replace(frame.clone());
            true
        };
        if !RECORD_ALLOCATION_ERROR.with(rotate) && !SEQUENCE_ALLOCATION_ERROR.with(rotate) {
            MEMORY_ERRORS.with(|errors| errors.iter().any(rotate));
        }
        // SAFETY: attaching preallocated roots preserves the live exception identity.
        unsafe {
            pending.0.with_mut(|storage| {
                let Storage::Exception(error) = storage else {
                    unreachable!()
                };
                error.attach_directory_frame(details);
            })
        };
    });
}

fn new_exception(kind: Kind, payload: impl Into<Payload>) -> crate::ObjectOwner {
    exception_with_cause(kind, payload.into(), None)
}

fn exception_with_cause(
    kind: Kind,
    payload: Payload,
    cause: Option<crate::ObjectOwner>,
) -> crate::ObjectOwner {
    crate::ObjectOwner::new(exception_object(kind, payload, cause))
}

fn exception_object(kind: Kind, payload: Payload, cause: Option<crate::ObjectOwner>) -> Object {
    Object(StorageCell::new(Storage::Exception(Exception {
        kind,
        payload,
        suppress_context: cause.is_some(),
        details: cause.map(|cause| {
            crate::Shared::new(ExceptionDetails {
                cause: Some(cause),
                ..Default::default()
            })
        }),
    })))
}

pub(super) fn kind_of(error: &Object) -> Kind {
    // SAFETY: the task holds an immutable exact exception throughout the read.
    unsafe { error.0.with(Storage::exception_kind) }
}

/// Wrap an escaping StopIteration with the RuntimeError message for its frame kind.
pub(super) fn wrap_stop_iteration(error: crate::ObjectOwner, message: &str) -> crate::ObjectOwner {
    if kind_of(&error) != Kind::StopIteration {
        return error;
    }
    exception_with_cause(
        Kind::RuntimeError,
        Payload::Message(StrOwner::new(message.into())),
        Some(error),
    )
}

/// A generator context manager lets the with-body propagate its original exception,
/// including a StopIteration returned as the cause of a RuntimeError.
pub(super) fn propagates_context_exception(
    raised: &crate::ObjectOwner,
    injected: &crate::ObjectOwner,
) -> bool {
    if crate::ObjectOwner::ptr_eq(raised, injected) {
        return true;
    }
    if kind_of(injected) != Kind::StopIteration {
        return false;
    }
    // SAFETY: both exceptions remain rooted throughout the cause identity check.
    unsafe {
        raised.0.with(|storage| {
            let exception = storage.exception();
            exception.kind.matches(Kind::RuntimeError)
                && exception
                    .cause()
                    .is_some_and(|cause| crate::ObjectOwner::ptr_eq(cause, injected))
        })
    }
}

pub(super) fn task_group_errors(errors: Vec<crate::ObjectOwner>) -> crate::ObjectOwner {
    new_exception(
        Kind::ExceptionGroup,
        Payload::Group(errors.into_iter().map(GroupMember::Strong).collect()),
    )
}

/// # Safety
/// The exact exception and canonical index stay rooted for the projection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_async_exception_at(
    error: *const Object,
    index: Word,
) -> *const Object {
    // SAFETY: only an immutable child owner leaves the group's storage.
    let owner: crate::ObjectOwner = unsafe { crate::ObjectOwner::acquire_word(error as Word) };
    // SAFETY: the owner roots the exact group while its child is acquired.
    let result = unsafe {
        owner.0.with(|storage| {
            let exception = storage.exception();
            let Payload::Group(group) = &exception.payload else {
                return Err(Error::new(
                    Kind::AttributeError,
                    format!(
                        "'{}' object has no attribute 'exceptions'",
                        exception.name()
                    ),
                ));
            };
            let index = super::decode_index(&crate::Int::borrow(index))
                .and_then(|index| super::index(index, group.len()))
                .map_err(|_| Error::new(Kind::IndexError, "tuple index out of range"))?;
            Ok(crate::ObjectOwner::into_raw(group[index].get(&owner)))
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// The compiler supplies a child projected from this exact group; both stay
/// rooted during this transfer of relationship ownership.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_async_member_cause(
    child: *const Object,
    group: *const Object,
) -> *const Object {
    // SAFETY: two ordinary, rooted exception objects are accessed in separate
    // scopes. No user code can reenter their storage during ownership transfer.
    unsafe {
        let child: crate::ObjectOwner = crate::ObjectOwner::acquire_word(child as Word);
        let group: crate::ObjectOwner = crate::ObjectOwner::acquire_word(group as Word);
        let mut snapshot = child.0.with(|storage| storage.exception().clone());
        snapshot.set_explicit_cause(None);
        let entry = Rc::new(CausedMember {
            live: RefCell::new(crate::ObjectOwner::downgrade(&child)),
            value: snapshot,
        });
        group.0.with_mut(|storage| {
            let Storage::Exception(parent) = storage else {
                unreachable!()
            };
            let Payload::Group(members) = &mut parent.payload else {
                unreachable!("child belongs to group");
            };
            for member in members.iter_mut() {
                if matches!(member, GroupMember::Strong(target) if crate::ObjectOwner::ptr_eq(target, &child)) {
                    *member = GroupMember::Caused(entry.clone());
                }
            }
            parent.detach_group_args();
        });
        child.0.with_mut(|storage| {
            let Storage::Exception(value) = storage else {
                unreachable!()
            };
            value.set_explicit_cause(Some(group));
        });
        crate::ObjectOwner::into_raw(child)
    }
}

/// Publishes a completed child's rich failure after all input storage borrows end.
#[cold]
pub(super) fn raise_process(error: super::processes::ProcessError) {
    publish_raised(new_exception(
        Kind::CalledProcessError,
        Payload::Process(Box::new(error)),
    ));
}

/// Publishes the immutable deadline snapshot after the child has been reaped.
#[cold]
pub(super) fn raise_timeout(error: super::processes::TimeoutError) {
    publish_raised(new_exception(
        Kind::TimeoutExpired,
        Payload::Timeout(Box::new(error)),
    ));
}

/// Return the visible parent and whether it was installed as an explicit cause.
fn display_parent(owner: &crate::ObjectOwner) -> Option<(crate::ObjectOwner, bool)> {
    exception_parent(owner, false)
}

fn exception_parent(
    owner: &crate::ObjectOwner,
    include_hidden: bool,
) -> Option<(crate::ObjectOwner, bool)> {
    // SAFETY: the owner roots the exception and this borrow cannot call Python.
    unsafe {
        owner.0.with(|s| {
            let e = s.exception();
            e.cause().cloned().map(|cause| (cause, true)).or_else(|| {
                if e.suppress_context && !include_hidden {
                    None
                } else {
                    e.details.as_deref()?.display_context.clone()
                }
            })
        })
    }
}

/// A cause or TaskGroup member can already own the escaping exception. Preserve
/// the visible prefix without forming a strong reference cycle through it.
fn detached_display_prefix(
    active: &crate::ObjectOwner,
    escaping: &crate::ObjectOwner,
) -> Result<crate::ObjectOwner> {
    let mut prefix = Vec::new();
    let mut cursor = Some(active.clone());
    while let Some(node) = cursor {
        if crate::ObjectOwner::ptr_eq(&node, escaping) {
            break;
        }
        let parent = display_parent(&node);
        let explicit = parent.as_ref().is_some_and(|(_, explicit)| *explicit);
        prefix.try_reserve(1).map_err(|_| Error::allocation())?;
        prefix.push((node, explicit));
        cursor = parent.map(|(next, _)| next);
    }
    let mut tail = None;
    for (owner, explicit) in prefix.into_iter().rev() {
        // SAFETY: the rooted source stays live while its display payload is copied.
        let mut copy = unsafe {
            owner.0.with(|s| {
                let mut copy = s.exception().display_snapshot()?;
                if matches!(copy.payload, Payload::Group(_)) {
                    // The built-in group message uses its count and does not format children.
                    copy.payload =
                        Payload::Message(s.exception_message().map_err(|_| Error::allocation())?);
                }
                Ok::<_, Error>(copy)
            })
        }?;
        let metadata = copy.details.take();
        let named = metadata.as_deref().and_then(|d| d.named);
        let layout = metadata.as_deref().and_then(|d| d.layout.clone());
        let mut origins = Vec::new();
        if let Some(original) = metadata.as_deref() {
            origins
                .try_reserve_exact(original.origins.len())
                .map_err(|_| Error::allocation())?;
            origins.extend_from_slice(&original.origins);
        }
        if named.is_some() || layout.is_some() || !origins.is_empty() || tail.is_some() {
            copy.details = Some(
                crate::Shared::try_new(ExceptionDetails {
                    named,
                    layout,
                    origins,
                    display_context: tail.map(|parent| (parent, explicit)),
                    ..Default::default()
                })
                .map_err(|_| Error::allocation())?,
            );
        }
        copy.suppress_context = false;
        tail = Some(
            crate::ObjectOwner::try_new(Object(StorageCell::new(Storage::Exception(copy))))
                .map_err(|_| Error::allocation())?,
        );
    }
    Ok(tail.expect("active and escaping are distinct"))
}

/// A group can retain an escaping exception through a nested member or a member's cause.
fn group_owns_exception(group: &crate::ObjectOwner, target: &crate::ObjectOwner) -> Result<bool> {
    let mut pending = Vec::new();
    // SAFETY: the owner roots all members until the temporary owners are acquired.
    unsafe {
        group.0.with(|storage| {
            if let Payload::Group(members) = &storage.exception().payload {
                pending
                    .try_reserve_exact(members.len())
                    .map_err(|_| Error::allocation())?;
                pending.extend_from_slice(members);
            }
            Ok::<_, Error>(())
        })
    }?;
    if pending.is_empty() {
        return Ok(false);
    }
    let mut visited = std::collections::HashSet::new();
    while let Some(member) = pending.pop() {
        let address = match &member {
            GroupMember::Strong(owner) => {
                if crate::ObjectOwner::ptr_eq(owner, target) {
                    return Ok(true);
                }
                crate::ObjectOwner::as_ptr(owner) as Word
            }
            GroupMember::Caused(entry) => Rc::as_ptr(entry) as Word,
        };
        if visited.contains(&address) {
            continue;
        }
        visited.try_reserve(1).map_err(|_| Error::allocation())?;
        visited.insert(address);
        let mut enqueue = |e: &Exception| -> Result<()> {
            let children = match &e.payload {
                Payload::Group(children) => &children[..],
                _ => &[],
            };
            let context = e.display_context().map(|(owner, _)| owner);
            let parents = [e.cause(), context];
            pending
                .try_reserve(children.len() + parents.iter().flatten().count())
                .map_err(|_| Error::allocation())?;
            pending.extend_from_slice(children);
            pending.extend(
                parents
                    .into_iter()
                    .flatten()
                    .cloned()
                    .map(GroupMember::Strong),
            );
            Ok(())
        };
        match member {
            // SAFETY: the owner roots the member while its outgoing edges are copied.
            GroupMember::Strong(owner) => unsafe { owner.0.with(|s| enqueue(s.exception())) }?,
            GroupMember::Caused(entry) => enqueue(&entry.value)?,
        }
    }
    Ok(false)
}

fn attach_display_context(value: &crate::ObjectOwner, active: crate::ObjectOwner) -> Result<()> {
    if crate::ObjectOwner::ptr_eq(value, &active)
        // SAFETY: the caller roots the escaping exception.
        || unsafe { value.0.with(|s| s.exception().suppress_context) }
    {
        return Ok(());
    }
    let mut node = active.clone();
    let mut detach = false;
    loop {
        if !detach {
            detach = group_owns_exception(&node, value)?;
        }
        // Even suppressed contexts own their parents and can participate in a cycle.
        let Some((next, explicit)) = exception_parent(&node, true) else {
            break;
        };
        if crate::ObjectOwner::ptr_eq(&next, value) {
            if explicit {
                detach = true;
            } else {
                // CPython cuts the preceding implicit edge before reversing this chain.
                // SAFETY: the node is rooted and no other borrow is active.
                unsafe {
                    node.0.with_mut(|s| {
                        let Storage::Exception(e) = s else {
                            unreachable!("exception context")
                        };
                        e.try_details_mut()?.display_context = None;
                        Ok::<_, Error>(())
                    })
                }?;
            }
            break;
        }
        node = next;
    }
    let parent = if detach {
        detached_display_prefix(&active, value)?
    } else {
        active
    };
    // SAFETY: both owners remain rooted while the new edge is installed.
    unsafe {
        value.0.with_mut(|s| {
            let Storage::Exception(e) = s else {
                unreachable!("exception context")
            };
            e.try_details_mut()?.display_context = Some((parent, false));
            Ok(())
        })
    }
}

/// Re-raise a missing encoded key with its original spelling, as in os._Environ.
pub(super) fn raise_key_from_none(key: OwnedWord, encoded: OwnedWord) {
    let missing = new_exception(Kind::KeyError, Payload::Key(encoded));
    if let Some(active) = active_exception()
        && let Err(error) = attach_display_context(&missing, active)
    {
        error.raise();
        return;
    }
    let error = crate::ObjectOwner::new(Object(StorageCell::new(Storage::Exception(Exception {
        kind: Kind::KeyError,
        payload: Payload::Key(key),
        suppress_context: true,
        details: Some(crate::Shared::new(ExceptionDetails {
            display_context: Some((missing, false)),
            ..Default::default()
        })),
    }))));
    replace_pending(Some(error));
}

fn publish_raised(value: crate::ObjectOwner) {
    if let Some(active) = active_exception()
        && let Err(error) = attach_display_context(&value, active)
    {
        error.raise();
        return;
    }
    replace_pending(Some(value));
}

/// Replaces the pending owner without dropping it during a TLS mutable borrow.
pub(super) fn replace_pending(value: Option<crate::ObjectOwner>) {
    let present = value.is_some();
    let previous = PENDING.with(|pending| pending.replace(value));
    PENDING_PRESENT.set(present);
    drop(previous);
}

/// Clears presence before transferring the owner, without dropping under a TLS borrow.
pub(super) fn take_pending() -> Option<crate::ObjectOwner> {
    let pending = PENDING.with(RefCell::take);
    PENDING_PRESENT.set(false);
    pending
}

fn memory_error_slot(
    errors: &[RefCell<crate::ObjectOwner>; MEMORY_ERROR_RESERVE + 1],
) -> &RefCell<crate::ObjectOwner> {
    errors[..MEMORY_ERROR_RESERVE]
        .iter()
        .find(|error| crate::ObjectOwner::strong_count(&error.borrow()) == 1)
        .unwrap_or(&errors[MEMORY_ERROR_RESERVE])
}

/// A suspended task retains the exception dynamically active in its own handlers.
pub(super) fn swap_active(saved: &mut Option<crate::ObjectOwner>) {
    ACTIVE.with(|active| std::mem::swap(&mut *active.borrow_mut(), saved));
}

pub(super) fn active_exception() -> Option<crate::ObjectOwner> {
    ACTIVE.with(|active| active.borrow().clone())
}

/// Quote and escape a string with CPython 3.14's Unicode 16 printability rules.
pub(crate) fn string_repr(value: &str) -> Str {
    let mut result = String::new();
    push_string_repr(value, &mut result);
    Str::from(result)
}

pub(super) fn push_string_repr(value: &str, out: &mut String) {
    write_quoted_repr(value, out).expect("writing to a String cannot fail");
}

pub(super) fn write_quoted_repr(
    value: &str,
    out: &mut impl super::values::ReprTarget,
) -> std::fmt::Result {
    // These printable ASCII strings use single quotes and have no escapes.
    if value
        .bytes()
        .all(|byte| (b' '..=b'~').contains(&byte) && !matches!(byte, b'\'' | b'\\'))
    {
        let size = value.len().checked_add(2).ok_or(std::fmt::Error)?;
        let buffer = out.quoted_buffer(size)?;
        buffer.push('\'');
        buffer.push_str(value);
        buffer.push('\'');
        return Ok(());
    }
    let (escaped, correct_printability, size) = quoted_layout(value)?;
    write_escaped_string(&escaped, out.quoted_buffer(size)?, correct_printability)
}

fn quoted_layout(
    value: &str,
) -> std::result::Result<(UnicodeEscape<'_>, bool, usize), std::fmt::Error> {
    let escaped = UnicodeEscape::new_repr(value);
    let extra = if value.is_ascii() {
        0
    } else {
        value
            .chars()
            .filter(|&ch| crate::integer_text::newer_printable(ch))
            .fold(0usize, |extra, ch| {
                let width = if ch <= '\u{ffff}' { 6 } else { 10 };
                extra.saturating_add(width - ch.len_utf8())
            })
    };
    let size = escaped
        .layout()
        .len
        .and_then(|body| body.checked_add(2)?.checked_add(extra))
        .ok_or(std::fmt::Error)?;
    Ok((escaped, extra != 0, size))
}

pub(crate) fn write_string_repr(value: &str, out: &mut impl std::fmt::Write) -> std::fmt::Result {
    write_escaped_string(&UnicodeEscape::new_repr(value), out, !value.is_ascii())
}

/// Render the portable spelling into a container repr without first copying the whole path.
/// A literal backslash is the only character whose quoted spelling starts with two backslashes.
pub(super) fn write_windows_path_repr(
    value: &str,
    out: &mut impl super::values::ReprTarget,
) -> std::fmt::Result {
    struct PosixSeparators<'a> {
        out: &'a mut String,
        escape: bool,
    }

    impl std::fmt::Write for PosixSeparators<'_> {
        fn write_char(&mut self, ch: char) -> std::fmt::Result {
            if self.escape {
                if ch == '\\' {
                    self.out.push('/');
                } else {
                    self.out.push('\\');
                    self.out.push(ch);
                }
                self.escape = false;
            } else if ch == '\\' {
                self.escape = true;
            } else {
                self.out.push(ch);
            }
            Ok(())
        }

        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            for ch in text.chars() {
                self.write_char(ch)?;
            }
            Ok(())
        }
    }

    let (escaped, correct_printability, size) = quoted_layout(value)?;
    // Each quoted backslash is replaced by a single slash.
    let size = size - value.bytes().filter(|&byte| byte == b'\\').count();
    let mut writer = PosixSeparators {
        out: out.quoted_buffer(size)?,
        escape: false,
    };
    write_escaped_string(&escaped, &mut writer, correct_printability)?;
    debug_assert!(!writer.escape);
    Ok(())
}

fn write_escaped_string(
    escaped: &UnicodeEscape<'_>,
    out: &mut impl std::fmt::Write,
    correct_printability: bool,
) -> std::fmt::Result {
    let quote = escaped.layout().quote.as_char();
    out.write_char(quote)?;
    if correct_printability {
        escaped.write_body(&mut Unicode16Repr(out))?;
    } else {
        escaped.write_body(out)?;
    }
    out.write_char(quote)
}

/// Stream Ruff's escaped body, escaping characters first assigned after Unicode 16.
struct Unicode16Repr<'a, W>(&'a mut W);

impl<W: std::fmt::Write> std::fmt::Write for Unicode16Repr<'_, W> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let mut start = 0;
        if !text.is_ascii() {
            for (i, ch) in text
                .char_indices()
                .filter(|&(_, ch)| crate::integer_text::newer_printable(ch))
            {
                self.0.write_str(&text[start..i])?;
                let code = u32::from(ch);
                if code <= 0xffff {
                    write!(self.0, "\\u{code:04x}")?;
                } else {
                    write!(self.0, "\\U{code:08x}")?;
                }
                start = i + ch.len_utf8();
            }
        }
        self.0.write_str(&text[start..])
    }
}

/// Acquires nullable exception input without retaining a storage reference.
unsafe fn acquire_exception(value: *const Object) -> Option<crate::ObjectOwner> {
    if value.is_null() {
        return None;
    }
    // SAFETY: the caller roots the object; only immutable kind metadata escapes.
    unsafe { object(value).0.with(Storage::exception_kind) };
    // SAFETY: the shape-checked handle remains rooted throughout acquisition.
    Some(unsafe { crate::ObjectOwner::acquire_word(value as Word) })
}

impl Storage {
    fn exception(&self) -> &Exception {
        match self {
            Self::Exception(exception) => exception,
            _ => fail("SystemError", "expected an exception object"),
        }
    }

    fn exception_kind(&self) -> Kind {
        self.exception().kind
    }

    fn exception_message(&self) -> Rendered {
        use std::fmt::Write as _;
        match &self.exception().payload {
            Payload::Import(err) if self.exception().kind == Kind::PackageNotFoundError => {
                let (kind, word) = err
                    .package_name()
                    .map_err(|e| e.returning(std::fmt::Error))?;
                let name = super::boxed_values::word_text(kind, word, false)?;
                let mut text = String::new();
                write!(
                    super::values::ReprWriter(&mut text),
                    "No package metadata was found for {name}"
                )?;
                rendered(text.into())
            }
            Payload::Import(err) => err.message(),
            Payload::Positional(args) => args.message(self.exception().quotes_single_key()),
            Payload::ExitArguments(args) => args.message(false),
            Payload::Exit(Some(code)) => {
                super::boxed_values::word_text(code.kind, code.word, false)
            }
            Payload::Exit(None) | Payload::Empty => rendered(Str::new("")),
            Payload::Message(message) => Ok(message.clone()),
            Payload::Arguments(arguments) => match &arguments.os_paths {
                Some(paths) => paths.message(&arguments.message),
                None => Ok(arguments.message.clone()),
            },
            Payload::Syntax(error) => {
                let mut text = String::new();
                write!(
                    super::values::ReprWriter(&mut text),
                    "{} ({}, line {})",
                    error.msg,
                    error.filename,
                    error.line
                )?;
                rendered(text.into())
            }
            Payload::Json(e) => {
                let mut text = String::new();
                write!(
                    super::values::ReprWriter(&mut text),
                    "{}: line {} column {} (char {})",
                    e.msg,
                    e.lineno,
                    e.colno,
                    e.pos
                )?;
                rendered(text.into())
            }
            Payload::Process(process) => rendered(process.message()?),
            Payload::Timeout(timeout) => rendered(timeout.message()?),
            Payload::Key(key) => super::boxed_values::word_text(key.kind, key.word, true),
            Payload::Tree(errors) => errors.message(),
            Payload::Group(members) => {
                let count = members.len();
                let suffix = if count == 1 { "" } else { "s" };
                let mut text = String::new();
                write!(
                    super::values::ReprWriter(&mut text),
                    "unhandled errors in a TaskGroup ({count} sub-exception{suffix})"
                )?;
                rendered(text.into())
            }
        }
    }
}

/// # Safety
/// The caller roots an exception and supplies the field selector emitted by the
/// compiler. On success, string and integer fields transfer independent owners.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_error_field(value: *const Object, field: u32) -> Word {
    // SAFETY: the exception stays live until the field has been acquired.
    let result = unsafe {
        object(value).0.with(|storage| {
            let exception = storage.exception();
            if let Payload::Syntax(e) = &exception.payload {
                match field {
                    0 => return Ok(StrOwner::into_raw(e.msg.clone()) as usize),
                    3 => return Ok(crate::Int::from(e.line).into_raw()),
                    5 => return Ok(crate::Int::from(e.offset).into_raw()),
                    _ => {}
                }
            }
            if let Payload::Json(e) = &exception.payload
                && field < 5
            {
                return Ok(match field {
                    0 => StrOwner::into_raw(e.msg.clone()) as Word,
                    1 => StrOwner::into_raw(e.doc.clone()) as Word,
                    2 => crate::Int::from_usize(e.pos).into_raw(),
                    3 => crate::Int::from_usize(e.lineno).into_raw(),
                    4 => crate::Int::from_usize(e.colno).into_raw(),
                    _ => unreachable!("invalid JSON exception field"),
                });
            }
            let name = ["msg", "doc", "pos", "lineno", "colno", "offset"][field as usize];
            Err(Error::new(
                Kind::AttributeError,
                format!("'{}' object has no attribute '{name}'", exception.name()),
            ))
        })
    };
    finish(result, 0)
}

/// Construct SystemExit with its original code. Kind 4 denotes an omitted
/// argument; 0, 1, 2, 3 and 6 represent None, bool, int, str and tuple.
///
/// # Safety
/// The caller roots the scalar, string or tuple described by `kind`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_system_exit_new(kind: u32, word: Word) -> *const Object {
    let code = (kind != 4).then(|| {
        // SAFETY: the caller roots the argument through this acquisition.
        unsafe { WordKind::new(kind).acquire(word) }
    });
    crate::ObjectOwner::into_raw(new_exception(Kind::SystemExit, Payload::Exit(code)))
}

/// Acquire an immutable view of the heterogeneous `SystemExit.code` scalar.
///
/// # Safety
/// `value` is a rooted builtin exception.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_system_exit_code(value: *const Object) -> *const Object {
    // SAFETY: the caller roots the exception. Only an owned code or a copied kind escapes.
    let snapshot = unsafe {
        (*value)
            .0
            .with(|storage| storage.exception().exit_code_snapshot())
    };
    let code = match snapshot {
        Ok(code) => code,
        Err(kind) => {
            return Error::new(
                Kind::AttributeError,
                format!("'{}' object has no attribute 'code'", kind.name()),
            )
            .returning(std::ptr::null());
        }
    };
    let (kind, word) = code
        .as_ref()
        .map_or((0, 0), |code| (code.kind.raw(), code.word));
    // SAFETY: the snapshot roots the word while boxing inspects its concrete storage.
    unsafe { super::boxed_values::imre_box_value(kind, word) }
}

pub(super) unsafe fn exit_word(value: *const Object) -> (WordKind, Word) {
    // SAFETY: the caller roots the boxed value or scalar module member.
    unsafe {
        (*value)
            .0
            .with(projected_word)
            .expect("checked boxed value")
    }
}

/// Borrow the Python value held by a boxed view or a scalar module member.
pub(super) fn projected_word(storage: &Storage) -> Option<(WordKind, Word)> {
    match storage {
        Storage::ObjectValue(v) => Some((v.kind, v.word)),
        Storage::ModuleMember(m) => m.scalar().map(|(k, w)| (WordKind::new(k), w)),
        _ => None,
    }
}

/// Identify the scalar type for an isinstance check on the original code.
///
/// # Safety
/// The caller roots a code view from `imre_system_exit_code`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_system_exit_code_kind(value: *const Object) -> u32 {
    // SAFETY: the caller roots the boxed value and any typed index throughout this borrow.
    if let Some(kind) = unsafe { super::errno::with_nonscalar_member(object(value), |m| m.kind()) }
    {
        return kind;
    }
    // Kind 5 is shared by native containers. A projected list or child
    // exception is not a dictionary just because it has an Object owner.
    // SAFETY: the view owns this Object throughout the inspection.
    unsafe {
        let (kind, word) = exit_word(value);
        if kind.raw() == 5 {
            return object(word as *const Object).0.with(|s| match s {
                Storage::Sequence(_) => 4,
                Storage::Dictionary(_) => 5,
                Storage::Set(_) => 12,
                Storage::ByteArray(_) => 21,
                Storage::File(file) => file.memory_class().map_or(15, |(_, kind)| kind),
                _ => 15,
            });
        }
        if kind.raw() == 6
            && super::records::descriptor(word as *const Word)
                .class_semantics()
                .is_some()
        {
            return 15; // a nominal record does not implement the tuple protocol
        }
        kind.raw()
    }
}

/// Render an exit code as a Python value, including None for a missing argument.
///
/// # Safety
/// `value` is a rooted code view returned by `imre_system_exit_code`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_system_exit_code_text(value: *const Object) -> *const Str {
    // SAFETY: the caller roots the boxed value and any typed index throughout this borrow.
    if let Some(text) = unsafe { super::errno::with_nonscalar_member(object(value), |m| m.text(0)) }
    {
        return text;
    }
    // SAFETY: the caller roots the immutable exit payload.
    unsafe {
        let (kind, word) = exit_word(value);
        super::boxed_values::checked_text(kind, word, false)
    }
}

/// Compare a retained field against another Python value (including a field view).
///
/// # Safety
/// `value` is a rooted code view. `word` is rooted with kind 0 (None), 1
/// (bool), 2 (int), 3 (str), 5 (another object view), 6 (tuple), 8 (bytes), or
/// 17 (a concrete dictionary or memory stream), or 18 (a typed list).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_system_exit_code_equal(
    value: *const Object,
    kind: u32,
    word: Word,
) -> u32 {
    // The compiler uses 5 for a second boxed view and 17 for a concrete
    // native object. Other representation tags identify scalar and tuple words.
    // SAFETY: both inputs stay rooted while we compare their borrowed fields.
    unsafe {
        // 18 is a concrete generic list. Its ordinary storage kind (5) is also
        // used for a boxed comparison operand, whose representation is different.
        if kind == 18 {
            if super::errno::with_nonscalar_member(object(value), |_| ()).is_some() {
                return 0;
            }
            return u32::from(super::boxed_values::equal(
                exit_word(value),
                (WordKind::new(5), word),
            ));
        }
        if super::errno::with_nonscalar_member(object(value), |_| ()).is_some() {
            let (other, payload) = if kind == 5 {
                if super::errno::with_nonscalar_member(object(word as *const Object), |_| ())
                    .is_some()
                {
                    (16, word)
                } else {
                    let (other, payload) = exit_word(word as *const Object);
                    if other.raw() == 5 {
                        return 0;
                    }
                    (other.raw(), payload)
                }
            } else {
                (if kind == 17 { 5 } else { kind }, word)
            };
            return super::errno::member_equal(value, other, payload);
        }
        if kind == 17 {
            return u32::from(super::boxed_values::equal(
                exit_word(value),
                (WordKind::new(5), word),
            ));
        }
        if kind == 5
            && super::errno::with_nonscalar_member(object(word as *const Object), |_| ()).is_some()
        {
            let (other, payload) = exit_word(value);
            if other.raw() == 5 {
                return 0;
            }
            return super::errno::member_equal(word as *const Object, other.raw(), payload);
        }
    }
    // SAFETY: both code views and all inferred scalar arguments remain rooted.
    let ((left_kind, left), (right_kind, right)) = unsafe {
        let (k, w) = exit_word(value);
        let (j, v) = if kind == 5 {
            exit_word(word as *const Object)
        } else {
            (WordKind::new(kind), word)
        };
        ((k, w), (j, v))
    };
    // SAFETY: matching immutable scalar kinds describe both words.
    u32::from(unsafe { super::boxed_values::equal((left_kind, left), (right_kind, right)) })
}

/// # Safety
/// `value` is a rooted immutable exit code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_system_exit_code_truth(value: *const Object) -> u32 {
    // SAFETY: the caller roots the boxed value and any typed index throughout this borrow.
    if let Some(bit) = unsafe { super::errno::with_nonscalar_member(object(value), |m| m.truth()) }
    {
        return bit;
    }
    // SAFETY: the code view roots the scalar described by the stored word kind.
    let (kind, word) = unsafe { exit_word(value) };
    u32::from(match kind.raw() {
        0 => false,
        1 => word != 0,
        2 => word != 1, // tagged zero
        // SAFETY: the immutable exit code owns this string.
        3 => !unsafe { &*(word as *const Str) }.is_empty(),
        14 => true,
        4 | 5 | 10 => super::boxed_values::python_length(kind, word)
            .map_or_else(|error| error.returning(false), |length| length != Some(0)),
        7 => f64::from_bits(word as u64) != 0.0,
        // SAFETY: the view owns this exact byte buffer.
        8 => !unsafe { &*(word as *const super::Bytes) }.is_empty(),
        6 => {
            // SAFETY: the view roots the record and its immutable descriptor.
            let layout = unsafe { super::records::descriptor(word as *const Word) };
            layout.class_semantics().is_some() || layout.length != 0
        }
        _ => unreachable!(),
    })
}

/// Acquires one sealed process-error field: cmd, returncode, stdout, or stderr;
/// field 4 is the output alias of stdout and preserves its attribute error name.
/// An ordinary exception receiver raises AttributeError instead of exposing storage.
///
/// # Safety
/// `value` is a rooted exception, `field` is 0 through 4, and pending is clear.
/// Bit 3 selects a tagged str/bytes representation for heterogeneous capture sites.
/// Bit 4 allows timeout stream snapshots when the caller's field can represent them.
/// Success returns the acquired argv, integer, or correctly typed stream field. Check pending
/// before interpreting zero, then release the result using that exact kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_subprocess_error_field(value: *const Object, field: u32) -> Word {
    let tagged = field & 8 != 0;
    let timeouts = field & 16 != 0;
    let field = field & !(8 | 16);
    if field > 4 {
        fail("SystemError", "invalid process exception field");
    }
    // SAFETY: only an acquired word or owned error leaves this rooted storage read.
    let result = unsafe {
        object(value).0.with(|storage| {
            let exception = storage.exception();
            match &exception.payload {
                Payload::Process(process) => Ok(process.field(field, tagged)),
                Payload::Timeout(timeout) if field == 0 => Ok(timeout.field(0)),
                Payload::Timeout(timeout) if timeouts && (2..=4).contains(&field) => {
                    let word = timeout.field(field);
                    Ok(if word != 0 && tagged { word | 1 } else { word })
                }
                _ => {
                    let name = ["cmd", "returncode", "stdout", "stderr", "output"][field as usize];
                    Err(Error::new(
                        Kind::AttributeError,
                        format!("'{}' object has no attribute '{name}'", exception.name()),
                    ))
                }
            }
        })
    };
    finish(result, 0)
}

/// Acquires a field from a proved TimeoutExpired view without changing its type.
///
/// # Safety
/// `value` is a rooted TimeoutExpired and `field` is 0 through 4. The returned
/// owned word has kind 5, integer or float, 264, 264, or 264 respectively.
/// A seconds read requires a program-wide proof of its numeric kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_subprocess_timeout_field(value: *const Object, field: u32) -> Word {
    // SAFETY: the checker establishes an exact TimeoutExpired before projection.
    unsafe {
        object(value).0.with(|storage| {
            let Payload::Timeout(timeout) = &storage.exception().payload else {
                fail("SystemError", "expected TimeoutExpired storage");
            };
            timeout.field(field)
        })
    }
}

/// A read-only view of the pending bit for generated code running on
/// this thread. Only the exception runtime can change the owning slot.
#[unsafe(no_mangle)]
pub extern "C" fn imre_error_pending_cell() -> *const u8 {
    PENDING_PRESENT.with(|flag| flag.as_ptr().cast::<u8>().cast_const())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_error_pending() -> u32 {
    u32::from(PENDING_PRESENT.get())
}

/// Test a checked failure without moving its pending exception or changing its context.
#[unsafe(no_mangle)]
pub extern "C" fn imre_error_matches(expected_kind: u32) -> u32 {
    PENDING.with_borrow(|slot| {
        slot.as_ref().map_or(0, |pending| {
            // SAFETY: the pending slot roots this exception throughout the read.
            unsafe { imre_exception_matches(crate::ObjectOwner::as_ptr(pending), expected_kind) }
        })
    })
}

/// Transfers the pending reference to the caller and clears pending state.
#[unsafe(no_mangle)]
pub extern "C" fn imre_error_take() -> *const Object {
    take_pending().map_or(std::ptr::null(), crate::ObjectOwner::into_raw)
}

/// # Safety
/// `value` is a rooted exception or null. This borrows/acquires it; null clears
/// pending state. Cleanup and error access remain valid while an error is pending.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_error_set(value: *const Object) {
    // SAFETY: the caller supplies a rooted exception or null.
    replace_pending(unsafe { acquire_exception(value) });
}

/// # Safety
/// The descriptor and its name/ancestor arrays live for the process lifetime.
/// The nullable message is rooted exactly as for a builtin exception.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_named_exception_new(
    descriptor: *const NamedDescriptor,
    message: *const Str,
) -> *const Object {
    // SAFETY: the fresh builtin has not escaped and the descriptor is static.
    unsafe {
        let descriptor = &*descriptor;
        let handle = imre_exception_new(descriptor.base, message);
        object(handle).0.with_mut(|storage| {
            let Storage::Exception(exception) = storage else {
                unreachable!()
            };
            exception.details_mut().named = Some(descriptor);
        });
        handle
    }
}

/// Preserve the immutable positional tuple for a marker exception. Display
/// and argument projection share the same owned record.
///
/// # Safety
/// The caller supplies a static marker descriptor and a rooted tuple record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_named_exception_positional(
    descriptor: &'static NamedDescriptor,
    args: *const usize,
) -> *const Object {
    // SAFETY: the root lives for the call; the exception acquires its own reference.
    let tuple = unsafe { WordKind::new(6).acquire(args as usize) };
    let value = new_exception(
        kind_from_raw(descriptor.base),
        Payload::Positional(imports::Positional(tuple)),
    );
    // SAFETY: the fresh exception has not escaped and the descriptor is static.
    unsafe {
        value.0.with_mut(|storage| {
            let Storage::Exception(exception) = storage else {
                unreachable!()
            };
            exception.details_mut().named = Some(descriptor);
        });
    }
    crate::ObjectOwner::into_raw(value)
}

/// Construct an error with a single non-string argument. Formatting happens
/// when observed, so mutation of a retained container remains visible.
///
/// # Safety
/// The word and optional static subtype descriptor have their exact declared kinds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_argument(
    kind: u32,
    descriptor: *const NamedDescriptor,
    word: Word,
    representation: u32,
) -> *const Object {
    // SAFETY: the caller roots the argument until this error owns its reference.
    unsafe {
        let named = descriptor.as_ref();
        let kind = kind_from_raw(named.map_or(kind, |d| d.base));
        let value = new_exception(
            kind,
            Payload::Key(WordKind::new(representation).acquire(word)),
        );
        if let Some(named) = named {
            value.0.with_mut(|s| {
                let Storage::Exception(e) = s else {
                    unreachable!()
                };
                e.details_mut().named = Some(named);
            });
        }
        crate::ObjectOwner::into_raw(value)
    }
}

/// Attach the completed Python field layout to the canonical exception object.
///
/// # Safety
/// The descriptor and method addresses are static. The compiler supplies a rooted
/// complete record and unary record-to-str methods. When flag 4 is set, the
/// argument is a rooted view of the positional tuple; otherwise it is a string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_named_exception_record_new(
    descriptor: *const NamedDescriptor,
    record: *const Word,
    argument: *const (),
    text: Option<Formatter>,
    repr: Option<Formatter>,
    display_flags: u32,
) -> *const Object {
    // SAFETY: the fresh exception cannot yet alias user code and its payload
    // acquires the exact native record before the caller releases that owner.
    unsafe {
        let tuple = display_flags & 4 != 0;
        let value = imre_named_exception_new(
            descriptor,
            if tuple {
                std::ptr::null()
            } else {
                argument.cast()
            },
        );
        let positional = tuple.then(|| {
            let (kind, word) = exit_word(argument.cast());
            debug_assert_eq!(kind.raw(), 6);
            imports::Positional(kind.acquire(word))
        });
        let payload = NamedPayload {
            record: WordKind::new(6).acquire(record as Word),
            text,
            repr,
            dataclass_repr: display_flags & 1 != 0,
            takes_record_owner: display_flags & 2 != 0,
        };
        object(value).0.with_mut(|s| {
            let Storage::Exception(e) = s else {
                unreachable!()
            };
            if let Some(args) = positional {
                e.payload = Payload::Positional(args);
            }
            e.details_mut().layout = Some(Rc::new(payload));
        });
        value
    }
}

/// Project the fixed record only after a static or dynamically matched nominal type.
///
/// # Safety
/// The compiler proves the rooted error owns the payload's exact fixed layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_named_exception_record(value: *const Object) -> *const Word {
    // SAFETY: retaining the record does not reenter Python or mutate the exception.
    unsafe {
        object(value).0.with(|s| {
            s.exception()
                .details
                .as_ref()
                .unwrap()
                .layout
                .as_ref()
                .unwrap()
                .record
                .clone()
                .into_word() as *const Word
        })
    }
}

pub(super) type Rendered = std::result::Result<StrOwner, std::fmt::Error>;
pub(super) fn rendered(text: Str) -> Rendered {
    StrOwner::try_new(text).map_err(|_| std::fmt::Error)
}

/// Adopt a checked display result. A failing callback retains its Python exception.
///
/// # Safety
/// A non-null pointer transfers one owned native string.
pub(super) unsafe fn display_result(text: *const Str) -> Rendered {
    if text.is_null() {
        return Err(std::fmt::Error);
    }
    // SAFETY: the display method returned one owner even if an error is pending.
    let text = unsafe { StrOwner::from_raw(text) };
    if imre_error_pending() != 0 {
        return Err(std::fmt::Error);
    }
    Ok(text)
}

pub(super) fn finish_display(result: Rendered) -> *const Str {
    if imre_error_pending() != 0 {
        return std::ptr::null();
    }
    finish(
        result
            .map(StrOwner::into_raw)
            .map_err(|_| Error::allocation()),
        std::ptr::null(),
    )
}

/// Format after the storage borrow ends: a Python display method may read aliases,
/// mutate its fields, or raise. The payload stays live through the callback.
unsafe fn display(value: *const Object, repr: bool) -> *const Str {
    // SAFETY: acquire the payload owner before invoking native Python methods.
    let layout = unsafe {
        object(value).0.with(|s| {
            s.exception()
                .details
                .as_ref()
                .and_then(|d| d.layout.clone())
        })
    };
    if let Some(layout) = layout {
        if let Some(method) = if repr { layout.repr } else { layout.text } {
            // SAFETY: the compiler checked the descriptor's unary record-to-str ABI.
            if layout.takes_record_owner {
                // The generated function consumes resource-bearing arguments on
                // all exits; other record parameters borrow for the call.
                let _ = layout.record.clone().into_word();
            }
            // SAFETY: our layout or the transferred reference roots the record.
            return unsafe { method(layout.record.word as *const Word) };
        }
        if repr && layout.dataclass_repr {
            // SAFETY: the record is owned and its descriptor contains the dataclass repr schema.
            return unsafe {
                super::boxed_values::checked_text(layout.record.kind, layout.record.word, true)
            };
        }
    }
    use std::fmt::Write as _;
    // SAFETY: release the storage borrow before a nested display method can mutate the exception.
    let snapshot = match unsafe { object(value).0.with(|s| s.exception().display_snapshot()) } {
        Ok(exception) => Storage::Exception(exception),
        Err(error) => {
            error.raise();
            return std::ptr::null();
        }
    };
    let s = &snapshot;
    // SAFETY: the snapshot retains the arguments throughout reentrant formatting.
    let result = unsafe {
        (|| {
            if !repr {
                return s.exception_message();
            }
            let exception = s.exception();
            let mut result = String::new();
            let mut output = super::values::ReprWriter(&mut result);
            let name = exception.name();
            output.write_str(name.rsplit('.').next().unwrap_or(name))?;
            output.write_char('(')?;
            match &exception.payload {
                Payload::Import(err) => err.args.write_repr_args(&mut output)?,
                Payload::Positional(args) | Payload::ExitArguments(args) => {
                    args.write_repr_args(&mut output)?
                }
                Payload::Tree(errors) => errors.write_message(&mut output)?,
                Payload::Empty | Payload::Exit(None) => {}
                Payload::Arguments(arguments) => {
                    for (index, arg) in arguments.args.iter().enumerate() {
                        if index != 0 {
                            output.write_str(", ")?;
                        }
                        super::values::try_write_argument_repr(&mut output, arg.word, arg.kind)?;
                    }
                }
                Payload::Key(key) | Payload::Exit(Some(key)) => {
                    super::values::try_write_argument_repr(&mut output, key.word, key.kind)?;
                }
                Payload::Process(_)
                | Payload::Timeout(_)
                | Payload::Group(_)
                | Payload::Syntax(_) => {
                    arguments::write_projected_repr(value, &mut output)?;
                }
                _ => write_quoted_repr(s.exception_message()?.as_str(), &mut output)?,
            }
            output.write_char(')')?;
            rendered(result.into())
        })()
    };
    finish_display(result)
}

/// Return the current repr of a nominal exception's fields or builtin arguments.
///
/// # Safety
/// The caller roots an exception and checks pending state if its method raises.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_repr(value: *const Object) -> *const Str {
    // SAFETY: the caller roots the exception until its method returns.
    unsafe { display(value, true) }
}

/// Constructs an owned builtin exception from zero or one string argument.
/// A null message means zero arguments; KeyError's one-string form uses repr.
///
/// # Safety
/// `kind` is a supported builtin kind. `message` is a rooted string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_new(kind: u32, message: *const Str) -> *const Object {
    let kind = kind_from_raw(kind);
    let payload = if message.is_null() {
        Payload::Empty
    } else if kind == Kind::KeyError {
        // SAFETY: the caller roots the immutable string argument.
        Payload::Key(unsafe { WordKind::new(3).acquire(message as Word) })
    } else {
        // SAFETY: the non-null argument is a rooted StrOwner.
        Payload::Message(unsafe { crate::StrOwner::acquire_word(message as Word) })
    };
    crate::ObjectOwner::into_raw(new_exception(kind, payload))
}

/// Test exact identity, including named subclasses whose builtin base is
/// the same. A handler matches the full MRO instead.
///
/// # Safety
/// The operand is a rooted exception. Named descriptors carry a nonempty
/// MRO beginning with the concrete class itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_exact(value: *const Object, expected: u32) -> bool {
    // SAFETY: the rooted storage owns the live exception during the read.
    unsafe {
        object(value).0.with(|storage| {
            let e = storage.exception();
            e.named().map_or(e.kind as u32, |d| d.mro()[0]) == expected
        })
    }
}

/// The compiler emits only known builtin IDs. Use the same hierarchy as a catch.
#[unsafe(no_mangle)]
pub extern "C" fn imre_builtin_exception_subclass(child: u32, parent: u32) -> bool {
    kind_from_raw(child).matches(kind_from_raw(parent))
}

/// # Safety
/// `value` is a rooted exception and `expected_kind` is a supported builtin kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_matches(value: *const Object, expected_kind: u32) -> u32 {
    // SAFETY: descriptors have static storage; the compiler validates their MRO.
    unsafe {
        object(value).0.with(|storage| {
            let e = storage.exception();
            if let Some(d) = e.named()
                && d.mro().contains(&expected_kind)
            {
                return 1;
            }
            u32::from(expected_kind < 256 && e.kind.matches(kind_from_raw(expected_kind)))
        })
    }
}

/// Match an exception contained in an erased field, including a task group's original member.
///
/// # Safety
/// The caller roots a boxed Python value; the expected category is compiler-validated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_field_matches(
    value: *const Object,
    expected_kind: u32,
) -> u32 {
    // SAFETY: both the view and any projected exception remain rooted across these reads.
    unsafe {
        let Some((kind, word)) = object(value).0.with(projected_word) else {
            return 0;
        };
        let child = word as *const Object;
        if kind.raw() == 5 && object(child).0.with(|s| matches!(s, Storage::Exception(_))) {
            imre_exception_matches(child, expected_kind)
        } else {
            0
        }
    }
}

/// Match the categories retained by a previously constructed assertion context.
///
/// # Safety
/// Both arguments must be live handles of their declared types. A category lookup
/// only reads the exception and cannot run Python or mutate the list during the borrow.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_matches_any(
    value: *const Object,
    kinds: *const crate::List,
) -> u32 {
    // SAFETY: the pointers are independently rooted throughout these readonly operations.
    u32::from(unsafe {
        (*kinds).0.with(|entries| {
            entries.iter().any(|entry| {
                entry
                    .as_small()
                    .and_then(|n| u32::try_from(n).ok())
                    .is_some_and(|kind| {
                        (kind >= 256 || Kind::try_from_raw(kind).is_some())
                            && imre_exception_matches(value, kind) != 0
                    })
            })
        })
    })
}

/// Returns an owned string containing Python's str(exception) representation.
///
/// # Safety
/// `value` must be a rooted exception object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_message(value: *const Object) -> *const Str {
    // SAFETY: the clone owns its immutable message independently of the exception.
    unsafe { display(value, false) }
}

/// Return the short name of the actual class, including subclasses observed
/// through a base exception handler. Display methods never run for this read.
///
/// # Safety
/// `value` must be a rooted native exception.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_class_name(value: *const Object) -> *const Str {
    // SAFETY: the rooted exception keeps its class descriptor alive.
    let name = unsafe { object(value).0.with(|s| Str::new(s.exception().name())) };
    finish(crate::checked_owned_str(name), std::ptr::null())
}

/// Return the Python diagnostic name without invoking the exception's display methods.
///
/// # Safety
/// `value` must be a rooted native exception.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_name(value: *const Object) -> *const Str {
    // SAFETY: the borrowed exception is live while its name is copied.
    let name = unsafe {
        object(value)
            .0
            .with(|s| Str::new(s.exception().diagnostic_name()))
    };
    finish(crate::checked_owned_str(name), std::ptr::null())
}

/// Append a checked operation to the exception that failed. A null value selects the
/// pending exception as a fixed call unwinds. An explicit raise returns an additional
/// owned reference to the original exception.
///
/// # Safety
/// A non-null value borrows a live exception. File and name are process-lifetime UTF-8
/// constants with the supplied lengths. The columns are UTF-8 byte offsets on `line`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_at_frame(
    value: *const Object,
    file: *const u8,
    file_len: Word,
    name: *const u8,
    name_len: Word,
    line: u32,
    start: u32,
    split: u32,
    end: u32,
) -> *const Object {
    let (file_len, name_len) = (crate::usize_of(file_len), crate::usize_of(name_len));
    // SAFETY: both slices borrow immutable strings embedded in the native program.
    let (file, name) = unsafe {
        (
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(file, file_len)),
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(name, name_len)),
        )
    };
    let record = |value: &Object| {
        // SAFETY: the exception stays rooted and no Python code runs while appending a site.
        unsafe {
            value.0.with_mut(|storage| {
                let Storage::Exception(exception) = storage else {
                    unreachable!("checked exception");
                };
                if exception.kind == Kind::MemoryError {
                    // Reusable emergency exceptions cannot retain a previous call's frames.
                    let reserved = |slot: &RefCell<crate::ObjectOwner>| {
                        std::ptr::eq(crate::ObjectOwner::as_ptr(&slot.borrow()), value)
                    };
                    if SEQUENCE_ALLOCATION_ERROR.with(reserved)
                        || RECORD_ALLOCATION_ERROR.with(reserved)
                        || MEMORY_ERRORS.with(|slots| slots.iter().any(reserved))
                    {
                        return;
                    }
                }
                exception.push_origin(RaiseOrigin {
                    file,
                    name,
                    line,
                    span: (end > start).then_some([start, split, end]),
                });
            })
        }
    };
    if value.is_null() {
        PENDING.with_borrow(|slot| {
            if let Some(pending) = slot {
                record(pending);
            }
        });
    } else {
        // SAFETY: the explicit raise borrows a live exception and returns an additional owner.
        unsafe {
            record(object(value));
            super::imre_object_retain(value);
        }
    }
    value
}

/// Attaches an explicit cause before publishing a fresh exception and returns
/// an additional owned reference to that same exception. Null represents `from None`.
///
/// # Safety
/// Both inputs are rooted. A non-null cause requires a fresh unescaped
/// exception. Clearing the cause on a rooted object cannot add an edge.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_with_cause(
    value: *const Object,
    cause: *const Object,
) -> *const Object {
    // SAFETY: the caller roots the nullable exception cause.
    let cause = unsafe { acquire_exception(cause) };
    // SAFETY: only a fresh object can acquire a new edge. An aliased
    // exception may discard its old one. Release displaced owners outside storage.
    unsafe {
        let old = object(value).0.with_mut(|storage| {
            let Storage::Exception(exception) = storage else {
                fail("SystemError", "expected an exception object");
            };
            if cause.is_none() {
                exception.suppress_context = true;
                if exception.cause().is_some() || exception.display_context().is_some() {
                    let details = exception.details_mut();
                    return Some((details.cause.take(), details.display_context.take()));
                }
            } else {
                debug_assert!(exception.cause().is_none() && !exception.suppress_context);
                exception.set_explicit_cause(cause);
            }
            None
        });
        super::imre_object_retain(value);
        drop(old);
    }
    value
}

/// Returns an independently owned explicit cause, or null when absent.
///
/// # Safety
/// `value` is a rooted exception.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_cause(value: *const Object) -> *const Object {
    // SAFETY: the returned clone owns the cause after storage access ends.
    unsafe {
        object(value)
            .0
            .with(|storage| storage.exception().cause().cloned())
            .map_or(std::ptr::null(), crate::ObjectOwner::into_raw)
    }
}

/// # Safety
/// `value` is a rooted exception.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_suppress_context(value: *const Object) -> u32 {
    // SAFETY: only immutable metadata escapes storage access.
    unsafe {
        object(value)
            .0
            .with(|storage| u32::from(storage.exception().suppress_context))
    }
}

/// Acquires the dynamically active exception, or returns null outside a handler.
#[unsafe(no_mangle)]
pub extern "C" fn imre_exception_current() -> *const Object {
    ACTIVE.with(|active| {
        active
            .borrow()
            .clone()
            .map_or(std::ptr::null(), crate::ObjectOwner::into_raw)
    })
}

/// Borrows/acquires the incoming active exception and transfers the previous
/// owner to the caller. Nested handlers save and restore that owner explicitly.
///
/// # Safety
/// `value` is a rooted exception or null; the returned reference must be released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_swap_active(value: *const Object) -> *const Object {
    // SAFETY: the caller roots the nullable exception before TLS replacement.
    let new = unsafe { acquire_exception(value) };
    ACTIVE.with(|active| {
        active
            .replace(new)
            .map_or(std::ptr::null(), crate::ObjectOwner::into_raw)
    })
}

/// # Safety
/// `value` must be a rooted, non-null exception. Pending state acquires a reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exception_raise(value: *const Object) {
    if value.is_null() {
        fail("SystemError", "cannot raise a null exception");
    }
    // SAFETY: the caller supplies a rooted exception.
    publish_raised(unsafe { acquire_exception(value) }.unwrap());
}

/// Bare raise observes the dynamically active handler, including across calls.
#[unsafe(no_mangle)]
pub extern "C" fn imre_exception_reraise() {
    let active = ACTIVE.with(|active| active.borrow().clone());
    if let Some(active) = active {
        replace_pending(Some(active));
    } else {
        Error::new(Kind::RuntimeError, "No active exception to reraise").raise();
    }
}

/// Terminal status computed while generated Python globals are still available.
/// The entry point releases its owners before delivering an unhandled SIGINT.
#[repr(C)]
pub struct UnhandledExit {
    status: i32,
    interrupt: bool,
}

impl UnhandledExit {
    fn status(status: i32) -> Self {
        Self {
            status,
            interrupt: false,
        }
    }
}

/// Render and consume a pending exception before the entry point releases globals.
#[unsafe(no_mangle)]
pub extern "C" fn imre_report_unhandled(report: &mut std::mem::MaybeUninit<UnhandledExit>) {
    report.write(report_unhandled());
}

/// Complete the reported exit after the generated program's cleanup.
#[unsafe(no_mangle)]
pub extern "C" fn imre_finish_unhandled(report: &UnhandledExit) -> i32 {
    if report.interrupt {
        crate::signals::exit_interrupt()
    } else {
        report.status
    }
}

fn report_unhandled() -> UnhandledExit {
    let pending = take_pending();
    let active = ACTIVE.with(RefCell::take);
    drop(active);
    let Some(pending) = pending else {
        return UnhandledExit::status(0);
    };
    enum ExitText {
        Original(StrOwner),
        Rendered(String),
    }
    // SAFETY: snapshot the owned exit code before formatting can call Python.
    let code = unsafe {
        pending
            .0
            .with(|storage| storage.exception().exit_code_snapshot().ok())
    };
    let exit = code.map(|code| match code.as_ref() {
        None => (0, None),
        Some(code) if code.kind == WordKind::new(0) => (0, None),
        Some(code) if code.kind == WordKind::new(1) => (code.word as i32, None),
        Some(code) if code.kind == WordKind::new(2) => {
            // SAFETY: the snapshot owns the exact integer. CPython uses -1 on overflow.
            let integer = unsafe { crate::Int::borrow(code.word) };
            (integer.exit_status(), None)
        }
        Some(code) => {
            let message = if code.kind == WordKind::new(3) {
                // SAFETY: the code owns an exact, live string.
                Some(ExitText::Original(unsafe {
                    StrOwner::acquire_word(code.word)
                }))
            } else if code.kind == WordKind::new(5)
                && unsafe {
                    // SAFETY: the object snapshot is live; this borrow ends before __str__.
                    object(code.word as *const Object)
                        .0
                        .with(|v| matches!(v, Storage::Exception(_)))
                }
            {
                // SAFETY: the snapshot roots the checked exception.
                let text = unsafe { imre_exception_message(code.word as *const Object) };
                // SAFETY: a non-null formatter result transfers one string owner.
                (!text.is_null()).then(|| ExitText::Original(unsafe { StrOwner::from_raw(text) }))
            } else {
                super::boxed_values::word_repr(code.kind, code.word)
                    .ok()
                    .map(ExitText::Rendered)
            };
            if message.is_none() {
                // CPython discards an error raised while writing the exit diagnostic.
                drop(take_pending());
            }
            (1, Some(message))
        }
    });
    let stderr = crate::sys::flush_stderr();
    let stdout = crate::flush_stdout();
    if let Some((status, message)) = exit {
        if let Some(message) = message {
            let text = match &message {
                Some(ExitText::Original(text)) => text.as_str(),
                Some(ExitText::Rendered(text)) => text.as_str(),
                None => "",
            };
            let _ = crate::sys::write_stderr(text, true);
        }
        return UnhandledExit::status(finish_native_stdio(
            status,
            stdout,
            stderr.and(crate::sys::flush_stderr()),
        ));
    }
    let interrupted = kind_of(&pending) == Kind::KeyboardInterrupt;
    write_exception_chain(pending);
    // Exception display may have written more stdout after the pre-report flush.
    let stdout = stdout.and_then(|()| crate::flush_stdout());
    let status = finish_native_stdio(1, stdout, stderr.and(crate::sys::flush_stderr()));
    UnhandledExit {
        status,
        interrupt: interrupted,
    }
}

/// Print the handled exception without changing the active handler or the process exit status.
#[unsafe(no_mangle)]
pub extern "C" fn imre_log_print_active_exception() {
    if let Some(exception) = active_exception() {
        write_exception_chain(exception);
    } else {
        let _ = crate::sys::write_stderr("NoneType: None", true);
    }
}

/// Render the exception and its explicit causes without retaining any native frames.
pub(super) fn write_exception_chain(exception: crate::ObjectOwner) {
    let mut chain = Vec::new();
    let mut current = Some(exception.clone());
    while let Some(exception) = current {
        // SAFETY: the current owner roots the exception; only owned data escapes.
        let (name, origins) = unsafe {
            exception.0.with(|storage| {
                let e = storage.exception();
                (
                    e.diagnostic_name().to_owned(),
                    e.details.as_deref().map(|details| details.origins.clone()),
                )
            })
        };
        let parent = display_parent(&exception);
        let explicit = parent.as_ref().is_some_and(|(_, explicit)| *explicit);
        // SAFETY: the local owner outlives custom formatting and any resulting error.
        let message = unsafe { display(crate::ObjectOwner::as_ptr(&exception), false) };
        let message = if message.is_null() {
            drop(take_pending());
            StrOwner::new(Str::new("<exception str() failed>"))
        } else {
            // SAFETY: display transfers one owned string.
            unsafe { StrOwner::from_raw(message) }
        };
        // Traceback suggestions decorate only uncaught output. The owned exception's
        // message, positional arguments, str() and repr() stay independent.
        // SAFETY: the owned exception stays live; this read does not invoke callbacks.
        let suggestion = unsafe {
            exception
                .0
                .with(|storage| match &storage.exception().payload {
                    Payload::Import(fields) => fields.suggestion(),
                    _ => None,
                })
        };
        chain.push((name, message, suggestion, origins, explicit));
        current = parent.map(|(parent, _)| parent);
    }
    drop(exception);
    let mut diagnostic = crate::sys::stderr_writer();
    for (index, (name, message, suggestion, origins, explicit)) in
        chain.into_iter().rev().enumerate()
    {
        if index != 0 {
            let separator = if explicit {
                "The above exception was the direct cause of the following exception:"
            } else {
                "During handling of the above exception, another exception occurred:"
            };
            let _ = writeln!(diagnostic, "\n{separator}\n");
        }
        if let Some(origins) = origins {
            traceback::write_raise_origins(&origins, &mut *diagnostic);
        }
        if let Some(hint) = suggestion {
            let _ = writeln!(diagnostic, "{name}: {message}. Did you mean: '{hint}'?");
        } else if message.is_empty() {
            let _ = writeln!(diagnostic, "{name}");
        } else {
            let _ = writeln!(diagnostic, "{name}: {message}");
        }
    }
}

/// A failure to flush a standard stream replaces the requested process status.
pub(crate) fn status_after_flush(status: i32, flushed: bool) -> i32 {
    if flushed { status } else { 120 }
}

/// CPython reports a stdout flush error, silently records a stderr flush error,
/// then applies the common process status.
pub(crate) fn finish_native_stdio(
    status: i32,
    stdout: io::Result<()>,
    stderr: io::Result<()>,
) -> i32 {
    #[cfg(unix)]
    crate::signals::finalize();
    let flushed = stdout.is_ok() && stderr.is_ok();
    if let Err(error) = stdout {
        let broken_pipe = error.kind() == io::ErrorKind::BrokenPipe;
        let error = super::files::errno_error(error);
        let name = if broken_pipe {
            "BrokenPipeError"
        } else {
            error.kind.name()
        };
        let exception = error.into_object();
        // SAFETY: the owned OS exception roots its arguments throughout formatting.
        let message = unsafe { exception.0.with(Storage::exception_message) };
        let message = message
            .as_deref()
            .map_or("<exception str() failed>", Str::as_str);
        let mut diagnostic = io::stderr().lock();
        let _ = writeln!(diagnostic, "Exception ignored while flushing sys.stdout:");
        if message.is_empty() {
            let _ = writeln!(diagnostic, "{name}");
        } else {
            let _ = writeln!(diagnostic, "{name}: {message}");
        }
    }
    status_after_flush(status, flushed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::mappings::{
        imre_dict_delete, imre_dict_get, imre_dict_iter, imre_dict_new, imre_dict_set,
        imre_mapping_iter_next,
    };
    use crate::objects::{
        imre_seq_append, imre_seq_get_index, imre_seq_new, imre_seq_pop, imre_seq_set_index,
    };
    use crate::shared::Shared;
    use crate::{
        Int, imre_int_binary, imre_int_parse, imre_list_append, imre_list_copy_index,
        imre_list_get_index, imre_list_new, imre_list_pop, imre_list_repeat,
    };
    use num_bigint::BigInt;

    #[test]
    fn implicit_context_releases_indirectly_owned_group_members() {
        let group = |child| {
            new_exception(
                Kind::ExceptionGroup,
                Payload::Group(vec![GroupMember::Strong(child)].into_boxed_slice()),
            )
        };
        let released = [false, true].map(|through_cause| {
            let leaf = new_exception(Kind::ValueError, Payload::Empty);
            let weak = crate::ObjectOwner::downgrade(&leaf);
            let child = if through_cause {
                let child = new_exception(Kind::RuntimeError, Payload::Empty);
                // SAFETY: the fresh child cannot be reached from the leaf.
                unsafe {
                    child.0.with_mut(|storage| {
                        let Storage::Exception(e) = storage else {
                            unreachable!()
                        };
                        e.details_mut().cause = Some(leaf.clone());
                        e.suppress_context = true;
                    })
                };
                child
            } else {
                group(leaf.clone())
            };
            assert!(attach_display_context(&leaf, group(child)).is_ok());
            assert!(display_parent(&leaf).is_some_and(|(_, explicit)| !explicit));
            drop(leaf);
            weak.upgrade().is_none()
        });
        assert_eq!(released, [true, true]);
    }

    #[test]
    fn cached_memory_errors_keep_separate_directory_owners() {
        use crate::objects::tempdirs::{imre_directory_context_new, imre_tempdir_new};

        fn retained(raise: fn()) -> (crate::ObjectOwner, StrOwner) {
            let prefix = Str::from("imre-error-");
            let suffix = Str::from("");
            // SAFETY: both names are rooted and a null directory selects the system default.
            let name = unsafe { imre_tempdir_new(std::ptr::null(), &prefix, &suffix) };
            assert!(!name.is_null());
            // SAFETY: creation transfers one string owner. The manager acquires its own reference.
            let (name, manager) = unsafe {
                let manager = imre_directory_context_new(name as Word);
                (
                    StrOwner::from_raw(name),
                    crate::ObjectOwner::from_raw(manager),
                )
            };
            // SAFETY: the compiler roots the manager while preparing its one traceback slot.
            let frame = unsafe {
                imre_prepare_directory_frame(
                    std::ptr::null(),
                    crate::ObjectOwner::as_ptr(&manager),
                    1,
                )
            };
            raise();
            let alias = PENDING.with_borrow(|pending| pending.as_ref().unwrap().clone());
            // SAFETY: the compiler transfers one private frame after visiting its single local.
            unsafe {
                imre_error_frame_keep_directory(frame, crate::ObjectOwner::as_ptr(&manager));
                imre_error_attach_directory_frame(frame);
            }
            let error = take_pending().unwrap();
            assert!(crate::ObjectOwner::ptr_eq(&alias, &error));
            (error, name)
        }

        for raise in [record_allocation_failed as fn(), sequence_allocation_failed] {
            let (first, left) = retained(raise);
            let (second, right) = retained(raise);
            assert!(!crate::ObjectOwner::ptr_eq(&first, &second));
            let left = std::path::Path::new(left.as_str());
            let right = std::path::Path::new(right.as_str());
            assert!(left.is_dir() && right.is_dir());
            drop(first);
            assert!(!left.exists() && right.is_dir());
            drop(second);
            assert!(!right.exists());
        }
    }

    #[test]
    fn reraised_group_members_keep_identity_without_retaining_a_cycle() {
        let child = new_exception(Kind::ValueError, StrOwner::new(Str::from("child")));
        let group = task_group_errors(vec![child.clone(), child.clone()]);
        let weak_group = crate::ObjectOwner::downgrade(&group);
        let weak_child = crate::ObjectOwner::downgrade(&child);
        // SAFETY: local owners root this exact group and one of its members.
        unsafe {
            let raised = crate::ObjectOwner::from_raw(imre_async_member_cause(
                crate::ObjectOwner::as_ptr(&child),
                crate::ObjectOwner::as_ptr(&group),
            ));
            assert!(crate::ObjectOwner::ptr_eq(&child, &raised));
            let first = crate::ObjectOwner::from_raw(imre_async_exception_at(
                crate::ObjectOwner::as_ptr(&group),
                1,
            ));
            assert!(crate::ObjectOwner::ptr_eq(&first, &raised));
            drop((first, raised, child));
            assert!(weak_child.upgrade().is_none());
            let first = crate::ObjectOwner::from_raw(imre_async_exception_at(
                crate::ObjectOwner::as_ptr(&group),
                1,
            ));
            let second = crate::ObjectOwner::from_raw(imre_async_exception_at(
                crate::ObjectOwner::as_ptr(&group),
                3,
            ));
            assert!(crate::ObjectOwner::ptr_eq(&first, &second));
            let cause = crate::ObjectOwner::from_raw(imre_exception_cause(
                crate::ObjectOwner::as_ptr(&second),
            ));
            assert!(crate::ObjectOwner::ptr_eq(&cause, &group));
            drop((first, second, cause, group));
            assert!(weak_group.upgrade().is_none());
        }
    }

    fn take_error(kind: Kind) -> crate::ObjectOwner {
        assert_eq!(imre_error_pending(), 1);
        let value = imre_error_take();
        assert!(!value.is_null());
        assert_eq!(imre_error_pending(), 0);
        // SAFETY: take transfers a non-null owned exception reference.
        let value = unsafe { crate::ObjectOwner::from_raw(value) };
        // SAFETY: the owned exception is rooted and the expected kind is valid.
        let matches =
            unsafe { imre_exception_matches(crate::ObjectOwner::as_ptr(&value), kind as u32) };
        assert_eq!(matches, 1);
        value
    }

    fn message(value: &crate::ObjectOwner) -> StrOwner {
        // SAFETY: the rooted exception accessor transfers one string reference.
        unsafe { StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(value))) }
    }

    #[test]
    fn key_error_owns_its_key_until_the_exception_is_released() {
        let key = StrOwner::new(Str::new("a quoted 'key'\n"));
        let expected = string_repr(&key);
        let weak = StrOwner::downgrade(&key);
        // SAFETY: the key is rooted and the constructor returns one owned exception.
        let error = unsafe {
            crate::ObjectOwner::from_raw(imre_exception_new(
                Kind::KeyError as u32,
                StrOwner::as_ptr(&key),
            ))
        };
        drop(key);
        assert_eq!(weak.strong_count(), 1);
        assert_eq!(*message(&error), expected);
        drop(error);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn translated_environment_key_keeps_its_hidden_bytes_context() {
        let key = StrOwner::new(Str::from("missing"));
        let encoded = crate::BytesOwner::new(b"missing".to_vec());
        // SAFETY: each owner remains live for the acquisition of its exact word kind.
        unsafe {
            raise_key_from_none(
                WordKind::new(3).acquire(StrOwner::as_ptr(&key) as Word),
                WordKind::new(8).acquire(crate::BytesOwner::as_ptr(&encoded) as Word),
            );
        }
        let raised = take_error(Kind::KeyError);
        assert!(display_parent(&raised).is_none());
        // SAFETY: the exception is rooted while copying its hidden context owner.
        let context = unsafe {
            raised.0.with(|s| {
                let error = s.exception();
                assert!(error.suppress_context && error.cause().is_none());
                error.display_context().unwrap().0.clone()
            })
        };
        assert_eq!(kind_of(&context), Kind::KeyError);
        assert_eq!(message(&context).as_str(), "b'missing'");
        // Reversing the chain cuts the original implicit link, even when hidden.
        assert!(attach_display_context(&context, raised.clone()).is_ok());
        assert!(exception_parent(&raised, true).is_none());
    }

    #[test]
    fn explicit_causes_preserve_identity_and_independent_ownership() {
        let original = new_exception(Kind::KeyError, StrOwner::new(Str::new("original")));
        let wrapped = new_exception(Kind::ValueError, StrOwner::new(Str::new("wrapped")));
        let weak = crate::ObjectOwner::downgrade(&original);
        // SAFETY: wrapped is fresh; every borrowed input remains rooted and each
        // transferred reference is adopted immediately.
        unsafe {
            assert!(imre_exception_cause(crate::ObjectOwner::as_ptr(&wrapped)).is_null());
            assert_eq!(
                imre_exception_suppress_context(crate::ObjectOwner::as_ptr(&wrapped)),
                0
            );
            let result = crate::ObjectOwner::from_raw(imre_exception_with_cause(
                crate::ObjectOwner::as_ptr(&wrapped),
                crate::ObjectOwner::as_ptr(&original),
            ));
            assert!(crate::ObjectOwner::ptr_eq(&result, &wrapped));
            assert_eq!(
                imre_exception_suppress_context(crate::ObjectOwner::as_ptr(&wrapped)),
                1
            );
            let cause = crate::ObjectOwner::from_raw(imre_exception_cause(
                crate::ObjectOwner::as_ptr(&wrapped),
            ));
            assert!(crate::ObjectOwner::ptr_eq(&cause, &original));
            drop((original, wrapped, result));
            assert_eq!(message(&cause).as_str(), "original");
            drop(cause);
            assert!(weak.upgrade().is_none());

            let suppressed = new_exception(Kind::ValueError, StrOwner::new(Str::new("hidden")));
            drop(crate::ObjectOwner::from_raw(imre_exception_with_cause(
                crate::ObjectOwner::as_ptr(&suppressed),
                std::ptr::null(),
            )));
            assert!(imre_exception_cause(crate::ObjectOwner::as_ptr(&suppressed)).is_null());
            assert_eq!(
                imre_exception_suppress_context(crate::ObjectOwner::as_ptr(&suppressed)),
                1
            );
        }
    }

    #[test]
    fn deep_cause_chains_release_without_recursive_drop() {
        let message = StrOwner::new(Str::new("chain"));
        let mut tail = new_exception(Kind::ValueError, message.clone());
        let weak_first = crate::ObjectOwner::downgrade(&tail);
        for _ in 0..100_000 {
            let next = new_exception(Kind::ValueError, message.clone());
            // SAFETY: next is fresh and tail remains rooted until attachment.
            unsafe {
                drop(crate::ObjectOwner::from_raw(imre_exception_with_cause(
                    crate::ObjectOwner::as_ptr(&next),
                    crate::ObjectOwner::as_ptr(&tail),
                )));
            }
            tail = next;
        }
        drop(tail);
        assert!(weak_first.upgrade().is_none());
        assert_eq!(StrOwner::strong_count(&message), 1);
    }

    #[test]
    fn pending_and_active_errors_transfer_independent_owned_references() {
        let text = StrOwner::new(Str::new("outer"));
        let weak_text = StrOwner::downgrade(&text);
        // SAFETY: the argument is a rooted string; construction transfers an owner.
        let outer = unsafe {
            crate::ObjectOwner::from_raw(imre_exception_new(
                Kind::ValueError as u32,
                StrOwner::as_ptr(&text),
            ))
        };
        let weak_outer = crate::ObjectOwner::downgrade(&outer);
        drop(text);
        // SAFETY: all exception inputs are rooted and every transferred owner is
        // adopted or released below, including same-value pending replacement.
        unsafe {
            imre_exception_raise(crate::ObjectOwner::as_ptr(&outer));
            imre_error_set(crate::ObjectOwner::as_ptr(&outer));
            let pending = take_error(Kind::ValueError);
            assert!(crate::ObjectOwner::ptr_eq(&outer, &pending));
            assert!(imre_exception_swap_active(crate::ObjectOwner::as_ptr(&outer)).is_null());
            drop(pending);
            let inner = crate::ObjectOwner::from_raw(imre_exception_new(
                Kind::IndexError as u32,
                std::ptr::null(),
            ));
            let previous = crate::ObjectOwner::from_raw(imre_exception_swap_active(
                crate::ObjectOwner::as_ptr(&inner),
            ));
            assert!(crate::ObjectOwner::ptr_eq(&outer, &previous));
            drop(outer);
            let current = crate::ObjectOwner::from_raw(imre_exception_current());
            assert!(crate::ObjectOwner::ptr_eq(&inner, &current));
            imre_exception_reraise();
            let raised = take_error(Kind::IndexError);
            assert!(crate::ObjectOwner::ptr_eq(&inner, &raised));
            let displaced = crate::ObjectOwner::from_raw(imre_exception_swap_active(
                crate::ObjectOwner::as_ptr(&previous),
            ));
            assert!(crate::ObjectOwner::ptr_eq(&inner, &displaced));
            drop((inner, current, raised, displaced, previous));
            imre_exception_reraise();
            let raised = take_error(Kind::ValueError);
            assert_eq!(message(&raised).as_str(), "outer");
            drop(raised);
            crate::objects::imre_object_release(imre_exception_swap_active(std::ptr::null()));
        }
        assert!(weak_outer.upgrade().is_none());
        assert!(weak_text.upgrade().is_none());
        assert!(imre_exception_current().is_null());
        imre_exception_reraise();
        assert_eq!(
            message(&take_error(Kind::RuntimeError)).as_str(),
            "No active exception to reraise"
        );
    }

    #[test]
    fn replacing_clearing_and_reporting_pending_errors_allow_later_recovery() {
        let first = new_exception(Kind::ValueError, StrOwner::new(Str::new("first")));
        let second = new_exception(Kind::IndexError, StrOwner::new(Str::new("second")));
        let weak_first = crate::ObjectOwner::downgrade(&first);
        let weak_second = crate::ObjectOwner::downgrade(&second);
        // SAFETY: inputs stay rooted through acquisition, then pending state
        // becomes their sole owner. Null explicitly clears that owner.
        unsafe {
            imre_error_set(crate::ObjectOwner::as_ptr(&first));
            drop(first);
            assert_eq!(imre_error_pending(), 1);
            imre_error_set(crate::ObjectOwner::as_ptr(&second));
            drop(second);
            assert!(weak_first.upgrade().is_none());
            assert_eq!(imre_error_pending(), 1);
            imre_error_set(std::ptr::null());
        }
        assert!(weak_second.upgrade().is_none());
        assert_eq!(imre_error_pending(), 0);
        assert!(imre_error_take().is_null());

        let reported = new_exception(
            Kind::RuntimeError,
            StrOwner::new(Str::new("reported test error")),
        );
        let weak_reported = crate::ObjectOwner::downgrade(&reported);
        // SAFETY: pending and active independently acquire this rooted exception.
        unsafe {
            imre_error_set(crate::ObjectOwner::as_ptr(&reported));
            assert!(imre_exception_swap_active(crate::ObjectOwner::as_ptr(&reported)).is_null());
        }
        drop(reported);
        assert_eq!(imre_finish_unhandled(&report_unhandled()), 1);
        assert!(weak_reported.upgrade().is_none());
        assert_eq!(imre_error_pending(), 0);
        assert!(imre_exception_current().is_null());
        assert_eq!(imre_finish_unhandled(&report_unhandled()), 0);
        for _ in 0..2 {
            imre_exception_reraise();
            assert_eq!(
                message(&take_error(Kind::RuntimeError)).as_str(),
                "No active exception to reraise"
            );
        }
    }

    #[test]
    fn builtin_hierarchy_and_keyerror_string_arguments_match_python() {
        for (actual, expected, matches) in [
            (Kind::ZeroDivisionError, Kind::ArithmeticError, true),
            (Kind::OverflowError, Kind::ArithmeticError, true),
            (Kind::IndexError, Kind::LookupError, true),
            (Kind::KeyError, Kind::LookupError, true),
            (Kind::ValueError, Kind::ArithmeticError, false),
            (Kind::SystemError, Kind::Exception, true),
            (Kind::Exception, Kind::BaseException, true),
            (Kind::BaseException, Kind::Exception, false),
        ] {
            // SAFETY: valid kinds and a null zero-argument message satisfy the ABI.
            unsafe {
                let value = crate::ObjectOwner::from_raw(imre_exception_new(
                    actual as u32,
                    std::ptr::null(),
                ));
                assert_eq!(
                    imre_exception_matches(crate::ObjectOwner::as_ptr(&value), expected as u32),
                    u32::from(matches)
                );
            }
        }
        for (argument, expected) in [
            (None, ""),
            (Some(""), "''"),
            (Some("a'b"), "\"a'b\""),
            (Some("a'\"b"), "'a\\'\"b'"),
            (Some("\n\t\r\\\0"), "'\\n\\t\\r\\\\\\x00'"),
            (
                Some("é e\u{301} 😀\u{a0}\u{2028}\u{e000}"),
                "'é e\u{301} 😀\\xa0\\u2028\\ue000'",
            ),
        ] {
            let argument = argument.map(|value| StrOwner::new(Str::new(value)));
            let pointer = argument.as_ref().map_or(std::ptr::null(), StrOwner::as_ptr);
            // SAFETY: the nullable argument remains rooted throughout construction.
            let error = unsafe {
                crate::ObjectOwner::from_raw(imre_exception_new(Kind::KeyError as u32, pointer))
            };
            drop(argument);
            assert_eq!(message(&error).as_str(), expected);
        }
    }

    #[test]
    fn caught_arithmetic_and_list_failures_preserve_owners_and_allow_recovery() {
        let big = crate::wide_owner(BigInt::from(1_u8) << 120_u32);
        let weak = Shared::downgrade(&big);
        let integer = Int(Shared::into_raw(big) as Word);
        // SAFETY: the constructor transfers one owned list reference.
        let list = unsafe { crate::ListOwner::from_raw(imre_list_new()) };
        let zero = Int::small(0).unwrap();
        // SAFETY: all integer/list inputs stay rooted, and each successful owned
        // result is adopted exactly once. Failure sentinels are never acquired.
        unsafe {
            assert_eq!(imre_int_binary(integer.0, zero.0, 3), 1);
            drop(take_error(Kind::ZeroDivisionError));
            assert_eq!(imre_int_parse(&Str::new("12__3")), 1);
            drop(take_error(Kind::ValueError));
            imre_list_append(crate::ListOwner::as_ptr(&list), integer.0);
            drop(integer);
            assert_eq!(weak.strong_count(), 1);
            imre_list_copy_index(crate::ListOwner::as_ptr(&list), 1, 0);
            drop(take_error(Kind::IndexError));
            assert_eq!(weak.strong_count(), 1);
            assert_eq!(imre_list_get_index(crate::ListOwner::as_ptr(&list), 7), 0);
            drop(take_error(Kind::IndexError));
            let huge = Int::new(BigInt::from(1_u8) << 100_u32);
            assert!(imre_list_repeat(crate::ListOwner::as_ptr(&list), huge.0).is_null());
            drop(take_error(Kind::OverflowError));
            let capacity = Int::new(BigInt::from(isize::MAX));
            assert!(imre_list_repeat(crate::ListOwner::as_ptr(&list), capacity.0).is_null());
            drop(take_error(Kind::MemoryError));
            let popped = Int(imre_list_pop(crate::ListOwner::as_ptr(&list)));
            assert_eq!(popped.big().as_ref(), &(BigInt::from(1_u8) << 120_u32));
            drop(popped);
            assert_eq!(imre_list_pop(crate::ListOwner::as_ptr(&list)), 0);
            drop(take_error(Kind::IndexError));
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn failed_sequence_updates_release_staged_values_after_access() {
        let text = StrOwner::new(Str::new("staged"));
        let weak = StrOwner::downgrade(&text);
        // SAFETY: constructors transfer owners; all string/exception slots use
        // their declared representation and every getter's owner is adopted.
        unsafe {
            let sequence = crate::ObjectOwner::from_raw(imre_seq_new(3));
            imre_seq_set_index(
                crate::ObjectOwner::as_ptr(&sequence),
                0,
                StrOwner::as_ptr(&text) as Word,
                3,
            );
            drop(take_error(Kind::IndexError));
            assert_eq!(StrOwner::strong_count(&text), 1);
            assert_eq!(imre_seq_pop(crate::ObjectOwner::as_ptr(&sequence)), 0);
            drop(take_error(Kind::IndexError));
            drop(sequence);
            let sequence = crate::ObjectOwner::from_raw(imre_seq_new(5));
            let exception = crate::ObjectOwner::from_raw(imre_exception_new(
                Kind::Exception as u32,
                StrOwner::as_ptr(&text),
            ));
            let weak_exception = crate::ObjectOwner::downgrade(&exception);
            imre_seq_append(
                crate::ObjectOwner::as_ptr(&sequence),
                crate::ObjectOwner::as_ptr(&exception) as Word,
                5,
            );
            drop(exception);
            let exception = crate::ObjectOwner::from_raw(imre_seq_get_index(
                crate::ObjectOwner::as_ptr(&sequence),
                0,
            ) as *const Object);
            imre_exception_raise(crate::ObjectOwner::as_ptr(&exception));
            drop((sequence, exception, text));
            let pending = take_error(Kind::Exception);
            assert_eq!(message(&pending).as_str(), "staged");
            drop(pending);
            assert!(weak_exception.upgrade().is_none());
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn mapping_errors_preserve_outputs_and_scalar_key_messages() {
        let string_key = StrOwner::new(Str::new("a'b\n"));
        let integer_key = Int::new(BigInt::from(1_u8) << 100_u32);
        // SAFETY: dictionary keys/values match their declared representations;
        // iterator output words are independent writable stack slots.
        unsafe {
            let strings = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
            assert_eq!(
                imre_dict_get(
                    crate::ObjectOwner::as_ptr(&strings),
                    StrOwner::as_ptr(&string_key) as Word
                ),
                0
            );
            assert_eq!(message(&take_error(Kind::KeyError)).as_str(), "\"a'b\\n\"");
            imre_dict_delete(
                crate::ObjectOwner::as_ptr(&strings),
                StrOwner::as_ptr(&string_key) as Word,
            );
            assert_eq!(message(&take_error(Kind::KeyError)).as_str(), "\"a'b\\n\"");
            let integers = crate::ObjectOwner::from_raw(imre_dict_new(2, 2));
            assert_eq!(
                imre_dict_get(crate::ObjectOwner::as_ptr(&integers), integer_key.0),
                0
            );
            assert_eq!(
                message(&take_error(Kind::KeyError)).as_str(),
                "1267650600228229401496703205376"
            );
            imre_dict_set(crate::ObjectOwner::as_ptr(&integers), integer_key.0, 1);
            let iterator = crate::ObjectOwner::from_raw(imre_dict_iter(
                crate::ObjectOwner::as_ptr(&integers),
                1,
            ));
            imre_dict_delete(crate::ObjectOwner::as_ptr(&integers), integer_key.0);
            let (mut key, mut value) = (17, 19);
            assert_eq!(
                imre_mapping_iter_next(crate::ObjectOwner::as_ptr(&iterator), &mut key, &mut value),
                0
            );
            drop(take_error(Kind::RuntimeError));
            assert_eq!((key, value), (17, 19));
            imre_dict_set(crate::ObjectOwner::as_ptr(&integers), integer_key.0, 1);
            assert_eq!(
                imre_mapping_iter_next(crate::ObjectOwner::as_ptr(&iterator), &mut key, &mut value),
                0
            );
            drop(take_error(Kind::RuntimeError));
            assert_eq!((key, value), (17, 19));
        }
    }

    #[test]
    fn windows_path_repr_preserves_other_escapes() {
        for raw in [
            r"\\server\share\folder",
            "C:\\one'\t\\two\"\n",
            "C:\\'\0\\\r\\𐐀\\\u{1faea}",
            r"C:\x00\next",
        ] {
            let mut rendered = String::from("prefix ");
            write_windows_path_repr(raw, &mut rendered).unwrap();
            assert_eq!(
                &rendered[7..],
                string_repr(&raw.replace('\\', "/")).as_str()
            );
        }
    }

    #[test]
    fn standalone_string_repr_uses_the_escaped_size() {
        let value = "\0".repeat(16_384);
        let rendered = string_repr(&value);
        assert_eq!(rendered.len(), 65_538);
        assert!(rendered.starts_with("'\\x00"));
        assert!(rendered.ends_with("\\x00'"));
        assert!(rendered.capacity() < 128 * 1024);
    }

    #[test]
    fn unhandled_exit_discards_failed_exception_text() {
        unsafe extern "C" fn failed_text(_: *const Word) -> *const Str {
            Error::new(Kind::TypeError, "display failed").raise();
            std::ptr::null()
        }

        assert_eq!(imre_error_pending(), 0);
        let code = new_exception(Kind::ValueError, Payload::Empty);
        // SAFETY: `code` is fresh and unescaped, and the failing formatter never
        // reads the dummy record word.
        unsafe {
            code.0.with_mut(|storage| {
                let Storage::Exception(exception) = storage else {
                    unreachable!()
                };
                exception.details_mut().layout = Some(Rc::new(NamedPayload {
                    record: OwnedWord::from_owned(0, WordKind::new(0)),
                    text: Some(failed_text),
                    repr: None,
                    dataclass_repr: false,
                    takes_record_owner: false,
                }));
            });
        }
        // SAFETY: the local object owner roots the exception during acquisition.
        let code_word =
            unsafe { WordKind::new(5).acquire(crate::ObjectOwner::as_ptr(&code) as Word) };
        replace_pending(Some(new_exception(
            Kind::SystemExit,
            Payload::Exit(Some(code_word)),
        )));

        assert_eq!(imre_finish_unhandled(&report_unhandled()), 1);
        assert_eq!(imre_error_pending(), 0);
    }
}
