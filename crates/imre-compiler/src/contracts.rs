//! Contracts for checked operations and the generic native call boundary.
//!
//! These facts describe an operation's own work, after its arguments have been
//! evaluated. Argument effects, call targets, alias proofs and fresh receivers
//! remain the responsibility of the analysis using the contract. In particular,
//! preserving lists does not imply freedom from I/O, allocation or errors.

use crate::ir::{Binary, Builtin, Expr, PathOperation, ProcessOperation, TextOperation, Type};

/// Guarantees needed by list specialization and rooted heap borrows.
#[derive(Clone, Copy)]
enum HeapEffect {
    /// Preserves existing list contents/storage and heap ownership edges without
    /// calling compiled user code. Other state can change: a defaultdict lookup
    /// may insert a new entry without invalidating any existing owner or list.
    PreservesLists,
    /// May resize or reorder list storage, but preserves existing heap owners
    /// without calling compiled user code.
    PreservesOwners,
    /// Requires a separate proof before retaining container facts or borrows.
    Unknown,
}

/// Independent error and heap guarantees for one checked builtin.
pub(crate) struct Contract {
    pub may_raise: bool,
    heap: HeapEffect,
}

impl Contract {
    fn new(may_raise: bool, heap: HeapEffect) -> Self {
        Self { may_raise, heap }
    }

    /// Permits retaining list contents, lengths and buffer addresses.
    /// This is not a purity or speculation guarantee: the operation may raise or do I/O.
    pub(crate) fn preserves_list_storage(&self) -> bool {
        matches!(self.heap, HeapEffect::PreservesLists)
    }

    /// Preserves existing ownership edges used to root borrowed values.
    /// List storage and the addresses of individual slots may still change.
    pub(crate) fn preserves_owners(&self) -> bool {
        matches!(
            self.heap,
            HeapEffect::PreservesLists | HeapEffect::PreservesOwners
        )
    }
}

