//! Closed, representation-checked IR. Lowering preserves owned results and may
//! borrow rooted locals for the duration of operator and call evaluation.

pub(crate) mod callable_origins;
pub(crate) mod control;

use ruff_python_ast::CmpOp;
use ruff_python_ast::UnaryOp;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Bound the width of sequence displays staged on the native stack.
pub(crate) const STACK_USE_GUIDELINE: usize = 30;

/// Return the exact value when it fits in the tagged integer representation.
pub(crate) fn tagged_integer(value: i64) -> Option<i64> {
    (-(1_i64 << 62)..1_i64 << 62)
        .contains(&value)
        .then_some(value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SysEncoding {
    Locale,
    Default,
    Filesystem,
    FilesystemErrors,
}

impl SysEncoding {
    pub(crate) fn method(self) -> &'static str {
        match self {
            Self::Locale => "_locale.getencoding",
            Self::Default => "sys.getdefaultencoding",
            Self::Filesystem => "sys.getfilesystemencoding",
            Self::FilesystemErrors => "sys.getfilesystemencodeerrors",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FloatWidth {
    Single,
    Double,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum NumericOp {
    Array,
    View,
    Cast,
    Len,
    Get,
    ToBytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Type {
    PythonAst(imre_ast::python_ast::AstType),
    Document(DocumentShape),
    /// Read-only nodes from the sealed unified-diff parser.
    Patch(PatchKind),
    Int,
    Float,
    Bool,
    /// A boolean singleton contract. Its storage is identical to bool.
    BoolLiteral(bool),
    /// A builtin class object. Its name is interned; the handle is never a Python string.
    BuiltinClass,
    /// An immutable annotation reference with a known layout for its owner.
    ForwardRef(usize),
    /// One of the exact values returned by a heterogeneous annotation dictionary.
    AnnotationValue(usize),
    Str,
    /// Canonical decimal constants with ordinary arbitrary-precision int storage.
    IntLiteral(usize),
    /// A closed domain of strings with ordinary string storage and ownership.
    StrLiteral(usize),
    /// A nominal enum with an unboxed, nonzero canonical member tag.
    StrEnum(usize),
    IntEnum(usize),
    /// An ordinary Enum with a closed set of string-valued members.
    Enum(usize),
    Bytes,
    ListInt,
    /// Native storage for a private append-only integer list consumed by bytes().
    ByteArray,
    /// Constructors record the backing format. At a typed call boundary,
    /// None admits either width and forbids casts that require knowing it.
    FloatArray(Option<FloatWidth>),
    FloatView(Option<FloatWidth>),
    ByteView(Option<FloatWidth>),
    ByteOutput,
    /// Private, owning accumulator for a tuple display with runtime arity.
    TupleBuffer,
    Class(usize),
    /// Compiler-private cursor into the table at this construction site.
    WeakProbe(usize),
    /// A weak table with one checked key class and one value representation.
    WeakKeyDict(usize),
    /// A weak proxy owns its handle independently of the target record.
    WeakProxy(usize),
    List(usize),
    Dict(usize),
    /// A ChainMap owner, parameterized by the exact dictionary shape of its maps.
    ChainMap(usize),
    Set(usize),
    Deque(usize),
    /// The immutable top-level string keys of a private TOML document.
    StringKeys,
    /// A concrete immutable set of strings.
    FrozenStrings,
    /// An immutable set of exact integers, distinct from writable sets.
    FrozenInts,
    Tuple(usize),
    VarTuple(usize),
    /// A functools key retains its comparator and, for a bound key, its object.
    CmpKey(usize, bool),
    /// An exact positional signature carried by an owned callable record.
    Callable(usize),
    /// Private state retained by an independently constructed function cache.
    CacheState(usize),
    Optional(usize),
    /// A closed str/bytes union with one owned tagged-pointer word.
    Union(usize),
    /// An owned tagged reference to a string list or a fixed tuple of strings.
    StringIterable,
    /// Immutable start, stop and step. Each iteration gets its own cursor.
    Range,
    /// An internal container or string cursor, never available in user annotations.
    Iterator,
    /// A first-class cursor whose next operation transfers one exact element type.
    Cursor(usize),
    /// A sealed builtin exception with an immutable category and owned payload.
    Exception,
    /// Opaque projections of the raised exception. They retain its owner,
    /// but neither projection exposes the exception's address as its identity.
    ExceptionClass,
    ExceptionTraceback,
    /// Immutable tuple of exception classes. The physical buffer contains
    /// checked category IDs and must never be exposed as a list of integers.
    ExceptionClasses,
    /// An exception object known to own the given fixed payload layout.
    NamedException(usize),
    /// An owned view of a concrete Python scalar, tuple, or native module attribute.
    ObjectValue,
    /// Temporary inference marker. A module containing it cannot be emitted.
    Unrepresented,
    /// A lexical name bound to two private float locals. The checker
    /// removes this marker before publishing an executable module.
    PrivateComplex,
    /// Borrow the dictionary owner and box supported values as they are read.
    ReadOnlyObjectMapping,
    /// A dictionary with statically known key and value layouts.
    /// Keeping this distinct from Dict prevents mutation through a Mapping.
    ReadOnlyMapping(usize),
    /// A builtin ImportError (including its ModuleNotFoundError and marker subclasses).
    ImportException,
    /// A proved catch-only timeout with readonly float and nullable bytes fields.
    TimeoutExpired,
    /// A sealed UTF-8 text stream; aliases share its open/closed state.
    TextIO,
    RedirectStdout {
        string_io: bool,
    },
    StringIO,
    /// A native text view that can release its binary buffer.
    TextWrapper,
    HandlerLock,
    /// A sealed byte stream; aliases share its open/closed state.
    BinaryIO,
    BytesIO,
    /// One live imported module from the closed source graph.
    SourceModule,
    /// A sealed, immutable POSIX filesystem path with UTF-8 components.
    Path,
    PurePath(PathFlavor),
    /// The shared, independently retained metadata view of an exact concrete Path.
    PathInfo,
    /// Native implementation metadata has one stable, struct-like owner.
    SysImplementation,
    /// A sealed process result whose capture modes fix each field’s ownership.
    CompletedProcess(ProcessCapture, Option<usize>),
    /// A synchronous child with statically known captured stream types.
    Popen(ProcessCapture, bool, usize),
    /// An original Popen from _active. Its stream and argv types vary by launch.
    ActivePopen,
    /// Async process handle, with bits for the captured stdout and stderr slots.
    AsyncProcess(u8),
    Coroutine(usize),
    EventLoop,
    Task(usize),
    TaskGroup,
    /// Nominal synchronous manager backed by a one-field record.
    NullContext(usize),
    GeneratorContext,
    /// A suspended native context with a checked enter result. The index
    /// references the single field of a tuple shape, not the frame's storage.
    YieldingContext {
        item: usize,
        may_suppress: bool,
    },
    ExitStack,
    Context,
    ContextMissing,
    ContextVar(usize),
    ContextToken(usize),
    /// A native temporary-directory or null context with a known enter result.
    DirectoryContext(usize),
    Semaphore,
    /// An immutable compiled text pattern or one successful search and its captures.
    RegexPattern,
    BinaryStruct(usize),
    RegexBytesPattern,
    NativeModule,
    ModuleNamespace,
    LogRecord,
    LogFormatter,
    Logger,
    LogManager,
    TimedFileHandler,
    ClockTime,
    Calendar(CalendarType),
    /// An exact instance of Python's plain, identity-only object.
    PlainObject,
    /// The functools singleton and its publicly observable constructor are distinct objects.
    Placeholder(PlaceholderKind),
    /// An unbound native function held without a positional signature.
    /// Invoking it requires a separately checked, exact signature view.
    FunctionValue,
    /// A source function from a heterogeneous overload list.
    FunctionRef,
    /// The shared failing function returned by typing.overload.
    OverloadStub,
    /// An exact immutable method descriptor on the builtin str class.
    StrDescriptor(StrDescriptor),
    ProcessSelectorClass,
    /// A live namespace wrapper; the interned shape describes its string-keyed backing dict.
    SimpleNamespace(usize),
    /// Nominal ModuleSpec backed by a record whose loader and state keep their exact types.
    ModuleSpec(usize),
    CodecInfo,
    /// A POSIX IPv4 stream socket with shared descriptor ownership.
    Socket,
    CodecWriterClass,
    CodecWriter,
    TextOutput,
    SqliteConnection,
    Hash,
    /// A dense float32 matrix from the `_imre_tensor` provider.
    Thread,
    ThreadLock,
    ThreadPool,
    Future(usize),
    Tensor,
    Poll,
    JsonDecoder,
    JsonEncoder,
    /// An open or closed ZIP archive retains its ordered central directory.
    ZipFile,
    ZipInfo,
    CsvReader(CsvRows),
    CsvRow,
    CsvWriter,
    RegexMatch,
    RegexBytesMatch,
    /// Immutable selections from decoded JSON. Only the object form has a source annotation.
    JsonRoot,
    JsonValue,
    JsonObject,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum CsvRows {
    Lists,
    Dicts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum CalendarType {
    Date,
    DateTime,
    Delta,
    Zone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalendarOp {
    MonthGrid,
    InstanceMonthGrid,
    FirstWeekday,
    SetFirstWeekday,
    Date,
    DateTime,
    Combine,
    FromIsoFormat,
    Replace { timezone_supplied: bool },
    Astimezone,
    Delta,
    Zone,
    Utc,
    ZoneLimit,
    Now,
    Shift { reverse: bool, subtract: bool },
    Negate,
    Field,
    TzInfo,
    Offset,
    ZoneOffset,
    ZoneName,
    Text { iso: bool },
    NullableEqual,
    TotalSeconds,
    EmailParseDate,
    EmailFormatDateTime,
    EmailFormatDate,
}

/// Each captured stream has one exact text or byte representation. An inherited
/// or redirected stream has no returned payload or owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ProcessCapture {
    pub stdout: bool,
    pub stderr: bool,
    pub text: bool,
}

impl ProcessCapture {
    pub(crate) const TEXT: Self = Self {
        stdout: true,
        stderr: true,
        text: true,
    };
    pub(crate) const BYTES: Self = Self {
        stdout: true,
        stderr: true,
        text: false,
    };

    pub(crate) fn stream(self, stdout: bool) -> Type {
        if !(if stdout { self.stdout } else { self.stderr }) {
            Type::None
        } else if self.text {
            Type::Str
        } else {
            Type::Bytes
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PathFlavor {
    Posix,
    Windows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TypingOperation {
    Register,
    Get,
    RegisterBuiltin,
    GetBuiltin,
    Clear,
    CallStub,
    Doc,
    GetList,
    SetList,
    HasList,
    DeleteList,
    Attr(u32),
    SetAttr(u32),
    RegistryLen,
    Dummy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SocketOp {
    Constant(&'static str),
    ControlSize {
        padded: bool,
    },
    GetFqdn,
    GetHostByName,
    /// `(host, port)` rows; the result is `list[tuple[int, int, int, str, tuple[str, int]]]`.
    GetAddrInfo,
    /// `timed`: a timeout operand follows the address; otherwise it stays blocking.
    CreateConnection {
        timed: bool,
    },
    SetTimeout,
    ClearTimeout,
    New,
    Bind,
    Listen,
    Accept,
    Connect,
    Shutdown,
    SockName,
    Recv,
    Send,
    SendAll,
    Close,
    Fileno,
    SetBlocking,
    GetBlocking,
    Dup,
    GetInheritable,
    SetInheritable,
    SetSockOpt,
    GetSockOpt,
}

impl Type {
    pub(crate) fn cache_state(self) -> Self {
        let Self::Dict(id) = self else {
            unreachable!("a function cache has a dictionary layout")
        };
        Self::CacheState(id)
    }

    pub(crate) fn cache_table(self) -> Option<Self> {
        if let Self::CacheState(id) = self {
            Some(Self::Dict(id))
        } else {
            None
        }
    }

    /// The checked sequence layout multiplied by an integer in either operand order.
    pub(crate) fn repeated_sequence(left: Self, right: Self) -> Option<Self> {
        let sequence = match (left, right) {
            (sequence, Self::Int) | (Self::Int, sequence) => sequence,
            _ => return None,
        };
        matches!(
            sequence,
            Self::Str | Self::Bytes | Self::ListInt | Self::List(_)
        )
        .then_some(sequence)
    }

    pub(crate) fn is_bool(self) -> bool {
        matches!(self, Self::Bool | Self::BoolLiteral(_))
    }

    pub(crate) fn is_posix_path(self) -> bool {
        matches!(self, Self::Path | Self::PurePath(PathFlavor::Posix))
    }

    pub(crate) fn is_path(self) -> bool {
        matches!(self, Self::Path | Self::PurePath(_))
    }

    pub(crate) fn builtin_scalar_name(self) -> Option<&'static str> {
        Some(match self {
            Self::Bool | Self::BoolLiteral(_) => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::Str => "str",
            Self::Bytes => "bytes",
            _ => return None,
        })
    }

    /// Exact builtin values do not acquire __call__ from attributes.
    /// Records, weak proxies and erased alternatives need their own dispatch.
    pub(crate) fn fixed_callable(self) -> Option<bool> {
        match self {
            Self::Callable(_) => Some(true),
            Self::None
            | Self::StrLiteral(_)
            | Self::ExceptionClasses
            | Self::ListInt
            | Self::List(_)
            | Self::Tuple(_)
            | Self::VarTuple(_)
            | Self::Dict(_)
            | Self::Set(_)
            | Self::Range
            | Self::ByteArray
            | Self::PrivateComplex => Some(false),
            ty if ty.builtin_scalar_name().is_some() => Some(false),
            _ => None,
        }
    }

    pub(crate) fn is_attribute_payload(self) -> bool {
        matches!(
            self,
            Self::Int | Self::Str | Self::Bool | Self::Float | Self::Bytes
        )
    }

    pub(crate) fn is_format_scalar(self) -> bool {
        self.builtin_scalar_name().is_some()
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::Class(id) = self {
            return write!(f, "class#{id}");
        }
        match self {
            Self::BoolLiteral(value) => {
                return f.write_str(if *value {
                    "Literal[True]"
                } else {
                    "Literal[False]"
                });
            }
            Self::IntLiteral(id) => return write!(f, "integer-literal#{id}"),
            Self::StrLiteral(id) => return write!(f, "string-literal#{id}"),
            Self::IntEnum(id) => return write!(f, "integer-enum#{id}"),
            Self::StrEnum(id) => return write!(f, "string-enum#{id}"),
            Self::Enum(id) => return write!(f, "enum#{id}"),
            Self::Cursor(id) => return write!(f, "iterator#{id}"),
            Self::List(id) => return write!(f, "list#{id}"),
            Self::Dict(id) => return write!(f, "dict#{id}"),
            Self::ChainMap(id) => return write!(f, "ChainMap#{id}"),
            Self::Set(id) => return write!(f, "set#{id}"),
            Self::Deque(id) => return write!(f, "deque#{id}"),
            Self::Tuple(id) => return write!(f, "tuple#{id}"),
            Self::VarTuple(id) => return write!(f, "variable-tuple#{id}"),
            Self::Callable(id) => return write!(f, "callable#{id}"),
            Self::Optional(id) => return write!(f, "optional#{id}"),
            Self::Union(id) => return write!(f, "union#{id}"),
            _ => {}
        }
        f.write_str(match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::Bool | Self::BoolLiteral(_) => "bool",
            Self::BuiltinClass => "type",
            Self::ForwardRef(_) => "annotationlib.ForwardRef",
            Self::AnnotationValue(_) => "annotation value",
            Self::CmpKey(..) => "functools.KeyWrapper",
            Self::Str => "str",
            Self::Bytes => "bytes",
            Self::StringKeys => "collections.abc.Set[str]",
            Self::FrozenStrings => "frozenset[str]",
            Self::FrozenInts => "frozenset[int]",
            Self::ListInt => "list[int]",
            Self::ByteArray => "bytearray",
            Self::FloatArray(None) => "array[float]",
            Self::FloatView(None) => "memoryview[float]",
            Self::ByteView(None) => "memoryview[int]",
            Self::FloatArray(Some(FloatWidth::Double)) => "array('d')",
            Self::FloatArray(Some(FloatWidth::Single)) => "array('f')",
            Self::FloatView(Some(FloatWidth::Double)) => "numeric view of array('d')",
            Self::FloatView(Some(FloatWidth::Single)) => "numeric view of array('f')",
            Self::ByteView(Some(FloatWidth::Double)) => "byte view of array('d')",
            Self::ByteView(Some(FloatWidth::Single)) => "byte view of array('f')",
            Self::ByteOutput => "private byte output",
            Self::TupleBuffer => "private tuple buffer",
            Self::CacheState(_) => "private function cache",
            Self::None => "None",
            Self::Iterator => "iterator",
            Self::Exception | Self::NamedException(_) => "Exception",
            Self::ExceptionClass => "type[BaseException]",
            Self::ExceptionClasses => "tuple[type[BaseException], ...]",
            Self::ExceptionTraceback => "TracebackType",
            Self::ObjectValue => "object value",
            Self::Unrepresented => "unrepresented value",
            Self::PrivateComplex => "complex",
            Self::WeakProbe(_) => "weak key probe",
            Self::WeakKeyDict(_) => "weakref.WeakKeyDictionary",
            Self::WeakProxy(_) => "weakref.proxy",
            Self::ReadOnlyObjectMapping => "Mapping[str, object]",
            Self::ReadOnlyMapping(_) => "Mapping",
            Self::ImportException => "ImportError",
            Self::TimeoutExpired => "subprocess.TimeoutExpired",
            Self::StringIterable => "Iterable[str]",
            Self::TextIO => "typing.TextIO",
            Self::RedirectStdout { .. } => "contextlib.redirect_stdout",
            Self::StringIO => "io.StringIO",
            Self::TextWrapper => "io.TextIOWrapper",
            Self::HandlerLock => "_thread.RLock",
            Self::BinaryIO => "typing.BinaryIO",
            Self::BytesIO => "io.BytesIO",
            Self::SourceModule => "module",
            Self::Path => "pathlib.Path",
            Self::Range => "range",
            Self::PythonAst(imre_ast::python_ast::AstType::Node(kind)) => kind.schema().name,
            Self::PythonAst(imre_ast::python_ast::AstType::Alternatives(_)) => "AST node union",
            Self::PythonAst(imre_ast::python_ast::AstType::Field) => "AST field",
            Self::PathInfo => "pathlib.types.PathInfo",
            Self::PurePath(PathFlavor::Posix) => "pathlib.PurePosixPath",
            Self::PurePath(PathFlavor::Windows) => "pathlib.PureWindowsPath",
            Self::SysImplementation => "sys.implementation",
            Self::CompletedProcess(capture, _) if capture.text => {
                "subprocess.CompletedProcess[str]"
            }
            Self::CompletedProcess(..) => "subprocess.CompletedProcess[bytes]",
            Self::Popen(..) | Self::ActivePopen => "subprocess.Popen",
            Self::AsyncProcess(_) => "asyncio.subprocess.Process",
            Self::Coroutine(_) => "Coroutine",
            Self::EventLoop => "asyncio.AbstractEventLoop",
            Self::Task(_) => "asyncio.Task",
            Self::TaskGroup => "asyncio.TaskGroup",
            Self::NullContext(_) => "contextlib.nullcontext",
            Self::GeneratorContext | Self::YieldingContext { .. } => "@contextmanager",
            Self::ExitStack => "contextlib.ExitStack",
            Self::Context => "contextvars.Context",
            Self::ContextMissing => "Token.MISSING",
            Self::ContextVar(_) => "contextvars.ContextVar",
            Self::ContextToken(_) => "contextvars.Token",
            Self::DirectoryContext(_) => "directory context",
            Self::Semaphore => "asyncio.Semaphore",
            Self::Patch(PatchKind::Set) => "unidiff.PatchSet",
            Self::Patch(PatchKind::File) => "unidiff.PatchedFile",
            Self::Patch(PatchKind::Hunk) => "unidiff.Hunk",
            Self::RegexPattern => "re.Pattern[str]",
            Self::BinaryStruct(_) => "struct.Struct",
            Self::RegexBytesPattern => "re.Pattern[bytes]",
            Self::NativeModule => "builtin module",
            Self::ModuleNamespace => "module namespace",
            Self::LogFormatter => "logging.Formatter",
            Self::LogRecord => "logging.LogRecord",
            Self::Logger => "logging.Logger",
            Self::LogManager => "logging.Manager",
            Self::TimedFileHandler => "logging.handlers.TimedRotatingFileHandler",
            Self::ClockTime => "datetime.time",
            Self::Calendar(CalendarType::Date) => "datetime.date",
            Self::Calendar(CalendarType::DateTime) => "datetime.datetime",
            Self::Calendar(CalendarType::Delta) => "datetime.timedelta",
            Self::Calendar(CalendarType::Zone) => "datetime.timezone",
            Self::PlainObject => "object",
            Self::FunctionRef | Self::OverloadStub => "function",
            Self::FunctionValue => "Callable[..., Any]",
            Self::StrDescriptor(_) => "method_descriptor",
            Self::Placeholder(PlaceholderKind::Value) => "functools._PlaceholderType",
            Self::Placeholder(PlaceholderKind::Class) => "type",
            Self::ProcessSelectorClass => "subprocess selector class",
            Self::SimpleNamespace(_) => "types.SimpleNamespace",
            Self::ModuleSpec(_) => "importlib.machinery.ModuleSpec",
            Self::CodecInfo => "codecs.CodecInfo",
            Self::Poll => "select.poll",
            Self::Socket => "socket.socket",
            Self::CodecWriterClass => "type[codecs.StreamWriter]",
            Self::CodecWriter => "codecs.StreamWriter",
            Self::TextOutput => "writable text stream",
            Self::SqliteConnection => "sqlite3.Connection",
            Self::Hash => "hashlib hash",
            Self::Thread => "threading.Thread",
            Self::ThreadLock => "threading.Lock",
            Self::ThreadPool => "concurrent.futures.ThreadPoolExecutor",
            Self::Future(_) => "concurrent.futures.Future",
            Self::Tensor => "_imre_tensor.Tensor",
            Self::JsonDecoder => "json.decoder.JSONDecoder",
            Self::JsonEncoder => "json.encoder.JSONEncoder",
            Self::ZipFile => "zipfile.ZipFile",
            Self::ZipInfo => "zipfile.ZipInfo",
            Self::CsvReader(CsvRows::Lists) => "CSV reader",
            Self::CsvReader(CsvRows::Dicts) => "csv.DictReader",
            Self::CsvRow => "read-only CSV dictionary row",
            Self::CsvWriter => "CSV writer",
            Self::RegexMatch => "re.Match[str]",
            Self::RegexBytesMatch => "re.Match[bytes]",
            Self::JsonRoot => "JSON document",
            Self::JsonValue => "JSON value",
            Self::JsonObject => "dict[str, Any]",
            Self::Document(DocumentShape::Any) => "TOML or JSON value",
            Self::Document(DocumentShape::Scalar) => "None, bool, int or str",
            Self::Document(DocumentShape::Map) => "mutable dict[str, Any]",
            Self::Document(DocumentShape::List) => "mutable list[Any]",
            Self::StrLiteral(_)
            | Self::IntLiteral(_)
            | Self::IntEnum(_)
            | Self::StrEnum(_)
            | Self::Enum(_)
            | Self::Class(_)
            | Self::Cursor(_)
            | Self::List(_)
            | Self::Dict(_)
            | Self::ChainMap(_)
            | Self::Set(_)
            | Self::Deque(_)
            | Self::Tuple(_)
            | Self::VarTuple(_)
            | Self::Callable(_)
            | Self::Optional(_)
            | Self::Union(_) => {
                unreachable!()
            }
        })
    }
}

/// Metadata retained across a native call for recursion limits and error reporting.
#[derive(Clone)]
pub(crate) enum SourceFrame {
    Depth,
    /// The source call contributes to the depth seen by its callees,
    /// but every path to this entry is within the fixed recursion limit.
    Bounded,
    Module(String),
}

pub(crate) struct Module {
    pub policy: crate::OptimizationPolicy,
    /// Runtime settings selected by the launcher.
    pub command_flags: Option<crate::CommandFlags>,
    /// Exact storage shapes survive checking so lowering need not erase them to
    /// generic tagged slots. Class identities index `class_fields`; container
    /// identities refer to this compilation's interned type universe.
    pub types: crate::types::Types,
    pub class_fields: Vec<Vec<Type>>,
    /// Static names and generated value behavior; instance layouts stay unchanged.
    pub class_metadata: Vec<ClassMetadata>,
    /// Concrete JSON field schemas; decoding additionally checks constructors.
    pub json_records: Vec<JsonRecordSchema>,
    /// Fixed module bindings own their exact storage until process cleanup.
    pub globals: Vec<Type>,
    /// Source functions and entry in emission order. Synthetic helpers have no frame.
    pub source_frames: Vec<Option<SourceFrame>>,
    /// Entries at which a cycle in the checked call graph can grow the native stack.
    pub recursive_functions: std::collections::HashSet<usize>,
    pub functions: Vec<Function>,
    pub entry: Function,
}

impl Module {
    /// Each formal parameter is stored once, without conversion or other work.
    /// Keyword arguments are already evaluated before consulting the permutation.
    pub(crate) fn field_initializer(
        &self,
        class: usize,
        initializer: usize,
        args: &CallArgs,
    ) -> bool {
        let function = &self.functions[initializer];
        let Some((receiver, params)) = function.params.split_first() else {
            return false;
        };
        let fields = &self.class_fields[class];
        if fields.is_empty() || function.body.len() != fields.len() || params.len() != fields.len()
        {
            return false;
        }
        for (field, (statement, ty)) in function.body.iter().zip(fields).enumerate() {
            let Statement::SetField(object, index, value) = statement else {
                return false;
            };
            if *index != field
                || value.ty != *ty
                || args.values[args.order[field]].ty != *ty
                || !matches!(object.kind, ExprKind::Local(slot) if slot == *receiver)
                || !matches!(value.kind, ExprKind::Local(slot) if slot == params[field])
            {
                return false;
            }
        }
        true
    }

    /// Even a read-only computation can observe writes through another
    /// thread. Reject transformations requiring stable inputs in that case.
    pub(crate) fn has_threads(&self) -> bool {
        self.functions.iter().chain([&self.entry]).any(|f| {
            !all_nodes(&f.body, &mut |node, _| {
                !matches!(
                    node,
                    Node::Expression(Expr {
                        kind: ExprKind::Builtin(
                            Builtin::Process(
                                ProcessOperation::ThreadStart | ProcessOperation::PoolSubmit { .. },
                                _
                            ),
                            _
                        ),
                        ..
                    })
                )
            })
        })
    }
}

/// Fields initialized by the sealed enum constructors in the bundled http module.
#[derive(Clone)]
pub(crate) struct HttpMember {
    pub code: Option<u16>,
    pub phrase: String,
    pub description: String,
}

pub(crate) struct ClassMetadata {
    /// Raw signed storage for proven integer fields of an isolated class.
    pub word_fields: bool,
    /// Compiler-only candidates outside the declared prefix. Each has
    /// its own initialized bit. Never includes nullable integer payloads.
    pub late_words: Box<[usize]>,
    pub name: String,
    /// Immutable tuple storage can still carry checked display methods.
    pub tuple_type: Option<Type>,
    pub qualified_name: String,
    /// Canonical members of a string enum, in declaration order.
    pub enum_members: Vec<(String, String)>,
    /// Plain Enum names its class and member; StrEnum displays the value.
    pub plain_enum: bool,
    pub enum_object_values: bool,
    pub enum_qualified_repr: bool,
    pub http_members: Vec<HttpMember>,
    /// A closed frozen layout whose generated constructor only stores its fields.
    pub frozen_initializer: Option<usize>,
    /// Checked instance method used to render a retained value after type erasure.
    pub repr_method: Option<usize>,
    pub str_method: Option<usize>,
    /// An explicit async override cannot be called through a synchronous text slot.
    pub async_str: bool,
    pub value_struct: bool,
    pub field_equality: bool,
    pub dataclass_repr: bool,
    pub toml_hash: bool,
    /// Field index for each parameter of a generated, field-only initializer.
    pub initializer_fields: Option<Vec<usize>>,
    pub fields: Vec<ClassFieldMetadata>,
    /// Homogeneous declared values and their readiness words. Layouts
    /// exposed to extra writes also carry a nullable dict[str, payload].
    pub attribute_type: Option<Type>,
    /// Physical owner slots include method-initialized attributes that
    /// are absent from the constructor and generated dataclass fields.
    pub traced_slots: Vec<usize>,
}

pub(crate) struct ClassFieldMetadata {
    pub name: String,
    pub compare: bool,
    pub repr: bool,
}

pub(crate) struct JsonRecordSchema {
    pub class: usize,
    /// Declaration order is also the exact native record field order.
    pub fields: Vec<JsonField>,
}

pub(crate) struct JsonField {
    pub name: String,
    /// Absence requires a field; defaults apply only when its key is missing.
    pub default: Option<JsonDefault>,
}

pub(crate) enum JsonDefault {
    Int(String),
    Float(f64),
    Bool(bool),
    Str(String),
    None,
    EmptyList,
}

#[derive(Clone)]
pub(crate) struct Function {
    pub params: Vec<usize>,
    pub returns: Type,
    pub locals: Vec<Type>,
    pub body: Vec<Statement>,
}

impl Function {
    /// A private definition must have exactly one read and one write over
    /// the whole function, including handlers, eager scopes and cleanup.
    pub(crate) fn single_use_locals(&self) -> Vec<bool> {
        let (reads, writes) = self.local_uses();
        reads
            .iter()
            .zip(writes)
            .map(|(&r, w)| r == 1 && w == 1)
            .collect()
    }

    pub(crate) fn local_uses(&self) -> (Vec<usize>, Vec<usize>) {
        let mut reads = vec![0; self.locals.len()];
        let mut writes = vec![0; self.locals.len()];
        for &slot in &self.params {
            writes[slot] += 1;
        }
        walk_nodes(&self.body, &mut |node, _| {
            if let Node::Expression(Expr {
                kind: ExprKind::Local(slot),
                ..
            })
            | Node::Statement(
                Statement::IterNext { iterator: slot, .. } | Statement::Move(_, slot),
            ) = node
            {
                reads[*slot] += 1;
            }
            node_writes(node, &mut |slot, _| writes[slot] += 1);
        });
        (reads, writes)
    }

    /// These slots can change while an earlier operand is still being used.
    /// Comprehension targets stay private; only explicit binding expressions
    /// write into the enclosing source scope.
    pub(crate) fn expression_rebound(&self) -> Vec<bool> {
        let mut rebound = vec![false; self.locals.len()];
        self.visit_expression_bindings(|slot| rebound[slot] = true);
        rebound
    }

    pub(crate) fn has_expression_bindings(&self) -> bool {
        let mut found = false;
        self.visit_expression_bindings(|_| found = true);
        found
    }

    fn visit_expression_bindings(&self, mut visit: impl FnMut(usize)) {
        walk_expressions(&self.body, &mut |value| {
            if let ExprKind::Bind(slot, _) = value.kind {
                visit(slot);
            }
        });
    }
}

/// The checked truth of a fixed-layout operand may call Python code.
#[derive(Clone)]
pub(crate) struct TruthPredicate {
    pub(crate) receiver: usize,
    pub(crate) condition: Box<Expr>,
}

#[derive(Clone)]
pub(crate) struct Expr {
    pub ty: Type,
    pub kind: ExprKind,
}

impl Expr {
    pub(crate) fn subscripted_dict_locals(&self) -> Option<(usize, usize)> {
        if let ExprKind::Builtin(Builtin::DictGet, args) = &self.kind
            && let [dict, key] = args.as_slice()
            && let (ExprKind::Local(d), ExprKind::Local(k)) = (&dict.kind, &key.kind)
        {
            return Some((*d, *k));
        }
        None
    }

    pub(crate) fn spread_operand(&self) -> Option<&Self> {
        match &self.kind {
            ExprKind::Builtin(Builtin::ListSpread, operands) => Some(&operands[0]),
            _ => None,
        }
    }

    /// Store an already checked fixed value with its concrete word kind and owner.
    pub(crate) fn into_object_value(self) -> Self {
        if self.ty == Type::ObjectValue {
            self
        } else {
            Self {
                ty: Type::ObjectValue,
                kind: ExprKind::Builtin(Builtin::BoxValue, vec![self]),
            }
        }
    }

    /// The normal indexed loop continues while its cursor is below the source length.
    pub(crate) fn tests_index_before_len(&self, source: usize, cursor: usize) -> bool {
        let ExprKind::Compare(values, ops) = &self.kind else {
            return false;
        };
        let [index, bound] = values.as_slice() else {
            return false;
        };
        let ExprKind::Builtin(Builtin::Len, args) = &bound.kind else {
            return false;
        };
        matches!(ops.as_slice(), [CmpOp::Lt])
            && matches!(index.kind, ExprKind::Local(slot) if slot == cursor)
            && matches!(args.as_slice(), [Expr { kind: ExprKind::Local(slot), .. }] if *slot == source)
    }

    pub(crate) fn scope(body: Vec<Statement>, value: Expr, clear: Vec<usize>) -> Self {
        Self {
            ty: value.ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(value),
                clear,
            },
        }
    }

    /// The source target of a freshly constructed unbound function or its singleton.
    pub(crate) fn unbound_function(&self) -> Option<usize> {
        match self.kind {
            ExprKind::Callable {
                function,
                receiver: None,
            }
            | ExprKind::Builtin(Builtin::StaticFunction(function), _) => Some(function),
            _ => None,
        }
    }

    pub(crate) fn unrepresented() -> Self {
        Self {
            ty: Type::Unrepresented,
            kind: ExprKind::Builtin(Builtin::Unrepresented, vec![]),
        }
    }

    pub(crate) fn is_unrepresented(&self) -> bool {
        matches!(self.kind, ExprKind::Builtin(Builtin::Unrepresented, _))
    }

    /// Read a local slot with its type at the use site.
    pub(crate) fn local(slot: usize, ty: Type) -> Self {
        Self {
            ty,
            kind: ExprKind::Local(slot),
        }
    }

    pub(crate) fn unary(op: UnaryOp, operand: Self, ty: Type) -> Self {
        Self {
            ty,
            kind: ExprKind::Unary(op, Box::new(operand)),
        }
    }

    /// Negate an already checked condition.
    pub(crate) fn not(operand: Self) -> Self {
        Self::unary(UnaryOp::Not, operand, Type::Bool)
    }

    pub(crate) fn none() -> Self {
        Self {
            ty: Type::None,
            kind: ExprKind::None,
        }
    }

    pub(crate) fn boolean(value: bool) -> Self {
        Self {
            ty: Type::Bool,
            kind: ExprKind::Bool(value),
        }
    }

    /// Store the decimal spelling so the literal can exceed the host integer width.
    pub(crate) fn integer(value: impl ToString) -> Self {
        Self {
            ty: Type::Int,
            kind: ExprKind::Int(value.to_string()),
        }
    }

    /// Only two native strings can contribute fragments without running another operation.
    pub(crate) fn string_addends(&self) -> Option<(&Self, &Self)> {
        if let ExprKind::Binary(Binary::Add, left, right, ..) = &self.kind
            && self.ty == Type::Str
            && left.ty == Type::Str
            && right.ty == Type::Str
        {
            Some((left, right))
        } else {
            None
        }
    }

    pub(crate) fn is_string_concat(&self) -> bool {
        self.string_addends().is_some()
            || matches!(self.kind, ExprKind::Builtin(Builtin::FormatJoin, _))
    }

    /// A written element makes a fresh list nonempty even when every spread is empty.
    pub(crate) fn is_nonempty_list_literal(&self) -> bool {
        matches!(&self.kind, ExprKind::List(items) if items.iter().any(|item| item.spread_operand().is_none()))
    }

    /// Return a literal integer that fits the native tagged representation.
    pub(crate) fn tagged_integer_literal(&self) -> Option<i64> {
        let value = match &self.kind {
            ExprKind::Int(value) => value.parse::<i64>().ok()?,
            ExprKind::Unary(UnaryOp::USub, value) => {
                value.tagged_integer_literal()?.checked_neg()?
            }
            _ => return None,
        };
        tagged_integer(value)
    }

    /// Split an integer index into its local and the literal offset added to it.
    pub(crate) fn local_integer_offset(&self) -> Option<(usize, i64)> {
        if matches!(self.kind, ExprKind::Binary(Binary::Wrap64(_), ..)) {
            return None;
        }
        self.guarded_local_offset()
    }

    /// The returned offset may wrap at 64 bits. Only use it with an
    /// independent bound on the operands or with modular reasoning.
    pub(crate) fn guarded_local_offset(&self) -> Option<(usize, i64)> {
        if self.ty != Type::Int {
            return None;
        }
        match &self.kind {
            ExprKind::Local(slot) => Some((*slot, 0)),
            ExprKind::Binary(Binary::Add | Binary::Wrap64(WrappingOp::Add), left, right, ..) => {
                match (&left.kind, &right.kind) {
                    (ExprKind::Local(slot), _) => Some((*slot, right.tagged_integer_literal()?)),
                    (_, ExprKind::Local(slot)) => Some((*slot, left.tagged_integer_literal()?)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Construct an absent optional from a literal None.
    pub(crate) fn absent(ty: Type) -> Self {
        Self {
            ty,
            kind: ExprKind::Absent(Box::new(Self::none())),
        }
    }

    /// Operands of the checked text split, in binding order.
    pub(crate) fn split_operands(&self) -> Option<(bool, &[Self; 3])> {
        let ExprKind::Builtin(Builtin::Text(TextOperation::Split { reverse, .. }), args) =
            &self.kind
        else {
            return None;
        };
        Some((*reverse, args.as_slice().try_into().ok()?))
    }

    /// A text split usable by optimizations that require UTF-8 fields.
    pub(crate) fn byte_split(&self) -> Option<(&Expr, u8)> {
        self.split_cursor_source()
            .filter(|(input, _)| input.ty == Type::Str)
    }

    /// Only a literal separator and an unlimited split can discard both operands.
    pub(crate) fn split_cursor_source(&self) -> Option<(&Expr, u8)> {
        let ExprKind::Builtin(
            Builtin::Text(TextOperation::Split { reverse: false, .. }) | Builtin::BytesSplit,
            args,
        ) = &self.kind
        else {
            return None;
        };
        let [input, separator, limit] = args.as_slice() else {
            return None;
        };
        let ExprKind::Present(separator) = &separator.kind else {
            return None;
        };
        let bytes = match &separator.kind {
            ExprKind::Str(s) => s.as_bytes(),
            ExprKind::Bytes(b) => b.as_slice(),
            _ => return None,
        };
        let [byte] = *bytes else { return None };
        matches!(&limit.kind, ExprKind::Int(n) if n == "-1").then_some((input, byte))
    }

    /// Let a split scan the original string when trimming has no other operands to evaluate.
    pub(crate) fn take_ascii_strip(&mut self) -> Option<AsciiStrip> {
        if let ExprKind::Builtin(Builtin::Text(TextOperation::Strip(mode @ 0..=2)), args) =
            &mut self.kind
            && let [_, chars] = args.as_slice()
            && let ExprKind::Present(chars) = &chars.kind
            && let ExprKind::Str(chars) = &chars.kind
            && let [byte] = *chars.as_bytes()
        {
            let strip = AsciiStrip {
                byte,
                mode: *mode as u8,
            };
            *self = args.swap_remove(0);
            Some(strip)
        } else {
            None
        }
    }

    /// A single explicit split whose immediately selected field is its prefix
    /// (`split(sep, 1)[0]`) or its suffix (`rsplit(sep, 1)[-1]`).
    pub(crate) fn selected_split_args(&self, index: &Self) -> Option<(bool, [&Self; 2])> {
        let (reverse, [source, separator, limit]) = self.split_operands()?;
        let ExprKind::Present(separator) = &separator.kind else {
            return None;
        };
        let selected = if reverse {
            matches!(&index.kind, ExprKind::Unary(UnaryOp::USub, one) if matches!(&one.kind, ExprKind::Int(n) if n == "1"))
        } else {
            matches!(&index.kind, ExprKind::Int(n) if n == "0")
        };
        (selected && matches!(&limit.kind, ExprKind::Int(n) if n == "1"))
            .then_some((reverse, [source, separator.as_ref()]))
    }
}

/// The split ABI packs the strip mode above the ASCII byte and uses -1 for no trim.
#[derive(Clone, Copy)]
pub(crate) struct AsciiStrip {
    byte: u8,
    mode: u8,
}

impl From<AsciiStrip> for i32 {
    fn from(strip: AsciiStrip) -> Self {
        i32::from(strip.byte) | (i32::from(strip.mode) << 8)
    }
}

/// A reverse slice with a literal negative start and stride and no lower endpoint.
pub(crate) fn reverse_slice(parts: &[Expr]) -> Option<(&Expr, i64, i64)> {
    let [source, start, stop, step] = parts else {
        return None;
    };
    if !omitted(stop) {
        return None;
    }
    let start = if omitted(start) {
        -1
    } else {
        negative_component(start)?
    };
    Some((source, start, negative_component(step)?))
}

/// Whether a slice component is an omitted bound with no evaluation effects.
pub(crate) fn omitted(value: &Expr) -> bool {
    matches!(&value.kind, ExprKind::Absent(inner) if matches!(inner.kind, ExprKind::None))
}

/// Optional slice components wrap their integer value in Present.
fn negative_component(value: &Expr) -> Option<i64> {
    let value = match &value.kind {
        ExprKind::Present(value) => value.as_ref(),
        _ => return None,
    };
    let value = match &value.kind {
        ExprKind::Int(value) => value.parse::<i64>().ok()?,
        ExprKind::Unary(UnaryOp::USub, value) => {
            let ExprKind::Int(value) = &value.kind else {
                return None;
            };
            value.parse::<i64>().ok()?.checked_neg()?
        }
        _ => return None,
    };
    (-(1_i64 << 62)..0).contains(&value).then_some(value)
}

/// Immutable code identity shared by the positioned operations in one fixed activation.
pub(crate) struct FixedFrame {
    pub filename: String,
    pub function: ruff_python_ast::name::Name,
    /// A statically inlined frame unwinds through this site in its caller.
    pub caller: Option<FixedOrigin>,
}

#[derive(Clone)]
pub(crate) struct FixedOrigin {
    pub frame: std::sync::Arc<FixedFrame>,
    pub line: u32,
    /// Byte columns for a single source line: start, delimiter and end.
    pub span: Option<[u32; 3]>,
}

#[derive(Clone, Default)]
pub(crate) struct FieldFormat {
    pub repr_methods: Box<[usize]>,
    pub origin: Option<Box<FixedOrigin>>,
}

/// A fused split-field conversion retains the origins of both checked operations.
#[derive(Clone)]
pub(crate) struct SplitFieldOrigins {
    pub index: Option<Box<FixedOrigin>>,
    pub conversion: Option<Box<FixedOrigin>>,
}

#[derive(Clone)]
pub(crate) struct JoinOrigins {
    pub join: FixedOrigin,
    /// Generator frames include the join as their caller. Comprehensions
    /// convert in the enclosing frame and builtin map has no conversion site.
    pub conversion: Option<FixedOrigin>,
}

impl JoinOrigins {
    pub(crate) fn item(&self) -> &FixedOrigin {
        self.conversion.as_ref().unwrap_or(&self.join)
    }
}

/// Traceback position of a checked call.
#[derive(Clone)]
pub(crate) enum CallSite {
    None,
    /// A bound source call can defer its traceback until its operation is selected.
    Written(ruff_text_size::TextRange, ruff_text_size::TextSize),
    Fixed(FixedOrigin),
    /// A retained local carries its loaded function identity into this invocation.
    SavedFunction(FixedOrigin, usize),
}

impl CallSite {
    pub(crate) fn fixed(&self) -> Option<&FixedOrigin> {
        match self {
            Self::Fixed(site) | Self::SavedFunction(site, _) => Some(site),
            _ => None,
        }
    }
}

/// Values are evaluated and rooted in source order. `order` is a permutation of
/// their indices that supplies the native call's parameter order without
/// reevaluation. Methods include their receiver first; constructors omit the
/// implicit receiver, which is allocated only after these values are evaluated.
#[derive(Clone)]
pub(crate) struct CallArgs {
    pub site: CallSite,
    /// The callee's nominal tag feeds a complete member dispatch at this site.
    pub exhaustive_enum_match: bool,
    pub values: Vec<Expr>,
    /// Native formal order.
    pub order: Vec<usize>,
}

/// Apply the binder's permutation after evaluating all operands in source order.
pub(crate) fn reorder_operands<T>(values: &mut [T], order: &mut [usize]) {
    debug_assert_eq!(values.len(), order.len());
    for start in 0..order.len() {
        let mut index = start;
        loop {
            let next = std::mem::replace(&mut order[index], index);
            if next == start {
                break;
            }
            values.swap(index, next);
            index = next;
        }
    }
}

impl CallArgs {
    pub(crate) fn into_formal_order(mut self) -> Vec<Expr> {
        reorder_operands(&mut self.values, &mut self.order);
        self.values
    }

    /// Uses the existing positional order for calls that need no argument binding.
    pub(crate) fn positional(values: Vec<Expr>) -> Self {
        Self::positional_at(values, CallSite::None)
    }

    pub(crate) fn positional_at(values: Vec<Expr>, site: CallSite) -> Self {
        let order = (0..values.len()).collect();
        Self {
            site,
            exhaustive_enum_match: false,
            order,
            values,
        }
    }
}

#[derive(Clone)]
pub(crate) enum ExprKind {
    Int(String),
    Float(f64),
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    None,
    Local(usize),
    /// Stores the value, promoting its storage type if needed, and yields the
    /// original value with an independent owned reference.
    Bind(usize, Box<Expr>),
    /// An eager comprehension with writes to its enclosing source scope.
    /// Private slots are cleared on success and on every escaping error.
    Scope {
        body: Vec<Statement>,
        value: Box<Expr>,
        clear: Vec<usize>,
    },
    List(Vec<Expr>),
    Dict(Vec<DictEntry>),
    Set {
        element: Type,
        values: Vec<Expr>,
    },
    Tuple(Vec<Expr>),
    Present(Box<Expr>),
    Absent(Box<Expr>),
    Unwrap(Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>, Option<crate::tir::Origin>),
    Compare(Vec<Expr>, Vec<CmpOp>),
    Boolean(bool, Vec<Expr>),
    /// Returns the short-circuit operand, narrowed by its selected truth value,
    /// or the RHS. The operands are evaluated once and retain their identities.
    BooleanValue(bool, Box<Expr>, Box<Expr>, Option<TruthPredicate>),
    /// Only the selected arm runs; both arms have the expression's storage type.
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Call(usize, CallArgs),
    /// Captures a fixed target and, for a bound method, one owned receiver.
    Callable {
        function: usize,
        receiver: Option<Box<Expr>>,
    },
    /// Evaluates and roots the callable before its source-ordered arguments.
    Invoke {
        callable: Box<Expr>,
        args: CallArgs,
    },
    Construct {
        initializer: usize,
        args: CallArgs,
    },
    Exception {
        kind: u32,
        /// None distinguishes a zero-argument exception from an empty string.
        message: Option<Box<Expr>>,
    },
    Field(Box<Expr>, usize),
    Builtin(Builtin, Vec<Expr>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WrappingOp {
    FloorDivide,
    LeftShift,
    Add,
    Subtract,
    Multiply,
}

impl Binary {
    /// Use only in a region whose input and intermediate bounds prove
    /// the equivalence, or for an operation that retries on overflow.
    pub(crate) fn under_no_overflow(self) -> Self {
        match self {
            Self::Wrap64(op) => op.exact(),
            op => op,
        }
    }
}

impl WrappingOp {
    /// The mathematical operation. Only substitute it when the result is
    /// known to fit or when a guarded computation can abandon and retry.
    pub(crate) fn exact(self) -> Binary {
        match self {
            Self::Add => Binary::Add,
            Self::Subtract => Binary::Subtract,
            Self::Multiply => Binary::Multiply,
            Self::FloorDivide => Binary::FloorDivide,
            Self::LeftShift => Binary::LeftShift,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Binary {
    /// Keep distinct from unbounded arithmetic through all optimization
    /// passes. In particular, signed range proofs cannot cross a wrap.
    Wrap64(WrappingOp),
    Add,
    Subtract,
    Multiply,
    Divide,
    FloorDivide,
    Modulo,
    BitAnd,
    BitOr,
    BitXor,
    LeftShift,
    RightShift,
    Power,
    MatrixMultiply,
}

impl Binary {
    pub(crate) fn protocol(self) -> &'static str {
        match self {
            Self::Add | Self::Wrap64(WrappingOp::Add) => "+",
            Self::Subtract | Self::Wrap64(WrappingOp::Subtract) => "-",
            Self::Multiply | Self::Wrap64(WrappingOp::Multiply) => "*",
            Self::Divide => "/",
            Self::FloorDivide | Self::Wrap64(WrappingOp::FloorDivide) => "//",
            Self::Modulo => "%",
            Self::BitAnd => "&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::LeftShift | Self::Wrap64(WrappingOp::LeftShift) => "<<",
            Self::RightShift => ">>",
            Self::Power => "**",
            Self::MatrixMultiply => "@",
        }
    }
}

impl From<ruff_python_ast::Operator> for Binary {
    fn from(op: ruff_python_ast::Operator) -> Self {
        use ruff_python_ast::Operator;
        match op {
            Operator::Add => Self::Add,
            Operator::Sub => Self::Subtract,
            Operator::Mult => Self::Multiply,
            Operator::Div => Self::Divide,
            Operator::FloorDiv => Self::FloorDivide,
            Operator::Mod => Self::Modulo,
            Operator::BitAnd => Self::BitAnd,
            Operator::BitOr => Self::BitOr,
            Operator::BitXor => Self::BitXor,
            Operator::LShift => Self::LeftShift,
            Operator::RShift => Self::RightShift,
            Operator::Pow => Self::Power,
            Operator::MatMult => Self::MatrixMultiply,
        }
    }
}

impl Binary {
    pub(crate) fn is_plain_arithmetic(self) -> bool {
        matches!(self, Self::Add | Self::Subtract | Self::Multiply)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Compare {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

impl Compare {
    pub(crate) fn has_identity_or_membership(ops: &[CmpOp]) -> bool {
        ops.iter()
            .any(|op| matches!(op, CmpOp::Is | CmpOp::IsNot | CmpOp::In | CmpOp::NotIn))
    }

    /// Return the written operands of a single fixed-width tuple test.
    pub(crate) fn tuple_membership<'a>(
        values: &'a [Expr],
        ops: &[CmpOp],
    ) -> Option<(&'a Expr, &'a Expr, bool)> {
        let ([needle, tuple], [op @ (CmpOp::In | CmpOp::NotIn)]) = (values, ops) else {
            return None;
        };
        matches!(tuple.ty, Type::Tuple(_)).then_some((needle, tuple, *op == CmpOp::In))
    }

    pub(crate) fn operator(self) -> CmpOp {
        match self {
            Self::Equal => CmpOp::Eq,
            Self::NotEqual => CmpOp::NotEq,
            Self::Less => CmpOp::Lt,
            Self::LessEqual => CmpOp::LtE,
            Self::Greater => CmpOp::Gt,
            Self::GreaterEqual => CmpOp::GtE,
        }
    }

    pub(crate) fn from_operator(op: CmpOp) -> Option<Self> {
        match op {
            CmpOp::Eq => Some(Self::Equal),
            CmpOp::NotEq => Some(Self::NotEqual),
            CmpOp::Lt => Some(Self::Less),
            CmpOp::LtE => Some(Self::LessEqual),
            CmpOp::Gt => Some(Self::Greater),
            CmpOp::GtE => Some(Self::GreaterEqual),
            CmpOp::Is | CmpOp::IsNot | CmpOp::In | CmpOp::NotIn => None,
        }
    }
}

/// Native multiset arithmetic over integer counts. Values match the runtime ABI.
#[repr(u32)]
#[derive(Clone, Copy)]
pub(crate) enum CounterOp {
    Add,
    Subtract,
    Union,
    Intersection,
    Positive,
    Negative,
}

/// Public ZIP entry metadata read from the central directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZipField {
    Name,
    Size,
    CompressedSize,
    Crc,
    Method,
    ExternalAttr,
    IsDir,
}

/// The immutable attribute lists exported by functools and used as decorator defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WrapperAttributes {
    Assigned,
    Updated,
}

impl WrapperAttributes {
    pub(crate) fn names(self) -> &'static [&'static str] {
        match self {
            Self::Assigned => &[
                "__module__",
                "__name__",
                "__qualname__",
                "__doc__",
                "__annotate__",
                "__type_params__",
            ],
            Self::Updated => &["__dict__"],
        }
    }

    pub(crate) fn root(self) -> &'static str {
        match self {
            Self::Assigned => "functools_wrapper_assignments",
            Self::Updated => "functools_wrapper_updates",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub(crate) enum ArgparseOutput {
    Return,
    Stdout,
    Stderr,
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CachePathOperation {
    Get(bool),
    Set(bool),
    Tag,
    Forward,
    Reverse,
    Debug,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum LinecacheOperation {
    Getline,
    Getlines,
    Update,
    Clear,
    Check,
    Lazy,
    Cache,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RandomOperation {
    Shuffle,
    Seed,
    Float,
    Bits,
    ChoiceIndex { secure: bool },
    Randint,
    Randrange,
    RandrangeOne,
    ChoiceRange { secure: bool },
}

pub(crate) use imre_ast::Heap;

/// Selects an ordering over the pooled inputs of an itertools iterator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Combinatorial {
    Product,
    Permutations,
    Combinations,
    CombinationsWithReplacement,
}

#[derive(Clone, Copy)]
pub(crate) enum PairTableOp {
    New,
    AddRow,
    SortRow,
    Index,
    Push,
    Len,
    RowLen,
    Field(usize),
    Snapshot(usize),
    ViewLen(usize),
    ViewField(usize, usize),
}

/// Prefixes that rule out every case-converted key in a literal string set.
#[derive(Clone)]
pub(crate) enum SetCasePrefix {
    ExcludedBytes([u64; 2]),
    ThreeByteHashes(u64),
    ThreeByteValues { mask: u64, tags: Vec<u32> },
}

/// Select characters in the given set or below the Unicode scalar threshold.
#[derive(Clone)]
pub(crate) struct CharacterFilter {
    pub(crate) below: u32,
    /// Exact members of a read-only literal set of single-byte strings.
    pub(crate) ascii_keys: Option<[u64; 2]>,
}

impl CharacterFilter {
    /// A byte scan matches exactly when both the keys and threshold select only ASCII.
    pub(crate) fn ascii_table(&self) -> Option<Vec<u8>> {
        let keys = self.ascii_keys?;
        if self.below > 128 {
            return None;
        }
        let mut table = vec![0; 256];
        for (byte, entry) in table[..128].iter_mut().enumerate() {
            let member = keys[byte / 64] & (1_u64 << (byte % 64)) != 0;
            *entry = u8::from((byte as u32) < self.below || member);
        }
        Some(table)
    }
}

/// An omitted key expands the value as a mapping at this point in the display.
#[derive(Clone)]
pub(crate) struct DictEntry {
    pub(crate) key: Option<Expr>,
    pub(crate) value: Expr,
}

impl ExprKind {
    /// The exact scalar type constructed by a literal, independent of lexical type hints.
    pub(crate) fn scalar_literal_type(&self) -> Option<Type> {
        Some(match self {
            Self::Int(_) => Type::Int,
            Self::Float(_) => Type::Float,
            Self::Str(_) => Type::Str,
            Self::Bytes(_) => Type::Bytes,
            Self::Bool(_) => Type::Bool,
            Self::None => Type::None,
            _ => return None,
        })
    }

    pub(crate) fn dict_pairs(entries: Vec<(Expr, Expr)>) -> Self {
        Self::Dict(
            entries
                .into_iter()
                .map(|(key, value)| DictEntry {
                    key: Some(key),
                    value,
                })
                .collect(),
        )
    }
}

/// Where a stable sort reads each comparison key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortKeys {
    /// A key list, which may be the result itself for directly ordered elements.
    Stored,
    /// Each object in the fresh result owns the exact string to compare.
    ObjectText,
}

/// Non-unary or mixed-representation scalar math calls.
#[derive(Clone, Copy)]
pub(crate) enum ScalarMath {
    Atan2,
    ComplexAbs,
    SquareReal,
    SquareImag,
    CopySign,
    Fma,
    Gcd,
    IntLog,
    IntLog2,
    IntLog10,
    IsClose,
    Isqrt,
    Lcm,
    Ldexp,
    NextAfter,
    NextSteps,
    Pow,
    Remainder,
}

impl ScalarMath {
    pub(crate) fn signature(self) -> (&'static str, &'static [Type], Type) {
        use Type::{Bool, Float, Int};
        match self {
            Self::Atan2 => ("atan2", &[Float, Float], Float),
            Self::ComplexAbs => ("imre_complex_abs", &[Float, Float], Float),
            Self::SquareReal => ("imre_complex_square_real", &[Float, Float], Float),
            Self::SquareImag => ("imre_complex_square_imag", &[Float, Float], Float),
            Self::CopySign => ("llvm.copysign.f64", &[Float, Float], Float),
            Self::Fma => ("imre_math_fma", &[Float, Float, Float], Float),
            Self::Gcd => ("imre_math_gcd", &[Int, Int], Int),
            Self::IntLog => ("imre_int_log", &[Int], Float),
            Self::IntLog2 => ("imre_int_log2", &[Int], Float),
            Self::IntLog10 => ("imre_int_log10", &[Int], Float),
            Self::IsClose => ("imre_math_isclose", &[Float, Float, Float, Float], Bool),
            Self::Isqrt => ("imre_math_isqrt", &[Int], Int),
            Self::Lcm => ("imre_math_lcm", &[Int, Int], Int),
            Self::Ldexp => ("imre_math_ldexp", &[Float, Int], Float),
            Self::NextAfter => ("nextafter", &[Float, Float], Float),
            Self::NextSteps => ("imre_math_next_steps", &[Float, Float, Int], Float),
            Self::Pow => ("imre_math_pow", &[Float, Float], Float),
            Self::Remainder => ("imre_math_remainder", &[Float, Float], Float),
        }
    }
}

/// Empty displays used directly as parsed-table defaults have no external
/// owner. Materialize a fresh native container only on a miss.
#[derive(Clone, Copy)]
pub(crate) enum JsonFallback {
    Argument,
    EmptyList,
    EmptyObject,
}

#[derive(Clone)]
pub(crate) enum Builtin {
    /// An indeterminate operand during source checking. Its containing body retains
    /// the original representation failure and is ineligible for emission.
    Unrepresented,
    /// A starred source list in a native list display.
    ListSpread,
    ByteArrayNew,
    Numeric(NumericOp),
    ByteArrayAppend,
    ByteArrayExtend {
        augmented: bool,
    },
    ByteArrayReverse,
    PairTable(PairTableOp),
    Combinatorial(Combinatorial),
    ListChain,
    ProductPools,
    Heap(Heap, bool),
    Batched,
    IterableCursor,
    SharedZip,
    DecimalIntegerText,
    Random(RandomOperation),
    Linecache(LinecacheOperation, Type, bool),
    GeneratorCursor,
    /// Capture an exact record's bound __next__ for a first-class cursor.
    RecordCursor,
    /// A next() without a default preserves the exception from __next__.
    RequiredCursorNext,
    Tokenizer,
    BytesUntil,
    Repeat,
    WrapperAttributes(WrapperAttributes),
    CursorLengthHint,
    RangeIndex,
    Progression {
        bounded: bool,
    },
    Islice,
    Tee,
    TupleIndex,
    IterableTuple,
    TupleBufferNew,
    TupleBufferPush,
    TupleBufferFinish,
    /// Native tuple operations retain each original field, including references.
    TupleRepeat,
    TupleConcat,
    Cycle,
    /// A first-class cursor that owns its current numeric prefix.
    AccumulateCursor,
    SysStdin,
    SysStdout,
    SysHasStdout,
    TargetLittleEndian,
    SysOriginalOutput {
        stderr: bool,
    },
    SysStdoutSet,
    SysStdoutDelete,
    RequireObjectReceiver,
    TextMetadata {
        errors: bool,
    },
    SysDisplayHook,
    BuiltinsLast,
    BuiltinsLen,
    FnmatchFunction {
        normcase: bool,
    },
    BuiltinsSetLen,
    BuiltinsHasLast,
    BuiltinsSetLast,
    BuiltinsDeleteLast,
    DirectoryContextView,
    TextStreamView,
    PythonAst(imre_ast::python_ast::AstOp),
    Document(DocumentOp),
    /// Runs the static archive's module initializer in ordinary import order.
    ExtensionImport(String),
    /// Calls a checked declaration in a rebuilt extension's method table.
    ExtensionCall {
        module: String,
        method: String,
        kinds: Vec<crate::extension_calls::Kind>,
        result_kind: crate::extension_calls::Kind,
        origin: Option<Box<FixedOrigin>>,
    },
    StrEnumMember {
        class: usize,
        member: usize,
    },
    StrEnumName,
    ClassNameView,
    /// Read the retained nominal class from its checked constructor.
    ConstructorClass,
    /// Compare a live callable to a possibly uninitialized factory singleton.
    IsFactorySlot(usize),
    ClassNamePart {
        module: bool,
    },
    NewForwardRef,
    ForwardRefField(usize),
    BoxAnnotation(usize),
    AnnotationMember(usize),
    AnnotationRef,
    AnnotationIs,
    StaticFunction(usize),
    /// View a plain source singleton at a shorter positional signature.
    /// The helper supplies the checked defaults at invocation.
    DefaultCallable(usize),
    /// A view retaining the same unbound function with a helper that
    /// boxes its concrete result after a no-argument invocation.
    BoxedResultCallable(usize),
    IsCoroutineFunction,
    MarkCoroutine(usize),
    /// Copy the standard assigned fields and/or update the attribute map
    /// before installing the independently writable public link.
    FunctionWrappedSet {
        assigned: bool,
        updated: bool,
    },
    FunctionWrappedGet(FixedOrigin),
    StrEnumValue,
    IntEnumValue,
    HttpEnumPhrase,
    HttpEnumDescription,
    EnumLookup(usize),
    EnumString,
    EnumObject,
    NominalIdentity,
    /// Compare the original owners through optional and tagged class selectors.
    ClassSelectorIdentity,
    /// Intern a source module by its import name, retaining its filename and package.
    SourceModule,
    /// Read the optional package name through an evaluated module handle.
    SourceModulePackage,
    /// Read __name__ or __file__ from the evaluated module.
    SourceModuleAttribute {
        filename: bool,
    },
    /// Transfer a private list of fixed exception categories into a tuple view.
    ExceptionClasses,
    /// Match an exception or its class projection against ordered categories.
    ExceptionMatchesAny,
    ExceptionExact(u32),
    ExceptionSubclass(u32, u32),
    LiteralView,
    IntListContains,
    BisectIntSequence {
        left: bool,
        tuple: bool,
    },
    BisectIntSequenceBounds {
        left: bool,
        tuple: bool,
    },
    StringListContains,
    StringTupleContains,
    StructListContains,
    StringContains,
    /// Immutable byte subsequence; operands are evaluated needle first.
    BytesContains,
    /// Integer byte membership validates 0..=255 before searching.
    BytesContainsInt,
    /// Reads a module binding that remains rooted across calls.
    GlobalGet(usize),
    /// Publishes a module binding after its initializer succeeds.
    GlobalSet(usize),
    /// Reads an initialized module binding that a callee may replace.
    MutableGlobalGet(usize),
    /// Replaces the current value of an initialized module binding.
    MutableGlobalSet(usize),
    Print,
    PrintEnd,
    StrListRemove,
    StderrLine,
    SysStreamWrite {
        stderr: bool,
    },
    SysStreamFlush {
        stderr: bool,
    },
    SysPlatform,
    PlatformText(&'static str),
    SysMaxSize,
    SysThreadInfo,
    SysThreadText {
        field: u32,
    },
    SysImplementation,
    SysBuiltinModuleNames,
    SysStdlibModuleNames,
    SysStreamText {
        descriptor: u8,
        errors: bool,
    },
    SysEncoding(SysEncoding),
    SysVersionInfo {
        implementation: bool,
    },
    SysIntern,
    SysIsInterned,
    OsName,
    OsLinesep,
    OsPathsep,
    OsSeparator {
        alternate: bool,
    },
    DocCaptureStart,
    DocCaptureTake,
    /// An `_imre_tensor` kernel call.
    Tensor(TensorOp),
    AsciiEscape,
    MarkMockCallList,
    SystemExitNew {
        omit_none: bool,
    },
    SystemExitCode,
    SystemExitCodeEqual {
        reversed: bool,
    },
    /// One erased value and one exact numeric operand in source order.
    ObjectNumberOrder {
        op: Compare,
        reversed: bool,
    },
    ExceptionFieldIdentity {
        reversed: bool,
    },
    /// Evaluates and roots all arguments, then raises the last (an exception).
    RaiseException,
    WallTime,
    MonotonicTime {
        nanos: bool,
    },
    ClockParts(bool),
    Mktime,
    MktimeOffset,
    TimeComponent,
    TimeSequenceLength,
    TimeExtras,
    TimeExtra(bool),
    TimeSleep,
    SignalPause,
    WarningFilter {
        category: u32,
        invalid: u32,
    },
    CheckDeprecation {
        line: u32,
    },
    WarningEmit {
        category: u32,
        entry: Type,
        environment: bool,
        caller: bool,
        line: u32,
    },
    WarningReset,
    WarningScopeEnter,
    WarningScopeExit,
    WarningFormat {
        entry: Type,
        environment: bool,
    },
    WarningWrite {
        stdout: bool,
    },
    PercentFormat,
    /// Percent-format operands whose list elements can call source __repr__ methods.
    PercentFormatWithMethods(Box<[usize]>),
    Logging(LogOperation),
    Timed(TimedOperation),
    Calendar(CalendarOp),
    LogRecord(LogRecordOperation),
    Formatter(FormatterOperation),
    Input,
    GetPass,
    InputSelectStdout,
    InputFinish,
    Chr,
    UnicodePropertyOfOrdinal(UnicodeProperty),
    Ord,
    IntegerPower,
    ModularPower,
    NegativeIntegerPower,
    FloatIntegerPower,
    /// Proven nonnegative float base and finite constant float exponent.
    NonnegativePower,
    Int(Option<Box<FixedOrigin>>),
    Float(Option<Box<FixedOrigin>>),
    /// Choose the first extremum of two or more exact integers.
    IntExtremum {
        minimum: bool,
    },
    /// Compare in encounter order, keeping the incumbent on ties or unordered pairs.
    FloatExtremum {
        minimum: bool,
    },
    MathComb,
    MathPerm,
    MathFactorial,
    IntBitCount,
    IntBitLength,
    IntHash,
    FloatIsInteger,
    FloatDegrees,
    FloatFmod,
    FloatRadians,
    FloatUnary(&'static str),
    ScalarMath(ScalarMath),
    FrexpMantissa,
    FrexpExponent,
    Sumprod,
    Fsum,
    FsumNew,
    FsumAdd,
    FsumFinish,
    Hypot,
    Distance,
    Statistic(imre_ast::statistics::Statistic),
    IntSignAsFloat,
    Bool,
    Str(Option<Box<FixedOrigin>>),
    /// Wrap a fixed record after constructor/post-init, preserving exception identity.
    NamedException {
        kind: u32,
        message_field: usize,
        tuple_args: bool,
        text: Option<usize>,
        repr: Option<usize>,
        dataclass_repr: bool,
    },
    /// Borrowing a payload from its exception returns one owned record reference.
    ExceptionRecord,
    /// A single non-string Python argument, retained for str/repr.
    ExceptionPositional(u32),
    ExceptionArgument(u32),
    ImportErrorNew {
        kind: u32,
        fields: [Option<usize>; 3],
    },
    ImportErrorField(u32),
    ImportErrorReset,
    ImportErrorRejectReset,
    BoxValue,
    ObjectRecordProject(usize),
    ObjectStreamProject,
    ObjectProviderProject,
    ObjectTextProject,
    /// Acquire the canonical member name from a guarded, erased enum.
    ObjectEnumName,
    ObjectBufferProject,
    IsExactTuple,
    ObjectRecordIdentity {
        class: usize,
        reversed: bool,
    },
    MappingObjectGet,
    ExceptionKeywordSuggestion,
    BindSourceKeywords,
    BindConstructorKeywords,
    /// A new nominal record whose arguments initialize its complete checked layout.
    RecordFromFields,
    /// A load from an untagged signed field. Its result is an ordinary
    /// integer at any consumer that requires the canonical representation.
    WordField(usize),
    /// Check the return type of __str__ or __repr__ before crossing the formatter ABI.
    ExceptionFormatterResult(bool),
    ExceptionArgs,
    ExceptionTupleIdentity,
    SystemExitFromTuple,
    ExceptionFieldRepr,
    ExceptionFieldLen,
    ExceptionUnpackSource(Option<i64>),
    ExceptionFieldIndex,
    ExceptionRepr,
    /// Python representation of a value with a fully known storage shape.
    Repr,
    /// The rooted repr writer may invoke these checked Python methods.
    ReprWithMethods(Box<[usize]>),
    /// Base object descriptor on a rooted operand with a statically known builtin class.
    BaseObjectRepr,
    /// object.__repr__ for a rooted source instance, bypassing its __repr__ override.
    DefaultRecordRepr,
    Len,
    LengthResult(Box<FixedOrigin>),
    Abs,
    SortByKeys(SortKeys),
    SortByComparator,
    ListExtendBuffer,
    ListExtendSnapshot,
    ListExtendUnhinted,
    SortDetach,
    SortRestore,
    StringJoin,
    /// A list of erased elements requires dynamic str checks at the join.
    ObjectListJoin,
    JoinBufferNew,
    JoinBufferAppend,
    JoinBufferFinish,
    /// Native field labels. The receiver and written values remain method operands.
    StringFormat(Vec<String>),
    /// Format an already converted value with its checked specification. The
    /// targets are native repr methods that displaying this value can call.
    FormatField(FieldFormat),
    /// Join formatted operands in order, without invoking a str subclass's addition.
    FormatJoin,
    StringReplace,
    Text(TextOperation),
    HexFormat {
        width: u32,
        zero: bool,
        upper: bool,
        prefix: bool,
    },
    FloatFormat {
        precision: u32,
        percent: bool,
        positive_sign: u8,
    },
    TupleGet,
    ListGet(Option<Box<FixedOrigin>>),
    /// A live-length guard proves a private cursor or constant index is in
    /// bounds, with no intervening mutation or user code. Returns an owned
    /// element of a generic typed list; the index is canonical and nonnegative.
    SequenceGetInBounds,
    /// Transfers the next slot of a fresh append-only list to its sole consumer.
    SequenceTakeInBounds,
    /// Reduces an exact integer list after evaluating its source and start.
    /// Integer addition cannot invoke callbacks or raise a recoverable error.
    ListSum,
    /// A checked float or boxed scalar list. Empty lists return integer zero.
    NumberListSum,
    /// Sums a private integer slice at the slice's original evaluation point.
    /// Nullable bounds and zero-step errors match ordinary slicing.
    ListSliceSum,
    /// Internal loop guard over [list, start, stop, step]. Scanning is limited
    /// to four elements per planned iteration; true proves every value fits i32.
    ListAllI32,
    /// Best-effort bounded capacity hint for one empty loop output list.
    ListReserveRange,
    /// Empty private object list with the checked capacity of [None] * count.
    ListForFill,
    /// Extend a proven periodic packed prefix and return the ordinal where normal iteration resumes.
    StructCyclePrefix,
    /// The guarded loop proves all elements fit i32 and cannot be replaced.
    ListGetI32(Option<Box<FixedOrigin>>),
    /// Reads a checked index from the stable buffer in a guarded loop body.
    ListGetStable(Option<Box<FixedOrigin>>),
    /// Internal operations on the spare capacity of a single guarded leaf loop.
    BeginListAppends(usize),
    FinishListAppends(usize),
    AppendInWindow(usize),
    GetInAppendWindow(usize, Option<Box<FixedOrigin>>),
    GetBoundedInAppendWindow {
        output: usize,
        min: i64,
        max: i64,
        origin: Option<Box<FixedOrigin>>,
    },
    /// Every call site and intervening operation preserve these exact element
    /// bounds. The access still checks its index and returns a tagged-small Int.
    ListGetBounded {
        min: i64,
        max: i64,
        origin: Option<Box<FixedOrigin>>,
    },
    /// A canonical reduction loop proves its direct source/cursor access is
    /// in bounds before advancing. The rooted list cannot change during the
    /// loop; the borrowed result also has these exact tagged-small bounds.
    ListGetBoundedInBounds {
        min: i64,
        max: i64,
    },
    /// The left operand of a guarded loop's only sum update. Its local starts
    /// at zero and stays within these bounds before each update.
    IntBounded {
        min: i64,
        max: i64,
    },
    /// Internal identity guard between a read source and a mutated list.
    ListDistinct,
    /// Checks that a list local owns storage before borrowing its buffer.
    CursorScanBudget(usize),
    IntFitsI32,
    BoundedCursorValue {
        min: i64,
        max: i64,
    },
    ListPresent,
    StringGet,
    StringIter,
    /// Iterates Python line boundaries on a rooted immutable string.
    SplitLinesIter,
    /// Iterates every field of a forward split by a literal ASCII separator.
    SplitByteIter(u8),
    SortedSplitByteIter(u8),
    MatchingSplitIter(u8),
    /// Linear Unicode iteration from the final code point toward the first.
    StringReverseIter,
    /// Private, initially zeroed tuple storage for iterator result caching.
    TupleCacheNew,
    /// Reuses an exclusively owned iterator cache or allocates a separate result.
    /// Its argument is a private stable local, borrowed without a temporary owner.
    TupleCacheResult,
    /// Eagerly converts immutable string code points into an integer list,
    /// preserving `list(map(int, text))` errors without character objects.
    StringIntList(FixedOrigin),
    /// Materialize exact integer prefixes, optionally starting with an initial value.
    ListAccumulate,
    /// Consume the remaining owned values of an integer cursor into a fresh list.
    CollectIntCursor,
    /// Two nonnegative 31-bit digit subtotals in one immediate, or -1 for fallback.
    TryDigitSums([[u8; 10]; 2]),
    Bytes,
    BytesGet,
    Encode,
    Decode,
    DecodeAscii,
    DecodeLatin1,
    BytesAffix {
        suffix: bool,
    },
    BytesHex,
    BytesSplit,
    BytesStrip(u32),
    /// Separator, bytes or bytearray, and optional start and stop bounds.
    JoinDecimalBytes,
    JoinInts(Arc<JoinOrigins>),
    /// Separator, start, stop, step for an exact integer range.
    JoinIntRange(Arc<JoinOrigins>),
    /// Separator followed by eagerly evaluated display fields with deferred conversions.
    JoinFixedRow(Arc<JoinOrigins>),
    BytesInterpolate,
    FloatDivmod,
    UrlsafeB64encode,
    Base64Translate,
    BinasciiAsciiInput,
    Adler32,
    BinasciiDecode,
    BinasciiEncode,
    BinasciiUnhexlify,
    Base32Encode,
    Base32Decode,
    Base85Encode {
        alphabet: &'static [u8; 85],
        foldnuls: bool,
    },
    CodecLookup,
    CodecName,
    StrEncodeOptions,
    CodecEncode,
    CodecDecode,
    SqliteConnect,
    SqliteExecute(imre_ast::sqlite::Execute),
    SqliteControl(imre_ast::sqlite::Control),
    Socket(SocketOp),
    CodecWriter(WriterOperation),
    Sha1Hex,
    HmacCompareDigest {
        text: bool,
    },
    Sha1New,
    Sha256Hex,
    Sha256New,
    HashNew,
    NewPlainObject,
    Typing(TypingOperation),
    StrDescriptor(StrDescriptor),
    Placeholder(PlaceholderKind),
    InspectSentinel,
    HashAlgorithms {
        guaranteed: bool,
    },
    HashUpdate,
    HashUpdateFile,
    HashName,
    HashType,
    ObjectClass,
    PointerIdentity,
    HashDigestSize,
    HashBlockSize,
    HashDigest {
        hex: bool,
    },
    HashCopy,
    BytesIo,
    BytesIoValue,
    StringIo(StringIoOperation),
    TextWrapper,
    TextWrapperPrepare,
    TextWrapperAttach {
        field: usize,
    },
    TextWrapperProxy(ProxyAccess),
    TextWrapperBuffer {
        detach: bool,
    },
    TextWrapperRead {
        line: bool,
    },
    FileQuery(FileQuery),
    FileClassText {
        module: bool,
    },
    ContextVar(ContextOperation),
    BinarySeek,
    BinaryTell,
    ZipOpenFile,
    ZipGetInfo,
    ZipInfoList,
    ZipMember,
    ZipRead,
    ZipTest,
    ZipFilename,
    ZipMinReadSize,
    ZipField(ZipField),
    ZipOpen,
    ZipImportIndex,
    ZipNamelist,
    ZipClose,
    /// Read an unsigned integer from exact immutable bytes.
    IntFromBytes {
        little: bool,
    },
    /// Encodes an integer with an explicit width, byte order, and sign policy.
    IntToBytes,
    /// Validates complete UTF-8 at the decode evaluation point and returns a
    /// retained bytes identity for an internal allocation-free character gather.
    BytesValidateUtf8,
    /// Receiver followed by three nullable integer words for start, stop, step.
    Slice,
    /// Compare two contiguous regions of immutable strings without copying them.
    StringSliceEqual,
    Append,
    Pop,
    /// Transfer the removed owner. A del statement discards the result
    /// and requires subscription errors instead of pop's method errors.
    ListRemoveIndex {
        delete: bool,
    },
    /// Receiver followed by optional start, stop and step.
    ListDeleteSlice,
    ListInsert,
    ListClear,
    ListReverse,
    /// Source, optional captured reverse length, target, start, stop, step.
    ListAssignSlice,
    IsNone,
    /// Promotes an exact str/bytes owner without allocating or changing identity.
    UnionInject,
    /// An owned list for a readonly iteration: borrows existing list storage or copies tuple words.
    StringIterationList,
    /// Projects a member proved by local control flow, acquiring its own owner.
    UnionProject,
    IsInstance(Vec<InstanceType>),
    IsBuiltinSubclass,
    Split,
    /// Parse a single field of an exact no-separator str.split() as a decimal integer.
    SplitIntField(u32, Box<SplitFieldOrigins>),
    /// Eager base-ten conversion after an optional strip and an ASCII split.
    SplitIntList {
        sep: u8,
        strip: Option<AsciiStrip>,
        origin: Option<Box<FixedOrigin>>,
    },
    /// Prepare small decimal fields from one private immutable split source.
    SplitIntSource(u8),
    SplitIntCached(u32, Box<SplitFieldOrigins>),
    SplitTextSource {
        fields: u8,
        byte: Option<u8>,
        strip: Option<AsciiStrip>,
        count_all: bool,
    },
    /// Private source of dynamically indexed fragments of a buffered write.
    SplitRowSource {
        byte: u8,
        trim: bool,
    },
    SplitRowPart(Option<Box<FixedOrigin>>),
    SplitTextLen,
    SplitTextField(u8, Option<Box<FixedOrigin>>),
    /// Unchanged span between edited fields, consumed only by FormatJoin.
    SplitTextGap(u8, u8),
    SplitLines,
    /// Only the first line and a joined remainder can be observed.
    JoinedSplitLines,
    DecodeSplitLines,
    GetCloseMatches,
    Ndiff,
    /// Copy an exact list of immutable strings into a distinct mutable list.
    StringListCopy,
    /// Select by up to two prefixes, optionally exclude one, then slice each match.
    StringListFilter(u32),
    /// Collect characters in a set or below a Unicode scalar threshold. An
    /// optional result represents an empty selection as an absent set.
    FilterCharacterSet(CharacterFilter),
    JoinSetWords,
    CountAscii(String),
    /// Stable sort by the suffix after a fixed number of Unicode code points.
    StringListSortSuffix(u32),
    /// Ask whether a source has an item before evaluating a comprehension predicate.
    StringListNonempty,
    RStrip,
    SysArgv,
    SysOrigArgv,
    CanElideMapperFrames([usize; 2]),
    SysGetFrameModuleName,
    SysGetRecursionLimit,
    SysContextAwareWarnings,
    /// An immediately consumed generator. Resolve to the enclosed join once
    /// call-graph analysis determines whether Python frames are observable.
    GeneratorJoin {
        module: String,
        render: Box<Builtin>,
    },
    GeneratorFrameEnter(String),
    GeneratorFrameLeave,
    SysSetRecursionLimit,
    /// The child layout descriptors follow the literal subcommand order.
    ParseArgs {
        namespace: usize,
        children: Vec<usize>,
        process_argv: bool,
    },
    /// Format parser text or print it to the requested stream.
    ArgparseChoiceDigits(usize),
    ArgparseText {
        usage: bool,
        output: ArgparseOutput,
    },
    /// Retags a namespace after its immutable command field selects a child layout.
    RecordView,
    SlotHash,
    WeakProbeNew,
    WeakProbeMatch,
    WeakProbeNext,
    WeakProbeGet,
    WeakProbeSet,
    WeakDictNew,
    WeakDictLen,
    WeakDictContains,
    WeakDictGet,
    WeakDictSet,
    WeakProxyNew,
    WeakProxyTarget,
    WeakProxyCallable,
    FormatCursor {
        split: bool,
    },
    ExactRecord(usize),
    /// Read a typed attribute, returning the optional payload's zero word
    /// for absence. No universal value or boxed attribute dictionary.
    FindTypedAttribute,
    SetTypedAttribute,
    DeleteTypedAttribute,
    CsvWriter {
        delimiter: char,
        quote: char,
    },
    CsvWriteRow,
    CsvWriteRows,
    CsvReader {
        delimiter: char,
        quote: Option<char>,
        escape: Option<char>,
        flags: u32,
    },
    CsvNext {
        required: bool,
    },
    CsvLineNumber,
    CsvField {
        required: bool,
    },
    /// Decodes one string into a checked record, list, or string-key dictionary.
    JsonDecode(Type),
    JsonLoads,
    /// The loaded document is private to one literal-key equality.
    JsonLoadsPredicate(String, String),
    JsonDecoderNew,
    JsonDecoderMemo,
    JsonDecoderDecode,
    JsonEncoderNew,
    JsonEncoderEncode(Type),
    JsonEmptyObject,
    ModuleCache(usize),
    /// Capture and access an individual wrapper's independently owned cache.
    CacheNew,
    CacheTable,
    CacheProbe(i64),
    CacheInsert(i64),
    CacheStat(u32),
    CacheClear,
    /// Read the public maxsize (false) or typed (true) of a constructed cache.
    CacheParameter(bool),
    CallableContext,
    /// A fresh partial with the same call interface, owning its original target.
    EmptyPartial,
    HashStr,
    HashBytes,
    HashRecord,
    HashTuple,
    FractionHash(usize, usize),
    /// For a nonliteral key the second operand is its string owner.
    JsonGet {
        key: Option<String>,
        fallback: JsonFallback,
    },
    JsonAdd,
    /// Compare two parsed values, observing mutations to an original root list.
    JsonEqual,
    JsonContains,
    /// Both lookups borrow the same local JSON document and use literal integer defaults.
    JsonAddFields(String, String),
    JsonIsInstance(u32),
    /// Bind the JSON object method before effectful arguments are evaluated.
    JsonGetReceiver,
    /// Stores into a private parsed root used only for serialization.
    JsonSetField(ruff_text_size::TextRange),
    JsonIndex,
    JsonIter,
    JsonSortedField(String),
    JsonLen,
    /// A literal-key path rooted in a read-only document owner. The result type selects
    /// an owned view, an exact scalar, or comparison with a supplied string literal.
    JsonSelect(Vec<String>),
    /// Bind a private field of a stable JSON object, then check the
    /// scalar type only when the field is consumed.
    JsonFieldIndex {
        key: String,
        required: bool,
    },
    JsonProjectIndex,
    /// Decodes a complete TOML table into a checked record or string-key dictionary.
    TomlDecode(Type),
    TomlKeys,
    TomllibSelect(Vec<String>),
    /// Encodes rooted concrete storage using immutable, compiler-emitted metadata.
    JsonEncode(Type),
    JsonDumps(Type),
    JsonDump(Type),
    Path(PathOperation),
    PosixPath(PosixPathOperation),
    Errno(ErrnoOperation),
    Fnmatch(FnmatchOperation),
    Patch(PatchOperation),
    Process(ProcessOperation, Option<FixedOrigin>),
    /// Zero reads, one truncates/writes; the frontend accepts literal modes only.
    TextOpen(u32),
    BinaryOpen(u32),
    DynamicOpen,
    GzipOpen,
    GzipBytes {
        compress: bool,
    },
    BinaryStruct {
        layout: Vec<u8>,
        size: u32,
        pack: bool,
    },
    /// Compiles its literal operand with the validated pattern and flags.
    RegexCompile {
        supplied_flags: u16,
        pattern: std::sync::Arc<imre_regex::FixedPattern>,
    },
    RegexFlags,
    RegexSpelling,
    /// Compile from an evaluated native spelling. No capture layout is
    /// assumed at checking time and the operation can raise.
    RegexCompileDynamic {
        supplied_flags: u16,
    },
    UnittestCompilePattern,
    RegexSearch(Option<std::sync::Arc<imre_regex::FixedPattern>>),
    RegexSearchText {
        anchored: bool,
        verbose: bool,
    },
    RegexFullMatch,
    RegexEscape,
    RegexPurge,
    RegexSub(Vec<u8>),
    RegexLiteralSub(imre_regex::LiteralEdges, Vec<u8>),
    RegexCollect {
        program: imre_regex::Collection,
        split: bool,
    },
    RegexGroupDict,
    RegexFindIter,
    RegexMatchStart(Option<std::sync::Arc<imre_regex::FixedPattern>>),
    /// A proved written selector identifies an existing group for every possible receiver.
    RegexCapture {
        operation: RegexCapture,
        known: bool,
    },
    BinaryRead,
    BinaryReadSize,
    /// Return buffered bytes or perform at most one lower-level read.
    BinaryReadOnce,
    TextReadSize,
    BinaryReaderName,
    FileReadline,
    BinaryWrite,
    FileWriteMismatch,
    TextEnter,
    FileIterCheck,
    TextRead,
    TextReadlines,
    TextWrite,
    TextFlush,
    TextClose,
    TextClosed,
    FileFileno,
    DictGet,
    DictCopy,
    DictIsOrdered,
    DictFromKeysTarget,
    ModuleParentPrefix,
    ModuleCacheFromOrigin,
    CachePath(CachePathOperation),
    OrderedDict,
    NamespaceWrap,
    NamespaceDict,
    NamespaceGet,
    NamespaceDelete,
    DeepCopy,
    RecordCopy,
    /// Creates a dictionary whose missing subscription stores a fresh typed list.
    DefaultSequenceDict,
    DefaultDictMissing,
    DefaultFactoryEnabled,
    DefaultFactorySet {
        enabled: bool,
    },
    DequeNew,
    DequeReset,
    DequeAppend {
        left: bool,
        extending: bool,
    },
    DequeExtendSource,
    DequeCopy,
    DequePop {
        left: bool,
    },
    DequeClear,
    DequeReverse,
    DequeRotate,
    DequeGet {
        method: bool,
    },
    DequeSet,
    DequeDelete {
        method: bool,
    },
    DequeIndex,
    DequeContains,
    DequeMaxlen,
    DequeIter {
        reverse: bool,
    },
    CounterNew,
    ChainMapNew,
    ChainMapMaps,
    ChainMapSetMaps,
    ChainMapGetItem,
    ChainMapSetItem,
    ChainMapContains,
    /// The stored type may be promoted to an optional result on a hit.
    ChainMapGet(Type),
    CounterElements,
    CounterTotal,
    CounterMostCommon,
    CounterUpdate,
    CounterMath {
        op: CounterOp,
        inplace: bool,
    },
    DictSumValues,
    /// Widens a defaultdict owner to its ordinary dictionary interface.
    DictAsBase,
    /// Combines the current keys of rooted mappings/sets after both operands run.
    KeyUnion,
    KeySet,
    KeyIntersection,
    KeyDifference,
    /// Produces sorted unique string keys from a small union of local dictionaries.
    SortedStringKeys,
    SortedIntSet,
    /// Each generated field reads the sorted key (0) or one input dictionary (1-based).
    SortedRecordRows {
        class: usize,
        columns: Vec<u8>,
    },
    /// Maps each Unicode scalar through an exact string-to-integer dictionary.
    /// The text is evaluated first; the mapping remains mutable between calls.
    DictGatherStrInt,
    /// Reads immutable bytes already proved valid by BytesValidateUtf8.
    DictGatherBytesInt,
    DictGetDefault,
    DictSetDefault,
    /// Insert the proposed integer if absent and return the previous optional value.
    DictInsertInt,
    /// The stored value type determines optional promotion on successful lookup.
    /// A third argument, when present, already has the flattened result type.
    DictTryGet(Type),
    /// Removes a key or raises KeyError; an optional third operand is an exact default.
    DictPop,
    DictPopItem,
    /// Transfers the removed value into an optional result, or returns the supplied default.
    DictTryPop(Type),
    /// Arguments are key then dictionary, matching membership evaluation order.
    DictContains,
    /// Delete the evaluated key from its receiver. Each entry uses its native storage.
    DeleteItem,
    DictClear,
    DictUpdate,
    /// False visits keys; true visits key/value pairs without an intermediate tuple.
    DictIter(bool),
    /// Arguments are the element then set, matching membership evaluation order.
    SetContains,
    /// An exact string set receiver followed by an exact list of strings.
    SetStrDisjoint,
    SetSplitDisjoint {
        mask: [u64; 2],
        strip: bool,
    },
    SetCaseLengthPossible,
    SetCasePrefixPossible(SetCasePrefix),
    SetAdd,
    SetDiscard,
    SetClear,
    SetUpdate,
    SetIter,
    FreezeStrings,
    FreezeInts,
    ExceptionMessage,
    /// Module-qualified diagnostic name used by doctest.
    ExceptionName,
    /// The unqualified __name__ of the actual exception class.
    ExceptionClassName,
    DiagnosticField(u32),
    /// Record the source location of a raised Python exception.
    ExceptionOrigin(FixedOrigin),
    ExceptionCause,
    ActiveException,
    ExceptionSuppressContext,
}

impl Builtin {
    pub(crate) fn hex_flags(&self) -> u32 {
        let Self::HexFormat {
            zero,
            upper,
            prefix,
            ..
        } = self
        else {
            unreachable!("checked hexadecimal field")
        };
        u32::from(*zero) | (u32::from(*upper) << 1) | (u32::from(*prefix) << 2)
    }

    pub(crate) fn process(operation: ProcessOperation) -> Self {
        Self::Process(operation, None)
    }

    /// Takes a private argument record, whose fields were bound at the source call.
    pub(crate) fn takes_call_frame(&self) -> bool {
        matches!(
            self,
            Self::Process(
                ProcessOperation::Coroutine { .. }
                    | ProcessOperation::IndirectCoroutine { .. }
                    | ProcessOperation::ThreadNew { .. }
                    | ProcessOperation::PoolSubmit { .. }
                    | ProcessOperation::ContextNew { .. },
                _
            )
        )
    }

    /// Position of a tuple that a builtin can read from caller-owned scratch.
    pub(crate) fn tuple_probe_index(&self) -> Option<usize> {
        match self {
            Self::DictGetDefault | Self::DictTryGet(_) | Self::StringJoin => Some(1),
            Self::DictContains | Self::SetContains => Some(0),
            _ => None,
        }
    }
}

pub(crate) const TUPLE_PROBE_ARITY: std::ops::RangeInclusive<usize> = 1..=16;

/// Reads from the active context or an explicit shallow snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextOperation {
    New,
    CopyCurrent,
    Copy,
    Var,
    Set,
    Reset,
    ExitToken,
    Read,
    Contains,
    ContextRead,
    ContextContains,
    Name,
    TokenVar,
    Old,
    Missing,
    WasMissing,
    Enter,
    Leave,
    Len,
}

/// Fallible stream queries. The discriminants are part of the native file ABI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub(crate) enum ProxyAccess {
    Optional = 0,
    Required = 1,
    Detach = 2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub(crate) enum FileQuery {
    Closed = 0,
    LineBuffering = 1,
    WriteThrough = 2,
    Readable = 3,
    Writable = 4,
    Isatty = 5,
    Seekable = 6,
}

/// Operations specific to Unicode text held in native memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StringIoOperation {
    New,
    Newlines,
    Capability,
    Value,
    Read,
    Seek,
    Position,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum DocumentShape {
    Any,
    /// A tagged Python scalar whose container equality does not depend on object identity.
    Scalar,
    Map,
    List,
}

pub(crate) use imre_ast::document::DocumentOp;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RegexCapture {
    Group,
    Absent,
    Start,
    End,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u32)]
pub(crate) enum PlaceholderKind {
    Value,
    Class,
}

/// These descriptor values call the same native operation as their bound string methods.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u32)]
pub(crate) enum StrDescriptor {
    Lower,
    Strip,
    LStrip,
    RStrip,
    IsAlnum,
    IsLower,
    IsAscii,
    IsAlpha,
    IsDigit,
    ZFill,
    IsTitle,
    Title,
    SwapCase,
    IsNumeric,
    Capitalize,
    IsDecimal,
}
impl StrDescriptor {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "lower" => Self::Lower,
            "capitalize" => Self::Capitalize,
            "title" => Self::Title,
            "swapcase" => Self::SwapCase,
            "strip" => Self::Strip,
            "lstrip" => Self::LStrip,
            "rstrip" => Self::RStrip,
            "isalnum" => Self::IsAlnum,
            "isascii" => Self::IsAscii,
            "isalpha" => Self::IsAlpha,
            "isdecimal" => Self::IsDecimal,
            "isdigit" => Self::IsDigit,
            "isnumeric" => Self::IsNumeric,
            "istitle" => Self::IsTitle,
            "islower" => Self::IsLower,
            "zfill" => Self::ZFill,
            _ => return None,
        })
    }
    pub(crate) fn is_predicate(self) -> bool {
        matches!(
            self,
            Self::IsAlnum
                | Self::IsAscii
                | Self::IsAlpha
                | Self::IsDecimal
                | Self::IsDigit
                | Self::IsNumeric
                | Self::IsLower
                | Self::IsTitle
        )
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Lower => "lower",
            Self::Capitalize => "capitalize",
            Self::Title => "title",
            Self::SwapCase => "swapcase",
            Self::Strip => "strip",
            Self::LStrip => "lstrip",
            Self::RStrip => "rstrip",
            Self::IsAlnum => "isalnum",
            Self::IsAscii => "isascii",
            Self::IsAlpha => "isalpha",
            Self::IsDecimal => "isdecimal",
            Self::IsDigit => "isdigit",
            Self::IsNumeric => "isnumeric",
            Self::IsTitle => "istitle",
            Self::IsLower => "islower",
            Self::ZFill => "zfill",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PatchKind {
    Set,
    File,
    Hunk,
}

#[derive(Clone, Copy)]
pub(crate) enum PatchOperation {
    Parse,
    Len,
    Files,
    ModifiedFiles,
    ModifiedCount,
    Hunks,
    Path,
    SourceStart,
    HunkText,
}

/// Character properties shared by checked calls and the native Unicode database.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UnicodeProperty {
    Bidirectional,
    Category,
    EastAsianWidth,
}

impl UnicodeProperty {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Bidirectional => "bidirectional",
            Self::Category => "category",
            Self::EastAsianWidth => "east_asian_width",
        }
    }
}

/// Runtime selectors for imre_str_case_map.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum CaseMapping {
    Swap = 0,
    Title = 1,
    Fold = 2,
}

/// Closed string operations preserve exact argument and storage types.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextOperation {
    Predicate(TextPredicate),
    SplitLineEnds,
    ExpandTabs,
    ZFill {
        copy: bool,
    },
    UnicodeProperty(UnicodeProperty),
    Normalize,
    Lower,
    Upper,
    Capitalize,
    CaseMap(CaseMapping),
    Split {
        reverse: bool,
        private: bool,
    },
    /// 0 strips both ends, 1 the leading end, and 2 the trailing end.
    Strip(u32),
    StartsWith,
    EndsWith,
    Find,
    Index,
    Search(imre_ast::strings::Search),
    Partition {
        reverse: bool,
    },
    Translate,
    Unquote,
    UrlQuote,
    UrlQuotePlus,
    UrlUnquote,
    UrlSplit,
    UrlJoin,
    ParseQuery,
    UrlProperty(UrlProperty),
    UrlGetUrl,
    UrlTranscode {
        encode: bool,
    },
    ShlexSplit,
    ShlexQuote,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum UrlProperty {
    Username,
    Password,
    Hostname,
    Port,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextPredicate {
    Alnum,
    Ascii,
    Alpha,
    Decimal,
    Digit,
    Numeric,
    Space,
    Lower,
    Title,
    Upper,
}

/// Numeric selectors for the runtime's imre_path_query ABI.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum PathQuery {
    Exists = 0,
    Directory = 1,
    File = 2,
    Symlink = 3,
    Fifo = 4,
    Socket = 5,
    BlockDevice = 6,
    CharDevice = 7,
}

/// Operations on a link's stored target name and its destination (POSIX link ABI).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum PathLink {
    Symlink = 0,
    CheckSymlink = 1,
    Hardlink = 2,
}

/// Native path operations keep their exact result types in the checked IR.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathOperation {
    Scripts,
    OsExists,
    New,
    PureNew(PathFlavor),
    Drive,
    Root,
    Anchor,
    Parts,
    Parents,
    CountPart,
    AsPosix,
    Match {
        full: bool,
    },
    WithName,
    WithStem,
    WithSuffix,
    Suffixes,
    IsRelativeTo,
    RelativeTo,
    Text,
    Name,
    Stem,
    Suffix,
    Parent,
    IsAbsolute,
    Absolute,
    ExpandUser,
    Resolve,
    Info,
    InfoRepr,
    CheckStatPath,
    MakeDirectory {
        parents: bool,
    },
    GlobNames,
    DiskUsage,
    Stat {
        lstat: bool,
    },
    StatTime(u32),
    StatExtraInt(u32),
    Query(PathQuery),
    OpenTextOutput,
    ReadText,
    ReadBytes,
    Readlink,
    Link(PathLink),
    WriteText,
    WriteBytes,
    WriteTypeError,
    WriteUnion {
        binary: bool,
    },
    Mkdir,
    Unlink,
    Rmdir,
    Replace,
    /// Scoped creation returns a hidden owned pathname, not an escaping manager.
    TemporaryDirectory,
    TemporaryFile,
    CleanupTemporaryDirectory,
    ContextNew,
    ContextEnter,
    ContextExit,
    UnionText,
    Iterdir,
    ListDir,
    Walk,
    Glob {
        recursive: bool,
    },
}

/// Shell filename operations do not interpret path separators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FnmatchOperation {
    Match { normcase: bool },
    Filter { inverse: bool },
    Translate,
    Parts,
}

/// POSIX path operations preserve raw str or bytes spellings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PosixPathOperation {
    Join,
    MixedJoin { path_in_tail: bool },
    Commonpath,
    Basename,
    ExpandUser,
    ExpandVars,
    Dirname,
    IsFile,
    IsDir,
    Split,
    Splitext,
    Normpath,
    Abspath,
    Realpath,
    Relpath,
}

/// Operations on a timed file handler and its immutable wall-clock time.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimedOperation {
    New,
    Clock,
    ClockPart,
    Close,
    Flush,
    Stream,
    Filename,
    Interval,
    RolloverAt,
    When,
    Suffix,
    BackupCount,
    Utc,
    Delay,
    AtTime,
    ComputeInt,
    ComputeFloat,
    FilesToDelete,
    ShouldRollover,
    DoRollover,
}

/// Public formatting operations on a retained style, defaults mapping, and clock converter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormatterOperation {
    New,
    Text,
    Date,
    UsesTime,
    Format,
    Message,
    Time,
    SetUtc,
    SetDate,
    DefaultTime,
    DefaultMsec,
    SetDefaultTime,
    SetDefaultMsec,
    Stack,
}

/// Operations on a record with individually owned, named Python fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LogRecordOperation {
    New,
    AddExtra,
    Dictionary,
    HasAttr,
    FieldView,
    Put,
    Update,
    Read,
    Message,
    Repr,
    Flag,
    SetFlag,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriterOperation {
    Class,
    New,
    Write,
    Flush,
    Close,
    Reset,
    Encoding,
    SetEncoding,
    Stream,
    Errors,
    SetErrors,
}

/// Operations on the native logging registry and its named loggers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogOperation {
    Get,
    Handlers,
    AddHandler,
    RemoveHandler,
    WriteStream,
    FlushStream,
    StreamFile,
    HandlerRegister(usize),
    HandlerRename,
    LockNew,
    LockAcquire,
    LockAcquireInt,
    LockRelease,
    LockCount,
    LockOwned,
    LockLocked,
    LockEnter,
    LockExit,
    LockReset,
    HandlerLookup,
    HandlerNames,
    FileEncodingUsesUtf8,
    PrintActiveException,
    New,
    AddLevel,
    LevelName,
    LevelForName,
    InvalidLevel,
    Disable,
    EnabledCache,
    Names,
    Numbers,
    NamesCopy,
    DictConfig,
    DictConfigTyped,
    FileConfig,
    Disabled,
    SetDisabled,
    NewManager,
    Manager,
    ManagerRoot,
    ManagerDisable,
    SetManagerDisable,
    Propagate,
    SetPropagate,
    HasHandlers,
    Name,
    Level,
    Root,
    Parent,
    Children,
    EffectiveLevel,
    SetLevel,
    Enabled,
    Emit,
}

/// Operations of the `_imre_tensor` provider: dense row-major float32
/// matrices whose kernels live in the runtime (`objects/tensor.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TensorOp {
    /// `zeros(rows, cols)`
    Zeros,
    /// `from_bytes(data, rows, cols)`: little-endian float32 values.
    FromBytes,
    /// `get(t, row, col)`
    Get,
    /// `set(t, row, col, value)`
    Set,
    /// `rows(t)` and `cols(t)`
    Rows,
    Cols,
    /// `matmul(a, b)`, `add(a, b)` (b may be one row, broadcast) and `relu(a)`.
    Matmul,
    Add,
    Relu,
    /// `argmax_row(t, row)`
    ArgmaxRow,
    /// `from_u8(data, rows, cols)`: one byte per value.
    FromU8,
    /// `reshape(t, rows, cols)`: same values, new shape.
    Reshape,
    /// `div_scalar(t, x)`: float32 division by `x`.
    DivScalar,
    /// `linear(x, w, b)`: `x @ w.T + b`, with `w` (out, in) and `b` (1, out).
    Linear,
    /// `softmax_rows(t)`: softmax along each row.
    SoftmaxRows,
    /// `argmax_rows(t)`: (1, rows) of each row's first largest column.
    ArgmaxRows,
    /// `max_rows(t)`: (1, rows) of each row's largest value.
    MaxRows,
    /// `eq(a, b)`: 1.0 where equal, else 0.0; same shapes.
    Eq,
    /// `sum(t)`: the sum of every value, accumulated in float64.
    Sum,
    /// `slice_cols(t, start, stop)`: columns `start..stop` (clamped).
    SliceCols,
}

/// Kernel readiness for exact integer descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    New,
    Register,
    Modify,
    Unregister,
    Poll,
    Select,
}

/// POSIX descriptor calls use the target's C int and file descriptor flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FdOperation {
    TransferFd,
    CopyFileRange,
    CheckCopyCount,
    CheckCopyOffset,
    Read,
    Write,
    Open,
    Chdir,
    PathExists,
    PathIsFile,
    PathIsDir,
    Access,
    Stat,
    Lstat,
    Chmod,
    Rename,
    Replace,
    Unlink,
    Remove,
    Seek,
    Pipe,
    Pipe2,
    Dup2,
    Close,
    Dup,
    Isatty,
    DeviceEncoding,
    PtsName,
    TcGetPgrp,
    TcSetPgrp,
    GetBlocking,
    SetBlocking,
    GetInheritable,
    SetInheritable,
    OpenPty,
}

/// Filesystem copy operations using the same ordered pair of path operands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub(crate) enum CopyOperation {
    File = 0,
    Mode = 1,
    Stat = 2,
    Xattr = 3,
    Copy = 4,
    Copy2 = 5,
}

/// Synchronous process operations cannot invoke language callbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrnoOperation {
    DefaultLookup,
    Module,
    Namespace,
    Keys,
    Errorcode,
    Number,
    Text,
    Lookup,
    Has,
    Items,
    MemberContains,
}

#[derive(Clone, Copy)]
pub(crate) enum ProcessOperation {
    SelectorClass(Option<bool>),
    SetSelector,
    Executable,
    ShellOutput {
        status: bool,
    },
    CheckOutput {
        streams: u32,
        validation: u32,
        errors: u8,
        capture: ProcessCapture,
    },
    Run {
        streams: u32,
        validation: u32,
        errors: u8,
        timed: bool,
    },
    Popen {
        streams: u32,
    },
    Call {
        streams: u32,
        // Discarded run calls supply check as an evaluated operand.
        fixed_check: Option<bool>,
    },
    PopenPid,
    PopenActive,
    PopenCleanup,
    PopenIdentity,
    PopenArgs,
    PopenPipe(u8),
    PopenStatus {
        poll: bool,
    },
    PopenSetStatus,
    PopenSetPoll {
        returns_none: bool,
    },
    PopenDeletePoll,
    PopenWait,
    PopenCommunicate {
        text: bool,
    },
    PopenExit,
    PopenSignal,
    AsyncSpawn {
        stdout: u8,
        stderr: u8,
    },
    AsyncStatus {
        wait: bool,
    },
    AsyncCommunicate,
    Coroutine {
        function: usize,
        result: Type,
    },
    ContextNew {
        function: usize,
    },
    ContextEnter,
    ContextYield,
    GeneratorNext,
    GeneratorTake,
    GeneratorYield,
    ContextExit,
    ContextThrow,
    ExitStackNew,
    ExitStackPush,
    ExitStackClose,
    IndirectCoroutine {
        signature: Type,
        result: Type,
    },
    /// threading.Thread: a frame of (target, args...) plus optional name and
    /// target-name strings and a daemon flag. The target runs on start().
    ThreadNew {
        signature: Type,
        result: Type,
        named: bool,
        target_named: bool,
    },
    ThreadStart,
    ThreadJoin,
    ThreadIsAlive,
    ThreadName,
    ThreadDaemon,
    ThreadIdent {
        native: bool,
    },
    ThreadCurrent,
    ThreadGetIdent,
    ThreadActiveCount,
    LockNew {
        reentrant: bool,
    },
    LockAcquire,
    LockRelease,
    LockLocked,
    /// concurrent.futures.ThreadPoolExecutor(max_workers, thread_name_prefix):
    /// operands are max_workers (an int, 0 for the default) and, when
    /// `prefixed`, the prefix string.
    PoolNew {
        prefixed: bool,
    },
    /// executor.submit(fn, *args): a frame of (fn, args...) like ThreadNew,
    /// then the executor. Returns a Future of `result`.
    PoolSubmit {
        signature: Type,
        result: Type,
    },
    /// executor.shutdown(wait=...); a `with` exit waits.
    PoolShutdown {
        wait: bool,
    },
    /// future.result(timeout): the result, or the call's exception re-raised.
    FutureResult,
    FutureDone,
    Await,
    RunLoop,
    NewLoop,
    SetLoop,
    EnsureTask,
    RunUntilComplete,
    LoopSignal,
    CloseLoop,
    CancelTask,
    TaskGroup,
    CreateTask,
    TaskResult,
    EnterGroup,
    JoinGroup,
    AbortGroup,
    ExceptionAt,
    MemberCause,
    Gather {
        element: Type,
        tagged: bool,
    },
    Semaphore,
    Acquire,
    Release,
    EnvironCopy {
        bytes: bool,
    },
    EnvironClear,
    EnvironUpdate {
        bytes: bool,
    },
    Gettext(&'static str),
    EnvironGet,
    EnvironKeys,
    EnvironIndex {
        bytes: bool,
    },
    EnvironDelete {
        bytes: bool,
    },
    EnvironSet {
        bytes: bool,
    },
    GetPid,
    AccountLookup {
        by_name: bool,
    },
    TerminalSize,
    System,
    GetCwd {
        bytes: bool,
    },
    Fd(FdOperation),
    Credential(&'static str),
    CredentialId {
        group: bool,
    },
    Readiness(Readiness),
    OsErrorField(u32),
    Strerror,
    QuoteCommandArgument,
    DescriptorConstant(&'static str),
    Which,
    RmTree,
    Copy(CopyOperation),
    CopyTree(Type),
    Move(Type),
    DestInSrc,
    IgnorePatterns,
    TreeErrorArgs,
    CheckReturnCode,
    /// Reinterprets the same owned exception after a category proof or widening.
    ExceptionView,
    /// Fixed guarded exception fields; output has its own alias index.
    ErrorField(u32),
    /// Exact TimeoutExpired fields use a distinct bytes-safe projection.
    TimeoutField(u32),
}

/// Binary pipe handles have one static type but may own either a raw or a
/// buffered stream. The Python class still distinguishes them after close.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IoBase {
    Any,
    Raw,
    Buffered,
    Text,
}

impl IoBase {
    pub(crate) fn matches(self, ty: Type) -> Option<bool> {
        match (self, ty) {
            (Self::Raw | Self::Buffered, Type::BinaryIO) => None,
            (Self::Buffered, Type::BytesIO)
            | (
                Self::Any,
                Type::TextIO | Type::TextWrapper | Type::StringIO | Type::BinaryIO | Type::BytesIO,
            )
            | (Self::Text, Type::TextIO | Type::TextWrapper | Type::StringIO) => Some(true),
            _ => Some(false),
        }
    }
}

/// Runtime membership in the iteration ABCs is a property of the type.
/// A legacy __getitem__ loop can run without satisfying Iterable. No user
/// code should run just to inspect any of these structural requirements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CollectionProtocol {
    Iterable,
    Iterator,
    Collection,
}

impl CollectionProtocol {
    pub(crate) fn methods(self) -> &'static [&'static str] {
        match self {
            Self::Iterable => &["__iter__"],
            Self::Iterator => &["__iter__", "__next__"],
            Self::Collection => &["__len__", "__iter__", "__contains__"],
        }
    }

    /// Builtin storage kinds include registered virtual subclasses. Never
    /// consult a generic shape here. A heterogeneous object test can carry
    /// only a kind tag, with no type arguments or usable shape index.
    pub(crate) fn accepts(self, ty: Type) -> bool {
        match ty {
            Type::Iterator
            | Type::Cursor(_)
            | Type::CsvReader(_)
            | Type::TextIO
            | Type::StringIO
            | Type::BinaryIO
            | Type::BytesIO
            | Type::TextWrapper
            | Type::TextOutput
            | Type::ByteOutput => self != Self::Collection,
            Type::Str
            | Type::StrLiteral(_)
            | Type::StrEnum(_)
            | Type::Bytes
            | Type::ByteArray
            | Type::ByteView(_)
            | Type::FloatView(_)
            | Type::FloatArray(_)
            | Type::ListInt
            | Type::List(_)
            | Type::Tuple(_)
            | Type::VarTuple(_)
            | Type::CodecInfo
            | Type::Range
            | Type::StringIterable
            | Type::Deque(_)
            | Type::Set(_)
            | Type::Dict(_)
            | Type::ChainMap(_)
            | Type::CsvRow
            | Type::StringKeys
            | Type::FrozenStrings
            | Type::FrozenInts
            | Type::ReadOnlyMapping(_)
            | Type::ReadOnlyObjectMapping
            | Type::Context
            | Type::WeakKeyDict(_) => self != Self::Iterator,
            _ => false,
        }
    }
}

/// Sealed Python runtime categories; parameterized container annotations are
/// never runtime classes, and exception categories use their existing hierarchy.
#[derive(Clone, Copy)]
pub(crate) enum InstanceType {
    Exact(Type),
    CollectionProtocol(CollectionProtocol),
    /// An exact builtin string, excluding nominal string subclasses.
    ExactText,
    ContextVar,
    ContextToken,
    IoBase(IoBase),
    ForwardRef,
    SimpleNamespace,
    ModuleSpec,
    Enum,
    StrEnum,
    IntEnum,
    List,
    Deque,
    Dict,
    Set,
    Tuple,
    Exception(u32),
}

impl InstanceType {
    /// A widened stream retains its actual I/O class even after close.
    pub(crate) fn inspect_stream(self, ty: Type) -> bool {
        matches!(
            (ty, self),
            (Type::BinaryIO, Self::Exact(Type::BytesIO))
                | (
                    Type::TextIO,
                    Self::Exact(Type::StringIO | Type::TextWrapper)
                )
        )
    }

    pub(crate) fn accepts(self, ty: Type, types: &crate::types::Types) -> bool {
        match self {
            Self::CollectionProtocol(protocol) => protocol.accepts(ty),
            Self::IoBase(base) => base.matches(ty) != Some(false),
            Self::Exact(Type::CompletedProcess(..)) => matches!(ty, Type::CompletedProcess(..)),
            Self::ContextVar => matches!(ty, Type::ContextVar(_)),
            Self::ContextToken => matches!(ty, Type::ContextToken(_)),
            Self::Exact(Type::Bool) => ty.is_bool(),
            Self::Exact(Type::Int) => ty.is_bool() || matches!(ty, Type::Int | Type::IntEnum(_)),
            Self::ExactText => matches!(ty, Type::Str | Type::StrLiteral(_)),
            Self::Exact(Type::Str) => {
                matches!(ty, Type::Str | Type::StrLiteral(_) | Type::StrEnum(_))
            }
            Self::Exact(Type::BuiltinClass) => {
                matches!(
                    ty,
                    Type::BuiltinClass | Type::Placeholder(PlaceholderKind::Class)
                ) || types.constructor_base(ty).is_some()
            }
            Self::Exact(expected) => {
                expected == ty
                    || (types.time_attributes(expected).is_some()
                        && types.time_attributes(ty).is_some())
            }
            Self::ForwardRef => matches!(ty, Type::ForwardRef(_)),
            Self::Enum => matches!(ty, Type::Enum(_) | Type::IntEnum(_) | Type::StrEnum(_)),
            Self::StrEnum => matches!(ty, Type::StrEnum(_)),
            Self::IntEnum => matches!(ty, Type::IntEnum(_)),
            Self::List => matches!(ty, Type::ListInt | Type::List(_)),
            Self::Deque => matches!(ty, Type::Deque(_)),
            Self::Dict => matches!(ty, Type::Dict(_) | Type::CsvRow),
            Self::Set => matches!(ty, Type::Set(_)),
            Self::Tuple => matches!(ty, Type::Tuple(_) | Type::VarTuple(_) | Type::CodecInfo),
            Self::SimpleNamespace => matches!(ty, Type::SimpleNamespace(_)),
            Self::ModuleSpec => matches!(ty, Type::ModuleSpec(_)),
            Self::Exception(_) => matches!(
                ty,
                Type::Exception
                    | Type::ImportException
                    | Type::TimeoutExpired
                    | Type::NamedException(_)
            ),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ExceptHandler {
    pub matcher: ExceptionMatcher,
    pub name: Option<usize>,
    pub body: Vec<Statement>,
}

#[derive(Clone)]
pub(crate) enum ExceptionMatcher {
    /// A bare handler matches every pending exception.
    Any,
    /// An empty tuple matches none of the fixed builtin categories.
    Categories(Vec<u32>),
}

/// Selects the pull ABI for a cursor created by the compiler.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IterNextKind {
    Generic,
    /// An owned field from a private single-byte split cursor.
    SplitField,
    String,
    CodePoint,
    /// One unsigned UTF-8 byte. The loop lowerer creates a hidden string
    /// iterator whose only uses are this pull and scope cleanup.
    Utf8Byte,
}

/// Operand evaluation order for a subscript assignment or a dictionary display.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemOrder {
    Assignment,
    Display,
}

impl ItemOrder {
    /// Return the receiver, index and value in their storage roles after evaluation.
    pub(crate) fn evaluate<T, R>(
        self,
        receiver: T,
        index: T,
        value: T,
        mut evaluate: impl FnMut(T) -> R,
    ) -> (R, R, R) {
        match self {
            Self::Assignment => {
                let value = evaluate(value);
                (evaluate(receiver), evaluate(index), value)
            }
            Self::Display => (evaluate(receiver), evaluate(index), evaluate(value)),
        }
    }
}

/// The bound on the number of items in a checked sequence pattern.
pub(crate) struct PatternLength {
    pub(crate) required: usize,
    pub(crate) op: Compare,
}

impl PatternLength {
    pub(crate) fn accepts(&self, length: usize) -> bool {
        length == self.required
            || (length > self.required && matches!(self.op, Compare::GreaterEqual))
    }
}

/// A sole star accepts any sequence length without invoking its length protocol.
pub(crate) fn pattern_length(items: usize, star: Option<usize>) -> Option<PatternLength> {
    let (op, required) = match star {
        None => (Compare::Equal, items),
        Some(_) if items > 1 => (Compare::GreaterEqual, items - 1),
        Some(_) => return None,
    };
    Some(PatternLength { op, required })
}

#[derive(Clone)]
pub(crate) struct RaisedException {
    pub(crate) exception: Expr,
    pub(crate) cause: Option<Box<Expr>>,
    pub(crate) origin: Option<Box<FixedOrigin>>,
}

#[derive(Clone)]
pub(crate) enum Statement {
    Assign(usize, Expr),
    /// Snapshot an eager split conversion or the observed prefix of a
    /// whitespace split mapped through int. Check arity before binding.
    UnpackSplitInts {
        input: Expr,
        /// A lazy map converts at the unpack target. Eager conversions
        /// carry their own location on the input expression.
        mapped_origin: Option<Box<FixedOrigin>>,
        length: usize,
        items: Vec<usize>,
    },
    /// Transfers an owned local to another local, resetting its source.
    Move(usize, usize),
    /// Releases an owned temporary and restores its cleanup-safe initial value.
    Clear(usize),
    /// Compiler-owned roots are released on normal and abrupt scope exits.
    Scope {
        body: Vec<Statement>,
        clear: Vec<usize>,
    },
    SetItem(ItemOrder, Expr, Expr, Expr),
    AugmentItem(Expr, Expr, Binary, Expr),
    SetField(Expr, usize, Expr),
    AugmentField(Expr, usize, Binary, Expr),
    Expr(Expr),
    If(Expr, Vec<Statement>, Vec<Statement>),
    /// The final suite runs only on condition failure or iterator exhaustion.
    While(Expr, Vec<Statement>, Vec<Statement>),
    For {
        target: usize,
        cursor: usize,
        stop: usize,
        step: usize,
        args: Vec<Expr>,
        body: Vec<Statement>,
        orelse: Vec<Statement>,
    },
    /// Transfers iterator results into owned output locals only on success.
    /// `ready` is always written; exhausted cursors preserve both output locals.
    IterNext {
        kind: IterNextKind,
        iterator: usize,
        key: usize,
        value: Option<usize>,
        ready: usize,
    },
    Return(Expr),
    Break,
    Continue,
    /// A compiler-owned iterator reached its end; unlike break, this runs else.
    Exhaust,
    /// Handlers protect only `body`; `finalbody` runs for every exit reason.
    Try {
        body: Vec<Statement>,
        handlers: Vec<ExceptHandler>,
        orelse: Vec<Statement>,
        finalbody: Vec<Statement>,
    },
    /// None re-raises the dynamically active exception, including across calls.
    Raise(Option<RaisedException>),
}

// Match ergonomics preserve the borrow of each operand and suite for inspection or rewriting.
macro_rules! statement_children {
    ($statement:expr, $expression:expr, $suite:expr) => {
        match $statement {
            Statement::Assign(_, value) | Statement::Expr(value) | Statement::Return(value) => {
                ($expression)(value)
            }
            Statement::UnpackSplitInts { input, .. } => ($expression)(input),
            Statement::SetItem(order, receiver, index, value) => {
                order.evaluate(receiver, index, value, $expression);
            }
            Statement::AugmentItem(a, b, _, c) => {
                for value in [a, b, c] {
                    ($expression)(value);
                }
            }
            Statement::SetField(receiver, _, rhs) => {
                ($expression)(rhs);
                ($expression)(receiver);
            }
            Statement::AugmentField(a, _, _, b) => {
                ($expression)(a);
                ($expression)(b);
            }
            Statement::Scope { body, .. } => ($suite)(body),
            Statement::If(test, yes, no) | Statement::While(test, yes, no) => {
                ($expression)(test);
                ($suite)(yes);
                ($suite)(no);
            }
            Statement::For {
                args, body, orelse, ..
            } => {
                for arg in args {
                    ($expression)(arg);
                }
                ($suite)(body);
                ($suite)(orelse);
            }
            Statement::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } => {
                ($suite)(body);
                for ExceptHandler { body, .. } in handlers {
                    ($suite)(body);
                }
                ($suite)(orelse);
                ($suite)(finalbody);
            }
            Statement::Raise(Some(RaisedException {
                exception, cause, ..
            })) => {
                ($expression)(exception);
                if let Some(cause) = cause {
                    ($expression)(cause);
                }
            }
            Statement::Move(..)
            | Statement::Clear(_)
            | Statement::Raise(None)
            | Statement::IterNext { .. }
            | Statement::Break
            | Statement::Continue
            | Statement::Exhaust => {}
        }
    };
}

impl Statement {
    pub(crate) fn set_field(receiver: Expr, slot: usize, value: Expr) -> Self {
        Self::SetField(receiver, slot, value)
    }

    /// Returns the arms taken when the tested local is true and false, respectively.
    pub(crate) fn branches_for_flag(&self, flag: usize) -> Option<(&[Self], &[Self])> {
        let Self::If(test, yes, no) = self else {
            return None;
        };
        match &test.kind {
            ExprKind::Local(slot) if *slot == flag => Some((yes, no)),
            ExprKind::Unary(UnaryOp::Not, value) if matches!(value.kind, ExprKind::Local(slot) if slot == flag) => {
                Some((no, yes))
            }
            _ => None,
        }
    }

    pub(crate) fn assign_item(receiver: Expr, key: Expr, value: Expr) -> Self {
        Self::SetItem(ItemOrder::Assignment, receiver, key, value)
    }

    pub(crate) fn store_global(slot: usize, value: Expr) -> Self {
        Self::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::GlobalSet(slot), vec![value]),
        })
    }

    pub(crate) fn raise(exception: Expr) -> Self {
        Self::raise_at(exception, None, None)
    }

    pub(crate) fn raise_at(
        exception: Expr,
        cause: Option<Expr>,
        origin: Option<FixedOrigin>,
    ) -> Self {
        Self::Raise(Some(RaisedException {
            exception,
            cause: cause.map(Box::new),
            origin: origin.map(Box::new),
        }))
    }

    pub(crate) fn operands<'a>(&'a self, mut visit: impl FnMut(&'a Expr)) {
        statement_children!(self, visit, |_| {});
    }

    /// Visits nested suites in source order, excluding suites owned by expressions.
    pub(crate) fn suites<'a>(&'a self, mut visit: impl FnMut(&'a [Statement])) {
        statement_children!(self, |_| {}, visit);
    }
}

pub(crate) enum Node<'a> {
    Statement(&'a Statement),
    Expression(&'a Expr),
}

/// Visits every IR node together with its immediate containing expression, when present.
pub(crate) fn walk_nodes<'a>(
    body: &'a [Statement],
    visit: &mut impl FnMut(Node<'a>, Option<&'a Expr>),
) {
    all_nodes(body, &mut |node, parent| {
        visit(node, parent);
        true
    });
}

/// Visit a suite until its caller rejects an operation.
pub(crate) fn all_nodes<'a>(
    body: &'a [Statement],
    visit: &mut impl FnMut(Node<'a>, Option<&'a Expr>) -> bool,
) -> bool {
    for statement in body {
        if !visit(Node::Statement(statement), None) {
            return false;
        }
        let mut complete = true;
        statement_children!(
            statement,
            |value| { complete = complete && all_operand_nodes(value, None, visit) },
            |suite| { complete = complete && all_nodes(suite, visit) }
        );
        if !complete {
            return false;
        }
    }
    true
}

/// Visit an operand and its scoped statements until the caller declines one.
pub(crate) fn all_operand_nodes<'a>(
    expression: &'a Expr,
    parent: Option<&'a Expr>,
    visit: &mut impl FnMut(Node<'a>, Option<&'a Expr>) -> bool,
) -> bool {
    if !visit(Node::Expression(expression), parent) {
        return false;
    }
    if let ExprKind::Scope { body, value, .. } = &expression.kind {
        all_nodes(body, visit) && all_operand_nodes(value, Some(expression), visit)
    } else {
        let mut complete = true;
        children(expression, |child| {
            complete = complete && all_operand_nodes(child, Some(expression), visit);
        });
        complete
    }
}

