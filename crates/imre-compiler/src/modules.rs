//! Loads a closed graph of first-party modules and orders their initialization.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use imre_ast::providers::BUILTIN_FUNCTIONS;
use ruff_db::parsed::ParsedModuleRef;
use ruff_python_ast::{self as ast, name::Name};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::analysis::{CheckedDiagnostic, NameLookup, Session, is_builtin_name};
use crate::frontend::phase::{Report, Source};
use crate::ir::{
    Builtin, CopyOperation, CsvRows, FnmatchOperation, PosixPathOperation, SysEncoding,
    UnicodeProperty, WrapperAttributes,
};
use crate::watch::FileSystem;

/// Compare a selected source spelling with the checked graph's physical file.
/// Windows temp paths can use an 8.3 name while canonical paths use a verbatim long name.
pub(crate) fn same_source_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    if left != right {
        return std::fs::canonicalize(left)
            .ok()
            .zip(std::fs::canonicalize(right).ok())
            .is_some_and(|(left, right)| left == right);
    }
    left == right
}

mod command;
mod declarations;
pub(crate) mod doctest;
mod empty_keywords;
mod keyword_bounds;
pub(crate) use keyword_bounds::KeywordEntry;
mod entry_profile;
pub(crate) mod static_exports;

mod guarded_imports;
mod local_imports;
mod namedtuple_fields;
mod ordered_imports;
mod path_probe;
mod platform;
pub(crate) use ordered_imports::SourceReads;
mod os;
pub(crate) use os::credential_arity;
mod identity_decorators;
mod reachability;
mod source_decorators;
pub(crate) use reachability::{
    exception_base, http_command_key, inert_defaults, inert_literal, plain_class_namespace,
};
mod type_aliases;
pub(crate) use type_aliases::FunctionBound;
pub(crate) use type_aliases::version_prefix;

pub(crate) type ModuleId = usize;
pub(crate) type MethodId = (ModuleId, TextSize);

/// Return the package used to resolve imports originating in this module.
pub(crate) fn import_package(module: &str, is_package: bool) -> &str {
    if is_package {
        module
    } else {
        module.rsplit_once('.').map_or("", |(parent, _)| parent)
    }
}

/// Resolve an import against its containing package, counting the leading dots in `level`.
pub(crate) fn resolve_import(package: &str, level: u32, name: &str) -> Option<String> {
    if level == 0 {
        return Some(name.to_owned());
    }
    if package.is_empty() {
        return None;
    }
    let mut base = package;
    for _ in 1..level {
        base = base.rsplit_once('.')?.0;
    }
    Some(if name.is_empty() {
        base.to_owned()
    } else {
        format!("{base}.{name}")
    })
}

/// Mode constants and operations from the target's POSIX stat provider.
fn stat_mode_source() -> Option<&'static str> {
    macro_rules! modes {
        ($platform:literal) => {
            concat!(
                include_str!($platform),
                "\n",
                include_str!("../stdlib/stat/common.py")
            )
        };
    }
    match std::env::consts::OS {
        "linux" => Some(modes!("../stdlib/stat/linux.py")),
        "macos" => Some(modes!("../stdlib/stat/darwin.py")),
        _ => None,
    }
}

macro_rules! bundled_source {
    ($path:tt) => {
        Some((
            $path,
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/stdlib/", $path)),
        ))
    };
}

fn bundled_package(name: &str) -> bool {
    bundled_runtime_source(name).is_some_and(|(file, _)| file.ends_with("/__init__.py"))
}

fn sealed_package_child(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(parent, _)| {
        IntrinsicModule::named(parent).is_some() && bundled_package(parent)
    })
}

/// Python implementations available to the closed native source graph.
pub(crate) fn bundled_runtime_source(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "html" => bundled_source!("html/__init__.py"),
        "http" => bundled_source!("http/__init__.py"),
        // The bundled urlopen implementation uses the fixed-layout client.
        "http.client" => Some((
            "http/client.py",
            include_str!("../stdlib/http/client_typed.py"),
        )),
        // CPython 3.14.5 grammar tables are compiled like other native source modules.
        "keyword" => bundled_source!("keyword.py"),
        "colorsys" => bundled_source!("colorsys.py"),
        "decimal" => bundled_source!("decimal.py"),
        "_imre_decimal_ratio" => bundled_source!("_imre_decimal_ratio.py"),
        "_imre_uuid" => bundled_source!("_imre_uuid.py"),
        "uuid" => bundled_source!("uuid.py"),
        "string" => bundled_source!("string/__init__.py"),
        "email" => bundled_source!("email/__init__.py"),
        "socketserver" => bundled_source!("socketserver.py"),
        "__hello__" => bundled_source!("__hello__.py"),
        "unittest.mock" => bundled_source!("unittest/mock.py"),
        "_imre_socketserver_poll" => Some((
            "_imre_socketserver_poll.py",
            if cfg!(any(target_os = "linux", target_os = "macos")) {
                include_str!("../stdlib/_socketserver_poll.py")
            } else {
                include_str!("../stdlib/_socketserver_no_poll.py")
            },
        )),
        _ => None,
    }
}

// CPython's built-in/frozen lookup precedes first-party files. These internal and
// frozen test modules have no corresponding stubs in the pinned typeshed inventory.
const INTRINSIC_MODULES: &[&str] = &[
    "__main__",
    "__hello__",
    "__hello_alias__",
    "__hello_only__",
    "__phello__",
    "__phello_alias__",
    "_hmac",
    "_suggestions",
    "_sysconfig",
    "_types",
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct DefinitionId {
    pub(crate) module: ModuleId,
    pub(crate) statement: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Binding {
    Module(ModuleId),
    Definition(DefinitionId),
    /// The module initializer establishes this binding when its guard executes.
    ConditionalValue,
    /// A class defined by the runtime arm of a TYPE_CHECKING guard.
    RuntimeClass,
    Value(DefinitionId),
    /// One independently typed value in a multi-name module initializer.
    /// Its identity includes both the defining statement and the member index.
    MemberValue(DefinitionId, usize),
    TypeAlias(ModuleId, usize),
    IntrinsicModule(IntrinsicModule),
    Intrinsic(Intrinsic),
}

#[derive(Clone, Debug)]
pub(crate) enum ModuleSnapshot {
    /// Simultaneous assignment of scalar literals to distinct fixed bindings.
    Tuple(usize),
    /// Several immutable bindings share the result of a single evaluation.
    Shared,
    Intrinsic(Intrinsic),
    Values(Vec<DefinitionId>),
    /// Run the selected schedule, if any, and store one class value.
    /// Aliases read the same constructor.
    ClassChoice([DefinitionId; 2]),
    Absent {
        alias: TextRange,
        values: Vec<AbsentValue>,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum AbsentValue {
    None,
    Zero,
    Error(String),
}

/// Sealed namespaces expose only compiler-known symbols, never module values.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum IntrinsicModule {
    ContextVars,
    ContextVarsNative,
    Importlib,
    ImportlibAbc,
    ImportlibLoaderAbc,
    ImportlibMachinery,
    ImportlibBootstrapExternal,
    ImportlibMetadata,
    ImportlibReaders,
    ImportlibResources,
    ImportlibResourceReaders,
    ImportlibResourcesAbc,
    ImportlibUtil,
    Array,
    Imp,
    Ast,
    Atexit,
    Marshal,
    Gc,
    Pickle,
    PickleNative,
    Struct,
    AnnotationLib,
    AnnotationFormat,
    Declaration(&'static str),
    Argparse,
    Errno,
    Future,
    Builtins,
    Sys,
    SysJit,
    Traceback,
    Typing,
    Dataclasses,
    Difflib,
    DoctestRuntime,
    Select,
    MockRuntime,
    TensorRuntime,
    Logging,
    LoggingConfig,
    LoggingHandlers,
    Datetime,
    DatetimeNative,
    Abc,
    Asyncio,
    Contextlib,
    Inspect,
    Linecache,
    Locale,
    LocaleNative,
    Functools,
    FunctoolsNative,
    Calendar,
    Bisect,
    Heapq,
    Fractions,
    Statistics,
    Fnmatch,
    Gettext,
    GetPass,
    Glob,
    Time,
    Warnings,
    WarningsNative,
    Tracemalloc,
    TracemallocNative,
    Tomli,
    TomliW,
    Shutil,
    Grp,
    Pwd,
    Termios,
    Resource,
    Fcntl,
    Random,
    Secrets,
    Site,
    Sysconfig,
    Signal,
    SignalNative,
    Opcode,
    Unidiff,
    Pathlib,
    Shlex,
    Tempfile,
    Subprocess,
    Selectors,
    Os,
    Posix,
    OsPath,
    GenericPath,
    NtPath,
    PosixPath,
    Urllib,
    UrllibParse,
    UrllibRequest,
    UrllibRobotParser,
    UrllibError,
    Email,
    EmailFeedParser,
    EmailHeaderValueParser,
    EmailParser,
    EmailUtils,
    Collections,
    CollectionsNative,
    CollectionsAbc,
    Copy,
    Itertools,
    Math,
    Numbers,
    Operator,
    OperatorNative,
    Textwrap,
    Io,
    IoNative,
    Gzip,
    Lzma,
    LzmaNative,
    UnicodeData,
    WeakRef,
    Threading,
    Thread,
    /// concurrent.futures: ThreadPoolExecutor runs natively; the rest of the
    /// package has no native implementation.
    ConcurrentFutures,
    Codecs,
    CodecsNative,
    Socket,
    SocketNative,
    Sqlite,
    Hashlib,
    Blake2,
    Sha3,
    Md5,
    Hmac,
    Types,
    Base64,
    Binascii,
    Zipfile,
    Csv,
    StringFormatting,
    Re,
    ReConstants,
    Enum,
    Zlib,
    Json,
    JsonNative,
    JsonEncoder,
    JsonDecoder,
    Imre,
    ImreJson,
    ImreToml,
    Tomllib,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Intrinsic {
    AstClass(imre_ast::python_ast::Kind),
    Context,
    ContextVar,
    ContextToken,
    CopyContext,
    ModuleSpec,
    CachePath {
        reverse: bool,
    },
    NominalClass(&'static str),
    Number,
    GetAnnotations,
    Overload,
    GetOverloads,
    OverloadRegistry,
    OverloadDummy,
    ClearOverloads,
    ForwardRef,
    AnnotationTypeRepr,
    AnnotationFormat(i64),
    Declaration(&'static str),
    BuiltinsLast,
    BuiltinsLen,
    BuiltinsAscii,
    BuiltinsPrint,
    BuiltinsHex,
    OperatorNot,
    OperatorCall,
    BuiltinsOpen,
    SysDisplayHook,
    ArgparseNamespace,
    ArgparseSuppress,
    BooleanOptionalAction,
    RawDescriptionHelpFormatter,
    FutureAnnotations,
    FutureFeature,
    ShallowCopy,
    DeepCopy,
    CopyReplace,
    TypeChecking,
    GetLogger,
    GetLevelName,
    LoggingDisable,
    LoggingShutdown,
    AddLevelName,
    LevelNamesMapping,
    HandlerRename,
    HandlerLock,
    HandlerLookup,
    HandlerNames,
    FileEncodingUsesUtf8,
    PrintActiveException,
    TracebackPrintExc,
    TracebackFormatter(&'static str),
    HandlerLevelType,
    TextOutputType,
    HandlerFallback,
    LevelMap {
        names: bool,
    },
    LogRecord,
    MakeLogRecord,
    LogFormatter,
    ClockConverter(bool),
    StructTime,
    Mktime,
    LogRecordFlag(u8),
    BasicConfig,
    DictConfig,
    FileConfig,
    LogLevel(i64),
    Abc,
    AbcMeta,
    AbstractMethod,
    CreateSubprocessExec,
    RunLoop,
    NewLoop,
    SetLoop,
    EnsureTask,
    CancelledError,
    Gather,
    TaskGroup,
    Semaphore,
    NullContext,
    ContextManager,
    Linecache(crate::ir::LinecacheOperation),
    InspectGetattrStatic,
    InspectIsMethodDescriptor,
    InspectCoroutine {
        mark: bool,
    },
    InspectSentinel,
    WrapperAttributes(WrapperAttributes),
    FunctionCache,
    CacheInfo,
    LruCache,
    SingleDispatch,
    UpdateWrapper,
    Wraps,
    CachedProperty,
    TotalOrdering,
    NewType,
    Partial,
    Placeholder(crate::ir::PlaceholderKind),
    Reduce,
    CmpToKey,
    TomlDumps,
    TomliLoads,
    TomliLoad,
    TomliDump,
    StandardEnum,
    IsDataclass,
    Pipe,
    Devnull,
    CheckOutput,
    ShellOutput {
        status: bool,
    },
    IntConstant(i64),
    WallTime,
    MonotonicTime {
        nanos: bool,
    },
    MathAcos,
    MathAsin,
    MathAtan,
    MathDegrees,
    MathFmod,
    MathRadians,
    MathErfc,
    MathLog10,
    MathPerm,
    TimeSleep,
    WarningFilter {
        simple: bool,
    },
    WarningReset,
    WarningEmit,
    CatchWarnings,
    WarningDisplay {
        show: bool,
    },
    PatchSet,
    PatchedFile,
    Hunk,
    UnidiffParseError,
    Awaitable,
    TypeVar,
    Generic,
    Override,
    Stderr,
    Stdout,
    OriginalStdout,
    SysExecutable,
    SysBaseExecutable,
    SysPrefix,
    SysBasePrefix,
    SysPath,
    SysModules,
    SysFlags,
    SysDontWriteBytecode,
    SysImplementation,
    SysPycachePrefix,
    SysPlatform,
    PlatformText(&'static str),
    PlatformLibcVer,
    PlatformMacVer,
    SysMaxSize,
    SysVersionInfo,
    SysThreadInfo,
    SysBuiltinModuleNames,
    SysStdlibModuleNames,
    SysVersion,
    SysHexversion,
    SysEncoding(SysEncoding),
    SysIntern {
        query: bool,
    },
    SysException,
    SysGetFrameModuleName,
    SysGetRecursionLimit,
    SysSetRecursionLimit,
    SysJitPredicate(&'static str),
    Stdin,
    OsName,
    OsLinesep,
    OsPathsep {
        posix: bool,
    },
    OsSeparator {
        alternate: bool,
        posix: bool,
    },
    ErrnoAttribute,
    ErrnoFrom(usize),
    ModuleType,
    ExtensionSuffixes,
    GetSitePackages,
    GetSysconfigVar,
    GetSysconfigPath,
    GetSysconfigPaths,
    OsPathExists,
    StringConstant(&'static str),
    StartupFilesystemRoots,
    ModuleSuffixes,
    SysExit,
    ShlexSplit,
    ShlexQuote,
    ShlexJoin,
    Ndiff,
    DocCaptureStart,
    DocCaptureTake,
    DocDisplay,
    DocExceptionName,
    MarkMockCallList,
    DocExecute,
    TensorClass,
    Tensor(crate::ir::TensorOp),
    Final,
    Argv,
    OrigArgv,
    Logger,
    LogManager,
    LogRoot,
    LogEmit(Option<u8>),
    TimedFileHandler,
    ClockTime,
    Calendar(crate::ir::CalendarType),
    CalendarUtc,
    TextIO,
    BinaryIO,
    Optional,
    Union,
    Literal,
    Callable,
    Mapping,
    Iterable,
    Iterator,
    UnsupportedOperation,
    GzipOpen,
    UrlsafeB64encode,
    Base64Encode,
    Base64Decode,
    BinasciiDecode,
    BinasciiEncode,
    BinasciiUnhexlify(&'static str),
    BinasciiError,
    BinasciiIncomplete,
    PackageNotFoundError,
    Socket,
    GaiError,
    HError,
    SocketGetFqdn,
    SocketGetHostByName,
    SocketGetAddrInfo,
    SocketCreateConnection,
    ThreadClass,
    ThreadPoolClass,
    ThreadLockClass {
        reentrant: bool,
    },
    ThreadCurrent,
    ThreadGetIdent,
    ThreadActiveCount,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    SocketControlSize {
        padded: bool,
    },
    SocketConstant(&'static str),
    Sha1,
    Sha256,
    NamedHash(&'static str),
    UnicodeProperty(UnicodeProperty),
    UnicodeNormalize {
        check: bool,
    },
    /// Qualified identity used by typed intrinsics and unsupported-call diagnostics.
    Named(&'static str),
    WeakKeyDictionary,
    WeakProxy,
    WeakProxyClass {
        callable: bool,
    },
    CodecLookup,
    CodecGetWriter,
    CodecBom(&'static [u8]),
    CodecNativeBom(&'static [u8], &'static [u8]),
    NativeException(imre_ast::exceptions::Kind),
    HashNew,
    HashFileDigest,
    HmacCompareDigest,
    SimpleNamespace,
    HashAlgorithms {
        guaranteed: bool,
    },
    ZipFile,
    ZipImportIndex,
    ZipInfo,
    BytesIo,
    StringIo,
    BadZipFile,
    BadGzipFile,
    CsvReader(CsvRows),
    CsvWriter,
    FormatterParser,
    FormatterFieldNameSplit,
    CsvError,
    RegexCompile,
    RegexSearch,
    RegexMatchStart,
    RegexFullMatch,
    RegexFindIter,
    RegexEscape,
    RegexPurge,
    RegexSub {
        counted: bool,
    },
    RegexRuns {
        split: bool,
    },
    RegexVerbose,
    RegexIgnoreCase,
    RegexUnicode,
    RegexAscii,
    RegexDotAll,
    RegexMultiline,
    RegexPattern,
    RegexMatch,
    StrEnum,
    IntEnum,
    SimpleEnum,
    EnumAuto,
    DefaultDict,
    ChainMap,
    OrderedDict,
    NamedTuple,
    Counter,
    CountElements,
    Deque,
    Repeat,
    AttrGetter,
    LengthHint,
    Count,
    Islice,
    Combinatorial(crate::ir::Combinatorial),
    Heap(crate::ir::Heap, bool),
    Batched,
    ZipLongest,
    Tee,
    Cycle,
    GroupBy,
    LazyAdapter(Adapter),
    Chain,
    AbstractSet,
    TomllibLoad,
    TomllibLoads,
    TomlDecodeError,
    ZlibError,
    Adler32,
    JsonDecode,
    JsonEncode,
    JsonDumps,
    JsonDump,
    JsonLoads,
    JsonDecoderClass,
    JsonEncoderClass,
    JsonLoad,
    JsonDecodeError,
    StatisticsError,
    BinaryStruct(&'static str),
    StructError,
    PatternError,
    Statistic(imre_ast::statistics::Statistic),
    Any,
    TomlDecode,
    Dataclass,
    Struct,
    AsDict,
    TypedNamedTuple,
    SelfType,
    ClassVar,
    AssertNever,
    Cast,
    Path,
    PurePath(crate::ir::PathFlavor),
    Makedirs,
    DiskUsage,
    Which,
    Copy(CopyOperation),
    RmTree,
    CopyTree,
    Move,
    DestInSrc,
    IgnorePatterns,
    ShutilError,
    RandomChoice {
        secure: bool,
    },
    Random(crate::ir::RandomOperation),
    SameFileError,
    SpecialFileError,
    TemporaryDirectory,
    TemporaryFile,
    Popen,
    PopenActive,
    PopenCleanup,
    PopenSelector,
    SelectorClass(bool),
    SubprocessRun,
    SubprocessCall,
    SubprocessCheckCall,
    SubprocessList2Cmdline,
    SubprocessStdout,
    CompletedProcess,
    SubprocessError,
    CalledProcessError,
    TimeoutExpired,
    AccessMode(u8),
    Environ,
    EnvironBytes,
    BoolConstant(bool),
    GetEnv,
    GetCwd {
        bytes: bool,
    },
    Strerror,
    StatResult,
    Fd(crate::ir::FdOperation),
    Credential(&'static str),
    Readiness(crate::ir::Readiness),
    DescriptorConstant(&'static str),
    FsPath,
    FsDecode,
    FsEncode,
    PosixNormcase,
    PosixPath(PosixPathOperation),
    Fnmatch(FnmatchOperation),
    Quote,
    QuoteFromBytes,
    QuotePlus,
    Unquote,
    UrlEncode,
    UrlSplit,
    UrlUnsplit,
    UrlJoin,
    ParseQuery {
        grouped: bool,
    },
    EmailParseDate,
    EmailFormatDateTime,
    EmailFormatDate,
    SplitResult {
        bytes: bool,
    },
}

impl Intrinsic {
    pub(crate) const ARRAY: Self = Self::NominalClass("array.array");
    pub(crate) const DATACLASS_FIELD: Self = Self::Named("dataclasses.field");
    pub(crate) const ARGUMENT_PARSER: Self = Self::Named("argparse.ArgumentParser");
    pub(crate) const REGEX_DEBUG: Self = Self::Named("re.DEBUG");

    pub(crate) fn unary_float_math(self) -> Option<(&'static str, Builtin)> {
        match self {
            Self::MathAcos => Some(("math.acos", Builtin::FloatUnary("imre_float_acos"))),
            Self::MathAsin => Some(("math.asin", Builtin::FloatUnary("imre_float_asin"))),
            Self::MathAtan => Some(("math.atan", Builtin::FloatUnary("atan"))),
            Self::MathDegrees => Some(("math.degrees", Builtin::FloatDegrees)),
            Self::MathRadians => Some(("math.radians", Builtin::FloatRadians)),
            Self::MathErfc => Some(("math.erfc", Builtin::FloatUnary("erfc"))),
            Self::MathLog10 => Some(("math.log10", Builtin::FloatUnary("imre_float_log10"))),
            _ => None,
        }
    }

    pub(crate) fn scoped_class_base(self) -> Option<&'static str> {
        match self {
            Self::Named(
                name @ ("enum.Flag"
                | "unittest.IsolatedAsyncioTestCase"
                | "importlib.abc.SourceLoader"),
            ) => Some(name),
            _ => None,
        }
    }

    pub(crate) const SYS_IMPORT_REGISTRY: Self = Self::Named("sys import registry");
    pub(crate) const SOCKET_MSG_PEEK: Self = Self::Named("socket.MSG_PEEK");
    pub(crate) const PICKLER: Self = Self::Named("pickle.Pickler");
    pub(crate) const IO_BASE: Self = Self::Named("io.IOBase");
    pub(crate) const RAW_IO_BASE: Self = Self::Named("io.RawIOBase");
    pub(crate) const BUFFERED_IO_BASE: Self = Self::Named("io.BufferedIOBase");
    pub(crate) const TEXT_IO_BASE: Self = Self::Named("io.TextIOBase");
    pub(crate) const TYPING_IO: Self = Self::Named("typing.IO");
    pub(crate) const TYPING_PROTOCOL: Self = Self::Named("typing.Protocol");
    pub(crate) const TYPING_MAPPING: Self = Self::Named("typing.Mapping");
    pub(crate) const TYPING_SEQUENCE: Self = Self::Named("typing.Sequence");

    pub(crate) fn is_subclassable_calendar(self) -> bool {
        use crate::ir::CalendarType::{Date, DateTime, Delta};
        matches!(
            self,
            Self::Calendar(Date | DateTime | Delta) | Self::ClockTime
        )
    }

    /// Resolve the actual public export, including when the caller imported it under an alias.
    pub(crate) fn exported_by(self, module: &str, name: &str) -> bool {
        IntrinsicModule::named(module).and_then(|m| m.symbol(name))
            == Some(Binding::Intrinsic(self))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Adapter {
    Pairwise,
    Compress,
    FilterFalse,
    DropWhile,
    TakeWhile,
    StarMap,
}

impl SourceGraph {
    /// Keep the actual default expression. Lowering evaluates it exactly
    /// once while reachability may only fold a literal, side-effect-free test.
    pub(crate) fn sys_missing_default<'a>(
        &self,
        call: ast::ExprCall<'a>,
        resolve: impl FnOnce(ast::Expr<'a>) -> Option<Binding>,
    ) -> Option<ast::Expr<'a>> {
        let [owner, attr, default] = call.arguments().args().as_array()?;
        if !call.arguments().keywords().is_empty()
            || default.is_starred_expr()
            || resolve(owner) != Some(Binding::IntrinsicModule(IntrinsicModule::Sys))
        {
            return None;
        }
        (!self.sys_presence(attr)?).then_some(default)
    }

    pub(crate) fn sys_attribute_present(
        &self,
        call: ast::ExprCall<'_>,
        resolve: impl FnOnce(ast::Expr<'_>) -> Option<Binding>,
    ) -> Option<bool> {
        let [owner, attr] = call.arguments().args().as_array()?;
        if !call.arguments().keywords().is_empty()
            || resolve(owner) != Some(Binding::IntrinsicModule(IntrinsicModule::Sys))
        {
            return None;
        }
        self.sys_presence(attr)
    }

    /// Missing intrinsics are not evidence of absence. Only fold tests
    /// whose answers are fixed by the language implementation or target.
    fn sys_presence(&self, attr: ast::Expr<'_>) -> Option<bool> {
        let ast::ExprKind::StringLiteral(attr) = attr.classify() else {
            return None;
        };
        let name = attr.value().to_str();
        match name {
            "getandroidapilevel" => Some(self.target_platform? == "android"),
            "getwindowsversion" | "winver" | "dllhandle" => Some(self.target_platform? == "win32"),
            "_emscripten_info" => Some(self.target_platform? == "emscripten"),
            "frozen" | "pypy_version_info" | "pypy_translation_info" => Some(false),
            _ => matches!(
                IntrinsicModule::Sys.symbol(name),
                Some(Binding::Intrinsic(
                    Intrinsic::SysIntern { .. }
                        | Intrinsic::SysEncoding(_)
                        | Intrinsic::SysImplementation
                        | Intrinsic::SysException
                        | Intrinsic::SysExit
                        | Intrinsic::SysPlatform
                        | Intrinsic::SysFlags
                        | Intrinsic::SysVersion
                        | Intrinsic::SysVersionInfo
                        | Intrinsic::SysMaxSize
                        | Intrinsic::SysHexversion
                        | Intrinsic::SysBuiltinModuleNames
                        | Intrinsic::SysStdlibModuleNames
                ))
            )
            .then_some(true),
        }
    }
}

impl IntrinsicModule {
    fn named(name: &str) -> Option<Self> {
        match name {
            "array" => Some(Self::Array),
            "_imp" => Some(Self::Imp),
            "ast" => Some(Self::Ast),
            "atexit" => Some(Self::Atexit),
            "marshal" => Some(Self::Marshal),
            "gc" => Some(Self::Gc),
            "pickle" => Some(Self::Pickle),
            "_pickle" => Some(Self::PickleNative),
            "struct" => Some(Self::Struct),
            "annotationlib" => Some(Self::AnnotationLib),
            "__future__" => Some(Self::Future),
            "logging" => Some(Self::Logging),
            "logging.config" => Some(Self::LoggingConfig),
            "logging.handlers" => Some(Self::LoggingHandlers),
            "datetime" => Some(Self::Datetime),
            "_datetime" => Some(Self::DatetimeNative),
            "abc" => Some(Self::Abc),
            "asyncio" => Some(Self::Asyncio),
            "contextvars" => Some(Self::ContextVars),
            "_contextvars" => Some(Self::ContextVarsNative),
            "inspect" => Some(Self::Inspect),
            "linecache" => Some(Self::Linecache),
            "locale" => Some(Self::Locale),
            "_locale" => Some(Self::LocaleNative),
            "contextlib" => Some(Self::Contextlib),
            "functools" => Some(Self::Functools),
            "_functools" => Some(Self::FunctoolsNative),
            "calendar" => Some(Self::Calendar),
            "bisect" => Some(Self::Bisect),
            "heapq" => Some(Self::Heapq),
            "fractions" => Some(Self::Fractions),
            "statistics" => Some(Self::Statistics),
            "fnmatch" => Some(Self::Fnmatch),
            "gettext" => Some(Self::Gettext),
            "getpass" if cfg!(any(target_os = "linux", target_os = "macos")) => Some(Self::GetPass),
            "glob" => Some(Self::Glob),
            "time" => Some(Self::Time),
            "warnings" => Some(Self::Warnings),
            "_warnings" => Some(Self::WarningsNative),
            "tracemalloc" => Some(Self::Tracemalloc),
            "_tracemalloc" => Some(Self::TracemallocNative),
            "tomli" => Some(Self::Tomli),
            "tomli_w" => Some(Self::TomliW),
            "shutil" => Some(Self::Shutil),
            "fcntl" if cfg!(target_os = "linux") => Some(Self::Fcntl),
            "grp" if cfg!(any(target_os = "linux", target_os = "macos")) => Some(Self::Grp),
            "pwd" if cfg!(any(target_os = "linux", target_os = "macos")) => Some(Self::Pwd),
            "termios" if cfg!(any(target_os = "linux", target_os = "macos")) => Some(Self::Termios),
            "resource" if cfg!(target_os = "linux") => Some(Self::Resource),
            "random" => Some(Self::Random),
            "secrets" => Some(Self::Secrets),
            "site" => Some(Self::Site),
            "sysconfig" => Some(Self::Sysconfig),
            "signal" => Some(Self::Signal),
            "_signal" if cfg!(unix) => Some(Self::SignalNative),
            "_opcode" => Some(Self::Opcode),
            "unidiff" => Some(Self::Unidiff),
            "argparse" => Some(Self::Argparse),
            "builtins" => Some(Self::Builtins),
            "sys" => Some(Self::Sys),
            "traceback" => Some(Self::Traceback),
            "typing" => Some(Self::Typing),
            "dataclasses" => Some(Self::Dataclasses),
            "difflib" => Some(Self::Difflib),
            "select" if cfg!(any(target_os = "linux", target_os = "macos")) => Some(Self::Select),
            "_imre_doctest" => Some(Self::DoctestRuntime),
            "_imre_mock" => Some(Self::MockRuntime),
            "_imre_tensor" => Some(Self::TensorRuntime),
            "pathlib" => Some(Self::Pathlib),
            "shlex" => Some(Self::Shlex),
            "tempfile" => Some(Self::Tempfile),
            "subprocess" => Some(Self::Subprocess),
            "selectors" => Some(Self::Selectors),
            "os" => Some(Self::Os),
            "posix" if cfg!(unix) => Some(Self::Posix),
            "os.path" => Some(Self::OsPath),
            "genericpath" => Some(Self::GenericPath),
            "ntpath" => Some(Self::NtPath),
            "posixpath" => Some(Self::PosixPath),
            "email" => Some(Self::Email),
            "email._header_value_parser" => Some(Self::EmailHeaderValueParser),
            "email.feedparser" => Some(Self::EmailFeedParser),
            "email.parser" => Some(Self::EmailParser),
            "email.utils" => Some(Self::EmailUtils),
            "urllib" => Some(Self::Urllib),
            "urllib.parse" => Some(Self::UrllibParse),
            "urllib.request" => Some(Self::UrllibRequest),
            "urllib.robotparser" => Some(Self::UrllibRobotParser),
            "urllib.error" => Some(Self::UrllibError),
            "importlib" => Some(Self::Importlib),
            "importlib.abc" => Some(Self::ImportlibAbc),
            "importlib._abc" => Some(Self::ImportlibLoaderAbc),
            "importlib.machinery" => Some(Self::ImportlibMachinery),
            "_frozen_importlib_external" | "importlib._bootstrap_external" => {
                Some(Self::ImportlibBootstrapExternal)
            }
            "importlib.metadata" => Some(Self::ImportlibMetadata),
            "importlib.readers" => Some(Self::ImportlibReaders),
            "importlib.resources" => Some(Self::ImportlibResources),
            "importlib.resources.readers" => Some(Self::ImportlibResourceReaders),
            "importlib.resources.abc" => Some(Self::ImportlibResourcesAbc),
            "importlib.util" => Some(Self::ImportlibUtil),
            "collections" => Some(Self::Collections),
            "_collections" => Some(Self::CollectionsNative),
            "collections.abc" => Some(Self::CollectionsAbc),
            "copy" => Some(Self::Copy),
            "itertools" => Some(Self::Itertools),
            "math" => Some(Self::Math),
            "numbers" => Some(Self::Numbers),
            "operator" => Some(Self::Operator),
            "_operator" => Some(Self::OperatorNative),
            "textwrap" => Some(Self::Textwrap),
            "io" => Some(Self::Io),
            "_io" => Some(Self::IoNative),
            "gzip" => Some(Self::Gzip),
            "lzma" => Some(Self::Lzma),
            "_lzma" => Some(Self::LzmaNative),
            "types" => Some(Self::Types),
            "unicodedata" => Some(Self::UnicodeData),
            "weakref" => Some(Self::WeakRef),
            "concurrent.futures" => Some(Self::ConcurrentFutures),
            "threading" => Some(Self::Threading),
            "_thread" => Some(Self::Thread),
            "codecs" => Some(Self::Codecs),
            "_codecs" => Some(Self::CodecsNative),
            "socket" => Some(Self::Socket),
            "_socket" => Some(Self::SocketNative),
            "sqlite3" => Some(Self::Sqlite),
            "hashlib" => Some(Self::Hashlib),
            "_blake2" => Some(Self::Blake2),
            "_sha3" => Some(Self::Sha3),
            "_md5" => Some(Self::Md5),
            "hmac" => Some(Self::Hmac),
            "base64" => Some(Self::Base64),
            "binascii" => Some(Self::Binascii),
            "zipfile" => Some(Self::Zipfile),
            "csv" => Some(Self::Csv),
            "_string" => Some(Self::StringFormatting),
            "re" => Some(Self::Re),
            "re._constants" => Some(Self::ReConstants),
            "enum" => Some(Self::Enum),
            "zlib" => Some(Self::Zlib),
            "json" => Some(Self::Json),
            "_json" => Some(Self::JsonNative),
            "json.encoder" => Some(Self::JsonEncoder),
            "json.decoder" => Some(Self::JsonDecoder),
            "imre" => Some(Self::Imre),
            "imre.json" => Some(Self::ImreJson),
            "imre.toml" => Some(Self::ImreToml),
            "errno" => Some(Self::Errno),
            "tomllib" => Some(Self::Tomllib),
            _ => declarations::module(name).map(Self::Declaration),
        }
    }

    pub(crate) fn symbol(self, name: &str) -> Option<Binding> {
        if self == Self::Ast
            && let Some(kind) = imre_ast::python_ast::Kind::named(name)
        {
            return Some(Binding::Intrinsic(Intrinsic::AstClass(kind)));
        }
        if self == Self::Statistics {
            let symbol = match name {
                "StatisticsError" => Intrinsic::StatisticsError,
                _ => Intrinsic::Statistic(imre_ast::statistics::Statistic::named(name)?),
            };
            return Some(Binding::Intrinsic(symbol));
        }
        if self == Self::Fractions {
            return (name != "Fraction").then_some(Binding::ConditionalValue);
        }
        if self == Self::Heapq {
            use crate::ir::Heap;
            let op = match name {
                "heapify" | "heapify_max" => Heap::Heapify,
                "heappush" | "heappush_max" => Heap::Push,
                "heappop" | "heappop_max" => Heap::Pop,
                "heappushpop" | "heappushpop_max" => Heap::PushPop,
                "heapreplace" | "heapreplace_max" => Heap::Replace,
                "nlargest" | "nsmallest" => Heap::Select,
                "merge" => Heap::Merge,
                _ => return None,
            };
            let reverse = name == "nlargest" || name.ends_with("_max");
            return Some(Binding::Intrinsic(Intrinsic::Heap(op, reverse)));
        }
        if self == Self::Bisect {
            return Some(match name {
                "bisect_left" => Binding::Intrinsic(Intrinsic::Named("bisect.bisect_left")),
                "bisect_right" | "bisect" => {
                    Binding::Intrinsic(Intrinsic::Named("bisect.bisect_right"))
                }
                _ => Binding::ConditionalValue,
            });
        }
        if self == Self::Calendar {
            return Some(match name {
                "Calendar" | "TextCalendar" => return None,
                "monthcalendar" => Binding::Intrinsic(Intrinsic::Named("calendar.monthcalendar")),
                "firstweekday" => Binding::Intrinsic(Intrinsic::Named("calendar.firstweekday")),
                "setfirstweekday" => {
                    Binding::Intrinsic(Intrinsic::Named("calendar.setfirstweekday"))
                }
                _ => Binding::ConditionalValue,
            });
        }
        // The bundled ntpath binds platform-dependent names during module initialization.
        if self == Self::NtPath {
            return Some(Binding::ConditionalValue);
        }
        if self == Self::Socket
            && let Some(&(_, value)) = imre_ast::providers::SOCKET_LOOPBACK_HOSTS
                .iter()
                .find(|&&(attr, _)| attr == name)
        {
            return Some(Binding::Intrinsic(Intrinsic::StringConstant(value)));
        }
        if matches!(self, Self::Lzma | Self::LzmaNative)
            && let Some(&(_, value)) = imre_ast::lzma::INTEGER_CONSTANTS
                .iter()
                .find(|&&(attr, _)| attr == name)
        {
            return Some(Binding::Intrinsic(Intrinsic::IntConstant(value)));
        }
        #[cfg(target_os = "linux")]
        if self == Self::Select && imre_ast::epoll::FLAGS.iter().any(|&(flag, _)| name == flag) {
            // Resolve the target ABI flag in the same runtime as the epoll descriptor.
            return Some(Binding::Intrinsic(Intrinsic::Named(
                "select epoll constant",
            )));
        }
        if self == Self::Zlib
            && let Some(value) = imre_ast::zlib::integer_constant(name)
        {
            return Some(Binding::Intrinsic(Intrinsic::IntConstant(value)));
        }
        if self == Self::DatetimeNative {
            return Self::Datetime.symbol(name);
        }
        if self == Self::Inspect
            && let Some(&(_, flag)) = imre_ast::code_flags::INSPECT_FLAGS
                .iter()
                .find(|&&(attr, _)| attr == name)
        {
            return Some(Binding::Intrinsic(Intrinsic::IntConstant(i64::from(flag))));
        }
        if self == Self::AnnotationLib && name == "Format" {
            return Some(Binding::IntrinsicModule(Self::AnnotationFormat));
        }
        if self == Self::Logging && name == "handlers" {
            return Some(Binding::IntrinsicModule(Self::LoggingHandlers));
        }
        if self == Self::Logging && name == "config" {
            return Some(Binding::IntrinsicModule(Self::LoggingConfig));
        }
        if self == Self::Re && name == "_constants" {
            return Some(Binding::IntrinsicModule(Self::ReConstants));
        }
        if self == Self::Sys && name == "_jit" {
            return Some(Binding::IntrinsicModule(Self::SysJit));
        }
        if matches!(self, Self::Os | Self::OsPath | Self::PosixPath) && name == "pathsep" {
            return Some(Binding::Intrinsic(Intrinsic::OsPathsep {
                posix: self == Self::PosixPath,
            }));
        }
        if matches!(self, Self::Os | Self::OsPath | Self::PosixPath)
            && matches!(name, "sep" | "altsep")
        {
            return Some(Binding::Intrinsic(Intrinsic::OsSeparator {
                alternate: name == "altsep",
                posix: self == Self::PosixPath,
            }));
        }
        if self == Self::OsPath {
            return Self::PosixPath.symbol(name);
        }
        if self == Self::Os {
            if name == "path" {
                return Some(Binding::IntrinsicModule(Self::OsPath));
            }
            if let Some(symbol) = os::symbol(name) {
                return Some(Binding::Intrinsic(symbol));
            }
        }
        if self == Self::Json && matches!(name, "encoder" | "decoder") {
            return Some(Binding::IntrinsicModule(if name == "encoder" {
                Self::JsonEncoder
            } else {
                Self::JsonDecoder
            }));
        }
        if self == Self::Email {
            let child = match name {
                "_header_value_parser" => Some(Self::EmailHeaderValueParser),
                "feedparser" => Some(Self::EmailFeedParser),
                "parser" => Some(Self::EmailParser),
                "utils" => Some(Self::EmailUtils),
                _ => None,
            };
            if let Some(child) = child {
                return Some(Binding::IntrinsicModule(child));
            }
        }
        if self == Self::Urllib {
            let child = match name {
                "parse" => Self::UrllibParse,
                "request" => Self::UrllibRequest,
                "robotparser" => Self::UrllibRobotParser,
                "error" => Self::UrllibError,
                _ => return None,
            };
            return Some(Binding::IntrinsicModule(child));
        }
        if self == Self::ImportlibAbc && name == "machinery" {
            return Some(Binding::IntrinsicModule(Self::ImportlibMachinery));
        }
        if self == Self::ImportlibResources && name == "abc" {
            return Some(Binding::IntrinsicModule(Self::ImportlibResourcesAbc));
        }
        if self == Self::ImportlibResources && name == "readers" {
            return Some(Binding::IntrinsicModule(Self::ImportlibResourceReaders));
        }
        if self == Self::Collections && name == "abc" {
            return Some(Binding::IntrinsicModule(Self::CollectionsAbc));
        }
        if self == Self::Imre && name == "json" {
            return Some(Binding::IntrinsicModule(Self::ImreJson));
        }
        if self == Self::Imre && name == "toml" {
            return Some(Binding::IntrinsicModule(Self::ImreToml));
        }
        let symbol = match (self, name) {
            (Self::Sqlite, "Connection") => Intrinsic::Named("sqlite3.Connection"),
            (Self::Sqlite, "connect") => Intrinsic::Named("sqlite3.connect"),
            (Self::Sqlite, error) => {
                use imre_ast::exceptions::Kind;
                Intrinsic::NativeException(match error {
                    "Error" => Kind::SqliteError,
                    "DatabaseError" => Kind::SqliteDatabaseError,
                    "ProgrammingError" => Kind::SqliteProgrammingError,
                    "OperationalError" => Kind::SqliteOperationalError,
                    "IntegrityError" => Kind::SqliteIntegrityError,
                    "DataError" => Kind::SqliteDataError,
                    _ => return None,
                })
            }
            (Self::Array, "array") => Intrinsic::ARRAY,
            (Self::Numbers, "Number") => Intrinsic::Number,
            (Self::Numbers, "Rational") => Intrinsic::Named("numbers.Rational"),
            (Self::Ast, "parse") => Intrinsic::Named("ast.parse"),
            (Self::Ast, "unparse") => Intrinsic::Named("ast.unparse"),
            (Self::Ast, "NodeVisitor") => Intrinsic::Named("ast.NodeVisitor"),
            (Self::Ast, "NodeTransformer") => Intrinsic::Named("ast.NodeTransformer"),
            (Self::Ast, "literal_eval") => Intrinsic::Named("ast.literal_eval"),
            (Self::Marshal, "dumps") => Intrinsic::Named("marshal.dumps"),
            (Self::Marshal, "loads") => Intrinsic::Named("marshal.loads"),
            (Self::Marshal, "version") => {
                Intrinsic::IntConstant(i64::from(imre_ast::MARSHAL_VERSION))
            }
            (Self::Codecs | Self::CodecsNative, "register") => Intrinsic::Named("_codecs.register"),
            (Self::Codecs | Self::CodecsNative, "unregister") => {
                Intrinsic::Named("_codecs.unregister")
            }
            (Self::Pickle, "Pickler") => Intrinsic::PICKLER,
            (Self::PickleNative, "dumps") => Intrinsic::Named("_pickle.dumps"),
            (Self::Pickle | Self::PickleNative, "PickleError") => {
                Intrinsic::NativeException(imre_ast::exceptions::Kind::PickleError)
            }
            (Self::Pickle | Self::PickleNative, "PicklingError") => {
                Intrinsic::NativeException(imre_ast::exceptions::Kind::PicklingError)
            }
            (Self::Pickle | Self::PickleNative, "UnpicklingError") => {
                Intrinsic::NativeException(imre_ast::exceptions::Kind::UnpicklingError)
            }
            (Self::Struct, "_clearcache") => Intrinsic::Named("struct._clearcache"),
            (Self::Struct, "error") => Intrinsic::StructError,
            (Self::Struct, "Struct") => Intrinsic::BinaryStruct("Struct"),
            (Self::Struct, "calcsize") => Intrinsic::BinaryStruct("calcsize"),
            (Self::Struct, "pack") => Intrinsic::BinaryStruct("pack"),
            (Self::Struct, "unpack") => Intrinsic::BinaryStruct("unpack"),
            (Self::Tempfile, "gettempdir") => Intrinsic::Named("tempfile.gettempdir"),
            (Self::Tempfile, "gettempdirb") => Intrinsic::Named("tempfile.gettempdirb"),
            (Self::Tempfile, "gettempprefix") => Intrinsic::Named("tempfile.gettempprefix"),
            (Self::Tempfile, "gettempprefixb") => Intrinsic::Named("tempfile.gettempprefixb"),
            (Self::CollectionsAbc, "Sequence") => {
                Intrinsic::NominalClass("collections.abc.Sequence")
            }
            (Self::CollectionsAbc, "MutableSequence") => {
                Intrinsic::NominalClass("collections.abc.MutableSequence")
            }
            (Self::CollectionsAbc | Self::Typing, "MutableMapping") => {
                Intrinsic::NominalClass("collections.abc.MutableMapping")
            }
            (Self::AnnotationLib, "ForwardRef") => Intrinsic::ForwardRef,
            (Self::AnnotationLib, "get_annotations") => Intrinsic::GetAnnotations,
            (Self::AnnotationLib, "type_repr") => Intrinsic::AnnotationTypeRepr,
            (Self::AnnotationFormat, "VALUE") => Intrinsic::AnnotationFormat(1),
            (Self::AnnotationFormat, "VALUE_WITH_FAKE_GLOBALS") => Intrinsic::AnnotationFormat(2),
            (Self::AnnotationFormat, "FORWARDREF") => Intrinsic::AnnotationFormat(3),
            (Self::AnnotationFormat, "STRING") => Intrinsic::AnnotationFormat(4),
            // Execution requests the native loader. Binding the name alone stays on the typed path.
            (Self::Importlib, "import_module") => Intrinsic::Named("importlib.import_module"),
            (Self::Importlib, "invalidate_caches") => {
                Intrinsic::Named("importlib.invalidate_caches")
            }
            (Self::Importlib, "reload") => Intrinsic::Named("importlib.reload"),
            (Self::ImportlibLoaderAbc, "Loader") => Intrinsic::Named("importlib._abc.Loader"),
            (Self::ImportlibReaders | Self::ImportlibResourceReaders, "FileReader") => {
                Intrinsic::Named("importlib.resources.readers.FileReader")
            }
            (Self::ImportlibReaders | Self::ImportlibResourceReaders, "ZipReader") => {
                Intrinsic::Named("importlib.resources.readers.ZipReader")
            }
            (Self::ImportlibReaders | Self::ImportlibResourceReaders, "MultiplexedPath") => {
                Intrinsic::Named("importlib.resources.readers.MultiplexedPath")
            }
            (Self::ImportlibReaders | Self::ImportlibResourceReaders, "NamespaceReader") => {
                Intrinsic::Named("importlib.resources.readers.NamespaceReader")
            }
            (Self::ImportlibMetadata, "PackageNotFoundError") => Intrinsic::PackageNotFoundError,
            (Self::ImportlibMachinery, "EXTENSION_SUFFIXES") => Intrinsic::ExtensionSuffixes,
            (Self::ImportlibMachinery, "ModuleSpec") => Intrinsic::ModuleSpec,
            (Self::ImportlibMachinery, "FrozenImporter") => {
                Intrinsic::Named("importlib.machinery.FrozenImporter")
            }
            (Self::ImportlibMachinery, "BuiltinImporter") => {
                Intrinsic::Named("importlib.machinery.BuiltinImporter")
            }
            (Self::ImportlibMachinery | Self::ImportlibBootstrapExternal, "NamespaceLoader") => {
                Intrinsic::Named("_frozen_importlib_external.NamespaceLoader")
            }
            (Self::ImportlibAbc, "SourceLoader") => Intrinsic::Named("importlib.abc.SourceLoader"),
            (Self::ImportlibBootstrapExternal, "SourceFileLoader") => {
                Intrinsic::Named("_frozen_importlib_external.SourceFileLoader")
            }
            (
                Self::ImportlibMachinery | Self::ImportlibBootstrapExternal,
                "SourcelessFileLoader",
            ) => Intrinsic::Named("_frozen_importlib_external.SourcelessFileLoader"),
            (Self::ImportlibUtil, "find_spec") => Intrinsic::Named("importlib.util.find_spec"),
            (Self::ImportlibUtil, "cache_from_source") => Intrinsic::CachePath { reverse: false },
            (Self::ImportlibUtil, "source_from_cache") => Intrinsic::CachePath { reverse: true },
            (Self::Future, "annotations") => Intrinsic::FutureAnnotations,
            // Mandatory in Python 3.14. Bind the names even though importing
            // them no longer changes how the module is compiled.
            (
                Self::Future,
                "absolute_import" | "division" | "generator_stop" | "generators" | "nested_scopes"
                | "print_function" | "unicode_literals" | "with_statement",
            ) => Intrinsic::FutureFeature,
            (Self::Logging, "Formatter") => Intrinsic::LogFormatter,
            (Self::Time, "strptime") => Intrinsic::Named("time.strptime"),
            (Self::Time, "_STRUCT_TM_ITEMS") => Intrinsic::Named("time._STRUCT_TM_ITEMS"),
            (Self::Time, "struct_time") => Intrinsic::StructTime,
            (Self::Time, "mktime") => Intrinsic::Mktime,
            (Self::Time, "gmtime") => Intrinsic::ClockConverter(true),
            (Self::Time, "localtime") => Intrinsic::ClockConverter(false),
            (Self::Logging, "LogRecord" | "_logRecordFactory") => Intrinsic::LogRecord,
            (Self::Logging, "logThreads") => Intrinsic::LogRecordFlag(1),
            (Self::Logging, "logProcesses") => Intrinsic::LogRecordFlag(2),
            (Self::Logging, "logMultiprocessing") => Intrinsic::LogRecordFlag(4),
            (Self::Logging, "logAsyncioTasks") => Intrinsic::LogRecordFlag(8),
            (Self::Logging, "raiseExceptions") => Intrinsic::LogRecordFlag(16),
            (Self::Logging, "makeLogRecord") => Intrinsic::MakeLogRecord,
            (Self::Logging, "getLogger") => Intrinsic::GetLogger,
            (Self::Logging, "disable") => Intrinsic::LoggingDisable,
            (Self::Logging, "shutdown") => Intrinsic::LoggingShutdown,
            (Self::Logging, "getLevelName") => Intrinsic::GetLevelName,
            (Self::Logging, "addLevelName") => Intrinsic::AddLevelName,
            (Self::Logging, "getLevelNamesMapping") => Intrinsic::LevelNamesMapping,
            (Self::Logging, "_nameToLevel") => Intrinsic::LevelMap { names: true },
            (Self::Logging, "_levelToName") => Intrinsic::LevelMap { names: false },
            (Self::Logging, "basicConfig") => Intrinsic::BasicConfig,
            (Self::LoggingConfig, "dictConfig") => Intrinsic::DictConfig,
            (Self::LoggingConfig, "fileConfig") => Intrinsic::FileConfig,
            (Self::Logging, "DEBUG") => Intrinsic::LogLevel(10),
            (Self::Logging, "INFO") => Intrinsic::LogLevel(20),
            (Self::Abc, "ABC") => Intrinsic::Abc,
            (Self::Abc, "ABCMeta") => Intrinsic::AbcMeta,
            (Self::Abc, "get_cache_token") => Intrinsic::Named("abc.get_cache_token"),
            (Self::Abc, "abstractmethod") => Intrinsic::AbstractMethod,
            (Self::Asyncio, "create_subprocess_exec") => Intrinsic::CreateSubprocessExec,
            (Self::Asyncio, "run") => Intrinsic::RunLoop,
            (Self::ContextVars | Self::ContextVarsNative, "Context") => Intrinsic::Context,
            (Self::ContextVars | Self::ContextVarsNative, "ContextVar") => Intrinsic::ContextVar,
            (Self::ContextVars | Self::ContextVarsNative, "Token") => Intrinsic::ContextToken,
            (Self::ContextVars | Self::ContextVarsNative, "copy_context") => Intrinsic::CopyContext,
            (Self::Asyncio, "new_event_loop") => Intrinsic::NewLoop,
            (Self::Asyncio, "set_event_loop") => Intrinsic::SetLoop,
            (Self::Asyncio, "ensure_future") => Intrinsic::EnsureTask,
            (Self::Asyncio, "CancelledError") => Intrinsic::CancelledError,
            (Self::Asyncio, "gather") => Intrinsic::Gather,
            (Self::Asyncio, "TaskGroup") => Intrinsic::TaskGroup,
            (Self::Asyncio, "Semaphore") => Intrinsic::Semaphore,
            (Self::Linecache, name) => Intrinsic::Linecache(match name {
                "getline" => crate::ir::LinecacheOperation::Getline,
                "getlines" => crate::ir::LinecacheOperation::Getlines,
                "updatecache" => crate::ir::LinecacheOperation::Update,
                "clearcache" => crate::ir::LinecacheOperation::Clear,
                "checkcache" => crate::ir::LinecacheOperation::Check,
                "lazycache" => crate::ir::LinecacheOperation::Lazy,
                "cache" => crate::ir::LinecacheOperation::Cache,
                _ => return None,
            }),
            (Self::Inspect, "getdoc") => Intrinsic::Named("inspect.getdoc"),
            (Self::Inspect, "ismemberdescriptor") => Intrinsic::Named("inspect.ismemberdescriptor"),
            (Self::Inspect, "trace") => Intrinsic::Named("inspect.trace"),
            (Self::Inspect, "getinnerframes") => Intrinsic::Named("inspect.getinnerframes"),
            (Self::Inspect, "Attribute") => Intrinsic::Named("inspect.Attribute"),
            (Self::Inspect, "classify_class_attrs") => {
                Intrinsic::Named("inspect.classify_class_attrs")
            }
            (Self::Inspect, "getmembers") => Intrinsic::Named("inspect.getmembers"),
            (Self::Inspect, "getmembers_static") => Intrinsic::Named("inspect.getmembers_static"),
            (Self::Inspect, "isdatadescriptor") => Intrinsic::Named("inspect.isdatadescriptor"),
            (Self::Inspect, "isabstract") => Intrinsic::Named("inspect.isabstract"),
            (Self::Inspect, "isasyncgen") => Intrinsic::Named("inspect.isasyncgen"),
            (Self::Inspect, "isasyncgenfunction") => Intrinsic::Named("inspect.isasyncgenfunction"),
            (Self::Inspect, "iscoroutine") => Intrinsic::Named("inspect.iscoroutine"),
            (Self::Inspect, "isgenerator") => Intrinsic::Named("inspect.isgenerator"),
            (Self::Inspect, "isgeneratorfunction") => {
                Intrinsic::Named("inspect.isgeneratorfunction")
            }
            (Self::Inspect, "ispackage") => Intrinsic::Named("inspect.ispackage"),
            (Self::Inspect, "isawaitable") => Intrinsic::Named("inspect.isawaitable"),
            (Self::Inspect, "getattr_static") => Intrinsic::InspectGetattrStatic,
            (Self::Inspect, "ismethoddescriptor") => Intrinsic::InspectIsMethodDescriptor,
            (Self::Inspect, "iscoroutinefunction") => Intrinsic::InspectCoroutine { mark: false },
            (Self::Inspect, "markcoroutinefunction") => Intrinsic::InspectCoroutine { mark: true },
            (Self::Inspect, "_sentinel") => Intrinsic::InspectSentinel,
            (Self::Contextlib, "ExitStack") => Intrinsic::Named("contextlib.ExitStack"),
            (Self::Contextlib, "AbstractContextManager") => {
                Intrinsic::Named("contextlib.AbstractContextManager")
            }
            (Self::Contextlib, "nullcontext") => Intrinsic::NullContext,
            (Self::Contextlib, "contextmanager") => Intrinsic::ContextManager,
            (Self::Warnings, "warn") => Intrinsic::WarningEmit,
            (Self::Warnings, "simplefilter") => Intrinsic::WarningFilter { simple: true },
            (Self::Warnings, "filterwarnings") => Intrinsic::WarningFilter { simple: false },
            (Self::Warnings, "catch_warnings") => Intrinsic::CatchWarnings,
            (Self::Warnings, "resetwarnings") => Intrinsic::WarningReset,
            (Self::Warnings, "formatwarning") => Intrinsic::WarningDisplay { show: false },
            (Self::Warnings, "showwarning") => Intrinsic::WarningDisplay { show: true },
            #[cfg(target_os = "linux")]
            (Self::Fcntl, "F_DUPFD") => Intrinsic::IntConstant(i64::from(libc::F_DUPFD)),
            #[cfg(target_os = "linux")]
            (Self::Fcntl, "F_DUPFD_CLOEXEC") => {
                Intrinsic::IntConstant(i64::from(libc::F_DUPFD_CLOEXEC))
            }
            #[cfg(target_os = "linux")]
            (Self::Time, "CLOCK_REALTIME") => {
                Intrinsic::IntConstant(i64::from(libc::CLOCK_REALTIME))
            }
            #[cfg(target_os = "linux")]
            (Self::Time, "clock_gettime") => Intrinsic::Named("time.clock_gettime"),
            #[cfg(target_os = "linux")]
            (Self::Time, "clock_gettime_ns") => Intrinsic::Named("time.clock_gettime_ns"),
            (Self::Time, "sleep") => Intrinsic::TimeSleep,
            (Self::Time, "time") => Intrinsic::WallTime,
            (Self::Time, "monotonic" | "perf_counter") => Intrinsic::MonotonicTime { nanos: false },
            (Self::Time, "monotonic_ns" | "perf_counter_ns") => {
                Intrinsic::MonotonicTime { nanos: true }
            }
            (Self::Signal | Self::SignalNative, "signal") if cfg!(unix) => {
                Intrinsic::Named("_signal.signal")
            }
            (Self::Signal | Self::SignalNative, "getsignal") if cfg!(unix) => {
                Intrinsic::Named("_signal.getsignal")
            }
            (Self::Signal | Self::SignalNative, "default_int_handler") if cfg!(unix) => {
                Intrinsic::Named("_signal.default_int_handler")
            }
            (Self::Signal | Self::SignalNative, "SIG_DFL" | "SIG_IGN") if cfg!(unix) => {
                Intrinsic::Named("signal.Handlers")
            }
            (Self::Signal, "Handlers") if cfg!(unix) => Intrinsic::Named("signal.Handlers"),
            (Self::Signal, "SIGINT") => Intrinsic::IntConstant(2),
            (Self::Signal, "SIGTERM") => Intrinsic::IntConstant(15),
            (Self::Signal | Self::SignalNative, "pause") if cfg!(unix) => {
                Intrinsic::Named("_signal.pause")
            }
            (Self::Signal | Self::SignalNative, "alarm") if cfg!(unix) => {
                Intrinsic::Named("_signal.alarm")
            }
            (Self::Signal, "SIGALRM") if cfg!(unix) => Intrinsic::Named("signal.SIGALRM"),
            (Self::Signal, "Signals") if cfg!(unix) => Intrinsic::Named("signal.Signals"),
            #[cfg(unix)]
            (Self::Signal, "sigpending") => Intrinsic::Named("signal.sigpending"),
            #[cfg(unix)]
            (Self::SignalNative, "sigpending") => Intrinsic::Named("_signal.sigpending"),
            #[cfg(unix)]
            (Self::Signal | Self::SignalNative, "NSIG") => Intrinsic::Named("signal.NSIG"),
            #[cfg(unix)]
            (
                Self::Signal | Self::SignalNative,
                "SIGHUP" | "SIGQUIT" | "SIGILL" | "SIGTRAP" | "SIGABRT" | "SIGIOT" | "SIGBUS"
                | "SIGFPE" | "SIGKILL" | "SIGUSR1" | "SIGSEGV" | "SIGUSR2" | "SIGPIPE" | "SIGCHLD"
                | "SIGCLD" | "SIGCONT" | "SIGSTOP" | "SIGTSTP" | "SIGTTIN" | "SIGTTOU" | "SIGURG"
                | "SIGXCPU" | "SIGXFSZ" | "SIGVTALRM" | "SIGPROF" | "SIGWINCH" | "SIGIO"
                | "SIGPOLL" | "SIGPWR" | "SIGSYS" | "SIGSTKFLT" | "SIGEMT" | "SIGRTMIN"
                | "SIGRTMAX",
            ) => Intrinsic::Named("signal.Signals"),
            // Native executables have no adaptive bytecode interpreter.
            (Self::Opcode, "ENABLE_SPECIALIZATION" | "ENABLE_SPECIALIZATION_FT") => {
                Intrinsic::IntConstant(0)
            }
            (Self::Unidiff, "PatchSet") => Intrinsic::PatchSet,
            (Self::Unidiff, "PatchedFile") => Intrinsic::PatchedFile,
            (Self::Unidiff, "Hunk") => Intrinsic::Hunk,
            (Self::Unidiff, "UnidiffParseError") => Intrinsic::UnidiffParseError,
            (Self::CollectionsAbc, "Awaitable") => Intrinsic::Awaitable,
            (Self::Typing, "_type_check") => Intrinsic::Named("typing._type_check"),
            (Self::Typing, "overload") => Intrinsic::Overload,
            (Self::Typing, "get_overloads") => Intrinsic::GetOverloads,
            (Self::Typing, "_overload_registry") => Intrinsic::OverloadRegistry,
            (Self::Typing, "_overload_dummy") => Intrinsic::OverloadDummy,
            (Self::Typing, "clear_overloads") => Intrinsic::ClearOverloads,
            (Self::Typing, "TypeVar") => Intrinsic::TypeVar,
            (Self::Typing, "Generic") => Intrinsic::Generic,
            (Self::Typing, "override") => Intrinsic::Override,
            (Self::Typing, "NewType") => Intrinsic::NewType,
            (Self::Functools, "cache") => Intrinsic::FunctionCache,
            (Self::Functools, "_CacheInfo") => Intrinsic::CacheInfo,
            (Self::Functools, "WRAPPER_ASSIGNMENTS") => {
                Intrinsic::WrapperAttributes(WrapperAttributes::Assigned)
            }
            (Self::Functools, "WRAPPER_UPDATES") => {
                Intrinsic::WrapperAttributes(WrapperAttributes::Updated)
            }
            (Self::Functools, "lru_cache") => Intrinsic::LruCache,
            (Self::Functools, "singledispatch") => Intrinsic::SingleDispatch,
            (Self::Functools, "update_wrapper") => Intrinsic::UpdateWrapper,
            (Self::Functools, "wraps") => Intrinsic::Wraps,
            (Self::Gettext, "gettext") => Intrinsic::Named("gettext.gettext"),
            (Self::Gettext, "ngettext") => Intrinsic::Named("gettext.ngettext"),
            (Self::Gettext, "textdomain") => Intrinsic::Named("gettext.textdomain"),
            (Self::Gettext, "bindtextdomain") => Intrinsic::Named("gettext.bindtextdomain"),
            (Self::Pwd, "getpwuid") => Intrinsic::Named("pwd.getpwuid"),
            (Self::Pwd, "getpwnam") => Intrinsic::Named("pwd.getpwnam"),
            (Self::GetPass, "getpass") => Intrinsic::Named("getpass.getpass"),
            (Self::GetPass, "GetPassWarning") => Intrinsic::Named("getpass.GetPassWarning"),
            (Self::Glob, "glob") => Intrinsic::Named("glob.glob"),
            (Self::Glob, "iglob") => Intrinsic::Named("glob.iglob"),
            (Self::Glob, "escape") => Intrinsic::Named("glob.escape"),
            (Self::Glob, "translate") => Intrinsic::Named("glob.translate"),
            (Self::Fnmatch, "fnmatch" | "fnmatchcase") => {
                Intrinsic::Fnmatch(FnmatchOperation::Match {
                    normcase: name == "fnmatch",
                })
            }
            (Self::Fnmatch, "filter" | "filterfalse") => {
                Intrinsic::Fnmatch(FnmatchOperation::Filter {
                    inverse: name == "filterfalse",
                })
            }
            (Self::Fnmatch, "translate") => Intrinsic::Fnmatch(FnmatchOperation::Translate),
            (Self::Fnmatch, "_translate") => Intrinsic::Fnmatch(FnmatchOperation::Parts),
            (Self::Functools, "cached_property") => Intrinsic::CachedProperty,
            (Self::Functools, "total_ordering") => Intrinsic::TotalOrdering,
            (Self::Functools | Self::FunctoolsNative, "partial") => Intrinsic::Partial,
            (Self::Functools | Self::FunctoolsNative, "Placeholder") => {
                Intrinsic::Placeholder(crate::ir::PlaceholderKind::Value)
            }
            (Self::Functools | Self::FunctoolsNative, "_PlaceholderType") => {
                Intrinsic::Placeholder(crate::ir::PlaceholderKind::Class)
            }
            (Self::Functools | Self::FunctoolsNative, "reduce") => Intrinsic::Reduce,
            (Self::Functools, "cmp_to_key") => Intrinsic::CmpToKey,
            (Self::TomliW, "dumps") => Intrinsic::TomlDumps,
            (Self::Tomli, "loads") => Intrinsic::TomliLoads,
            (Self::Tomli, "load") => Intrinsic::TomliLoad,
            (Self::TomliW, "dump") => Intrinsic::TomliDump,
            (Self::Enum, "Flag") => Intrinsic::Named("enum.Flag"),
            (Self::Enum, "Enum") => Intrinsic::StandardEnum,
            (Self::Dataclasses, "is_dataclass") => Intrinsic::IsDataclass,
            (Self::Subprocess, "__all__") if cfg!(unix) => Intrinsic::Named("subprocess.__all__"),
            (Self::Subprocess, "PIPE") => Intrinsic::Pipe,
            (Self::Subprocess, "DEVNULL") => Intrinsic::Devnull,
            (Self::Subprocess, "check_output") => Intrinsic::CheckOutput,
            (Self::Subprocess, "getoutput") => Intrinsic::ShellOutput { status: false },
            (Self::Subprocess, "getstatusoutput") => Intrinsic::ShellOutput { status: true },
            (Self::Typing, "TYPE_CHECKING") => Intrinsic::TypeChecking,
            (Self::Sys, "stdin" | "__stdin__") => Intrinsic::Stdin,
            (Self::Sys, "stdout") => Intrinsic::Stdout,
            (Self::Sys, "__stdout__") => Intrinsic::OriginalStdout,
            (Self::Sys, "stderr" | "__stderr__") => Intrinsic::Stderr,
            (Self::Sys, "exception") => Intrinsic::SysException,
            (Self::Traceback, "print_exc") => Intrinsic::TracebackPrintExc,
            (Self::Traceback, "format_tb") => Intrinsic::Named("traceback.format_tb"),
            (Self::Traceback, "print_list") => Intrinsic::Named("traceback.print_list"),
            (Self::Traceback, "format_exc") => {
                Intrinsic::TracebackFormatter("traceback.format_exc")
            }
            (Self::Traceback, "format_exception") => {
                Intrinsic::TracebackFormatter("traceback.format_exception")
            }
            (Self::Traceback, "print_exception") => {
                Intrinsic::TracebackFormatter("traceback.print_exception")
            }
            (Self::Sys, "_get_cpu_count_config") if cfg!(target_os = "linux") => {
                Intrinsic::Named("sys._get_cpu_count_config")
            }
            (Self::Sys, "_getframemodulename") => Intrinsic::SysGetFrameModuleName,
            (Self::Sys, "getrecursionlimit") => Intrinsic::SysGetRecursionLimit,
            (Self::Sys, "setrecursionlimit") => Intrinsic::SysSetRecursionLimit,
            (Self::SysJit, "is_available") => Intrinsic::SysJitPredicate("_jit.is_available"),
            (Self::SysJit, "is_enabled") => Intrinsic::SysJitPredicate("_jit.is_enabled"),
            (Self::SysJit, "is_active") => Intrinsic::SysJitPredicate("_jit.is_active"),
            (Self::Locale | Self::LocaleNative, "getencoding") => {
                Intrinsic::SysEncoding(SysEncoding::Locale)
            }
            (Self::Locale | Self::LocaleNative, "CHAR_MAX") => {
                Intrinsic::IntConstant(i64::from(std::ffi::c_char::MAX))
            }
            (Self::LocaleNative, "localeconv") => Intrinsic::Named("_locale.localeconv"),
            (Self::Locale, "localeconv") => Intrinsic::Named("locale.localeconv"),
            (Self::Locale, "format_string") => Intrinsic::Named("locale.format_string"),
            (Self::Locale, "localize") => Intrinsic::Named("locale.localize"),
            (Self::LocaleNative, "setlocale") => Intrinsic::Named("_locale.setlocale"),
            (Self::Locale | Self::LocaleNative, "Error") => Intrinsic::Named("_locale.Error"),
            (Self::Locale | Self::LocaleNative, "LC_ALL") => Intrinsic::Named("_locale.LC_ALL"),
            (Self::Locale | Self::LocaleNative, "LC_COLLATE") => {
                Intrinsic::Named("_locale.LC_COLLATE")
            }
            (Self::Locale | Self::LocaleNative, "LC_CTYPE") => Intrinsic::Named("_locale.LC_CTYPE"),
            (Self::Locale | Self::LocaleNative, "LC_MESSAGES") => {
                Intrinsic::Named("_locale.LC_MESSAGES")
            }
            (Self::Locale | Self::LocaleNative, "LC_MONETARY") => {
                Intrinsic::Named("_locale.LC_MONETARY")
            }
            (Self::Locale | Self::LocaleNative, "LC_NUMERIC") => {
                Intrinsic::Named("_locale.LC_NUMERIC")
            }
            (Self::Locale | Self::LocaleNative, "LC_TIME") => Intrinsic::Named("_locale.LC_TIME"),
            (Self::Sys, "getdefaultencoding") => Intrinsic::SysEncoding(SysEncoding::Default),
            (Self::Sys, "getfilesystemencoding") => Intrinsic::SysEncoding(SysEncoding::Filesystem),
            (Self::Sys, "getfilesystemencodeerrors") => {
                Intrinsic::SysEncoding(SysEncoding::FilesystemErrors)
            }
            (Self::Sys, "intern") => Intrinsic::SysIntern { query: false },
            (Self::Sys, "_is_interned") => Intrinsic::SysIntern { query: true },
            (Self::Sys, "meta_path" | "path_hooks" | "path_importer_cache") => {
                Intrinsic::SYS_IMPORT_REGISTRY
            }
            (Self::Sys, "flags") => Intrinsic::SysFlags,
            (Self::Sys, "float_info") => Intrinsic::Named("sys.float_info"),
            (Self::Sys, "float_repr_style") => Intrinsic::Named("sys.float_repr_style"),
            (Self::Sys, "implementation") => Intrinsic::SysImplementation,
            (Self::Sys, "pycache_prefix") => Intrinsic::SysPycachePrefix,
            (Self::Sys, "dont_write_bytecode") => Intrinsic::SysDontWriteBytecode,
            (Self::Sys, "version_info") => Intrinsic::SysVersionInfo,
            (Self::Sys, "thread_info") => Intrinsic::SysThreadInfo,
            (Self::Sys, "builtin_module_names") => Intrinsic::SysBuiltinModuleNames,
            (Self::Sys, "stdlib_module_names") => Intrinsic::SysStdlibModuleNames,
            (Self::Sys, "version") => Intrinsic::SysVersion,
            (Self::Sys, "maxunicode") => Intrinsic::IntConstant(0x10FFFF),
            (Self::Sys, "hexversion") => Intrinsic::SysHexversion,
            (Self::Sys, "modules") => Intrinsic::SysModules,
            (Self::Sys, "platform") => Intrinsic::SysPlatform,
            (Self::Sys, "maxsize") => Intrinsic::SysMaxSize,
            #[cfg(target_os = "linux")]
            (Self::Select, "epoll") => Intrinsic::Named("select.epoll"),
            #[cfg(target_os = "linux")]
            (Self::Selectors, "EpollSelector") => Intrinsic::Named("selectors.EpollSelector"),
            (Self::Select, "poll") => Intrinsic::Readiness(crate::ir::Readiness::New),
            (Self::Select, "select") => Intrinsic::Readiness(crate::ir::Readiness::Select),
            (Self::Select, "POLLIN") => Intrinsic::DescriptorConstant("pollin"),
            (Self::Select, "POLLPRI") => Intrinsic::DescriptorConstant("pollpri"),
            (Self::Select, "POLLOUT") => Intrinsic::DescriptorConstant("pollout"),
            (Self::Select, "POLLERR") => Intrinsic::DescriptorConstant("pollerr"),
            (Self::Select, "POLLHUP") => Intrinsic::DescriptorConstant("pollhup"),
            (Self::Select, "POLLNVAL") => Intrinsic::DescriptorConstant("pollnval"),
            (Self::Os, "name") => Intrinsic::OsName,
            (Self::Os, "linesep") => Intrinsic::OsLinesep,
            (Self::Errno, _) => Intrinsic::ErrnoAttribute,
            (Self::Argparse, "ArgumentParser") => Intrinsic::ARGUMENT_PARSER,
            (Self::Argparse, "Namespace") => Intrinsic::ArgparseNamespace,
            (Self::Argparse, "SUPPRESS") => Intrinsic::ArgparseSuppress,
            (Self::Argparse, "BooleanOptionalAction") => Intrinsic::BooleanOptionalAction,
            (Self::Argparse, "RawDescriptionHelpFormatter") => {
                Intrinsic::RawDescriptionHelpFormatter
            }
            (Self::Builtins, "_") => Intrinsic::BuiltinsLast,
            (Self::Builtins, "len") => Intrinsic::BuiltinsLen,
            (Self::Builtins, "ascii") => Intrinsic::BuiltinsAscii,
            (Self::Builtins, "print") => Intrinsic::BuiltinsPrint,
            (Self::Builtins, "bin") => Intrinsic::Named("builtins.bin"),
            (Self::Builtins, "hex") => Intrinsic::BuiltinsHex,
            (Self::Builtins, "open") => Intrinsic::BuiltinsOpen,
            (Self::Builtins, "oct") => Intrinsic::Named("builtins.oct"),
            (Self::Builtins, "eval") => Intrinsic::Named("builtins.eval"),
            (Self::Builtins, "compile") => Intrinsic::Named("builtins.compile"),
            (Self::Builtins, "exec") => Intrinsic::Named("builtins.exec"),
            (Self::Sys, "argv") => Intrinsic::Argv,
            (Self::Sys, "orig_argv") => Intrinsic::OrigArgv,
            (Self::Sys, "executable") => Intrinsic::SysExecutable,
            (Self::Sys, "_base_executable") => Intrinsic::SysBaseExecutable,
            (Self::Sys, "prefix" | "exec_prefix") => Intrinsic::SysPrefix,
            (Self::Sys, "base_prefix" | "base_exec_prefix") => Intrinsic::SysBasePrefix,
            (Self::Sys, "path") => Intrinsic::SysPath,
            (Self::Site, "getsitepackages") => Intrinsic::GetSitePackages,
            (Self::Sysconfig, "get_config_var") => Intrinsic::GetSysconfigVar,
            (Self::Sysconfig, "get_path") => Intrinsic::GetSysconfigPath,
            (Self::Sysconfig, "get_paths") => Intrinsic::GetSysconfigPaths,
            (Self::Sys, "exit") => Intrinsic::SysExit,
            (Self::Sys, "__displayhook__") => Intrinsic::SysDisplayHook,
            (Self::LoggingHandlers, "TimedRotatingFileHandler") => Intrinsic::TimedFileHandler,
            (Self::LoggingHandlers, "QueueHandler") => {
                Intrinsic::Named("logging.handlers.QueueHandler")
            }
            (Self::LoggingHandlers, "QueueListener") => {
                Intrinsic::Named("logging.handlers.QueueListener")
            }
            (Self::LoggingHandlers, "SysLogHandler") => {
                Intrinsic::Named("logging.handlers.SysLogHandler")
            }
            (Self::Datetime, "time") => Intrinsic::ClockTime,
            (Self::Datetime, "date") => Intrinsic::Calendar(crate::ir::CalendarType::Date),
            (Self::Datetime, "datetime") => Intrinsic::Calendar(crate::ir::CalendarType::DateTime),
            (Self::Datetime, "timedelta") => Intrinsic::Calendar(crate::ir::CalendarType::Delta),
            (Self::Datetime, "timezone") => Intrinsic::Calendar(crate::ir::CalendarType::Zone),
            (Self::Datetime, "UTC") => Intrinsic::CalendarUtc,
            (Self::Datetime, "MINYEAR") => Intrinsic::IntConstant(1),
            (Self::Datetime, "MAXYEAR") => Intrinsic::IntConstant(9999),
            (Self::Datetime, "tzinfo") => Intrinsic::Named("datetime.tzinfo"),
            (Self::Logging, "Logger") => Intrinsic::Logger,
            (Self::Logging, "Manager") => Intrinsic::LogManager,
            (Self::Logging, "root") => Intrinsic::LogRoot,
            (Self::Logging, "log") => Intrinsic::LogEmit(None),
            (Self::Logging, "debug") => Intrinsic::LogEmit(Some(10)),
            (Self::Logging, "info") => Intrinsic::LogEmit(Some(20)),
            (Self::Logging, "warning") => Intrinsic::LogEmit(Some(30)),
            (Self::Logging, "error") => Intrinsic::LogEmit(Some(40)),
            (Self::Logging, "critical" | "fatal") => Intrinsic::LogEmit(Some(50)),
            (Self::Logging, "NOTSET") => Intrinsic::LogLevel(0),
            (Self::Logging, "WARNING" | "WARN") => Intrinsic::LogLevel(30),
            (Self::Logging, "ERROR") => Intrinsic::LogLevel(40),
            (Self::Logging, "CRITICAL" | "FATAL") => Intrinsic::LogLevel(50),
            (Self::Shlex, "split") => Intrinsic::ShlexSplit,
            (Self::Shlex, "quote") => Intrinsic::ShlexQuote,
            (Self::Shlex, "join") => Intrinsic::ShlexJoin,
            (Self::Difflib, "get_close_matches") => Intrinsic::Named("difflib.get_close_matches"),
            (Self::Difflib, "ndiff") => Intrinsic::Ndiff,
            (Self::DoctestRuntime, "capture_start") => Intrinsic::DocCaptureStart,
            (Self::DoctestRuntime, "capture_take") => Intrinsic::DocCaptureTake,
            (Self::DoctestRuntime, "display") => Intrinsic::DocDisplay,
            (Self::DoctestRuntime, "exception_name") => Intrinsic::DocExceptionName,
            (Self::DoctestRuntime, "execute") => Intrinsic::DocExecute,
            (Self::MockRuntime, "mark_call_list") => Intrinsic::MarkMockCallList,
            (Self::Typing, "List") => Intrinsic::Named("typing.List"),
            (Self::Typing, "Set") => Intrinsic::Named("typing.Set"),
            (Self::Typing, "Tuple") => Intrinsic::Named("typing.Tuple"),
            (Self::Typing, "Dict") => Intrinsic::Named("typing.Dict"),
            (Self::Typing, "Mapping") => Intrinsic::TYPING_MAPPING,
            (Self::Typing, "Protocol") => Intrinsic::TYPING_PROTOCOL,
            (Self::Typing, "Final") => Intrinsic::Final,
            (Self::Typing, "IO") => Intrinsic::TYPING_IO,
            (Self::Typing, "TextIO") => Intrinsic::TextIO,
            (Self::Typing, "BinaryIO") => Intrinsic::BinaryIO,
            (Self::Typing, "Optional") => Intrinsic::Optional,
            (Self::Typing, "Union") => Intrinsic::Union,
            (Self::Typing, "Literal") => Intrinsic::Literal,
            (Self::Typing, "TypeAlias") => Intrinsic::Named("typing.TypeAlias"),
            (Self::Typing, "NamedTuple") => Intrinsic::TypedNamedTuple,
            (Self::Typing, "Self") => Intrinsic::SelfType,
            (Self::Typing, "ClassVar") => Intrinsic::ClassVar,
            (Self::Typing, "Any") => Intrinsic::Any,
            (Self::Typing, "assert_never") => Intrinsic::AssertNever,
            (Self::Typing, "cast") => Intrinsic::Cast,
            (Self::Typing | Self::CollectionsAbc, "Callable") => Intrinsic::Callable,
            (Self::Typing, "Sequence") => Intrinsic::TYPING_SEQUENCE,
            (Self::CollectionsAbc, "Mapping") => Intrinsic::Mapping,
            (Self::Typing | Self::CollectionsAbc, "Iterable") => Intrinsic::Iterable,
            (Self::Typing | Self::CollectionsAbc, "Iterator") => Intrinsic::Iterator,
            (Self::Typing | Self::CollectionsAbc, "Generator") => {
                Intrinsic::Named("typing.Generator")
            }
            (Self::Io, "UnsupportedOperation") => Intrinsic::UnsupportedOperation,
            (Self::Gzip, "open") => Intrinsic::GzipOpen,
            (Self::Gzip, "compress") => Intrinsic::Named("gzip.compress"),
            (Self::Gzip, "decompress") => Intrinsic::Named("gzip.decompress"),
            (Self::Types, "FunctionType") => Intrinsic::Named("types.FunctionType"),
            (Self::Types, "GenericAlias") => Intrinsic::Named("types.GenericAlias"),
            (Self::Types, "ModuleType") => Intrinsic::ModuleType,
            (Self::Types, "SimpleNamespace") => Intrinsic::SimpleNamespace,
            (Self::Types, "TracebackType") => Intrinsic::NominalClass("traceback"),
            (Self::Types, "FrameType") => Intrinsic::NominalClass("frame"),
            (Self::Types, "CodeType") => Intrinsic::NominalClass("code"),
            (Self::Codecs | Self::CodecsNative, "utf_8_decode") => {
                Intrinsic::Named("codecs.utf_8_decode")
            }
            (Self::TensorRuntime, "Tensor") => Intrinsic::TensorClass,
            (Self::TensorRuntime, "zeros") => Intrinsic::Tensor(crate::ir::TensorOp::Zeros),
            (Self::TensorRuntime, "from_bytes") => {
                Intrinsic::Tensor(crate::ir::TensorOp::FromBytes)
            }
            (Self::TensorRuntime, "get") => Intrinsic::Tensor(crate::ir::TensorOp::Get),
            (Self::TensorRuntime, "set") => Intrinsic::Tensor(crate::ir::TensorOp::Set),
            (Self::TensorRuntime, "rows") => Intrinsic::Tensor(crate::ir::TensorOp::Rows),
            (Self::TensorRuntime, "cols") => Intrinsic::Tensor(crate::ir::TensorOp::Cols),
            (Self::TensorRuntime, "matmul") => Intrinsic::Tensor(crate::ir::TensorOp::Matmul),
            (Self::TensorRuntime, "add") => Intrinsic::Tensor(crate::ir::TensorOp::Add),
            (Self::TensorRuntime, "relu") => Intrinsic::Tensor(crate::ir::TensorOp::Relu),
            (Self::TensorRuntime, "argmax_row") => {
                Intrinsic::Tensor(crate::ir::TensorOp::ArgmaxRow)
            }
            (Self::TensorRuntime, "from_u8") => Intrinsic::Tensor(crate::ir::TensorOp::FromU8),
            (Self::TensorRuntime, "reshape") => Intrinsic::Tensor(crate::ir::TensorOp::Reshape),
            (Self::TensorRuntime, "div_scalar") => {
                Intrinsic::Tensor(crate::ir::TensorOp::DivScalar)
            }
            (Self::TensorRuntime, "linear") => Intrinsic::Tensor(crate::ir::TensorOp::Linear),
            (Self::TensorRuntime, "softmax_rows") => {
                Intrinsic::Tensor(crate::ir::TensorOp::SoftmaxRows)
            }
            (Self::TensorRuntime, "argmax_rows") => {
                Intrinsic::Tensor(crate::ir::TensorOp::ArgmaxRows)
            }
            (Self::TensorRuntime, "max_rows") => Intrinsic::Tensor(crate::ir::TensorOp::MaxRows),
            (Self::TensorRuntime, "eq") => Intrinsic::Tensor(crate::ir::TensorOp::Eq),
            (Self::TensorRuntime, "sum") => Intrinsic::Tensor(crate::ir::TensorOp::Sum),
            (Self::TensorRuntime, "slice_cols") => {
                Intrinsic::Tensor(crate::ir::TensorOp::SliceCols)
            }
            (Self::Thread | Self::Threading, "get_ident") => Intrinsic::ThreadGetIdent,
            (Self::Threading, "Thread") => Intrinsic::ThreadClass,
            (Self::ConcurrentFutures, "ThreadPoolExecutor") => Intrinsic::ThreadPoolClass,
            (Self::Threading, "current_thread" | "currentThread") => Intrinsic::ThreadCurrent,
            (Self::Threading, "active_count" | "activeCount") | (Self::Thread, "_count") => {
                Intrinsic::ThreadActiveCount
            }

            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Thread | Self::Threading, "get_native_id") => {
                Intrinsic::Named("_thread.get_native_id")
            }
            (Self::Thread | Self::Threading, "TIMEOUT_MAX") => {
                Intrinsic::Named("_thread.TIMEOUT_MAX")
            }
            #[cfg(unix)]
            (Self::Thread, "interrupt_main") => Intrinsic::Named("_thread.interrupt_main"),
            (Self::Threading, "Lock") | (Self::Thread, "LockType" | "allocate_lock") => {
                Intrinsic::ThreadLockClass { reentrant: false }
            }
            (Self::Threading | Self::Thread | Self::Functools, "RLock") => {
                Intrinsic::ThreadLockClass { reentrant: true }
            }
            (Self::Threading, "local") | (Self::Thread, "_local") => {
                Intrinsic::Named("_thread._local")
            }
            (Self::WeakRef, "WeakKeyDictionary") => Intrinsic::WeakKeyDictionary,
            (Self::WeakRef, "proxy") => Intrinsic::WeakProxy,
            (Self::WeakRef, "ProxyType") => Intrinsic::WeakProxyClass { callable: false },
            (Self::WeakRef, "CallableProxyType") => Intrinsic::WeakProxyClass { callable: true },
            (Self::UnicodeData, "unidata_version") => {
                Intrinsic::StringConstant(imre_ast::UNICODE_DATA_VERSION)
            }
            (Self::UnicodeData, "bidirectional") => {
                Intrinsic::UnicodeProperty(UnicodeProperty::Bidirectional)
            }
            (Self::UnicodeData, "category") => {
                Intrinsic::UnicodeProperty(UnicodeProperty::Category)
            }
            (Self::UnicodeData, "east_asian_width") => {
                Intrinsic::UnicodeProperty(UnicodeProperty::EastAsianWidth)
            }
            (Self::UnicodeData, "decomposition") => Intrinsic::Named("unicodedata.decomposition"),
            (Self::UnicodeData, "normalize") => Intrinsic::UnicodeNormalize { check: false },
            (Self::UnicodeData, "is_normalized") => Intrinsic::UnicodeNormalize { check: true },
            (Self::Codecs, "lookup") => Intrinsic::CodecLookup,
            (Self::Codecs, "BOM_UTF8") => Intrinsic::CodecBom(b"\xef\xbb\xbf"),
            (Self::Codecs, "BOM_LE" | "BOM32_LE" | "BOM_UTF16_LE") => {
                Intrinsic::CodecBom(b"\xff\xfe")
            }
            (Self::Codecs, "BOM_BE" | "BOM32_BE" | "BOM_UTF16_BE") => {
                Intrinsic::CodecBom(b"\xfe\xff")
            }
            (Self::Codecs, "BOM64_LE" | "BOM_UTF32_LE") => Intrinsic::CodecBom(b"\xff\xfe\0\0"),
            (Self::Codecs, "BOM64_BE" | "BOM_UTF32_BE") => Intrinsic::CodecBom(b"\0\0\xfe\xff"),
            (Self::Codecs, "BOM" | "BOM_UTF16") => {
                Intrinsic::CodecNativeBom(b"\xff\xfe", b"\xfe\xff")
            }
            (Self::Codecs, "BOM_UTF32") => {
                Intrinsic::CodecNativeBom(b"\xff\xfe\0\0", b"\0\0\xfe\xff")
            }
            (Self::Socket | Self::SocketNative, "herror") => Intrinsic::HError,
            (Self::Socket, "MsgFlag") => Intrinsic::Named("socket.MsgFlag"),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Socket, "AI_CANONNAME") => Intrinsic::Named("socket.AI_CANONNAME"),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::SocketNative, "AI_CANONNAME") => Intrinsic::Named("_socket.AI_CANONNAME"),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Socket, "AI_V4MAPPED") => Intrinsic::Named("socket.AI_V4MAPPED"),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::SocketNative, "AI_V4MAPPED") => Intrinsic::Named("_socket.AI_V4MAPPED"),
            (Self::Socket, "MSG_PEEK") => Intrinsic::SOCKET_MSG_PEEK,
            (Self::SocketNative, "MSG_PEEK") => Intrinsic::Named("_socket.MSG_PEEK"),
            (
                Self::Socket | Self::SocketNative,
                "MSG_OOB" | "MSG_DONTROUTE" | "MSG_DONTWAIT" | "MSG_EOR" | "MSG_TRUNC"
                | "MSG_CTRUNC" | "MSG_WAITALL" | "MSG_NOSIGNAL" | "MSG_CMSG_CLOEXEC"
                | "MSG_ERRQUEUE" | "MSG_CONFIRM" | "MSG_MORE" | "MSG_FASTOPEN" | "MSG_EOF",
            ) => Intrinsic::Named("socket message flags"),
            #[cfg(unix)]
            (Self::Socket | Self::SocketNative, "SO_ERROR") => {
                Intrinsic::IntConstant(i64::from(libc::SO_ERROR))
            }
            #[cfg(target_os = "linux")]
            (Self::Socket | Self::SocketNative, "TCP_QUICKACK") => {
                Intrinsic::IntConstant(i64::from(libc::TCP_QUICKACK))
            }
            #[cfg(target_os = "linux")]
            (Self::Socket, "SOCK_NONBLOCK") => Intrinsic::Named("socket.SOCK_NONBLOCK"),
            #[cfg(target_os = "linux")]
            (Self::SocketNative, "SOCK_NONBLOCK") => {
                Intrinsic::IntConstant(i64::from(libc::SOCK_NONBLOCK))
            }
            #[cfg(target_os = "linux")]
            (Self::Socket, "SOCK_CLOEXEC") => Intrinsic::Named("socket.SOCK_CLOEXEC"),
            #[cfg(target_os = "linux")]
            (Self::SocketNative, "SOCK_CLOEXEC") => {
                Intrinsic::IntConstant(i64::from(libc::SOCK_CLOEXEC))
            }
            #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
            (Self::Socket, "getprotobyname") => Intrinsic::Named("socket.getprotobyname"),
            #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
            (Self::SocketNative, "getprotobyname") => Intrinsic::Named("_socket.getprotobyname"),
            (Self::Socket, "htonl") => Intrinsic::Named("socket.htonl"),
            (Self::Socket, "htons") => Intrinsic::Named("socket.htons"),
            (Self::Socket, "ntohl") => Intrinsic::Named("socket.ntohl"),
            (Self::Socket, "ntohs") => Intrinsic::Named("socket.ntohs"),
            (Self::SocketNative, "htonl") => Intrinsic::Named("_socket.htonl"),
            (Self::SocketNative, "htons") => Intrinsic::Named("_socket.htons"),
            (Self::SocketNative, "ntohl") => Intrinsic::Named("_socket.ntohl"),
            (Self::SocketNative, "ntohs") => Intrinsic::Named("_socket.ntohs"),
            (Self::Socket, "timeout") => Intrinsic::Named("socket.timeout"),
            (Self::SocketNative, "timeout") => Intrinsic::Named("_socket.timeout"),
            (Self::SocketNative, "getdefaulttimeout") => {
                Intrinsic::Named("_socket.getdefaulttimeout")
            }
            (Self::SocketNative, "setdefaulttimeout") => {
                Intrinsic::Named("_socket.setdefaulttimeout")
            }
            (Self::Socket, "getdefaulttimeout") => Intrinsic::Named("socket.getdefaulttimeout"),
            (Self::Socket, "setdefaulttimeout") => Intrinsic::Named("socket.setdefaulttimeout"),
            (Self::Socket, "_GLOBAL_DEFAULT_TIMEOUT") => {
                Intrinsic::Named("socket._GLOBAL_DEFAULT_TIMEOUT")
            }
            #[cfg(unix)]
            (Self::Socket, "fromfd") => Intrinsic::Named("socket.fromfd"),
            (Self::Socket, "SocketIO") => Intrinsic::Named("socket.SocketIO"),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Socket | Self::SocketNative, "IPV6_RECVHOPLIMIT") => {
                Intrinsic::SocketConstant("ipv6_recvhoplimit")
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Socket | Self::SocketNative, "IPV6_HOPLIMIT") => {
                Intrinsic::SocketConstant("ipv6_hoplimit")
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Socket | Self::SocketNative, "IPV6_RECVTCLASS") => {
                Intrinsic::SocketConstant("ipv6_recvtclass")
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Socket | Self::SocketNative, "IPV6_TCLASS") => {
                Intrinsic::SocketConstant("ipv6_tclass")
            }
            #[cfg(target_os = "linux")]
            (Self::Socket | Self::SocketNative, "IPPROTO_UDPLITE") => {
                Intrinsic::SocketConstant("ipproto_udplite")
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Socket | Self::SocketNative, "SCM_RIGHTS") => {
                Intrinsic::IntConstant(i64::from(libc::SCM_RIGHTS))
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            (Self::Socket | Self::SocketNative, name @ ("CMSG_LEN" | "CMSG_SPACE")) => {
                Intrinsic::SocketControlSize {
                    padded: name == "CMSG_SPACE",
                }
            }
            (Self::Socket, "gethostbyname") => Intrinsic::SocketGetHostByName,
            (Self::Socket, "getaddrinfo") => Intrinsic::SocketGetAddrInfo,
            (Self::Socket, "create_connection") => Intrinsic::SocketCreateConnection,
            (Self::Socket, "getfqdn") => Intrinsic::SocketGetFqdn,
            (Self::Socket, "socket") => Intrinsic::Socket,
            (Self::Socket, "gaierror") => Intrinsic::GaiError,
            (Self::Socket, name) => Intrinsic::SocketConstant(match name {
                "AF_INET" => "af_inet",
                "SOCK_STREAM" => "sock_stream",
                "SOL_SOCKET" => "sol_socket",
                "SO_TYPE" => "so_type",
                "SO_REUSEADDR" => "so_reuseaddr",
                "IPPROTO_TCP" => "ipproto_tcp",
                "TCP_NODELAY" => "tcp_nodelay",
                "SOMAXCONN" => "somaxconn",
                "SO_SNDBUF" => "so_sndbuf",
                "SO_RCVBUF" => "so_rcvbuf",
                "SO_LINGER" => "so_linger",
                "SHUT_RD" => "shut_rd",
                "SHUT_WR" => "shut_wr",
                "SHUT_RDWR" => "shut_rdwr",
                _ => return None,
            }),
            (Self::Codecs, "getwriter") => Intrinsic::CodecGetWriter,
            (Self::Hashlib, "sha1") => Intrinsic::Sha1,
            (Self::Hashlib, "md5") => Intrinsic::NamedHash("md5"),
            (Self::Hmac, "compare_digest") => Intrinsic::HmacCompareDigest,
            (Self::Hashlib, "sha256") => Intrinsic::Sha256,
            (Self::Hashlib, "sha224") => Intrinsic::NamedHash("sha224"),
            (Self::Hashlib, "sha384") => Intrinsic::NamedHash("sha384"),
            (Self::Hashlib, "sha512") => Intrinsic::NamedHash("sha512"),
            (Self::Hashlib, "blake2b") => Intrinsic::NamedHash("blake2b"),
            (Self::Hashlib, "blake2s") => Intrinsic::NamedHash("blake2s"),
            (Self::Hashlib, "sha3_224") => Intrinsic::NamedHash("sha3_224"),
            (Self::Hashlib, "sha3_256") => Intrinsic::NamedHash("sha3_256"),
            (Self::Hashlib, "sha3_384") => Intrinsic::NamedHash("sha3_384"),
            (Self::Hashlib, "sha3_512") => Intrinsic::NamedHash("sha3_512"),
            (Self::Hashlib, "shake_128") => Intrinsic::NamedHash("shake_128"),
            (Self::Hashlib, "shake_256") => Intrinsic::NamedHash("shake_256"),
            (Self::Base64, "a85encode") => Intrinsic::Named("base64.a85encode"),
            (Self::Base64, "a85decode") => Intrinsic::Named("base64.a85decode"),
            (Self::Base64, "b85encode") => Intrinsic::Named("base64.b85encode"),
            (Self::Base64, "b85decode") => Intrinsic::Named("base64.b85decode"),
            (Self::Base64, "z85encode") => Intrinsic::Named("base64.z85encode"),
            (Self::Base64, "z85decode") => Intrinsic::Named("base64.z85decode"),
            (Self::Base64, "standard_b64decode") => Intrinsic::Named("base64.standard_b64decode"),
            (Self::Base64, "urlsafe_b64decode") => Intrinsic::Named("base64.urlsafe_b64decode"),
            (Self::Base64, "urlsafe_b64encode") => Intrinsic::UrlsafeB64encode,
            (Self::Base64, "encodebytes") => Intrinsic::Named("base64.encodebytes"),
            (Self::Base64, "b64encode") => Intrinsic::Base64Encode,
            (Self::Base64, "b64decode") => Intrinsic::Base64Decode,
            (Self::Base64, "b16encode") => Intrinsic::Named("base64.b16encode"),
            (Self::Base64, "b16decode") => Intrinsic::Named("base64.b16decode"),
            (Self::Base64, "b32encode") => Intrinsic::Named("base64.b32encode"),
            (Self::Base64, "b32decode") => Intrinsic::Named("base64.b32decode"),
            (Self::Base64, "b32hexencode") => Intrinsic::Named("base64.b32hexencode"),
            (Self::Base64, "b32hexdecode") => Intrinsic::Named("base64.b32hexdecode"),
            (Self::Binascii, "unhexlify") => Intrinsic::BinasciiUnhexlify("binascii.unhexlify"),
            (Self::Binascii, "a2b_hex") => Intrinsic::BinasciiUnhexlify("binascii.a2b_hex"),
            (Self::Binascii, "a2b_base64") => Intrinsic::BinasciiDecode,
            (Self::Binascii, "b2a_base64") => Intrinsic::BinasciiEncode,
            (Self::Binascii, "Error") => Intrinsic::BinasciiError,
            (Self::Binascii, "Incomplete") => Intrinsic::BinasciiIncomplete,
            (Self::Hashlib, "file_digest") => Intrinsic::HashFileDigest,
            (Self::Hashlib, "new") => Intrinsic::HashNew,
            (Self::Hashlib, "algorithms_available") => {
                Intrinsic::HashAlgorithms { guaranteed: false }
            }
            (Self::Hashlib, "algorithms_guaranteed") => {
                Intrinsic::HashAlgorithms { guaranteed: true }
            }
            (Self::Zipfile, "ZIP_STORED") => Intrinsic::IntConstant(0),
            (Self::Zipfile, "ZIP_DEFLATED") => Intrinsic::IntConstant(8),
            (Self::Zipfile, "ZIP_BZIP2") => Intrinsic::IntConstant(12),
            (Self::Zipfile, "ZIP_LZMA") => Intrinsic::IntConstant(14),
            (Self::Zipfile, "ZIP_ZSTANDARD") => Intrinsic::IntConstant(93),
            (Self::Zipfile, "ZipFile") => Intrinsic::ZipFile,
            (Self::Zipfile, "ZipInfo") => Intrinsic::ZipInfo,
            (Self::Io | Self::IoNative, "BlockingIOError") => {
                Intrinsic::Named("io.BlockingIOError")
            }
            (Self::Io, "SEEK_SET") => Intrinsic::IntConstant(0),
            (Self::Io, "SEEK_CUR") => Intrinsic::IntConstant(1),
            (Self::Io, "SEEK_END") => Intrinsic::IntConstant(2),
            (Self::Io | Self::IoNative, "text_encoding") => Intrinsic::Named("_io.text_encoding"),
            (Self::Io | Self::IoNative, "open_code") => Intrinsic::Named("io.open_code"),
            (Self::Io, "BytesIO") => Intrinsic::BytesIo,
            (Self::Io, "IOBase") => Intrinsic::IO_BASE,
            (Self::Io, "RawIOBase") => Intrinsic::RAW_IO_BASE,
            (Self::Io, "BufferedIOBase") => Intrinsic::BUFFERED_IO_BASE,
            (Self::Io, "TextIOBase") => Intrinsic::TEXT_IO_BASE,
            (Self::Io, "StringIO") => Intrinsic::StringIo,
            (Self::Io | Self::IoNative, "TextIOWrapper") => Intrinsic::Named("io.TextIOWrapper"),
            (Self::Zipfile, "BadZipFile") => Intrinsic::BadZipFile,
            (Self::Csv, "reader") => Intrinsic::CsvReader(CsvRows::Lists),
            (Self::Csv, "DictReader") => Intrinsic::CsvReader(CsvRows::Dicts),
            (Self::Csv, "writer") => Intrinsic::CsvWriter,
            (Self::StringFormatting, "formatter_parser") => Intrinsic::FormatterParser,
            (Self::StringFormatting, "formatter_field_name_split") => {
                Intrinsic::FormatterFieldNameSplit
            }
            (Self::Csv, "Error") => Intrinsic::CsvError,
            (Self::Gzip, "BadGzipFile") => Intrinsic::BadGzipFile,
            (Self::ReConstants, "MAXGROUPS") => {
                Intrinsic::IntConstant(i64::from(imre_regex::MAX_GROUPS))
            }
            (Self::Re, "error" | "PatternError") => Intrinsic::PatternError,
            (Self::Re, "compile") => Intrinsic::RegexCompile,
            (Self::Re, "search") => Intrinsic::RegexSearch,
            (Self::Re, "match") => Intrinsic::RegexMatchStart,
            (Self::Re, "fullmatch") => Intrinsic::RegexFullMatch,
            (Self::Re, "finditer") => Intrinsic::RegexFindIter,
            (Self::Re, "escape") => Intrinsic::RegexEscape,
            (Self::Re, "purge") => Intrinsic::RegexPurge,
            (Self::Re, "sub") => Intrinsic::RegexSub { counted: false },
            (Self::Re, "subn") => Intrinsic::RegexSub { counted: true },
            (Self::Re, "findall") => Intrinsic::RegexRuns { split: false },
            (Self::Re, "split") => Intrinsic::RegexRuns { split: true },
            (Self::Re, "DEBUG") => Intrinsic::REGEX_DEBUG,
            (Self::Re, "VERBOSE") => Intrinsic::RegexVerbose,
            (Self::Re, "IGNORECASE" | "I") => Intrinsic::RegexIgnoreCase,
            (Self::Re, "UNICODE") => Intrinsic::RegexUnicode,
            (Self::Re, "ASCII" | "A") => Intrinsic::RegexAscii,
            (Self::Re, "DOTALL" | "S") => Intrinsic::RegexDotAll,
            (Self::Re, "MULTILINE" | "M") => Intrinsic::RegexMultiline,
            (Self::Re, "Pattern") => Intrinsic::RegexPattern,
            (Self::Re, "Match") => Intrinsic::RegexMatch,
            (Self::Enum, "StrEnum") => Intrinsic::StrEnum,
            (Self::Enum, "IntEnum") => Intrinsic::IntEnum,
            (Self::Enum, "_simple_enum") => Intrinsic::SimpleEnum,
            (Self::Enum, "auto") => Intrinsic::EnumAuto,
            (Self::Collections | Self::CollectionsNative, "_count_elements") => {
                Intrinsic::CountElements
            }
            (Self::Collections | Self::CollectionsNative, "defaultdict") => Intrinsic::DefaultDict,
            (Self::Collections | Self::CollectionsNative, "deque") => Intrinsic::Deque,
            (Self::Collections | Self::CollectionsNative, "_deque_iterator") => {
                Intrinsic::Named("collections._deque_iterator")
            }
            (Self::CollectionsNative, "_deque_reverse_iterator") => {
                Intrinsic::Named("_collections._deque_reverse_iterator")
            }
            (Self::Collections, "ChainMap") => Intrinsic::ChainMap,
            (Self::Collections | Self::CollectionsNative, "OrderedDict") => Intrinsic::OrderedDict,
            (Self::Collections, "namedtuple") => Intrinsic::NamedTuple,
            (Self::Collections, "Counter") => Intrinsic::Counter,
            (Self::OperatorNative, "_compare_digest") => {
                Intrinsic::Named("_operator._compare_digest")
            }
            (Self::Operator | Self::OperatorNative, "add" | "__add__") => {
                Intrinsic::Named("operator.add")
            }
            (Self::Operator | Self::OperatorNative, "is_") => Intrinsic::Named("operator.is_"),
            (Self::Operator | Self::OperatorNative, "is_not") => {
                Intrinsic::Named("operator.is_not")
            }
            (Self::Operator, "attrgetter") => Intrinsic::AttrGetter,
            (Self::Operator, "itemgetter") => Intrinsic::Named("operator.itemgetter"),
            (Self::Operator | Self::OperatorNative, "methodcaller") => {
                Intrinsic::Named("operator.methodcaller")
            }
            (Self::Operator, "length_hint") => Intrinsic::LengthHint,
            (Self::Operator | Self::OperatorNative, "call") | (Self::Operator, "__call__") => {
                Intrinsic::OperatorCall
            }
            (Self::Operator | Self::OperatorNative, "not_") | (Self::Operator, "__not__") => {
                Intrinsic::OperatorNot
            }
            (Self::Gc, "is_finalized") => Intrinsic::Named("gc.is_finalized"),
            (Self::Gc, "is_tracked") => Intrinsic::Named("gc.is_tracked"),
            (Self::Math, "acos") => Intrinsic::MathAcos,
            (Self::Math, "acosh") => Intrinsic::Named("math.acosh"),
            (Self::Math, "asin") => Intrinsic::MathAsin,
            (Self::Math, "asinh") => Intrinsic::Named("math.asinh"),
            (Self::Math, "atan") => Intrinsic::MathAtan,
            (Self::Math, "atan2") => Intrinsic::Named("math.atan2"),
            (Self::Math, "atanh") => Intrinsic::Named("math.atanh"),
            (Self::Math, "cbrt") => Intrinsic::Named("math.cbrt"),
            (Self::Math, "ceil") => Intrinsic::Named("math.ceil"),
            (Self::Math, "floor") => Intrinsic::Named("math.floor"),
            (Self::Math, "trunc") => Intrinsic::Named("math.trunc"),
            (Self::Math, "gcd") => Intrinsic::Named("math.gcd"),
            (Self::Math, "isinf") => Intrinsic::Named("math.isinf"),
            (Self::Math, "isnan") => Intrinsic::Named("math.isnan"),
            (Self::Math, "isqrt") => Intrinsic::Named("math.isqrt"),
            (Self::Math, "log") => Intrinsic::Named("math.log"),
            (Self::Math, "modf") => Intrinsic::Named("math.modf"),
            (Self::Math, "perm") => Intrinsic::MathPerm,
            (Self::Math, "factorial") => Intrinsic::Named("math.factorial"),
            (Self::Math, "comb") => Intrinsic::Named("math.comb"),
            (Self::Math, "copysign") => Intrinsic::Named("math.copysign"),
            (Self::Codecs, "CodecInfo") => Intrinsic::Named("codecs.CodecInfo"),
            (Self::Contextlib, "redirect_stdout") => Intrinsic::Named("contextlib.redirect_stdout"),
            (Self::Contextlib, "ContextDecorator") => {
                Intrinsic::Named("contextlib.ContextDecorator")
            }
            (Self::Math, "cos") => Intrinsic::Named("math.cos"),
            (Self::Math, "cosh") => Intrinsic::Named("math.cosh"),
            (Self::Math, "degrees") => Intrinsic::MathDegrees,
            (Self::Math, "fmod") => Intrinsic::MathFmod,
            (Self::Math, "radians") => Intrinsic::MathRadians,
            (Self::Math, "erfc") => Intrinsic::MathErfc,
            (Self::Math, "exp") => Intrinsic::Named("math.exp"),
            (Self::Math, "exp2") => Intrinsic::Named("math.exp2"),
            (Self::Math, "expm1") => Intrinsic::Named("math.expm1"),
            (Self::Math, "fabs") => Intrinsic::Named("math.fabs"),
            (Self::Math, "fma") => Intrinsic::Named("math.fma"),
            (Self::Math, "frexp") => Intrinsic::Named("math.frexp"),
            (Self::Math, "fsum") => Intrinsic::Named("math.fsum"),
            (Self::Math, "gamma") => Intrinsic::Named("math.gamma"),
            (Self::Math, "dist") => Intrinsic::Named("math.dist"),
            (Self::Math, "erf") => Intrinsic::Named("math.erf"),
            (Self::Math, "hypot") => Intrinsic::Named("math.hypot"),
            (Self::Math, "isclose") => Intrinsic::Named("math.isclose"),
            (Self::Math, "isfinite") => Intrinsic::Named("math.isfinite"),
            (Self::Math, "lcm") => Intrinsic::Named("math.lcm"),
            (Self::Math, "log10") => Intrinsic::MathLog10,
            (Self::Math, "log1p") => Intrinsic::Named("math.log1p"),
            (Self::Math, "log2") => Intrinsic::Named("math.log2"),
            (Self::Math, "ldexp") => Intrinsic::Named("math.ldexp"),
            (Self::Math, "lgamma") => Intrinsic::Named("math.lgamma"),
            (Self::Math, "nextafter") => Intrinsic::Named("math.nextafter"),
            (Self::Math, "pow") => Intrinsic::Named("math.pow"),
            (Self::Math, "prod") => Intrinsic::Named("math.prod"),
            (Self::Math, "sumprod") => Intrinsic::Named("math.sumprod"),
            (Self::Math, "remainder") => Intrinsic::Named("math.remainder"),
            (Self::Math, "sin") => Intrinsic::Named("math.sin"),
            (Self::Math, "sinh") => Intrinsic::Named("math.sinh"),
            (Self::Math, "sqrt") => Intrinsic::Named("math.sqrt"),
            (Self::Math, "tan") => Intrinsic::Named("math.tan"),
            (Self::Math, "tanh") => Intrinsic::Named("math.tanh"),
            (Self::Math, "ulp") => Intrinsic::Named("math.ulp"),
            (Self::Math, "pi") => Intrinsic::Named("math.pi"),
            (Self::Math, "e") => Intrinsic::Named("math.e"),
            (Self::Math, "tau") => Intrinsic::Named("math.tau"),
            (Self::Math, "inf") => Intrinsic::Named("math.inf"),
            (Self::Math, "nan") => Intrinsic::Named("math.nan"),
            (Self::Copy, "copy") => Intrinsic::ShallowCopy,
            (Self::Copy, "deepcopy") => Intrinsic::DeepCopy,
            (Self::Copy, "replace") => Intrinsic::CopyReplace,
            (Self::Itertools, "batched") => Intrinsic::Batched,
            (Self::Itertools, "zip_longest") => Intrinsic::ZipLongest,
            (Self::Itertools, "product") => {
                Intrinsic::Combinatorial(crate::ir::Combinatorial::Product)
            }
            (Self::Itertools, "permutations") => {
                Intrinsic::Combinatorial(crate::ir::Combinatorial::Permutations)
            }
            (Self::Itertools, "combinations") => {
                Intrinsic::Combinatorial(crate::ir::Combinatorial::Combinations)
            }
            (Self::Itertools, "combinations_with_replacement") => {
                Intrinsic::Combinatorial(crate::ir::Combinatorial::CombinationsWithReplacement)
            }
            (Self::Itertools, "accumulate") => Intrinsic::Named("itertools.accumulate"),
            (Self::Itertools, "count") => Intrinsic::Count,
            (Self::Itertools, "tee") => Intrinsic::Tee,
            (Self::Itertools, "islice") => Intrinsic::Islice,
            (Self::Itertools, "cycle") => Intrinsic::Cycle,
            (Self::Itertools, "repeat") => Intrinsic::Repeat,
            (Self::Itertools, "groupby") => Intrinsic::GroupBy,
            (Self::Itertools, "pairwise") => Intrinsic::LazyAdapter(Adapter::Pairwise),
            (Self::Itertools, "compress") => Intrinsic::LazyAdapter(Adapter::Compress),
            (Self::Itertools, "filterfalse") => Intrinsic::LazyAdapter(Adapter::FilterFalse),
            (Self::Itertools, "dropwhile") => Intrinsic::LazyAdapter(Adapter::DropWhile),
            (Self::Itertools, "takewhile") => Intrinsic::LazyAdapter(Adapter::TakeWhile),
            (Self::Itertools, "starmap") => Intrinsic::LazyAdapter(Adapter::StarMap),
            (Self::Itertools, "chain") => Intrinsic::Chain,
            (Self::CollectionsAbc, "Set") => Intrinsic::AbstractSet,
            (Self::Tomllib, "loads") => Intrinsic::TomllibLoads,
            (Self::Tomllib, "load") => Intrinsic::TomllibLoad,
            (Self::Tomllib, "TOMLDecodeError") => Intrinsic::TomlDecodeError,
            (Self::Zlib, "compressobj") => Intrinsic::Named("zlib.compressobj"),
            (Self::Zlib, "ZLIB_VERSION" | "ZLIB_RUNTIME_VERSION") => {
                Intrinsic::StringConstant(imre_ast::zlib::VERSION)
            }
            (Self::Lzma, "__all__") => Intrinsic::Named("lzma.__all__"),
            (Self::Lzma, "LZMACompressor") => Intrinsic::Named("lzma.LZMACompressor"),
            (Self::Lzma, "LZMADecompressor") => Intrinsic::Named("lzma.LZMADecompressor"),
            (Self::Lzma, "LZMAError") => Intrinsic::Named("lzma.LZMAError"),
            (Self::Lzma, "LZMAFile") => Intrinsic::Named("lzma.LZMAFile"),
            (Self::Lzma, "compress") => Intrinsic::Named("lzma.compress"),
            (Self::Lzma, "decompress") => Intrinsic::Named("lzma.decompress"),
            (Self::Lzma, "is_check_supported") => Intrinsic::Named("lzma.is_check_supported"),
            (Self::Lzma, "open") => Intrinsic::Named("lzma.open"),
            (Self::Lzma, "_decode_filter_properties") => {
                Intrinsic::Named("lzma._decode_filter_properties")
            }
            (Self::Lzma, "_encode_filter_properties") => {
                Intrinsic::Named("lzma._encode_filter_properties")
            }
            (Self::Zlib, "decompressobj") => Intrinsic::Named("zlib.decompressobj"),
            (Self::Zlib, "error") => Intrinsic::ZlibError,
            (Self::Zlib, "adler32") => Intrinsic::Adler32,
            (Self::ImreJson, "decode") => Intrinsic::JsonDecode,
            (Self::Json, "loads") => Intrinsic::JsonLoads,
            (Self::Json | Self::JsonDecoder, "JSONDecoder") => Intrinsic::JsonDecoderClass,
            (Self::Json | Self::JsonEncoder, "JSONEncoder") => Intrinsic::JsonEncoderClass,
            (Self::Json, "load") => Intrinsic::JsonLoad,
            (Self::Json, "dumps") => Intrinsic::JsonDumps,
            (Self::Json, "dump") => Intrinsic::JsonDump,
            (Self::Json | Self::JsonDecoder, "JSONDecodeError") => Intrinsic::JsonDecodeError,
            (Self::ImreJson, "encode") => Intrinsic::JsonEncode,
            (Self::ImreToml, "decode") => Intrinsic::TomlDecode,
            (Self::Imre, "struct") => Intrinsic::Struct,
            (Self::Dataclasses, "dataclass") => Intrinsic::Dataclass,
            (Self::Dataclasses, "field") => Intrinsic::DATACLASS_FIELD,
            (Self::Dataclasses, "fields") => Intrinsic::Named("dataclasses.fields"),
            (Self::Dataclasses, "asdict") => Intrinsic::AsDict,
            (Self::Dataclasses, "replace") => Intrinsic::Named("dataclasses.replace"),
            (Self::Dataclasses, "KW_ONLY") => Intrinsic::Named("dataclasses.KW_ONLY"),
            (Self::Pathlib, "Path" | "PosixPath") => Intrinsic::Path,
            (Self::Pathlib, "PurePath" | "PurePosixPath") => {
                Intrinsic::PurePath(crate::ir::PathFlavor::Posix)
            }
            (Self::Pathlib, "PureWindowsPath") => {
                Intrinsic::PurePath(crate::ir::PathFlavor::Windows)
            }
            (Self::Random, "shuffle") => Intrinsic::Random(crate::ir::RandomOperation::Shuffle),
            (Self::Random, "randbytes") => Intrinsic::Named("random.randbytes"),
            (Self::Random, "sample") => Intrinsic::Named("random.sample"),
            (Self::Random, "Random") => Intrinsic::Named("random.Random"),
            (Self::Random, "uniform") => Intrinsic::Named("random.uniform"),
            (Self::Random, "expovariate") => Intrinsic::Named("random.expovariate"),
            (Self::Random, "gauss") => Intrinsic::Named("random.gauss"),
            (Self::Random, "choices") => Intrinsic::Named("random.choices"),
            (Self::Random, "choice") => Intrinsic::RandomChoice { secure: false },
            (Self::Secrets, "choice") => Intrinsic::RandomChoice { secure: true },
            (Self::Random, "seed") => Intrinsic::Random(crate::ir::RandomOperation::Seed),
            (Self::Random, "random") => Intrinsic::Random(crate::ir::RandomOperation::Float),
            (Self::Random, "getrandbits") => Intrinsic::Random(crate::ir::RandomOperation::Bits),
            (Self::Random, "randint") => Intrinsic::Random(crate::ir::RandomOperation::Randint),
            (Self::Random, "randrange") => Intrinsic::Random(crate::ir::RandomOperation::Randrange),
            (Self::Shutil, "rmtree") => Intrinsic::RmTree,
            (Self::Shutil, "copytree") => Intrinsic::CopyTree,
            (Self::Shutil, "move") => Intrinsic::Move,
            (Self::Shutil, "_destinsrc") => Intrinsic::DestInSrc,
            (Self::Shutil, "ignore_patterns") => Intrinsic::IgnorePatterns,
            (Self::Shutil, "disk_usage") => Intrinsic::DiskUsage,
            (Self::Shutil, "get_terminal_size") => Intrinsic::Named("shutil.get_terminal_size"),
            (Self::Shutil, "which") => Intrinsic::Which,
            (Self::Shutil, "copyfile") => Intrinsic::Copy(CopyOperation::File),
            (Self::Shutil, "copymode") => Intrinsic::Copy(CopyOperation::Mode),
            (Self::Shutil, "copystat") => Intrinsic::Copy(CopyOperation::Stat),
            (Self::Shutil, "_copyxattr") => Intrinsic::Copy(CopyOperation::Xattr),
            (Self::Shutil, "copy") => Intrinsic::Copy(CopyOperation::Copy),
            (Self::Shutil, "copy2") => Intrinsic::Copy(CopyOperation::Copy2),
            (Self::Shutil, "Error") => Intrinsic::ShutilError,
            (Self::Shutil, "SameFileError") => Intrinsic::SameFileError,
            (Self::Shutil, "SpecialFileError") => Intrinsic::SpecialFileError,
            (Self::Tempfile, "TemporaryDirectory") => Intrinsic::TemporaryDirectory,
            (Self::Tempfile, "TemporaryFile") => Intrinsic::TemporaryFile,
            (Self::Subprocess, "STDOUT") => Intrinsic::SubprocessStdout,
            (Self::Subprocess, "Popen") => Intrinsic::Popen,
            (Self::Subprocess, "_active") => Intrinsic::PopenActive,
            (Self::Subprocess, "_cleanup") => Intrinsic::PopenCleanup,
            (Self::Subprocess, "_PopenSelector") => Intrinsic::PopenSelector,
            (Self::Selectors, "SelectSelector") => Intrinsic::SelectorClass(true),
            (Self::Selectors, "PollSelector") => Intrinsic::SelectorClass(false),
            (Self::Subprocess, "run") => Intrinsic::SubprocessRun,
            (Self::Subprocess, "call") => Intrinsic::SubprocessCall,
            (Self::Subprocess, "check_call") => Intrinsic::SubprocessCheckCall,
            (Self::Subprocess, "list2cmdline") => Intrinsic::SubprocessList2Cmdline,
            (Self::Subprocess, "CompletedProcess") => Intrinsic::CompletedProcess,
            (Self::Subprocess, "SubprocessError") => Intrinsic::SubprocessError,
            (Self::Subprocess, "CalledProcessError") => Intrinsic::CalledProcessError,
            (Self::Subprocess, "TimeoutExpired") => Intrinsic::TimeoutExpired,
            (Self::Posix, "_path_splitroot_ex") | (Self::PosixPath, "splitroot") => {
                Intrinsic::Named("posix._path_splitroot_ex")
            }
            (Self::Posix, name) => os::symbol(name)?,
            (Self::Os, "makedirs") if cfg!(unix) => Intrinsic::Makedirs,
            (Self::Os, "removedirs") if cfg!(unix) => Intrinsic::Named("os.removedirs"),
            (Self::Os, "execvp") if cfg!(target_os = "linux") => Intrinsic::Named("os.execvp"),
            (Self::Os, "execvpe") if cfg!(target_os = "linux") => Intrinsic::Named("os.execvpe"),
            (Self::Os, "_execvpe") if cfg!(target_os = "linux") => Intrinsic::Named("os._execvpe"),
            (Self::Os, "spawnv") if cfg!(target_os = "linux") => Intrinsic::Named("os.spawnv"),
            (Self::Os, "spawnve") if cfg!(target_os = "linux") => Intrinsic::Named("os.spawnve"),
            (Self::Os, "spawnvp") if cfg!(target_os = "linux") => Intrinsic::Named("os.spawnvp"),
            (Self::Os, "spawnvpe") if cfg!(target_os = "linux") => Intrinsic::Named("os.spawnvpe"),
            (Self::Os, "spawnl") if cfg!(target_os = "linux") => Intrinsic::Named("os.spawnl"),
            (Self::Os, "spawnle") if cfg!(target_os = "linux") => Intrinsic::Named("os.spawnle"),
            (Self::Os, "spawnlp") if cfg!(target_os = "linux") => Intrinsic::Named("os.spawnlp"),
            (Self::Os, "spawnlpe") if cfg!(target_os = "linux") => Intrinsic::Named("os.spawnlpe"),
            (Self::Os, "P_WAIT") if cfg!(target_os = "linux") => Intrinsic::IntConstant(0),
            (Self::Os, "P_NOWAIT" | "P_NOWAITO") if cfg!(target_os = "linux") => {
                Intrinsic::IntConstant(1)
            }
            (Self::Os, "process_cpu_count") if cfg!(target_os = "linux") => {
                Intrinsic::Named("os.process_cpu_count")
            }
            (Self::Os, "listdir") if cfg!(unix) => Intrinsic::Named("os.listdir"),
            (Self::Os, "walk") if cfg!(unix) => Intrinsic::Named("os.walk"),
            (Self::Os, "fwalk") if cfg!(unix) => Intrinsic::Named("os.fwalk"),
            (Self::Os, "F_OK") => Intrinsic::AccessMode(0),
            (Self::Os, "X_OK") => Intrinsic::AccessMode(1),
            (Self::Os, "W_OK") => Intrinsic::AccessMode(2),
            (Self::Os, "R_OK") => Intrinsic::AccessMode(4),
            (Self::Os, "supports_dir_fd") if cfg!(unix) => Intrinsic::Named("os.supports_dir_fd"),
            (Self::Os, "supports_fd") if cfg!(unix) => Intrinsic::Named("os.supports_fd"),
            (Self::Os, "supports_follow_symlinks") if cfg!(unix) => {
                Intrinsic::Named("os.supports_follow_symlinks")
            }
            (Self::Os, "supports_effective_ids") if cfg!(unix) => {
                Intrinsic::Named("os.supports_effective_ids")
            }
            (Self::Os, "environ") => Intrinsic::Environ,
            (Self::Os, "environb") if cfg!(unix) => Intrinsic::EnvironBytes,
            (Self::Os, "supports_bytes_environ") => Intrinsic::BoolConstant(cfg!(unix)),
            (Self::Os, "getenv") => Intrinsic::GetEnv,
            (Self::Os, "getenvb") if cfg!(unix) => Intrinsic::Named("os.getenvb"),
            (Self::Os, "getcwd") => Intrinsic::GetCwd { bytes: false },
            (Self::Os, "getcwdb") if cfg!(unix) => Intrinsic::GetCwd { bytes: true },
            (Self::Os, "PathLike") => Intrinsic::NominalClass("os.PathLike"),
            (Self::Os, "fspath") => Intrinsic::FsPath,
            (Self::Os, "_fspath") if cfg!(unix) => Intrinsic::Named("os._fspath"),
            (Self::Os, "fsdecode") => Intrinsic::FsDecode,
            (Self::Os, "fsencode") => Intrinsic::FsEncode,
            (Self::PosixPath, "normcase") => Intrinsic::PosixNormcase,
            (Self::Os, "devnull") => Intrinsic::StringConstant("/dev/null"),
            (Self::Os | Self::OsPath | Self::PosixPath, "extsep") => Intrinsic::StringConstant("."),
            (Self::Os | Self::OsPath | Self::PosixPath, "pardir") => {
                Intrinsic::StringConstant("..")
            }
            (Self::GenericPath | Self::PosixPath, "exists") => Intrinsic::OsPathExists,
            (Self::GenericPath | Self::PosixPath, "isfile") => {
                Intrinsic::PosixPath(PosixPathOperation::IsFile)
            }
            (Self::GenericPath | Self::PosixPath, "isdir") => {
                Intrinsic::PosixPath(PosixPathOperation::IsDir)
            }
            (Self::PosixPath, "commonpath") => Intrinsic::PosixPath(PosixPathOperation::Commonpath),
            (Self::PosixPath, "join") => Intrinsic::PosixPath(PosixPathOperation::Join),
            (Self::PosixPath, "basename") => Intrinsic::PosixPath(PosixPathOperation::Basename),
            (Self::PosixPath, "expanduser") => Intrinsic::PosixPath(PosixPathOperation::ExpandUser),
            (Self::PosixPath, "expandvars") => Intrinsic::PosixPath(PosixPathOperation::ExpandVars),
            (Self::PosixPath, "dirname") => Intrinsic::PosixPath(PosixPathOperation::Dirname),
            (Self::PosixPath, "split") => Intrinsic::PosixPath(PosixPathOperation::Split),
            (Self::PosixPath, "splitext") => Intrinsic::PosixPath(PosixPathOperation::Splitext),
            (Self::PosixPath, "normpath") => Intrinsic::PosixPath(PosixPathOperation::Normpath),
            (Self::PosixPath, "relpath") => Intrinsic::PosixPath(PosixPathOperation::Relpath),
            (Self::PosixPath, "realpath") => Intrinsic::PosixPath(PosixPathOperation::Realpath),
            (Self::PosixPath, "abspath") => Intrinsic::PosixPath(PosixPathOperation::Abspath),
            (Self::UrllibRobotParser, "RobotFileParser") => {
                Intrinsic::Named("urllib.robotparser.RobotFileParser")
            }
            (Self::UrllibRequest, "OpenerDirector") => {
                Intrinsic::Named("urllib.request.OpenerDirector")
            }
            (Self::UrllibRequest, "HTTPPasswordMgr") => {
                Intrinsic::Named("urllib.request.HTTPPasswordMgr")
            }
            (Self::UrllibRequest, "HTTPPasswordMgrWithDefaultRealm") => {
                Intrinsic::Named("urllib.request.HTTPPasswordMgrWithDefaultRealm")
            }
            (Self::UrllibRequest, "HTTPPasswordMgrWithPriorAuth") => {
                Intrinsic::Named("urllib.request.HTTPPasswordMgrWithPriorAuth")
            }
            (Self::UrllibRequest, "AbstractBasicAuthHandler") => {
                Intrinsic::Named("urllib.request.AbstractBasicAuthHandler")
            }
            (Self::UrllibRequest, "HTTPBasicAuthHandler") => {
                Intrinsic::Named("urllib.request.HTTPBasicAuthHandler")
            }
            (Self::UrllibRequest, "ProxyBasicAuthHandler") => {
                Intrinsic::Named("urllib.request.ProxyBasicAuthHandler")
            }
            (Self::UrllibRequest, "AbstractDigestAuthHandler") => {
                Intrinsic::Named("urllib.request.AbstractDigestAuthHandler")
            }
            (Self::UrllibRequest, "HTTPCookieProcessor") => {
                Intrinsic::Named("urllib.request.HTTPCookieProcessor")
            }
            (Self::UrllibRequest, "ProxyHandler") => {
                Intrinsic::Named("urllib.request.ProxyHandler")
            }
            (Self::UrllibRequest, "ProxyDigestAuthHandler") => {
                Intrinsic::Named("urllib.request.ProxyDigestAuthHandler")
            }
            (Self::UrllibRequest, "HTTPDigestAuthHandler") => {
                Intrinsic::Named("urllib.request.HTTPDigestAuthHandler")
            }
            (Self::UrllibRequest, "Request") => Intrinsic::Named("urllib.request.Request"),
            (Self::UrllibRequest, "pathname2url") => {
                Intrinsic::Named("urllib.request.pathname2url")
            }
            (Self::UrllibRequest, "urlopen") => Intrinsic::Named("urllib.request.urlopen"),
            (Self::UrllibRequest, "urlretrieve") => Intrinsic::Named("urllib.request.urlretrieve"),
            (Self::UrllibRequest, "urlcleanup") => Intrinsic::Named("urllib.request.urlcleanup"),
            (Self::UrllibRequest, "build_opener") => {
                Intrinsic::Named("urllib.request.build_opener")
            }
            (Self::UrllibRequest, "_parse_proxy") => {
                Intrinsic::Named("urllib.request._parse_proxy")
            }
            (Self::UrllibRequest, "_proxy_bypass_macosx_sysconf") => {
                Intrinsic::Named("urllib.request._proxy_bypass_macosx_sysconf")
            }
            (Self::UrllibRequest, "_proxy_bypass_winreg_override") => {
                Intrinsic::Named("urllib.request._proxy_bypass_winreg_override")
            }
            (Self::UrllibRequest, "install_opener") => {
                Intrinsic::Named("urllib.request.install_opener")
            }
            (Self::UrllibParse, "quote") => Intrinsic::Quote,
            (Self::UrllibParse, "quote_from_bytes") => Intrinsic::QuoteFromBytes,
            (Self::UrllibParse, "quote_plus") => Intrinsic::QuotePlus,
            (Self::UrllibParse, "urlencode") => Intrinsic::UrlEncode,
            (Self::UrllibParse, "unquote") => Intrinsic::Unquote,
            (Self::EmailUtils, "parsedate_to_datetime") => Intrinsic::EmailParseDate,
            (Self::EmailUtils, "format_datetime") => Intrinsic::EmailFormatDateTime,
            (Self::Email, "message_from_bytes") => Intrinsic::Named("email.message_from_bytes"),
            (Self::Email, "message_from_string") => Intrinsic::Named("email.message_from_string"),
            (Self::Email, "message_from_binary_file") => {
                Intrinsic::Named("email.message_from_binary_file")
            }
            (Self::EmailFeedParser, "FeedParser") => {
                Intrinsic::Named("email.feedparser.FeedParser")
            }
            (Self::EmailParser, "FeedParser") => Intrinsic::Named("email.parser.FeedParser"),
            (Self::EmailParser, "Parser") => Intrinsic::Named("email.parser.Parser"),
            (Self::EmailUtils, "formatdate") => Intrinsic::EmailFormatDate,
            (Self::UrllibParse, "urljoin") => Intrinsic::UrlJoin,
            (Self::UrllibParse, "parse_qs") => Intrinsic::ParseQuery { grouped: true },
            (Self::UrllibParse, "parse_qsl") => Intrinsic::ParseQuery { grouped: false },
            (Self::UrllibParse, "urlsplit") => Intrinsic::UrlSplit,
            (Self::UrllibParse, "urlunsplit") => Intrinsic::UrlUnsplit,
            (Self::UrllibParse, "SplitResult") => Intrinsic::SplitResult { bytes: false },
            (Self::UrllibParse, "SplitResultBytes") => Intrinsic::SplitResult { bytes: true },
            _ => {
                return None.or_else(|| declarations::symbol(self, name));
            }
        };
        Some(Binding::Intrinsic(symbol))
    }
}

// Aliases are stored on their defining SourceModule, which already owns
// the parse. Keep a revision-local row key and resolve only on demand.
type AliasExpr = ty_python_core::ast_node_ref::AstNodeRef<ast::kind::Expr>;
pub(crate) enum TypeAlias {
    Expression(AliasExpr),
    NewType(AliasExpr),
    /// A PEP 695 declaration. The checked initializer creates the lazy alias object.
    Declaration(usize),
}

impl TypeAlias {
    pub(crate) fn annotation_value<'a>(
        &'a self,
        module: &'a SourceModule,
    ) -> Option<ast::Expr<'a>> {
        match self {
            Self::Expression(value) | Self::NewType(value) => Some(value.node(&module.parsed)),
            Self::Declaration(statement) => {
                let declaration = module
                    .parsed
                    .syntax()
                    .body()
                    .at(*statement)
                    .as_type_alias_stmt()?;
                declaration
                    .type_params()
                    .is_none()
                    .then_some(declaration.value())
            }
        }
    }
}

pub(crate) struct SourceModule {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) source: Source,
    doctest_documents: std::sync::OnceLock<Vec<doctest::Docstring>>,
    // Computed only when a dead suite declares otherwise unseen locals.
    name_extents: std::sync::OnceLock<HashMap<Name, TextRange>>,
    pub(crate) bundled: bool,
    /// The entry imports this source only for its initialization effects.
    pub(crate) initializer_only: bool,
    pub(crate) unread_imports: HashSet<TextRange>,
    pub(crate) parsed: ParsedModuleRef,
    pub(crate) bindings: HashMap<String, Binding>,
    type_bindings: HashMap<String, Binding>,
    /// First checked import site for each selected intrinsic child.
    imported_children: HashMap<IntrinsicModule, (Name, TextSize)>,
    local_static_imports: Vec<LocalStaticImport>,
    absent_imports: HashMap<TextRange, (String, TextRange)>,
    absent_types: HashMap<String, (String, TextRange)>,
    pub(crate) aliases: Vec<TypeAlias>,
    /// Decorated declarations register their original function at module initialization.
    pub(crate) overloads: HashSet<usize>,
    /// Class sites where the module's struct decorator requires native value storage.
    pub(crate) value_structs: HashSet<TextSize>,
    pub(crate) type_guards: Vec<usize>,
    /// Entry bindings and guards that run during initialization, before later definitions.
    pub(crate) entry_globals: Vec<usize>,
    /// First physical binding of each mutable module value.
    pub(crate) rebound_values: HashSet<usize>,
    /// Implicit path probes keyed by the importing statement.
    pub(crate) path_probes: HashMap<usize, DefinitionId>,
    /// Imports and fixed tuple members stored in source order, keyed by statement.
    pub(crate) snapshots: HashMap<usize, ModuleSnapshot>,
    /// Executable entry statements, or inactive main guards that still require checking.
    pub(crate) executable: Vec<usize>,
    pub(crate) is_package: bool,
    search_roots: SearchRoots,
    /// A rebuilt module is declared by a .pyi beside its platform-specific archive.
    pub(crate) archive: Option<NativeArchive>,
}

pub(crate) fn immutable_loader_binding(name: &str) -> String {
    format!("native modules cannot change {name}")
}

impl SourceModule {
    /// A conservative lexical check for skipping a dead assignment. A
    /// reference in *any* other scope is enough to decline the proof.
    /// Use parsed identifiers so Unicode spellings share the same key.
    pub(crate) fn name_confined_to(&self, name: &str, region: TextRange) -> bool {
        use ast::visitor::{Visitor, walk_expr};
        struct Extents(HashMap<Name, TextRange>);
        impl<'a> Visitor<'a> for Extents {
            fn visit_expr(&mut self, expr: ast::Expr<'a>) {
                if let ast::ExprKind::Name(id) = expr.classify() {
                    self.0
                        .entry(id.id().into())
                        .and_modify(|range| {
                            *range = TextRange::new(
                                range.start().min(id.start()),
                                range.end().max(id.end()),
                            );
                        })
                        .or_insert(id.range());
                } else {
                    walk_expr(self, expr.classify());
                }
            }
        }
        self.name_extents
            .get_or_init(|| {
                let mut extents = Extents(HashMap::new());
                extents.visit_body(self.parsed.suite());
                extents.0
            })
            .get(name)
            .is_some_and(|&range| region.contains_range(range))
    }

    /// Only imports the loader proved are fixed local bindings can appear
    /// before an instance has been fully initialized.
    pub(crate) fn static_import_target(&self, stmt: ast::Stmt<'_>) -> Option<&str> {
        self.static_import(stmt).map(|import| import.name.as_str())
    }

    fn static_import(&self, stmt: ast::Stmt<'_>) -> Option<&LocalStaticImport> {
        if !matches!(
            stmt.classify(),
            ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_)
        ) {
            return None;
        }
        self.local_static_imports
            .iter()
            .find(|i| i.initialized == stmt.end())
    }

    pub(crate) fn fixed_loader_binding(&self, name: &str) -> bool {
        matches!(name, "__builtins__" | "__name__" | "__spec__")
            || self.is_package && name == "__path__"
    }

    /// A Python file with a checked body, including files in installed
    /// packages. Bundled providers and native stubs have separate contracts.
    pub(crate) fn is_python_source(&self) -> bool {
        !self.bundled
            && self.archive.is_none()
            && matches!(self.search_roots, SearchRoots::Single(_))
    }

    pub(crate) fn is_program_source(&self) -> bool {
        self.is_python_source() && matches!(self.search_roots, SearchRoots::Single(0))
    }

    pub(crate) fn checks_source_contracts(&self) -> bool {
        self.is_program_source()
    }
}

pub(crate) struct NativeArchive {
    path: PathBuf,
    pub(crate) identity: PathBuf,
}

enum SearchRoots {
    Single(usize),
    Namespace(Vec<usize>),
}

impl SearchRoots {
    fn contains(&self, index: usize) -> bool {
        match self {
            Self::Single(root) => *root == index,
            Self::Namespace(roots) => roots.contains(&index),
        }
    }
}

fn spec_parent(attr: ast::ExprAttribute<'_>) -> bool {
    attr.attr().as_str() == "parent"
        && attr
            .value()
            .as_name_expr()
            .is_some_and(|name| name.id() == "__spec__")
}

impl SourceModule {
    /// A source import creates its spec before executing any statements.
    /// Each leaf must be a string whose value needs no later binding. Keep
    /// ordinary evaluation and insertion in the original startup segment.
    fn package_strings(&self, value: ast::Expr<'_>) -> bool {
        if self.bindings.contains_key("__spec__") {
            return false;
        }
        let part = |item: ast::Expr<'_>| match item.classify() {
            ast::ExprKind::StringLiteral(_) => true,
            ast::ExprKind::Attribute(attr) => spec_parent(attr),
            ast::ExprKind::FString(s) => s.value().elements().all(|element| {
                element.as_interpolation().is_none_or(|field| {
                    field.conversion() == ast::ConversionFlag::None
                        && field.debug_text().is_none()
                        && field.format_spec().is_none()
                        && field
                            .expression()
                            .as_attribute_expr()
                            .is_some_and(spec_parent)
                })
            }),
            _ => false,
        };
        match value.classify() {
            ast::ExprKind::List(items) => items.elts().iter().all(part),
            ast::ExprKind::Tuple(items) => items.elts().iter().all(part),
            ast::ExprKind::Set(items) => items.elts().iter().all(part),
            _ => part(value),
        }
    }

    /// Only a direct, unshadowed module initializer can use this fixed view.
    pub(crate) fn reads_spec_parent(&self, attr: ast::ExprAttribute<'_>) -> bool {
        spec_parent(attr)
            && self.parsed.syntax().body().iter().any(|stmt| {
                stmt.range().contains_range(attr.range())
                    && value_name(stmt).is_some()
                    && module_value(stmt).is_some_and(|value| {
                        value.range().contains_range(attr.range()) && self.package_strings(value)
                    })
            })
    }

    /// Keep declarations interleaved with script locals in the entry frame.
    /// Even an erased declaration, such as a class alias, binds a name here.
    fn ordered_script(&self) -> Option<Range<usize>> {
        let first = *self.executable.first()?;
        let end = self.parsed.syntax().body().len();
        (first + self.executable.len() != end).then_some(first..end)
    }

    /// Code that runs after all declarations have executed.
    pub(crate) fn script(&self) -> ast::Suite<'_> {
        match (self.executable.first(), self.ordered_script()) {
            (Some(&first), None) => self.parsed.syntax().body().slice(first..),
            _ => Default::default(),
        }
    }

    pub(crate) fn function_binding(
        &self,
        owner: ModuleId,
        function: ast::StmtFunctionDef<'_>,
    ) -> Option<DefinitionId> {
        let Binding::Value(first) = *self.bindings.get(function.name().as_str())? else {
            return None;
        };
        (first.module == owner
            && self
                .parsed
                .syntax()
                .body()
                .at(first.statement)
                .is_function_def_stmt())
        .then_some(first)
    }

    // Only the leading docstring introduces a value binding without a written target.
    pub(crate) fn implicit_value_name(&self, statement: usize) -> Option<&'static str> {
        (statement == 0
            && crate::frontend::docstring_literal(self.parsed.syntax().body()).is_some())
        .then_some("__doc__")
    }

    pub(crate) fn value_name_at(&self, definition: DefinitionId) -> Option<&str> {
        let index = definition.statement;
        self.implicit_value_name(index)
            .or_else(|| value_name(self.parsed.syntax().body().at(index)))
            .or_else(|| {
                let statement = self.parsed.syntax().body().at(index);
                let name = if matches!(
                    self.snapshots.get(&index),
                    Some(ModuleSnapshot::ClassChoice(_))
                ) {
                    let import = statement.as_if_stmt()?.body().at(0).as_import_from_stmt()?;
                    let [alias] = import.names().as_array()?;
                    alias.asname().unwrap_or_else(|| alias.name()).as_str()
                } else {
                    branch_initializer(statement)?
                };
                (self.bindings.get(name) == Some(&Binding::Value(definition))).then_some(name)
            })
    }

    fn earlier_initializer(&self, module: ModuleId, expr: ast::Expr<'_>) -> Option<ast::Expr<'_>> {
        let name = expr.as_name_expr()?;
        let Binding::Value(id) = *self.bindings.get(name.id())? else {
            return None;
        };
        if id.module != module || self.rebound_values.contains(&id.statement) {
            return None;
        }
        let statement = self.parsed.syntax().body().get(id.statement)?;
        if statement.end() > expr.start() {
            return None;
        }
        module_value(statement)
    }

    fn local_value(&self, id: ModuleId, statement: ast::Stmt<'_>) -> Option<DefinitionId> {
        let name = write_target(statement)?.as_name_expr()?.id();
        let Binding::Value(first) = *self.bindings.get(name)? else {
            return None;
        };
        (first.module == id && self.value_name_at(first) == Some(name)).then_some(first)
    }

    pub(crate) fn rebound_target(
        &self,
        id: ModuleId,
        statement: ast::Stmt<'_>,
    ) -> Option<DefinitionId> {
        self.local_value(id, statement)
            .filter(|first| self.rebound_values.contains(&first.statement))
    }

    pub(crate) fn is_namespace(&self) -> bool {
        matches!(self.search_roots, SearchRoots::Namespace(_))
    }

    /// Bundled contexts whose enter returns the receiver and whose exit closes it.
    pub(crate) fn closes_context(&self, class: &str) -> bool {
        (self.is_bundled("selectors") && class == "PollSelector")
            || (self.is_bundled(TEMPFILE_SPOOL) && class == "SpooledTemporaryFile")
            || (self.is_bundled("http.client") && class == "HTTPResponse")
    }

    /// These annotation-only declarations receive immutable data from the checked resolver.
    pub(crate) fn import_config_slot<'a>(
        &self,
        statement: ast::Stmt<'a>,
    ) -> Option<(&'a str, Intrinsic)> {
        let ast::StmtKind::AnnAssign(declaration) = statement.classify() else {
            return None;
        };
        if declaration.value().is_some() {
            return None;
        }
        let name = value_name(statement)?;
        let slot = match name {
            "_filesystem_roots"
                if self.is_bundled("pkgutil") || self.is_bundled(METADATA_VERSION) =>
            {
                Intrinsic::StartupFilesystemRoots
            }
            "_module_suffixes" if self.is_bundled("pkgutil") => Intrinsic::ModuleSuffixes,
            _ => return None,
        };
        Some((name, slot))
    }

    /// Strict checking includes unused bundled functions. A POSIX
    /// path operation can be checked on text when no caller provides a
    /// layout. An actual call takes precedence, including bytes and custom
    /// path-like objects. Never supply a default for a user declaration.
    pub(crate) fn path_input_default(&self, function: &str) -> bool {
        self.is_bundled(PATH_METADATA)
            && matches!(
                function,
                "_get_sep" | "isabs" | "splitdrive" | "join" | "_check_arg_types"
            )
    }

    /// The public stub for this private fixed implementation, after import selection.
    pub(crate) fn implementation_stub(&self) -> Option<&'static str> {
        (self.is_bundled(TEXTWRAP_WRAPPER) || self.is_bundled(TEXTWRAP_FUNCTIONS))
            .then_some("stdlib/textwrap.pyi")
    }

    pub(crate) fn is_bundled(&self, name: &str) -> bool {
        self.bundled && self.name == name
    }

    /// Subclasses of these fixed-layout stdlib types can override their protocols.
    pub(crate) fn python_subclasses(&self) -> Option<&'static str> {
        match self.name.as_str() {
            CALENDAR_CLASSES if self.bundled => Some("calendar subclasses"),
            FRACTION_CLASS if self.bundled => Some("Fraction subclasses"),
            _ => None,
        }
    }

    fn import_child(&mut self, name: &str, module: IntrinsicModule, at: TextSize) {
        if name.contains('.') {
            self.imported_children
                .entry(module)
                .or_insert_with(|| (name.into(), at));
        } else if let Some(child) = importlib_child_name(module) {
            self.imported_children
                .entry(module)
                .or_insert_with(|| (Name::concat(&["importlib.", child]), at));
        }
    }

    fn imported_child(&self, child: IntrinsicModule, at: TextSize) -> Option<Binding> {
        let (_, first) = self.imported_children.get(&child)?;
        (*first <= at).then_some(Binding::IntrinsicModule(child))
    }

    fn source_attribute(
        &self,
        source: &SourceModule,
        attr: ast::ExprAttribute<'_>,
    ) -> Option<Binding> {
        let name = attr.attr().as_str();
        source.export(name).or_else(|| {
            if !source.bundled || !source.is_package {
                return None;
            }
            let root = IntrinsicModule::named(&source.name)?;
            let child = if root == IntrinsicModule::Importlib {
                importlib_child(name)?
            } else {
                let Binding::IntrinsicModule(child) = root.symbol(name)? else {
                    return None;
                };
                child
            };
            self.imported_child(child, attr.start())
        })
    }

    /// A type-only import in a native stub does not add a member to the C module.
    fn export(&self, name: &str) -> Option<Binding> {
        if self.is_bundled("dataclasses") && name == "MISSING" {
            // The module initializer constructs the object captured by field defaults.
            return Some(Binding::Intrinsic(Intrinsic::Named("dataclasses.MISSING")));
        }
        if self.is_bundled("uuid") {
            let export = match name {
                "uuid1" => Some("uuid.uuid1"),
                "uuid3" => Some("uuid.uuid3"),
                "uuid4" => Some("uuid.uuid4"),
                "uuid5" => Some("uuid.uuid5"),
                "uuid6" => Some("uuid.uuid6"),
                "uuid7" => Some("uuid.uuid7"),
                "uuid8" => Some("uuid.uuid8"),
                "NAMESPACE_DNS" => Some("uuid.NAMESPACE_DNS"),
                "NAMESPACE_URL" => Some("uuid.NAMESPACE_URL"),
                "NAMESPACE_OID" => Some("uuid.NAMESPACE_OID"),
                "NAMESPACE_X500" => Some("uuid.NAMESPACE_X500"),
                _ => None,
            };
            if let Some(export) = export {
                return Some(Binding::Intrinsic(Intrinsic::Named(export)));
            }
        }
        if self.is_bundled("pkgutil") {
            let export = match name {
                "get_data" => Some("pkgutil.get_data"),
                "resolve_name" => Some("pkgutil.resolve_name"),
                _ => None,
            };
            if let Some(export) = export {
                return Some(Binding::Intrinsic(Intrinsic::Named(export)));
            }
        }
        if self.is_bundled("platform") {
            let export = match name {
                "machine" if cfg!(unix) => Some(Intrinsic::PlatformText("imre_platform_machine")),
                "release" if cfg!(unix) => Some(Intrinsic::PlatformText("imre_platform_release")),
                "system" if cfg!(unix) => Some(Intrinsic::PlatformText("imre_platform_system")),
                "version" if cfg!(unix) => Some(Intrinsic::PlatformText("imre_platform_version")),
                "libc_ver" if cfg!(unix) => Some(Intrinsic::PlatformLibcVer),
                "mac_ver" if cfg!(unix) => Some(Intrinsic::PlatformMacVer),
                "win32_is_iot" => Some(Intrinsic::Named("platform.win32_is_iot")),
                _ => None,
            };
            if let Some(export) = export {
                return Some(Binding::Intrinsic(export));
            }
        }
        if self.is_bundled("doctest") {
            let export = match name {
                "DocFileCase" => Some("doctest.DocFileCase"),
                "DocFileTest" => Some("doctest.DocFileTest"),
                "DocFileSuite" => Some("doctest.DocFileSuite"),
                _ => None,
            };
            if let Some(export) = export {
                return Some(Binding::Intrinsic(Intrinsic::Named(export)));
            }
        }
        if self.is_bundled("unittest") {
            if name == "IsolatedAsyncioTestCase" {
                return Some(Binding::Intrinsic(Intrinsic::Named(
                    "unittest.IsolatedAsyncioTestCase",
                )));
            }
            let export = match name {
                "installHandler" => Some("unittest.installHandler"),
                "removeHandler" => Some("unittest.removeHandler"),
                "registerResult" => Some("unittest.registerResult"),
                "removeResult" => Some("unittest.removeResult"),
                _ => None,
            };
            if let Some(export) = export {
                return Some(Binding::Intrinsic(Intrinsic::Named(export)));
            }
        }
        let binding = *self.bindings.get(name)?;
        if binding == Binding::Intrinsic(Intrinsic::ZipImportIndex) {
            return None;
        }
        (self.archive.is_none() || matches!(binding, Binding::Definition(_))).then_some(binding)
    }

    pub(crate) fn diagnostic(&self, node: &impl Ranged, message: &str) -> Report {
        Report::at(&self.source, node, message).with_path(&self.path)
    }

    pub(crate) fn error(&self, node: &impl Ranged, message: &str) -> String {
        self.diagnostic(node, message).to_string()
    }
}

pub(crate) struct SourceGraph {
    /// Same executable target used by declaration selection and constant guards.
    target_platform: Option<&'static str>,
    pub(crate) decorated_functions: HashSet<DefinitionId>,
    pub(crate) open_literal_domains: std::sync::OnceLock<HashSet<(ModuleId, usize)>>,
    /// Fixed at graph construction, in the checked resolver's search order.
    pub(crate) filesystem_roots: Box<[PathBuf]>,
    pub(crate) command_path_count: usize,
    pub(crate) command_startup: Option<(crate::CommandFlags, String)>,
    pub(crate) python_layout: Option<Arc<imre_ast::layout::InterpreterLayout>>,
    pub(crate) virtual_command: bool,
    pub(crate) plain_native: bool,
    pub(crate) policy: crate::OptimizationPolicy,
    pub(crate) empty_keywords: empty_keywords::EmptyKeywords,
    pub(crate) keyword_bounds: keyword_bounds::KeywordBounds,
    /// Import proofs belong to source resolution and survive representation changes.
    checked_builtin_imports: Vec<(ModuleId, TextRange)>,
    checked_diagnostics: std::cell::RefCell<Vec<Vec<CheckedDiagnostic>>>,
    /// Mutation sites per lexical scope, computed only on encountering a JSON parse.
    pub(crate) mutable_json: std::cell::RefCell<HashMap<(ModuleId, TextRange), HashSet<TextRange>>>,
    pub(crate) entry_profile: entry_profile::Profile,
    pub(crate) mutable_builtin_len: bool,
    reachable: Option<Arc<reachability::Reachable>>,
    pub(crate) inputs: crate::SourceInputs,
    pub(crate) session: Session,
    pub(crate) modules: Vec<SourceModule>,
    by_name: HashMap<String, ModuleId>,
    pub(crate) entry: ModuleId,
    ordered_bindings: ordered_imports::Bindings,
    /// The absolute entry spelling used for Python's `__file__`.
    entry_filename: PathBuf,
    /// Split literal prefixes at imports so allocations and package exports are
    /// available to the child at the original point in Python's initialization.
    initialization: Vec<(ModuleId, Range<usize>)>,
    guarded: guarded_imports::Schedules,
    pub(crate) errno_names: Vec<String>,
}

pub(crate) const MEMORY_SOURCE_PATH: &str = "/input.py";

impl SourceGraph {
    pub(crate) fn regex_pattern_method(
        &self,
        module: usize,
        expr: ast::Expr<'_>,
    ) -> Option<&'static str> {
        let attr = expr.as_attribute_expr()?;
        let method = match attr.attr().as_str() {
            "findall" => "re.Pattern.findall",
            "split" => "re.Pattern.split",
            _ => return None,
        };
        self.session
            .is_regex_pattern(module, attr.value())
            .then_some(method)
    }

    /// Resolve an implicit call or class reference in its selected bundled module.
    pub(crate) fn bundled_definition(&self, owner: &str, name: &str) -> Option<DefinitionId> {
        let module = &self.modules[*self.by_name.get(owner)?];
        match module.bindings.get(name)? {
            Binding::Definition(def) if module.bundled => Some(*def),
            _ => None,
        }
    }

    /// The native lexical primitive takes a fixed argument vector.
    /// With a spread, compile the Python loop over the bound *args
    /// instead. Keep reachability and lowering on the same declaration.
    pub(crate) fn variadic_body(&self, binding: Option<Binding>) -> Option<DefinitionId> {
        match binding? {
            Binding::Intrinsic(Intrinsic::PosixPath(PosixPathOperation::Join)) => {
                self.bundled_definition(PATH_METADATA, "join")
            }
            _ => None,
        }
    }

    pub(crate) fn logging_definition(&self, name: &str) -> Option<DefinitionId> {
        self.bundled_definition(LOGGING_CLASSES, name)
    }

    pub(crate) fn checked_diagnostic_count(&self, module: ModuleId) -> usize {
        self.checked_diagnostics.borrow()[module].len()
    }

    pub(crate) fn is_textwrap_dedent(&self, id: DefinitionId) -> bool {
        let owner = &self.modules[id.module];
        owner.is_bundled(TEXTWRAP_FUNCTIONS)
            && owner.bindings.get("dedent") == Some(&Binding::Definition(id))
    }

    pub(crate) fn is_unittest_main(&self, id: DefinitionId) -> bool {
        let owner = &self.modules[id.module];
        owner.bundled
            && owner.name == "unittest"
            && owner.bindings.get("main") == Some(&Binding::Definition(id))
    }

    /// Keep module indices stable for the semantic cache. Only after lowering
    /// expose the files a disk build must revalidate and protect from writes.
    pub(crate) fn disk_inputs(
        &mut self,
        profile: Option<&Path>,
    ) -> (crate::SourceInputs, Vec<PathBuf>) {
        let mut inputs = std::mem::take(&mut self.inputs);
        let mut modules = self.modules.iter().enumerate();
        inputs.files.retain(|_| {
            let (id, module) = modules.next().expect("one input per module");
            !(module.bundled || module.is_namespace() || id == self.entry && self.virtual_command)
        });
        let paths = inputs.protected_paths(profile);
        // The linker receives physical archive paths. A hit must also validate the
        // import spelling in case a wheel symlink was retargeted or removed.
        for archive in self
            .modules
            .iter()
            .filter_map(|module| module.archive.as_ref())
        {
            match FileSystem::default().open_hashed(&archive.identity) {
                Ok((_, hash)) => inputs.files.push((
                    archive.path.clone(),
                    archive.identity.clone(),
                    hash.to_hex().to_string(),
                )),
                Err(_) => inputs.relink_site_wheel = true,
            }
        }
        (inputs, paths)
    }

    /// A write affects bare len calls in every module, including earlier definitions.
    fn writes_builtin_len(&self) -> bool {
        use ruff_python_ast::visitor::{Visitor, walk_expr};
        struct Scan<'a> {
            graph: &'a SourceGraph,
            module: ModuleId,
            writes: bool,
        }
        impl<'a> Visitor<'a> for Scan<'_> {
            fn visit_expr(&mut self, expr: ast::Expr<'a>) {
                if let ast::ExprKind::Attribute(attr) = expr.classify()
                    && attr.ctx() != ast::ExprContext::Load
                    && self.graph.resolve(self.module, expr)
                        == Some(Binding::Intrinsic(Intrinsic::BuiltinsLen))
                {
                    self.writes = true;
                }
                if !self.writes {
                    walk_expr(self, expr.classify());
                }
            }
        }
        if !self.modules.iter().any(|source| {
            source
                .bindings
                .values()
                .any(|binding| *binding == Binding::IntrinsicModule(IntrinsicModule::Builtins))
        }) {
            return false;
        }
        self.modules.iter().enumerate().any(|(module, source)| {
            let mut scan = Scan {
                graph: self,
                module,
                writes: false,
            };
            for stmt in source.parsed.syntax().body() {
                scan.visit_stmt(stmt);
            }
            scan.writes
        })
    }

    /// Ordinary file builds keep assertions at every native optimizer level.
    pub(crate) fn python_optimization(&self) -> i32 {
        self.command_startup
            .as_ref()
            .map_or(0, |(flags, _)| flags.optimize)
    }

    pub(crate) fn include_implicit_methods(&mut self, methods: &HashSet<MethodId>) {
        self.open_literal_domains.take();
        self.reachable = Some(Arc::new(reachability::Reachable::collect_with_methods(
            self, methods,
        )));
    }

    pub(crate) fn reachable_only(&self) -> bool {
        self.reachable.is_some()
    }

    pub(crate) fn check_name_collisions(&self) -> Result<(), Report> {
        for (id, module) in self.modules.iter().enumerate() {
            let skipped = self
                .reachable
                .as_ref()
                .map_or(&[][..], |r| r.skipped[id].as_slice());
            self.session
                .check_name_collisions(id, module, skipped)
                .map_err(|(at, message)| module.diagnostic(&at, &message))?;
        }
        Ok(())
    }

    pub(crate) fn entry_may_call(&self) -> impl Fn(&DefinitionId) -> bool + '_ {
        let entry = std::cell::LazyCell::new(|| reachability::Reachable::collect(self));
        move |id| {
            self.reachable
                .as_deref()
                .unwrap_or_else(|| &entry)
                .definitions
                .contains(id)
        }
    }

    pub(crate) fn includes(&self, definition: DefinitionId) -> bool {
        self.reachable
            .as_deref()
            .is_none_or(|r| r.definitions.contains(&definition))
    }

    pub(crate) fn initialization_only(&self, class: DefinitionId) -> bool {
        self.reachable
            .as_ref()
            .is_some_and(|r| r.initialization_only.contains(&class))
    }

    pub(crate) fn inherits_class_method(&self, class: DefinitionId, name: &str) -> bool {
        self.reachable
            .as_ref()
            .is_none_or(|r| r.inherited_class_method(class, name))
    }

    pub(crate) fn unused_global(&self, definition: DefinitionId) -> bool {
        self.reachable
            .as_ref()
            .is_some_and(|r| r.unused_globals.contains(&definition))
    }

    pub(crate) fn receiver_method(&self, name: &str) -> bool {
        self.reachable
            .as_ref()
            .is_some_and(|r| r.receiver_methods.contains(name))
    }

    pub(crate) fn includes_method(
        &self,
        module: ModuleId,
        method: ast::StmtFunctionDef<'_>,
    ) -> bool {
        self.reachable
            .as_deref()
            .is_none_or(|r| r.methods.contains(&(module, method.start())))
    }

    pub(crate) fn module_filename(&self, module: ModuleId) -> &Path {
        if module == self.entry {
            &self.entry_filename
        } else {
            &self.modules[module].path
        }
    }

    /// The import package of a linked source module; direct script entries have no package.
    pub(crate) fn module_package(&self, module: ModuleId) -> Option<&str> {
        let source = &self.modules[module];
        (module != self.entry).then(|| import_package(&source.name, source.is_package))
    }

    /// Record only this call's overload diagnostic. Nested arguments still get
    /// their own diagnostics, including calls with the same method name.
    pub(crate) fn checked_overload(&self, module: ModuleId, call: TextRange) {
        self.checked_diagnostics.borrow_mut()[module].push(CheckedDiagnostic::Call(call));
    }

    /// Native evaluation of this exact call raises for a known noncallable object.
    pub(crate) fn checked_noncallable(&self, module: ModuleId, call: TextRange) {
        self.checked_diagnostics.borrow_mut()[module].push(CheckedDiagnostic::NonCallable(call));
    }

    /// A checked runtime overload can legally stand alone: calling the dummy raises.
    pub(crate) fn runtime_overload(&self, module: ModuleId, name: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::RuntimeOverload(name));
    }

    /// Mark the precise call whose behavior for missing arguments is handled by native lowering.
    pub(crate) fn checked_missing_argument(&self, module: ModuleId, call: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::MissingArgument(call));
    }

    /// This exact operand is excessive for a resolved native method that raises TypeError.
    pub(crate) fn checked_excess_argument(&self, module: ModuleId, argument: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::ExcessArgument(argument));
    }

    /// The exact-class comparison handles this NotImplemented result
    /// outside the specialized bool-returning method.
    pub(crate) fn checked_equality_decline(&self, module: ModuleId, expr: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::EqualityDecline(expr));
    }

    /// Native lowering accepts an inert body at this exact return annotation.
    pub(crate) fn checked_inert_return(&self, module: ModuleId, annotation: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::InertReturn(annotation));
    }

    /// ty counts Placeholder as bound. Native coercion matched the remaining signature.
    pub(crate) fn checked_partial_signature(&self, module: ModuleId, operand: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::PartialSignature(operand));
    }

    /// The native positional-only binder already raises at this exact keyword.
    pub(crate) fn checked_positional_keyword(&self, module: ModuleId, keyword: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::PositionalKeyword(keyword));
    }

    /// Lowering settled the type check for this exact argument.
    pub(crate) fn checked_argument_type(&self, module: ModuleId, argument: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::ArgumentType(argument));
    }

    /// A cached caller can replay native operand checks. Other diagnostic
    /// decisions still require fresh lowering on each revision.
    pub(crate) fn native_proofs_since(
        &self,
        module: ModuleId,
        start: usize,
    ) -> Option<Vec<CheckedDiagnostic>> {
        let all = self.checked_diagnostics.borrow();
        let notes = &all[module][start..];
        notes
            .iter()
            .all(|note| {
                matches!(
                    note,
                    CheckedDiagnostic::NativeOperand { .. } | CheckedDiagnostic::NativeReturn(_)
                )
            })
            .then(|| notes.to_vec())
    }

    pub(crate) fn checked_native_type(&self, module: ModuleId, proof: CheckedDiagnostic) {
        self.checked_diagnostics.borrow_mut()[module].push(proof);
    }

    /// Name lookups within this operand are deferred until Python evaluates it.
    pub(crate) fn deferred_names(&self, module: ModuleId, operand: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::DeferredNames(operand));
    }

    /// The native binder raises because this keyword's parameter was already bound.
    pub(crate) fn checked_repeated_keyword(&self, module: ModuleId, keyword: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::RepeatedKeyword(keyword));
    }

    /// An optional handler lock either enters the captured lock or raises TypeError on None.
    pub(crate) fn checked_optional_lock_context(&self, module: ModuleId, expr: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::OptionalLockContext(expr));
    }

    /// The precise spread or loop operand has a native iteration check
    /// which raises TypeError if it is not iterable.
    pub(crate) fn checked_dynamic_iteration(&self, module: ModuleId, value: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::CheckedIteration(value));
    }

    pub(crate) fn checked_keywords(
        &self,
        module: ModuleId,
        keywords: impl Iterator<Item = TextRange>,
    ) {
        self.checked_diagnostics.borrow_mut()[module]
            .extend(keywords.map(CheckedDiagnostic::Keyword));
    }

    /// Target headers decide whether an errno from-import succeeds or raises ImportError.
    pub(crate) fn checked_builtin_import(&self, module: ModuleId, alias: TextRange) {
        self.checked_diagnostics.borrow_mut()[module].push(CheckedDiagnostic::BuiltinImport(alias));
    }

    /// A sealed module exports this exact member even when typeshed omits it.
    pub(crate) fn checked_builtin_attribute(&self, module: ModuleId, name: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::BuiltinAttribute(name));
    }

    /// Record an access with a checked native indexing implementation.
    /// Other diagnostics at this index or inside the receiver remain visible.
    pub(crate) fn checked_index_read(&self, module: ModuleId, read: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::CheckedIndexRead(read));
    }

    /// The accelerated result of cmp_to_key remains callable after binding an object.
    pub(crate) fn checked_callable_key(&self, module: ModuleId, call: TextRange) {
        self.checked_diagnostics.borrow_mut()[module].push(CheckedDiagnostic::CallableKey(call));
    }

    /// The native table is a concrete dict, even for errno.errorcode (a Mapping in typeshed).
    pub(crate) fn checked_dict_deletion(&self, module: ModuleId, target: TextRange) {
        self.checked_diagnostics.borrow_mut()[module].push(CheckedDiagnostic::DictDeletion(target));
    }

    /// Only the exact name read that produced a statically known package.
    pub(crate) fn checked_spec_name(&self, module: ModuleId, name: TextRange) {
        self.checked_diagnostics.borrow_mut()[module].push(CheckedDiagnostic::SpecName(name));
    }

    /// This read raises Python's error if the local has no binding.
    pub(crate) fn checked_unbound_local_read(&self, module: ModuleId, read: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::UnboundLocalRead(read));
    }

    /// Native construction raises TypeError at this abstract class call.
    pub(crate) fn checked_abstract_class_call(&self, module: ModuleId, call: TextRange) {
        self.checked_diagnostics.borrow_mut()[module]
            .push(CheckedDiagnostic::AbstractClassCall(call));
    }

    /// Source ranges where the reachable profile or native lowering handles diagnostics.
    pub(crate) fn diagnostic_scopes(
        &self,
    ) -> (Option<Vec<Vec<TextRange>>>, Vec<Vec<CheckedDiagnostic>>) {
        let mut skipped = self.reachable.as_ref().map(|r| r.skipped.clone());
        let mut overloads = self.checked_diagnostics.borrow().clone();
        for &(id, range) in &self.checked_builtin_imports {
            overloads[id].push(CheckedDiagnostic::BuiltinImport(range));
        }
        for (id, diagnostics) in overloads.iter_mut().enumerate() {
            for snapshot in self.modules[id].snapshots.values() {
                if let ModuleSnapshot::Absent { alias, .. } = snapshot {
                    diagnostics.push(CheckedDiagnostic::CaughtImport(*alias));
                }
            }
            diagnostics.sort_unstable_by_key(|note| note.sort_key());
            diagnostics.dedup();
            let module = &self.modules[id];
            let suite = module.parsed.syntax().body();
            let decorators = suite
                .iter()
                .enumerate()
                .flat_map(|(i, stmt)| {
                    stmt.as_class_def_stmt()
                        .map_or_else(|| suite.slice(i..=i), |class| class.body())
                })
                .filter_map(|stmt| {
                    let ast::StmtKind::FunctionDef(method) = stmt.classify() else {
                        return None;
                    };
                    let [decorator] = method.decorator_list().as_array()?;
                    (self.resolve(id, decorator.expression())
                        == Some(Binding::Intrinsic(Intrinsic::ContextManager)))
                    .then_some(CheckedDiagnostic::Decorator(decorator.range()))
                });
            diagnostics.splice(..0, decorators);
        }
        // The bundled _simple_enum factories are lowered to immutable member tables.
        // Keep the actual category property bodies and every caller in ty's check.
        if let Some((id, http)) = self
            .modules
            .iter()
            .enumerate()
            .find(|(_, m)| m.is_bundled("http"))
        {
            let ranges =
                &mut skipped.get_or_insert_with(|| vec![Vec::new(); self.modules.len()])[id];
            for stmt in http.parsed.syntax().body() {
                match stmt.classify() {
                    ast::StmtKind::ImportFrom(import)
                        if import.module().as_deref() == Some("enum") =>
                    {
                        ranges.push(import.range());
                    }
                    ast::StmtKind::ClassDef(class) => {
                        ranges.extend(class.body().iter().filter_map(|s| {
                            if let ast::StmtKind::FunctionDef(f) = s.classify()
                                && f.name().as_str() == "__new__"
                            {
                                Some(f.range())
                            } else {
                                None
                            }
                        }))
                    }
                    _ => {}
                }
            }
        }
        if self.python_optimization() > 0 {
            use ast::visitor::{Visitor, walk_stmt};

            struct OmittedAssertions<'a>(&'a mut Vec<TextRange>);
            impl<'ast> Visitor<'ast> for OmittedAssertions<'_> {
                fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
                    if matches!(stmt.classify(), ast::StmtKind::Assert(_)) {
                        self.0.push(stmt.range());
                    } else {
                        walk_stmt(self, stmt.classify());
                    }
                }

                fn visit_expr(&mut self, _: ast::Expr<'ast>) {}
            }
            let ranges = skipped.get_or_insert_with(|| vec![Vec::new(); self.modules.len()]);
            for (module, ranges) in self.modules.iter().zip(ranges) {
                OmittedAssertions(ranges).visit_body(module.parsed.syntax().body());
            }
        }
        (skipped, overloads)
    }

    pub(crate) fn is_ordered_script(&self, id: ModuleId, range: &Range<usize>) -> bool {
        id == self.entry && self.modules[id].ordered_script().as_ref() == Some(range)
    }

    pub(crate) fn initializer_helpers(&self, entry_declarations: bool) -> usize {
        self.initializers(entry_declarations)
            .filter(|(id, range)| !self.is_ordered_script(*id, range))
            .count()
    }

    /// Entry segments preserve globals, platform import checks, and definition-time effects.
    pub(crate) fn initializers(
        &self,
        entry_declarations: bool,
    ) -> impl Iterator<Item = (ModuleId, Range<usize>)> + '_ {
        // Decorators publish a value at definition time, even if the
        // resulting name is never read. Inference and emission both need
        // this initializer in a script with no other module storage.
        let entry_declarations = entry_declarations
            || self
                .decorated_functions
                .iter()
                .any(|id| id.module == self.entry);
        self.initialization
            .iter()
            .filter(move |(id, segment)| {
                let module = &self.modules[*id];
                *id != self.entry
                    || !module.snapshots.is_empty()
                    || !module.path_probes.is_empty()
                    || entry_declarations
                    || module.ordered_script().is_some()
                    || !module.entry_globals.is_empty()
                    || !module.overloads.is_empty()
                    || !module.rebound_values.is_empty()
                    // A prefix split before an import can contain eager reads
                    // even when none of its declarations need runtime storage.
                    || matches!(
                        module.parsed.syntax().body().get(segment.end).map(|node|node.classify()),
                        Some(ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_))
                    )
                    || (!segment.is_empty()
                        && errno_import(module.parsed.syntax().body().at(segment.end - 1)).is_some())
            })
            .cloned()
    }

    /// An isolated source API supports sealed imports only; first-party imports
    /// require the path API and its filesystem search root.
    #[cfg(test)]
    pub(crate) fn single(source: &str) -> Result<Self, String> {
        Self::single_with_mode(source, false)
    }

    #[cfg(test)]
    pub(crate) fn single_with_mode(source: &str, reachable_only: bool) -> Result<Self, String> {
        Self::single_for_target(source, reachable_only, None)
    }

    pub(crate) fn single_for_target(
        source: &str,
        reachable_only: bool,
        target: Option<&'static str>,
    ) -> Result<Self, String> {
        let mut loader = Loader::new(PathBuf::from("/"), &[], None, FileSystem::default())?;
        loader.target_platform = platform::name(target);
        loader.allow_imports = false;
        loader.reachable_only = reachable_only;
        let filename = PathBuf::from(MEMORY_SOURCE_PATH);
        let entry = loader.add(
            filename.clone(),
            filename.clone(),
            "__main__".into(),
            false,
            source,
        )?;
        loader.scan(entry)?;
        loader.finish(entry, filename, reachable_only, None)
    }

    /// Parse command bytes as __main__; only a non-safe command sees the working directory.
    pub(crate) fn command(
        command: &crate::PythonCommand,
        options: &crate::CompileOptions,
        fs: FileSystem<'_>,
        site_probes: &mut SiteProbes,
    ) -> Result<Self, String> {
        let root = std::env::current_dir().map_err(|e| e.to_string())?;
        let mut loader = Loader::new(
            root.clone(),
            &options.extension_paths,
            Some((options, site_probes)),
            fs,
        )?;
        loader.skip_current_root = command.flags.safe_path;
        loader.frozen_modules = command.flags.frozen_modules;
        loader.reachable_only = options.reachable_only || options.entry_profile.is_some();
        let filename = root.join("<string>.py");
        let entry = loader.add_source(
            filename.clone(),
            filename.clone(),
            "__main__".into(),
            false,
            ModuleText::Text(command.source.as_str().into(), crate::SourceKind::Command),
        )?;
        loader.prepare_command_path(entry)?;
        loader.scan(entry)?;
        let reachable_only = loader.reachable_only;
        let mut graph = loader.finish(
            entry,
            filename,
            reachable_only,
            options.entry_profile.as_deref(),
        )?;
        graph.command_startup = Some((command.flags.clone(), command.executable.clone()));
        graph.python_layout = options.python_layout.clone();
        graph.virtual_command = true;
        Ok(graph)
    }

    /// A directly invoked file is __main__; its enclosing package is not imported.
    pub(crate) fn script(
        path: &Path,
        flags: &crate::CommandFlags,
        executable: &str,
        options: &crate::CompileOptions,
        mut fs: FileSystem<'_>,
        site_probes: &mut SiteProbes,
    ) -> Result<Self, String> {
        let filename = std::env::current_dir()
            .map_err(|err| err.to_string())?
            .join(path);
        let entry = fs
            .canonicalize(path)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        if filename.extension().is_some_and(|ext| ext == "pyc") {
            return Err("Python bytecode is unsupported; compile the .py source instead".into());
        }
        let bytes = fs
            .read_source(&entry)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        let source = ModuleText::disk(&filename, bytes)?;
        let root = entry
            .parent()
            .ok_or("script has no parent directory")?
            .to_path_buf();
        let mut loader = Loader::new(
            root,
            &options.extension_paths,
            Some((options, site_probes)),
            fs,
        )?;
        loader.skip_current_root = flags.safe_path;
        loader.frozen_modules = flags.frozen_modules;
        let reachable = options.reachable_only || options.entry_profile.is_some();
        loader.reachable_only = reachable;
        let id = loader.add_source(entry.clone(), entry, "__main__".into(), false, source)?;
        loader.scan(id)?;
        let mut graph = loader.finish(id, filename, reachable, options.entry_profile.as_deref())?;
        graph.command_startup = Some((flags.clone(), executable.to_owned()));
        graph.python_layout = options.python_layout.clone();
        Ok(graph)
    }

    #[cfg(test)]
    pub(crate) fn load(
        entry: &Path,
        module_root: Option<&Path>,
        extension_paths: &[PathBuf],
    ) -> Result<Self, String> {
        Self::load_with(
            entry,
            module_root,
            &crate::CompileOptions {
                extension_paths: extension_paths.to_vec(),
                ..Default::default()
            },
            FileSystem::default(),
            &mut SiteProbes::default(),
        )
    }

    pub(crate) fn load_with(
        entry: &Path,
        module_root: Option<&Path>,
        options: &crate::CompileOptions,
        mut fs: FileSystem<'_>,
        site_probes: &mut SiteProbes,
    ) -> Result<Self, String> {
        let profile = options.entry_profile.as_deref();
        let reachable_only = options.reachable_only || profile.is_some();
        // __file__ preserves the invoked spelling, including symlinks and '..'.
        // Use the canonical path below for import resolution and containment.
        let filename = std::env::current_dir()
            .map_err(|err| err.to_string())?
            .join(entry);
        let entry = fs
            .canonicalize(entry)
            .map_err(|error| format!("{}: {error}", entry.display()))?;
        let extension = entry.extension().and_then(|value| value.to_str());
        if extension.is_some() && extension != Some("py") {
            return Err("entry source must be a .py file".into());
        }
        let bytes = fs
            .read_source(&entry)
            .map_err(|error| format!("{}: {error}", entry.display()))?;
        // Installed console scripts are commonly extensionless. Keep their imports
        // in the checked graph rather than treating a missing suffix as a reason to
        // skip checking the original source contracts.
        if extension.is_none() && !bytes.starts_with(b"#!") {
            return Err(
                "entry source must be a .py file or an extensionless script with a shebang".into(),
            );
        }
        if entry.file_name().and_then(|value| value.to_str()) == Some("__init__.py") {
            return Err("use a program module or package __main__.py as the entry source".into());
        }
        // Launchers and dotted script basenames have no importable module name.
        // Dots in a filename do not introduce parent packages.
        let importable = extension.is_some()
            && entry
                .file_stem()
                .is_some_and(|stem| !stem.as_encoded_bytes().contains(&b'.'));
        let inferred = module_root.is_none();
        let root = if let Some(root) = module_root {
            fs.canonicalize(root)
                .map_err(|error| format!("{}: {error}", root.display()))?
        } else {
            let mut root = entry
                .parent()
                .ok_or("entry source has no parent")?
                .to_path_buf();
            while importable && site_probes.is_file(&mut fs, root.join("__init__.py")) {
                root = root
                    .parent()
                    .ok_or("package has no module root")?
                    .to_path_buf();
            }
            root
        };
        if !fs.is_dir(&root) {
            return Err("module root must be a directory".into());
        }
        let relative = entry
            .strip_prefix(&root)
            .map_err(|_| "entry source must be inside the module root")?;
        let stem = relative.with_extension("");
        let parts = stem
            .components()
            .map(|part| {
                part.as_os_str()
                    .to_str()
                    .ok_or("module paths must be valid UTF-8")
            })
            .collect::<Result<Vec<_>, _>>()?;
        let name = if importable {
            parts.join(".")
        } else {
            "__main__".to_owned()
        };
        let source = ModuleText::disk(&entry, bytes)?;
        let mut loader = Loader::new(
            root,
            &options.extension_paths,
            Some((options, site_probes)),
            fs,
        )?;
        loader.reachable_only = reachable_only;
        if inferred && importable {
            loader.inputs.missing.push(loader.root.join("__init__.py"));
        }
        let id = loader.add_source(entry.clone(), entry, name.clone(), false, source)?;
        // Like `python -m package.program`, package initialization precedes the entry.
        // The entry itself is __main__, and is deliberately not attached as a package child.
        if let Some((package, _)) = name.rsplit_once('.') {
            let package = loader.load_module(package)?;
            if !loader.modules[package].is_package {
                return Err(
                    "entry source is inside a directory without an __init__.py package".into(),
                );
            }
        }
        loader.scan(id)?;
        loader.finish(id, filename, reachable_only, profile)
    }

    /// Prove that a module's initial bare-name probe raises NameError. The prologue may
    /// contain only sealed intrinsic imports (never builtins), so no earlier Python code
    /// or exposed namespace can install the missing name in globals or builtins.
    pub(crate) fn closed_missing_module_probe(
        &self,
        module: ModuleId,
        expression: ast::Expr<'_>,
    ) -> bool {
        let ast::ExprKind::Name(name) = expression.classify() else {
            return false;
        };
        let name = name.id();
        let minor = crate::PYTHON_VERSION.minor;
        if ruff_python_stdlib::builtins::is_python_builtin(name, minor, false)
            || ruff_python_stdlib::builtins::python_magic_globals(minor)
                .any(|global| global == name)
            || !self.session.is_unbound_module_read(module, expression)
        {
            return false;
        }
        let source = &self.modules[module];
        for statement in source.parsed.syntax().body() {
            if statement.range().contains_range(expression.range()) {
                let ast::StmtKind::Try(guard) = statement.classify() else {
                    return false;
                };
                let Some([handler]) = guard.handlers().as_array() else {
                    return false;
                };
                let Some(ast::ExprKind::Name(kind)) = handler.type_().map(|node| node.classify())
                else {
                    return false;
                };
                // An implicit NameError carries a .name field that the fixed exception
                // representation cannot yet store. Permit only handlers whose setup cannot
                // obtain or expose the active exception, including through a Python call.
                let setup = |statement: ast::Stmt<'_>| {
                    let ast::StmtKind::Assign(assignment) = statement.classify() else {
                        return false;
                    };
                    if !matches!(
                        assignment
                            .targets()
                            .as_array()
                            .map(|nodes| nodes.map(|node| node.classify())),
                        Some([ast::ExprKind::Name(_)])
                    ) {
                        return false;
                    }
                    match assignment.value().classify() {
                        ast::ExprKind::BooleanLiteral(_) | ast::ExprKind::NoneLiteral(_) => true,
                        ast::ExprKind::Name(value) => {
                            let value = value.id();
                            ruff_python_stdlib::builtins::is_python_builtin(value, minor, false)
                                && !source.bindings.contains_key(value)
                        }
                        _ => false,
                    }
                };
                return !guard.handlers().iter().any(|handler| handler.is_star())
                    && guard.orelse().is_empty()
                    && guard.finalbody().is_empty()
                    && matches!(guard.body().first().map(|node|node.classify()), Some(ast::StmtKind::Expr(probe))
                        if probe.value().range() == expression.range())
                    && kind.id() == "NameError"
                    && !source.bindings.contains_key("NameError")
                    && handler.name().is_none()
                    && !handler.body().is_empty()
                    && handler.body().iter().all(setup);
            }
            match statement.classify() {
                ast::StmtKind::Expr(doc) if doc.value().is_string_literal_expr() => {}
                ast::StmtKind::Import(import) if !import.is_lazy() => {
                    if !import.names().iter().all(|alias| {
                        let Some(intrinsic) = IntrinsicModule::named(alias.name().as_str()) else {
                            return false;
                        };
                        if intrinsic == IntrinsicModule::Builtins {
                            return false;
                        }
                        let local = alias.asname().unwrap_or_else(|| alias.name()).as_str();
                        source.bindings.get(local) == Some(&Binding::IntrinsicModule(intrinsic))
                    }) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        false
    }

    /// Resolves namespace paths while leaving local-value attributes to the expression checker.
    pub(crate) fn resolve(&self, module: ModuleId, expression: ast::Expr<'_>) -> Option<Binding> {
        self.resolve_with(module, expression, |_, _| {})
    }

    /// Visit each resolved component, even if the final member is missing.
    fn resolve_with(
        &self,
        module: ModuleId,
        expression: ast::Expr<'_>,
        mut read: impl FnMut(Option<(ModuleId, &str)>, Binding),
    ) -> Option<Binding> {
        if let Some(import) = self.local_static_binding(module, expression) {
            if matches!(import.provider, LocalProvider::PublishedModule(_)) {
                // Check the alias in its own lexical scope. Resolve remaining
                // attributes through the ordinary live module namespace.
                let binding =
                    self.local_import_value(module, namespace_root(expression), import)?;
                read(None, binding);
                return resolve_members(&self.modules, module, expression, binding, &mut read);
            }
            let binding = self.local_import_value(module, expression, import)?;
            read(None, binding);
            return Some(binding);
        }
        let source = &self.modules[module];
        let root = namespace_root(expression);
        let name = root.as_name_expr()?.id();
        if name == "__class__"
            && let Some(class) = self.session.class_cell(module, &root)
        {
            let body = &source.parsed.syntax().body();
            let statement = imre_ast::statement_at(*body, class.start())?;
            let binding = Binding::Definition(DefinitionId { module, statement });
            read(None, binding);
            return resolve_members(&self.modules, module, expression, binding, &mut read);
        }
        let binding = *source.bindings.get(name)?;
        let binding = match self.name_lookup(module, root, name) {
            // Preserve explicit bindings on compiler-generated operands.
            None | Some(NameLookup::Global) => {
                read(Some((module, name)), binding);
                binding
            }
            Some(NameLookup::Implicit)
                if name == "__doc__" && source.implicit_value_name(0).is_some() =>
            {
                Binding::Value(DefinitionId {
                    module,
                    statement: 0,
                })
            }
            _ => return None,
        };
        resolve_members(&self.modules, module, expression, binding, &mut read)
    }

    pub(crate) fn is_package_child(&self, parent: ModuleId, name: &str, child: ModuleId) -> bool {
        self.modules[child].name.rsplit_once('.')
            == Some((self.modules[parent].name.as_str(), name))
    }

    pub(crate) fn name_lookup(
        &self,
        module: ModuleId,
        expr: ast::Expr<'_>,
        name: &str,
    ) -> Option<NameLookup> {
        // Importing pkg.name creates a global in pkg even without a lexical store there.
        let source = &self.modules[module];
        let read = self.session.name_lookup(
            module,
            &expr,
            &source.type_guards,
            self.python_optimization() >= 2,
        )?;
        if read == NameLookup::Implicit
            && source.is_package
            && let Some(&Binding::Module(child)) = source.bindings.get(name)
            && self.is_package_child(module, name, child)
        {
            return Some(NameLookup::Global);
        }
        Some(read)
    }

    pub(crate) fn class_local_name<'a>(
        &self,
        module: ModuleId,
        expr: ast::Expr<'a>,
    ) -> Option<&'a str> {
        let name = expr.as_name_expr()?.id();
        (self.name_lookup(module, expr, name) == Some(NameLookup::ClassLocal)).then_some(name)
    }

    pub(crate) fn reads_implicit(&self, module: ModuleId, expr: ast::Expr<'_>) -> bool {
        expr.as_name_expr()
            .is_some_and(|n| self.name_lookup(module, expr, n.id()) == Some(NameLookup::Implicit))
    }

    pub(crate) fn needs_global_slot(
        &self,
        module: ModuleId,
        expr: ast::Expr<'_>,
        name: &str,
    ) -> bool {
        self.session.needs_module_slot(module, name)
            && self.name_lookup(module, expr, name) == Some(NameLookup::Global)
    }

    pub(crate) fn reads_builtin(&self, module: ModuleId, expr: ast::Expr<'_>, name: &str) -> bool {
        expr.as_name_expr().is_some_and(|n| n.id() == name)
            && is_builtin_name(name)
            && self.reads_implicit(module, expr)
    }

    pub(crate) fn builtin_function_shadow(
        &self,
        name: &str,
        binding: Binding,
    ) -> Option<ast::StmtFunctionDef<'_>> {
        let Binding::Definition(id) = binding else {
            return None;
        };
        if !BUILTIN_FUNCTIONS.contains(&name) {
            return None;
        }
        self.modules[id.module]
            .parsed
            .syntax()
            .body()
            .at(id.statement)
            .as_function_def_stmt()
    }

    /// Recognize Protocol and Protocol[T] at the point where the class is defined.
    pub(crate) fn is_protocol_base(&self, module: ModuleId, expression: ast::Expr<'_>) -> bool {
        let origin = match expression.classify() {
            ast::ExprKind::Subscript(subscript) => &subscript.value(),
            base => &base.view(),
        };
        matches!(
            self.resolve(module, *origin),
            Some(Binding::Intrinsic(Intrinsic::TYPING_PROTOCOL))
        ) && self.session.is_special_form(
            module,
            *origin,
            ty_python_semantic::types::SpecialFormType::Protocol,
        )
    }

    /// An import binds its name throughout the function, even before the import executes.
    fn local_static_binding(
        &self,
        module: ModuleId,
        expression: ast::Expr<'_>,
    ) -> Option<&LocalStaticImport> {
        let imports = &self.modules[module].local_static_imports;
        if imports.is_empty() {
            return None;
        }
        let name = namespace_root(expression).as_name_expr()?.id();
        // Repeated imports of the same name may dominate disjoint suites.
        // Prefer the latest enclosing one, then verify the exact binding
        // with the semantic index. Keep a non-dominating match so this
        // local still shadows an outer binding before and after the suite.
        let site = expression.range();
        imports
            .iter()
            .filter(|i| i.name == name && i.body.contains_range(site))
            .max_by_key(|i| {
                (i.initialized <= site.start() && site.end() <= i.dominated_end)
                    .then_some(i.initialized)
            })
    }

    fn local_import_value(
        &self,
        module: ModuleId,
        expression: ast::Expr<'_>,
        import: &LocalStaticImport,
    ) -> Option<Binding> {
        if expression.start() < import.initialized || expression.end() > import.dominated_end {
            return None;
        }
        if let LocalProvider::Sealed("importlib.metadata") = import.provider {
            let attr = expression.as_attribute_expr()?;
            return self
                .session
                .is_stdlib_module(module, attr.value(), "importlib.metadata")
                .then(|| {
                    stdlib_symbol(
                        &self.modules,
                        IntrinsicModule::ImportlibMetadata,
                        attr.attr().as_str(),
                    )
                    .ok()
                })?;
        }
        let (root, attribute) = match expression.classify() {
            ast::ExprKind::Attribute(attr) => (attr.value(), Some(attr.attr().as_str())),
            ast::ExprKind::Name(_) => (expression, None),
            _ => return None,
        };
        if !self
            .session
            .has_binding_at(module, root, import.alias, &self.modules[module].parsed)
        {
            return None;
        }
        let owner = match import.provider {
            LocalProvider::Definition(id) | LocalProvider::Published(id) => {
                return attribute.is_none().then_some(Binding::Definition(id));
            }
            LocalProvider::PublishedValue(id) => {
                return attribute.is_none().then_some(Binding::Value(id));
            }
            LocalProvider::PublishedModule(id) => {
                return attribute.is_none().then_some(Binding::Module(id));
            }
            LocalProvider::Sealed(name) => IntrinsicModule::named(name)?,
        };
        match (&import.symbol, attribute) {
            (None, None) => Some(Binding::IntrinsicModule(owner)),
            (None, Some(attr)) => owner.symbol(attr),
            (Some(symbol), None) => owner.symbol(symbol),
            (Some(_), Some(_)) => None,
        }
    }

    /// The loader has already resolved this import and recorded the scope of its binding.
    pub(crate) fn local_static_import<'a>(
        &self,
        module: ModuleId,
        stmt: ast::Stmt<'_>,
        reads: &mut HashSet<DefinitionId>,
        local: &'a HashMap<ModuleId, Vec<usize>>,
    ) -> Option<&'a [usize]> {
        let import = self.modules[module].static_import(stmt)?;
        if let LocalProvider::Definition(def) = import.provider {
            return Some(local.get(&def.module).map_or(&[], Vec::as_slice));
        }
        let published = match import.provider {
            LocalProvider::Published(def) | LocalProvider::PublishedValue(def) => Some(def.module),
            LocalProvider::PublishedModule(target) => Some(target),
            _ => None,
        };
        if let Some(target) = published {
            // Import itself observes publication, even if the alias is
            // never loaded. InitializationOrder assigns this extra index
            // only when the module body has completed.
            reads.insert(DefinitionId {
                module: target,
                statement: self.modules[target].parsed.suite().len(),
            });
        }
        Some(&[])
    }

    /// A postponed annotation may reference a type imported under TYPE_CHECKING.
    pub(crate) fn resolve_type(
        &self,
        module: ModuleId,
        expression: ast::Expr<'_>,
    ) -> Option<Binding> {
        if self.local_static_binding(module, expression).is_some() {
            return self.resolve(module, expression);
        }
        let root = namespace_root(expression);
        let name = root.as_name_expr()?.id();
        let binding = self.modules[module]
            .type_bindings
            .get(name)
            .copied()
            .or_else(|| self.resolve(module, root))?;
        resolve_members(&self.modules, module, expression, binding, &mut |_, _| {})
    }
}

#[derive(Clone, Copy)]
enum LocalProvider {
    Sealed(&'static str),
    Definition(DefinitionId),
    Published(DefinitionId),
    PublishedValue(DefinitionId),
    PublishedModule(ModuleId),
}

struct LocalStaticImport {
    name: String,
    provider: LocalProvider,
    symbol: Option<String>,
    alias: TextRange,
    body: TextRange,
    initialized: TextSize,
    dominated_end: TextSize,
}

/// An unconditional function-local import dominates the remaining statements in that body.
/// The semantic model checks the receiver at each use, including local rebindings.
/// Collect the type declarations and static bindings of function-local imports.
fn function_imports(
    f: ast::StmtFunctionDef<'_>,
    imports: &mut Vec<LocalStaticImport>,
    mut declaration: impl FnMut(&str),
) {
    // The name shadows for the whole function, but each guarded
    // import can dominate only the rest of its own suite. Keep the
    // same provider restrictions for if, elif and else.
    fn guarded(suite: ast::Suite<'_>) -> Option<(ast::Stmt<'_>, TextSize)> {
        let first = suite.first()?;
        let allowed = matches!(first.classify(), ast::StmtKind::ImportFrom(import)
                if matches!(import.module().as_deref(), Some("difflib" | "glob" | "warnings" | "pwd")))
            || matches!(first.classify(), ast::StmtKind::Import(import)
                    if matches!(import.names().as_array(), Some([alias])
                        if matches!(alias.name().as_str(),
                            "annotationlib" | "shutil" | "fnmatch" | "glob" | "re" | "argparse" | "importlib.metadata" | "warnings" | "pwd")));
        allowed.then(|| (first, suite.last().unwrap().end()))
    }
    // Keep sealed providers local to the suite they dominate. A with
    // statement may suppress an exception, so no import in its body is
    // known to have executed when control reaches the next statement.
    let mut candidates = Vec::new();
    let mut pending = vec![(f.body(), true)];
    while let Some((suite, top)) = pending.pop() {
        if !top && let Some(first) = guarded(suite) {
            candidates.push(first);
        }
        for stmt in suite {
            if top
                && matches!(
                    stmt.classify(),
                    ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_)
                )
            {
                candidates.push((stmt, f.end()));
            }
            match stmt.classify() {
                ast::StmtKind::If(branch) => {
                    pending.push((branch.body(), false));
                    pending.extend(branch.elif_else_clauses().iter().map(|c| (c.body(), false)));
                }
                ast::StmtKind::With(block) if !block.is_async() => {
                    pending.push((block.body(), false))
                }
                _ => {}
            }
        }
    }
    for (stmt, dominated_end) in candidates {
        // These sealed modules have no observable import-time work in the
        // supported subset. Local and global random calls use the same state.
        // Other local imports still take their ordinary lowering path.
        let (alias, module_name, symbol, default_name) = match stmt.classify() {
            ast::StmtKind::Import(import) if !import.is_lazy() => {
                for alias in import.names() {
                    declaration(alias.name().as_str());
                }
                let Some([alias]) = import.names().as_array() else {
                    continue;
                };
                match alias.name().as_str() {
                    "importlib.metadata" => (alias, "importlib.metadata", None, "importlib"),
                    "fnmatch" => (alias, "fnmatch", None, "fnmatch"),
                    "glob" => (alias, "glob", None, "glob"),
                    "pwd" if IntrinsicModule::named("pwd").is_some() => (alias, "pwd", None, "pwd"),
                    "getpass" if IntrinsicModule::named("getpass").is_some() => {
                        (alias, "getpass", None, "getpass")
                    }
                    "errno" => (alias, "errno", None, "errno"),
                    "random" => (alias, "random", None, "random"),
                    "shutil" => (alias, "shutil", None, "shutil"),
                    "annotationlib" => (alias, "annotationlib", None, "annotationlib"),
                    "argparse" => (alias, "argparse", None, "argparse"),
                    "re" => (alias, "re", None, "re"),
                    "warnings" => (alias, "warnings", None, "warnings"),
                    _ => continue,
                }
            }
            ast::StmtKind::ImportFrom(import) if !import.is_lazy() && import.level() == 0 => {
                if let Some(module) = import.module().as_deref() {
                    declaration(module);
                }
                let Some([alias]) = import.names().as_array() else {
                    continue;
                };
                let owner = match import.module().as_deref() {
                    Some("difflib") if alias.name().as_str() == "get_close_matches" => "difflib",
                    Some("fnmatch") => "fnmatch",
                    Some("glob") if alias.name().as_str() == "glob" => "glob",
                    Some("getpass") => "getpass",
                    Some("pwd") => "pwd",
                    Some("re") => "re",
                    Some("warnings") => "warnings",
                    _ => continue,
                };
                let name = alias.name().as_str();
                if !matches!(IntrinsicModule::named(owner).and_then(|m| m.symbol(name)), Some(Binding::Intrinsic(symbol)) if !matches!(symbol, Intrinsic::Declaration(_)))
                {
                    continue;
                }
                (alias, owner, Some(name.to_owned()), name)
            }
            _ => continue,
        };
        imports.push(LocalStaticImport {
            name: alias
                .asname()
                .as_ref()
                .map_or(default_name, |n| n.as_str())
                .into(),
            provider: LocalProvider::Sealed(module_name),
            symbol,
            alias: alias.range(),
            body: TextRange::new(f.body().at(0).start(), f.end()),
            dominated_end,
            initialized: stmt.end(),
        });
    }
}

fn importlib_child(name: &str) -> Option<IntrinsicModule> {
    match name {
        "abc" => Some(IntrinsicModule::ImportlibAbc),
        "_abc" => Some(IntrinsicModule::ImportlibLoaderAbc),
        "machinery" => Some(IntrinsicModule::ImportlibMachinery),
        "_bootstrap_external" => Some(IntrinsicModule::ImportlibBootstrapExternal),
        "metadata" => Some(IntrinsicModule::ImportlibMetadata),
        "readers" => Some(IntrinsicModule::ImportlibReaders),
        "resources" => Some(IntrinsicModule::ImportlibResources),
        "util" => Some(IntrinsicModule::ImportlibUtil),
        _ => None,
    }
}

fn importlib_child_name(module: IntrinsicModule) -> Option<&'static str> {
    match module {
        IntrinsicModule::ImportlibAbc => Some("abc"),
        IntrinsicModule::ImportlibLoaderAbc => Some("_abc"),
        IntrinsicModule::ImportlibMachinery => Some("machinery"),
        IntrinsicModule::ImportlibBootstrapExternal => Some("_bootstrap_external"),
        IntrinsicModule::ImportlibMetadata => Some("metadata"),
        IntrinsicModule::ImportlibReaders => Some("readers"),
        IntrinsicModule::ImportlibResources => Some("resources"),
        IntrinsicModule::ImportlibUtil => Some("util"),
        _ => None,
    }
}

fn stdlib_attribute(
    modules: &[SourceModule],
    owner: ModuleId,
    target: IntrinsicModule,
    attr: ast::ExprAttribute<'_>,
) -> Result<Binding, StdlibMiss> {
    if target == IntrinsicModule::Importlib
        && let Some(child) = importlib_child(attr.attr().as_str())
        && let Some(binding) = modules[owner].imported_child(child, attr.start())
    {
        return Ok(binding);
    }
    stdlib_symbol(modules, target, attr.attr().as_str())
}

fn namespace_root(mut expr: ast::Expr<'_>) -> ast::Expr<'_> {
    while let ast::ExprKind::Attribute(attr) = expr.classify() {
        expr = attr.value();
    }
    expr
}

fn resolve_binding(
    modules: &[SourceModule],
    module: ModuleId,
    expression: ast::Expr<'_>,
) -> Option<Binding> {
    let name = namespace_root(expression).as_name_expr()?.id();
    let binding = *modules[module].bindings.get(name)?;
    resolve_members(modules, module, expression, binding, &mut |_, _| {})
}

fn resolve_members(
    modules: &[SourceModule],
    module: ModuleId,
    expression: ast::Expr<'_>,
    root: Binding,
    read: &mut impl FnMut(Option<(ModuleId, &str)>, Binding),
) -> Option<Binding> {
    let ast::ExprKind::Attribute(attr) = expression.classify() else {
        return Some(root);
    };
    let (origin, binding) = match resolve_members(modules, module, attr.value(), root, read)? {
        Binding::Module(target) => (
            Some((target, attr.attr().as_str())),
            modules[module].source_attribute(&modules[target], attr)?,
        ),
        Binding::IntrinsicModule(target) => {
            (None, stdlib_attribute(modules, module, target, attr).ok()?)
        }
        _ => return None,
    };
    read(origin, binding);
    Some(binding)
}

pub(crate) const LOGGING_CLASSES: &str = "__imre_logging_classes__";
const LOGGING_HANDLER_CLASSES: &str = "__imre_logging_handler_classes__";
const METADATA_VERSION: &str = "__imre_metadata_version__";
const INSPECT_FUNCTIONS: &str = "__imre_inspect_functions__";
const PATH_METADATA: &str = "__imre_path_metadata__";
const CONTEXTLIB_SUPPRESS: &str = "__imre_contextlib_suppress__";
pub(crate) const AST_TRAVERSAL: &str = "__imre_ast_traversal__";
const TEMPFILE_SPOOL: &str = "__imre_tempfile_spool__";
const URLLIB_OPEN: &str = "__imre_urllib_open__";

/// urllib names the checked urlopen module (stdlib/urllib/urlopen_typed.py) owns.
fn urllib_implementation(module: IntrinsicModule, name: &str) -> bool {
    matches!(
        (module, name),
        (IntrinsicModule::UrllibRequest, "urlopen")
            | (
                IntrinsicModule::UrllibError,
                "URLError" | "HTTPError" | "ContentTooShortError"
            )
    )
}
const TEXTWRAP_FUNCTIONS: &str = "__imre_textwrap_functions__";
pub(crate) const FRACTION_CLASS: &str = "__imre_fraction_class__";
pub(crate) const CALENDAR_CLASSES: &str = "__imre_calendar_classes__";
const TEXTWRAP_WRAPPER: &str = "__imre_textwrap_wrapper__";

fn textwrap_implementation(name: &str) -> Option<&'static str> {
    match name {
        "indent" | "dedent" => Some(TEXTWRAP_FUNCTIONS),
        "TextWrapper" | "wrap" | "fill" | "shorten" => Some(TEXTWRAP_WRAPPER),
        _ => None,
    }
}

enum StdlibMiss {
    Sealed,
    Unclaimed,
}

fn checked_stdlib_owner(module: IntrinsicModule, name: &str) -> Option<&'static str> {
    match (module, name) {
        (IntrinsicModule::Contextlib, "suppress") => Some(CONTEXTLIB_SUPPRESS),
        (IntrinsicModule::Inspect, "cleandoc") => Some("inspect"),
        (IntrinsicModule::GenericPath, "_check_arg_types") if os::symbol("stat").is_some() => {
            Some(PATH_METADATA)
        }
        (IntrinsicModule::PosixPath | IntrinsicModule::OsPath, "isabs" | "splitdrive")
            if os::symbol("stat").is_some() =>
        {
            Some(PATH_METADATA)
        }
        (
            IntrinsicModule::GenericPath | IntrinsicModule::PosixPath | IntrinsicModule::OsPath,
            "getsize" | "getmtime" | "getatime" | "getctime",
        ) if os::symbol("stat").is_some() => Some(PATH_METADATA),
        (
            IntrinsicModule::Ast,
            "walk" | "iter_child_nodes" | "iter_fields" | "increment_lineno",
        ) => Some(AST_TRAVERSAL),
        _ => None,
    }
}

/// A selected checked interface owns its misses as well as its public definitions.
fn stdlib_symbol(
    modules: &[SourceModule],
    module: IntrinsicModule,
    name: &str,
) -> Result<Binding, StdlibMiss> {
    if let Some(owner) = checked_stdlib_owner(module, name)
        && let Some(source) = modules.iter().find(|source| source.is_bundled(owner))
    {
        return source.export(name).ok_or(StdlibMiss::Sealed);
    }
    if module == IntrinsicModule::Selectors
        && matches!(
            name,
            "PollSelector" | "DefaultSelector" | "SelectorKey" | "EVENT_READ" | "EVENT_WRITE"
        )
        && let Some(source) = modules.iter().find(|source| source.is_bundled("selectors"))
    {
        return source.export(name).ok_or(StdlibMiss::Sealed);
    }
    if let Some(binding) = module.symbol(name) {
        return Ok(binding);
    }
    let implementation = match module {
        IntrinsicModule::ImportlibMetadata if name == "version" => METADATA_VERSION,
        IntrinsicModule::Tempfile if name == "SpooledTemporaryFile" => TEMPFILE_SPOOL,
        module if urllib_implementation(module, name) => URLLIB_OPEN,
        IntrinsicModule::Logging => (!name.starts_with('_'))
            .then_some(LOGGING_CLASSES)
            .ok_or(StdlibMiss::Sealed)?,
        IntrinsicModule::LoggingHandlers => (!name.starts_with('_'))
            .then_some(LOGGING_HANDLER_CLASSES)
            .ok_or(StdlibMiss::Sealed)?,
        IntrinsicModule::Fractions if name == "Fraction" => FRACTION_CLASS,
        IntrinsicModule::Calendar if matches!(name, "Calendar" | "TextCalendar") => {
            CALENDAR_CLASSES
        }
        IntrinsicModule::Textwrap => textwrap_implementation(name).ok_or(StdlibMiss::Sealed)?,
        _ => return Err(StdlibMiss::Unclaimed),
    };
    let (id, source) = modules
        .iter()
        .enumerate()
        .find(|(_, m)| m.bundled && m.name == implementation)
        .ok_or(StdlibMiss::Sealed)?;
    source.export(name).filter(|b| {
            matches!(b, Binding::Definition(d) if d.module == id &&
                matches!((module, source.parsed.syntax().body().at(d.statement).classify()),
                    (IntrinsicModule::Calendar | IntrinsicModule::Fractions, ast::StmtKind::ClassDef(_))
                    | (IntrinsicModule::ImportlibMetadata, ast::StmtKind::FunctionDef(_))
                    | (IntrinsicModule::Tempfile, ast::StmtKind::ClassDef(_))
                    | (IntrinsicModule::UrllibRequest, ast::StmtKind::FunctionDef(_))
                    | (IntrinsicModule::UrllibError, ast::StmtKind::ClassDef(_))
                    | (IntrinsicModule::Logging, ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_))
                    | (IntrinsicModule::LoggingHandlers, ast::StmtKind::ClassDef(_))
                    | (IntrinsicModule::Textwrap, ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_))))
        }).ok_or(StdlibMiss::Sealed)
}

/// Record package and native archive lookup dependencies for cached builds.
#[derive(Default)]
pub(crate) struct SiteProbes {
    missing: Vec<PathBuf>,
    file_checks: BTreeMap<PathBuf, bool>,
}

impl SiteProbes {
    fn is_file(&mut self, fs: &mut FileSystem<'_>, path: PathBuf) -> bool {
        *self
            .file_checks
            .entry(path)
            .or_insert_with_key(|p| fs.is_file(p))
    }

    fn paired(&mut self, fs: &mut FileSystem<'_>, archive: &Path, stub: &Path) -> bool {
        for file in [archive, stub] {
            if !fs.is_file(file) {
                self.missing.push(file.to_owned());
                return false;
            }
        }
        true
    }

    pub(crate) fn record(&self, inputs: &mut crate::SourceInputs) {
        inputs.missing.extend_from_slice(&self.missing);
        inputs.file_checks.extend(self.file_checks.clone());
    }
}

/// Import path, canonical identity, package flag, search-root index and native archive.
type ModuleFile = (PathBuf, PathBuf, bool, usize, Option<NativeArchive>);

#[derive(Clone, Copy, PartialEq)]
enum ImportUse {
    /// The importer may read any attribute of this namespace.
    Definitions,
    /// Only named members, including any explicit re-exports, have readers.
    Named,
    SourceExports,
    Initialization,
}

enum ModuleText<'a> {
    Text(std::borrow::Cow<'a, str>, crate::SourceKind),
    Disk(crate::DiskSource, String),
}

impl ModuleText<'_> {
    fn disk(path: &Path, bytes: Vec<u8>) -> Result<Self, String> {
        let hash = blake3::hash(&bytes).to_hex().to_string();
        Ok(Self::Disk(crate::DiskSource::decode(path, bytes)?, hash))
    }
}

struct Loader<'a> {
    capture: Option<guarded_imports::Capture>,
    target_platform: Option<&'static str>,
    local_declarations: BTreeSet<String>,
    fs: FileSystem<'a>,
    /// ty only searches typeshed for builtins; record sealed imports missing from its inventory.
    checked_builtin_imports: Vec<(ModuleId, TextRange)>,
    has_checked_only_import: bool,
    inputs: crate::SourceInputs,
    root: PathBuf,
    search_roots: Vec<PathBuf>,
    command_path: command::CommandPath,
    archive_roots: usize,
    /// Explicit file builds keep their normal prohibition on substituting
    /// project files for an installed standard library declaration.
    protect_installed_stdlib: bool,
    site_probes: Option<(HashSet<PathBuf>, &'a mut SiteProbes)>,
    session: Session,
    modules: Vec<SourceModule>,
    by_name: HashMap<String, ModuleId>,
    by_path: HashMap<PathBuf, ModuleId>,
    /// Import site where each active module is currently suspended.
    loading: HashMap<ModuleId, TextSize>,
    /// Newly discovered definition re-exports whose grouped from-import is still loading children.
    pending_reexports: Vec<(ModuleId, ast::name::Name)>,
    /// A from-import of a still-initializing module observes the value at that point.
    partial_value_imports: HashSet<DefinitionId>,
    ordered_imports: bool,
    import_depth: usize,
    allow_imports: bool,
    skip_current_root: bool,
    frozen_modules: bool,
    reachable_only: bool,
    initialization: Vec<(ModuleId, Range<usize>)>,
    guarded: guarded_imports::Schedules,
    pub(crate) errno_names: Vec<String>,
}

impl<'a> Loader<'a> {
    fn new(
        root: PathBuf,
        extension_paths: &[PathBuf],
        python: Option<(&'a crate::CompileOptions, &'a mut SiteProbes)>,
        mut fs: FileSystem<'a>,
    ) -> Result<Self, String> {
        let mut search_roots = Vec::new();
        let mut inputs = crate::SourceInputs::default();
        for path in extension_paths {
            let logical = std::path::absolute(path).map_err(|e| e.to_string())?;
            let directory = fs
                .canonicalize(path)
                .map_err(|e| format!("invalid extension path {}: {e}", path.display()))?;
            if !fs.is_dir(&directory) {
                return Err(format!(
                    "extension path must be a directory: {}",
                    path.display()
                ));
            }
            inputs.directories.push((logical, directory.clone()));
            if !search_roots.contains(&directory) {
                search_roots.push(directory);
            }
        }
        let archive_roots = search_roots.len();
        let mut site_roots = HashSet::new();
        let (options, probes) = python.unzip();
        if let Some(options) = options {
            for dir in options.installed_dirs() {
                let canonical = fs.canonicalize(dir).map_err(|e| e.to_string())?;
                inputs.directories.push((dir.to_owned(), canonical.clone()));
                if options.site_dirs.contains(dir) {
                    site_roots.insert(canonical.clone());
                }
                if !search_roots.contains(&canonical) {
                    search_roots.push(canonical);
                }
            }
        }
        Ok(Self {
            fs,
            target_platform: platform::name(options.and_then(|opts| opts.target_os)),
            local_declarations: BTreeSet::new(),
            archive_roots,
            protect_installed_stdlib: options
                .is_some_and(|options| options.python_startup().is_none()),
            site_probes: probes.map(|probes| (site_roots, probes)),
            session: Session::new(&root, &search_roots)?,
            search_roots,
            command_path: Default::default(),
            inputs,
            checked_builtin_imports: Vec::new(),
            has_checked_only_import: false,
            root,
            modules: Vec::new(),
            by_name: HashMap::new(),
            by_path: HashMap::new(),
            loading: HashMap::new(),
            pending_reexports: Vec::new(),
            partial_value_imports: HashSet::new(),
            ordered_imports: false,
            import_depth: 0,
            allow_imports: true,
            skip_current_root: false,
            frozen_modules: true,
            reachable_only: false,
            initialization: Vec::new(),
            guarded: guarded_imports::Schedules::default(),
            capture: None,
            errno_names: Vec::new(),
        })
    }

    fn add(
        &mut self,
        path: PathBuf,
        identity: PathBuf,
        name: String,
        is_package: bool,
        source: &str,
    ) -> Result<ModuleId, String> {
        self.add_source(
            path,
            identity,
            name,
            is_package,
            ModuleText::Text(source.into(), crate::SourceKind::File),
        )
    }

    fn add_source(
        &mut self,
        path: PathBuf,
        identity: PathBuf,
        name: String,
        is_package: bool,
        input: ModuleText<'_>,
    ) -> Result<ModuleId, String> {
        let (text, kind, disk_hash) = match input {
            ModuleText::Text(text, kind) => (text, kind, None),
            ModuleText::Disk(source, hash) => {
                (source.text.into(), crate::SourceKind::DiskFile, Some(hash))
            }
        };
        let hash = disk_hash.unwrap_or_else(|| blake3::hash(text.as_bytes()).to_hex().to_string());
        self.inputs
            .files
            .push((path.clone(), identity.clone(), hash));
        let source = match crate::normalize_source(&text, kind)
            .map_err(|error| format!("{}: {error}", path.display()))?
        {
            std::borrow::Cow::Borrowed(_) => text.into_owned(),
            std::borrow::Cow::Owned(normalized) => normalized,
        };
        let source = Source::new(&path, source);
        let parsed = self.session.add(&path, &source, kind)?;
        let errors = imre_ast::executable::BindingErrors::check(parsed.suite(), &source);
        if let Some((site, message)) = errors
            .first_symbol()
            .or_else(|| errors.handler.map(|e| (e.range, e.message)))
        {
            return Err(Report::at(&source, &site, message).to_string());
        }
        if let Some((site, message)) = errors.pattern {
            return Err(Report::at(&source, &site, message.checked()).to_string());
        }
        let id = self.modules.len();
        self.by_name.insert(name.clone(), id);
        self.by_path.insert(identity, id);
        self.loading.insert(id, TextSize::new(0));
        self.modules.push(SourceModule {
            path,
            name,
            source,
            doctest_documents: Default::default(),
            name_extents: Default::default(),
            bundled: false,
            initializer_only: false,
            unread_imports: HashSet::new(),
            parsed,
            is_package,
            search_roots: SearchRoots::Single(0),
            archive: None,
            bindings: HashMap::new(),
            type_bindings: HashMap::new(),
            imported_children: HashMap::new(),
            local_static_imports: Vec::new(),
            absent_imports: HashMap::new(),
            absent_types: HashMap::new(),
            aliases: Vec::new(),
            overloads: HashSet::new(),
            value_structs: HashSet::new(),
            type_guards: Vec::new(),
            entry_globals: Vec::new(),
            rebound_values: HashSet::new(),
            path_probes: HashMap::new(),
            snapshots: HashMap::new(),
            executable: Vec::new(),
        });
        Ok(id)
    }

    fn finish(
        mut self,
        entry: ModuleId,
        entry_filename: PathBuf,
        reachable_only: bool,
        profile: Option<&Path>,
    ) -> Result<SourceGraph, String> {
        self.local_source_imports()?;
        self.guarded.finish_local_imports();
        let mut declarations = std::mem::take(&mut self.local_declarations);
        // Resolve against the completed graph. Type-only imports neither run a
        // module initializer nor introduce runtime bindings or import cycles.
        for id in 0..self.modules.len() {
            let parsed = self.modules[id].parsed.clone();
            for index in self.modules[id].type_guards.clone() {
                let ast::StmtKind::If(guard) = parsed.syntax().body().at(index).classify() else {
                    continue; // ordinary runtime-visible type declarations have no guarded imports
                };
                for statement in guard.body() {
                    if let ast::StmtKind::Import(import) = statement.classify() {
                        for alias in import.names() {
                            let full = alias.name().as_str();
                            let name = if alias.asname().is_some() {
                                full
                            } else {
                                full.split('.').next().unwrap()
                            };
                            let found = self
                                .by_name
                                .get(name)
                                .copied()
                                .map(Binding::Module)
                                .or_else(|| {
                                    self.selected_intrinsic(name).map(Binding::IntrinsicModule)
                                });
                            let local = alias.asname().as_ref().map_or(name, |id| id.as_str());
                            if found.is_none() {
                                // The unresolved-import span includes the as-clause.
                                self.absent_type_provider(id, full, local, alias.range());
                            }
                            if let Some(binding) = found {
                                self.modules[id]
                                    .type_bindings
                                    .insert(local.to_owned(), binding);
                            }
                        }
                        continue;
                    }
                    let ast::StmtKind::ImportFrom(import) = statement.classify() else {
                        continue;
                    };
                    let name = self.import_name(id, import)?;
                    // The vendored typing_extensions declaration re-exports
                    // typing.Self. A local or installed provider owns its own
                    // names. A guarded alias never creates a runtime binding.
                    let extensions = name == "typing_extensions"
                        && import
                            .names()
                            .iter()
                            .any(|alias| alias.name().as_str() == "Self")
                        && !self.by_name.contains_key(&name)
                        && self.project_provider(&name)?.is_none()
                        && self.checked_import_declaration(&name)?.as_deref()
                            == Some("stdlib/typing_extensions.pyi");
                    for alias in import.names() {
                        let local = alias.asname().unwrap_or_else(|| alias.name());
                        if extensions
                            && alias.name().as_str() == "Self"
                            && !self.modules[id].bindings.contains_key(local.as_str())
                        {
                            self.modules[id]
                                .type_bindings
                                .insert(local.to_string(), Binding::Intrinsic(Intrinsic::SelfType));
                            continue;
                        }
                        let binding = self
                            .by_name
                            .get(&name)
                            .and_then(|&target| {
                                let target = &self.modules[target];
                                target
                                    .type_bindings
                                    .get(alias.name().as_str())
                                    .copied()
                                    .or_else(|| target.export(alias.name().as_str()))
                            })
                            .or_else(|| {
                                stdlib_symbol(
                                    &self.modules,
                                    self.selected_intrinsic(&name)?,
                                    alias.name().as_str(),
                                )
                                .ok()
                            });
                        if binding.is_none()
                            && import.level() == 0
                            && let Some(owner) = &import.module()
                        {
                            self.absent_type_provider(id, &name, local.as_str(), owner.range());
                        }
                        if let Some(binding) = binding {
                            self.modules[id]
                                .type_bindings
                                .insert(local.to_string(), binding);
                        }
                    }
                    declarations.insert(name);
                }
            }
        }
        self.doctest_program()?;
        let guard_search = self.inputs.missing.len();
        for name in declarations {
            if !self.by_name.contains_key(&name) {
                self.add_declaration_module(&name)?;
            }
        }
        // A previously absent declaration may appear before the next cached build.
        for path in self.inputs.missing.drain(guard_search..) {
            self.inputs.file_checks.insert(path, false);
        }
        self.inputs.missing.sort_unstable();
        self.inputs.missing.dedup();
        let command_path_count = self.command_path.paths.len();
        let mut graph = SourceGraph {
            target_platform: self.target_platform,
            decorated_functions: HashSet::new(),
            open_literal_domains: std::sync::OnceLock::new(),
            command_path_count,
            filesystem_roots: self
                .command_path
                .paths
                .into_iter()
                .chain((!self.skip_current_root).then_some(self.root))
                .chain(self.search_roots.into_iter().skip(command_path_count))
                .collect(),
            command_startup: None,
            python_layout: None,
            virtual_command: false,
            empty_keywords: empty_keywords::EmptyKeywords::default(),
            keyword_bounds: keyword_bounds::KeywordBounds::default(),
            checked_builtin_imports: self.checked_builtin_imports,
            checked_diagnostics: std::cell::RefCell::new(vec![Vec::new(); self.modules.len()]),
            mutable_json: Default::default(),
            entry_profile: profile
                .map(|p| entry_profile::Profile::load(p, &self.modules, &mut self.fs))
                .transpose()?
                .unwrap_or_default(),
            mutable_builtin_len: false,
            plain_native: false,
            policy: crate::OptimizationPolicy::default(),
            reachable: None,
            entry_filename,
            inputs: self.inputs,
            session: self.session,
            ordered_bindings: ordered_imports::Bindings::new(&self.modules),
            modules: self.modules,
            by_name: self.by_name,
            entry,
            initialization: self.initialization,
            guarded: self.guarded,
            errno_names: self.errno_names,
        };
        let exclusions = (0..graph.modules.len())
            .map(|module| (module, graph.entry_profile.ranges(module).collect()))
            .collect::<Vec<_>>();
        graph.session.set_profile_exclusions(exclusions);
        // Reachability and lowering can ask ty for an instance member before
        // the ordinary file check has visited the constructor.
        graph.session.prepare_field_dependencies(&graph);
        graph.bind_decorated_functions();
        if reachable_only {
            graph.reachable = Some(Arc::new(reachability::Reachable::collect(&graph)));
        }
        graph.empty_keywords = empty_keywords::EmptyKeywords::collect(&graph);
        graph.keyword_bounds = keyword_bounds::KeywordBounds::collect(&graph);
        graph.mutable_builtin_len = graph.writes_builtin_len();
        Ok(graph)
    }

    fn scan(&mut self, id: ModuleId) -> Result<(), String> {
        let is_entry = self.is_entry(id);
        let mut selected = None;
        if let Some((text, expected)) = self
            .target_platform
            .and_then(|platform| platform::select(&self.session, id, &self.modules[id], platform))
            && let Ok(parsed) = self.session.replace_source(id, text.clone())
        {
            // Validate the same arena ty and the compiler will use. If a
            // layout would move or lose a statement, restore the original
            // snapshot before binding any names.
            if !parsed.has_syntax_errors()
                && parsed.suite().iter().map(|node| node.range()).eq(expected)
            {
                self.modules[id].parsed = parsed;
                selected = Some(text);
            } else {
                self.modules[id].parsed = self
                    .session
                    .replace_source(id, self.modules[id].source.to_owned())?;
            }
        }
        let parsed = self.modules[id].parsed.clone();
        let suite = parsed.suite();
        // An import-only entry still needs to check each initializer independently.
        if self.modules[id].initializer_only || is_entry {
            self.modules[id].unread_imports = self.session.unread_imports(id, suite, is_entry);
        }
        let mut imports = Vec::new();
        let first_party = self.modules[id].is_program_source();
        let mut declaration = |name: &str| {
            if first_party {
                self.local_declarations.insert(name.to_owned());
            }
        };
        let mut declaration_end = 0;
        for (at, stmt) in suite.iter().enumerate() {
            match stmt.classify() {
                ast::StmtKind::FunctionDef(f) => {
                    function_imports(f, &mut imports, &mut declaration)
                }
                ast::StmtKind::ClassDef(c) => {
                    for f in c.body().iter().filter_map(ast::Stmt::as_function_def_stmt) {
                        function_imports(f, &mut imports, &mut declaration);
                    }
                }
                ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_) => {}
                _ => continue,
            }
            declaration_end = at + 1;
        }
        if !imports.is_empty() {
            for module_name in imports
                .iter()
                .filter_map(|import| match import.provider {
                    LocalProvider::Sealed(name) => Some(name),
                    LocalProvider::Definition(_)
                    | LocalProvider::Published(_)
                    | LocalProvider::PublishedValue(_)
                    | LocalProvider::PublishedModule(_) => None,
                })
                .collect::<std::collections::BTreeSet<_>>()
            {
                if self.intrinsic_module(module_name, None)?.is_none() {
                    // A project provider won lookup. Leave the import in its
                    // original position for ordinary lowering or rejection.
                    // Folding the spelling here could skip its initializer
                    // and silently call an unrelated standard-library API.
                    imports.retain(|import| {
                        !matches!(import.provider, LocalProvider::Sealed(name) if name == module_name)
                    });
                }
            }
            // Typeshed omits CPython's private _translate companion. The import
            // was resolved above against the sealed module's real export.
            self.checked_builtin_imports.extend(
                imports
                    .iter()
                    .filter(|i| {
                        matches!(i.provider, LocalProvider::Sealed("fnmatch"))
                            && i.symbol.as_deref() == Some("_translate")
                    })
                    .map(|i| (id, i.alias)),
            );
            self.modules[id].local_static_imports = imports;
        }
        let mut executable = false;
        let mut segment = 0;
        let mut definition_prefix = false;
        let mut field_separators = Vec::new();
        let mut runtime_classes = Vec::new();
        for (index, statement) in suite.iter().enumerate() {
            if is_entry && self.command_path.prelude.contains(&index) {
                continue;
            }
            if self.modules[id].archive.is_some() && !native_declaration(statement) {
                return Err(self.modules[id].error(&statement,
                    "native stubs allow type-only imports and fully annotated, required positional parameters with an ellipsis body"));
            }
            // Leave the source ordinal intact but do not start an executable
            // segment for a no-op. The blocker search also uses pass when
            // removing an unavailable import between independent imports.
            if matches!(statement.classify(), ast::StmtKind::Pass(_)) {
                continue;
            }
            if let Some((name, slot)) = self.modules[id].import_config_slot(statement) {
                self.bind(id, name, Binding::Intrinsic(slot), &statement)?;
                continue;
            }
            if let ast::StmtKind::If(guard) = statement.classify()
                && let Some(import) = self.version_declaration(id, guard)?
            {
                self.import(id, index, import)
                    .map_err(|error| self.modules[id].error(&import, &error))?;
                self.modules[id].type_guards.push(index);
                continue;
            }
            match statement.classify() {
                ast::StmtKind::If(guard)
                    if (resolve_binding(&self.modules, id, guard.test())
                        == Some(Binding::Intrinsic(Intrinsic::TypeChecking))
                        || local_type_checking_guard(suite.slice(..index), guard))
                        && guard.elif_else_clauses().is_empty()
                        && guard.body().iter().all(|statement| {
                            type_aliases::type_statement(statement)
                                || matches!(statement.classify(), ast::StmtKind::FunctionDef(function)
                                    if signature_declaration(function))
                        }) =>
                {
                    self.modules[id].type_guards.push(index);
                    for stmt in guard.body() {
                        if let (Some(name), Some(value)) = (value_name(stmt), module_value(stmt)) {
                            let known = self.add_alias(id, TypeAlias::Expression(AliasExpr::from_view(&self.modules[id].parsed,value)));
                            self.modules[id]
                                .type_bindings
                                .insert(name.to_owned(), known);
                        }
                    }
                }
                ast::StmtKind::Try(guard)
                    if guard.body().iter().any(|stmt| {
                        matches!(stmt.classify(), ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_))
                    }) =>
                {
                    if let Some(import) = self.sealed_import(guard)?
                    {
                        self.import(id, index, import)
                            .map_err(|error| self.modules[id].error(&import, &error))?;
                        self.modules[id].type_guards.push(index);
                        continue;
                    }
                    if self.reachable_only && !is_entry && self.absent_import(id, index, guard)? {
                        continue;
                    }
                    return Err(
                        self.modules[id].error(&guard, "optional imports have no native lowering")
                    );
                }
                // A bare annotation is not a namespace store. The first
                // actual assignment still determines initialization order.
                ast::StmtKind::AnnAssign(field)
                    if field.simple()
                        && field.value().is_none()
                        && let Some(name) = value_name(statement)
                        && (self.modules[id].bindings.contains_key(name)
                            || !self.session.needs_mutable_slot(id, name)
                                && suite.slice(index + 1..).iter().any(|stmt| {
                                    branch_initializer(stmt) == Some(name)
                                        || matches!(stmt.classify(),ast::StmtKind::Assign(a)
                                    if a.targets().len()>1 && a.targets().iter().any(|target|
                                        target.as_name_expr().is_some_and(|n| n.id()==name)
                                        && self.session.fixed_module_binding(id,target)))
                                })) =>
                {
                    self.modules[id].type_guards.push(index);
                }
                _ if self.alias_declaration(id, statement)? => {
                    self.modules[id].type_guards.push(index);
                }
                ast::StmtKind::TypeAlias(alias) if let Some(name) = alias.name().as_name_expr() => {
                    let binding = self.add_alias(id, TypeAlias::Declaration(index));
                    self.bind(id, name.id(), binding, &statement)?;
                    // Its initializer binds the object in source order. The alias
                    // body can first run when an ordinary operand reads __value__.
                    self.modules[id].executable.push(index);
                }
                ast::StmtKind::FunctionDef(function) => {
                    definition_prefix |= self.partial_source(id)
                        || (is_entry
                            && (!function.decorator_list().is_empty()
                                || !inert_defaults(function.parameters())));
                    let name = function.name().as_str();
                    let current = Binding::Definition(DefinitionId {
                        module: id,
                        statement: index,
                    });
                    let decorated = matches!(function.decorator_list().as_array(), Some([d])
                        if resolve_binding(&self.modules, id, d.expression()) == Some(Binding::Intrinsic(Intrinsic::Overload)));
                    let continues = matches!(self.modules[id].bindings.get(name), Some(Binding::Definition(previous))
                        if previous.module == id && previous.statement + 1 == index && self.modules[id].overloads.contains(&previous.statement));
                    if continues {
                        // Nothing can observe the intermediate name between these
                        // consecutive definitions. Intervening statements still go
                        // through the ordinary static rebind rejection.
                        self.modules[id].bindings.insert(name.into(), current);
                    } else if let Some(Binding::Definition(first) | Binding::Value(first)) =
                        self.modules[id].bindings.get(name).copied()
                        && first.module == id
                        && parsed.syntax().body().at(first.statement).is_function_def_stmt()
                        && self.modules[id].is_program_source()
                        && !decorated
                        && !self.modules[id].overloads.contains(&first.statement)
                        && !self.session.needs_mutable_slot(id, name)
                        && (self.modules[id].rebound_values.contains(&first.statement)
                            || self.session.module_function_declarations(id, name))
                    {
                        let module = &mut self.modules[id];
                        module.rebound_values.insert(first.statement);
                        module
                            .bindings
                            .insert(name.to_owned(), Binding::Value(first));
                    } else {
                        self.bind(id, name, current, &statement)?;
                    }
                    if decorated {
                        self.modules[id].overloads.insert(index);
                    }
                }
                ast::StmtKind::ClassDef(class) => {
                    definition_prefix |= is_entry
                        || self.partial_source(id)
                        || class
                            .body()
                            .iter()
                            .any(|stmt| matches!(stmt.classify(), ast::StmtKind::Assign(_)));
                    self.bind(
                        id,
                        class.name().as_str(),
                        Binding::Definition(DefinitionId {
                            module: id,
                            statement: index,
                        }),
                        &statement,
                    )?;
                }
                ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_) => {
                    // A class initializer can call a function that reads an
                    // import. Static resolution alone cannot prove it ran.
                    self.ordered_imports |= is_entry && definition_prefix;
                    if executable
                        || self.modules[id]
                            .entry_globals
                            .last()
                            .is_some_and(|&at| at >= segment)
                    {
                        // Emit accepted prefixes before the dependency starts:
                        // a literal can fail to allocate, and a guard can raise.
                        let module = &self.modules[id];
                        // An alias of an earlier scalar literal has no dependency on
                        // the next import. Keep emitting the read in source order.
                        let closed_export = |value: ast::Expr<'_>| {
                            literal_export(value)
                                || (!is_entry && module.package_strings(value))
                                || module
                                    .earlier_initializer(id, value)
                                    .is_some_and(ast::Expr::is_literal_expr)
                        };
                        let prefix = module
                            .executable
                            .iter()
                            .rev()
                            .take_while(|&&at| at >= segment)
                            .map(|&at| parsed.syntax().body().at(at));
                        let simple = prefix.clone().all(|stmt| {
                            module_name_guard(stmt)
                                || conditional_imports(&self.modules, id, stmt).is_some()
                                || (module.is_package
                                    && value_name(stmt).is_some()
                                    && module_value(stmt).is_some_and(closed_export))
                        });
                        // Compile the pattern in the prefix segment, before the
                        // dependency runs. Do not borrow a later import for flags.
                        let ordered_value = |value: ast::Expr<'_>| {
                            let regex = Some(Binding::Intrinsic(Intrinsic::RegexCompile));
                            let ascii = Some(Binding::Intrinsic(Intrinsic::RegexAscii));
                            closed_export(value)
                                || matches!(value.classify(), ast::ExprKind::Call(call)
                                    if resolve_binding(&self.modules, id, call.func()) == regex
                                        && call.arguments().keywords().is_empty()
                                        && matches!(call.arguments().args().as_array().map(|[node0,node1]| (node0.classify(),node1,)),
                                            Some((ast::ExprKind::StringLiteral(_) | ast::ExprKind::BytesLiteral(_),flags,))
                                            if resolve_binding(&self.modules, id, flags) == ascii))
                        };
                        let nested_source = module.name.contains('.') && !module.bundled;
                        let ordered = (!module.is_package
                            || nested_source && module.is_program_source())
                            && module.archive.is_none()
                            && prefix.clone().all(|stmt| {
                                module_name_guard(stmt)
                                    || value_name(stmt).is_some()
                                        && module_value(stmt).is_some_and(|value| {
                                            nested_source
                                                || ordered_value(value)
                                                    && module.rebound_target(id, stmt).is_none()
                                        })
                                    || self.partial_source(id) && matches!(stmt.classify(), ast::StmtKind::Expr(_))
                            });
                        // Entry preludes use global slots, not the executable
                        // list. Keep the same ordering for their call assignments.
                        let entry_prefix = !is_entry
                            || !executable
                                && module
                                    .entry_globals
                                    .iter()
                                    .rev()
                                    .take_while(|&&at| at >= segment)
                                    .all(|&at| {
                                        let stmt = &suite.at(at);
                                        matches!(stmt.classify(), ast::StmtKind::Assign(_))
                                            && value_name(*stmt).is_some()
                                            && module_value(*stmt).is_some_and(ordered_value)
                                            && module.rebound_target(id, *stmt).is_none()
                                    });
                        if !entry_prefix || !simple && !ordered {
                            return Err(self.modules[id].error(
                                &statement,
                                "imports must precede executable module statements",
                            ));
                        }
                        if module.is_package && !simple {
                            return Err(module.error(&statement, "reading a partially initialized package requires runtime import ordering. Move this import before executable statements"));
                        }
                        self.ordered_imports |= !simple;
                        self.schedule(id, segment..index);
                        segment = index;
                        executable = false;
                    } else if definition_prefix {
                        // A child can call a definition that already exists in this module.
                        self.schedule(id, segment..index);
                        segment = index;
                    }
                    definition_prefix = false;
                    if self.modules[id]
                        .snapshots
                        .keys()
                        .any(|at| (segment..index).contains(at))
                    {
                        self.schedule(id, segment..index);
                        segment = index;
                    }
                    let pending = self.pending_reexports.len();
                    self.loading.insert(id, statement.start());
                    let imported = self.import(id, index, statement);
                    self.pending_reexports.truncate(pending);
                    imported.map_err(|error| self.modules[id].error(&statement, &error))?;
                    if errno_import(statement).is_some()
                        || self.modules[id].path_probes.contains_key(&index)
                    {
                        // The target decides which forward symbols exist. A failed from-import
                        // must precede the next imported module, even if its alias is unused.
                        self.schedule(id, segment..index + 1);
                        segment = index + 1;
                    }
                }
                ast::StmtKind::Expr(value)
                    if matches!(value.value().classify(), ast::ExprKind::StringLiteral(_)) && !executable => {}
                ast::StmtKind::Assign(_)
                    if value_name(statement).is_some()
                        && matches!(module_value(statement).map(|node|node.classify()), Some(ast::ExprKind::Call(call))
                        if resolve_binding(&self.modules, id, call.func()) == Some(Binding::Intrinsic(Intrinsic::NamedTuple))) =>
                {
                    if let Some(ast::ExprKind::Call(call)) = module_value(statement).map(|node|node.classify())
                        && let Some([_, fields]) = call.arguments().args().as_array()
                    {
                        namedtuple_fields::separators(
                            fields,
                            &self.modules[id].source,
                            &mut field_separators,
                        );
                    }
                    if executable && is_entry {
                        return Err(self.modules[id].error(
                            &statement,
                            "definitions must precede executable module statements",
                        ));
                    }
                    self.bind(
                        id,
                        value_name(statement).unwrap(),
                        Binding::Definition(DefinitionId {
                            module: id,
                            statement: index,
                        }),
                        &statement,
                    )?;
                }
                _ => {
                    if let Some(names) = conditional_imports(&self.modules, id, statement) {
                        for (name, binding) in names {
                            // An assignment to an established module value keeps its slot.
                            // scan_value_writes records its rebinding and checks cyclic reads.
                            if self.modules[id].local_value(id, binding).is_none() {
                                self.bind(id, name, Binding::ConditionalValue, &statement)?;
                            }
                        }
                    }
                    if let ast::StmtKind::If(guard) = statement.classify()
                        && resolve_binding(&self.modules, id, guard.test())
                            == Some(Binding::Intrinsic(Intrinsic::TypeChecking))
                        && let Some([otherwise]) = guard.elif_else_clauses().as_array()
                        && otherwise.test().is_none()
                    {
                        for runtime_statement in otherwise.body() {
                            if let ast::StmtKind::ClassDef(class) = runtime_statement.classify() {
                                runtime_classes.push(class.name().as_str());
                            } else if let Some(name) = value_name(runtime_statement)
                                && module_value(runtime_statement).is_some()
                            {
                                self.bind(id, name, Binding::ConditionalValue, &runtime_statement)?;
                            }
                        }
                    }
                    let mut entry_global = is_entry
                        && !executable
                        && (index < declaration_end
                            || matches!(
                                module_value(statement).map(|node|node.classify()),
                                Some(ast::ExprKind::Call(call)) if resolve_binding(&self.modules, id, call.func()) == Some(Binding::Intrinsic(Intrinsic::RegexCompile))
                            ));
                    if let ast::StmtKind::Assign(assign) = statement.classify()
                        && assign.targets().len() > 1
                        && assign.targets().iter().all(|target| {
                            let Some(name) = target.as_name_expr().map(|n| n.id()) else {
                                return false;
                            };
                            !matches!(
                                name,
                                "__name__"
                                    | "__doc__"
                                    | "__file__"
                                    | "__spec__"
                                    | "__loader__"
                                    | "__package__"
                                    | "__cached__"
                                    | "__builtins__"
                                    | "__path__"
                                    | "__annotations__"
                                    | "__all__"
                                    | "__dir__"
                                    | "__getattr__"
                                    | "__class__"
                            ) && !self.modules[id].bindings.contains_key(name)
                                && self.session.fixed_module_binding(id, target)
                        })
                        && (!is_entry
                            || assign.targets().iter().any(|target| {
                                self.session.needs_module_slot(
                                    id,
                                    target.as_name_expr().unwrap().id(),
                                )
                            }))
                    {
                        let owner = DefinitionId {
                            module: id,
                            statement: index,
                        };
                        for target in assign.targets() {
                            let name = target.as_name_expr().unwrap();
                            self.bind(
                                id,
                                name.id(),
                                Binding::MemberValue(owner, 0),
                                &statement,
                            )?;
                        }
                        self.modules[id]
                            .snapshots
                            .insert(index, ModuleSnapshot::Shared);
                        if is_entry {
                            entry_global = true;
                        }
                    }
                    if let Some((targets, _)) = literal_members(statement)
                        && targets.iter().all(|target| {
                            let name = target.as_name_expr().unwrap().id();
                            !name.starts_with("__")
                                && !self.modules[id].bindings.contains_key(name)
                                && self.session.fixed_module_member(id, target)
                        })
                        && (!is_entry
                            || targets.iter().any(|target| {
                                self.session.needs_module_slot(
                                    id,
                                    target.as_name_expr().unwrap().id(),
                                )
                            }))
                    {
                        let owner = DefinitionId {
                            module: id,
                            statement: index,
                        };
                        for (member, target) in targets.iter().enumerate() {
                            let name = target.as_name_expr().unwrap();
                            self.bind(
                                id,
                                name.id(),
                                Binding::MemberValue(owner, member),
                                &statement,
                            )?;
                        }
                        self.modules[id]
                            .snapshots
                            .insert(index, ModuleSnapshot::Tuple(targets.len()));
                        if is_entry {
                            entry_global = true;
                        }
                    }
                    let choice = if is_entry && executable {
                        None
                    } else {
                        let site = DefinitionId {
                            module: id,
                            statement: index,
                        };
                        self.class_choice(site, statement, &mut segment)
                            .map_err(|error| self.modules[id].error(&statement, &error))?
                    };
                    if is_entry && choice.is_some() {
                        entry_global = true;
                    }
                    let branch = choice
                        .map(|(name, _)| name)
                        .or_else(|| branch_initializer(statement));
                    if is_entry
                        && !entry_global
                        && index >= declaration_end
                        && let Some(name) = value_name(statement)
                            .filter(|_| module_value(statement).is_some())
                            .or(branch)
                        && !self.modules[id].bindings.contains_key(name)
                        && (self.modules[id].implicit_value_name(0) == Some(name)
                            || self.session.needs_module_slot(id, name))
                        && self
                            .session
                            .local_only_store(id, name, declaration_end)
                            .is_none()
                    {
                        entry_global = true;
                    }
                    let initializer = branch.filter(|name| {
                        (entry_global || !is_entry)
                            && !self.modules[id].bindings.contains_key(*name)
                    });
                    if initializer.is_some()
                        && let Some((_, classes)) = choice
                    {
                        // A previous bare import can execute the module while
                        // leaving definitions cold. The snapshots need both.
                        for class in classes {
                            self.activate_definitions(class.module)?;
                        }
                        self.modules[id]
                            .snapshots
                            .insert(index, ModuleSnapshot::ClassChoice(classes));
                    }
                    if let ast::StmtKind::If(guard) = statement.classify()
                        && initializer.is_none()
                        && guard
                            .elif_else_clauses()
                            .last()
                            .is_some_and(|clause| clause.test().is_none())
                    {
                        for statement in guard.body() {
                            let Some(name) = conditional_export_name(statement) else {
                                continue;
                            };
                            // Assignments to existing globals retain their storage and write tracking.
                            if module_value(statement).is_some()
                                && self.modules[id].bindings.contains_key(name)
                            {
                                continue;
                            }
                            if guard.elif_else_clauses().iter().all(|clause| {
                                clause
                                    .body()
                                    .iter()
                                    .any(|other| conditional_export_name(other) == Some(name))
                            }) {
                                self.bind(id, name, Binding::ConditionalValue, &statement)?;
                            }
                        }
                    }
                    if entry_global
                        && let ast::StmtKind::If(guard) = statement.classify()
                        && guard.elif_else_clauses().is_empty()
                        && let Some([ast::StmtKind::ClassDef(class)]) = guard.body().as_array().map(|nodes|nodes.map(|node|node.classify()))
                    {
                        self.bind(
                            id,
                            class.name().as_str(),
                            Binding::ConditionalValue,
                            &statement,
                        )?;
                        self.modules[id].entry_globals.push(index);
                        continue;
                    }
                    self.scan_value_writes(id, statement)?;
                    if let Some(name) = value_name(statement).or(initializer)
                        && (!is_entry || entry_global)
                        && self.modules[id].rebound_target(id, statement).is_none()
                    {
                        self.bind(
                            id,
                            name,
                            Binding::Value(DefinitionId {
                                module: id,
                                statement: index,
                            }),
                            &statement,
                        )?;
                        if self.session.needs_mutable_slot(id, name) {
                            self.modules[id].rebound_values.insert(index);
                        }
                    }
                    if entry_global {
                        self.modules[id].entry_globals.push(index);
                        continue;
                    }
                    executable = true;
                    self.modules[id].executable.push(index);
                }
            }
        }
        if is_entry && declaration_end != 0 {
            let module = &mut self.modules[id];
            // Optional imports and type aliases keep their import-scan rules. Execute
            // their prefix in the same initializer as the intervening declarations.
            let prefix = module
                .executable
                .partition_point(|&index| index < declaration_end);
            if prefix != 0 {
                module
                    .entry_globals
                    .extend(module.executable.drain(..prefix));
                module.entry_globals.sort_unstable();
            }
        }
        if let Some(name) = self.modules[id].implicit_value_name(0) {
            let module = &mut self.modules[id];
            if let std::collections::hash_map::Entry::Vacant(entry) =
                module.bindings.entry(name.into())
            {
                entry.insert(Binding::Value(DefinitionId {
                    module: id,
                    statement: 0,
                }));
                if self.session.needs_mutable_slot(id, name) {
                    module.rebound_values.insert(0);
                }
            }
            if is_entry {
                module.entry_globals.insert(0, 0);
            }
        }
        // Expose otherwise unbound classes after module initialization. Preserve the
        // existing resolution of names assigned or imported elsewhere in the module.
        for name in runtime_classes {
            self.modules[id]
                .bindings
                .entry(name.to_owned())
                .or_insert(Binding::RuntimeClass);
        }
        self.modules[id].value_structs =
            self.session
                .classes_with_module_decorator(id, &parsed, |target| {
                    resolve_binding(&self.modules, id, target)
                        == Some(Binding::Intrinsic(Intrinsic::Struct))
                });
        if !field_separators.is_empty() {
            let module = &mut self.modules[id];
            let mut source = selected.unwrap_or_else(|| module.source.to_owned());
            for range in field_separators {
                let spaces = " ".repeat(range.len());
                source.replace_range(range, &spaces);
            }
            module.parsed = self.session.replace_source(id, source)?;
        }
        self.loading.remove(&id);
        if is_entry
            && let Some(Range { start, .. }) = self.modules[id].ordered_script()
            && segment < start
        {
            self.schedule(id, segment..start);
            segment = start;
        }
        self.schedule(id, segment..suite.len());
        Ok(())
    }

    /// Record writes to established values, including those inside module-level control flow.
    fn scan_value_writes(&mut self, id: ModuleId, statement: ast::Stmt<'_>) -> Result<(), String> {
        let module = &mut self.modules[id];
        for stmt in value_writes([statement]) {
            if let Some(first) = module.local_value(id, stmt) {
                if self.partial_value_imports.contains(&first) {
                    return Err(module.error(&stmt,
                        "rebinding a value already imported during cyclic initialization requires a runtime namespace"));
                }
                module.rebound_values.insert(first.statement);
            }
        }
        Ok(())
    }

    /// Preserve the original spelling of target-dependent symbols even when imported under an alias.
    fn named_import(&mut self, binding: Binding, name: &str) -> Binding {
        if binding != Binding::Intrinsic(Intrinsic::ErrnoAttribute) {
            return binding;
        }
        let slot = self
            .errno_names
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| {
                self.errno_names.push(name.to_owned());
                self.errno_names.len() - 1
            });
        Binding::Intrinsic(Intrinsic::ErrnoFrom(slot))
    }

    fn bind(
        &mut self,
        module: ModuleId,
        name: &str,
        binding: Binding,
        node: &impl Ranged,
    ) -> Result<(), String> {
        if self.modules[module].bindings.get(name) == Some(&Binding::ConditionalValue) {
            self.modules[module].bindings.insert(name.into(), binding);
            return Ok(());
        }
        if let Some(&previous) = self.modules[module].bindings.get(name) {
            // Dotted imports can reach the same package through an intrinsic or a source child.
            if let (Binding::Module(package), Binding::IntrinsicModule(intrinsic))
            | (Binding::IntrinsicModule(intrinsic), Binding::Module(package)) =
                (previous, binding)
                && self.modules[package].bundled
                && self.modules[package].is_package
                && IntrinsicModule::named(&self.modules[package].name) == Some(intrinsic)
            {
                self.modules[module]
                    .bindings
                    .insert(name.into(), Binding::Module(package));
                return Ok(());
            }
            if previous != binding {
                return Err(self.modules[module]
                    .error(node, &format!("static binding {name:?} cannot be rebound")));
            }
        } else {
            self.modules[module].bindings.insert(name.into(), binding);
        }
        Ok(())
    }

    /// A dotted alias follows visible package attributes after loading the physical leaf.
    fn aliased_import(&self, name: &str) -> Result<Binding, String> {
        let mut parts = name.split('.');
        let root = parts.next().unwrap();
        let mut binding = Binding::Module(self.by_name[root]);
        for part in parts {
            binding = match binding {
                Binding::Module(parent) => self.modules[parent].export(part).or_else(|| {
                    // A loaded child may not be published on its parent yet.
                    let child = format!("{}.{part}", self.modules[parent].name);
                    self.by_name.get(&child).copied().map(Binding::Module)
                }),
                Binding::IntrinsicModule(module) => stdlib_symbol(&self.modules, module, part).ok(),
                _ => None,
            }
            .ok_or_else(|| format!("cannot resolve {part:?} in dotted import {name:?}"))?;
        }
        Ok(binding)
    }

    fn may_have_getattr(&self, id: ModuleId) -> bool {
        let source = &self.modules[id];
        let at = self
            .loading
            .get(&id)
            .copied()
            .unwrap_or_else(|| source.parsed.syntax().end());
        source.bindings.contains_key("__getattr__")
            || !self
                .session
                .import_precedes_stores(id, "__getattr__", at, &source.type_guards)
    }

    fn package_child(
        &mut self,
        parent: ModuleId,
        member: &str,
        source_exports: bool,
    ) -> Result<Binding, String> {
        let name = format!("{}.{member}", self.modules[parent].name);
        if self.may_have_getattr(parent) {
            return Err(format!(
                "cannot resolve {name:?} without calling the package's __getattr__"
            ));
        }
        if self.session.initial_module_member(parent, member)
            == Some(crate::analysis::ModuleMember::Method)
        {
            return Err(format!(
                "{member:?} is a builtin module attribute of {:?}, so this from-import cannot select {name:?}",
                self.modules[parent].name
            ));
        }
        if let Some(&child) = self.by_name.get(&name)
            && self.loading.contains_key(&child)
            && self.partial_source(child)
        {
            // A fromlist can find the loading child before its parent publishes it.
            self.ordered_imports = true;
            return Ok(Binding::Module(child));
        }
        self.load_source(
            &name,
            if source_exports {
                ImportUse::SourceExports
            } else {
                ImportUse::Definitions
            },
        )
        .map(Binding::Module)
    }

    /// Freeze a missing top-level dependency only if none of the configured
    /// roots can provide it. Keep negative probes as cache dependencies, even
    /// for file types the native loader cannot compile. A present extension
    /// might fail for a completely different reason.
    fn missing_top_level(&mut self, name: &str) -> bool {
        if !cfg!(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_env = "gnu"
        )) || !self.allow_imports
            || !name.is_ascii()
            || name.contains('.')
            || name.starts_with("__")
            || self.by_name.contains_key(name)
            || self.selected_intrinsic(name).is_some()
            || INTRINSIC_MODULES.contains(&name)
            || imre_ast::providers::BUILTIN_MODULES.contains(&name)
            || imre_ast::providers::is_frozen(name, || true)
            || imre_ast::providers::is_native_package(name)
            || imre_ast::providers::is_native_fallback(name)
            || vendored_stdlib_declaration(name).is_some()
            || bundled_runtime_source(name).is_some()
            || ruff_python_stdlib::sys::is_known_standard_library(
                crate::version::LANGUAGE.minor,
                name,
            )
        {
            return false;
        }
        for index in self.search_order(self.search_roots.len()) {
            let root = Self::root_at(&self.root, &self.search_roots, index);
            let base = root.join(name);
            let paths = std::iter::once(base.clone()).chain(
                [
                    "py",
                    "pyc",
                    "pyi",
                    "so",
                    "abi3.so",
                    "cpython-314-x86_64-linux-gnu.so",
                ]
                .into_iter()
                .chain(imre_ast::NATIVE_ARCHIVE_EXTENSIONS)
                .map(|ext| base.with_extension(ext)),
            );
            for path in paths {
                if self.fs.exists(&path) || !matches!(path.try_exists(), Ok(false)) {
                    return false;
                }
                self.inputs.missing.push(path);
            }
        }
        true
    }

    /// Preserve only a literal fallback and, optionally, the caught error
    /// after its traceback has been cleared. Never run this path for a
    /// dependency whose own initialization could raise ModuleNotFoundError.
    fn absent_import(
        &mut self,
        id: ModuleId,
        index: usize,
        guard: ast::StmtTry<'_>,
    ) -> Result<bool, String> {
        let Some(ast::StmtKind::Import(import)) = guard.body().first().map(|node| node.classify())
        else {
            return Ok(false);
        };
        let Some([alias]) = import.names().as_array() else {
            return Ok(false);
        };
        let Some([handler]) = guard.handlers().as_array() else {
            return Ok(false);
        };
        let Some(kind) = handler.type_() else {
            return Ok(false);
        };
        let module = alias.name().as_str();
        let caught = handler.name().as_ref().map(|n| n.as_str());
        let source = &self.modules[id];
        if guard.body().slice(1..).iter().any(|s| {
            !matches!(s.classify(), ast::StmtKind::Assign(a) if value_name(s).is_some() && a.value().is_none_literal_expr())
        })
            || guard.handlers().iter().any(|handler|handler.is_star())
            || !guard.finalbody().is_empty()
            || import.is_lazy()
            || alias.asname().is_some()
            || !matches!(kind.classify(), ast::ExprKind::Name(n) if n.id() == "ModuleNotFoundError")
            || self.session.name_lookup(id, &kind, &source.type_guards, false)
                != Some(NameLookup::Implicit)
            || caught.is_some_and(|n| {
                source.bindings.contains_key(n)
                    || n == module
                    || n.starts_with("__")
                    || is_builtin_name(n)
            })
        {
            return Ok(false);
        }
        let mut values = Vec::new();
        let mut names = HashSet::new();
        let mut saved = false;
        for statement in handler.body() {
            let ast::StmtKind::Assign(assignment) = statement.classify() else {
                return Ok(false);
            };
            let Some(name) = value_name(statement) else {
                return Ok(false);
            };
            if !names.insert(name)
                || is_builtin_name(name)
                || name.starts_with("__")
                || caught == Some(name)
                || source.bindings.contains_key(name)
            {
                return Ok(false);
            }
            let value = match assignment.value().classify() {
                ast::ExprKind::NoneLiteral(_) => AbsentValue::None,
                ast::ExprKind::NumberLiteral(lit) if matches!(&lit.value(), ast::Number::Int(n) if n.as_i64() == Some(0)) => {
                    AbsentValue::Zero
                }
                ast::ExprKind::Call(call)
                    if !saved
                        && call.arguments().keywords().is_empty()
                        && matches!(
                            call.arguments()
                                .args()
                                .as_array()
                                .map(|nodes| nodes.map(|node| node.classify())),
                            Some([ast::ExprKind::NoneLiteral(_)])
                        )
                        && matches!(call.func().classify(), ast::ExprKind::Attribute(a)
                            if a.attr().as_str() == "with_traceback"
                            && matches!(&a.value().classify(), ast::ExprKind::Name(n) if Some(n.id()) == caught)) =>
                {
                    saved = true;
                    AbsentValue::Error(module.to_owned())
                }
                _ => return Ok(false),
            };
            if name == module && !matches!(value, AbsentValue::None) {
                return Ok(false);
            }
            values.push((name, value));
        }
        if !names.contains(module) || !self.missing_top_level(module) {
            return Ok(false);
        }
        let def = DefinitionId {
            module: id,
            statement: index,
        };
        for (member, (name, _)) in values.iter().enumerate() {
            self.bind(id, name, Binding::MemberValue(def, member), &guard)?;
        }
        let snapshot = ModuleSnapshot::Absent {
            alias: alias.name().range(),
            values: values.into_iter().map(|(_, v)| v).collect(),
        };
        self.modules[id].snapshots.insert(index, snapshot);
        Ok(true)
    }

    /// Select an infallible export before recording bindings. The intrinsic
    /// resolver still verifies provider identity and records shadow probes.
    /// A missing symbol never proves the handler will run: the frontend may
    /// simply have no implementation for an existing Python export.
    fn sealed_import<'s>(
        &mut self,
        guard: ast::StmtTry<'s>,
    ) -> Result<Option<ast::Stmt<'s>>, String> {
        let Some([stmt @ ast::StmtKind::ImportFrom(import)]) = guard
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return Ok(None);
        };
        let Some([handler]) = guard.handlers().as_array() else {
            return Ok(None);
        };
        let (Some(name), Some([alias])) = (
            import.module().map(|id| id.as_str()),
            import.names().as_array(),
        ) else {
            return Ok(None);
        };
        if guard.handlers().iter().any(|handler| handler.is_star())
            || !guard.orelse().is_empty()
            || !guard.finalbody().is_empty()
            || handler.name().is_some()
            || !matches!(handler.type_().map(|node|node.classify()), Some(ast::ExprKind::Name(n)) if n.id() == "ImportError")
            || import.is_lazy()
            || import.level() != 0
        {
            return Ok(None);
        }
        let exported = alias.name().as_str();
        let declaration = self.reachable_only
            && matches!(
                (name, exported),
                ("typing", "AnyStr" | "Never" | "override") | ("warnings", "deprecated")
            );
        if !declaration {
            // Start with the target credential table and the native math
            // module. Other adapters can contain declarations, synthetic
            // members or names whose initialization executes Python.
            let Some(owner) = self.selected_intrinsic(name) else {
                return Ok(None);
            };
            if !matches!(
                (owner, owner.symbol(exported)),
                (
                    IntrinsicModule::Os,
                    Some(Binding::Intrinsic(Intrinsic::Credential(_)))
                ) | (IntrinsicModule::Math, Some(Binding::Intrinsic(_)))
            ) {
                return Ok(None);
            }
            let Some([fallback]) = handler.body().as_array() else {
                return Ok(None);
            };
            let ast::StmtKind::ImportFrom(other) = fallback.classify() else {
                return Ok(None);
            };
            let Some([replacement]) = other.names().as_array() else {
                return Ok(None);
            };
            if other.is_lazy()
                || other.level() != 0
                || replacement.name().as_str() == "*"
                || other.module().map(|m| m.as_str()) != Some(name)
                || replacement
                    .asname()
                    .unwrap_or_else(|| replacement.name())
                    .as_str()
                    != alias.asname().unwrap_or_else(|| alias.name()).as_str()
            {
                return Ok(None);
            }
        }
        let Some(owner) = self.intrinsic_module(name, Some(import.names()))? else {
            return Ok(None);
        };
        if declaration
            && !matches!(
                owner.symbol(exported),
                Some(Binding::Intrinsic(
                    Intrinsic::Declaration(_) | Intrinsic::Override
                ))
            )
        {
            return Ok(None);
        }
        Ok(Some(stmt.view()))
    }

    /// Select one source-ordered declaration import under a proven
    /// true version test. The import must resolve to the real sealed
    /// module. A user module, dynamic test or other effect keeps its
    /// ordinary initialization path.
    fn version_declaration<'s>(
        &mut self,
        id: ModuleId,
        guard: ast::StmtIf<'s>,
    ) -> Result<Option<ast::Stmt<'s>>, String> {
        let Some((version, true)) = type_aliases::version_test(guard.test()) else {
            return Ok(None);
        };
        let Some([stmt @ ast::StmtKind::ImportFrom(import)]) = guard
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return Ok(None);
        };
        let (Some(name), Some([alias])) = (
            import.module().map(|id| id.as_str()),
            import.names().as_array(),
        ) else {
            return Ok(None);
        };
        if import.is_lazy()
            || import.level() != 0
            || !matches!(name, "warnings" | "typing")
            || resolve_binding(&self.modules, id, version)
                != Some(Binding::Intrinsic(Intrinsic::SysVersionInfo))
        {
            return Ok(None);
        }
        let Some(owner) = self.intrinsic_module(name, Some(import.names()))? else {
            return Ok(None);
        };
        Ok(matches!(
            owner.symbol(alias.name().as_str()),
            Some(Binding::Intrinsic(
                Intrinsic::Declaration(
                    "warnings.deprecated"
                        | "typing.AnyStr"
                        | "typing.Collection"
                        | "collections.abc.Collection"
                        | "typing.Never"
                        | "typing.TypeGuard"
                        | "typing.NoReturn"
                        | "typing.TypedDict"
                ) | Intrinsic::Override
            ))
        )
        .then_some(stmt.view()))
    }

    fn import(
        &mut self,
        id: ModuleId,
        index: usize,
        statement: ast::Stmt<'_>,
    ) -> Result<(), String> {
        match statement.classify() {
            ast::StmtKind::Import(import) => {
                if import.is_lazy() {
                    return Err("lazy imports are unsupported".into());
                }
                for alias in import.names() {
                    let name = alias.name().as_str();
                    let unread = self.modules[id].unread_imports.contains(&alias.range());
                    if let Some(module) = self.intrinsic_module(name, None)? {
                        self.modules[id].import_child(alias.name().id(), module, statement.end());
                        // Resolution here proves this module exists even if
                        // ty's bundled typeshed has no corresponding stub.
                        self.checked_builtin_imports.push((id, alias.range()));
                        if alias.asname().is_none()
                            && let Some((local, _)) = name.split_once('.')
                            && let Some(namespace) = IntrinsicModule::named(local)
                        {
                            self.bind(id, local, Binding::IntrinsicModule(namespace), &alias)?;
                            continue;
                        }
                        let local = alias.asname().unwrap_or_else(|| alias.name());
                        self.bind(id, local.as_str(), Binding::IntrinsicModule(module), &alias)?;
                        continue;
                    }
                    let usage = if unread {
                        ImportUse::Initialization
                    } else if self.is_entry(id) && !name.contains('.') {
                        ImportUse::Named
                    } else {
                        ImportUse::Definitions
                    };
                    let target = self.load_source(name, usage)?;
                    if usage == ImportUse::Named
                        && !self.modules[target].unread_imports.is_empty()
                        && self.reads_namespace(id, alias, target)
                    {
                        self.activate_definitions(target)?;
                    }
                    let (local, binding) = if let Some(local) = &alias.asname() {
                        (local.as_str(), self.aliased_import(name)?)
                    } else {
                        let root = name.split('.').next().unwrap();
                        (root, Binding::Module(self.by_name[root]))
                    };
                    self.bind(id, local, binding, &alias)?;
                }
            }
            ast::StmtKind::ImportFrom(import) => {
                if import.is_lazy() {
                    return Err("lazy imports are unsupported".into());
                }
                if import.level() > 0 {
                    let module = &self.modules[id];
                    if module.bindings.contains_key("__package__")
                        || !self.session.import_precedes_stores(
                            id,
                            "__package__",
                            import.start(),
                            &module.type_guards,
                        )
                    {
                        return Err("relative import may use a rebound __package__".into());
                    }
                }
                let name = self.import_name(id, import)?;
                if import
                    .names()
                    .iter()
                    .any(|alias| alias.name().as_str() == "*")
                {
                    return self.import_star(id, &name, import);
                }
                if import.level() == 0
                    && name == "imre._calendar"
                    && let Some([alias]) = import.names().as_array()
                    && alias.name().as_str() == "month_grid"
                {
                    if !self.modules[id].is_bundled(CALENDAR_CLASSES) {
                        return Err("the private calendar grid builder is not importable".into());
                    }
                    if let Some(module) = &import.module() {
                        self.checked_builtin_imports.push((id, module.range()));
                    }
                    self.checked_builtin_imports.push((id, alias.range()));
                    let local = alias.asname().unwrap_or_else(|| alias.name());
                    return self.bind(
                        id,
                        local.as_str(),
                        Binding::Intrinsic(Intrinsic::Named("imre._calendar.month_grid")),
                        &alias,
                    );
                }
                if import.level() == 0
                    && name == "imre._zipimport"
                    && let Some([alias]) = import.names().as_array()
                    && alias.name().as_str() == "open_index"
                {
                    if !self.modules[id].is_bundled("zipimport") {
                        return Err(
                            "the private zipimport directory opener is not importable".into()
                        );
                    }
                    let local = alias.asname().unwrap_or_else(|| alias.name());
                    return self.bind(
                        id,
                        local.as_str(),
                        Binding::Intrinsic(Intrinsic::ZipImportIndex),
                        &alias,
                    );
                }
                if import.level() == 0 && name == "imre._logging" {
                    if !self.modules[id].is_bundled(LOGGING_CLASSES) {
                        return Err("the private logging implementation is not importable".into());
                    }
                    for alias in import.names() {
                        let method = match alias.name().as_str() {
                            "_rename_handler" => Intrinsic::HandlerRename,
                            "_Lock" => Intrinsic::HandlerLock,
                            "_lookup_handler" => Intrinsic::HandlerLookup,
                            "_handler_names" => Intrinsic::HandlerNames,
                            "_file_encoding_uses_utf8" => Intrinsic::FileEncodingUsesUtf8,
                            "_print_active_exception" => Intrinsic::PrintActiveException,
                            "_Level" => Intrinsic::HandlerLevelType,
                            "_TextOutput" => Intrinsic::TextOutputType,
                            "_fallback" => Intrinsic::HandlerFallback,
                            _ => {
                                return Err(format!(
                                    "unknown private logging symbol: {}",
                                    alias.name()
                                ));
                            }
                        };
                        let local = alias.asname().unwrap_or_else(|| alias.name());
                        self.bind(id, local.as_str(), Binding::Intrinsic(method), &alias)?;
                    }
                    return Ok(());
                }
                let unread = self.modules[id].unread_imports.contains(&import.range());
                if import.level() == 0
                    && let Some(module) = self.intrinsic_module(&name, Some(import.names()))?
                {
                    if let Some(owner) = &import.module() {
                        self.modules[id].import_child(owner.id(), module, statement.end());
                    }
                    for alias in import.names() {
                        if module == IntrinsicModule::Logging && alias.name().as_str() == "handlers"
                        {
                            self.intrinsic_module("logging.handlers", None)?;
                        }
                        // A from-import loads the child before reading the package attribute.
                        let binding = if module == IntrinsicModule::Importlib
                            && let Some(child) = importlib_child(alias.name().as_str())
                        {
                            let qualified = Name::concat(&["importlib.", alias.name().as_str()]);
                            self.intrinsic_module(&qualified, None)?;
                            self.modules[id].import_child(&qualified, child, statement.end());
                            Some(Binding::IntrinsicModule(child))
                        } else if module == IntrinsicModule::Sys && alias.name().as_str() == "pycache_prefix" {
                            return Err("from-importing mutable sys.pycache_prefix is unsupported; use qualified access".into());
                        } else {
                            let member = alias.name().as_str();
                            match stdlib_symbol(&self.modules, module, member) {
                                Ok(binding) => Some(binding),
                                Err(_) if bundled_package(&name)
                                    && bundled_runtime_source(&format!("{name}.{member}")).is_some() =>
                                {
                                    let parent = self.load_module(&name)?;
                                    let binding = match self.modules[parent].export(member) {
                                        Some(binding) => binding,
                                        None => self.package_child(parent, member, true)?,
                                    };
                                    Some(binding)
                                }
                                Err(_) if sealed_package_child(&name) && bundled_runtime_source(&name).is_some() => {
                                    let provider = self.load_source(&name, ImportUse::SourceExports)?;
                                    self.modules[provider].export(member)
                                }
                                Err(_) => None,
                            }
                        }
                        .filter(|binding| {
                            self.reachable_only
                                // These declarations have checked annotation or
                                // decorator semantics. Runtime use is separate.
                                || matches!(
                                    binding,
                                    Binding::Intrinsic(Intrinsic::Declaration("typing.NoReturn" | "typing.Never" | "typing.TypeGuard" | "typing.TypedDict" | "typing.AnyStr" | "typing.SupportsIndex" | "typing.SupportsInt" | "typing.SupportsFloat" | "typing.Collection" | "collections.abc.Collection" | "warnings.deprecated"))
                                )
                                || !matches!(
                                    binding,
                                    Binding::Intrinsic(Intrinsic::Declaration(_))
                                        | Binding::IntrinsicModule(IntrinsicModule::Declaration(_))
                                )
                        })
                        .ok_or_else(|| {
                            format!(
                                "unsupported sealed standard-library export {name}.{}",
                                alias.name()
                            )
                        })?;
                        if binding
                            == Binding::Intrinsic(Intrinsic::Fnmatch(FnmatchOperation::Parts))
                            || binding == Binding::IntrinsicModule(IntrinsicModule::ReConstants)
                            || module == IntrinsicModule::EmailHeaderValueParser
                            || matches!(
                                (module, binding),
                                (
                                    IntrinsicModule::Socket,
                                    Binding::Intrinsic(Intrinsic::StringConstant(_))
                                )
                            )
                        {
                            self.checked_builtin_imports.push((id, alias.range()));
                        }
                        if binding == Binding::Intrinsic(Intrinsic::BuiltinsLen) {
                            return Err("from builtins import len needs an import-time snapshot; use a qualified lookup".into());
                        }
                        let binding = if let Binding::Intrinsic(
                            symbol @ (Intrinsic::BuiltinsLast | Intrinsic::Stdout),
                        ) = binding
                        {
                            // Typeshed omits the interactive name; this import
                            // performs the real lookup and may raise ImportError.
                            if symbol == Intrinsic::BuiltinsLast {
                                self.checked_builtin_imports.push((id, alias.range()));
                            }
                            self.modules[id]
                                .snapshots
                                .insert(index, ModuleSnapshot::Intrinsic(symbol));
                            Binding::Value(DefinitionId {
                                module: id,
                                statement: index,
                            })
                        } else {
                            binding
                        };
                        let local = alias.asname().unwrap_or_else(|| alias.name());
                        let binding = self.named_import(binding, alias.name().as_str());
                        if matches!(
                            (module, alias.name().as_str()),
                            (IntrinsicModule::Collections, "_count_elements")
                                | (IntrinsicModule::Struct, "_clearcache")
                                | (IntrinsicModule::Typing, "_type_check")
                        ) {
                            self.checked_builtin_imports.push((id, alias.range()));
                        }
                        self.bind(id, local.as_str(), binding, &alias)?;
                    }
                    if let Some(name) = &import.module() {
                        self.checked_builtin_imports.push((id, name.range()));
                    }
                    return Ok(());
                }
                // Loading a new child briefly publishes the module on this package. A
                // from-import in the package can immediately replace that very binding.
                let fresh_child = name.rsplit_once('.').and_then(|(parent, child)| {
                    (parent == self.modules[id].name && !self.by_name.contains_key(&name))
                        .then_some(child)
                });
                // Only a from-import may read an explicitly ready binding from a loading module.
                let target = match self.by_name.get(&name).copied() {
                    Some(target)
                        if self.loading.contains_key(&target)
                            && (self.modules[target].is_package || self.partial_source(target)) =>
                    {
                        target
                    }
                    _ if unread => self.load_source(&name, ImportUse::Initialization)?,
                    _ => self.load_source(&name, ImportUse::Named)?,
                };
                if !self.modules[target].is_package
                    && self.may_have_getattr(target)
                    && let Some(hook) = self.path_probe(target, import)?
                {
                    self.modules[id].path_probes.insert(index, hook);
                    self.ordered_imports = true;
                }
                for (member, alias) in import.names().iter().enumerate() {
                    let binding = if let Some(binding) =
                        self.modules[target].export(alias.name().as_str())
                    {
                        if self.loading.contains_key(&target) {
                            let package = self.modules[target].is_package;
                            let available = match binding {
                                Binding::Definition(def) => {
                                    let statement = &self.modules[def.module]
                                        .parsed
                                        .syntax()
                                        .body()
                                        .at(def.statement);
                                    // A completed child may have supplied this name in
                                    // an earlier from-import of the loading package.
                                    let published = || {
                                        package
                                            && !self.loading.contains_key(&def.module)
                                            && !self.pending_reexports.iter().any(|(id, name)| {
                                                *id == target && *name == alias.name().id()
                                            })
                                    };
                                    let ready = self.partial_source(target)
                                        && self.initialized(def)
                                        && match statement.classify() {
                                            ast::StmtKind::FunctionDef(f) => {
                                                f.decorator_list().is_empty()
                                                    && (def.module == target || published())
                                            }
                                            ast::StmtKind::ClassDef(_) => published(),
                                            _ => false,
                                        };
                                    self.ordered_imports |= ready;
                                    ready
                                }
                                Binding::Value(def) | Binding::MemberValue(def, _) => {
                                    package && self.initialized(def)
                                }
                                Binding::TypeAlias(owner, index)
                                    if let TypeAlias::Declaration(statement) =
                                        self.modules[owner].aliases[index] =>
                                {
                                    package
                                        && self.initialized(DefinitionId {
                                            module: owner,
                                            statement,
                                        })
                                }
                                Binding::ConditionalValue | Binding::RuntimeClass => false,
                                _ => package,
                            };
                            if !available {
                                return Err(format!("cyclic import through {name:?}"));
                            }
                        }
                        if let Binding::Module(child) = binding {
                            if self.loading.contains_key(&child) {
                                return Err(format!(
                                    "cyclic import through {:?}",
                                    self.modules[child].name
                                ));
                            }
                            if !unread {
                                self.activate_definitions(child)?;
                            }
                        }
                        binding
                    } else if self.modules[target].is_package {
                        self.package_child(target, alias.name().as_str(), false)?
                    } else if !self.loading.contains_key(&target)
                        && self.modules[target].archive.is_none()
                        // A stored binding rejected by export() is deliberately private.
                        && !self.modules[target].bindings.contains_key(alias.name().as_str())
                        && self.session.imports_module_member(target, alias.name().as_str())
                    {
                        Binding::ConditionalValue
                    } else {
                        return Err(format!(
                            "module {name:?} has no static binding {:?}",
                            alias.name().as_str()
                        ));
                    };
                    if let Binding::Value(def) = binding
                        && self.loading.contains_key(&def.module)
                    {
                        self.partial_value_imports.insert(def);
                    }
                    let binding = if let Binding::Value(def) = binding
                        && self.modules[def.module]
                            .rebound_values
                            .contains(&def.statement)
                    {
                        let ModuleSnapshot::Values(values) = self.modules[id]
                            .snapshots
                            .entry(index)
                            .or_insert_with(|| ModuleSnapshot::Values(Vec::new()))
                        else {
                            unreachable!("a from-import has a single source module")
                        };
                        let member = values.len();
                        values.push(def);
                        Binding::MemberValue(
                            DefinitionId {
                                module: id,
                                statement: index,
                            },
                            member,
                        )
                    } else {
                        binding
                    };
                    let local = alias.asname().unwrap_or_else(|| alias.name());
                    // IMPORT_NAME resolves the whole fromlist before Python stores its aliases.
                    if self.modules[id].is_package
                        && self.modules[target].is_package
                        && member + 1 < import.names().len()
                        && matches!(binding, Binding::Definition(_))
                        && self.modules[id].bindings.get(local.as_str()) != Some(&binding)
                    {
                        self.pending_reexports.push((id, local.id().into()));
                    }
                    if fresh_child == Some(local.as_str())
                        && let Some(current) = self.modules[id].bindings.get_mut(local.as_str())
                        && *current == Binding::Module(target)
                    {
                        *current = binding;
                    } else {
                        self.bind(id, local.as_str(), binding, &alias)?;
                    }
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    /// Supplying package roots makes third-party imports ordinary source
    /// imports. A missing wheel must remain missing, even for a name with
    /// a built-in adapter in standalone programs.
    fn selected_intrinsic(&self, name: &str) -> Option<IntrinsicModule> {
        IntrinsicModule::named(name).filter(|module| {
            self.search_roots.is_empty()
                || !matches!(
                    module,
                    IntrinsicModule::Tomli | IntrinsicModule::TomliW | IntrinsicModule::Unidiff
                )
        })
    }

    /// Intrinsic imports use fixed identities, but never silently accept a
    /// first-party file that attempts to shadow the standard-library namespace.
    fn intrinsic_module(
        &mut self,
        name: &str,
        imports: Option<ast::NodeList<'_, ast::kind::Alias>>,
    ) -> Result<Option<IntrinsicModule>, String> {
        if self.native_project_provider(name)?.is_some() {
            return Ok(None);
        }
        if matches!(name, "concurrent" | "concurrent.futures") {
            return Err(format!("{name} requires runtime import initialization"));
        }
        let module = self.selected_intrinsic(name).filter(|module| {
            self.reachable_only || !matches!(module, IntrinsicModule::Declaration(_))
        });
        if let Some(module) = module {
            self.reject_stdlib_shadow(name)?;
            if module == IntrinsicModule::Bisect {
                self.reject_stdlib_shadow("_bisect")?;
            }
            if module == IntrinsicModule::Heapq {
                self.reject_stdlib_shadow("_heapq")?;
            }
            if module == IntrinsicModule::Fractions {
                // The checked representation has the same import shadowing rules as fractions.py.
                for dependency in ["functools", "math", "numbers", "operator", "re", "sys"] {
                    self.reject_stdlib_shadow(dependency)?;
                }
            }
        }
        if let Some(owner @ IntrinsicModule::Inspect) = module
            && imports.is_none_or(|names| {
                names
                    .iter()
                    .any(|a| checked_stdlib_owner(owner, a.name().as_str()).is_some())
            })
        {
            self.load_module(name)?;
        }
        if module == Some(IntrinsicModule::Selectors)
            && cfg!(any(target_os = "linux", target_os = "macos"))
        {
            self.load_module(name)?;
        }
        let needs_textwrap = |implementation| {
            matches!(module, Some(IntrinsicModule::Textwrap))
                && imports.is_none_or(|names| {
                    names.iter().any(|alias| {
                        textwrap_implementation(alias.name().as_str()) == Some(implementation)
                    })
                })
        };
        // A named import loads only the bundled definitions it can call.
        let bundles = [
            // os.path, posixpath and genericpath expose the same Python
            // functions. Keep one definition even if aliases are mixed.
            // Checking the bundled source eagerly requires native os.stat,
            // even for an unrelated use of os on a non-POSIX host.
            (os::symbol("stat").is_some()
                && module.is_some_and(|provider| match provider {
                    IntrinsicModule::Os => imports
                        .is_none_or(|names| names.iter().any(|a| a.name().as_str() == "path")),
                    IntrinsicModule::GenericPath
                    | IntrinsicModule::OsPath
                    | IntrinsicModule::PosixPath => imports.is_none_or(|names| {
                        names.iter().any(|a| {
                            checked_stdlib_owner(provider, a.name().as_str()) == Some(PATH_METADATA)
                                || (provider != IntrinsicModule::GenericPath
                                    && a.name().as_str() == "join")
                        })
                    }),
                    _ => false,
                }))
            .then_some((
                PATH_METADATA,
                concat!(
                    include_str!("../stdlib/path_metadata.py"),
                    "\n",
                    include_str!("../stdlib/posix_path.py"),
                ),
            )),
            (module == Some(IntrinsicModule::Contextlib)
                && imports.is_none_or(|names| {
                    names
                        .iter()
                        .any(|alias| alias.name().as_str() == "suppress")
                }))
            .then_some((
                CONTEXTLIB_SUPPRESS,
                include_str!("../stdlib/contextlib_suppress.py"),
            )),
            (module == Some(IntrinsicModule::Ast)
                && imports.is_none_or(|names| {
                    names.iter().any(|alias| {
                        alias.name().as_str() == "NodeVisitor"
                            || checked_stdlib_owner(IntrinsicModule::Ast, alias.name().as_str())
                                .is_some()
                    })
                }))
            .then_some((AST_TRAVERSAL, include_str!("../stdlib/ast_traversal.py"))),
            (module == Some(IntrinsicModule::ImportlibMetadata)
                && imports
                    .is_none_or(|names| names.iter().any(|a| a.name().as_str() == "version")))
            .then_some((
                METADATA_VERSION,
                concat!(
                    include_str!("../stdlib/importlib/metadata_typed.py"),
                    "\n",
                    include_str!("../stdlib/importlib/metadata_version.py"),
                ),
            )),
            (module == Some(IntrinsicModule::Fractions)
                && imports
                    .is_none_or(|names| names.iter().any(|a| a.name().as_str() == "Fraction")))
            .then_some((FRACTION_CLASS, include_str!("../stdlib/fraction_pair.py"))),
            (module == Some(IntrinsicModule::Calendar)
                && imports.is_none_or(|names| {
                    names
                        .iter()
                        .any(|a| matches!(a.name().as_str(), "Calendar" | "TextCalendar"))
                }))
            .then_some((
                CALENDAR_CLASSES,
                include_str!("../stdlib/calendar_grid_typed.py"),
            )),
            (module == Some(IntrinsicModule::Tempfile)
                && imports.is_none_or(|names| {
                    names
                        .iter()
                        .any(|a| a.name().as_str() == "SpooledTemporaryFile")
                }))
            .then_some((TEMPFILE_SPOOL, include_str!("../stdlib/tempfile/spool.py"))),
            (module.is_some_and(|module| {
                imports.is_none_or(|names| {
                    names
                        .iter()
                        .any(|a| urllib_implementation(module, a.name().as_str()))
                }) && matches!(
                    module,
                    IntrinsicModule::UrllibRequest | IntrinsicModule::UrllibError
                )
            }))
            .then_some((
                URLLIB_OPEN,
                include_str!("../stdlib/urllib/urlopen_typed.py"),
            )),
            (name.split('.').next() == Some("logging") && module.is_some()).then_some((
                LOGGING_CLASSES,
                concat!(
                    include_str!("../stdlib/logging/typed_handler.py"),
                    "\n",
                    include_str!("../stdlib/logging/stream.py.inc"),
                    "\n",
                    include_str!("../stdlib/logging/typed_stream.py.inc"),
                    "\n",
                    include_str!("../stdlib/logging/classes.py")
                ),
            )),
            (module == Some(IntrinsicModule::LoggingHandlers)).then_some((
                LOGGING_HANDLER_CLASSES,
                concat!(
                    include_str!("../stdlib/logging/handlers.py"),
                    "\n",
                    include_str!("../stdlib/logging/buffering.py"),
                ),
            )),
            needs_textwrap(TEXTWRAP_FUNCTIONS).then_some((
                TEXTWRAP_FUNCTIONS,
                include_str!("../stdlib/textwrap/functions.py"),
            )),
            needs_textwrap(TEXTWRAP_WRAPPER).then_some((
                TEXTWRAP_WRAPPER,
                include_str!("../stdlib/textwrap/wrapper.py"),
            )),
        ];
        for (implementation, source) in bundles.into_iter().flatten() {
            self.require_provider(implementation, |loader| {
                if let Some(&id) = loader.by_name.get(implementation) {
                    return Ok(id);
                }
                let path = loader.private_implementation_path(implementation)?;
                let id = loader.add(path.clone(), path, implementation.into(), false, source)?;
                loader.modules[id].bundled = true;
                loader.scan(id)?;
                Ok(id)
            })?;
        }
        Ok(module)
    }

    fn private_implementation_path(&mut self, implementation: &str) -> Result<PathBuf, String> {
        let path = self.root.join(format!("{implementation}.py"));
        if self.fs.exists(&path) {
            return Err(format!(
                "standard-library shadowing is unsupported: {implementation:?}"
            ));
        }
        self.inputs.missing.push(path.clone());
        Ok(path)
    }

    /// Application paths precede these native providers. A package owns its dotted imports.
    fn native_project_provider(&mut self, name: &str) -> Result<Option<ModuleFile>, String> {
        let root = name.split('.').next().unwrap_or(name);
        if self.allow_imports
            && (imre_ast::providers::is_native_fallback(name)
                || imre_ast::providers::is_native_package(root)
                    && !imre_ast::providers::is_frozen(root, || self.frozen_modules))
        {
            self.project_provider(root)
        } else {
            Ok(None)
        }
    }

    /// Resolve earlier search roots before selecting a bundled fallback.
    fn project_provider(&mut self, name: &str) -> Result<Option<ModuleFile>, String> {
        for index in self.search_order(self.archive_roots) {
            let root = Self::root_at(&self.root, &self.search_roots, index);
            {
                let base = root.join(name);
                if let Some(file) = self.module_file(name, index, &base, false)? {
                    return Ok(Some(file));
                }
            }
        }
        Ok(None)
    }

    fn reject_stdlib_shadow(&mut self, name: &str) -> Result<(), String> {
        if self.allow_imports
            && !self.skip_current_root
            && !imre_ast::providers::is_frozen(name, || self.frozen_modules)
        {
            for base in [
                self.root.join(name.split('.').next().unwrap()),
                self.root.join(name.replace('.', "/")),
            ] {
                for candidate in [base.with_extension("py"), base.join("__init__.py")] {
                    if self.fs.exists(&candidate) {
                        return Err(format!(
                            "standard-library shadowing is unsupported: {name:?}"
                        ));
                    }
                    self.inputs.missing.push(candidate);
                }
            }
        }
        Ok(())
    }

    fn import_name(&self, id: ModuleId, import: ast::StmtImportFrom<'_>) -> Result<String, String> {
        let suffix = import.module().as_ref().map_or("", |name| name.as_str());
        let module = &self.modules[id];
        let package = import_package(&module.name, module.is_package);
        resolve_import(package, import.level(), suffix)
            .ok_or_else(|| "relative import goes beyond the first-party package root".into())
    }

    fn partial_source(&self, id: ModuleId) -> bool {
        let module = &self.modules[id];
        !self.is_entry(id) && !module.bundled && module.archive.is_none()
    }

    fn initialized(&self, def: DefinitionId) -> bool {
        self.initialization.iter().any(|(module, statements)| {
            *module == def.module && statements.contains(&def.statement)
        })
    }

    fn is_entry(&self, id: ModuleId) -> bool {
        id == 0
    }

    fn load_module(&mut self, name: &str) -> Result<ModuleId, String> {
        self.load_source(name, ImportUse::Definitions)
    }

    /// Qualified reads of locally declared members need the same definitions
    /// as named imports. If the module escapes, or an access might read a
    /// re-export, conservatively activate the whole namespace.
    fn reads_namespace(&self, importer: ModuleId, alias: ast::Alias<'_>, target: ModuleId) -> bool {
        use ast::visitor::{Visitor, walk_expr};

        struct Reads<'a> {
            name: &'a str,
            provider: &'a SourceModule,
            target: ModuleId,
            namespace: bool,
        }

        impl<'a> Visitor<'a> for Reads<'_> {
            fn visit_expr(&mut self, expr: ast::Expr<'a>) {
                if self.namespace {
                    return;
                }
                if let ast::ExprKind::Attribute(attr) = expr.classify()
                    && attr.ctx() == ast::ExprContext::Load
                    && attr
                        .value()
                        .as_name_expr()
                        .is_some_and(|n| n.id() == self.name)
                    && matches!(self.provider.export(attr.attr().as_str()),
                        Some(Binding::Definition(d) | Binding::Value(d)) if d.module == self.target)
                {
                    return;
                }
                if expr.as_name_expr().is_some_and(|n| n.id() == self.name) {
                    self.namespace = true;
                } else {
                    walk_expr(self, expr.classify());
                }
            }
        }

        let mut reads = Reads {
            name: alias.asname().unwrap_or_else(|| alias.name()).as_str(),
            provider: &self.modules[target],
            target,
            namespace: false,
        };
        reads.visit_body(self.modules[importer].parsed.suite());
        reads.namespace
    }

    /// A later reader can also observe an initially unread module's re-exports.
    /// Activate those bindings without scanning a first-party initializer twice.
    fn activate_definitions(&mut self, id: ModuleId) -> Result<(), String> {
        let module = &mut self.modules[id];
        module.initializer_only = false;
        if !module.unread_imports.is_empty() {
            let unread = std::mem::take(&mut module.unread_imports);
            let parsed = module.parsed.clone();
            for alias in parsed
                .suite()
                .iter()
                .filter_map(ast::Stmt::as_import_stmt)
                .flat_map(|i| i.names())
            {
                if unread.contains(&alias.range())
                    && let Some(&target) = self.by_name.get(alias.name().as_str())
                {
                    self.activate_definitions(target)?;
                }
            }
        }
        Ok(())
    }

    /// An unresolved sealed from-import may ask the selected bundled file for its exports.
    /// Ordinary module loads keep their checked definitions.
    fn resolve_source(&mut self, name: &str, usage: ImportUse) -> Result<ModuleId, String> {
        let unread = usage == ImportUse::Initialization;
        if name == PATH_METADATA {
            return Err("the private path implementation is not an importable module".into());
        }
        if name == CONTEXTLIB_SUPPRESS {
            return Err("the private contextlib implementation is not an importable module".into());
        }
        if name == AST_TRAVERSAL {
            return Err("the private ast implementation is not an importable module".into());
        }
        if name == FRACTION_CLASS {
            return Err("the private Fraction implementation is not an importable module".into());
        }
        if name == METADATA_VERSION {
            return Err(
                "the private importlib.metadata implementation is not an importable module".into(),
            );
        }
        if name == TEMPFILE_SPOOL {
            return Err("the private tempfile implementation is not an importable module".into());
        }
        if name == URLLIB_OPEN {
            return Err("the private urllib implementation is not an importable module".into());
        }
        if name == INSPECT_FUNCTIONS {
            return Err("the private inspect implementation is not an importable module".into());
        }
        if matches!(name, LOGGING_CLASSES | LOGGING_HANDLER_CLASSES) {
            return Err("the private logging implementation is not an importable module".into());
        }
        if matches!(name, TEXTWRAP_FUNCTIONS | TEXTWRAP_WRAPPER) {
            return Err("the private textwrap implementation is not an importable module".into());
        }
        if let Some(&id) = self.by_name.get(name) {
            if self.loading.contains_key(&id) {
                return Err(format!(
                    "cyclic import through {name:?} (the entry module cannot import itself)"
                ));
            }
            if usage == ImportUse::Named && !self.modules[id].bundled {
                self.modules[id].initializer_only = false;
            } else if !unread {
                self.activate_definitions(id)?;
            }
            return Ok(id);
        }
        let project = self.native_project_provider(name)?;
        let bundled = match name {
            _ if project.is_some() => None,
            _ if !self.frozen_modules
                && imre_ast::providers::is_optional_frozen(name)
                && self.project_provider(name)?.is_some() =>
            {
                None
            }
            "stat" => stat_mode_source().map(|source| ("stat.py", source)),
            "inspect" => {
                self.private_implementation_path(INSPECT_FUNCTIONS)?;
                Some((
                    "__imre_inspect_functions__.py",
                    include_str!("../stdlib/inspect.py"),
                ))
            }
            "_imre_socketserver_reader" => Some((
                "_imre_socketserver_reader.py",
                include_str!("../stdlib/_socketserver_reader_typed.py"),
            )),
            "selectors" if cfg!(any(target_os = "linux", target_os = "macos")) => {
                Some(("selectors.py", include_str!("../stdlib/selectors.py")))
            }
            "doctest" => Some((
                "doctest.py",
                concat!(
                    include_str!("../stdlib/doctest.py"),
                    "\n",
                    include_str!("../stdlib/doctest_typed.py"),
                ),
            )),
            "pkgutil" => Some((
                "pkgutil.py",
                concat!(
                    include_str!("../stdlib/pkgutil.py"),
                    "\n",
                    include_str!("../stdlib/pkgutil/iter_modules.py")
                ),
            )),
            "zipimport" if cfg!(unix) => Some((
                "zipimport.py",
                concat!(
                    include_str!("../stdlib/zipimport.py"),
                    "\n",
                    include_str!("../stdlib/zipimport_typed.py"),
                ),
            )),
            "platform" => Some((
                "platform.py",
                concat!(
                    include_str!("../stdlib/platform/version.py"),
                    "\n",
                    include_str!("../stdlib/platform/typed.py"),
                ),
            )),
            "mimetypes" if cfg!(unix) => {
                Some(("mimetypes.py", include_str!("../stdlib/mimetypes.py")))
            }
            "string" => Some((
                "string/__init__.py",
                include_str!("../stdlib/string/__init__.py"),
            )),
            "email.message" => Some((
                "email/message.py",
                include_str!("../stdlib/email/message.py"),
            )),
            "unittest" => Some((
                "unittest/__init__.py",
                include_str!("../stdlib/unittest/__init__.py"),
            )),
            _ => bundled_runtime_source(name),
        };
        if bundled.is_none() {
            if !self.allow_imports {
                return Err("imports require a source file and a first-party module root".into());
            }
            // Both scanning an import and resolving a dotted package parent can
            // re-enter the loader. Count active calls, including unresolved parents.
            if self.import_depth >= 96 {
                return Err("first-party import nesting exceeds 96 levels".into());
            }
            self.import_depth += 1;
            // Only a top-level match selects this file. Dotted children search the
            // initialized parent's path, which may contain multiple namespace portions.
            let selected = project.filter(|_| !name.contains('.'));
            let result = self.load_new_module(name, selected, usage);
            self.import_depth -= 1;
            if let Some(id) = result? {
                return Ok(id);
            }
        }
        if let Some((filename, source)) = bundled {
            self.reject_stdlib_shadow(name)?;
            let parent = self.package_parent(name, unread)?;
            // Initializing the package may already have imported this child.
            if let Some(&id) = self.by_name.get(name) {
                return Ok(id);
            }
            // ty resolves this immutable source at its Python import path in the
            // in-memory project. It is part of the compiler, not a disk input.
            let path = self.root.join(filename);
            let id = self.add_source(
                path.clone(),
                path,
                name.into(),
                filename.ends_with("/__init__.py"),
                ModuleText::Text(source.into(), crate::SourceKind::File),
            )?;
            self.modules[id].bundled = true;
            self.scan(id)?;
            self.bind_child(name, id, parent)?;
            return Ok(id);
        }
        let hint = if !name.contains('.') {
            "\n  help: for an installed dependency, pass --extension-path DIRECTORY where DIRECTORY contains the package or module"
        } else {
            ""
        };
        Err(format!(
            "cannot resolve first-party module {name:?} under {}{hint}",
            self.root.display()
        ))
    }

    /// Resolve the containing package, including one that is importing this child itself.
    fn package_parent<'n>(
        &mut self,
        name: &'n str,
        unread: bool,
    ) -> Result<Option<(ModuleId, &'n str)>, String> {
        let Some((parent, child)) = name.rsplit_once('.') else {
            return Ok(None);
        };
        let id = match self.by_name.get(parent).copied() {
            Some(id) if self.loading.contains_key(&id) && self.modules[id].is_package => id,
            _ if unread => self.load_source(parent, ImportUse::Initialization)?,
            _ => self.load_module(parent)?,
        };
        if !self.modules[id].is_package {
            return Err(format!("{parent:?} is not a package"));
        }
        Ok(Some((id, child)))
    }

    /// A typeshed declaration alone does not supply a runtime provider. Probe only the
    /// installed roots, even if an earlier source will win the actual import.
    fn has_installed_source(&mut self, name: &str) -> bool {
        let Some((_, probes)) = &mut self.site_probes else {
            return false;
        };
        self.search_roots[self.archive_roots..].iter().any(|site| {
            let path = site.join(name);
            probes.is_file(&mut self.fs, path.with_extension("py"))
                || probes.is_file(&mut self.fs, path.join("__init__.py"))
        })
    }

    /// A declaration supplied by ty can describe a third-party module whose executable
    /// is on a checked search root. Other sealed names keep their normal precedence.
    fn checked_import_declaration(&mut self, name: &str) -> Result<Option<String>, String> {
        let first = name.split('.').next().unwrap_or("");
        let declaration = if INTRINSIC_MODULES.contains(&first) {
            None
        } else {
            let Some(file) = vendored_stdlib_declaration(first) else {
                return Ok(None);
            };
            Some(file)
        };
        if self.native_project_provider(first)?.is_some()
            || (!self.frozen_modules
                && imre_ast::providers::is_optional_frozen(first)
                && self.project_provider(first)?.is_some())
        {
            return Ok(None);
        }
        if self.selected_intrinsic(first).is_none() {
            if self.has_installed_source(first) {
                if self.protect_installed_stdlib
                    && ruff_python_stdlib::sys::is_known_standard_library(
                        crate::version::LANGUAGE.minor,
                        first,
                    )
                    && self.project_provider(first)?.is_some()
                {
                    return Err(format!(
                        "standard-library shadowing is unsupported: {first:?}"
                    ));
                }
                return Ok(None);
            }
            if !ruff_python_stdlib::sys::is_known_standard_library(
                crate::version::LANGUAGE.minor,
                first,
            ) && declaration.is_some()
            {
                return Ok(declaration);
            }
        }
        let unsupported = if bundled_package(first) { name } else { first };
        Err(format!(
            "unsupported standard-library import {unsupported:?} (local shadowing is disabled)"
        ))
    }

    fn add_declaration_module(&mut self, name: &str) -> Result<(), String> {
        let index = if let Some((package, _)) = name.rsplit_once('.') {
            // A loaded physical package owns its child's search path.
            let Some(&parent) = self.by_name.get(package) else {
                return Ok(());
            };
            let module = &self.modules[parent];
            let SearchRoots::Single(index) = module.search_roots else {
                return Ok(());
            };
            if !module.is_package || module.bundled || module.archive.is_some() {
                return Ok(());
            }
            index
        } else {
            // Shipped declarations already have their own finder and shadowing rules.
            if ruff_python_stdlib::sys::is_known_standard_library(
                crate::version::LANGUAGE.minor,
                name,
            ) {
                return Ok(());
            }
            0
        };
        let root = Self::root_at(&self.root, &self.search_roots, index);
        if index == 0 && self.skip_current_root {
            return Ok(());
        }
        let base = root.join(name.replace('.', "/"));
        // A competing stub owns type lookup. Keep it as a physical input even
        // when the checker cannot use its declaration for a fixed result.
        let stub = [base.join("__init__.pyi"), base.with_extension("pyi")]
            .into_iter()
            .find(|path| {
                let present = self.fs.is_file(path);
                self.inputs.file_checks.insert(path.clone(), present);
                present
            });
        let (path, identity) = if let Some(path) = stub {
            let identity = self.fs.canonicalize(&path).unwrap_or_else(|_| path.clone());
            (path, identity)
        } else if let Ok(Some((path, identity, _, _, None))) =
            self.module_file(name, index, &base, true)
        {
            (path, identity)
        } else {
            return Ok(());
        };
        let root = Self::root_at(&self.root, &self.search_roots, index);
        let bytes = if identity.starts_with(root) {
            self.fs.read_source(&identity).ok()
        } else {
            None
        };
        let digest = bytes.as_deref().map_or_else(String::new, |bytes| {
            blake3::hash(bytes).to_hex().to_string()
        });
        if let Some(bytes) = bytes
            && let Ok((source, _)) = imre_ast::source_encoding::decode_disk_source(bytes, &path)
            && let Ok(source) = crate::normalize_source(&source, crate::SourceKind::DiskFile)
        {
            self.session.add_declaration_source(&path, &source)?;
        }
        self.inputs.declaration_files.push((path, identity, digest));
        Ok(())
    }

    fn root_at<'r>(entry: &'r PathBuf, search: &'r [PathBuf], index: usize) -> &'r PathBuf {
        if index == 0 {
            entry
        } else {
            &search[index - 1]
        }
    }

    /// Choose a package, native archive, or Python source in one physical search root.
    fn module_file(
        &mut self,
        name: &str,
        root_index: usize,
        base: &Path,
        require_archive: bool,
    ) -> Result<Option<ModuleFile>, String> {
        let root = Self::root_at(&self.root, &self.search_roots, root_index);
        let package = base.join("__init__.py");
        let source = base.with_extension("py");
        let stub = base.with_extension("pyi");
        let (path, is_package, archive) = if self.fs.is_file(&package) {
            (package, true, None)
        } else {
            self.inputs.missing.push(package);
            let installed = self.search_roots[..self.archive_roots].contains(root);
            let mut archives = imre_ast::NATIVE_ARCHIVE_EXTENSIONS
                .iter()
                .map(|ext| base.with_extension(ext));
            let archive = if installed {
                archives.find(|path| {
                    let exists = self.fs.is_file(path);
                    if !exists {
                        self.inputs.missing.push(path.clone());
                    }
                    exists
                })
            } else {
                self.site_probes
                    .as_mut()
                    .filter(|(sites, _)| sites.contains(root))
                    .and_then(|(_, probes)| {
                        archives.find(|path| probes.paired(&mut self.fs, path, &stub))
                    })
            };
            if let Some(archive) = archive {
                if installed && !self.fs.is_file(&stub) {
                    return Err(format!(
                        "native module {name:?} requires a typed declaration at {}",
                        stub.display()
                    ));
                }
                let identity = self.fs.canonicalize(&archive).map_err(|e| e.to_string())?;
                if !identity.starts_with(root) {
                    return Err(format!(
                        "archive for native module {name:?} resolves outside its extension path"
                    ));
                }
                (
                    stub,
                    false,
                    Some(NativeArchive {
                        path: archive,
                        identity,
                    }),
                )
            } else if self.fs.is_file(&source) {
                (source, false, None)
            } else if installed && self.fs.is_file(&stub) {
                // A declaration alone does not displace an available runtime provider.
                if !require_archive {
                    self.inputs.missing.push(source);
                    return Ok(None);
                }
                return Err(format!(
                    "native module {name:?} requires a rebuilt archive at {}",
                    base.with_extension(crate::NATIVE_ARCHIVE_EXTENSION)
                        .display()
                ));
            } else {
                self.inputs.missing.push(source);
                if installed {
                    self.inputs.missing.push(stub);
                }
                return Ok(None);
            }
        };
        let identity = self
            .fs
            .canonicalize(&path)
            .map_err(|error| error.to_string())?;
        if !identity.starts_with(root) {
            self.inputs
                .declared_file_resolutions
                .push((path, Some(identity)));
            return Err(format!(
                "module {name:?} resolves outside the first-party module root or extension path"
            ));
        }
        Ok(Some((path, identity, is_package, root_index, archive)))
    }

    /// Look for source, a native archive or a namespace on the checked import paths.
    fn load_new_module(
        &mut self,
        name: &str,
        selected: Option<ModuleFile>,
        usage: ImportUse,
    ) -> Result<Option<ModuleId>, String> {
        let unread = usage == ImportUse::Initialization;
        let declaration = if selected.is_some() {
            None
        } else {
            self.checked_import_declaration(name)?
        };
        let parent = self.package_parent(name, unread)?;
        // Parent initialization can have loaded this child while exposing re-exports.
        if let Some(&id) = self.by_name.get(name) {
            if self.loading.contains_key(&id) {
                return Err(format!("cyclic import through {name:?}"));
            }
            return Ok(Some(id));
        }
        // A regular package owns its subtree. A namespace searches its portions in path order.
        let relative = name.replace('.', "/");
        let mut resolved = selected;
        let roots = resolved
            .is_none()
            .then(|| self.search_order(self.search_roots.len()));
        let mut filesystem_roots = Vec::new();
        for root_index in roots.into_iter().flatten() {
            if parent.is_some_and(|(id, _)| !self.modules[id].search_roots.contains(root_index)) {
                continue;
            }
            let root = Self::root_at(&self.root, &self.search_roots, root_index);
            let base = root.join(&relative);
            resolved = self.module_file(name, root_index, &base, true)?;
            if resolved.is_some() {
                break;
            }
            let directory = self.fs.is_dir(&base);
            filesystem_roots.push((root_index, directory));
            if !directory {
                self.inputs.missing.push(base);
            }
        }
        let mut portions = filesystem_roots
            .iter()
            .filter_map(|&(index, directory)| directory.then_some(index))
            .peekable();
        if let Some(declaration) = declaration {
            if resolved.is_some() || portions.peek().is_some() {
                self.has_checked_only_import = true;
            } else if let Some(file) = if parent.is_none() {
                Some(declaration)
            } else {
                vendored_stdlib_declaration(&relative)
            } {
                return Err(format!(
                    "no checked runtime provider selected for {name:?} (vendored type declaration {file:?})"
                ));
            }
        }
        let Some((path, identity, is_package, root_index, archive)) = resolved else {
            #[cfg(target_os = "linux")]
            {
                let has_namespace = portions.peek().is_some();
                let [tagged, abi3, _, _, shared, _, _] = imre_ast::module_suffixes();
                // Only a failed AOT lookup needs native filenames. Reuse its eligible
                // filesystem roots and package-directory observations, in search order.
                'native: for &(index, directory) in &filesystem_roots {
                    let root = Self::root_at(&self.root, &self.search_roots, index);
                    let base = root.join(&relative);
                    let init = directory.then(|| base.join("__init__"));
                    for stem in init.iter().chain([&base]) {
                        for suffix in [&tagged, &abi3, &shared] {
                            let path = stem.with_added_extension(&suffix[1..]);
                            if !self.fs.is_file(&path) {
                                if has_namespace {
                                    self.inputs.file_checks.insert(path, false);
                                }
                                continue;
                            }
                            if self
                                .fs
                                .canonicalize(&path)
                                .is_ok_and(|p| p.starts_with(root))
                            {
                                let tag = if suffix == &shared {
                                    "an untagged shared-library filename"
                                } else {
                                    "a CPython shared-extension ABI tag"
                                };
                                return Err(format!(
                                    "native import candidate {} for {name:?} has {tag}. Imre AOT requires Python source or a rebuilt static extension with its .pyi declaration",
                                    path.display()
                                ));
                            }
                            if has_namespace {
                                return Err(format!(
                                    "cannot use native import candidate {} for {name:?} in an Imre AOT build",
                                    path.display()
                                ));
                            }
                            break 'native;
                        }
                    }
                }
            }
            let indices: Vec<_> = portions.collect();
            let Some(&first) = indices.first() else {
                return Ok(None);
            };
            let path = Self::root_at(&self.root, &self.search_roots, first).join(&relative);
            for &index in &indices {
                let root = Self::root_at(&self.root, &self.search_roots, index);
                let dir = root.join(&relative);
                let identity = self.fs.canonicalize(&dir).map_err(|e| e.to_string())?;
                if !identity.starts_with(root) {
                    return Err(format!(
                        "namespace {name:?} resolves outside its module root"
                    ));
                }
                self.inputs.directories.push((dir, identity));
            }
            // Give the semantic database an empty module without creating an initializer
            // that would hide portions from later roots.
            let id = self.add(path.join("<namespace>.py"), path, name.into(), true, "")?;
            self.modules[id].search_roots = SearchRoots::Namespace(indices);
            self.scan(id)?;
            self.bind_child(name, id, parent)?;
            return Ok(Some(id));
        };
        if archive.is_some() {
            let leaf = name.rsplit('.').next().unwrap();
            if !leaf.is_ascii() {
                return Err(format!(
                    "native module {name:?} requires an ASCII initialization symbol"
                ));
            }
            if self.modules.iter().any(|module| {
                module.archive.is_some() && module.name.rsplit('.').next() == Some(leaf)
            }) {
                return Err(format!(
                    "native modules share the initialization symbol PyInit_{leaf}"
                ));
            }
        }
        if let Some(&previous) = self.by_path.get(&identity) {
            return Err(format!(
                "{} is already loaded as {:?}; a source file cannot have multiple module identities",
                path.display(),
                self.modules[previous].name
            ));
        }
        let input = {
            let bytes = self
                .fs
                .read_source(&identity)
                .map_err(|err| format!("{}: {err}", path.display()))?;
            ModuleText::disk(&path, bytes)?
        };
        // ty resolves logical import paths; canonical identities enforce containment
        // and uniqueness without breaking a single internal symlink's import name.
        let id = self.add_source(path, identity, name.to_owned(), is_package, input)?;
        self.modules[id].search_roots = SearchRoots::Single(root_index);
        self.modules[id].archive = archive;
        // Resolve unread source imports even when an external provider owns
        // the initializer. Native archives still need their fixed declarations.
        if self.modules[id].archive.is_none()
            && !self.has_checked_only_import
            && !self.ordered_imports
        {
            self.modules[id].initializer_only = unread;
            if self.modules[id].is_program_source() && usage == ImportUse::Named {
                self.modules[id].unread_imports =
                    self.session
                        .unread_imports(id, self.modules[id].parsed.suite(), false);
            }
        }
        self.scan(id)?;
        if self.has_checked_only_import
            || self.ordered_imports
            || self.modules[id].executable.is_empty() && self.modules[id].unread_imports.is_empty()
        {
            self.activate_definitions(id)?;
        }
        self.bind_child(name, id, parent)?;
        Ok(Some(id))
    }

    fn bind_child(
        &mut self,
        name: &str,
        id: ModuleId,
        parent: Option<(ModuleId, &str)>,
    ) -> Result<(), String> {
        if let Some((parent, child)) = parent {
            if self.session.initial_module_member(parent, child)
                == Some(crate::analysis::ModuleMember::Data)
            {
                return Err(format!(
                    "{} by importing {name:?}",
                    immutable_loader_binding(child)
                ));
            }
            let binding = Binding::Module(id);
            if let Some(previous) = self.modules[parent].bindings.get(child)
                && *previous != binding
            {
                return Err(format!(
                    "importing {name:?} would overwrite a fixed package binding"
                ));
            }
            if !self.conditional_child(id) {
                self.modules[parent]
                    .bindings
                    .insert(child.to_owned(), binding);
            }
        }
        Ok(())
    }
}

pub(crate) fn errno_import(statement: ast::Stmt<'_>) -> Option<ast::StmtImportFrom<'_>> {
    let ast::StmtKind::ImportFrom(import) = statement.classify() else {
        return None;
    };
    (import.level() == 0
        && import
            .module()
            .as_ref()
            .is_some_and(|name| name.as_str() == "errno"))
    .then_some(import)
}

fn vendored_stdlib_declaration(name: &str) -> Option<String> {
    let vendored = ty_vendored::file_system();
    [".pyi", "/__init__.pyi"]
        .into_iter()
        .map(|suffix| format!("stdlib/{name}{suffix}"))
        .find(|path| vendored.is_file(path.as_str()))
}

/// Names supplied on both branches of a platform guard.
fn conditional_imports<'a>(
    modules: &[SourceModule],
    module: ModuleId,
    statement: ast::Stmt<'a>,
) -> Option<Vec<(&'a str, ast::Stmt<'a>)>> {
    let guard = statement.as_if_stmt()?;
    let test = guard.test().as_compare_expr()?;
    let [left, right] = test.operands().as_array()?;
    if resolve_binding(modules, module, left) != Some(Binding::Intrinsic(Intrinsic::SysPlatform)) {
        return None;
    }
    let strings = |items: ast::NodeList<'_, ast::kind::Expr>| {
        items
            .iter()
            .all(|item| matches!(item.classify(), ast::ExprKind::StringLiteral(_)))
    };
    match (test.ops(), right.classify()) {
        (items0, ast::ExprKind::StringLiteral(_))
            if let Some([ast::CmpOp::Eq | ast::CmpOp::NotEq]) = items0.as_array() => {}
        (items0, ast::ExprKind::Set(set))
            if let Some([ast::CmpOp::In | ast::CmpOp::NotIn]) = items0.as_array()
                && strings(set.elts()) => {}
        (items0, ast::ExprKind::Tuple(tuple))
            if let Some([ast::CmpOp::In | ast::CmpOp::NotIn]) = items0.as_array()
                && strings(tuple.elts()) => {}
        _ => return None,
    }
    let Some([ast::StmtKind::ImportFrom(import)]) = guard
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let [alias] = import.names().as_array()?;
    let [otherwise] = guard.elif_else_clauses().as_array()?;
    let [fallback] = otherwise.body().as_array()?;
    let name = alias.asname().unwrap_or_else(|| alias.name()).as_str();
    (otherwise.test().is_none()
        && value_name(fallback) == Some(name)
        && module_value(fallback).is_some_and(literal_export))
    .then(|| vec![(name, guard.body().at(0))])
}

/// Some packages avoid importing typing at run time by assigning a local
/// false sentinel. Only the adjacent straight-line store proves this test
/// false. The assignment remains observable and later reads are ordinary
/// module reads. Never treat a spelling alone as a type-only guard.
fn local_type_checking_guard(before: ast::Suite<'_>, guard: ast::StmtIf<'_>) -> bool {
    let Some(ast::StmtKind::Assign(assign)) = before.last().map(|node| node.classify()) else {
        return false;
    };
    matches!(assign.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(target)]) if target.id() == "TYPE_CHECKING")
        && matches!(assign.value().classify(), ast::ExprKind::BooleanLiteral(b) if !b.value())
        && matches!(guard.test().classify(), ast::ExprKind::Name(test) if test.id() == "TYPE_CHECKING")
}

/// Allow an identity check with a closed builtin raise before importing a dependency.
/// Keep it in the initializer so even a failing guard runs in source order.
fn module_name_guard(statement: ast::Stmt<'_>) -> bool {
    let ast::StmtKind::If(guard) = statement.classify() else {
        return false;
    };
    let ast::ExprKind::Compare(test) = guard.test().classify() else {
        return false;
    };
    let Some([ast::StmtKind::Raise(raise)]) = guard
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    if !guard.elif_else_clauses().is_empty()
        || !matches!(
            test.ops().as_array(),
            Some([ast::CmpOp::Eq | ast::CmpOp::NotEq])
        )
        || !matches!(test.operands().as_array().map(|nodes|nodes.map(|node|node.classify())),
            Some([ast::ExprKind::Name(n), ast::ExprKind::StringLiteral(_)]) |
            Some([ast::ExprKind::StringLiteral(_), ast::ExprKind::Name(n)]) if n.id() == "__name__")
        || raise.cause().is_some()
    {
        return false;
    }
    let exception = match raise.exc() {
        items0 if let Some(ast::ExprKind::Name(name)) = items0.map(|node| node.classify()) => name,
        items0
            if let Some(ast::ExprKind::Call(call)) = items0.map(|node| node.classify())
                && call.arguments().keywords().is_empty()
                && call
                    .arguments()
                    .args()
                    .iter()
                    .all(|a| matches!(a.classify(), ast::ExprKind::StringLiteral(_))) =>
        {
            let ast::ExprKind::Name(name) = call.func().classify() else {
                return false;
            };
            name
        }
        _ => return false,
    };
    crate::frontend::exception_kind(exception.id()).is_some()
}

/// A closed literal tree cannot read a name introduced by a later import.
fn literal_export(expression: ast::Expr<'_>) -> bool {
    match expression.classify() {
        ast::ExprKind::NoneLiteral(_)
        | ast::ExprKind::BooleanLiteral(_)
        | ast::ExprKind::NumberLiteral(_)
        | ast::ExprKind::StringLiteral(_)
        | ast::ExprKind::BytesLiteral(_) => true,
        ast::ExprKind::List(seq) => seq.elts().iter().all(literal_export),
        ast::ExprKind::Tuple(seq) => seq.elts().iter().all(literal_export),
        _ => false,
    }
}

/// The rebuilt C interface supports METH_VARARGS. Its stub contains signatures
/// and their type imports; no Python statements in the stub run at import time.
fn native_declaration(statement: ast::Stmt<'_>) -> bool {
    match statement.classify() {
        ast::StmtKind::Import(import) => import
            .names()
            .iter()
            .all(|a| matches!(a.name().as_str(), "typing" | "collections.abc" | "array")),
        ast::StmtKind::ImportFrom(import) => {
            import.level() == 0
                && import.names().iter().all(|a| {
                    matches!(
                        (
                            import.module().as_ref().map(|m| m.as_str()),
                            a.name().as_str()
                        ),
                        (Some("typing" | "collections.abc"), "Callable")
                            | (Some("array"), "array")
                            | (Some("__future__"), "annotations")
                    )
                })
        }
        ast::StmtKind::Expr(doc) => {
            matches!(doc.value().classify(), ast::ExprKind::StringLiteral(_))
        }
        ast::StmtKind::FunctionDef(f) => signature_declaration(f),
        _ => false,
    }
}

/// Recognize a signature-only declaration that cannot run a Python body. Both native
/// stubs and `TYPE_CHECKING` suites use required, annotated positional parameters.
fn signature_declaration(function: ast::StmtFunctionDef<'_>) -> bool {
    !function.is_async()
        && function.type_params().is_none()
        && function.decorator_list().is_empty()
        && function.returns().is_some()
        && function.parameters().iter_keyword_only().next().is_none()
        && function.parameters().first_vararg().is_none()
        && function.parameters().last_kwarg().is_none()
        && function
            .parameters()
            .iter_positionals()
            .take_while(|p| p.is_positional_only())
            .chain(function.parameters().iter_positional_or_keyword())
            .all(|parameter| parameter.annotation().is_some() && parameter.default().is_none())
        && matches!(function.body().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::StmtKind::Expr(statement)])
            if matches!(&statement.value().classify(), ast::ExprKind::EllipsisLiteral(_)))
}

/// Simple assignments, augmented assignments and deletions in this module frame.
pub(crate) fn value_writes<'a>(
    body: impl IntoIterator<Item = ast::Stmt<'a>>,
) -> Vec<ast::Stmt<'a>> {
    use ast::statement_visitor::{StatementVisitor, walk_stmt};

    #[derive(Default)]
    struct Writes<'a>(Vec<ast::Stmt<'a>>);
    impl<'a> StatementVisitor<'a> for Writes<'a> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            if stmt.is_delete_stmt() || write_target(stmt).is_some_and(ast::Expr::is_name_expr) {
                self.0.push(stmt);
            } else if !matches!(
                stmt.classify(),
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
            ) {
                walk_stmt(self, stmt.classify());
            }
        }
    }
    let mut writes = Writes::default();
    for stmt in body {
        writes.visit_stmt(stmt);
    }
    writes.0
}

/// The syntax and the RHS arity must prove that unpacking cannot fail.
/// Leave calls, rebindings, nested patterns and star targets to the usual
/// assignment logic, including its partial-assignment error behavior.
pub(crate) fn literal_members(
    statement: ast::Stmt<'_>,
) -> Option<(
    ast::NodeList<'_, ast::kind::Expr>,
    ast::NodeList<'_, ast::kind::Expr>,
)> {
    let ast::StmtKind::Assign(store) = statement.classify() else {
        return None;
    };
    let Some([ast::ExprKind::Tuple(targets)]) = store
        .targets()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let ast::ExprKind::Tuple(values) = store.value().classify() else {
        return None;
    };
    (!targets.elts().is_empty()
        && targets.elts().len() == values.elts().len()
        && targets.elts().iter().all(ast::Expr::is_name_expr)
        && values.elts().iter().all(ast::Expr::is_literal_expr))
    .then_some((targets.elts(), values.elts()))
}

/// A single named assignment can initialize or replace a module value.
pub(crate) fn value_name(statement: ast::Stmt<'_>) -> Option<&str> {
    Some(value_target(statement)?.as_name_expr()?.id())
}

pub(crate) fn value_target(statement: ast::Stmt<'_>) -> Option<ast::Expr<'_>> {
    match statement.classify() {
        ast::StmtKind::Assign(assignment) if assignment.targets().len() == 1 => {
            Some(assignment.targets().at(0))
        }
        ast::StmtKind::AnnAssign(assignment) => Some(assignment.target()),
        _ => None,
    }
}

/// An augmented store can update a slot that has already been initialized.
pub(crate) fn write_target(statement: ast::Stmt<'_>) -> Option<ast::Expr<'_>> {
    match statement.classify() {
        ast::StmtKind::AugAssign(a) => Some(a.target()),
        stmt => value_target(stmt.view()),
    }
}

fn module_value(statement: ast::Stmt<'_>) -> Option<ast::Expr<'_>> {
    imre_ast::assignment_parts(statement).map(|(_, value)| value)
}

/// One simple store to the same name on every exit from a module-level
/// conditional can initialize one native slot. A bare annotation, a missing
/// else, or an intervening statement cannot supply that proof.
pub(crate) fn branch_initializer(statement: ast::Stmt<'_>) -> Option<&str> {
    fn name(body: ast::Suite<'_>) -> Option<&str> {
        let Some([store @ ast::StmtKind::Assign(_)]) = body
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        value_name(store.view())
    }
    let guard = statement.as_if_stmt()?;
    let target = name(guard.body())?;
    if guard.elif_else_clauses().last()?.test().is_some() {
        return None;
    }
    guard
        .elif_else_clauses()
        .iter()
        .all(|branch| name(branch.body()) == Some(target))
        .then_some(target)
}

/// Preserve source ranges and the original short-circuit order. The loader
/// has already checked the shape of each store in branch_initializer.
pub(crate) fn branch_expression(guard: ast::StmtIf<'_>) -> ast::Tree<ast::kind::ExprIf> {
    fn branch(
        b: &mut ast::Builder,
        range: ruff_text_size::TextRange,
        test: ast::Expr<'_>,
        suite: ast::Suite<'_>,
        orelse: crate::syntax::ExprId,
    ) -> ast::BuildId<ast::kind::ExprIf> {
        let test = b.copy_node(test);
        let body = b.copy_node(module_value(suite.at(0)).unwrap());
        b.add(ast::build::ExprIf {
            range,
            test,
            body,
            orelse,
        })
    }
    let mut b = ast::Builder::for_rewrite();
    let (last, rest) = guard.elif_else_clauses().split_last().unwrap();
    let mut other = b.copy_node(module_value(last.body().at(0)).unwrap());
    for clause in rest.iter().rev() {
        other = branch(
            &mut b,
            clause.range(),
            clause.test().unwrap(),
            clause.body(),
            other,
        )
        .into();
    }
    let expr = branch(&mut b, guard.range(), guard.test(), guard.body(), other);
    b.finish_tree(expr)
}

/// A runtime binding introduced directly in a module-level conditional branch.
fn conditional_export_name(statement: ast::Stmt<'_>) -> Option<&str> {
    if let ast::StmtKind::FunctionDef(function) = statement.classify() {
        Some(function.name().as_str())
    } else {
        module_value(statement)?;
        value_name(statement)
    }
}

#[cfg(test)]
mod native_tests {
    use super::SourceGraph;
    use std::fs;

    #[test]
    fn print_function_is_a_future_directive_without_a_runtime_value() {
        let options = crate::CompileOptions::default();
        crate::compile(
            "'docstring'\nfrom __future__ import print_function as feature, annotations\n\
             from __future__ import print_function as again\nprint(42)\n",
            &options,
        )
        .unwrap();
        for (source, reason) in [
            (
                "import sys\nfrom __future__ import print_function\n",
                "beginning of the file",
            ),
            (
                "from __future__ import print_function as feature\nprint(feature)\n",
                "feature object",
            ),
            (
                "from __future__ import print_function\nprint_function()\n",
                "feature object",
            ),
            (
                "from __future__ import print_function as print\nprint(42)\n",
                "reserved builtin",
            ),
            (
                "from __future__ import print_function\nprint(annotations)\n",
                "cannot find `annotations` in this scope",
            ),
        ] {
            let error = crate::compile(source, &options).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn dots_in_entry_basenames_do_not_name_packages_or_shadow_imports() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir(root.join("pkg")).unwrap();
        fs::write(root.join("pkg/__init__.py"), "").unwrap();
        fs::write(root.join("pkg/table.py"), "value = 3\n").unwrap();
        for basename in ["2.3_merging_tables.py", "pkg.table.py"] {
            let entry = root.join(basename);
            fs::write(&entry, "from pkg.table import value\nprint(value)\n").unwrap();
            let graph = SourceGraph::load(&entry, None, &[]).unwrap();
            assert_eq!(graph.modules[graph.entry].name, "__main__");
            assert_ne!(graph.by_name["pkg.table"], graph.entry);
            assert_eq!(graph.entry_filename, entry);
        }
    }

    #[test]
    fn installed_archive_precedes_an_intrinsic_without_a_competing_source() {
        let directory = tempfile::tempdir().unwrap();
        let site = directory.path().join("site");
        fs::create_dir(&site).unwrap();
        let entry = directory.path().join("main.py");
        fs::write(&entry, "from typing import proof\nprint(proof() * 3)\n").unwrap();
        fs::write(site.join("typing.pyi"), "def proof() -> int: ...\n").unwrap();
        let archive = site.join("typing.imre.a");
        fs::write(&archive, []).unwrap();
        let options = crate::CompileOptions {
            extension_paths: vec![site],
            ..crate::CompileOptions::default()
        };
        let program = crate::compile_file(&entry, None, &options).unwrap();
        assert_eq!(
            program.extension_archives,
            [archive.canonicalize().unwrap()]
        );
    }

    #[test]
    fn an_earlier_declaration_allows_the_selected_runtime_source() {
        let directory = tempfile::tempdir().unwrap();
        let stubs = directory.path().join("stubs");
        let runtime = directory.path().join("runtime");
        fs::create_dir(&stubs).unwrap();
        fs::create_dir(&runtime).unwrap();
        let entry = directory.path().join("main.py");
        fs::write(&entry, "from typing import proof\nprint(proof() * 3)\n").unwrap();
        fs::write(stubs.join("typing.pyi"), "def proof() -> int: ...\n").unwrap();
        let source = runtime.join("typing.py");
        fs::write(&source, "def proof() -> int: return 17\n").unwrap();
        let graph = SourceGraph::load(&entry, None, &[stubs, runtime]).unwrap();
        assert_eq!(
            graph.modules[graph.by_name["typing"]].path,
            source.canonicalize().unwrap()
        );
    }

    #[test]
    fn adding_source_beside_a_lone_stub_invalidates_the_intrinsic_import() {
        let directory = tempfile::tempdir().unwrap();
        let site = directory.path().join("site");
        fs::create_dir(&site).unwrap();
        let entry = directory.path().join("main.py");
        fs::write(&entry, "from typing import Union\n").unwrap();
        fs::write(site.join("typing.pyi"), "class Marker: ...\n").unwrap();
        let source = site.join("typing.py");
        let options = crate::CompileOptions {
            extension_paths: vec![site],
            ..crate::CompileOptions::default()
        };
        let inputs = crate::compile_file(&entry, None, &options)
            .unwrap()
            .source_inputs;
        assert!(inputs.fresh());
        fs::write(source, "Union = 37\n").unwrap();
        assert!(!inputs.fresh());
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    #[test]
    fn missing_local_provider_is_a_search_input_not_a_failed_compilation() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let entry = root.join("main.py");
        fs::write(&entry, "def read() -> int:\n    try:\n        from absent_reader.provider import read_it\n    except ImportError:\n        return 0\n    else:\n        return read_it()\nprint(read())\n").unwrap();
        let load = || SourceGraph::load(&entry, Some(root), &[]).unwrap();
        let graph = load();
        assert_eq!(graph.modules[graph.entry].absent_imports.len(), 1);
        assert!(
            graph
                .inputs
                .missing
                .contains(&root.join("absent_reader.py"))
        );
        // An uncompiled implementation, a stub, or a namespace directory
        // is not evidence that executing a local import will fail.
        for filename in ["absent_reader.py", "absent_reader.pyi", "absent_reader"] {
            let path = root.join(filename);
            if path.extension().is_none() {
                fs::create_dir(&path).unwrap();
            } else {
                fs::write(&path, "raise RuntimeError('provider ran')\n").unwrap();
            }
            let graph = load();
            assert!(graph.modules[graph.entry].absent_imports.is_empty());
            if path.is_dir() {
                fs::remove_dir(path).unwrap();
            } else {
                fs::remove_file(path).unwrap();
            }
        }
    }

    #[test]
    fn optional_imports_in_dependencies_fail_even_when_the_module_exists() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let entry = root.join("main.py");
        fs::write(&entry, "import settings\nprint(42)\n").unwrap();
        fs::write(root.join("primary.py"), "value = 1\n").unwrap();
        for import in [
            "import primary",
            "from primary import value",
            "import missing",
        ] {
            fs::write(
                root.join("settings.py"),
                format!("try:\n    {import}\nexcept ImportError:\n    pass\n"),
            )
            .unwrap();
            for reachable_only in [false, true] {
                let options = crate::CompileOptions {
                    reachable_only,
                    ..Default::default()
                };
                let diagnostic =
                    crate::check_file_with_options(&entry, None, &options).unwrap_err();
                assert!(
                    diagnostic.contains("settings.py:1:1:")
                        && diagnostic.contains("optional imports"),
                    "{diagnostic}"
                );
                assert_eq!(
                    crate::compile_file(&entry, None, &options).err().unwrap(),
                    diagnostic
                );
            }
        }
    }

    #[test]
    fn mixed_dotted_imports_retain_the_checked_package_and_selected_children() {
        let workspace = tempfile::tempdir().unwrap();
        let entry = workspace.path().join("main.py");
        let package = workspace.path().join("scores");
        fs::create_dir(&package).unwrap();
        fs::write(package.join("__init__.py"), "bonus = 2\n").unwrap();
        fs::write(package.join("games.py"), "won = 20\n").unwrap();
        fs::write(
            package.join("points.py"),
            "def double(n: int) -> int: return n * 2\n",
        )
        .unwrap();
        for imports in [
            "import scores.games\nimport scores.points",
            "import scores.points\nimport scores.games",
        ] {
            fs::write(
                &entry,
                format!(
                    "{imports}\nprint(scores.points.double(scores.games.won) + scores.bonus)\n"
                ),
            )
            .unwrap();
            let compilation = crate::compile_file(
                &entry,
                Some(workspace.path()),
                &crate::CompileOptions::default(),
            )
            .unwrap();
            assert!(compilation.llvm_ir.contains("call i64 @fn_"));
        }
        fs::write(&entry, "import sys as scores\nimport scores.games\n").unwrap();
        let error = crate::check_file(&entry, Some(workspace.path())).unwrap_err();
        assert!(
            error.contains("static binding \"scores\" cannot be rebound"),
            "{error}"
        );
    }

    #[test]
    fn later_package_imports_are_visible_with_a_separate_type_declaration() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        fs::write(
            root.join("typing_extensions.py"),
            "def get_origin(value: int) -> int:\n    return value + 1\n",
        )
        .unwrap();
        fs::create_dir(root.join("helpers")).unwrap();
        fs::write(root.join("helpers/__init__.py"), "").unwrap();
        fs::write(
            root.join("helpers/score.py"),
            "def twice(value: int) -> int:\n    return value * 2\n",
        )
        .unwrap();
        let entry = root.join("main.py");
        let external = "from typing_extensions import get_origin";
        let local = "from helpers.score import twice";
        for (first, second) in [(external, local), (local, external)] {
            fs::write(
                &entry,
                format!("{first}\n{second}\nprint(get_origin(3), twice(3))\n"),
            )
            .unwrap();
            crate::check_file(&entry, Some(root)).unwrap();
        }
    }

    #[test]
    fn a_local_package_owns_its_bundled_child_name() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let package = root.join("email");
        fs::create_dir(&package).unwrap();
        fs::write(package.join("__init__.py"), "").unwrap();
        let child = package.join("errors.py");
        fs::write(&child, "value: int = 42\n").unwrap();
        let entry = root.join("main.py");
        fs::write(&entry, "from email.errors import value\nprint(value)\n").unwrap();

        let graph = SourceGraph::load(&entry, Some(&root), &[]).unwrap();
        let selected = graph
            .modules
            .iter()
            .find(|module| module.name == "email.errors")
            .unwrap();
        assert_eq!(selected.path, child);
        assert!(selected.is_program_source());
    }

    #[test]
    fn signature_declarations_reject_executable_or_open_signatures() {
        let accepts = |source: &str| {
            let parsed = ruff_python_parser::parse_module(source).unwrap();
            let Some(function) = parsed.syntax().body().at(0).as_function_def_stmt() else {
                panic!("expected function");
            };
            super::signature_declaration(function)
        };
        assert!(accepts(
            "def get_data(package: str, resource: str) -> bytes | None: ...\n"
        ));
        assert!(accepts("def native(data: bytes, /) -> int: ...\n"));
        for source in [
            "async def f(x: int) -> int: ...\n",
            "@decorator\ndef f(x: int) -> int: ...\n",
            "def f(x) -> int: ...\n",
            "def f(x: int): ...\n",
            "def f(x: int = 0) -> int: ...\n",
            "def f(*, x: int) -> int: ...\n",
            "def f(*args: int) -> int: ...\n",
            "def f(**kwargs: int) -> int: ...\n",
            "def f(x: int) -> int: return x\n",
            "def f(x: int) -> int:\n    ...\n    return x\n",
        ] {
            assert!(!accepts(source), "{source}");
        }
    }

    #[test]
    fn native_declarations_follow_package_ownership_and_preserve_initializers() {
        let workspace = tempfile::tempdir().unwrap();
        let app = workspace.path().join("app");
        let wheel = workspace.path().join("wheel");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(wheel.join("pkg")).unwrap();
        let entry = app.join("program.py");
        fs::write(&entry, "from pkg import combine\nprint(combine(b'a'))\n").unwrap();
        fs::write(
            wheel.join("pkg/__init__.py"),
            "from .native import combine\n",
        )
        .unwrap();
        let stub = wheel.join("pkg/native.pyi");
        let archive = wheel.join("pkg/native.imre.a");
        fs::write(&stub, "def combine(data: bytes, /) -> int: ...\n").unwrap();
        let options = crate::CompileOptions {
            extension_paths: vec![wheel.clone()],
            ..Default::default()
        };
        assert!(
            crate::compile_file(&entry, None, &options)
                .err()
                .unwrap()
                .contains("requires a rebuilt archive")
        );
        fs::write(&archive, []).unwrap();
        let compiled = crate::compile_file(&entry, None, &options).unwrap();
        assert_eq!(
            compiled.extension_archives,
            [archive.canonicalize().unwrap()]
        );
        assert!(compiled.source_inputs.fresh());
        fs::write(&archive, b"updated archive").unwrap();
        assert!(!compiled.source_inputs.fresh());
        fs::write(&archive, []).unwrap();
        assert_eq!(
            compiled
                .llvm_ir
                .matches("call void @imre_extension_import(ptr @PyInit_native)")
                .count(),
            1
        );
        assert_eq!(
            compiled
                .llvm_ir
                .matches("call void @imre_extension_clear()")
                .count(),
            1
        );

        fs::write(&stub, "def combine(data: str | bytes, /) -> int: ...\n").unwrap();
        crate::compile_file(&entry, None, &options).unwrap();
        fs::write(&stub, "def combine(data: bytes, /) -> float: ...\n").unwrap();
        assert!(
            crate::compile_file(&entry, None, &options)
                .err()
                .unwrap()
                .contains("native declarations support")
        );

        fs::write(
            &stub,
            "import typing\ndef combine(data: bytes, /) -> typing.Never: ...\n",
        )
        .unwrap();
        let error = crate::compile_file(&entry, None, &options).err().unwrap();
        assert!(error.contains("native.pyi:2:32"), "{error}");
        assert!(error.contains("unsupported type annotation"), "{error}");

        for invalid in [
            "def combine(*, data: bytes) -> int: ...",
            "def combine(data: bytes = b'', /) -> int: ...",
            "def combine(*data: bytes) -> int: ...",
            "async def combine(data: bytes, /) -> int: ...",
            "@staticmethod\ndef combine(data: bytes, /) -> int: ...",
            "from elsewhere import value as combine",
        ] {
            fs::write(&stub, invalid).unwrap();
            let error =
                crate::check_file_with_extensions(&entry, None, std::slice::from_ref(&wheel))
                    .unwrap_err();
            assert!(
                error.contains("native stubs allow type-only imports"),
                "{error}"
            );
        }
        fs::write(
            &stub,
            "from typing import Callable as Callback\ndef combine(data: bytes, /) -> int: ...\n",
        )
        .unwrap();
        fs::write(&entry, "from pkg.native import Callback\n").unwrap();
        let error = crate::check_file_with_extensions(&entry, None, std::slice::from_ref(&wheel))
            .unwrap_err();
        assert!(error.contains("no static binding"), "{error}");

        fs::create_dir(app.join("pkg")).unwrap();
        fs::write(app.join("pkg/__init__.py"), "").unwrap();
        fs::write(&entry, "from pkg.native import combine\n").unwrap();
        assert!(
            crate::compile_file(&entry, None, &options)
                .err()
                .unwrap()
                .contains("cannot resolve first-party module")
        );
    }

    #[cfg(unix)]
    #[test]
    fn source_ownership_follows_the_winning_search_entry() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let installed = root.join("installed");
        fs::create_dir(&installed).unwrap();
        let entry = root.join("main.py");
        let dependency = installed.join("helper.py");
        fs::write(&entry, "import helper\n").unwrap();
        fs::write(&dependency, "value = 7\n").unwrap();
        let load =
            || SourceGraph::load(&entry, Some(&root), std::slice::from_ref(&installed)).unwrap();
        let graph = load();
        assert!(graph.modules[graph.entry].is_program_source());
        let helper = graph.modules.iter().find(|m| m.name == "helper").unwrap();
        assert!(!helper.is_program_source());

        let local = root.join("helper.py");
        std::os::unix::fs::symlink(&dependency, &local).unwrap();
        let graph = load();
        let helper = graph.modules.iter().find(|m| m.name == "helper").unwrap();
        assert!(helper.is_program_source());
        assert_eq!(helper.path, local);
        assert_eq!(fs::canonicalize(&helper.path).unwrap(), dependency);
    }

    #[cfg(unix)]
    #[test]
    fn changing_an_extension_root_invalidates_the_compiled_source() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let entry = root.join("main.py");
        fs::write(&entry, "from helper import value\nprint(value)\n").unwrap();
        for (name, value) in [("first", 23), ("second", 41)] {
            let directory = root.join(name);
            fs::create_dir(&directory).unwrap();
            fs::write(directory.join("helper.py"), format!("value = {value}\n")).unwrap();
        }
        let selected = root.join("selected");
        std::os::unix::fs::symlink(root.join("first"), &selected).unwrap();
        let options = crate::CompileOptions {
            extension_paths: vec![selected.clone()],
            ..Default::default()
        };
        let compilation = crate::compile_file(&entry, Some(&root), &options).unwrap();
        assert!(compilation.source_inputs.fresh());
        fs::remove_file(&selected).unwrap();
        std::os::unix::fs::symlink(root.join("second"), &selected).unwrap();
        assert!(!compilation.source_inputs.fresh());
    }

    #[test]
    fn namespace_portions_track_directory_changes_and_concrete_module_precedence() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let extension = root.join("extension");
        let namespace = root.join("space");
        let other_portion = extension.join("space");
        fs::create_dir(&namespace).unwrap();
        fs::create_dir_all(&other_portion).unwrap();
        let entry = root.join("program.py");
        fs::write(&entry, "import space\n").unwrap();
        let load =
            || SourceGraph::load(&entry, Some(&root), std::slice::from_ref(&extension)).unwrap();

        let mut graph = load();
        let (inputs, _) = graph.disk_inputs(None);
        assert!(inputs.fresh());
        fs::remove_dir(&other_portion).unwrap();
        assert!(!inputs.fresh());
        fs::create_dir(&other_portion).unwrap();
        assert!(inputs.fresh());

        let stub = extension.join("space.pyi");
        fs::write(&stub, "def read() -> int: ...\n").unwrap();
        assert!(!inputs.fresh());
        fs::remove_file(stub).unwrap();
        assert!(inputs.fresh());

        let module = extension.join("space.py");
        fs::write(&module, "value = 42\n").unwrap();
        assert!(!inputs.fresh());
        let mut graph = load();
        let (_, paths) = graph.disk_inputs(None);
        assert!(paths.contains(&module));
        assert!(!paths.contains(&namespace.join("__init__.py")));
    }

    #[test]
    fn checked_discovery_sources_are_independent_of_search_roots() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let entry = root.join("main.py");
        fs::write(
            &entry,
            "from importlib.metadata import version\nfrom pkgutil import iter_modules\n",
        )
        .unwrap();
        for dirname in ["first", "quote'Ω"] {
            let extension = root.join(dirname);
            fs::create_dir(&extension).unwrap();
            let graph = SourceGraph::load(&entry, Some(root), &[extension]).unwrap();
            for (name, source) in [
                (
                    super::METADATA_VERSION,
                    concat!(
                        include_str!("../stdlib/importlib/metadata_typed.py"),
                        "\n",
                        include_str!("../stdlib/importlib/metadata_version.py"),
                    ),
                ),
                (
                    "pkgutil",
                    concat!(
                        include_str!("../stdlib/pkgutil.py"),
                        "\n",
                        include_str!("../stdlib/pkgutil/iter_modules.py"),
                    ),
                ),
            ] {
                let module = graph
                    .modules
                    .iter()
                    .find(|module| module.is_bundled(name))
                    .unwrap();
                assert_eq!(
                    &*module.source,
                    crate::normalize_source(source, crate::SourceKind::File).unwrap(),
                    "checked source for {name}",
                );
            }
        }
    }

    #[test]
    fn project_import_config_uses_its_own_declarations() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        fs::create_dir(root.join("imre")).unwrap();
        fs::write(root.join("imre/__init__.py"), "").unwrap();
        fs::write(
            root.join("imre/_import_config.py"),
            "def filesystem_roots(n: int) -> int: return n + 1\n",
        )
        .unwrap();
        let entry = root.join("main.py");
        fs::write(
            &entry,
            concat!(
                "from imre._import_config import filesystem_roots\n",
                "import imre._import_config as config\n",
                "from importlib.metadata import version\n",
                "print(filesystem_roots(config.filesystem_roots(40)))\n",
            ),
        )
        .unwrap();
        crate::check_file(&entry, Some(root)).unwrap();
    }

    #[test]
    fn distinct_packages_cannot_supply_the_same_static_module_initializer() {
        let workspace = tempfile::tempdir().unwrap();
        let wheel = workspace.path().join("wheel");
        for package in ["left", "right"] {
            let path = wheel.join(package);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("__init__.py"), "").unwrap();
            fs::write(path.join("_core.pyi"), "def read() -> int: ...\n").unwrap();
            fs::write(path.join("_core.imre.a"), []).unwrap();
        }
        let entry = workspace.path().join("program.py");
        fs::write(&entry, "import left._core\nimport right._core\n").unwrap();
        let error = crate::check_file_with_extensions(&entry, None, &[wheel]).unwrap_err();
        assert!(
            error.contains("share the initialization symbol PyInit__core"),
            "{error}"
        );
    }
}