impl Builtin {
    /// Classifies every builtin explicitly; adding an operation requires a contract.
    /// Operand types refine conversions, but operand evaluation is never included.
    pub(crate) fn contract(&self, args: &[Expr]) -> Contract {
        use HeapEffect::{PreservesLists, PreservesOwners, Unknown};

        match self {
            Self::WordField(_) => Contract::new(false, PreservesLists),
            Self::Bool => Contract::new(
                args.first().is_some_and(|e| {
                    matches!(
                        e.ty,
                        Type::ObjectValue | Type::List(_) | Type::Union(_) | Type::Optional(_)
                    )
                }),
                PreservesLists,
            ),
            Self::Len => Contract::new(
                args.first().is_some_and(|e| matches!(e.ty, Type::List(_))),
                PreservesLists,
            ),
            Self::PairTable(op) => {
                use crate::ir::PairTableOp::*;
                match op {
                    New | Index | Snapshot(_) | Field(_) => Contract::new(true, PreservesLists),
                    AddRow | Push | SortRow => Contract::new(true, Unknown),
                    Len | RowLen | ViewLen(_) | ViewField(..) => {
                        Contract::new(false, PreservesLists)
                    }
                }
            }
            Self::SplitIntSource(_)
            | Self::SplitRowSource { .. }
            | Self::SplitTextSource { .. }
            | Self::SplitTextGap(..)
            | Self::SplitTextLen
            | Self::CountAscii(_)
            | Self::StringSliceEqual => Contract::new(false, PreservesLists),
            Self::SplitRowPart(_) | Self::SplitTextField(..) => Contract::new(true, PreservesLists),
            Self::StringTupleContains => Contract::new(false, PreservesLists),
            Self::SplitIntField(..)
            | Self::SplitIntList { .. }
            | Self::SplitIntCached(..)
            | Self::StringListNonempty
            | Self::StringListContains
            | Self::StringListFilter(_)
            | Self::JoinSetWords
            | Self::FilterCharacterSet(_) => Contract::new(true, PreservesLists),
            Self::Random(crate::ir::RandomOperation::Shuffle) => Contract::new(true, Unknown),
            Self::ListReverse => Contract::new(
                args.first().is_some_and(|e| matches!(e.ty, Type::List(_))),
                Unknown,
            ),
            Self::ListAssignSlice | Self::CollectIntCursor => Contract::new(true, Unknown),
            Self::ListExtendBuffer
            | Self::ListExtendSnapshot
            | Self::ListExtendUnhinted
            | Self::SortDetach => Contract::new(true, Unknown),
            Self::FunctionWrappedSet { assigned, updated } => {
                Contract::new(*assigned || *updated, Unknown)
            }
            Self::MarkCoroutine(_) => Contract::new(false, Unknown),
            Self::IsCoroutineFunction => Contract::new(false, PreservesOwners),
            Self::FunctionWrappedGet(_) => Contract::new(true, PreservesLists),
            // Rendering an erased list member can reach the same Python
            // display paths as repr. Preserve argument and heap effects.
            Self::Repr
            | Self::ReprWithMethods(_)
            | Self::PercentFormatWithMethods(_)
            | Self::StringFormat(_) => Contract::new(true, Unknown),
            Self::BaseObjectRepr | Self::DefaultRecordRepr => Contract::new(true, PreservesLists),
            Self::Str(_)
                if args
                    .first()
                    .is_some_and(|e| matches!(e.ty, Type::Bytes | Type::ImportException)) =>
            {
                Contract::new(true, PreservesLists)
            }
            Self::Str(_)
                if args.first().is_some_and(|e| {
                    matches!(
                        e.ty,
                        Type::Exception | Type::NamedException(_) | Type::ObjectValue
                    )
                }) =>
            {
                Contract::new(true, Unknown)
            }
            Self::Str(_) if args.first().is_some_and(|e| e.ty == Type::Int) => {
                Contract::new(true, PreservesOwners)
            }
            Self::Str(_) | Self::DecimalIntegerText => Contract::new(true, PreservesLists),
            Self::Linecache(..) | Self::CachePath(_) => Contract::new(true, Unknown),
            Self::Calendar(op) => Contract::new(
                matches!(
                    op,
                    crate::ir::CalendarOp::MonthGrid
                        | crate::ir::CalendarOp::InstanceMonthGrid
                        | crate::ir::CalendarOp::SetFirstWeekday
                        | crate::ir::CalendarOp::Date
                        | crate::ir::CalendarOp::DateTime
                        | crate::ir::CalendarOp::FromIsoFormat
                        | crate::ir::CalendarOp::Combine
                        | crate::ir::CalendarOp::Replace { .. }
                        | crate::ir::CalendarOp::Astimezone
                        | crate::ir::CalendarOp::Delta
                        | crate::ir::CalendarOp::Zone
                        | crate::ir::CalendarOp::Now
                        | crate::ir::CalendarOp::EmailParseDate
                        | crate::ir::CalendarOp::EmailFormatDateTime
                        | crate::ir::CalendarOp::EmailFormatDate
                        | crate::ir::CalendarOp::Shift { .. }
                        | crate::ir::CalendarOp::Negate
                ),
                PreservesOwners,
            ),
            Self::SqliteConnect | Self::SqliteExecute(_) | Self::SqliteControl(_) => {
                Contract::new(true, PreservesLists)
            }
            Self::Adler32 => Contract::new(false, PreservesLists),
            Self::HmacCompareDigest { text } => Contract::new(*text, PreservesLists),
            Self::ImportErrorReset => Contract::new(false, Unknown),
            Self::ImportErrorRejectReset => Contract::new(true, Unknown),
            Self::ImportErrorNew { .. }
            | Self::ImportErrorField(_)
            | Self::ExceptionArgs
            | Self::ExceptionName
            | Self::ExceptionClassName
            | Self::ExceptionFieldLen
            | Self::ExceptionUnpackSource(_)
            | Self::ExceptionFieldIndex
            | Self::ExceptionFormatterResult(_) => Contract::new(true, PreservesLists),
            Self::MappingObjectGet
            | Self::ObjectTextProject
            | Self::ObjectEnumName
            | Self::ObjectProviderProject
            | Self::ObjectBufferProject
            | Self::FindTypedAttribute
            | Self::RecordFromFields => Contract::new(true, PreservesOwners),
            Self::BoxValue
            | Self::ObjectRecordProject(_)
            | Self::IsExactTuple
            | Self::ObjectStreamProject
            | Self::ObjectRecordIdentity { .. }
            | Self::ExceptionTupleIdentity
            | Self::ExceptionKeywordSuggestion => Contract::new(false, PreservesOwners),
            // Formatting a projected task-group member may call its own __repr__.
            Self::ExceptionFieldRepr
            | Self::ExceptionRepr
            | Self::ExceptionMessage
            | Self::Logging(
                crate::ir::LogOperation::PrintActiveException
                | crate::ir::LogOperation::DictConfig
                | crate::ir::LogOperation::DictConfigTyped
                | crate::ir::LogOperation::FileConfig,
            ) => Contract::new(true, Unknown),
            Self::SystemExitFromTuple
            | Self::ExceptionPositional(_)
            | Self::ExceptionArgument(_)
            | Self::NamedException { .. } => Contract::new(false, PreservesLists),
            // Even a zero-argument call may mutate a retained native list or reenter Python.
            Self::ExtensionImport(_) | Self::ExtensionCall { .. } => Contract::new(true, Unknown),
            Self::SequenceTakeInBounds => Contract::new(false, Unknown),
            Self::ListForFill => Contract::new(true, PreservesLists),
            Self::Text(operation) => Contract::new(
                match operation {
                    TextOperation::SplitLineEnds
                    | TextOperation::ExpandTabs
                    | TextOperation::ZFill { .. }
                    | TextOperation::UnicodeProperty(_)
                    | TextOperation::Normalize
                    | TextOperation::Lower
                    | TextOperation::Upper
                    | TextOperation::CaseMap(_)
                    | TextOperation::Capitalize
                    | TextOperation::Split { .. }
                    | TextOperation::Index
                    | TextOperation::Search(_)
                    | TextOperation::Partition { .. }
                    | TextOperation::Translate
                    | TextOperation::UrlQuote
                    | TextOperation::UrlQuotePlus
                    | TextOperation::UrlUnquote
                    | TextOperation::UrlJoin
                    | TextOperation::ParseQuery
                    | TextOperation::UrlSplit
                    | TextOperation::UrlProperty(_)
                    | TextOperation::UrlGetUrl
                    | TextOperation::UrlTranscode { .. }
                    | TextOperation::Unquote
                    | TextOperation::ShlexSplit
                    | TextOperation::ShlexQuote => true,
                    TextOperation::Predicate(_)
                    | TextOperation::Strip(_)
                    | TextOperation::StartsWith
                    | TextOperation::EndsWith
                    | TextOperation::Find => false,
                },
                PreservesLists,
            ),
            Self::RangeIndex => Contract::new(true, PreservesLists),
            Self::SetSplitDisjoint { .. } => Contract::new(false, PreservesOwners),
            Self::PosixPath(_) => Contract::new(true, PreservesLists),
            Self::DictContains
            | Self::ChainMapContains
            | Self::DictGetDefault
            | Self::DictTryGet(_)
            | Self::SetContains
            | Self::SetStrDisjoint
            | Self::SetCaseLengthPossible
            | Self::SetCasePrefixPossible(_) => Contract::new(true, PreservesLists),
            Self::Socket(op) => Contract::new(
                !matches!(
                    op,
                    crate::ir::SocketOp::Constant(_)
                        | crate::ir::SocketOp::Fileno
                        | crate::ir::SocketOp::GetBlocking
                ),
                // Blocking socket calls release the interpreter lock, and another
                // thread can then change any list.
                if matches!(
                    op,
                    crate::ir::SocketOp::Recv
                        | crate::ir::SocketOp::Send
                        | crate::ir::SocketOp::SendAll
                        | crate::ir::SocketOp::Accept
                        | crate::ir::SocketOp::Connect
                        | crate::ir::SocketOp::CreateConnection { .. }
                ) {
                    Unknown
                } else {
                    PreservesLists
                },
            ),
            Self::Fnmatch(_) | Self::FnmatchFunction { .. } => Contract::new(true, PreservesLists),
            Self::Path(operation) => Contract::new(
                match operation {
                    PathOperation::ContextExit
                    | PathOperation::PureNew(_)
                    | PathOperation::Parent
                    | PathOperation::IsRelativeTo
                    | PathOperation::AsPosix
                    | PathOperation::ReadText
                    | PathOperation::OpenTextOutput
                    | PathOperation::ReadBytes
                    | PathOperation::Readlink
                    | PathOperation::Link(_)
                    | PathOperation::Absolute
                    | PathOperation::ExpandUser
                    | PathOperation::Drive
                    | PathOperation::Root
                    | PathOperation::Anchor
                    | PathOperation::Parts
                    | PathOperation::Parents
                    | PathOperation::Name
                    | PathOperation::Stem
                    | PathOperation::Suffix
                    | PathOperation::WithName
                    | PathOperation::WithStem
                    | PathOperation::WithSuffix
                    | PathOperation::Suffixes
                    | PathOperation::RelativeTo
                    | PathOperation::Match { .. }
                    | PathOperation::Resolve
                    | PathOperation::WriteText
                    | PathOperation::WriteUnion { .. }
                    | PathOperation::WriteTypeError
                    | PathOperation::WriteBytes
                    | PathOperation::MakeDirectory { .. }
                    | PathOperation::GlobNames
                    | PathOperation::DiskUsage
                    | PathOperation::Stat { .. }
                    | PathOperation::CheckStatPath
                    | PathOperation::Mkdir
                    | PathOperation::Unlink
                    | PathOperation::Rmdir
                    | PathOperation::Replace
                    | PathOperation::TemporaryDirectory
                    | PathOperation::TemporaryFile
                    | PathOperation::CleanupTemporaryDirectory
                    | PathOperation::Iterdir
                    | PathOperation::ListDir
                    | PathOperation::Walk
                    | PathOperation::Glob { .. } => true,
                    PathOperation::ContextNew
                    | PathOperation::ContextEnter
                    | PathOperation::UnionText
                    | PathOperation::Scripts
                    | PathOperation::OsExists
                    | PathOperation::New
                    | PathOperation::CountPart
                    | PathOperation::Text
                    | PathOperation::IsAbsolute
                    | PathOperation::Info
                    | PathOperation::InfoRepr
                    | PathOperation::Query(_) => false,
                    PathOperation::StatTime(index) => *index == 3,
                    PathOperation::StatExtraInt(index) => (6..=8).contains(index),
                },
                PreservesLists,
            ),
            Self::Timed(operation) => Contract::new(
                matches!(
                    operation,
                    crate::ir::TimedOperation::New
                        | crate::ir::TimedOperation::Clock
                        | crate::ir::TimedOperation::Close
                        | crate::ir::TimedOperation::Flush
                        | crate::ir::TimedOperation::ComputeInt
                        | crate::ir::TimedOperation::ComputeFloat
                        | crate::ir::TimedOperation::FilesToDelete
                        | crate::ir::TimedOperation::ShouldRollover
                        | crate::ir::TimedOperation::DoRollover
                ),
                PreservesLists,
            ),
            Self::WarningScopeEnter | Self::WarningScopeExit => {
                Contract::new(false, PreservesLists)
            }
            Self::TimeExtras | Self::TimeExtra(_) => Contract::new(false, PreservesLists),
            // Sleeping releases the interpreter lock to other threads.
            Self::TimeSleep => Contract::new(true, Unknown),
            Self::MonotonicTime { .. }
            | Self::Mktime
            | Self::MktimeOffset
            | Self::TimeComponent
            | Self::TimeSequenceLength
            | Self::ClockParts(_)
            | Self::SignalPause
            | Self::PercentFormat
            | Self::CheckDeprecation { .. }
            | Self::WarningEmit { .. }
            | Self::WarningFilter { .. }
            | Self::WarningFormat { .. }
            | Self::WarningWrite { .. }
            | Self::WarningReset => Contract::new(true, PreservesLists),
            Self::Formatter(_) => Contract::new(true, PreservesLists),
            Self::LogRecord(_) => Contract::new(true, PreservesLists),
            Self::Patch(operation) => Contract::new(
                matches!(operation, crate::ir::PatchOperation::Parse),
                PreservesLists,
            ),
            Self::Logging(operation) => Contract::new(
                matches!(
                    operation,
                    crate::ir::LogOperation::WriteStream
                        | crate::ir::LogOperation::FlushStream
                        | crate::ir::LogOperation::LockAcquire
                        | crate::ir::LogOperation::LockAcquireInt
                        | crate::ir::LogOperation::LockEnter
                        | crate::ir::LogOperation::LockExit
                        | crate::ir::LogOperation::LockRelease
                        | crate::ir::LogOperation::InvalidLevel
                        | crate::ir::LogOperation::NewManager
                        | crate::ir::LogOperation::Manager
                        | crate::ir::LogOperation::Enabled
                ),
                PreservesLists,
            ),
            Self::Process(operation, _) => match operation {
                ProcessOperation::DescriptorConstant(_)
                | ProcessOperation::SelectorClass(_)
                | ProcessOperation::SetSelector
                | ProcessOperation::PopenSetStatus => Contract::new(false, PreservesLists),
                ProcessOperation::ExitStackClose
                | ProcessOperation::RunUntilComplete
                | ProcessOperation::CloseLoop
                | ProcessOperation::Gather { .. }
                | ProcessOperation::AsyncStatus { wait: true }
                | ProcessOperation::AsyncCommunicate
                | ProcessOperation::Await
                | ProcessOperation::RunLoop
                | ProcessOperation::JoinGroup
                | ProcessOperation::GeneratorNext
                | ProcessOperation::GeneratorYield
                | ProcessOperation::Acquire
                | ProcessOperation::PopenSetPoll { .. }
                | ProcessOperation::PopenDeletePoll
                | ProcessOperation::PopenStatus { poll: true }
                | ProcessOperation::PopenSignal
                | ProcessOperation::System
                | ProcessOperation::ShellOutput { .. }
                | ProcessOperation::CheckOutput { .. }
                | ProcessOperation::Run { .. }
                | ProcessOperation::Popen { .. }
                | ProcessOperation::PopenCleanup
                | ProcessOperation::Call { .. }
                | ProcessOperation::AsyncSpawn { .. }
                // Each of these can let another thread run and change any list.
                | ProcessOperation::ThreadStart
                | ProcessOperation::Readiness(crate::ir::Readiness::Poll | crate::ir::Readiness::Select)
                | ProcessOperation::ThreadJoin
                | ProcessOperation::LockAcquire
                | ProcessOperation::PoolSubmit { .. }
                | ProcessOperation::PoolShutdown { .. }
                | ProcessOperation::FutureResult => Contract::new(true, Unknown),
                ProcessOperation::ThreadIsAlive
                | ProcessOperation::ThreadName
                | ProcessOperation::ThreadDaemon
                | ProcessOperation::ThreadIdent { .. }
                | ProcessOperation::ThreadCurrent
                | ProcessOperation::ThreadGetIdent
                | ProcessOperation::ThreadActiveCount
                | ProcessOperation::LockLocked
                | ProcessOperation::FutureDone => Contract::new(false, PreservesLists),
                ProcessOperation::ThreadNew { .. }
                | ProcessOperation::LockNew { .. }
                | ProcessOperation::PoolNew { .. }
                | ProcessOperation::LockRelease => Contract::new(true, PreservesLists),
                ProcessOperation::GetPid | ProcessOperation::TerminalSize => Contract::new(false, PreservesLists),
                ProcessOperation::Executable
                | ProcessOperation::PopenPid
                | ProcessOperation::PopenActive
                | ProcessOperation::PopenIdentity
                | ProcessOperation::PopenPipe(_)
                | ProcessOperation::PopenArgs
                | ProcessOperation::PopenStatus { poll: false }
                | ProcessOperation::PopenExit
                | ProcessOperation::PopenCommunicate { .. }
                | ProcessOperation::PopenWait
                | ProcessOperation::AsyncStatus { wait: false }
                | ProcessOperation::Coroutine { .. }
                | ProcessOperation::IndirectCoroutine { .. }
                | ProcessOperation::TaskGroup
                | ProcessOperation::ContextNew { .. }
                | ProcessOperation::ExitStackNew
                | ProcessOperation::ExitStackPush
                | ProcessOperation::ContextEnter
                | ProcessOperation::ContextExit
                | ProcessOperation::ContextThrow
                | ProcessOperation::GeneratorTake
                | ProcessOperation::ContextYield
                | ProcessOperation::CreateTask
                | ProcessOperation::NewLoop
                | ProcessOperation::SetLoop
                | ProcessOperation::EnsureTask
                | ProcessOperation::LoopSignal
                | ProcessOperation::CancelTask
                | ProcessOperation::EnterGroup
                | ProcessOperation::AbortGroup
                | ProcessOperation::MemberCause
                | ProcessOperation::ExceptionAt
                | ProcessOperation::TaskResult
                | ProcessOperation::Semaphore
                | ProcessOperation::Release
                | ProcessOperation::EnvironCopy { .. }
                | ProcessOperation::EnvironKeys
                | ProcessOperation::EnvironIndex { .. }
                | ProcessOperation::EnvironDelete { .. }
                | ProcessOperation::EnvironSet { .. }
                | ProcessOperation::EnvironClear
                | ProcessOperation::EnvironUpdate { .. }
                | ProcessOperation::Gettext(_)
                | ProcessOperation::EnvironGet
                | ProcessOperation::GetCwd { .. }
                | ProcessOperation::Fd(_)
                | ProcessOperation::Credential(_)
                | ProcessOperation::CredentialId { .. }
                | ProcessOperation::AccountLookup { .. }
                | ProcessOperation::Readiness(_)
                | ProcessOperation::OsErrorField(_)
                | ProcessOperation::Strerror
                | ProcessOperation::QuoteCommandArgument
                | ProcessOperation::Which
                | ProcessOperation::RmTree
                | ProcessOperation::CopyTree(_)
                | ProcessOperation::Move(_)
                | ProcessOperation::DestInSrc
                | ProcessOperation::IgnorePatterns
                | ProcessOperation::TreeErrorArgs
                | ProcessOperation::Copy(_)
                | ProcessOperation::CheckReturnCode
                | ProcessOperation::ExceptionView
                | ProcessOperation::ErrorField(_)
                | ProcessOperation::TimeoutField(_) => Contract::new(true, PreservesLists),
            },
            Self::RegexCapture { known, .. } => Contract::new(!known, PreservesLists),
            Self::PythonAst(_) => Contract::new(true, PreservesLists),
            Self::Document(_) => Contract::new(true, Unknown),
            Self::Numeric(_) => Contract::new(true, PreservesOwners),
            Self::ByteArrayReverse => Contract::new(false, PreservesLists),
            Self::ByteArrayNew => Contract::new(!args.is_empty(), PreservesOwners),
            Self::ByteArrayAppend | Self::ByteArrayExtend { .. } => {
                Contract::new(true, PreservesLists)
            }
            Self::Bytes => Contract::new(
                args.first().is_none_or(|arg| arg.ty != Type::Bytes),
                PreservesLists,
            ),
            Self::Int(_) => Contract::new(
                args.first()
                    .is_none_or(|arg| !matches!(arg.ty, Type::Int | Type::Bool)),
                PreservesLists,
            ),
            Self::ScalarMath(op) => {
                Contract::new(runtime_call_may_raise(op.signature().0), PreservesLists)
            }
            Self::FloatUnary(symbol) => {
                Contract::new(runtime_call_may_raise(symbol), PreservesLists)
            }
            Self::Float(_) => Contract::new(
                args.first()
                    .is_none_or(|arg| !matches!(arg.ty, Type::Float | Type::Bool)),
                PreservesLists,
            ),
            Self::BytesGet
            | Self::BytesSplit
            | Self::BytesStrip(_)
            | Self::SplitByteIter(_)
            | Self::SortedSplitByteIter(_)
            | Self::WrapperAttributes(_)
            | Self::Chr
            | Self::UnicodePropertyOfOrdinal(_)
            | Self::Ord
            | Self::Random(_)
            | Self::IntegerPower
            | Self::ModularPower
            | Self::NegativeIntegerPower
            | Self::FloatIntegerPower
            | Self::NonnegativePower
            | Self::Decode
            | Self::DecodeAscii
            | Self::DecodeLatin1
            | Self::FloatDivmod
            | Self::JoinDecimalBytes
            | Self::JoinInts(_)
            | Self::JoinIntRange(_)
            | Self::JoinFixedRow(_)
            | Self::BytesHex
            | Self::BytesInterpolate
            | Self::UrlsafeB64encode
            | Self::Base64Translate
            | Self::BinasciiAsciiInput
            | Self::BinasciiDecode
            | Self::BinasciiEncode
            | Self::Base32Encode
            | Self::Base32Decode
            | Self::Base85Encode { .. }
            | Self::BinasciiUnhexlify
            | Self::CodecLookup
            | Self::StrEncodeOptions
            | Self::CodecEncode
            | Self::CodecDecode
            | Self::BytesIoValue
            | Self::CodecWriter(_)
            | Self::HashNew
            | Self::HashAlgorithms { .. }
            | Self::HashUpdate
            | Self::HashUpdateFile
            | Self::Sha1Hex
            | Self::Sha1New
            | Self::Sha256Hex
            | Self::Sha256New
            | Self::HashName
            | Self::HashType
            | Self::ObjectClass
            | Self::HashDigest { .. }
            | Self::HashCopy
            | Self::Tensor(_)
            | Self::DecodeSplitLines
            | Self::SplitLines
            | Self::FreezeStrings
            | Self::FreezeInts
            | Self::SetAdd
            | Self::SetDiscard
            | Self::SetClear
            | Self::SetUpdate
            | Self::SetIter
            | Self::SortedIntSet
            | Self::CounterUpdate
            | Self::DictUpdate
            | Self::BindSourceKeywords
            | Self::BindConstructorKeywords
            | Self::KeySet
            | Self::KeyUnion
            | Self::KeyIntersection
            | Self::KeyDifference
            | Self::RegexGroupDict
            | Self::RegexFindIter
            | Self::Errno(_)
            | Self::DictGet
            | Self::ModuleParentPrefix
            | Self::ModuleCacheFromOrigin
            | Self::NamespaceWrap
            | Self::NamespaceDict
            | Self::NamespaceGet
            | Self::DictCopy
            | Self::DictFromKeysTarget
            | Self::DeepCopy
            | Self::RecordCopy
            | Self::JsonDecode(_)
            | Self::CsvReader { .. }
            | Self::CsvWriter { .. }
            | Self::CsvWriteRow
            | Self::CsvWriteRows
            | Self::FormatCursor { .. }
            | Self::CsvNext { .. }
            | Self::CsvField { .. }
            | Self::JsonEncode(_)
            | Self::JsonLoads
            | Self::JsonLoadsPredicate(..)
            | Self::JsonEmptyObject
            | Self::JsonDecoderDecode
            | Self::JsonEncoderEncode(_)
            | Self::DiagnosticField(_)
            | Self::HashRecord
            | Self::HashTuple
            | Self::FractionHash(_, _)
            | Self::JsonGet { .. }
            | Self::JsonGetReceiver
            | Self::JsonAdd
            | Self::JsonEqual
            | Self::JsonContains
            | Self::JsonAddFields(_, _)
            | Self::JsonDumps(_)
            | Self::JsonDump(_)
            | Self::JsonIndex
            | Self::JsonIter
            | Self::JsonSortedField(_)
            | Self::JsonLen
            | Self::JsonSelect(_)
            | Self::JsonFieldIndex { .. }
            | Self::JsonProjectIndex
            | Self::TupleGet
            | Self::ListGet(_)
            | Self::ListGetBounded { .. }
            | Self::CacheProbe(_)
            | Self::CacheInsert(_)
            | Self::EmptyPartial
            | Self::ListGetI32(_)
            | Self::ListGetStable(_)
            | Self::ListSliceSum
            | Self::Slice
            | Self::RegexCollect { .. }
            | Self::RegexFullMatch
            | Self::RegexSub(_)
            | Self::RegexLiteralSub(_, _)
            | Self::RegexCompileDynamic { .. }
            | Self::UnittestCompilePattern
            | Self::RegexSearch(_)
            | Self::RegexMatchStart(_)
            | Self::RegexSearchText { .. }
            | Self::StringIterationList
            | Self::StringJoin
            | Self::ObjectListJoin
            | Self::JoinBufferFinish
            | Self::JoinBufferNew
            | Self::StringReplace
            | Self::StringGet
            | Self::StringIntList(_)
            | Self::ListAccumulate
            | Self::Sumprod
            | Self::NumberListSum
            | Self::Fsum
            | Self::FsumNew
            | Self::FsumAdd
            | Self::FsumFinish
            | Self::Hypot
            | Self::Distance
            | Self::Statistic(_)
            | Self::MathComb
            | Self::MathPerm
            | Self::MathFactorial
            | Self::EnumLookup(_)
            | Self::TomlDecode(_)
            | Self::TomllibSelect(_)
            | Self::FloatFmod
            | Self::HexFormat { .. }
            | Self::FloatFormat { .. } => Contract::new(true, PreservesLists),
            Self::Abs
            | Self::DefaultFactoryEnabled
            | Self::DictIsOrdered
            | Self::DictSumValues
            | Self::Encode
            | Self::CsvLineNumber
            | Self::CodecName
            | Self::StrDescriptor(_)
            | Self::Placeholder(_)
            | Self::NewPlainObject
            | Self::InspectSentinel
            | Self::JsonDecoderNew
            | Self::JsonEncoderNew
            | Self::JsonDecoderMemo
            | Self::HashDigestSize
            | Self::PointerIdentity
            | Self::HashBlockSize
            | Self::ActiveException
            | Self::SysIntern
            | Self::SysIsInterned
            | Self::ExceptionRecord
            | Self::ExceptionCause
            | Self::ExceptionOrigin(_)
            | Self::ExceptionSuppressContext
            | Self::GlobalGet(_)
            | Self::MutableGlobalGet(_)
            | Self::BoundedCursorValue { .. }
            | Self::IntBounded { .. }
            | Self::CanElideMapperFrames(_)
            | Self::SysGetRecursionLimit
            | Self::SysMaxSize
            | Self::SysContextAwareWarnings
            | Self::GeneratorFrameLeave
            | Self::IntExtremum { .. }
            | Self::FloatExtremum { .. }
            | Self::IntBitCount
            | Self::IntBitLength
            | Self::IntHash
            | Self::IntFromBytes { .. }
            | Self::FloatIsInteger
            | Self::FrexpMantissa
            | Self::FrexpExponent
            | Self::FloatDegrees
            | Self::FloatRadians
            | Self::IntSignAsFloat
            | Self::IsInstance(_)
            | Self::IsBuiltinSubclass
            | Self::TryDigitSums(_)
            | Self::IsNone
            | Self::MarkMockCallList
            | Self::JsonIsInstance(_)
            | Self::WallTime
            | Self::CacheNew
            | Self::CacheTable
            | Self::CacheStat(_)
            | Self::CacheParameter(_)
            | Self::CacheClear
            | Self::CallableContext
            | Self::ModuleCache(_)
            | Self::HashStr
            | Self::HashBytes
            | Self::SequenceGetInBounds
            | Self::ListGetBoundedInBounds { .. }
            | Self::ListSum
            | Self::DirectoryContextView
            | Self::TextStreamView
            | Self::LiteralView
            | Self::ExceptionClasses
            | Self::RStrip
            | Self::RegexCompile { .. }
            | Self::RegexEscape
            | Self::RegexFlags
            | Self::RegexSpelling
            | Self::Split
            | Self::SourceModule
            | Self::SourceModuleAttribute { .. }
            | Self::SourceModulePackage
            | Self::NominalIdentity
            | Self::ClassSelectorIdentity
            | Self::ExceptionExact(_)
            | Self::ExceptionSubclass(_, _)
            | Self::ExceptionMatchesAny
            | Self::StrEnumMember { .. }
            | Self::ForwardRefField(_)
            | Self::BoxAnnotation(_)
            | Self::AnnotationMember(_)
            | Self::AnnotationIs
            | Self::StaticFunction(_)
            | Self::NewForwardRef
            | Self::ConstructorClass
            | Self::IsFactorySlot(_)
            | Self::ClassNameView
            | Self::ClassNamePart { .. }
            | Self::IntEnumValue
            | Self::HttpEnumPhrase
            | Self::HttpEnumDescription
            | Self::StrEnumName
            | Self::StrEnumValue
            | Self::EnumString
            | Self::EnumObject
            | Self::IntListContains
            | Self::BisectIntSequence { .. }
            | Self::StructListContains
            | Self::DequeContains
            | Self::StringContains
            | Self::BytesContains
            | Self::BytesAffix { .. }
            | Self::UnionInject
            | Self::TargetLittleEndian
            | Self::UnionProject => Contract::new(false, PreservesLists),
            Self::BisectIntSequenceBounds { .. } => Contract::new(true, PreservesLists),
            Self::Append
            | Self::ListInsert
            | Self::AppendInWindow(_)
            | Self::BeginListAppends(_)
            | Self::FinishListAppends(_)
            | Self::GetInAppendWindow(..)
            | Self::GetBoundedInAppendWindow { .. }
            | Self::JsonSetField(_)
            | Self::JoinBufferAppend
            | Self::SortByKeys(_) => Contract::new(true, PreservesOwners),
            Self::ListSpread
            | Self::Unrepresented
            | Self::FormatField(_)
            | Self::SortByComparator => Contract::new(true, Unknown),
            Self::ListReserveRange | Self::StructCyclePrefix => {
                Contract::new(false, PreservesOwners)
            }
            Self::AnnotationRef
            | Self::BinaryOpen(_)
            | Self::DynamicOpen
            | Self::BinaryRead
            | Self::BinaryReadSize
            | Self::BinaryReadOnce
            | Self::TextReadSize
            | Self::GetCloseMatches
            | Self::Ndiff
            | Self::FormatJoin
            | Self::StringListCopy
            | Self::JoinedSplitLines
            | Self::StringListSortSuffix(_)
            | Self::BinaryWrite
            | Self::FileWriteMismatch
            | Self::IntToBytes
            | Self::BytesValidateUtf8
            | Self::BytesContainsInt
            | Self::DequeNew
            | Self::DequeReset
            | Self::DequeCopy
            | Self::DequeExtendSource
            | Self::NamespaceDelete
            | Self::DeleteItem
            | Self::ChainMapGetItem
            | Self::ChainMapSetItem
            | Self::ChainMapGet(_)
            | Self::DictPop
            | Self::DictPopItem
            | Self::DictSetDefault
            | Self::DictInsertInt
            | Self::DefaultDictMissing
            | Self::DictTryPop(_)
            | Self::DictGatherBytesInt
            | Self::DictGatherStrInt
            | Self::BinaryReaderName
            | Self::FileReadline
            | Self::GzipOpen
            | Self::GzipBytes { .. }
            | Self::BinaryStruct { .. }
            | Self::BytesIo
            | Self::StringIo(_)
            | Self::SlotHash
            | Self::WeakProbeNew
            | Self::WeakProbeMatch
            | Self::WeakProbeNext
            | Self::WeakProbeGet
            | Self::WeakProbeSet
            | Self::SetTypedAttribute
            | Self::DeleteTypedAttribute
            | Self::WeakDictNew
            | Self::WeakDictSet
            | Self::WeakDictContains
            | Self::WeakDictGet
            | Self::WeakDictLen
            | Self::WeakProxyNew
            | Self::WeakProxyTarget
            | Self::ContextVar(_)
            | Self::BinarySeek
            | Self::BinaryTell
            | Self::ZipOpenFile
            | Self::ZipGetInfo
            | Self::ZipInfoList
            | Self::ZipMember
            | Self::ZipRead
            | Self::ZipTest
            | Self::ZipFilename
            | Self::ZipMinReadSize
            | Self::ZipField(_)
            | Self::ZipOpen
            | Self::ZipImportIndex
            | Self::ZipNamelist
            | Self::ZipClose
            | Self::Input
            | Self::GetPass
            | Self::InputSelectStdout
            | Self::InputFinish
            | Self::LengthResult(_)
            | Self::ParseArgs { .. }
            | Self::ArgparseText { .. }
            | Self::ArgparseChoiceDigits(_)
            | Self::DequeAppend { .. }
            | Self::DequePop { .. }
            | Self::DequeIndex
            | Self::DequeGet { .. }
            | Self::DequeRotate
            | Self::DequeSet
            | Self::DequeDelete { .. }
            | Self::Pop
            | Self::ListRemoveIndex { .. }
            | Self::ListDeleteSlice
            | Self::Print
            | Self::PrintEnd
            | Self::StrListRemove
            | Self::SortRestore
            | Self::StderrLine
            | Self::SysStdin
            | Self::SysStdout
            | Self::SysOriginalOutput { .. }
            | Self::SysStdoutSet
            | Self::SysStdoutDelete
            | Self::RequireObjectReceiver
            | Self::TextMetadata { .. }
            | Self::SysHasStdout
            | Self::BuiltinsLast
            | Self::BuiltinsLen
            | Self::BuiltinsSetLen
            | Self::BuiltinsHasLast
            | Self::BuiltinsSetLast
            | Self::BuiltinsDeleteLast
            | Self::SysDisplayHook
            | Self::SysStreamWrite { .. }
            | Self::SysStreamFlush { .. }
            | Self::SysGetFrameModuleName
            | Self::SysSetRecursionLimit
            | Self::GeneratorJoin { .. }
            | Self::GeneratorFrameEnter(_)
            | Self::RaiseException
            | Self::SystemExitNew { .. }
            | Self::SystemExitCode
            | Self::SystemExitCodeEqual { .. }
            | Self::ObjectNumberOrder { .. }
            | Self::SysImplementation
            | Self::ExceptionFieldIdentity { .. }
            | Self::SysThreadInfo
            | Self::SysThreadText { .. }
            | Self::SysBuiltinModuleNames
            | Self::SysStdlibModuleNames
            | Self::SysVersionInfo { .. }
            | Self::SysPlatform
            | Self::PlatformText(_)
            | Self::SysStreamText { .. }
            | Self::SysEncoding(_)
            | Self::OsName
            | Self::OsLinesep
            | Self::OsPathsep
            | Self::OsSeparator { .. }
            | Self::SysOrigArgv
            | Self::DocCaptureStart
            | Self::DocCaptureTake
            | Self::AsciiEscape
            | Self::SysArgv
            | Self::FileQuery(_)
            | Self::FileClassText { .. }
            | Self::TextWrapper
            | Self::TextWrapperPrepare
            | Self::TextWrapperAttach { .. }
            | Self::TextWrapperProxy(_)
            | Self::TextWrapperBuffer { .. }
            | Self::TextWrapperRead { .. }
            | Self::FileFileno
            | Self::TextClose
            | Self::TextEnter
            | Self::FileIterCheck
            | Self::TextFlush
            | Self::TextOpen(_)
            | Self::TextRead
            | Self::RequiredCursorNext
            | Self::TextReadlines
            | Self::TextWrite
            | Self::TomlKeys => Contract::new(true, Unknown),
            Self::Heap(crate::ir::Heap::Select | crate::ir::Heap::Merge, _) => {
                Contract::new(true, PreservesLists)
            }
            Self::Heap(..) => Contract::new(true, Unknown),
            Self::BytesUntil
            | Self::RecordCursor
            | Self::GeneratorCursor
            | Self::Tokenizer
            | Self::Repeat
            | Self::CursorLengthHint
            | Self::Progression { .. }
            | Self::Tee
            | Self::IterableTuple
            | Self::TupleBufferNew
            | Self::TupleBufferPush
            | Self::TupleBufferFinish
            | Self::TupleRepeat
            | Self::TupleConcat
            | Self::TupleIndex
            | Self::Combinatorial(_)
            | Self::ListChain
            | Self::ProductPools
            | Self::Batched
            | Self::IterableCursor
            | Self::SharedZip
            | Self::Islice
            | Self::Cycle
            | Self::AccumulateCursor => Contract::new(true, PreservesLists),
            Self::DefaultSequenceDict
            | Self::DefaultFactorySet { .. }
            | Self::DequeMaxlen
            | Self::DequeIter { .. }
            | Self::OrderedDict
            | Self::CounterNew
            | Self::ChainMapNew
            | Self::ChainMapMaps
            | Self::ChainMapSetMaps
            | Self::CounterElements
            | Self::CounterTotal
            | Self::DictAsBase
            | Self::DictClear
            | Self::ListClear
            | Self::DictIter(_)
            | Self::GlobalSet(_)
            | Self::MutableGlobalSet(_)
            | Self::ExactRecord(_)
            | Self::WeakProxyCallable
            | Self::RecordView
            | Self::DefaultCallable(_)
            | Self::BoxedResultCallable(_)
            | Self::ListAllI32
            | Self::ListDistinct
            | Self::IntFitsI32
            | Self::CursorScanBudget(_)
            | Self::ListPresent
            | Self::DequeClear
            | Self::DequeReverse
            | Self::MatchingSplitIter(_)
            | Self::SplitLinesIter
            | Self::StringIter
            | Self::StringReverseIter
            | Self::RegexPurge
            | Self::TextClosed => Contract::new(false, Unknown),
            Self::CounterMath { .. }
            | Self::CounterMostCommon
            | Self::SortedRecordRows { .. }
            | Self::SortedStringKeys
            | Self::TupleCacheNew
            | Self::Typing(_)
            | Self::TupleCacheResult => Contract::new(true, Unknown),
        }
    }
}