/// Visits all statement nodes once, including those nested inside eager expressions.
pub(crate) fn walk_statements<'a>(body: &'a [Statement], visit: &mut impl FnMut(&'a Statement)) {
    walk_nodes(body, &mut |node, _| {
        if let Node::Statement(statement) = node {
            visit(statement);
        }
    });
}

/// Includes loops in eager expression scopes when deciding whether a suite can be cloned.
pub(crate) fn contains_loop(body: &[Statement]) -> bool {
    let loop_free = all_nodes(body, &mut |node, _| {
        !matches!(
            node,
            Node::Statement(Statement::For { .. } | Statement::While(..))
        )
    });
    !loop_free
}

/// Walk one expression with the same parent and nested-scope information as a suite.
pub(crate) fn walk_operand_nodes<'a>(
    value: &'a Expr,
    visit: &mut impl FnMut(Node<'a>, Option<&'a Expr>),
) {
    all_operand_nodes(value, None, &mut |node, parent| {
        visit(node, parent);
        true
    });
}

/// Visits an operand and its nested expressions, including eager scope bodies.
pub(crate) fn walk_operand_expressions<'a>(value: &'a Expr, visit: &mut impl FnMut(&'a Expr)) {
    walk_operand_nodes(value, &mut |node, _| {
        if let Node::Expression(expression) = node {
            visit(expression);
        }
    });
}

