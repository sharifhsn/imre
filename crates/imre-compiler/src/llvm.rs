//! Ownership lowering and textual LLVM emission, with no C or interpreter layer.

use ruff_python_ast::CmpOp;
use ruff_python_ast::UnaryOp;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use crate::borrows::{self, FunctionBorrows};
use crate::contracts::{
    BYTE_OUTPUT_APPEND, BYTE_OUTPUT_APPEND_PAIR, LIST_ADD_AT, LIST_APPEND, LIST_APPEND_OWNED,
    LIST_APPEND_PAIR, LIST_BORROW, LIST_BORROW_INDEX, LIST_COPY_INDEX, LIST_GET, LIST_GET_INDEX,
    LIST_POP, LIST_SET, LIST_SET_INDEX, WEAK_PROXY_TARGET, runtime_call_may_raise,
};
use crate::effects::{self, ExceptionEffects};
use crate::ir::{
    self, Binary, Builtin, CallArgs, Compare, Expr, ExprKind, Function, InstanceType, Module,
    RegexCapture, Statement, TUPLE_PROBE_ARITY, Type,
};
use crate::ranges::{IntRange, RangeFacts};
use crate::types::Types;

mod affine;
mod asyncio;
pub(crate) mod body;
mod byte_outputs;
mod byte_prepend;
mod calendar;
mod callables;
mod character_filters;
mod complex;
mod conditionals;
mod contextvars;
mod decimal_rows;
mod disabled_logging;
mod extensions;
mod finally;
mod float_arithmetic;
mod float_records;
mod float_rows;
mod int_buffers;
mod integer_regions;
mod integer_workers;
mod json;
mod labels;
mod line_views;
mod literals;
pub(crate) mod operations;
mod paths;
mod posixpath;
mod processes;
mod projections;
mod records;
mod recursive_entry;
mod runtime;
mod scalar_scans;
mod socket;
mod stdlib;
mod string_enums;
mod struct_runs;
mod structs;
mod text;
mod truthiness;
mod unions;
mod units;

use operations::LoopEdges;
use units::Output;

/// Write the exact initializer bytes, including any terminator supplied by the caller.
fn write_byte_string(output: &mut String, bytes: impl IntoIterator<Item = u8>) {
    output.push_str("c\"");
    for byte in bytes {
        write!(output, "\\{byte:02X}").unwrap();
    }
    output.push_str("\"\n");
}

fn write_private_bytes(output: &mut String, name: &str, value: &str) {
    write!(
        output,
        "@{name} = private unnamed_addr constant [{} x i8] ",
        value.len()
    )
    .unwrap();
    write_byte_string(output, value.bytes());
}

enum LlvmType {
    I1,
    I8,
    I64,
    Double,
    Ptr,
}

/// Runtime descriptor tags for concrete words. Nullable is ORed with the payload tag.
#[repr(u32)]
enum WordKind {
    None = 0,
    Bool = 1,
    Int = 2,
    Str = 3,
    IntList = 4,
    Object = 5,
    Record = 6,
    Float = 7,
    Bytes = 8,
    Union = 9,
    Enum = 10,
    BuiltinClass = 11,
    ForwardRef = 12,
    AnnotationValue = 13,
    Function = 14,
    Nullable = 256,
}

impl WordKind {
    // Descriptor only. Canonical integer Values still use WordKind::Int.
    const SIGNED_FIELD: u32 = 15;
}

impl Type {
    /// Classifies the type once for LLVM values, retain/release calls, and field descriptors.
    fn word_kind(self) -> WordKind {
        match self {
            Self::Unrepresented | Self::PrivateComplex => {
                unreachable!("unrepresented type in executable IR")
            }
            Self::None => WordKind::None,
            Self::Bool | Self::BoolLiteral(_) => WordKind::Bool,
            Self::Int | Self::IntLiteral(_) => WordKind::Int,
            Self::Float => WordKind::Float,
            Self::Str | Self::StrLiteral(_) => WordKind::Str,
            Self::BuiltinClass => WordKind::BuiltinClass,
            Self::ForwardRef(_) => WordKind::ForwardRef,
            Self::FunctionRef => WordKind::Function,
            Self::AnnotationValue(_) => WordKind::AnnotationValue,
            Self::IntEnum(_) | Self::StrEnum(_) | Self::Enum(_) => WordKind::Enum,
            Self::Bytes => WordKind::Bytes,
            Self::Union(_) | Self::StringIterable => WordKind::Union,
            Self::ListInt | Self::ExceptionClasses => WordKind::IntList,
            Self::Class(_)
            | Self::VarTuple(_)
            | Self::Tuple(_)
            | Self::RedirectStdout { .. }
            | Self::CmpKey(..)
            | Self::Callable(_)
            | Self::FunctionValue
            | Self::ModuleSpec(_)
            | Self::Range
            | Self::SysImplementation
            | Self::NullContext(_)
            | Self::CompletedProcess(..) => WordKind::Record,
            Self::List(_)
            | Self::Dict(_)
            | Self::ChainMap(_)
            | Self::Set(_)
            | Self::Deque(_)
            | Self::FrozenStrings
            | Self::FrozenInts
            | Self::StringKeys
            | Self::Iterator
            | Self::Cursor(_)
            | Self::ByteArray
            | Self::FloatArray(_)
            | Self::FloatView(_)
            | Self::ByteView(_)
            | Self::ByteOutput
            | Self::TupleBuffer
            | Self::Exception
            | Self::ExceptionClass
            | Self::ExceptionTraceback
            | Self::NamedException(_)
            | Self::ObjectValue
            | Self::ReadOnlyObjectMapping
            | Self::ReadOnlyMapping(_)
            | Self::ImportException
            | Self::TimeoutExpired
            | Self::Path
            | Self::PurePath(_)
            | Self::TextIO
            | Self::StringIO
            | Self::TextWrapper
            | Self::HandlerLock
            | Self::EventLoop
            | Self::Coroutine(_)
            | Self::Task(_)
            | Self::TaskGroup
            | Self::Document(_)
            | Self::GeneratorContext
            | Self::YieldingContext { .. }
            | Self::ExitStack
            | Self::DirectoryContext(_)
            | Self::Semaphore
            | Self::Popen(..)
            | Self::ActivePopen
            | Self::AsyncProcess(_)
            | Self::NativeModule
            | Self::ModuleNamespace
            | Self::LogFormatter
            | Self::LogRecord
            | Self::Logger
            | Self::LogManager
            | Self::TimedFileHandler
            | Self::CacheState(_)
            | Self::ProcessSelectorClass
            | Self::ClockTime
            | Self::Calendar(_)
            | Self::StrDescriptor(_)
            | Self::Placeholder(_)
            | Self::OverloadStub
            | Self::PlainObject
            | Self::SimpleNamespace(_)
            | Self::PythonAst(_)
            | Self::PathInfo
            | Self::CodecInfo
            | Self::Poll
            | Self::Socket
            | Self::CodecWriterClass
            | Self::CodecWriter
            | Self::TextOutput
            | Self::SqliteConnection
            | Self::Hash
            | Self::Thread
            | Self::ThreadLock
            | Self::ThreadPool
            | Self::Future(_)
            | Self::Tensor
            | Self::JsonDecoder
            | Self::JsonEncoder
            | Self::ZipFile
            | Self::ZipInfo
            | Self::Context
            | Self::ContextMissing
            | Self::WeakProbe(_)
            | Self::WeakKeyDict(_)
            | Self::WeakProxy(_)
            | Self::ContextVar(_)
            | Self::ContextToken(_)
            | Self::CsvRow
            | Self::CsvReader(_)
            | Self::CsvWriter
            | Self::Patch(_)
            | Self::RegexPattern
            | Self::BinaryStruct(_)
            | Self::RegexBytesPattern
            | Self::RegexBytesMatch
            | Self::JsonRoot
            | Self::JsonValue
            | Self::JsonObject
            | Self::RegexMatch
            | Self::SourceModule
            | Self::BytesIO
            | Self::BinaryIO => WordKind::Object,
            Self::Optional(_) => WordKind::Nullable,
        }
    }

    fn llvm_type(self) -> LlvmType {
        match self.word_kind() {
            WordKind::None => LlvmType::I8,
            WordKind::Bool => LlvmType::I1,
            WordKind::Float => LlvmType::Double,
            WordKind::Int | WordKind::Enum | WordKind::Nullable | WordKind::Union => LlvmType::I64,
            WordKind::Str
            | WordKind::IntList
            | WordKind::Object
            | WordKind::Record
            | WordKind::Bytes
            | WordKind::BuiltinClass
            | WordKind::ForwardRef
            | WordKind::AnnotationValue
            | WordKind::Function => LlvmType::Ptr,
        }
    }

    fn llvm(self) -> &'static str {
        match self.llvm_type() {
            LlvmType::I1 => "i1",
            LlvmType::I8 => "i8",
            LlvmType::I64 => "i64",
            LlvmType::Double => "double",
            LlvmType::Ptr => "ptr",
        }
    }

    fn initial(self) -> &'static str {
        match self.llvm_type() {
            LlvmType::I64 if matches!(self, Self::Int | Self::IntLiteral(_)) => "1",
            LlvmType::Double => "0.0",
            LlvmType::Ptr => "null",
            LlvmType::I1 | LlvmType::I8 | LlvmType::I64 => "0",
        }
    }
}

#[derive(Clone)]
pub(crate) struct Value {
    ty: Type,
    operand: String,
    small_integer: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Ownership {
    Owned,
    Borrowed,
}

/// A call or operator input may borrow a local root instead of acquiring a temporary.
pub(crate) struct Operand {
    value: Value,
    ownership: Ownership,
}

#[derive(Clone)]
struct ForwardCursor {
    next: String,
    end: String,
    start: Option<String>,
    scalars: Option<ScalarCache>,
    period: Option<Box<str>>,
}

#[derive(Clone)]
struct ScalarCache {
    first: String,
    tried: String,
}

/// Range and append-window facts that hold only in the true suite of a native guard.
struct NativeIfFacts {
    small_slots: Vec<usize>,
    guarded_lists: usize,
    previous_window: Option<(usize, String)>,
    window: Option<(usize, ForwardCursor, String)>,
}

#[derive(Clone)]
enum ListBuffer {
    Words(String),
    Struct {
        data: String,
        index_mask: String,
        cursor: String,
    },
}

/// Loop-private views of unchanged incoming lists; no field owns a reference.
#[derive(Clone)]
struct LengthSnapshot {
    receiver: Value,
    length: Value,
    data: Option<ListBuffer>,
}

/// Finally routing chooses the eventual transfer before it reaches either
/// the break exit or the distinct normal-exhaustion/else entry.
struct LoopTarget {
    edges: LoopEdges,
    cleanup_depth: usize,
}

struct NativeLoop {
    target: LoopTarget,
    raw_subtotal: Option<String>,
}

/// Lexical cleanup obligations are separate from expression-owned SSA values.
/// A handler can retain user locals while releasing temporary scopes exited by
/// an error; finally bodies may replace the completion currently being routed.
enum Cleanup {
    Finally(usize),
    PendingException {
        error: Value,
        previous: Value,
    },
    Slots {
        slots: Vec<usize>,
        error_entry: Option<String>,
    },
    Active {
        previous: Value,
        name: Option<usize>,
    },
    Owner(Value),
}

#[derive(Clone, PartialEq, Eq)]
enum Completion<T = Value> {
    Return(T),
    Jump { label: String, depth: usize },
    Error,
}

#[cfg(test)]
pub(crate) fn emit(
    module: &Module,
    ranges: &RangeFacts<'_>,
    sanitize: bool,
) -> Result<String, String> {
    let program =
        crate::callables::layouts(module, crate::callables::TargetCollector::analyze(module))?;
    let mut unit = crate::CodegenUnit::new("__main__", String::new());
    let options = crate::CompileOptions {
        address_sanitizer: sanitize,
        ..Default::default()
    };
    Output::new([], std::slice::from_mut(&mut unit), 0, false)
        .emit(module, ranges, &options, program);
    Ok(unit.llvm_ir)
}

const BRANCH_WEIGHTS: &str = "\n!0 = !{!\"branch_weights\", i32 1, i32 2000}\n!1 = !{!\"branch_weights\", i32 2000, i32 1}\n";

fn export_names(module: &str, method: &str, argc: usize, result: u8) -> (String, String) {
    // Quoting also admits Python identifiers outside LLVM's ASCII alphabet.
    let name = format!("extension.export.{module}.{method}.{argc}.{result}");
    (format!("\"{name}\""), format!("\"{name}.binding\""))
}

fn emit_program(
    module: &Module,
    ranges: &RangeFacts<'_>,
    options: &crate::CompileOptions,
    output: &mut Output<'_>,
    program: crate::callables::Layouts,
) {
    let sanitize = options.address_sanitizer;
    let plain_native = options.plain_native;
    let mut literal_globals = vec![None; module.globals.len()];
    let mut read_globals = vec![false; module.globals.len()];
    let mut extension_modules = BTreeSet::new();
    let mut extension_calls = BTreeSet::new();
    let mut uses_regex_positions = false;
    let mut uses_regex_purge = false;
    let mut uses_sys_argv = false;
    let mut uses_orig_argv = false;
    let mut uses_linecache = false;
    let mut warning_positions = false;
    let mut uses_cache_paths = false;
    let mut uses_builtins_last = false;
    let mut changes_stdout = false;
    let mut uses_threads = false;
    let mut draws_floats = false;
    for function in module.functions.iter().chain([&module.entry]) {
        ir::walk_expressions(&function.body, &mut |expr| {
            let ExprKind::Builtin(builtin, args) = &expr.kind else {
                return;
            };
            match builtin {
                Builtin::RegexCapture {
                    operation: RegexCapture::Start | RegexCapture::End,
                    ..
                } => uses_regex_positions = true,
                Builtin::RegexPurge => uses_regex_purge = true,
                Builtin::Random(ir::RandomOperation::Float) => draws_floats = true,
                Builtin::ExtensionImport(name) => {
                    extension_modules.insert(name.clone());
                }
                Builtin::ExtensionCall {
                    module,
                    method,
                    kinds,
                    result_kind,
                    ..
                } => {
                    extension_calls.insert((module, method, kinds.len(), *result_kind as u8));
                }
                Builtin::GlobalGet(slot)
                | Builtin::MutableGlobalGet(slot)
                | Builtin::MutableGlobalSet(slot) => read_globals[*slot] = true,
                Builtin::GlobalSet(slot) => {
                    // A fixed string binding has only one initializer.
                    if let [
                        Expr {
                            kind: ExprKind::Str(value),
                            ..
                        },
                    ] = args.as_slice()
                    {
                        literal_globals[*slot] = Some(value.clone());
                    }
                }
                Builtin::SysArgv => uses_sys_argv = true,
                Builtin::SysOrigArgv => uses_orig_argv = true,
                Builtin::Linecache(..) => uses_linecache = true,
                Builtin::WarningEmit { caller, .. } => {
                    uses_linecache = true;
                    warning_positions |= *caller;
                }
                Builtin::WarningFormat { .. } if args[5].ty != Type::Str => uses_linecache = true,
                Builtin::CachePath(_) | Builtin::ModuleCacheFromOrigin => uses_cache_paths = true,
                Builtin::BuiltinsSetLast
                | Builtin::SysDisplayHook
                | Builtin::BuiltinsLen
                | Builtin::BuiltinsSetLen => uses_builtins_last = true,
                Builtin::SysStdoutSet | Builtin::SysStdoutDelete => changes_stdout = true,
                Builtin::Process(
                    ir::ProcessOperation::ThreadStart | ir::ProcessOperation::PoolSubmit { .. },
                    _,
                ) => uses_threads = true,
                _ => {}
            }
        });
    }
    let mut resource_types: HashSet<_> = module
        .functions
        .iter()
        .chain([&module.entry])
        .flat_map(|function| function.locals.iter().copied())
        .collect();
    resource_types.retain(|&ty| {
        if matches!(ty, Type::Callable(_)) {
            // A plain function has no captured receiver to finalize.
            return program.targets.get(ty).iter().any(|target| {
                let f = &module.functions[target.function];
                target.bound
                    && module
                        .types
                        .may_own_file(f.locals[f.params[0]], &module.class_fields, true)
            });
        }
        module.types.may_own_file(ty, &module.class_fields, true)
    });
    let borrows = (!plain_native).then(|| borrows::analyze(module, &program.targets));
    let (effects, inline_dispatch, integer_regions) = if plain_native {
        // Missing summaries keep callee error checks and exclude inlining.
        (
            Default::default(),
            vec![false; module.functions.len()],
            vec![],
        )
    } else {
        let effects = effects::analyze(module, &program.targets);
        let inline = string_enums::inline_dispatch(module, &effects);
        (effects, inline, integer_regions::analyze(module))
    };
    // Repeated checked calls on a recursive path can share the addresses
    // of the runtime's own cells. An extension may be entered from any
    // thread, and separate units cannot share private LLVM globals.
    let active_frames = !plain_native
        && !uses_threads
        && extension_modules.is_empty()
        && !module.recursive_functions.is_empty()
        && output.single_unit()
        && !module
            .source_frames
            .iter()
            .flatten()
            .any(|frame| matches!(frame, ir::SourceFrame::Module(_)));
    if active_frames {
        output.local_helper("active_frames", include_str!("llvm/active_frames.ll"));
    }
    let mut emitter = Emitter {
        active_frames,
        plain_native,
        callee_borrows: borrows.as_deref().unwrap_or_default(),
        module,
        output,
        body: body::FunctionBody::new("entry", ""),
        mapping_words: 0,
        forward_cursors: BTreeMap::new(),
        uses_forward_cursors: false,
        append_windows: BTreeMap::new(),
        reserved_append_window: None,
        uses_append_windows: false,
        uses_byte_output_windows: false,
        byte_output_owners: Vec::new(),
        byte_prepend_slot: None,
        strings: Vec::new(),
        fault_origin: None,
        frame_strings: HashMap::new(),
        string_literals: BTreeMap::new(),
        uses_string_interning: false,
        uses_sequence_layout: false,
        tuple_literals: BTreeMap::new(),
        static_functions: BTreeSet::new(),
        callable_uses: callables::Uses::default(),
        async_frames: BTreeMap::new(),
        async_invoke_frames: BTreeMap::new(),
        linked_functions: program.linked_functions,
        json_schema_roots: Vec::new(),
        module_reads_regex_positions: uses_regex_positions,
        uses_regex_positions: false,
        uses_regex_purge,
        regex_literals: BTreeMap::new(),
        bytes_literals: BTreeMap::new(),
        integer_literals: BTreeMap::new(),
        enum_bases: Vec::with_capacity(module.class_metadata.len()),
        enum_members: Vec::new(),
        enum_class_names: Vec::new(),
        http_members: Vec::new(),
        literal_globals,
        read_globals,
        loops: Vec::new(),
        locals: Vec::new(),
        directory_slot_count: 0,
        borrowed_params: Vec::new(),
        resource_types,
        unobserved_identity: !plain_native && crate::split_fields::no_identity_observers(module),
        projected_calls: HashMap::new(),
        stable_frame: false,
        label_calls: HashSet::new(),
        borrowed_locals: Vec::new(),
        struct_locals: Vec::new(),
        rooted_locals: Vec::new(),
        int_buffers: BTreeMap::new(),
        int_field_buffers: BTreeMap::new(),
        fixed_int_lists: Vec::new(),
        list_call_plans: Default::default(),
        integer_loop_reads: Vec::new(),
        word_indices: Vec::new(),
        word_functions: crate::policy::words::WordFunctions::select(module, plain_native),
        word_frame: false,
        word_frame_id: 0,
        has_word_fields: module.class_metadata.iter().any(|meta| meta.word_fields),
        word_snapshots: Vec::new(),
        private_update_keys: Vec::new(),
        line_slots: Vec::new(),
        line_read: line_views::Read::Bytes,
        affine_literal_lengths: Vec::new(),
        filtered_lists: Vec::new(),
        cached_string_lengths: BTreeSet::new(),
        stable_record_buffers: false,
        length_roots: Vec::new(),
        length_snapshots: Vec::new(),
        guarded_integer_lists: Vec::new(),
        expression_rebound: Vec::new(),
        small_locals: Vec::new(),
        temporaries: Vec::new(),
        cleanups: Vec::new(),
        finalbodies: Vec::new(),
        handler_depth: 0,
        return_exit: String::new(),
        sanitize,
        ranges,
        effects,
        inline_dispatch,
        callable_targets: program.targets,
        integer_regions,
        uses_sys_argv: uses_sys_argv || uses_orig_argv,
        uses_orig_argv,
        uses_linecache,
        warning_positions,
        source_body: false,
        uses_builtins_last,
        uses_cache_paths,
        changes_stdout,
        uses_threads,
        draws_floats,
        has_extensions: !extension_modules.is_empty(),
    };
    emitter.prepare_enum_members();
    // Erased formatters may call back through another missing key. The normal
    // checked function frame bounds that recursion even without a direct IR call edge.
    let repr_methods: HashSet<_> = module
        .class_metadata
        .iter()
        .filter_map(|m| m.repr_method)
        .collect();
    // Keep native function entries aligned to a cache line as the linked runtime changes.
    let attrs = if sanitize {
        " sanitize_address"
    } else {
        " align 64"
    };
    if emitter.unobserved_identity && !emitter.uses_threads && !emitter.has_extensions {
        emitter.projected_calls = projections::candidates(module);
    }
    if !plain_native
        && !emitter.uses_threads
        && !emitter.has_extensions
        && module.source_frames.is_empty()
    {
        emitter.list_call_plans = int_buffers::calls::analyze(module);
    }
    let label_parsers = if emitter.unobserved_identity {
        labels::parsers(
            module,
            &emitter.resource_types,
            &repr_methods,
            &mut emitter.label_calls,
        )
    } else {
        Default::default()
    };
    for (id, function) in module.functions.iter().chain([&module.entry]).enumerate() {
        let entry = id == module.functions.len();
        emitter.output.current = if entry {
            emitter.output.entry
        } else {
            emitter.output.function_owner(id)
        };
        if emitter.output.split() {
            // SSA names and labels are scoped to one LLVM function.
            emitter.body.reset_names();
        }
        let frame = function_source_frame(module, &repr_methods, id);
        let stack_layout = module.recursive_functions.contains(&id).then(|| {
            // The result occupies the first field; the remaining fields carry the checked ABI.
            let fields = std::iter::once(function.returns.llvm())
                .chain(
                    function
                        .params
                        .iter()
                        .map(|&slot| function.locals[slot].llvm()),
                )
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{ {fields} }}")
        });
        emitter.function(
            function,
            frame,
            borrows.as_ref().map(|facts| &facts[id]),
            stack_layout.as_deref(),
            label_parsers.contains(&id).then_some(id),
            id,
        );
        emitter
            .output
            .include_integers(std::mem::take(&mut emitter.body.integers));
        if !entry {
            let returning_arm = if stack_layout.is_some()
                && matches!(frame, Some(ir::SourceFrame::Depth))
                && !plain_native
                && !emitter.uses_threads
                && !emitter.has_extensions
            {
                recursive_entry::returning_arm(module, function, id, active_frames)
            } else {
                None
            };
            if returning_arm.is_some() {
                emitter
                    .output
                    .local_helper("shared_record", include_str!("llvm/shared_record.ll"));
            }
            if emitter.word_frame {
                emitter
                    .output
                    .finish_words(id, function, attrs, &emitter.body.code);
            } else {
                emitter.output.finish_function(
                    id,
                    function,
                    attrs,
                    &emitter.body.code,
                    stack_layout
                        .as_deref()
                        .map(|layout| (layout, returning_arm.as_deref().unwrap_or_default())),
                    emitter
                        .list_call_plans
                        .get(&id)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                );
            }
            emitter.body.code.clear();
        }
    }
    emitter
        .output
        .common()
        .push_str("; Generated by Imre. Runtime arguments borrow; results transfer ownership.\n");
    write_declarations(emitter.output.common());
    if emitter.uses_sequence_layout {
        emitter
            .output
            .global(
                emitter.output.entry,
                "sequence_layout",
                "global",
                "{ i64, i64 }",
            )
            .push_str("zeroinitializer\n");
    }
    for name in extension_modules {
        writeln!(emitter.output.common(), "declare ptr @PyInit_{name}()").unwrap();
    }
    // All units share a descriptor and a TLS binding per exact signature.
    // Matches extensions::Export in the runtime.
    for (slot, (module, method, argc, result_kind)) in extension_calls.into_iter().enumerate() {
        let output = &mut emitter.output;
        let name = format!("extension.name.{slot}");
        output.byte_constant(
            output.entry,
            &name,
            &method.bytes().chain([0]).collect::<Vec<_>>(),
        );
        let (export, cell) = export_names(module, method, argc, result_kind);
        output
            .global(output.entry, &cell, "thread_local global", "ptr")
            .push_str("null\n");
        writeln!(
            output.global(output.entry, &export, "constant", "{ ptr, ptr, i32, i32 }"),
            "{{ ptr @PyInit_{module}, ptr @{name}, i32 {argc}, i32 {result_kind} }}",
        )
        .unwrap();
    }

    for declaration in module.types.exception_declarations().iter() {
        let id = declaration.id;
        let name = declaration.name.as_bytes();
        let names = name
            .iter()
            .map(|byte| format!("i8 {byte}"))
            .collect::<Vec<_>>()
            .join(", ");
        let ancestry = declaration
            .ancestors
            .iter()
            .map(|kind| format!("i32 {kind}"))
            .collect::<Vec<_>>()
            .join(", ");
        let output = emitter.output.entry_buffer();
        writeln!(
            output,
            "@exception_name_{id} = private constant [{} x i8] [{names}]",
            name.len()
        )
        .unwrap();
        writeln!(
            output,
            "@exception_ancestors_{id} = private constant [{} x i32] [{ancestry}]",
            declaration.ancestors.len()
        )
        .unwrap();
        let name_storage = emitter.output.global(
            emitter.output.entry,
            &format!("exception_type_{id}"),
            "constant",
            "{ ptr, i64, ptr, i64, i32 }",
        );
        writeln!(
            name_storage,
            "{{ ptr @exception_name_{id}, i64 {}, ptr @exception_ancestors_{id}, i64 {}, i32 {} }}",
            name.len(),
            declaration.ancestors.len(),
            declaration.base
        )
        .unwrap();
    }
    json::schemas(module, &emitter.json_schema_roots, emitter.output);
    record_layouts(
        module,
        emitter.output,
        &emitter.resource_types,
        &repr_methods,
    );
    callables::adapters(&mut emitter);
    asyncio::adapters(&mut emitter);
    if emitter.uses_byte_output_windows {
        emitter
            .output
            .common()
            .push_str(include_str!("llvm/byte_output_window.ll"));
    }
    if emitter.uses_append_windows {
        emitter
            .output
            .common()
            .push_str(include_str!("llvm/list_append_window.ll"));
    }
    if emitter.uses_forward_cursors {
        emitter
            .output
            .common()
            .push_str(include_str!("llvm/next_utf8_scalar.ll"));
    }
    emitter.output.common().push_str(&integer_helpers());
    emitter
        .output
        .common()
        .push_str(&nullable_pointer_helpers());
    for (slot, ty) in module.globals.iter().enumerate() {
        writeln!(
            emitter.output.global(
                emitter.output.entry,
                &format!("module_value_{slot}"),
                "global",
                ty.llvm()
            ),
            "{}",
            ty.initial()
        )
        .unwrap();
    }
    for (id, bytes) in emitter.strings.iter().enumerate() {
        let name = emitter.output.string_name(id, "str");
        let owner = emitter.output.string_owner(id);
        emitter.output.byte_constant(owner, &name, bytes);
    }
    emitter.enum_table();
    emitter.literal_pool();
    emitter.output.common().push('\n');
    let entry = emitter.output.entry_buffer();
    body::begin_main(entry, emitter.uses_sys_argv, attrs);
    entry.push_str(&emitter.body.code);
    body::end_main(entry);
    // Layout hints never replace the representation, overflow, or error guards.
    emitter.output.common().push_str(BRANCH_WEIGHTS);
}

#[derive(Default)]
struct CallSite<'a> {
    origin: Option<&'a ir::FixedOrigin>,
    inline: bool,
}

/// Source to attach only when an already-evaluated checked operation fails.
enum CheckedFaultOrigin {
    Single(ir::FixedOrigin),
    SplitField(ir::SplitFieldOrigins),
    CopySource {
        site: ir::FixedOrigin,
        list: String,
        index: String,
    },
}

struct Emitter<'a, 'units> {
    module: &'a Module,
    plain_native: bool,
    callee_borrows: &'a [FunctionBorrows],
    output: &'a mut Output<'units>,
    body: body::FunctionBody,
    mapping_words: usize,
    forward_cursors: BTreeMap<usize, ForwardCursor>,
    uses_forward_cursors: bool,
    append_windows: BTreeMap<usize, String>,
    reserved_append_window: Option<(usize, String)>,
    uses_append_windows: bool,
    uses_byte_output_windows: bool,
    byte_output_owners: Vec<Option<usize>>,
    byte_prepend_slot: Option<usize>,
    strings: Vec<Vec<u8>>,
    fault_origin: Option<CheckedFaultOrigin>,
    frame_strings: HashMap<usize, HashMap<String, String>>,
    string_literals: BTreeMap<Vec<u8>, usize>,
    uses_string_interning: bool,
    uses_sequence_layout: bool,
    tuple_literals: BTreeMap<usize, Vec<String>>,
    static_functions: BTreeSet<String>,
    callable_uses: callables::Uses,
    async_frames: BTreeMap<usize, String>,
    async_invoke_frames: BTreeMap<usize, (String, Type)>,
    linked_functions: HashSet<usize>,
    json_schema_roots: Vec<Type>,
    module_reads_regex_positions: bool,
    uses_regex_positions: bool,
    uses_regex_purge: bool,
    regex_literals: BTreeMap<Vec<u8>, usize>,
    bytes_literals: BTreeMap<Vec<u8>, usize>,
    integer_literals: BTreeMap<Vec<u8>, usize>,
    enum_bases: Vec<usize>,
    enum_members: Vec<[usize; 3]>,
    enum_class_names: Vec<usize>,
    http_members: Vec<Option<(u64, usize, usize)>>,
    literal_globals: Vec<Option<String>>,
    read_globals: Vec<bool>,
    loops: Vec<NativeLoop>,
    locals: Vec<Type>,
    directory_slot_count: usize,
    borrowed_params: Vec<bool>,
    resource_types: HashSet<Type>,
    unobserved_identity: bool,
    projected_calls: HashMap<usize, usize>,
    stable_frame: bool,
    label_calls: HashSet<*const CallArgs>,
    borrowed_locals: Vec<bool>,
    struct_locals: Vec<bool>,
    rooted_locals: Vec<bool>,
    int_buffers: BTreeMap<usize, (String, String)>,
    int_field_buffers: BTreeMap<(usize, usize), (String, String)>,
    fixed_int_lists: Vec<bool>,
    list_call_plans: int_buffers::calls::Plans,
    integer_loop_reads: Vec<usize>,
    word_indices: Vec<(usize, String)>,
    word_functions: crate::policy::words::WordFunctions,
    word_frame: bool,
    word_frame_id: usize,
    has_word_fields: bool,
    word_snapshots: Vec<bool>,
    private_update_keys: Vec<bool>,
    line_slots: Vec<bool>,
    line_read: line_views::Read,
    affine_literal_lengths: Vec<(usize, i32)>,
    filtered_lists: Vec<bool>,
    cached_string_lengths: BTreeSet<usize>,
    stable_record_buffers: bool,
    length_roots: Vec<Option<usize>>,
    length_snapshots: Vec<Option<LengthSnapshot>>,
    guarded_integer_lists: Vec<(usize, String, String)>,
    expression_rebound: Vec<bool>,
    small_locals: Vec<bool>,
    temporaries: Vec<Value>,
    cleanups: Vec<Cleanup>,
    finalbodies: Vec<finally::Finalbody>,
    /// Owners below the active exception target survive a caught failure.
    handler_depth: usize,
    return_exit: String,
    sanitize: bool,
    ranges: &'a RangeFacts<'a>,
    effects: ExceptionEffects,
    inline_dispatch: Vec<bool>,
    callable_targets: crate::callables::Targets,
    integer_regions: Vec<Option<integer_regions::Summary>>,
    uses_sys_argv: bool,
    uses_orig_argv: bool,
    uses_linecache: bool,
    warning_positions: bool,
    source_body: bool,
    uses_builtins_last: bool,
    uses_cache_paths: bool,
    changes_stdout: bool,
    /// Non-daemon threads are joined before module globals are released.
    uses_threads: bool,
    active_frames: bool,
    draws_floats: bool,
    has_extensions: bool,
}

/// A function can use byte cursors when every match or cursor stays in locals
/// and its only observable uses read capture text or participation.
fn regex_positions_may_escape(module: &crate::ir::Module, function: &Function) -> bool {
    let cursor = |ty| module.types.cursor_element(ty) == Some(Type::RegexMatch);
    if !function.locals.iter().copied().any(cursor) {
        return true;
    }
    let tracked = |ty| ty == Type::RegexMatch || cursor(ty);
    let mut values = 0;
    let mut consumed = 0;
    crate::ir::walk_expressions(&function.body, &mut |value| {
        values += usize::from(tracked(value.ty));
        if let ExprKind::Builtin(
            Builtin::RegexGroupDict
            | Builtin::RegexCapture {
                operation: RegexCapture::Group | RegexCapture::Absent,
                ..
            },
            args,
        ) = &value.kind
        {
            consumed += usize::from(args[0].ty == Type::RegexMatch);
        }
    });
    crate::ir::walk_statements(&function.body, &mut |stmt| {
        if let Statement::Assign(slot, value) = stmt
            && tracked(value.ty)
            && function.locals[*slot] == value.ty
        {
            consumed += 1;
        }
    });
    values != consumed
}

impl Emitter<'_, '_> {
    fn line(&mut self, line: impl AsRef<str>) {
        self.body.line(line);
    }

    fn instruction(&mut self, instruction: impl AsRef<str>) -> String {
        self.body.instruction(instruction)
    }

    /// Gives each emitted operation independent scratch with function lifetime,
    /// including operations inside loops and duplicated finally cleanup paths.
    fn entry_alloca(&mut self, ty: impl AsRef<str>) -> String {
        let result = self.body.name("%scratch");
        self.body.entry_slot(&result, ty.as_ref(), None);
        result
    }

    /// Checks the pending error before exposing a fallible call's result to
    /// word conversion, ownership registration or subsequent source effects.
    fn checked_instruction(&mut self, instruction: impl AsRef<str>) -> String {
        let result = self.instruction(instruction);
        self.check_error();
        result
    }

    fn checked_line(&mut self, line: impl AsRef<str>) {
        self.line(line);
        self.check_error();
    }

    /// Checked integer reads return raw zero only after installing an error; every
    /// canonical Int, including numeric zero, has a nonzero word. Pending must
    /// be clear on entry, as guaranteed by immediate checks and by taking an
    /// error before entering handlers/finally. Do not decode or own the sentinel.
    fn checked_int_word(&mut self, instruction: impl AsRef<str>) -> String {
        let word = self.instruction(instruction);
        self.check_int_word(&word);
        word
    }

    fn check_int_word(&mut self, word: &str) {
        let failed = self.instruction(format!("icmp eq i64 {word}, 0"));
        self.check_failed(&failed);
    }

    /// Checked writes return one on success and zero with a pending error
    /// on failure. The same clear-pending entry contract as reads applies, and
    /// existing expression owners remain live until this status is checked.
    fn checked_status(&mut self, instruction: impl AsRef<str>) {
        let status = self.instruction(instruction);
        let failed = self.instruction(format!("icmp eq i32 {status}, 0"));
        self.check_failed(&failed);
    }

    fn label(&mut self) -> String {
        self.body.label()
    }

    fn start(&mut self, label: &str) {
        self.body.start(label);
    }

    fn jump(&mut self, label: &str) {
        self.body.jump(label);
    }

    fn branch(&mut self, condition: &str, yes: &str, no: &str) {
        self.body.branch(condition, yes, no);
    }

    fn call(&mut self, name: &str, returns: Type, args: &[&Value]) -> Value {
        self.call_at(name, returns, args, None)
    }

    fn call_at(
        &mut self,
        name: &str,
        returns: Type,
        args: &[&Value],
        origin: Option<&ir::FixedOrigin>,
    ) -> Value {
        self.call_with_effect(
            &format!("@{name}"),
            None,
            returns,
            args,
            runtime_call_may_raise(name),
            CallSite {
                origin,
                ..CallSite::default()
            },
        )
    }

    /// Set the caller's position after evaluating operands. A helper with
    /// no Python frame can forward its caller's site. An implicit source
    /// call must not reuse the position of a previous unrelated call.
    fn warning_position(&mut self, origin: Option<&ir::FixedOrigin>) {
        if !self.warning_positions {
            return;
        }
        if let Some(origin) = origin {
            let file = self.pooled_literal(origin.frame.filename.as_bytes(), Type::Str);
            self.line(format!(
                "call void @imre_warning_position(ptr {}, i32 {})",
                file.operand, origin.line
            ));
        } else if self.source_body {
            self.line("call void @imre_warning_position(ptr null, i32 0)");
        }
    }

    /// Uses only the final IR's conservative callee summary. Argument evaluation
    /// has already performed its own checks and rooted every completed value.
    fn user_call(
        &mut self,
        function: usize,
        returns: Type,
        args: &[&Value],
        enum_match: bool,
        origin: Option<&ir::FixedOrigin>,
    ) -> Value {
        self.warning_position(origin);
        let name = self.output.function_ref(self.module, function);
        self.call_with_effect(
            &format!("@{name}"),
            None,
            returns,
            args,
            self.effects.may_raise(function),
            CallSite {
                origin,
                inline: enum_match && self.inline_dispatch[function],
            },
        )
    }

    /// Captures in source order, preserving earlier owners across later argument
    /// effects and errors. Parameter reordering happens only after this step.
    fn call_operands(&mut self, args: &CallArgs) -> Vec<Operand> {
        args.values.iter().map(|arg| self.operand(arg)).collect()
    }

    /// Once every argument is evaluated, the callee takes an owner of each
    /// resource-bearing parameter. A failed earlier argument still unwinds
    /// every completed temporary in the caller.
    fn transfer_call_operands(&mut self, args: &mut [Operand]) {
        for arg in args {
            if self.resource_types.contains(&arg.value.ty) {
                match arg.ownership {
                    Ownership::Owned => self.forget(&arg.value),
                    Ownership::Borrowed => self.retain(&arg.value),
                }
                arg.ownership = Ownership::Borrowed;
            }
        }
    }

    fn call_with_effect(
        &mut self,
        target: &str,
        context: Option<&str>,
        returns: Type,
        args: &[&Value],
        may_raise: bool,
        site: CallSite<'_>,
    ) -> Value {
        let args = context
            .into_iter()
            .map(|context| format!("ptr {context}"))
            .chain(
                args.iter()
                    .map(|value| format!("{} {}", value.ty.llvm(), value.operand)),
            )
            .collect::<Vec<_>>()
            .join(", ");
        let attribute = if site.inline { " alwaysinline" } else { "" };
        let instruction = format!("call {} {target}({args}){attribute}", returns.llvm());
        let operand = self.instruction(instruction);
        if may_raise {
            self.check_error_at(site.origin);
        }
        let value = Value {
            ty: returns,
            operand,
            small_integer: false,
        };
        self.owned(value)
    }

    fn void_call(&mut self, name: &str, args: &[&Value]) {
        let args = args
            .iter()
            .map(|value| format!("{} {}", value.ty.llvm(), value.operand))
            .collect::<Vec<_>>()
            .join(", ");
        let instruction = format!("call void @{name}({args})");
        if runtime_call_may_raise(name) {
            self.checked_line(instruction);
        } else {
            self.line(instruction);
        }
    }

    fn retain(&mut self, value: &Value) {
        self.reference(value, "retain");
    }

    fn release(&mut self, value: &Value) {
        self.forget(value);
        self.reference(value, "release");
    }

    /// Canonical exact integers are nonzero, including cleared locals whose
    /// default is tagged zero. Optional payloads retain their nullable helper;
    /// replacement cleanup handles uninitialized record words separately.
    fn reference(&mut self, value: &Value, operation: &str) {
        if value.small_integer {
            return;
        }
        let ty = self.module.types.payload(value.ty).unwrap_or(value.ty);
        let family = match ty.word_kind() {
            WordKind::Float => {
                if value.ty != ty {
                    self.void_call(&format!("imre_float_box_{operation}"), &[value]);
                }
                return;
            }
            WordKind::Int => "int",
            WordKind::Union => "union",
            WordKind::Str | WordKind::BuiltinClass => "str",
            WordKind::Bytes => "bytes",
            WordKind::IntList => "list",
            WordKind::Record
            | WordKind::ForwardRef
            | WordKind::Function
            | WordKind::AnnotationValue => "record",
            WordKind::Object => "object",
            WordKind::None | WordKind::Bool | WordKind::Enum => return,
            WordKind::Nullable => unreachable!("optional types are flattened"),
        };
        let name = if !self.plain_native
            && !self.uses_threads
            && !self.has_extensions
            && let Type::Class(id) = ty
            && self
                .module
                .class_metadata
                .get(id)
                .is_some_and(|class| !class.traced_slots.is_empty())
        {
            // Graph walks often copy a node while its neighbours still own
            // it. Keep those balanced updates visible to LLVM. A drop that
            // might run cleanup always goes through the runtime.
            self.output
                .local_helper("shared_record", include_str!("llvm/shared_record.ll"));
            format!("record_{operation}_shared")
        } else if family == "union" && self.inline_integer_member(ty) {
            format!("union_scalar_{operation}")
        } else if matches!(value.ty, Type::Int | Type::IntLiteral(_)) {
            format!("{operation}_int_nonzero")
        } else if matches!(ty, Type::Int | Type::IntLiteral(_)) {
            format!("{operation}_int")
        } else if matches!(family, "str" | "object" | "record" | "list")
            && (operation == "release" || value.ty != ty)
        {
            format!("{family}_{operation}_if_present")
        } else {
            format!("imre_{family}_{operation}")
        };
        let payload = if ty == value.ty {
            value.clone()
        } else {
            self.decode_word(value.operand.clone(), ty)
        };
        self.void_call(&name, &[&payload]);
    }

    fn may_own_reference(&self, ty: Type, small_integer: bool) -> bool {
        !small_integer
            && ty != Type::Float
            && !matches!(
                self.module.types.payload(ty).unwrap_or(ty),
                Type::Bool
                    | Type::BoolLiteral(_)
                    | Type::None
                    | Type::IntEnum(_)
                    | Type::StrEnum(_)
                    | Type::Enum(_)
            )
    }

    /// Registers one owner only after a call's error check. Fallible universal
    /// word getters may return zero on failure, which is not a valid owned Int.
    fn owned(&mut self, value: Value) -> Value {
        if self.may_own_reference(value.ty, value.small_integer)
            && !self
                .temporaries
                .iter()
                .any(|temporary| temporary.operand == value.operand)
        {
            self.temporaries.push(value.clone());
        }
        value
    }

    fn forget(&mut self, value: &Value) {
        self.temporaries
            .retain(|temporary| temporary.operand != value.operand);
    }

    /// Other fallible calls, including nullable/scalar generic getters, retain
    /// the pending-flag ABI because zero can also be a valid successful result.
    fn check_error(&mut self) {
        self.check_error_at(None);
    }

    fn check_error_at(&mut self, origin: Option<&ir::FixedOrigin>) {
        let pending = self.instruction(if self.active_frames {
            "call i32 @active_error_pending()"
        } else {
            "call i32 @imre_error_pending()"
        });
        let pending = self.instruction(format!("icmp ne i32 {pending}, 0"));
        self.check_failed_at(&pending, origin);
    }

    /// SIGINT can arrive during optimized native loops. The ordinary path
    /// reads one atomic byte; only the slow path enters the exception runtime.
    fn check_interrupt(&mut self) {
        let tripped =
            self.instruction("load atomic i8, ptr @imre_signal_tripped monotonic, align 1");
        let pending = self.instruction(format!("icmp ne i8 {tripped}, 0"));
        let (slow, next) = (self.label(), self.label());
        self.body.conditional(&pending, &slow, &next, Some(false));
        self.start(&slow);
        let raised = self.instruction("call i1 @imre_typed_interrupt()");
        self.check_failed(&raised);
        self.jump(&next);
        self.start(&next);
    }

    /// Both error-detection ABIs share exactly the same ownership routing. The
    /// error edge consumes only owners produced before the failed call; success
    /// restores those SSA owners before inspecting a result or out-parameter.
    /// Branch weights guide layout/inlining without assuming errors impossible.
    fn check_failed(&mut self, failed: &str) {
        self.check_failed_at(failed, None);
    }

    fn at_builtin_origin<R>(&mut self, builtin: &Builtin, emit: impl FnOnce(&mut Self) -> R) -> R {
        let origin = match builtin {
            Builtin::JoinFixedRow(sites)
            | Builtin::JoinInts(sites)
            | Builtin::JoinIntRange(sites) => Some(CheckedFaultOrigin::Single(sites.join.clone())),
            Builtin::Process(_, site) => site.clone().map(CheckedFaultOrigin::Single),
            Builtin::Int(origin)
            | Builtin::Float(origin)
            | Builtin::Str(origin)
            | Builtin::ListGet(origin)
            | Builtin::ListGetI32(origin)
            | Builtin::ListGetStable(origin)
            | Builtin::ListGetBounded { origin, .. }
            | Builtin::GetInAppendWindow(_, origin)
            | Builtin::FormatField(ir::FieldFormat { origin, .. })
            | Builtin::SplitRowPart(origin)
            | Builtin::SplitTextField(_, origin)
            | Builtin::SplitIntList { origin, .. }
            | Builtin::GetBoundedInAppendWindow { origin, .. } => {
                origin.as_deref().cloned().map(CheckedFaultOrigin::Single)
            }
            Builtin::SplitIntField(_, origins) | Builtin::SplitIntCached(_, origins) => {
                Some(CheckedFaultOrigin::SplitField((**origins).clone()))
            }
            _ => None,
        };
        self.at_fault_origin(origin, emit)
    }

    fn at_fault_origin<R>(
        &mut self,
        origin: Option<CheckedFaultOrigin>,
        emit: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let parent = std::mem::replace(&mut self.fault_origin, origin);
        let value = emit(self);
        self.fault_origin = parent;
        value
    }

    fn at_join_item<R>(&mut self, sites: &ir::JoinOrigins, emit: impl FnOnce(&mut Self) -> R) -> R {
        self.at_fault_origin(Some(CheckedFaultOrigin::Single(sites.item().clone())), emit)
    }

    fn attach_pending_frame(&mut self, origin: &ir::FixedOrigin) {
        let mut site = Some(origin);
        while let Some(origin) = site {
            let frame = self.exception_frame("null", origin);
            self.line(frame);
            site = origin.frame.caller.as_ref();
        }
    }

    /// The fused helper raises IndexError during the lookup. Its other failures
    /// arise in the subsequent conversion. Inspect pending only on the cold edge.
    fn attach_split_field_frame(&mut self, origins: &ir::SplitFieldOrigins) {
        if origins.index.is_none() && origins.conversion.is_none() {
            return;
        }
        let kind = imre_ast::exceptions::Kind::IndexError as u32;
        let missing = self.instruction(format!("call i32 @imre_error_matches(i32 {kind})"));
        let missing = self.instruction(format!("icmp ne i32 {missing}, 0"));
        let (lookup, conversion, done) = (self.label(), self.label(), self.label());
        self.branch(&missing, &lookup, &conversion);
        self.start(&lookup);
        if let Some(origin) = &origins.index {
            self.attach_pending_frame(origin);
        }
        self.jump(&done);
        self.start(&conversion);
        if let Some(origin) = &origins.conversion {
            self.attach_pending_frame(origin);
        }
        self.jump(&done);
        self.start(&done);
    }

    fn check_failed_at(&mut self, failed: &str, origin: Option<&ir::FixedOrigin>) {
        let (error, success) = (self.label(), self.label());
        self.body.conditional(failed, &error, &success, Some(false));
        self.start(&error);
        self.propagate_pending(origin);
        self.start(&success);
    }

    fn propagate_pending(&mut self, origin: Option<&ir::FixedOrigin>) {
        let temporaries = self.temporaries.clone();
        // Cleanup may emit another checked operation. Its failures have their
        // own source and cannot inherit the operation that entered cleanup.
        let active = self.fault_origin.take();
        if let Some(origin) = origin {
            self.attach_pending_frame(origin);
        } else if let Some(site) = &active {
            match site {
                CheckedFaultOrigin::Single(origin) => self.attach_pending_frame(origin),
                CheckedFaultOrigin::SplitField(origins) => self.attach_split_field_frame(origins),
                CheckedFaultOrigin::CopySource { site, list, index } => {
                    // A failed copy leaves the list unchanged. Only on this
                    // edge, distinguish a bad RHS from a failed store. The
                    // source and length are both nonnegative tagged integers.
                    let len = self.instruction(format!("call i64 @imre_list_len(ptr {list})"));
                    let bad = self.instruction(format!("icmp uge i64 {index}, {len}"));
                    let (read, done) = (self.label(), self.label());
                    self.branch(&bad, &read, &done);
                    self.start(&read);
                    self.attach_pending_frame(site);
                    self.jump(&done);
                    self.start(&done);
                }
            }
        }
        for value in temporaries.iter().rev() {
            self.release(value);
        }
        self.route(Completion::Error);
        self.temporaries = temporaries;
        self.fault_origin = active;
    }

    /// Borrows pooled literals and direct locals whose slots cannot be replaced.
    /// Earlier operands of a call or operator must survive a later `:=` write.
    /// Stable caller roots also protect projections in edge-preserving functions.
    fn operand(&mut self, expression: &Expr) -> Operand {
        self.operand_preserving(expression, |_| false)
    }

    /// A consumer can also borrow a locally rebound slot if it proves no
    /// writer runs between loading the slot and consuming this operand.
    fn operand_preserving(
        &mut self,
        expression: &Expr,
        preserves: impl FnOnce(usize) -> bool,
    ) -> Operand {
        if self.plain_native {
            return Operand {
                value: self.expr(expression),
                ownership: Ownership::Owned,
            };
        }
        if let ExprKind::Builtin(Builtin::GlobalGet(slot), _) = &expression.kind {
            // A fixed global remains rooted across calls in later operands.
            Operand {
                value: self.global_read(*slot, expression),
                ownership: Ownership::Borrowed,
            }
        } else if let ExprKind::Local(slot) = &expression.kind
            && (!self.expression_rebound[*slot] || preserves(*slot))
        {
            let mut value = self.borrow_slot(*slot);
            value.small_integer |= self.ranges.integer(expression).is_some();
            Operand {
                value,
                ownership: Ownership::Borrowed,
            }
        } else if let Some(value) = self.borrow_literal_operand(expression) {
            Operand {
                value,
                ownership: Ownership::Borrowed,
            }
        } else if self.can_borrow_projection(expression) {
            Operand {
                value: self.borrow_projection(expression),
                ownership: Ownership::Borrowed,
            }
        } else {
            Operand {
                value: self.expr(expression),
                ownership: Ownership::Owned,
            }
        }
    }

    // The range belongs to the read, independently of whether this
    // operand is retained or just borrowed. A store's previous value
    // has no read expression and must still use the generic release.
    fn global_read(&mut self, slot: usize, expression: &Expr) -> Value {
        let mut value = self.borrow_global(slot, expression.ty);
        value.small_integer = self.ranges.integer(expression).is_some();
        value
    }

    fn borrow_global(&mut self, slot: usize, ty: Type) -> Value {
        let name = self.output.global_ref(format!("module_value_{slot}"));
        Value {
            ty,
            operand: self.instruction(format!("load {}, ptr @{name}", ty.llvm())),
            small_integer: false,
        }
    }

    /// The RHS may itself rebind this slot. Release its current value after publishing the new one.
    fn publish_global(&mut self, slot: usize, value: &Value, replaces: bool) {
        let name = self.output.global_ref(format!("module_value_{slot}"));
        let previous = replaces.then(|| self.borrow_global(slot, value.ty));
        self.line(format!(
            "store {} {}, ptr @{name}",
            value.ty.llvm(),
            value.operand
        ));
        if let Some(previous) = previous {
            self.release(&previous);
        }
    }

    /// A field, length, or truth read cannot run user code or replace a local.
    /// Keep each field along the path borrowed until this immediate read ends.
    fn immediate_receiver(&mut self, expression: &Expr) -> Operand {
        if let Some(value) = self.immediate_projection(expression) {
            Operand {
                value,
                ownership: Ownership::Borrowed,
            }
        } else {
            self.operand(expression)
        }
    }

    /// A successful None guard exposes the existing integer owner in an
    /// optional local. Reading it cannot call Python or rebind the list.
    fn immediate_integer(expression: &Expr) -> bool {
        expression.ty == Type::Int
            && (matches!(expression.kind, ExprKind::Local(_) | ExprKind::Int(_))
                || matches!(&expression.kind, ExprKind::Unwrap(value)
                    if matches!(value.kind, ExprKind::Local(_))))
    }

    fn immediate_projection(&mut self, expression: &Expr) -> Option<Value> {
        if self.plain_native {
            return None;
        }
        let mut value = match &expression.kind {
            ExprKind::Local(slot) => self.borrow_slot(*slot),
            ExprKind::Call(..) => self.selected_list_field(expression)?,
            // A successful presence check cannot detach the local root.
            // Emit it before touching the payload, including its raise arm.
            // A raw field is also read-only, but it cannot be borrowed
            // as a tagged handle. A conversion can create a new owner.
            ExprKind::Scope { value, .. }
                if !matches!(value.kind, ExprKind::Builtin(Builtin::WordField(_), _))
                    && read_only_guarded_field(expression) =>
            {
                self.emit_checked_projection(expression)
            }
            // An inert index cannot replace a field in the receiver. The
            // selected nonnullable handle already has an owner in the list,
            // except when reading a packed value struct creates a new record.
            ExprKind::Builtin(op @ Builtin::ListGet(_), args)
                if matches!(args[0].ty, Type::List(_))
                    && Self::immediate_integer(&args[1])
                    && matches!(
                        expression.ty,
                        Type::Str | Type::ListInt | Type::List(_) | Type::Class(_)
                    )
                    && !self.module.types.is_value_struct(expression.ty) =>
            {
                let list = self.immediate_projection(&args[0])?;
                let index = self.immediate_receiver(&args[1]);
                let borrow = self.sequence_helper("imre_seq_borrow_checked");
                let word = self.instruction(format!(
                    "call i64 @{borrow}(ptr {}, i64 {})",
                    list.operand, index.value.operand
                ));
                let failed = self.instruction(format!("icmp eq i64 {word}, 0"));
                self.at_builtin_origin(op, |e| e.check_failed(&failed));
                self.release_operand(&index);
                self.decode_word(word, expression.ty)
            }
            ExprKind::Unwrap(inner)
                if let ExprKind::Local(slot) = inner.kind
                    && !matches!(expression.ty, Type::Bool | Type::Float) =>
            {
                let word = self.borrow_slot(slot).operand;
                self.decode_word(word, expression.ty)
            }
            ExprKind::Field(receiver, field) => {
                let receiver = self.immediate_projection(receiver)?;
                let pointer = self.field_pointer(&receiver, *field);
                self.field_value(&pointer, expression.ty)
            }
            _ => return None,
        };
        // The proof belongs to this read, independent of how we keep its
        // receiver alive. Never transfer the fact to an old owner at a store.
        if value.ty == Type::Int {
            value.small_integer |= self.ranges.integer(expression).is_some();
        }
        Some(value)
    }

    /// Select a field address before loading its list. The receiver is a local
    /// root and the checked unboxed predicate cannot run user code.
    fn selected_list_field(&mut self, expression: &Expr) -> Option<Value> {
        let getter = borrows::getters::selected(expression, &self.module.functions)?;
        let test = self.expr(&getter.test);
        let record = self.borrow_slot(getter.root);
        let yes = self.field_pointer(&record, getter.yes);
        let no = self.field_pointer(&record, getter.no);
        let field = self.instruction(format!("select i1 {}, ptr {yes}, ptr {no}", test.operand));
        Some(self.field_value(&field, expression.ty))
    }

    fn release_operand(&mut self, operand: &Operand) {
        if matches!(operand.ownership, Ownership::Owned) {
            self.release(&operand.value);
        }
    }

    /// Converts an identity operation's borrowed input into its owned result.
    fn own_operand(&mut self, operand: Operand) -> Value {
        if matches!(operand.ownership, Ownership::Borrowed) {
            self.retain(&operand.value);
        }
        self.owned(operand.value)
    }

    /// Acquires an owned value for assignment or return, which may outlive or
    /// replace the source slot.
    fn load(&mut self, slot: usize, small_integer: bool) -> Value {
        let mut value = self.borrow_slot(slot);
        value.small_integer |= small_integer;
        self.retain(&value);
        self.owned(value)
    }

    fn borrow_slot(&mut self, slot: usize) -> Value {
        if self.byte_prepend_slot == Some(slot) {
            // Only the prepend ABI may access this slot in reverse order.
            self.line(format!(
                "call void @imre_bytes_prepend_finish(ptr %local{slot}, ptr %prepend_reversed)"
            ));
        }
        self.stored_slot(slot)
    }

    /// Releasing a slot does not observe the order of its bytes.
    fn stored_slot(&mut self, slot: usize) -> Value {
        let ty = self.locals[slot];
        Value {
            ty,
            operand: self.instruction(format!("load {}, ptr %local{slot}", ty.llvm())),
            small_integer: self.small_locals[slot],
        }
    }

    fn can_borrow_projection(&self, expression: &Expr) -> bool {
        borrows::projection_root(expression, &self.module.types, &self.module.functions)
            .is_some_and(|slot| self.rooted_locals[slot])
    }

    /// Reads an object word protected by a stable caller root, never registering
    /// a temporary owner or exposing a pointer into movable sequence storage.
    fn borrow_projection(&mut self, expression: &Expr) -> Value {
        debug_assert!(self.can_borrow_projection(expression));
        self.emit_checked_projection(expression)
    }

    /// The caller has either checked a fully rooted projection or a
    /// particular local assignment from the record-list analysis.
    fn emit_checked_projection(&mut self, expression: &Expr) -> Value {
        let mut value = match &expression.kind {
            ExprKind::Local(slot) => self.borrow_slot(*slot),
            ExprKind::Call(..) => self
                .selected_list_field(expression)
                .expect("proven list getter"),
            ExprKind::Field(receiver, field) => {
                let receiver = self.emit_checked_projection(receiver);
                let pointer = self.field_pointer(&receiver, *field);
                self.field_value(&pointer, expression.ty)
            }
            ExprKind::Builtin(Builtin::ListGet(_), _) => self
                .immediate_projection(expression)
                .expect("checked record list and integer index"),
            ExprKind::Builtin(Builtin::SequenceGetInBounds, args) => {
                let ExprKind::Local(receiver_slot) = args[0].kind else {
                    unreachable!("proven sequence receivers are private locals")
                };
                let receiver = self.emit_checked_projection(&args[0]);
                let index = match args[1].kind {
                    ExprKind::Local(slot) => self.borrow_slot(slot),
                    ExprKind::Int(_) => self.expr(&args[1]),
                    _ => unreachable!("proven sequence indices are private cursors or constants"),
                };
                self.borrow_sequence_element(receiver_slot, &receiver, &index, expression.ty)
            }
            ExprKind::Present(inner) => {
                let value = self.emit_checked_projection(inner);
                let word = self.word(&value);
                Value {
                    ty: expression.ty,
                    operand: if value.ty.is_bool() {
                        self.instruction(format!("add i64 {word}, 1"))
                    } else {
                        word
                    },
                    small_integer: false,
                }
            }
            ExprKind::Unwrap(inner) => {
                let value = self.emit_checked_projection(inner);
                let word = if expression.ty.is_bool() {
                    self.instruction(format!("sub i64 {}, 1", value.operand))
                } else {
                    value.operand
                };
                self.decode_word(word, expression.ty)
            }
            ExprKind::Scope { body, value, clear } => {
                self.push_slot_cleanup(clear);
                self.block(body);
                let value = self.emit_checked_projection(value);
                self.cleanups.pop();
                self.clear_slots(clear);
                value
            }
            _ => unreachable!("borrowed projections were checked"),
        };
        value.small_integer |= self.ranges.integer(expression).is_some();
        value
    }

    /// The adjacent live-length guard already checked this private cursor.
    /// Callers either retain immediately or prove the enclosing root stable.
    fn borrow_sequence_element(
        &mut self,
        slot: usize,
        receiver: &Value,
        index: &Value,
        ty: Type,
    ) -> Value {
        let mut index = index.clone();
        index.small_integer = true;
        let index = self.index_word(&index, true);
        if matches!(receiver.ty, Type::Tuple(_)) {
            return self.indexed_tuple_field(receiver, &index, ty);
        }
        debug_assert!(matches!(receiver.ty, Type::List(_)));
        debug_assert_eq!(self.module.types.element(receiver.ty), Some(ty));
        let word = self.proven_list_word(slot, receiver, &index);
        self.decode_word(word, ty)
    }

    /// A frozen view is usable only for its current receiver identity. Clear or
    /// Move can reset identity-only aliases, so unequal values keep the ordinary
    /// proven read. The adjacent bounds proof dominates either element load.
    fn proven_list_word(&mut self, slot: usize, receiver: &Value, index: &str) -> String {
        let read = |emitter: &mut Self| {
            let helper = match receiver.ty {
                Type::ListInt => "imre_list_borrow_index_proven",
                Type::List(_) => emitter.sequence_helper("imre_seq_borrow_index_proven_fast"),
                _ => unreachable!("only exact lists have proven reads"),
            };
            emitter.instruction(format!(
                "call i64 @{helper}(ptr {}, i64 {index})",
                receiver.operand
            ))
        };
        let root = self.length_roots[slot].unwrap_or(slot);
        let Some(LengthSnapshot {
            data: Some(ListBuffer::Words(data)),
            receiver: snapshot_receiver,
            ..
        }) = self.length_snapshots[root].clone()
        else {
            return read(self);
        };
        if root == slot {
            return self.load_list_word(&data, index);
        }
        let same = self.instruction(format!(
            "icmp eq ptr {}, {}",
            receiver.operand, snapshot_receiver.operand
        ));
        let (cached, fallback, end) = (self.label(), self.label(), self.label());
        self.branch(&same, &cached, &fallback);
        self.start(&cached);
        let word = self.load_list_word(&data, index);
        self.jump(&end);
        self.start(&fallback);
        let ordinary = read(self);
        self.jump(&end);
        self.start(&end);
        self.instruction(format!(
            "phi i64 [{word}, %{cached}], [{ordinary}, %{fallback}]"
        ))
    }

    /// The successful loop-version guard proves each input stays rooted and
    /// cannot alias an append target until this arm exits.
    fn borrow_guarded_integer_lists(&mut self, condition: &Expr) {
        let ExprKind::Boolean(true, guards) = &condition.kind else {
            return;
        };
        for guard in guards {
            if let ExprKind::Builtin(Builtin::ListAllI32 | Builtin::ListPresent, args) = &guard.kind
                && let ExprKind::Local(slot) = args[0].kind
            {
                if self.reserved_append_tail(slot).is_some()
                    || self.guarded_list_buffer(&args[0]).is_some()
                {
                    continue;
                }
                let receiver = self.borrow_slot(slot);
                let length = self.container_length(&receiver);
                let length = self.index_word(&length, true);
                let data = self.instruction(format!(
                    "call ptr @imre_list_data_readonly(ptr {})",
                    receiver.operand
                ));
                self.guarded_integer_lists.push((slot, length, data));
            }
        }
    }

    /// Looks up the length and buffer captured by the innermost guard for this source.
    fn guarded_list_buffer(&self, source: &Expr) -> Option<(String, String)> {
        let ExprKind::Local(slot) = source.kind else {
            return None;
        };
        let (_, length, data) = self
            .guarded_integer_lists
            .iter()
            .rev()
            .find(|(root, _, _)| *root == slot)?;
        Some((length.clone(), data.clone()))
    }

    /// Inline the bounds check and borrowed word load in the guarded version.
    /// The ordinary checked access supplies the exception on the cold edge.
    fn guarded_integer_word(
        &mut self,
        source: &Expr,
        receiver: &Value,
        index: &Value,
    ) -> Option<String> {
        let (length, data) = self.guarded_list_buffer(source)?;
        let at = self.index_word(index, true);
        let valid = self.instruction(format!("icmp ult i64 {at}, {length}"));
        let (fast, slow, end) = (self.label(), self.label(), self.label());
        self.branch(&valid, &fast, &slow);
        self.start(&fast);
        let word = self.load_list_word(&data, &at);
        self.jump(&end);
        self.start(&slow);
        let at = self.native_index(index);
        let ordinary = self
            .runtime_call(&LIST_BORROW_INDEX, [receiver, &at])
            .value
            .operand;
        let slow_exit = self.body.current.clone();
        self.jump(&end);
        self.start(&end);
        Some(self.instruction(format!(
            "phi i64 [{word}, %{fast}], [{ordinary}, %{slow_exit}]"
        )))
    }

    /// Returns an owned integer from a stable buffer. Tagged elements can be
    /// copied directly. The ordinary subscript owns heap values and handles
    /// negative, oversized, and out-of-bounds indices.
    fn guarded_owned_integer(
        &mut self,
        source: &Expr,
        receiver: &Value,
        index: &Value,
        small_elements: bool,
    ) -> Option<Value> {
        let (length, data) = self.guarded_list_buffer(source)?;
        let at = self.instruction(format!("ashr i64 {}, 1", index.operand));
        let in_bounds = self.instruction(format!("icmp ult i64 {at}, {length}"));
        let valid = if index.small_integer {
            in_bounds
        } else {
            let tag = self.instruction(format!("and i64 {}, 1", index.operand));
            let small = self.instruction(format!("icmp ne i64 {tag}, 0"));
            self.instruction(format!("and i1 {small}, {in_bounds}"))
        };
        let (fast, slow, end) = (self.label(), self.label(), self.label());
        self.branch(&valid, &fast, &slow);
        self.start(&fast);
        let word = self.load_list_word(&data, &at);
        if small_elements {
            self.jump(&end);
        } else {
            let tag = self.instruction(format!("and i64 {word}, 1"));
            let immediate = self.instruction(format!("icmp ne i64 {tag}, 0"));
            self.branch(&immediate, &end, &slow);
        }
        self.start(&slow);
        let ordinary = self.runtime_call(&LIST_GET, [receiver, index]);
        // The join takes ownership of the value acquired on this edge.
        self.forget(&ordinary);
        let slow_exit = self.body.current.clone();
        self.jump(&end);
        self.start(&end);
        let result = self.instruction(format!(
            "phi i64 [{word}, %{fast}], [{}, %{slow_exit}]",
            ordinary.operand
        ));
        Some(self.unpack_word(result, Type::Int))
    }

    fn load_list_word(&mut self, data: &str, index: &str) -> String {
        let element = self.instruction(format!(
            "getelementptr inbounds i64, ptr {data}, i64 {index}"
        ));
        self.instruction(format!("load i64, ptr {element}"))
    }

    /// Convert an admitted optional object or literal None to a nullable runtime pointer.
    fn optional_object_pointer(&mut self, value: &Value) -> String {
        if value.ty == Type::None {
            "null".into()
        } else if self.module.types.payload(value.ty).is_some() {
            self.instruction(format!("inttoptr i64 {} to ptr", value.operand))
        } else {
            value.operand.clone()
        }
    }

    fn prepare_directory_frame(&mut self, value: &Value) {
        if matches!(
            self.module.types.payload(value.ty).unwrap_or(value.ty),
            Type::DirectoryContext(_)
        ) {
            let pointer = self.optional_object_pointer(value);
            let frame = self.instruction("load ptr, ptr %directory_frame");
            let prepared = self.instruction(format!(
                "call ptr @imre_prepare_directory_frame(ptr {frame}, ptr {pointer}, i64 {})",
                self.directory_slot_count
            ));
            self.line(format!("store ptr {prepared}, ptr %directory_frame"));
        }
    }

    fn with_directory_frame(&mut self, emit: impl FnOnce(&mut Self, &str)) {
        if self.directory_slot_count == 0 {
            return;
        }
        let frame = self.instruction("load ptr, ptr %directory_frame");
        let present = self.instruction(format!("icmp ne ptr {frame}, null"));
        let visit = self.label();
        let done = self.label();
        self.branch(&present, &visit, &done);
        self.start(&visit);
        emit(self, &frame);
        self.jump(&done);
        self.start(&done);
    }

    /// A borrowed slot has no independent owner to release or transfer.
    fn store_borrowed(&mut self, slot: usize, value: &Value) {
        debug_assert!(self.borrowed_locals[slot]);
        debug_assert_eq!(self.locals[slot], value.ty);
        self.line(format!(
            "store {} {}, ptr %local{slot}",
            value.ty.llvm(),
            value.operand
        ));
        self.prepare_directory_frame(value);
    }

    fn reset_borrowed(&mut self, slot: usize) {
        debug_assert!(self.borrowed_locals[slot]);
        let ty = self.locals[slot];
        self.line(format!(
            "store {} {}, ptr %local{slot}",
            ty.llvm(),
            ty.initial()
        ));
    }

    /// Hoists nonallocating lengths and required element buffer views
    /// of unchanged incoming lists in a transitively readonly function. Nested
    /// loops share dominating snapshots; the caller restores the previous cache
    /// after emitting this loop. Data pointers never enter language values.
    fn snapshot_loop_lengths(&mut self, statement: &Statement) -> Vec<Option<LengthSnapshot>> {
        let previous = self.length_snapshots.clone();
        let mut roots = vec![(false, false); self.locals.len()];
        let mut local_view = None;
        crate::ir::walk_expressions(std::slice::from_ref(statement), &mut |expression| {
            if let ExprKind::Builtin(
                operation @ (Builtin::Len
                | Builtin::SequenceGetInBounds
                | Builtin::ListGetBoundedInBounds { .. }),
                args,
            ) = &expression.kind
                && let ExprKind::Local(slot) = args[0].kind
            {
                if let Some(root) = self.length_roots[slot] {
                    roots[root].0 = true;
                    roots[root].1 |= !matches!(operation, Builtin::Len);
                } else if (matches!(operation, Builtin::ListGetBoundedInBounds { .. })
                    || (self.stable_record_buffers
                        && matches!(operation, Builtin::SequenceGetInBounds)
                        && matches!(args[0].ty, Type::List(_))
                        && matches!(expression.ty, Type::Class(_))
                        && !self.module.types.is_value_struct(expression.ty)))
                    && let ExprKind::Local(cursor) = args[1].kind
                    && let Statement::While(test, ..) = statement
                    && test.tests_index_before_len(slot, cursor)
                {
                    local_view = Some(slot);
                }
            }
        });
        // This guard reads the local's length even on an empty input. Its view
        // lives only for this loop, while both the slot and the list are stable.
        if let Some(slot) = local_view {
            let region = std::slice::from_ref(statement);
            let mut stable = true;
            crate::ir::walk_writes(region, |written, _| stable &= written != slot);
            // The test itself reads this exact local on every entry. A
            // write anywhere in the loop invalidates the snapshot, even
            // when all reachable calls preserve the original list.
            let records = self.stable_record_buffers && matches!(self.locals[slot], Type::List(_));
            if stable && (records || crate::list_bounds::block_readonly(region)) {
                roots[slot] = (true, true);
            }
        }
        for (root, (needed, data_needed)) in roots.into_iter().enumerate() {
            // Integer buffer views must not span callbacks in an enclosing loop.
            let data_needed = data_needed
                && (self.locals[root] != Type::ListInt
                    || crate::list_bounds::block_readonly(std::slice::from_ref(statement)));
            if needed && self.length_snapshots[root].is_none() {
                let receiver = self.borrow_slot(root);
                let length = self.container_length(&receiver);
                self.length_snapshots[root] = Some(LengthSnapshot {
                    receiver,
                    length,
                    data: None,
                });
            }
            if data_needed {
                let snapshot = self.length_snapshots[root].as_ref().unwrap();
                if snapshot.data.is_none() {
                    let receiver = snapshot.receiver.clone();
                    let data = if self
                        .module
                        .types
                        .element(receiver.ty)
                        .is_some_and(|t| self.module.types.is_value_struct(t))
                    {
                        let mask = self.entry_alloca("i64");
                        let data = self.instruction(format!(
                            "call ptr @imre_struct_read_view(ptr {}, ptr {mask})",
                            receiver.operand
                        ));
                        let index_mask = self.instruction(format!("load i64, ptr {mask}"));
                        let cursor = self.entry_alloca("{ i64, i64, i64, ptr }");
                        self.line(format!(
                            "store {{ i64, i64, i64, ptr }} zeroinitializer, ptr {cursor}"
                        ));
                        ListBuffer::Struct {
                            data,
                            index_mask,
                            cursor,
                        }
                    } else {
                        let helper = match receiver.ty {
                            Type::ListInt => "imre_list_data_readonly",
                            Type::List(_) => self.sequence_helper("imre_seq_data_readonly_fast"),
                            _ => unreachable!("only exact lists have buffer snapshots"),
                        };
                        ListBuffer::Words(
                            self.instruction(format!(
                                "call ptr @{helper}(ptr {})",
                                receiver.operand
                            )),
                        )
                    };
                    self.length_snapshots[root].as_mut().unwrap().data = Some(data);
                }
            }
        }
        previous
    }

    /// The guarded loop starts at zero and has one bounded accumulator update.
    /// Keep its native recurrence separate from the ordinary tagged local, which
    /// is still updated for every path that reads it or leaves the loop early.
    fn raw_subtotal(&mut self, body: &[Statement]) -> Option<String> {
        if !self
            .length_snapshots
            .iter()
            .flatten()
            .any(|v| v.receiver.ty == Type::ListInt && v.data.is_some())
            || crate::ir::contains_loop(body)
        {
            return None;
        }
        let mut bounded = false;
        crate::ir::walk_expressions(body, &mut |value| {
            bounded |= matches!(value.kind, ExprKind::Builtin(Builtin::IntBounded { .. }, _));
        });
        bounded.then(|| {
            let slot = self.entry_alloca("i64");
            self.line(format!("store i64 0, ptr {slot}"));
            slot
        })
    }

    fn active_subtotal(&self) -> Option<&str> {
        self.loops.last()?.raw_subtotal.as_deref()
    }

    /// Compare the decoded cursor to its count so LLVM can use the same
    /// induction variable for the loop bound and the element address.
    fn contiguous_sum_condition(&mut self, test: &Expr, contiguous_sum: bool) -> Option<String> {
        if contiguous_sum
            && let ExprKind::Compare(values, ops) = &test.kind
            && let ([cursor, length], [CmpOp::Lt]) = (values.as_slice(), ops.as_slice())
            && self.nonnegative_index(cursor)
            && self.nonnegative_index(length)
        {
            let cursor = self.operand(cursor);
            let length = self.operand(length);
            let index = self.instruction(format!("lshr i64 {}, 1", cursor.value.operand));
            let count = self.instruction(format!("lshr i64 {}, 1", length.value.operand));
            self.release_operand(&length);
            self.release_operand(&cursor);
            Some(self.instruction(format!("icmp ult i64 {index}, {count}")))
        } else {
            None
        }
    }

    /// Emit the inline sequence reads in the calling unit and import their layout.
    fn sequence_helper(&mut self, name: &'static str) -> &'static str {
        self.uses_sequence_layout = true;
        self.output.global_ref("sequence_layout".to_owned());
        self.output
            .local_helper("sequence_header", include_str!("llvm/sequence.ll"));
        if name == "imre_seq_borrow_checked" {
            self.output
                .local_helper(name, include_str!("llvm/sequence_borrow.ll"));
        }
        name
    }

    /// These containers store at least one word per entry, so their lengths fit
    /// the tagged-small integer representation without acquiring an owner.
    fn container_length(&mut self, receiver: &Value) -> Value {
        let helper = match receiver.ty {
            Type::ListInt | Type::ExceptionClasses => "imre_list_len",
            Type::List(_) => self.sequence_helper("imre_seq_len_fast"),
            Type::VarTuple(_) => "imre_tuple_len",
            Type::Dict(_) | Type::ReadOnlyObjectMapping | Type::ReadOnlyMapping(_) => {
                "imre_dict_len"
            }
            Type::CsvRow => "imre_csv_row_len",
            Type::Deque(_) => "imre_deque_len",
            Type::Set(_) | Type::StringKeys | Type::FrozenStrings | Type::FrozenInts => {
                "imre_set_len"
            }
            _ => unreachable!("a word-sized container has a known length helper"),
        };
        let operand = self.instruction(format!("call i64 @{helper}(ptr {})", receiver.operand));
        if self.module.types.element(receiver.ty) == Some(Type::Str) {
            self.check_error();
        }
        Value {
            ty: Type::Int,
            operand,
            small_integer: true,
        }
    }

    /// Finds immutable string parameters whose length is requested inside a loop.
    fn loop_string_lengths(function: &ir::Function, writes: &[u8]) -> BTreeSet<usize> {
        fn in_loops(body: &[Statement], inspect: &mut impl FnMut(&Expr)) {
            for statement in body {
                match statement {
                    Statement::While(test, body, orelse) => {
                        ir::walk_operand_expressions(test, inspect);
                        ir::walk_expressions(body, inspect);
                        in_loops(orelse, inspect);
                    }
                    Statement::For { body, orelse, .. } => {
                        ir::walk_expressions(body, inspect);
                        in_loops(orelse, inspect);
                    }
                    _ => statement.suites(|suite| in_loops(suite, inspect)),
                }
            }
        }
        let mut parameters = BTreeSet::new();
        in_loops(&function.body, &mut |expr| {
            if let ExprKind::Builtin(Builtin::Len, args) = &expr.kind
                && let ExprKind::Local(slot) = args[0].kind
                && args[0].ty == Type::Str
                && writes[slot] == 0
                && function.params.contains(&slot)
            {
                parameters.insert(slot);
            }
        });
        parameters
    }

    /// Memoizes immediate lengths on first use. A heap integer remains owned by
    /// the ordinary call edge and is transferred to the result without caching.
    fn cached_string_length(&mut self, slot: usize, text: &Value) -> Value {
        let cached = self.instruction(format!("load i64, ptr %str_count{slot}"));
        let hit = self.instruction(format!("icmp ne i64 {cached}, 0"));
        let from = self.body.current.clone();
        let (miss, done) = (self.label(), self.label());
        self.branch(&hit, &done, &miss);
        self.start(&miss);
        let length = self.call("imre_str_len", Type::Int, &[text]);
        self.forget(&length);
        let word = length.operand;
        let immediate = self.instruction(format!("trunc i64 {word} to i1"));
        let entry = self.instruction(format!("select i1 {immediate}, i64 {word}, i64 0"));
        self.line(format!("store i64 {entry}, ptr %str_count{slot}"));
        let miss_exit = self.body.current.clone();
        self.jump(&done);
        self.start(&done);
        let word = self.instruction(format!(
            "phi i64 [{cached}, %{from}], [{word}, %{miss_exit}]"
        ));
        self.unpack_word(word, Type::Int)
    }

    /// Identity-only definitions do not exclude Clear/Move resets. A current
    /// pointer guard preserves the original length read on every unequal value,
    /// including a cleared alias; no hidden-slot liveness assumption is needed.
    fn snapshot_length(&mut self, slot: usize, receiver: &Value) -> Option<Value> {
        if let Some((_, len)) = self.int_buffers.get(&slot) {
            return Some(self.tag_small(&len.clone()));
        }
        let root = self.length_roots[slot].unwrap_or(slot);
        let snapshot = self.length_snapshots[root].clone()?;
        if slot == root {
            return Some(snapshot.length);
        }
        let same = self.instruction(format!(
            "icmp eq ptr {}, {}",
            receiver.operand, snapshot.receiver.operand
        ));
        let (fallback, end) = (self.label(), self.label());
        let before = self.body.current.clone();
        self.branch(&same, &end, &fallback);
        self.start(&fallback);
        let ordinary = self.container_length(receiver);
        let fallback_end = self.body.current.clone();
        self.jump(&end);
        self.start(&end);
        Some(Value {
            ty: Type::Int,
            operand: self.instruction(format!(
                "phi i64 [{}, %{before}], [{}, %{fallback_end}]",
                snapshot.length.operand, ordinary.operand
            )),
            small_integer: true,
        })
    }

    fn owns_slot(&self, slot: usize) -> bool {
        !self.borrowed_params[slot] && !self.borrowed_locals[slot]
    }

    /// Transfers a local's ownership to the returned value and leaves a valid
    /// empty/immediate value behind for subsequent reassignment or cleanup.
    fn take_slot(&mut self, slot: usize) -> Value {
        debug_assert!(self.owns_slot(slot));
        let value = self.borrow_slot(slot);
        self.line(format!(
            "store {} {}, ptr %local{slot}",
            value.ty.llvm(),
            value.ty.initial()
        ));
        self.owned(value)
    }

    /// Publishes the new owned value before releasing the replaced reference.
    fn store(&mut self, slot: usize, value: &Value) {
        self.store_with_previous_small(slot, value, false);
    }

    /// A preceding same-slot read may prove the replaced value canonical-small
    /// at this assignment, even when other paths store BigInts in the slot.
    /// The caller must exclude every intervening write and cleanup, including
    /// expression-owned scopes and walrus rebinding. This fact applies only
    /// after successful RHS evaluation; exception cleanup keeps its own owners.
    fn store_with_previous_small(&mut self, slot: usize, value: &Value, previous_small: bool) {
        debug_assert!(!self.borrowed_params[slot]);
        debug_assert!(!self.borrowed_locals[slot]);
        debug_assert!(!previous_small || self.locals[slot] == Type::Int);
        let old = (!previous_small).then(|| self.stored_slot(slot));
        self.line(format!(
            "store {} {}, ptr %local{slot}",
            value.ty.llvm(),
            value.operand
        ));
        self.prepare_directory_frame(value);
        self.forget(value);
        if let Some(old) = old {
            self.release(&old);
        }
    }

    /// Transfers an evaluated left operand's proof to the old assignment slot.
    /// A user call cannot rebind a caller's immutable integer local, but hidden
    /// expression statements and binding expressions can replace its owner.
    fn assignment_replaces_small(&self, slot: usize, expression: &Expr) -> bool {
        if self.locals[slot] != Type::Int || self.expression_rebound[slot] {
            return false;
        }
        let ExprKind::Binary(_, left, right, ..) = &expression.kind else {
            return false;
        };
        let same_local = match &left.kind {
            ExprKind::Local(source) => *source == slot,
            ExprKind::Builtin(Builtin::IntBounded { .. }, args) => {
                matches!(args.as_slice(), [Expr { kind: ExprKind::Local(source), .. }] if *source == slot)
            }
            _ => false,
        };
        same_local
            && self.ranges.integer(left).is_some()
            && ir::expression_preserves_local(right, slot)
    }

    /// Releases initialized module owners and harmless defaults on either exit.
    fn cleanup_globals(&mut self) {
        for slot in (0..self.module.globals.len()).rev() {
            let ty = self.module.globals[slot];
            let value = Value {
                ty,
                operand: self.instruction(format!("load {}, ptr @module_value_{slot}", ty.llvm())),
                small_integer: false,
            };
            self.line(format!(
                "store {} {}, ptr @module_value_{slot}",
                ty.llvm(),
                ty.initial()
            ));
            self.release(&value);
        }
    }

    fn push_slot_cleanup(&mut self, slots: &[usize]) {
        self.cleanups.push(Cleanup::Slots {
            slots: slots.to_vec(),
            error_entry: None,
        });
    }

    fn clear_slots(&mut self, slots: &[usize]) {
        for &slot in slots {
            if self.borrowed_locals[slot] {
                self.reset_borrowed(slot);
                continue;
            }
            let value = self.take_slot(slot);
            self.release(&value);
        }
    }

    /// Restores the dynamically active exception independently of the pending
    /// error being propagated. Handler names are deleted even when rebound.
    fn restore_active(&mut self, previous: &Value, name: Option<usize>) {
        if let Some(name) = name {
            self.clear_slots(&[name]);
        }
        let current = self.call("imre_exception_swap_active", Type::Exception, &[previous]);
        self.release(&current);
        self.release(previous);
    }

    /// Emits one completion while preserving the lexical stack for other CFG
    /// edges. A finally runs with its own lexical loop targets, which can differ
    /// from the loops surrounding the instruction that initiated unwinding.
    fn route(&mut self, completion: Completion) {
        let mut exited = Vec::new();
        self.unwind(completion, &mut exited);
        self.cleanups.extend(exited.into_iter().rev());
    }

    fn unwind(&mut self, completion: Completion, exited: &mut Vec<Cleanup>) {
        let stop = match &completion {
            Completion::Jump { depth, .. } => *depth,
            Completion::Error => self.handler_depth,
            Completion::Return(_) => 0,
        };
        while self.cleanups.len() > stop {
            exited.push(self.cleanups.pop().unwrap());
            match exited.last_mut().unwrap() {
                Cleanup::Slots { slots, error_entry } => {
                    // Edge-specific owners and traceback are already handled.
                    // A handler inside this scope stops before it. Only share
                    // the remaining slot loads and drops to the outer handler.
                    if matches!(completion, Completion::Error)
                        && self.cleanups[stop..]
                            .iter()
                            .all(|c| matches!(c, Cleanup::Slots { .. }))
                    {
                        if let Some(entry) = error_entry {
                            self.body.jump(entry);
                            return;
                        }
                        let entry = self.body.label();
                        self.body.jump(&entry);
                        self.body.start(&entry);
                        *error_entry = Some(entry);
                    }
                    self.clear_slots(slots);
                }
                Cleanup::Active { previous, name } => self.restore_active(previous, *name),
                Cleanup::Owner(value) => self.release(value),
                Cleanup::PendingException { error, previous } => {
                    self.discard_pending_exception(error, previous);
                }
                Cleanup::Finally(region) => {
                    self.enter_finalbody(*region, completion);
                    return;
                }
            }
        }
        match completion {
            Completion::Return(value) => {
                if value.ty != Type::None {
                    self.line(format!(
                        "store {} {}, ptr %function_return",
                        value.ty.llvm(),
                        value.operand
                    ));
                }
                self.jump(&self.return_exit.clone());
            }
            Completion::Jump { label, .. } => self.jump(&label),
            Completion::Error => self.jump(&self.body.error_target.clone()),
        }
    }

    fn enter_frame(&mut self, name: Option<&str>) -> &'static str {
        if let Some(name) = name {
            let name = self.pooled_literal(name.as_bytes(), Type::Str);
            // The frame takes this reference, including on rejected entry.
            self.checked_line(format!(
                "call void @imre_named_frame_enter(ptr {})",
                name.operand
            ));
            "call void @imre_named_frame_leave()"
        } else if self.active_frames {
            self.checked_line("call void @active_recursion_enter()");
            "call void @active_recursion_leave()"
        } else {
            self.checked_line("call void @imre_recursion_enter()");
            "call void @imre_recursion_leave()"
        }
    }

    fn catch_exception(&mut self, name: Option<usize>, exception: &Value) {
        let previous = self.call("imre_exception_swap_active", Type::Exception, &[exception]);
        self.forget(&previous);
        if let Some(name) = name {
            self.store(name, exception);
        } else {
            self.release(exception);
        }
        self.cleanups.push(Cleanup::Active { previous, name });
    }

    /// Preserve enclosing expression owners until a transfer leaves the protected scope.
    fn with_try_cleanups(
        &mut self,
        finalbody: &[Statement],
        protected: impl FnOnce(&mut Self, String, usize),
    ) {
        // A try inside an expression can handle an error and resume evaluation.
        // Release the enclosing operands only if control leaves that expression.
        let outer_depth = self.cleanups.len();
        let outer_temporaries = std::mem::take(&mut self.temporaries);
        self.cleanups
            .extend(outer_temporaries.iter().cloned().map(Cleanup::Owner));
        let depth = self.cleanups.len();
        let end = self.label();
        if !finalbody.is_empty() {
            self.push_finalbody();
        }
        protected(self, end.clone(), depth);
        if !finalbody.is_empty() {
            self.cleanups.truncate(depth);
            self.emit_finalbody(finalbody);
        }
        self.cleanups.truncate(outer_depth);
        self.temporaries = outer_temporaries;
        self.start(&end);
    }

    fn prepare_local_storage(&mut self, function: &Function, borrows: Option<&FunctionBorrows>) {
        self.locals = function.locals.clone();
        let slots = function.locals.len();
        self.stable_record_buffers = borrows.is_some_and(|facts| facts.stable_record_buffers);
        self.length_snapshots = vec![None; slots];
        self.int_buffers.clear();
        self.int_field_buffers.clear();
        self.expression_rebound = function.expression_rebound();
        self.borrowed_params = vec![false; slots];
        let Some(borrows) = borrows else {
            // Plain native preserves the declared types and gives every local
            // an owner, including stable parameters and heap projections.
            self.borrowed_locals = vec![false; slots];
            self.rooted_locals = vec![false; slots];
            self.struct_locals = vec![false; slots];
            self.length_roots = vec![None; slots];
            self.fixed_int_lists = vec![false; slots];
            self.small_locals = vec![false; slots];
            self.line_slots = vec![false; slots];
            self.line_read = line_views::Read::Bytes;
            return;
        };
        self.borrowed_locals = borrows.locals.clone();
        self.filtered_lists = operations::filtered_lists(self.module, function);
        self.rooted_locals = borrows.rooted.clone();
        // The sole owner stays live while extend() evaluates and uses its receiver.
        let aliases =
            byte_outputs::select(function, &mut self.locals, &mut self.byte_output_owners);
        self.uses_byte_output_windows |= self.byte_output_owners.iter().any(Option::is_some);
        for (capture, owner) in aliases {
            self.borrowed_locals[capture] = true;
            self.rooted_locals[owner] = true;
        }
        self.struct_locals = structs::snapshot_locals(self.module, function);
        for (slot, &snapshot) in self.struct_locals.iter().enumerate() {
            self.borrowed_locals[slot] |= snapshot;
        }
        self.length_roots = borrows.length_roots.clone();
        (self.line_slots, self.line_read) = line_views::select(function, self);
        self.fixed_int_lists = int_buffers::fixed_locals(function, &self.list_call_plans);
        self.integer_loop_reads.clear();
        self.word_indices.clear();
        self.private_update_keys.clear();
        let lists = function.locals.contains(&Type::ListInt);
        let updates = self.unobserved_identity
            && function.locals.contains(&Type::Str)
            && function
                .locals
                .iter()
                .any(|&ty| self.module.types.mapping(ty) == Some((Type::Str, Type::Int)));
        if !self.uses_threads
            && self.module.source_frames.is_empty()
            && function.locals.len() <= integer_workers::LOCAL_LIMIT
            && (lists || updates)
        {
            let (reads, writes) = function.local_uses();
            if updates {
                self.private_update_keys =
                    crate::integer_updates::private_update_keys(function, &reads, writes);
            }
            self.integer_loop_reads = reads;
        }
        self.small_locals = self.ranges.small_locals(function);
        let mut writes = vec![0u8; function.locals.len()];
        crate::ir::walk_writes(&function.body, |slot, _| {
            writes[slot] = writes[slot].saturating_add(1);
        });
        self.affine_literal_lengths = affine::literal_lengths(function, &writes);
        self.cached_string_lengths = Self::loop_string_lengths(function, &writes);
        for &slot in &function.params {
            self.borrowed_params[slot] =
                writes[slot] == 0 && !self.resource_types.contains(&function.locals[slot]);
        }
    }

    /// Resource-bearing parameters own their arguments so rebinding can close
    /// the previous value inside the call. Other stable parameters can borrow.
    fn function(
        &mut self,
        function: &Function,
        frame: Option<&ir::SourceFrame>,
        borrows: Option<&FunctionBorrows>,
        stack_layout: Option<&str>,
        label_parser: Option<usize>,
        function_id: usize,
    ) {
        self.source_body = frame.is_some();
        let entry = function_id == self.module.functions.len();
        self.uses_regex_positions = self.module_reads_regex_positions
            && (self.plain_native || regex_positions_may_escape(self.module, function));
        self.body.entry.clear();
        self.mapping_words = 0;
        self.stable_frame = !self.projected_calls.is_empty() && projections::stable_frame(function);
        self.prepare_local_storage(function, borrows);
        self.word_frame = self.word_functions.contains(function_id);
        self.word_frame_id = function_id;
        if self.has_word_fields {
            self.word_snapshots = crate::policy::fields::snapshots(self.module, function);
        }
        debug_assert!(
            !self.word_frame
                || (label_parser.is_none()
                    && stack_layout.is_none()
                    && !self.list_call_plans.contains_key(&function_id))
        );
        let mut cleanup_slots: Vec<_> = (0..self.locals.len())
            .filter(|&slot| {
                !self.word_frame
                    && self.owns_slot(slot)
                    && self.may_own_reference(self.locals[slot], self.small_locals[slot])
            })
            .collect();
        if !entry
            && cleanup_slots
                .iter()
                .any(|&slot| self.resource_types.contains(&function.locals[slot]))
        {
            // CPython clears a returning frame from the last bound slot to the first.
            cleanup_slots.reverse();
        }
        self.loops.clear();
        self.temporaries.clear();
        self.cleanups.clear();
        self.handler_depth = 0;
        self.start("entry");
        if let Some(layout) = stack_layout {
            for (i, &slot) in function.params.iter().enumerate() {
                let source = self.instruction(format!(
                    "getelementptr {layout}, ptr %stack_frame, i32 0, i32 {}",
                    i + 1
                ));
                self.line(format!(
                    "%arg{i} = load {}, ptr {source}",
                    function.locals[slot].llvm()
                ));
            }
        }
        for &slot in &function.params {
            if self.cached_string_lengths.contains(&slot) {
                self.line(format!("%str_count{slot} = alloca i64"));
                self.line(format!("store i64 0, ptr %str_count{slot}"));
            }
        }
        let directory_slots: Vec<_> = self
            .locals
            .iter()
            .enumerate()
            .filter_map(|(slot, &ty)| {
                matches!(
                    self.module.types.payload(ty).unwrap_or(ty),
                    Type::DirectoryContext(_)
                )
                .then_some(slot)
            })
            .collect();
        self.directory_slot_count = directory_slots.len();
        let separate_exits = entry || !directory_slots.is_empty();
        self.return_exit = self.label();
        self.body.error_target = if separate_exits {
            self.label()
        } else {
            self.return_exit.clone()
        };
        if !directory_slots.is_empty() {
            self.line("%directory_frame = alloca ptr");
            self.line("store ptr null, ptr %directory_frame");
        }
        self.forward_cursors.clear();
        self.append_windows.clear();
        self.byte_prepend_slot = if self.plain_native || !self.module.source_frames.is_empty() {
            None
        } else {
            byte_prepend::select(function).filter(|&slot| self.owns_slot(slot))
        };
        if self.byte_prepend_slot.is_some() {
            self.line("%prepend_reversed = alloca i8");
            self.line("store i8 0, ptr %prepend_reversed");
        }
        let cursors = if self.plain_native {
            vec![]
        } else {
            ir::private_string_cursors(function)
        };
        let invariant = ir::invariant_string_cursors(function, &cursors);
        let mut periods = if cursors.is_empty() {
            BTreeMap::new()
        } else {
            scalar_scans::periods(function)
        };
        let mut estimated = BTreeSet::new();
        let mut raw = BTreeSet::new();
        let mut pair_views = BTreeSet::new();
        let mut field_masks = vec![0_u8; self.locals.len()];
        let mut text_fields = vec![0_u8; self.locals.len()];
        ir::walk_nodes(&function.body, &mut |node, _| match node {
            ir::Node::Expression(expr) => match expr.kind {
                ExprKind::Builtin(Builtin::CursorScanBudget(slot), _) => {
                    estimated.insert(slot);
                }
                ExprKind::Builtin(Builtin::PairTable(ir::PairTableOp::Snapshot(slot)), _) => {
                    pair_views.insert(slot);
                }
                _ => {}
            },
            ir::Node::Statement(Statement::Assign(slot, value)) => match value.kind {
                ExprKind::Builtin(Builtin::SplitIntSource(mask), _) => field_masks[*slot] |= mask,
                ExprKind::Builtin(Builtin::SplitRowSource { .. }, _) => {
                    text_fields[*slot] = text_fields[*slot].max(12);
                }
                ExprKind::Builtin(Builtin::SplitTextSource { fields: count, .. }, _) => {
                    text_fields[*slot] = text_fields[*slot].max(1 + count * 2)
                }
                _ => {}
            },
            ir::Node::Statement(Statement::IterNext {
                iterator,
                kind: ir::IterNextKind::Utf8Byte,
                ..
            }) => {
                raw.insert(*iterator);
            }
            ir::Node::Statement(_) => {}
        });
        for slot in cursors {
            // Private cursors keep their UTF-8 position in the two native pointers.
            // The local only needs to own the source string through the final pull.
            self.locals[slot] = Type::Str;
            let start = invariant.contains(&slot).then(|| {
                let start = self.entry_alloca("ptr");
                writeln!(self.body.entry, "  store ptr null, ptr {start}").unwrap();
                start
            });
            let next = self.entry_alloca("ptr");
            let end = self.entry_alloca("ptr");
            let period = periods.remove(&slot);
            let scalars = (start.is_some()
                && period.is_none()
                && !raw.contains(&slot)
                && !estimated.contains(&slot))
            .then(|| {
                let first = self.entry_alloca("ptr");
                let tried = self.entry_alloca("i1");
                writeln!(self.body.entry, "  store ptr null, ptr {first}").unwrap();
                writeln!(self.body.entry, "  store i1 false, ptr {tried}").unwrap();
                ScalarCache { first, tried }
            });
            if estimated.contains(&slot) || scalars.is_some() {
                writeln!(self.body.entry, "  store ptr null, ptr {next}").unwrap();
                writeln!(self.body.entry, "  store ptr null, ptr {end}").unwrap();
            }
            self.forward_cursors.insert(
                slot,
                ForwardCursor {
                    next,
                    end,
                    start,
                    scalars,
                    period,
                },
            );
        }
        self.uses_forward_cursors |= !self.forward_cursors.is_empty();
        if self
            .line_slots
            .iter()
            .zip(&self.borrowed_locals)
            .any(|(&selected, &borrowed)| selected && borrowed)
        {
            self.line_slots.fill(false);
        }
        for slot in 0..self.line_slots.len() {
            if self.line_slots[slot] {
                self.line(format!("%line{slot} = alloca [4 x i64], align 8"));
                self.line(format!("store [4 x i64] zeroinitializer, ptr %line{slot}"));
            }
        }
        let allocas_at = self.body.code.len();
        for slot in pair_views {
            self.line(format!("%pair_view{slot} = alloca {{ ptr, i64 }}"));
        }
        for (slot, mask) in field_masks.into_iter().enumerate() {
            if mask != 0 {
                self.line(format!(
                    "%split_fields{slot} = alloca [{} x i64]",
                    8 - mask.leading_zeros()
                ));
            }
        }
        for (slot, words) in text_fields.into_iter().enumerate() {
            if words != 0 {
                self.line(format!("%text_fields{slot} = alloca [{words} x i64]"));
            }
        }
        if function.returns != Type::None {
            self.body.stack_slot(
                "%function_return",
                function.returns.llvm(),
                Some(if self.word_frame {
                    "0"
                } else {
                    function.returns.initial()
                }),
            );
        }
        for (slot, &ty) in function.locals.iter().enumerate() {
            if self.word_frame && ty == Type::ListInt {
                let len = self.word_functions.arrays(function_id)[slot];
                debug_assert!(len > 0);
                self.line(format!("%local{slot} = alloca [{len} x i64], align 8"));
                continue;
            }
            if self.word_snapshots.get(slot) == Some(&true) {
                // Keep raw bits separate from the tagged cleanup slot, which
                // stays at its initial zero and disappears during optimization.
                self.body
                    .stack_slot(format_args!("%snapshot{slot}"), "i64", Some("0"));
            }
            if self.byte_output_owners.get(slot) == Some(&Some(slot)) {
                self.body.stack_slot(
                    format_args!("%byte_window{slot}"),
                    "{ ptr, i64, i64 }",
                    None,
                );
            }
            // Parameters initialize exactly once below. ASan can relocate their
            // argument stores into its prologue, ahead of a default initializer.
            let initial = (!function.params.contains(&slot))
                .then(|| if self.word_frame { "0" } else { ty.initial() });
            self.body
                .stack_slot(format_args!("%local{slot}"), ty.llvm(), initial);
        }
        let parser_key = label_parser.map(|id| {
            format!(
                "ptr @{}, ptr %arg{}",
                self.output.function_name(id),
                function.params.len() - 1
            )
        });
        if let Some(key) = &parser_key {
            let cached = self.instruction(format!("call i64 @imre_label_lookup({key})"));
            let hit = self.instruction(format!("icmp ne i64 {cached}, 0"));
            let found = self.label();
            let miss = self.label();
            self.branch(&hit, &found, &miss);
            self.start(&found);
            let ty = function.returns.llvm();
            let value = if ty == "ptr" {
                self.instruction(format!("inttoptr i64 {cached} to ptr"))
            } else {
                cached
            };
            self.body.end(format!("ret {ty} {value}"));
            self.start(&miss);
        }
        for (i, &slot) in function.params.iter().enumerate() {
            let value = Value {
                ty: function.locals[slot],
                operand: format!("%arg{i}"),
                small_integer: false,
            };
            if !self.word_frame
                && !self.borrowed_params[slot]
                && !self.resource_types.contains(&value.ty)
            {
                self.retain(&value);
            }
            // Retains are infallible; every parameter is initialized before
            // body evaluation or any recoverable-error cleanup can begin.
            self.line(format!(
                "store {} {}, ptr %local{slot}",
                value.ty.llvm(),
                value.operand
            ));
            self.prepare_directory_frame(&value);
        }
        let command_flags = self.module.command_flags.as_ref();
        let ignore_env = command_flags.is_some_and(|flags| flags.ignore_environment);
        let startup_at = self.body.code.len();
        if entry {
            if self.active_frames {
                self.line("call void @active_start()");
            }
            self.line(format!(
                "call void @imre_native_config_init(i32 {}, i32 {})",
                u32::from(ignore_env),
                command_flags.map_or(-1, |flags| i32::from(flags.context_aware_warnings))
            ));
            self.line("call void @imre_record_error_init()");
            if self.draws_floats && !self.uses_threads && !self.has_extensions && !self.plain_native
            {
                self.line("call void @imre_random_single_thread()");
            }
            self.line(format!(
                "call void @imre_stdio_start(i32 {}, i32 {}, i32 {})",
                u32::from(ignore_env),
                command_flags
                    .and_then(|flags| flags.utf8_mode)
                    .map_or(-1, i32::from),
                u32::from(command_flags.is_some_and(|flags| flags.unbuffered)),
            ));
            let warnoptions = command_flags.map_or(&[][..], |flags| flags.warnoptions.as_slice());
            let options = if warnoptions.is_empty() {
                "null".to_owned()
            } else {
                let mut json =
                    serde_json::to_vec(warnoptions).expect("serializable Python -W options");
                json.push(0);
                format!("@{}", self.byte_array(json))
            };
            self.line(format!(
                "call void @imre_warning_options_init(i32 {}, ptr {options})",
                u32::from(ignore_env),
            ));
            self.line("call void @imre_init_literals()");
        }
        if entry && self.uses_cache_paths {
            self.line(format!(
                "call void @imre_cache_paths_init(i32 {})",
                u32::from(!ignore_env)
            ));
        }
        if entry && self.uses_linecache {
            self.line("call void @imre_linecache_init()");
        }
        if entry && self.uses_sys_argv {
            self.line("call void @imre_args_init(i32 %argc, ptr %argv)");
        }
        let leave_frame = match frame {
            Some(ir::SourceFrame::Module(name)) => Some(self.enter_frame(Some(name))),
            Some(ir::SourceFrame::Bounded) if self.active_frames => {
                self.line("call void @active_recursion_charge()");
                Some("call void @active_recursion_leave()")
            }
            Some(ir::SourceFrame::Depth | ir::SourceFrame::Bounded) => Some(self.enter_frame(None)),
            None => None,
        };
        if let Some(views) = self.list_call_plans.get(&function_id) {
            for &(_, slot) in views {
                self.fixed_int_lists[slot] = true;
                self.int_buffers.insert(
                    slot,
                    (format!("%view_data{slot}"), format!("%view_len{slot}")),
                );
            }
        }
        // A successful tagged walk has no heap integers to release. It
        // may skip local cleanup only if every owned slot is an integer.
        // Keep the common frame, result cache and return ABI below.
        let walk_exit = (!separate_exits
            && function.returns == Type::Int
            && cleanup_slots.iter().all(|&i| self.locals[i] == Type::Int))
        .then_some("walk.return");
        let walked = if self.word_frame {
            self.word_block(&function.body);
            false
        } else {
            self.emit_function(function, walk_exit)
        };
        if !self.body.terminated {
            self.jump(&self.return_exit.clone());
        }
        self.start(&self.return_exit.clone());
        let failed = if separate_exits {
            self.with_directory_frame(|out, frame| {
                out.line(format!("call void @imre_object_release(ptr {frame})"));
            });
            let returned = self.body.current.clone();
            let cleanup = self.label();
            self.jump(&cleanup);
            self.start(&self.body.error_target.clone());
            self.with_directory_frame(|out, frame| {
                for &slot in &directory_slots {
                    let value = out.borrow_slot(slot);
                    let pointer = out.optional_object_pointer(&value);
                    out.line(format!(
                        "call void @imre_error_frame_keep_directory(ptr {frame}, ptr {pointer})"
                    ));
                }
                out.line(format!(
                    "call void @imre_error_attach_directory_frame(ptr {frame})"
                ));
            });
            let raised = self.body.current.clone();
            self.jump(&cleanup);
            self.start(&cleanup);
            entry.then(|| {
                self.instruction(format!("phi i1 [false, %{returned}], [true, %{raised}]"))
            })
        } else {
            None
        };
        // Normal returns and errors share this cleanup. Only promoted
        // cursors own storage, independent of the original string's lifetime.
        for cursor in std::mem::take(&mut self.forward_cursors).into_values() {
            if let Some(cache) = cursor.scalars {
                let first = self.instruction(format!("load ptr, ptr {}", cache.first));
                let owned = self.instruction(format!("icmp ne ptr {first}, null"));
                self.when(&owned, |emitter| {
                    let end = emitter.instruction(format!("load ptr, ptr {}", cursor.end));
                    emitter.line(format!(
                        "call void @imre_release_scalars(ptr {first}, ptr {end})"
                    ));
                });
            }
        }
        for slot in cleanup_slots {
            let value = self.stored_slot(slot);
            self.reference(&value, "release");
        }
        if walked && let Some(exit) = walk_exit {
            self.jump(exit);
            self.start(exit);
        }
        if let Some(leave) = leave_frame {
            self.line(leave);
        }
        if let Some(failed) = failed {
            // A formatter can use module globals. Report before clearing them, and
            // defer interruption until cleanup has also released buffered files.
            let exit = self.instruction("alloca { i32, i1 }");
            let report = self.label();
            let cleanup = self.label();
            self.branch(&failed, &report, &cleanup);
            self.start(&report);
            self.line(format!("call void @imre_report_unhandled(ptr {exit})"));
            self.jump(&cleanup);
            self.start(&cleanup);
            if self.uses_threads {
                self.line("call void @imre_threads_shutdown()");
            }
            if self.has_extensions {
                let clear = self.label();
                let done = self.label();
                self.branch("%extension_owner", &clear, &done);
                self.start(&clear);
                self.line("call void @imre_extension_clear()");
                self.jump(&done);
                self.start(&done);
            }
            self.cleanup_globals();
            if self.uses_linecache {
                self.line("call void @imre_linecache_clear()");
            }
            if self.changes_stdout {
                self.line("call void @imre_sys_stdout_clear()");
            }
            if self.uses_builtins_last {
                self.line("call void @imre_builtins_clear()");
            }
            self.line("call void @imre_clear_literals()");
            if self.uses_sys_argv {
                self.line("call void @imre_args_clear()");
            }
            if self
                .module
                .class_metadata
                .iter()
                .any(|c| !c.traced_slots.is_empty())
                || self.module.types.has_function_lists()
                || self.module.types.has_recursive_lists()
            {
                self.line("call void @imre_record_collect_cycles(i1 true)");
            }
            let error_return = self.label();
            let flush = self.label();
            self.branch(&failed, &error_return, &flush);
            self.start(&error_return);
            let status = self.instruction(format!("call i32 @imre_finish_unhandled(ptr {exit})"));
            self.body.end(format!("ret i32 {status}"));
            // The program entry returns the stdio status after successful cleanup.
            self.start(&flush);
        } else {
            let ty = function.returns.llvm();
            let value = if function.returns == Type::None {
                "0".to_owned()
            } else {
                self.instruction(format!("load {ty}, ptr %function_return"))
            };
            if let Some(key) = &parser_key {
                let word = if ty == "ptr" {
                    self.instruction(format!("ptrtoint ptr {value} to i64"))
                } else {
                    value.clone()
                };
                self.line(format!("call void @imre_label_store({key}, i64 {word})"));
            }
            if stack_layout.is_some() {
                self.line(format!("store {ty} {value}, ptr %stack_frame"));
                self.body.end("ret void");
            } else {
                self.body.end(format!("ret {ty} {value}"));
            }
        }
        // Mapping calls transfer their output words before another call can reuse them.
        for name in ["%mapping_key_word", "%mapping_value_word"]
            .into_iter()
            .take(self.mapping_words)
        {
            self.body.entry_slot(name, "i64", None);
        }
        if entry {
            // Main is emitted last, including any sequence operations in its own body.
            let layout = if self.uses_sequence_layout {
                "@sequence_layout"
            } else {
                "null"
            };
            if self.has_extensions {
                self.body.code.insert_str(
                    startup_at,
                    "  %extension_owner = call i1 @imre_extension_enter()\n",
                );
            }
            self.body.code.insert_str(
                startup_at,
                &format!(
                    "  call void @imre_typed_start(i32 {}, ptr {layout})\n",
                    u32::from(self.uses_orig_argv),
                ),
            );
        }
        self.body.code.insert_str(allocas_at, &self.body.entry);
    }

    fn block(&mut self, statements: &[Statement]) {
        if self.word_frame {
            self.word_block(statements)
        } else {
            self.emit_block(statements)
        }
    }

    fn move_local(&mut self, target: usize, source: usize) {
        debug_assert_eq!(self.locals[target], self.locals[source]);
        if self.line_slots[target] {
            debug_assert!(self.line_slots[source]);
            self.copy_line(source, target);
        }
        let value = if self.borrowed_locals[source] {
            let value = self.borrow_slot(source);
            if self.borrowed_locals[target] {
                self.reset_borrowed(source);
                self.store_borrowed(target, &value);
                return;
            }
            self.retain(&value);
            self.reset_borrowed(source);
            value
        } else {
            self.take_slot(source)
        };
        self.store(target, &value);
    }

    /// A copy immediately followed by clearing its private source transfers one owner.
    fn move_cleared_local(&mut self, first: &Statement, second: &Statement) -> bool {
        if let Statement::Assign(target, value) = first
            && let ExprKind::Local(source) = value.kind
            && matches!(second, Statement::Clear(slot) if *slot == source)
            && *target != source
            && self.owns_slot(source)
            && self.owns_slot(*target)
        {
            self.move_local(*target, source);
            return true;
        }
        false
    }

    /// Combines two appends whose already-evaluated operands cannot change.
    /// Integer locals are immutable values, and append cannot replace its local
    /// receiver. Allocation exhaustion is fatal for both runtime entrypoints.
    fn append_pair(&mut self, first: &Statement, second: &Statement) -> bool {
        let (
            Statement::Expr(Expr {
                kind: ExprKind::Builtin(Builtin::Append, first),
                ..
            }),
            Statement::Expr(Expr {
                kind: ExprKind::Builtin(Builtin::Append, second),
                ..
            }),
        ) = (first, second)
        else {
            return false;
        };
        let ([receiver, first], [other, second]) = (first.as_slice(), second.as_slice()) else {
            return false;
        };
        let (ExprKind::Local(left), ExprKind::Local(right)) = (&receiver.kind, &other.kind) else {
            return false;
        };
        if left != right
            || receiver.ty != Type::ListInt
            || other.ty != Type::ListInt
            || !matches!(first.kind, ExprKind::Local(_))
            || !matches!(second.kind, ExprKind::Local(_))
            || first.ty != Type::Int
            || second.ty != Type::Int
        {
            return false;
        }
        let window = self.byte_output_window(receiver);
        let receiver = self.operand(receiver);
        let first = self.operand(first);
        let second = self.operand(second);
        if let Some(window) = window {
            self.append_private_bytes(window, &receiver.value, &first.value, Some(&second.value));
        } else if receiver.value.ty == Type::ByteOutput {
            self.runtime_call(
                &BYTE_OUTPUT_APPEND_PAIR,
                [&receiver.value, &first.value, &second.value],
            );
        } else {
            self.runtime_call(
                &LIST_APPEND_PAIR,
                [&receiver.value, &first.value, &second.value],
            );
        }
        for operand in [&receiver, &first, &second] {
            self.release_operand(operand);
        }
        true
    }

    /// Restarts a private UTF-8 cursor, caching the full view when a stable local
    /// owns its bytes across every iteration of the enclosing loop.
    fn assign_forward_cursor(&mut self, slot: usize, expression: &Expr, cursor: ForwardCursor) {
        let ForwardCursor {
            next,
            end,
            start,
            scalars,
            ..
        } = cursor;
        let restart = start.map(|cache| {
            let previous = self.instruction(format!("load ptr, ptr {cache}"));
            let missing = self.instruction(format!("icmp eq ptr {previous}, null"));
            let initialize = self.label();
            let ready = self.label();
            self.branch(&missing, &initialize, &ready);
            self.start(&initialize);
            (cache, ready)
        });
        let ExprKind::Builtin(Builtin::StringIter, args) = &expression.kind else {
            unreachable!("private forward cursor initialization")
        };
        let source = self.expr(&args[0]);
        let start = self.instruction(format!(
            "call ptr @imre_str_bounds(ptr {}, ptr {end})",
            source.operand
        ));
        if let Some((cache, ready)) = restart {
            self.line(format!("store ptr {start}, ptr {cache}"));
            self.release(&source);
            self.jump(&ready);
            self.start(&ready);
            let mut first = self.instruction(format!("load ptr, ptr {cache}"));
            if let Some(scalars) = scalars {
                // Only try conversion on restart after actually consuming the
                // whole input. Short prefixes and one-off loops allocate nothing.
                let prev = self.instruction(format!("load ptr, ptr {next}"));
                let last = self.instruction(format!("load ptr, ptr {end}"));
                let partial = self.instruction(format!("icmp ne ptr {prev}, {last}"));
                let tried = self.instruction(format!("load i1, ptr {}", scalars.tried));
                let skip = self.instruction(format!("or i1 {partial}, {tried}"));
                let promote = self.instruction(format!("xor i1 {skip}, true"));
                self.when(&promote, |emitter| {
                    let data = emitter.instruction(format!(
                        "call ptr @imre_decode_scalars(ptr {first}, ptr {end})"
                    ));
                    emitter.line(format!("store ptr {data}, ptr {}", scalars.first));
                    emitter.line(format!("store i1 true, ptr {}", scalars.tried));
                });
                let data = self.instruction(format!("load ptr, ptr {}", scalars.first));
                let owned = self.instruction(format!("icmp ne ptr {data}, null"));
                first = self.instruction(format!("select i1 {owned}, ptr {data}, ptr {first}"));
            }
            self.line(format!("store ptr {first}, ptr {next}"));
        } else {
            self.line(format!("store ptr {start}, ptr {next}"));
            self.store(slot, &source);
        }
    }

    fn if_facts(&mut self, test: &Expr, yes: &[Statement]) -> NativeIfFacts {
        let mut bounded = false;
        if crate::list_specialization::is_window_range_guard(test)
            && let [Statement::While(_, body, _)] = yes
        {
            crate::ir::walk_expressions(body, &mut |value| {
                bounded |= matches!(
                    value.kind,
                    ExprKind::Builtin(Builtin::GetBoundedInAppendWindow { .. }, _)
                );
            });
        }
        let small_slots = if bounded {
            self.ranges
                .checked_small_slots(yes, &self.locals, &self.small_locals)
        } else {
            Vec::new()
        };
        let previous_window = self.reserved_append_window.clone();
        let window = bounded
            .then(|| crate::list_specialization::reserved_append_window(yes))
            .flatten()
            .and_then(|(slot, cursor)| Some((slot, self.forward_cursors.get(&cursor)?.clone())))
            .map(|(slot, cursor)| {
                let tail = self.entry_alloca("i64");
                self.reserved_append_window = Some((slot, tail.clone()));
                (slot, cursor, tail)
            });
        NativeIfFacts {
            small_slots,
            guarded_lists: self.guarded_integer_lists.len(),
            previous_window,
            window,
        }
    }

    /// The fast loop needs tagged starting counters and room for the remaining appends.
    fn if_edges(
        &mut self,
        statement: &Statement,
        guard: &str,
        facts: &NativeIfFacts,
        yes: &str,
        no: &str,
    ) {
        self.reserved_append_window
            .clone_from(&facts.previous_window);
        let mut guard = guard.to_owned();
        let mut unknown = facts
            .small_slots
            .iter()
            .copied()
            .filter(|slot| !self.ranges.starts_small(statement, *slot))
            .collect::<Vec<_>>()
            .into_iter();
        if let Some(first) = unknown.next() {
            let mut words = self.borrow_slot(first).operand;
            for slot in unknown {
                let word = self.borrow_slot(slot).operand;
                words = self.instruction(format!("and i64 {words}, {word}"));
            }
            let tagged = self.instruction(format!("trunc i64 {words} to i1"));
            guard = self.instruction(format!("and i1 {guard}, {tagged}"));
        }
        if let Some((slot, cursor, _)) = &facts.window {
            let check = self.label();
            self.branch(&guard, &check, no);
            self.start(&check);
            let bytes = self.remaining_cursor_bytes(cursor);
            let list = self.borrow_slot(*slot).operand;
            let window = self.append_window(*slot);
            let success = self.instruction(format!(
                "call i32 @imre_list_try_open_append_window(ptr {list}, i64 {bytes}, ptr {window})"
            ));
            guard = self.instruction(format!("icmp ne i32 {success}, 0"));
        }
        self.branch(&guard, yes, no);
    }

    fn enter_if_body(&mut self, test: &Expr, facts: &NativeIfFacts) {
        if let Some((slot, _, tail)) = &facts.window {
            self.reserved_append_window = Some((*slot, tail.clone()));
            // Opening the reserved window proves the list has an immediate tail.
            let window = self.append_window(*slot);
            let cursor = self.instruction(format!(
                "getelementptr [3 x ptr], ptr {window}, i32 0, i32 1"
            ));
            let next = self.instruction(format!("load ptr, ptr {cursor}"));
            let last = self.instruction(format!("getelementptr i64, ptr {next}, i64 -1"));
            let word = self.instruction(format!("load i64, ptr {last}"));
            self.line(format!("store i64 {word}, ptr {tail}"));
        }
        self.borrow_guarded_integer_lists(test);
        for &slot in &facts.small_slots {
            self.small_locals[slot] = true;
        }
    }

    fn leave_if_body(&mut self, facts: &NativeIfFacts) {
        self.reserved_append_window
            .clone_from(&facts.previous_window);
        for &slot in &facts.small_slots {
            self.small_locals[slot] = false;
        }
        self.guarded_integer_lists.truncate(facts.guarded_lists);
    }

    fn byte_array(&mut self, bytes: Vec<u8>) -> String {
        let id = self.strings.len();
        self.strings.push(bytes);
        self.output.add_string();
        self.output.string_name(id, "str")
    }

    /// Source strings are immutable raw bytes in the same LLVM unit as their call.
    fn frame_string(&mut self, value: &str) -> String {
        let unit = self.output.current;
        if let Some(name) = self
            .frame_strings
            .get(&unit)
            .and_then(|strings| strings.get(value))
        {
            return name.clone();
        }
        let name = self.byte_array(value.as_bytes().to_vec());
        self.frame_strings
            .entry(unit)
            .or_default()
            .insert(value.to_owned(), name.clone());
        name
    }

    /// Build a builtin or named exception from its optional message.
    fn exception_value(&mut self, kind: u32, message: Option<&Expr>) -> Value {
        let message = message.map(|message| self.operand(message));
        let pointer = message
            .as_ref()
            .map_or("null", |message| message.value.operand.as_str());
        let call = if kind >= 256 {
            let descriptor = self.output.global_ref(format!("exception_type_{kind}"));
            format!("call ptr @imre_named_exception_new(ptr @{descriptor}, ptr {pointer})")
        } else {
            format!("call ptr @imre_exception_new(i32 {kind}, ptr {pointer})")
        };
        let value = Value {
            ty: Type::Exception,
            operand: self.instruction(call),
            small_integer: false,
        };
        if let Some(message) = &message {
            self.release_operand(message);
        }
        value
    }

    fn exception_frame(&mut self, exception: &str, origin: &ir::FixedOrigin) -> String {
        let file = self.frame_string(&origin.frame.filename);
        let name = self.frame_string(&origin.frame.function);
        let [start, split, end] = origin.span.unwrap_or_default();
        format!(
            "call ptr @imre_exception_at_frame(ptr {exception}, ptr @{file}, i64 {}, ptr @{name}, i64 {}, i32 {}, i32 {start}, i32 {split}, i32 {end})",
            origin.frame.filename.len(),
            origin.frame.function.len(),
            origin.line,
        )
    }

    /// Produces an owned result; its consumer must transfer or release that ownership.
    fn expr(&mut self, expression: &Expr) -> Value {
        let mut value = if self.can_borrow_projection(expression) {
            let value = self.borrow_projection(expression);
            self.retain(&value);
            value
        } else {
            self.emit_value(expression)
        };
        value.small_integer |= self.ranges.integer(expression).is_some();
        self.owned(value)
    }

    /// When all other parts are empty, Python returns this literal itself.
    fn concat_needs_literal_handle(&self, value: &str) -> bool {
        !self.unobserved_identity || value.len() > INLINE_CONCAT_LITERAL
    }

    /// Transfers an overwritten string only after every suffix has evaluated.
    /// The local remains rooted on all RHS error paths. Expression-rebound
    /// locals use the ordinary path, since their first value may differ from
    /// the slot's value after a later `:=`. Runtime uniqueness checks preserve
    /// aliases, including suffixes that borrow the overwritten string itself.
    fn concat_assign(&mut self, slot: usize, expression: &Expr) -> bool {
        if self.locals[slot] != Type::Str
            || self.expression_rebound[slot]
            || !expression.is_string_concat()
        {
            return false;
        }
        let expressions = concat_leaves(self, expression);
        if !matches!(expressions[0].kind, ExprKind::Local(source) if source == slot) {
            return false;
        }
        let disjoint = expressions[1..].iter().all(|expression| {
            matches!(
                expression.kind,
                ExprKind::Str(_) | ExprKind::Builtin(Builtin::StringGet, _)
            )
        });
        let (scratch, count, owners) = self.concat_parts(expressions[1..].to_vec());
        // Each append consumes the slot's reference only on success. A failed
        // reserve leaves the original owner available to handlers and cleanup.
        let left = self.borrow_slot(slot);
        let instruction = if let [_, suffix] = expressions.as_slice()
            && let ExprKind::Str(value) = &suffix.kind
            && self.concat_needs_literal_handle(value)
        {
            let id = self.intern_literal(value.as_bytes(), Type::Str);
            let root = self.output.literal_ref(id);
            let bytes = self.output.string_name(id, "str");
            let bytes = self.output.used(self.output.string_owner(id), bytes);
            format!(
                "call ptr @imre_str_append_literal_owned(ptr {}, ptr @{root}, ptr @{bytes}, i64 {})",
                left.operand,
                value.len()
            )
        } else if count == 1 && disjoint {
            // Literals live in static storage; indexed characters were copied
            // into unique scratch (or point to an immutable ASCII literal).
            // Neither can overlap the runtime allocation being consumed.
            let data = self.instruction(format!("load ptr, ptr {scratch}"));
            let length_slot = self.instruction(format!(
                "getelementptr inbounds {{ ptr, i64 }}, ptr {scratch}, i64 0, i32 1"
            ));
            let length = self.instruction(format!("load i64, ptr {length_slot}"));
            format!(
                "call ptr @imre_str_append_utf8_owned(ptr {}, ptr {data}, i64 {length})",
                left.operand
            )
        } else {
            format!(
                "call ptr @imre_str_concat_parts_owned(ptr {}, ptr {scratch}, i64 {count})",
                left.operand
            )
        };
        let result = self.checked_pointer(instruction);
        self.line(format!("store ptr {result}, ptr %local{slot}"));
        for owner in &owners {
            self.release_operand(owner);
        }
        true
    }

    /// The prefix and suffix are immutable literals. Only transfer a computed value,
    /// leaving slot/projection borrows and specialized format fragments alone.
    fn surround_literal(&mut self, prefix: &str, middle: &Expr, suffix: &str) -> Option<Value> {
        // Default f-string formatting of an exact str is an identity operation.
        let middle = match &middle.kind {
            ExprKind::Builtin(Builtin::FormatField(_), args) if args.len() == 1 => &args[0],
            _ => middle,
        };
        if !self.unobserved_identity
            || middle.ty != Type::Str
            || !matches!(
                middle.kind,
                ExprKind::Call(..)
                    | ExprKind::Invoke { .. }
                    | ExprKind::Scope { .. }
                    | ExprKind::Binary(..)
                    | ExprKind::Builtin(Builtin::StringJoin | Builtin::JoinBufferFinish, _)
            )
        {
            return None;
        }
        let middle = self.expr(middle);
        let after = self.byte_array(suffix.as_bytes().to_vec());
        let instruction = if prefix.is_empty() {
            format!(
                "call ptr @imre_str_append_utf8_owned(ptr {}, ptr @{after}, i64 {})",
                middle.operand,
                suffix.len()
            )
        } else {
            let before = self.byte_array(prefix.as_bytes().to_vec());
            format!(
                "call ptr @imre_str_surround_owned(ptr {}, ptr @{before}, i64 {}, ptr @{after}, i64 {})",
                middle.operand,
                prefix.len(),
                suffix.len()
            )
        };
        // On failure the original owner remains live for error-path cleanup.
        let operand = self.checked_pointer(instruction);
        self.forget(&middle);
        Some(self.owned(Value {
            ty: Type::Str,
            operand,
            small_integer: false,
        }))
    }

    /// Fuses only exact immutable string concatenation. Leaves are evaluated in
    /// source order and computed values stay owned across later mutation/errors;
    /// literal spans need no runtime string owner. Exact str(Int) conversions
    /// still run at their source position, using stack bytes or an owned BigInt
    /// string. The completed result is published only after allocation succeeds.
    /// Unique entry-block scratch avoids loop stack growth and nested overwrite.
    fn concat(&mut self, expressions: Vec<&Expr>) -> Value {
        let wrapped = match expressions.as_slice() {
            [middle, end] if let ExprKind::Str(suffix) = &end.kind => {
                self.surround_literal("", middle, suffix)
            }
            [start, middle] if let ExprKind::Str(prefix) = &start.kind => {
                self.surround_literal(prefix, middle, "")
            }
            [start, middle, end]
                if let (ExprKind::Str(prefix), ExprKind::Str(suffix)) =
                    (&start.kind, &end.kind) =>
            {
                self.surround_literal(prefix, middle, suffix)
            }
            _ => None,
        };
        if let Some(result) = wrapped {
            return result;
        }
        if let [left, right] = expressions.as_slice()
            && !matches!(left.kind, ExprKind::Str(_))
            && !matches!(right.kind, ExprKind::Str(_))
            && !matches!(left.kind, ExprKind::Builtin(Builtin::StringGet, _))
            && !matches!(right.kind, ExprKind::Builtin(Builtin::StringGet, _))
            && integer_string_argument(left).is_none()
            && integer_string_argument(right).is_none()
        {
            let left = self.operand(left);
            let right = self.operand(right);
            let result = self.call("imre_str_concat", Type::Str, &[&left.value, &right.value]);
            self.release_operand(&left);
            self.release_operand(&right);
            return result;
        }

        let (scratch, count, owners) = self.concat_parts(expressions);
        self.finish_concat(scratch, count, owners)
    }

    fn finish_concat(&mut self, scratch: String, count: usize, owners: Vec<Operand>) -> Value {
        let value = Value {
            ty: Type::Str,
            operand: self.checked_pointer(format!(
                "call ptr @imre_str_concat_parts(ptr {scratch}, i64 {count})"
            )),
            small_integer: false,
        };
        let value = self.owned(value);
        for owner in &owners {
            self.release_operand(owner);
        }
        value
    }

    fn part_slot(&mut self, scratch: &str, index: usize) -> String {
        self.instruction(format!(
            "getelementptr inbounds {{ ptr, i64 }}, ptr {scratch}, i64 {index}"
        ))
    }

    /// Evaluates and roots ordered leaves before their consumer runs. Returned
    /// owners must survive the consumer's error check; all borrowed byte spans
    /// reside in immutable literals or unique entry-block formatting scratch.
    fn concat_parts(&mut self, expressions: Vec<&Expr>) -> (String, usize, Vec<Operand>) {
        // Adjacent proved ASCII lookups can share one byte span. Capture each
        // character at its original evaluation point before evaluating the next.
        let groups = expressions
            .chunk_by(|left, right| {
                self.ascii_index_literal(left).is_some()
                    && self.ascii_index_literal(right).is_some()
            })
            .collect::<Vec<_>>();
        let count = groups.len();
        let scratch = self.entry_alloca(format!("[{count} x {{ ptr, i64 }}]"));
        let mut owners = Vec::new();
        for (index, group) in groups.into_iter().enumerate() {
            let part = self.part_slot(&scratch, index);
            if group.len() > 1 {
                let buffer = self.entry_alloca(format!("[{} x i8]", group.len()));
                for (offset, expression) in group.iter().enumerate() {
                    let data = self.literal_index_data(expression).unwrap();
                    let byte = self.instruction(format!("load i8, ptr {data}"));
                    let destination = self.instruction(format!(
                        "getelementptr inbounds i8, ptr {buffer}, i64 {offset}"
                    ));
                    self.line(format!("store i8 {byte}, ptr {destination}"));
                }
                self.store_string_part(&part, &buffer, &group.len().to_string());
                continue;
            }
            let expression = group[0];
            if let ExprKind::Builtin(op @ Builtin::SplitRowPart(_), args) = &expression.kind {
                let ExprKind::Local(slot) = args[0].kind else {
                    unreachable!()
                };
                let index = self.operand(&args[1]);
                let status = self.instruction(format!(
                    "call i32 @imre_row_part(ptr %text_fields{slot}, i64 {}, ptr {part})",
                    index.value.operand
                ));
                let failed = self.instruction(format!("icmp eq i32 {status}, 0"));
                self.at_builtin_origin(op, |e| e.check_failed(&failed));
                self.release_operand(&index);
                continue;
            }
            if let ExprKind::Builtin(Builtin::SplitTextGap(left, right), args) = &expression.kind {
                let ExprKind::Local(slot) = args[0].kind else {
                    unreachable!()
                };
                let source = self.operand(&args[0]);
                self.line(format!(
                    "call void @imre_str_field_gap(ptr {}, ptr %text_fields{slot}, i32 {left}, i32 {right}, ptr {part})",
                    source.value.operand
                ));
                owners.push(source);
                continue;
            }
            if let ExprKind::Builtin(Builtin::StringGet, args) = &expression.kind {
                if let Some(data) = self.literal_index_data(expression) {
                    self.store_string_part(&part, &data, "1");
                    continue;
                }
                let source = self.operand(&args[0]);
                let at = self.operand(&args[1]);
                let buffer = self.entry_alloca("[4 x i8]");
                let status = self.instruction(format!(
                    "call i32 @imre_str_get_part(ptr {}, i64 {}, ptr {buffer}, ptr {part})",
                    source.value.operand, at.value.operand
                ));
                let failed = self.instruction(format!("icmp eq i32 {status}, 0"));
                self.check_failed(&failed);
                self.release_operand(&source);
                self.release_operand(&at);
                continue;
            }
            if let Some((format, integer)) = integer_string_argument(expression) {
                let integer = self.operand(integer);
                owners.extend(self.at_builtin_origin(format, |e| {
                    e.write_integer_part(&integer.value, format, &part)
                }));
                self.release_operand(&integer);
                continue;
            }
            let (data, length) = if let ExprKind::Str(value) = &expression.kind {
                if !self.concat_needs_literal_handle(value) {
                    let name = self.byte_array(value.as_bytes().to_vec());
                    (format!("@{name}"), value.len().to_string())
                } else {
                    let id = self.intern_literal(value.as_bytes(), Type::Str);
                    let root = self.output.literal_ref(id);
                    (
                        self.instruction(format!("load ptr, ptr @{root}")),
                        "-1".into(),
                    )
                }
            } else {
                let operand = self.operand(expression);
                let data = operand.value.operand.clone();
                owners.push(operand);
                (data, "-1".to_owned())
            };
            self.store_string_part(&part, &data, &length);
        }
        (scratch, count, owners)
    }

    fn write_integer_part(
        &mut self,
        integer: &Value,
        format: &Builtin,
        part: &str,
    ) -> Option<Operand> {
        let buffer = self.entry_alloca("[40 x i8]");
        let (style, flags) = if let Builtin::HexFormat { width, .. } = format {
            ("hex", format!("i32 {width}, i32 {}, ", format.hex_flags()))
        } else {
            ("str", String::new())
        };
        let owner = self.instruction(format!(
            "call ptr @imre_int_{style}_part_into(i64 {}, {flags}ptr {buffer}, ptr {part})",
            integer.operand
        ));
        if integer.small_integer {
            return None;
        }
        self.check_integer_conversion(&owner);
        Some(Operand {
            value: self.owned(Value {
                ty: Type::Str,
                operand: owner,
                small_integer: false,
            }),
            ownership: Ownership::Owned,
        })
    }

    /// Address one denotes a conversion error. Null is valid for borrowed digits.
    fn check_integer_conversion(&mut self, result: &str) {
        let failed = self.instruction(format!("icmp eq ptr {result}, inttoptr (i64 1 to ptr)"));
        self.check_failed(&failed);
    }

    /// A bounded index into an immutable ASCII literal names one UTF-8 byte.
    /// Fixed module bindings qualify only when initialized by that literal;
    /// checking has already rejected reads before initialization and rebinding.
    /// Unknown or invalid indices retain the ordinary checked Unicode path.
    fn ascii_index_literal<'a>(&'a self, expression: &'a Expr) -> Option<&'a str> {
        let ExprKind::Builtin(Builtin::StringGet, args) = &expression.kind else {
            return None;
        };
        let range = self.ranges.integer(&args[1])?;
        let text = match &args[0].kind {
            ExprKind::Str(text) => Some(text.as_str()),
            ExprKind::Builtin(Builtin::GlobalGet(slot), _) => {
                self.literal_globals[*slot].as_deref()
            }
            _ => None,
        };
        text.filter(|text| text.is_ascii() && range.min >= 0 && (range.max as usize) < text.len())
    }

    /// Evaluates the index and returns a static one-byte UTF-8 span only when
    /// literal identity and bounds were proved. Index effects retain their order.
    fn literal_index_data(&mut self, expression: &Expr) -> Option<String> {
        let bytes = self.ascii_index_literal(expression)?.as_bytes().to_vec();
        let ExprKind::Builtin(Builtin::StringGet, args) = &expression.kind else {
            unreachable!();
        };
        let index = self.operand(&args[1]);
        let index_value = self.instruction(format!("ashr i64 {}, 1", index.value.operand));
        let name = self.byte_array(bytes);
        let data = self.instruction(format!(
            "getelementptr inbounds i8, ptr @{name}, i64 {index_value}"
        ));
        self.release_operand(&index);
        Some(data)
    }

    /// Writes the shared raw-span/owned-handle descriptor consumed by builders.
    /// Length −1 denotes a string handle. Other lengths describe raw UTF-8 spans.
    fn store_string_part(&mut self, part: &str, data: &str, length: &str) {
        let data_slot = self.instruction(format!(
            "getelementptr inbounds {{ ptr, i64 }}, ptr {part}, i64 0, i32 0"
        ));
        self.line(format!("store ptr {data}, ptr {data_slot}"));
        let length_slot = self.instruction(format!(
            "getelementptr inbounds {{ ptr, i64 }}, ptr {part}, i64 0, i32 1"
        ));
        self.line(format!("store i64 {length}, ptr {length_slot}"));
    }

    /// A discarded write result needs no Unicode character count. The runtime
    /// still performs the same state checks and one write, with pending clear
    /// on entry. Exact concat parts are fully assembled before file-state checks;
    /// receiver and fragment roots survive until the status has been checked.
    fn write_discard(&mut self, args: &[Expr]) {
        let receiver = self.operand(&args[0]);
        let (status, owners) = if args[1].is_string_concat() {
            let (scratch, count, owners) = self.concat_parts(concat_leaves(self, &args[1]));
            let status = self.instruction(format!(
                "call i32 @imre_text_write_parts(ptr {}, ptr {scratch}, i64 {count})",
                receiver.value.operand
            ));
            (status, owners)
        } else {
            let text = self.operand(&args[1]);
            let status = self.instruction(format!(
                "call i32 @imre_text_write_discard(ptr {}, ptr {})",
                receiver.value.operand, text.value.operand
            ));
            (status, vec![text])
        };
        let failed = self.instruction(format!("icmp eq i32 {status}, 0"));
        self.check_failed(&failed);
        for owner in &owners {
            self.release_operand(owner);
        }
        self.release_operand(&receiver);
    }

    fn binary(&mut self, op: Binary, left: &Value, right: &Value) -> Value {
        if op == Binary::Divide && left.ty.is_path() {
            let name = if right.ty.is_path() {
                "imre_path_join_object"
            } else {
                "imre_path_join"
            };
            return self.call(name, left.ty, &[left, right]);
        }
        if left.ty == Type::Float || right.ty == Type::Float {
            let left = self.promote_int_to_float(left);
            let right = self.promote_int_to_float(right);
            let operand = match op {
                Binary::Add | Binary::Subtract | Binary::Multiply => {
                    self.body
                        .float_arithmetic(op, &left.operand, &right.operand)
                }
                Binary::Divide if !self.plain_native => {
                    self.float_divide(&left.operand, &right.operand)
                }
                Binary::Divide | Binary::FloorDivide | Binary::Modulo => {
                    let operation = match op {
                        Binary::Divide => 0,
                        Binary::FloorDivide => 1,
                        Binary::Modulo => 2,
                        _ => unreachable!(),
                    };
                    self.checked_instruction(format!(
                        "call double @imre_float_divide(double {}, double {}, i32 {operation})",
                        left.operand, right.operand
                    ))
                }
                Binary::Wrap64(_)
                | Binary::Power
                | Binary::MatrixMultiply
                | Binary::BitAnd
                | Binary::BitOr
                | Binary::BitXor
                | Binary::LeftShift
                | Binary::RightShift => {
                    unreachable!("float arithmetic was checked")
                }
            };
            return Value {
                ty: Type::Float,
                operand,
                small_integer: false,
            };
        }
        match op {
            Binary::Wrap64(_) => self.word_binary(op, left, right),
            Binary::Modulo
            | Binary::RightShift
            | Binary::BitAnd
            | Binary::BitOr
            | Binary::BitXor
                if self.module.policy.wraps_integers()
                    && left.ty == Type::Int
                    && right.ty == Type::Int =>
            {
                self.word_binary(op, left, right)
            }
            Binary::Power | Binary::MatrixMultiply => {
                unreachable!("fixed operator was checked")
            }
            Binary::Add if matches!(left.ty, Type::Str | Type::Bytes) && left.ty == right.ty => {
                self.call(
                    if left.ty == Type::Bytes {
                        "imre_bytes_concat"
                    } else {
                        "imre_str_concat"
                    },
                    left.ty,
                    &[left, right],
                )
            }
            Binary::Add
                if matches!(left.ty, Type::Optional(_) | Type::None)
                    || matches!(right.ty, Type::Optional(_) | Type::None) =>
            {
                let left = self.word(left);
                let right = self.word(right);
                let operand = self.checked_pointer(format!(
                    "call ptr @imre_optional_str_concat(i64 {left}, i64 {right})"
                ));
                self.owned(Value {
                    ty: Type::Str,
                    operand,
                    small_integer: false,
                })
            }
            Binary::Add if let Some(element) = self.module.types.element(left.ty) => {
                self.concat_lists(left, right, element)
            }
            Binary::Multiply if let Some(sequence) = Type::repeated_sequence(left.ty, right.ty) => {
                let (value, count) = if sequence == left.ty {
                    (left, right)
                } else {
                    (right, left)
                };
                let name = match sequence {
                    Type::Str => "imre_str_repeat",
                    Type::Bytes => "imre_bytes_repeat",
                    Type::ListInt => "imre_list_repeat",
                    _ => "imre_seq_repeat",
                };
                self.call(name, sequence, &[value, count])
            }
            Binary::Add
            | Binary::Subtract
            | Binary::Multiply
            | Binary::FloorDivide
            | Binary::Modulo
            | Binary::RightShift => self.integer_word(op, &left.operand, &right.operand),
            Binary::Divide => self.call("imre_int_true_divide", Type::Float, &[left, right]),
            Binary::BitAnd => self.call("int_and", Type::Int, &[left, right]),
            Binary::BitOr => self.call("int_or", Type::Int, &[left, right]),
            Binary::BitXor => self.call("int_xor", Type::Int, &[left, right]),
            Binary::LeftShift => self.call("int_lshift", Type::Int, &[left, right]),
        }
    }

    /// Use the evaluated operands when the checked result and both inputs fit
    /// immediate integers. The same bounds select the instruction and its operands.
    fn bounded_binary(
        &mut self,
        op: Binary,
        expression: &Expr,
        (left, a): (&Expr, &Value),
        (right, b): (&Expr, &Value),
    ) -> Option<Value> {
        self.ranges.integer(expression)?;
        let left = self.ranges.integer(left)?;
        let right = self.ranges.integer(right)?;
        let adjust_floor = match op {
            Binary::Add
            | Binary::Subtract
            | Binary::Multiply
            | Binary::BitAnd
            | Binary::BitOr
            | Binary::BitXor => false,
            Binary::LeftShift | Binary::RightShift if right.min >= 0 && right.max < 63 => false,
            Binary::FloorDivide | Binary::Modulo if right.min > 0 || right.max < 0 => {
                !((left.min >= 0 && right.min > 0) || (left.max <= 0 && right.max < 0))
            }
            _ => return None,
        };
        Some(self.small_binary(op, a, b, adjust_floor, Some((left, right))))
    }

    /// Emits arithmetic only after range analysis proves every value fits the
    /// immediate representation and division cannot encounter zero. The result
    /// stays tagged, preserving the ordinary calling and ownership convention.
    /// Both the result and twice the result fit signed i64, so `nsw` is valid
    /// for the arithmetic and encoding shift. This lets LLVM remove redundant
    /// decode/encode round trips without imposing preconditions on Python code.
    fn small_binary(
        &mut self,
        op: Binary,
        left: &Value,
        right: &Value,
        adjust_floor: bool,
        bounds: Option<(IntRange, IntRange)>,
    ) -> Value {
        debug_assert!(left.small_integer && right.small_integer);
        if matches!(op, Binary::Add | Binary::Subtract) {
            return self
                .body
                .integer_arithmetic(op, &left.operand, &right.operand, true);
        }
        let widening = matches!(op, Binary::Multiply) && self.active_subtotal().is_some();
        let mut decode = |operand: &Value, bound: Option<IntRange>| {
            let raw = self.instruction(format!("ashr i64 {}, 1", operand.operand));
            if widening && bound.is_some_and(IntRange::fits_u32) {
                self.instruction(format!("and i64 {raw}, {}", u32::MAX))
            } else {
                raw
            }
        };
        let left = decode(left, bounds.map(|(left, _)| left));
        let right = decode(right, bounds.map(|(_, right)| right));
        let right_constant = bounds
            .map(|(_, right)| right)
            .filter(|right| right.min == right.max)
            .map(|right| right.min);
        let result = match op {
            Binary::Multiply => self.instruction(format!("mul nsw i64 {left}, {right}")),
            Binary::FloorDivide | Binary::Modulo
                if let Some(mask) = right_constant.and_then(remainder_mask) =>
            {
                if matches!(op, Binary::FloorDivide) {
                    // Arithmetic shift already rounds toward negative infinity.
                    self.instruction(format!("ashr i64 {left}, {}", (mask + 1).trailing_zeros()))
                } else {
                    self.body.masked_remainder(&left, mask)
                }
            }
            Binary::FloorDivide | Binary::Modulo
                if bounds.is_some_and(|(left, right)| {
                    left.min >= 0 && right.min > 0 && left.max < 2 * right.min
                }) =>
            {
                // A nonnegative numerator below twice a positive divisor has
                // quotient zero or one. Both operands were still evaluated,
                // and their small-integer bounds make the subtraction exact.
                let at_least = self.instruction(format!("icmp uge i64 {left}, {right}"));
                if matches!(op, Binary::FloorDivide) {
                    self.instruction(format!("zext i1 {at_least} to i64"))
                } else {
                    let subtract =
                        self.instruction(format!("select i1 {at_least}, i64 {right}, i64 0"));
                    self.instruction(format!("sub nsw i64 {left}, {subtract}"))
                }
            }
            Binary::FloorDivide | Binary::Modulo => self.body.small_division(
                op,
                &left,
                &right,
                adjust_floor,
                bounds.map(|(_, rhs)| rhs),
            ),
            Binary::BitAnd
            | Binary::BitOr
            | Binary::BitXor
            | Binary::LeftShift
            | Binary::RightShift => {
                let instruction = match op {
                    Binary::BitAnd => "and",
                    Binary::BitOr => "or",
                    Binary::BitXor => "xor",
                    Binary::LeftShift => "shl nsw",
                    Binary::RightShift => "ashr",
                    _ => unreachable!(),
                };
                self.instruction(format!("{instruction} i64 {left}, {right}"))
            }
            Binary::Add
            | Binary::Subtract
            | Binary::Power
            | Binary::MatrixMultiply
            | Binary::Wrap64(_)
            | Binary::Divide => {
                unreachable!("only proved integer arithmetic")
            }
        };
        self.tag_small(&result)
    }

    fn tag_small(&mut self, raw: &str) -> Value {
        let shifted = self.instruction(format!("shl nsw i64 {raw}, 1"));
        Value {
            ty: Type::Int,
            operand: self.instruction(format!("or i64 {shifted}, 1")),
            small_integer: true,
        }
    }

    /// Counts the bits of a tagged magnitude, falling back to arbitrary precision for a pointer.
    fn integer_bit_query(&mut self, value: &Value, count_ones: bool) -> Value {
        if value.small_integer {
            return self.small_integer_bit_query(value, count_ones);
        }
        let tagged = self.instruction(format!("trunc i64 {} to i1", value.operand));
        let (small, wide, done) = (self.label(), self.label(), self.label());
        self.branch(&tagged, &small, &wide);
        self.start(&small);
        let immediate = self.small_integer_bit_query(value, count_ones);
        self.jump(&done);
        self.start(&wide);
        let symbol = if count_ones {
            "imre_int_bit_count"
        } else {
            "imre_int_bit_length"
        };
        let generic = self.call(symbol, Type::Int, &[value]);
        self.forget(&generic);
        let wide_exit = self.body.current.clone();
        self.jump(&done);
        self.start(&done);
        let operand = self.instruction(format!(
            "phi i64 [{}, %{small}], [{}, %{wide_exit}]",
            immediate.operand, generic.operand
        ));
        self.owned(Value {
            ty: Type::Int,
            operand,
            small_integer: false,
        })
    }

    /// The signed 63-bit payload has a representable absolute value even at its lower bound.
    fn small_integer_bit_query(&mut self, value: &Value, count_ones: bool) -> Value {
        let raw = self.instruction(format!("ashr i64 {}, 1", value.operand));
        let magnitude = self.instruction(format!("call i64 @llvm.abs.i64(i64 {raw}, i1 true)"));
        let bits = if count_ones {
            self.instruction(format!("call i64 @llvm.ctpop.i64(i64 {magnitude})"))
        } else {
            let zeros = self.instruction(format!(
                "call i64 @llvm.ctlz.i64(i64 {magnitude}, i1 false)"
            ));
            self.instruction(format!("sub nuw nsw i64 64, {zeros}"))
        };
        self.tag_small(&bits)
    }

    /// The table holds tagged results for 0!..20!. For uncertain inputs,
    /// test the tag and range before forming an inbounds pointer. The slow
    /// branch keeps arbitrary precision and Python's exceptions.
    fn factorial(&mut self, expression: &Expr, value: &Value) -> Value {
        let range = self.ranges.integer(expression);
        if let Some(n) = range {
            if n.min >= 0 && n.max <= 20 {
                if n.min == n.max {
                    return small((2..=n.min).product());
                }
                return self.table_factorial(value);
            }
            if n.max < 0 || n.min > 20 {
                return self.call("imre_math_factorial", Type::Int, &[value]);
            }
        }
        if self.plain_native {
            return self.call("imre_math_factorial", Type::Int, &[value]);
        }
        let result = self.select_value(
            |code, yes, no| {
                let within = code.instruction(format!("icmp ule i64 {}, 41", value.operand));
                let tagged = code.instruction(format!("trunc i64 {} to i1", value.operand));
                let valid = code.instruction(format!("and i1 {within}, {tagged}"));
                code.branch(&valid, yes, no);
            },
            |code| code.table_factorial(value),
            |code| code.call("imre_math_factorial", Type::Int, &[value]),
        );
        self.owned(result)
    }

    fn table_factorial(&mut self, value: &Value) -> Value {
        self.output.local_helper(
            "imre_small_factorials",
            include_str!("llvm/small_factorials.ll"),
        );
        let index = self.instruction(format!("lshr i64 {}, 1", value.operand));
        let slot = self.instruction(format!(
            "getelementptr inbounds [21 x i64], ptr @imre_small_factorials, i64 0, i64 {index}"
        ));
        Value {
            ty: Type::Int,
            operand: self.instruction(format!("load i64, ptr {slot}, align 8")),
            small_integer: true,
        }
    }

    /// Lower a fixed-order selection when its product fits a word and its result fits a tagged integer.
    fn bounded_selection(
        &mut self,
        builtin: &Builtin,
        expressions: &[Expr],
        args: &[Operand],
    ) -> Option<Value> {
        let n = self.ranges.integer(&expressions[0])?;
        let order = self.ranges.integer(&expressions[1])?;
        // Bound the unrolled product. Unknown signs or orders use the checked runtime.
        if n.min < 0 || order.min != order.max || !(0..=8).contains(&order.min) {
            return None;
        }
        let k = order.min;
        if n.max < k {
            return Some(small(0));
        }
        match k {
            0 => return Some(small(1)),
            1 => return Some(args[0].value.clone()),
            _ => {}
        }
        let denominator = if matches!(builtin, Builtin::MathComb) {
            (2..=k).product::<i64>()
        } else {
            1
        };
        let upper = (0..k).try_fold(1_i64, |product, i| product.checked_mul(n.max - i))?;
        let largest_result = upper / denominator;
        if largest_result >= 1_i64 << 62 {
            return None;
        }
        // For n < k one factor is zero before any later negative factors are multiplied.
        if n.min == n.max {
            return Some(small(largest_result));
        }
        let raw = self.instruction(format!("ashr i64 {}, 1", args[0].value.operand));
        let mut product = raw.clone();
        for offset in 1..k {
            let factor = self.instruction(format!("sub nsw i64 {raw}, {offset}"));
            product = self.instruction(format!("mul nsw i64 {product}, {factor}"));
        }
        let result = if denominator == 1 {
            product
        } else {
            self.instruction(format!("udiv exact i64 {product}, {denominator}"))
        };
        Some(self.tag_small(&result))
    }

    /// Check the tags once for a short chain of integer comparisons.
    fn integer_extremum(&mut self, minimum: bool, args: &[Operand]) -> Value {
        let order = if minimum {
            Compare::Less
        } else {
            Compare::Greater
        };
        let mut unknown = args.iter().filter(|arg| !arg.value.small_integer);
        // Each version emits the full comparison chain. Bound its code size.
        let Some(first) = unknown.next().filter(|_| (3..=8).contains(&args.len())) else {
            return self.select_integer_extremum(order, args, false);
        };
        let mut bits = first.value.operand.clone();
        for arg in unknown {
            bits = self.instruction(format!("and i64 {bits}, {}", arg.value.operand));
        }
        let immediate = self.instruction(format!("trunc i64 {bits} to i1"));
        let (fast, slow, done) = (self.label(), self.label(), self.label());
        self.branch(&immediate, &fast, &slow);
        self.start(&fast);
        let small = self.select_integer_extremum(order, args, true);
        let fast_end = self.body.current.clone();
        self.jump(&done);
        self.start(&slow);
        let generic = self.select_integer_extremum(order, args, false);
        let slow_end = self.body.current.clone();
        self.jump(&done);
        self.start(&done);
        Value {
            ty: Type::Int,
            operand: self.instruction(format!(
                "phi i64 [{}, %{fast_end}], [{}, %{slow_end}]",
                small.operand, generic.operand
            )),
            small_integer: false,
        }
    }

    /// A later NaN cannot replace the winner. A first NaN cannot be replaced.
    /// Strict comparisons also preserve the sign of the first zero.
    fn float_extremum(&mut self, minimum: bool, args: &[Operand]) -> Value {
        let order = if minimum {
            Compare::Less
        } else {
            Compare::Greater
        };
        let mut best = args[0].value.clone();
        for arg in &args[1..] {
            let next = &arg.value;
            let better = self.compare(order, next, &best);
            best.operand = self.instruction(format!(
                "select i1 {}, double {}, double {}",
                better.operand, next.operand, best.operand
            ));
        }
        best
    }

    /// Select and retain the first winning operand, using the caller’s tag proof when available.
    fn select_integer_extremum(
        &mut self,
        order: Compare,
        args: &[Operand],
        immediate: bool,
    ) -> Value {
        let mut best = args[0].value.clone();
        best.small_integer |= immediate;
        for arg in &args[1..] {
            let mut next = arg.value.clone();
            next.small_integer |= immediate;
            let better = self.compare(order, &next, &best);
            best.operand = self.instruction(format!(
                "select i1 {}, i64 {}, i64 {}",
                better.operand, next.operand, best.operand
            ));
            best.small_integer &= next.small_integer;
        }
        self.retain(&best);
        best
    }

    fn compare(&mut self, op: Compare, left: &Value, right: &Value) -> Value {
        let predicate = op.signed_predicate();
        if matches!(
            (left.ty, right.ty),
            (Type::Int, Type::Float) | (Type::Float, Type::Int)
        ) {
            let (integer, float, predicate) = if left.ty == Type::Int {
                (left, right, predicate)
            } else {
                let predicate = match op {
                    Compare::Equal => "eq",
                    Compare::NotEqual => "ne",
                    Compare::Less => "sgt",
                    Compare::LessEqual => "sge",
                    Compare::Greater => "slt",
                    Compare::GreaterEqual => "sle",
                };
                (right, left, predicate)
            };
            let order = self.instruction(format!(
                "call i32 @imre_int_float_compare(i64 {}, double {})",
                integer.operand, float.operand
            ));
            let mut operand = self.instruction(format!("icmp {predicate} i32 {order}, 0"));
            if !matches!(op, Compare::Equal | Compare::NotEqual) {
                let ordered = self.instruction(format!("icmp ne i32 {order}, 2"));
                operand = self.instruction(format!("and i1 {ordered}, {operand}"));
            }
            return Value {
                ty: Type::Bool,
                operand,
                small_integer: false,
            };
        }
        let operand = if [left.ty, right.ty].into_iter().any(|ty| {
            matches!(
                self.module.types.payload(ty),
                Some(Type::Int | Type::IntLiteral(_))
            )
        }) {
            let equal = self.instruction(format!(
                "call i32 @imre_optional_int_equal(i64 {}, i64 {})",
                left.operand, right.operand
            ));
            let predicate = if matches!(op, Compare::Equal) {
                "ne"
            } else {
                "eq"
            };
            self.instruction(format!("icmp {predicate} i32 {equal}, 0"))
        } else {
            match left.ty {
                Type::Union(_) if self.module.types.ordered_tuple_comparison(left.ty) => {
                    debug_assert_eq!(left.ty, right.ty);
                    let order = self.instruction(format!(
                        "call i32 @imre_tuple_prefix_compare(i64 {}, i64 {})",
                        left.operand, right.operand
                    ));
                    self.check_error();
                    self.instruction(format!("icmp {predicate} i32 {order}, 0"))
                }
                Type::Unrepresented | Type::PrivateComplex => {
                    unreachable!("unrepresented operand in executable IR")
                }
                Type::CmpKey(..) => unreachable!("comparator keys use their callback"),
                Type::ForwardRef(_) | Type::AnnotationValue(_) => {
                    let symbol = if matches!(left.ty, Type::ForwardRef(_)) {
                        "imre_forward_ref_equal"
                    } else {
                        "imre_annotation_equal"
                    };
                    let equal = self.instruction(format!(
                        "call i32 @{symbol}(ptr {}, ptr {})",
                        left.operand, right.operand
                    ));
                    let pred = if matches!(op, Compare::Equal) {
                        "ne"
                    } else {
                        "eq"
                    };
                    self.instruction(format!("icmp {pred} i32 {equal}, 0"))
                }
                Type::Int | Type::IntLiteral(_) => {
                    let (a, b) = (&left.operand, &right.operand);
                    self.integer_relation(op, left, right, |code| {
                        let rank = code.instruction(format!(
                            "call i32 @imre_int_compare(i64 {a}, i64 {b}) cold"
                        ));
                        let bit = code.instruction(format!("icmp {predicate} i32 {rank}, 0"));
                        Value::condition(bit)
                    })
                    .operand
                }
                Type::Float => {
                    let predicate = match op {
                        Compare::Equal => "oeq",
                        Compare::NotEqual => "une",
                        Compare::Less => "olt",
                        Compare::LessEqual => "ole",
                        Compare::Greater => "ogt",
                        Compare::GreaterEqual => "oge",
                    };
                    self.instruction(format!(
                        "fcmp {predicate} double {}, {}",
                        left.operand, right.operand
                    ))
                }
                Type::IntEnum(_) | Type::StrEnum(_) | Type::Enum(_) => self.instruction(format!(
                    "icmp {predicate} i64 {}, {}",
                    left.operand, right.operand
                )),
                Type::Str | Type::StrLiteral(_) | Type::Path | Type::PurePath(_)
                    if !matches!(op, Compare::Equal | Compare::NotEqual) =>
                {
                    let domain = if left.ty.is_path() { "path" } else { "str" };
                    let order = self.instruction(format!(
                        "call i32 @imre_{domain}_compare(ptr {}, ptr {})",
                        left.operand, right.operand
                    ));
                    self.instruction(format!("icmp {predicate} i32 {order}, 0"))
                }
                Type::Str | Type::StrLiteral(_) | Type::BuiltinClass | Type::Optional(_) => {
                    let equal = if matches!(left.ty, Type::Optional(_))
                        || matches!(right.ty, Type::Optional(_))
                    {
                        let a = self.word(left);
                        let b = self.word(right);
                        self.instruction(format!(
                            "call i32 @imre_optional_str_equal(i64 {a}, i64 {b})"
                        ))
                    } else {
                        self.instruction(format!(
                            "call i32 @imre_str_equal(ptr {}, ptr {})",
                            left.operand, right.operand
                        ))
                    };
                    let predicate = if matches!(op, Compare::Equal) {
                        "ne"
                    } else {
                        "eq"
                    };
                    self.instruction(format!("icmp {predicate} i32 {equal}, 0"))
                }
                Type::Dict(_) | Type::Set(_)
                    if !matches!(op, Compare::Equal | Compare::NotEqual) =>
                {
                    let operation = if matches!(left.ty, Type::Set(_)) {
                        debug_assert_eq!(left.ty, right.ty);
                        "imre_set_subset"
                    } else {
                        debug_assert!(self.module.types.is_counter(left.ty));
                        debug_assert!(self.module.types.is_counter(right.ty));
                        "imre_counter_subset"
                    };
                    let (subset, superset) =
                        if matches!(op, Compare::Greater | Compare::GreaterEqual) {
                            (right, left)
                        } else {
                            (left, right)
                        };
                    let strict = u32::from(matches!(op, Compare::Less | Compare::Greater));
                    let result = self.checked_instruction(format!(
                        "call i32 @{operation}(ptr {}, ptr {}, i32 {strict})",
                        subset.operand, superset.operand
                    ));
                    self.instruction(format!("icmp ne i32 {result}, 0"))
                }
                Type::Path
                | Type::PurePath(_)
                | Type::List(_)
                | Type::Dict(_)
                | Type::FrozenStrings
                | Type::FrozenInts
                | Type::Set(_)
                | Type::Deque(_)
                | Type::SimpleNamespace(_) => {
                    let operation = if left.ty.is_path() {
                        "path"
                    } else {
                        "sequence"
                    };
                    let equal = self.instruction(format!(
                        "call i32 @imre_{operation}_equal(ptr {}, ptr {})",
                        left.operand, right.operand
                    ));
                    if !left.ty.is_path() {
                        self.check_error();
                    }
                    let predicate = if matches!(op, Compare::Equal) {
                        "ne"
                    } else {
                        "eq"
                    };
                    self.instruction(format!("icmp {predicate} i32 {equal}, 0"))
                }
                Type::Bytes => {
                    let order = self.instruction(format!(
                        "call i32 @imre_bytes_compare(ptr {}, ptr {})",
                        left.operand, right.operand
                    ));
                    self.instruction(format!("icmp {predicate} i32 {order}, 0"))
                }
                Type::Calendar(_) => {
                    let equality = matches!(predicate, "eq" | "ne");
                    let (function, argument) = if !equality
                        && [left.ty, right.ty].contains(&Type::Calendar(ir::CalendarType::Date))
                    {
                        let code = match op {
                            Compare::Less => 0,
                            Compare::LessEqual => 1,
                            Compare::Greater => 2,
                            Compare::GreaterEqual => 3,
                            _ => unreachable!(),
                        };
                        ("imre_calendar_date_order", format!("i8 {code}"))
                    } else {
                        ("imre_calendar_compare", format!("i1 {equality}"))
                    };
                    let order = self.checked_instruction(format!(
                        "call i32 @{function}(ptr {}, ptr {}, {argument})",
                        left.operand, right.operand
                    ));
                    self.instruction(format!("icmp {predicate} i32 {order}, 0"))
                }
                Type::ClockTime => {
                    let order = self.instruction(format!(
                        "call i32 @imre_log_clock_compare(ptr {}, ptr {})",
                        left.operand, right.operand
                    ));
                    self.instruction(format!("icmp {predicate} i32 {order}, 0"))
                }
                Type::Class(class)
                    if self
                        .module
                        .class_metadata
                        .get(class)
                        .is_some_and(|metadata| metadata.field_equality) =>
                {
                    let equal = self.instruction(format!(
                        "call i32 @imre_record_equal(ptr {}, ptr {})",
                        left.operand, right.operand
                    ));
                    self.check_error();
                    let predicate = if matches!(op, Compare::Equal) {
                        "ne"
                    } else {
                        "eq"
                    };
                    self.instruction(format!("icmp {predicate} i32 {equal}, 0"))
                }
                Type::Tuple(_) | Type::VarTuple(_) => {
                    if matches!(op, Compare::Equal | Compare::NotEqual) {
                        let equal = self.instruction(format!(
                            "call i32 @imre_record_equal(ptr {}, ptr {})",
                            left.operand, right.operand
                        ));
                        self.check_error();
                        let predicate = if matches!(op, Compare::Equal) {
                            "ne"
                        } else {
                            "eq"
                        };
                        self.instruction(format!("icmp {predicate} i32 {equal}, 0"))
                    } else {
                        let order = self.instruction(format!(
                            "call i32 @imre_tuple_compare(ptr {}, ptr {})",
                            left.operand, right.operand
                        ));
                        self.check_error();
                        self.instruction(format!("icmp {predicate} i32 {order}, 0"))
                    }
                }
                Type::Bool
                | Type::BoolLiteral(_)
                | Type::None
                | Type::Class(_)
                | Type::ProcessSelectorClass
                | Type::TimedFileHandler
                | Type::StrDescriptor(_)
                | Type::Placeholder(_)
                | Type::FunctionRef
                | Type::FunctionValue
                | Type::OverloadStub
                | Type::PlainObject
                | Type::PythonAst(_)
                | Type::PathInfo
                | Type::CodecInfo
                | Type::Poll
                | Type::Socket
                | Type::CodecWriterClass
                | Type::CodecWriter
                | Type::TextOutput
                | Type::SqliteConnection
                | Type::Hash
                | Type::Thread
                | Type::ThreadLock
                | Type::ThreadPool
                | Type::Future(_)
                | Type::Tensor
                | Type::JsonDecoder
                | Type::JsonEncoder
                | Type::ZipFile
                | Type::ZipInfo
                | Type::Context
                | Type::ContextMissing
                | Type::WeakProbe(_)
                | Type::WeakKeyDict(_)
                | Type::WeakProxy(_)
                | Type::ContextVar(_)
                | Type::ContextToken(_)
                | Type::CsvReader(_)
                | Type::CsvWriter
                | Type::Exception
                | Type::NamedException(_)
                | Type::ObjectValue
                | Type::ReadOnlyObjectMapping
                | Type::ReadOnlyMapping(_)
                | Type::ImportException
                | Type::TimeoutExpired
                | Type::TextIO
                | Type::RedirectStdout { .. }
                | Type::StringIO
                | Type::TextWrapper
                | Type::HandlerLock
                | Type::SysImplementation
                | Type::NullContext(_)
                | Type::CompletedProcess(..)
                | Type::SourceModule
                | Type::BytesIO
                | Type::BinaryIO => self.instruction(format!(
                    "icmp {predicate} {} {}, {}",
                    left.ty.llvm(),
                    left.operand,
                    right.operand
                )),
                Type::ListInt
                | Type::StringKeys
                | Type::ChainMap(_)
                | Type::CacheState(_)
                | Type::Iterator
                | Type::Cursor(_)
                | Type::ByteArray
                | Type::FloatArray(_)
                | Type::FloatView(_)
                | Type::ByteView(_)
                | Type::ByteOutput
                | Type::TupleBuffer
                | Type::Callable(_)
                | Type::EventLoop
                | Type::Coroutine(_)
                | Type::Task(_)
                | Type::TaskGroup
                | Type::Document(_)
                | Type::GeneratorContext
                | Type::YieldingContext { .. }
                | Type::ExitStack
                | Type::DirectoryContext(_)
                | Type::Semaphore
                | Type::Popen(..)
                | Type::ActivePopen
                | Type::AsyncProcess(_)
                | Type::NativeModule
                | Type::ModuleNamespace
                | Type::LogFormatter
                | Type::LogRecord
                | Type::Logger
                | Type::Patch(_)
                | Type::LogManager
                | Type::RegexPattern
                | Type::CsvRow
                | Type::BinaryStruct(_)
                | Type::RegexBytesPattern
                | Type::RegexBytesMatch
                | Type::JsonRoot
                | Type::JsonValue
                | Type::JsonObject
                | Type::RegexMatch
                | Type::Union(_)
                | Type::Range
                | Type::ModuleSpec(_)
                | Type::ExceptionClass
                | Type::ExceptionClasses
                | Type::ExceptionTraceback
                | Type::StringIterable => {
                    unreachable!("comparison is rejected by the frontend")
                }
            }
        };
        Value {
            ty: Type::Bool,
            operand,
            small_integer: false,
        }
    }

    /// Encode a single character in the same tagged form as ord(text[i]).
    fn indexed_char_literal<'a>(left: &'a Expr, right: &'a Expr) -> Option<(&'a [Expr], String)> {
        let (args, literal) = match (&left.kind, &right.kind) {
            (ExprKind::Builtin(Builtin::StringGet, args), ExprKind::Str(literal))
            | (ExprKind::Str(literal), ExprKind::Builtin(Builtin::StringGet, args)) => {
                (args, literal)
            }
            _ => return None,
        };
        let mut chars = literal.chars();
        let ch = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        Some((args, small(ch as i64).operand))
    }

    fn indexed_codepoint(&mut self, args: &[Expr]) -> String {
        let source = self.operand(&args[0]);
        let index = self.operand(&args[1]);
        let value = self.get_item(&source.value, &index.value, Type::Int, false);
        self.release_operand(&source);
        self.release_operand(&index);
        value.operand
    }

    /// Compare one character without allocating or encoding its UTF-8 bytes.
    fn indexed_char_comparison(&mut self, left: &Expr, right: &Expr, op: Compare) -> Option<Value> {
        let predicate = match op {
            Compare::Equal => "eq",
            Compare::NotEqual => "ne",
            _ => return None,
        };
        let (args, literal) = Self::indexed_char_literal(left, right)?;
        let code = self.indexed_codepoint(args);
        Some(Value {
            ty: Type::Bool,
            operand: self.instruction(format!("icmp {predicate} i64 {code}, {literal}")),
            small_integer: false,
        })
    }

    /// An immutable local string and an unchanged integer index give the same
    /// character throughout a short-circuit chain of literal comparisons.
    fn indexed_char_membership(&mut self, and: bool, values: &[Expr]) -> Option<Value> {
        if values.len() < 2 {
            return None;
        }
        let mut tests = values.iter().map(|value| {
            let ExprKind::Compare(operands, ops) = &value.kind else {
                return None;
            };
            let ([left, right], [op]) = (operands.as_slice(), ops.as_slice()) else {
                return None;
            };
            if !matches!((and, *op), (true, CmpOp::NotEq) | (false, CmpOp::Eq)) {
                return None;
            }
            Self::indexed_char_literal(left, right)
        });
        let (args, first) = tests.next()??;
        let ExprKind::Local(source) = args[0].kind else {
            return None;
        };
        let mut literals = Vec::with_capacity(values.len());
        for test in tests {
            let (other, literal) = test?;
            if !matches!(other[0].kind, ExprKind::Local(slot) if slot == source) {
                return None;
            }
            let same_index = match (&args[1].kind, &other[1].kind) {
                (ExprKind::Local(left), ExprKind::Local(right)) => left == right,
                _ => args[1]
                    .tagged_integer_literal()
                    .is_some_and(|n| Some(n) == other[1].tagged_integer_literal()),
            };
            if !same_index {
                return None;
            }
            literals.push(literal);
        }
        let code = self.indexed_codepoint(args);
        let (predicate, combine) = if and { ("ne", "and") } else { ("eq", "or") };
        let mut result = self.instruction(format!("icmp {predicate} i64 {code}, {first}"));
        for literal in literals {
            let test = self.instruction(format!("icmp {predicate} i64 {code}, {literal}"));
            result = self.instruction(format!("{combine} i1 {result}, {test}"));
        }
        Some(Value {
            ty: Type::Bool,
            operand: result,
            small_integer: false,
        })
    }

    /// Keeps a chain's middle operand rooted until its final comparison completes.
    fn specialized_comparison(&mut self, values: &[Expr], ops: &[CmpOp]) -> Option<Value> {
        if let ([left, right], [op]) = (values, ops)
            && let Some(op) = Compare::from_operator(*op)
            && let Some(result) = self.complex_magnitude_test(left, right, op)
        {
            return Some(result);
        }
        if let ([left, right], [op @ (CmpOp::Eq | CmpOp::NotEq)]) = (values, ops)
            && let Some(result) = self.split_field_equal(left, right, *op)
        {
            return Some(result);
        }
        // Emptiness is independent of Unicode width. Avoid counting code
        // points when comparing the length of an exact string to zero.
        if let ([left, right], [op @ (CmpOp::Eq | CmpOp::NotEq)]) = (values, ops)
            && let ExprKind::Builtin(Builtin::Len, args) = &left.kind
            && args[0].ty == Type::Str
            && matches!(&right.kind, ExprKind::Int(n) if n == "0")
        {
            let text = self.operand(&args[0]);
            let mut result = self.truth(&text.value);
            self.release_operand(&text);
            if *op == CmpOp::Eq {
                result.operand = self.instruction(format!("xor i1 {}, true", result.operand));
            }
            return Some(result);
        }
        if let ([left, right], [op]) = (values, ops)
            && let Some(op) = Compare::from_operator(*op)
            && let Some(result) = self.indexed_char_comparison(left, right, op)
        {
            return Some(result);
        }
        if let ([left, right], [op]) = (values, ops)
            && let Some(op) = Compare::from_operator(*op)
            && let Some(result) = self.integer_region_comparison(left, right, op)
        {
            return Some(result);
        }
        if let ([left, right], [op]) = (values, ops)
            && let Some(op) = Compare::from_operator(*op)
            && left.ty == Type::Int
            && right.ty == Type::Int
        {
            if self.module.policy.wraps_integers()
                && let Some(result) = self.word_comparison(left, right, op)
            {
                return Some(result);
            }
            let left = self.integer_operand(left, Some(right));
            let right = self.integer_operand(right, None);
            let result = self.compare(op, &left.value, &right.value);
            self.release_operand(&left);
            self.release_operand(&right);
            return Some(result);
        }
        None
    }

    /// Immediate arithmetic can borrow a word if its lookup and any later operand
    /// preserve its owner. Earlier operands have already run.
    fn integer_operand(&mut self, expression: &Expr, later: Option<&Expr>) -> Operand {
        let stable = || read_only_integer(expression) && later.is_none_or(read_only_integer);
        if let ExprKind::Builtin(Builtin::MutableGlobalGet(slot), _) = expression.kind
            && stable()
        {
            return Operand {
                value: self.global_read(slot, expression),
                ownership: Ownership::Borrowed,
            };
        }
        if matches!(
            expression.kind,
            ExprKind::Field(..) | ExprKind::Scope { .. }
        ) && stable()
        {
            return self.immediate_receiver(expression);
        }
        if let ExprKind::Builtin(op @ Builtin::ListGet(_), args) = &expression.kind
            && stable()
            && let [receiver, index] = args.as_slice()
            && let Some(list) = self.immediate_projection(receiver)
        {
            let view = self.integer_view(receiver);
            if let Some((data, len)) = &view
                && let Some(raw) = self.direct_word_index(index)
            {
                let address =
                    self.at_builtin_origin(op, |e| e.checked_word_address(data, len, &raw, false));
                let word = self.instruction(format!("load i64, ptr {address}"));
                return Operand {
                    value: self.decode_word(word, Type::Int),
                    ownership: Ownership::Borrowed,
                };
            }
            let nonnegative = self.nonnegative_index(index);
            let (index, offset) = self.view_index(index, view.is_some());
            let index = self.operand(index);
            let borrowed = self.at_builtin_origin(op, |e| {
                if let Some(view) = view {
                    Operand {
                        value: e.int_view_borrow(view, &index.value, offset, nonnegative),
                        ownership: Ownership::Borrowed,
                    }
                } else {
                    e.borrow_int_item(&list, &index.value, nonnegative)
                }
            });
            self.release_operand(&index);
            return borrowed;
        }
        self.operand(expression)
    }

    fn borrow_int_item(&mut self, list: &Value, index: &Value, nonnegative: bool) -> Operand {
        if nonnegative {
            let at = self.native_index(index);
            self.runtime_call(&LIST_BORROW_INDEX, [list, &at])
        } else {
            self.runtime_call(&LIST_BORROW, [list, index])
        }
    }

    fn integer_absolute(&mut self, value: &Value) -> Value {
        self.output
            .local_helper("int_abs", conditionals::INTEGER_ABSOLUTE_HELPER);
        self.call("int_abs", Type::Int, &[value])
    }

    fn absolute_choice(&mut self, test: &Expr, yes: &Expr, no: &Expr) -> Option<Value> {
        let value = self.operand(conditionals::absolute_operand(test, yes, no)?);
        let result = self.integer_absolute(&value.value);
        self.release_operand(&value);
        Some(result)
    }

    fn boolean_specialization(&mut self, and: bool, values: &[Expr]) -> Option<Value> {
        self.indexed_char_membership(and, values).or_else(|| {
            (!and)
                .then(|| self.ascii_affix_alternatives(values))
                .flatten()
        })
    }

    /// A direct truth or None test cannot observe the match object. Only skip
    /// the receiver if it is a checked literal, and keep wrong-subject errors.
    fn regex_fullmatch_predicate(&mut self, result: &Expr, absent: bool) -> Option<Value> {
        let ExprKind::Builtin(Builtin::RegexFullMatch, args) = &result.kind else {
            return None;
        };
        let [receiver, text] = args.as_slice() else {
            return None;
        };
        let ExprKind::Builtin(Builtin::RegexCompile { pattern, .. }, _) = &receiver.kind else {
            return None;
        };
        if text.ty != Type::Str {
            return None;
        }
        let repeat = pattern.ascii_repeat.as_ref()?;
        let members = self.byte_array(repeat.members.to_vec());
        let text = self.operand(text);
        let matched = self.instruction(format!(
            "call i1 @imre_regex_ascii_fullmatch(ptr {}, ptr @{members}, i64 {}, i64 {})",
            text.value.operand,
            repeat.min,
            repeat.max.map_or(u64::MAX, u64::from),
        ));
        self.release_operand(&text);
        Some(Value {
            ty: Type::Bool,
            operand: if absent {
                self.instruction(format!("xor i1 {matched}, true"))
            } else {
                matched
            },
            small_integer: false,
        })
    }

    /// A native length can count regex runs without allocating the intermediate list.
    fn regex_run_count(&mut self, sequence: &Expr) -> Option<Value> {
        let ExprKind::Builtin(
            Builtin::RegexCollect {
                program: imre_regex::Collection::Runs(members),
                split,
            },
            inputs,
        ) = &sequence.kind
        else {
            return None;
        };
        let [text] = inputs.as_slice() else {
            return None;
        };
        if text.ty != Type::Str || members.len() < 256 || !members.len().is_multiple_of(4) {
            return None;
        }
        let text = self.operand(text);
        let subject = &text.value.operand;
        let table = self.byte_array(members.clone());
        self.output.local_helper(
            "regex_run_count_word",
            include_str!("llvm/regex_run_count_word.ll"),
        );
        let call = if let Ok(members) = <&[u8; 256]>::try_from(members.as_slice()) {
            let mut matching = members.iter().enumerate().filter(|(_, flag)| **flag != 0);
            let singleton = match (matching.next(), matching.next()) {
                (Some((byte, _)), None) => byte as i32,
                _ => -1,
            };
            // A range fits in two bytes. A negative descriptor selects the lookup loop.
            let ranges = imre_regex::small_ranges(members).map_or(-1, |ranges| {
                ranges.into_iter().rev().fold(0i64, |bits, (lo, width)| {
                    (bits << 16) | (i64::from(width) << 8) | i64::from(lo)
                })
            });
            self.output.local_helper(
                "count_ascii_regex_runs",
                include_str!("llvm/count_ascii_regex_runs.ll"),
            );
            format!(
                "call i64 @count_ascii_regex_runs(ptr {subject}, ptr @{table}, i32 {singleton}, i1 {split}, i64 {ranges})"
            )
        } else {
            self.uses_forward_cursors = true;
            self.output.local_helper(
                "count_unicode_regex_runs",
                include_str!("llvm/count_unicode_regex_runs.ll"),
            );
            let bounds = (members.len() - 256) / 4;
            format!(
                "call i64 @count_unicode_regex_runs(ptr {subject}, ptr @{table}, i64 {bounds}, i1 {split})"
            )
        };
        let operand = self.checked_instruction(call);
        self.release_operand(&text);
        Some(Value {
            ty: Type::Int,
            operand,
            small_integer: false,
        })
    }

    fn regex_literal(
        &mut self,
        spelling: &Expr,
        pattern: &imre_regex::FixedPattern,
        flags: u16,
    ) -> Value {
        let (ty, spelling) = match &spelling.kind {
            ExprKind::Str(value) => (Type::RegexPattern, value.as_bytes()),
            ExprKind::Bytes(value) => (Type::RegexBytesPattern, value.as_slice()),
            _ => unreachable!("fixed regex spelling is str or bytes"),
        };
        let payload = imre_regex::LiteralPattern {
            bytes: ty == Type::RegexBytesPattern,
            spelling,
            source: &pattern.source,
            supplied_flags: flags,
            verbose: pattern.verbose,
        }
        .encode();
        self.pooled_literal(&payload, ty)
    }

    fn regex_receiver(&mut self, builtin: &Builtin, arg: &Expr) -> Option<Operand> {
        let value = match builtin {
            Builtin::RegexSearch(Some(pattern)) | Builtin::RegexMatchStart(Some(pattern)) => {
                self.regex_literal(arg, pattern, 0)
            }
            Builtin::RegexCapture { operation, .. } => {
                let ty = self.module.types.payload(arg.ty)?;
                let name = match operation {
                    RegexCapture::Group | RegexCapture::Absent => "group",
                    RegexCapture::Start => "start",
                    RegexCapture::End => "end",
                };
                let receiver = self.operand(arg);
                let name = self.literal_root(name.as_bytes(), Type::Str);
                let value = self.require_object_receiver(&receiver.value, &name, ty);
                self.release_operand(&receiver);
                value
            }
            _ => return None,
        };
        Some(Operand {
            value: self.owned(value),
            ownership: Ownership::Owned,
        })
    }

    fn require_object_receiver(&mut self, receiver: &Value, name: &Value, ty: Type) -> Value {
        debug_assert!(matches!(ty.word_kind(), WordKind::Object));
        let word = self.word(receiver);
        Value {
            ty,
            operand: self.checked_instruction(format!(
                "call ptr @imre_text_optional_receiver(i64 {word}, ptr {})",
                name.operand
            )),
            small_integer: false,
        }
    }

    fn builtin(&mut self, builtin: &Builtin, expressions: &[Expr], returns: Type) -> Value {
        if let (Builtin::Statistic(op), [slice]) = (builtin, expressions)
            && let Some(value) = self.sliced_moment(*op, slice)
        {
            return value;
        }
        // A singleton row with an empty decimal join may return the surrounding literal itself.
        if self.unobserved_identity
            && let (Builtin::JoinBufferAppend, [collector, row]) = (builtin, expressions)
            && self.append_decimal_row(collector, row)
        {
            return none();
        }
        // Fixed patterns have already passed syntax and engine validation.
        // An unread binding needs no matcher in the startup literal pool.
        if let (Builtin::GlobalSet(slot), [value]) = (builtin, expressions)
            && !self.read_globals[*slot]
            && matches!(
                value.kind,
                ExprKind::Builtin(Builtin::RegexCompile { .. }, _)
            )
        {
            return none();
        }
        if let Some(v) = self.at_builtin_origin(builtin, |e| e.line_builtin(builtin, expressions)) {
            return v;
        }
        if matches!(
            builtin,
            Builtin::Int(_) | Builtin::SetContains | Builtin::SplitIntList { .. }
        ) && let Some(v) = self.borrowed_field(builtin, expressions)
        {
            return v;
        }
        if let Builtin::RegexCompile {
            supplied_flags,
            pattern,
        } = builtin
        {
            return self.regex_literal(&expressions[0], pattern, *supplied_flags);
        }
        if !self.plain_native
            && let (Builtin::IsNone | Builtin::Bool, [result]) = (builtin, expressions)
            && let Some(value) =
                self.regex_fullmatch_predicate(result, matches!(builtin, Builtin::IsNone))
        {
            return value;
        }
        if !self.plain_native
            && let (Builtin::Len, [sequence]) = (builtin, expressions)
            && let Some(count) = self.regex_run_count(sequence)
        {
            return count;
        }
        if let Builtin::Logging(ir::LogOperation::HandlerRegister(shutdown)) = builtin {
            let handler = self.expr(&expressions[0]);
            let function = &self.module.functions[*shutdown];
            let takes_owner = self
                .resource_types
                .contains(&function.locals[function.params[0]]);
            let shutdown = self.output.function_ref(self.module, *shutdown);
            self.line(format!(
                "call void @imre_log_handler_register(ptr {}, ptr @{shutdown}, i1 {takes_owner})",
                handler.operand
            ));
            return handler;
        }
        if let Builtin::StaticFunction(id) = builtin {
            let root = self.output.global_ref(format!("static_function_{id}"));
            self.static_functions.insert(root.clone());
            return self.rooted_record(returns, &root, |emitter| emitter.expr(&expressions[0]));
        }
        if let Builtin::MarkCoroutine(id) = builtin {
            let function = self.expr(&expressions[0]);
            self.callable_uses.marked.insert(*id);
            let marker = self.output.global_ref(format!("coroutine_mark_{id}"));
            self.line(format!("store i8 1, ptr @{marker}"));
            return function;
        }
        if let Builtin::AnnotationMember(layout) = builtin {
            let frame = Expr {
                ty: Type::Tuple(*layout),
                kind: ExprKind::Builtin(Builtin::RecordView, expressions.to_vec()),
            };
            return self.emit_value(&Expr {
                ty: returns,
                kind: ExprKind::Field(Box::new(frame), 0),
            });
        }
        if let Builtin::BoxAnnotation(layout) = builtin {
            return Value {
                ty: returns,
                ..self.record_from_fields(Type::Tuple(*layout), expressions)
            };
        }
        if let Builtin::ForwardRefField(index) = builtin {
            let [reference] = expressions else {
                unreachable!()
            };
            let Type::ForwardRef(id) = reference.ty else {
                unreachable!()
            };
            let frame = Expr {
                ty: Type::Tuple(id),
                kind: ExprKind::Builtin(Builtin::RecordView, vec![reference.clone()]),
            };
            return self.emit_value(&Expr {
                ty: returns,
                kind: ExprKind::Field(Box::new(frame), *index),
            });
        }
        if matches!(builtin, Builtin::NewForwardRef) {
            let Type::ForwardRef(id) = returns else {
                unreachable!()
            };
            return Value {
                ty: returns,
                ..self.record_from_fields(Type::Tuple(id), expressions)
            };
        }
        if matches!(
            builtin,
            Builtin::LiteralView
                | Builtin::ExceptionClasses
                | Builtin::ClassNameView
                | Builtin::DictAsBase
                | Builtin::RecordView
                | Builtin::DefaultCallable(_)
                | Builtin::BoxedResultCallable(_)
                | Builtin::DirectoryContextView
                | Builtin::TextStreamView
        ) {
            let value = self.expr(&expressions[0]);
            return Value {
                ty: returns,
                ..value
            };
        }
        if let Some(value) = self.selected_split(builtin, expressions) {
            return value;
        }
        // Truth consumes immediately and cannot rebind the slot. Transfer the
        // RHS directly to its binding and inspect the newly established owner.
        if !self.plain_native
            && matches!(builtin, Builtin::Bool)
            && let [
                Expr {
                    kind: ExprKind::Bind(slot, rhs),
                    ..
                },
            ] = expressions
            && self.locals[*slot] == rhs.ty
        {
            let value = self.bind_value(*slot, rhs, Ownership::Borrowed);
            return self.truth(&value);
        }
        // A bare [] cannot invoke Python or invalidate a borrowed key.
        // Keep calls that happen to return empty lists eager.
        if !self.plain_native
            && matches!(builtin, Builtin::DictSetDefault)
            && let [receiver, key, default] = expressions
            && matches!(receiver.ty, Type::Dict(_))
            && !self.module.types.fallible_key(key.ty)
            && matches!(&default.kind, ExprKind::List(items) if items.is_empty())
        {
            let args = [self.operand(receiver), self.immediate_receiver(key)];
            let value =
                self.dict_try_lookup("imre_dict_try_get", returns, &args, returns, Some(default));
            self.release_operand(&args[1]);
            self.release_operand(&args[0]);
            return value;
        }
        let probe_index = if self.plain_native {
            None
        } else {
            builtin.tuple_probe_index()
        };
        // A later key or eager default can replace the receiver or any field
        // along its path. A stack key assembled from local snapshots cannot.
        let borrow_probe = probe_index.is_some_and(|key| {
            expressions
                .iter()
                .enumerate()
                .all(|(i, arg)| match &arg.kind {
                    ExprKind::Tuple(fields) if i == key => {
                        TUPLE_PROBE_ARITY.contains(&fields.len())
                            && fields
                                .iter()
                                .all(|field| matches!(field.kind, ExprKind::Local(_)))
                    }
                    _ => read_only_field_operand(arg),
                })
        });
        let mut probe_fields = Vec::new();
        let args = expressions
            .iter()
            .enumerate()
            .map(|(index, arg)| {
                // zip/enumerate reuse a sole-owned tuple. Retaining this
                // private cache during the check would release its file or
                // directory fields too early, even in plain native mode.
                if matches!(builtin, Builtin::TupleCacheResult) {
                    let ExprKind::Local(slot) = arg.kind else {
                        unreachable!("iterator tuple caches are private locals")
                    };
                    return Operand {
                        value: self.borrow_slot(slot),
                        ownership: Ownership::Borrowed,
                    };
                }
                if index == 0
                    && let Some(receiver) = self.regex_receiver(builtin, arg)
                {
                    return receiver;
                }
                if probe_index == Some(index)
                    && let ExprKind::Tuple(fields) = &arg.kind
                    && TUPLE_PROBE_ARITY.contains(&fields.len())
                {
                    self.tuple_probe(
                        arg.ty,
                        fields,
                        index + 1 == expressions.len(),
                        &mut probe_fields,
                    )
                } else if !self.plain_native
                    && matches!(builtin, Builtin::IntBitCount | Builtin::IntBitLength)
                {
                    self.integer_operand(arg, None)
                } else if borrow_probe
                    || (matches!(builtin, Builtin::Int(_)) && expressions.len() == 1)
                    || (index == 0
                        && matches!(
                            builtin,
                            Builtin::Len
                                | Builtin::Bool
                                | Builtin::IsNone
                                | Builtin::RegexCapture { .. }
                        ))
                {
                    self.immediate_receiver(arg)
                } else {
                    self.operand(arg)
                }
            })
            .collect::<Vec<_>>();
        // Each operand has already performed its own checks at its own site.
        self.at_builtin_origin(builtin, |e| {
            e.prepared_builtin(builtin, expressions, returns, args, probe_fields)
        })
    }

    fn prepared_builtin(
        &mut self,
        builtin: &Builtin,
        expressions: &[Expr],
        returns: Type,
        mut args: Vec<Operand>,
        probe_fields: Vec<Value>,
    ) -> Value {
        let result = match builtin {
            Builtin::Repr | Builtin::ReprWithMethods(_) => {
                self.value_text("imre_value_repr", &args[0].value)
            }
            Builtin::Unrepresented => {
                unreachable!("unrepresented source operand in executable IR")
            }
            Builtin::ListSpread | Builtin::DeleteItem => {
                unreachable!("emitted by the enclosing operation")
            }
            Builtin::TupleGet
            | Builtin::TupleIndex
            | Builtin::ListGet(_)
            | Builtin::StringGet
            | Builtin::BytesGet
            | Builtin::DictGet => unreachable!("the checked body emits subscript reads"),
            Builtin::SplitRowPart(_)
            | Builtin::SplitRowSource { .. }
            | Builtin::SplitTextGap(..)
            | Builtin::FormatJoin => {
                unreachable!("the checked body emits string joins")
            }
            Builtin::PairTable(ir::PairTableOp::ViewLen(slot)) => {
                let count = self.instruction(format!(
                    "getelementptr inbounds {{ ptr, i64 }}, ptr %pair_view{slot}, i32 0, i32 1"
                ));
                Value {
                    ty: Type::Int,
                    operand: self.instruction(format!("load i64, ptr {count}")),
                    small_integer: true,
                }
            }
            Builtin::PairTable(ir::PairTableOp::ViewField(slot, field)) => {
                let data = self.instruction(format!("load ptr, ptr %pair_view{slot}"));
                let at = self.instruction(format!("lshr i64 {}, 1", args[2].value.operand));
                let cell = self.load_list_word(&data, &at);
                let small = self.instruction(format!("trunc i64 {cell} to i1"));
                let (fast, wide, done) = (self.label(), self.label(), self.label());
                self.branch(&small, &fast, &wide);
                self.start(&fast);
                let immediate = if *field == 0 {
                    let low = self.instruction(format!("trunc i64 {cell} to i32"));
                    self.instruction(format!("sext i32 {low} to i64"))
                } else {
                    self.instruction(format!("ashr i64 {cell}, 32"))
                };
                self.jump(&done);
                self.start(&wide);
                let word = self.checked_int_word(format!(
                    "call i64 @imre_pair_table_field(ptr {}, i64 {}, i64 {}, i32 {field})",
                    args[0].value.operand, args[1].value.operand, args[2].value.operand
                ));
                let other = self.body.current.clone();
                self.jump(&done);
                self.start(&done);
                let value = self.instruction(format!(
                    "phi i64 [{immediate}, %{fast}], [{word}, %{other}]"
                ));
                self.unpack_word(value, Type::Int)
            }
            Builtin::PairTable(op) => {
                use ir::PairTableOp::*;
                let name = match op {
                    New => "new",
                    AddRow => "add_row",
                    SortRow => "sort_row",
                    Index => "index",
                    Push => "push",
                    Len => "len",
                    RowLen => "row_len",
                    Field(_) => "field",
                    Snapshot(_) => "view",
                    ViewLen(_) | ViewField(..) => unreachable!(),
                };
                let mut operands = args
                    .iter()
                    .map(|arg| format!("{} {}", arg.value.ty.llvm(), arg.value.operand))
                    .collect::<Vec<_>>();
                if let Field(field) = op {
                    operands.push(format!("i32 {field}"));
                }
                if let Snapshot(slot) = op {
                    operands.push(format!("ptr %pair_view{slot}"));
                }
                if let SortRow = op {
                    let reverse =
                        self.instruction(format!("zext i1 {} to i32", args[2].value.operand));
                    operands[2] = format!("i32 {reverse}");
                }
                let params = operands.join(", ");
                let call = |ret| format!("call {ret} @imre_pair_table_{name}({params})");
                match op {
                    New => {
                        let word = self.checked_pointer(call("ptr"));
                        self.owned(Value {
                            ty: returns,
                            operand: word,
                            small_integer: false,
                        })
                    }
                    AddRow | Push | SortRow => {
                        self.checked_status(call("i32"));
                        none()
                    }
                    Len | RowLen => Value {
                        ty: Type::Int,
                        operand: self.instruction(call("i64")),
                        small_integer: true,
                    },
                    Index | Snapshot(_) => Value {
                        ty: Type::Int,
                        operand: self.checked_int_word(call("i64")),
                        small_integer: true,
                    },
                    ViewLen(_) | ViewField(..) => unreachable!(),
                    Field(_) => {
                        let word = self.checked_int_word(call("i64"));
                        self.unpack_word(word, Type::Int)
                    }
                }
            }
            Builtin::ExtensionImport(module) => {
                self.checked_line(format!(
                    "call void @imre_extension_import(ptr @PyInit_{module})"
                ));
                none()
            }
            Builtin::ExtensionCall {
                module,
                method,
                kinds,
                result_kind,
                origin,
            } => {
                let (export, cell) = export_names(module, method, kinds.len(), *result_kind as u8);
                let export = self.output.global_ref(export);
                let cell = self.output.global_ref(cell);
                let mut temporary_handles = Vec::new();
                let words = self.mapped_argument_words(&args, |out, i, word| {
                    out.extension_handle(word, kinds[i], &mut temporary_handles)
                });
                let word = self.instruction(format!(
                    "call i64 @imre_extension_invoke(ptr @{export}, ptr @{cell}, ptr {words})"
                ));
                // Vector construction is infallible. Release our temporary C
                // references before branching on success or failure.
                for (handle, condition) in temporary_handles {
                    let release = |out: &mut Self| out.line(format!("call void @imre_py_decref(ptr {handle})"));
                    if let Some(condition) = condition {
                        self.when(&condition, release);
                    } else {
                        release(self);
                    }
                }
                // Every supported result except None has a nonzero native word.
                // Invoke already checked C's return and pending exception together.
                if returns == Type::None {
                    self.check_error_at(origin.as_deref());
                } else {
                    let failed = self.instruction(format!("icmp eq i64 {word}, 0"));
                    self.check_failed_at(&failed, origin.as_deref());
                }
                self.unpack_word(word, returns)
            }
            Builtin::StrEnumMember { class, member } => Value {
                ty: returns,
                operand: self.enum_tag(*class, *member).to_string(),
                small_integer: false,
            },
            Builtin::IntEnumValue => self.http_member_field(&args[0].value, 0),
            Builtin::HttpEnumPhrase => self.http_member_field(&args[0].value, 1),
            Builtin::HttpEnumDescription => self.http_member_field(&args[0].value, 2),
            Builtin::EnumString => self.call("imre_enum_string", returns, &[&args[0].value]),
            Builtin::EnumObject => self.call("imre_enum_object", returns, &[&args[0].value]),
            Builtin::EnumLookup(class) => {
                let first = self.enum_tag(*class, 0);
                let count = self.module.class_metadata[*class].enum_members.len();
                let lookup = match args[0].value.ty {
                    Type::Int => "imre_enum_lookup_int",
                    Type::PlainObject => "imre_enum_lookup_object",
                    _ => "imre_enum_lookup",
                };
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call i64 @{lookup}({} {}, i64 {first}, i64 {count})",
                        args[0].value.ty.llvm(),
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::StrEnumName | Builtin::StrEnumValue => {
                self.enum_text(&args[0].value, matches!(builtin, Builtin::StrEnumName))
            }
            Builtin::SourceModule => self.call(
                "imre_source_module_with_package",
                returns,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::SourceModulePackage => self.call(
                "imre_source_module_package",
                returns,
                &[&args[0].value],
            ),
            Builtin::SourceModuleAttribute { filename } => {
                let name = if *filename {
                    "imre_source_module_filename"
                } else {
                    "imre_source_module_name"
                };
                self.call(name, returns, &[&args[0].value])
            }
            Builtin::ClassSelectorIdentity => {
                let [a, b] = [&args[0].value, &args[1].value];
                let x = self.word(a);
                let y = self.word(b);
                let kx = representation_kind(a.ty, &self.module.types);
                let ky = representation_kind(b.ty, &self.module.types);
                let same = self.instruction(format!(
                    "call i32 @imre_class_selector_is(i32 {kx}, i64 {x}, i32 {ky}, i64 {y})"
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {same}, 0")),
                    small_integer: false,
                }
            }
            Builtin::NominalIdentity => {
                let left = self.identity_operand(&args[0].value);
                let right = self.identity_operand(&args[1].value);
                let left = self.word(&left);
                let right = self.word(&right);
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp eq i64 {left}, {right}")),
                    small_integer: false,
                }
            }
            Builtin::ClassNamePart { module } => Value {
                ty: returns,
                operand: self.instruction(format!(
                    "call ptr @imre_class_name_part(ptr {}, i32 {})",
                    args[0].value.operand,
                    u32::from(*module)
                )),
                small_integer: false,
            },
            Builtin::StaticFunction(_)
            | Builtin::MarkCoroutine(_)
            | Builtin::AnnotationMember(_)
            | Builtin::BoxAnnotation(_)
            | Builtin::ForwardRefField(_)
            | Builtin::NewForwardRef
            | Builtin::LiteralView
            | Builtin::ExceptionClasses
            | Builtin::ClassNameView
            | Builtin::DictAsBase
            | Builtin::RecordView
            | Builtin::DefaultCallable(_)
            | Builtin::BoxedResultCallable(_)
            | Builtin::DirectoryContextView
            | Builtin::TextStreamView => {
                unreachable!("representation-preserving views transfer the operand owner directly")
            }
            Builtin::ExceptionExact(kind) => Value {
                ty: Type::Bool,
                operand: self.instruction(format!(
                    "call i1 @imre_exception_exact(ptr {}, i32 {kind})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::ExceptionSubclass(child, parent) => Value {
                ty: Type::Bool,
                operand: self.instruction(format!(
                    "call i1 @imre_builtin_exception_subclass(i32 {child}, i32 {parent})"
                )),
                small_integer: false,
            },
            Builtin::StringContains | Builtin::BytesContains | Builtin::ExceptionMatchesAny => {
                let name = match builtin {
                    Builtin::BytesContains => "imre_bytes_contains",
                    Builtin::ExceptionMatchesAny => "imre_exception_matches_any",
                    _ => "imre_str_contains",
                };
                let found = self.instruction(format!(
                    "call i32 @{name}(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {found}, 0")),
                    small_integer: false,
                }
            }
            Builtin::BytesContainsInt => {
                let found = self.checked_instruction(format!(
                    "call i32 @imre_bytes_contains_int(i64 {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {found}, 0")),
                    small_integer: false,
                }
            }
            Builtin::BisectIntSequence { left, tuple } => self.call(
                match (*tuple, *left) {
                    (false, true) => "imre_list_bisect_left",
                    (false, false) => "imre_list_bisect_right",
                    (true, true) => "imre_tuple_bisect_left",
                    (true, false) => "imre_tuple_bisect_right",
                },
                Type::Int,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::BisectIntSequenceBounds { left, tuple } => self.call(
                match (*tuple, *left) {
                    (false, true) => "imre_list_bisect_left_bounds",
                    (false, false) => "imre_list_bisect_right_bounds",
                    (true, true) => "imre_tuple_bisect_left_bounds",
                    (true, false) => "imre_tuple_bisect_right_bounds",
                },
                Type::Int,
                &[
                    &args[0].value,
                    &args[1].value,
                    &args[2].value,
                    &args[3].value,
                ],
            ),
            Builtin::IntListContains
            | Builtin::StringListContains
            | Builtin::StructListContains => {
                let helper = if matches!(builtin, Builtin::IntListContains) {
                    "imre_int_list_contains"
                } else if matches!(builtin, Builtin::StructListContains) {
                    "imre_struct_list_contains"
                } else {
                    "imre_str_list_contains"
                };
                let needle_ty = if matches!(builtin, Builtin::IntListContains) {
                    "i64"
                } else {
                    "ptr"
                };
                let call = format!(
                    "call i32 @{helper}({needle_ty} {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                );
                let byte = if matches!(builtin, Builtin::StringListContains) {
                    self.checked_instruction(call)
                } else {
                    self.instruction(call)
                };
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {byte}, 0")),
                    small_integer: false,
                }
            }
            Builtin::Text(operation) => self.text_builtin(*operation, &args, returns),
            Builtin::Patch(operation) => self.call(
                match operation {
                    crate::ir::PatchOperation::Len => "imre_patch_len",
                    crate::ir::PatchOperation::Parse => "imre_patch_parse",
                    crate::ir::PatchOperation::Files => "imre_patch_files",
                    crate::ir::PatchOperation::ModifiedFiles => "imre_patch_modified_files",
                    crate::ir::PatchOperation::ModifiedCount => "imre_patch_modified_count",
                    crate::ir::PatchOperation::Hunks => "imre_patch_hunks",
                    crate::ir::PatchOperation::Path => "imre_patch_path",
                    crate::ir::PatchOperation::SourceStart => "imre_patch_source_start",
                    crate::ir::PatchOperation::HunkText => "imre_patch_hunk_text",
                },
                returns,
                &[&args[0].value],
            ),
            Builtin::RegexCompile { .. } => unreachable!("compiled from its literal operand"),
            Builtin::RegexFlags => self.call("imre_regex_flags", returns, &[&args[0].value]),
            Builtin::RegexSpelling => self.call("imre_regex_spelling", returns, &[&args[0].value]),
            Builtin::RegexCompileDynamic { supplied_flags } => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_regex_compile(ptr {}, i32 {}, i32 {supplied_flags})",
                    args[0].value.operand,
                    u32::from(args[0].value.ty == Type::Bytes)
                )),
                small_integer: false,
            },
            Builtin::UnittestCompilePattern => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_unittest_compile_pattern(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::Calendar(operation) => self.calendar_builtin(*operation, returns, &args),
            Builtin::Timed(operation) => {
                use crate::ir::TimedOperation::*;
                let name = match operation {
                    New => "imre_log_file_new",
                    Clock => "imre_log_clock_new",
                    ClockPart => "imre_log_clock_part",
                    Close => "imre_log_file_close",
                    Flush => "imre_log_file_flush",
                    Stream => "imre_log_file_stream",
                    Filename => "imre_log_file_filename",
                    Interval => "imre_log_file_interval",
                    RolloverAt => "imre_log_file_rollover_at",
                    When => "imre_log_file_when",
                    Suffix => "imre_log_file_suffix",
                    BackupCount => "imre_log_file_count",
                    Utc => "imre_log_file_utc",
                    Delay => "imre_log_file_delay",
                    AtTime => "imre_log_file_at_time",
                    ComputeInt => "imre_log_file_compute_int",
                    ComputeFloat => "imre_log_file_compute_float",
                    FilesToDelete => "imre_log_file_deletions",
                    ShouldRollover => "imre_log_file_should_roll",
                    DoRollover => "imre_log_file_roll",
                };
                // A timed handler evaluates the record argument but decides solely from the clock.
                let args = if matches!(operation, ShouldRollover) {
                    &args[..1]
                } else {
                    &args[..]
                };
                let values: Vec<_> = args.iter().map(|arg| &arg.value).collect();
                if returns == Type::None {
                    self.void_call(name, &values);
                    none()
                } else {
                    self.call(name, returns, &values)
                }
            }
            Builtin::Formatter(operation) => {
                use crate::ir::FormatterOperation::*;
                if *operation == New {
                    let defaults = self.word(&args[4].value);
                    let operand=self.checked_instruction(format!("call ptr @imre_formatter_new(i64 {}, i64 {}, ptr {}, i1 {}, i64 {defaults})",args[0].value.operand,args[1].value.operand,args[2].value.operand,args[3].value.operand));
                    self.owned(Value {
                        ty: returns,
                        operand,
                        small_integer: false,
                    })
                } else {
                    let name = match operation {
                        Stack => "imre_formatter_stack",
                        New => unreachable!(),
                        Text => "imre_formatter_text",
                        Date => "imre_formatter_date",
                        UsesTime => "imre_formatter_uses_time",
                        Format => "imre_formatter_format",
                        Message => "imre_formatter_message",
                        Time => "imre_formatter_time",
                        SetUtc => "imre_formatter_utc",
                        SetDate => "imre_formatter_set_date",
                        DefaultTime => "imre_formatter_default_time",
                        DefaultMsec => "imre_formatter_default_msec",
                        SetDefaultTime => "imre_formatter_set_default_time",
                        SetDefaultMsec => "imre_formatter_set_default_msec",
                    };
                    let operands: Vec<_> = args.iter().map(|a| &a.value).collect();
                    if returns == Type::None {
                        self.void_call(name, &operands);
                        none()
                    } else {
                        self.call(name, returns, &operands)
                    }
                }
            }
            Builtin::LogRecord(operation) => {
                use crate::ir::LogRecordOperation::*;
                match operation {
                    Flag => self.call("imre_logrecord_flag", returns, &[&args[0].value]),
                    SetFlag => {
                        self.void_call(
                            "imre_logrecord_set_flag",
                            &[&args[0].value, &args[1].value],
                        );
                        none()
                    }
                    Dictionary => {
                        self.call("imre_logrecord_dictionary", returns, &[&args[0].value])
                    }
                    HasAttr => self.call(
                        "imre_logrecord_hasattr",
                        returns,
                        &[&args[0].value, &args[1].value],
                    ),
                    FieldView => {
                        let fallback = args.get(2).map_or("null", |arg| arg.value.operand.as_str());
                        Value { ty: Type::ObjectValue, operand: self.checked_instruction(format!(
                            "call ptr @imre_logrecord_field_view(ptr {}, ptr {}, ptr {fallback})",
                            args[0].value.operand, args[1].value.operand)), small_integer: false }
                    }
                    AddExtra => {
                        let mapping = self.word(&args[1].value);
                        self.checked_line(format!(
                            "call void @imre_logrecord_extra(ptr {}, i64 {mapping})",
                            args[0].value.operand
                        ));
                        none()
                    }
                    New | Put => {
                        let mut operands = Vec::new();
                        for (i, arg) in args.iter().enumerate() {
                            if *operation == Put && i < 2 {
                                operands.push(format!("ptr {}", arg.value.operand));
                            } else {
                                let word = self.word(&arg.value);
                                let tag = representation_kind(arg.value.ty, &self.module.types);
                                operands.push(format!("i64 {word}, i32 {tag}"));
                            }
                        }
                        let args = operands.join(", ");
                        if *operation == Put {
                            self.checked_line(format!("call void @imre_logrecord_put({args})"));
                            none()
                        } else {
                            let result = self.checked_instruction(format!(
                                "call ptr @imre_logrecord_new({args})"
                            ));
                            self.owned(Value {
                                ty: returns,
                                operand: result,
                                small_integer: false,
                            })
                        }
                    }
                    Read => {
                        let kind = representation_kind(returns, &self.module.types);
                        let word = self.checked_instruction(format!(
                            "call i64 @imre_logrecord_read(ptr {}, ptr {}, i32 {kind})",
                            args[0].value.operand, args[1].value.operand
                        ));
                        self.unpack_word(word, returns)
                    }
                    Update => {
                        self.void_call("imre_logrecord_update", &[&args[0].value, &args[1].value]);
                        none()
                    }
                    Message | Repr => self.call(
                        if *operation == Message {
                            "imre_logrecord_message"
                        } else {
                            "imre_logrecord_repr"
                        },
                        returns,
                        &[&args[0].value],
                    ),
                }
            }
            Builtin::Logging(operation) => {
                use crate::ir::LogOperation::*;
                let name = match operation {
                    Get => "imre_log_get",
                    HandlerRegister(_) => unreachable!(),
                    HandlerRename => "imre_log_handler_rename",
                    LockNew => "imre_log_lock_new",
                    LockAcquire => "imre_log_lock_acquire",
                    LockAcquireInt => "imre_log_lock_acquire_int",
                    LockRelease => "imre_log_lock_release",
                    LockCount => "imre_log_lock_count",
                    LockOwned => "imre_log_lock_owned",
                    LockLocked => "imre_log_lock_locked",
                    LockEnter => "imre_log_lock_enter",
                    LockExit => "imre_log_lock_exit",
                    LockReset => "imre_log_lock_reset",
                    HandlerLookup => "imre_log_handler_lookup",
                    HandlerNames => "imre_log_handler_names",
                    FileEncodingUsesUtf8 => "imre_sys_utf8_mode",
                    PrintActiveException => "imre_log_print_active_exception",
                    Handlers => "imre_log_handlers",
                    AddHandler => "imre_log_add_handler",
                    RemoveHandler => "imre_log_remove_handler",
                    WriteStream => "imre_text_output_write",
                    FlushStream => "imre_text_output_flush",
                    New => "imre_log_new",
                    StreamFile => "imre_text_output_file",
                    AddLevel => "imre_log_add_level",
                    LevelName => "imre_log_level_name",
                    LevelForName => "imre_log_level_for_name",
                    InvalidLevel => "imre_log_invalid_level",
                    Disable => "imre_log_disable",
                    EnabledCache => "imre_log_enabled_cache",
                    Names => "imre_log_names",
                    Numbers => "imre_log_numbers",
                    NamesCopy => "imre_log_names_copy",
                    DictConfig => "imre_log_dict_config",
                    DictConfigTyped => "imre_log_typed_dict_config",
                    FileConfig => "imre_log_file_config",
                    Disabled => "imre_log_disabled",
                    SetDisabled => "imre_log_set_disabled",
                    NewManager => "imre_log_manager_new",
                    Manager => "imre_log_manager",
                    ManagerRoot => "imre_log_manager_root",
                    ManagerDisable => "imre_log_manager_disable",
                    SetManagerDisable => "imre_log_manager_set_disable",
                    Propagate => "imre_log_propagate",
                    SetPropagate => "imre_log_set_propagate",
                    HasHandlers => "imre_log_has_handlers",
                    Name => "imre_log_name",
                    Parent => "imre_log_parent",
                    Children => "imre_log_children",
                    Root => "imre_log_root",
                    Level => "imre_log_level",
                    EffectiveLevel => "imre_log_effective_level",
                    SetLevel => "imre_log_set_level",
                    Enabled => "imre_log_is_enabled",
                    Emit => "imre_log_routed_record",
                };
                let values: Vec<_> = args.iter().map(|arg| &arg.value).collect();
                if returns == Type::None {
                    self.void_call(name, &values);
                    none()
                } else {
                    self.call(name, returns, &values)
                }
            }
            Builtin::RegexCollect { program, split } => {
                let text = &args[0].value.operand;
                let bytes = args[0].value.ty == Type::Bytes;
                let split = u32::from(*split);
                let call = match program {
                    imre_regex::Collection::Rows { program, .. } => {
                        let row = self.module.types.element(returns).unwrap();
                        let layout = self.output.record_layout(row);
                        let name = self.byte_array(program.clone());
                        format!(
                            "call ptr @imre_regex_collect_rows(ptr {text}, ptr @{name}, i64 {}, ptr @{layout}, i32 {})",
                            program.len(),
                            u32::from(bytes)
                        )
                    }
                    imre_regex::Collection::Literals(program) => {
                        let name = self.byte_array(program.clone());
                        let flags = split | (u32::from(bytes) << 1);
                        format!(
                            "call ptr @imre_regex_collect_literals(ptr {text}, ptr @{name}, i64 {}, i32 {flags})",
                            program.len()
                        )
                    }
                    imre_regex::Collection::Runs(members) => {
                        let name = self.byte_array(members.clone());
                        if members.len() == 256 {
                            let collect = if bytes {
                                "imre_regex_collect_bytes_runs"
                            } else {
                                "imre_regex_collect_runs"
                            };
                            format!("call ptr @{collect}(ptr {text}, ptr @{name}, i32 {split})")
                        } else {
                            format!(
                                "call ptr @imre_regex_collect_unicode_runs(ptr {text}, ptr @{name}, i64 {}, i32 {split})",
                                members.len()
                            )
                        }
                    }
                };
                let operand = self.checked_instruction(call);
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::RegexPurge => {
                let name = self.output.global_ref("imre_purge_regex".to_owned());
                self.line(format!("call void @{name}()"));
                none()
            }
            Builtin::RegexEscape => {
                let operand = self.instruction(format!(
                    "call ptr @imre_regex_escape(ptr {}, i32 {})",
                    args[0].value.operand,
                    u32::from(returns == Type::Bytes),
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::RegexSub(template) | Builtin::RegexLiteralSub(_, template) => {
                let layout = if returns == Type::Str {
                    "null".to_owned()
                } else {
                    format!("@{}", self.output.record_layout(returns))
                };
                let name = self.byte_array(template.clone());
                let (suffix, edges) = match builtin {
                    Builtin::RegexLiteralSub(edges, _) => ("_literal", format!(", i32 {}", edges.0)),
                    _ => ("", String::new()),
                };
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_regex_replace{suffix}(ptr {}, ptr {}, ptr @{name}, i64 {}, ptr {layout}{edges})",
                    args[0].value.operand,
                    args[1].value.operand,
                    template.len()
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::RegexSearchText { anchored, verbose } => {
                let pointer = self.checked_instruction(format!(
                    "call ptr @imre_regex_search_text(ptr {}, ptr {}, i1 {anchored}, i1 {verbose})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: returns,
                    operand: self.instruction(format!("ptrtoint ptr {pointer} to i64")),
                    small_integer: false,
                }
            }
            Builtin::RegexSearch(_) | Builtin::RegexMatchStart(_) | Builtin::RegexFullMatch => {
                let (suffix, region) = match args.as_slice() {
                    [_, _] => ("", String::new()),
                    [_, _, pos, end] => ("_region", format!(", i64 {}, i64 {}", pos.value.operand, end.value.operand)),
                    _ => unreachable!("invalid regex execution arguments"),
                };
                let pointer = self.checked_instruction(format!(
                    "call ptr @imre_regex_execute{suffix}(ptr {}, ptr {}, i32 {}, i32 {}{region})",
                    args[0].value.operand,
                    args[1].value.operand,
                    u32::from(args[1].value.ty == Type::Bytes),
                    match builtin {
                        Builtin::RegexFullMatch => 2,
                        Builtin::RegexMatchStart(_) => 1,
                        _ => 0,
                    },
                ));
                Value {
                    ty: returns,
                    operand: self.instruction(format!("ptrtoint ptr {pointer} to i64")),
                    small_integer: false,
                }
            }
            Builtin::RegexFindIter => self.call(
                if self.uses_regex_positions {
                    "imre_regex_finditer_positions"
                } else {
                    "imre_regex_finditer"
                },
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::RegexGroupDict => {
                let types = &self.module.types;
                let mixed = types.plain_dict(returns)
                    .and_then(|(_, value)| types.payload(value))
                    .is_some_and(|item| types.is_text_bytes_union(item));
                let symbol = if mixed {
                    "imre_regex_groupdict_union"
                } else {
                    "imre_regex_groupdict"
                };
                self.call(symbol, returns, &[&args[0].value])
            }
            Builtin::RegexCapture { operation, known } => {
                let (group, named) = args.get(1).map_or_else(
                    || (small(0).operand, 0),
                    |arg| (self.word(&arg.value), u8::from(arg.value.ty == Type::Str)),
                );
                let receiver = &args[0].value.operand;
                let call = match operation {
                    RegexCapture::Absent => format!(
                        "call i32 @imre_regex_present(ptr {receiver}, i64 {group}, i32 {named})"
                    ),
                    RegexCapture::Start | RegexCapture::End => format!(
                        "call i64 @imre_regex_bound(ptr {receiver}, i64 {group}, i32 {named}, i32 {})",
                        u8::from(*operation == RegexCapture::End)
                    ),
                    RegexCapture::Group => format!(
                        "call ptr @imre_regex_group(ptr {receiver}, i64 {group}, i32 {named})"
                    ),
                };
                let operand = if *known {
                    self.instruction(call)
                } else {
                    self.checked_instruction(call)
                };
                let operand = if *operation == RegexCapture::Absent {
                    self.instruction(format!("icmp eq i32 {operand}, 0"))
                } else if matches!(returns, Type::Optional(_)) {
                    self.instruction(format!("ptrtoint ptr {operand} to i64"))
                } else {
                    operand
                };
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::Path(operation) => self.path_builtin(*operation, &args, returns),
            Builtin::PosixPath(operation) => self.posix_path_builtin(*operation, &args, returns),
            Builtin::Fnmatch(operation) => {
                use crate::ir::FnmatchOperation;
                let first = &args[0].value;
                match operation {
                    FnmatchOperation::Parts => {
                        let tuple = self.record(returns);
                        self.line(format!(
                            "call void @imre_fnmatch_parts(ptr {}, ptr {}, ptr {}, ptr {})",
                            first.operand,
                            args[1].value.operand,
                            args[2].value.operand,
                            tuple.operand
                        ));
                        tuple
                    }
                    FnmatchOperation::Translate => {
                        let name = if first.ty == Type::Bytes {
                            "imre_fnmatch_translate_bytes"
                        } else {
                            "imre_fnmatch_translate"
                        };
                        self.call(name, returns, &[first])
                    }
                    FnmatchOperation::Match { .. } => {
                        let pat = &args[1].value;
                        let value = self.checked_instruction(format!(
                            "call i32 @imre_fnmatch(ptr {}, ptr {}, i32 {}, i32 {})",
                            first.operand,
                            pat.operand,
                            u32::from(first.ty == Type::Bytes),
                            u32::from(pat.ty == Type::Bytes)
                        ));
                        Value {
                            ty: Type::Bool,
                            operand: self.instruction(format!("icmp ne i32 {value}, 0")),
                            small_integer: false,
                        }
                    }
                    FnmatchOperation::Filter { inverse } => {
                        let pat = &args[1].value;
                        let operand = self.checked_instruction(format!(
                            "call ptr @imre_fnmatch_filter(ptr {}, ptr {}, i32 {}, i32 {})",
                            first.operand,
                            pat.operand,
                            u32::from(pat.ty == Type::Bytes),
                            u32::from(*inverse)
                        ));
                        self.owned(Value {
                            ty: returns,
                            operand,
                            small_integer: false,
                        })
                    }
                }
            }
            Builtin::Process(operation, _) => self.process_builtin(*operation, &args, returns),
            Builtin::WarningFormat { entry, environment } => {
                let line = self.optional_object_pointer(&args[5].value);
                let layout = self.output.record_layout(*entry);
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_warning_format(ptr {}, ptr {}, ptr {}, ptr {}, i64 {}, ptr {line}, ptr {}, ptr {}, i32 {}, ptr @{layout})",
                    args[0].value.operand, args[1].value.operand, args[2].value.operand,
                    args[3].value.operand, args[4].value.operand, args[6].value.operand,
                    args[7].value.operand, u32::from(*environment)));
                Value {
                    ty: Type::Str,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::WarningWrite { stdout } => {
                let file = self.optional_object_pointer(&args[0].value);
                self.checked_line(format!(
                    "call void @imre_warning_write(ptr {file}, ptr {}, i32 {})",
                    args[1].value.operand,
                    u32::from(*stdout)
                ));
                Value {
                    ty: Type::None,
                    operand: "0".into(),
                    small_integer: false,
                }
            }
            Builtin::WarningEmit{category,entry,environment,line,..}=>{
                let layout=self.output.record_layout(*entry);
                self.checked_line(format!("call void @imre_warning_emit(ptr {}, i64 {}, ptr {}, ptr {}, ptr {}, ptr {}, i32 {category}, i32 {line}, i32 {}, ptr @{layout})",
                    args[0].value.operand,args[1].value.operand,args[2].value.operand,
                    args[3].value.operand,args[4].value.operand,args[5].value.operand,u32::from(*environment)));
                none()
            }
            Builtin::CheckDeprecation { line } => {
                let show = self.checked_instruction(format!(
                    "call i32 @imre_check_deprecation(ptr {}, ptr {}, i32 {line})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {show}, 0")),
                    small_integer: false,
                }
            }
            Builtin::WarningFilter { category, invalid } => {
                let append = self.instruction(format!("zext i1 {} to i32", args[6].value.operand));
                self.checked_line(format!(
                    "call void @imre_warning_filter(ptr {}, ptr {}, ptr {}, ptr {}, ptr {}, i64 {}, i32 {append}, i32 {category}, i32 {invalid})",
                    args[0].value.operand, args[1].value.operand, args[2].value.operand,
                    args[3].value.operand, args[4].value.operand, args[5].value.operand
                ));
                none()
            }
            Builtin::WarningScopeEnter | Builtin::WarningScopeExit => {
                self.line(if matches!(builtin, Builtin::WarningScopeEnter) {
                    "call void @imre_warning_scope_enter()"
                } else {
                    "call void @imre_warning_scope_exit()"
                });
                none()
            }
            Builtin::WarningReset => {
                self.void_call("imre_warning_reset", &[]);
                none()
            }
            Builtin::SignalPause => {
                self.line("call void @imre_signal_pause()");
                self.check_interrupt();
                none()
            }
            Builtin::TimeSleep => {
                self.void_call("imre_time_sleep", &[&args[0].value]);
                none()
            }
            Builtin::PercentFormat | Builtin::PercentFormatWithMethods(_) => {
                let name = match args[1].value.ty {
                    Type::ObjectValue => "imre_str_percent_object",
                    Type::Dict(_) => "imre_str_percent_dict",
                    ty if self.module.types.element(ty) == Some(Type::ObjectValue) => {
                        "imre_str_percent_pack"
                    }
                    Type::Str => "imre_str_percent_text",
                    Type::Int => "imre_str_percent_int",
                    Type::Float => "imre_str_percent_float",
                    Type::Tuple(_) => "imre_str_percent_tuple",
                    _ => unreachable!("checked percent operand"),
                };
                self.call(name, Type::Str, &[&args[0].value, &args[1].value])
            }
            Builtin::Mktime if args.len() == 3 => self.call(
                "imre_mktime_indexed",
                Type::Float,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::Mktime => self.call(
                "imre_mktime",
                Type::Float,
                &[&args[0].value, &args.get(1).unwrap_or(&args[0]).value],
            ),
            Builtin::MktimeOffset => self.call(
                "imre_mktime_offset",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::TimeSequenceLength => {
                self.call("imre_time_sequence_length", Type::Int, &[&args[0].value])
            }
            Builtin::TimeComponent => {
                self.call("imre_time_component", Type::Int, &[&args[0].value])
            }
            Builtin::TimeExtras => {
                let payload = &args[0].value.operand;
                let zone = self.word(&args[1].value);
                let offset = self.word(&args[2].value);
                self.line(format!(
                    "call void @imre_time_extras(ptr {payload}, i64 {zone}, i64 {offset})"
                ));
                none()
            }
            Builtin::TimeExtra(zone) => {
                let payload = &args[0].value.operand;
                let word = self.instruction(format!(
                    "call i64 @imre_time_extra(ptr {payload}, i1 {zone})"
                ));
                self.unpack_word(word, returns)
            }
            Builtin::ClockParts(utc) => {
                let layout = self.output.record_layout(returns);
                let stamp = &args[0].value;
                let function = if stamp.ty == Type::Int {
                    "imre_clock_int_parts"
                } else {
                    "imre_clock_parts"
                };
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @{function}({} {}, i1 {utc}, ptr @{layout})",
                        stamp.ty.llvm(),
                        stamp.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::WallTime => self.call("imre_wall_time", Type::Float, &[]),
            Builtin::MonotonicTime { nanos: false } => {
                self.call("imre_monotonic_time", Type::Float, &[])
            }
            Builtin::MonotonicTime { nanos: true } => {
                self.call("imre_monotonic_time_ns", Type::Int, &[])
            }
            Builtin::JsonEmptyObject => self.call("imre_json_empty_object", returns, &[]),
            Builtin::PythonAst(operation) => {
                let mut words = std::array::from_fn::<_, 5, _>(|_| "0".to_owned());
                assert!(args.len() <= words.len());
                for (word, arg) in words.iter_mut().zip(&args) {
                    *word = self.word(&arg.value);
                }
                let [a, b, c, d, e] = words;
                let word = self.checked_instruction(format!(
                    "call i64 @{}(i64 {a}, i64 {b}, i64 {c}, i64 {d}, i64 {e})",
                    operation.symbol()
                ));
                self.unpack_word(word, returns)
            }
            Builtin::Document(operation) => {
                let mut words = ["0".to_owned(), "0".to_owned(), "0".to_owned()];
                for (word, arg) in words.iter_mut().zip(&args) {
                    *word = self.word(&arg.value);
                }
                let [a, b, c] = words;
                let word = self.checked_instruction(format!(
                    "call i64 @{}(i64 {a}, i64 {b}, i64 {c})",
                    operation.symbol()
                ));
                self.unpack_word(word, returns)
            }
            Builtin::CacheNew | Builtin::ModuleCache(_) | Builtin::CacheClear => {
                let state_ty = if matches!(builtin, Builtin::CacheClear) {
                    args[0].value.ty
                } else {
                    returns
                };
                let (key, value) = self
                    .module
                    .types
                    .mapping(state_ty.cache_table().unwrap())
                    .unwrap();
                let key = representation_kind(key, &self.module.types);
                let value = representation_kind(value, &self.module.types);
                if !matches!(builtin, Builtin::CacheClear) {
                    let create = match builtin {
                        Builtin::ModuleCache(id) => {
                            format!("@imre_module_cache(i64 {id}, i32 {key}, i32 {value})")
                        }
                        _ => format!("@imre_cache_new(i32 {key}, i32 {value})"),
                    };
                    let operand = self.instruction(format!("call ptr {create}"));
                    self.owned(Value {
                        ty: returns,
                        operand,
                        small_integer: false,
                    })
                } else {
                    self.line(format!(
                        "call void @imre_cache_clear(ptr {}, i32 {key}, i32 {value})",
                        args[0].value.operand
                    ));
                    Value {
                        ty: Type::None,
                        operand: "0".into(),
                        small_integer: false,
                    }
                }
            }
            Builtin::EmptyPartial => self.empty_partial(&args[0].value),
            Builtin::CallableContext | Builtin::ConstructorClass => {
                let address = self.callable_context_slot(&args[0].value);
                let value = Value {
                    ty: returns,
                    operand: self.instruction(format!("load ptr, ptr {address}")),
                    small_integer: false,
                };
                self.retain(&value);
                self.owned(value)
            }
            Builtin::CacheParameter(typed) => {
                let operand = self.instruction(format!(
                    "call ptr @imre_callable_cache_parameter(ptr {}, i32 {})",
                    args[0].value.operand,
                    u32::from(*typed)
                ));
                self.owned(Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                })
            }
            Builtin::CacheTable => self.call("imre_cache_table", returns, &[&args[0].value]),
            Builtin::CacheProbe(capacity) => {
                let key = self.key_word(&args[1].value);
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call i1 @imre_cache_probe(ptr {}, i64 {key}, i64 {capacity})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::CacheInsert(capacity) => {
                let key = self.key_word(&args[1].value);
                let value = self.word(&args[2].value);
                self.checked_line(format!(
                    "call void @imre_cache_insert(ptr {}, i64 {key}, i64 {value}, i64 {capacity})",
                    args[0].value.operand
                ));
                Value {
                    ty: Type::None,
                    operand: "0".into(),
                    small_integer: false,
                }
            }
            Builtin::CacheStat(field) => {
                let operand = self.instruction(format!(
                    "call i64 @imre_cache_stat(ptr {}, i32 {field})",
                    args[0].value.operand
                ));
                self.owned(Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                })
            }
            Builtin::HashStr => self.call("imre_string_hash", returns, &[&args[0].value]),
            Builtin::HashBytes => self.call("imre_bytes_hash", returns, &[&args[0].value]),
            Builtin::WordField(_) => unreachable!("word fields lower through word_builtin"),
            Builtin::FractionHash(numerator, denominator) => {
                let [n, d] = [numerator, denominator].map(|index| {
                    let pointer = self.field_pointer(&args[0].value, *index);
                    self.field_value(&pointer, Type::Int)
                });
                self.call("imre_fraction_hash", Type::Int, &[&n, &d])
            }
            Builtin::HashTuple => {
                let value = &args[0].value;
                // Every top-level union member is a tuple. Its descriptor
                // carries the concrete length and layout of the borrowed root.
                let tuple = if matches!(value.ty, Type::Union(_)) {
                    let address = self.instruction(format!("and i64 {}, -8", value.operand));
                    self.instruction(format!("inttoptr i64 {address} to ptr"))
                } else {
                    value.operand.clone()
                };
                Value {
                    ty: Type::Int,
                    operand: self.checked_instruction(format!("call i64 @imre_tuple_hash(ptr {tuple})")),
                    small_integer: false,
                }
            }
            Builtin::HashRecord => Value {
                ty: Type::Int,
                operand: self.checked_instruction(format!(
                    "call i64 @imre_projected_hash(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::JsonLoadsPredicate(key, literal) => {
                let key = self.json_key(key);
                let literal = self.json_key(literal);
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_json_loads_predicate(ptr {}, {key}, {literal})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::JsonLoads => {
                let function = if args[0].value.ty == Type::Bytes {
                    "imre_json_loads_bytes"
                } else {
                    "imre_json_loads"
                };
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @{function}(ptr {})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::JsonEncoderNew => {
                let [ascii, nan, sort] = std::array::from_fn(|index| {
                    self.instruction(format!("zext i1 {} to i32", args[index].value.operand))
                });
                Value {
                    ty: returns,
                    operand: self.instruction(format!(
                        "call ptr @imre_json_encoder_new(i32 {ascii}, i32 {nan}, i32 {sort})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::JsonEncoderEncode(schema) => {
                let schema = self.json_schema(*schema);
                let word = self.word(&args[1].value);
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_json_encoder_encode(ptr {}, i64 {word}, ptr @{schema})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::JsonDecoderNew => self.call("imre_json_decoder_new", returns, &[]),
            Builtin::JsonDecoderMemo => {
                self.call("imre_json_decoder_memo", returns, &[&args[0].value])
            }
            Builtin::JsonDecoderDecode => self.call(
                "imre_json_decoder_decode",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::JsonSelect(path) => self.json_select(path, returns, &args),
            Builtin::JsonFieldIndex { key, required } => {
                self.json_field_index(key, *required, &args)
            }
            Builtin::JsonProjectIndex => self.json_project_index(returns, &args),
            Builtin::JsonSortedField(field) => {
                let name = self.byte_array(field.as_bytes().to_vec());
                let reverse = self.instruction(format!("zext i1 {} to i32", args[1].value.operand));
                let pointer = self.checked_instruction(format!(
                    "call ptr @imre_json_sorted_field(ptr {}, ptr @{name}, i64 {}, i32 {reverse})",
                    args[0].value.operand,
                    field.len()
                ));
                Value {
                    ty: returns,
                    operand: self.instruction(format!("ptrtoint ptr {pointer} to i64")),
                    small_integer: false,
                }
            }
            Builtin::JsonIndex => self.call(
                match args[1].value.ty {
                    Type::Int => "imre_json_index",
                    Type::Str | Type::StrLiteral(_) => "imre_json_key",
                    Type::JsonValue | Type::JsonRoot => "imre_json_subscript",
                    _ => unreachable!("checked JSON subscript"),
                },
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::JsonIter => {
                let function = if args[0].value.ty == Type::JsonObject {
                    "imre_json_object_keys"
                } else {
                    "imre_json_iter"
                };
                self.call(function, returns, &[&args[0].value])
            }
            Builtin::JsonLen => self.call("imre_json_len", returns, &[&args[0].value]),
            Builtin::JsonGet { key, fallback } => {
                self.json_get(key.as_deref(), *fallback, returns, &args)
            }
            Builtin::JsonAdd => {
                self.call("imre_json_add", returns, &[&args[0].value, &args[1].value])
            }
            Builtin::JsonAddFields(a, b) => self.json_add_fields(a, b, &args),
            Builtin::JsonSetField(_) => {
                self.checked_status(format!(
                    "call i32 @imre_json_set_field(ptr {}, ptr {}, ptr {})",
                    args[1].value.operand, args[2].value.operand, args[0].value.operand
                ));
                none()
            }
            Builtin::JsonGetReceiver => {
                self.call("imre_json_get_receiver", returns, &[&args[0].value])
            }
            Builtin::JsonEqual | Builtin::JsonContains => {
                let function = if matches!(builtin, Builtin::JsonEqual) {
                    "imre_json_equal"
                } else {
                    "imre_json_contains"
                };
                let equal = self.checked_instruction(format!(
                    "call i32 @{function}(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {equal}, 0")),
                    small_integer: false,
                }
            }
            Builtin::JsonIsInstance(mask) => {
                let value = self.optional_object_pointer(&args[0].value);
                let bit = self.instruction(format!(
                    "call i32 @imre_json_is_instance(ptr {value}, i32 {mask})"
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {bit}, 0")),
                    small_integer: false,
                }
            }
            Builtin::TomllibSelect(path) => self.tomllib_select(path, returns, &args),
            Builtin::TomlKeys => self.call("imre_toml_keys", Type::StringKeys, &[&args[0].value]),
            Builtin::JsonDecode(schema) | Builtin::TomlDecode(schema) => {
                let format = if matches!(builtin, Builtin::TomlDecode(_)) {
                    "toml"
                } else {
                    "json"
                };
                let schema = self.json_schema(*schema);
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_{format}_decode(ptr {}, ptr @{schema})",
                        args[0].value.operand,
                    )),
                    small_integer: false,
                }
            }
            Builtin::JsonEncode(schema)
            | Builtin::JsonDumps(schema)
            | Builtin::JsonDump(schema) => {
                let word = self.word(&args[0].value);
                let ascii = self.instruction(format!("zext i1 {} to i32", args[2].value.operand));
                let indent = self.word(&args[1].value);
                let operand = if matches!(builtin, Builtin::JsonEncode(_)) {
                    let schema = self.json_schema(*schema);
                    self.checked_instruction(format!("call ptr @imre_json_encode(i64 {word}, ptr @{schema}, i64 {indent}, i32 {ascii})"))
                } else {
                    let indent_ty = self
                        .module
                        .types
                        .payload(args[1].value.ty)
                        .unwrap_or(args[1].value.ty);
                    let text_indent =
                        u32::from(matches!(indent_ty, Type::Str | Type::StrLiteral(_)));
                    let nan = self.instruction(format!("zext i1 {} to i32", args[3].value.operand));
                    let sort =
                        self.instruction(format!("zext i1 {} to i32", args[4].value.operand));
                    let separators = self.word(&args[5].value);
                    let sep_schema = self.json_schema(args[5].value.ty);
                    let schema = self.json_schema(*schema);
                    let common = format!(
                        "i64 {word}, ptr @{schema}, i64 {indent}, i32 {text_indent}, i32 {ascii}, i32 {nan}, i32 {sort}, i64 {separators}, ptr @{sep_schema}"
                    );
                    if matches!(builtin, Builtin::JsonDump(_)) {
                        self.checked_instruction(format!(
                            "call i32 @imre_json_dump({common}, ptr {})",
                            args[6].value.operand
                        ));
                        "0".to_owned()
                    } else {
                        self.checked_instruction(format!("call ptr @imre_json_dumps({common})"))
                    }
                };
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::SortByKeys(_)
            | Builtin::SortByComparator
            | Builtin::SortDetach
            | Builtin::ListExtendBuffer
            | Builtin::ListExtendSnapshot
            | Builtin::ListExtendUnhinted
            | Builtin::SortRestore
            | Builtin::StringJoin
            | Builtin::ObjectListJoin
            | Builtin::StringFormat(_)
            | Builtin::FormatField(_)
            | Builtin::StringReplace
            | Builtin::FloatFormat { .. }
            | Builtin::HexFormat { .. }
            | Builtin::Abs => self.stdlib_builtin(builtin, &args),
            Builtin::TupleCacheNew => return self.record(returns),
            Builtin::TupleCacheResult => Value {
                ty: returns,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_record_try_cached_result(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::GlobalGet(_) | Builtin::MutableGlobalGet(_) => {
                unreachable!("the checked body emits name reads")
            }
            Builtin::GlobalSet(slot) => {
                let value = &args[0].value;
                self.retain(value);
                self.publish_global(*slot, value, matches!(value.ty, Type::Callable(_)));
                none()
            }
            Builtin::MutableGlobalSet(slot) => {
                let value = self.own_operand(args.into_iter().next().unwrap());
                self.forget(&value);
                self.publish_global(*slot, &value, true);
                return none();
            }
            Builtin::StringIterationList => {
                self.call("imre_string_iterable_list", returns, &[&args[0].value])
            }
            Builtin::UnionInject => {
                let value = self.own_operand(args.into_iter().next().unwrap());
                return self.union_inject(value, returns);
            }
            Builtin::FindTypedAttribute => self.call("imre_record_find_typed_attribute", returns, &[&args[0].value, &args[1].value]),
            Builtin::SetTypedAttribute => {
                let word = Value { ty: Type::Int, operand: self.word(&args[2].value), small_integer: false };
                self.call("imre_record_set_typed_attribute", returns, &[&args[0].value, &args[1].value, &word])
            }
            Builtin::DeleteTypedAttribute => self.call("imre_record_delete_typed_attribute", returns, &[&args[0].value, &args[1].value]),
            Builtin::ExactRecord(class) => Value {
                ty: Type::Bool,
                operand: self.exact_record_test(&args[0].value, *class),
                small_integer: false,
            },
            Builtin::UnionProject => {
                let value = self.own_operand(args.into_iter().next().unwrap());
                return self.union_project(value, returns);
            }
            Builtin::AnnotationRef => self.call(
                "imre_annotation_ref",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::AnnotationIs => {
                let bit = self.instruction(format!(
                    "call i32 @imre_annotation_is(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {bit}, 0")),
                    small_integer: false,
                }
            }
            Builtin::IsBuiltinSubclass => {
                let result = self.instruction(format!(
                    "call i32 @imre_builtin_issubclass(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {result}, 0")),
                    small_integer: false,
                }
            }
            Builtin::IsInstance(classes) => Value {
                ty: Type::Bool,
                operand: self.instance_test(&args[0].value, classes),
                small_integer: false,
            },
            Builtin::Bool => self.truth(&args[0].value),
            Builtin::Input => self.call("imre_input", Type::Str, &[]),
            Builtin::GetPass => {
                let stream = self.optional_object_pointer(&args[1].value);
                let echo = self.optional_object_pointer(&args[2].value);
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_getpass(ptr {}, ptr {stream}, ptr {echo})", args[0].value.operand
                ));
                Value { ty: Type::Str, operand, small_integer: false }
            }
            Builtin::InputSelectStdout => self.call("imre_input_select_stdout", Type::TextIO, &[]),
            Builtin::InputFinish => self.call(
                "imre_input_finish",
                Type::Str,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::Chr => self.call("imre_chr", Type::Str, &[&args[0].value]),
            Builtin::UnicodePropertyOfOrdinal(property) => self.call(
                &format!("imre_unicode_{}_of_ordinal", property.name()),
                Type::Str,
                &[&args[0].value],
            ),
            Builtin::Random(op) => {
                use crate::ir::RandomOperation::*;
                let values: Vec<_> = args.iter().map(|arg| &arg.value).collect();
                match op {
                    Shuffle => {
                        let symbol = if values[0].ty == Type::ListInt {
                            "imre_random_shuffle_int_list"
                        } else {
                            "imre_random_shuffle_list"
                        };
                        self.void_call(symbol, &values);
                        none()
                    }
                    Float => self.call("imre_random_float", Type::Float, &[]),
                    Bits => self.call("imre_random_bits", Type::Int, &values),
                    ChoiceIndex { secure } => {
                        let symbol = if *secure {
                            "imre_secrets_choice_index"
                        } else {
                            "imre_random_choice_index"
                        };
                        self.call(symbol, Type::Int, &values)
                    }
                    Seed => {
                        let (symbol, params) = match values[0].ty {
                            Type::None => ("imre_random_seed_none", &[][..]),
                            Type::Int => ("imre_random_seed_int", &values[..1]),
                            Type::Str => ("imre_random_seed_str", &values[..1]),
                            Type::Bytes => ("imre_random_seed_bytes", &values[..1]),
                            _ => unreachable!("checked random seed"),
                        };
                        self.void_call(symbol, params);
                        none()
                    }
                    Randrange | Randint | ChoiceRange { .. } | RandrangeOne => {
                        let mode = match op {
                            Randrange => 0,
                            Randint => 1,
                            ChoiceRange { secure: false } => 2,
                            ChoiceRange { secure: true } => 4,
                            RandrangeOne => 3,
                            _ => unreachable!(),
                        };
                        let operand = self.checked_instruction(format!(
                            "call i64 @imre_random_progression(i64 {}, i64 {}, i64 {}, i32 {mode})",
                            values[0].operand, values[1].operand, values[2].operand
                        ));
                        self.owned(Value {
                            ty: Type::Int,
                            operand,
                            small_integer: false,
                        })
                    }
                }
            }
            Builtin::Ord => {
                let value = &args[0].value;
                let kind = representation_kind(value.ty, &self.module.types);
                let word = self.word(value);
                Value {
                    ty: Type::Int,
                    operand: self
                        .checked_instruction(format!("call i64 @imre_ord(i64 {word}, i32 {kind})")),
                    small_integer: true,
                }
            }
            Builtin::SysStdin => self.call("imre_sys_stdin", Type::TextIO, &[]),
            Builtin::SysStdout => {
                let pointer = self.checked_instruction("call ptr @imre_sys_stdout()");
                Value {
                    ty: returns,
                    operand: if returns == Type::TextIO {
                        pointer
                    } else {
                        self.instruction(format!("ptrtoint ptr {pointer} to i64"))
                    },
                    small_integer: false,
                }
            }
            Builtin::TargetLittleEndian => {
                // Lane zero holds the byte at the lowest address in the LLVM target's layout.
                let first =
                    self.instruction("extractelement <2 x i8> bitcast (i16 1 to <2 x i8>), i32 0");
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp eq i8 {first}, 1")),
                    small_integer: false,
                }
            }
            Builtin::SysOriginalOutput { stderr } => Value {
                ty: returns,
                operand: self.instruction(format!(
                    "call ptr @imre_sys_original_output(i32 {})",
                    u32::from(*stderr)
                )),
                small_integer: false,
            },
            Builtin::SysStdoutSet => {
                let word = self.word(&args[0].value);
                self.line(format!("call void @imre_sys_stdout_set(i64 {word})"));
                none()
            }
            Builtin::SysStdoutDelete => {
                self.void_call("imre_sys_stdout_del", &[]);
                none()
            }
            Builtin::RequireObjectReceiver => {
                self.require_object_receiver(&args[0].value, &args[1].value, returns)
            }
            Builtin::TextWrapper => self.call(
                "imre_text_wrapper_new",
                returns,
                &[
                    &args[0].value,
                    &args[1].value,
                    &args[2].value,
                    &args[3].value,
                    &args[4].value,
                    &args[5].value,
                    &args[6].value,
                ],
            ),
            Builtin::TextWrapperPrepare => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_text_wrapper_new(ptr null, i64 {}, i64 {}, i64 {}, i1 {}, i1 {}, i1 {})",
                    args[0].value.operand, args[1].value.operand, args[2].value.operand,
                    args[3].value.operand, args[4].value.operand, args[5].value.operand,
                )),
                small_integer: false,
            },
            Builtin::TextWrapperAttach { field } => {
                let reader = if args[5].value.ty == Type::None {
                    "null".into()
                } else {
                    self.indirect_entry(&args[5].value)
                };
                self.checked_line(format!(
                    "call void @imre_text_wrapper_attach(ptr {}, ptr {}, i64 {field}, i1 {}, i1 {}, i1 {}, ptr {reader})",
                    args[0].value.operand, args[1].value.operand, args[2].value.operand,
                    args[3].value.operand, args[4].value.operand,
                ));
                none()
            }
            Builtin::TextWrapperProxy(mode) => {
                let raw = self.checked_instruction(format!(
                    "call ptr @imre_text_wrapper_proxy(ptr {}, i32 {})",
                    args[0].value.operand, *mode as u32,
                ));
                Value {
                    ty: returns,
                    operand: if matches!(mode, ir::ProxyAccess::Optional) {
                        self.instruction(format!("ptrtoint ptr {raw} to i64"))
                    } else {
                        raw
                    },
                    small_integer: false,
                }
            }
            Builtin::TextWrapperBuffer { detach } => {
                let raw = self.checked_instruction(format!(
                    "call ptr @imre_text_wrapper_buffer(ptr {}, i1 {detach})",
                    args[0].value.operand,
                ));
                Value {
                    ty: returns,
                    operand: if *detach {
                        raw
                    } else {
                        self.instruction(format!("ptrtoint ptr {raw} to i64"))
                    },
                    small_integer: false,
                }
            }
            Builtin::TextWrapperRead { line } => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_text_wrapper_read(ptr {}, i64 {}, i1 {line})",
                    args[0].value.operand, args[1].value.operand,
                )),
                small_integer: false,
            },
            Builtin::FileClassText { module } => Value {
                ty: Type::Str,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_file_class_text(ptr {}, i1 {module})",
                    args[0].value.operand,
                )),
                small_integer: false,
            },
            Builtin::FileQuery(query) => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call i1 @imre_file_query(ptr {}, i32 {})",
                    args[0].value.operand, *query as u32,
                )),
                small_integer: false,
            },
            Builtin::TextMetadata { errors } => {
                let lookup = format!(
                    "call ptr @imre_text_metadata(ptr {}, i32 {})",
                    args[0].value.operand,
                    u32::from(*errors)
                );
                let raw = if matches!(args[0].value.ty, Type::TextOutput | Type::BinaryIO) {
                    // StringIO returns None. Binary streams and codec writers
                    // can raise AttributeError on a required metadata read.
                    self.checked_instruction(lookup)
                } else {
                    self.instruction(lookup)
                };
                Value {
                    ty: returns,
                    operand: if returns == Type::Str {
                        raw
                    } else {
                        self.instruction(format!("ptrtoint ptr {raw} to i64"))
                    },
                    small_integer: false,
                }
            }
            Builtin::BuiltinsLast => self.call("imre_builtins_last", returns, &[]),
            Builtin::FnmatchFunction { normcase } => {
                let name = if *normcase { "fnmatch" } else { "fnmatchcase" };
                let root = self.output.global_ref(format!("static_function_{name}"));
                self.static_functions.insert(root.clone());
                self.rooted_record(returns, &root, |emitter| {
                    let layout = emitter.callable_layout("callable");
                    let value = emitter.record_with_layout(returns, layout);
                    emitter.line(format!(
                        "store ptr @imre_{name}_callback, ptr {}",
                        value.operand
                    ));
                    value
                })
            }
            Builtin::BuiltinsLen => {
                let layout = self.callable_layout("callable");
                let value = Value {
                    ty: returns,
                    operand: self
                        .checked_pointer(format!("call ptr @imre_builtins_len(ptr @{layout})")),
                    small_integer: false,
                };
                self.owned(value)
            }
            Builtin::BuiltinsSetLen => {
                self.void_call("imre_builtins_set_len", &[&args[0].value]);
                none()
            }
            Builtin::BuiltinsHasLast | Builtin::SysHasStdout => {
                let symbol = if matches!(builtin, Builtin::BuiltinsHasLast) {
                    "imre_builtins_has_last"
                } else {
                    "imre_sys_has_stdout"
                };
                let bit = self.instruction(format!("call i32 @{symbol}()"));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {bit}, 0")),
                    small_integer: false,
                }
            }
            Builtin::BuiltinsDeleteLast => {
                self.void_call("imre_builtins_del_last", &[]);
                none()
            }
            Builtin::BuiltinsSetLast | Builtin::SysDisplayHook => {
                let value = &args[0].value;
                let kind = if value.ty == Type::ObjectValue {
                    u32::MAX
                } else {
                    representation_kind(value.ty, &self.module.types)
                };
                let word = self.word(value);
                if matches!(builtin, Builtin::SysDisplayHook) {
                    self.checked_line(format!(
                        "call void @imre_sys_displayhook(i32 {kind}, i64 {word})"
                    ));
                } else {
                    self.line(format!(
                        "call void @imre_builtins_set_last(i32 {kind}, i64 {word})"
                    ));
                }
                none()
            }
            Builtin::IntegerPower => {
                self.call("imre_int_pow", Type::Int, &[&args[0].value, &args[1].value])
            }
            Builtin::FloatIntegerPower => self.call(
                "imre_float_integer_pow",
                Type::Float,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::NonnegativePower => self.call(
                "imre_nonnegative_pow",
                Type::Float,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::NegativeIntegerPower => self.call(
                "imre_int_negative_pow",
                Type::Float,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::ModularPower => {
                self.output
                    .local_helper("imre_tagged_modpow", include_str!("llvm/tagged_modpow.ll"));
                self.call_with_effect(
                    "@imre_tagged_modpow",
                    None,
                    Type::Int,
                    &[&args[0].value, &args[1].value, &args[2].value],
                    true,
                    CallSite::default(),
                )
            }
            Builtin::SysArgv => self.call("imre_sys_argv", returns, &[]),
            Builtin::SysOrigArgv => self.call("imre_sys_orig_argv", returns, &[]),
            Builtin::StringTupleContains => self.call(
                "imre_str_tuple_contains",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::SysBuiltinModuleNames => Value {
                ty: returns,
                operand: self.checked_instruction("call ptr @imre_sys_builtin_module_names()"),
                small_integer: false,
            },
            Builtin::SysStdlibModuleNames => {
                let names = self.call("imre_sys_stdlib_module_names", returns, &[]);
                self.check_error();
                names
            }
            Builtin::SysImplementation => self.tuple(
                returns,
                &crate::version::implementation_values(&self.module.types),
                Some("sys_implementation"),
            ),
            Builtin::CanElideMapperFrames(mappers) => Value {
                ty: Type::Bool,
                operand: u8::from(mappers.iter().all(|&id| {
                    !self
                        .module
                        .source_frames
                        .get(id)
                        .is_some_and(Option::is_some)
                }))
                .to_string(),
                small_integer: false,
            },
            Builtin::SysGetFrameModuleName => {
                self.call("imre_sys_getframemodulename", returns, &[&args[0].value])
            }
            Builtin::SysVersionInfo { implementation } => {
                let root = if *implementation {
                    "sys_implementation_version"
                } else {
                    "sys_language_version"
                };
                self.tuple(
                    returns,
                    &crate::version::tuple_items(*implementation),
                    Some(root),
                )
            }
            Builtin::SysThreadInfo => {
                let text = self.module.types.optional(Type::Str);
                let field = |field| Expr {
                    ty: text,
                    kind: ExprKind::Builtin(Builtin::SysThreadText { field }, vec![]),
                };
                // The runtime ABI predates the lock field: name = 0, version = 1, lock = 2.
                self.tuple(
                    returns,
                    &[field(0), field(2), field(1)],
                    Some("sys_thread_info"),
                )
            }
            Builtin::SysThreadText { field } => {
                let pointer =
                    self.instruction(format!("call ptr @imre_sys_thread_text(i32 {field})"));
                Value {
                    ty: returns,
                    operand: self.instruction(format!("ptrtoint ptr {pointer} to i64")),
                    small_integer: false,
                }
            }
            Builtin::GeneratorJoin { .. } => unreachable!("unresolved generator frame"),
            Builtin::GeneratorFrameEnter(name) => {
                match self.module.source_frames.iter().flatten().next() {
                    Some(ir::SourceFrame::Module(_)) => {
                        self.enter_frame(Some(name));
                    }
                    Some(ir::SourceFrame::Depth | ir::SourceFrame::Bounded) => {
                        self.enter_frame(None);
                    }
                    None => unreachable!("unused generator frames were removed"),
                }
                none()
            }
            Builtin::GeneratorFrameLeave => {
                match self.module.source_frames.iter().flatten().next() {
                    Some(ir::SourceFrame::Module(_)) => {
                        self.line("call void @imre_named_frame_leave()")
                    }
                    Some(ir::SourceFrame::Depth | ir::SourceFrame::Bounded) => self.line("call void @imre_recursion_leave()"),
                    None => unreachable!("unused generator frames were removed"),
                }
                none()
            }
            Builtin::SysContextAwareWarnings => {
                let raw = self.instruction("call i64 @imre_sys_context_aware_warnings()");
                self.tag_small(&raw)
            }
            Builtin::SysGetRecursionLimit => {
                self.call("imre_sys_getrecursionlimit", Type::Int, &[])
            }
            Builtin::SysSetRecursionLimit => {
                self.void_call("imre_sys_setrecursionlimit", &[&args[0].value]);
                none()
            }
            Builtin::SysStreamText { descriptor, errors } => Value {
                ty: Type::Str,
                operand: self.instruction(format!(
                    "call ptr @imre_sys_stream_text(i32 {descriptor}, i32 {})",
                    u32::from(*errors)
                )),
                small_integer: false,
            },
            Builtin::SysEncoding(query) => {
                use crate::ir::SysEncoding;
                self.uses_string_interning = true;
                let function = match query {
                    SysEncoding::Locale => "imre_locale_encoding",
                    SysEncoding::Default => "imre_sys_default_encoding",
                    SysEncoding::Filesystem => "imre_sys_filesystem_encoding",
                    SysEncoding::FilesystemErrors => "imre_sys_filesystem_errors",
                };
                self.call(function, returns, &[])
            }
            Builtin::SysPlatform => self.call("imre_sys_platform", returns, &[]),
            Builtin::PlatformText(symbol) => self.call(symbol, returns, &[]),
            Builtin::SysMaxSize => self.call("imre_sys_maxsize", Type::Int, &[]),
            Builtin::SysIntern => {
                self.uses_string_interning = true;
                self.call("imre_sys_intern", Type::Str, &[&args[0].value])
            }
            Builtin::SysIsInterned => {
                self.uses_string_interning = true;
                let found = self.instruction(format!(
                    "call i32 @imre_sys_is_interned(ptr {})",
                    args[0].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {found}, 0")),
                    small_integer: false,
                }
            }
            Builtin::OsName => self.call("imre_os_name", returns, &[]),
            Builtin::OsLinesep => self.call("imre_os_linesep", returns, &[]),
            Builtin::OsPathsep => self.call("imre_os_pathsep", returns, &[]),
            Builtin::OsSeparator { alternate } => {
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_os_separator(i32 {})",
                    u32::from(*alternate)
                ));
                Value {
                    ty: returns,
                    operand: if *alternate {
                        self.instruction(format!("ptrtoint ptr {operand} to i64"))
                    } else {
                        operand
                    },
                    small_integer: false,
                }
            }
            Builtin::DocCaptureStart => {
                self.checked_line("call void @imre_doctest_capture_start()");
                none()
            }
            Builtin::DocCaptureTake => self.call("imre_doctest_capture_take", returns, &[]),
            Builtin::AsciiEscape => self.call("imre_ascii_escape", returns, &[&args[0].value]),
            Builtin::MarkMockCallList => Value {
                ty: Type::Bool,
                operand: self.instruction(format!(
                    "call i1 @imre_seq_mock_call_list(ptr {}, i1 true)",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::SysStreamWrite { stderr } => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call i64 @imre_sys_stream_write(i32 {}, ptr {})",
                    u32::from(*stderr),
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::SysStreamFlush { stderr } => {
                self.checked_line(format!(
                    "call void @imre_sys_stream_flush(i32 {})",
                    u32::from(*stderr)
                ));
                none()
            }
            Builtin::SystemExitNew { omit_none } => {
                let (kind, word) = args
                    .first()
                    .filter(|arg| !omit_none || arg.value.ty != Type::None)
                    .map_or((4, "0".to_owned()), |arg| {
                        (
                            representation_kind(arg.value.ty, &self.module.types),
                            self.word(&arg.value),
                        )
                    });
                Value {
                    ty: returns,
                    operand: self.instruction(format!(
                        "call ptr @imre_system_exit_new(i32 {kind}, i64 {word})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::SystemExitCode => {
                self.call("imre_system_exit_code", returns, &[&args[0].value])
            }
            Builtin::ExceptionFieldIdentity { reversed }
                if self
                    .module
                    .types
                    .value_callback(args[usize::from(*reversed)].value.ty)
                    .is_some() =>
            {
                let i = usize::from(*reversed);
                self.data_member_identity(&args[i].value, &args[1 - i].value)
            }
            Builtin::ObjectNumberOrder { op, reversed } => {
                let i = usize::from(*reversed);
                let other = &args[1 - i].value;
                debug_assert_eq!(args[i].value.ty, Type::ObjectValue);
                debug_assert!(matches!(other.ty, Type::Bool | Type::Int | Type::Float));
                let kind = representation_kind(other.ty, &self.module.types);
                let word = self.word(other);
                let op = match op {
                    Compare::Less => 0,
                    Compare::LessEqual => 1,
                    Compare::Greater => 2,
                    Compare::GreaterEqual => 3,
                    _ => unreachable!("two-operand numeric order"),
                };
                let bit = self.checked_instruction(format!(
                    "call i32 @imre_object_number_order(ptr {}, i32 {kind}, i64 {word}, i32 {op}, i32 {})",
                    args[i].value.operand,
                    u32::from(*reversed)
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {bit}, 0")),
                    small_integer: false,
                }
            }
            Builtin::SystemExitCodeEqual { reversed }
            | Builtin::ExceptionFieldIdentity { reversed } => {
                let i = usize::from(*reversed);
                let other = &args[1 - i].value;
                // Kind 5 denotes another object view in this ABI.
                let concrete_object = self.module.types.mapping(other.ty).is_some()
                    || matches!(builtin, Builtin::SystemExitCodeEqual { .. })
                        && matches!(other.ty, Type::PlainObject | Type::BytesIO | Type::StringIO);
                let kind = if matches!(builtin, Builtin::ExceptionFieldIdentity { .. })
                    && matches!(other.ty, Type::FunctionValue | Type::Callable(_))
                {
                    // The concrete callable may have a different argument
                    // or result view to the one used at boxing time. Its
                    // original record is compared without entering it.
                    WordKind::Function as u32
                } else if concrete_object {
                    17
                } else if matches!(builtin, Builtin::SystemExitCodeEqual { .. })
                    && matches!(other.ty, Type::List(_))
                {
                    18
                } else {
                    representation_kind(other.ty, &self.module.types)
                };
                let word = self.word(other);
                let function = if matches!(builtin, Builtin::ExceptionFieldIdentity { .. }) {
                    "imre_exception_field_identity"
                } else {
                    "imre_system_exit_code_equal"
                };
                let bit = self.instruction(format!(
                    "call i32 @{function}(ptr {}, i32 {kind}, i64 {word})",
                    args[i].value.operand
                ));
                if matches!(builtin, Builtin::SystemExitCodeEqual { .. }) {
                    self.check_error();
                }
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {bit}, 0")),
                    small_integer: false,
                }
            }
            Builtin::RaiseException => {
                self.checked_line(format!(
                    "call void @imre_error_set(ptr {})",
                    args.last().unwrap().value.operand
                ));
                // The runtime always transfers control to the exception handler.
                Value {
                    ty: returns,
                    operand: returns.initial().to_owned(),
                    small_integer: false,
                }
            }
            Builtin::ArgparseChoiceDigits(digits) => {
                self.line(format!(
                    "call void @imre_argparse_choice_digits(i64 {digits})"
                ));
                self.check_error();
                none()
            }
            Builtin::ArgparseText { usage, output } => {
                let file = args.get(2).map_or("null", |file| &file.value.operand);
                let text = self.checked_instruction(format!(
                    "call ptr @imre_argparse_text(ptr {}, ptr {}, i1 {usage}, i32 {}, ptr {file})",
                    args[0].value.operand, args[1].value.operand, *output as u32
                ));
                if returns == Type::None {
                    none()
                } else {
                    Value {
                        ty: Type::Str,
                        operand: text,
                        small_integer: false,
                    }
                }
            }
            Builtin::ParseArgs {
                namespace,
                children,
                process_argv,
            } => {
                let pair_layout = if matches!(returns, Type::Tuple(_)) {
                    format!("@{}", self.output.record_layout(returns))
                } else {
                    "null".to_owned()
                };
                let [schema, description, argv] = args.as_slice() else {
                    unreachable!()
                };
                let layout = self.output.record_layout(Type::Class(*namespace));
                let child_layouts = if children.is_empty() {
                    "null".to_owned()
                } else {
                    let size = children.len();
                    let slot = self.instruction(format!("alloca [{size} x ptr]"));
                    let layouts = children
                        .iter()
                        .map(|child| {
                            format!("ptr @{}", self.output.record_layout(Type::Class(*child)))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.line(format!("store [{size} x ptr] [{layouts}], ptr {slot}"));
                    slot
                };
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_argparse_parse(ptr @{layout}, ptr {child_layouts}, ptr {pair_layout}, ptr {}, ptr {}, ptr {}, i1 {process_argv})",
                        schema.value.operand, description.value.operand, argv.value.operand,
                    )),
                    small_integer: false,
                }
            }
            Builtin::TextOpen(mode) => {
                let path = &args[0].value.operand;
                let encoding = args.get(1).map_or_else(
                    || "null".to_owned(),
                    |enc| self.optional_object_pointer(&enc.value),
                );
                let call = if let Some(errors) = args.get(2) {
                    let errors = self.optional_object_pointer(&errors.value);
                    format!(
                        "call ptr @imre_text_open_errors(ptr {path}, i32 {mode}, ptr {encoding}, ptr {errors})"
                    )
                } else {
                    format!("call ptr @imre_text_open(ptr {path}, i32 {mode}, ptr {encoding})")
                };
                Value {
                    ty: Type::TextIO,
                    operand: self.checked_instruction(call),
                    small_integer: false,
                }
            }
            Builtin::DynamicOpen => {
                let tag = match args[0].value.ty {
                    Type::Str => 0,
                    Type::Bytes => 1,
                    Type::Path | Type::PurePath(_) => 6,
                    Type::Int => 7,
                    Type::Union(_) => 8,
                    _ => unreachable!("checked file argument"),
                };
                let source = self.word(&args[0].value);
                let word = self.checked_instruction(format!(
                    "call i64 @imre_dynamic_open(i64 {source}, i32 {tag}, ptr {}, i64 {}, i64 {}, i64 {}, i1 {})",
                    args[1].value.operand, args[2].value.operand, args[3].value.operand,
                    args[4].value.operand, args[5].value.operand,
                ));
                let word = if matches!(returns, Type::TextIO | Type::BinaryIO) {
                    self.instruction(format!("and i64 {word}, -8"))
                } else {
                    word
                };
                self.decode_word(word, returns)
            }
            Builtin::BinaryOpen(mode) => Value {
                ty: Type::BinaryIO,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_binary_open(ptr {}, i32 {mode})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::BinaryRead => self.call("imre_binary_read", Type::Bytes, &[&args[0].value]),
            Builtin::BinaryStruct { layout, size, pack } => {
                let description = self.byte_array(layout.clone());
                let (function, input) = if *pack {
                    let words = self.entry_alloca(format!("[{} x i64]", args.len().max(1)));
                    for (i, arg) in args.iter().enumerate() {
                        let word = self.word(&arg.value);
                        let slot =
                            self.instruction(format!("getelementptr i64, ptr {words}, i64 {i}"));
                        self.line(format!("store i64 {word}, ptr {slot}"));
                    }
                    ("imre_struct_pack", words)
                } else {
                    let record = self.output.record_layout(returns);
                    (
                        "imre_struct_unpack",
                        format!("{}, ptr @{record}", args[0].value.operand),
                    )
                };
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @{function}(ptr @{description}, i64 {}, i64 {size}, ptr {input})",
                        layout.len()
                    )),
                    small_integer: false,
                }
            }
            Builtin::GzipBytes { compress } => Value {
                ty: Type::Bytes,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_gzip_bytes(ptr {}, i32 {})",
                    args[0].value.operand,
                    u8::from(*compress)
                )),
                small_integer: false,
            },
            Builtin::GzipOpen => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_gzip_open(ptr {}, i32 {})",
                    args[0].value.operand,
                    u32::from(returns == Type::BinaryIO)
                )),
                small_integer: false,
            },
            Builtin::BinaryReadOnce => self.call(
                "imre_binary_read_once",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::BinaryReadSize | Builtin::TextReadSize => self.call(
                if returns == Type::Bytes {
                    "imre_binary_read_size"
                } else {
                    "imre_text_read_size"
                },
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::BinaryReaderName => {
                let layout = self.callable_layout("binary_reader");
                Value {
                    ty: Type::Str,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_binary_reader_name(ptr {}, ptr @{layout})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::FileReadline => {
                let function = if returns == Type::Bytes {
                    "imre_binary_readline"
                } else {
                    "imre_text_readline"
                };
                self.call(function, returns, &[&args[0].value])
            }
            Builtin::FileWriteMismatch => {
                self.call("imre_file_write_mismatch", Type::Int, &[&args[0].value, &args[1].value])
            }
            Builtin::BinaryWrite => self.call(
                "imre_binary_write",
                Type::Int,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::DecodeAscii => {
                self.call("imre_bytes_decode_ascii", Type::Str, &[&args[0].value])
            }
            Builtin::DecodeLatin1 => {
                self.call("imre_bytes_decode_latin1", Type::Str, &[&args[0].value])
            }
            Builtin::Base64Translate => self.call(
                "imre_base64_translate",
                Type::Bytes,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::Base32Encode => self.call(
                "imre_base32_encode",
                Type::Bytes,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::Base32Decode => {
                let function = if args[0].value.ty == Type::Bytes {
                    "imre_base32_decode"
                } else {
                    "imre_base32_decode_text"
                };
                self.call(
                    function,
                    Type::Bytes,
                    &[&args[0].value, &args[1].value, &args[2].value],
                )
            }
            Builtin::Base85Encode { alphabet, foldnuls } => {
                let alphabet = self.byte_array(alphabet.to_vec());
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_base85_encode(ptr {}, ptr @{alphabet}, i1 {}, i1 {foldnuls}, i1 {})",
                        args[0].value.operand, args[1].value.operand, args[2].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::BinasciiUnhexlify => {
                self.call("imre_binascii_unhexlify", Type::Bytes, &[&args[0].value])
            }
            Builtin::BinasciiAsciiInput => {
                self.call("imre_binascii_ascii_input", Type::Bytes, &[&args[0].value])
            }
            Builtin::Adler32 => self.call(
                "imre_zlib_adler32",
                Type::Int,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::BinasciiEncode | Builtin::BinasciiDecode => {
                let function = if matches!(builtin, Builtin::BinasciiEncode) {
                    "imre_binascii_encode"
                } else {
                    "imre_binascii_decode"
                };
                self.call(function, Type::Bytes, &[&args[0].value, &args[1].value])
            }
            Builtin::UrlsafeB64encode => {
                self.call("imre_urlsafe_b64encode", Type::Bytes, &[&args[0].value])
            }
            Builtin::Numeric(op) => {
                use ir::NumericOp;
                let mut operands: Vec<_> = args.iter().map(|arg| &arg.value).collect();
                let no_shape = Value {
                    ty: Type::ListInt,
                    operand: "null".into(),
                    small_integer: false,
                };
                let symbol = match op {
                    NumericOp::Array => "imre_float_array_new",
                    NumericOp::View => "imre_memoryview_new",
                    NumericOp::Cast => {
                        if operands.len() == 2 {
                            operands.push(&no_shape);
                        }
                        "imre_memoryview_cast"
                    }
                    NumericOp::Len => "imre_numeric_len",
                    NumericOp::Get => "imre_float_array_get",
                    NumericOp::ToBytes => "imre_numeric_tobytes",
                };
                self.call(symbol, returns, &operands)
            }
            Builtin::ByteArrayNew => match args.first() {
                None => self.call("imre_bytearray_new", Type::ByteArray, &[]),
                Some(source) => self.call("imre_bytearray_copy", Type::ByteArray, &[&source.value]),
            },
            Builtin::ByteArrayReverse => {
                self.line(format!(
                    "call void @imre_bytearray_reverse(ptr {})",
                    args[0].value.operand
                ));
                none()
            }
            Builtin::ByteArrayAppend | Builtin::ByteArrayExtend { .. } => {
                let (symbol, item_type) = if matches!(builtin, Builtin::ByteArrayAppend) {
                    ("imre_bytearray_append", "i64")
                } else if args[1].value.ty == Type::Bytes {
                    ("imre_bytearray_extend_bytes", "ptr")
                } else if matches!(builtin, Builtin::ByteArrayExtend { augmented: true }) {
                    ("imre_bytearray_iadd", "ptr")
                } else {
                    ("imre_bytearray_extend", "ptr")
                };
                self.checked_status(format!(
                    "call i32 @{symbol}(ptr {}, {item_type} {})",
                    args[0].value.operand, args[1].value.operand
                ));
                none()
            }
            Builtin::Bytes => match args[0].value.ty {
                Type::ByteArray => {
                    self.call("imre_bytearray_snapshot", Type::Bytes, &[&args[0].value])
                }
                Type::Bytes => return self.own_operand(args.into_iter().next().unwrap()),
                Type::Int => self.call("imre_bytes_count", Type::Bytes, &[&args[0].value]),
                Type::ListInt => self.call("imre_bytes_list", Type::Bytes, &[&args[0].value]),
                Type::ByteOutput => {
                    if let Some(window) = self.byte_output_window(&expressions[0]) {
                        let operand = self.checked_instruction(format!(
                            "call ptr @imre_byte_output_finish_window(ptr {}, ptr %byte_window{window})",
                            args[0].value.operand
                        ));
                        self.owned(Value {
                            ty: Type::Bytes,
                            operand,
                            small_integer: false,
                        })
                    } else {
                        self.call("imre_byte_output_finish", Type::Bytes, &[&args[0].value])
                    }
                }
                _ => unreachable!("bytes conversion was checked"),
            },
            Builtin::Encode => self.call("imre_str_encode", Type::Bytes, &[&args[0].value]),
            Builtin::FloatDivmod => {
                let [left, right] = [0, 1].map(|i| self.promote_int_to_float(&args[i].value));
                let fields = self.entry_alloca("[2 x double]");
                let status = self.instruction(format!(
                    "call i32 @imre_float_divmod(double {}, double {}, ptr {fields})",
                    left.operand, right.operand
                ));
                let failed = self.instruction(format!("icmp eq i32 {status}, 0"));
                self.check_failed(&failed);
                let pair = self.record(returns);
                let values = self.instruction(format!("load [2 x double], ptr {fields}"));
                self.line(format!("store [2 x double] {values}, ptr {}", pair.operand));
                pair
            }
            Builtin::BytesInterpolate => self.call(
                "imre_bytes_interpolate",
                Type::Bytes,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::BytesAffix { suffix } => Value {
                ty: Type::Bool,
                operand: self.instruction(format!(
                    "call i1 @imre_bytes_affix(ptr {}, ptr {}, i1 {suffix})",
                    args[0].value.operand, args[1].value.operand
                )),
                small_integer: false,
            },
            Builtin::JoinDecimalBytes => self.call(
                if args[1].value.ty == Type::ByteArray {
                    "imre_join_decimal_bytearray_slice"
                } else {
                    "imre_join_decimal_bytes_slice"
                },
                Type::Str,
                &[
                    &args[0].value,
                    &args[1].value,
                    &args[2].value,
                    &args[3].value,
                ],
            ),
            Builtin::JoinFixedRow(sites) => self.join_fixed_row(&args, sites),
            Builtin::JoinInts(sites) | Builtin::JoinIntRange(sites) => self.join_ints(&args, sites),
            Builtin::BytesSplit => {
                let separator = self.optional_object_pointer(&args[1].value);
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_bytes_split(ptr {}, ptr {separator}, i64 {})",
                        args[0].value.operand, args[2].value.operand,
                    )),
                    small_integer: false,
                }
            }
            Builtin::BytesStrip(mode) => {
                let chars = self.optional_object_pointer(&args[1].value);
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_bytes_strip(ptr {}, ptr {chars}, i32 {mode})",
                        args[0].value.operand,
                    )),
                    small_integer: false,
                }
            }
            Builtin::BytesHex => self.call("imre_bytes_hex", Type::Str, &[&args[0].value]),
            Builtin::Decode => self.call("imre_bytes_decode", Type::Str, &[&args[0].value]),
            Builtin::CsvWriter { delimiter, quote } => Value {
                ty: returns,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_csv_writer(ptr {}, i32 {}, i32 {}, ptr {})",
                    args[0].value.operand,
                    u32::from(*delimiter),
                    u32::from(*quote),
                    args[1].value.operand,
                )),
                small_integer: false,
            },
            Builtin::CsvWriteRow => self.call(
                "imre_csv_write_row",
                Type::Int,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::CsvWriteRows => {
                self.checked_instruction(format!(
                    "call i32 @imre_csv_write_rows(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                none()
            }
            Builtin::CsvReader {
                delimiter,
                quote,
                escape,
                flags,
            } => {
                let source = &args[0].value;
                let source_kind = match source.ty {
                    Type::TextIO | Type::TextWrapper | Type::StringIO => 1,
                    Type::Str => 2,
                    _ => 0,
                };
                let (function, terminator) = match args.as_slice() {
                    [_, text, bad_type] => {
                        let text = if matches!(text.value.ty, Type::Optional(_)) {
                            self.instruction(format!("inttoptr i64 {} to ptr", text.value.operand))
                        } else {
                            text.value.operand.clone()
                        };
                        (
                            "imre_csv_reader_terminator",
                            format!(", ptr {text}, ptr {}", bad_type.value.operand),
                        )
                    }
                    [_] => ("imre_csv_reader", String::new()),
                    _ => unreachable!("checked CSV arguments"),
                };
                let operand = self.checked_instruction(format!(
                    "call ptr @{function}(ptr {}, i32 {source_kind}, i32 {}, i32 {}, i32 {}, i32 {flags}{terminator})",
                    source.operand, u32::from(*delimiter), quote.map_or(u32::MAX, u32::from), escape.map_or(u32::MAX, u32::from),
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::CsvNext { required } => {
                let pointer = self.checked_instruction(format!(
                    "call ptr @imre_csv_next(ptr {}, i32 {})",
                    args[0].value.operand,
                    u32::from(*required)
                ));
                let operand = if *required {
                    pointer
                } else {
                    self.instruction(format!("ptrtoint ptr {pointer} to i64"))
                };
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::CsvField { required } => {
                let index = &args[1].value;
                let key = if index.ty == Type::None {
                    "null"
                } else {
                    &index.operand
                };
                let word = self.checked_instruction(format!(
                    "call i64 @imre_csv_field(ptr {}, ptr {key}, i32 {})",
                    args[0].value.operand,
                    u32::from(*required),
                ));
                self.decode_word(word, returns)
            }
            Builtin::CsvLineNumber => {
                self.call("imre_csv_line_number", Type::Int, &[&args[0].value])
            }
            Builtin::CodecLookup => {
                self.call("imre_codec_lookup", Type::CodecInfo, &[&args[0].value])
            }
            Builtin::CodecName => self.call("imre_codec_name", Type::Str, &[&args[0].value]),
            Builtin::CodecWriter(op) => {
                use crate::ir::WriterOperation::*;
                let values = args.iter().map(|arg| &arg.value).collect::<Vec<_>>();
                match op {
                    Flush | Close | Reset => {
                        let mode = match op {
                            Flush => 0,
                            Close => 1,
                            _ => 2,
                        };
                        self.checked_line(format!(
                            "call void @imre_codec_writer_control(ptr {}, i32 {mode})",
                            args[0].value.operand
                        ));
                        none()
                    }
                    _ => {
                        let name = match op {
                            Class => "imre_codec_writer_class",
                            New => "imre_codec_writer_new",
                            Write => "imre_codec_writer_write",
                            Encoding => "imre_codec_writer_encoding",
                            SetEncoding => "imre_codec_writer_set_encoding",
                            Stream => "imre_codec_writer_stream",
                            Errors => "imre_codec_writer_errors",
                            SetErrors => "imre_codec_writer_set_errors",
                            Flush | Close | Reset => unreachable!(),
                        };
                        if returns == Type::None {
                            self.void_call(name, &values);
                            none()
                        } else {
                            self.call(name, returns, &values)
                        }
                    }
                }
            }
            Builtin::StrEncodeOptions => self.call(
                "imre_str_encode_options",
                Type::Bytes,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::CodecEncode | Builtin::CodecDecode => self.call(
                if matches!(builtin, Builtin::CodecEncode) {
                    "imre_codec_encode"
                } else {
                    "imre_codec_decode"
                },
                returns,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::SqliteConnect => self.call("imre_sqlite_connect", returns, &[&args[0].value]),
            Builtin::SqliteExecute(mode) => {
                let params = args.get(2).map_or("null", |p| p.value.operand.as_str());
                let result = self.checked_instruction(format!(
                    "call i64 @imre_sqlite_execute(ptr {}, ptr {}, ptr {params}, i32 {})",
                    args[0].value.operand, args[1].value.operand, *mode as u32
                ));
                self.decode_word(result, returns)
            }
            Builtin::SqliteControl(op) => {
                self.checked_line(format!(
                    "call void @imre_sqlite_control(ptr {}, i32 {})",
                    args[0].value.operand, *op as u32
                ));
                none()
            }
            Builtin::Socket(op) => self.socket_operation(*op, &args, returns),
            Builtin::HmacCompareDigest { text } => self.call(
                if *text {
                    "imre_hmac_compare_digest_str"
                } else {
                    "imre_hmac_compare_digest_bytes"
                },
                Type::Bool,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::Sha1Hex => self.call("imre_sha1_hex", Type::Str, &[&args[0].value]),
            Builtin::Sha256Hex => self.call("imre_sha256_hex", Type::Str, &[&args[0].value]),
            Builtin::HashNew => self.call(
                "imre_hash_new",
                Type::Hash,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::Placeholder(kind) => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_functools_placeholder(i32 {})",
                    *kind as u32
                )),
                small_integer: false,
            },
            Builtin::StrDescriptor(method) => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_inspect_str_descriptor(i32 {})",
                    *method as u32
                )),
                small_integer: false,
            },
            Builtin::Typing(operation) => {
                use crate::ir::TypingOperation::*;
                let values: Vec<_> = args.iter().map(|arg| &arg.value).collect();
                match operation {
                    Register | RegisterBuiltin => {
                        let symbol = if *operation == Register {
                            "imre_typing_overload"
                        } else {
                            "imre_typing_overload_builtin"
                        };
                        self.void_call(symbol, &values);
                        self.call("imre_typing_overload_dummy", returns, &[])
                    }
                    Get => self.call("imre_typing_get_overloads", returns, &values),
                    GetBuiltin => self.call("imre_typing_get_builtin_overloads", returns, &values),
                    Clear => {
                        self.void_call("imre_typing_clear_overloads", &[]);
                        none()
                    }
                    CallStub => self.call("imre_typing_call_stub", returns, &[]),
                    Doc => self.call("imre_typing_function_doc", returns, &values),
                    GetList => self.call("imre_typing_list_get", returns, &values),
                    SetList => {
                        // The arguments have strong roots. No attribute table
                        // is borrowed until the following runtime call.
                        self.line("call void @imre_record_collect_cycles(i1 false)");
                        self.call("imre_typing_list_set", returns, &values)
                    }
                    HasList => self.call("imre_typing_list_has", returns, &values),
                    DeleteList => self.call("imre_typing_list_delete", returns, &values),
                    Attr(index) => Value {
                        ty: returns,
                        small_integer: false,
                        operand: self.checked_instruction(format!(
                            "call ptr @imre_typing_function_attr(ptr {}, i32 {index})",
                            values[0].operand
                        )),
                    },
                    SetAttr(index) => Value {
                        ty: returns,
                        small_integer: false,
                        operand: self.checked_instruction(format!(
                            "call i8 @imre_typing_set_function_attr(ptr {}, ptr {}, i32 {index})",
                            values[0].operand, values[1].operand
                        )),
                    },
                    RegistryLen => self.call("imre_typing_registry_len", returns, &[]),
                    Dummy => self.call("imre_typing_overload_dummy", returns, &[]),
                }
            }
            Builtin::NewPlainObject => self.call("imre_plain_object_new", returns, &[]),
            Builtin::Linecache(op, entry, env) => {
                use crate::ir::LinecacheOperation as Op;
                let pointer = |i: usize| {
                    if args[i].value.ty == Type::None {
                        "null"
                    } else {
                        args[i].value.operand.as_str()
                    }
                };
                match op {
                    Op::Cache => self.call("imre_linecache_cache", returns, &[]),
                    Op::Clear => self.call("imre_linecache_clear", returns, &[]),
                    Op::Check => {
                        self.line(format!(
                            "call void @imre_linecache_check(ptr {})",
                            pointer(0)
                        ));
                        Value {
                            ty: Type::None,
                            operand: "0".into(),
                            small_integer: false,
                        }
                    }
                    Op::Lazy => Value {
                        ty: Type::Bool,
                        operand: "false".into(),
                        small_integer: false,
                    },
                    Op::Getline | Op::Getlines | Op::Update => {
                        let globals = if *op == Op::Getline { 2 } else { 1 };
                        let root = globals + 1;
                        let layout = self.output.record_layout(*entry);
                        let list = self.checked_instruction(format!(
                            "call ptr @imre_linecache_lines(ptr {}, ptr {}, ptr {}, ptr {}, i32 {}, i32 {}, ptr @{layout})",
                            pointer(0), pointer(globals), pointer(root), pointer(root+1), u32::from(*env), u32::from(*op == Op::Update)
                        ));
                        let operand = if *op == Op::Getline {
                            let index = &args[1].value;
                            let ty = index.ty.llvm();
                            let fname = if index.ty == Type::Float {
                                "imre_linecache_line_float"
                            } else {
                                "imre_linecache_line_int"
                            };
                            let item = self.instruction(format!(
                                "call ptr @{fname}(ptr {list}, {ty} {}, ptr {})",
                                index.operand,
                                pointer(root + 2)
                            ));
                            self.line(format!("call void @imre_object_release(ptr {list})"));
                            self.check_error();
                            item
                        } else {
                            list
                        };
                        Value {
                            ty: returns,
                            operand,
                            small_integer: false,
                        }
                    }
                }
            }
            Builtin::InspectSentinel => self.call("imre_inspect_sentinel", returns, &[]),
            Builtin::IsFactorySlot(slot) => {
                let name=self.output.global_ref(format!("module_value_{slot}"));
                let ptr=self.instruction(format!("load ptr, ptr @{name}"));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp eq ptr {}, {ptr}",args[0].value.operand)),
                    small_integer:false,
                }
            }
            Builtin::IsCoroutineFunction => {
                self.callable_uses.inspected = true;
                let table = self.output.global_ref("coroutine_targets".to_owned());
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!(
                        "call zeroext i1 @imre_inspect_coroutine_fn(ptr {}, ptr @{table})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::FunctionWrappedSet { assigned, updated } => {
                if (*assigned || *updated) && self.module.types.copies_wrapper_metadata(returns) {
                    self.line(format!(
                        "call void @imre_function_copy_metadata(ptr {}, ptr {}, i1 {}, i1 {})",
                        args[0].value.operand, args[1].value.operand, assigned, updated
                    ));
                    self.check_error();
                }
                self.line(format!(
                    "call void @imre_function_set_wrapped(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                self.release_operand(&args[1]);
                return self.own_operand(args.into_iter().next().unwrap());
            }
            Builtin::FunctionWrappedGet(origin) => self.call_at(
                "imre_function_get_wrapped",
                returns,
                &[&args[0].value],
                Some(origin),
            ),
            Builtin::WrapperAttributes(fields) => {
                let names = fields
                    .names()
                    .iter()
                    .map(|name| Expr {
                        ty: Type::Str,
                        kind: ExprKind::Str((*name).to_owned()),
                    })
                    .collect::<Vec<_>>();
                self.tuple(returns, &names, Some(fields.root()))
            }
            Builtin::HashAlgorithms { guaranteed } => self.call(
                if *guaranteed {
                    "imre_hash_algorithms_guaranteed"
                } else {
                    "imre_hash_algorithms_available"
                },
                returns,
                &[],
            ),
            Builtin::Tensor(op) => {
                use ir::TensorOp as T;
                let operands: Vec<&Value> = args.iter().map(|arg| &arg.value).collect();
                let (symbol, ty) = match op {
                    T::Zeros => ("imre_tensor_zeros", Type::Tensor),
                    T::FromBytes => ("imre_tensor_from_bytes", Type::Tensor),
                    T::Get => ("imre_tensor_get", Type::Float),
                    T::Set => ("imre_tensor_set", Type::None),
                    T::Rows => ("imre_tensor_rows", Type::Int),
                    T::Cols => ("imre_tensor_cols", Type::Int),
                    T::Matmul => ("imre_tensor_matmul", Type::Tensor),
                    T::Add => ("imre_tensor_add", Type::Tensor),
                    T::Relu => ("imre_tensor_relu", Type::Tensor),
                    T::ArgmaxRow => ("imre_tensor_argmax_row", Type::Int),
                    T::FromU8 => ("imre_tensor_from_u8", Type::Tensor),
                    T::Reshape => ("imre_tensor_reshape", Type::Tensor),
                    T::DivScalar => ("imre_tensor_div_scalar", Type::Tensor),
                    T::Linear => ("imre_tensor_linear", Type::Tensor),
                    T::SoftmaxRows => ("imre_tensor_softmax_rows", Type::Tensor),
                    T::ArgmaxRows => ("imre_tensor_argmax_rows", Type::Tensor),
                    T::MaxRows => ("imre_tensor_max_rows", Type::Tensor),
                    T::Eq => ("imre_tensor_eq", Type::Tensor),
                    T::Sum => ("imre_tensor_sum", Type::Float),
                    T::SliceCols => ("imre_tensor_slice_cols", Type::Tensor),
                };
                if ty == Type::None {
                    self.void_call(symbol, &operands);
                    none()
                } else {
                    self.call(symbol, ty, &operands)
                }
            }
            Builtin::Sha1New => self.call("imre_sha1_new", Type::Hash, &[&args[0].value]),
            Builtin::Sha256New => self.call("imre_sha256_new", Type::Hash, &[&args[0].value]),
            Builtin::HashName => self.call("imre_hash_name", Type::Str, &[&args[0].value]),
            Builtin::ObjectClass => {
                self.prepare_enum_classes();
                let value = &args[0].value.operand;
                Value {
                    ty: Type::BuiltinClass,
                    operand: self
                        .checked_pointer(format!("call ptr @imre_object_class(ptr {value})")),
                    small_integer: false,
                }
            }
            Builtin::HashType => self.call("imre_hash_type", Type::BuiltinClass, &[&args[0].value]),
            Builtin::PointerIdentity => {
                let address = self.identity_operand(&args[0].value);
                self.call("imre_pointer_identity", Type::Int, &[&address])
            }
            Builtin::HashBlockSize => {
                self.call("imre_hash_block_size", Type::Int, &[&args[0].value])
            }
            Builtin::HashDigestSize => {
                self.call("imre_hash_digest_size", Type::Int, &[&args[0].value])
            }
            Builtin::HashUpdateFile => {
                self.void_call(
                    "imre_hash_update_file",
                    &[&args[0].value, &args[1].value, &args[2].value],
                );
                none()
            }
            Builtin::HashUpdate => {
                self.void_call("imre_hash_update", &[&args[0].value, &args[1].value]);
                none()
            }
            Builtin::HashDigest { hex } => {
                if let [hash, length] = args.as_slice() {
                    let symbol = if *hex {
                        "imre_hash_xof_hexdigest"
                    } else {
                        "imre_hash_xof_digest"
                    };
                    self.call(symbol, returns, &[&hash.value, &length.value])
                } else {
                    let symbol = if *hex {
                        "imre_hash_hexdigest"
                    } else {
                        "imre_hash_digest"
                    };
                    self.call(symbol, returns, &[&args[0].value])
                }
            }
            Builtin::HashCopy => self.call("imre_hash_copy", Type::Hash, &[&args[0].value]),
            Builtin::SlotHash => self.call("imre_slot_hash", returns, &[&args[0].value]),
            Builtin::WeakProbeNew => self.call("imre_weak_probe", returns, &[&args[0].value, &args[1].value]),
            Builtin::WeakProbeMatch => self.call("imre_weak_probe_match", returns, &[&args[0].value, &args[1].value]),
            Builtin::WeakProbeNext => self.call("imre_weak_probe_next", returns, &[&args[0].value]),
            Builtin::WeakProbeGet => self.call("imre_weak_probe_get", returns, &[&args[0].value]),
            Builtin::WeakProbeSet => {
                let word = self.word(&args[0].value);
                let kind = args[0].value.ty.word_kind() as u32;
                self.line(format!("call void @imre_weak_probe_set(ptr {}, ptr {}, i64 {word}, i32 {kind})",
                    args[1].value.operand, args[2].value.operand));
                none()
            }
            Builtin::WeakDictNew => self.call("imre_weak_dict_new", returns, &[]),
            Builtin::WeakDictLen => self.call("imre_weak_dict_len", returns, &[&args[0].value]),
            Builtin::WeakDictContains => self.call("imre_weak_dict_contains", returns, &[&args[0].value, &args[1].value]),
            Builtin::WeakDictGet => self.call("imre_weak_dict_get", returns, &[&args[0].value, &args[1].value]),
            Builtin::WeakDictSet => {
                let word = self.word(&args[0].value);
                let kind = args[0].value.ty.word_kind() as u32;
                let set = if self.module.types.is_stream_handle(args[2].value.ty) {
                    "imre_weak_dict_set_file"
                } else {
                    "imre_weak_dict_set"
                };
                self.line(format!("call void @{set}(ptr {}, ptr {}, i64 {word}, i32 {kind})",
                    args[1].value.operand, args[2].value.operand));
                none()
            }
            Builtin::WeakProxyNew => self.call(
                "imre_weak_proxy_new",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::WeakProxyCallable => {
                self.call("imre_weak_proxy_callable", returns, &[&args[0].value])
            }
            Builtin::WeakProxyTarget => self.runtime_call(&WEAK_PROXY_TARGET, [&args[0].value]),
            Builtin::ContextVar(operation) => self.context_operation(*operation, &args, returns),
            Builtin::StringIo(operation) => {
                use crate::ir::StringIoOperation as Op;
                let call = |this: &mut Self, symbol| {
                    this.call(
                        symbol,
                        returns,
                        &args.iter().map(|a| &a.value).collect::<Vec<_>>(),
                    )
                };
                match operation {
                    Op::Newlines => {
                        let mut layout = |n| {
                            self.output
                                .record_layout(self.module.types.tuple(vec![Type::Str; n]))
                        };
                        let pair = layout(2);
                        let triple = layout(3);
                        let file = &args[0].value.operand;
                        let operand = self.checked_instruction(format!(
                            "call i64 @imre_string_io_newlines(ptr {file}, ptr @{pair}, ptr @{triple})"
                        ));
                        Value {
                            ty: returns,
                            operand,
                            small_integer: false,
                        }
                    }
                    Op::Capability => call(self, "imre_string_io_capable"),
                    Op::New => call(self, "imre_string_io"),
                    Op::Value => call(self, "imre_string_io_value"),
                    Op::Read => call(self, "imre_string_io_read"),
                    Op::Seek => call(self, "imre_string_io_seek"),
                    Op::Position => call(self, "imre_string_io_position"),
                }
            }
            Builtin::BytesIo => self.call("imre_bytes_io", returns, &[&args[0].value]),
            Builtin::BytesIoValue => {
                self.call("imre_bytes_io_value", Type::Bytes, &[&args[0].value])
            }
            Builtin::BinarySeek => self.call(
                "imre_binary_seek",
                returns,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::BinaryTell => self.call("imre_binary_tell", returns, &[&args[0].value]),
            Builtin::ZipOpenFile => self.call("imre_zip_open_file", returns, &[&args[0].value]),
            Builtin::ZipGetInfo => self.call(
                "imre_zip_getinfo",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::ZipInfoList => self.call("imre_zip_infolist", returns, &[&args[0].value]),
            Builtin::ZipMember | Builtin::ZipRead => {
                let name = if matches!(builtin, Builtin::ZipMember) {
                    "imre_zip_member"
                } else {
                    "imre_zip_read"
                };
                let is_info = u8::from(args[1].value.ty == Type::ZipInfo);
                let operand = self.checked_instruction(format!(
                    "call ptr @{name}(ptr {}, ptr {}, i32 {is_info})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::ZipTest | Builtin::ZipFilename => {
                let name = if matches!(builtin, Builtin::ZipTest) {
                    "imre_zip_test"
                } else {
                    "imre_zip_filename"
                };
                // A null pointer represents a successful None; inspect the pending error separately.
                let raw = self.checked_instruction(format!(
                    "call ptr @{name}(ptr {})",
                    args[0].value.operand
                ));
                Value {
                    ty: returns,
                    operand: self.instruction(format!("ptrtoint ptr {raw} to i64")),
                    small_integer: false,
                }
            }
            Builtin::ZipMinReadSize => {
                self.void_call("imre_zip_min_read_size", &[&args[1].value, &args[0].value]);
                none()
            }
            Builtin::ZipField(field) => {
                use crate::ir::ZipField::*;
                let name = match field {
                    Name => "imre_zip_info_name",
                    Size => "imre_zip_info_size",
                    CompressedSize => "imre_zip_info_compress_size",
                    Crc => "imre_zip_info_crc",
                    Method => "imre_zip_info_method",
                    ExternalAttr => "imre_zip_info_external_attr",
                    IsDir => "imre_zip_info_is_dir",
                };
                if matches!(field, IsDir) {
                    let word = self
                        .instruction(format!("call i32 @{name}(ptr {})", args[0].value.operand));
                    Value {
                        ty: returns,
                        operand: self.instruction(format!("icmp ne i32 {word}, 0")),
                        small_integer: false,
                    }
                } else {
                    self.call(name, returns, &[&args[0].value])
                }
            }
            Builtin::ZipOpen => self.call("imre_zip_open", returns, &[&args[0].value]),
            Builtin::ZipImportIndex => {
                self.call("imre_zip_import_index", returns, &[&args[0].value])
            }
            Builtin::ZipNamelist => self.call("imre_zip_namelist", returns, &[&args[0].value]),
            Builtin::ZipClose => {
                self.void_call("imre_zip_close", &[&args[0].value]);
                none()
            }
            Builtin::IntFromBytes { little } => Value {
                ty: Type::Int,
                operand: self.instruction(format!(
                    "call i64 @imre_int_from_bytes_order(ptr {}, i32 {})",
                    args[0].value.operand,
                    u32::from(*little)
                )),
                small_integer: false,
            },
            Builtin::IntToBytes => self.call(
                "imre_int_to_bytes",
                Type::Bytes,
                &[
                    &args[0].value,
                    &args[1].value,
                    &args[2].value,
                    &args[3].value,
                ],
            ),
            Builtin::BytesValidateUtf8 => {
                self.call("imre_bytes_validate_utf8", Type::Bytes, &[&args[0].value])
            }
            Builtin::TextRead => self.call("imre_text_read", Type::Str, &[&args[0].value]),
            Builtin::TextReadlines => self.call(
                "imre_text_readlines",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::TextWrite => self.call(
                "imre_text_write",
                Type::Int,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::TextEnter | Builtin::FileIterCheck | Builtin::TextFlush | Builtin::TextClose => {
                let name = match builtin {
                    Builtin::TextEnter => "imre_text_enter",
                    Builtin::FileIterCheck => "imre_file_iter_check",
                    Builtin::TextFlush => "imre_text_flush",
                    Builtin::TextClose => "imre_text_close",
                    _ => unreachable!(),
                };
                // A with region saves the original manager across target
                // rebinding. Only borrow its underlying handle for enter/exit.
                let file = &args[0].value;
                let ptr = if self.module.types.is_io_union(file.ty) {
                    let address = self.instruction(format!("and i64 {}, -8", file.operand));
                    self.instruction(format!("inttoptr i64 {address} to ptr"))
                } else {
                    file.operand.clone()
                };
                self.checked_instruction(format!("call i32 @{name}(ptr {ptr})"));
                none()
            }
            Builtin::FileFileno => {
                let word = self.checked_instruction(format!(
                    "call i64 @imre_file_fileno(ptr {})",
                    args[0].value.operand
                ));
                self.unpack_word(word, returns)
            }
            Builtin::TextClosed => {
                let byte = self.instruction(format!(
                    "call i32 @imre_text_closed(ptr {})",
                    args[0].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {byte}, 0")),
                    small_integer: false,
                }
            }
            Builtin::ImportErrorNew { kind, fields } => {
                let desc = if *kind >= 256 {
                    format!(
                        "@{}",
                        self.output.global_ref(format!("exception_type_{kind}"))
                    )
                } else {
                    "null".into()
                };
                let fields = fields
                    .map(|idx| {
                        idx.map_or_else(
                            || "i32 0, i64 0".into(),
                            |idx| {
                                let arg = &args[idx].value;
                                let kind = representation_kind(arg.ty, &self.module.types);
                                let word = self.word(arg);
                                format!("i32 {kind}, i64 {word}")
                            },
                        )
                    })
                    .join(", ");
                Value {
                    ty: returns,
                    operand: self.instruction(format!(
                        "call ptr @imre_import_error_new(i32 {kind}, ptr {desc}, ptr {}, {fields})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::ImportErrorReset => {
                self.void_call("imre_import_error_reset", &[&args[0].value, &args[1].value]);
                none()
            }
            Builtin::ImportErrorRejectReset => {
                self.void_call(
                    "imre_import_error_reject_reset",
                    &[&args[0].value, &args[1].value, &args.last().unwrap().value],
                );
                none()
            }
            Builtin::ImportErrorField(field) => Value {
                ty: returns,
                operand: self.instruction(format!(
                    "call ptr @imre_import_error_field(ptr {}, i32 {field})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::IsExactTuple => {
                let value = &args[0].value;
                let function = if matches!(value.ty, Type::VarTuple(_) | Type::Tuple(_)) {
                    "imre_record_is_exact_tuple"
                } else {
                    "imre_object_is_exact_tuple"
                };
                self.call(function, returns, &[value])
            }
            Builtin::ObjectProviderProject => {
                self.call("imre_object_provider",returns,&[&args[0].value])
            }
            Builtin::ObjectEnumName => {
                self.call("imre_object_enum_name", returns, &[&args[0].value])
            }
            Builtin::ObjectTextProject => {
                self.call("imre_object_exact_text", returns, &[&args[0].value])
            }
            Builtin::ObjectBufferProject => self.object_buffer(&args[0].value, returns),
            Builtin::ObjectStreamProject => {
                let result = Value {
                    ty: returns,
                    operand: self.instruction(format!(
                        "call ptr @imre_memory_stream_payload(ptr {}, i1 true, i1 {})",
                        args[0].value.operand,
                        returns == Type::StringIO
                    )),
                    small_integer: false,
                };
                self.retain(&result);
                result
            }
            Builtin::ObjectRecordProject(class) => {
                let operand = self.boxed_record(&args[0].value, *class);
                let record = Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                };
                self.retain(&record);
                record
            }
            Builtin::ObjectRecordIdentity { class, reversed } => {
                let i = usize::from(*reversed);
                let record = self.boxed_record(&args[i].value, *class);
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!(
                        "icmp eq ptr {record}, {}",
                        args[1 - i].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::BoxValue => self.boxed_value(&args[0].value),
            Builtin::MappingObjectGet => self.call(
                "imre_mapping_object_get",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::ExceptionArgs => self.call("imre_exception_args", returns, &[&args[0].value]),
            Builtin::ExceptionTupleIdentity => {
                let bit = self.instruction(format!(
                    "call i32 @imre_exception_tuple_identity(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {bit}, 0")),
                    small_integer: false,
                }
            }
            Builtin::SystemExitFromTuple => {
                self.call("imre_system_exit_from_tuple", returns, &[&args[0].value])
            }
            Builtin::RecordFromFields => {
                let record = self.record(returns);
                for (i, value) in args.iter().enumerate() {
                    self.set_field(&record, i, &value.value);
                }
                record
            }
            Builtin::BindSourceKeywords | Builtin::BindConstructorKeywords => {
                self.void_call(
                    if matches!(builtin, Builtin::BindConstructorKeywords) {
                        "imre_bind_constructor_keywords"
                    } else {
                        "imre_bind_source_keywords"
                    },
                    &args.iter().map(|arg| &arg.value).collect::<Vec<_>>(),
                );
                none()
            }
            Builtin::ExceptionKeywordSuggestion => self.call(
                "imre_exception_keyword_message",
                returns,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::ExceptionFormatterResult(repr) => Value {
                ty: returns,
                operand: self.instruction(format!(
                    "call ptr @imre_exception_formatter_result(ptr {}, i32 {})",
                    args[0].value.operand,
                    u32::from(*repr)
                )),
                small_integer: false,
            },
            Builtin::ExceptionFieldRepr => {
                self.call("imre_exception_field_repr", returns, &[&args[0].value])
            }
            Builtin::ExceptionFieldLen => {
                self.call("imre_exception_field_len", returns, &[&args[0].value])
            }
            Builtin::ExceptionUnpackSource(offset) => Value {
                ty: returns,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_exception_unpack_source(ptr {}, i64 {})",
                    args[0].value.operand,
                    offset.unwrap_or(-1),
                )),
                small_integer: false,
            },
            Builtin::ExceptionFieldIndex => self.call(
                "imre_exception_field_index",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::ExceptionPositional(kind) => {
                let desc = self.output.global_ref(format!("exception_type_{kind}"));
                let tuple = &args[0].value.operand;
                Value {
                    ty: Type::Exception,
                    operand: self.instruction(format!(
                        "call ptr @imre_named_exception_positional(ptr @{desc}, ptr {tuple})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::ExceptionArgument(kind) => {
                let arg = &args[0].value;
                let word = self.word(arg);
                let rep = representation_kind(arg.ty, &self.module.types);
                let desc = if *kind >= 256 {
                    format!(
                        "@{}",
                        self.output.global_ref(format!("exception_type_{kind}"))
                    )
                } else {
                    "null".into()
                };
                Value{ty:Type::Exception,operand:self.instruction(format!("call ptr @imre_exception_argument(i32 {kind}, ptr {desc}, i64 {word}, i32 {rep})")),small_integer:false}
            }
            Builtin::NamedException {
                kind,
                message_field,
                tuple_args,
                text,
                repr,
                dataclass_repr,
            } => {
                let record = &args[0].value;
                let slot = self.field_pointer(record, *message_field);
                let Type::Class(class) = record.ty else { unreachable!() };
                let ty = self.module.class_fields[class][*message_field];
                let message = self.field_value(&slot, ty);
                // The runtime takes a borrowed object view and acquires the
                // underlying tuple. A specialized field only needs the view
                // here. Constant-index reads access the record directly.
                let boxed = self.module.types.is_plain_tuple(ty).then(|| self.boxed_value(&message));
                // A single string argument lives in an optional field. Its
                // zero-or-address word must also cross this ABI as a pointer.
                let message = self.optional_object_pointer(boxed.as_ref().unwrap_or(&message));
                let desc = self.output.global_ref(format!("exception_type_{kind}"));
                let text = text.map_or_else(
                    || "null".into(),
                    |f| format!("@{}", self.output.function_ref(self.module, f)),
                );
                let repr = repr.map_or_else(
                    || "null".into(),
                    |f| format!("@{}", self.output.function_ref(self.module, f)),
                );
                let flags = u32::from(*dataclass_repr)
                    | (u32::from(self.resource_types.contains(&record.ty)) << 1)
                    | (u32::from(*tuple_args) << 2);
                let operand = self.instruction(format!(
                    "call ptr @imre_named_exception_record_new(ptr @{desc}, ptr {}, ptr {message}, ptr {text}, ptr {repr}, i32 {flags})",
                    record.operand
                ));
                if let Some(view) = boxed {
                    self.release(&view);
                }
                Value { ty: returns, operand, small_integer: false }
            }
            Builtin::ExceptionRecord => {
                self.call("imre_named_exception_record", returns, &[&args[0].value])
            }
            Builtin::ExceptionRepr => {
                self.call("imre_exception_repr", Type::Str, &[&args[0].value])
            }
            Builtin::ExceptionClassName => {
                self.call("imre_exception_class_name", Type::Str, &[&args[0].value])
            }
            Builtin::ExceptionName => {
                self.call("imre_exception_name", Type::Str, &[&args[0].value])
            }
            Builtin::ExceptionMessage => {
                self.call("imre_exception_message", Type::Str, &[&args[0].value])
            }
            Builtin::DiagnosticField(field) => {
                let word = self.checked_instruction(format!(
                    "call i64 @imre_json_error_field(ptr {}, i32 {field})",
                    args[0].value.operand
                ));
                self.unpack_word(word, returns)
            }
            Builtin::ExceptionOrigin(origin) => {
                let attach = self.exception_frame(&args[0].value.operand, origin);
                Value {
                    ty: Type::Exception,
                    operand: self.instruction(attach),
                    small_integer: false,
                }
            }
            Builtin::ExceptionCause | Builtin::ActiveException => {
                let pointer = if matches!(builtin, Builtin::ActiveException) {
                    self.instruction("call ptr @imre_exception_current()")
                } else {
                    self.instruction(format!(
                        "call ptr @imre_exception_cause(ptr {})",
                        args[0].value.operand
                    ))
                };
                Value {
                    ty: returns,
                    operand: self.instruction(format!("ptrtoint ptr {pointer} to i64")),
                    small_integer: false,
                }
            }
            Builtin::ExceptionSuppressContext => {
                let flag = self.instruction(format!(
                    "call i32 @imre_exception_suppress_context(ptr {})",
                    args[0].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {flag}, 0")),
                    small_integer: false,
                }
            }
            Builtin::BaseObjectRepr => {
                let receiver = &args[0].value;
                let name = receiver
                    .ty
                    .builtin_scalar_name()
                    .expect("checked builtin class");
                let class = self.byte_array(name.as_bytes().to_vec());
                Value {
                    ty: Type::Str,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_object_base_repr(ptr {}, ptr @{class}, i64 {})",
                        receiver.operand,
                        name.len()
                    )),
                    small_integer: false,
                }
            }
            Builtin::DefaultRecordRepr => {
                self.call("imre_record_default_repr", Type::Str, &[&args[0].value])
            }
            Builtin::DecimalIntegerText => {
                self.call("imre_decimal_int_text", Type::Str, &[&args[0].value])
            }
            Builtin::Str(_) => match args[0].value.ty {
                Type::JsonRoot | Type::JsonObject | Type::JsonValue => {
                    self.call("imre_json_text", Type::Str, &[&args[0].value])
                }
                Type::Path | Type::PurePath(_) => {
                    self.call("imre_path_text", Type::Str, &[&args[0].value])
                }
                Type::Str | Type::StrLiteral(_) => {
                    return Value {
                        ty: Type::Str,
                        ..self.own_operand(args.into_iter().next().unwrap())
                    };
                }
                Type::IntEnum(_) | Type::StrEnum(_) => self.enum_text(&args[0].value, false),
                Type::Int => self.call("imre_int_str", Type::Str, &[&args[0].value]),
                Type::Float => self.call("imre_float_str", Type::Str, &[&args[0].value]),
                Type::Bytes => self.call("imre_bytes_str", Type::Str, &[&args[0].value]),
                Type::Bool => {
                    let byte =
                        self.instruction(format!("zext i1 {} to i32", args[0].value.operand));
                    Value {
                        ty: Type::Str,
                        operand: self.instruction(format!("call ptr @imre_bool_str(i32 {byte})")),
                        small_integer: false,
                    }
                }
                Type::None => self.call("imre_none_str", Type::Str, &[]),
                Type::ObjectValue => {
                    self.call("imre_system_exit_code_text", Type::Str, &[&args[0].value])
                }
                Type::Exception
                | Type::ImportException
                | Type::TimeoutExpired
                | Type::NamedException(_) => {
                    self.call("imre_exception_message", Type::Str, &[&args[0].value])
                }
                Type::Class(_) => self.value_text("imre_value_repr", &args[0].value),
                Type::Union(_) | Type::Optional(_) => {
                    self.value_text("imre_scalar_str", &args[0].value)
                }
                _ => unreachable!("scalar string conversion was checked"),
            },
            Builtin::Int(_) => match args[0].value.ty {
                Type::Int => return self.own_operand(args.into_iter().next().unwrap()),
                Type::Bool => {
                    let wide =
                        self.instruction(format!("zext i1 {} to i64", args[0].value.operand));
                    let tagged = self.instruction(format!("shl i64 {wide}, 1"));
                    Value {
                        ty: Type::Int,
                        operand: self.instruction(format!("or i64 {tagged}, 1")),
                        small_integer: true,
                    }
                }
                Type::JsonRoot | Type::JsonValue if args.len() == 2 => {
                    self.call("imre_json_int_parse_hex", Type::Int, &[&args[0].value])
                }
                Type::Str => {
                    let parser = if args.len() == 2 {
                        "imre_int_parse_hex"
                    } else {
                        "imre_int_parse"
                    };
                    self.call(parser, Type::Int, &[&args[0].value])
                }
                Type::Bytes => self.call("imre_int_parse_bytes", Type::Int, &[&args[0].value]),
                Type::Float => self.truncate_float(&args[0].value),
                _ => unreachable!("int conversion was checked"),
            },
            Builtin::IntExtremum { minimum } => self.integer_extremum(*minimum, &args),
            Builtin::FloatExtremum { minimum } => self.float_extremum(*minimum, &args),
            Builtin::IntHash => self.call("imre_int_hash", Type::Int, &[&args[0].value]),
            Builtin::MathFactorial => self.factorial(&expressions[0], &args[0].value),
            Builtin::MathPerm | Builtin::MathComb => self
                .bounded_selection(builtin, expressions, &args)
                .unwrap_or_else(|| {
                    let symbol = if matches!(builtin, Builtin::MathPerm) {
                        "imre_math_perm"
                    } else {
                        "imre_math_comb"
                    };
                    self.call(symbol, Type::Int, &[&args[0].value, &args[1].value])
                }),
            Builtin::IntBitCount | Builtin::IntBitLength => {
                self.integer_bit_query(&args[0].value, matches!(builtin, Builtin::IntBitCount))
            }
            Builtin::Statistic(op) => {
                let data = &args[0].value;
                let item = self.module.types.element(data.ty).unwrap();
                let kind = representation_kind(item, &self.module.types);
                let extra = args
                    .get(1)
                    .map_or_else(|| "0".to_owned(), |v| self.word(&v.value));
                let word = self.checked_instruction(format!(
                    "call i64 @imre_statistic(i32 {}, ptr {}, i32 {kind}, i64 {extra})",
                    *op as u32, data.operand
                ));
                self.decode_word(word, returns)
            }
            Builtin::FsumNew => self.call("imre_fsum_new", returns, &[]),
            Builtin::FsumAdd => {
                self.void_call("imre_fsum_add", &[&args[0].value, &args[1].value]);
                none()
            }
            Builtin::FsumFinish => self.call("imre_fsum_finish", returns, &[&args[0].value]),
            Builtin::Fsum | Builtin::Distance => {
                let point = |arg: &Operand| {
                    format!(
                        "ptr {}, i32 {}",
                        arg.value.operand,
                        arg.value.ty.word_kind() as u32
                    )
                };
                let a = point(&args[0]);
                let call = if matches!(builtin, Builtin::Fsum) {
                    format!("call double @imre_fsum({a})")
                } else {
                    let b = args
                        .get(1)
                        .map_or_else(|| "ptr null, i32 0".to_owned(), point);
                    format!("call double @imre_dist({a}, {b})")
                };
                Value {
                    ty: Type::Float,
                    operand: self.checked_instruction(call),
                    small_integer: false,
                }
            }
            Builtin::Hypot => {
                let n = args.len();
                let coords = self.entry_alloca(format!("[{n} x double]"));
                for (i, arg) in args.iter().enumerate() {
                    let x = self.promote_int_to_float(&arg.value);
                    let ptr = self.instruction(format!(
                        "getelementptr inbounds double, ptr {coords}, i64 {i}"
                    ));
                    self.line(format!("store double {}, ptr {ptr}", x.operand));
                }
                Value {
                    ty: Type::Float,
                    operand: self
                        .instruction(format!("call double @imre_hypot(ptr {coords}, i64 {n})")),
                    small_integer: false,
                }
            }
            Builtin::Sumprod if returns == Type::Int => {
                self.output.local_helper(
                    "imre_tagged_sumprod",
                    include_str!("llvm/tagged_sumprod.ll"),
                );
                self.call_with_effect(
                    "@imre_tagged_sumprod",
                    None,
                    Type::Int,
                    &[&args[0].value, &args[1].value],
                    true,
                    CallSite::default(),
                )
            }
            Builtin::Sumprod => {
                let name = match returns {
                    Type::Float => "imre_sumprod_float_lists",
                    Type::ObjectValue => "imre_sumprod_number_lists",
                    _ => unreachable!("checked sumprod result"),
                };
                self.call(name, returns, &[&args[0].value, &args[1].value])
            }
            Builtin::FloatFmod => {
                // Conversion can raise. Both argument expressions have already run.
                let [left, right] = [0, 1].map(|i| self.promote_int_to_float(&args[i].value));
                self.call("imre_float_fmod", Type::Float, &[&left, &right])
            }
            Builtin::FloatDegrees | Builtin::FloatRadians => {
                // Use the same rounded scale as the Rust runtime, keeping the multiplication
                // visible to LLVM after the argument's Python float conversion.
                let scale = if matches!(builtin, Builtin::FloatDegrees) {
                    1.0_f64.to_degrees()
                } else {
                    1.0_f64.to_radians()
                };
                Value {
                    ty: Type::Float,
                    operand: self.instruction(format!(
                        "fmul double {}, 0x{:016X}",
                        args[0].value.operand,
                        scale.to_bits()
                    )),
                    small_integer: false,
                }
            }
            Builtin::FloatUnary(symbol) => self.float_unary(symbol, &args[0].value),
            Builtin::ScalarMath(op @ (ir::ScalarMath::SquareReal | ir::ScalarMath::SquareImag))
                if !self.plain_native =>
            {
                self.complex_square_part(*op, &args[0].value, &args[1].value)
            }
            Builtin::ScalarMath(op) => {
                let operands: Vec<_> = args.iter().map(|arg| &arg.value).collect();
                self.call(op.signature().0, returns, &operands)
            }
            Builtin::FrexpMantissa | Builtin::FrexpExponent => {
                let x = &args[0].value.operand;
                let pair = self.instruction(format!(
                    "call {{ double, i32 }} @llvm.frexp.f64.i32(double {x})"
                ));
                let index = usize::from(returns == Type::Int);
                let value =
                    self.instruction(format!("extractvalue {{ double, i32 }} {pair}, {index}"));
                if index == 0 {
                    Value {
                        ty: returns,
                        operand: value,
                        small_integer: false,
                    }
                } else {
                    // For NaN and infinity libm can leave the exponent undefined.
                    let magnitude =
                        self.instruction(format!("call double @llvm.fabs.f64(double {x})"));
                    let finite = self
                        .instruction(format!("fcmp olt double {magnitude}, 0x7FF0000000000000"));
                    let exp = self.instruction(format!("select i1 {finite}, i32 {value}, i32 0"));
                    let wide = self.instruction(format!("sext i32 {exp} to i64"));
                    self.tag_small(&wide)
                }
            }
            Builtin::FloatIsInteger => {
                let value = &args[0].value.operand;
                let truncated =
                    self.instruction(format!("call double @llvm.trunc.f64(double {value})"));
                let whole = self.instruction(format!("fcmp oeq double {value}, {truncated}"));
                // Infinities also compare equal to their truncation.
                let magnitude =
                    self.instruction(format!("call double @llvm.fabs.f64(double {value})"));
                let finite =
                    self.instruction(format!("fcmp olt double {magnitude}, 0x7FF0000000000000"));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("and i1 {finite}, {whole}")),
                    small_integer: false,
                }
            }
            Builtin::IntSignAsFloat => {
                self.output.local_helper("int_sign", INTEGER_SIGN);
                let word = &args[0].value.operand;
                let order = self.instruction(format!("call i32 @int_sign(i64 {word})"));
                Value {
                    ty: Type::Float,
                    operand: self.instruction(format!("sitofp i32 {order} to double")),
                    small_integer: false,
                }
            }
            Builtin::Float(_) => match args[0].value.ty {
                Type::Float => return self.own_operand(args.into_iter().next().unwrap()),
                Type::Int => self.promote_int_to_float(&args[0].value),
                Type::Str => self.call("imre_float_parse", Type::Float, &[&args[0].value]),
                Type::Bytes => self.call("imre_bytes_float", Type::Float, &[&args[0].value]),
                Type::Bool => Value {
                    ty: Type::Float,
                    operand: self
                        .instruction(format!("uitofp i1 {} to double", args[0].value.operand)),
                    small_integer: false,
                },
                _ => unreachable!("float conversion was checked"),
            },
            Builtin::LengthResult(origin) => {
                let value = self.instruction(format!(
                    "call i64 @imre_length_result(i64 {})",
                    args[0].value.operand
                ));
                self.check_error_at(Some(origin));
                Value {
                    ty: Type::Int,
                    operand: value,
                    small_integer: false,
                }
            }
            Builtin::Len if args[0].value.ty == Type::CodecInfo => small(4),
            Builtin::Len if args[0].value.ty == Type::StringIterable => {
                self.call("imre_string_iterable_len", Type::Int, &[&args[0].value])
            }
            Builtin::Len if matches!(args[0].value.ty, Type::Tuple(_)) => {
                small(self.module.types.fields(args[0].value.ty).unwrap().len() as i64)
            }
            Builtin::Len => {
                if let ExprKind::Local(slot) = expressions[0].kind
                    && self.cached_string_lengths.contains(&slot)
                {
                    self.cached_string_length(slot, &args[0].value)
                } else if let ExprKind::Local(slot) = expressions[0].kind
                    && let Some(length) = self.snapshot_length(slot, &args[0].value)
                {
                    length
                } else {
                    let receiver = &args[0].value;
                    match receiver.ty {
                        Type::Str => self.call("imre_str_len", Type::Int, &[receiver]),
                        Type::Bytes => self.call("imre_bytes_len", Type::Int, &[receiver]),
                        Type::ByteArray => self.call("imre_bytearray_len", Type::Int, &[receiver]),
                        _ => self.container_length(receiver),
                    }
                }
            }
            Builtin::ListGetStable(_) => self
                .guarded_owned_integer(&expressions[0], &args[0].value, &args[1].value, false)
                .unwrap_or_else(|| {
                    self.get_item(
                        &args[0].value,
                        &args[1].value,
                        returns,
                        self.nonnegative_index(&expressions[1]),
                    )
                }),
            Builtin::SequenceGetInBounds
                if matches!(args[0].value.ty, Type::List(_))
                    && self.module.types.is_value_struct(returns) =>
            {
                let native = self.instruction(format!("lshr i64 {}, 1", args[1].value.operand));
                let word = self.checked_instruction(format!(
                    "call i64 @imre_seq_get_index(ptr {}, i64 {native})",
                    args[0].value.operand
                ));
                self.unpack_word(word, returns)
            }
            Builtin::SequenceTakeInBounds => {
                let mut index = args[1].value.clone();
                index.small_integer = true;
                let at = self.index_word(&index, true);
                let word = self.instruction(format!(
                    "call i64 @imre_seq_take_index_proven(ptr {}, i64 {at})",
                    args[0].value.operand
                ));
                self.decode_word(word, returns)
            }
            Builtin::SequenceGetInBounds => {
                debug_assert!(matches!(
                    expressions[1].kind,
                    ExprKind::Local(_) | ExprKind::Int(_)
                ));
                let ExprKind::Local(slot) = expressions[0].kind else {
                    unreachable!("proven sequence receivers are private locals")
                };
                let value =
                    self.borrow_sequence_element(slot, &args[0].value, &args[1].value, returns);
                // Acquire before argument cleanup, target replacement, or the
                // next iterator pull can remove the source element's owner.
                self.retain(&value);
                value
            }
            Builtin::CollectIntCursor => Value {
                ty: Type::ListInt,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_collect_int_cursor(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::ListAccumulate => {
                let start = args.get(1).map_or("0", |arg| arg.value.operand.as_str());
                Value {
                    ty: Type::ListInt,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_list_accumulate(ptr {}, i64 {start})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::NumberListSum => self.call(
                if returns == Type::Float {
                    "imre_sum_float_list"
                } else {
                    "imre_sum_number_list"
                },
                returns,
                &[&args[0].value],
            ),
            Builtin::ListSum => self.call(
                "imre_list_sum",
                Type::Int,
                &[
                    &args[0].value,
                    args.get(1).map_or(&small(0), |arg| &arg.value),
                ],
            ),
            Builtin::ListSliceSum => self.call(
                "imre_list_slice_sum",
                Type::Int,
                &args.iter().map(|arg| &arg.value).collect::<Vec<_>>(),
            ),
            Builtin::ListGetI32(_)
            | Builtin::ListGetBounded { .. }
            | Builtin::ListGetBoundedInBounds { .. } => {
                let (min, max) = match builtin {
                    Builtin::ListGetBounded { min, max, .. }
                    | Builtin::ListGetBoundedInBounds { min, max } => (*min, *max),
                    _ => (i64::from(i32::MIN), i64::from(i32::MAX)),
                };
                debug_assert!(min <= max && min >= -(1_i64 << 62) && max < (1_i64 << 62));
                let in_bounds = matches!(builtin, Builtin::ListGetBoundedInBounds { .. });
                let word = if in_bounds {
                    let ExprKind::Local(slot) = expressions[0].kind else {
                        unreachable!("the in-bounds proof identifies the stable list local")
                    };
                    let mut index = args[1].value.clone();
                    index.small_integer = true;
                    let index = self.index_word(&index, true);
                    if let Some((_, data)) = self.guarded_list_buffer(&expressions[0]) {
                        self.load_list_word(&data, &index)
                    } else {
                        self.proven_list_word(slot, &args[0].value, &index)
                    }
                } else if matches!(builtin, Builtin::ListGetBounded { .. })
                    && let Some(slot) = self.fixed_int_buffer_slot(&expressions[0])
                {
                    // The checked index can still be negative or too large.
                    // Preserve the existing small-integer proof below.
                    self.int_view_borrow(
                        self.int_buffers[&slot].clone(),
                        &args[1].value,
                        0,
                        self.nonnegative_index(&expressions[1]),
                    )
                    .operand
                } else if matches!(builtin, Builtin::ListGetI32(_))
                    && self.nonnegative_index(&expressions[1])
                    && let Some(word) =
                        self.guarded_integer_word(&expressions[0], &args[0].value, &args[1].value)
                {
                    word
                } else if matches!(builtin, Builtin::ListGetI32(_))
                    && let Some(value) = self.guarded_owned_integer(
                        &expressions[0],
                        &args[0].value,
                        &args[1].value,
                        true,
                    )
                {
                    value.operand
                } else {
                    let nonnegative = self.nonnegative_index(&expressions[1]);
                    self.borrow_int_item(&args[0].value, &args[1].value, nonnegative)
                        .value
                        .operand
                };
                let narrow = in_bounds
                    && (IntRange { min, max }).fits_u32()
                    && self.active_subtotal().is_some();
                // Keep the tag and all 32 payload bits. Expressing the width
                // directly lets LLVM select widening vector multiplies.
                let word = if narrow {
                    self.instruction(format!(
                        "and i64 {word}, {}",
                        (u64::from(u32::MAX) << 1) | 1
                    ))
                } else {
                    word
                };
                let tag = self.instruction(format!("and i64 {word}, 1"));
                let tagged = self.instruction(format!("icmp eq i64 {tag}, 1"));
                self.line(format!("call void @llvm.assume(i1 {tagged})"));
                if !narrow {
                    let encoded_min = min * 2 + 1;
                    let width = ((i128::from(max) - i128::from(min)) * 2) as u64;
                    let shifted = self.instruction(format!("sub i64 {word}, {encoded_min}"));
                    let bounded = self.instruction(format!("icmp ule i64 {shifted}, {width}"));
                    self.line(format!("call void @llvm.assume(i1 {bounded})"));
                }
                Value {
                    ty: Type::Int,
                    operand: word,
                    small_integer: true,
                }
            }
            Builtin::BoundedCursorValue { min, max } | Builtin::IntBounded { min, max } => {
                debug_assert!(min <= max && *min >= -(1_i64 << 62) && *max < (1_i64 << 62));
                debug_assert!(matches!(expressions[0].kind, ExprKind::Local(_)));
                // Range analysis already uses the checked induction proof to
                // select native arithmetic and old-value cleanup. Repeating
                // it as llvm.assume adds a use of the loop-carried subtotal
                // that prevents LLVM from recognizing an ordinary reduction.
                Value {
                    ty: Type::Int,
                    operand: args[0].value.operand.clone(),
                    small_integer: true,
                }
            }
            Builtin::ListAllI32 if matches!(expressions[0].kind,ExprKind::Local(slot) if self.reserved_append_tail(slot).is_some()) => {
                Value {
                    ty: Type::Bool,
                    operand: "true".to_owned(),
                    small_integer: false,
                }
            }
            Builtin::ListAllI32 => {
                let result = self.instruction(format!(
                    "call i32 @imre_list_all_i32(ptr {}, i64 {}, i64 {}, i64 {})",
                    args[0].value.operand,
                    args[1].value.operand,
                    args[2].value.operand,
                    args[3].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {result}, 0")),
                    small_integer: false,
                }
            }
            Builtin::IntFitsI32 => {
                if self
                    .ranges
                    .integer(&expressions[0])
                    .is_some_and(|r| r.min >= i64::from(i32::MIN) && r.max <= i64::from(i32::MAX))
                {
                    return Value {
                        ty: Type::Bool,
                        operand: "true".to_owned(),
                        small_integer: false,
                    };
                }
                let word = &args[0].value.operand;
                let tag = self.instruction(format!("trunc i64 {word} to i1"));
                let shift = self.instruction(format!("add i64 {word}, 4294967295"));
                let fits = self.instruction(format!("icmp ule i64 {shift}, 8589934590"));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("and i1 {tag}, {fits}")),
                    small_integer: false,
                }
            }
            Builtin::CursorScanBudget(slot) => {
                let operand = if let Some(cursor) = self.forward_cursors.get(slot).cloned() {
                    let remaining = self.remaining_cursor_bytes(&cursor);
                    // Zero disables the guarded loop when its byte bound cannot fit i32.
                    let fits = self.instruction(format!("icmp ule i64 {remaining}, {}", i32::MAX));
                    let count =
                        self.instruction(format!("select i1 {fits}, i64 {remaining}, i64 0"));
                    let tagged = self.instruction(format!("shl i64 {count}, 1"));
                    self.instruction(format!("or i64 {tagged}, 1"))
                } else {
                    "1".to_owned()
                };
                Value {
                    ty: Type::Int,
                    operand,
                    small_integer: true,
                }
            }
            Builtin::ListPresent => Value {
                ty: Type::Bool,
                operand: self.instruction(format!("icmp ne ptr {}, null", args[0].value.operand)),
                small_integer: false,
            },
            Builtin::ListDistinct => Value {
                ty: Type::Bool,
                operand: self.instruction(format!(
                    "icmp ne ptr {}, {}",
                    args[0].value.operand, args[1].value.operand
                )),
                small_integer: false,
            },
            Builtin::StructCyclePrefix => self.call(
                "imre_struct_cycle_prefix",
                Type::Int,
                &[&args[0].value, &args[1].value, &args[2].value],
            ),
            Builtin::ListForFill => {
                let element = self.module.types.element(returns).unwrap();
                let kind = representation_kind(element, &self.module.types);
                let operand = self.checked_pointer(format!(
                    "call ptr @imre_seq_for_fill(i32 {kind}, i64 {})",
                    args[0].value.operand
                ));
                self.owned(Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                })
            }
            Builtin::ListReserveRange => {
                let count = self.index_word(&args[4].value, true);
                let (name, cursor) = if let Some(window) = self.byte_output_window(&expressions[0])
                {
                    (
                        "imre_byte_output_reserve_window",
                        format!(", ptr %byte_window{window}"),
                    )
                } else if args[0].value.ty == Type::ByteOutput {
                    ("imre_byte_output_reserve_range", String::new())
                } else {
                    ("imre_list_reserve_range", String::new())
                };
                self.line(format!(
                    "call void @{name}(ptr {}, i64 {}, i64 {}, i64 {}, i64 {count}{cursor})",
                    args[0].value.operand,
                    args[1].value.operand,
                    args[2].value.operand,
                    args[3].value.operand
                ));
                none()
            }
            Builtin::Progression { bounded: false } if args[0].value.ty == Type::Float => {
                let step = &args[1].value;
                let kind = representation_kind(step.ty, &self.module.types);
                let word = self.word(step);
                let start = &args[0].value.operand;
                let operand = self.instruction(format!(
                    "call ptr @imre_float_count(double {start}, i32 {kind}, i64 {word})"
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::RangeIndex => self.call(
                "imre_range_index",
                Type::Int,
                &[
                    &args[0].value,
                    &args[1].value,
                    &args[2].value,
                    &args[3].value,
                ],
            ),
            Builtin::Progression { bounded } => {
                let (stop, step) = if *bounded {
                    (
                        args[1].value.operand.as_str(),
                        args[2].value.operand.as_str(),
                    )
                } else {
                    ("0", args[1].value.operand.as_str())
                };
                let start = &args[0].value.operand;
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_progression(i64 {start}, i64 {stop}, i64 {step})"
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::Tee => {
                let source = &args[0].value;
                let mode = iterable_mode(source.ty);
                let word = self.word(source);
                let layout = self.output.record_layout(returns);
                let operand = self.checked_pointer(format!(
                    "call ptr @imre_tee(i32 {mode}, i64 {word}, ptr @{layout})"
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::IterableTuple => {
                let source = &args[0].value;
                let mode = iterable_mode(source.ty);
                let word = self.word(source);
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_iterable_tuple(i32 {mode}, i64 {word})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::TupleRepeat | Builtin::TupleConcat => {
                let (a, b) = (&args[0].value, &args[1].value);
                let call = if matches!(builtin, Builtin::TupleRepeat) {
                    let (tuple, count) = if a.ty == Type::Int { (b, a) } else { (a, b) };
                    format!("call ptr @imre_tuple_repeat(ptr {}, i64 {})", tuple.operand, count.operand)
                } else {
                    format!("call ptr @imre_tuple_concat(ptr {}, ptr {})", a.operand, b.operand)
                };
                Value { ty: returns, operand: self.checked_pointer(call), small_integer: false }
            }
            Builtin::TupleBufferNew => self.call("imre_tuple_buffer_new", returns, &[]),
            Builtin::TupleBufferPush => {
                let value = &args[1].value;
                let kind = representation_kind(value.ty, &self.module.types);
                let word = self.word(value);
                self.checked_instruction(format!(
                    "call i32 @imre_tuple_buffer_push(ptr {}, i32 {kind}, i64 {word})",
                    args[0].value.operand
                ));
                Value {
                    ty: Type::None,
                    operand: "0".into(),
                    small_integer: false,
                }
            }
            Builtin::TupleBufferFinish => Value {
                ty: returns,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_tuple_buffer_finish(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::Heap(ir::Heap::Merge, _) => {
                let (reverse, sources) = args.split_last().unwrap();
                let kind = if self.module.types.cursor_element(returns) == Some(Type::Int) {
                    4
                } else {
                    5
                };
                let lists = self.entry_alloca(format!("[{} x ptr]", sources.len().max(1)));
                for (i, arg) in sources.iter().enumerate() {
                    let slot = self.instruction(format!("getelementptr ptr, ptr {lists}, i64 {i}"));
                    self.line(format!("store ptr {}, ptr {slot}", arg.value.operand));
                }
                let reverse = self.instruction(format!("zext i1 {} to i32", reverse.value.operand));
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_heap_merge(ptr {lists}, i64 {}, i32 {kind}, i32 {reverse})",
                        sources.len()
                    )),
                    small_integer: false,
                }
            }
            Builtin::Heap(ir::Heap::Select, reverse) => {
                let item = self.module.types.element(returns).unwrap();
                let kind = representation_kind(item, &self.module.types);
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_heap_select(ptr {}, i32 {kind}, i64 {}, i32 {})",
                        args[1].value.operand,
                        args[0].value.operand,
                        u8::from(*reverse),
                    )),
                    small_integer: false,
                }
            }
            Builtin::Heap(op, max) => {
                let list = &args[0].value;
                let item = self.module.types.element(list.ty).unwrap();
                let kind = representation_kind(item, &self.module.types);
                let word = args
                    .get(1)
                    .map_or_else(|| "0".into(), |a| self.word(&a.value));
                let result = self.checked_instruction(format!(
                    "call i64 @imre_heap_mutate(ptr {}, i32 {kind}, i64 {word}, i32 {}, i32 {})",
                    list.operand,
                    *op as u32,
                    u8::from(*max)
                ));
                self.decode_word(result, returns)
            }
            Builtin::ListChain => {
                let mode = iterable_mode(args[0].value.ty);
                let prefix = self.word(&args[0].value);
                let tail = self.word(&args[1].value);
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_list_chain(i32 {mode}, i64 {prefix}, i64 {tail})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::ProductPools => {
                let pools = &args[0].value;
                debug_assert!(matches!(pools.ty, Type::List(_)));
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_product_pools(ptr {})",
                        pools.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::Combinatorial(op) => {
                let (parameter, sources) = args.split_last().unwrap();
                let modes = self.byte_array(
                    sources
                        .iter()
                        .map(|arg| iterable_mode(arg.value.ty) as u8)
                        .chain([0])
                        .collect(),
                );
                let words = self.entry_alloca(format!("[{} x i64]", sources.len().max(1)));
                for (i, arg) in sources.iter().enumerate() {
                    let word = self.word(&arg.value);
                    let slot = self.instruction(format!("getelementptr i64, ptr {words}, i64 {i}"));
                    self.line(format!("store i64 {word}, ptr {slot}"));
                }
                let parameter = self.word(&parameter.value);
                let operand = self.checked_pointer(format!(
                    "call ptr @imre_combinatorial(i32 {}, i64 {}, ptr @{modes}, ptr {words}, i64 {parameter})",
                    *op as u8, sources.len()
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::AccumulateCursor => {
                let source = &args[0].value;
                let mode = iterable_mode(source.ty);
                let word = self.word(source);
                let (kind, initial) = args.get(1).map_or((0, "0".to_owned()), |arg| {
                    (
                        representation_kind(arg.value.ty, &self.module.types),
                        self.word(&arg.value),
                    )
                });
                Value {
                    ty: returns,
                    operand: self.instruction(format!("call ptr @imre_accumulate_cursor(i32 {mode}, i64 {word}, i32 {kind}, i64 {initial})")),
                    small_integer: false,
                }
            }
            Builtin::IterableCursor => {
                let mode = iterable_mode(args[0].value.ty);
                let source = self.word(&args[0].value);
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_iterable_cursor(i32 {mode}, i64 {source})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::Batched | Builtin::SharedZip => {
                let target = if matches!(builtin, Builtin::SharedZip) {
                    "imre_shared_zip"
                } else {
                    "imre_batched"
                };
                let mode = iterable_mode(args[0].value.ty);
                let source = self.word(&args[0].value);
                let size = self.word(&args[1].value);
                let strict = self.instruction(format!("zext i1 {} to i32", args[2].value.operand));
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @{target}(i32 {mode}, i64 {source}, i64 {size}, i32 {strict})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::Islice | Builtin::Cycle => {
                let source = &args[0].value;
                let mode = iterable_mode(source.ty);
                let word = self.word(source);
                let operand = if args.len() == 1 {
                    self.checked_pointer(format!("call ptr @imre_cycle(i32 {mode}, i64 {word})"))
                } else {
                    let start = self.word(&args[1].value);
                    let stop = self.word(&args[2].value);
                    let step = self.word(&args[3].value);
                    self.checked_instruction(format!("call ptr @imre_islice(i32 {mode}, i64 {word}, i64 {start}, i64 {stop}, i64 {step})"))
                };
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::CursorLengthHint => self.call(
                "imre_cursor_length_hint",
                Type::Int,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::FormatCursor { split } => {
                let (cursor, outer) = if *split {
                    let fields = self.module.types.fields(returns).unwrap();
                    let layout = self.output.record_layout(returns);
                    (fields[1], Some(layout))
                } else {
                    (returns, None)
                };
                let row = self.module.types.cursor_element(cursor).unwrap();
                let row = self.output.record_layout(row);
                let input = &args[0].value.operand;
                let operand = match outer {
                    Some(outer) => self.checked_pointer(format!("call ptr @imre_formatter_field_name_split(ptr {input}, ptr @{outer}, ptr @{row})")),
                    None => self.instruction(format!("call ptr @imre_formatter_parser(ptr {input}, ptr @{row})")),
                };
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::RecordCursor => {
                let element = self.module.types.cursor_element(returns).unwrap();
                let kind = representation_kind(element, &self.module.types);
                let operand = self.checked_pointer(format!(
                    "call ptr @imre_record_cursor(ptr {}, i32 {kind})", args[0].value.operand
                ));
                Value { ty: returns, operand, small_integer: false }
            }
            Builtin::RequiredCursorNext => {
                let word = self.checked_instruction(format!(
                    "call i64 @imre_cursor_next_required(ptr {})", args[0].value.operand
                ));
                self.decode_word(word, returns)
            }
            Builtin::GeneratorCursor => {
                debug_assert_eq!(args[0].value.ty, Type::GeneratorContext);
                self.call("imre_generator_cursor", returns, &[&args[0].value])
            }
            Builtin::Tokenizer => {
                let reader = &args[0].value.operand;
                let extra = self.instruction(format!("zext i1 {} to i32", args[1].value.operand));
                let encoding = args.get(2).map_or_else(
                    || "null".to_owned(),
                    |arg| self.optional_object_pointer(&arg.value),
                );
                let (_, result) = self.module.types.signature(args[0].value.ty).unwrap();
                let binary = u32::from(result == Type::Bytes);
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @imre_tokenizer(ptr {reader}, ptr {encoding}, i32 {extra}, i32 {binary})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::BytesUntil => self.call(
                "imre_bytes_until",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::Repeat => {
                let value = &args[0].value;
                let word = self.word(value);
                let kind = representation_kind(value.ty, &self.module.types);
                let times = args.get(1).map_or("0", |arg| arg.value.operand.as_str());
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_repeat(i32 {kind}, i64 {word}, i64 {times})"
                    )),
                    small_integer: false,
                }
            }
            Builtin::StringIter => self.call("imre_str_iter", Type::Iterator, &[&args[0].value]),
            Builtin::SortedSplitByteIter(separator) => Value {
                ty: returns,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_str_sorted_split_byte_iter(ptr {}, i8 {separator})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::SplitByteIter(separator) => {
                let source = &args[0].value;
                let op = if source.ty == Type::Bytes {
                    "imre_bytes_split_byte_iter"
                } else {
                    "imre_str_split_byte_iter"
                };
                Value {
                    ty: returns,
                    operand: self.checked_pointer(format!(
                        "call ptr @{op}(ptr {}, i8 {separator})",
                        source.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::MatchingSplitIter(separator) => {
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_str_matching_split_iter(ptr {}, ptr {}, i64 {}, i8 {separator})",
                    args[0].value.operand, args[1].value.operand, args[2].value.operand
                ));
                Value {
                    ty: Type::Iterator,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::SplitLinesIter => self.call(
                "imre_str_splitlines_iter",
                Type::Iterator,
                &[&args[0].value],
            ),
            Builtin::StringReverseIter => {
                self.call("imre_str_reverse_iter", Type::Iterator, &[&args[0].value])
            }
            Builtin::TryDigitSums(tables) => {
                // Pad each table to one full SIMD register for the runtime lookup.
                let data = self.byte_array(
                    tables
                        .iter()
                        .flat_map(|row| row.iter().copied().chain([0; 6]))
                        .collect(),
                );
                let operand = self.instruction(format!(
                    "call i64 @imre_str_try_digit_sums(ptr {}, ptr @{data})",
                    args[0].value.operand
                ));
                Value {
                    ty: Type::Int,
                    operand,
                    small_integer: true,
                }
            }
            Builtin::StringIntList(origin) => self.call_at(
                "imre_str_int_list",
                returns,
                &[&args[0].value],
                Some(origin),
            ),
            Builtin::StringSliceEqual => {
                let equal = self.instruction(format!(
                    "call i32 @imre_str_slice_equal(ptr {}, i64 {}, i64 {}, ptr {}, i64 {}, i64 {})",
                    args[0].value.operand, args[1].value.operand, args[2].value.operand,
                    args[3].value.operand, args[4].value.operand, args[5].value.operand,
                ));
                Value {
                    ty: returns,
                    operand: self.instruction(format!("icmp ne i32 {equal}, 0")),
                    small_integer: false,
                }
            }
            Builtin::Slice => {
                let omitted;
                let operands = match args.as_slice() {
                    [base] => {
                        omitted = Value {
                            ty: self.module.types.optional(Type::Int),
                            ..none()
                        };
                        [&base.value, &omitted, &omitted, &omitted]
                    }
                    [base, lower, upper, step] => {
                        [&base.value, &lower.value, &upper.value, &step.value]
                    }
                    _ => unreachable!("checked slice operands"),
                };
                self.call(
                    match returns {
                        Type::JsonRoot | Type::JsonValue => "imre_json_slice",
                        Type::Str => "imre_str_slice",
                        Type::Bytes => "imre_bytes_slice",
                        Type::ByteArray => "imre_bytearray_slice",
                        Type::ListInt => "imre_list_slice",
                        Type::List(_) => "imre_seq_slice",
                        Type::VarTuple(_) => "imre_tuple_slice",
                        _ => unreachable!("slice receiver was checked"),
                    },
                    returns,
                    &operands,
                )
            }
            Builtin::DeepCopy => {
                let source = self.word(&args[0].value);
                let kind = representation_kind(returns, &self.module.types);
                let result = self.checked_instruction(format!(
                    "call i64 @imre_deep_copy(i64 {source}, i32 {kind})"
                ));
                self.decode_word(result, returns)
            }
            Builtin::RecordCopy => {
                self.call("imre_record_shallow_copy", returns, &[&args[0].value])
            }
            Builtin::ModuleParentPrefix => {
                self.call("imre_module_parent_prefix", returns, &[&args[0].value])
            }
            Builtin::CachePath(operation) => {
                use crate::ir::CachePathOperation as Op;
                match *operation {
                    Op::Get(prefix) => {
                        let word = self.instruction(format!(
                            "call i64 @imre_cache_config_get(i32 {})",
                            u32::from(prefix)
                        ));
                        self.decode_word(word, returns)
                    }
                    Op::Set(prefix) => {
                        let word = self.word(&args[0].value);
                        if !prefix {
                            // Aliases and namespace repr read this slot; importlib reads the runtime setting.
                            self.set_field(
                                &args[1].value,
                                crate::version::CACHE_TAG_FIELD,
                                &args[0].value,
                            );
                        }
                        self.line(format!(
                            "call void @imre_cache_config_set(i32 {}, i64 {word})",
                            u32::from(prefix)
                        ));
                        none()
                    }
                    Op::Tag => self.call("imre_cache_path_tag", returns, &[]),
                    Op::Forward => self.call(
                        "imre_cache_from_source",
                        returns,
                        &[&args[0].value, &args[1].value, &args[2].value],
                    ),
                    Op::Reverse => self.call(
                        "imre_source_from_cache",
                        returns,
                        &[&args[0].value, &args[1].value],
                    ),
                    Op::Debug => {
                        let a =
                            self.instruction(format!("zext i1 {} to i32", args[0].value.operand));
                        let b =
                            self.instruction(format!("zext i1 {} to i32", args[1].value.operand));
                        self.checked_line(format!(
                            "call void @imre_cache_debug_validate(i32 {a}, i32 {b})"
                        ));
                        none()
                    }
                }
            }
            Builtin::ModuleCacheFromOrigin => self.call(
                "imre_module_cache_from_origin",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::NamespaceWrap | Builtin::NamespaceDict => self.call(
                if matches!(builtin, Builtin::NamespaceWrap) {
                    "imre_namespace_wrap"
                } else {
                    "imre_namespace_dict"
                },
                returns,
                &[&args[0].value],
            ),
            Builtin::NamespaceGet => {
                let word = self.checked_instruction(format!(
                    "call i64 @imre_namespace_get(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                self.decode_word(word, returns)
            }
            Builtin::NamespaceDelete => {
                self.checked_line(format!(
                    "call void @imre_namespace_delete(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                none()
            }
            Builtin::DictCopy => self.call("imre_dict_copy", returns, &[&args[0].value]),
            Builtin::DictIsOrdered => self.call("imre_dict_is_ordered", returns, &[&args[0].value]),
            Builtin::DictFromKeysTarget => self.call(
                "imre_dict_fromkeys_target",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::OrderedDict => self.call("imre_ordered_dict", returns, &[&args[0].value]),
            Builtin::ChainMapNew => self.call("imre_chainmap_new", returns, &[&args[0].value]),
            Builtin::ChainMapMaps => self.call("imre_chainmap_maps", returns, &[&args[0].value]),
            Builtin::ChainMapGetItem => {
                let key = self.key_word(&args[1].value);
                let kind = representation_kind(args[1].value.ty, &self.module.types);
                let word = self.checked_instruction(format!(
                    "call i64 @imre_chainmap_getitem(ptr {}, i64 {key}, i32 {kind})",
                    args[0].value.operand
                ));
                self.unpack_word(word, returns)
            }
            Builtin::ChainMapSetItem => {
                let key = self.key_word(&args[2].value);
                let word = self.word(&args[0].value);
                self.checked_line(format!(
                    "call void @imre_chainmap_setitem(ptr {}, i64 {key}, i64 {word})",
                    args[1].value.operand
                ));
                none()
            }
            Builtin::ChainMapSetMaps => {
                self.line(format!(
                    "call void @imre_chainmap_set_maps(ptr {}, ptr {})",
                    args[1].value.operand, args[0].value.operand
                ));
                none()
            }
            Builtin::DequeNew => {
                let element = self.module.types.deque_element(returns).unwrap();
                let limit = self.word(&args[0].value);
                Value {
                    ty: returns,
                    operand: self.checked_instruction(format!(
                        "call ptr @imre_deque_new(i32 {}, i64 {limit})",
                        representation_kind(element, &self.module.types)
                    )),
                    small_integer: false,
                }
            }
            Builtin::DequeAppend { left, extending } => {
                let word = self.word(&args[1].value);
                self.checked_line(format!(
                    "call void @imre_deque_append(ptr {}, i64 {word}, i32 {}, i32 {})",
                    args[0].value.operand,
                    u8::from(*left),
                    u8::from(*extending)
                ));
                none()
            }
            Builtin::DequeExtendSource => self.call(
                "imre_deque_extend_source",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::DequeCopy => self.call("imre_deque_copy", returns, &[&args[0].value]),
            Builtin::DequePop { left } => {
                let word = self.checked_instruction(format!(
                    "call i64 @imre_deque_pop(ptr {}, i32 {})",
                    args[0].value.operand,
                    u8::from(*left)
                ));
                self.unpack_word(word, returns)
            }
            Builtin::DequeReset => {
                let bound = self.word(&args[1].value);
                self.checked_line(format!(
                    "call void @imre_deque_reset(ptr {}, i64 {bound})",
                    args[0].value.operand
                ));
                none()
            }
            Builtin::DequeClear => {
                self.void_call("imre_deque_clear", &[&args[0].value]);
                none()
            }
            Builtin::DequeRotate => {
                self.checked_line(format!(
                    "call void @imre_deque_rotate(ptr {}, i64 {})",
                    args[0].value.operand, args[1].value.operand
                ));
                none()
            }
            Builtin::DequeReverse => {
                self.void_call("imre_deque_reverse", &[&args[0].value]);
                none()
            }
            Builtin::DequeMaxlen => self.call("imre_deque_maxlen", returns, &[&args[0].value]),
            Builtin::DequeGet { method } => {
                self.check_deque_method_index(&args[1].value, *method);
                self.get_item(&args[0].value, &args[1].value, returns, false)
            }
            Builtin::DequeIndex => {
                let word = self.word(&args[1].value);
                let start = args.get(2).map_or("0", |arg| arg.value.operand.as_str());
                let stop = args.get(3).map_or("0", |arg| arg.value.operand.as_str());
                Value {
                    ty: Type::Int,
                    operand: self.checked_instruction(format!(
                        "call i64 @imre_deque_index(ptr {}, i64 {word}, i64 {start}, i64 {stop})",
                        args[0].value.operand
                    )),
                    small_integer: false,
                }
            }
            Builtin::DequeContains => {
                let word = self.word(&args[0].value);
                let found = self.instruction(format!(
                    "call i32 @imre_deque_contains(ptr {}, i64 {word})",
                    args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {found}, 0")),
                    small_integer: false,
                }
            }
            Builtin::DequeSet => {
                self.check_deque_method_index(&args[1].value, true);
                self.set_item(&args[0].value, &args[1].value, &args[2].value, false);
                none()
            }
            Builtin::DequeDelete { method } => {
                self.check_deque_method_index(&args[1].value, *method);
                self.checked_line(format!(
                    "call void @imre_deque_delete(ptr {}, i64 {})",
                    args[0].value.operand, args[1].value.operand
                ));
                none()
            }
            Builtin::DequeIter { reverse } => Value {
                ty: returns,
                operand: self.instruction(format!(
                    "call ptr @imre_deque_iter(ptr {}, i32 {})",
                    args[0].value.operand,
                    u8::from(*reverse)
                )),
                small_integer: false,
            },
            Builtin::CounterNew => {
                let (key, _) = self.module.types.mapping(returns).unwrap();
                Value {
                    ty: returns,
                    operand: self.instruction(format!(
                        "call ptr @imre_counter_new(i32 {})",
                        representation_kind(key, &self.module.types)
                    )),
                    small_integer: false,
                }
            }
            Builtin::CounterElements => {
                self.call("imre_counter_elements", returns, &[&args[0].value])
            }
            Builtin::CounterTotal => self.call("imre_counter_total", returns, &[&args[0].value]),
            Builtin::CounterMostCommon => {
                let pair = self.module.types.element(returns).unwrap();
                let layout = self.output.record_layout(pair);
                let limit = self.word(&args[1].value);
                let operand = self.checked_pointer(format!(
                    "call ptr @imre_counter_most_common(ptr {}, i64 {limit}, ptr @{layout})",
                    args[0].value.operand
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::DefaultDictMissing => {
                let key = self.key_word(&args[1].value);
                let word = self.checked_instruction(format!(
                    "call i64 @imre_defaultdict_missing(ptr {}, i64 {key})",
                    args[0].value.operand
                ));
                self.unpack_word(word, returns)
            }
            Builtin::DefaultFactoryEnabled => {
                let flag = self.instruction(format!(
                    "call i32 @imre_defaultdict_has_factory(ptr {})",
                    args[0].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {flag}, 0")),
                    small_integer: false,
                }
            }
            Builtin::DefaultFactorySet { enabled } => {
                let receiver = &args[0].value;
                let (_, value) = self.module.types.mapping(receiver.ty).unwrap();
                let element = self.module.types.element(value).or_else(|| self.module.types.var_tuple_element(value)).unwrap();
                self.line(format!(
                    "call void @imre_defaultdict_set_factory(ptr {}, i32 {}, i32 {})",
                    receiver.operand,
                    representation_kind(element, &self.module.types),
                    u8::from(*enabled)
                ));
                none()
            }
            Builtin::DefaultSequenceDict => {
                let (key, value) = self.module.types.mapping(returns).unwrap();
                let key_kind = representation_kind(key, &self.module.types);
                let call = if let Some(element) = self.module.types.element(value) {
                    format!("call ptr @imre_default_list_dict_new(i32 {key_kind}, i32 {})",
                        representation_kind(element, &self.module.types))
                } else {
                    debug_assert!(self.module.types.var_tuple_element(value).is_some());
                    format!("call ptr @imre_default_tuple_dict_new(i32 {key_kind})")
                };
                Value {ty: returns, operand: self.instruction(call), small_integer: false}
            }
            Builtin::DictSumValues => self.call(
                "imre_dict_sum_values",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::CounterUpdate => {
                self.void_call("imre_counter_update", &[&args[0].value, &args[1].value]);
                none()
            }
            Builtin::CounterMath { op, inplace } => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_counter_math(ptr {}, ptr {}, i32 {}, i32 {})",
                    args[0].value.operand,
                    args.last().unwrap().value.operand,
                    *op as u32,
                    u32::from(*inplace)
                )),
                small_integer: false,
            },
            Builtin::KeyUnion
            | Builtin::KeySet
            | Builtin::KeyIntersection
            | Builtin::KeyDifference => {
                let function = match builtin {
                    Builtin::KeyDifference => "imre_key_difference",
                    Builtin::KeyIntersection => "imre_key_intersection",
                    _ => "imre_key_union",
                };
                self.call(
                    function,
                    returns,
                    &[&args[0].value, &args.last().unwrap().value],
                )
            }
            Builtin::SortedStringKeys | Builtin::SortedRecordRows { .. } => {
                let handles = self.entry_alloca(format!("[{} x ptr]", args.len()));
                for (i, source) in args.iter().enumerate() {
                    let slot =
                        self.instruction(format!("getelementptr ptr, ptr {handles}, i64 {i}"));
                    self.line(format!("store ptr {}, ptr {slot}", source.value.operand));
                }
                let instruction = if let Builtin::SortedRecordRows { class, columns } = builtin {
                    let name = self.byte_array(columns.clone());
                    let layout = self.output.record_layout(Type::Class(*class));
                    format!(
                        "call ptr @imre_sorted_record_rows(ptr {handles}, i64 {}, ptr @{layout}, ptr @{name})",
                        args.len()
                    )
                } else {
                    format!(
                        "call ptr @imre_sorted_string_keys(ptr {handles}, i64 {})",
                        args.len()
                    )
                };
                Value {
                    ty: returns,
                    operand: self.checked_pointer(instruction),
                    small_integer: false,
                }
            }
            Builtin::DictGatherStrInt => self.call(
                "imre_dict_gather_str_int",
                Type::ListInt,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::DictGatherBytesInt => self.call(
                "imre_dict_gather_bytes_int",
                Type::ListInt,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::DictPopItem => {
                // Allocate the result before removing the entry. Each tuple field
                // occupies a full word and takes the dictionary's existing owner.
                let pair = self.record(returns);
                let key = self.field_pointer(&pair, 0);
                let value = self.field_pointer(&pair, 1);
                self.checked_line(format!(
                    "call void @imre_dict_popitem(ptr {}, ptr {key}, ptr {value})",
                    args[0].value.operand
                ));
                pair
            }
            Builtin::DictGetDefault
            | Builtin::DictSetDefault
            | Builtin::DictInsertInt
            | Builtin::DictPop => {
                let key = self.mapping_read_key(args[0].value.ty, &args[1].value);
                let default = args.get(2).map(|arg| self.word(&arg.value));
                let receiver = &args[0].value.operand;
                let word = if matches!(builtin, Builtin::DictPop) {
                    let required = u8::from(default.is_none());
                    let default = default.as_deref().unwrap_or("0");
                    let call = format!(
                        "call i64 @imre_dict_pop(ptr {receiver}, i64 {key}, i64 {default}, i32 {required})"
                    );
                    if returns == Type::Int {
                        self.checked_int_word(call)
                    } else {
                        self.checked_instruction(call)
                    }
                } else if matches!(builtin, Builtin::DictSetDefault | Builtin::DictInsertInt) {
                    let default = default.unwrap();
                    let function = if matches!(builtin, Builtin::DictInsertInt) {
                        "imre_dict_insert_int"
                    } else {
                        "imre_dict_setdefault"
                    };
                    self.checked_instruction(format!(
                        "call i64 @{function}(ptr {receiver}, i64 {key}, i64 {default})"
                    ))
                } else {
                    let default = default.unwrap();
                    let word = self.instruction(format!(
                        "call i64 @imre_dict_get_default(ptr {receiver}, i64 {key}, i64 {default})"
                    ));
                    self.check_key_comparison(args[1].value.ty);
                    word
                };
                if self
                    .module
                    .types
                    .may_own_file(returns, &self.module.class_fields, true)
                {
                    // The method captures its result before dropping the default
                    // argument and then the temporary receiver.
                    args.reverse();
                }
                self.unpack_word(word, returns)
            }
            Builtin::DictTryGet(stored)
            | Builtin::DictTryPop(stored)
            | Builtin::ChainMapGet(stored) => {
                let function = match builtin {
                    Builtin::DictTryPop(_) => "imre_dict_try_pop",
                    Builtin::ChainMapGet(_) => "imre_chainmap_try_get",
                    _ => "imre_dict_try_get",
                };
                let value = self.dict_try_lookup(function, *stored, &args, returns, None);
                if self
                    .module
                    .types
                    .may_own_file(returns, &self.module.class_fields, true)
                {
                    args.reverse();
                }
                value
            }
            Builtin::FreezeInts => Value {
                ty: returns,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_frozenset_ints(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::FreezeStrings => Value {
                ty: returns,
                operand: self.checked_instruction(format!(
                    "call ptr @imre_frozenset_strings(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::Errno(op) => {
                use crate::ir::ErrnoOperation as Op;
                let call = match op {
                    Op::Module => "call ptr @imre_errno_module()".to_string(),
                    Op::Namespace | Op::Keys | Op::Errorcode => {
                        let f = match op {
                            Op::Namespace => "namespace",
                            Op::Keys => "keys",
                            _ => "errorcode",
                        };
                        format!("call ptr @imre_errno_{f}(ptr {})", args[0].value.operand)
                    }
                    Op::Number | Op::Text | Op::Has => {
                        let (ty, f) = match op {
                            Op::Number => ("i64", "number"),
                            Op::Text => ("ptr", "text"),
                            _ => ("i32", "has"),
                        };
                        format!(
                            "call {ty} @imre_errno_{f}(ptr {}, ptr {})",
                            args[0].value.operand, args[1].value.operand
                        )
                    }
                    Op::DefaultLookup => format!(
                        "call ptr @imre_errno_lookup_default(ptr {}, ptr {}, ptr {})",
                        args[0].value.operand, args[1].value.operand, args[2].value.operand
                    ),
                    Op::Lookup | Op::Items => format!(
                        "call ptr @imre_errno_lookup(ptr {}, ptr {}, i32 {})",
                        args[0].value.operand,
                        args[1].value.operand,
                        u32::from(matches!(op, Op::Items))
                    ),
                    Op::MemberContains => format!(
                        "call i32 @imre_errno_member_contains(ptr {}, ptr {})",
                        args[0].value.operand, args[1].value.operand
                    ),
                };
                let raw = if matches!(
                    op,
                    Op::Module
                        | Op::Number
                        | Op::Lookup
                        | Op::DefaultLookup
                        | Op::Items
                        | Op::MemberContains
                ) {
                    self.checked_instruction(call)
                } else {
                    self.instruction(call)
                };
                Value {
                    ty: returns,
                    operand: if returns == Type::Bool {
                        self.instruction(format!("icmp ne i32 {raw}, 0"))
                    } else {
                        raw
                    },
                    small_integer: false,
                }
            }
            Builtin::SetCasePrefixPossible(prefix) => {
                let text = &args[1].value.operand;
                let rejected = match prefix {
                    ir::SetCasePrefix::ExcludedBytes([lower, upper]) => self.instruction(format!(
                        "call i32 @imre_str_affix_ascii(ptr {text}, i64 {lower}, i64 {upper}, i32 0)"
                    )),
                    ir::SetCasePrefix::ThreeByteHashes(mask) => self.instruction(format!(
                        "call i32 @imre_str_excludes_ascii_prefix3(ptr {text}, i64 {mask})"
                    )),
                    ir::SetCasePrefix::ThreeByteValues { mask, tags } => {
                        self.excluded_literal_prefix(text, *mask, tags)
                    }
                };
                let possible = self.instruction(format!("icmp eq i32 {rejected}, 0"));
                // A module initializer can call a function before the set is bound.
                let unbound =
                    self.instruction(format!("icmp eq ptr {}, null", args[0].value.operand));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("or i1 {unbound}, {possible}")),
                    small_integer: false,
                }
            }
            Builtin::SetStrDisjoint | Builtin::SetSplitDisjoint { .. } => {
                let pair = format!(
                    "ptr {}, ptr {}",
                    args[0].value.operand, args[1].value.operand
                );
                let result = if let Builtin::SetSplitDisjoint {
                    mask: [low, high],
                    strip,
                } = builtin
                {
                    self.instruction(format!(
                        "call i32 @imre_set_split_disjoint({pair}, i64 {low}, i64 {high}, i32 {})",
                        u32::from(*strip)
                    ))
                } else {
                    self.checked_instruction(format!("call i32 @imre_set_str_disjoint({pair})"))
                };
                Value::condition(self.instruction(format!("icmp ne i32 {result}, 0")))
            }
            Builtin::SetCaseLengthPossible => {
                let possible = self.instruction(format!(
                    "call i32 @imre_set_case_length_possible(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {possible}, 0")),
                    small_integer: false,
                }
            }
            Builtin::DictContains | Builtin::SetContains | Builtin::ChainMapContains => {
                let key = self.mapping_read_key(args[1].value.ty, &args[0].value);
                let family = match builtin {
                    Builtin::SetContains => "set",
                    Builtin::ChainMapContains => "chainmap",
                    _ => "dict",
                };
                let byte = self.instruction(format!(
                    "call i32 @imre_{family}_contains(ptr {}, i64 {key})",
                    args[1].value.operand
                ));
                self.check_key_comparison(args[0].value.ty);
                Value {
                    ty: Type::Bool,
                    operand: self.instruction(format!("icmp ne i32 {byte}, 0")),
                    small_integer: false,
                }
            }
            Builtin::DictClear => {
                self.line(format!(
                    "call void @imre_dict_clear(ptr {})",
                    args[0].value.operand
                ));
                none()
            }
            Builtin::DictUpdate => {
                for source in &args[1..] {
                    self.void_call("imre_dict_update", &[&args[0].value, &source.value]);
                }
                none()
            }
            Builtin::DictIter(items) => Value {
                ty: Type::Iterator,
                operand: self.instruction(format!(
                    "call ptr @imre_dict_iter(ptr {}, i32 {})",
                    args[0].value.operand,
                    u8::from(*items)
                )),
                small_integer: false,
            },
            Builtin::SetClear => {
                self.checked_status(format!(
                    "call i32 @imre_set_clear(ptr {})",
                    args[0].value.operand
                ));
                none()
            }
            Builtin::SetDiscard => {
                self.set_member(&args[0].value, &args[1].value, false);
                none()
            }
            Builtin::SetUpdate => {
                self.checked_status(format!(
                    "call i32 @imre_set_update(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                none()
            }
            Builtin::SortedIntSet => Value {
                ty: Type::ListInt,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_set_sorted_ints(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::SetIter => Value {
                ty: Type::Iterator,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_set_iter(ptr {})",
                    args[0].value.operand
                )),
                small_integer: false,
            },
            Builtin::JoinBufferNew => self.call("imre_join_buffer_new", returns, &[&args[0].value]),
            Builtin::JoinBufferFinish => {
                self.call("imre_join_buffer_finish", Type::Str, &[&args[0].value])
            }
            Builtin::BeginListAppends(output) => {
                let window = self.append_window(*output);
                self.line(format!("store ptr null, ptr {window}"));
                none()
            }
            Builtin::FinishListAppends(output) => {
                let window = self.append_window(*output);
                self.line(format!("call void @finish_list_appends(ptr {window})"));
                none()
            }
            Builtin::AppendInWindow(output) if self.reserved_append_tail(*output).is_some() => {
                let window = self.append_window(*output);
                let cursor = self.instruction(format!(
                    "getelementptr [3 x ptr], ptr {window}, i32 0, i32 1"
                ));
                let next = self.instruction(format!("load ptr, ptr {cursor}"));
                self.line(format!("store i64 {}, ptr {next}", args[1].value.operand));
                let tail = self.reserved_append_tail(*output).unwrap();
                self.line(format!("store i64 {}, ptr {tail}", args[1].value.operand));
                let after = self.instruction(format!("getelementptr i64, ptr {next}, i64 1"));
                self.line(format!("store ptr {after}, ptr {cursor}"));
                none()
            }
            Builtin::GetBoundedInAppendWindow { output, .. }
                if self.reserved_append_tail(*output).is_some() =>
            {
                let tail = self.reserved_append_tail(*output).unwrap();
                let word = self.instruction(format!("load i64, ptr {tail}"));
                Value {
                    ty: Type::Int,
                    operand: word,
                    small_integer: true,
                }
            }
            Builtin::AppendInWindow(output) => {
                let window = self.append_window(*output);
                self.checked_status(format!(
                    "call i32 @append_in_window(ptr {window}, ptr {}, i64 {})",
                    args[0].value.operand, args[1].value.operand
                ));
                none()
            }
            Builtin::GetInAppendWindow(output, _)
            | Builtin::GetBoundedInAppendWindow { output, .. } => {
                let window = self.append_window(*output);
                let word = self.checked_int_word(format!(
                    "call i64 @get_in_append_window(ptr {window}, ptr {})",
                    args[0].value.operand
                ));
                if let Builtin::GetBoundedInAppendWindow { min, max, .. } = builtin {
                    self.line(format!("; inductive list tail {min}..={max}"));
                    let word = self.instruction(format!("or i64 {word}, 1"));
                    Value {
                        ty: Type::Int,
                        operand: word,
                        small_integer: true,
                    }
                } else {
                    self.unpack_word(word, Type::Int)
                }
            }
            Builtin::Append | Builtin::SetAdd => unreachable!("checked collection insertion"),
            Builtin::JoinBufferAppend => {
                self.checked_status(format!(
                    "call i32 @imre_join_buffer_append(ptr {}, ptr {})",
                    args[0].value.operand, args[1].value.operand
                ));
                self.release_operand(&args[1]);
                self.release_operand(&args[0]);
                return none();
            }
            Builtin::ListInsert => {
                let list = &args[0].value;
                let index = &args[1].value.operand;
                let item = &args[2].value;
                if list.ty == Type::ListInt {
                    self.checked_line(format!(
                        "call void @imre_list_insert(ptr {}, i64 {index}, i64 {})",
                        list.operand, item.operand
                    ));
                } else {
                    let word = self.word(item);
                    self.checked_line(format!(
                        "call void @imre_seq_insert(ptr {}, i64 {index}, i64 {word}, i32 {})",
                        list.operand,
                        representation_kind(item.ty, &self.module.types)
                    ));
                }
                none()
            }
            Builtin::StrListRemove => {
                self.void_call("imre_str_list_remove", &[&args[0].value, &args[1].value]);
                none()
            }
            Builtin::ListDeleteSlice => {
                let symbol = if args[0].value.ty == Type::ListInt {
                    "imre_list_delete_slice"
                } else {
                    "imre_seq_delete_slice"
                };
                let operands = args.iter().map(|arg| &arg.value).collect::<Vec<_>>();
                self.void_call(symbol, &operands);
                none()
            }
            Builtin::ListRemoveIndex { delete } => {
                let symbol = if args[0].value.ty == Type::ListInt {
                    "imre_list_remove_index"
                } else {
                    "imre_seq_remove_index"
                };
                let word = self.checked_instruction(format!(
                    "call i64 @{symbol}(ptr {}, i64 {}, i32 {})",
                    args[0].value.operand,
                    args[1].value.operand,
                    u8::from(*delete)
                ));
                self.unpack_word(word, returns)
            }
            Builtin::ListAssignSlice => {
                let symbol = if args[2].value.ty == Type::ListInt {
                    "imre_list_assign_slice"
                } else {
                    "imre_seq_assign_slice"
                };
                let operands = args.iter().map(|arg| &arg.value).collect::<Vec<_>>();
                self.void_call(symbol, &operands);
                none()
            }
            Builtin::ListClear | Builtin::ListReverse => {
                let symbol = match (builtin, args[0].value.ty) {
                    (Builtin::ListClear, Type::ListInt) => "imre_list_clear",
                    (Builtin::ListClear, _) => "imre_seq_clear",
                    (_, Type::ListInt) => "imre_list_reverse",
                    _ => "imre_seq_reverse",
                };
                self.void_call(symbol, &[&args[0].value]);
                none()
            }
            Builtin::Pop => {
                if args[0].value.ty == Type::ListInt {
                    self.runtime_call(&LIST_POP, [&args[0].value])
                } else {
                    let word = self.checked_instruction(format!(
                        "call i64 @imre_seq_pop(ptr {})",
                        args[0].value.operand
                    ));
                    self.unpack_word(word, returns)
                }
            }
            Builtin::SplitTextSource { .. } | Builtin::SplitIntSource(_) => {
                return self.own_operand(args.into_iter().next().unwrap());
            }
            Builtin::SplitTextLen | Builtin::SplitTextField(..) => {
                let ExprKind::Local(slot) = expressions[0].kind else {
                    unreachable!()
                };
                match builtin {
                    Builtin::SplitTextField(index, _) => Value {
                        ty: Type::Str,
                        operand: self.checked_pointer(format!("call ptr @imre_str_field_at(ptr {}, ptr %text_fields{slot}, i32 {index})", args[0].value.operand)),
                        small_integer: false,
                    },
                    _ => Value {
                        ty: Type::Int,
                        operand: self.instruction(format!("load i64, ptr %text_fields{slot}")),
                        small_integer: true,
                    },
                }
            }
            Builtin::SplitIntList { sep, strip, .. } => Value {
                ty: Type::ListInt,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_str_parse_int_list(ptr {}, i32 {sep}, i32 {})",
                    args[0].value.operand,
                    strip.map_or(-1, i32::from)
                )),
                small_integer: false,
            },
            Builtin::SplitIntCached(index, _) => {
                let ExprKind::Local(slot) = expressions[0].kind else {
                    unreachable!()
                };
                let ptr = self.instruction(format!(
                    "getelementptr inbounds i64, ptr %split_fields{slot}, i64 {index}"
                ));
                let word = self.instruction(format!("load i64, ptr {ptr}"));
                let ready = self.instruction(format!("icmp ne i64 {word}, 0"));
                let (before, slow, end) = (self.body.current.clone(), self.label(), self.label());
                self.branch(&ready, &end, &slow);
                self.start(&slow);
                let fallback = if self.line_slots[slot] {
                    let (data, len) = self.line_data(slot);
                    self.checked_instruction(format!(
                        "call i64 @imre_span_split_int_field(ptr {data}, i64 {len}, i32 {index})"
                    ))
                } else {
                    self.checked_instruction(format!(
                        "call i64 @imre_str_split_int_field(ptr {}, i32 {index})",
                        args[0].value.operand
                    ))
                };
                let after = self.body.current.clone();
                self.jump(&end);
                self.start(&end);
                Value {
                    ty: Type::Int,
                    operand: self.instruction(format!(
                        "phi i64 [{word}, %{before}], [{fallback}, %{after}]"
                    )),
                    small_integer: false,
                }
            }
            Builtin::SplitIntField(index, _) => {
                let operand = self.checked_instruction(format!(
                    "call i64 @imre_str_split_int_field(ptr {}, i32 {index})",
                    args[0].value.operand
                ));
                Value {
                    ty: Type::Int,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::Split => self.call("imre_str_split_whitespace", returns, &[&args[0].value]),
            Builtin::DecodeSplitLines => {
                self.call("imre_bytes_decode_splitlines", returns, &[&args[0].value])
            }
            Builtin::JoinedSplitLines => self.call(
                "imre_splitlines_joined_tail",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::SplitLines => self.call("imre_str_splitlines", returns, &[&args[0].value]),
            Builtin::GetCloseMatches => self.call(
                "imre_get_close_matches",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::Ndiff => self.call(
                "imre_ndiff_deferred",
                returns,
                &[&args[0].value, &args[1].value],
            ),
            Builtin::StringListCopy => self.call("imre_str_list_copy", returns, &[&args[0].value]),
            Builtin::StringListNonempty => {
                let found = self.checked_instruction(format!(
                    "call i32 @imre_str_list_nonempty(ptr {})",
                    args[0].value.operand
                ));
                Value {
                    ty: returns,
                    operand: self.instruction(format!("icmp ne i32 {found}, 0")),
                    small_integer: false,
                }
            }
            Builtin::CountAscii(keys) => self.count_ascii(keys, &args[0].value.operand, None),
            Builtin::JoinSetWords => Value {
                ty: returns,
                operand: self.checked_pointer(format!(
                    "call ptr @imre_join_set_words(ptr {}, ptr {}, ptr {}, ptr {})",
                    args[0].value.operand,
                    args[1].value.operand,
                    args[2].value.operand,
                    args.get(3).map_or("null", |v| v.value.operand.as_str()),
                )),
                small_integer: false,
            },
            Builtin::FilterCharacterSet(filter) => {
                let below = filter.below;
                let optional = matches!(returns, Type::Optional(_));
                let symbol = if optional {
                    "imre_filter_nonempty_character_set"
                } else {
                    "imre_filter_character_set"
                };
                let text = &args[0].value.operand;
                let keys = &args[1].value.operand;
                let call = format!("call ptr @{symbol}(ptr {text}, ptr {keys}, i32 {below})");
                let operand = if optional && let Some(table) = filter.ascii_table() {
                    let matcher =
                        character_filters::vector_matcher(self.output, &table, self.strings.len());
                    let table = self.byte_array(table);
                    self.output.local_helper(
                        "text_has_table_byte",
                        include_str!("llvm/text_has_table_byte.ll"),
                    );
                    let hit = self.instruction(format!(
                        "call i1 @text_has_table_byte(ptr {text}, ptr @{table}, ptr {matcher})"
                    ));
                    let unbound = self.instruction(format!("icmp eq ptr {keys}, null"));
                    let collect = self.instruction(format!("or i1 {hit}, {unbound}"));
                    let empty = self.body.current.clone();
                    let select = self.label();
                    let done = self.label();
                    self.branch(&collect, &select, &done);
                    self.start(&select);
                    let result = self.checked_instruction(call);
                    let selected = self.body.current.clone();
                    self.jump(&done);
                    self.start(&done);
                    self.instruction(format!("phi ptr [null, %{empty}], [{result}, %{selected}]"))
                } else {
                    self.checked_instruction(call)
                };
                let operand = if optional {
                    self.instruction(format!("ptrtoint ptr {operand} to i64"))
                } else {
                    operand
                };
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::StringListFilter(strip) => {
                let second =
                    self.instruction(format!("inttoptr i64 {} to ptr", args[2].value.operand));
                let exclude =
                    self.instruction(format!("inttoptr i64 {} to ptr", args[3].value.operand));
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_str_list_filter(ptr {}, ptr {}, ptr {second}, ptr {exclude}, i32 {strip})",
                    args[0].value.operand, args[1].value.operand
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::StringListSortSuffix(skip) => {
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_str_list_sorted_suffix(ptr {}, i32 {skip})",
                    args[0].value.operand
                ));
                Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                }
            }
            Builtin::RStrip => {
                let chars = if let Some(arg) = args.get(1) {
                    let word = self.word(&arg.value);
                    self.decode_word(word, Type::Str).operand
                } else {
                    "null".to_owned()
                };
                Value {
                    ty: Type::Str,
                    operand: self.instruction(format!(
                        "call ptr @imre_str_rstrip(ptr {}, ptr {chars})",
                        args[0].value.operand,
                    )),
                    small_integer: false,
                }
            }
            Builtin::IsNone => Value {
                ty: Type::Bool,
                operand: match args[0].value.ty {
                    Type::JsonRoot | Type::JsonValue => {
                        let bit = self.instruction(format!(
                            "call i32 @imre_json_null(ptr {})",
                            args[0].value.operand
                        ));
                        self.instruction(format!("icmp ne i32 {bit}, 0"))
                    }
                    Type::Optional(_) => {
                        self.instruction(format!("icmp eq i64 {}, 0", args[0].value.operand))
                    }
                    Type::None => "true".to_owned(),
                    Type::ObjectValue => {
                        let bit = self.instruction(format!(
                            "call i32 @imre_system_exit_code_equal(ptr {}, i32 0, i64 0)",
                            args[0].value.operand
                        ));
                        self.instruction(format!("icmp ne i32 {bit}, 0"))
                    }
                    _ => "false".to_owned(),
                },
                small_integer: false,
            },
            Builtin::StderrLine => {
                self.print_scalars(&args, None, true);
                none()
            }
            Builtin::Print
                if args.len() != 1
                    || matches!(
                        args[0].value.ty.word_kind(),
                        WordKind::Object | WordKind::Union
                    ) =>
            {
                self.print_scalars(&args, None, false);
                none()
            }
            Builtin::PrintEnd => {
                let (end, values) = args.split_last().unwrap();
                self.print_scalars(values, Some(&end.value.operand), false);
                none()
            }
            Builtin::Print => {
                match args[0].value.ty {
                    Type::Int => self.void_call("imre_print_int", &[&args[0].value]),
                    Type::Float => self.void_call("imre_print_float", &[&args[0].value]),
                    Type::Str | Type::StrLiteral(_) => {
                        self.void_call("imre_print_str", &[&args[0].value])
                    }
                    Type::Bytes => self.void_call("imre_print_bytes", &[&args[0].value]),
                    Type::Bool => {
                        let byte =
                            self.instruction(format!("zext i1 {} to i32", args[0].value.operand));
                        self.checked_line(format!("call void @imre_print_bool(i32 {byte})"));
                    }
                    Type::None => self.void_call("imre_print_none", &[]),
                    _ => unreachable!("print expects a scalar operand"),
                }
                none()
            }
        };
        for arg in &args {
            self.release_operand(arg);
        }
        for field in &probe_fields {
            self.release(field);
        }
        result
    }

    fn print_scalars(&mut self, args: &[Operand], end: Option<&str>, stderr: bool) {
        let kinds = self.byte_array(
            args.iter()
                .map(|arg| {
                    u8::try_from(representation_kind(arg.value.ty, &self.module.types))
                        .expect("checked print operands have non-nullable word kinds")
                })
                .collect(),
        );
        let words = self.argument_words(args);
        let size = args.len();
        self.checked_line(format!(
            "call void @imre_print_values(ptr @{kinds}, ptr {words}, i64 {size}, ptr {}, i32 {})",
            end.unwrap_or("null"),
            u8::from(stderr)
        ));
    }

    /// Store evaluated operands in their native word representations for a borrowed ABI call.
    fn argument_words(&mut self, args: &[Operand]) -> String {
        self.mapped_argument_words(args, |_, _, value| value)
    }

    fn mapped_argument_words(
        &mut self,
        args: &[Operand],
        mut map: impl FnMut(&mut Self, usize, String) -> String,
    ) -> String {
        let words = self.entry_alloca(format!("[{} x i64]", args.len()));
        for (i, arg) in args.iter().enumerate() {
            let word = self.word(&arg.value);
            let word = map(self, i, word);
            let slot = self.instruction(format!("getelementptr i64, ptr {words}, i64 {i}"));
            self.line(format!("store i64 {word}, ptr {slot}"));
        }
        words
    }

    /// Read-only lookups never take ownership of the key, even on a miss in a
    /// defaultdict. Keep the field owners across subsequent arguments and errors.
    fn tuple_probe(
        &mut self,
        ty: Type,
        fields: &[Expr],
        last_arg: bool,
        roots: &mut Vec<Value>,
    ) -> Operand {
        let scratch = self.entry_alloca(format!("[{} x i64]", fields.len() + 2));
        let layout = self.output.record_layout(ty);
        let payload = self.instruction(format!(
            "call ptr @imre_tuple_probe(ptr {scratch}, ptr @{layout})"
        ));
        let value = Value {
            ty,
            operand: payload,
            small_integer: false,
        };
        // An immediate probe of local snapshots executes only loads between the
        // first field and the lookup. Their slots keep every word alive.
        let borrow_locals = last_arg
            && fields
                .iter()
                .all(|field| matches!(field.kind, ExprKind::Local(_)));
        for (index, field) in fields.iter().enumerate() {
            let field = if borrow_locals {
                self.operand(field)
            } else {
                Operand {
                    value: self.expr(field),
                    ownership: Ownership::Owned,
                }
            };
            let pointer = self.field_pointer(&value, index);
            let word = self.word(&field.value);
            self.line(format!("store i64 {word}, ptr {pointer}"));
            if matches!(field.ownership, Ownership::Owned) {
                roots.push(field.value);
            }
        }
        Operand {
            value,
            ownership: Ownership::Borrowed,
        }
    }

    /// Uses word-sized scratch storage only on the successful lookup edge. A
    /// found nonoptional payload transfers into its nullable representation;
    /// existing optional/None storage stays flattened. On a miss, acquire
    /// the eager fallback or insert and return a fresh list for setdefault.
    fn dict_try_lookup(
        &mut self,
        function: &str,
        stored: Type,
        args: &[Operand],
        returns: Type,
        insert: Option<&Expr>,
    ) -> Value {
        let key = self.mapping_read_key(args[0].value.ty, &args[1].value);
        self.mapping_words = self.mapping_words.max(1);
        let dict = &args[0].value.operand;
        // Consecutive appends often group by an unchanged immutable key.
        // Keep one slot hint per setdefault site and validate it on each use.
        let call = if insert.is_some()
            && matches!(args[1].value.ty, Type::Tuple(_))
            && self
                .module
                .types
                .fields(args[1].value.ty)
                .is_some_and(|fields| {
                    TUPLE_PROBE_ARITY.contains(&fields.len())
                        && fields.iter().all(|ty| {
                            matches!(
                                ty,
                                Type::Bool | Type::Int | Type::Str | Type::Bytes | Type::None
                            )
                        })
                }) {
            let hint = self.body.name("%group_slot");
            self.body.entry_slot(&hint, "i64", Some("0"));
            format!(
                "call i32 @imre_dict_try_group(ptr {dict}, i64 {key}, ptr %mapping_key_word, ptr {hint})"
            )
        } else {
            format!("call i32 @{function}(ptr {dict}, i64 {key}, ptr %mapping_key_word)")
        };
        let byte = self.instruction(call);
        // An earlier defaultdict layer can allocate while resolving a later hit.
        if matches!(args[0].value.ty, Type::ChainMap(_)) {
            self.check_error();
        } else {
            self.check_key_comparison(args[1].value.ty);
        }
        let found = self.instruction(format!("icmp ne i32 {byte}, 0"));
        let (present, absent, end) = (self.label(), self.label(), self.label());
        self.branch(&found, &present, &absent);
        self.start(&present);
        let word = self.instruction("load i64, ptr %mapping_key_word");
        let value = self.unpack_word(word, stored);
        let value = if stored == returns {
            value
        } else {
            debug_assert!(matches!(returns, Type::Optional(_)));
            self.present(value, returns)
        };
        self.forget(&value);
        let present_end = self.body.current.clone();
        self.jump(&end);
        self.start(&absent);
        let default = if let Some(expr) = insert {
            let value = self.expr(expr);
            let word = self.word(&value);
            self.checked_status(format!(
                "call i32 @imre_dict_set(ptr {}, i64 {key}, i64 {word})",
                args[0].value.operand
            ));
            self.forget(&value);
            value.operand
        } else if let Some(default) = args.get(2) {
            debug_assert_eq!(default.value.ty, returns);
            self.retain(&default.value);
            default.value.operand.clone()
        } else {
            returns.initial().to_owned()
        };
        let absent_end = self.body.current.clone();
        self.jump(&end);
        self.start(&end);
        Value {
            ty: returns,
            operand: self.instruction(format!(
                "phi {} [ {}, %{present_end} ], [ {default}, %{absent_end} ]",
                returns.llvm(),
                value.operand
            )),
            small_integer: false,
        }
    }

    /// Pulls and publishes independently owned words only when a cursor advances.
    /// Exact string cursors return their word directly. Generic iterators use
    /// shared scratch slots for keys and values, including two-word mapping pulls.
    /// Exhaustion leaves the caller's output locals untouched.
    fn iter_next(
        &mut self,
        iterator: usize,
        key: usize,
        value: Option<usize>,
        ready: usize,
        kind: ir::IterNextKind,
    ) {
        let forward = self.forward_cursors.get(&iterator).cloned();
        debug_assert!(match self.locals[iterator] {
            Type::Str =>
                forward.is_some()
                    && matches!(
                        kind,
                        ir::IterNextKind::String
                            | ir::IterNextKind::CodePoint
                            | ir::IterNextKind::Utf8Byte
                    ),
            Type::Iterator | Type::Cursor(_) => forward.is_none(),
            _ => false,
        });
        debug_assert_eq!(self.locals[ready], Type::Bool);
        debug_assert_ne!(iterator, key);
        debug_assert_ne!(iterator, ready);
        debug_assert_ne!(key, ready);
        if let Some(value) = value {
            debug_assert_ne!(iterator, value);
            debug_assert_ne!(key, value);
            debug_assert_ne!(ready, value);
        }
        let iterator = self.borrow_slot(iterator);
        let (available, direct_key) = match kind {
            ir::IterNextKind::SplitField => {
                let field = self.instruction(format!(
                    "call i64 @imre_split_field_next(ptr {})",
                    iterator.operand
                ));
                // A null field can mean either exhaustion or an allocation error.
                let empty = self.instruction(format!("icmp eq i64 {field}, 0"));
                self.when(&empty, Self::check_error);
                (
                    self.instruction(format!("icmp ne i64 {field}, 0")),
                    Some(field),
                )
            }
            ir::IterNextKind::Generic => {
                self.mapping_words = self.mapping_words.max(1 + usize::from(value.is_some()));
                let value_output = if value.is_some() {
                    "%mapping_value_word"
                } else {
                    "null"
                };
                let byte = self.checked_instruction(format!(
                    "call i32 @imre_mapping_iter_next(ptr {}, ptr %mapping_key_word, ptr {value_output})",
                    iterator.operand
                ));
                (self.instruction(format!("icmp ne i32 {byte}, 0")), None)
            }
            ir::IterNextKind::String | ir::IterNextKind::CodePoint | ir::IterNextKind::Utf8Byte => {
                debug_assert!(value.is_none());
                let word = if let Some(ForwardCursor {
                    next: next_byte,
                    end,
                    scalars,
                    ..
                }) = forward
                {
                    debug_assert!(kind != ir::IterNextKind::String);
                    let raw = kind == ir::IterNextKind::Utf8Byte;
                    let end = self.instruction(format!("load ptr, ptr {end}"));
                    let decoded = if let Some(scalars) = scalars {
                        let first = self.instruction(format!("load ptr, ptr {}", scalars.first));
                        self.instruction(format!("icmp ne ptr {first}, null"))
                    } else {
                        "false".to_owned()
                    };
                    self.instruction(format!(
                        "call i64 @next_utf8_value(ptr {next_byte}, ptr {end}, i1 {raw}, i1 {decoded})"
                    ))
                } else {
                    let next = match kind {
                        ir::IterNextKind::String => "imre_str_iter_next_owned",
                        ir::IterNextKind::CodePoint => "imre_str_iter_next_codepoint",
                        _ => unreachable!("encoded-byte loops own a private forward cursor"),
                    };
                    self.instruction(format!("call i64 @{next}(ptr {})", iterator.operand))
                };
                (
                    self.instruction(format!("icmp ne i64 {word}, 0")),
                    Some(word),
                )
            }
        };
        let ready_value = Value {
            ty: Type::Bool,
            operand: available,
            small_integer: false,
        };
        self.store(ready, &ready_value);
        self.when(&ready_value.operand, |emitter| {
            let word = direct_key
                .unwrap_or_else(|| emitter.instruction("load i64, ptr %mapping_key_word"));
            let key_value = emitter.unpack_word(word, emitter.locals[key]);
            emitter.store(key, &key_value);
            if let Some(value) = value {
                let word = emitter.instruction("load i64, ptr %mapping_value_word");
                let value_result = emitter.unpack_word(word, emitter.locals[value]);
                emitter.store(value, &value_result);
            }
        });
    }

    /// Converts a typed value to the runtime's word representation without
    /// changing ownership. The slot's representation tag controls reclamation.
    fn check_key_comparison(&mut self, key: Type) {
        if matches!(key, Type::Tuple(_) | Type::VarTuple(_) | Type::Class(_)) {
            self.check_error();
        }
    }

    /// Map an equal integer to the stored enum tag. Zero cannot be an inserted member.
    fn enum_key_for_int(&mut self, mapping: Type, key: &Value) -> Option<String> {
        let (Type::IntEnum(class), _) = self.module.types.mapping(mapping)? else {
            return None;
        };
        if key.ty != Type::Int {
            return None;
        }
        let first = self.enum_tag(class, 0);
        let count = self.module.class_metadata[class].enum_members.len();
        Some(self.instruction(format!(
            "call i64 @imre_enum_find_int(i64 {}, i64 {first}, i64 {count})",
            key.operand
        )))
    }

    fn mapping_read_key(&mut self, mapping: Type, key: &Value) -> String {
        self.enum_key_for_int(mapping, key)
            .unwrap_or_else(|| self.key_word(key))
    }

    fn key_word(&mut self, value: &Value) -> String {
        if self.module.types.fallible_key(value.ty) {
            self.checked_line(format!(
                "call void @imre_prepare_record_key(ptr {})",
                value.operand
            ));
        }
        self.word(value)
    }

    /// Only is and id() consume these addresses. All storage and lifetime
    /// operations continue to use the original rooted record.
    fn identity_operand<'v>(&mut self, value: &'v Value) -> std::borrow::Cow<'v, Value> {
        if matches!(value.ty, Type::Cursor(_)) {
            std::borrow::Cow::Owned(Value {
                operand: self.instruction(format!(
                    "call ptr @imre_cursor_identity_address(ptr {})",
                    value.operand
                )),
                ..*value
            })
        } else if matches!(value.ty, Type::VarTuple(_))
            || self.module.types.is_plain_tuple(value.ty)
        {
            std::borrow::Cow::Owned(Value {
                operand: self.instruction(format!(
                    "call ptr @imre_tuple_identity_address(ptr {})",
                    value.operand
                )),
                ..*value
            })
        } else {
            std::borrow::Cow::Borrowed(value)
        }
    }

    fn word(&mut self, value: &Value) -> String {
        match value.ty.llvm_type() {
            LlvmType::I64 => value.operand.clone(),
            LlvmType::Double => {
                self.instruction(format!("bitcast double {} to i64", value.operand))
            }
            LlvmType::I1 => self.instruction(format!("zext i1 {} to i64", value.operand)),
            LlvmType::Ptr => self.instruction(format!("ptrtoint ptr {} to i64", value.operand)),
            LlvmType::I8 => "0".to_owned(),
        }
    }

    /// Reconstitutes the exact type established by the contract checker. Runtime
    /// getters transfer an owned reference before releasing their container borrow.
    fn unpack_word(&mut self, word: String, ty: Type) -> Value {
        let value = self.decode_word(word, ty);
        self.owned(value)
    }

    /// Changes only the compiler view of a word, leaving its ownership unchanged.
    fn decode_word(&mut self, word: String, ty: Type) -> Value {
        let operand = match ty.llvm_type() {
            LlvmType::I64 => word,
            LlvmType::Double => self.instruction(format!("bitcast i64 {word} to double")),
            LlvmType::I1 => self.instruction(format!("trunc i64 {word} to i1")),
            LlvmType::Ptr => self.instruction(format!("inttoptr i64 {word} to ptr")),
            LlvmType::I8 => "0".to_owned(),
        };
        Value {
            ty,
            operand,
            small_integer: false,
        }
    }

    /// Moves an owned payload into a nullable word. Canonical integers and live
    /// pointers never use zero; booleans reserve it by encoding False/True as 1/2.
    /// Floats preserve all binary64 patterns in a separately owned allocation.
    fn present(&mut self, value: Value, ty: Type) -> Value {
        debug_assert_eq!(self.module.types.payload(ty), Some(value.ty));
        if value.ty == Type::Float {
            return Value {
                ty,
                operand: self.instruction(format!(
                    "call i64 @imre_float_box(double {})",
                    value.operand
                )),
                small_integer: false,
            };
        }
        let word = self.word(&value);
        let operand = if value.ty.is_bool() {
            self.instruction(format!("add i64 {word}, 1"))
        } else {
            word
        };
        self.forget(&value);
        Value {
            ty,
            operand,
            small_integer: false,
        }
    }

    /// Move the payload out of an owned nullable word. A boxed float releases its box after the read.
    fn unwrap_optional(&mut self, receiver: &Expr, ty: Type) -> Value {
        let receiver = self.operand(receiver);
        if ty == Type::Float {
            let value = self.call("imre_float_unbox", Type::Float, &[&receiver.value]);
            self.release_operand(&receiver);
            return value;
        }
        let receiver = self.own_operand(receiver);
        self.forget(&receiver);
        let word = if ty.is_bool() {
            self.instruction(format!("sub i64 {}, 1", receiver.operand))
        } else {
            receiver.operand
        };
        self.decode_word(word, ty)
    }

    /// Keep resource arguments alive through __init__ and release them in reverse source order.
    fn construct_record(&mut self, ty: Type, initializer: usize, args: &CallArgs) -> Value {
        let mut values = self.call_operands(args);
        let object = self.record(ty);
        if !self.plain_native
            && let Type::Class(class) = ty
            && self.module.field_initializer(class, initializer, args)
        {
            for (field, &source) in args.order.iter().enumerate() {
                self.initialize_field(&object, field, &values[source]);
            }
            return object;
        }
        let mut inputs = vec![&object];
        inputs.extend(args.order.iter().map(|&index| &values[index].value));
        for input in &inputs {
            if self.resource_types.contains(&input.ty) {
                self.retain(input);
            }
        }
        self.user_call(initializer, Type::None, &inputs, false, args.site.fixed());
        if values
            .iter()
            .any(|arg| self.resource_types.contains(&arg.value.ty))
        {
            values.reverse();
        }
        for arg in &values {
            self.release_operand(arg);
        }
        object
    }

    /// The zeroed payload is safe to destroy before every initializer completes.
    /// The checked constructor cannot expose a partially initialized record.
    fn record(&mut self, ty: Type) -> Value {
        let layout = self.output.record_layout(ty);
        self.record_with_layout(ty, layout)
    }

    fn record_with_layout(&mut self, ty: Type, layout: String) -> Value {
        // A loop can produce many small, independently escaping ordinary tuples.
        // Batch only the layouts for which several records fit in one block.
        let operand = if !self.loops.is_empty()
            && matches!(ty, Type::Tuple(_))
            && self.module.types.tuple_origin(ty).is_none()
            && !self.module.types.recursive_tuple(ty)
            && self
                .module
                .types
                .fields(ty)
                .is_some_and(|fields| (1..=8).contains(&fields.len()))
        {
            self.checked_pointer(format!("call ptr @imre_tuple_batch_try_new(ptr @{layout})"))
        } else {
            self.allocate_record(ty, &layout)
        };
        let value = Value {
            ty,
            operand,
            small_integer: false,
        };
        self.owned(value)
    }

    /// Pass the exact payload size for records with no runtime-specific trailing fields.
    fn allocate_record(&mut self, ty: Type, layout: &str) -> String {
        let words = match ty {
            Type::Class(class) => {
                if self
                    .module
                    .class_metadata
                    .get(class)
                    .is_some_and(|c| !c.traced_slots.is_empty())
                {
                    // A compiler boundary with all live values still rooted.
                    self.line("call void @imre_record_collect_cycles(i1 false)");
                }
                self.module.class_fields[class].len()
                    + usize::from(
                        self.module
                            .class_metadata
                            .get(class)
                            .is_some_and(|m| m.toml_hash),
                    )
            }
            Type::Tuple(_)
                if self.module.types.is_plain_or_declared_tuple(ty)
                    || self.module.types.tuple_metadata(ty).is_none() =>
            {
                if self.module.types.recursive_tuple(ty) {
                    self.line("call void @imre_record_collect_cycles(i1 false)");
                }
                self.module.types.fields(ty).unwrap().len()
            }
            _ => {
                return self
                    .checked_pointer(format!("call ptr @imre_record_try_new(ptr @{layout})"));
            }
        };
        self.checked_pointer(format!(
            "call ptr @imre_record_try_new_sized(ptr @{layout}, i64 {words})"
        ))
    }

    fn checked_pointer(&mut self, instruction: impl AsRef<str>) -> String {
        let pointer = self.instruction(instruction);
        let failed = self.instruction(format!("icmp eq ptr {pointer}, null"));
        self.check_failed(&failed);
        pointer
    }

    /// An unaliased record local can reuse its allocation on the next iteration.
    /// Finish every RHS effect first, including rebinding the destination, and
    /// root each field across the remaining evaluations and all replacements.
    fn assign_loop_record(&mut self, slot: usize, fields: &[Expr]) {
        let fields: Vec<_> = fields.iter().map(|field| self.expr(field)).collect();
        let previous = self.borrow_slot(slot);
        let empty = self.instruction(format!("icmp eq ptr {}, null", previous.operand));
        let allocate = self.label();
        let cached = self.label();
        let write = self.label();
        self.branch(&empty, &allocate, &cached);
        self.start(&allocate);
        let layout = self.output.record_layout(previous.ty);
        let fresh = self.allocate_record(previous.ty, &layout);
        let allocated = self.body.current.clone();
        self.jump(&write);
        self.start(&cached);
        let replacement = self.checked_pointer(format!(
            "call ptr @imre_record_try_cached_result(ptr {})",
            previous.operand
        ));
        let reused = self.body.current.clone();
        self.jump(&write);
        self.start(&write);
        let record = Value {
            ty: previous.ty,
            operand: self.instruction(format!(
                "phi ptr [{fresh}, %{allocated}], [{replacement}, %{reused}]"
            )),
            small_integer: false,
        };
        for (index, field) in fields.iter().enumerate() {
            self.forget(field);
            self.replace_field(&record, index, field);
        }
        self.store(slot, &record);
    }

    fn field_pointer(&mut self, receiver: &Value, field: usize) -> String {
        let name = self.output.record_type(receiver.ty);
        self.instruction(format!(
            "getelementptr inbounds %{name}, ptr {}, i32 0, i32 {field}",
            receiver.operand
        ))
    }

    /// Reads a field without acquiring ownership. A not-yet-initialized field may
    /// be read only for replacement cleanup, whose ownership operation accepts zero.
    fn field_value(&mut self, pointer: &str, ty: Type) -> Value {
        let operand = self.instruction(format!("load {}, ptr {pointer}", storage_type(ty)));
        if matches!(storage_type(ty), "ptr" | "double") {
            Value {
                ty,
                operand,
                small_integer: false,
            }
        } else {
            self.decode_word(operand, ty)
        }
    }

    /// Exact layouts and complete initialization prove direct access safe. The
    /// acquired value remains alive if later evaluation replaces the source field.
    fn get_field(&mut self, receiver: &Value, field: usize, ty: Type) -> Value {
        let pointer = self.field_pointer(receiver, field);
        let mut value = self.field_value(&pointer, ty);
        value.small_integer = ty == Type::Int && self.ranges.small_field(receiver.ty, field);
        self.retain(&value);
        self.owned(value)
    }

    fn boxed_value(&mut self, value: &Value) -> Value {
        let kind = representation_kind(value.ty, &self.module.types);
        let word = self.word(value);
        Value {
            ty: Type::ObjectValue,
            operand: self.instruction(format!("call ptr @imre_box_value(i32 {kind}, i64 {word})")),
            small_integer: false,
        }
    }

    fn field_update_operand(&mut self, receiver: &Value, field: usize, rhs: &Expr) -> Operand {
        let Type::Class(class) = receiver.ty else {
            unreachable!()
        };
        let ty = self.module.class_fields[class][field];
        // A scalar or a non-reentrant exact length read cannot replace this
        // field. Other right-hand sides must own it across mutation and errors.
        let stable = read_only_integer(rhs)
            || matches!(&rhs.kind, ExprKind::Builtin(Builtin::Len, values)
                if matches!(values.as_slice(), [list] if matches!(list.ty, Type::ListInt | Type::List(_))
                    && (matches!(list.kind, ExprKind::Local(_))
                        || borrows::getters::selected(list, &self.module.functions).is_some())));
        if !self.plain_native && stable && ty == Type::Int {
            let pointer = self.field_pointer(receiver, field);
            Operand {
                value: self.field_value(&pointer, ty),
                ownership: Ownership::Borrowed,
            }
        } else {
            Operand {
                value: self.get_field(receiver, field, ty),
                ownership: Ownership::Owned,
            }
        }
    }

    /// Acquires before publishing and releases afterward, including self-aliasing
    /// replacement. Zero-initialized owning fields are valid cleanup sentinels.
    fn set_field(&mut self, receiver: &Value, field: usize, value: &Value) {
        if value.ty == Type::Int && self.ranges.small_field(receiver.ty, field) {
            let pointer = self.field_pointer(receiver, field);
            return self.write_field(&pointer, value);
        }
        self.retain(value);
        self.replace_field(receiver, field, value);
    }

    /// A fresh record has no previous owner to drop. On any later error,
    /// destruction of the partially filled record releases installed fields.
    /// The destination takes one owner. Transfer a temporary's existing
    /// owner or retain a borrowed alias before releasing the prior value.
    fn acquire_field_owner(&mut self, item: &Operand) {
        match item.ownership {
            Ownership::Borrowed => self.retain(&item.value),
            Ownership::Owned => self.forget(&item.value),
        }
    }

    fn initialize_field(&mut self, receiver: &Value, field: usize, item: &Operand) {
        if self.module.word_field(receiver.ty, field) {
            let word = self.decode_i64(&item.value);
            let slot = self.field_pointer(receiver, field);
            self.line(format!("store i64 {word}, ptr {slot}"));
            self.release_operand(item);
            return;
        }
        self.acquire_field_owner(item);
        let pointer = self.field_pointer(receiver, field);
        self.write_field(&pointer, &item.value);
    }

    fn write_field(&mut self, pointer: &str, value: &Value) {
        let operand = if matches!(storage_type(value.ty), "ptr" | "double") {
            value.operand.clone()
        } else {
            self.word(value)
        };
        self.line(format!(
            "store {} {operand}, ptr {pointer}",
            storage_type(value.ty)
        ));
    }

    /// Transfers an already-owned field and then releases the previous word.
    fn replace_field(&mut self, receiver: &Value, field: usize, value: &Value) {
        let pointer = self.field_pointer(receiver, field);
        if self.module.word_field(receiver.ty, field) {
            let word = self.decode_i64(value);
            self.line(format!("store i64 {word}, ptr {pointer}"));
            self.release(value);
            return;
        }
        // No old owner can be present if *all* writers, not just
        // the RHS of this assignment, store immediate integers. The
        // initialization sentinel and optional absence own nothing.
        if self.module.types.payload(value.ty).unwrap_or(value.ty) == Type::Int
            && self.ranges.small_field(receiver.ty, field)
        {
            return self.write_field(&pointer, value);
        }
        let old = self.field_value(&pointer, value.ty);
        self.write_field(&pointer, value);
        if matches!(old.ty, Type::Int | Type::IntLiteral(_)) {
            // This raw field word can still be the zero initialization sentinel.
            // It has not been registered as an owned canonical integer.
            self.void_call("release_int", &[&old]);
        } else {
            self.release(&old);
        }
    }

    /// The unconsumed UTF-8 bytes bound the number of successful scalar pulls.
    fn remaining_cursor_bytes(&mut self, cursor: &ForwardCursor) -> String {
        let next = self.instruction(format!("load ptr, ptr {}", cursor.next));
        let end = self.instruction(format!("load ptr, ptr {}", cursor.end));
        let next = self.instruction(format!("ptrtoint ptr {next} to i64"));
        let end = self.instruction(format!("ptrtoint ptr {end} to i64"));
        self.instruction(format!("sub i64 {end}, {next}"))
    }

    /// Returns the scalar holding the last initialized word of this exclusive window.
    fn reserved_append_tail(&self, output: usize) -> Option<&str> {
        let (root, tail) = self.reserved_append_window.as_ref()?;
        (*root == output).then_some(tail)
    }

    /// Keeps one native append window per guarded destination in this activation.
    fn append_window(&mut self, output: usize) -> String {
        if let Some(window) = self.append_windows.get(&output) {
            return window.clone();
        }
        let window = self.entry_alloca("[3 x ptr]");
        self.append_windows.insert(output, window.clone());
        self.uses_append_windows = true;
        window
    }

    /// The scoped extend receiver borrows the same span as its private owner.
    fn byte_output_window(&self, expr: &Expr) -> Option<usize> {
        let ExprKind::Local(slot) = expr.kind else {
            return None;
        };
        self.byte_output_owners.get(slot).copied().flatten()
    }

    /// Append one or two rooted integer words, preserving the allocation error edge.
    fn append_private_bytes(
        &mut self,
        window: usize,
        output: &Value,
        a: &Value,
        b: Option<&Value>,
    ) {
        let count = if b.is_some() { 2 } else { 1 };
        let b = b.map_or("1", |value| &value.operand);
        self.checked_status(format!(
            "call i32 @append_private_bytes(ptr %byte_window{window}, ptr {}, i64 {}, i64 {b}, i64 {count})",
            output.operand, a.operand
        ));
    }

    /// Ordinary word lists take ownership on success. Inline rows copy their fields instead.
    fn append_takes_owner(&self, list: Type, item: Type) -> bool {
        matches!(list, Type::List(_))
            && match item {
                Type::Tuple(_) | Type::List(_) | Type::ListInt | Type::Calendar(_) => true,
                Type::Str => self.module.types.element(list) == Some(Type::Str),
                Type::Class(class) => {
                    self.module.types.element(list) == Some(item)
                        && !self.module.types.is_value_struct(item)
                        && self.module.types.concrete_subclasses(class).is_empty()
                }
                _ => false,
            }
    }

    /// Append the rooted operand, transferring its owner only after the write succeeds.
    fn append(&mut self, list: &Value, item: &Operand) {
        let value = &item.value;
        if list.ty == Type::ByteOutput {
            self.runtime_call(&BYTE_OUTPUT_APPEND, [list, value]);
        } else if list.ty == Type::ListInt {
            if !value.small_integer && matches!(item.ownership, Ownership::Owned) {
                self.runtime_call(&LIST_APPEND_OWNED, [list, value]);
                self.forget(value);
                return;
            }
            self.runtime_call(&LIST_APPEND, [list, value]);
        } else {
            let take = matches!(item.ownership, Ownership::Owned)
                && self.append_takes_owner(list.ty, value.ty);
            let symbol = if take {
                "imre_seq_append_owned"
            } else {
                "imre_seq_append"
            };
            let word = self.word(value);
            self.checked_status(format!(
                "call i32 @{symbol}(ptr {}, i64 {word}, i32 {})",
                list.operand,
                representation_kind(value.ty, &self.module.types)
            ));
            if take {
                self.forget(value);
                return;
            }
        }
        self.release_operand(item);
    }

    /// Passes a rooted canonical int/str/bytes key without index decoding. The runtime
    /// acquires a newly stored element and drops removed owners before returning;
    /// the caller keeps both operands rooted throughout either operation.
    fn set_member(&mut self, set: &Value, value: &Value, insert: bool) {
        debug_assert!(matches!(set.ty, Type::Set(_)));
        debug_assert!(self.module.types.table_key(value.ty));
        let word = self.key_word(value);
        let operation = if insert { "add" } else { "discard" };
        self.line(format!(
            "call void @imre_set_{operation}(ptr {}, i64 {word})",
            set.operand
        ));
        if insert {
            self.check_error();
        } else {
            self.check_key_comparison(value.ty);
        }
    }

    fn nonnegative_index(&self, expression: &Expr) -> bool {
        self.ranges
            .integer(expression)
            .is_some_and(|range| range.min >= 0)
    }

    fn int_item_operation(&self, table: Type, key: Type, op: Binary) -> Option<u32> {
        if !matches!(table, Type::Dict(_))
            || !matches!(key, Type::Str | Type::Int | Type::Bytes | Type::Bool)
            || self.module.types.mapping(table) != Some((key, Type::Int))
        {
            return None;
        }
        match op {
            Binary::Add => Some(0),
            Binary::Subtract => Some(1),
            _ => None,
        }
    }

    /// Combine the lookup and store only when the RHS cannot raise or change the entry.
    fn accumulate_int_item(&mut self, table: &Value, key: &Value, op: Binary, rhs: &Expr) -> bool {
        if table.ty == Type::ListInt && op == Binary::Add && rhs.ty == Type::Int {
            // The receiver and index have already been evaluated. A bound local
            // stays rooted through this call and a tagged literal cannot raise.
            let delta = if let ExprKind::Local(slot) = rhs.kind {
                self.borrow_slot(slot)
            } else if let Some(value) = rhs.tagged_integer_literal() {
                small(value)
            } else {
                return false;
            };
            self.runtime_call(&LIST_ADD_AT, [table, key, &delta]);
            return true;
        }
        let Some(operation) = self.int_item_operation(table.ty, key.ty, op) else {
            return false;
        };
        let pure_rhs = self.inert_integer_arithmetic(rhs)
            || matches!(rhs.kind, ExprKind::Local(_))
            || rhs.tagged_integer_literal().is_some()
            || matches!(&rhs.kind, ExprKind::Field(parent, _) if matches!(parent.kind, ExprKind::Local(_)) && matches!(parent.ty, Type::Class(_)));
        if rhs.ty != Type::Int || !pure_rhs {
            return false;
        }
        let right = self.operand(rhs);
        let key = self.key_word(key);
        self.checked_line(format!(
            "call void @imre_dict_accumulate_int(ptr {}, i64 {key}, i64 {}, i32 {operation})",
            table.operand, right.value.operand
        ));
        self.release_operand(&right);
        true
    }

    /// Fuse d[k] = d.get(k, default) +/- delta. Bare locals are definitely
    /// bound (guarded reads have a different IR shape). Neither operand can
    /// raise or change the lookup, so the later target reads are redundant.
    fn accumulate_default_item(&mut self, table: &Expr, key: &Expr, value: &Expr) -> bool {
        let Some((op, default, delta)) =
            crate::integer_updates::dictionary_operands(table, key, value)
        else {
            return false;
        };
        let Some(operation) = self.int_item_operation(table.ty, key.ty, op) else {
            return false;
        };
        let table = self.operand(table);
        let key = self.operand(key);
        let default = self.operand(default);
        let delta = self.operand(delta);
        let word = self.key_word(&key.value);
        self.checked_line(format!(
            "call void @imre_dict_accumulate_default(ptr {}, i64 {word}, i64 {}, i64 {}, i32 {operation})",
            table.value.operand, default.value.operand, delta.value.operand
        ));
        self.release_operand(&delta);
        self.release_operand(&default);
        self.release_operand(&key);
        self.release_operand(&table);
        true
    }

    /// Fuses a copy only within the same rooted list local. Both index reads
    /// must be immediate literals or stable locals, so evaluating the target
    /// index before the runtime's source bounds check cannot introduce effects
    /// or failures. The runtime checks and clones the source before validating
    /// and replacing the destination, preserving self-copy and BigInt owners.
    fn copy_item(&mut self, receiver: &Expr, index: &Expr, value: &Expr) -> bool {
        let ExprKind::Local(target) = &receiver.kind else {
            return false;
        };
        if receiver.ty != Type::ListInt || value.ty != Type::Int {
            return false;
        }
        let ExprKind::Builtin(Builtin::ListGet(origin), args) = &value.kind else {
            return false;
        };
        let [source_receiver, source] = args.as_slice() else {
            return false;
        };
        if source_receiver.ty != Type::ListInt
            || !matches!(&source_receiver.kind, ExprKind::Local(slot) if slot == target)
            || ![source, index].into_iter().all(|expression| {
                expression.ty == Type::Int
                    && matches!(expression.kind, ExprKind::Local(_) | ExprKind::Int(_))
                    && self.nonnegative_index(expression)
            })
        {
            return false;
        }
        let list = self.operand(source_receiver);
        let source = self.operand(source);
        let destination = self.operand(index);
        let origin = origin
            .as_deref()
            .map(|site| CheckedFaultOrigin::CopySource {
                site: site.clone(),
                list: list.value.operand.clone(),
                index: source.value.operand.clone(),
            });
        let parent = std::mem::replace(&mut self.fault_origin, origin);
        if !self.int_buffer_copy(*target, &list.value, &source.value, &destination.value) {
            let from = self.native_index(&source.value);
            let to = self.native_index(&destination.value);
            self.runtime_call(&LIST_COPY_INDEX, [&list.value, &to, &from]);
        }
        self.fault_origin = parent;
        self.release_operand(&destination);
        self.release_operand(&source);
        self.release_operand(&list);
        true
    }

    fn check_deque_method_index(&mut self, index: &Value, method: bool) {
        if method {
            self.checked_line(format!(
                "call void @imre_deque_check_method_index(i64 {})",
                index.operand
            ));
        }
    }

    /// A proved nonnegative immediate can cross the specialized ABI as an
    /// exact native index. Its separate current-size check is retained unless
    /// the caller also carries the canonical loop's relational bounds proof.
    fn index_word(&mut self, index: &Value, nonnegative: bool) -> String {
        if nonnegative {
            debug_assert!(index.small_integer);
            // The range proof fixes the tag and sign bits too. Publish them so
            // LLVM can eliminate loop-carried integer ownership checks.
            let tag = self.instruction(format!("and i64 {}, {}", index.operand, i64::MIN | 1));
            let canonical = self.instruction(format!("icmp eq i64 {tag}, 1"));
            self.line(format!("call void @llvm.assume(i1 {canonical})"));
            self.instruction(format!("lshr i64 {}, 1", index.operand))
        } else {
            index.operand.clone()
        }
    }

    /// Each fixed tuple field occupies one word. Both callers have checked the offset.
    fn indexed_tuple_field(&mut self, receiver: &Value, offset: &str, ty: Type) -> Value {
        let pointer = self.instruction(format!(
            "getelementptr inbounds i64, ptr {}, i64 {offset}",
            receiver.operand
        ));
        self.field_value(&pointer, ty)
    }

    /// Read the indexed value using the receiver's checked storage.
    fn get_item(
        &mut self,
        table: &Value,
        index: &Value,
        returns: Type,
        nonnegative: bool,
    ) -> Value {
        match table.ty {
            Type::Tuple(_) => {
                let len = self.module.types.fields(table.ty).unwrap().len();
                let offset = self.checked_instruction(format!(
                    "call i64 @imre_tuple_index(i64 {}, i64 {len})",
                    index.operand
                ));
                let selected = self.indexed_tuple_field(table, &offset, returns);
                self.retain(&selected);
                selected
            }
            Type::VarTuple(_) => {
                let word = self.checked_instruction(format!(
                    "call i64 @imre_tuple_get(ptr {}, i64 {})",
                    table.operand, index.operand
                ));
                self.unpack_word(word, returns)
            }
            Type::Str if returns == Type::Int => Value {
                ty: Type::Int,
                operand: self.checked_int_word(format!(
                    "call i64 @imre_str_get_codepoint(ptr {}, i64 {})",
                    table.operand, index.operand
                )),
                small_integer: true,
            },
            Type::Str => self.call("imre_str_get", Type::Str, &[table, index]),
            Type::Bytes | Type::ByteArray => {
                // Successful bytes are canonical tagged integers in 1..=511;
                // zero uniquely signals failure, so no pending-state poll is needed.
                let index = self.index_word(index, nonnegative && table.ty == Type::Bytes);
                let function = if table.ty == Type::ByteArray {
                    "imre_bytearray_get"
                } else if nonnegative {
                    "imre_bytes_get_index"
                } else {
                    "imre_bytes_get"
                };
                let operand = self.instruction(format!(
                    "call i64 @{function}(ptr {}, i64 {index})",
                    table.operand
                ));
                let failed = self.instruction(format!("icmp eq i64 {operand}, 0"));
                self.check_failed(&failed);
                let bounded = self.instruction(format!("icmp ule i64 {operand}, 511"));
                self.line(format!("call void @llvm.assume(i1 {bounded})"));
                Value {
                    ty: Type::Int,
                    operand,
                    small_integer: true,
                }
            }
            Type::Deque(_) => {
                let word = self.checked_instruction(format!(
                    "call i64 @imre_deque_get(ptr {}, i64 {})",
                    table.operand, index.operand
                ));
                self.unpack_word(word, returns)
            }
            Type::Dict(_) => {
                if let Some(tag) = self.enum_key_for_int(table.ty, index) {
                    let word = self.checked_instruction(format!(
                        "call i64 @imre_dict_get_enum_int(ptr {}, i64 {tag}, i64 {})",
                        table.operand, index.operand
                    ));
                    return self.unpack_word(word, returns);
                }
                let key = self.key_word(index);
                let lookup = format!("call i64 @imre_dict_get(ptr {}, i64 {key})", table.operand);
                // A missing Counter key returns immediate zero. Default-list
                // factories insert a new entry and can fail to reserve it.
                let word = if self.module.types.is_counter(table.ty) {
                    self.instruction(lookup)
                } else if returns == Type::Int {
                    self.checked_int_word(lookup)
                } else {
                    self.checked_instruction(lookup)
                };
                self.unpack_word(word, returns)
            }
            Type::ListInt => {
                if nonnegative {
                    let index = self.native_index(index);
                    self.runtime_call(&LIST_GET_INDEX, [table, &index])
                } else {
                    self.runtime_call(&LIST_GET, [table, index])
                }
            }
            _ => {
                let suffix = if nonnegative { "_index" } else { "" };
                let index = self.index_word(index, nonnegative);
                let word = self.checked_instruction(format!(
                    "call i64 @imre_seq_get{suffix}(ptr {}, i64 {index})",
                    table.operand
                ));
                self.unpack_word(word, returns)
            }
        }
    }

    fn set_item(&mut self, list: &Value, index: &Value, value: &Value, nonnegative: bool) {
        if matches!(list.ty, Type::Deque(_)) {
            let word = self.word(value);
            self.checked_line(format!(
                "call void @imre_deque_set(ptr {}, i64 {}, i64 {word})",
                list.operand, index.operand
            ));
            return;
        }
        if matches!(list.ty, Type::Dict(_)) {
            let key = self.key_word(index);
            let word = self.word(value);
            self.checked_status(format!(
                "call i32 @imre_dict_set(ptr {}, i64 {key}, i64 {word})",
                list.operand
            ));
            return;
        }
        if list.ty == Type::ListInt {
            if nonnegative {
                let index = self.native_index(index);
                self.runtime_call(&LIST_SET_INDEX, [list, &index, value]);
            } else {
                self.runtime_call(&LIST_SET, [list, index, value]);
            }
        } else {
            let suffix = if nonnegative { "_index" } else { "" };
            let index = self.index_word(index, nonnegative);
            let word = self.word(value);
            self.checked_line(format!(
                "call void @imre_seq_set{suffix}(ptr {}, i64 {index}, i64 {word}, i32 {})",
                list.operand,
                representation_kind(value.ty, &self.module.types)
            ));
        }
    }
}

/// Evaluating these expressions cannot rebind a local or mutate a record.
/// Only local-rooted projections borrow; literals keep their usual ownership.
fn read_only_field_operand(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::Local(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::None
        | ExprKind::Int(_) => true,
        ExprKind::Field(receiver, _) => read_only_field_operand(receiver),
        ExprKind::Unwrap(inner) => {
            matches!(inner.kind, ExprKind::Local(_))
                && !matches!(expression.ty, Type::Bool | Type::Float)
        }
        _ => false,
    }
}

/// Both readiness representations have a single success path with
/// no effects. Exclude other scopes, including cleanups that could
/// invalidate a borrow. This certifies effects only, not the physical
/// type or ownership of the result.
fn read_only_guarded_field(expression: &Expr) -> bool {
    let ExprKind::Scope { body, value, clear } = &expression.kind else {
        return false;
    };
    let [Statement::If(flag, yes, no)] = body.as_slice() else {
        return false;
    };
    if !clear.is_empty()
        || !yes.is_empty()
        || flag.ty != Type::Bool
        || value.ty != expression.ty
        || !matches!(value.ty, Type::Int | Type::Class(_))
        || !matches!(no.as_slice(), [Statement::Raise(Some(raised))]
            if raised.cause.is_none()
                && matches!(&raised.exception.kind, ExprKind::Exception {message: Some(message), ..}
                    if matches!(message.kind, ExprKind::Str(_))))
    {
        return false;
    }
    let direct = |e: &Expr| {
        matches!(e.stored_field(), Some((owner, _))
            if matches!(owner.kind, ExprKind::Local(_)) && matches!(owner.ty, Type::Class(_)))
    };
    if direct(flag) {
        return direct(value);
    }
    value.ty == Type::Int
        && matches!((&flag.kind, &value.kind), (ExprKind::Unary(UnaryOp::Not, test), ExprKind::Unwrap(payload))
            if matches!(&test.kind, ExprKind::Builtin(Builtin::IsNone, args)
                if matches!(args.as_slice(), [raw] if direct(raw))) && direct(payload))
}

/// Evaluation cannot mutate a list, rebind a global or invoke user code.
/// Allocation, arithmetic errors and bounds checks stay in their original order.
fn read_only_integer(expression: &Expr) -> bool {
    if expression.ty != Type::Int {
        return false;
    }
    match &expression.kind {
        ExprKind::Int(_)
        | ExprKind::Local(_)
        | ExprKind::Builtin(Builtin::GlobalGet(_) | Builtin::MutableGlobalGet(_), _) => true,
        ExprKind::Field(..) => read_only_field_operand(expression),
        ExprKind::Builtin(Builtin::WordField(_), args) => {
            matches!(args.as_slice(), [owner] if read_only_field_operand(owner))
        }
        ExprKind::Scope { .. } => read_only_guarded_field(expression),
        // Exact integer operators cannot dispatch user code, including bitwise
        // expressions commonly used to mask an index.
        ExprKind::Binary(_, left, right, ..) => read_only_integer(left) && read_only_integer(right),
        ExprKind::Unary(_, value) => read_only_integer(value),
        ExprKind::Builtin(Builtin::ListGet(_), args) => {
            matches!(args.as_slice(), [receiver, index]
                if receiver.ty == Type::ListInt
                    && read_only_field_operand(receiver)
                    && read_only_integer(index))
        }
        _ => false,
    }
}

// Keep literals that fit in CompactString's three inline words on the raw append path.
const INLINE_CONCAT_LITERAL: usize = 3 * size_of::<usize>();

/// Flattens only exact string additions, preserving both source nesting shapes'
/// leaf order without evaluating through calls or other expression boundaries.
fn concat_leaves<'e>(emitter: &Emitter<'_, '_>, expression: &'e Expr) -> Vec<&'e Expr> {
    fn visit<'a>(emitter: &Emitter<'_, '_>, expression: &'a Expr, output: &mut Vec<&'a Expr>) {
        if let ExprKind::Builtin(Builtin::FormatJoin, parts) = &expression.kind {
            output.extend(parts);
        } else if let Some((left, right)) = expression.string_addends() {
            // A completed left addition can raise before the right operand runs.
            // An in-bounds ASCII lookup with an already evaluated index is
            // also an immutable read. The range proof alone does not establish
            // that evaluating an arbitrary index expression is effect-free.
            let bounded_read = matches!(&right.kind,
                ExprKind::Builtin(Builtin::StringGet, args)
                    if matches!(args[1].kind, ExprKind::Local(_) | ExprKind::Int(_))
                        && emitter.ascii_index_literal(right).is_some());
            // Every exact float has a bounded representation. A bare local
            // requires no checked subscription or user code to produce it.
            let local_float = matches!(&right.kind, ExprKind::Builtin(Builtin::Str(_), args)
                if matches!(args.as_slice(), [Expr { ty: Type::Float, kind: ExprKind::Local(_), .. }]));
            if matches!(
                right.kind,
                ExprKind::Str(_) | ExprKind::Local(_) | ExprKind::Builtin(Builtin::GlobalGet(_), _)
            ) || bounded_read
                || local_float
            {
                visit(emitter, left, output);
            } else {
                output.push(left);
            }
            visit(emitter, right, output);
        } else {
            debug_assert_eq!(expression.ty, Type::Str);
            output.push(expression);
        }
    }

    let mut result = Vec::new();
    visit(emitter, expression, &mut result);
    result
}

/// Small integers with these formats always fit the 40-byte conversion scratch.
fn integer_string_argument(expression: &Expr) -> Option<(&Builtin, &Expr)> {
    if let ExprKind::Builtin(op, args) = &expression.kind
        && matches!(
            op,
            Builtin::Str(_) | Builtin::HexFormat { width: 0..=40, .. }
        )
        && let [value] = args.as_slice()
        && value.ty == Type::Int
    {
        Some((op, value))
    } else {
        None
    }
}

/// Selects a concrete iterator constructor without inspecting a dynamic Python object.
fn iterable_mode(ty: Type) -> u32 {
    match ty {
        Type::Cursor(_) => 0,
        Type::Str | Type::StrLiteral(_) => 1,
        Type::Bytes => 2,
        Type::ListInt => 3,
        Type::List(_) => 4,
        Type::Tuple(_) | Type::VarTuple(_) => 5,
        Type::Dict(_) => 6,
        Type::Set(_) => 7,
        Type::ObjectValue => 8,
        _ => unreachable!("checked iterable"),
    }
}

/// Nullable words carry their payload's kind. Bare callbacks use the function descriptor.
fn representation_kind(ty: Type, types: &Types) -> u32 {
    match ty {
        Type::Optional(_) => {
            WordKind::Nullable as u32 | representation_kind(types.payload(ty).unwrap(), types)
        }
        Type::Callable(_) if types.is_plain_callback(ty) => WordKind::Function as u32,
        _ => ty.word_kind() as u32,
    }
}

/// The frame emitted in the checked function body also counts indirect calls into it.
fn function_source_frame<'a>(
    module: &'a Module,
    repr_methods: &HashSet<usize>,
    id: usize,
) -> Option<&'a ir::SourceFrame> {
    module
        .source_frames
        .get(id)
        .and_then(Option::as_ref)
        .or_else(|| {
            repr_methods
                .contains(&id)
                .then_some(&ir::SourceFrame::Depth)
        })
}

fn record_name(ty: Type) -> String {
    match ty {
        Type::Range => "range_record".to_owned(),
        Type::SysImplementation => "sys_implementation_record".to_owned(),
        Type::Class(id) => format!("class_{id}"),
        Type::Tuple(id) => format!("tuple_{id}"),
        Type::ModuleSpec(id) => format!("module_spec_{id}"),
        Type::Callable(_) | Type::FunctionValue => "callable".to_owned(),
        Type::CompletedProcess(c, None) if c == crate::ir::ProcessCapture::TEXT => {
            "completed_process".to_owned()
        }
        Type::CompletedProcess(c, Some(id)) => {
            format!("{}_args_{id}", record_name(Type::CompletedProcess(c, None)))
        }
        Type::CompletedProcess(c, None) => format!(
            "completed_process_{}{}{}",
            u8::from(c.text),
            u8::from(c.stdout),
            u8::from(c.stderr)
        ),
        _ => unreachable!("only fixed record types have layout names"),
    }
}

/// All fields occupy one aligned word. Pointers and doubles retain their LLVM
/// types; booleans/None use word storage so descriptor offsets stay uniform
/// within the runtime's existing 64-bit ABI.
fn storage_type(ty: Type) -> &'static str {
    match ty.llvm_type() {
        LlvmType::Ptr => "ptr",
        LlvmType::Double => "double",
        LlvmType::I1 | LlvmType::I8 | LlvmType::I64 => "i64",
    }
}

/// Emits concrete field layouts and static destruction descriptors. No per-field
/// runtime tag or presence bitmap is needed: owning fields reserve zero until
/// initialization, and their exact kinds are shared by every instance.
fn record_layouts(
    module: &Module,
    output: &mut Output<'_>,
    resource_types: &HashSet<Type>,
    repr_methods: &HashSet<usize>,
) {
    // All record descriptors live in the entry unit, including references to
    // checked formatters defined in other source modules.
    output.current = output.entry;
    let mut records: Vec<_> = std::mem::take(&mut output.record_types)
        .into_iter()
        .map(|(ty, descriptor)| (record_name(ty), ty, descriptor))
        .collect();
    records.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (name, ty, descriptor) in records {
        let fields = match ty {
            Type::Class(id) => module.class_fields[id].clone(),
            Type::Tuple(_) => module.types.fields(ty).unwrap(),
            Type::ModuleSpec(id) => module.types.module_spec_fields(id),
            Type::Range => vec![Type::Int; 3],
            Type::SysImplementation => crate::version::implementation_fields(&module.types),
            Type::CompletedProcess(capture, cmd) => vec![
                module.types.completed_command(cmd),
                Type::Int,
                capture.stream(true),
                capture.stream(false),
            ],
            Type::Callable(_) | Type::FunctionValue => continue, // Callable adapters define this shared layout.
            _ => unreachable!("only fixed records have named LLVM types"),
        };
        // Every field is one 64-bit runtime Word. Pointer fields are loaded and
        // stored as `ptr` through this slot, but the layout type stays `i64` so
        // 32-bit targets (wasm32) keep the runtime's 8-byte stride instead of
        // packing consecutive 4-byte pointers.
        let storage = vec!["i64"; fields.len()].join(", ");
        writeln!(output.common(), "%{name} = type {{ {storage} }}").unwrap();
        if !descriptor {
            continue;
        }
        let extra = module.types.time_attributes(ty);
        let kind_count = fields.len() + extra.map_or(0, |tail| tail.len());
        let kinds = fields
            .iter()
            .copied()
            .chain(extra.into_iter().flatten())
            .enumerate()
            .map(|(index, field)| {
                let kind = if module.word_field(ty, index) {
                    WordKind::SIGNED_FIELD
                } else {
                    representation_kind(field, &module.types)
                };
                format!("i32 {kind}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        let count = fields.len();
        writeln!(
            output.entry_buffer(),
            "@kinds_{name} = private unnamed_addr constant [{kind_count} x i32] [{kinds}]"
        )
        .unwrap();
        let semantics = records::semantics(
            module,
            ty,
            &fields,
            &name,
            output,
            resource_types,
            repr_methods,
        );
        writeln!(
            output.global(
                output.entry,
                &format!("layout_{name}"),
                "constant",
                "{ i64, ptr, ptr }"
            ),
            "{{ i64 {count}, ptr @kinds_{name}, ptr {semantics} }}"
        )
        .unwrap();
    }
}

impl Compare {
    fn signed_predicate(self) -> &'static str {
        match self {
            Self::Equal => "eq",
            Self::NotEqual => "ne",
            Self::Less => "slt",
            Self::LessEqual => "sle",
            Self::Greater => "sgt",
            Self::GreaterEqual => "sge",
        }
    }
}

/// Match the runtime's two inline formats. Only odd words can be
/// decoded by an arithmetic shift of one. The upper half of the
/// nonnegative i64 domain carries bit 62 implicitly in the 10 tag.
fn inline_literal(text: &str) -> Option<Value> {
    let value = text.parse::<i64>().ok()?;
    if crate::ir::tagged_integer(value).is_some() {
        return Some(small(value));
    }
    (value > 0).then(|| Value {
        ty: Type::Int,
        operand: (((value as u64) << 2) | 2).to_string(),
        small_integer: false,
    })
}

fn small(value: i64) -> Value {
    Value {
        ty: Type::Int,
        operand: (((value as u64) << 1) | 1).to_string(),
        small_integer: true,
    }
}

fn none() -> Value {
    Value {
        ty: Type::None,
        operand: "0".to_owned(),
        small_integer: false,
    }
}

// Use i32 for runtime flags and status codes. Narrow C integers require different
// extension attributes on Apple ARM64 and Linux ARM64, even for the same Rust type.
// Declare every runtime entry here, including those used by optional templates,
// so tests/runtime_abi.py can check the full interface from one emitted module.
fn write_declarations(output: &mut String) {
    for op in imre_ast::python_ast::AstOp::ALL {
        writeln!(
            output,
            "declare i64 @{}(i64, i64, i64, i64, i64)",
            op.symbol()
        )
        .unwrap();
    }
    for op in crate::ir::DocumentOp::ALL {
        writeln!(output, "declare i64 @{}(i64, i64, i64)", op.symbol()).unwrap();
    }
    output.push_str(
        r#"
declare void @imre_on_call_stack(ptr, ptr)
declare i64 @imre_union_from_class(i64)
declare i64 @imre_union_into_class(i64)
declare i64 @imre_union_into_int_list(i64)
declare ptr @imre_str_percent_tuple(ptr, ptr)
declare ptr @imre_format_scalar(i32, i64, ptr)
declare ptr @imre_format_object(i32, i64, ptr)
declare i1 @imre_extension_enter()
declare void @imre_extension_import(ptr)
declare void @imre_extension_clear()
declare ptr @imre_extension_callback(i64)
declare ptr @imre_extension_integer(i64)
declare void @imre_py_decref(ptr)
declare i64 @imre_extension_invoke(ptr, ptr, ptr)
declare void @imre_byte_output_reserve_window(ptr, i64, i64, i64, i64, ptr)
declare i32 @imre_byte_output_grow_window(ptr, i64, i64, i64, ptr)
declare ptr @imre_byte_output_finish_window(ptr, ptr)
declare i32 @imre_list_try_open_append_window(ptr, i64, ptr)
declare i32 @imre_list_append_open_window(ptr, i64, ptr)
declare i64 @imre_list_tail_open_window(ptr, ptr)
declare void @imre_list_commit_append_window(ptr)
declare ptr @imre_run_config(ptr, i32, i64, i64, i32, i32, i1, ptr)
declare ptr @imre_async_coroutine(ptr, ptr, i32)
declare ptr @imre_exit_stack_new()
declare void @imre_exit_stack_push(ptr, ptr, ptr, ptr)
declare void @imre_exit_stack_close(ptr)
declare ptr @imre_context_new(ptr, ptr)
declare ptr @imre_thread_new(ptr, ptr, i32, ptr, ptr, i1)
declare void @imre_thread_start(ptr)
declare void @imre_thread_join(ptr, double)
declare i1 @imre_thread_is_alive(ptr)
declare ptr @imre_thread_name(ptr)
declare void @imre_thread_set_name(ptr, ptr)
declare i1 @imre_thread_daemon(ptr)
declare void @imre_thread_set_daemon(ptr, i1)
declare i64 @imre_thread_ident(ptr, i1)
declare ptr @imre_thread_current()
declare i64 @imre_thread_get_ident()
declare i64 @imre_thread_active_count()
declare void @imre_threads_shutdown()
declare ptr @imre_pool_new(i64, ptr)
declare ptr @imre_pool_submit(ptr, ptr, ptr, i32)
declare void @imre_pool_shutdown(ptr, i1)
declare i64 @imre_future_result(ptr, double)
declare i1 @imre_future_done(ptr)
declare ptr @imre_lock_new(i1)
declare i1 @imre_lock_acquire(ptr, i1, double)
declare void @imre_lock_release(ptr)
declare i1 @imre_lock_locked(ptr)
declare void @imre_context_enter(ptr)
declare void @imre_context_exit(ptr)
declare void @imre_context_yield()
declare i32 @imre_generator_yield(i64, i32)
declare i32 @imre_generator_next(ptr)
declare i64 @imre_generator_take(ptr)
declare i32 @imre_context_throw(ptr, ptr)
declare i64 @imre_async_await(ptr, i1 zeroext, i1 zeroext)
declare ptr @imre_async_gather(ptr, i1 zeroext, i32, i1 zeroext)
declare ptr @imre_async_loop_new()
declare void @imre_async_loop_set(ptr)
declare ptr @imre_async_ensure(ptr)
declare i64 @imre_async_loop_run(ptr, ptr)
declare void @imre_async_loop_signal(ptr, i64, ptr)
declare void @imre_async_loop_close(ptr)
declare i32 @imre_async_cancel(ptr)
declare ptr @imre_clock_parts(double, i1, ptr)
declare ptr @imre_clock_int_parts(i64, i1, ptr)
declare double @imre_mktime(ptr, ptr)
declare double @imre_mktime_indexed(ptr, ptr, i64)
declare i64 @imre_mktime_offset(ptr, ptr)
declare i64 @imre_time_sequence_length(i64)
declare i64 @imre_time_component(i64)
declare void @imre_time_extras(ptr, i64, i64)
declare i64 @imre_time_extra(ptr, i1)
declare double @imre_wall_time()
declare double @imre_monotonic_time()
declare i64 @imre_monotonic_time_ns()
declare void @imre_warning_filter(ptr, ptr, ptr, ptr, ptr, i64, i32, i32, i32)
declare i32 @imre_check_deprecation(ptr, ptr, i32)
declare void @imre_warning_position(ptr, i32)
declare void @imre_warning_emit(ptr, i64, ptr, ptr, ptr, ptr, i32, i32, i32, ptr)
declare void @imre_warning_reset()
declare void @imre_warning_scope_enter()
declare void @imre_warning_scope_exit()
declare ptr @imre_warning_format(ptr, ptr, ptr, ptr, i64, ptr, ptr, ptr, i32, ptr)
declare void @imre_warning_write(ptr, ptr, i32)
declare void @imre_time_sleep(double)
declare void @imre_signal_pause()
declare ptr @imre_str_percent_int(ptr,i64)
declare ptr @imre_str_percent_float(ptr,double)
declare ptr @imre_str_percent_pack(ptr,ptr)
declare ptr @imre_str_percent_object(ptr,ptr)
declare ptr @imre_str_percent_dict(ptr,ptr)
declare ptr @imre_str_percent_text(ptr,ptr)
declare ptr @imre_async_group()
declare void @imre_async_group_enter(ptr)
declare ptr @imre_async_create_task(ptr, ptr)
declare i64 @imre_async_result(ptr)
declare ptr @imre_async_member_cause(ptr, ptr)
declare ptr @imre_async_exception_at(ptr, i64)
declare void @imre_async_abort_group(ptr, ptr)
declare void @imre_async_join(ptr)
declare ptr @imre_async_semaphore(i64)
declare void @imre_async_permit(ptr, i1 zeroext)
declare ptr @imre_json_empty_object()
declare ptr @imre_cache_new(i32, i32)
declare ptr @imre_cache_table(ptr)
declare i1 @imre_cache_probe(ptr, i64, i64)
declare void @imre_cache_insert(ptr, i64, i64, i64)
declare i64 @imre_cache_stat(ptr, i32)
declare void @imre_callable_init_cache(ptr, ptr, i64, i32) nounwind
declare ptr @imre_callable_cache_parameter(ptr, i32)
declare void @imre_cache_clear(ptr, i32, i32)
declare ptr @imre_module_cache(i64, i32, i32)
declare i64 @imre_string_hash(ptr)
declare i64 @imre_bytes_hash(ptr)
declare void @imre_prepare_record_key(ptr)
declare i64 @imre_projected_hash(ptr)
declare i64 @imre_tuple_hash(ptr)
declare i64 @imre_fraction_hash(i64, i64)
declare ptr @imre_subprocess_shell_output(ptr, i32, i64, i64, ptr)
declare ptr @imre_popen_config(ptr)
declare i64 @imre_call_config(ptr, i32, i64, i1 zeroext)
declare ptr @imre_popen_pipe(ptr, i32)
declare i64 @imre_file_fileno(ptr)
declare i32 @imre_file_is_raw(ptr)
declare i64 @imre_popen_pid(ptr)
declare ptr @imre_popen_active()
declare void @imre_popen_cleanup()
declare i64 @imre_popen_identity(ptr)
declare ptr @imre_popen_args(ptr)
declare ptr @imre_popen_control(ptr)
declare i64 @imre_child_status(ptr, i1 zeroext)
declare i64 @imre_popen_poll(ptr)
declare void @imre_popen_set_poll(ptr, ptr, i1 zeroext)
declare void @imre_popen_del_poll(ptr)
declare zeroext i1 @imre_popen_signal_override(ptr, i64)
declare void @imre_child_set_status(ptr, i64)
declare ptr @imre_popen_communicate(ptr, ptr, i1 zeroext, i32, i64, ptr)
declare i64 @imre_child_wait(ptr, i32, i64, ptr)
declare void @imre_popen_exit(ptr)
declare void @imre_child_signal(ptr, i64)
declare ptr @imre_async_process_spawn(ptr, ptr, ptr, i32, i32)
declare i64 @imre_async_process_status(ptr, i1 zeroext)
declare ptr @imre_async_process_communicate(ptr, ptr)
declare ptr @imre_environ_copy()
declare ptr @imre_environb_copy()
declare void @imre_environ_clear()
declare void @imre_environ_update(ptr, i32)
declare ptr @imre_gettext(ptr, ptr)
declare ptr @imre_ngettext(ptr, ptr, i64, ptr)
declare ptr @imre_gettext_domain()
declare ptr @imre_gettext_select(ptr)
declare ptr @imre_gettext_directory(ptr, ptr)
declare ptr @imre_gettext_bind(ptr, ptr)
declare ptr @imre_environ_get(ptr, ptr)
declare ptr @imre_environ_keys()
declare ptr @imre_environb_index(ptr)
declare ptr @imre_environ_index(ptr)
declare void @imre_environ_delete(ptr, i32)
declare void @imre_environ_set(ptr, ptr)
declare void @imre_environ_set_bytes(ptr, ptr)
declare i64 @imre_os_system(ptr, i32)
declare i64 @imre_os_getpid()
declare void @imre_shutil_terminal_size(ptr, ptr)
declare ptr @imre_getcwd()
declare ptr @imre_getcwdb()
declare i64 @imre_os_transfer_fd(i64)
declare i64 @imre_os_copy_file_range(i64, i64, i64, i64, i64)
declare void @imre_os_check_copy_count(i64)
declare void @imre_os_check_copy_offset(i64)
declare ptr @imre_os_read(i64, i64)
declare i64 @imre_os_write(i64, ptr)
declare void @imre_os_close(i64)
declare i64 @imre_os_open(ptr, i32, i64, i64, i64)
declare i64 @imre_os_error_field(ptr, i32)
declare ptr @imre_os_strerror(i64)
declare ptr @imre_subprocess_quote_argument(i64, i32)
@imre_os_o_rdonly = external constant i64
@imre_os_o_wronly = external constant i64
@imre_os_o_rdwr = external constant i64
@imre_os_o_append = external constant i64
@imre_os_o_creat = external constant i64
@imre_os_o_excl = external constant i64
@imre_os_o_trunc = external constant i64
@imre_os_o_cloexec = external constant i64
@imre_os_wnohang = external constant i64
@imre_os_o_directory = external constant i64
@imre_os_o_nofollow = external constant i64
@imre_os_o_nonblock = external constant i64
@imre_os_o_noctty = external constant i64
@imre_os_o_path = external constant i64
@imre_os_o_tmpfile = external constant i64
@imre_os_seek_set = external constant i64
@imre_os_seek_cur = external constant i64
@imre_os_seek_end = external constant i64
@imre_os_seek_data = external constant i64
@imre_os_seek_hole = external constant i64
declare i64 @imre_os_lseek(i64, i64, i64)
declare i64 @imre_os_dup(i64)
declare i64 @imre_os_dup2(i64, i64, i64)
@imre_os_pollin = external constant i64
@imre_os_pollpri = external constant i64
@imre_os_pollout = external constant i64
@imre_os_pollerr = external constant i64
@imre_os_pollhup = external constant i64
@imre_os_pollnval = external constant i64
declare ptr @imre_poll_new()
declare void @imre_poll_update(ptr, i32, i64, i64)
declare ptr @imre_poll_wait(ptr, i32, i64, ptr)
declare void @imre_select_wait(ptr, ptr, ptr, i32, i64, ptr)
declare void @imre_os_openpty(ptr)
declare void @imre_os_pipe(ptr)
declare void @imre_os_pipe2(ptr, i64)
declare i32 @imre_os_isatty(i64)
declare ptr @imre_os_ptsname(i64, ptr, ptr, i64)
declare i64 @imre_os_tcgetpgrp(i64)
declare void @imre_os_tcsetpgrp(i64, i64)
declare i64 @imre_os_device_encoding(i64)
declare i32 @imre_os_get_blocking(i64)
declare void @imre_os_set_blocking(i64, i64)
declare i32 @imre_os_get_inheritable(i64)
declare void @imre_os_set_inheritable(i64, i64)
declare i64 @imre_os_credential_id(i64, i32)
declare ptr @imre_pwd_getpwuid(i64, ptr)
declare ptr @imre_pwd_getpwnam(ptr, ptr)
declare i64 @imre_os_getuid()
declare i64 @imre_os_geteuid()
declare i64 @imre_os_getgid()
declare i64 @imre_os_getegid()
declare void @imre_os_setuid(i64)
declare void @imre_os_seteuid(i64)
declare void @imre_os_setgid(i64)
declare void @imre_os_setegid(i64)
declare void @imre_os_setreuid(i64, i64)
declare void @imre_os_setregid(i64, i64)
declare void @imre_os_getresuid(ptr)
declare void @imre_os_getresgid(ptr)
declare void @imre_os_setresuid(i64, i64, i64)
declare void @imre_os_setresgid(i64, i64, i64)
declare ptr @imre_shutil_which(ptr, i64, ptr, i32, i32, ptr, ptr)
declare ptr @imre_shutil_confstr_cs_path()
declare ptr @imre_shutil_os_defpath()
declare void @imre_shutil_rmtree(ptr, i32, i32, i64, i32, ptr, ptr, ptr, ptr)
declare i64 @imre_shutil_copy(i32, ptr, i32, ptr, i32, i32)
declare i64 @imre_shutil_copytree(ptr, i32, ptr, i32, i32, i32, i32, i32, ptr, ptr, ptr, i32, ptr, ptr, i32)
declare i64 @imre_shutil_move(ptr, i32, ptr, i32, i32, ptr, ptr, ptr, i32, i32)
declare i32 @imre_shutil_destinsrc(ptr, i32, ptr, i32)
declare i8 @imre_shutil_noncallable(ptr, ptr, ptr)
declare ptr @imre_shutil_tree_error_args(ptr, ptr)
declare ptr @imre_shutil_ignore_patterns_call(ptr, ptr, ptr)
declare void @imre_os_chdir(ptr, i32)
declare i32 @imre_os_path_test(i64, i32)
declare i32 @imre_os_access(i64, i64, i64, i1, i1)
declare ptr @imre_os_stat(ptr, i32, i32, i32, ptr)
declare void @imre_os_chmod(ptr, i32, i64, i64)
declare void @imre_os_rename(ptr, i32, ptr, i32, i64, i64, i1)
declare void @imre_os_unlink(ptr, i32, i64, i32)
declare void @imre_subprocess_check(ptr)
declare i64 @imre_subprocess_error_field(ptr, i32)
declare i64 @imre_subprocess_timeout_field(ptr, i32)
declare ptr @imre_path_new(ptr)
declare ptr @imre_path_join(ptr, ptr)
declare ptr @imre_path_text(ptr)
declare ptr @imre_path_name(ptr)
declare i64 @imre_path_count_part(ptr, ptr)
declare ptr @imre_path_with_name(ptr, ptr)
declare ptr @imre_path_change_extension(ptr, ptr, i32)
declare ptr @imre_path_parts(ptr)
declare ptr @imre_path_parents(ptr)
declare ptr @imre_path_suffixes(ptr)
declare i32 @imre_path_is_relative_to(ptr, ptr)
declare ptr @imre_path_relative_to(ptr, ptr, i32)
declare ptr @imre_path_stem(ptr)
declare ptr @imre_path_suffix(ptr)
declare ptr @imre_path_parent(ptr)
declare ptr @imre_posix_join(ptr, i64, i32)
declare ptr @imre_posix_join_error(i32)
declare ptr @imre_posix_component(ptr, i32, i32)
declare ptr @imre_posix_expand(ptr, i32, i32)
declare void @imre_posix_split(ptr, i32, i32, ptr)
declare i32 @imre_posix_is_kind(ptr, i32, i32)
declare ptr @imre_posix_relpath(ptr, i32, ptr, i32)
declare ptr @imre_posix_realpath(ptr)
declare ptr @imre_posix_normalize(ptr, i32, i32)
declare i64 @imre_posix_commonpath(ptr, i32)
declare i32 @imre_path_is_absolute(ptr)
declare ptr @imre_path_absolute(ptr)
declare ptr @imre_path_expanduser(ptr)
declare ptr @imre_path_resolve(ptr, i32)
declare ptr @imre_prepare_directory_frame(ptr, ptr, i64)
declare void @imre_error_frame_keep_directory(ptr, ptr)
declare void @imre_error_attach_directory_frame(ptr)
declare ptr @imre_directory_context_new(i64)
declare i64 @imre_directory_context_enter(ptr)
declare void @imre_directory_context_exit(ptr)
declare ptr @imre_union_path_text(i64)
declare ptr @imre_sysconfig_scripts()
declare i32 @imre_path_text_exists(ptr)
declare ptr @imre_path_info(ptr)
declare void @imre_os_mkdir(ptr, i32, i64, i32, i32)
declare ptr @imre_glob_pattern(ptr, ptr, i32, i32, i32)
declare void @imre_disk_usage(ptr, i32, ptr)
declare ptr @imre_path_stat(ptr, i32, i32, ptr)
declare void @imre_path_check_stat(ptr)
declare double @imre_stat_time(ptr, i32)
declare i64 @imre_stat_extra_int(ptr, i32)
declare ptr @imre_path_info_repr(ptr)
declare i32 @imre_path_query(ptr, i32, i32)
declare i32 @imre_path_match(ptr, ptr, i64, i32)
declare i32 @imre_fnmatch(ptr, ptr, i32, i32)
declare i1 @imre_fnmatch_callback(ptr, i64, i64)
declare i1 @imre_fnmatchcase_callback(ptr, i64, i64)
declare ptr @imre_fnmatch_filter(ptr, ptr, i32, i32)
declare ptr @imre_fnmatch_translate(ptr)
declare ptr @imre_fnmatch_translate_bytes(ptr)
declare void @imre_fnmatch_parts(ptr, ptr, ptr, ptr)
declare i32 @imre_path_match_object(ptr, ptr, i64, i32)
declare ptr @imre_pure_path_new(i32)
declare ptr @imre_path_join_object(ptr, ptr)
declare ptr @imre_path_prefix(ptr, i32)
declare ptr @imre_path_as_posix(ptr)
declare i32 @imre_path_equal(ptr, ptr)
declare i32 @imre_path_compare(ptr, ptr)
declare ptr @imre_path_read_bytes(ptr)
declare ptr @imre_path_read_text(ptr)
declare i64 @imre_path_write_text(ptr, ptr)
declare i64 @imre_path_write_text_options(ptr, ptr, i64, i64, i64)
declare ptr @imre_path_open_text_output(ptr, ptr, i64, i64, i64)
declare ptr @imre_path_read_text_options(ptr, i64, i64, i64)
declare i64 @imre_path_write_type_error(ptr)
declare i64 @imre_path_write_bytes_union(ptr, i64)
declare i64 @imre_path_write_text_union(ptr, i64, i64, i64, i64)
declare i64 @imre_path_write_bytes(ptr, ptr)
declare void @imre_path_mkdir(ptr, i64, i32, i32)
declare void @imre_path_unlink(ptr, i32)
declare void @imre_path_rmdir(ptr)
declare ptr @imre_path_readlink(ptr)
declare void @imre_path_link(ptr, i64, i32, i32)
declare ptr @imre_path_replace(ptr, ptr)
declare ptr @imre_tempdir_new(ptr, ptr, ptr)
declare void @imre_tempdir_cleanup(ptr)
declare ptr @imre_path_iterdir(ptr)
declare ptr @imre_os_listdir(ptr, i32)
declare ptr @imre_path_glob(ptr, ptr, i64, i32, i32)
declare ptr @imre_path_glob_default(ptr, ptr, i32)
declare ptr @imre_os_walk(ptr, i32, i32, ptr)
declare ptr @imre_path_walk(ptr, i32, i32, ptr)
declare ptr @imre_path_next(ptr)
declare i64 @imre_float_box(double)
declare double @imre_float_unbox(i64)
declare void @imre_float_box_retain(i64)
declare void @imre_float_box_release(i64)
declare ptr @imre_float_str(double)
declare void @imre_print_float(double)
declare i64 @imre_math_comb(i64, i64)
declare i64 @imre_math_perm(i64, i64)
declare i64 @imre_math_factorial(i64)
declare i64 @imre_int_bit_count(i64)
declare i64 @imre_int_low_word(i64) nounwind
declare i64 @imre_int_offset(i64, i64)
declare i64 @imre_int_bit_length(i64)
declare i64 @imre_int_hash(i64)
declare double @imre_int_float(i64)
declare i64 @imre_sumprod_int_lists(ptr, ptr)
declare double @imre_hypot(ptr, i64)
declare double @imre_dist(ptr, i32, ptr, i32)
declare double @imre_fsum(ptr, i32)
declare ptr @imre_fsum_new()
declare void @imre_fsum_add(ptr, double)
declare double @imre_fsum_finish(ptr)
declare i64 @imre_statistic(i32, ptr, i32, i64)
declare i64 @imre_sliced_moment(i32, ptr, i64, i64)
declare double @imre_sumprod_float_lists(ptr, ptr)
declare ptr @imre_sumprod_number_lists(ptr, ptr)
declare double @imre_sum_float_list(ptr)
declare ptr @imre_sum_number_list(ptr)
declare double @imre_float_fmod(double, double)
declare double @imre_float_acos(double)
declare double @imre_float_acosh(double)
declare double @imre_float_atanh(double)
declare double @imre_float_cosh(double)
declare double @imre_float_exp(double)
declare double @imre_float_fraction(double)
declare double @imre_float_log(double)
declare double @imre_float_sinh(double)
declare double @imre_float_tan(double)
declare double @imre_float_ulp(double)
declare double @imre_int_log(i64)
declare double @imre_int_log2(i64)
declare double @asinh(double)
declare double @tanh(double)
declare double @atan2(double, double)
declare double @nextafter(double, double)
declare i64 @imre_math_gcd(i64, i64)
declare i64 @imre_math_lcm(i64, i64)
declare i64 @imre_math_isqrt(i64)
declare double @imre_math_fma(double, double, double)
declare i1 @imre_math_isclose(double, double, double, double)
declare double @imre_math_ldexp(double, i64)
declare double @imre_math_next_steps(double, double, i64)
declare double @imre_math_pow(double, double)
declare double @imre_complex_abs(double, double)
declare double @imre_complex_square_real(double, double)
declare double @imre_complex_square_imag(double, double)
declare double @imre_math_remainder(double, double)
declare double @llvm.floor.f64(double)
declare double @llvm.roundeven.f64(double)
declare double @llvm.ceil.f64(double)
declare { double, i32 } @llvm.frexp.f64.i32(double)
declare double @imre_float_asin(double)
declare double @imre_float_sqrt(double)
declare double @imre_float_sin(double)
declare double @imre_float_cos(double)
declare double @atan(double)
declare double @imre_float_log1p(double)
declare double @imre_float_log2(double)
declare double @imre_float_log10(double)
declare double @imre_int_log10(i64)
declare double @cbrt(double)
declare double @erf(double)
declare double @erfc(double)
declare double @imre_float_exp2(double)
declare double @imre_float_expm1(double)
declare double @imre_float_gamma(double)
declare double @imre_float_lgamma(double)
declare i64 @imre_float_int(double)
declare double @imre_float_parse(ptr)
declare double @imre_bytes_float(ptr)
declare double @imre_float_divide(double, double, i32)
declare i32 @imre_float_divmod(double, double, ptr)
declare i32 @imre_int_float_compare(i64, double)
declare double @imre_int_true_divide(i64, i64)
declare ptr @imre_bytes_literal(ptr, i64)
declare void @imre_bytes_retain(ptr)
declare void @imre_bytes_release(ptr)
declare ptr @imre_bytes_str(ptr)
declare void @imre_print_bytes(ptr)
declare i64 @imre_bytes_len(ptr)
declare ptr @imre_bytes_span(ptr, ptr)
declare i32 @imre_bytes_compare(ptr, ptr)
declare i1 @imre_bytes_affix(ptr, ptr, i1)
declare i32 @imre_bytes_contains(ptr, ptr)
declare i32 @imre_bytes_contains_int(i64, ptr)
declare i64 @imre_bytes_get(ptr, i64)
declare i64 @imre_bytes_get_index(ptr, i64)
declare ptr @imre_bytes_slice(ptr, i64, i64, i64)
declare ptr @imre_bytes_count(i64)
declare ptr @imre_bytes_list(ptr)
declare ptr @imre_float_array_new(ptr, ptr)
declare ptr @imre_memoryview_new(ptr)
declare ptr @imre_memoryview_cast(ptr, ptr, ptr)
declare i64 @imre_numeric_len(ptr)
declare double @imre_float_array_get(ptr, i64)
declare ptr @imre_numeric_tobytes(ptr)
declare ptr @imre_bytearray_new()
declare i32 @imre_bytearray_append(ptr, i64)
declare i32 @imre_bytearray_extend(ptr, ptr)
declare i32 @imre_bytearray_iadd(ptr, ptr)
declare i32 @imre_bytearray_extend_bytes(ptr, ptr)
declare void @imre_bytearray_reverse(ptr)
declare i64 @imre_bytearray_len(ptr)
declare ptr @imre_bytearray_copy(ptr)
declare ptr @imre_bytearray_slice(ptr, i64, i64, i64)
declare i64 @imre_bytearray_get(ptr, i64)
declare ptr @imre_bytearray_snapshot(ptr)
declare ptr @imre_byte_output_new()
declare void @imre_byte_output_reserve_range(ptr, i64, i64, i64, i64)
declare ptr @imre_byte_output_finish(ptr)
declare ptr @imre_bytes_concat(ptr, ptr)
declare i32 @imre_bytes_prepend_slice(ptr, ptr, ptr, i64, i64)
declare i32 @imre_bytes_prepend_int(ptr, ptr, i64)
declare void @imre_bytes_prepend_finish(ptr, ptr)
declare ptr @imre_bytes_interpolate(ptr, ptr, ptr)
declare ptr @imre_bytes_repeat(ptr, i64)
declare ptr @imre_str_encode(ptr)
declare ptr @imre_str_encode_options(ptr, ptr, ptr)
declare ptr @imre_bytes_decode_splitlines(ptr)
declare ptr @imre_bytes_hex(ptr)
declare ptr @imre_join_decimal_bytes_slice(ptr, ptr, i64, i64)
declare ptr @imre_join_decimal_bytearray_slice(ptr, ptr, i64, i64)
declare ptr @imre_bytes_split(ptr, ptr, i64)
declare ptr @imre_bytes_strip(ptr, ptr, i32)
declare ptr @imre_bytes_decode(ptr)
declare ptr @imre_bytes_decode_ascii(ptr)
declare ptr @imre_bytes_decode_latin1(ptr)
declare ptr @imre_urlsafe_b64encode(ptr)
declare ptr @imre_base64_translate(ptr, ptr, i1)
declare ptr @imre_binascii_ascii_input(ptr)
declare ptr @imre_binascii_decode(ptr, i1)
declare i64 @imre_zlib_adler32(ptr, i64)
declare ptr @imre_binascii_encode(ptr, i1)
declare ptr @imre_base32_encode(ptr, i1)
declare ptr @imre_base32_decode(ptr, i1, i1)
declare ptr @imre_base32_decode_text(ptr, i1, i1)
declare ptr @imre_base85_encode(ptr, ptr, i1, i1, i1)
declare ptr @imre_binascii_unhexlify(ptr)
declare ptr @imre_sha1_hex(ptr)
declare i1 @imre_hmac_compare_digest_bytes(ptr, ptr)
declare i1 @imre_hmac_compare_digest_str(ptr, ptr)
declare ptr @imre_sha256_hex(ptr)
declare i64 @imre_csv_row_len(ptr)
declare i64 @imre_csv_field(ptr, ptr, i32)
declare ptr @imre_csv_reader(ptr, i32, i32, i32, i32, i32)
declare ptr @imre_csv_writer(ptr, i32, i32, ptr)
declare i64 @imre_csv_write_row(ptr, ptr)
declare i32 @imre_csv_write_rows(ptr, ptr)
declare ptr @imre_csv_reader_terminator(ptr, i32, i32, i32, i32, i32, ptr, ptr)
declare ptr @imre_csv_next(ptr, i32)
declare i64 @imre_csv_line_number(ptr)
declare void @imre_typing_declare_function(ptr, i32, ptr, ptr, ptr, i32, ptr, i1)
declare i64 @imre_typing_function_doc(ptr)
declare ptr @imre_typing_list_get(ptr, ptr)
declare i8 @imre_typing_list_set(ptr, ptr, ptr)
declare i1 @imre_typing_list_has(ptr, ptr)
declare i8 @imre_typing_list_delete(ptr, ptr)
declare void @imre_typing_overload(ptr)
declare void @imre_typing_overload_builtin(ptr, ptr)
declare ptr @imre_typing_get_overloads(ptr)
declare ptr @imre_typing_get_builtin_overloads(ptr, ptr)
declare void @imre_typing_clear_overloads()
declare ptr @imre_typing_overload_dummy()
declare i8 @imre_typing_call_stub()
declare ptr @imre_typing_function_attr(ptr, i32)
declare i8 @imre_typing_set_function_attr(ptr, ptr, i32)
declare i64 @imre_typing_registry_len()
declare ptr @imre_plain_object_new()
declare void @imre_linecache_init()
declare ptr @imre_linecache_cache()
declare void @imre_linecache_clear()
declare void @imre_linecache_check(ptr)
declare ptr @imre_linecache_lines(ptr, ptr, ptr, ptr, i32, i32, ptr)
declare ptr @imre_linecache_line_int(ptr, i64, ptr)
declare ptr @imre_linecache_line_float(ptr, double, ptr)
declare ptr @imre_inspect_sentinel()
declare ptr @imre_inspect_str_descriptor(i32)
declare ptr @imre_functools_placeholder(i32)
@imre_socket_af_inet = external constant i64
@imre_socket_sock_stream = external constant i64
@imre_socket_sol_socket = external constant i64
@imre_socket_so_type = external constant i64
@imre_socket_so_reuseaddr = external constant i64
@imre_socket_ipv6_recvhoplimit = external constant i64
@imre_socket_ipv6_hoplimit = external constant i64
@imre_socket_ipv6_recvtclass = external constant i64
@imre_socket_ipv6_tclass = external constant i64
@imre_socket_ipproto_udplite = external constant i64
@imre_socket_ipproto_tcp = external constant i64
@imre_socket_tcp_nodelay = external constant i64
@imre_socket_somaxconn = external constant i64
@imre_socket_so_sndbuf = external constant i64
@imre_socket_so_rcvbuf = external constant i64
@imre_socket_so_linger = external constant i64
@imre_socket_msg_peek = external constant i64
@imre_socket_shut_rd = external constant i64
@imre_socket_shut_wr = external constant i64
@imre_socket_shut_rdwr = external constant i64
@imre_socket_default_backlog = external constant i64
declare ptr @imre_socket_new(i64, i64, i64)
declare void @imre_socket_bind(ptr, ptr)
declare void @imre_socket_listen(ptr, i64)
declare void @imre_socket_shutdown(ptr, i64)
declare ptr @imre_socket_accept(ptr, ptr, ptr)
declare void @imre_socket_connect(ptr, ptr)
declare ptr @imre_socket_getfqdn(ptr)
declare ptr @imre_socket_gethostbyname(ptr)
declare ptr @imre_socket_getaddrinfo(ptr, i64, i64, i64, i64, i64, ptr, ptr)
declare ptr @imre_socket_create_connection(ptr, double, i1)
declare void @imre_socket_settimeout(ptr, double)
declare void @imre_socket_cleartimeout(ptr)
declare i64 @imre_socket_control_size(i64, i1)
declare ptr @imre_socket_sockname(ptr, ptr)
declare ptr @imre_socket_recv(ptr, i64, i64)
declare i64 @imre_socket_send(ptr, ptr, i64)
declare void @imre_socket_sendall(ptr, ptr, i64)
declare void @imre_socket_close(ptr)
declare i64 @imre_socket_fileno(ptr)
declare void @imre_socket_setblocking(ptr, i64)
declare i1 @imre_socket_getblocking(ptr)
declare ptr @imre_socket_dup(ptr)
declare i1 @imre_socket_get_inheritable(ptr)
declare void @imre_socket_set_inheritable(ptr, i64)
declare void @imre_socket_setsockopt(ptr, i64, i64, i64)
declare void @imre_socket_setsockopt_bytes(ptr, i64, i64, ptr)
declare i64 @imre_socket_getsockopt(ptr, i64, i64)
declare ptr @imre_sha1_new(ptr)
declare ptr @imre_tensor_zeros(i64, i64)
declare ptr @imre_tensor_from_bytes(ptr, i64, i64)
declare double @imre_tensor_get(ptr, i64, i64)
declare void @imre_tensor_set(ptr, i64, i64, double)
declare i64 @imre_tensor_rows(ptr)
declare i64 @imre_tensor_cols(ptr)
declare ptr @imre_tensor_matmul(ptr, ptr)
declare ptr @imre_tensor_add(ptr, ptr)
declare ptr @imre_tensor_relu(ptr)
declare i64 @imre_tensor_argmax_row(ptr, i64)
declare ptr @imre_tensor_from_u8(ptr, i64, i64)
declare ptr @imre_tensor_reshape(ptr, i64, i64)
declare ptr @imre_tensor_div_scalar(ptr, double)
declare ptr @imre_tensor_linear(ptr, ptr, ptr)
declare ptr @imre_tensor_softmax_rows(ptr)
declare ptr @imre_tensor_argmax_rows(ptr)
declare ptr @imre_tensor_max_rows(ptr)
declare ptr @imre_tensor_eq(ptr, ptr)
declare double @imre_tensor_sum(ptr)
declare ptr @imre_tensor_slice_cols(ptr, i64, i64)
declare ptr @imre_sha256_new(ptr)
declare ptr @imre_hash_name(ptr)
declare ptr @imre_hash_type(ptr)
declare ptr @imre_object_class(ptr)
declare i32 @imre_class_selector_is(i32, i64, i32, i64)
declare void @imre_enum_class_table(ptr, i64)
declare i64 @imre_pointer_identity(ptr)
declare ptr @imre_tuple_identity_address(ptr)
declare i64 @imre_hash_digest_size(ptr)
declare i64 @imre_hash_block_size(ptr)
declare ptr @imre_codec_lookup(ptr)
declare ptr @imre_codec_name(ptr)
declare ptr @imre_codec_encode(ptr, ptr, ptr)
declare ptr @imre_codec_decode(ptr, ptr, ptr)
declare ptr @imre_codec_writer_class(ptr)
declare ptr @imre_codec_writer_new(ptr, ptr, ptr)
declare void @imre_codec_writer_write(ptr, ptr)
declare void @imre_codec_writer_control(ptr, i32)
declare ptr @imre_codec_writer_encoding(ptr)
declare void @imre_codec_writer_set_encoding(ptr, ptr)
declare ptr @imre_codec_writer_stream(ptr)
declare ptr @imre_codec_writer_errors(ptr)
declare void @imre_codec_writer_set_errors(ptr, ptr)
declare ptr @imre_sqlite_connect(ptr)
declare i64 @imre_sqlite_execute(ptr, ptr, ptr, i32)
declare void @imre_sqlite_control(ptr, i32)
declare ptr @imre_hash_new(ptr, ptr, i1)
declare ptr @imre_hash_algorithms_available()
declare ptr @imre_hash_algorithms_guaranteed()
declare void @imre_hash_update(ptr, ptr)
declare void @imre_hash_update_file(ptr, ptr, i64)
declare ptr @imre_hash_xof_digest(ptr, i64)
declare ptr @imre_hash_xof_hexdigest(ptr, i64)
declare ptr @imre_hash_digest(ptr)
declare ptr @imre_hash_hexdigest(ptr)
declare ptr @imre_hash_copy(ptr)
declare ptr @imre_bytes_io(ptr)
declare ptr @imre_bytes_io_value(ptr)
declare ptr @imre_string_io(i64, i64)
declare i64 @imre_string_io_newlines(ptr, ptr, ptr)
declare i1 @imre_string_io_capable(ptr)
declare ptr @imre_string_io_value(ptr)
declare ptr @imre_string_io_read(ptr, i64, i1)
declare i64 @imre_string_io_seek(ptr, i64, i64)
declare i64 @imre_string_io_position(ptr, i64, i1)
declare i64 @imre_binary_seek(ptr, i64, i64)
declare i64 @imre_binary_tell(ptr)
declare ptr @imre_zip_open_file(ptr)
declare ptr @imre_zip_getinfo(ptr, ptr)
declare ptr @imre_zipimport_data(ptr, ptr)
declare ptr @imre_zip_infolist(ptr)
declare ptr @imre_zip_member(ptr, ptr, i32)
declare ptr @imre_zip_read(ptr, ptr, i32)
declare ptr @imre_zip_test(ptr)
declare ptr @imre_zip_filename(ptr)
declare void @imre_zip_min_read_size(ptr, i64)
declare ptr @imre_zip_info_name(ptr)
declare i64 @imre_zip_info_size(ptr)
declare i64 @imre_zip_info_compress_size(ptr)
declare i64 @imre_zip_info_crc(ptr)
declare i64 @imre_zip_info_method(ptr)
declare i64 @imre_zip_info_external_attr(ptr)
declare i32 @imre_zip_info_is_dir(ptr)
declare ptr @imre_zip_open(ptr)
declare ptr @imre_zip_import_index(ptr)
declare ptr @imre_zip_namelist(ptr)
declare void @imre_zip_close(ptr)
declare i64 @imre_int_from_bytes_order(ptr, i32)
declare ptr @imre_int_to_bytes(i64, i64, ptr, i1)
declare ptr @imre_bytes_validate_utf8(ptr)
declare ptr @imre_binary_open(ptr, i32)
declare i64 @imre_dynamic_open(i64, i32, ptr, i64, i64, i64, i1)
declare ptr @imre_tempfile_new(ptr)
declare ptr @imre_binary_read(ptr)
declare ptr @imre_binary_read_size(ptr, i64)
declare ptr @imre_binary_read_once(ptr, i64)
declare ptr @imre_text_read_size(ptr, i64)
declare ptr @imre_binary_reader_name(ptr, ptr)
declare ptr @imre_binary_readline(ptr)
declare ptr @imre_gzip_open(ptr, i32)
declare ptr @imre_gzip_bytes(ptr, i32)
declare ptr @imre_struct_pack(ptr, i64, i64, ptr)
declare ptr @imre_struct_unpack(ptr, i64, i64, ptr, ptr)
declare i64 @imre_binary_write(ptr, ptr)
declare i64 @imre_file_write_mismatch(ptr, i1)

@imre_signal_tripped = external global i8
declare i1 @imre_typed_interrupt()
declare i64 @imre_range_extremum(i64, i64, i64, i1 zeroext, ptr, i64, ptr)
declare i64 @imre_list_repeat_add(ptr, ptr, i64, i64, i64)
declare i32 @imre_error_pending()
declare ptr @imre_error_take()
declare i32 @imre_error_matches(i32)
declare void @imre_error_set(ptr)
declare void @imre_report_unhandled(ptr)
declare i32 @imre_finish_unhandled(ptr)
declare i32 @imre_record_has_type(ptr, ptr) nounwind memory(read)
declare ptr @imre_source_module_with_package(ptr, ptr, i64)
declare i64 @imre_source_module_package(ptr)
declare ptr @imre_source_module_name(ptr)
declare ptr @imre_source_module_filename(ptr)
declare ptr @imre_named_exception_new(ptr, ptr) cold
declare ptr @imre_exception_new(i32, ptr) cold
declare i1 @imre_exception_exact(ptr, i32) nounwind
declare i1 @imre_builtin_exception_subclass(i32, i32) nounwind memory(none)
declare i32 @imre_exception_matches(ptr, i32)
declare i32 @imre_exception_matches_any(ptr, ptr)
declare i64 @imre_string_iterable_len(i64)
declare ptr @imre_string_iterable_list(i64)
declare void @imre_union_retain(i64)
declare void @imre_union_release(i64)
declare i32 @imre_union_truthy(i64)
declare ptr @imre_exception_message(ptr)
declare ptr @imre_exception_name(ptr)
declare ptr @imre_exception_class_name(ptr)
declare ptr @imre_import_error_new(i32, ptr, ptr, i32, i64, i32, i64, i32, i64)
declare ptr @imre_import_error_field(ptr, i32)
declare void @imre_import_error_reset(ptr, ptr)
declare void @imre_import_error_reject_reset(ptr, ptr, ptr)
declare ptr @imre_box_value(i32, i64)
declare i64 @imre_slot_hash(i64)
declare ptr @imre_weak_probe(ptr, i64)
declare zeroext i1 @imre_weak_probe_match(ptr, i1 zeroext)
declare i64 @imre_weak_probe_next(ptr)
declare i64 @imre_weak_probe_get(ptr)
declare void @imre_weak_probe_set(ptr, ptr, i64, i32)
declare ptr @imre_weak_dict_new()
declare i64 @imre_weak_dict_len(ptr)
declare zeroext i1 @imre_weak_dict_contains(ptr, ptr)
declare i64 @imre_weak_dict_get(ptr, ptr)
declare void @imre_weak_dict_set(ptr, ptr, i64, i32)
declare void @imre_weak_dict_set_file(ptr, ptr, i64, i32)
declare ptr @imre_weak_proxy_new(ptr, i1 zeroext)
declare zeroext i1 @imre_weak_proxy_callable(ptr)
declare ptr @imre_contextvars_new(i1 zeroext)
declare ptr @imre_contextvars_copy(ptr)
declare ptr @imre_contextvars_var(ptr, i32, i64)
declare zeroext i1 @imre_contextvars_contains(ptr, ptr)
declare i64 @imre_contextvars_read(ptr, ptr)
declare ptr @imre_contextvars_set(ptr, i32, i64)
declare void @imre_contextvars_reset(ptr, ptr)
declare ptr @imre_contextvars_name(ptr)
declare ptr @imre_contextvars_token_var(ptr)
declare ptr @imre_contextvars_old(ptr)
declare zeroext i1 @imre_contextvars_was_missing(ptr)
declare ptr @imre_contextvars_enter(ptr)
declare void @imre_contextvars_leave(ptr, ptr)
declare i64 @imre_contextvars_len(ptr)
declare zeroext i1 @imre_object_is_exact_tuple(ptr)
declare zeroext i1 @imre_record_is_exact_tuple(ptr)
declare ptr @imre_object_exact_text(ptr)
declare ptr @imre_object_enum_name(ptr)
declare i64 @imre_object_buffer(ptr, i32)
declare ptr @imre_object_provider(ptr)
declare ptr @imre_object_record_payload(ptr, ptr)
declare i64 @imre_object_enum_tag(ptr)
declare ptr @imre_mapping_object_get(ptr, ptr)
declare ptr @imre_exception_formatter_result(ptr, i32)
declare ptr @imre_exception_args(ptr)
declare i32 @imre_exception_field_matches(ptr, i32)
declare i32 @imre_exception_tuple_identity(ptr, ptr)
declare ptr @imre_system_exit_from_tuple(ptr)
declare ptr @imre_exception_field_repr(ptr)
declare i64 @imre_exception_field_len(ptr)
declare ptr @imre_exception_unpack_source(ptr, i64)
declare ptr @imre_exception_field_index(ptr, i64)
declare ptr @imre_exception_keyword_message(ptr, ptr, ptr)
declare void @imre_bind_source_keywords(ptr, ptr, ptr, ptr, ptr, ptr, i64)
declare void @imre_bind_constructor_keywords(ptr, ptr, ptr, ptr, ptr, ptr, i64, ptr)
declare ptr @imre_named_exception_positional(ptr, ptr)
declare ptr @imre_exception_argument(i32, ptr, i64, i32)
declare ptr @imre_exception_repr(ptr)
declare ptr @imre_named_exception_record(ptr)
declare ptr @imre_named_exception_record_new(ptr, ptr, ptr, ptr, ptr, i32)
declare ptr @imre_exception_with_cause(ptr, ptr)
declare ptr @imre_exception_at_frame(ptr, ptr, i64, ptr, i64, i32, i32, i32, i32) cold
declare ptr @imre_exception_cause(ptr)
declare i32 @imre_exception_suppress_context(ptr)
declare ptr @imre_exception_current()
declare ptr @imre_exception_swap_active(ptr)
declare void @imre_exception_raise(ptr) cold
declare void @imre_exception_reraise()
declare i32 @imre_finish_stdio()
declare void @imre_typed_start(i32, ptr)
declare void @imre_native_config_init(i32, i32)
declare i64 @imre_sys_context_aware_warnings()
declare void @imre_record_error_init()
declare void @imre_stdio_start(i32, i32, i32)
declare void @imre_warning_options_init(i32, ptr)
declare i64 @imre_tuple_index(i64, i64)
declare ptr @imre_sys_stream_text(i32, i32)
declare i1 @imre_sys_utf8_mode()
declare void @imre_sys_init_encoding_names()
declare ptr @imre_locale_encoding()
declare ptr @imre_sys_default_encoding()
declare ptr @imre_sys_filesystem_encoding()
declare ptr @imre_sys_filesystem_errors()
declare void @imre_record_collect_cycles(i1 zeroext)
declare ptr @imre_record_try_new(ptr)
declare ptr @imre_record_try_new_sized(ptr, i64)
declare ptr @imre_tuple_batch_try_new(ptr)
declare ptr @imre_record_class_value(ptr, ptr, ptr, ptr)
declare ptr @imre_tuple_probe(ptr, ptr)
declare ptr @imre_json_decode(ptr, ptr)
declare ptr @imre_json_loads(ptr)
declare ptr @imre_json_loads_predicate(ptr, ptr, i64, ptr, i64)
declare ptr @imre_json_readline(ptr, ptr, ptr, i64, ptr, i64)
declare ptr @imre_json_load_line(ptr, i64)
declare ptr @imre_json_decoder_new()
declare ptr @imre_json_encoder_new(i32, i32, i32)
declare ptr @imre_json_encoder_encode(ptr, i64, ptr)
declare ptr @imre_json_decoder_memo(ptr)
declare ptr @imre_json_decoder_decode(ptr, ptr)
declare ptr @imre_json_loads_bytes(ptr)
declare i64 @imre_json_error_field(ptr, i32)
declare ptr @imre_json_index(ptr, i64)
declare ptr @imre_json_key(ptr, ptr)
declare ptr @imre_json_subscript(ptr, ptr)
declare i32 @imre_json_contains(ptr, ptr)
declare i64 @imre_json_int_parse_hex(ptr)
declare ptr @imre_json_text(ptr)
declare ptr @imre_json_slice(ptr, i64, i64, i64)
declare ptr @imre_json_iter(ptr)
declare ptr @imre_json_sorted_field(ptr, ptr, i64, i32)
declare ptr @imre_json_object_keys(ptr)
declare i64 @imre_json_len(ptr)
declare i64 @imre_json_get(ptr, ptr, i64, i32, i32, i64)
declare ptr @imre_json_add(ptr, ptr)
declare i32 @imre_json_equal(ptr, ptr)
declare i32 @imre_json_set_field(ptr, ptr, ptr)
declare ptr @imre_json_get_receiver(ptr)
declare ptr @imre_json_add_fields(ptr, ptr, i64, i64, ptr, i64, i64)
declare i32 @imre_json_is_instance(ptr, i32)
declare i64 @imre_json_select(ptr, ptr, i64, i32, ptr)
declare i64 @imre_json_field_index(ptr, ptr, i64, i32)
declare i64 @imre_json_project_index(ptr, i64, i32, ptr)
declare i32 @imre_json_truth(ptr)
declare i32 @imre_json_null(ptr)
declare ptr @imre_toml_decode(ptr, ptr)
declare i64 @imre_tomllib_select(ptr, ptr, i64, ptr)
declare ptr @imre_toml_keys(ptr)
declare ptr @imre_json_encode(i64, ptr, i64, i32)
declare ptr @imre_json_dumps(i64, ptr, i64, i32, i32, i32, i32, i64, ptr)
declare i32 @imre_json_dump(i64, ptr, i64, i32, i32, i32, i32, i64, ptr, ptr)
declare ptr @imre_record_try_cached_result(ptr)
declare void @imre_record_retain(ptr)
declare zeroext i1 @imre_inspect_coroutine_fn(ptr, ptr) nounwind
declare void @imre_function_copy_metadata(ptr, ptr, i1, i1) nounwind
declare void @imre_function_set_wrapped(ptr, ptr) nounwind
declare ptr @imre_function_get_wrapped(ptr)
declare void @imre_record_release(ptr)
declare i32 @imre_record_equal(ptr, ptr) nounwind
declare i64 @imre_record_find_typed_attribute(ptr, ptr) nounwind
declare i8 @imre_record_set_typed_attribute(ptr, ptr, i64) nounwind
declare i8 @imre_record_delete_typed_attribute(ptr, ptr) nounwind
declare i32 @imre_forward_ref_equal(ptr, ptr) nounwind
declare i32 @imre_annotation_kind(ptr) nounwind
declare i32 @imre_annotation_equal(ptr, ptr) nounwind
declare i32 @imre_annotation_is(ptr, ptr) nounwind
declare ptr @imre_annotation_ref(ptr, ptr)
declare i32 @imre_builtin_issubclass(ptr, ptr) nounwind
declare i32 @imre_sequence_equal(ptr, ptr) nounwind
declare i32 @imre_tuple_compare(ptr, ptr) nounwind
declare i32 @imre_tuple_prefix_compare(i64, i64) nounwind
declare ptr @imre_value_repr(i64, i32)
declare ptr @imre_scalar_str(i64, i32)
declare ptr @imre_object_base_repr(ptr, ptr, i64)
declare ptr @imre_record_default_repr(ptr)
declare void @imre_object_retain(ptr)
declare void @imre_object_release(ptr)
declare ptr @imre_struct_list_new(ptr)
declare i1 @imre_struct_try_fill_empty(ptr, ptr, ptr, i64)
declare i64 @imre_struct_set_modular(ptr, ptr, ptr, i64, i64, i64, i64, i64, i64, ptr) nounwind
declare i64 @imre_struct_cycle_prefix(ptr, i64, i64)
declare ptr @imre_struct_read_view(ptr, ptr) nounwind
declare void @imre_struct_seek_span(ptr, i64, ptr) nounwind
declare i64 @imre_struct_binary_prefix(ptr, ptr) nounwind
declare i64 @imre_struct_sparse_indexed_count(ptr, ptr, i64, i64, i64, i64) nounwind
declare double @imre_struct_binary_ordered(ptr, i64, i64, double, double, double) nounwind
declare ptr @imre_struct_row(ptr, i64) nounwind willreturn memory(read)
declare ptr @imre_struct_row_checked(ptr, i64)
declare i32 @imre_struct_append(ptr, ptr, ptr)
declare i32 @imre_struct_list_contains(ptr, ptr) nounwind
declare ptr @imre_seq_new(i32)
declare ptr @imre_seq_for_fill(i32, i64)
declare ptr @imre_str_list_concat(ptr, ptr)
declare ptr @imre_list_parts(ptr, i64)
declare ptr @imre_seq_parts(ptr, i64, i32)
declare i1 @imre_seq_mock_call_list(ptr, i1) nounwind
declare i64 @imre_seq_borrow(ptr, i64)
declare i64 @imre_seq_get(ptr, i64)
declare void @imre_seq_set(ptr, i64, i64, i32)
declare i64 @imre_seq_get_index(ptr, i64)
declare i64 @imre_seq_take_index_proven(ptr, i64) nounwind
declare ptr @imre_seq_data_readonly(ptr) nounwind
declare ptr @imre_float_window(ptr, ptr, ptr, i64, i64, i1) nounwind
declare void @imre_seq_set_index(ptr, i64, i64, i32)
declare void @imre_seq_insert(ptr, i64, i64, i32)
declare void @imre_list_insert(ptr, i64, i64)
declare i32 @imre_seq_append(ptr, i64, i32)
declare i32 @imre_seq_append_owned(ptr, i64, i32)
declare ptr @imre_pair_table_new()
declare i32 @imre_pair_table_add_row(ptr)
declare i32 @imre_pair_table_sort_row(ptr, i64, i32)
declare i1 @imre_pair_table_try_add_rows(ptr, i64)
declare i64 @imre_pair_table_index(ptr, i64)
declare i64 @imre_pair_table_view(ptr, i64, ptr)
declare i32 @imre_pair_table_push(ptr, i64, i64, i64)
declare i64 @imre_pair_table_len(ptr)
declare i64 @imre_pair_table_row_len(ptr, i64)
declare i64 @imre_pair_table_field(ptr, i64, i64, i32)
declare i64 @imre_seq_pop(ptr)
declare i64 @imre_list_remove_index(ptr, i64, i32)
declare i64 @imre_seq_remove_index(ptr, i64, i32)
declare void @imre_list_delete_slice(ptr, i64, i64, i64)
declare void @imre_seq_delete_slice(ptr, i64, i64, i64)
declare void @imre_list_clear(ptr)
declare void @imre_seq_clear(ptr)
declare void @imre_list_reverse(ptr)
declare void @imre_seq_reverse(ptr)
declare void @imre_list_assign_slice(ptr, i64, ptr, i64, i64, i64)
declare void @imre_seq_assign_slice(ptr, i64, ptr, i64, i64, i64)
declare i64 @imre_seq_len(ptr) nounwind
declare i32 @imre_seq_resolve_header(ptr) nounwind
declare ptr @imre_seq_repeat(ptr, i64)
declare ptr @imre_dict_new(i32, i32)
declare void @imre_dict_reserve_range(ptr, i64, i64, i64)
declare i64 @imre_dict_fill_range(ptr, i64, i64, i64)
declare ptr @imre_namespace_wrap(ptr)
declare ptr @imre_namespace_dict(ptr)
declare i64 @imre_namespace_get(ptr, ptr)
declare void @imre_namespace_delete(ptr, ptr)
declare ptr @imre_dict_copy(ptr)
declare i1 @imre_dict_is_ordered(ptr)
declare ptr @imre_dict_fromkeys_target(ptr, ptr)
declare ptr @imre_ordered_dict(ptr)
declare i64 @imre_deep_copy(i64, i32)
declare ptr @imre_record_shallow_copy(ptr)
declare ptr @imre_default_list_dict_new(i32, i32)
declare ptr @imre_default_tuple_dict_new(i32)
declare ptr @imre_deque_new(i32, i64)
declare void @imre_deque_reset(ptr, i64)
declare void @imre_deque_append(ptr, i64, i32, i32)
declare ptr @imre_deque_extend_source(ptr, ptr)
declare ptr @imre_deque_copy(ptr)
declare i64 @imre_deque_pop(ptr, i32)
declare void @imre_deque_clear(ptr)
declare void @imre_deque_reverse(ptr)
declare void @imre_deque_rotate(ptr, i64)
declare void @imre_deque_check_method_index(i64)
declare i64 @imre_deque_get(ptr, i64)
declare void @imre_deque_set(ptr, i64, i64)
declare void @imre_deque_delete(ptr, i64)
declare i64 @imre_deque_index(ptr, i64, i64, i64)
declare i32 @imre_deque_contains(ptr, i64)
declare i64 @imre_deque_len(ptr)
declare i64 @imre_deque_maxlen(ptr)
declare ptr @imre_deque_iter(ptr, i32)
declare ptr @imre_counter_new(i32)
declare ptr @imre_chainmap_new(ptr)
declare i64 @imre_chainmap_getitem(ptr, i64, i32)
declare void @imre_chainmap_setitem(ptr, i64, i64)
declare i32 @imre_chainmap_contains(ptr, i64)
declare i32 @imre_chainmap_try_get(ptr, i64, ptr)
declare ptr @imre_chainmap_maps(ptr)
declare void @imre_chainmap_set_maps(ptr, ptr)
declare i32 @imre_chainmap_truth(ptr)
declare void @imre_counter_update(ptr, ptr)
declare void @imre_dict_update(ptr, ptr)
declare ptr @imre_counter_math(ptr, ptr, i32, i32)
declare i64 @imre_dict_sum_values(ptr, i64)
declare i64 @imre_counter_total(ptr)
declare ptr @imre_counter_elements(ptr)
declare ptr @imre_counter_most_common(ptr, i64, ptr)
declare i32 @imre_counter_subset(ptr, ptr, i32)
declare ptr @imre_key_union(ptr, ptr)
declare ptr @imre_key_difference(ptr, ptr)
declare ptr @imre_key_intersection(ptr, ptr)
declare ptr @imre_sorted_string_keys(ptr, i64)
declare ptr @imre_sorted_record_rows(ptr, i64, ptr, ptr)
declare i64 @imre_dict_len(ptr)
declare i32 @imre_dict_contains(ptr, i64)
declare ptr @imre_dict_probe_object(ptr, i64)
declare i64 @imre_dict_get(ptr, i64)
declare i64 @imre_dict_get_enum_int(ptr, i64, i64)
declare ptr @imre_dict_gather_str_int(ptr, ptr)
declare ptr @imre_dict_gather_bytes_int(ptr, ptr)
declare i32 @imre_dict_try_get(ptr, i64, ptr)
declare i32 @imre_dict_try_group(ptr, i64, ptr, ptr)
declare i32 @imre_dict_try_pop(ptr, i64, ptr)
declare i64 @imre_dict_pop(ptr, i64, i64, i32)
declare void @imre_dict_popitem(ptr, ptr, ptr)
declare i64 @imre_dict_get_default(ptr, i64, i64)
declare i64 @imre_dict_setdefault(ptr, i64, i64)
declare i64 @imre_dict_insert_int(ptr, i64, i64)
declare i64 @imre_defaultdict_missing(ptr, i64)
declare i32 @imre_defaultdict_has_factory(ptr)
declare void @imre_defaultdict_set_factory(ptr, i32, i32)
declare i32 @imre_dict_set(ptr, i64, i64)
declare i32 @imre_dict_set_add(ptr, i64, i32, i64)
declare i1 @imre_dict_move_add(ptr, i64, i64)
declare void @imre_dict_accumulate_int(ptr, i64, i64, i32)
declare i64 @imre_dict_count_strings(ptr, ptr, i64, i64, i64)
declare i64 @imre_dict_split_prefix(ptr, ptr, i64, i64, ptr)
declare void @imre_dict_accumulate_default(ptr, i64, i64, i64, i32)
declare void @imre_dict_accumulate_pair(ptr, ptr, i64, i64, i32)
declare i32 @imre_dict_add_float_default(ptr, i64, double, double)
declare i32 @imre_dict_delete(ptr, i64)
declare void @imre_dict_clear(ptr)
declare ptr @imre_dict_iter(ptr, i32)
declare ptr @imre_set_new(i32)
declare i32 @imre_set_str_disjoint(ptr, ptr)
declare i32 @imre_set_split_disjoint(ptr, ptr, i64, i64, i32)
declare i64 @imre_set_len(ptr)
declare i32 @imre_set_contains(ptr, i64)
declare i32 @imre_set_case_length_possible(ptr, ptr)
declare void @imre_set_add(ptr, i64)
declare void @imre_set_discard(ptr, i64)
declare i32 @imre_set_clear(ptr)
declare i32 @imre_set_update(ptr, ptr)
declare i32 @imre_set_subset(ptr, ptr, i32)
declare ptr @imre_set_sorted_ints(ptr)
declare ptr @imre_set_sorted_snapshot(ptr, ptr, ptr, ptr)
declare ptr @imre_set_iter(ptr)
declare i64 @imre_str_iter_next_owned(ptr)
declare i64 @imre_str_iter_next_codepoint(ptr)
declare ptr @imre_str_bounds(ptr, ptr)
declare ptr @imre_decode_scalars(ptr, ptr)
declare i64 @imre_scalar_prefix(ptr, ptr, ptr, ptr, i64, i32)
declare i64 @imre_periodic_scalar_prefix(ptr, ptr, ptr, i64, i64, i64, i64, i32)
declare void @imre_release_scalars(ptr, ptr)
declare i32 @imre_mapping_iter_next(ptr, ptr, ptr)
declare i64 @imre_split_field_next(ptr)
declare ptr @imre_optional_str_concat(i64, i64)
declare ptr @imre_str_concat(ptr, ptr)
declare ptr @imre_str_repeat(ptr, i64)
declare ptr @imre_str_concat_parts(ptr, i64)
declare ptr @imre_str_concat_parts_owned(ptr, ptr, i64)
declare ptr @imre_str_append_utf8_owned(ptr, ptr, i64)
declare ptr @imre_str_surround_owned(ptr, ptr, i64, ptr, i64)
declare ptr @imre_str_append_literal_owned(ptr, ptr, ptr, i64)
declare i32 @imre_str_get_part(ptr, i64, ptr, ptr)
declare ptr @imre_int_str_part_into(i64, ptr, ptr)
declare ptr @imre_int_hex_part_into(i64, i32, i32, ptr, ptr)
declare ptr @imre_str_split_whitespace(ptr)
declare void @imre_row_prepare(ptr, i64, ptr, i32, i1)
declare i32 @imre_row_part(ptr, i64, ptr)
declare void @imre_str_field_spans(ptr, ptr, i32, i32, i1)
declare void @imre_str_split_spans(ptr, ptr, i32, i32, i1, i32)
declare ptr @imre_str_field_at(ptr, ptr, i32)
declare i32 @imre_str_field_eq(ptr, ptr, i32, ptr)
declare i32 @imre_set_contains_field(ptr, ptr, i32, ptr)
declare i64 @imre_str_field_int(ptr, ptr, i32)
declare ptr @imre_str_field_int_list(ptr, ptr, i32, i32, i32)
declare void @imre_str_field_gap(ptr, ptr, i32, i32, ptr)
declare i64 @imre_str_split_int_field(ptr, i32)
declare ptr @imre_str_parse_int_list(ptr, i32, i32)
declare ptr @imre_span_parse_int_list(ptr, i64, i32, i32)
declare i64 @imre_str_unpack_ints(ptr, i32, i32, ptr, i64)
declare i64 @imre_span_unpack_ints(ptr, i64, i32, i32, ptr, i64)
declare i64 @imre_str_unpack_mapped_ints(ptr, ptr, i64)
declare i64 @imre_span_unpack_mapped_ints(ptr, i64, ptr, i64)
declare void @imre_str_prepare_int_fields(ptr, ptr, i32) nounwind
declare ptr @imre_str_split(ptr, ptr, i64, i32)
declare ptr @imre_str_split_private(ptr, ptr, i64, i32)
declare i64 @imre_label_lookup(ptr, ptr)
declare void @imre_label_store(ptr, ptr, i64)
declare ptr @imre_str_split_first(ptr, ptr)
declare ptr @imre_str_rsplit_last(ptr, ptr)
declare ptr @imre_str_unquote_rsplit_last(ptr, ptr)
declare ptr @imre_str_strip(ptr, ptr, i32)
declare ptr @imre_str_expandtabs(ptr, i64)
declare ptr @imre_str_zfill(ptr, i64, i32)
declare ptr @imre_unicode_east_asian_width(ptr)
declare ptr @imre_unicode_bidirectional(ptr)
declare ptr @imre_unicode_bidirectional_of_ordinal(i64)
declare ptr @imre_unicode_category(ptr)
declare ptr @imre_unicode_category_of_ordinal(i64)
declare ptr @imre_unicode_normalize(ptr, ptr)
declare ptr @imre_str_case_map(ptr, i32)
declare ptr @imre_str_lower(ptr)
declare ptr @imre_str_upper(ptr)
declare ptr @imre_str_capitalize(ptr)
declare i32 @imre_str_affix(ptr, ptr, i32)
declare i32 @imre_str_affix_ascii(ptr, i64, i64, i32)
declare i32 @imre_str_excludes_ascii_prefix3(ptr, i64)
declare i64 @imre_str_find(ptr, ptr, i64)
declare i64 @imre_str_search(i32, ptr, ptr, i64, i64)
declare i64 @imre_bytes_search(i32, ptr, ptr, i64, i64)
declare i64 @imre_bytes_search_int(i32, ptr, i64, i64, i64)
declare i64 @imre_str_index(ptr, ptr, i64)
declare void @imre_str_partition(ptr, ptr, ptr)
declare void @imre_str_rpartition(ptr, ptr, ptr)
declare ptr @imre_str_translate(ptr, ptr)
declare ptr @imre_str_unquote(ptr)
declare ptr @imre_url_quote(ptr, i32, ptr, i32, ptr, ptr)
declare ptr @imre_url_quote_plus(ptr, i32, ptr, i32, ptr, ptr)
declare ptr @imre_url_unquote(ptr, i32, ptr, ptr)
declare i64 @imre_url_join(ptr, i32, ptr, i32, i32)
declare ptr @imre_parse_query(ptr, i32, i32, i32, ptr, ptr, i64, ptr, i32, ptr)
declare void @imre_url_split(ptr, i32, ptr, i32, i32, ptr)
declare i64 @imre_url_property(ptr, i32, i32)
declare ptr @imre_url_geturl(ptr, i32)
declare void @imre_url_transcode(ptr, i32, ptr, ptr, ptr)
declare ptr @imre_str_splitlines(ptr)
declare ptr @imre_str_splitlines_options(ptr, i32)
declare i32 @imre_str_isspace(ptr)
declare i32 @imre_str_isalnum(ptr)
declare i32 @imre_str_isalpha(ptr)
declare i32 @imre_str_isdecimal(ptr)
declare i32 @imre_str_isdigit(ptr)
declare i32 @imre_str_isnumeric(ptr)
declare ptr @imre_splitlines_joined_tail(ptr, ptr)
declare ptr @imre_str_splitlines_iter(ptr)
declare ptr @imre_str_split_byte_iter(ptr, i8)
declare ptr @imre_bytes_split_byte_iter(ptr, i8)
declare ptr @imre_str_sorted_split_byte_iter(ptr, i8)
declare ptr @imre_str_matching_split_iter(ptr, ptr, i64, i8)
declare ptr @imre_get_close_matches(ptr, ptr)
declare ptr @imre_ndiff_deferred(ptr, ptr)
declare ptr @imre_str_list_copy(ptr)
declare ptr @imre_filter_character_set(ptr, ptr, i32)
declare ptr @imre_join_set_words(ptr, ptr, ptr, ptr)
declare ptr @imre_filter_nonempty_character_set(ptr, ptr, i32)
declare ptr @imre_str_list_filter(ptr, ptr, ptr, ptr, i32)
declare ptr @imre_str_list_sorted_suffix(ptr, i32)
declare i32 @imre_str_list_nonempty(ptr)
declare ptr @imre_str_rstrip(ptr, ptr)
declare ptr @imre_list_extend_buffer(i32)
declare void @imre_list_extend_snapshot(ptr, i32, ptr)
declare void @imre_list_extend_unhinted(ptr, i32)
declare ptr @imre_sort_detach(ptr, i32)
declare void @imre_sort_restore(ptr, i32, ptr, i32)
declare void @imre_sort_by_keys(ptr, i32, ptr, i32, i32)
declare i64 @imre_heap_mutate(ptr, i32, i64, i32, i32)
declare ptr @imre_heap_select(ptr, i32, i64, i32)
declare ptr @imre_heap_merge(ptr, i64, i32, i32)
declare void @imre_sort_keys_by_comparator(ptr, i32, ptr, i32, ptr, ptr, i32, i32, i32)
declare ptr @imre_str_join(ptr, ptr)
declare ptr @imre_str_join_objects(ptr, ptr)
declare ptr @imre_str_join_tuple(ptr, ptr)
declare ptr @imre_str_join_ints(ptr, ptr)
declare ptr @imre_str_join_int_range(ptr, i64, i64, i64)
declare ptr @imre_join_buffer_new(ptr)
declare i32 @imre_join_buffer_append_decimal(ptr, ptr, ptr, ptr, i1 zeroext, i64, i64, ptr)
declare i32 @imre_join_buffer_append(ptr, ptr)
declare ptr @imre_join_buffer_finish(ptr)
declare ptr @imre_str_format(ptr, ptr, i64)
declare ptr @imre_str_format_fields(ptr, ptr, i64)
declare ptr @imre_str_replace(ptr, ptr, ptr)
declare ptr @imre_str_replace_count(ptr, ptr, ptr, i64)
declare ptr @imre_shlex_split_options(ptr, i32, i32)
declare ptr @imre_shlex_quote(ptr)
declare ptr @imre_sys_executable()
declare ptr @imre_popen_selector_class(i32)
declare void @imre_popen_set_selector(ptr)
declare ptr @imre_float_format(double, i32, i32)
declare ptr @imre_int_hex_format(i64, i32, i32)
declare double @llvm.fabs.f64(double)
declare double @llvm.sqrt.f64(double)
declare double @llvm.sin.f64(double)
declare double @llvm.cos.f64(double)
declare double @llvm.copysign.f64(double, double)
declare double @llvm.trunc.f64(double)
declare ptr @imre_int_str(i64)
declare ptr @imre_int_str_repeated(i64)
declare ptr @imre_decimal_int_text(i64)
declare ptr @imre_bool_str(i32)
declare ptr @imre_none_str()
declare ptr @imre_text_open(ptr, i32, ptr)
declare ptr @imre_text_open_errors(ptr, i32, ptr, ptr)
declare ptr @imre_text_metadata(ptr, i32)
declare ptr @imre_text_wrapper_new(ptr, i64, i64, i64, i1, i1, i1)
declare void @imre_text_wrapper_attach(ptr, ptr, i64, i1, i1, i1, ptr)
declare ptr @imre_text_wrapper_proxy(ptr, i32)
declare ptr @imre_text_wrapper_buffer(ptr, i1)
declare ptr @imre_text_wrapper_read(ptr, i64, i1)
declare i1 @imre_file_query(ptr, i32)
declare ptr @imre_file_class_text(ptr, i1)
declare i32 @imre_text_enter(ptr)
declare i32 @imre_file_iter_check(ptr)
declare ptr @imre_text_read(ptr)
declare ptr @imre_text_readline(ptr)
declare ptr @imre_text_readlines(ptr, i64)
declare ptr @imre_text_readline_inline(ptr, ptr)
declare ptr @imre_text_readline_strip(ptr, ptr, i32)
declare void @imre_span_prepare_int_fields(ptr, i64, ptr, i32) nounwind
declare i64 @imre_span_split_int_field(ptr, i64, i32)
declare i32 @memcmp(ptr, ptr, i64) nounwind memory(argmem: read)
declare i64 @imre_text_write(ptr, ptr)
declare i32 @imre_text_write_discard(ptr, ptr)
declare i32 @imre_text_write_parts(ptr, ptr, i64)
declare i32 @imre_text_flush(ptr)
declare i32 @imre_text_close(ptr)
declare i32 @imre_text_closed(ptr)
declare void @imre_args_init(i32, ptr)
declare void @imre_argparse_choice_digits(i64)
declare ptr @imre_argparse_text(ptr, ptr, i1, i32, ptr)
declare ptr @imre_argparse_parse(ptr, ptr, ptr, ptr, ptr, ptr, i1)
declare ptr @imre_sys_stdin()
declare ptr @imre_sys_stdout()
declare i32 @imre_sys_has_stdout()
declare ptr @imre_sys_original_output(i32)
declare void @imre_sys_stdout_set(i64)
declare void @imre_sys_stdout_del()
declare void @imre_sys_stdout_clear()
declare ptr @imre_text_optional_receiver(i64, ptr)
declare ptr @imre_builtins_last()
declare ptr @imre_builtins_len(ptr)
declare void @imre_builtins_set_len(ptr)
declare i32 @imre_builtins_has_last()
declare void @imre_builtins_set_last(i32, i64)
declare void @imre_builtins_del_last()
declare void @imre_builtins_clear()
declare void @imre_sys_displayhook(i32, i64)
declare ptr @imre_sys_argv()
declare ptr @imre_sys_orig_argv()
declare void @imre_recursion_enter()
declare i1 @imre_recursion_available()
declare void @imre_recursion_leave()
declare ptr @imre_recursion_depth_cell()
declare ptr @imre_recursion_limit_cell()
declare ptr @imre_error_pending_cell()
declare void @imre_named_frame_enter(ptr)
declare void @imre_named_frame_leave()
declare i64 @imre_sys_getframemodulename(i64)
declare i64 @imre_sys_getrecursionlimit()
declare void @imre_sys_setrecursionlimit(i64)
declare ptr @imre_sys_platform()
declare ptr @imre_platform_machine()
declare ptr @imre_platform_release()
declare ptr @imre_platform_system()
declare ptr @imre_platform_version()
declare ptr @imre_platform_libc_name()
declare ptr @imre_platform_libc_version()
declare ptr @imre_platform_mac_release()
declare ptr @imre_platform_mac_machine()
declare i64 @imre_sys_maxsize()
declare ptr @imre_frozenset_strings(ptr)
declare ptr @imre_frozenset_ints(ptr)
declare i1 @imre_str_tuple_contains(ptr, ptr)
declare ptr @imre_sys_builtin_module_names()
declare ptr @imre_sys_stdlib_module_names()
declare i32 @imre_str_is_ascii(ptr)
declare i32 @imre_str_is_lower(ptr)
declare i32 @imre_str_is_title(ptr)
declare i32 @imre_str_is_upper(ptr)
declare ptr @imre_errno_module()
declare ptr @imre_errno_namespace(ptr)
declare ptr @imre_errno_keys(ptr)
declare ptr @imre_errno_errorcode(ptr)
declare i64 @imre_errno_number(ptr,ptr)
declare ptr @imre_errno_text(ptr,ptr)
declare i32 @imre_errno_has(ptr,ptr)
declare ptr @imre_errno_lookup(ptr,ptr,i32)
declare ptr @imre_errno_lookup_default(ptr,ptr,ptr)
declare i32 @imre_errno_member_contains(ptr,ptr)
declare ptr @imre_sys_thread_text(i32)
declare ptr @imre_os_name()
declare ptr @imre_os_linesep()
declare ptr @imre_os_pathsep()
declare ptr @imre_os_separator(i32)
declare void @imre_doctest_capture_start()
declare ptr @imre_doctest_capture_take()
declare ptr @imre_ascii_escape(ptr)
declare i64 @imre_sys_stream_write(i32, ptr)
declare void @imre_sys_stream_flush(i32)
declare ptr @imre_system_exit_new(i32, i64)
declare ptr @imre_system_exit_code(ptr)
declare i32 @imre_system_exit_code_kind(ptr)
declare ptr @imre_memory_stream_payload(ptr, i1, i1)
declare ptr @imre_system_exit_code_text(ptr)
declare i32 @imre_system_exit_code_equal(ptr, i32, i64)
declare i32 @imre_object_number_order(ptr, i32, i64, i32, i32)
declare i32 @imre_exception_field_identity(ptr, i32, i64)
declare i32 @imre_system_exit_code_truth(ptr)
declare void @imre_args_clear()
declare void @imre_int_retain(i64)
declare void @imre_int_release(i64)
declare i64 @imre_int_literal(ptr, i64)
declare i64 @imre_length_result(i64)
declare i64 @imre_int_binary(i64, i64, i32)
declare i32 @imre_int_divmod(i64, i64, ptr)
declare i32 @imre_int_compare(i64, i64)
declare void @imre_print_int(i64)
declare void @imre_print_values(ptr, ptr, i64, ptr, i32)
declare void @imre_print_bool(i32)
declare void @imre_print_none()
declare ptr @imre_str_static_literal(ptr, i64)
declare ptr @imre_str_interned_literal(ptr, i64)
declare ptr @imre_sys_intern(ptr)
declare i32 @imre_sys_is_interned(ptr)
declare ptr @imre_regex_literal(ptr, i64)
declare i64 @imre_regex_flags(ptr)
declare ptr @imre_regex_spelling(ptr)
declare ptr @imre_regex_compile(ptr, i32, i32)
declare ptr @imre_unittest_compile_pattern(ptr)
declare i64 @imre_patch_len(ptr)
declare ptr @imre_patch_parse(ptr)
declare ptr @imre_patch_files(ptr)
declare ptr @imre_patch_modified_files(ptr)
declare i64 @imre_patch_modified_count(ptr)
declare ptr @imre_patch_hunks(ptr)
declare ptr @imre_patch_path(ptr)
declare i64 @imre_patch_source_start(ptr)
declare ptr @imre_patch_hunk_text(ptr)
declare ptr @imre_regex_execute(ptr, ptr, i32, i32)
declare ptr @imre_regex_execute_region(ptr, ptr, i32, i32, i64, i64)
declare i1 @imre_regex_ascii_fullmatch(ptr, ptr, i64, i64)
declare ptr @imre_regex_search_text(ptr, ptr, i1, i1)
declare ptr @imre_regex_replace(ptr, ptr, ptr, i64, ptr)
declare ptr @imre_regex_replace_literal(ptr, ptr, ptr, i64, ptr, i32)
declare ptr @imre_regex_escape(ptr, i32)
declare ptr @imre_regex_collect_runs(ptr, ptr, i32)
declare ptr @imre_regex_collect_bytes_runs(ptr, ptr, i32)
declare ptr @imre_regex_collect_literals(ptr, ptr, i64, i32)
declare ptr @imre_regex_collect_rows(ptr, ptr, i64, ptr, i32)
declare ptr @imre_regex_collect_unicode_runs(ptr, ptr, i64, i32)
declare ptr @imre_log_file_new(ptr, ptr, i64, i64, i64, i1, i1, i64, i64)
declare ptr @imre_calendar_delta(i32, i64, i64, i64, i64, i64, i64, i64)
declare ptr @imre_calendar_datetime(i64, i64, i64, i64, i64, i64, i64, i64, i64)
declare ptr @imre_calendar_date(i64, i64, i64)
declare ptr @imre_datetime_fromisoformat(ptr)
declare ptr @imre_calendar_combine(ptr, ptr, i64)
declare ptr @imre_calendar_replace(ptr, i64, i64, i64, i64, i64, i64, i64, i64, i64, i1)
declare ptr @imre_calendar_astimezone(ptr, ptr)
declare i1 @imre_calendar_is_datetime(ptr)
declare ptr @imre_calendar_zone(ptr, i64)
declare ptr @imre_calendar_month_grid(i64, i64)
declare ptr @imre_calendar_instance_grid(i64, i64, i64)
declare i64 @imre_calendar_firstweekday()
declare i8 @imre_calendar_setfirstweekday(i64)
declare ptr @imre_calendar_utc()
declare ptr @imre_calendar_zone_limit(i1)
declare ptr @imre_calendar_now(i64)
declare ptr @imre_email_parsedate(ptr)
declare ptr @imre_email_format_datetime(ptr, i1)
declare ptr @imre_email_formatdate(i32, i64, i1, i1)
declare ptr @imre_calendar_shift(ptr, ptr, i1)
declare ptr @imre_calendar_negate(ptr)
declare i64 @imre_calendar_field(ptr,i64)
declare i64 @imre_calendar_tzinfo(ptr)
declare i64 @imre_calendar_offset(ptr)
declare ptr @imre_calendar_zoneoffset(ptr)
declare ptr @imre_calendar_zonename(ptr)
declare ptr @imre_calendar_text(ptr,i1)
declare double @imre_calendar_seconds(ptr)
declare i1 @imre_calendar_truth(ptr)
declare i1 @imre_calendar_equal_optional(i64,i64)
declare i32 @imre_calendar_compare(ptr,ptr,i1)
declare i32 @imre_calendar_date_order(ptr,ptr,i8)
declare ptr @imre_log_clock_new(i64, i64, i64, i64, i8, i64)
declare i32 @imre_log_clock_compare(ptr, ptr)
declare i64 @imre_log_clock_part(ptr, i64)
declare void @imre_log_file_close(ptr)
declare void @imre_log_file_flush(ptr)
declare i64 @imre_log_file_stream(ptr)
declare ptr @imre_log_file_filename(ptr)
declare i64 @imre_log_file_interval(ptr)
declare i64 @imre_log_file_rollover_at(ptr)
declare ptr @imre_log_file_when(ptr)
declare ptr @imre_log_file_suffix(ptr)
declare i64 @imre_log_file_count(ptr)
declare i1 @imre_log_file_utc(ptr)
declare i1 @imre_log_file_delay(ptr)
declare i64 @imre_log_file_at_time(ptr)
declare i64 @imre_log_file_compute_int(ptr, i64)
declare double @imre_log_file_compute_float(ptr, double)
declare ptr @imre_log_file_deletions(ptr)
declare i1 @imre_log_file_should_roll(ptr)
declare void @imre_log_file_roll(ptr)
declare ptr @imre_formatter_new(i64,i64,ptr,i1,i64)
declare ptr @imre_formatter_stack(ptr,ptr)
declare ptr @imre_formatter_text(ptr)
declare i64 @imre_formatter_date(ptr)
declare ptr @imre_formatter_default_time(ptr)
declare i64 @imre_formatter_default_msec(ptr)
declare i1 @imre_formatter_uses_time(ptr)
declare ptr @imre_formatter_format(ptr,ptr)
declare ptr @imre_formatter_message(ptr,ptr)
declare ptr @imre_formatter_time(ptr,ptr,i64)
declare void @imre_formatter_utc(ptr,i1)
declare void @imre_formatter_set_date(ptr,i64)
declare void @imre_formatter_set_default_time(ptr,ptr)
declare void @imre_formatter_set_default_msec(ptr,i64)
declare i1 @imre_logrecord_flag(i64)
declare void @imre_logrecord_set_flag(i64,i1)
declare ptr @imre_logrecord_dictionary(ptr)
declare i1 @imre_logrecord_hasattr(ptr,ptr)
declare ptr @imre_logrecord_field_view(ptr,ptr,ptr)
declare void @imre_logrecord_extra(ptr, i64)
declare ptr @imre_logrecord_new(i64,i32,i64,i32,i64,i32,i64,i32,i64,i32,i64,i32,i64,i32,i64,i32,i64,i32)
declare void @imre_logrecord_put(ptr,ptr,i64,i32)
declare void @imre_logrecord_update(ptr,ptr)
declare i64 @imre_logrecord_read(ptr,ptr,i32)
declare ptr @imre_logrecord_message(ptr)
declare ptr @imre_logrecord_repr(ptr)
declare ptr @imre_log_get(i64)
declare void @imre_log_handler_register(ptr, ptr, i1)
declare void @imre_log_handler_rename(ptr, i64, i64)
declare ptr @imre_log_lock_new()
declare i1 @imre_log_lock_acquire(ptr, i1, double)
declare i1 @imre_log_lock_acquire_int(ptr, i1, i64)
declare void @imre_log_lock_release(ptr)
declare i1 @imre_log_lock_enter(i64)
declare void @imre_log_lock_exit(i64)
declare i1 @imre_log_lock_owned(ptr)
declare i1 @imre_log_lock_locked(ptr)
declare i64 @imre_log_lock_count(ptr)
declare void @imre_log_lock_reset(ptr)
declare i64 @imre_log_handler_lookup(ptr)
declare ptr @imre_log_handler_names()
declare void @imre_log_print_active_exception()
declare ptr @imre_log_new(ptr, i64)
declare void @imre_log_add_level(i64, ptr)
declare ptr @imre_log_level_name(i64)
declare i64 @imre_log_level_for_name(ptr)
declare i64 @imre_log_invalid_level(ptr)
declare void @imre_log_disable(i64)
declare ptr @imre_log_enabled_cache(ptr)
declare ptr @imre_log_names()
declare ptr @imre_log_numbers()
declare ptr @imre_log_names_copy()
declare i64 @imre_union_from_object(i64)
declare i64 @imre_union_from_float(i64, i1)
declare i64 @imre_union_into_float(i64, i1)
declare i64 @imre_union_from_int(i64)
declare i64 @imre_union_into_int(i64)
declare void @imre_log_dict_config(ptr)
declare void @imre_log_typed_dict_config(ptr, i64)
declare void @imre_log_file_config(ptr, i8, i1, i64)
declare i1 @imre_log_disabled(ptr)
declare void @imre_log_set_disabled(i1, ptr)
declare ptr @imre_log_manager_new(i64)
declare ptr @imre_log_manager(ptr)
declare i64 @imre_log_manager_root(ptr)
declare i64 @imre_log_manager_disable(ptr)
declare void @imre_log_manager_set_disable(ptr, i64)
declare i1 @imre_log_propagate(ptr)
declare void @imre_log_set_propagate(i1, ptr)
declare i1 @imre_log_has_handlers(ptr)
declare i1 @imre_log_is_enabled(ptr, i64)
declare void @imre_log_routed_record(ptr, i64, ptr, i1)
declare ptr @imre_log_handlers(ptr)
declare void @imre_log_add_handler(ptr, ptr)
declare void @imre_log_remove_handler(ptr, ptr)
declare i64 @imre_text_output_write(ptr, ptr)
declare void @imre_text_output_flush(ptr)
declare ptr @imre_text_output_file(ptr)
declare ptr @imre_log_name(ptr)
declare i64 @imre_log_parent(ptr)
declare ptr @imre_log_root(ptr)
declare i64 @imre_log_level(ptr)
declare i64 @imre_log_effective_level(ptr)
declare ptr @imre_log_children(ptr)
declare void @imre_log_set_level(ptr, i64)
declare ptr @imre_regex_group(ptr, i64, i32)
declare ptr @imre_regex_groupdict(ptr)
declare ptr @imre_regex_groupdict_union(ptr)
declare ptr @imre_regex_finditer(ptr, ptr)
declare ptr @imre_regex_finditer_positions(ptr, ptr)
declare i32 @imre_regex_present(ptr, i64, i32)
declare i64 @imre_regex_bound(ptr, i64, i32, i32)
declare ptr @imre_str_get(ptr, i64)
declare i64 @imre_str_get_codepoint(ptr, i64)
declare ptr @imre_module_parent_prefix(ptr)
declare i64 @imre_module_cache_from_origin(i64, ptr)
declare void @imre_cache_paths_init(i32)
declare i64 @imre_cache_config_get(i32)
declare void @imre_cache_config_set(i32, i64)
declare ptr @imre_cache_path_tag()
declare ptr @imre_cache_from_source(ptr, ptr, ptr)
declare ptr @imre_source_from_cache(ptr, ptr)
declare void @imre_cache_debug_validate(i32, i32)
declare ptr @imre_str_slice(ptr, i64, i64, i64)
declare ptr @imre_float_count(double, i32, i64)
declare ptr @imre_progression(i64, i64, i64)
declare i64 @imre_range_index(i64, i64, i64, i64)
declare ptr @imre_tee(i32, i64, ptr)
declare ptr @imre_islice(i32, i64, i64, i64, i64)
declare i64 @imre_tuple_len(ptr)
declare i64 @imre_tuple_get(ptr, i64)
declare ptr @imre_tuple_slice(ptr, i64, i64, i64)
declare ptr @imre_tuple_repeat(ptr, i64)
declare ptr @imre_tuple_concat(ptr, ptr)
declare ptr @imre_tuple_buffer_new()
declare i32 @imre_tuple_buffer_push(ptr, i32, i64)
declare ptr @imre_tuple_buffer_finish(ptr)
declare ptr @imre_cycle(i32, i64)
declare ptr @imre_batched(i32, i64, i64, i32)
declare ptr @imre_shared_zip(i32, i64, i64, i32)
declare ptr @imre_iterable_cursor(i32, i64)
declare ptr @imre_accumulate_cursor(i32, i64, i32, i64)
declare ptr @imre_iterable_tuple(i32, i64)
declare ptr @imre_list_chain(i32, i64, i64)
declare ptr @imre_product_pools(ptr)
declare ptr @imre_combinatorial(i32, i64, ptr, ptr, i64)
declare i64 @imre_cursor_length_hint(ptr, i64)
declare ptr @imre_generator_cursor(ptr)
declare ptr @imre_tokenizer(ptr, ptr, i32, i32)
declare ptr @imre_record_cursor(ptr, i32)
declare ptr @imre_cursor_identity_address(ptr)
declare i64 @imre_cursor_next_required(ptr)
declare ptr @imre_bytes_until(ptr, ptr)
declare ptr @imre_repeat(i32, i64, i64)
declare ptr @imre_formatter_parser(ptr, ptr)
declare ptr @imre_formatter_field_name_split(ptr, ptr, ptr)
declare ptr @imre_str_iter(ptr)
declare ptr @imre_str_reverse_iter(ptr)
declare ptr @imre_str_int_list(ptr)
declare i64 @imre_str_try_digit_sums(ptr, ptr)
declare void @imre_str_retain(ptr)
declare void @imre_str_release(ptr)
declare void @imre_print_str(ptr)
declare i32 @imre_print_parts(ptr, i64)
declare i64 @imre_str_len(ptr)
declare i32 @imre_str_truthy(ptr)
declare i32 @imre_bytes_truthy(ptr)
declare i32 @imre_str_contains(ptr, ptr)
declare i32 @imre_str_list_contains(ptr, ptr)
declare void @imre_str_list_remove(ptr, ptr)
declare i32 @imre_int_list_contains(i64, ptr)
declare void @imre_enum_display_table(ptr, i64, ptr)
declare i64 @imre_enum_lookup(ptr, i64, i64)
declare i64 @imre_enum_lookup_int(i64, i64, i64)
declare i64 @imre_enum_find_int(i64, i64, i64)
declare void @imre_http_enum_table(ptr)
declare ptr @imre_enum_string(i64)
declare ptr @imre_enum_object(i64)
declare i64 @imre_enum_lookup_object(ptr, i64, i64)
declare i32 @imre_str_equal(ptr, ptr)
declare i32 @imre_str_slice_equal(ptr, i64, i64, ptr, i64, i64)
declare i32 @imre_str_compare(ptr, ptr)
declare ptr @imre_class_name_part(ptr, i32)
declare i32 @imre_optional_int_equal(i64, i64)
declare i32 @imre_optional_str_equal(i64, i64)
declare i64 @imre_int_parse(ptr)
declare i64 @imre_int_parse_bytes(ptr)
declare i64 @imre_int_parse_hex(ptr)
declare void @imre_i64_zero_divisor()
declare void @imre_i64_negative_shift()
declare i64 @imre_i64_parse(ptr)
declare i64 @imre_i64_parse_hex(ptr)
declare i64 @imre_i64_parse_bytes(ptr)
declare i64 @imre_i64_from_float(double)
declare ptr @imre_input()
declare ptr @imre_getpass(ptr, ptr, ptr)
declare ptr @imre_input_select_stdout()
declare ptr @imre_input_finish(ptr, ptr)
declare ptr @imre_chr(i64)
declare void @imre_random_shuffle_int_list(ptr)
declare void @imre_random_shuffle_list(ptr)
declare void @imre_random_seed_none()
declare void @imre_random_seed_int(i64)
declare void @imre_random_seed_str(ptr)
declare void @imre_random_seed_bytes(ptr)
declare void @imre_random_single_thread()
declare double @imre_random_float()
declare i64 @imre_random_bits(i64)
declare i64 @imre_random_choice_index(i64)
declare i64 @imre_secrets_choice_index(i64)
declare i64 @imre_random_progression(i64, i64, i64, i32)
declare i64 @imre_ord(i64, i32)
declare i64 @imre_int_pow(i64, i64)
declare double @imre_int_negative_pow(i64, i64)
declare double @imre_float_integer_pow(double, i64)
declare double @imre_nonnegative_pow(double, double)
declare double @pow(double, double)
declare i64 @imre_int_modpow(i64, i64, i64)
declare nonnull ptr @imre_list_new()
declare ptr @imre_list_accumulate(ptr, i64)
declare ptr @imre_collect_int_cursor(ptr)
declare i64 @imre_list_sum_word(ptr, i64)
declare i64 @imre_dict_sum_word(ptr, i64)
declare i64 @imre_list_slice_sum_word(ptr, i64, i64, i64)
declare i64 @imre_sumprod_word(ptr, ptr)
declare i64 @imre_list_sum(ptr, i64)
declare i64 @imre_list_slice_sum(ptr, i64, i64, i64)
declare i32 @imre_list_all_i32(ptr, i64, i64, i64)
declare void @imre_list_reserve_range(ptr, i64, i64, i64, i64)
declare void @imre_list_retain(ptr)
declare void @imre_list_release(ptr)
"#);
    writeln!(
        output,
        "{BYTE_OUTPUT_APPEND}
{BYTE_OUTPUT_APPEND_PAIR}
{WEAK_PROXY_TARGET}
{LIST_GET}
{LIST_SET}
{LIST_ADD_AT}
{LIST_GET_INDEX}
{LIST_SET_INDEX}
{LIST_BORROW}
{LIST_BORROW_INDEX}
declare i64 @imre_list_borrow_index_proven(ptr, i64) nounwind memory(argmem: read)
declare ptr @imre_list_data_readonly(ptr) nounwind memory(argmem: read)
declare ptr @imre_list_update_view(ptr, ptr)
declare ptr @imre_list_walk_view(ptr, ptr)
declare ptr @imre_list_cached_walk(ptr, ptr)
declare void @imre_list_end_walk(ptr)
declare void @imre_list_index_error(i64, i32) nounwind cold
{LIST_COPY_INDEX}
{LIST_APPEND}
{LIST_APPEND_OWNED}
{LIST_APPEND_PAIR}
{LIST_POP}"
    )
    .unwrap();
    output.push_str(
        r#"declare i64 @imre_list_len(ptr nocapture readonly) nounwind memory(argmem: read)
declare i64 @imre_list_bisect_left(ptr, i64)
declare i64 @imre_list_bisect_right(ptr, i64)
declare i64 @imre_list_bisect_left_bounds(ptr, i64, i64, i64)
declare i64 @imre_list_bisect_right_bounds(ptr, i64, i64, i64)
declare i64 @imre_tuple_bisect_left(ptr, i64)
declare i64 @imre_tuple_bisect_right(ptr, i64)
declare i64 @imre_tuple_bisect_left_bounds(ptr, i64, i64, i64)
declare i64 @imre_tuple_bisect_right_bounds(ptr, i64, i64, i64)
declare ptr @imre_list_repeat(ptr, i64)
declare ptr @imre_list_slice(ptr, i64, i64, i64)
declare ptr @imre_seq_slice(ptr, i64, i64, i64)
declare void @imre_range_step_zero()
declare i64 @llvm.abs.i64(i64, i1 immarg)
declare i64 @llvm.ctpop.i64(i64)
declare i64 @llvm.ctlz.i64(i64, i1 immarg)
declare void @llvm.assume(i1)
declare { i64, i1 } @llvm.sadd.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.ssub.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.smul.with.overflow.i64(i64, i64)
"#,
    );
}

/// Expose zero-owner cleanup to LLVM even when the runtime is linked without LTO.
/// After mem2reg, a cleared or never-filled slot needs no runtime call at all.
fn nullable_pointer_helpers() -> String {
    let mut output = String::new();
    for family in ["str", "object", "record", "list"] {
        for operation in ["release", "retain"] {
            writeln!(
                output,
                r#"
define internal void @{family}_{operation}_if_present(ptr %value) alwaysinline {{
entry:
  %absent = icmp eq ptr %value, null
  br i1 %absent, label %done, label %present
present:
  call void @imre_{family}_{operation}(ptr %value)
  br label %done
done:
  ret void
}}"#
            )
            .unwrap();
        }
    }
    output
}

fn integer_helpers() -> String {
    let mut output = String::new();
    for operation in ["retain", "release"] {
        write_integer_reference(&mut output, operation, &[false, true]);
    }
    output.push_str(&bitwise_helpers());
    output
}

/// The low bit distinguishes an immediate integer from an owned heap reference.
fn write_integer_reference(output: &mut String, operation: &str, nonzero_forms: &[bool]) {
    writeln!(
        output,
        r#"
define internal void @{operation}_int_heap(i64 %value) cold noinline {{
entry:
  call void @imre_int_{operation}(i64 %value)
  ret void
}}"#
    )
    .unwrap();
    for &nonzero in nonzero_forms {
        let (suffix, presence, immediate) = if nonzero {
            ("_nonzero", "", "%small")
        } else {
            (
                "",
                "  %absent = icmp eq i64 %value, 0\n  %immediate = or i1 %small, %absent\n",
                "%immediate",
            )
        };
        writeln!(
            output,
            r#"
define internal void @{operation}_int{suffix}(i64 %value) alwaysinline {{
entry:
  %tag = and i64 %value, 3
  %small = icmp ne i64 %tag, 0
{presence}  br i1 {immediate}, label %done, label %big, !prof !1
big:
  call void @{operation}_int_heap(i64 %value)
  br label %done
done:
  ret void
}}"#
        )
        .unwrap();
    }
}

const INTEGER_SIGN: &str = r#"
define internal i32 @int_sign(i64 %value) alwaysinline {
entry:
  %small = trunc i64 %value to i1
  br i1 %small, label %tagged, label %heap, !prof !1
tagged:
  %negative = icmp slt i64 %value, 1
  %positive = icmp sgt i64 %value, 1
  %below = sext i1 %negative to i32
  %above = zext i1 %positive to i32
  %sign = or i32 %below, %above
  ret i32 %sign
heap:
  %sign_big = call i32 @imre_int_compare(i64 %value, i64 1) cold
  ret i32 %sign_big
}
"#;

/// Tagged add, subtract and multiply used by checked integer operations.
/// Overflow promotes an unbounded input. For a bounded operation it violates the
/// range proof, so the immediate result carries the same poison as a signed no-wrap operation.
fn write_integer_arithmetic(output: &mut String, op: Binary) {
    let wrapping = matches!(op, Binary::Wrap64(_));
    let (op, intrinsic, number) = match op.under_no_overflow() {
        Binary::Add => ("add", "sadd", 0),
        Binary::Subtract => ("sub", "ssub", 1),
        Binary::Multiply => ("mul", "smul", 2),
        _ => unreachable!("expected integer addition, subtraction or multiplication"),
    };
    let (left, decode) = if op == "mul" {
        ("%x", "  %x = ashr i64 %a, 1\n")
    } else {
        ("%a", "")
    };
    // At an existing owner boundary the immediate encoding can be
    // updated directly. Keep the wide fallback cold and make its policy
    // explicit. The wrapping path never asserts a no-overflow proof.
    let (prefix, parameters, bounded, result, fallback) = if wrapping {
        (
            "word_",
            "",
            "false",
            "%result",
            format!(
                r#"  %x_wide = call i64 @low_word(i64 %a)
  %y_wide = call i64 @low_word(i64 %b)
  %raw = {op} i64 %x_wide, %y_wide
  %slow = call i64 @wrap_word(i64 %raw)"#
            ),
        )
    } else {
        (
            "",
            ", i1 %bounded",
            "%bounded",
            "%exact",
            format!("  %slow = call i64 @imre_int_binary(i64 %a, i64 %b, i32 {number}) cold"),
        )
    };
    let assumption = if wrapping {
        ""
    } else {
        "  %exact = select i1 %overflow, i64 poison, i64 %result\n"
    };
    write!(
        output,
        r#"
define internal i64 @int_{prefix}{op}(i64 %a, i64 %b{parameters}) alwaysinline {{
entry:
  %both = and i64 %a, %b
  %tag = and i64 %both, 1
  %small = icmp eq i64 %tag, 1
  %immediate = or i1 {bounded}, %small
  br i1 %immediate, label %fast, label %big, !prof !1
fast:
{decode}  %right = sub i64 %b, 1
  %pair = call {{ i64, i1 }} @llvm.{intrinsic}.with.overflow.i64(i64 {left}, i64 %right)
  %result = extractvalue {{ i64, i1 }} %pair, 0
  %overflow = extractvalue {{ i64, i1 }} %pair, 1
  %promote = select i1 {bounded}, i1 false, i1 %overflow
  br i1 %promote, label %big, label %done, !prof !0
done:
{assumption}  %encoded = or i64 {result}, 1
  ret i64 %encoded
big:
{fallback}
  ret i64 %slow
}}
"#
    )
    .unwrap();
}

/// A power of two has a nonnegative Python remainder even for negative dividends.
fn remainder_mask(divisor: i64) -> Option<i64> {
    (divisor > 0 && (divisor as u64).is_power_of_two()).then(|| divisor - 1)
}

/// Decoded small integers cannot overflow i64 division. Guard zero before any
/// division, apply Python's floor/sign rule, and promote MIN_SMALL / -1 rather
/// than wrapping its result back into a tagged integer.
/// A successful result is never raw zero. Only the runtime fallback can
/// install an exception. Convert its tagged placeholder to the checked-word
/// sentinel here so ordinary division does not read thread-local state.
fn division_helper(op: Binary) -> String {
    let (name, number) = match op {
        Binary::FloorDivide => ("floordiv", 3),
        Binary::Modulo => ("mod", 4),
        _ => unreachable!("expected integer floor division or remainder"),
    };
    let mut fast = body::FunctionBody::new("fast", "slow");
    let result = fast.small_division(op, "%x", "%y", true, None);
    if op == Binary::FloorDivide {
        let over = fast.instruction(format!("icmp sgt i64 {result}, 4611686018427387903"));
        fast.branch(&over, "slow", "done");
    } else {
        fast.jump("done");
    }
    format!(
        r#"
define internal i64 @int_{name}(i64 %a, i64 %b) alwaysinline {{
entry:
  %both = and i64 %a, %b
  %tag = and i64 %both, 1
  %small = icmp eq i64 %tag, 1
  %nonzero_divisor = icmp ne i64 %b, 1
  %can_fast = and i1 %small, %nonzero_divisor
  br i1 %can_fast, label %fast, label %slow
fast:
  %x = ashr i64 %a, 1
  %y = ashr i64 %b, 1
{fast}done:
  %shift = shl i64 {result}, 1
  %encoded = or i64 %shift, 1
  ret i64 %encoded
slow:
  %fallback = call i64 @imre_int_binary(i64 %a, i64 %b, i32 {number})
  %pending = call i32 @imre_error_pending()
  %failed = icmp ne i32 %pending, 0
  %result = select i1 %failed, i64 0, i64 %fallback
  ret i64 %result
}}
"#,
        fast = fast.code
    )
}

/// Two short inputs stay short. For nonnegative inline operands, the
/// extended tag is bit 62 and the lower 62 bits have a common encoding
/// after a one-bit adjustment. Signed mixed inputs use the general path.
/// Shifts guard LLVM's count and signed
/// overflow constraints before falling back to arbitrary-precision arithmetic.
fn bitwise_helpers() -> String {
    let mut output = String::new();
    output.push_str(include_str!("llvm/int_xor.ll"));
    for (op, number) in [("and", 5), ("or", 6)] {
        // Neither a negative short nor two wide values make an invalid
        // pair on their own. Only a mixed-width pair with a negative
        // short needs signed extension beyond the inline positive range.
        writeln!(
            output,
            r#"
define internal i64 @int_{op}(i64 %a, i64 %b) alwaysinline {{
entry:
  %both = and i64 %a, %b
  %tag = and i64 %both, 1
  %small = icmp eq i64 %tag, 1
  br i1 %small, label %fast, label %extended, !prof !1
fast:
  %result = {op} i64 %a, %b
  %encoded = or i64 %result, 1
  ret i64 %encoded
extended:
  %at = and i64 %a, 3
  %bt = and i64 %b, 3
  %ax = icmp eq i64 %at, 2
  %bx = icmp eq i64 %bt, 2
  %ia = icmp ne i64 %at, 0
  %ib = icmp ne i64 %bt, 0
  %inlines = and i1 %ia, %ib
  %an = icmp slt i64 %a, 0
  %bn = icmp slt i64 %b, 0
  %mixed = xor i1 %ax, %bx
  %smallnegative = select i1 %ax, i1 %bn, i1 %an
  %outofrange = and i1 %mixed, %smallnegative
  %slowpath = select i1 %inlines, i1 %outofrange, i1 true
  br i1 %slowpath, label %slow, label %scalar, !prof !0
scalar:
  %ahalf = lshr i64 %a, 1
  %bhalf = lshr i64 %b, 1
  %av = select i1 %ax, i64 %ahalf, i64 %a
  %bv = select i1 %bx, i64 %bhalf, i64 %b
  %combined = {op} i64 %av, %bv
  %short = or i64 %combined, 1
  %long = shl i64 %short, 1
  %wide = {op} i1 %ax, %bx
  %word = select i1 %wide, i64 %long, i64 %short
  ret i64 %word
slow:
  %fallback = call i64 @imre_int_binary(i64 %a, i64 %b, i32 {number}) cold
  ret i64 %fallback
}}"#
        )
        .unwrap();
    }
    write_shift_helper(&mut output, Binary::LeftShift);
    output
}

fn write_shift_helper(output: &mut String, shift: Binary) {
    let (op, number, calculation) = match shift {
        Binary::LeftShift => (
            "lshift",
            8,
            r#"  %safe_count = icmp ult i64 %y, 63
  br i1 %safe_count, label %shift, label %slow
shift:
  %result = shl i64 %x, %y
  %restored = ashr i64 %result, %y
  %lost = icmp ne i64 %restored, %x
  %under = icmp slt i64 %result, -4611686018427387904
  %over = icmp sgt i64 %result, 4611686018427387903
  %outside = or i1 %under, %over
  %overflow = or i1 %lost, %outside
  br i1 %overflow, label %slow, label %done"#,
        ),
        Binary::RightShift => (
            "rshift",
            9,
            r#"  %within = icmp ult i64 %y, 63
  %count = select i1 %within, i64 %y, i64 63
  %result = ashr i64 %x, %count
  br label %done"#,
        ),
        _ => unreachable!("expected an integer shift"),
    };
    writeln!(
        output,
        r#"
define internal i64 @int_{op}(i64 %a, i64 %b) alwaysinline {{
entry:
  %both = and i64 %a, %b
  %tag = and i64 %both, 1
  %small = icmp eq i64 %tag, 1
  %nonnegative = icmp sge i64 %b, 1
  %can_fast = and i1 %small, %nonnegative
  br i1 %can_fast, label %fast, label %slow
fast:
  %x = ashr i64 %a, 1
  %y = ashr i64 %b, 1
{calculation}
done:
  %shifted = shl i64 %result, 1
  %encoded = or i64 %shifted, 1
  ret i64 %encoded
slow:
  %fallback = call i64 @imre_int_binary(i64 %a, i64 %b, i32 {number})
  ret i64 %fallback
}}"#
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn a_single_module_random_stream_requires_a_closed_single_thread_entry() {
        let activation = "call void @imre_random_single_thread()";
        let simple = "import random\nprint(random.random())\n";
        let threaded = "import random\nimport threading\ndef draw() -> None:\n    print(random.random())\nt = threading.Thread(target=draw)\nt.start()\nt.join()\n";
        let normal = CompileOptions::default();
        assert!(compile(simple, &normal).unwrap().contains(activation));
        let plain = CompileOptions {
            plain_native: true,
            ..Default::default()
        };
        assert!(!compile(simple, &plain).unwrap().contains(activation));
        let worker = compile(threaded, &normal).unwrap();
        assert!(worker.contains("call void @imre_thread_start("));
        assert!(!worker.contains(activation));
    }

    #[test]
    fn recursion_on_a_separate_path_does_not_count_bounded_leaf_frames() {
        let program = "def sibling(x: int) -> int:\n    return x + 7\ndef end(x: int) -> int:\n    return x + 3\ndef visit(n: int) -> int:\n    if n:\n        return visit(n - 1)\n    return end(n)\nprint(sibling(visit(5)))\n";
        let options = CompileOptions::default();
        let depth = |llvm: &str, id: usize| {
            let marker = format!("define internal i64 @fn_{id}(");
            let body = llvm
                .split_once(&marker)
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            assert_eq!(
                body.contains("@active_recursion_enter("),
                body.contains("@active_recursion_leave(")
            );
            body.contains("@active_recursion_enter(")
        };
        let llvm = compile(program, &options).unwrap();
        assert!(!depth(&llvm, 0));
        assert!(depth(&llvm, 1));
        let changed = format!("import sys\nsys.setrecursionlimit(50)\n{program}");
        let llvm = compile(&changed, &options).unwrap();
        assert!(depth(&llvm, 0));
        assert!(depth(&llvm, 1));
    }

    #[test]
    fn active_frame_cells_stay_on_the_thread_that_owns_them() {
        let program = "def visit(n: int) -> int:\n    if n:\n        return visit(n-1)\n    return n\nprint(visit(3))\n";
        let plain = CompileOptions {
            plain_native: true,
            ..Default::default()
        };
        let fallback = compile(program, &plain).unwrap();
        assert!(!fallback.contains("@active_start"));
        assert!(fallback.contains("call void @imre_recursion_enter()"));
        let threaded = format!(
            "import threading\n{program}def run() -> None:\n    print(visit(2))\nt = threading.Thread(target=run)\nt.start()\nt.join()\n"
        );
        let worker = compile(&threaded, &CompileOptions::default()).unwrap();
        assert!(worker.contains("call void @imre_thread_start("));
        assert!(!worker.contains("@active_start"));
        assert!(worker.contains("call i32 @imre_error_pending()"));
    }

    #[test]
    fn recursive_entry_passes_the_checked_signature_to_one_python_frame() {
        let llvm = compile(
            "def copy(text: str) -> str:\n    return text\ndef choose(n: int, x: float, b: bool, text: str) -> str:\n    if n:\n        return choose(n - 1, x, b, text)\n    return copy(text)\nprint(choose(2, 1.0, True, 'ok'))\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert_eq!(llvm.matches("call void @imre_on_call_stack(").count(), 1);
        assert!(llvm.contains("alloca { ptr, i64, double, i1, ptr }"));
        let (_, body) = llvm
            .split_once("define internal void @fn_1.frame(")
            .unwrap();
        let (body, _) = body.split_once("\n}").unwrap();
        assert_eq!(
            body.matches("call void @active_recursion_enter()").count(),
            1
        );
        assert_eq!(
            body.matches("call void @active_recursion_leave()").count(),
            1
        );
        assert_eq!(llvm.matches("call void @active_start()").count(), 1);
        assert!(llvm.contains("load atomic i32, ptr %cell monotonic, align 4"));
        assert!(llvm.contains("call void @imre_recursion_enter()"));
        assert!(body.contains("call ptr @fn_1("));
    }

    #[test]
    fn character_membership_shares_only_stable_character_lookups() {
        let llvm = compile(
            "def check(s: str, i: int, j: int) -> bool:\n    return (s[i] == '+' or '🦊' == s[i] or s[i] == '.') and (s[i] != '/' and s[j] != ':')\n\nprint(check('ab', 0, 1))\n",
            &CompileOptions::default(),
        ).unwrap();
        assert_eq!(llvm.matches("call i64 @imre_str_get_codepoint(").count(), 3);
    }

    #[test]
    fn repeated_scatter_add_requires_an_invariant_delta() {
        let source = include_str!("../../../tests/fixtures/primitives/indexed_add.py");
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = compile(source, &options).unwrap();
            let count = llvm.matches("call i64 @imre_list_repeat_add(").count();
            assert_eq!(count, usize::from(!plain_native));
        }
    }

    #[test]
    fn integer_list_updates_fuse_only_inert_addends() {
        let source = "def update(items: list[int], i: int, delta: int) -> None:
    items[i] += delta
    items[i] += -1
    items[i] += items.pop()
    items[i] -= 1
    items[i] -= -3
    items[i] -= 4611686018427387903
    items[i] -= -4611686018427387904
    items[i] -= delta
    items[i] -= items.pop()
";
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = compile(source, &options).unwrap();
            let fused = if plain_native { 0 } else { 5 };
            assert_eq!(llvm.matches("call i32 @imre_list_add_at(").count(), fused);
            assert_eq!(llvm.matches("call i64 @imre_list_get(").count(), 9 - fused);
            assert_eq!(llvm.matches("call i32 @imre_list_set(").count(), 9 - fused);
        }
    }

    #[test]
    fn integer_list_update_reuses_only_stable_storage() {
        let stable = function_body(
            "def add(items: list[int], n: int) -> None:
    while n > 0:
        n -= 1
        items[n] += 1
",
        );
        assert_eq!(stable.matches("@imre_list_update_view(").count(), 1);
        assert!(!stable.contains("@imre_list_add_at("));

        let decrement = function_body(
            "def take(items: list[int], n: int) -> None:
    while n > 0:
        n -= 1
        items[n] -= 1
",
        );
        assert_eq!(decrement.matches("@imre_list_update_view(").count(), 1);
        assert!(!decrement.contains("@imre_list_set"));

        let growing = function_body(
            "def add(items: list[int], other: list[int], n: int) -> None:
    while n > 0:
        n -= 1
        items[n] += 1
        other.append(n)
",
        );
        assert!(!growing.contains("@imre_list_update_view("));
        assert!(growing.contains("@imre_list_add_at("));
    }

    #[test]
    fn integer_dictionary_updates_keep_effectful_operands_after_lookup() {
        let llvm = compile(
            "class Row:\n    def __init__(self, amount: int):\n        self.amount = amount\n\ndef change(d: dict[str, int], row: Row, key: str):\n    d[key] += row.amount\n    d[key] -= 1\n    d[key] += d.pop(key)\n\nchange({'x': 2}, Row(3), 'x')\n",
            &CompileOptions::default(),
        ).unwrap();
        assert_eq!(
            llvm.matches("call void @imre_dict_accumulate_int(").count(),
            2
        );
        assert!(llvm.contains("call i64 @imre_dict_get("));
    }

    #[test]
    fn integer_dictionary_get_updates_fuse_both_operations() {
        let source = "def update(d: dict[str, int], k: str, initial: int, delta: int):
    d[k] = d.get(k, 0) + 1
    d[k] = d.get(k, initial) - delta
update({'a': 2}, 'b', 3, 4)
";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        let calls: Vec<_> = llvm
            .lines()
            .filter(|line| line.contains("call void @imre_dict_accumulate_default("))
            .collect();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].contains("i32 0)"));
        assert!(calls[1].contains("i32 1)"));
        assert!(!llvm.contains("call i64 @imre_dict_get_default("));
    }

    #[test]
    fn dictionary_get_updates_require_matching_locals_and_inert_operands() {
        let source = "def update(d: dict[str, int], other: dict[str, int], k: str, alt: str):
    d[alt] = d.get(k, 0) + 1
    other[k] = d.get(k, 0) + 1
    d[k] = d.get(k, d.pop(alt, 0)) + 1
    d[k] = d.get(k, 0) + d.pop(k)
update({'a': 2}, {'a': 5}, 'a', 'b')
";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(!llvm.contains("call void @imre_dict_accumulate_default("));
        assert_eq!(llvm.matches("call i64 @imre_dict_get_default(").count(), 4);
    }

    #[test]
    fn sorted_integer_sets_use_a_snapshot_without_an_iterator() {
        let source = "def snapshot(s: set[int]) -> list[int]:\n    for key in sorted(s):\n        print(key)\n    return sorted(s)\nprint(snapshot({2, 1}))\n";
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..CompileOptions::default()
            };
            let llvm = compile(source, &options).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_set_sorted_ints("),
                !plain_native
            );
            assert_eq!(llvm.contains("call ptr @imre_set_iter("), plain_native);
            assert_eq!(
                llvm.contains("call ptr @imre_set_sorted_snapshot("),
                !plain_native
            );
        }
    }

    #[test]
    fn set_constructor_copies_the_keys_of_an_exact_mapping() {
        let source = "def copy(d: dict[str, int]) -> set[str]:\n    return set(d)\nprint(len(copy({'key': 1})))\n";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call ptr @imre_key_union("));
    }

    #[test]
    fn set_constructors_iterate_concrete_sequences() {
        let source = "def from_list(xs: list[int]) -> set[int]:\n    return set(xs)\ndef from_bytes(xs: bytes) -> set[int]:\n    return set(xs)\ndef from_text(xs: str) -> set[str]:\n    return set(xs)\nprint(len(from_list([1, 2])), len(from_bytes(b'ab')), len(from_text('abc')))\n";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert_eq!(llvm.matches("call void @imre_set_add(").count(), 3);
    }

    #[test]
    fn nested_json_sort_only_borrows_pure_field_keys() {
        let source = r#"import json
rows = json.loads('{"rows":[{"k":"a"}]}')["rows"]
print(len(sorted(rows, key=lambda row: row["k"])))
print(len(sorted(rows, key=lambda row: row.get("k"))))
"#;
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..CompileOptions::default()
            };
            let llvm = compile(source, &options).unwrap();
            assert_eq!(
                llvm.matches("call ptr @imre_json_sorted_field(").count(),
                usize::from(!plain_native)
            );
        }
    }

    #[test]
    fn unread_module_patterns_are_validated_without_building_matchers() {
        let source = "import re
IGNORED = re.compile('abc')
OBSERVED = re.compile('def')
class Patterns:
    UNUSED = re.compile('ghi')
    READ = re.compile('jkl')
    ALSO = READ
def seen(text: str) -> bool:
    return bool(OBSERVED.match(text))
print(seen('def'))
print(bool(Patterns.ALSO.match('jkl')))
";
        let options = CompileOptions::default();
        let llvm = compile(source, &options).unwrap();
        assert_eq!(llvm.matches("call ptr @imre_regex_literal(").count(), 2);
        let error = compile(&source.replace("'abc'", "'('"), &options).unwrap_err();
        assert!(error.contains("unclosed group"));
    }

    #[test]
    fn ascii_fullmatch_predicates_need_neither_pattern_nor_match_objects() {
        let source = r#"import re
def check(s: str) -> None:
    print(re.fullmatch(r"[0-9a-fA-F]{64}", s) is None)
    print(bool(re.fullmatch(r"\w+", s, re.ASCII)))
check("a")
"#;
        let mut options = CompileOptions::default();
        let predicate = "call i1 @imre_regex_ascii_fullmatch(";
        let execute = "call ptr @imre_regex_execute(";
        let llvm = compile(source, &options).unwrap();
        assert_eq!(llvm.matches(predicate).count(), 2);
        assert!(!llvm.contains("call ptr @imre_regex_literal("));
        assert!(!llvm.contains(execute));

        let unicode = compile(&source.replace(", re.ASCII", ""), &options).unwrap();
        assert_eq!(unicode.matches(predicate).count(), 1);
        assert_eq!(unicode.matches(execute).count(), 1);

        options.plain_native = true;
        let plain = compile(source, &options).unwrap();
        assert!(!plain.contains(predicate));
        assert_eq!(plain.matches(execute).count(), 2);
    }

    #[test]
    fn fixed_patterns_compile_once_across_search_sites() {
        use crate::ir::{self, ExprKind};

        let graph = crate::modules::SourceGraph::single(
            "import re\n\ndef first(text: str) -> int:\n    if m := re.search('a+', text):\n        return m.start()\n    return -1\nprint(first('aa'))\nprint(bool(re.compile('a+').search('b')))\n",
        )
        .unwrap();
        let module = crate::frontend::lower(&graph).unwrap();
        let mut spellings = Vec::new();
        ir::walk_expressions(&module.entry.body, &mut |value| {
            if let ExprKind::Builtin(ir::Builtin::RegexCompile { .. }, _) = &value.kind {
                ir::children(value, |operand| spellings.push(&operand.kind));
            }
        });
        assert!(matches!(spellings.as_slice(), [ExprKind::Str(s)] if s == "a+"));
        let llvm = super::emit(&module, &crate::ranges::analyze(&module), false).unwrap();
        assert_eq!(llvm.matches("call ptr @imre_regex_literal(").count(), 1);
        assert_eq!(llvm.matches("call ptr @imre_regex_execute(").count(), 2);
        let cleanup = llvm
            .split_once("define internal void @imre_clear_literals(")
            .unwrap()
            .1;
        assert!(
            cleanup
                .split_once("\n}")
                .unwrap()
                .0
                .contains("call void @imre_object_release(")
        );
    }

    #[test]
    fn constant_latin1_encoding_decodes_the_buffer_directly() {
        let body = function_body(
            "def convert(data: bytes) -> str:\n    return str(data, 'IsO-8859-1')\nprint(convert(b'x'))",
        );
        assert!(body.contains("call ptr @imre_bytes_decode_latin1("));
        assert!(!body.contains("call ptr @imre_codec_lookup("));
    }

    #[test]
    fn bytes_text_allocation_errors_escape_nested_calls() {
        let llvm = compile(
            "def text(data: bytes) -> str:\n    return str(data)\ndef outer(data: bytes) -> str:\n    return text(data)\ntry:\n    print(outer(b'abc'))\nexcept MemoryError:\n    print('memory')\n",
            &CompileOptions::default(),
        )
        .unwrap();
        for call in ["call ptr @imre_bytes_str(", "call ptr @fn_0("] {
            let (_, after) = llvm.split_once(call).unwrap();
            let (body, _) = after.split_once("\n}").unwrap();
            assert!(body.contains("call i32 @imre_error_pending()"));
        }
    }

    #[test]
    fn log_record_repr_checks_for_field_allocation_failure() {
        let llvm = compile(
            r#"import logging
def show(text: str) -> str:
    record = logging.LogRecord("app", 20, "mod.py", 1, (text, text), (), None)
    try:
        return repr(record)
    except MemoryError:
        return "memory"
print(show("x"))
"#,
            &CompileOptions::default(),
        )
        .unwrap();
        let (_, after) = llvm.split_once("call ptr @imre_logrecord_repr(").unwrap();
        assert!(
            after
                .lines()
                .nth(1)
                .unwrap()
                .contains("call i32 @imre_error_pending()")
        );
    }

    #[test]
    fn exception_field_display_checks_for_allocation_failure() {
        let llvm = compile("def show(label: str, quoted: bool) -> str:\n    try:\n        raise SystemExit((label, label))\n    except SystemExit as error:\n        if quoted:\n            return repr(error.code)\n        return str(error.code)\nprint(show(\"text\", True))\n", &CompileOptions::default()).unwrap();
        for call in [
            "call ptr @imre_system_exit_code_text(",
            "call ptr @imre_exception_field_repr(",
        ] {
            let (_, after) = llvm.split_once(call).unwrap();
            assert!(
                after
                    .lines()
                    .nth(1)
                    .unwrap()
                    .contains("call i32 @imre_error_pending()")
            );
        }
    }

    #[test]
    fn boxed_equality_checks_errors_before_using_the_result() {
        let body = function_body(
            "from collections.abc import Mapping\n\ndef check(left: Mapping[str, object], right: Mapping[str, object]) -> None:\n    print(left['x'] == right['x'])\ncheck({'x': (1, 2)}, {'x': (3, 4)})\n",
        );
        let (_, result) = body
            .split_once("call i32 @imre_system_exit_code_equal(")
            .unwrap();
        let (before_test, _) = result.split_once("icmp ne i32").unwrap();
        assert!(before_test.contains("call i32 @imre_error_pending()"));
    }

    #[test]
    fn record_allocation_errors_escape_nested_calls() {
        let llvm = compile(
            "def make(n: int) -> tuple[int, int]:\n    return (n, 1)\ndef outer(n: int) -> tuple[int, int]:\n    return make(n)\ntry:\n    print(outer(3)[0])\nexcept MemoryError:\n    print(0)\n",
            &CompileOptions::default(),
        )
        .unwrap();
        let body = |name: &str| {
            llvm.split_once(&format!("define internal ptr @{name}("))
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0
        };
        assert!(body("fn_0").contains("call ptr @imre_record_try_new_sized("));
        assert!(body("fn_0").contains("icmp eq ptr "));
        assert!(body("fn_1").contains("call i32 @imre_error_pending()"));
        assert!(llvm.contains("call void @imre_record_error_init()"));
    }

    #[test]
    fn immutable_tuple_literals_use_lazy_roots() {
        let llvm = compile(
            "def frozen() -> tuple[tuple[int, int], str]:\n    return ((-1, 2 + 3), 'x')\ndef dynamic(n: int) -> tuple[int, str]:\n    return (n, 'x')\ndef mutable() -> tuple[list[int], int]:\n    return ([0], 1)\nprint(frozen()[0][0])\nprint(dynamic(2)[0])\nprint(mutable()[0][0])\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert_eq!(
            llvm.lines()
                .filter(|line| line.starts_with("@tuple_literal_"))
                .count(),
            2
        );
        let cleanup = llvm
            .split_once("define internal void @imre_clear_literals()")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert_eq!(
            cleanup.matches("call void @imre_record_release(").count(),
            2
        );
        let init = llvm
            .split_once("define internal void @imre_init_literals()")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(!init.contains("@imre_record_try_new"));
    }

    #[test]
    fn extended_positive_literals_need_no_root_or_bigint_parser() {
        let llvm = compile(
            "def number(flag: bool) -> int:\n    if flag:\n        return 4611686018427387904\n    return 9223372036854775807\nprint(number(True), number(False))\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(!llvm.contains("call i64 @imre_int_literal"));
        assert!(!llvm.lines().any(|line| line.starts_with("@literal_")));
        let edge = super::inline_literal("4611686018427387904").unwrap();
        assert_eq!(edge.operand, "2");
        assert!(!edge.small_integer);
        let last = super::inline_literal("9223372036854775807").unwrap();
        assert_eq!(last.operand, (u64::MAX - 1).to_string());
        assert!(!last.small_integer);
        assert!(super::inline_literal("9223372036854775808").is_none());
        assert!(super::inline_literal("-4611686018427387905").is_none());
    }

    #[test]
    fn repeated_bytes_and_heap_integer_constants_share_typed_roots() {
        let llvm = compile(
            "def data() -> bytes:\n    return b'18446744073709551616'\ndef number() -> int:\n    return 18446744073709551616\nprint(data())\nprint(b'18446744073709551616')\nprint(number())\nprint(18446744073709551616)\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert_eq!(
            llvm.lines()
                .filter(|line| line.starts_with("@literal_"))
                .count(),
            2
        );
        let eager = llvm
            .split_once("define internal void @imre_init_literals()")
            .unwrap()
            .1;
        let eager = eager.split_once("\n}").unwrap().0;
        assert!(!eager.contains("@imre_bytes_literal("));
        assert!(!eager.contains("@imre_int_literal("));
        assert_eq!(llvm.matches("call ptr @imre_bytes_literal(").count(), 1);
        assert_eq!(llvm.matches("call i64 @imre_int_literal(").count(), 1);
        assert!(llvm.contains("call void @imre_bytes_release(ptr %literal_"));
        assert!(llvm.contains("call void @imre_int_release(i64 %literal_"));
    }

    #[test]
    fn printed_additions_keep_checked_operations_in_order() {
        let body = function_body(
            "def show(s: str, f: float, values: dict[str, int]) -> None:\n    print(s + ':' + str(f) + ':' + str(values[s]))\n",
        );
        let (before, after) = body.split_once("call i64 @imre_dict_get(").unwrap();
        assert_eq!(
            before.matches("call ptr @imre_str_concat_parts(").count(),
            1
        );
        assert!(after.contains("call i32 @imre_print_parts("));
    }

    #[test]
    fn bounded_ascii_reads_can_share_a_concat_allocation() {
        let body = |last: &str| {
            function_body(&format!(
                "def group(value: int) -> str:\n    i = value % 4\n    return 'abcd'[i] + 'ABCD'[i] + 'wxyz'[{last}]\ndef later() -> int:\n    print('index')\n    return 0\nprint(group(7))\n"
            ))
        };
        let bounded = body("i");
        assert_eq!(
            bounded.matches("call ptr @imre_str_concat_parts(").count(),
            1
        );
        let unknown = body("value");
        assert!(unknown.matches("call ptr @imre_str_concat_parts(").count() >= 2);
        let effect = body("later() % 4");
        let (before, _) = effect.split_once("call i64 @fn_1(").unwrap();
        assert!(before.contains("call ptr @imre_str_concat_parts("));
    }

    #[test]
    fn list_addition_plans_only_unobservable_copies() {
        let body = function_body(
            "def joined(left: list[int], right: list[int]) -> list[int]:\n    return left + right\nprint(joined([1], [2]))",
        );
        assert_eq!(body.matches("call ptr @imre_list_parts(").count(), 1);
        assert!(!body.contains("call i32 @imre_list_append("));
        let slices = function_body(
            "def replace(rows: list[list[int]], i: int, cell: list[int]) -> list[list[int]]:\n    return rows[:i] + [cell] + rows[i+1:]\nprint(replace([[1]], 0, [2]))",
        );
        assert_eq!(slices.matches("call ptr @imre_seq_parts(").count(), 1);
        assert!(!slices.contains("call ptr @imre_seq_slice("));
    }

    #[test]
    fn effectful_list_addition_keeps_the_snapshot_and_polled_copy() {
        let body = function_body(
            "def joined(left: list[int]) -> list[int]:\n    return left[:] + later(left)\ndef later(row: list[int]) -> list[int]:\n    row.clear()\n    return row\nprint(joined([1]))",
        );
        let (before, _) = body.split_once("call ptr @fn_1(").unwrap();
        assert!(before.contains("call ptr @imre_list_slice("));
        assert!(!body.contains("call ptr @imre_list_parts("));
        assert_eq!(body.matches("call ptr @imre_list_new(").count(), 1);
        assert_eq!(body.matches("call i1 @imre_typed_interrupt(").count(), 2);
        assert_eq!(body.matches("call i32 @imre_list_append_owned(").count(), 2);
    }

    #[test]
    fn string_allocation_precedes_later_addition_operands() {
        let body = |expression: &str| {
            function_body(&format!(
                "def join(a: str, b: str) -> str:\n    return {expression}\ndef later() -> str:\n    print(1)\n    return 'end'\nprint(join('a', 'b'))\n"
            ))
        };
        let addition = body("a + b + later()");
        let (prefix, _) = addition.split_once("call ptr @fn_1(").unwrap();
        assert!(prefix.contains("call ptr @imre_str_concat("));
        assert!(prefix.contains("call i32 @imre_error_pending()"));

        let formatted = body("f'{a}{b}{later()}'");
        let (_, suffix) = formatted.split_once("call ptr @fn_1(").unwrap();
        assert!(suffix.contains("call ptr @imre_str_concat_parts("));
    }

    #[test]
    fn computed_strings_can_keep_their_buffer_for_a_literal_suffix() {
        let source = "import json\nprint(json.dumps([123], indent=2) + '\\n')\n";
        for plain_native in [true, false] {
            let options = CompileOptions {
                plain_native,
                ..CompileOptions::default()
            };
            let llvm = compile(source, &options).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_str_append_utf8_owned("),
                !plain_native
            );
        }
    }

    #[test]
    fn literal_wrappers_transfer_only_computed_text() {
        for (expression, wraps) in [
            ("'<%s>' % make(n)", true),
            ("'<' + make(n) + '>'", true),
            ("f'<{make(n)}>'", true),
            ("'<%% %s>' % make(n)", false),
            ("'<%s>' % text", false),
            ("'<' + text + '>'", false),
        ] {
            let source = format!(
                "def make(n: int) -> str: return 'é' * n\ndef wrap(n: int, text: str) -> str: return {expression}\nprint(wrap(32, 'x'))\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_str_surround_owned("),
                wraps,
                "{expression}"
            );
        }
    }

    #[test]
    fn long_concat_literals_use_rooted_fragments_and_the_direct_append() {
        let literal = "a literal that exceeds the inline string capacity";
        let llvm = compile(
            &format!("def build(empty: str) -> str:\n    value = empty\n    value = value + '{literal}'\n    return empty + '{literal}' + value\nprint(build(''))\n"),
            &CompileOptions::default(),
        ).unwrap();
        let body = llvm
            .split_once("define internal ptr @fn_0(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(body.contains("call ptr @imre_str_append_literal_owned("));
        assert!(body.contains("call ptr @imre_str_concat_parts("));
        assert!(body.contains("load ptr, ptr @literal_"));
    }

    #[test]
    fn string_constants_are_rooted_once_and_cleared_before_main_returns() {
        let llvm = compile(
            "def text() -> str:\n    return 'shared'\nprint('shared')\nprint(text())\n",
            &CompileOptions {
                address_sanitizer: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            llvm.matches("call ptr @imre_str_static_literal(").count(),
            1
        );
        for operation in ["init", "clear"] {
            assert!(llvm.contains(&format!(
                "define internal void @imre_{operation}_literals() sanitize_address {{"
            )));
        }
        let body = llvm
            .split_once("define internal ptr @fn_0(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(!body.contains("@imre_str_static_literal("));
        assert!(body.contains("@imre_str_retain("));
        let main = llvm.split_once("define i32 @main(").unwrap().1;
        assert_eq!(main.matches("call void @imre_init_literals()").count(), 1);
        assert_eq!(main.matches("call void @imre_clear_literals()").count(), 1);
        let (before_cleanup, exits) = main.split_once("call void @imre_clear_literals()").unwrap();
        assert!(before_cleanup.contains("call void @imre_report_unhandled("));
        assert!(exits.contains("call i32 @imre_finish_unhandled("));
        assert!(exits.contains("call i32 @imre_finish_stdio()"));
    }

    /// Classifies only assignments to a source slot, excluding its argument and
    /// zero-initialization stores. A generic replacement releases its old load
    /// immediately after publishing the new value.
    fn update_releases(body: &str, slot: usize) -> Vec<bool> {
        let lines = body.lines().collect::<Vec<_>>();
        lines
            .windows(2)
            .filter(|lines| {
                lines[0].trim_start().starts_with("store i64 %v")
                    && lines[0].ends_with(&format!(", ptr %local{slot}"))
            })
            .map(|lines| lines[1].contains("call void @release_int"))
            .collect()
    }

    /// Isolates source-function instructions from the always-emitted fallbacks.
    fn function_body(source: &str) -> String {
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        llvm.split_once("@fn_0(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0
            .to_owned()
    }

    #[test]
    fn field_replacement_uses_all_writers_including_aliases() {
        let body = |initial: &str| {
            function_body(&format!(
                r#"
class Cell:
    def __init__(self, start: int):
        self.value = start

def put(cell: Cell, change: int):
    cell.value = change

a = Cell({initial})
put(a, 3)
print(a.value)
"#
            ))
        };
        assert!(!body("7").contains("call void @release_int("));
        assert!(body("18446744073709551616").contains("call void @release_int("));
    }

    #[test]
    fn bounded_global_arithmetic_carries_borrowed_operand_facts() {
        let source = r#"
FACTOR = 3
offset = 4
def run(change: bool) -> int:
    global offset
    if change:
        offset = 2
    return FACTOR * offset + 1
print(run(True), run(False))
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(!llvm.contains("call i64 @int_mul("));
    }

    #[test]
    fn global_counter_owns_the_old_value_across_a_call() {
        let update = |rhs| {
            function_body(&format!(
                "def add(step: int):
    global count
    count += {rhs}

def reset():
    global count
    count = 0
    return 1

count = 1 << 100
add(3)
print(count)"
            ))
        };
        let direct = update("step");
        assert!(direct.contains("load i64, ptr @module_value_"));
        assert!(!direct.contains("@imre_list_"));
        assert!(!direct.contains("@retain_int"));

        let reentrant = update("reset()");
        let (before_reset, _) = reentrant.split_once("@fn_1(").unwrap();
        assert!(before_reset.contains("@retain_int"));
    }

    #[test]
    fn checked_integer_reads_borrow_only_until_a_possible_writer() {
        let read = |rhs| {
            function_body(&format!(
                "class Row:
    def __init__(self):
        self.label = 'row'
    def set(self, n: int):
        self.count = n
    def clear(self):
        self.count = 0

def larger(row: Row) -> bool:
    row.label = 'checked'
    return row.count > {rhs}

def reset(row: Row) -> int:
    row.clear()
    return 1

r = Row()
r.set(1 << 100)
print(larger(r))"
            ))
        };
        let direct = read("1");
        assert!(!direct.contains("@retain_int"), "{direct}");
        assert!(direct.contains("@imre_exception_new"), "{direct}");
        let changed = read("reset(row)");
        assert!(changed.contains("@retain_int"), "{changed}");
    }

    #[test]
    fn fixed_len_alias_emits_the_same_function_as_a_direct_call() {
        let source = "def size(s: str):\n    return ord(s)\nord = len\nprint(size('abc'))\n";
        let direct = function_body(&source.replace("ord(s)", "len(s)"));
        assert!(direct.contains("@imre_str_len("));
        assert_eq!(function_body(source), direct);
    }

    #[test]
    fn fixed_len_callback_reads_the_item_length_directly() {
        let body = |callback| {
            function_body(&format!(
                "def total(items: list[str]):\n    return sum(map({callback}, items))\nord = len\nprint(total(['é']))"
            ))
        };
        let direct = body("len");
        assert!(direct.contains("call i64 @imre_str_len("));
        assert_eq!(direct, body("ord"));
    }

    #[test]
    fn integer_list_literals_batch_pairs_and_append_the_odd_element() {
        let body = function_body(
            "def make(value: int) -> list[int]:\n    return [value, value + 1, value - 1]\nprint(len(make(3)))",
        );
        assert_eq!(body.matches("call i32 @imre_list_append_pair(").count(), 1);
        assert_eq!(body.matches("call i32 @imre_list_append_owned(").count(), 1);
    }

    #[test]
    fn conditional_integer_list_is_released_only_when_present_at_exit() {
        let body = function_body(
            "def choose(value: int, enabled: bool) -> int:\n    if enabled:\n        items = [value]\n        items.append(value + 1)\n        return items.pop()\n    return value\nprint(choose(4, True))",
        );
        assert!(body.contains("call void @list_release_if_present("));
    }

    #[test]
    fn factorials_guard_unknown_inputs_and_fold_proven_ones() {
        let body = |arg| {
            function_body(&format!(
                "from math import factorial\ndef score(n: int) -> int:\n    return factorial({arg})\n"
            ))
        };
        let bounded = body("n & 15");
        assert!(bounded.contains("@imre_small_factorials"), "{bounded}");
        assert!(!bounded.contains("@imre_math_factorial("), "{bounded}");
        let constant = body("6");
        assert!(constant.contains("i64 1441"), "{constant}");
        let negative = body("-1");
        assert!(!negative.contains("@imre_small_factorials"));
        assert!(negative.contains("@imre_math_factorial("));
        for arg in ["n", "n & 31"] {
            let wide = body(arg);
            assert!(wide.contains("@imre_small_factorials"), "{wide}");
            assert!(wide.contains("icmp ule i64"), "{wide}");
            assert!(wide.contains("@imre_math_factorial("), "{wide}");
        }
    }

    #[test]
    fn bounded_permutations_require_a_taggable_product() {
        let body = |args| {
            function_body(&format!(
                "from math import perm\ndef count(n: int) -> int:\n    return perm({args})\n"
            ))
        };
        let fixed = body("n & 63, 5");
        assert!(fixed.contains("mul nsw i64"), "{fixed}");
        assert!(!fixed.contains("@imre_math_perm("), "{fixed}");
        for args in ["(n & 3) + 2147483647, 2", "n & 63, n", "-1, 2"] {
            let fallback = body(args);
            assert!(fallback.contains("@imre_math_perm("), "{fallback}");
        }
    }

    #[test]
    fn bounded_combinations_preserve_the_checked_fallback() {
        let fixed = function_body(
            "from math import comb\ndef count(n: int) -> int:\n    return comb(n & 63, 5)\n",
        );
        assert!(fixed.contains("udiv exact i64"), "{fixed}");
        assert!(!fixed.contains("@imre_math_comb("), "{fixed}");
        for arguments in ["n, 2", "n & 63, n", "n & 1073741823, 8"] {
            let source = format!(
                "from math import comb\ndef count(n: int) -> int:\n    return comb({arguments})\n"
            );
            let body = function_body(&source);
            assert!(body.contains("@imre_math_comb("), "{body}");
        }
    }

    #[test]
    fn split_membership_only_borrows_across_a_plain_local_load() {
        let body = function_body(
            "def seen(s: str, keys: set[str]) -> bool:\n    fields = s.split('|')\n    return fields[1] not in keys\n",
        );
        assert!(body.contains("@imre_set_contains_field("), "{body}");
        assert!(!body.contains("@imre_str_field_at("), "{body}");

        let body = function_body(
            "def seen(s: str, keys: list[set[str]]) -> bool:\n    fields = s.split('|')\n    return fields[1] in keys[0]\n",
        );
        assert!(!body.contains("@imre_set_contains_field("), "{body}");
    }

    #[test]
    fn temporary_split_fields_can_use_the_original_text() {
        let body = function_body(
            "def field(s: str) -> str:\n    fields = s.split()\n    if len(fields) != 2:\n        raise ValueError('two fields required')\n    return fields[1]\n",
        );
        assert!(body.contains("@imre_str_field_spans("), "{body}");
        assert!(body.contains("@imre_str_field_at("), "{body}");
        assert!(!body.contains("@imre_str_split_whitespace("), "{body}");

        let body = function_body(
            "def guarded(s: str) -> bool:\n    fields = s.split('|')\n    if len(fields) > 10:\n        return fields[10] == '*'\n    return False\n",
        );
        assert!(body.contains("i32 11, i32 124, i1 false)"), "{body}");
        assert!(body.contains("@imre_str_field_eq("), "{body}");
        assert!(!body.contains("@imre_str_field_at("), "{body}");
        assert!(!body.contains("@imre_str_split("), "{body}");

        let body = function_body(
            "def exact(s: str) -> int:\n    fields = s.split('|')\n    if '*' != fields[0]:\n        return len(fields)\n    return 0\n",
        );
        assert!(body.contains("i32 1, i32 124, i1 true)"), "{body}");
        assert!(body.contains("@imre_str_field_eq("), "{body}");

        for source in [
            "def limited(s: str) -> str:\n    fields = s.split('|', 1)\n    return fields[1]\n",
            "def alias(s: str) -> str:\n    fields = s.split('|')\n    saved = fields\n    saved[0] = 'changed'\n    return fields[0]\n",
            "def nested(s: str, n: int) -> str:\n    fields = s.split('|')\n    last = ''\n    if n:\n        for i in range(n):\n            last = fields[0]\n    return last\n",
            "def repeated(s: str) -> str:\n    fields = s.split()\n    return fields[0] + fields[0]\n",
            "def escaped(s: str) -> list[str]:\n    fields = s.split()\n    return fields\n",
            "def looped(s: str, n: int) -> str:\n    fields = s.split()\n    first = ''\n    for i in range(n):\n        first = fields[0]\n    return first\n",
        ] {
            let body = function_body(source);
            assert!(!body.contains("@imre_str_field_spans("), "{body}");
        }
    }

    #[test]
    fn ascii_affix_tuples_inspect_one_boundary() {
        let body =
            function_body("def check(s: str) -> bool:\n    return s.endswith((' ', '.', '@'))\n");
        assert_eq!(body.matches("@imre_str_affix_ascii(").count(), 1);
        assert!(!body.contains("@imre_str_affix("));

        for tuple in ["('x', 'é')", "('x', 'ab')", "('x', '')", "('x', s)"] {
            let body = function_body(&format!(
                "def check(s: str) -> bool:\n    return s.startswith({tuple})\n"
            ));
            assert!(!body.contains("@imre_str_affix_ascii("), "{body}");
        }
    }

    #[test]
    fn transient_literal_operands_borrow_the_pool_root() {
        for (source, operation, retain) in [
            (
                "def tail(text: str) -> bool:\n    return text.endswith('!')\n",
                "@imre_str_affix(",
                "@imre_str_retain(",
            ),
            (
                "def trimmed(text: str) -> str:\n    return text.strip(' .')\n",
                "@imre_str_strip(",
                "@imre_str_retain(",
            ),
            (
                "def matches(blob: bytes) -> bool:\n    return blob == b'start'\n",
                "@imre_bytes_literal_once(",
                "@imre_bytes_retain(",
            ),
        ] {
            let body = function_body(source);
            assert!(body.contains(operation), "{body}");
            assert!(!body.contains(retain), "{body}");
        }
    }

    #[test]
    fn integer_bit_length_uses_the_canonical_integer_handle() {
        let body = function_body("def bits(value: int) -> int:\n    return value.bit_length()\n");
        assert!(body.contains("call i64 @imre_int_bit_length("), "{body}");
    }

    #[test]
    fn adjacent_local_handoffs_emit_a_move() {
        use crate::ir::{Expr, ExprKind, Statement, Type};

        let local = Expr::local(0, Type::Str);
        let graph = crate::modules::SourceGraph::single(
            "def transfer(source: str, target: str) -> str:\n    return target\n",
        )
        .unwrap();
        let emit = |handoff: Vec<Statement>| {
            let mut module = crate::frontend::lower(&graph).unwrap();
            module.functions[0].body.splice(..0, handoff);
            let ranges = crate::ranges::analyze(&module);
            super::emit(&module, &ranges, false).unwrap()
        };
        let moved = emit(vec![Statement::Move(1, 0)]);
        let copy = Statement::Assign(1, local.clone());
        assert_eq!(emit(vec![copy.clone(), Statement::Clear(0)]), moved);
        let take = Expr {
            ty: Type::Str,
            kind: ExprKind::Scope {
                body: vec![],
                value: Box::new(local.clone()),
                clear: vec![0],
            },
        };
        assert_eq!(emit(vec![Statement::Assign(1, take)]), moved);

        // A read between the copy and clear still observes the source owner.
        let read = Statement::Expr(Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(crate::ir::Builtin::Len, vec![local.clone()]),
        });
        let separated = emit(vec![copy, read, Statement::Clear(0)]);
        assert_eq!(
            separated.matches("call void @imre_str_retain(").count(),
            moved.matches("call void @imre_str_retain(").count() + 1
        );

        // A self-assignment followed by clear must leave the source empty.
        let own_copy = emit(vec![Statement::Assign(0, local), Statement::Clear(0)]);
        let just_clear = emit(vec![Statement::Clear(0)]);
        assert_eq!(
            own_copy.matches("call void @imre_str_retain(").count(),
            just_clear.matches("call void @imre_str_retain(").count() + 1
        );
    }

    #[test]
    fn read_only_tuple_lookups_use_scratch_and_subscriptions_own_their_keys() {
        let source = "def probe(d: dict[tuple[str, int], int], x: str) -> int:\n    d.get((x, 1))\n    d.get((x, 2), 3)\n    if (x, 4) in d:\n        return d[(x, 5)]\n    return 0\n";
        let body = function_body(source);
        assert_eq!(body.matches("call ptr @imre_tuple_probe(").count(), 3);
        assert_eq!(
            body.matches("call ptr @imre_record_try_new_sized(").count(),
            1
        );
        let plain = compile(
            source,
            &CompileOptions {
                plain_native: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert!(!plain.contains("call ptr @imre_tuple_probe("));
        assert_eq!(
            plain
                .matches("call ptr @imre_record_try_new_sized(")
                .count(),
            4
        );
        assert!(plain.contains("call void @imre_str_retain(ptr %arg1)"));
        assert!(!body.contains("call void @imre_str_retain(ptr %arg1)"));
    }

    #[test]
    fn short_field_borrows_end_before_mutating_defaults() {
        let llvm = compile(
            include_str!("../../../tests/fixtures/tuple_keys/field_borrows.py"),
            &CompileOptions::default(),
        )
        .unwrap();
        let exercise = llvm.split_once("define internal i8 @fn_2(").unwrap().1;
        let (reads, later) = exercise
            .split_once("call i32 @imre_tuple_compare(")
            .unwrap();
        assert!(reads.contains("call i32 @imre_dict_try_get("));
        let (before_default, _) = later.split_once("call ptr @fn_0(").unwrap();
        for retain in [
            "call void @imre_object_retain(",
            "call void @imre_record_retain(",
        ] {
            assert!(!reads.contains(retain));
            assert!(before_default.contains(retain));
        }
    }

    #[test]
    fn named_tuple_keys_materialize_at_the_single_insertion() {
        let body = function_body(
            "def probe(d: dict[tuple[str, str], int], x: str, y: str, write: bool) -> int:\n    key = (x, y)\n    found = d.get(key, 0)\n    if write:\n        d[key] = found + 1\n    return found\n",
        );
        let (_, after_probe) = body.split_once("call ptr @imre_tuple_probe(").unwrap();
        assert_eq!(
            body.matches("call ptr @imre_record_try_new_sized(").count(),
            1
        );
        assert!(after_probe.contains("call ptr @imre_record_try_new_sized("));
    }

    #[test]
    fn immediate_tuple_probes_borrow_local_components() {
        for (args, retains) in [("key", 0), ("key, 0", 2)] {
            let body = function_body(&format!(
                "def probe(d: dict[tuple[str, str], int], x: str, y: str) -> None:\n    key = (x, y)\n    d.get({args})\n"
            ));
            let (_, probe) = body.split_once("call ptr @imre_tuple_probe(").unwrap();
            let (fields, _) = probe.split_once("@imre_dict_").unwrap();
            assert_eq!(
                fields.matches("call void @imre_str_retain(").count(),
                retains
            );
        }
    }

    #[test]
    fn named_probe_preserves_tuple_producer_calls() {
        let llvm = compile(
            "def make(x: str, y: str) -> tuple[str, str]:\n    return (x, y)\n\ndef probe(d: dict[tuple[str, str], int], x: str, y: str) -> None:\n    key = make(x, y)\n    d.get(key)\n",
            &CompileOptions::default(),
        ).unwrap();
        assert!(llvm.contains("call ptr @fn_0("));
        assert!(!llvm.contains("call ptr @imre_tuple_probe("));
    }

    #[test]
    fn repeated_insertions_keep_one_owned_tuple() {
        for stores in [
            "    for i in range(3):\n        d[key] = i",
            "    d[key] = 1\n    other[key] = 2",
        ] {
            let body = function_body(&format!(
                "def probe(d: dict[tuple[str, int], int], other: dict[tuple[str, int], int], x: str) -> int:\n    key = (x, 0)\n    found = d.get(key, 0)\n{stores}\n    return found\n"
            ));
            assert!(!body.contains("call ptr @imre_tuple_probe("));
            assert_eq!(
                body.matches("call ptr @imre_record_try_new_sized(").count(),
                1
            );
        }
    }

    #[test]
    fn empty_pure_paths_check_the_constructor_result() {
        for class in ["PurePosixPath", "PureWindowsPath"] {
            let llvm = compile(
                &format!(
                    "from pathlib import {class}\ndef probe() -> str:\n    return str({class}())\nprint(probe())\n"
                ),
                &CompileOptions::default(),
            )
            .unwrap();
            assert_checked_pointer_call(&llvm, "imre_pure_path_new");
            let mut lines = llvm.lines();
            lines
                .find(|line| line.contains(" = call ptr @fn_0("))
                .unwrap();
            assert!(
                lines
                    .next()
                    .unwrap()
                    .contains("call i32 @imre_error_pending()")
            );
        }
    }

    #[test]
    fn path_component_accessors_propagate_allocation_errors() {
        for field in ["name", "stem", "suffix"] {
            let llvm = compile(
                &format!(
                    "from pathlib import PurePosixPath\ndef probe(p: PurePosixPath) -> str:\n    return p.{field}\nprint(probe(PurePosixPath('a/b.c')))\n"
                ),
                &CompileOptions::default(),
            )
            .unwrap();
            for call in [
                format!(" = call ptr @imre_path_{field}("),
                " = call ptr @fn_0(".to_owned(),
            ] {
                let mut lines = llvm.lines();
                lines.find(|line| line.contains(&call)).unwrap();
                assert!(
                    lines
                        .next()
                        .unwrap()
                        .contains("call i32 @imre_error_pending()"),
                    "{call}"
                );
            }
        }
    }

    #[test]
    fn path_prefix_accessors_propagate_allocation_errors() {
        for field in ["drive", "root", "anchor"] {
            let llvm = compile(
                &format!(
                    "from pathlib import PureWindowsPath\ndef probe(p: PureWindowsPath) -> str:\n    return p.{field}\nprint(probe(PureWindowsPath('C:/a')))\n"
                ),
                &CompileOptions::default(),
            )
            .unwrap();
            assert_checked_pointer_call(&llvm, "imre_path_prefix");
            let mut lines = llvm.lines();
            lines
                .find(|line| line.contains(" = call ptr @fn_0("))
                .unwrap();
            assert!(
                lines
                    .next()
                    .unwrap()
                    .contains("call i32 @imre_error_pending()")
            );
        }
    }

    fn assert_checked_pointer_call(llvm: &str, function: &str) {
        let pattern = format!(" = call ptr @{function}(");
        let mut lines = llvm.lines();
        let call = lines.find(|line| line.contains(&pattern)).unwrap();
        let result = call.trim().split_once(" = ").unwrap().0;
        assert!(
            lines
                .next()
                .unwrap()
                .contains(&format!("icmp eq ptr {result}, null"))
        );
        assert!(!lines.any(|line| line.contains(&pattern)));
    }

    #[test]
    fn indexed_ord_checks_the_scalar_result_without_allocating_a_character() {
        let llvm = compile(
            "def code(text: str, at: int) -> int:\n    return ord(text[at])\n",
            &CompileOptions::default(),
        )
        .unwrap();
        let mut lines = llvm.lines();
        let call = lines
            .find(|line| line.contains("call i64 @imre_str_get_codepoint("))
            .unwrap();
        let result = call.trim().split_once(" = ").unwrap().0;
        assert!(
            lines
                .next()
                .unwrap()
                .contains(&format!("icmp eq i64 {result}, 0"))
        );
        assert!(!llvm.contains("call ptr @imre_str_get("));
        assert!(!llvm.contains("call i64 @imre_ord("));
    }

    #[test]
    fn ordinary_sort_checks_permutation_allocation_failure() {
        let llvm = compile(
            "def ordered(values: list[int]) -> list[int]:\n    try:\n        return sorted(values)\n    except MemoryError:\n        return values\n",
            &CompileOptions::default(),
        ).unwrap();
        let mut lines = llvm.lines();
        lines
            .find(|line| line.contains("call void @imre_sort_by_keys("))
            .unwrap();
        assert!(
            lines
                .next()
                .unwrap()
                .contains("call i32 @imre_error_pending()")
        );
    }

    #[test]
    fn mapping_insertions_propagate_errors_through_user_functions() {
        let llvm = compile(
            "from collections import Counter\ndef put(d: dict[int, int]) -> None:\n    d[1] = 3\ndef add(s: set[int]) -> None:\n    s.add(1)\ndef update(a: Counter[int], b: Counter[int]) -> None:\n    a.update(b)\ndef run(d: dict[int, int], s: set[int], c: Counter[int]) -> None:\n    try:\n        put(d)\n        add(s)\n        update(c, c)\n    except MemoryError:\n        pass\n",
            &CompileOptions::default(),
        ).unwrap();
        let mut lines = llvm.lines();
        let call = lines
            .find(|s| s.contains("call i32 @imre_dict_set("))
            .unwrap();
        let status = call.split_whitespace().next().unwrap();
        assert!(
            lines
                .next()
                .unwrap()
                .contains(&format!("icmp eq i32 {status}, 0"))
        );
        for symbol in ["imre_set_add", "imre_counter_update"] {
            let mut lines = llvm
                .lines()
                .skip_while(|line| !line.contains(&format!("call void @{symbol}(")));
            assert!(lines.next().is_some(), "{symbol}");
            assert!(
                lines
                    .next()
                    .unwrap()
                    .contains("call i32 @imre_error_pending()"),
                "{symbol}"
            );
        }
    }

    #[test]
    fn structural_comparisons_raise_at_the_comparison_and_at_its_caller() {
        let llvm = compile(
            "from collections import Counter\ndef same(a: set[tuple[int, int]], b: set[tuple[int, int]]) -> bool:\n    return a == b\ndef subset(a: Counter[tuple[int, int]], b: Counter[tuple[int, int]]) -> bool:\n    return a <= b\ndef handle(s: set[tuple[int, int]], c: Counter[tuple[int, int]]) -> bool:\n    try:\n        return same(s, s) and subset(c, c)\n    except MemoryError:\n        return False\n",
            &CompileOptions::default(),
        ).unwrap();
        for call in [
            "i32 @imre_sequence_equal",
            "i32 @imre_counter_subset",
            "i1 @fn_0",
            "i1 @fn_1",
        ] {
            let mut lines = llvm
                .lines()
                .skip_while(|line| !line.contains(&format!("call {call}(")));
            assert!(lines.next().is_some(), "{call}");
            assert!(
                lines.next().unwrap().contains("@imre_error_pending()"),
                "{call}"
            );
        }
    }

    #[test]
    fn hash_allocation_errors_precede_use_of_the_result() {
        let llvm = compile(
            r#"
import hashlib

def probe(data: bytes) -> None:
    one = hashlib.sha1(data)
    two = hashlib.sha256(data)
    named = hashlib.new("sha1", data)
    one.copy()
    two.digest()
    named.hexdigest()
    one.name
    hashlib.sha1(data).hexdigest()
    hashlib.sha256(data).hexdigest()
    print("sha1" in hashlib.algorithms_available)

probe(b"abc")
"#,
            &CompileOptions::default(),
        )
        .unwrap();
        for symbol in [
            "imre_sha1_new",
            "imre_sha256_new",
            "imre_hash_new",
            "imre_hash_copy",
            "imre_hash_digest",
            "imre_hash_hexdigest",
            "imre_hash_name",
            "imre_sha1_hex",
            "imre_sha256_hex",
            "imre_hash_algorithms_available",
        ] {
            let call = format!("call ptr @{symbol}(");
            let (_, following) = llvm
                .split_once(&call)
                .unwrap_or_else(|| panic!("missing {symbol}"));
            assert!(
                following
                    .lines()
                    .nth(1)
                    .unwrap()
                    .contains("@imre_error_pending()"),
                "{symbol}"
            );
        }
    }

    #[test]
    fn tuple_key_lookup_errors_precede_use_of_the_result() {
        let body = function_body(
            r#"
def check(a: str, b: str) -> None:
    left = ((a, 0), 0)
    right = ((b, 0), 0)
    values = {left: 1}
    members = {left}
    print(right in values)
    print(right in members)
    print(values.get(right, 7))
    found = values.get(right)
    if found is not None:
        print(found)
    removed = values.pop(right, None)
    if removed is not None:
        print(removed)
    members.discard(right)

check("a", "a")
"#,
        );
        for call in [
            "imre_dict_contains",
            "imre_set_contains",
            "imre_dict_get_default",
            "imre_dict_try_get",
            "imre_dict_try_pop",
            "imre_set_discard",
        ] {
            let (_, result) = body.split_once(&format!("@{call}(")).unwrap();
            assert!(
                result
                    .lines()
                    .take(2)
                    .any(|line| line.contains("@imre_error_pending()")),
                "{call} must propagate a failed tuple-key comparison"
            );
        }
    }

    #[test]
    fn sorted_key_union_fuses_only_local_dictionary_reads() {
        let llvm = compile(
            "def add(d: dict[str, int]) -> dict[str, int]:\n    d['late'] = 1\n    return {}\ndef keys(a: dict[str, int], b: dict[str, int]) -> list[str]:\n    first = sorted(a.keys() | b.keys())\n    later = sorted(a.keys() | b.keys() | add(a).keys())\n    return first if first else later\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert_checked_pointer_call(&llvm, "imre_sorted_string_keys");
        assert_eq!(llvm.matches("call ptr @imre_key_union(").count(), 2);
    }

    #[test]
    fn sorted_rows_require_only_generated_field_assignments() {
        let source = include_str!("../../../tests/fixtures/containers/sorted_rows.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert_checked_pointer_call(&llvm, "imre_sorted_record_rows");
        assert_eq!(
            llvm.matches("call ptr @imre_sorted_string_keys(").count(),
            1
        );
    }

    #[test]
    fn sorted_rows_fall_back_for_observable_code_and_ordinary_dicts() {
        let source = r#"
from collections import defaultdict
from dataclasses import dataclass

@dataclass
class Item:
    key: str
    values: list[int]

def changed(values: list[int]) -> list[int]:
    values.append(42)
    return values

class Custom:
    key: str
    values: list[int]
    def __init__(self, key: str, values: list[int]) -> None:
        self.key = key
        self.values = changed(values)

def filtered(a: defaultdict[str, list[int]], b: defaultdict[str, list[int]]) -> list[Item]:
    keys = sorted(a.keys() | b.keys())
    return [Item(k, a[k]) for k in keys if k]

def custom(a: defaultdict[str, list[int]], b: defaultdict[str, list[int]]) -> list[Custom]:
    keys = sorted(a.keys() | b.keys())
    return [Custom(k, a[k]) for k in keys]

def ordinary(a: dict[str, list[int]], b: dict[str, list[int]]) -> list[Item]:
    keys = sorted(a.keys() | b.keys())
    return [Item(k, a[k]) for k in keys]

def handler(a: defaultdict[str, list[int]], b: defaultdict[str, list[int]]) -> list[Item]:
    keys: list[str] = []
    try:
        keys = sorted(a.keys() | b.keys())
        return [Item(k, a[k]) for k in keys]
    finally:
        print(len(keys))
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert_eq!(
            llvm.matches("call ptr @imre_sorted_string_keys(").count(),
            4
        );
        assert!(!llvm.contains("call ptr @imre_sorted_record_rows("));
    }

    #[test]
    fn dictionary_checks_distinguish_integer_errors_from_valid_zero_words() {
        for (method, symbol, ty) in [
            ("return d[k]", "get", "int"),
            ("return d.pop(k, 0)", "pop", "int"),
            ("del d[k]", "delete", "None"),
            ("return d.pop(k)", "pop", "bool"),
        ] {
            let value = if ty == "bool" { "bool" } else { "int" };
            let body = function_body(&format!(
                "def run(d: dict[int, {value}], k: int) -> {ty}:\n    {method}\n"
            ));
            let mut lines = body.lines();
            let call = lines
                .find(|s| s.contains(&format!("@imre_dict_{symbol}(")))
                .unwrap();
            let next = lines.next().unwrap();
            if ty == "bool" {
                assert!(next.contains("@imre_error_pending()"));
            } else {
                let word = call.split_whitespace().next().unwrap();
                let width = if ty == "None" { 32 } else { 64 };
                assert!(next.contains(&format!("icmp eq i{width} {word}, 0")));
            }
        }
    }

    #[test]
    fn default_list_subscriptions_check_allocation_and_counter_misses_return_zero() {
        let factory = function_body(
            "from collections import defaultdict\ndef get(d: defaultdict[str, list[int]], key: str) -> list[int]:\n    return d[key]\n",
        );
        let ordinary = function_body(
            "def get(d: dict[str, list[int]], key: str) -> list[int]:\n    return d[key]\n",
        );
        for body in [&factory, &ordinary] {
            assert!(body.contains("call i64 @imre_dict_get("));
        }
        assert!(factory.contains("call i32 @imre_error_pending()"));
        assert!(ordinary.contains("call i32 @imre_error_pending()"));
        let counter = function_body(
            "from collections import Counter\ndef get(d: Counter[str], key: str) -> int:\n    return d[key]\n",
        );
        assert!(!counter.contains("call i32 @imre_error_pending()"));
    }

    #[test]
    fn optional_float_real_returns_the_incoming_owner() {
        let body = function_body(
            "def project(value: float | None) -> float | None:\n    if value is None:\n        return None\n    return value.real\n",
        );
        assert!(body.contains("store i64 %arg0, ptr %local0"));
        assert!(body.lines().filter_map(|line| {
            line.trim().strip_suffix(" = load i64, ptr %local0")
        }).any(|owner| body.contains(&format!(
            "call void @imre_float_box_retain(i64 {owner})\n  store i64 {owner}, ptr %function_return"
        ))), "{body}");
    }

    #[test]
    fn exact_integer_owners_keep_nullable_record_and_optional_cleanup_separate() {
        let exact =
            function_body("def keep(value: int) -> int:\n    value = value\n    return value\n");
        assert!(exact.contains("call void @retain_int_nonzero("));
        assert!(exact.contains("call void @release_int_nonzero("));
        assert!(!exact.contains("call void @release_int("));

        let optional = function_body(
            "def keep(value: int | None) -> int | None:\n    value = value\n    return value\n",
        );
        assert!(optional.contains("call void @retain_int("));
        assert!(optional.contains("call void @release_int("));
        assert!(!optional.contains("call void @release_int_nonzero("));

        let initializer = function_body(
            "class Box:\n    value: int\n    def __init__(self, value: int) -> None:\n        self.value = value\n",
        );
        assert!(initializer.contains("call void @retain_int_nonzero("));
        assert!(initializer.contains("call void @release_int("));

        let helpers = super::integer_helpers();
        for operation in ["retain", "release"] {
            let body = helpers
                .split_once(&format!("@{operation}_int_nonzero("))
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            assert!(!body.contains("%absent"));
            assert!(body.contains("br i1 %small"));
            assert!(body.contains(&format!("call void @{operation}_int_heap(i64 %value)")));
            assert!(helpers.contains(&format!(
                "define internal void @{operation}_int_heap(i64 %value) cold noinline"
            )));
        }
    }

    #[test]
    fn integer_fast_results_are_odd_only_after_the_overflow_guard() {
        let helpers = compile(
            "def arithmetic(a: int, b: int) -> int:\n    return (a + b) * (a - b)\n",
            &CompileOptions::default(),
        )
        .unwrap();
        for (operation, number) in [("add", 0), ("sub", 1), ("mul", 2)] {
            let body = helpers
                .split_once(&format!("define internal i64 @int_{operation}("))
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            let guard = body
                .find("br i1 %promote, label %big, label %done")
                .unwrap();
            let encoded = body.find("%encoded = or i64 %exact, 1").unwrap();
            assert!(guard < encoded, "{body}");
            assert!(body.contains("%immediate = or i1 %bounded, %small"));
            assert!(body.contains("br i1 %immediate, label %fast, label %big, !prof !1"));
            assert!(body.contains("%promote = select i1 %bounded, i1 false, i1 %overflow"));
            assert!(body.contains("br i1 %promote, label %big, label %done, !prof !0"));
            assert!(body.contains("%exact = select i1 %overflow, i64 poison, i64 %result"));
            let (_, slow) = body.split_once("big:").unwrap();
            assert!(slow.contains(&format!(
                "call i64 @imre_int_binary(i64 %a, i64 %b, i32 {number}) cold"
            )));
            assert!(slow.contains("ret i64 %slow"));
            assert!(
                !slow.contains("or i64"),
                "heap/cancelled results must remain unchanged"
            );
        }
    }

    fn calls_integer_operation(body: &str, operation: &str, bounded: bool) -> bool {
        let call = format!("call i64 @int_{operation}(");
        let proof = format!(", i1 {bounded})");
        body.lines()
            .any(|line| line.contains(&call) && line.ends_with(&proof))
    }

    #[test]
    fn suspended_list_pipeline_cursors_use_native_arithmetic() {
        for (source, operation) in [("values", "add"), ("reversed(values)", "sub")] {
            let body = function_body(&format!(
                "def same(values: list[int]) -> bool:\n    return all(left == right for left, right in zip({source}, {source}))\n"
            ));
            assert!(calls_integer_operation(&body, operation, true));
            assert!(!calls_integer_operation(&body, operation, false));
            assert!(body.contains("@imre_list_get_index("));
            assert!(!body.contains("@imre_list_get("));
        }
    }

    #[test]
    fn string_list_membership_checks_before_converting_the_fallback() {
        let body = function_body(
            "def contains(needle: str, rows: list[str]) -> bool:\n    return needle in rows\n",
        );
        let (_, after) = body
            .split_once("call i32 @imre_str_list_contains(")
            .unwrap();
        let (before_conversion, _) = after.split_once("icmp ne i32").unwrap();
        assert!(before_conversion.contains("call i32 @imre_error_pending("));
    }

    #[test]
    fn immediate_checked_reads_borrow_handles_but_escaping_reads_keep_owners() {
        let parse = function_body(
            "def parse(values: list[str], i: int) -> int:\n    return int(values[i])\n",
        );
        assert!(parse.contains("@imre_seq_borrow_checked("));
        assert!(!parse.contains("@imre_seq_get("));
        assert!(!parse.contains("@imre_str_retain("));
        let append = function_body(
            "def append(rows: list[list[int]], i: int) -> None:\n    rows[i].append(i)\n",
        );
        assert!(append.contains("@imre_seq_borrow_checked("));
        let guarded = function_body(
            "def add(rows: list[list[int]], i: int, found: int | None) -> None:\n    if found is not None:\n        rows[i].append(found)\n        rows[found].append(i)\n",
        );
        assert_eq!(
            guarded
                .matches("call i64 @imre_seq_borrow_checked(")
                .count(),
            2
        );
        assert!(!guarded.contains("call i64 @imre_seq_get("));
        let mutation = function_body(
            "def mutate(rows: list[list[int]]) -> None:\n    rows[0].append(len(rows.pop()))\n",
        );
        assert!(!mutation.contains("@imre_seq_borrow_checked("));
    }

    #[test]
    fn integer_arithmetic_borrows_only_while_the_element_is_rooted() {
        let body = function_body(
            "def add(values: list[int], i: int) -> int:\n    return values[i] + values[i + 1]\n",
        );
        assert_eq!(body.matches("@imre_list_borrow(").count(), 2);

        // When i names the last element, pop().bit_length() can release its
        // final list reference before addition. The earlier read must own it.
        let body = function_body(
            "def add(values: list[int], i: int) -> int:\n    return values[i] + values.pop().bit_length()\n",
        );
        assert!(body.contains("@imre_list_get("));
        assert!(!body.contains("@imre_list_borrow("));
    }

    #[test]
    fn proven_sequence_reads_acquire_the_static_element_without_an_error_poll() {
        for (ty, retain) in [
            ("str", Some("@imre_str_retain(")),
            ("str | None", Some("@str_retain_if_present(")),
            ("int | None", Some("@retain_int(")),
            ("float | None", Some("@imre_float_box_retain(")),
            ("list[int]", Some("@imre_list_retain(")),
            ("tuple[int]", Some("@imre_record_retain(")),
            ("bool | None", None),
            ("float", None),
            ("None", None),
        ] {
            // Rebinding excludes a stable caller root, so this exercises the
            // independently owned pull rather than projection borrowing.
            let body = function_body(&format!(
                "def populated(values: list[{ty}]) -> bool:\n    values = values\n    return any(value for value in values)\n"
            ));
            let (_, pull) = body
                .split_once("@imre_seq_borrow_index_proven_fast(")
                .unwrap();
            if let Some(retain) = retain {
                let acquired = pull.split_once("store ").unwrap().0;
                assert!(acquired.contains(retain), "{ty}: {acquired}");
            }
            assert!(!body.contains("@imre_seq_get("));
            assert!(!body.contains("@imre_seq_get_index("));
            // A deferred string list may fail to materialize its initial length.
            // The bounds proof still makes the subsequent element pull infallible.
            assert_eq!(
                body.contains("@imre_error_pending("),
                ty == "str",
                "{ty}: {body}"
            );
        }
        let checked = function_body(
            "def item(values: list[str], index: int) -> str:\n    return values[index]\n",
        );
        assert!(checked.contains("@imre_seq_get("));
        assert!(checked.contains("@imre_error_pending("));
    }

    #[test]
    fn bounded_accumulator_identity_keeps_native_and_fallback_arithmetic_without_extra_uses() {
        for term in ["10", "-10"] {
            let body = function_body(&format!(
                "def total(values: list[int]) -> int:\n    result = 0\n    cursor = 0\n    while cursor < len(values):\n        cursor += 1\n        result += {term}\n    return result\n"
            ));
            assert!(
                !body.contains("call void @llvm.assume"),
                "the accumulator proof must not add a second use of its recurrence"
            );
            assert!(calls_integer_operation(&body, "add", true));
            assert!(
                calls_integer_operation(&body, "add", false),
                "lists outside the checked subtotal budget retain arbitrary-precision arithmetic"
            );
            assert!(body.contains("icmp sle i64"));
        }
    }

    #[test]
    fn guarded_reads_borrow_stable_list_storage_once() {
        let source = r#"
def transform(values: list[int], count: int) -> int:
    out: list[int] = []
    for i in range(0, count, 3):
        out.append(values[i] + 31 * values[i + 1] + 257 * values[i + 2])
    return sum(out)
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        let body = llvm
            .split("\ndefine ")
            .find(|function| function.contains("call ptr @imre_list_data_readonly("))
            .unwrap();
        assert_eq!(
            body.matches("call ptr @imre_list_data_readonly(").count(),
            1
        );
        let (_, fast) = body
            .split_once("call ptr @imre_list_data_readonly(")
            .unwrap();
        assert!(fast.contains("icmp ult i64"));
        assert!(fast.contains("getelementptr inbounds i64"));
        assert!(fast.contains("call i64 @imre_list_borrow_index("));
    }

    #[test]
    fn string_lengths_in_loop_conditions_and_bodies_cache_only_unwritten_parameters() {
        let source = "def score(a: str, b: str) -> int:\n    total = 0\n    i = 0\n    while i < len(a):\n        total += len(b)\n        i += 1\n    return total\n";
        let slots = |source: &str| {
            compile(source, &CompileOptions::default())
                .unwrap()
                .lines()
                .filter(|line| line.contains("%str_count") && line.contains(" = alloca i64"))
                .count()
        };
        assert_eq!(slots(source), 2);
        let rebound = source.replace("        i += 1", "        b = a + b\n        i += 1");
        assert_eq!(slots(&rebound), 1);
    }

    #[test]
    fn integer_divmod_computes_both_fields_once() {
        for source in [
            "def pair(x: int, y: int) -> tuple[int, int]:\n    return divmod(x, y)\n",
            "def pair() -> tuple[int, int]:\n    return divmod(1 << 70, 1 << 60)\n",
            "def total(x: int, y: int) -> int:\n    q, r = divmod(x, y)\n    return q + r\n",
            "def total(x: int, y: int) -> int:\n    return sum(divmod(x, y))\n",
        ] {
            let body = function_body(source);
            assert_eq!(
                body.matches("call i32 @imre_int_divmod(").count(),
                1,
                "{source}"
            );
            assert!(!body.contains("@int_floordiv("));
            assert!(!body.contains("@int_mod("));
            assert_eq!(body.matches("sdiv i64").count(), 1);
            assert_eq!(body.matches("srem i64").count(), 1);
        }
    }

    #[test]
    fn integer_divmod_keeps_bounded_arithmetic_and_respects_rebinding() {
        let bounded = function_body(
            "def total(x: int) -> int:\n    if 0 <= x < 20:\n        return sum(divmod(x, 10))\n    return 0\n",
        );
        assert!(!bounded.contains("@imre_int_divmod("));
        assert!(bounded.contains("icmp uge i64"));

        for (dest, rhs) in [("x", "x % y"), ("y", "x % y"), ("q", "y % x")] {
            let body = function_body(&format!(
                "def update(x: int, y: int) -> int:\n    {dest} = x // y\n    r = {rhs}\n    return {dest} + r\n"
            ));
            assert!(!body.contains("@imre_int_divmod("));
            assert!(body.contains("@int_mod("));
        }
    }

    #[test]
    fn float_divmod_uses_one_native_remainder_operation() {
        let source =
            "def pair(x: int, y: float) -> tuple[float, float]:\n    return divmod(x, y)\n";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert_eq!(llvm.matches("call i32 @imre_float_divmod(").count(), 1);
    }

    #[test]
    fn mutable_bytearray_operations_use_native_storage() {
        let source = include_str!("../../../tests/fixtures/bytes/bytearray_builder.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call ptr @imre_bytearray_new()"));
    }

    #[test]
    fn lowers_integer_bytes_and_hex_conversions() {
        let source = concat!(
            "def encode(value: int) -> str:\n    return value.to_bytes(16).hex()\n",
            "def decode(value: bytes) -> int:\n    return int.from_bytes(value)\n",
        );
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call i64 @imre_int_from_bytes_order("));
        assert!(llvm.contains("call ptr @imre_int_to_bytes("));
        assert!(llvm.contains("call ptr @imre_bytes_hex("));
    }

    #[test]
    fn guarded_list_reductions_load_contiguous_elements_for_different_terms() {
        let source = r#"
def total(text: str) -> int:
    first = list(map(int, text))
    square = sum([x * x for x in first])
    second = list(map(int, text))
    return square + sum([x * (x + 1) for x in second])
"#;
        for sanitize in [false, true] {
            let llvm = compile(
                source,
                &CompileOptions {
                    address_sanitizer: sanitize,
                    ..CompileOptions::default()
                },
            )
            .unwrap();
            let function = llvm.split_once("define internal i64 @fn_0(").unwrap().1;
            let (function, _) = function.split_once("\n}").unwrap();
            assert_eq!(
                function
                    .lines()
                    .next()
                    .unwrap()
                    .contains("sanitize_address"),
                sanitize
            );
            let loops: Vec<_> = function.split("icmp sle i64").skip(1).collect();
            assert_eq!(loops.len(), 2);
            for body in loops {
                let (_, fast) = body
                    .split_once("call ptr @imre_list_data_readonly(")
                    .unwrap();
                let (fast, checked) = fast
                    .split_once("call i64 @imre_list_borrow_index(")
                    .unwrap();
                assert!(fast.contains("getelementptr inbounds i64"));
                assert!(fast.contains("icmp ult i64"));
                assert!(fast.contains("mul nsw i64"));
                assert!(checked.contains("call i64 @int_add("));
            }
        }
    }

    #[test]
    fn bounded_reduction_proofs_do_not_request_forced_vectorization() {
        let llvm = compile(
            r#"
def total(text: str) -> int:
    digits = list(map(int, text))
    result = 0
    cursor = 0
    while cursor < len(digits):
        digit = digits[cursor]
        cursor += 1
        if digit == 0:
            continue
        result += digit
    return result
"#,
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(llvm.contains("call ptr @imre_list_data_readonly("));
        assert!(llvm.contains("getelementptr inbounds i64"));
        assert!(llvm.contains("call i64 @imre_list_borrow_index("));
        assert!(calls_integer_operation(&llvm, "add", true));
        assert!(calls_integer_operation(&llvm, "add", false));
        assert!(
            !llvm.contains("!llvm.loop"),
            "bounded arithmetic and access proofs do not guarantee backend vectorization"
        );
        assert!(!llvm.contains("llvm.loop.vectorize"));
    }

    #[test]
    fn byte_output_requires_a_private_list_and_one_terminal_conversion() {
        let eligible = function_body(
            "def encode(value: int) -> bytes:\n    out: list[int] = []\n    out.extend(divmod(value, 256))\n    return bytes(out)\n",
        );
        let mut instructions = eligible.lines();
        instructions
            .find(|line| line.contains("call i32 @imre_byte_output_append_pair("))
            .expect("private byte append");
        assert!(instructions.next().unwrap().contains("icmp eq i32"));
        assert!(eligible.contains("call ptr @imre_byte_output_finish("));
        let ranged = function_body(
            "def encode(data: list[int]) -> bytes:\n    out: list[int] = []\n    for i in range(1, len(data)):\n        previous = data[i - 1]\n        current = data[i]\n        out.extend(divmod(previous + current, 256))\n    return bytes(out)\n",
        );
        assert!(ranged.contains("call i32 @append_private_bytes("));
        assert!(ranged.contains("call ptr @imre_byte_output_finish_window("));
        assert!(!eligible.contains("call void @imre_object_retain("));
        assert!(!eligible.contains("call ptr @imre_bytes_list("));

        for observer in [
            "    alias = out\n    alias[0] = 0\n",
            "    print(bytes(out))\n",
            "    print(len(out))\n",
            "    out = [0]\n",
        ] {
            let source = format!(
                "def encode(value: int) -> bytes:\n    out: list[int] = []\n    out.append(value)\n{observer}    return bytes(out)\n"
            );
            let body = function_body(&source);
            assert!(body.contains("call ptr @imre_bytes_list("), "{observer}");
            assert!(
                !body.contains("call ptr @imre_byte_output_new("),
                "{observer}"
            );
        }
    }

    #[test]
    fn sequence_literals_transfer_temporary_items_and_retain_borrowed_owners() {
        let body = function_body(
            "def build(name: str) -> list[str]:\n    return [name + '!', name, name + '?']\nprint(len(build('x')))",
        );
        assert_eq!(body.matches("call i32 @imre_seq_append_owned(").count(), 2);
        assert_eq!(body.matches("call i32 @imre_seq_append(").count(), 1);
    }

    #[test]
    fn integer_lists_take_temporaries_and_retain_borrowed_items() {
        let body = function_body(
            "def add(items: list[int], x: int) -> None:\n    items.append(x)\n    items.append(x * x)\n",
        );
        assert_eq!(body.matches("call i32 @imre_list_append_owned(").count(), 1);
        assert_eq!(body.matches("call i32 @imre_list_append(").count(), 1);
    }

    #[test]
    fn string_lists_take_temporaries_and_retain_borrowed_items() {
        let body = function_body(
            "def add(items: list[str], name: str):\n    items.append(name + '!')\n    items.append(name)\n",
        );
        assert_eq!(body.matches("call i32 @imre_seq_append_owned(").count(), 1);
        assert_eq!(body.matches("call i32 @imre_seq_append(").count(), 1);
    }

    #[test]
    fn adjacent_integer_local_appends_share_one_capacity_check() {
        for (source, singles) in [
            (
                "def push(output: list[int], first: int, second: int) -> None:\n    output.append(first)\n    output.append(second)\n",
                0,
            ),
            (
                "def push(output: list[int], first: int, second: int) -> None:\n    output.append(first)\n    output.append(second)\n    output.append(first)\n",
                1,
            ),
            (
                "def push(output: list[int], value: int) -> None:\n    output.extend(divmod(value, 256))\n",
                0,
            ),
            (
                "def push(output: list[int], first: int, second: int) -> None:\n    if (first := second) > 0:\n        pass\n    output.append(first)\n    output.append(second)\n",
                0,
            ),
        ] {
            let body = function_body(source);
            assert_eq!(body.matches("call i32 @imre_list_append_pair(").count(), 1);
            for (call, check) in body.lines().zip(body.lines().skip(1)) {
                if call.contains("call i32 @imre_list_append") {
                    let status = call.trim().split_once(" = ").unwrap().0;
                    assert!(check.contains(&format!("icmp eq i32 {status}, 0")));
                }
            }
            assert_eq!(body.matches("call i32 @imre_list_append(").count(), singles);
        }
    }

    #[test]
    fn append_pair_requires_adjacent_pure_locals_of_the_same_integer_list() {
        for statements in [
            "    output.append(first)\n    other.append(second)\n",
            "    output.append(first)\n    output.append(1)\n",
            "    output.append(1)\n    output.append(second)\n",
            "    output.append(first)\n    output.append(len(output))\n",
            "    output.append(len(output))\n    output.append(second)\n",
            "    output.append(first)\n    second = first\n    output.append(second)\n",
        ] {
            let body = function_body(&format!(
                "def push(output: list[int], other: list[int], first: int, second: int) -> None:\n{statements}"
            ));
            assert!(!body.contains("call i32 @imre_list_append_pair("));
            assert_eq!(body.matches("call i32 @imre_list_append").count(), 2);
        }
        let body = function_body(
            "def push(output: list[str], first: str, second: str) -> None:\n    output.append(first)\n    output.append(second)\n",
        );
        assert!(!body.contains("call i32 @imre_list_append_pair("));
        assert_eq!(body.matches("call i32 @imre_seq_append(").count(), 2);
        for call in body.split("call i32 @imre_seq_append(").skip(1) {
            assert!(call.lines().nth(1).unwrap().contains("icmp eq i32"));
        }
        let body = function_body(
            "def push(outputs: list[list[int]], first: int, second: int) -> None:\n    outputs[0].append(first)\n    outputs[0].append(second)\n",
        );
        assert!(!body.contains("call i32 @imre_list_append_pair("));
        assert_eq!(body.matches("call i32 @imre_list_append(").count(), 2);
    }

    #[test]
    fn division_checks_the_word_before_ownership_and_polls_only_on_fallback() {
        for (op, helper) in [("//", "floordiv"), ("%", "mod")] {
            let body = function_body(&format!(
                "def calculate(x: int, y: int) -> int:\n    return x {op} y\n"
            ));
            let call = body
                .lines()
                .find(|line| line.contains(&format!("call i64 @int_{helper}(")))
                .unwrap();
            let word = call.split_whitespace().next().unwrap();
            assert!(body.contains(&format!("icmp eq i64 {word}, 0")), "{body}");
            assert!(!body.contains("@imre_error_pending()"), "{body}");
        }
    }

    #[test]
    fn native_power_of_two_division_uses_python_signed_shift_and_mask() {
        for divisor in [1_u64, 2, 256, 1 << 61] {
            for operation in ["//", "%"] {
                let body = function_body(&format!(
                    "def calculate(value: int) -> int:\n    if -1024 <= value <= 1024:\n        divisor = {divisor}\n        return value {operation} divisor\n    return 0\n"
                ));
                let (instruction, constant) = if operation == "//" {
                    ("ashr", u64::from(divisor.trailing_zeros()))
                } else {
                    ("and", divisor - 1)
                };
                assert!(body.lines().any(|line| {
                    line.contains(&format!("= {instruction} i64 "))
                        && line.ends_with(&format!(", {constant}"))
                }));
                assert!(!body.contains("sdiv i64"));
                assert!(!body.contains("srem i64"));
                assert!(!body.contains("call i64 @int_floordiv"));
                assert!(!body.contains("call i64 @int_mod"));
            }
        }
    }

    #[test]
    fn native_division_keeps_fallbacks_without_a_positive_power_of_two_proof() {
        for operation in ["//", "%"] {
            for divisor in ["-256", "3"] {
                let body = function_body(&format!(
                    "def calculate(value: int) -> int:\n    if -1024 <= value <= 1024:\n        return value {operation} {divisor}\n    return 0\n"
                ));
                let instruction = if operation == "//" { "sdiv" } else { "srem" };
                assert!(body.contains(&format!("{instruction} i64")));
            }
            let helper = if operation == "//" { "floordiv" } else { "mod" };
            for divisor in ["0", "256", "18446744073709551616"] {
                let body = function_body(&format!(
                    "def calculate(value: int) -> int:\n    return value {operation} {divisor}\n"
                ));
                assert!(body.contains(&format!("call i64 @int_{helper}")));
            }
            let body = function_body(&format!(
                "def calculate(value: int, divisor: int) -> int:\n    if -1024 <= value <= 1024 and 1 <= divisor <= 4:\n        return value {operation} divisor\n    return 0\n"
            ));
            // Interval division currently requires a singleton divisor. A
            // merely bounded divisor therefore retains the complete helper.
            assert!(body.contains(&format!("call i64 @int_{helper}")));
        }
    }

    #[test]
    fn bounded_nonnegative_division_uses_a_single_comparison() {
        for divisor in [3_i64, 10, (1 << 61) + 1] {
            let upper = (2 * divisor - 1).min((1 << 62) - 1);
            for operation in ["//", "%"] {
                let body = function_body(&format!(
                    "def calculate(value: int) -> int:\n    if 0 <= value <= {upper}:\n        return value {operation} {divisor}\n    return 0\n"
                ));
                assert!(body.contains("icmp uge i64"));
                assert!(!body.contains("sdiv i64"));
                assert!(!body.contains("srem i64"));
                assert!(!body.contains("call i64 @int_floordiv"));
                assert!(!body.contains("call i64 @int_mod"));
            }
        }
    }

    #[test]
    fn comparison_division_requires_nonnegative_and_strict_upper_bounds() {
        for (lower, upper, divisor) in [(-1, 19, 10), (0, 20, 10), (0, 19, -10)] {
            for operation in ["//", "%"] {
                let body = function_body(&format!(
                    "def calculate(value: int) -> int:\n    if {lower} <= value <= {upper}:\n        return value {operation} {divisor}\n    return 0\n"
                ));
                let instruction = if operation == "//" { "sdiv" } else { "srem" };
                assert!(body.contains(&format!("{instruction} i64")));
            }
        }
    }

    #[test]
    fn another_fallible_operand_reuses_the_scopes_list_cleanup() {
        let body = |term| {
            function_body(&format!(
                "def collect(values: list[int], d: int) -> list[int]:\n    return [{term} for x in values]\n\nprint(collect([12, 16], 2))\n"
            ))
        };
        let once = body("x // d");
        let twice = body("x // d // d");
        let division = "call i64 @int_floordiv(";
        let drop = "call void @list_release_if_present(";
        assert!(twice.matches(division).count() > once.matches(division).count());
        assert!(once.contains(drop));
        assert_eq!(once.matches(drop).count(), twice.matches(drop).count());
    }

    #[test]
    fn conditional_offsets_require_bounded_operands_and_results() {
        let bounded = "def next_index(i: int) -> int:\n    if i >= 0 and i < 20:\n        i = 3 + i\n    return i\n";
        let selected = |ir: &str| {
            ir.lines()
                .any(|line| line.contains("select i1") && line.ends_with(", i64 6, i64 0"))
        };
        assert!(selected(&function_body(bounded)));
        assert!(!selected(&function_body(
            &bounded.replace("20", "4611686018427387903")
        )));
        assert!(!selected(&function_body(
            &bounded.replace("i >= 0 and ", "")
        )));
        let plain = CompileOptions {
            plain_native: true,
            ..CompileOptions::default()
        };
        assert!(!selected(&compile(bounded, &plain).unwrap()));
    }

    #[test]
    fn assignment_cleanup_uses_the_same_slots_evaluated_small_value() {
        for right in ["increment", "sum(divmod(increment, 10))"] {
            let body = function_body(&format!(
                "def calculate(value: int, increment: int) -> int:\n    if 0 <= value <= 9:\n        value = value + {right}\n    return value\n"
            ));
            assert_eq!(update_releases(&body, 0), [false]);
        }
        let body = function_body(
            "def total(text: str) -> int:\n    digits = list(map(int, text))\n    return sum([sum(divmod(2 * digit, 10)) for digit in digits])\n",
        );
        // The subtotal follows the two source locals. Only its arbitrary-precision
        // fallback releases the previous owner.
        assert_eq!(update_releases(&body, 2), [false, true]);
    }

    #[test]
    fn assignment_cleanup_retains_unknown_and_expression_rebound_owners() {
        let body = function_body(
            "def calculate(value: int, increment: int) -> int:\n    value = value + increment\n    return value\n",
        );
        assert_eq!(update_releases(&body, 0), [true]);
        let body = function_body(
            "def calculate(value: int) -> int:\n    if 0 <= value <= 9:\n        value = value + (value := 100000000000000000000000000000000)\n    return value\n",
        );
        assert_eq!(update_releases(&body, 0), [true, true]);
    }

    #[test]
    fn assignment_cleanup_rejects_hidden_scope_replacement_after_the_read() {
        use crate::ir::{Expr, ExprKind, Statement, Type};

        let graph = crate::modules::SourceGraph::single(
            "def calculate(value: int, increment: int) -> int:\n    if 0 <= value <= 9:\n        value = value + increment\n    return value\n",
        )
        .unwrap();
        let mut module = crate::frontend::lower(&graph).unwrap();
        let Statement::If(_, body, _) = &mut module.functions[0].body[0] else {
            unreachable!()
        };
        let Statement::Assign(slot, expression) = &mut body[0] else {
            unreachable!()
        };
        let ExprKind::Binary(_, _, right, ..) = &mut expression.kind else {
            unreachable!()
        };
        // Exercise a statement-owned write without a Bind node: the earlier
        // operand stays small, but the assignment must release this new BigInt.
        **right = Expr {
            ty: Type::Int,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(
                    *slot,
                    Expr::integer("100000000000000000000000000000000"),
                )],
                value: right.clone(),
                clear: Vec::new(),
            },
        };
        assert!(!module.functions[0].expression_rebound()[0]);
        let ranges = crate::ranges::analyze(&module);
        let llvm = super::emit(&module, &ranges, false).unwrap();
        let body = llvm
            .split_once("@fn_0(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert_eq!(update_releases(body, 0), [true, true]);
    }
}