impl Builtin {
    /// Checks the operand and result representations required by native lowerings.
    /// Dominance, aliasing and the truth of recorded bounds remain pass proofs.
    pub(crate) fn verify_specialization(
        &self,
        args: &[Expr],
        result: Type,
        module: &crate::ir::Module,
    ) -> Result<(), &'static str> {
        use crate::ir::{ExprKind, SortKeys};

        let types = &module.types;
        let signature = |params: &[Type], returns| {
            result == returns && args.iter().map(|arg| arg.ty).eq(params.iter().copied())
        };
        let text = |ty: Type| matches!(ty, Type::Str | Type::StrLiteral(_));
        let bounds = |min, max| min <= max && min >= -(1_i64 << 62) && max < (1_i64 << 62);
        let index = |value: &Expr| match &value.kind {
            ExprKind::Local(_) => true,
            ExprKind::Int(value) => value.parse::<u64>().is_ok_and(|value| value < (1 << 62)),
            _ => false,
        };
        let valid = match self {
            Self::PythonAst(op) => {
                use imre_ast::python_ast::{AstOp as Op, AstType, Kind};
                let node = |ty| {
                    matches!(
                        ty,
                        Type::PythonAst(AstType::Node(_) | AstType::Alternatives(_))
                    )
                };
                let field = Type::PythonAst(AstType::Field);
                let receiver = |params: &[Type]| {
                    matches!(args, [a, rest @ ..]
                    if matches!(a.ty,Type::PythonAst(_))
                        && rest.iter().map(|a| a.ty).eq(params.iter().copied()))
                };
                match op {
                    Op::Parse => {
                        signature(
                            &[Type::Str, Type::Str, Type::Str, Type::Int, Type::Bool],
                            result,
                        ) && matches!(
                            result,
                            Type::PythonAst(AstType::Node(
                                Kind::Ast | Kind::Module | Kind::Expression | Kind::Interactive
                            ))
                        )
                    }
                    Op::Version => signature(&[Type::Int, Type::Int], Type::Int),
                    Op::AsNode => receiver(&[]) && node(result),
                    Op::AsObject => receiver(&[]) && result == Type::ObjectValue,
                    Op::ClassName => receiver(&[]) && result == Type::Str,
                    Op::Fields | Op::Attributes => {
                        receiver(&[]) && types.var_tuple_element(result) == Some(Type::Str)
                    }
                    Op::Get => receiver(&[Type::Str]) && result == field,
                    Op::Has => receiver(&[Type::Str]) && result == Type::Bool,
                    Op::Delete => receiver(&[Type::Str]) && result == Type::None,
                    Op::GetDefaultNone => receiver(&[Type::Str, Type::None]) && result == field,
                    Op::GetDefaultText => receiver(&[Type::Str, Type::Str]) && result == field,
                    Op::GetDefaultInt => receiver(&[Type::Str, Type::Int]) && result == field,
                    Op::PositionOrInt | Op::OptionalPositionOrInt => {
                        receiver(&[Type::Str, Type::Int])
                            && matches!(&args[1].kind, ExprKind::Str(name)
                            if imre_ast::python_ast::location_index(name).is_some_and(|index| {
                                if index >= 2 {
                                    *op == Op::OptionalPositionOrInt && types.payload(result) == Some(Type::Int)
                                } else {
                                    *op == Op::PositionOrInt && result == Type::Int
                                }
                            }))
                    }
                    Op::SetNone => receiver(&[Type::Str, Type::None]) && result == Type::None,
                    Op::SetText => receiver(&[Type::Str, Type::Str]) && result == Type::None,
                    Op::SetInt => receiver(&[Type::Str, Type::Int]) && result == Type::None,
                    Op::ReadOptionalInt | Op::OptionalPosition => {
                        receiver(&[Type::Int]) && types.payload(result) == Some(Type::Int)
                    }
                    Op::ReadInt | Op::Position => receiver(&[Type::Int]) && result == Type::Int,
                    Op::ReadNode => {
                        receiver(&[Type::Int]) && node(types.payload(result).unwrap_or(result))
                    }
                    Op::ReadNodes => {
                        receiver(&[Type::Int]) && types.element(result).is_some_and(node)
                    }
                    Op::ReadText => receiver(&[Type::Int]) && result == Type::Str,
                    Op::ReadOptionalText => {
                        receiver(&[Type::Int]) && types.payload(result) == Some(Type::Str)
                    }
                    Op::ReadTexts => {
                        receiver(&[Type::Int]) && types.element(result) == Some(Type::Str)
                    }
                    Op::IsNode => receiver(&[Type::Int]) && result == Type::Bool,
                    Op::IsList
                    | Op::IsNone
                    | Op::IsStr
                    | Op::IsInt
                    | Op::IsBool
                    | Op::IsFloat
                    | Op::IsBytes => receiver(&[]) && result == Type::Bool,
                    Op::AsText => signature(&[field], Type::Str),
                    Op::Repr => receiver(&[]) && result == Type::Str,
                    Op::AsInt => signature(&[field], Type::Int),
                    Op::Elements => {
                        signature(&[field], result) && types.element(result) == Some(field)
                    }
                    Op::Same => {
                        matches!(args, [a,b] if node(a.ty) && node(b.ty)) && result == Type::Bool
                    }
                }
            }
            Self::GeneratorJoin { .. } => false, // Only valid before frame resolution.
            Self::ObjectNumberOrder { op, reversed } => {
                use crate::ir::Compare;
                let i = usize::from(*reversed);
                args.len() == 2
                    && args[i].ty == Type::ObjectValue
                    && matches!(args[1 - i].ty, Type::Bool | Type::Int | Type::Float)
                    && matches!(
                        op,
                        Compare::Less
                            | Compare::LessEqual
                            | Compare::Greater
                            | Compare::GreaterEqual
                    )
                    && result == Type::Bool
            }
            Self::ObjectListJoin => matches!(args, [sep, list]
                if text(sep.ty) && matches!(list.ty, Type::List(_))
                && types.element(list.ty) == Some(Type::ObjectValue) && result == Type::Str),
            Self::StringJoin => matches!(args, [sep, sequence]
                if text(sep.ty) && types.is_string_sequence(sequence.ty) && result == Type::Str),
            Self::JoinInts(_) => matches!(args, [sep, list]
                if text(sep.ty) && list.ty == Type::ListInt && result == Type::Str),
            Self::JoinFixedRow(_) => matches!(args, [sep, fields @ ..]
                if text(sep.ty) && result == Type::Str
                && (2..=crate::ir::STACK_USE_GUIDELINE).contains(&fields.len())
                && fields.iter().any(|f| f.ty == Type::Int)
                && fields.iter().all(|f| text(f.ty) || f.ty == Type::Int)),
            Self::JoinIntRange(_) => matches!(args, [sep, start, stop, step]
                if text(sep.ty) && result == Type::Str
                && start.ty == Type::Int && stop.ty == Type::Int && step.ty == Type::Int),
            Self::SortedIntSet => matches!(args, [source]
                if types.readable_set_element(source.ty) == Some(Type::Int) && result == Type::ListInt),
            Self::FreezeInts => {
                matches!(args, [source] if source.ty == Type::ListInt && result == Type::FrozenInts)
            }
            Self::SetUpdate => matches!(args, [receiver, source]
                if matches!(receiver.ty, Type::Set(_)) && source.ty == receiver.ty && result == Type::None),
            Self::SortByComparator => {
                result == Type::None
                    && matches!(args, [values, keys, comparator, reverse]
                        if types.element(values.ty).is_some()
                            && reverse.ty == Type::Bool
                            && types.element(keys.ty).is_some_and(|key|
                                types.signature(comparator.ty).is_some_and(|(params, returns)|
                                    params == [key, key] && matches!(returns, Type::Int | Type::Bool | Type::Float))))
            }
            Self::SortByKeys(SortKeys::ObjectText) => {
                result == Type::None
                    && matches!(args, [values, reverse]
                        if types.element(values.ty) == Some(Type::ObjectValue)
                            && reverse.ty == Type::Bool)
            }
            Self::SortByKeys(SortKeys::Stored) => {
                result == Type::None
                    && matches!(args, [values, keys, reverse]
                        if types.element(values.ty).is_some()
                            && types.element(keys.ty).is_some_and(|ty| types.sortable_key(ty))
                            && reverse.ty == Type::Bool)
            }
            Self::RecordCopy => matches!(result, Type::Class(_)) && signature(&[result], result),
            Self::SlotHash => signature(&[Type::Int], Type::Int),
            Self::WeakProbeNew => {
                matches!(result, Type::WeakProbe(id) if signature(&[Type::WeakKeyDict(id), Type::Int], result))
            }
            Self::WeakProbeMatch => matches!(args, [p, equal] if matches!(p.ty, Type::WeakProbe(_))
                && equal.ty == Type::Bool && result == Type::Bool),
            Self::WeakProbeNext => matches!(args, [p] if matches!(p.ty, Type::WeakProbe(id)
                if types.weak_key(id).is_some_and(|ty| types.payload(result) == Some(ty)))),
            Self::WeakProbeGet => matches!(args, [p] if matches!(p.ty, Type::WeakProbe(id)
                if types.weak_value(id).is_some_and(|ty| types.payload(result) == Some(ty)))),
            Self::WeakProbeSet => matches!(args, [v, p, k] if matches!(p.ty, Type::WeakProbe(id)
                if types.weak_value(id) == Some(v.ty) && types.weak_key(id) == Some(k.ty))
                && result == Type::None),
            Self::WeakDictNew => args.is_empty() && matches!(result, Type::WeakKeyDict(_)),
            Self::WeakDictLen => {
                matches!(args, [map] if matches!(map.ty, Type::WeakKeyDict(_)) && result == Type::Int)
            }
            Self::WeakDictSet => matches!(args, [value, map, key]
                if matches!(map.ty, Type::WeakKeyDict(id) if types.weak_value(id) == Some(value.ty)
                    && types.weak_key(id) == Some(key.ty))
                && (matches!(key.ty, Type::Class(_)) || types.is_stream_handle(key.ty))
                && (matches!(value.ty, Type::Class(_) | Type::Int) || types.is_stream_handle(value.ty)
                    || types.stream_wrapper(value.ty).is_some())
                && result == Type::None),
            Self::WeakDictContains => matches!(args, [map, key]
                if matches!(map.ty, Type::WeakKeyDict(id) if types.weak_key(id) == Some(key.ty))
                && (matches!(key.ty, Type::Class(_)) || types.is_stream_handle(key.ty))
                && result == Type::Bool),
            Self::WeakDictGet => matches!(args, [map, key]
                if matches!(map.ty, Type::WeakKeyDict(id) if types.weak_value(id).is_some_and(|ty| types.payload(result) == Some(ty))
                    && types.weak_key(id) == Some(key.ty))
                && (matches!(key.ty, Type::Class(_)) || types.is_stream_handle(key.ty))),
            Self::WeakProxyTarget => {
                matches!(result, Type::Class(class) if signature(&[Type::WeakProxy(class)], result))
            }
            Self::ExceptionClasses => signature(&[Type::ListInt], Type::ExceptionClasses),
            Self::ExceptionMatchesAny => {
                signature(&[Type::Exception, Type::ListInt], Type::Bool)
                    || signature(&[Type::ExceptionClass, Type::ExceptionClasses], Type::Bool)
            }
            Self::WordField(index) => {
                result == Type::Int && matches!(args,[owner] if module.word_field(owner.ty, *index))
            }
            Self::RegexGroupDict => {
                matches!(args, [receiver]
                if matches!(receiver.ty, Type::RegexMatch | Type::RegexBytesMatch)
                && types.plain_dict(result).is_some_and(|(key, value)| {
                    key == Type::Str && types.payload(value).is_some_and(|capture| {
                        types.is_text_bytes_union(capture) || matches!((receiver.ty, capture),
                            (Type::RegexMatch, Type::Str) | (Type::RegexBytesMatch, Type::Bytes))
                    })
                }))
            }
            Self::TupleGet => {
                matches!(args, [tuple, index] if index.ty == Type::Int && types.homogeneous_tuple_element(tuple.ty) == Some(result))
            }
            Self::JsonIsInstance(mask) => {
                *mask & !imre_ast::document::ParsedKind::ALL == 0
                    && result == Type::Bool
                    && matches!(args, [v] if matches!(
                        types.payload(v.ty).unwrap_or(v.ty),
                        Type::JsonRoot | Type::JsonValue | Type::JsonObject))
            }
            Self::JsonSetField(_) => {
                signature(&[Type::JsonValue, Type::JsonRoot, Type::Str], Type::None)
            }
            Self::JoinBufferNew => {
                types.element(result) == Some(Type::Str)
                    && matches!(args, [separator] if separator.ty == Type::Str)
            }
            Self::JoinBufferAppend => {
                result == Type::None
                    && matches!(args, [buffer, piece]
                    if types.element(buffer.ty) == Some(Type::Str) && piece.ty == Type::Str)
            }
            Self::JoinBufferFinish => {
                result == Type::Str
                    && matches!(args, [buffer] if types.element(buffer.ty) == Some(Type::Str))
            }
            Self::TryDigitSums(_) => signature(&[Type::Str], Type::Int),
            Self::ListGetI32(_) | Self::ListGetStable(_) => {
                signature(&[Type::ListInt, Type::Int], Type::Int)
            }
            Self::ListGetBounded { min, max, .. } | Self::ListGetBoundedInBounds { min, max } => {
                signature(&[Type::ListInt, Type::Int], Type::Int)
                    && bounds(*min, *max)
                    && (!matches!(self, Self::ListGetBoundedInBounds { .. })
                        || (matches!(args[0].kind, ExprKind::Local(_))
                            && (index(&args[1])
                                || args[1]
                                    .local_integer_offset()
                                    .is_some_and(|(_, offset)| offset >= 0))))
            }
            Self::SequenceGetInBounds | Self::SequenceTakeInBounds => {
                matches!(args, [source, cursor]
                if ((matches!(source.ty, Type::List(_)) && types.element(source.ty) == Some(result))
                    || (matches!(self, Self::SequenceGetInBounds)
                        && types.homogeneous_tuple_element(source.ty) == Some(result)))
                    && matches!(source.kind, ExprKind::Local(_))
                    && cursor.ty == Type::Int && index(cursor))
            }
            Self::BoundedCursorValue { min, max } | Self::IntBounded { min, max } => {
                signature(&[Type::Int], Type::Int)
                    && bounds(*min, *max)
                    && matches!(args[0].kind, ExprKind::Local(_))
            }
            Self::ListAllI32 => signature(
                &[Type::ListInt, Type::Int, Type::Int, Type::Int],
                Type::Bool,
            ),
            Self::StructCyclePrefix => matches!(args, [list, period, limit]
                if types.element(list.ty).is_some_and(|ty| types.is_value_struct(ty))
                    && period.ty == Type::Int && limit.ty == Type::Int && result == Type::Int),
            Self::ListForFill => {
                matches!(args, [count] if count.ty == Type::Int)
                    && matches!(result, Type::List(_))
                    && matches!(types.element(result), Some(ty @ Type::Class(_)) if !types.is_value_struct(ty))
            }
            Self::ListReserveRange => {
                signature(
                    &[Type::ListInt, Type::Int, Type::Int, Type::Int, Type::Int],
                    Type::None,
                ) && matches!(args[4].kind, ExprKind::Int(_))
                    && index(&args[4])
            }
            Self::IntFitsI32 => signature(&[Type::Int], Type::Bool),
            Self::CursorScanBudget(_) => signature(&[], Type::Int),
            Self::ListPresent => signature(&[Type::ListInt], Type::Bool),
            Self::BeginListAppends(_) | Self::FinishListAppends(_) => signature(&[], Type::None),
            Self::AppendInWindow(_) => signature(&[Type::ListInt, Type::Int], Type::None),
            Self::GetInAppendWindow(..) => signature(&[Type::ListInt, Type::Int], Type::Int),
            Self::GetBoundedInAppendWindow { min, max, .. } => {
                signature(&[Type::ListInt, Type::Int], Type::Int) && bounds(*min, *max)
            }
            Self::ListDistinct => matches!(args, [left, right]
                if types.element(left.ty).is_some() && types.element(right.ty).is_some() && result == Type::Bool),
            Self::AccumulateCursor => {
                let Some(element @ (Type::Int | Type::Float)) = types.cursor_element(result) else {
                    return Err("accumulate cursor requires a numeric element");
                };
                matches!(args, [source] | [source, _]
                    if types.element(source.ty)
                        .or_else(|| types.homogeneous_tuple_element(source.ty))
                        .or_else(|| types.var_tuple_element(source.ty)) == Some(element)
                        && args.get(1).is_none_or(|seed| seed.ty == element))
            }
            Self::CollectIntCursor => matches!(args, [source]
                if types.cursor_element(source.ty) == Some(Type::Int) && result == Type::ListInt),
            Self::ListAccumulate => {
                signature(&[Type::ListInt], Type::ListInt)
                    || signature(&[Type::ListInt, Type::Int], Type::ListInt)
            }
            Self::ListSum => {
                signature(&[Type::ListInt], Type::Int)
                    || signature(&[Type::ListInt, Type::Int], Type::Int)
            }
            Self::Statistic(op) => {
                crate::frontend::statistics::result(*op, types, args) == Some(result)
            }
            Self::Fsum | Self::Distance => {
                result == Type::Float
                    && (args.len() == 1 || matches!(self, Self::Distance) && args.len() == 2)
                    && args.iter().all(|a| types.numeric_sequence(a.ty))
            }
            Self::FsumNew => signature(&[], Type::PlainObject),
            Self::FsumAdd => signature(&[Type::PlainObject, Type::Float], Type::None),
            Self::FsumFinish => signature(&[Type::PlainObject], Type::Float),
            Self::Hypot => {
                result == Type::Float
                    && args.iter().all(|a| matches!(a.ty, Type::Float | Type::Int))
            }
            Self::NumberListSum => {
                matches!(args, [list] if matches!(list.ty, Type::List(_)) && match types.element(list.ty) {
                    Some(Type::Float) => result == Type::ObjectValue
                        || result == Type::Float && list.is_nonempty_list_literal(),
                    Some(Type::ObjectValue) => result == Type::ObjectValue,
                    _ => false,
                })
            }
            Self::Sumprod => {
                matches!(args, [left, right] if left.ty == right.ty && match types.element(left.ty) {
                    Some(Type::Int) => result == Type::Int,
                    Some(Type::Float) => result == Type::ObjectValue
                        || result == Type::Float && args.iter().any(Expr::is_nonempty_list_literal),
                    _ => false,
                })
            }
            Self::IntExtremum { .. } => {
                result == Type::Int && args.len() >= 2 && args.iter().all(|arg| arg.ty == Type::Int)
            }
            Self::FloatExtremum { .. } => {
                result == Type::Float
                    && args.len() >= 2
                    && args.iter().all(|arg| arg.ty == Type::Float)
            }
            Self::IntFromBytes { .. } => signature(&[Type::Bytes], Type::Int),
            Self::MathComb | Self::MathPerm => signature(&[Type::Int, Type::Int], Type::Int),
            Self::MathFactorial | Self::IntBitCount | Self::IntBitLength | Self::IntHash => {
                signature(&[Type::Int], Type::Int)
            }
            Self::FloatIsInteger => signature(&[Type::Float], Type::Bool),
            Self::FrexpMantissa => signature(&[Type::Float], Type::Float),
            Self::FrexpExponent => signature(&[Type::Float], Type::Int),
            Self::ScalarMath(op) => {
                let (_, inputs, output) = op.signature();
                signature(inputs, output)
            }
            Self::FloatFmod => {
                result == Type::Float
                    && args.len() == 2
                    && args
                        .iter()
                        .all(|arg| matches!(arg.ty, Type::Int | Type::Float))
            }
            Self::FloatDegrees | Self::FloatRadians | Self::FloatUnary(_) => {
                signature(&[Type::Float], Type::Float)
            }
            Self::IntSignAsFloat => signature(&[Type::Int], Type::Float),
            Self::PairTable(op) => {
                use crate::ir::PairTableOp::*;
                let table = if matches!(op, New) {
                    result
                } else if let Some(arg) = args.first() {
                    arg.ty
                } else {
                    return Err("pair table receiver is missing");
                };
                let shape = types
                    .element(table)
                    .and_then(|row| types.element(row))
                    .and_then(|pair| types.fields(pair));
                shape.as_deref() == Some(&[Type::Int, Type::Int])
                    && match op {
                        New => signature(&[], table),
                        AddRow => signature(&[table], Type::None),
                        SortRow => signature(&[table, Type::Int, Type::Bool], Type::None),
                        Index | Snapshot(_) | RowLen | ViewLen(_) => {
                            signature(&[table, Type::Int], Type::Int)
                        }
                        Push => signature(&[table, Type::Int, Type::Int, Type::Int], Type::None),
                        Len => signature(&[table], Type::Int),
                        Field(field) | ViewField(_, field) => {
                            *field < 2 && signature(&[table, Type::Int, Type::Int], Type::Int)
                        }
                    }
            }
            Self::SplitIntSource(mask) => {
                mask.count_ones() >= 2 && signature(&[Type::Str], Type::Str)
            }
            Self::SplitTextSource {
                fields: count,
                byte,
                ..
            } => {
                byte.is_none_or(|b| b.is_ascii())
                    && (1..=16).contains(count)
                    && signature(&[Type::Str], Type::Str)
            }
            Self::SetSplitDisjoint { mask, .. } => {
                *mask != [0; 2]
                    && result == Type::Bool
                    && matches!(args, [set, text] if types.set_element(set.ty) == Some(Type::Str) && text.ty == Type::Str)
            }
            Self::SetStrDisjoint => {
                result == Type::Bool
                    && matches!(args, [set, list] if types.set_element(set.ty) == Some(Type::Str) && types.element(list.ty) == Some(Type::Str))
            }
            Self::SplitRowSource { byte, .. } => {
                byte.is_ascii() && signature(&[Type::Str], Type::Str)
            }
            Self::SplitRowPart(_) => {
                signature(&[Type::Str, Type::Int], Type::Str)
                    && matches!(args[0].kind, ExprKind::Local(_))
            }
            Self::SplitTextLen => {
                matches!(
                    args,
                    [Expr {
                        kind: ExprKind::Local(_),
                        ..
                    }]
                ) && signature(&[Type::Str], Type::Int)
            }
            Self::SplitTextGap(left, right) => {
                *left <= 16
                    && *right <= 16
                    && (*right == 0 || left < right)
                    && signature(&[Type::Str], Type::Str)
                    && matches!(args[0].kind, ExprKind::Local(_))
            }
            Self::SplitTextField(i, _) => {
                *i < 16
                    && matches!(
                        args,
                        [Expr {
                            kind: ExprKind::Local(_),
                            ..
                        }]
                    )
                    && signature(&[Type::Str], Type::Str)
            }
            Self::SplitIntCached(index, _) => {
                *index < 8
                    && matches!(
                        args,
                        [Expr {
                            kind: ExprKind::Local(_),
                            ..
                        }]
                    )
                    && signature(&[Type::Str], Type::Int)
            }
            Self::SplitIntField(..) => signature(&[Type::Str], Type::Int),
            Self::SplitIntList { sep, .. } => {
                sep.is_ascii() && signature(&[Type::Str], Type::ListInt)
            }
            Self::MatchingSplitIter(_) => {
                signature(&[Type::Str, Type::Str, Type::Int], Type::Iterator)
            }
            Self::SplitLinesIter => signature(&[Type::Str], Type::Iterator),
            Self::SplitByteIter(byte) | Self::SortedSplitByteIter(byte) => {
                matches!(args, [input] if types.cursor_element(result) == Some(input.ty)
                && match input.ty {
                    Type::Str => byte.is_ascii(),
                    Type::Bytes => matches!(self, Self::SplitByteIter(_)),
                    _ => false,
                })
            }
            Self::FunctionWrappedSet { .. } => {
                matches!(args, [owner, target] if matches!(result, Type::Callable(_))
                    && owner.ty == result
                    && types.wrapped_link_type(result) == types.wrapped_link_type(target.ty))
            }
            Self::ConstructorClass => {
                matches!(args, [factory] if types.constructor_base(factory.ty).is_some())
                    && result == Type::BuiltinClass
            }
            Self::IsFactorySlot(_) | Self::IsCoroutineFunction => {
                matches!(args, [arg] if matches!(arg.ty, Type::Callable(_))) && result == Type::Bool
            }
            Self::MarkCoroutine(_) => {
                matches!(result, Type::Callable(_)) && signature(&[result], result)
            }
            Self::FunctionWrappedGet(_) => {
                matches!(args, [owner] if matches!(result, Type::Callable(_))
                    && types.wrapped_link_type(owner.ty) == result)
            }
            Self::WrapperAttributes(fields) => {
                args.is_empty() && result == types.tuple(vec![Type::Str; fields.names().len()])
            }
            Self::CallableContext => {
                matches!(args, [callable] if types.cached_function(callable.ty).map(|c| c.frame)
                    .or_else(|| types.partial_function(callable.ty).map(|p| p.frame))
                    .or_else(|| types.prefix_target(callable.ty))
                    .or_else(|| types.dispatcher(callable.ty).map(|d| d.frame))
                    .or_else(|| {
                        let (class, _, receiver) = types.source_method_site(callable.ty)?;
                        let owner = module.class_metadata.get(class)?;
                        match receiver? {
                            Type::BuiltinClass => Some(Type::BuiltinClass),
                            Type::Class(id) if id == class && owner.enum_members.is_empty() => Some(Type::Class(id)),
                            _ => None,
                        }
                    }) == Some(result))
            }
            Self::EmptyPartial => {
                matches!(args, [target] if matches!(result, Type::Callable(_)) && target.ty == result)
            }
            Self::CacheParameter(_) => {
                matches!(args, [wrapper] if types.cached_function(wrapper.ty).is_some())
                    && result == Type::Document(crate::ir::DocumentShape::Any)
            }
            Self::CacheNew | Self::ModuleCache(_) => {
                args.is_empty() && result.cache_table().is_some()
            }
            Self::CacheTable => matches!(args, [state] if state.ty.cache_table() == Some(result)),
            Self::CacheProbe(capacity) => {
                *capacity >= -1
                    && matches!(args, [state, key] if state.ty.cache_table().and_then(|t| types.mapping(t)).is_some_and(|(k, _)| k == key.ty))
                    && result == Type::Bool
            }
            Self::CacheInsert(capacity) => {
                *capacity > 0
                    && matches!(args, [state, key, value] if state.ty.cache_table().and_then(|t| types.mapping(t)) == Some((key.ty, value.ty)))
                    && result == Type::None
            }
            Self::CacheStat(field) => {
                matches!(field, 0 | 1 | 3)
                    && matches!(args, [state] if state.ty.cache_table().is_some())
                    && result == Type::Int
            }
            Self::CacheClear => {
                matches!(args, [state] if state.ty.cache_table().is_some()) && result == Type::None
            }
            Self::RecordCursor => {
                matches!(args, [callback]
                    if matches!(types.source_method_site(callback.ty), Some((_, _, Some(Type::Class(_)))))
                    && types.signature(callback.ty).is_some_and(|(params, ret)|
                        params.is_empty() && types.cursor_element(result) == Some(ret)))
            }
            Self::RequiredCursorNext => {
                matches!(args, [cursor] if types.cursor_element(cursor.ty) == Some(result))
            }
            Self::FindTypedAttribute | Self::SetTypedAttribute | Self::DeleteTypedAttribute => {
                matches!(args, [receiver, name, tail @ ..]
                if matches!(receiver.ty, Type::Class(_)) && name.ty == Type::Str
                && match self {
                    Self::FindTypedAttribute => tail.is_empty() && types.payload(result).is_some_and(Type::is_attribute_payload),
                    Self::SetTypedAttribute => matches!(tail, [v] if v.ty.is_attribute_payload()) && result == Type::None,
                    _ => tail.is_empty() && result == Type::None,
                })
            }
            Self::TupleCacheNew => args.is_empty() && matches!(result, Type::Tuple(_)),
            Self::TupleCacheResult => matches!(args, [value]
                if matches!(value.kind, ExprKind::Local(_)) && matches!(result, Type::Tuple(_)) && value.ty == result),
            _ => true,
        };
        if valid {
            Ok(())
        } else {
            Err("invalid specialized operation operands, result or bounds")
        }
    }
}