/// Visits expression trees, including statements embedded in eager expressions.
/// Analyses must include every checked branch, even when it never executes.
pub(crate) fn walk_expressions<'a>(body: &'a [Statement], visit: &mut impl FnMut(&'a Expr)) {
    walk_nodes(body, &mut |node, _| {
        if let Node::Expression(value) = node {
            visit(value);
        }
    });
}

/// Finds forward string cursors whose only observable operation is a byte or scalar pull.
/// Clearing the cursor ends the borrow. Replacing it with a fresh string cursor
/// starts a new borrow. A move, a read of the cursor itself, or another kind of
/// pull requires the position stored in the runtime iterator.
pub(crate) fn private_string_cursors(function: &Function) -> Vec<usize> {
    let mut pulled = vec![false; function.locals.len()];
    let mut created = vec![false; function.locals.len()];
    let mut exposed = vec![false; function.locals.len()];
    for &parameter in &function.params {
        exposed[parameter] = true;
    }
    walk_nodes(&function.body, &mut |node, _| {
        match &node {
            Node::Statement(Statement::IterNext {
                iterator,
                kind: IterNextKind::CodePoint | IterNextKind::Utf8Byte,
                ..
            }) => pulled[*iterator] = true,
            Node::Statement(Statement::IterNext { iterator, .. }) => exposed[*iterator] = true,
            Node::Expression(Expr {
                kind: ExprKind::Local(slot),
                ..
            }) => exposed[*slot] = true,
            // Scope cleanup clears owners without publishing a replacement cursor.
            Node::Statement(Statement::Clear(_) | Statement::Scope { .. })
            | Node::Expression(Expr {
                kind: ExprKind::Scope { .. },
                ..
            }) => return,
            _ => {}
        }
        node_writes(node, &mut |slot, value| {
            if value.is_some_and(|v| matches!(v.kind, ExprKind::Builtin(Builtin::StringIter, _))) {
                created[slot] = true;
            } else {
                exposed[slot] = true;
            }
        });
    });
    (0..pulled.len())
        .filter(|&slot| pulled[slot] && created[slot] && !exposed[slot])
        .collect()
}

/// Find private cursors restarted from a string local that is rooted throughout the
/// containing loop. Every creation and pull must lie inside that same loop.
pub(crate) fn invariant_string_cursors(function: &Function, private: &[usize]) -> BTreeSet<usize> {
    let mut result = BTreeSet::new();
    if private.is_empty() {
        return result;
    }
    let mut creates = vec![0_usize; function.locals.len()];
    let mut pulls = vec![0_usize; function.locals.len()];
    walk_statements(&function.body, &mut |statement| match statement {
        Statement::Assign(
            slot,
            Expr {
                kind: ExprKind::Builtin(Builtin::StringIter, _),
                ..
            },
        ) => creates[*slot] += 1,
        Statement::IterNext { iterator, .. } => pulls[*iterator] += 1,
        _ => {}
    });
    let candidates: Vec<_> = private
        .iter()
        .copied()
        .filter(|&slot| creates[slot] == 1)
        .collect();
    if candidates.is_empty() {
        return result;
    }
    fn loops(body: &[Statement], visit: &mut impl FnMut(&Statement, &[Statement])) {
        for statement in body {
            match statement {
                Statement::While(_, body, orelse) | Statement::For { body, orelse, .. } => {
                    visit(statement, body);
                    loops(orelse, visit);
                }
                _ => statement.suites(|suite| loops(suite, visit)),
            }
        }
    }
    // Lowering sometimes saves the source before initializing scalar loop counters.
    fn stable_source(before: &[Statement], source: usize, stable: &[bool]) -> bool {
        if stable[source] {
            return true;
        }
        for statement in before.iter().rev() {
            match statement {
                Statement::Assign(
                    target,
                    Expr {
                        kind: ExprKind::Local(origin),
                        ..
                    },
                ) if *target == source => return stable[*origin],
                Statement::Assign(
                    target,
                    Expr {
                        kind: ExprKind::Int(_) | ExprKind::Bool(_),
                        ..
                    },
                ) if *target != source => {}
                _ => break,
            }
        }
        false
    }
    fn mark(suite: &[Statement], stable: &[bool], eligible: &[bool], result: &mut BTreeSet<usize>) {
        for (index, statement) in suite.iter().enumerate() {
            if let Statement::Assign(
                slot,
                Expr {
                    kind: ExprKind::Builtin(Builtin::StringIter, args),
                    ..
                },
            ) = statement
                && eligible[*slot]
                && let ExprKind::Local(source) = args[0].kind
                && stable_source(&suite[..index], source, stable)
            {
                result.insert(*slot);
            }
            statement.suites(|nested| mark(nested, stable, eligible, result));
        }
    }
    loops(&function.body, &mut |statement, body| {
        // Only outermost loops reach here. The first creation still reads
        // its source normally, so a possibly unbound local cannot be hoisted.
        let mut stable: Vec<_> = function.locals.iter().map(|&ty| ty == Type::Str).collect();
        walk_writes(std::slice::from_ref(statement), |slot, _| {
            stable[slot] = false
        });
        if !stable.iter().any(|&rooted| rooted) {
            return;
        }
        let mut inside = vec![0_usize; function.locals.len()];
        walk_statements(body, &mut |statement| {
            if let Statement::IterNext { iterator, .. } = statement {
                inside[*iterator] += 1;
            }
        });
        let mut eligible = vec![false; function.locals.len()];
        for &slot in &candidates {
            eligible[slot] = inside[slot] == pulls[slot];
        }
        mark(body, &stable, &eligible, &mut result);
    });
    result
}