impl Binary {
    /// Conservative operation effect before operand-specific conversion checks.
    pub(crate) fn may_raise(self) -> bool {
        match self {
            Self::Power
            | Self::MatrixMultiply
            | Self::Divide
            | Self::FloorDivide
            | Self::Modulo
            | Self::LeftShift
            | Self::RightShift
            | Self::Wrap64(crate::ir::WrappingOp::FloorDivide | crate::ir::WrappingOp::LeftShift) => {
                true
            }
            Self::Wrap64(_)
            | Self::Add
            | Self::Subtract
            | Self::Multiply
            | Self::BitAnd
            | Self::BitOr
            | Self::BitXor => false,
        }
    }

    /// Includes sequence allocation, optional string errors and mixed numeric conversion.
    pub(crate) fn may_raise_with_operands(self, left: Type, right: Type) -> bool {
        self.may_raise()
            || (self == Self::Add
                && matches!(
                    left,
                    Type::Str
                        | Type::Bytes
                        | Type::ListInt
                        | Type::List(_)
                        | Type::Optional(_)
                        | Type::None
                ))
            || (self == Self::Multiply && Type::repeated_sequence(left, right).is_some())
            || matches!(
                (left, right),
                (Type::Int, Type::Float) | (Type::Float, Type::Int)
            )
    }
}