/// A local keeps a fact only if every value copied into it also has that fact.
/// Copy edges can point backward through a loop or through a moved temporary.
pub(crate) fn propagate_copy_facts(proven: &mut [bool], copies: &[(usize, usize)]) {
    loop {
        let mut changed = false;
        for &(source, target) in copies {
            if !proven[source] && proven[target] {
                proven[target] = false;
                changed = true;
            }
        }
        if !changed {
            return;
        }
    }
}

/// Visits every local write in a suite. Only ordinary assignments carry a right-hand side.
pub(crate) fn walk_writes(body: &[Statement], mut visit: impl FnMut(usize, Option<&Expr>)) {
    walk_nodes(body, &mut |node, _| node_writes(node, &mut visit));
}

/// Visits writes during operand evaluation, including assignments in eager scopes.
pub(crate) fn walk_expression_writes(value: &Expr, mut visit: impl FnMut(usize, Option<&Expr>)) {
    walk_operand_nodes(value, &mut |node, _| node_writes(node, &mut visit));
}

/// Whether evaluating an operand leaves the previously loaded local in place.
pub(crate) fn expression_preserves_local(expression: &Expr, slot: usize) -> bool {
    let mut preserved = true;
    walk_expression_writes(expression, |written, _| preserved &= written != slot);
    preserved
}

fn node_writes(node: Node<'_>, visit: &mut impl FnMut(usize, Option<&Expr>)) {
    let statement = match node {
        Node::Expression(value) => {
            match &value.kind {
                ExprKind::Scope { clear, .. } => {
                    for &slot in clear {
                        visit(slot, None);
                    }
                }
                ExprKind::Bind(slot, _) => visit(*slot, None),
                ExprKind::BooleanValue(_, left, _, Some(predicate)) => {
                    visit(predicate.receiver, Some(left));
                    visit(predicate.receiver, None);
                }
                _ => {}
            }
            return;
        }
        Node::Statement(statement) => statement,
    };
    match statement {
        Statement::Assign(slot, value) => visit(*slot, Some(value)),
        Statement::UnpackSplitInts { length, items, .. } => {
            visit(*length, None);
            for &slot in items {
                visit(slot, None);
            }
        }
        Statement::Clear(slot) => visit(*slot, None),
        Statement::Move(target, source) => {
            visit(*target, None);
            visit(*source, None);
        }
        Statement::Scope { clear, .. } => {
            for &slot in clear {
                visit(slot, None);
            }
        }
        Statement::For {
            target,
            cursor,
            stop,
            step,
            ..
        } => {
            for &slot in [target, cursor, stop, step] {
                visit(slot, None);
            }
        }
        Statement::Try { handlers, .. } => {
            for handler in handlers {
                if let Some(slot) = handler.name {
                    visit(slot, None);
                }
            }
        }
        Statement::IterNext {
            key, value, ready, ..
        } => {
            for slot in [Some(*key), *value, Some(*ready)].into_iter().flatten() {
                visit(slot, None);
            }
        }
        _ => {}
    }
}