/// A native symbol, its borrowed inputs, and the convention for consuming its result.
pub(crate) struct RuntimeCall<R, const N: usize> {
    pub(crate) symbol: &'static str,
    pub(crate) params: [RuntimeParam; N],
    pub(crate) result: R,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RuntimeParam {
    Value(Type),
    /// A decoded, nonnegative index. A tagged integer word also lowers to `i64`.
    NativeIndex,
    /// A rooted weak proxy for any fixed-layout class.
    WeakProxy,
}

const INT_LIST: RuntimeParam = RuntimeParam::Value(Type::ListInt);
const TAGGED_INT: RuntimeParam = RuntimeParam::Value(Type::Int);

/// A successful call transfers one integer word. Raw zero signals a pending error.
pub(crate) struct OwnedIntOrError;
/// The word borrows the rooted list element until consumption. Raw zero signals a pending error.
pub(crate) struct BorrowedIntOrError;
/// One signals success. Zero signals a pending error.
pub(crate) struct StatusOrError;
/// A nonnull result owns one reference to the proxy's class. Null signals a pending error.
pub(crate) struct OwnedWeakTargetOrError;

pub(crate) const WEAK_PROXY_TARGET: RuntimeCall<OwnedWeakTargetOrError, 1> = RuntimeCall {
    symbol: "imre_weak_proxy_target",
    params: [RuntimeParam::WeakProxy],
    result: OwnedWeakTargetOrError,
};

pub(crate) const LIST_GET: RuntimeCall<OwnedIntOrError, 2> = RuntimeCall {
    symbol: "imre_list_get",
    params: [INT_LIST, TAGGED_INT],
    result: OwnedIntOrError,
};
pub(crate) const LIST_GET_INDEX: RuntimeCall<OwnedIntOrError, 2> = RuntimeCall {
    symbol: "imre_list_get_index",
    params: [INT_LIST, RuntimeParam::NativeIndex],
    result: OwnedIntOrError,
};
pub(crate) const LIST_BORROW: RuntimeCall<BorrowedIntOrError, 2> = RuntimeCall {
    symbol: "imre_list_borrow",
    params: [INT_LIST, TAGGED_INT],
    result: BorrowedIntOrError,
};
pub(crate) const LIST_BORROW_INDEX: RuntimeCall<BorrowedIntOrError, 2> = RuntimeCall {
    symbol: "imre_list_borrow_index",
    params: [INT_LIST, RuntimeParam::NativeIndex],
    result: BorrowedIntOrError,
};
pub(crate) const BYTE_OUTPUT_APPEND: RuntimeCall<StatusOrError, 2> = RuntimeCall {
    symbol: "imre_byte_output_append",
    params: [RuntimeParam::Value(Type::ByteOutput), TAGGED_INT],
    result: StatusOrError,
};
pub(crate) const BYTE_OUTPUT_APPEND_PAIR: RuntimeCall<StatusOrError, 3> = RuntimeCall {
    symbol: "imre_byte_output_append_pair",
    params: [
        RuntimeParam::Value(Type::ByteOutput),
        TAGGED_INT,
        TAGGED_INT,
    ],
    result: StatusOrError,
};
pub(crate) const LIST_APPEND: RuntimeCall<StatusOrError, 2> = RuntimeCall {
    symbol: "imre_list_append",
    params: [INT_LIST, TAGGED_INT],
    result: StatusOrError,
};
pub(crate) const LIST_APPEND_OWNED: RuntimeCall<StatusOrError, 2> = RuntimeCall {
    symbol: "imre_list_append_owned",
    ..LIST_APPEND
};
pub(crate) const LIST_APPEND_PAIR: RuntimeCall<StatusOrError, 3> = RuntimeCall {
    symbol: "imre_list_append_pair",
    params: [INT_LIST, TAGGED_INT, TAGGED_INT],
    result: StatusOrError,
};
pub(crate) const LIST_POP: RuntimeCall<OwnedIntOrError, 1> = RuntimeCall {
    symbol: "imre_list_pop",
    params: [INT_LIST],
    result: OwnedIntOrError,
};
pub(crate) const LIST_SET: RuntimeCall<StatusOrError, 3> = RuntimeCall {
    symbol: "imre_list_set",
    params: [INT_LIST, TAGGED_INT, TAGGED_INT],
    result: StatusOrError,
};
pub(crate) const LIST_ADD_AT: RuntimeCall<StatusOrError, 3> = RuntimeCall {
    symbol: "imre_list_add_at",
    params: [INT_LIST, TAGGED_INT, TAGGED_INT],
    result: StatusOrError,
};
pub(crate) const LIST_SET_INDEX: RuntimeCall<StatusOrError, 3> = RuntimeCall {
    symbol: "imre_list_set_index",
    params: [INT_LIST, RuntimeParam::NativeIndex, TAGGED_INT],
    result: StatusOrError,
};
pub(crate) const LIST_COPY_INDEX: RuntimeCall<StatusOrError, 3> = RuntimeCall {
    symbol: "imre_list_copy_index",
    params: [
        INT_LIST,
        RuntimeParam::NativeIndex,
        RuntimeParam::NativeIndex,
    ],
    result: StatusOrError,
};

/// Error checks for the emitter's generic native call helpers. Specialized
/// lowerings that emit checked instructions directly retain their own control flow.
/// This list follows the runtime's pending-error contract. Proven integer
/// arithmetic, ownership operations, lookup-with-default, lengths and hashing
/// remain infallible; allocation failure and invalid ABI use are fatal.
pub(crate) fn runtime_call_may_raise(name: &str) -> bool {
    name.starts_with("imre_text_wrapper_")
        || (name.starts_with("imre_socket_")
            && !matches!(name, "imre_socket_fileno" | "imre_socket_getblocking"))
        || name.starts_with("imre_float_array_")
        || name.starts_with("imre_memoryview_")
        || name.starts_with("imre_numeric_")
        || name.starts_with("imre_sqlite_")
        || name.starts_with("fn_")
        || matches!(
            name,
            "imre_list_bisect_left_bounds"
                | "imre_list_bisect_right_bounds"
                | "imre_tuple_bisect_left_bounds"
                | "imre_tuple_bisect_right_bounds"
                | "imre_weak_probe"
                | "imre_weak_dict_new"
                | "imre_weak_proxy_new"
                | "imre_mktime"
                | "imre_mktime_indexed"
                | "imre_mktime_offset"
                | "imre_time_sequence_length"
                | "imre_time_component"
                | "imre_seq_len_fast"
                | "imre_seq_len"
                | "imre_str_list_nonempty"
                | "imre_str_list_remove"
                | "imre_union_truthy"
                | "imre_seq_reverse"
                | "imre_list_assign_slice"
                | "imre_seq_assign_slice"
                | "imre_list_delete_slice"
                | "imre_seq_delete_slice"
                | "imre_list_remove_index"
                | "imre_seq_remove_index"
                | "imre_sort_detach"
                | "imre_list_extend_buffer"
                | "imre_list_extend_snapshot"
                | "imre_list_extend_unhinted"
                | "imre_chr"
                | "imre_unicode_category_of_ordinal"
                | "imre_unicode_bidirectional_of_ordinal"
                | "imre_annotation_ref"
                | "imre_typing_call_stub"
                | "imre_typing_list_get"
                | "imre_typing_list_set"
                | "imre_typing_list_has"
                | "imre_typing_list_delete"
                | "imre_random_bits"
                | "imre_random_choice_index"
                | "imre_secrets_choice_index"
                | "imre_random_progression"
                | "imre_function_get_wrapped"
                | "imre_math_comb"
                | "imre_math_perm"
                | "imre_math_factorial"
                | "imre_int_pow"
                | "imre_int_modpow"
                | "imre_int_negative_pow"
                | "imre_float_integer_pow"
                | "imre_nonnegative_pow"
                | "imre_patch_parse"
                | "imre_json_index"
                | "imre_json_key"
                | "imre_json_subscript"
                | "imre_json_int_parse_hex"
                | "imre_json_text"
                | "imre_json_slice"
                | "imre_json_decoder_decode"
                | "imre_exception_args"
                | "imre_exception_message"
                | "imre_exception_name"
                | "imre_exception_class_name"
                | "imre_import_error_reject_reset"
                | "imre_exception_repr"
                | "imre_json_iter"
                | "imre_json_object_keys"
                | "imre_json_len"
                | "imre_json_get_receiver"
                | "imre_json_add"
                | "imre_json_empty_object"
                | "int_mod"
                | "int_lshift"
                | "imre_flush_stdout"
                | "imre_environ_clear"
                | "imre_environ_update"
                | "imre_gettext"
                | "imre_ngettext"
                | "imre_gettext_directory"
                | "imre_environ_get"
                | "imre_environ_keys"
                | "imre_environb_index"
                | "imre_environ_index"
                | "imre_getcwd"
                | "imre_getcwdb"
                | "imre_os_linesep"
                | "imre_os_pathsep"
                | "imre_shutil_which"
                | "imre_environ_copy"
                | "imre_environb_copy"
                | "imre_subprocess_check"
                | "imre_subprocess_error_field"
                | "imre_print_int"
                | "imre_print_float"
                | "imre_log_file_new"
                | "imre_log_clock_new"
                | "imre_calendar_datetime"
                | "imre_datetime_fromisoformat"
                | "imre_calendar_instance_grid"
                | "imre_calendar_month_grid"
                | "imre_calendar_setfirstweekday"
                | "imre_calendar_date"
                | "imre_calendar_combine"
                | "imre_calendar_replace"
                | "imre_calendar_astimezone"
                | "imre_calendar_delta"
                | "imre_calendar_zone"
                | "imre_calendar_now"
                | "imre_email_parsedate"
                | "imre_email_format_datetime"
                | "imre_email_formatdate"
                | "imre_calendar_shift"
                | "imre_calendar_negate"
                | "imre_calendar_compare"
                | "imre_calendar_date_order"
                | "imre_log_file_close"
                | "imre_log_file_flush"
                | "imre_log_file_compute_int"
                | "imre_log_file_compute_float"
                | "imre_log_file_deletions"
                | "imre_log_file_should_roll"
                | "imre_log_file_roll"
                | "imre_time_sleep"
                | "imre_monotonic_time"
                | "imre_monotonic_time_ns"
                | "imre_range_index"
                | "imre_str_percent_float"
                | "imre_str_percent_int"
                | "imre_str_percent_text"
                | "imre_str_percent_dict"
                | "imre_str_percent_object"
                | "imre_str_percent_pack"
                | "imre_str_percent_tuple"
                | "imre_formatter_format"
                | "imre_formatter_time"
                | "imre_formatter_message"
                | "imre_logrecord_message"
                | "imre_logrecord_repr"
                | "imre_log_dict_config"
                | "imre_log_typed_dict_config"
                | "imre_log_file_config"
                | "imre_log_lock_acquire"
                | "imre_log_lock_acquire_int"
                | "imre_log_lock_enter"
                | "imre_log_lock_exit"
                | "imre_log_lock_release"
                | "imre_log_invalid_level"
                | "imre_log_manager_new"
                | "imre_log_manager"
                | "imre_log_is_enabled"
                | "imre_enum_lookup"
                | "imre_enum_lookup_int"
                | "imre_enum_lookup_object"
                | "imre_str_unquote"
                | "imre_url_quote"
                | "imre_url_quote_plus"
                | "imre_url_unquote"
                | "imre_string_iterable_list"
                | "imre_str_join"
                | "imre_str_join_tuple"
                | "imre_str_join_objects"
                | "imre_str_join_ints"
                | "imre_str_join_int_range"
                | "imre_join_decimal_bytes_slice"
                | "imre_join_decimal_bytearray_slice"
                | "imre_scalar_str"
                | "imre_join_buffer_new"
                | "imre_join_buffer_finish"
                | "imre_str_replace"
                | "imre_str_replace_count"
                | "imre_print_str"
                | "imre_print_bytes"
                | "imre_bytes_str"
                | "imre_bytes_count"
                | "imre_bytes_list"
                | "imre_bytes_contains_int"
                | "imre_hmac_compare_digest_str"
                | "imre_bytearray_copy"
                | "imre_bytearray_slice"
                | "imre_bytearray_snapshot"
                | "imre_byte_output_finish"
                | "imre_bytes_get"
                | "imre_bytes_get_index"
                | "imre_bytes_slice"
                | "imre_optional_str_concat"
                | "imre_str_concat"
                | "imre_bytes_concat"
                | "imre_bytes_prepend_slice"
                | "imre_bytes_prepend_int"
                | "imre_bytes_interpolate"
                | "imre_bytes_repeat"
                | "imre_counter_update"
                | "imre_dict_update"
                | "imre_bind_source_keywords"
                | "imre_bind_constructor_keywords"
                | "imre_key_union"
                | "imre_key_intersection"
                | "imre_key_difference"
                | "imre_regex_groupdict"
                | "imre_regex_groupdict_union"
                | "imre_bytes_decode_splitlines"
                | "imre_str_splitlines"
                | "imre_str_list_concat"
                | "imre_list_parts"
                | "imre_seq_parts"
                | "imre_splitlines_joined_tail"
                | "imre_str_splitlines_options"
                | "imre_str_translate"
                | "imre_mapping_object_get"
                | "imre_object_exact_text"
                | "imre_object_enum_name"
                | "imre_object_provider"
                | "imre_object_buffer"
                | "imre_exception_field_repr"
                | "imre_system_exit_code_equal"
                | "imre_object_number_order"
                | "imre_system_exit_code_text"
                | "imre_exception_unpack_source"
                | "imre_exception_field_index"
                | "imre_exception_formatter_result"
                | "imre_exception_field_len"
                | "imre_bytes_decode"
                | "imre_bytes_decode_ascii"
                | "imre_bytes_decode_latin1"
                | "imre_bytes_hex"
                | "imre_fnmatch_translate"
                | "imre_fnmatch_translate_bytes"
                | "imre_urlsafe_b64encode"
                | "imre_base64_translate"
                | "imre_binascii_ascii_input"
                | "imre_binascii_decode"
                | "imre_binascii_encode"
                | "imre_base32_encode"
                | "imre_base32_decode"
                | "imre_base32_decode_text"
                | "imre_base85_encode"
                | "imre_binascii_unhexlify"
                | "imre_codec_lookup"
                | "imre_str_encode_options"
                | "imre_codec_encode"
                | "imre_codec_decode"
                | "imre_bytes_io_value"
                | "imre_codec_writer_encoding"
                | "imre_codec_writer_write"
                | "imre_codec_writer_control"
                | "imre_hash_type"
                | "imre_object_class"
                | "imre_hash_new"
                | "imre_hash_update"
                | "imre_hash_update_file"
                | "imre_sha1_new"
                | "imre_tensor_zeros"
                | "imre_tensor_from_bytes"
                | "imre_tensor_get"
                | "imre_tensor_set"
                | "imre_tensor_matmul"
                | "imre_tensor_add"
                | "imre_tensor_argmax_row"
                | "imre_tensor_from_u8"
                | "imre_tensor_reshape"
                | "imre_tensor_div_scalar"
                | "imre_tensor_linear"
                | "imre_tensor_softmax_rows"
                | "imre_tensor_argmax_rows"
                | "imre_tensor_max_rows"
                | "imre_tensor_eq"
                | "imre_tensor_slice_cols"
                | "imre_sha256_new"
                | "imre_sha1_hex"
                | "imre_sha256_hex"
                | "imre_hash_copy"
                | "imre_hash_name"
                | "imre_hash_xof_digest"
                | "imre_hash_xof_hexdigest"
                | "imre_hash_digest"
                | "imre_hash_hexdigest"
                | "imre_hash_algorithms_available"
                | "imre_hash_algorithms_guaranteed"
                | "imre_toml_keys"
                | "imre_int_to_bytes"
                | "imre_bytes_validate_utf8"
                | "imre_binary_open"
                | "imre_dynamic_open"
                | "imre_file_class_text"
                | "imre_binary_read"
                | "imre_binary_read_size"
                | "imre_text_read_size"
                | "imre_binary_readline"
                | "imre_gzip_open"
                | "imre_struct_pack"
                | "imre_struct_unpack"
                | "imre_csv_write_row"
                | "imre_binary_write"
                | "imre_file_write_mismatch"
                | "imre_print_bool"
                | "imre_print_none"
                | "imre_input"
                | "imre_input_select_stdout"
                | "imre_input_finish"
                | "imre_sys_stdin"
                | "imre_sys_stdout"
                | "imre_sys_stdout_del"
                | "imre_text_optional_receiver"
                | "imre_builtins_last"
                | "imre_builtins_del_last"
                | "imre_sys_displayhook"
                | "imre_sys_filesystem_encoding"
                | "imre_sys_argv"
                | "imre_sys_orig_argv"
                | "imre_sys_getframemodulename"
                | "imre_sys_setrecursionlimit"
                | "imre_path_as_posix"
                | "imre_path_join"
                | "imre_path_join_object"
                | "imre_path_parent"
                | "imre_path_read_bytes"
                | "imre_path_read_text"
                | "imre_path_write_text"
                | "imre_path_read_text_options"
                | "imre_path_write_text_options"
                | "imre_path_open_text_output"
                | "imre_path_write_type_error"
                | "imre_path_write_bytes_union"
                | "imre_path_write_text_union"
                | "imre_path_write_bytes"
                | "imre_path_mkdir"
                | "imre_path_unlink"
                | "imre_path_rmdir"
                | "imre_path_readlink"
                | "imre_path_link"
                | "imre_path_replace"
                | "imre_path_absolute"
                | "imre_path_expanduser"
                | "imre_path_with_name"
                | "imre_path_change_extension"
                | "imre_path_relative_to"
                | "imre_path_name"
                | "imre_path_stem"
                | "imre_path_suffix"
                | "imre_path_parts"
                | "imre_path_parents"
                | "imre_path_suffixes"
                | "imre_path_resolve"
                | "imre_tempdir_new"
                | "imre_tempdir_cleanup"
                | "imre_path_next"
                | "imre_text_open"
                | "imre_text_enter"
                | "imre_file_iter_check"
                | "imre_text_read"
                | "imre_text_readline"
                | "imre_text_readlines"
                | "imre_text_write"
                | "imre_text_output_write"
                | "imre_text_flush"
                | "imre_text_close"
                | "imre_bytes_io"
                | "imre_string_io"
                | "imre_string_io_newlines"
                | "imre_string_io_capable"
                | "imre_string_io_value"
                | "imre_string_io_read"
                | "imre_string_io_seek"
                | "imre_string_io_position"
                | "imre_binary_seek"
                | "imre_binary_tell"
                | "imre_zip_open_file"
                | "imre_zip_getinfo"
                | "imre_zipimport_data"
                | "imre_zip_infolist"
                | "imre_zip_member"
                | "imre_zip_read"
                | "imre_zip_test"
                | "imre_zip_min_read_size"
                | "imre_zip_open"
                | "imre_zip_import_index"
                | "imre_zip_namelist"
                | "imre_zip_close"
                | "imre_int_str"
                | "imre_int_str_repeated"
                | "imre_decimal_int_text"
                | "imre_int_parse"
                | "imre_int_parse_bytes"
                | "imre_int_parse_hex"
                | "imre_int_float"
                | "imre_sumprod_int_lists"
                | "imre_sumprod_float_lists"
                | "imre_sumprod_number_lists"
                | "imre_sum_number_list"
                | "imre_sum_float_list"
                | "imre_sliced_moment"
                | "imre_fsum_new"
                | "imre_fsum_add"
                | "imre_fsum_finish"
                | "imre_float_acos"
                | "imre_float_acosh"
                | "imre_float_atanh"
                | "imre_float_cosh"
                | "imre_float_exp"
                | "imre_float_log"
                | "imre_float_sinh"
                | "imre_float_tan"
                | "imre_int_log"
                | "imre_int_log2"
                | "imre_math_fma"
                | "imre_math_isclose"
                | "imre_math_isqrt"
                | "imre_math_ldexp"
                | "imre_math_next_steps"
                | "imre_math_pow"
                | "imre_complex_abs"
                | "imre_complex_square_real"
                | "imre_complex_square_imag"
                | "imre_math_remainder"
                | "imre_float_fmod"
                | "imre_float_asin"
                | "imre_float_sqrt"
                | "imre_float_sin"
                | "imre_float_cos"
                | "imre_float_log2"
                | "imre_float_log10"
                | "imre_float_log1p"
                | "imre_float_exp2"
                | "imre_float_expm1"
                | "imre_float_gamma"
                | "imre_float_lgamma"
                | "imre_int_log10"
                | "imre_float_int"
                | "imre_float_parse"
                | "imre_bytes_float"
                | "imre_int_true_divide"
                | "imre_range_step_zero"
                | "imre_list_repeat"
                | "imre_list_slice"
                | "imre_list_slice_sum"
                | "imre_str_get"
                | "imre_str_expandtabs"
                | "imre_str_zfill"
                | "imre_str_case_map"
                | "imre_str_lower"
                | "imre_str_upper"
                | "imre_str_capitalize"
                | "imre_module_cache_from_origin"
                | "imre_cache_path_tag"
                | "imre_cache_from_source"
                | "imre_source_from_cache"
                | "imre_str_slice"
                | "imre_str_int_list"
                | "imre_seq_get"
                | "imre_seq_set"
                | "imre_seq_get_index"
                | "imre_seq_set_index"
                | "imre_deque_new"
                | "imre_deque_reset"
                | "imre_deque_append"
                | "imre_deque_copy"
                | "imre_deque_extend_source"
                | "imre_deque_pop"
                | "imre_seq_pop"
                | "imre_seq_repeat"
                | "imre_str_repeat"
                | "imre_seq_slice"
                | "imre_tuple_slice"
                | "imre_str_list_copy"
                | "imre_record_shallow_copy"
                | "imre_record_set_typed_attribute"
                | "imre_record_delete_typed_attribute"
                | "imre_cursor_next_required"
                | "imre_dict_copy"
                | "imre_dict_fromkeys_target"
                | "imre_dict_get"
                | "imre_dict_gather_str_int"
                | "imre_dict_gather_bytes_int"
                | "imre_get_close_matches"
                | "imre_ndiff_deferred"
                | "imre_str_list_sorted_suffix"
                | "imre_dict_delete"
                | "imre_dict_pop"
                | "imre_dict_popitem"
                | "imre_cursor_length_hint"
                | "imre_mapping_iter_next"
                | "imre_exception_raise"
                | "imre_exception_reraise"
        )
}