// The same field patterns yield shared or mutable operands depending on the borrow.
macro_rules! expression_children {
    ($kind:expr, $visit:ident) => {
        match $kind {
            ExprKind::Exception { message, .. } => {
                if let Some(message) = message {
                    $visit(message);
                }
            }
            ExprKind::Dict(entries) => {
                for DictEntry { key, value } in entries {
                    if let Some(key) = key {
                        $visit(key);
                    }
                    $visit(value);
                }
            }
            ExprKind::Builtin(_, values)
            | ExprKind::List(values)
            | ExprKind::Set { values, .. }
            | ExprKind::Tuple(values)
            | ExprKind::Compare(values, _)
            | ExprKind::Boolean(_, values)
            | ExprKind::Call(_, CallArgs { values, .. })
            | ExprKind::Construct {
                args: CallArgs { values, .. },
                ..
            } => {
                for value in values {
                    $visit(value);
                }
            }
            ExprKind::Callable { receiver, .. } => {
                if let Some(receiver) = receiver {
                    $visit(receiver);
                }
            }
            ExprKind::Invoke {
                callable,
                args: CallArgs { values, .. },
            } => {
                $visit(callable);
                for value in values {
                    $visit(value);
                }
            }
            ExprKind::Scope { .. } => {
                unreachable!("scoped statements require the full inspection or rewrite pass")
            }
            ExprKind::Bind(_, value)
            | ExprKind::Present(value)
            | ExprKind::Absent(value)
            | ExprKind::Unwrap(value)
            | ExprKind::Unary(_, value)
            | ExprKind::Field(value, _) => $visit(value),
            ExprKind::BooleanValue(_, left, right, predicate) => {
                $visit(left);
                if let Some(TruthPredicate { condition, .. }) = predicate {
                    $visit(condition);
                }
                $visit(right);
            }
            ExprKind::Binary(_, left, right, ..) => {
                $visit(left);
                $visit(right);
            }
            ExprKind::Conditional(test, yes, no) => {
                $visit(test);
                $visit(yes);
                $visit(no);
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Bytes(_)
            | ExprKind::None
            | ExprKind::Local(_) => {}
        }
    };
}

/// Visits one expression's operands. Scoped statements are handled by the caller.
pub(crate) fn children<'a>(expression: &'a Expr, mut visit: impl FnMut(&'a Expr)) {
    expression_children!(&expression.kind, visit);
}

/// Visits one expression's operands for rewriting.
pub(crate) fn children_mut(expression: &mut Expr, mut visit: impl FnMut(&mut Expr)) {
    expression_children!(&mut expression.kind, visit);
}

/// Visits the immediate expressions and suites of one statement.
pub(crate) enum ChildMut<'a> {
    Expression(&'a mut Expr),
    Suite(&'a mut Vec<Statement>),
}

pub(crate) fn statement_children_mut(
    statement: &mut Statement,
    mut visit: impl FnMut(ChildMut<'_>),
) {
    statement_children!(
        statement,
        |value| visit(ChildMut::Expression(value)),
        |body| visit(ChildMut::Suite(body))
    );
}

/// Visits original statements child-first, including those in expression scopes.
/// A replacement installed by the visitor is not revisited.
pub(crate) fn rewrite_statements(body: &mut [Statement], visit: &mut impl FnMut(&mut Statement)) {
    walk_mut(body, &mut |_| {}, visit);
}

/// Rewrites every checked expression, including expressions inside eager scopes.
pub(crate) fn walk_expressions_mut(body: &mut [Statement], visit: &mut impl FnMut(&mut Expr)) {
    walk_mut(body, visit, &mut |_| {});
}

fn walk_mut(
    body: &mut [Statement],
    enter_expr: &mut impl FnMut(&mut Expr),
    leave_stmt: &mut impl FnMut(&mut Statement),
) {
    fn expression(
        value: &mut Expr,
        enter_expr: &mut impl FnMut(&mut Expr),
        leave_stmt: &mut impl FnMut(&mut Statement),
    ) {
        enter_expr(value);
        if let ExprKind::Scope { body, value, .. } = &mut value.kind {
            walk_mut(body, enter_expr, leave_stmt);
            expression(value, enter_expr, leave_stmt);
        } else {
            children_mut(value, |child| expression(child, enter_expr, leave_stmt));
        }
    }
    for statement in body {
        statement_children_mut(statement, |child| match child {
            ChildMut::Expression(value) => expression(value, enter_expr, leave_stmt),
            ChildMut::Suite(body) => walk_mut(body, enter_expr, leave_stmt),
        });
        leave_stmt(statement);
    }
}
