//! Interns concrete container types while keeping IR type identities small and exact.

use std::cell::{Ref, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write};

mod recursive;

use crate::ir::{CalendarType, Type};
use crate::modules::DefinitionId;
use imre_ast::python_ast::AstType;
use std::rc::Rc;

const MAX_DESCRIPTION_BYTES: usize = 1024;

pub(crate) const TIME_FIELDS: &[&str] = &[
    "tm_year", "tm_mon", "tm_mday", "tm_hour", "tm_min", "tm_sec", "tm_wday", "tm_yday", "tm_isdst",
];

const STAT_RESULT_NAME: &str = "os.stat_result";
pub(crate) const STAT_SEQUENCE_FIELDS: [&str; 10] = [
    "st_mode", "st_ino", "st_dev", "st_nlink", "st_uid", "st_gid", "st_size", "st_atime",
    "st_mtime", "st_ctime",
];

/// A TypedDict keeps one native table. Literal keys determine whether
/// the stored word needs a checked union injection or projection.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct DictionaryFields {
    pub(crate) name: String,
    pub(crate) total: bool,
    pub(crate) entries: Vec<(String, Type)>,
    pub(crate) storage: Type,
}

impl DictionaryFields {
    pub(crate) fn member(&self, name: &str) -> Option<Type> {
        self.entries
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, ty)| *ty)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Shape {
    StringLiterals(Vec<String>),
    IntegerLiterals(Vec<String>),
    Cursor(Type),
    List(Type),
    RecursiveList((usize, usize)),
    /// A module's single read-only list. Aliases retain its identity, copies do not.
    StaticStrings(&'static str),
    Dict(Type, Type),
    TypedDict(Rc<DictionaryFields>),
    OrderedDict(Type, Type),
    DefaultSequenceDict(Type, Type),
    Counter(Type),
    Set(Type),
    Deque(Type),
    Tuple(Vec<Type>),
    /// Snapshot with dictionary semantics, visible only to the JSON encoder.
    JsonRow(Vec<String>, Vec<Type>),
    ModuleSpec(Vec<Type>),
    NamedTuple(TupleOrigin, Vec<Type>),
    PartialFrame(Vec<Type>),
    LenFrame(Vec<Type>),
    /// The class name, owned positional tuple and its formatting capability travel together.
    CallbackArgument(Type),
    /// Its concrete record descriptor owns the argument and describes its real type.
    CallbackPositional,
    VarTuple(Type),
    /// Display segments are fixed fields or repetitions of an item of known type.
    DisplayTuple(Vec<(Type, bool)>),
    DeferredCmpFrame((usize, u32), Vec<Type>),
    Callable(Vec<Type>, Type),
    IndexCallable(Type),
    /// True with a false fallback proves a binary stream.
    BinaryPredicate(Type),
    SourceMethod(Type, usize, usize, Option<Type>),
    RecordConstructor(usize, Vec<Type>),
    PartialCallable(PartialFunction),
    /// Public call ABI and the one captured original function. Only the
    /// original has the extra parameter supplied by the wrapper.
    PrefixWrapper(Type, Type),
    DeclaredCache(Type, usize),
    CachedCallable(CachedFunction),
    DispatchCallable(DispatchFunction),
    DispatchRegistry(Type),
    Awaitable(Type),
    ContextValue(Type),
    DirectoryContext(Type),
    ProcessArgs(Type),
    Optional(Type),
    Union(Vec<Type>),
}

/// A partial's adapter keeps its original callable and, when representable, its public args tuple.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct PartialFunction {
    pub callable: Type,
    pub frame: Type,
    pub func_slot: usize,
}

/// The callable ABI stays unchanged; the frame owns both the wrappee and its cache.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct CachedFunction {
    pub callable: Type,
    pub frame: Type,
    pub table: Type,
    pub capacity: i64,
    pub annotations: Option<AnnotationOrigin>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct CachePolicy {
    /// Negative represents an unbounded cache; negative Python sizes normalize to zero.
    pub capacity: i64,
    pub typed: bool,
}

/// A dispatcher owns its original function and a private mutable registry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct DispatchFunction {
    pub callable: Type,
    pub frame: Type,
    pub registry: Type,
    pub metadata: Type,
}

/// A cache delegates annotation evaluation to the captured declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum AnnotationOrigin {
    Module(crate::modules::DefinitionId),
    Local(usize),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum TupleOrigin {
    /// Internal cache item (computed Python hash, exact record owner).
    /// It cannot be constructed by a user tuple expression.
    HashedRecord,
    Declaration(DefinitionId),
    StructSequence(&'static str, &'static [&'static str]),
    StructTime(Type, Type),
    LibraryNamedTuple(&'static str, &'static [&'static str]),
}

const URL_FIELDS: &[&str] = &["scheme", "netloc", "path", "query", "fragment"];
pub(crate) const SPLIT_RESULT: TupleOrigin =
    TupleOrigin::LibraryNamedTuple("SplitResult", URL_FIELDS);
pub(crate) const SPLIT_RESULT_BYTES: TupleOrigin =
    TupleOrigin::LibraryNamedTuple("SplitResultBytes", URL_FIELDS);

pub(crate) const CACHE_INFO: TupleOrigin =
    TupleOrigin::LibraryNamedTuple("CacheInfo", &["hits", "misses", "maxsize", "currsize"]);

#[derive(Clone)]
pub(crate) struct NamedException {
    pub id: u32,
    pub name: String,
    pub base: u32,
    pub ancestors: Vec<u32>,
}

pub(crate) struct NamedTuple {
    pub(crate) name: String,
    pub(crate) fields: Vec<String>,
}

pub(crate) struct FunctionSite {
    pub module: String,
    pub qualname: String,
    pub doc: Option<String>,
    pub line: u32,
}
#[derive(Clone, Copy)]
pub(crate) enum CoroutineTarget {
    Coroutine,
    Partial(usize),
}
#[derive(Default)]
struct Storage {
    record_arguments: HashMap<(DefinitionId, DefinitionId), Type>,
    recursive: recursive::Lists,
    numeric_accumulators: HashSet<(usize, u32)>,
    // One homogeneous table layout per source allocation, shared by aliases.
    weak_sites: HashMap<(usize, u32), usize>,
    weak_keys: HashMap<usize, Type>,
    weak_values: Vec<Option<Type>>,
    shapes: Vec<Shape>,
    has_module_spec: bool,
    named_tuples: HashMap<DefinitionId, Rc<NamedTuple>>,
    binary_readers: HashSet<usize>,
    cache_adapters: HashMap<usize, (CachePolicy, Option<usize>)>,
    source_sites: HashMap<(usize, u32), Rc<FunctionSite>>,
    module_list_appends: HashMap<DefinitionId, ModuleListAppends>,
    mapping_operands: HashMap<(usize, ruff_text_size::TextRange), MappingOperand>,
    document_list_sites: HashSet<(usize, u32, Option<usize>)>,
    writable_maps: HashSet<(usize, u32)>,
    function_sites: HashMap<usize, Rc<FunctionSite>>,
    /// Bound ABI entries for lifted defs have a closure, not a method receiver.
    closure_entries: HashSet<usize>,
    coroutine_targets: HashMap<usize, CoroutineTarget>,
    plain_callbacks: HashSet<Type>,
    /// Exact constructor adapters safe to store, never erased functions.
    stored_factories: HashSet<Type>,
    wrapper_copies: HashSet<Type>,
    directly_reflected: HashSet<usize>,
    object_providers: HashSet<usize>,
    function_list_items: HashMap<String, Option<Type>>,
    constructor_targets: HashMap<usize, usize>,
    factory_views: HashMap<(usize, Type), usize>,
    // type[T] may be interned before the source initializer has been
    // normalized. The class owns one checked, receiver-free call ABI.
    constructor_signatures: HashMap<usize, Type>,
    constructor_slots: BTreeMap<(usize, Option<usize>), usize>,
    exceptions: Vec<NamedException>,
    ids: HashMap<Shape, usize>,
    hashable_records: HashSet<usize>,
    identity_keys: HashSet<usize>,
    value_structs: HashSet<usize>,
    custom_truth: HashSet<usize>,
    exact_record_arms: HashSet<usize>,
    pathlike_records: HashSet<usize>,
    fallible_keys: HashSet<usize>,
    concrete_subclasses: HashMap<usize, Vec<Type>>,
}

/// A store site is a hint only. Disagreeing checks permanently abandon
/// the hint and let ordinary insertion diagnostics decide the result.
#[derive(Clone, Copy)]
enum MappingOperand {
    Pending,
    Known(Type),
    Conflicting,
}

/// Only an unannotated allocation with exclusively string appends needs a
/// different layout from the ordinary empty-list initializer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModuleListAppends {
    Unseen,
    Strings,
    Other,
}

/// An annotation and a matching inferred literal always receive the same identity.
/// Interior mutability lets independent function checkers share this compilation's
/// type universe without retaining references into its growable storage.
#[derive(Default)]
pub(crate) struct Types(RefCell<Storage>);

#[derive(Default)]
pub(crate) struct ShapePrefix(Vec<Shape>);

impl Types {
    pub(crate) fn record_argument(
        &self,
        owner: DefinitionId,
        parameter: DefinitionId,
    ) -> Option<Type> {
        self.0
            .borrow()
            .record_arguments
            .get(&(owner, parameter))
            .copied()
    }

    pub(crate) fn bind_record_argument(
        &self,
        owner: DefinitionId,
        parameter: DefinitionId,
        ty: Type,
    ) {
        self.0
            .borrow_mut()
            .record_arguments
            .insert((owner, parameter), ty);
    }

    pub(crate) fn widen_accumulator(&self, module: usize, site: u32) -> bool {
        self.0
            .borrow_mut()
            .numeric_accumulators
            .insert((module, site))
    }

    pub(crate) fn numeric_accumulator(&self, module: usize, site: u32) -> bool {
        self.0
            .borrow()
            .numeric_accumulators
            .contains(&(module, site))
    }

    pub(crate) fn weak_dictionary(&self, site: (usize, u32)) -> Type {
        let mut storage = self.0.borrow_mut();
        let next = storage.weak_values.len();
        let id = *storage.weak_sites.entry(site).or_insert(next);
        if id == next {
            storage.weak_values.push(None);
        }
        Type::WeakKeyDict(id)
    }

    pub(crate) fn bind_weak_key(&self, id: usize, key: Type) -> bool {
        *self.0.borrow_mut().weak_keys.entry(id).or_insert(key) == key
    }

    pub(crate) fn weak_key(&self, id: usize) -> Option<Type> {
        self.0.borrow().weak_keys.get(&id).copied()
    }

    pub(crate) fn bind_weak_value(&self, id: usize, value: Type) -> bool {
        *self.0.borrow_mut().weak_values[id].get_or_insert(value) == value
    }

    pub(crate) fn weak_value(&self, id: usize) -> Option<Type> {
        self.0.borrow().weak_values.get(id).copied().flatten()
    }

    pub(crate) fn mapping_operand(
        &self,
        module: usize,
        site: ruff_text_size::TextRange,
    ) -> Option<Type> {
        match self
            .0
            .borrow_mut()
            .mapping_operands
            .entry((module, site))
            .or_insert(MappingOperand::Pending)
        {
            MappingOperand::Known(ty) => Some(*ty),
            _ => None,
        }
    }

    pub(crate) fn observe_mapping_operand(
        &self,
        module: usize,
        site: ruff_text_size::TextRange,
        ty: Type,
    ) -> bool {
        if !matches!(
            ty,
            Type::Str | Type::Bytes | Type::Int | Type::Bool | Type::Float
        ) {
            return false;
        }
        let mut storage = self.0.borrow_mut();
        let Some(state) = storage.mapping_operands.get_mut(&(module, site)) else {
            return false;
        };
        *state = match *state {
            MappingOperand::Pending => MappingOperand::Known(ty),
            MappingOperand::Known(previous) if previous != ty => MappingOperand::Conflicting,
            _ => return false,
        };
        true
    }

    pub(crate) fn infer_module_list(&self, owner: DefinitionId) {
        self.0
            .borrow_mut()
            .module_list_appends
            .insert(owner, ModuleListAppends::Unseen);
    }

    pub(crate) fn module_list_uses_strings(&self, owner: DefinitionId) -> Option<bool> {
        self.0
            .borrow()
            .module_list_appends
            .get(&owner)
            .map(|state| *state == ModuleListAppends::Strings)
    }

    pub(crate) fn observe_module_list_use(&self, owner: DefinitionId, string_append: bool) -> bool {
        let mut storage = self.0.borrow_mut();
        let state = storage
            .module_list_appends
            .get_mut(&owner)
            .expect("tracked module list");
        let previous = *state;
        if !string_append {
            *state = ModuleListAppends::Other;
        } else if previous == ModuleListAppends::Unseen {
            *state = ModuleListAppends::Strings;
        }
        (*state == ModuleListAppends::Strings) != (previous == ModuleListAppends::Strings)
    }

    pub(crate) fn writable_map(&self, module: usize, site: u32) -> bool {
        self.0.borrow().writable_maps.contains(&(module, site))
    }

    pub(crate) fn request_writable_map(&self, module: usize, site: u32) -> bool {
        self.0.borrow_mut().writable_maps.insert((module, site))
    }

    pub(crate) fn collects_document_lists(
        &self,
        module: usize,
        site: u32,
        class: Option<usize>,
    ) -> bool {
        self.0
            .borrow()
            .document_list_sites
            .contains(&(module, site, class))
    }

    pub(crate) fn record_document_lists(
        &self,
        module: usize,
        site: u32,
        class: Option<usize>,
    ) -> bool {
        self.0
            .borrow_mut()
            .document_list_sites
            .insert((module, site, class))
    }

    pub(crate) fn shape_count(&self) -> usize {
        self.0.borrow().shapes.len()
    }

    pub(crate) fn save_prefix(&self, previous: &mut ShapePrefix) {
        let storage = self.0.borrow();
        if previous.0 != storage.shapes {
            previous.0.clone_from(&storage.shapes);
        }
    }

    pub(crate) fn matches_prefix(&self, previous: &ShapePrefix) -> bool {
        previous.0.starts_with(&self.0.borrow().shapes)
    }
}

impl Types {
    /// Checks an identity without using the unchecked shape accessors below.
    pub(crate) fn verify_type(&self, ty: Type, classes: usize) -> Result<(), String> {
        let storage = self.0.borrow();
        let valid = match ty {
            // A temporary inference marker cannot be emitted.
            Type::WeakProbe(id) => storage.weak_keys.contains_key(&id),
            Type::WeakKeyDict(id) => id < storage.weak_values.len(),
            Type::Unrepresented | Type::PrivateComplex => false,
            Type::StrLiteral(id) => {
                matches!(storage.shapes.get(id), Some(Shape::StringLiterals(_)))
            }
            Type::IntLiteral(id) => {
                matches!(storage.shapes.get(id), Some(Shape::IntegerLiterals(_)))
            }
            Type::ModuleSpec(id) => {
                matches!(storage.shapes.get(id), Some(Shape::ModuleSpec(fields)) if fields.len() == 8)
            }
            Type::SimpleNamespace(id) => {
                matches!(storage.shapes.get(id), Some(Shape::Dict(Type::Str, _)))
            }
            Type::Cursor(id) => matches!(storage.shapes.get(id), Some(Shape::Cursor(_))),
            Type::List(id) => matches!(
                storage.shapes.get(id),
                Some(Shape::List(_) | Shape::RecursiveList(_) | Shape::StaticStrings(_))
            ),
            Type::ReadOnlyMapping(id) => matches!(storage.shapes.get(id), Some(Shape::Dict(..))),
            Type::CacheState(id) => matches!(storage.shapes.get(id), Some(Shape::Dict(..))),
            Type::Dict(id) => matches!(
                storage.shapes.get(id),
                Some(
                    Shape::Dict(..)
                        | Shape::TypedDict(_)
                        | Shape::OrderedDict(..)
                        | Shape::DefaultSequenceDict(..)
                        | Shape::Counter(_)
                        | Shape::DispatchRegistry(_)
                )
            ),
            Type::Set(id) => matches!(storage.shapes.get(id), Some(Shape::Set(_))),
            Type::ChainMap(id) => matches!(storage.shapes.get(id), Some(Shape::Dict(..))),
            Type::Deque(id) => matches!(storage.shapes.get(id), Some(Shape::Deque(_))),
            Type::Tuple(id) => matches!(
                storage.shapes.get(id),
                Some(
                    Shape::Tuple(_)
                        | Shape::JsonRow(..)
                        | Shape::NamedTuple(..)
                        | Shape::PartialFrame(_)
                        | Shape::LenFrame(_)
                        | Shape::CallbackArgument(_)
                        | Shape::CallbackPositional
                        | Shape::DeferredCmpFrame(..)
                )
            ),
            Type::CmpKey(id, bound) => {
                matches!(storage.shapes.get(id), Some(Shape::PartialFrame(fields) | Shape::DeferredCmpFrame(_, fields)) if fields.len() == if bound { 2 } else { 1 })
            }
            Type::NullContext(id) | Type::YieldingContext { item: id, .. } => {
                matches!(storage.shapes.get(id), Some(Shape::Tuple(fields)) if fields.len() == 1)
            }
            Type::ForwardRef(id) => {
                matches!(storage.shapes.get(id), Some(Shape::Tuple(fields)) if fields.len() == 5)
            }
            Type::AnnotationValue(id) => {
                matches!(storage.shapes.get(id), Some(Shape::Tuple(fields))
                if fields.iter().all(|t| matches!(t, Type::BuiltinClass | Type::Str | Type::None | Type::ForwardRef(_))))
            }
            Type::VarTuple(id) => matches!(
                storage.shapes.get(id),
                Some(Shape::VarTuple(_) | Shape::DisplayTuple(_))
            ),
            Type::Callable(id) => matches!(
                storage.shapes.get(id),
                Some(
                    Shape::Callable(..)
                        | Shape::RecordConstructor(..)
                        | Shape::IndexCallable(_)
                        | Shape::BinaryPredicate(_)
                        | Shape::SourceMethod(..)
                        | Shape::DeclaredCache(..)
                        | Shape::CachedCallable(_)
                        | Shape::DispatchCallable(_)
                        | Shape::PartialCallable(_)
                        | Shape::PrefixWrapper(..)
                )
            ),
            Type::Optional(id) => matches!(storage.shapes.get(id), Some(Shape::Optional(_))),
            Type::Union(id) => matches!(storage.shapes.get(id), Some(Shape::Union(_))),
            Type::Class(id)
            | Type::WeakProxy(id)
            | Type::NamedException(id)
            | Type::IntEnum(id)
            | Type::StrEnum(id)
            | Type::Enum(id) => id < classes,
            Type::Coroutine(id) | Type::Task(id) | Type::Future(id) => {
                matches!(storage.shapes.get(id), Some(Shape::Awaitable(_)))
            }
            Type::DirectoryContext(id) => {
                matches!(storage.shapes.get(id), Some(Shape::DirectoryContext(_)))
            }
            Type::ContextVar(id) | Type::ContextToken(id) => {
                matches!(storage.shapes.get(id), Some(Shape::ContextValue(_)))
            }
            Type::AsyncProcess(bits) => bits <= 3,
            Type::Popen(_, _, id) | Type::CompletedProcess(_, Some(id)) => {
                matches!(storage.shapes.get(id), Some(Shape::ProcessArgs(_)))
            }
            Type::Int
            | Type::Float
            | Type::FunctionValue
            | Type::BuiltinClass
            | Type::Bool
            | Type::BoolLiteral(_)
            | Type::Str
            | Type::Bytes
            | Type::ListInt
            | Type::StringIterable
            | Type::FrozenStrings
            | Type::FrozenInts
            | Type::StringKeys
            | Type::Iterator
            | Type::ByteArray
            | Type::FloatArray(_)
            | Type::FloatView(_)
            | Type::ByteView(_)
            | Type::ByteOutput
            | Type::TupleBuffer
            | Type::Exception
            | Type::ExceptionClass
            | Type::ExceptionTraceback
            | Type::ExceptionClasses
            | Type::ObjectValue
            | Type::ReadOnlyObjectMapping
            | Type::ImportException
            | Type::TimeoutExpired
            | Type::RedirectStdout { .. }
            | Type::TextIO
            | Type::TextWrapper
            | Type::StringIO
            | Type::HandlerLock
            | Type::SourceModule
            | Type::BytesIO
            | Type::BinaryIO
            | Type::Path
            | Type::PurePath(_)
            | Type::Range
            | Type::SysImplementation
            | Type::CompletedProcess(_, None)
            | Type::ActivePopen
            | Type::EventLoop
            | Type::TaskGroup
            | Type::GeneratorContext
            | Type::ExitStack
            | Type::Context
            | Type::ContextMissing
            | Type::Semaphore
            | Type::Document(_)
            | Type::NativeModule
            | Type::ModuleNamespace
            | Type::LogFormatter
            | Type::LogRecord
            | Type::Logger
            | Type::LogManager
            | Type::TimedFileHandler
            | Type::ProcessSelectorClass
            | Type::ClockTime
            | Type::Calendar(_)
            | Type::StrDescriptor(_)
            | Type::Placeholder(_)
            | Type::FunctionRef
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
            | Type::Tensor
            | Type::JsonDecoder
            | Type::JsonEncoder
            | Type::ZipFile
            | Type::ZipInfo
            | Type::CsvRow
            | Type::CsvReader(_)
            | Type::CsvWriter
            | Type::RegexPattern
            | Type::BinaryStruct(_)
            | Type::RegexBytesPattern
            | Type::RegexBytesMatch
            | Type::RegexMatch
            | Type::JsonRoot
            | Type::JsonValue
            | Type::JsonObject
            | Type::Patch(_)
            | Type::None => true,
        };
        if valid {
            Ok(())
        } else {
            Err(format!("invalid type identity {ty}"))
        }
    }

    /// Interned structural types refer to earlier shapes; nominal class edges are separate.
    pub(crate) fn verify_shapes(&self, classes: usize) -> Result<(), String> {
        let storage = self.0.borrow();
        for (id, shape) in storage.shapes.iter().enumerate() {
            let children: Vec<Type> = match shape {
                Shape::StringLiterals(_) | Shape::IntegerLiterals(_) | Shape::StaticStrings(_) => {
                    Vec::new()
                }
                Shape::RecursiveList(_) => {
                    let item = self
                        .recursive_element(id)
                        .ok_or_else(|| format!("unbound recursive list #{id}"))?;
                    self.verify_type(item, classes)?;
                    Vec::new()
                }
                Shape::LenFrame(prefix) => prefix.clone(),
                Shape::CallbackArgument(positional) => vec![Type::Str, *positional, Type::Bool],
                Shape::CallbackPositional => Vec::new(),
                Shape::DisplayTuple(parts) => parts.iter().map(|&(ty, _)| ty).collect(),
                Shape::VarTuple(ty)
                | Shape::Cursor(ty)
                | Shape::List(ty)
                | Shape::Deque(ty)
                | Shape::Set(ty)
                | Shape::Counter(ty)
                | Shape::DispatchRegistry(ty)
                | Shape::Awaitable(ty)
                | Shape::ContextValue(ty)
                | Shape::DirectoryContext(ty)
                | Shape::ProcessArgs(ty)
                | Shape::Optional(ty) => vec![*ty],
                Shape::TypedDict(fields) => vec![Type::Str, fields.storage],
                Shape::Dict(key, value)
                | Shape::OrderedDict(key, value)
                | Shape::DefaultSequenceDict(key, value) => vec![*key, *value],
                Shape::Tuple(fields)
                | Shape::JsonRow(_, fields)
                | Shape::ModuleSpec(fields)
                | Shape::NamedTuple(_, fields)
                | Shape::PartialFrame(fields)
                | Shape::DeferredCmpFrame(_, fields)
                | Shape::Union(fields) => fields.clone(),
                Shape::IndexCallable(callable)
                | Shape::BinaryPredicate(callable)
                | Shape::SourceMethod(callable, ..)
                | Shape::DeclaredCache(callable, _) => {
                    vec![*callable]
                }
                Shape::PartialCallable(p) => vec![p.callable, p.frame],
                Shape::PrefixWrapper(public, target) => vec![*public, *target],
                Shape::CachedCallable(c) => vec![c.callable, c.frame, c.table],
                Shape::DispatchCallable(d) => vec![d.callable, d.frame, d.registry],
                Shape::Callable(params, returns) => {
                    params.iter().copied().chain([*returns]).collect()
                }
                Shape::RecordConstructor(class, params) => params
                    .iter()
                    .copied()
                    .chain([Type::Class(*class)])
                    .collect(),
            };
            for child in children {
                self.verify_type(child, classes)?;
                if let Type::StrLiteral(child_id)
                | Type::IntLiteral(child_id)
                | Type::Cursor(child_id)
                | Type::VarTuple(child_id)
                | Type::List(child_id)
                | Type::CacheState(child_id)
                | Type::ReadOnlyMapping(child_id)
                | Type::Dict(child_id)
                | Type::ChainMap(child_id)
                | Type::Deque(child_id)
                | Type::Set(child_id)
                | Type::ModuleSpec(child_id)
                | Type::Tuple(child_id)
                | Type::Callable(child_id)
                | Type::Optional(child_id)
                | Type::Coroutine(child_id)
                | Type::Task(child_id)
                | Type::Future(child_id)
                | Type::SimpleNamespace(child_id)
                | Type::NullContext(child_id)
                | Type::YieldingContext { item: child_id, .. }
                | Type::DirectoryContext(child_id)
                | Type::ContextVar(child_id)
                | Type::ContextToken(child_id)
                | Type::Popen(_, _, child_id)
                | Type::Union(child_id) = child
                    && child_id >= id
                {
                    return Err(format!(
                        "type shape #{id} contains a forward or cyclic reference to {child}"
                    ));
                }
            }
        }
        Ok(())
    }
}

impl Types {
    pub(crate) fn set_reflected_functions(
        &self,
        safe: HashSet<Type>,
        direct: HashSet<usize>,
        providers: HashSet<usize>,
        factories: HashSet<Type>,
    ) {
        let mut storage = self.0.borrow_mut();
        storage.stored_factories = factories;
        storage.plain_callbacks = safe;
        storage.directly_reflected = direct;
        storage.object_providers = providers;
    }
    pub(crate) fn set_wrapper_copies(&self, signatures: HashSet<Type>) {
        self.0.borrow_mut().wrapper_copies = signatures;
    }

    pub(crate) fn copies_wrapper_metadata(&self, signature: Type) -> bool {
        self.0.borrow().wrapper_copies.contains(&signature)
    }

    pub(crate) fn is_object_provider(&self, id: usize) -> bool {
        self.0.borrow().object_providers.contains(&id)
    }
    pub(crate) fn needs_function_metadata(&self, ty: Type, id: usize) -> bool {
        let storage = self.0.borrow();
        storage.plain_callbacks.contains(&ty) || storage.directly_reflected.contains(&id)
    }
    pub(crate) fn is_stored_factory(&self, ty: Type) -> bool {
        self.0.borrow().stored_factories.contains(&ty)
    }
    pub(crate) fn is_plain_callback(&self, ty: Type) -> bool {
        self.0.borrow().plain_callbacks.contains(&ty)
    }
    pub(crate) fn clear_function_list_hints(&self) {
        self.0.borrow_mut().function_list_items.clear();
    }

    pub(crate) fn suggest_function_list(&self, name: &str, item: Type) {
        self.0
            .borrow_mut()
            .function_list_items
            .entry(name.to_owned())
            .and_modify(|existing| {
                if *existing != Some(item) {
                    *existing = None;
                }
            })
            .or_insert(Some(item));
    }
    pub(crate) fn function_list_item(&self, name: &str) -> Option<Type> {
        self.0
            .borrow()
            .function_list_items
            .get(name)
            .copied()
            .flatten()
    }
    pub(crate) fn has_function_lists(&self) -> bool {
        !self.0.borrow().function_list_items.is_empty()
    }
    pub(crate) fn has_reflected_functions(&self) -> bool {
        !self.0.borrow().function_sites.is_empty()
    }
    pub(crate) fn add_function_site(&self, module: usize, offset: u32, site: FunctionSite) {
        self.0
            .borrow_mut()
            .source_sites
            .insert((module, offset), Rc::new(site));
    }
    pub(crate) fn bind_function_site(&self, module: usize, offset: u32, id: usize) {
        let mut storage = self.0.borrow_mut();
        if let Some(site) = storage.source_sites.get(&(module, offset)).cloned() {
            storage.function_sites.insert(id, site);
        }
    }
    pub(crate) fn bind_callable_entry(&self, source: usize, entry: usize, closure: bool) {
        let mut storage = self.0.borrow_mut();
        if let Some(site) = storage.function_sites.get(&source).cloned() {
            storage.function_sites.insert(entry, site);
        }
        if closure {
            storage.closure_entries.insert(entry);
        }
    }

    pub(crate) fn is_source_closure(&self, id: usize) -> bool {
        self.0.borrow().closure_entries.contains(&id)
    }

    pub(crate) fn function_site(&self, id: usize) -> Option<Rc<FunctionSite>> {
        self.0.borrow().function_sites.get(&id).cloned()
    }
    pub(crate) fn set_coroutine_target(&self, id: usize, target: CoroutineTarget) {
        self.0.borrow_mut().coroutine_targets.insert(id, target);
    }

    pub(crate) fn coroutine_target(&self, id: usize) -> Option<CoroutineTarget> {
        self.0.borrow().coroutine_targets.get(&id).copied()
    }
    pub(crate) fn set_exception_declarations(&self, declarations: Vec<NamedException>) {
        self.0.borrow_mut().exceptions = declarations;
    }

    pub(crate) fn exception_declarations(&self) -> Ref<'_, [NamedException]> {
        Ref::map(self.0.borrow(), |storage| storage.exceptions.as_slice())
    }

    pub(crate) fn integer_literal(&self, mut values: Vec<String>) -> Type {
        values.sort_unstable();
        values.dedup();
        Type::IntLiteral(self.intern(Shape::IntegerLiterals(values)))
    }

    pub(crate) fn literal_integers(&self, ty: Type) -> Option<Ref<'_, [String]>> {
        let Type::IntLiteral(id) = ty else {
            return None;
        };
        Some(Ref::map(self.0.borrow(), |storage| {
            match &storage.shapes[id] {
                Shape::IntegerLiterals(values) => values.as_slice(),
                _ => unreachable!("literal type identity has an integer domain"),
            }
        }))
    }

    pub(crate) fn string_literal(&self, mut values: Vec<String>) -> Type {
        values.sort_unstable();
        values.dedup();
        Type::StrLiteral(self.intern(Shape::StringLiterals(values)))
    }

    pub(crate) fn literal_strings(&self, ty: Type) -> Option<Ref<'_, [String]>> {
        let Type::StrLiteral(id) = ty else {
            return None;
        };
        Some(Ref::map(self.0.borrow(), |storage| {
            match &storage.shapes[id] {
                Shape::StringLiterals(values) => values.as_slice(),
                _ => unreachable!("literal type identity has a string domain"),
            }
        }))
    }

    pub(crate) fn set_value_structs(&self, ids: HashSet<usize>) {
        self.0.borrow_mut().value_structs = ids;
    }

    pub(crate) fn is_value_struct(&self, ty: Type) -> bool {
        matches!(ty, Type::Class(id) if self.0.borrow().value_structs.contains(&id))
    }

    pub(crate) fn set_identity_keys(&self, keys: HashSet<usize>) {
        self.0.borrow_mut().identity_keys = keys;
    }

    pub(crate) fn identity_key(&self, ty: Type) -> bool {
        matches!(ty, Type::Class(id) if self.0.borrow().identity_keys.contains(&id))
    }

    /// Mutating the fields of a plain identity key cannot change its hash.
    /// This does not make those fields immutable for folding, memoization,
    /// or inclusion in a structural key.
    pub(crate) fn table_key(&self, ty: Type) -> bool {
        self.hashable_key(ty)
            || self.identity_key(ty)
            || matches!(self.payload(ty), Some(Type::Int | Type::Str | Type::Bytes))
    }

    pub(crate) fn set_hashable_records(&self, records: HashSet<usize>) {
        self.0.borrow_mut().hashable_records = records;
    }

    /// Text, raw bytes, Path and a checked path-protocol provider can
    /// share a bounded input layout. Let canonical_union decide whether
    /// their concrete tags are compatible and preserve a single dispatch.
    pub(crate) fn path_input(&self, ty: Type) -> bool {
        let supported = |ty| match ty {
            Type::Str | Type::Bytes | Type::Path => true,
            Type::Class(id) => self.0.borrow().pathlike_records.contains(&id),
            _ => false,
        };
        supported(ty)
            || self
                .members(ty)
                .is_some_and(|arms| arms.into_iter().all(supported))
    }

    pub(crate) fn set_pathlike_records(&self, records: HashSet<usize>) {
        self.0.borrow_mut().pathlike_records = records;
    }

    pub(crate) fn set_exact_record_arms(&self, records: HashSet<usize>) {
        self.0.borrow_mut().exact_record_arms = records;
    }

    pub(crate) fn exact_record_arm(&self, ty: Type) -> bool {
        matches!(ty, Type::Class(id) if self.0.borrow().exact_record_arms.contains(&id))
    }

    pub(crate) fn exact_record_union(&self, ty: Type) -> Option<Vec<usize>> {
        self.members(ty)?
            .into_iter()
            .map(|ty| match ty {
                Type::Class(id) if self.exact_record_arm(ty) => Some(id),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn set_custom_truth(&self, records: HashSet<usize>) {
        self.0.borrow_mut().custom_truth = records;
    }

    pub(crate) fn concrete_subclasses(&self, class: usize) -> Ref<'_, [Type]> {
        Ref::map(self.0.borrow(), |storage| {
            storage
                .concrete_subclasses
                .get(&class)
                .map_or(&[][..], Vec::as_slice)
        })
    }

    pub(crate) fn add_concrete_subclass(&self, class: usize, bases: &[usize]) {
        let mut storage = self.0.borrow_mut();
        for &base in bases {
            storage
                .concrete_subclasses
                .entry(base)
                .or_default()
                .push(Type::Class(class));
        }
    }

    pub(crate) fn mark_fallible_key(&self, class: usize) -> bool {
        self.0.borrow_mut().fallible_keys.insert(class)
    }

    pub(crate) fn fallible_key(&self, ty: Type) -> bool {
        match ty {
            Type::Class(id) => self.0.borrow().fallible_keys.contains(&id),
            Type::Tuple(_) | Type::VarTuple(_) | Type::Optional(_) => self
                .children(ty)
                .into_iter()
                .any(|child| self.fallible_key(child)),
            _ => false,
        }
    }

    /// Scalar fields for which copying an asdict value needs no recursive copy.
    pub(crate) fn asdict_scalar(&self, ty: Type) -> bool {
        matches!(
            self.payload(ty).unwrap_or(ty),
            Type::None
                | Type::Bool
                | Type::Int
                | Type::Float
                | Type::Str
                | Type::StrLiteral(_)
                | Type::Bytes
        )
    }

    /// Python's visible tuple hash differs from the private hash used
    /// by native tables. Only inspect layouts with immutable built-in
    /// leaves. A record with its own equality or hash must run that code.
    pub(crate) fn tuple_hash_projection(&self, ty: Type) -> bool {
        let tuple = |t| self.is_plain_tuple(t) || matches!(t, Type::VarTuple(_));
        let mut pending = if tuple(ty) {
            vec![ty]
        } else if let Some(arms) = self.members(ty)
            && arms.iter().copied().all(tuple)
        {
            arms
        } else {
            return false;
        };
        // Repeated types in a shared tuple shape need only one visit.
        let mut seen = HashSet::new();
        while let Some(item) = pending.pop() {
            if !seen.insert(item) {
                continue;
            }
            match item {
                Type::None
                | Type::Bool
                | Type::BoolLiteral(_)
                | Type::Int
                | Type::IntLiteral(_)
                | Type::Str
                | Type::StrLiteral(_)
                | Type::Bytes => {}
                Type::Optional(_) => pending.push(self.payload(item).unwrap()),
                Type::Union(_) => pending.extend(self.members(item).unwrap()),
                Type::Tuple(_) | Type::VarTuple(_) => {
                    // Spreads can have a fixed prefix and suffix of different
                    // types. Check every part, including the repeated element.
                    let Some(parts) = self.tuple_parts(item) else {
                        return false;
                    };
                    pending.extend(parts.into_iter().map(|(ty, _)| ty));
                }
                _ => return false,
            }
        }
        true
    }

    /// Hash keys have immutable value semantics. Tuple and frozen record fields
    /// may be nullable, including nested immutable records.
    pub(crate) fn hashable_key(&self, ty: Type) -> bool {
        matches!(
            ty,
            Type::Int
                | Type::Str
                | Type::StrLiteral(_)
                | Type::IntEnum(_)
                | Type::StrEnum(_)
                | Type::Enum(_)
                | Type::Bytes
                | Type::Logger
                | Type::Socket
                | Type::Thread
                | Type::ThreadLock
                | Type::ThreadPool
                | Type::Future(_)
                | Type::LogManager
                | Type::Path
                | Type::PurePath(_)
        ) || matches!(ty, Type::Tuple(_) | Type::VarTuple(_) | Type::Class(_))
            && self.immutable_key_field(ty)
    }

    pub(crate) fn immutable_key_field(&self, ty: Type) -> bool {
        if self.is_len_argument(ty) {
            return false;
        }
        if let Some(payload) = self.payload(ty) {
            return self.immutable_key_field(payload);
        }
        match ty {
            Type::Int
            | Type::Bool
            | Type::Str
            | Type::StrLiteral(_)
            | Type::StrEnum(_)
            | Type::Enum(_)
            | Type::Bytes
            | Type::Path
            | Type::PurePath(_)
            | Type::Logger
            | Type::Socket
            | Type::Thread
            | Type::ThreadLock
            | Type::ThreadPool
            | Type::Future(_)
            | Type::LogManager
            | Type::None => true,
            Type::Union(_) => self.is_bool_or_int(ty),
            Type::Class(id) => self.0.borrow().hashable_records.contains(&id),
            // Variable-length displays carry a descriptor per allocation. Only
            // homogeneous tuples whose elements have immutable semantics are keys.
            Type::VarTuple(_) => self
                .var_tuple_element(ty)
                .is_some_and(|item| self.immutable_key_field(item)),
            Type::Tuple(_) if self.is_callback_storage(ty) => false,
            Type::Tuple(_) => self
                .fields(ty)
                .unwrap()
                .into_iter()
                .all(|field| self.immutable_key_field(field)),
            _ => false,
        }
    }

    /// A top-level JSON key is shape-checked before sorting. JSON members
    /// inside tuples cannot use the tuple comparator's statically proven order.
    pub(crate) fn sortable_key(&self, ty: Type) -> bool {
        matches!(ty, Type::JsonValue | Type::ListInt)
            || self.ordered_key(ty)
            || self.flat_priority(ty, true)
    }

    /// Flat float priorities are checked for NaN before ordering. They do
    /// not provide the unconditional total order required by other consumers.
    pub(crate) fn float_priority(&self, ty: Type) -> bool {
        self.flat_priority(ty, false)
    }

    fn flat_priority(&self, ty: Type, tagged: bool) -> bool {
        let numeric = |ty| {
            ty == Type::Float
                || (tagged && matches!(ty, Type::Union(_)) && ty == self.int_or_float())
        };
        matches!(ty, Type::Tuple(_))
            && self.fields(ty).is_some_and(|fields| {
                fields.iter().copied().any(numeric)
                    && fields.into_iter().all(|field| {
                        field == Type::None
                            || numeric(field)
                            || (!matches!(field, Type::Tuple(_)) && self.ordered_key(field))
                    })
            })
    }

    /// Tuple order reads both payloads using the first descriptor. Require
    /// identical field types throughout the shorter tuple. Length breaks
    /// a tie without consulting the remaining fields.
    pub(crate) fn common_tuple_order(&self, left: Type, right: Type) -> bool {
        matches!((left, right), (Type::Tuple(_), Type::Tuple(_)))
            && self.ordered_key(left)
            && self.ordered_key(right)
            && self
                .fields(left)
                .unwrap()
                .iter()
                .zip(self.fields(right).unwrap())
                .all(|(x, y)| *x == y)
    }

    /// A sealed total order permits native stable sorting without comparison
    /// callbacks. Nullable fields and floats are excluded because they need
    /// fallible comparisons or Python's observable boxed-NaN identity.
    pub(crate) fn ordered_key(&self, ty: Type) -> bool {
        match ty {
            path if path.is_posix_path() => true,
            Type::Int
            | Type::Bool
            | Type::Str
            | Type::StrLiteral(_)
            | Type::StrEnum(_)
            | Type::Bytes => true,
            Type::Tuple(_) => self
                .fields(ty)
                .unwrap()
                .into_iter()
                .all(|field| field == Type::None || self.ordered_key(field)),
            _ => false,
        }
    }

    /// Preserve unresolved storage during inference across conditional results.
    pub(crate) fn join_results(&self, left: Type, right: Type) -> Option<Type> {
        if left == Type::Unrepresented || right == Type::Unrepresented {
            Some(Type::Unrepresented)
        } else {
            self.join(left, right)
        }
    }

    /// Joins values only when one existing concrete or nullable layout can hold both.
    pub(crate) fn join(&self, left: Type, right: Type) -> Option<Type> {
        if let (Some(left), Some(right)) = (self.directory_value(left), self.directory_value(right))
        {
            return self
                .join(left, right)
                .map(|value| self.directory_context(value));
        }
        if left == right || self.payload(left) == Some(right) {
            Some(left)
        } else if let Some(signature) = self.common_method_signature(left, right) {
            Some(signature)
        } else if self.payload(right) == Some(left) {
            Some(right)
        } else if left == Type::None {
            Some(self.optional(right))
        } else if right == Type::None {
            Some(self.optional(left))
        } else {
            self.union(&[left, right])
        }
    }

    /// A group carries a single invariant text-or-enum element layout.
    /// Check every nested container and every top-level enum against it.
    /// This guarantees one meaning per tag even after a guard removes arms.
    fn text_enum_group(&self, members: &[Type]) -> bool {
        let item = |owner| {
            self.element(owner)
                .or_else(|| self.var_tuple_element(owner))
        };
        let Some(element) = members.iter().copied().find_map(item) else {
            return false;
        };
        if element == Type::Str {
            // A marker beside a sequence need not be a permitted item.
            // Keep the exact list/tuple element contract, and require
            // every top-level marker to use the same enum descriptor.
            let Some(&marker) = members.iter().find(|t| matches!(t, Type::Enum(_))) else {
                return false;
            };
            return members
                .iter()
                .all(|&ty| ty == marker || ty == Type::Str || item(ty) == Some(Type::Str));
        }
        let Some(inner) = self.members(element) else {
            return false;
        };
        matches!(inner.as_slice(), [Type::Str, Type::Enum(_)])
            && members
                .iter()
                .all(|ty| inner.contains(ty) || item(*ty) == Some(element))
    }

    pub(crate) fn text_enum_values(&self, ty: Type) -> bool {
        self.members(ty).is_some_and(|members| {
            matches!(members.as_slice(), [Type::Str, Type::Enum(_)])
                || self.text_enum_group(&members)
        })
    }

    /// A read-only tuple may expose a wider item type only if all stored
    /// words already use the destination encoding. Str has tag zero. A raw
    /// path, enum or integer would need retagging. Never reinterpret a
    /// mutable container's elements, even when their tags happen to agree.
    pub(crate) fn tuple_item_view(&self, source: Type, target: Type) -> bool {
        source == target
            || self.members(target).is_some_and(|arms| {
                if source == Type::Str {
                    arms.contains(&source)
                } else {
                    self.members(source)
                        .is_some_and(|src| src.iter().all(|ty| arms.contains(ty)))
                }
            })
    }

    pub(crate) fn union(&self, values: &[Type]) -> Option<Type> {
        self.canonical_union(values, false)
    }

    /// The common fields of two differently sized fixed tuples must
    /// have identical layouts. Descriptor length then identifies the
    /// exact arm without adding a tag or allocating a wrapper.
    fn prefix_pair(&self, a: Type, b: Type) -> Option<[Type; 2]> {
        if !self.is_plain_tuple(a) || !self.is_plain_tuple(b) {
            return None;
        }
        let left = self.fields(a)?;
        let right = self.fields(b)?;
        if left.len() == right.len() || !left.iter().zip(&right).all(|(x, y)| x == y) {
            return None;
        }
        Some(if left.len() < right.len() {
            [a, b]
        } else {
            [b, a]
        })
    }

    pub(crate) fn tuple_pair(&self, ty: Type) -> Option<[Type; 2]> {
        let members = self.members(ty)?;
        let [a, b] = members.as_slice() else {
            return None;
        };
        self.prefix_pair(*a, *b)
    }

    /// Unlike a general sort key, a comparison can consume a variable
    /// length tuple in a shared position, checking both lengths recursively.
    pub(crate) fn ordered_tuple_comparison(&self, ty: Type) -> bool {
        fn ordered(types: &Types, ty: Type) -> bool {
            match ty {
                Type::Tuple(_) if types.is_plain_tuple(ty) => types
                    .fields(ty)
                    .unwrap()
                    .into_iter()
                    .all(|t| ordered(types, t)),
                Type::VarTuple(_) => types
                    .var_tuple_element(ty)
                    .is_some_and(|t| ordered(types, t)),
                Type::Int | Type::Str | Type::Bytes | Type::Bool | Type::None => true,
                _ => false,
            }
        }
        match ty {
            Type::Tuple(_) | Type::VarTuple(_) => ordered(self, ty),
            Type::Union(_) => self
                .tuple_pair(ty)
                .is_some_and(|[_, long]| ordered(self, long)),
            _ => false,
        }
    }

    /// Explicit annotations and their narrowed subsets can use the tagged
    /// integer, string and fixed tuple layouts. Do not infer a new union
    /// solely from unrelated unannotated return paths.
    /// Syntax alternatives share a single node-handle ABI. Only the
    /// compiler needs the interned member list, never the runtime value.
    fn syntax_union(&self, members: &[Type]) -> Option<Type> {
        let mut kinds = Vec::new();
        for &member in members {
            let Type::PythonAst(shape) = member else {
                return None;
            };
            match shape {
                AstType::Field => return None,
                AstType::Node(kind) => kinds.push(kind),
                AstType::Alternatives(id) => {
                    for arm in self.members(Type::Union(id as usize))? {
                        let Type::PythonAst(AstType::Node(kind)) = arm else {
                            return None;
                        };
                        kinds.push(kind);
                    }
                }
            }
        }
        kinds.sort_unstable_by_key(|kind| *kind as u8);
        kinds.dedup();
        let mut arms = Vec::new();
        for &kind in &kinds {
            if !kinds.iter().any(|&other| kind != other && kind.is_a(other)) {
                arms.push(Type::PythonAst(AstType::Node(kind)));
            }
        }
        match arms.as_slice() {
            [] => None,
            [only] => Some(*only),
            _ => Some(Type::PythonAst(AstType::Alternatives(
                self.intern(Shape::Union(arms)).try_into().ok()?,
            ))),
        }
    }

    pub(crate) fn syntax_subtype(&self, actual: Type, target: Type) -> bool {
        match (actual, target) {
            (Type::PythonAst(AstType::Node(kind)), Type::PythonAst(AstType::Node(base))) => {
                kind.is_a(base)
            }
            (Type::PythonAst(AstType::Alternatives(id)), Type::PythonAst(_)) => self
                .members(Type::Union(id as usize))
                .is_some_and(|arms| arms.into_iter().all(|ty| self.syntax_subtype(ty, target))),
            (Type::PythonAst(_), Type::PythonAst(AstType::Alternatives(id))) => self
                .members(Type::Union(id as usize))
                .is_some_and(|arms| arms.into_iter().any(|ty| self.syntax_subtype(actual, ty))),
            _ => false,
        }
    }

    pub(crate) fn declared_union(&self, values: &[Type]) -> Option<Type> {
        self.canonical_union(values, true)
    }

    // Flattening a union loses the spelling of Sequence[T]. Reconstitute
    // its native pair only when both arms describe the same element layout.
    fn sequence_members(&self, members: &[Type], declared: bool) -> Option<Type> {
        let (record, pair) = match members {
            [a, b] => (None, (*a, *b)),
            [a, b, c] if declared => match (*a, *b, *c) {
                (r @ Type::Class(_), x, y)
                | (x, r @ Type::Class(_), y)
                | (x, y, r @ Type::Class(_)) => (Some(r), (x, y)),
                _ => return None,
            },
            _ => return None,
        };
        let (list, tuple) = match pair {
            (l @ (Type::List(_) | Type::ListInt), t @ Type::VarTuple(_))
            | (t @ Type::VarTuple(_), l @ (Type::List(_) | Type::ListInt)) => (l, t),
            _ => return None,
        };
        let item = self.element(list)?;
        if self.var_tuple_element(tuple) != Some(item)
            || !(matches!(item, Type::Int | Type::Class(_)) || self.is_plain_tuple(item))
        {
            return None;
        }
        // Removing the nominal arm by isinstance must leave a directly
        // iterable sequence in canonical order.
        Some(match record {
            Some(r) => Type::Union(self.intern(Shape::Union(vec![r, list, tuple]))),
            None => self.sequence_union(list),
        })
    }

    /// A record family can also carry one mutable-list layout. The
    /// list's object tag distinguishes it from every instance. Records
    /// share a tag so each must have an unambiguous concrete descriptor.
    /// A second list cannot be discriminated at runtime (including when
    /// empty). Never widen or copy a mutable element layout to make it fit.
    fn record_alternatives(&self, members: &[Type]) -> Option<Type> {
        let mut records = Vec::new();
        let mut list = None;
        for &ty in members {
            match ty {
                Type::Class(id) if self.exact_record_arm(ty) => records.push(id),
                Type::List(_) | Type::ListInt if list.is_none() => list = Some(ty),
                _ => return None,
            }
        }
        if records.is_empty() {
            return None;
        }
        records.sort_unstable();
        // Put the uniquely tagged arm first. Removing it must recover
        // exactly the same canonical type as the original record union.
        let ordered = list
            .into_iter()
            .chain(records.into_iter().map(Type::Class))
            .collect();
        Some(Type::Union(self.intern(Shape::Union(ordered))))
    }

    fn canonical_union(&self, values: &[Type], declared: bool) -> Option<Type> {
        let mut members = Vec::new();
        let mut nullable = false;
        for &value in values {
            let value = if let Some(payload) = self.payload(value) {
                nullable = true;
                payload
            } else {
                value
            };
            if value == Type::None {
                nullable = true;
            } else {
                for member in self.members(value).unwrap_or_else(|| vec![value]) {
                    if !members.contains(&member) {
                        members.push(member);
                    }
                }
            }
        }
        if let Some(ty) = self.sequence_members(&members, declared) {
            return Some(if nullable { self.optional(ty) } else { ty });
        }
        let ty = match members.as_slice() {
            [] if nullable => Type::None,
            [member] => *member,
            choices @ [Type::PythonAst(_), ..] => self.syntax_union(choices)?,
            [
                Type::Calendar(CalendarType::Date),
                Type::Calendar(CalendarType::DateTime),
            ]
            | [
                Type::Calendar(CalendarType::DateTime),
                Type::Calendar(CalendarType::Date),
            ] => Type::Calendar(CalendarType::Date),
            [Type::Float, clock] | [clock, Type::Float]
                if self.time_attributes(*clock).is_some() =>
            {
                Type::Union(self.intern(Shape::Union(vec![Type::Float, *clock])))
            }

            choices @ [_, _, ..]
                if (2..=3).contains(&choices.len())
                    && choices.iter().any(|ty| matches!(ty, Type::VarTuple(_)))
                    && choices.contains(&self.list(Type::Str))
                    && choices.contains(&self.var_tuple(Type::Str))
                    && (choices.len() == 2 || choices.contains(&Type::Str)) =>
            {
                let list = self.list(Type::Str);
                if choices.contains(&Type::Str) {
                    Type::Union(self.intern(Shape::Union(vec![
                        Type::Str,
                        list,
                        self.var_tuple(Type::Str),
                    ])))
                } else {
                    self.sequence_union(list)
                }
            }
            choices @ [_, _, ..] if self.text_enum_group(choices) => {
                let mut ordered = choices.to_vec();
                ordered.sort_by_key(|ty| match ty {
                    Type::Str => 0,
                    Type::List(_) => 1,
                    Type::VarTuple(_) => 2,
                    _ => 3,
                });
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            choices @ [_, _, ..]
                if choices
                    .iter()
                    .any(|ty| matches!(ty, Type::RegexPattern | Type::RegexBytesPattern))
                    && choices.iter().all(|ty| {
                        matches!(
                            ty,
                            Type::Str | Type::Bytes | Type::RegexPattern | Type::RegexBytesPattern
                        )
                    }) =>
            {
                // Two live Objects have distinct, always-true tags. Raw
                // str/bytes can accompany a compiled pattern without
                // losing their original identity or truth behavior.
                let ordered = [
                    Type::Str,
                    Type::Bytes,
                    Type::RegexPattern,
                    Type::RegexBytesPattern,
                ]
                .into_iter()
                .filter(|ty| choices.contains(ty))
                .collect();
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            [Type::RegexMatch, Type::RegexBytesMatch]
            | [Type::RegexBytesMatch, Type::RegexMatch] => Type::Union(
                self.intern(Shape::Union(vec![Type::RegexMatch, Type::RegexBytesMatch])),
            ),
            [Type::TextIO, Type::BinaryIO] | [Type::BinaryIO, Type::TextIO] => self.io_union(),
            [Type::ObjectValue, Type::Class(_)] | [Type::Class(_), Type::ObjectValue]
                if declared =>
            {
                // The existing object view already carries None and eligible
                // record descriptors. Each store must still prove boxability.
                return Some(Type::ObjectValue);
            }
            [Type::Str, callback] | [callback, Type::Str]
                if declared
                    && (*callback == Type::FunctionValue
                        || self.is_synchronous_callback(*callback)) =>
            {
                Type::Union(self.intern(Shape::Union(vec![Type::Str, *callback])))
            }
            [record @ Type::Class(id), callback] | [callback, record @ Type::Class(id)]
                if declared
                    && (*callback == Type::FunctionValue
                        || self.is_synchronous_callback(*callback))
                    && !self.0.borrow().custom_truth.contains(id) =>
            {
                // A decorator factory can return a record immediately or a
                // callback that constructs it. Both own one record pointer.
                Type::Union(self.intern(Shape::Union(vec![*record, *callback])))
            }
            [Type::ObjectValue, function] | [function, Type::ObjectValue]
                if self.is_synchronous_callback(*function) =>
            {
                // The data arm can itself be None. Canonicalize it to the
                // optional zero outside the tagged owner in every spelling.
                nullable = true;
                Type::Union(self.intern(Shape::Union(vec![Type::ObjectValue, *function])))
            }
            [Type::Int, Type::Float] | [Type::Float, Type::Int]
                if declared
                    || values
                        .iter()
                        .any(|&ty| self.payload(ty).unwrap_or(ty) == self.int_or_float()) =>
            {
                // Explicit alternatives share the bounded-float layout.
                // Keep unrelated inferred numeric branches unchanged.
                self.int_or_float()
            }
            [Type::Str, Type::Int] | [Type::Int, Type::Str] if declared => self.string_or_int(),
            [Type::Int, tuple] | [tuple, Type::Int] if declared && self.is_plain_tuple(*tuple) => {
                Type::Union(self.intern(Shape::Union(vec![Type::Int, *tuple])))
            }
            choices @ [_, _, ..]
                if declared
                    && choices
                        .iter()
                        .filter(|ty| matches!(ty, Type::Tuple(_)))
                        .count()
                        == 1
                    && choices.iter().all(|&ty| {
                        matches!(ty, Type::Int | Type::Str)
                            || self.is_plain_tuple(ty)
                                && self.homogeneous_tuple_element(ty) == Some(Type::Int)
                    }) =>
            {
                // Source order cannot determine the tag or layout identity.
                // All fixed tuples share one owner tag, hence exactly one shape.
                let mut ordered = choices.to_vec();
                ordered.sort_by_key(|ty| match ty {
                    Type::Str => 0,
                    Type::Int => 1,
                    _ => 2,
                });
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            [a @ Type::Tuple(_), b @ Type::Tuple(_)] if declared => {
                let pair = self.prefix_pair(*a, *b)?;
                Type::Union(self.intern(Shape::Union(pair.to_vec())))
            }
            [a, b] if a.is_bool() && b.is_bool() => Type::Bool,
            [Type::Bool, Type::Int] | [Type::Int, Type::Bool] => {
                Type::Union(self.intern(Shape::Union(vec![Type::Bool, Type::Int])))
            }
            [Type::Bool, Type::LogRecord] | [Type::LogRecord, Type::Bool] => {
                Type::Union(self.intern(Shape::Union(vec![Type::Bool, Type::LogRecord])))
            }
            choices @ [_, _, ..]
                if choices
                    .iter()
                    .all(|ty| matches!(ty, Type::Int | Type::IntLiteral(_))) =>
            {
                if choices.contains(&Type::Int) {
                    Type::Int
                } else {
                    let mut values = Vec::new();
                    for &ty in choices {
                        values.extend(self.literal_integers(ty).unwrap().iter().cloned());
                    }
                    self.integer_literal(values)
                }
            }
            choices @ [_, _, ..]
                if choices
                    .iter()
                    .all(|ty| matches!(ty, Type::Str | Type::StrLiteral(_))) =>
            {
                if choices.contains(&Type::Str) {
                    Type::Str
                } else {
                    let mut strings = Vec::new();
                    for &ty in choices {
                        strings.extend(self.literal_strings(ty).unwrap().iter().cloned());
                    }
                    self.string_literal(strings)
                }
            }
            choices @ [_, _, ..]
                if declared && let Some(layout) = self.record_alternatives(choices) =>
            {
                layout
            }
            // A class selector may be a class object, a tuple of class
            // objects or one family of instances. Preserve the same order
            // for narrowed pairs and for either spelling of a union.
            choices @ [_, _, ..]
                if choices.len() <= 3
                    && choices
                        .iter()
                        .filter(|t| matches!(t, Type::Class(_)))
                        .count()
                        <= 1
                    && choices.iter().all(|&ty| match ty {
                        Type::BuiltinClass => true,
                        Type::VarTuple(_) => self.var_tuple_element(ty) == Some(Type::BuiltinClass),
                        Type::Class(id) => !self.0.borrow().custom_truth.contains(&id),
                        _ => false,
                    }) =>
            {
                let mut ordered = choices.to_vec();
                ordered.sort_by_key(|ty| match ty {
                    Type::BuiltinClass => 0,
                    Type::VarTuple(_) => 1,
                    _ => 2,
                });
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            [tuple, record @ Type::Class(_)] | [record @ Type::Class(_), tuple]
                if declared
                    && (self.is_plain_tuple(*tuple) || matches!(tuple, Type::VarTuple(_))) =>
            {
                // The two owners have the same record tag. Keep the class
                // first so protocol dispatch tests all of its concrete
                // descriptors before projecting the tuple arm.
                Type::Union(self.intern(Shape::Union(vec![*record, *tuple])))
            }
            [Type::Str, record @ Type::Class(id)] | [record @ Type::Class(id), Type::Str]
                if declared && !self.0.borrow().custom_truth.contains(id) =>
            {
                // No coercion to str. The original record owner and its
                // descriptor survive until a checked projection.
                Type::Union(self.intern(Shape::Union(vec![Type::Str, *record])))
            }
            [dict @ Type::Dict(_), record @ Type::Class(id)]
            | [record @ Type::Class(id), dict @ Type::Dict(_)]
                if !self.0.borrow().custom_truth.contains(id) =>
            {
                Type::Union(self.intern(Shape::Union(vec![*dict, *record])))
            }
            choices @ [_, _, ..]
                if choices.iter().any(|ty| matches!(ty, Type::IntEnum(_)))
                    && choices
                        .iter()
                        .all(|ty| matches!(ty, Type::Str | Type::Int | Type::IntEnum(_)))
                    && choices
                        .iter()
                        .filter(|ty| matches!(ty, Type::IntEnum(_)))
                        .count()
                        == 1 =>
            {
                let mut ordered = choices.to_vec();
                ordered.sort_by_key(|ty| match ty {
                    Type::Str => 0,
                    Type::Int => 1,
                    _ => 2,
                });
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            choices @ [_, _, ..]
                if choices.contains(&Type::Path)
                    && choices.contains(&Type::Int)
                    && choices.iter().all(|ty| {
                        matches!(ty, Type::Int | Type::Path | Type::Str | Type::Bytes)
                    }) =>
            {
                // File descriptors are integers, never path spellings. Split
                // them first to keep the remaining path protocol intact.
                let ordered = [Type::Int, Type::Str, Type::Bytes, Type::Path]
                    .into_iter()
                    .filter(|ty| choices.contains(ty))
                    .collect();
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            choices @ [_, _, ..]
                if declared
                    && choices
                        .iter()
                        .any(|&ty| matches!(ty, Type::List(_) | Type::ListInt))
                    && choices.iter().all(|&ty| {
                        matches!(
                            ty,
                            Type::Str
                                | Type::Bytes
                                | Type::Path
                                | Type::ByteArray
                                | Type::List(_)
                                | Type::ListInt
                        )
                    }) =>
            {
                // These pointer owners each have a native truth/ownership
                // protocol. An exact list carries its original element layout,
                // including nested unions. Do not conflate two mutable layouts.
                let mut ordered = choices.to_vec();
                ordered.sort_by_key(|&ty| native_union_tag(ty));
                if ordered
                    .windows(2)
                    .any(|p| native_union_tag(p[0]) == native_union_tag(p[1]))
                {
                    return None;
                }
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            [Type::Str, other] | [other, Type::Str]
                if matches!(
                    other,
                    Type::Bool
                        | Type::BoolLiteral(_)
                        | Type::Bytes
                        | Type::Path
                        | Type::FrozenStrings
                        | Type::Enum(_)
                ) || self.element(*other) == Some(Type::Str) =>
            {
                Type::Union(self.intern(Shape::Union(vec![Type::Str, *other])))
            }
            choices @ [_, _, ..]
                if choices
                    .iter()
                    .filter(|t| matches!(t, Type::Class(_)))
                    .count()
                    == 1
                    && choices.iter().all(|&ty| match ty {
                        Type::Int | Type::Str | Type::Bytes | Type::Path => true,
                        Type::Class(id) => {
                            self.0.borrow().pathlike_records.contains(&id)
                                && !self.0.borrow().custom_truth.contains(&id)
                        }
                        _ => false,
                    }) =>
            {
                // The record arm stays a record until a path operation is
                // evaluated, so __fspath__ side effects happen at that use.
                let mut ordered = choices.to_vec();
                ordered.sort_by_key(|ty| match ty {
                    Type::Int => 0,
                    Type::Str => 1,
                    Type::Bytes => 2,
                    Type::Path => 3,
                    _ => 4,
                });
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            choices @ [_, _, ..]
                if choices.contains(&Type::ByteArray)
                    && choices
                        .iter()
                        .all(|ty| matches!(ty, Type::Str | Type::Bytes | Type::ByteArray)) =>
            {
                // The same tag always denotes the same owner in this family,
                // including the pair left after eliminating the text arm.
                let ordered = [Type::Str, Type::Bytes, Type::ByteArray]
                    .into_iter()
                    .filter(|ty| choices.contains(ty))
                    .collect();
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            [record @ Type::Class(id), Type::Exception]
            | [Type::Exception, record @ Type::Class(id)]
                if !self.0.borrow().custom_truth.contains(id) =>
            {
                Type::Union(self.intern(Shape::Union(vec![*record, Type::Exception])))
            }
            choices @ [_, _, ..]
                if choices
                    .iter()
                    .all(|ty| matches!(ty, Type::Str | Type::Bytes | Type::Path)) =>
            {
                let ordered = [Type::Str, Type::Bytes, Type::Path]
                    .into_iter()
                    .filter(|ty| choices.contains(ty))
                    .collect();
                Type::Union(self.intern(Shape::Union(ordered)))
            }
            _ => return None,
        };
        Some(if nullable { self.optional(ty) } else { ty })
    }

    pub(crate) fn record_or_callback(&self, ty: Type) -> bool {
        matches!(
            self.members(ty).as_deref(),
            Some([Type::Class(_), Type::Callable(_) | Type::FunctionValue])
        )
    }

    /// A class arm may itself implement __call__, so accepting a function
    /// on assignment does not make callable() a discriminator for that pair.
    pub(crate) fn accepts_erased_function(&self, ty: Type) -> bool {
        let inner = self.payload(ty).unwrap_or(ty);
        self.callable_arm(ty) == Some(Type::FunctionValue)
            || matches!(
                self.members(inner).as_deref(),
                Some([Type::Class(_), Type::FunctionValue])
            )
    }

    /// Return the sole callable member when callable() can inspect the
    /// native tag. A text alternative is never a boxed object.
    pub(crate) fn callable_arm(&self, ty: Type) -> Option<Type> {
        let inner = self.payload(ty).unwrap_or(ty);
        // A bare erased view admits exactly one native call convention.
        // Verified stores below and a runtime certificate on the original
        // singleton keep this distinct from arbitrary Python function records.
        if inner == Type::ObjectValue {
            return Some(self.callable(Vec::new(), Type::ObjectValue));
        }
        if inner == Type::FunctionValue {
            return Some(Type::FunctionValue);
        }
        if let Some(
            [
                Type::Str,
                callback @ (Type::FunctionValue | Type::Callable(_)),
            ],
        ) = self.members(inner).as_deref()
        {
            return Some(*callback);
        }
        self.value_callback(ty)
    }

    /// A value or a function with a closed positional calling convention.
    pub(crate) fn value_callback(&self, ty: Type) -> Option<Type> {
        let ty = self.payload(ty).unwrap_or(ty);
        let Type::Union(id) = ty else { return None };
        let storage = self.0.borrow();
        let Shape::Union(members) = &storage.shapes[id] else {
            return None;
        };
        let [Type::ObjectValue, function @ Type::Callable(_)] = members.as_slice() else {
            return None;
        };
        Some(*function)
    }

    /// Sequences with identical display and repr and no user callbacks.
    pub(crate) fn format_sequence(&self, ty: Type) -> bool {
        let element = match ty {
            Type::ListInt | Type::List(_) => self.element(ty),
            Type::VarTuple(_) => self.var_tuple_element(ty),
            Type::Tuple(_) if self.is_plain_tuple(ty) => self.homogeneous_tuple_element(ty),
            Type::Union(_) => self.sequence_union_element(ty),
            _ => None,
        };
        matches!(element, Some(Type::Str | Type::Int))
    }

    /// A named field uses structural repr for the list as a whole. Lists
    /// of erased data already have the same display service as repr(list).
    /// A selected element must also have a concrete native tag.
    pub(crate) fn named_format_field(&self, ty: Type) -> bool {
        let ty = self.payload(ty).unwrap_or(ty);
        let supported = |ty| {
            matches!(ty, Type::Str | Type::Int | Type::Bool | Type::Float)
                || self.format_sequence(ty)
                || (matches!(ty, Type::List(_))
                    && self.element(ty).is_some_and(|element| {
                        matches!(
                            self.payload(element).unwrap_or(element),
                            Type::ObjectValue
                                | Type::Str
                                | Type::Int
                                | Type::Bool
                                | Type::Float
                                | Type::Bytes
                                | Type::None
                                | Type::Enum(_)
                                | Type::StrEnum(_)
                        )
                    }))
        };
        matches!(ty, Type::None | Type::StrEnum(_))
            || supported(ty)
            || self
                .members(ty)
                .is_some_and(|arms| arms.into_iter().all(supported))
    }

    /// A closed builtin result that can be either a string or an integer.
    /// Narrow the result before using it as either concrete type.
    pub(crate) fn string_or_int(&self) -> Type {
        Type::Union(self.intern(Shape::Union(vec![Type::Str, Type::Int])))
    }

    pub(crate) fn filename(&self) -> Type {
        self.union(&[Type::Int, Type::Str, Type::Bytes, Type::Path])
            .unwrap()
    }

    pub(crate) fn io_union(&self) -> Type {
        Type::Union(self.intern(Shape::Union(vec![Type::TextIO, Type::BinaryIO])))
    }

    /// A factory can either keep an original stream or create a Python
    /// TextIOWrapper subclass. Preserve the record's separate tag and owner.
    pub(crate) fn wrapped_stream(&self, class: usize) -> Option<Type> {
        self.record_stream(vec![class])
    }

    /// A stream record retains both its concrete descriptor and its own
    /// lifetime. All records share the native class tag, so membership
    /// tests must inspect their descriptors before reading fields.
    pub(crate) fn record_stream(&self, records: Vec<usize>) -> Option<Type> {
        self.stream_layout(vec![Type::TextIO, Type::BinaryIO], records)
    }

    /// An underlying buffer is either a native binary handle or the
    /// original Python delegate. It cannot be a plain text handle.
    pub(crate) fn binary_stream(&self, records: Vec<usize>) -> Option<Type> {
        self.stream_layout(vec![Type::BinaryIO], records)
    }

    fn stream_layout(&self, mut members: Vec<Type>, mut records: Vec<usize>) -> Option<Type> {
        records.sort_unstable();
        records.dedup();
        if records
            .iter()
            .any(|id| self.0.borrow().custom_truth.contains(id))
        {
            return None;
        }
        members.extend(records.into_iter().map(Type::Class));
        Some(Type::Union(self.intern(Shape::Union(members))))
    }

    pub(crate) fn stream_records(&self, ty: Type) -> Option<Vec<usize>> {
        let members = self.members(ty)?;
        let classes = match members.as_slice() {
            [Type::TextIO, Type::BinaryIO, classes @ ..] | [Type::BinaryIO, classes @ ..] => {
                classes
            }
            _ => return None,
        };
        if classes.is_empty() {
            return None;
        }
        classes
            .iter()
            .map(|&ty| match ty {
                Type::Class(id) => Some(id),
                _ => None,
            })
            .collect()
    }

    /// Optional and required stream views preserve each member tag and
    /// every concrete record layout. A narrowing requires a separate guard.
    pub(crate) fn stream_widens(&self, actual: Type, expected: Type) -> bool {
        self.stream_records(expected).is_some()
            && self.members(expected).is_some_and(|target| {
                self.members(actual)
                    .is_some_and(|members| members.iter().all(|arm| target.contains(arm)))
            })
    }

    /// A tuple of class guards can eliminate the IO handles while leaving
    /// several concrete proxy layouts. Their descriptor tags stay intact.
    pub(crate) fn guarded_stream_records(&self, storage: Type, members: &[Type]) -> Option<Type> {
        let declared = self.stream_records(self.payload(storage).unwrap_or(storage))?;
        (members.len() > 1
            && members
                .iter()
                .all(|m| matches!(m, Type::Class(id) if declared.contains(id))))
        .then(|| Type::Union(self.intern(Shape::Union(members.to_vec()))))
    }

    /// The payload shared by a text callback and its captured weak mapping.
    pub(crate) fn stream_callback_payload(&self, callback: Type) -> Option<Type> {
        let (params, result) = self.signature(callback)?;
        let payload = self.payload(result).unwrap_or(result);
        (params.is_empty() && self.stream_wrapper(payload).is_some()).then_some(payload)
    }

    pub(crate) fn stream_wrapper(&self, ty: Type) -> Option<usize> {
        let Type::Union(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::Union(members) => match members.as_slice() {
                [Type::TextIO, Type::BinaryIO, Type::Class(class)] => Some(*class),
                _ => None,
            },
            _ => None,
        }
    }

    /// One identity-bearing native Object pointer, without union tagging.
    pub(crate) fn is_stream_handle(&self, ty: Type) -> bool {
        matches!(
            ty,
            Type::TextIO | Type::TextWrapper | Type::StringIO | Type::BinaryIO | Type::BytesIO
        )
    }

    pub(crate) fn is_line_stream(&self, ty: Type) -> bool {
        self.is_io_union(ty) || self.is_stream_handle(ty)
    }

    pub(crate) fn is_io_union(&self, ty: Type) -> bool {
        let Type::Union(id) = ty else { return false };
        matches!(&self.0.borrow().shapes[id], Shape::Union(members) if members == &[Type::TextIO, Type::BinaryIO])
    }

    pub(crate) fn int_or_float(&self) -> Type {
        Type::Union(self.intern(Shape::Union(vec![Type::Int, Type::Float])))
    }

    pub(crate) fn is_bool_or_int(&self, ty: Type) -> bool {
        let Type::Union(id) = ty else { return false };
        matches!(&self.0.borrow().shapes[id], Shape::Union(members) if members == &[Type::Bool, Type::Int])
    }

    /// SQLite preserves the storage class of each value even within a column.
    pub(crate) fn sqlite_row(&self) -> Type {
        let value = Type::Union(self.intern(Shape::Union(vec![
            Type::Str,
            Type::Bytes,
            Type::Int,
            Type::Float,
        ])));
        self.var_tuple(self.optional(value))
    }

    /// A universal newline decoder reports either one spelling, a tuple of the
    /// distinct spellings in canonical order, or None before it has seen one.
    pub(crate) fn text_newlines_result(&self) -> Type {
        let pair = self.tuple(vec![Type::Str; 2]);
        let triple = self.tuple(vec![Type::Str; 3]);
        self.optional(Type::Union(self.intern(Shape::Union(vec![
            Type::Str,
            pair,
            triple,
        ]))))
    }

    /// A checked read-only slot can hold either physical container without copying its items.
    pub(crate) fn sequence_union(&self, list: Type) -> Type {
        let item = self.element(list).expect("declared sequence list");
        Type::Union(self.intern(Shape::Union(vec![list, self.var_tuple(item)])))
    }

    /// A checked read-only initializer can iterate class objects from
    /// their original tuple or tagged selectors from the declared list.
    /// Each alternative describes its actual storage, including the tuple.
    pub(crate) fn collection(&self, item: Type) -> Type {
        let list = self.list(item);
        if self.hashable_key(item) {
            Type::Union(self.intern(Shape::Union(vec![
                list,
                self.var_tuple(item),
                self.set(item),
            ])))
        } else {
            self.sequence_union(list)
        }
    }

    /// A set has no positional reads. Keep it out of sequence-only operations.
    pub(crate) fn set_collection_item(&self, ty: Type) -> Option<Type> {
        let Type::Union(id) = ty else { return None };
        let shapes = self.0.borrow();
        let Shape::Union(arms) = &shapes.shapes[id] else {
            return None;
        };
        let &[list, tuple, set] = arms.as_slice() else {
            return None;
        };
        let item = self.set_element(set)?;
        (self.element(list) == Some(item) && self.var_tuple_element(tuple) == Some(item))
            .then_some(item)
    }

    pub(crate) fn collection_item(&self, ty: Type) -> Option<Type> {
        self.sequence_union_element(ty)
            .or_else(|| self.set_collection_item(ty))
    }

    pub(crate) fn class_sequence(&self, list: Type) -> Type {
        debug_assert!(self.element(list).is_some_and(|t| self.class_selector(t)));
        let tuple = self.var_tuple(Type::BuiltinClass);
        Type::Union(self.intern(Shape::Union(vec![list, tuple])))
    }

    pub(crate) fn text_or_sequence(&self, ty: Type) -> bool {
        self.members(ty).is_some_and(|members| {
            matches!(members.as_slice(), [Type::Str, list, tuple] | [Type::Str, list, tuple, Type::Enum(_)]
                if self.element(*list) == Some(Type::Str) && self.var_tuple_element(*tuple) == Some(Type::Str))
        })
    }

    /// The sequence arms may accept a concrete literal before a nominal
    /// alternative is ruled out. Only use this for constructing a value,
    /// never to assert that the whole union is iterable.
    pub(crate) fn sequence_with_record(&self, ty: Type) -> Option<Type> {
        let Type::Union(id) = ty else { return None };
        let shapes = self.0.borrow();
        let Shape::Union(members) = &shapes.shapes[id] else {
            return None;
        };
        let &[Type::Class(_), list, tuple] = members.as_slice() else {
            return None;
        };
        let item = self.element(list)?;
        (self.var_tuple_element(tuple) == Some(item)).then_some(item)
    }

    pub(crate) fn collection_input(&self, ty: Type) -> Option<Type> {
        self.collection_item(ty)
            .or_else(|| self.sequence_with_record(ty))
    }

    pub(crate) fn sequence_union_element(&self, ty: Type) -> Option<Type> {
        let Type::Union(id) = ty else { return None };
        let shapes = self.0.borrow();
        let Shape::Union(members) = &shapes.shapes[id] else {
            return None;
        };
        let &[list, tuple] = members.as_slice() else {
            return None;
        };
        let item = self.var_tuple_element(tuple)?;
        let expected = self.element(list)?;
        (expected == item || item == Type::BuiltinClass && self.class_selector(expected))
            .then_some(expected)
    }

    /// Physical tuple item type for an already validated read-only sequence.
    pub(crate) fn sequence_tuple_element(&self, ty: Type) -> Option<Type> {
        let members = self.members(ty)?;
        let ([_, tuple] | [_, tuple, Type::Set(_)]) = members.as_slice() else {
            return None;
        };
        self.var_tuple_element(*tuple)
    }

    pub(crate) fn members(&self, ty: Type) -> Option<Vec<Type>> {
        let Type::Union(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::Union(members) => Some(members.clone()),
            _ => unreachable!("union type identity has a union shape"),
        }
    }

    pub(crate) fn text_or_buffer(&self, ty: Type) -> bool {
        let member = |ty| matches!(ty, Type::Str | Type::Bytes | Type::ByteArray);
        member(ty)
            || self
                .members(ty)
                .is_some_and(|arms| arms.into_iter().all(member))
    }

    pub(crate) fn byte_buffer(&self, ty: Type) -> bool {
        matches!(ty, Type::ByteArray | Type::Bytes)
            || self.members(ty).as_deref() == Some(&[Type::Bytes, Type::ByteArray])
    }

    pub(crate) fn is_text_bytes_union(&self, ty: Type) -> bool {
        self.members(ty).as_deref() == Some(&[Type::Str, Type::Bytes])
    }

    /// A string list can defer its rows; testing a boxed value or a union may read that list.
    pub(crate) fn truth_may_materialize(&self, ty: Type) -> bool {
        let ty = self.payload(ty).unwrap_or(ty);
        ty == Type::ObjectValue
            || (matches!(ty, Type::List(_)) && self.element(ty) == Some(Type::Str))
            || self.members(ty).is_some_and(|members| {
                members
                    .iter()
                    .any(|member| self.truth_may_materialize(*member))
            })
    }

    /// Fixed tuples and nominal objects have no user-defined truth protocol.
    /// Unknown means the value must be inspected, including nullable payloads.
    pub(crate) fn truthiness(&self, ty: Type) -> Option<bool> {
        match ty {
            Type::None => Some(false),
            Type::BoolLiteral(value) => Some(value),
            Type::Calendar(crate::ir::CalendarType::Delta) => None,
            Type::Tuple(_) => Some(!self.fields(ty).unwrap().is_empty()),
            Type::Class(id) if self.0.borrow().custom_truth.contains(&id) => None,
            Type::SimpleNamespace(_) | Type::ModuleSpec(_) => Some(true),
            Type::Class(_)
            | Type::BuiltinClass
            | Type::FunctionValue
            | Type::Callable(_)
            | Type::Enum(_)
            | Type::Iterator
            | Type::Cursor(_)
            | Type::CacheState(_)
            | Type::ByteOutput
            | Type::TupleBuffer
            | Type::Exception
            | Type::ExceptionClass
            | Type::ExceptionTraceback
            | Type::ImportException
            | Type::TimeoutExpired
            | Type::RedirectStdout { .. }
            | Type::TextIO
            | Type::TextWrapper
            | Type::StringIO
            | Type::HandlerLock
            | Type::Path
            | Type::PurePath(_)
            | Type::SysImplementation
            | Type::CompletedProcess(..)
            | Type::EventLoop
            | Type::Coroutine(_)
            | Type::Task(_)
            | Type::TaskGroup
            | Type::Document(_)
            | Type::GeneratorContext
            | Type::YieldingContext { .. }
            | Type::NullContext(_)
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
            | Type::LogManager
            | Type::TimedFileHandler
            | Type::ProcessSelectorClass
            | Type::ClockTime
            | Type::Calendar(_)
            | Type::StrDescriptor(_)
            | Type::Placeholder(_)
            | Type::FunctionRef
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
            | Type::Tensor
            | Type::JsonDecoder
            | Type::JsonEncoder
            | Type::ZipFile
            | Type::ZipInfo
            // DictReader skips empty rows, so even a header with no
            // names always yields a dictionary with a surplus entry.
            | Type::CsvRow
            | Type::CsvReader(_)
            | Type::CsvWriter
            | Type::RegexPattern
            | Type::BinaryStruct(_)
            | Type::RegexBytesPattern
            | Type::RegexBytesMatch
            | Type::RegexMatch
            | Type::ContextVar(_)
            | Type::ContextToken(_)
            | Type::ContextMissing
            | Type::SourceModule
            | Type::BytesIO
            | Type::BinaryIO => Some(true),
            Type::Optional(_) if self.truthiness(self.payload(ty).unwrap()) == Some(false) => {
                Some(false)
            }
            _ => None,
        }
    }

    /// Truth excludes None; falsity excludes a payload only if that entire
    /// concrete type is always true. Empty containers and zero remain present.
    pub(crate) fn truth_branch(&self, ty: Type, truth: bool) -> Type {
        if let Some(payload) = self.payload(ty) {
            if truth {
                payload
            } else if self.truthiness(payload) == Some(true) {
                Type::None
            } else {
                ty
            }
        } else {
            ty
        }
    }

    fn intern(&self, shape: Shape) -> usize {
        let mut storage = self.0.borrow_mut();
        if let Some(&id) = storage.ids.get(&shape) {
            return id;
        }
        let id = storage.shapes.len();
        storage.shapes.push(shape.clone());
        storage.ids.insert(shape, id);
        id
    }

    pub(crate) fn var_tuple(&self, element: Type) -> Type {
        Type::VarTuple(self.intern(Shape::VarTuple(element)))
    }

    /// Plain tuples and variable tuples share record ownership and per-field
    /// descriptors. Viewing nested immutable records need not rebuild either
    /// the outer tuple or any of its elements. Never widen mutable children.
    pub(crate) fn variable_tuple_view(&self, source: Type, element: Type) -> bool {
        let Some(fields) = self.fields(source) else {
            return false;
        };
        if fields.iter().all(|&ty| self.tuple_item_view(ty, element)) {
            return true;
        }
        if !self.is_plain_tuple(source) || self.var_tuple_element(element).is_none() {
            return false;
        }
        let mut pending = vec![(source, element)];
        let mut seen = HashSet::new();
        while let Some((tuple, item)) = pending.pop() {
            if !seen.insert((tuple, item)) {
                continue;
            }
            let fields = if self.is_plain_tuple(tuple) {
                self.fields(tuple).unwrap()
            } else if let Some(source) = self.var_tuple_element(tuple) {
                vec![source]
            } else {
                return false;
            };
            for field in fields {
                if !self.tuple_item_view(field, item) {
                    let Some(nested) = self.var_tuple_element(item) else {
                        return false;
                    };
                    pending.push((field, nested));
                }
            }
        }
        true
    }

    pub(crate) fn var_tuple_element(&self, ty: Type) -> Option<Type> {
        let Type::VarTuple(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::VarTuple(element) => Some(*element),
            Shape::DisplayTuple(_) => None,
            _ => unreachable!(),
        }
    }

    pub(crate) fn is_string_sequence(&self, ty: Type) -> bool {
        matches!(self.element(ty), Some(Type::Str | Type::StrLiteral(_)))
            || self.var_tuple_element(ty) == Some(Type::Str)
            || self.is_plain_tuple(ty) && self.homogeneous_tuple_element(ty) == Some(Type::Str)
    }

    /// Homogeneous displays share the ordinary `tuple[T, ...]` type. Heterogeneous
    /// ones retain their guaranteed fixed positions on either side of a spread.
    pub(crate) fn display_tuple(&self, parts: Vec<(Type, bool)>) -> Type {
        let first = parts.first().map_or(Type::None, |(ty, _)| *ty);
        if parts.iter().all(|&(ty, _)| ty == first) {
            self.var_tuple(first)
        } else {
            Type::VarTuple(self.intern(Shape::DisplayTuple(parts)))
        }
    }

    /// A spread marker can stand for any number of entries of its type.
    /// Preserve the fixed prefix and suffix of prior concatenations.
    pub(crate) fn tuple_parts(&self, ty: Type) -> Option<Vec<(Type, bool)>> {
        match ty {
            Type::Tuple(id) | Type::VarTuple(id) => match &self.0.borrow().shapes[id] {
                Shape::Tuple(fields) => Some(fields.iter().map(|&ty| (ty, false)).collect()),
                Shape::VarTuple(element) => Some(vec![(*element, true)]),
                Shape::DisplayTuple(parts) => Some(parts.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Return the field type only when every possible length agrees at this index.
    pub(crate) fn display_tuple_index(&self, ty: Type, index: Option<i64>) -> Option<Type> {
        if let Some(element) = self.var_tuple_element(ty) {
            return Some(element);
        }
        let Type::VarTuple(id) = ty else { return None };
        let storage = self.0.borrow();
        let Shape::DisplayTuple(parts) = &storage.shapes[id] else {
            return None;
        };
        let index = index?;
        let reverse = index < 0;
        let at = if reverse {
            index.unsigned_abs() - 1
        } else {
            index as u64
        };
        let mut minimum = 0;
        let mut variable = false;
        let mut result = None;
        for i in 0..parts.len() {
            let (field, repeated) = parts[if reverse { parts.len() - i - 1 } else { i }];
            if at >= minimum && (variable || repeated || at == minimum) {
                if result.is_some_and(|ty| ty != field) {
                    return None;
                }
                result = Some(field);
            }
            variable |= repeated;
            minimum += u64::from(!repeated);
        }
        result
    }

    pub(crate) fn cursor(&self, element: Type) -> Type {
        Type::Cursor(self.intern(Shape::Cursor(element)))
    }

    pub(crate) fn cursor_element(&self, ty: Type) -> Option<Type> {
        let Type::Cursor(id) = ty else { return None };
        let Shape::Cursor(element) = self.0.borrow().shapes[id] else {
            unreachable!()
        };
        Some(element)
    }

    pub(crate) fn list(&self, element: Type) -> Type {
        if element == Type::Int {
            Type::ListInt
        } else {
            Type::List(self.intern(Shape::List(element)))
        }
    }

    pub(crate) fn static_strings(&self, name: &'static str) -> Type {
        Type::List(self.intern(Shape::StaticStrings(name)))
    }

    pub(crate) fn static_list_name(&self, ty: Type) -> Option<&'static str> {
        let Type::List(id) = ty else { return None };
        match self.0.borrow().shapes[id] {
            Shape::StaticStrings(name) => Some(name),
            _ => None,
        }
    }

    /// Reads and fresh copies use the ordinary list layout, without the owner's identity.
    pub(crate) fn sequence_layout(&self, ty: Type) -> Type {
        if self.static_list_name(ty).is_some() {
            self.list(Type::Str)
        } else {
            ty
        }
    }

    /// A live len argument owns its concrete value after its class and hash diagnostic.
    pub(crate) fn len_argument(&self) -> Type {
        Type::Tuple(self.intern(Shape::LenFrame(vec![Type::Str, Type::Str, self.len_key()])))
    }

    /// The private immutable key starts with the class; its normalized value follows.
    pub(crate) fn len_key(&self) -> Type {
        Type::Tuple(self.intern(Shape::LenFrame(vec![Type::Str])))
    }

    pub(crate) fn is_len_argument(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(id) if matches!(&self.0.borrow().shapes[id], Shape::LenFrame(prefix) if prefix.len() == 3))
    }

    /// Return only Python sequence fields; private callable frames expose ABI prefixes.
    pub(crate) fn len_tuple_fields(&self, ty: Type) -> Option<Vec<Type>> {
        let Type::Tuple(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::Tuple(fields)
            | Shape::NamedTuple(
                TupleOrigin::StructSequence(..)
                | TupleOrigin::StructTime(..)
                | TupleOrigin::LibraryNamedTuple(..),
                fields,
            ) => Some(fields.clone()),
            _ => None,
        }
    }

    pub(crate) fn tuple(&self, elements: Vec<Type>) -> Type {
        Type::Tuple(self.intern(Shape::Tuple(elements)))
    }

    /// A callback retains its actual argument in a singleton positional tuple.
    pub(crate) fn callback_argument(&self) -> Type {
        let positional = self.callback_positional();
        Type::Tuple(self.intern(Shape::CallbackArgument(positional)))
    }

    pub(crate) fn is_callback_argument(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(id) if matches!(self.0.borrow().shapes[id], Shape::CallbackArgument(_)))
    }

    fn is_callback_storage(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(id) if matches!(self.0.borrow().shapes[id], Shape::CallbackArgument(_) | Shape::CallbackPositional))
    }

    /// Its element has the concrete type recorded by the allocating call site.
    pub(crate) fn callback_positional(&self) -> Type {
        Type::Tuple(self.intern(Shape::CallbackPositional))
    }

    pub(crate) fn module_spec(&self, fields: Vec<Type>) -> Type {
        let id = self.intern(Shape::ModuleSpec(fields));
        self.0.borrow_mut().has_module_spec = true;
        Type::ModuleSpec(id)
    }
    pub(crate) fn module_spec_fields(&self, id: usize) -> Vec<Type> {
        let storage = self.0.borrow();
        let Shape::ModuleSpec(fields) = &storage.shapes[id] else {
            unreachable!("invalid ModuleSpec layout")
        };
        fields.clone()
    }
    /// The type can also appear inside a tuple or optional without an annotation.
    pub(crate) fn contains_module_spec(&self, ty: Type) -> bool {
        if matches!(ty, Type::ModuleSpec(_)) {
            return true;
        }
        // Ordinary programs need no recursive scan for this nominal protocol.
        if !self.0.borrow().has_module_spec {
            return false;
        }
        if !matches!(
            ty,
            Type::ModuleSpec(_)
                | Type::Tuple(_)
                | Type::List(_)
                | Type::Dict(_)
                | Type::Set(_)
                | Type::Optional(_)
                | Type::Union(_)
        ) {
            return false;
        }
        let mut seen = HashSet::new();
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            if matches!(ty, Type::ModuleSpec(_)) {
                return true;
            }
            if seen.insert(ty) {
                pending.extend(self.children(ty));
            }
        }
        false
    }

    /// The percent formatter reads positional operands from an exact tuple's descriptor.
    pub(crate) fn percent_tuple(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(_))
            && self.tuple_origin(ty).is_none()
            && self.fields(ty).is_some_and(|fields| {
                fields.into_iter().all(|field| {
                    matches!(
                        field,
                        Type::None
                            | Type::Bool
                            | Type::Int
                            | Type::Float
                            | Type::Str
                            | Type::StrLiteral(_)
                            | Type::Bytes
                            | Type::ObjectValue
                    ) || (self.is_plain_tuple(field)
                        && self.fields(field).is_some_and(|items| {
                            items
                                .iter()
                                .all(|t| matches!(t, Type::Int | Type::Str | Type::Bool))
                        }))
                        || self.payload(field) == Some(Type::Str)
                        || (matches!(field, Type::Union(_)) && field == self.int_or_float())
                        || self
                            .members(field)
                            .is_some_and(|members| members == [Type::Str, Type::Bytes])
                        || matches!(
                            self.element(field),
                            Some(Type::Bool | Type::Int | Type::Float | Type::Str | Type::Bytes)
                        )
                })
            })
    }

    pub(crate) fn struct_time(&self) -> Type {
        self.namedtuple_layout(
            TupleOrigin::StructTime(self.optional(Type::Str), self.optional(Type::Int)),
            vec![Type::Int; 9],
        )
    }

    pub(crate) fn time_attributes(&self, ty: Type) -> Option<[Type; 2]> {
        match self.tuple_origin(ty)? {
            TupleOrigin::StructTime(zone, offset) => Some([zone, offset]),
            _ => None,
        }
    }

    /// Stat results use ten visible integer slots and a separate tail for named attributes.
    pub(crate) fn stat_result(&self) -> Type {
        self.struct_sequence(
            STAT_RESULT_NAME,
            &STAT_SEQUENCE_FIELDS,
            vec![Type::Int; STAT_SEQUENCE_FIELDS.len()],
        )
    }

    pub(crate) fn is_stat_result(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(id) if matches!(self.0.borrow().shapes[id],
            Shape::NamedTuple(TupleOrigin::StructSequence(STAT_RESULT_NAME, _), _)))
    }

    pub(crate) fn declare_namedtuple(&self, definition: DefinitionId, declaration: NamedTuple) {
        self.0
            .borrow_mut()
            .named_tuples
            .insert(definition, Rc::new(declaration));
    }

    pub(crate) fn namedtuple(&self, definition: DefinitionId) -> Option<Rc<NamedTuple>> {
        self.0.borrow().named_tuples.get(&definition).cloned()
    }

    pub(crate) fn namedtuple_layout(&self, origin: TupleOrigin, fields: Vec<Type>) -> Type {
        Type::Tuple(self.intern(Shape::NamedTuple(origin, fields)))
    }

    /// A native struct sequence shares the tuple descriptor but has no Python declaration.
    pub(crate) fn struct_sequence(
        &self,
        name: &'static str,
        names: &'static [&'static str],
        fields: Vec<Type>,
    ) -> Type {
        assert_eq!(names.len(), fields.len());
        self.namedtuple_layout(TupleOrigin::StructSequence(name, names), fields)
    }

    pub(crate) fn url_split_result(&self, bytes: bool) -> Type {
        let (origin, field) = if bytes {
            (SPLIT_RESULT_BYTES, Type::Bytes)
        } else {
            (SPLIT_RESULT, Type::Str)
        };
        self.namedtuple_layout(origin, vec![field; URL_FIELDS.len()])
    }

    pub(crate) fn is_url_split_result(&self, ty: Type) -> bool {
        matches!(
            self.tuple_origin(ty),
            Some(SPLIT_RESULT | SPLIT_RESULT_BYTES)
        )
    }

    /// A class selector contains at most one instance family alongside
    /// class objects and tuples of classes. Absence uses the optional word.
    pub(crate) fn class_selector(&self, ty: Type) -> bool {
        let ty = self.payload(ty).unwrap_or(ty);
        ty == Type::BuiltinClass
            || self.members(ty).is_some_and(|arms| {
                arms.contains(&Type::BuiltinClass)
                    && arms.iter().all(|&member| {
                        matches!(member, Type::BuiltinClass | Type::Class(_))
                            || self.var_tuple_element(member) == Some(Type::BuiltinClass)
                    })
            })
    }

    /// Class objects, tuples of classes and None all use the same
    /// representation for str and repr. Exclude instance alternatives.
    pub(crate) fn class_display(&self, ty: Type) -> bool {
        let payload = self.payload(ty).unwrap_or(ty);
        let display =
            |t| t == Type::BuiltinClass || self.var_tuple_element(t) == Some(Type::BuiltinClass);
        display(payload)
            || self
                .members(payload)
                .is_some_and(|arms| arms.into_iter().all(display))
    }

    /// CPython can pool equal constant tuples within a code unit. A mutable
    /// container or a required record instance forces runtime construction.
    /// Nullable records do not establish this fact because None can be
    /// constant. Empty tuples have one canonical identity.
    pub(crate) fn stable_tuple_identity(&self, ty: Type) -> bool {
        matches!(ty, Type::VarTuple(_))
            || (self.is_plain_tuple(ty)
                && self.fields(ty).is_some_and(|fields| {
                    fields.is_empty()
                        || fields.iter().any(|field| {
                            matches!(
                                field,
                                Type::ListInt | Type::List(_) | Type::Dict(_) | Type::Set(_)
                            ) || matches!(field, Type::Class(_)) && !self.is_value_struct(*field)
                        })
                }))
    }

    pub(crate) fn is_plain_tuple(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(id) if matches!(self.0.borrow().shapes[id], Shape::Tuple(_)))
    }

    pub(crate) fn json_row(&self, names: Vec<String>, fields: Vec<Type>) -> Type {
        Type::Tuple(self.intern(Shape::JsonRow(names, fields)))
    }

    pub(crate) fn json_row_names(&self, ty: Type) -> Option<Vec<String>> {
        let Type::Tuple(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::JsonRow(names, _) => Some(names.clone()),
            _ => None,
        }
    }

    /// Tuple layouts whose directories are provided by the native tuple namespace.
    pub(crate) fn is_plain_or_declared_tuple(&self, ty: Type) -> bool {
        match ty {
            Type::VarTuple(_) => true,
            Type::Tuple(id) => matches!(
                self.0.borrow().shapes[id],
                Shape::Tuple(_) | Shape::NamedTuple(TupleOrigin::Declaration(_), _)
            ),
            _ => false,
        }
    }

    pub(crate) fn tuple_origin(&self, ty: Type) -> Option<TupleOrigin> {
        let Type::Tuple(id) = ty else { return None };
        match self.0.borrow().shapes[id] {
            Shape::NamedTuple(origin, _) => Some(origin),
            _ => None,
        }
    }

    pub(crate) fn namedtuple_metadata(&self, origin: TupleOrigin) -> Option<Rc<NamedTuple>> {
        match origin {
            TupleOrigin::HashedRecord => None,
            TupleOrigin::Declaration(id) => self.namedtuple(id),
            TupleOrigin::StructTime(..) => Some(Rc::new(NamedTuple {
                name: "time.struct_time".into(),
                fields: TIME_FIELDS.iter().map(|v| (*v).to_owned()).collect(),
            })),
            TupleOrigin::StructSequence(name, fields)
            | TupleOrigin::LibraryNamedTuple(name, fields) => Some(Rc::new(NamedTuple {
                name: name.to_string(),
                fields: fields.iter().map(|v| v.to_string()).collect(),
            })),
        }
    }

    pub(crate) fn tuple_metadata(&self, ty: Type) -> Option<Rc<NamedTuple>> {
        self.namedtuple_metadata(self.tuple_origin(ty)?)
    }

    /// Library tuple subclasses expose only their sequence slots to slicing.
    pub(crate) fn library_tuple_fields(&self, ty: Type) -> Option<Vec<Type>> {
        let Type::Tuple(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::NamedTuple(
                TupleOrigin::StructSequence(..)
                | TupleOrigin::StructTime(..)
                | TupleOrigin::LibraryNamedTuple(..),
                fields,
            ) => Some(fields.clone()),
            _ => None,
        }
    }

    pub(crate) fn namedtuple_definition(&self, ty: Type) -> Option<DefinitionId> {
        match self.tuple_origin(ty)? {
            TupleOrigin::Declaration(definition) => Some(definition),
            _ => None,
        }
    }

    /// Immutable private storage for partials, cached functions and captured
    /// bindings. These frames are never exposed as ordinary Python tuples.
    pub(crate) fn partial_frame(&self, fields: Vec<Type>) -> Type {
        Type::Tuple(self.intern(Shape::PartialFrame(fields)))
    }

    /// Retain a local comparator's definition until a comparison supplies operand types.
    pub(crate) fn cmp_frame(&self, fields: Vec<Type>, source: Option<(usize, u32)>) -> Type {
        match source {
            Some(site) => Type::Tuple(self.intern(Shape::DeferredCmpFrame(site, fields))),
            None => self.partial_frame(fields),
        }
    }

    pub(crate) fn deferred_cmp_source(&self, layout: usize) -> Option<(usize, u32)> {
        match self.0.borrow().shapes[layout] {
            Shape::DeferredCmpFrame(site, _) => Some(site),
            _ => None,
        }
    }

    pub(crate) fn is_partial_frame(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(id) if matches!(self.0.borrow().shapes[id], Shape::PartialFrame(_) | Shape::DeferredCmpFrame(..)))
    }

    pub(crate) fn process_args(&self, command: Type) -> usize {
        self.intern(Shape::ProcessArgs(command))
    }

    pub(crate) fn command_type(&self, id: usize) -> Type {
        let Shape::ProcessArgs(command) = self.0.borrow().shapes[id] else {
            unreachable!("Popen carries its original command type")
        };
        command
    }

    /// An unqualified CompletedProcess keeps its original list-of-strings ABI.
    pub(crate) fn completed_command(&self, id: Option<usize>) -> Type {
        id.map_or_else(|| self.list(Type::Str), |id| self.command_type(id))
    }

    pub(crate) fn completed(&self, capture: crate::ir::ProcessCapture, command: Type) -> Type {
        let id = (command != self.list(Type::Str)).then(|| self.process_args(command));
        Type::CompletedProcess(capture, id)
    }

    pub(crate) fn directory_context(&self, result: Type) -> Type {
        Type::DirectoryContext(self.intern(Shape::DirectoryContext(result)))
    }

    pub(crate) fn context_var(&self, value: Type) -> Type {
        Type::ContextVar(self.intern(Shape::ContextValue(value)))
    }

    pub(crate) fn context_value(&self, ty: Type) -> Option<Type> {
        let (Type::ContextVar(id) | Type::ContextToken(id)) = ty else {
            return None;
        };
        match self.0.borrow().shapes[id] {
            Shape::ContextValue(value) => Some(value),
            _ => unreachable!("context value shape"),
        }
    }

    pub(crate) fn directory_value(&self, ty: Type) -> Option<Type> {
        let Type::DirectoryContext(id) = ty else {
            return None;
        };
        match self.0.borrow().shapes[id] {
            Shape::DirectoryContext(value) => Some(value),
            _ => unreachable!("directory context carries its enter type"),
        }
    }

    pub(crate) fn coroutine(&self, result: Type) -> Type {
        Type::Coroutine(self.intern(Shape::Awaitable(result)))
    }

    /// A concurrent.futures.Future whose result() has type `result`.
    pub(crate) fn future(&self, result: Type) -> Type {
        Type::Future(self.intern(Shape::Awaitable(result)))
    }

    /// The result type of a concurrent.futures.Future (not awaitable).
    pub(crate) fn future_result(&self, ty: Type) -> Option<Type> {
        let Type::Future(id) = ty else {
            return None;
        };
        match self.0.borrow().shapes[id] {
            Shape::Awaitable(result) => Some(result),
            _ => unreachable!("a future has an exact result type"),
        }
    }

    pub(crate) fn awaited(&self, ty: Type) -> Option<Type> {
        let (Type::Coroutine(id) | Type::Task(id)) = ty else {
            return None;
        };
        match self.0.borrow().shapes[id] {
            Shape::Awaitable(result) => Some(result),
            _ => unreachable!("awaitable has an exact result type"),
        }
    }

    /// Callable types describe full positional calls; names and defaults remain
    /// properties of direct source definitions rather than part of this ABI.
    pub(crate) fn callable(&self, params: Vec<Type>, returns: Type) -> Type {
        Type::Callable(self.intern(Shape::Callable(params, returns)))
    }

    pub(crate) fn has_cold_callback_abi(&self, ty: Type) -> bool {
        matches!(ty, Type::Callable(id) if matches!(self.0.borrow().shapes[id],
            Shape::Callable(_, Type::Coroutine(_))))
    }

    /// An erased data slot may contain a synchronous nullary provider.
    pub(crate) fn nullary_object_callback(&self, ty: Type) -> bool {
        matches!(ty, Type::Callable(id) if matches!(
            &self.0.borrow().shapes[id], Shape::Callable(params, Type::ObjectValue)
                if params.is_empty()))
    }

    /// An exact single-argument callback whose input and result are both erased.
    pub(crate) fn unary_object_callback(&self, ty: Type) -> bool {
        matches!(ty, Type::Callable(id) if matches!(
            &self.0.borrow().shapes[id], Shape::Callable(params, Type::ObjectValue)
                if params.as_slice() == [Type::ObjectValue]))
    }

    /// Whether an ordinary dictionary can store this synchronous callback.
    pub(crate) fn is_synchronous_callback(&self, ty: Type) -> bool {
        let Type::Callable(id) = ty else { return false };
        matches!(self.0.borrow().shapes[id], Shape::Callable(_, result) if !matches!(result, Type::Coroutine(_)))
    }

    /// A function accepting a wider set of tagged stream owners can still
    /// be called with only the original stream pair. The result is invariant.
    pub(crate) fn accepts_stream_callback(&self, actual: Type, expected: Type) -> bool {
        if actual == expected
            || !self.is_synchronous_callback(actual)
            || !self.is_synchronous_callback(expected)
        {
            return false;
        }
        let (inputs, returns) = self.signature(actual).unwrap();
        let (arguments, result) = self.signature(expected).unwrap();
        returns == result
            && inputs.len() == arguments.len()
            && inputs.into_iter().zip(arguments).all(|(input, arg)| {
                input == arg || (self.is_io_union(arg) && self.stream_widens(arg, input))
            })
    }

    pub(crate) fn binary_predicate(&self, signature: Type) -> Type {
        Type::Callable(self.intern(Shape::BinaryPredicate(signature)))
    }

    pub(crate) fn predicate_signature(&self, ty: Type) -> Option<Type> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes[id] {
            Shape::BinaryPredicate(signature) => Some(signature),
            _ => None,
        }
    }

    /// A subscription method accepts booleans in its first positional integer slot.
    pub(crate) fn index_callable(&self, callable: Type) -> Type {
        Type::Callable(self.intern(Shape::IndexCallable(callable)))
    }

    pub(crate) fn index_callable_signature(&self, ty: Type) -> Option<Type> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes.get(id) {
            Some(Shape::IndexCallable(signature)) => Some(*signature),
            _ => None,
        }
    }

    /// Keep the declaration for argument binding and the type of any retained receiver.
    pub(crate) fn source_method(
        &self,
        callable: Type,
        class: usize,
        method: usize,
        receiver: Option<Type>,
    ) -> Type {
        Type::Callable(self.intern(Shape::SourceMethod(callable, class, method, receiver)))
    }

    pub(crate) fn source_method_site(&self, ty: Type) -> Option<(usize, usize, Option<Type>)> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes.get(id) {
            Some(Shape::SourceMethod(_, class, method, receiver)) => {
                Some((*class, *method, *receiver))
            }
            _ => None,
        }
    }

    /// A local may hold a different function at its original positional ABI.
    pub(crate) fn method_signature(&self, ty: Type) -> Option<Type> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes.get(id) {
            Some(Shape::IndexCallable(signature) | Shape::SourceMethod(signature, ..)) => {
                Some(*signature)
            }
            _ => None,
        }
    }

    /// A source method can flow into its positional `Callable` type without changing its receiver.
    pub(crate) fn source_callable_types(&self, ty: Type) -> impl Iterator<Item = Type> {
        std::iter::once(ty).chain(self.method_signature(ty))
    }

    /// Different bound declarations may still share a positional call ABI.
    pub(crate) fn common_method_signature(&self, left: Type, right: Type) -> Option<Type> {
        let left_abi = self.method_signature(left);
        let right_abi = self.method_signature(right);
        left_abi
            .or(right_abi)
            .filter(|&ty| left_abi.unwrap_or(left) == ty && right_abi.unwrap_or(right) == ty)
    }

    /// A class value can construct an instance but owns no instance or bound receiver.
    pub(crate) fn record_constructor(&self, base: usize, params: Vec<Type>) -> Type {
        Type::Callable(self.intern(Shape::RecordConstructor(base, params)))
    }

    pub(crate) fn constructor_base(&self, ty: Type) -> Option<usize> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes.get(id) {
            Some(Shape::RecordConstructor(base, _)) => Some(*base),
            _ => None,
        }
    }

    /// Keep the nominal factory identity stable across earlier annotations.
    /// A separate ordinary callable shape preserves topological ordering
    /// and goes through the same verification as other native signatures.
    pub(crate) fn set_constructor_signature(&self, base: usize, params: Vec<Type>) {
        if !params.contains(&Type::Unrepresented) {
            let signature = self.callable(params, Type::Class(base));
            self.0
                .borrow_mut()
                .constructor_signatures
                .insert(base, signature);
        }
    }

    pub(crate) fn register_constructor(&self, function: usize, class: usize) {
        self.0
            .borrow_mut()
            .constructor_targets
            .insert(function, class);
    }

    pub(crate) fn clear_factory_views(&self) {
        self.0.borrow_mut().factory_views.clear();
    }

    pub(crate) fn register_factory_view(&self, function: usize, ty: Type, class: usize) {
        self.0
            .borrow_mut()
            .factory_views
            .insert((function, ty), class);
    }

    /// Every concrete Python class has one identity across all its type[T] views.
    /// The compilation entry owns each singleton in an ordinary managed global.
    pub(crate) fn reserve_constructor_globals(
        &self,
        globals: &mut Vec<Type>,
        classes: &BTreeMap<(usize, Option<usize>), Type>,
    ) {
        let mut storage = self.0.borrow_mut();
        for (&class, &ty) in classes {
            storage.constructor_slots.insert(class, globals.len());
            globals.push(ty);
        }
    }

    /// A reduced positional ABI cannot share a code pointer with a full
    /// constructor that takes more arguments. Reuse each matching view.
    pub(crate) fn constructor_key(
        &self,
        function: usize,
        ty: Type,
    ) -> Option<(usize, Option<usize>)> {
        let Type::Callable(signature) = ty else {
            return None;
        };
        if self.constructor_base(ty).is_some() {
            return Some((*self.0.borrow().constructor_targets.get(&function)?, None));
        }
        let storage = self.0.borrow();
        let class = *storage.factory_views.get(&(function, ty))?;
        let reduced = storage.constructor_signatures.get(&class) != Some(&ty);
        Some((class, reduced.then_some(signature)))
    }

    pub(crate) fn constructor_global(&self, key: (usize, Option<usize>)) -> usize {
        self.0.borrow().constructor_slots[&key]
    }
    pub(crate) fn constructor_slot(&self, function: usize, ty: Type) -> Option<(usize, usize)> {
        let key = self.constructor_key(function, ty)?;
        Some((self.constructor_global(key), key.0))
    }

    /// A module cache keeps its declaration's identity when bound to another name.
    pub(crate) fn declared_cache(&self, callable: Type, id: usize, policy: CachePolicy) -> Type {
        self.0
            .borrow_mut()
            .cache_adapters
            .entry(id)
            .or_insert((policy, None));
        Type::Callable(self.intern(Shape::DeclaredCache(callable, id)))
    }

    /// Adapter identity survives storage in a parameter or return typed as Callable.
    pub(crate) fn mark_binary_reader(&self, function: usize) {
        self.0.borrow_mut().binary_readers.insert(function);
    }

    /// This is the sole context shape recognized by the stream name ABI.
    pub(crate) fn binary_reader_layout(&self, function: usize, ty: Type, context: Type) -> bool {
        let marked = self.0.borrow().binary_readers.contains(&function);
        marked
            && ty == self.callable(vec![], Type::Bytes)
            && self
                .fields(context)
                .is_some_and(|fields| matches!(fields.as_slice(), [Type::BinaryIO | Type::BytesIO]))
    }

    pub(crate) fn cache_adapter(&self, function: usize) -> Option<CachePolicy> {
        self.0
            .borrow()
            .cache_adapters
            .get(&function)
            .map(|&(policy, _)| policy)
    }

    /// A decorated module function is still the first value of its cache's public link.
    pub(crate) fn register_cache_body(&self, wrapper: usize, raw: usize, policy: CachePolicy) {
        self.0
            .borrow_mut()
            .cache_adapters
            .insert(wrapper, (policy, Some(raw)));
    }

    pub(crate) fn original_cache_body(&self, function: usize) -> Option<usize> {
        self.0.borrow().cache_adapters.get(&function)?.1
    }

    pub(crate) fn cache_declaration(&self, ty: Type) -> Option<(Type, usize)> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes.get(id) {
            Some(Shape::DeclaredCache(callable, declaration)) => Some((*callable, *declaration)),
            _ => None,
        }
    }

    /// A mutable link keeps the replacement's call ABI independently of its declaration.
    pub(crate) fn wrapped_link_type(&self, owner: Type) -> Type {
        if self.cached_function(owner).is_some()
            || self.cache_declaration(owner).is_some()
            || self.source_method_site(owner).is_some()
        {
            self.wrapped_signature(owner)
                .expect("a method or cache has a callable signature")
        } else {
            owner
        }
    }

    /// The public positional ABI of a wrapper, including nested applied caches.
    pub(crate) fn wrapped_signature(&self, ty: Type) -> Option<Type> {
        let shapes = self.0.borrow();
        let mut current = ty;
        while let Type::Callable(id) = current {
            current = match shapes.shapes.get(id)? {
                Shape::IndexCallable(underlying)
                | Shape::SourceMethod(underlying, ..)
                | Shape::DeclaredCache(underlying, _) => *underlying,
                Shape::CachedCallable(cache) => cache.callable,
                Shape::DispatchCallable(dispatcher) => dispatcher.callable,
                Shape::PartialCallable(p) => p.callable,
                Shape::Callable(..) => return (current != ty).then_some(current),
                _ => return None,
            };
        }
        None
    }

    pub(crate) fn cached_callable(
        &self,
        layout: CachedFunction,
        id: usize,
        policy: CachePolicy,
    ) -> Type {
        self.0
            .borrow_mut()
            .cache_adapters
            .insert(id, (policy, None));
        Type::Callable(self.intern(Shape::CachedCallable(layout)))
    }

    pub(crate) fn cached_function(&self, ty: Type) -> Option<CachedFunction> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes[id] {
            Shape::CachedCallable(layout) => Some(layout),
            _ => None,
        }
    }

    /// Only the dispatcher constructs this registry; source dictionaries cannot store callables.
    pub(crate) fn dispatch_callable(&self, callable: Type) -> Type {
        let registry = Type::Dict(self.intern(Shape::DispatchRegistry(callable)));
        let metadata = self.optional(self.tuple(vec![Type::Str, self.optional(Type::Str)]));
        let frame = self.partial_frame(vec![callable, registry, metadata]);
        Type::Callable(self.intern(Shape::DispatchCallable(DispatchFunction {
            callable,
            frame,
            registry,
            metadata,
        })))
    }

    pub(crate) fn dispatcher(&self, ty: Type) -> Option<DispatchFunction> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes[id] {
            Shape::DispatchCallable(layout) => Some(layout),
            _ => None,
        }
    }

    pub(crate) fn partial_callable(&self, layout: PartialFunction) -> Type {
        Type::Callable(self.intern(Shape::PartialCallable(layout)))
    }

    pub(crate) fn partial_function(&self, ty: Type) -> Option<PartialFunction> {
        let Type::Callable(id) = ty else { return None };
        match self.0.borrow().shapes[id] {
            Shape::PartialCallable(layout) => Some(layout),
            _ => None,
        }
    }

    pub(crate) fn is_dispatch_registry(&self, ty: Type) -> bool {
        matches!(ty, Type::Dict(id) if matches!(self.0.borrow().shapes[id], Shape::DispatchRegistry(_)))
    }

    pub(crate) fn prefix_wrapper(&self, public: Type, target: Type) -> Type {
        Type::Callable(self.intern(Shape::PrefixWrapper(public, target)))
    }

    pub(crate) fn prefix_target(&self, wrapper: Type) -> Option<Type> {
        let Type::Callable(id) = wrapper else {
            return None;
        };
        match self.0.borrow().shapes.get(id)? {
            Shape::PrefixWrapper(_, target) => Some(*target),
            _ => None,
        }
    }

    pub(crate) fn signature(&self, ty: Type) -> Option<(Vec<Type>, Type)> {
        let Type::Callable(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::Callable(params, returns) => Some((params.clone(), *returns)),
            Shape::RecordConstructor(base, params) => {
                if let Some(&signature) = self.0.borrow().constructor_signatures.get(base) {
                    self.signature(signature)
                } else {
                    Some((params.clone(), Type::Class(*base)))
                }
            }
            Shape::IndexCallable(callable)
            | Shape::BinaryPredicate(callable)
            | Shape::SourceMethod(callable, ..)
            | Shape::DeclaredCache(callable, _) => self.signature(*callable),
            Shape::CachedCallable(c) => self.signature(c.callable),
            Shape::DispatchCallable(d) => self.signature(d.callable),
            Shape::PartialCallable(p) => self.signature(p.callable),
            Shape::PrefixWrapper(public, _) => self.signature(*public),
            _ => unreachable!("callable type identity has a callable shape"),
        }
    }

    /// A ChainMap and its concrete dictionaries share their key/value shape.
    pub(crate) fn chainmap(&self, key: Type, value: Type) -> Type {
        Type::ChainMap(self.intern(Shape::Dict(key, value)))
    }

    /// Look through the ChainMap's dictionary shape without treating its
    /// owner as a dictionary in ordinary dictionary operations.
    pub(crate) fn chainmap_entries(&self, ty: Type) -> Option<(Type, Type)> {
        let Type::ChainMap(id) = ty else { return None };
        self.mapping(Type::Dict(id))
    }

    pub(crate) fn read_only_mapping(&self, key: Type, field: Type) -> Type {
        if (key, field) == (Type::Str, Type::ObjectValue) {
            Type::ReadOnlyObjectMapping
        } else {
            Type::ReadOnlyMapping(self.intern(Shape::Dict(key, field)))
        }
    }

    pub(crate) fn read_only_entries(&self, ty: Type) -> Option<(Type, Type)> {
        match ty {
            Type::ReadOnlyObjectMapping => Some((Type::Str, Type::ObjectValue)),
            Type::ReadOnlyMapping(id) => self.plain_dict(Type::Dict(id)),
            _ => None,
        }
    }

    pub(crate) fn typed_dict(
        &self,
        name: String,
        total: bool,
        entries: Vec<(String, Type)>,
    ) -> Option<Type> {
        let mut members = Vec::new();
        for (_, field) in &entries {
            if !members.contains(field) {
                members.push(*field);
            }
        }
        let storage = match members.as_slice() {
            [only] => *only,
            [Type::Str, tuple @ Type::VarTuple(_)] | [tuple @ Type::VarTuple(_), Type::Str]
                if self.var_tuple_element(*tuple) == Some(Type::Str) =>
            {
                Type::Union(self.intern(Shape::Union(vec![Type::Str, *tuple])))
            }
            [_, _] => {
                let storage = self.declared_union(&members)?;
                let arms = self.members(storage)?;
                if arms.len() != members.len() || !arms.iter().all(|ty| members.contains(ty)) {
                    return None;
                }
                storage
            }
            _ => return None,
        };
        Some(Type::Dict(self.intern(Shape::TypedDict(Rc::new(
            DictionaryFields {
                name,
                total,
                entries,
                storage,
            },
        )))))
    }

    pub(crate) fn dictionary_fields(&self, ty: Type) -> Option<Rc<DictionaryFields>> {
        let Type::Dict(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::TypedDict(fields) => Some(Rc::clone(fields)),
            _ => None,
        }
    }

    pub(crate) fn dict(&self, key: Type, value: Type) -> Type {
        Type::Dict(self.intern(Shape::Dict(key, value)))
    }

    pub(crate) fn counter(&self, key: Type) -> Type {
        Type::Dict(self.intern(Shape::Counter(key)))
    }

    pub(crate) fn ordered_dict(&self, key: Type, value: Type) -> Type {
        Type::Dict(self.intern(Shape::OrderedDict(key, value)))
    }

    pub(crate) fn is_ordered_dict(&self, ty: Type) -> bool {
        matches!(ty, Type::Dict(id) if matches!(self.0.borrow().shapes[id], Shape::OrderedDict(..)))
    }

    pub(crate) fn is_counter(&self, ty: Type) -> bool {
        matches!(ty, Type::Dict(id) if matches!(self.0.borrow().shapes[id], Shape::Counter(_)))
    }

    /// The factory is part of the source contract; storage is still a dictionary.
    pub(crate) fn default_sequence_dict(&self, key: Type, value: Type) -> Type {
        debug_assert!(self.element(value).is_some() || self.var_tuple_element(value).is_some());
        Type::Dict(self.intern(Shape::DefaultSequenceDict(key, value)))
    }

    pub(crate) fn is_default_sequence_dict(&self, ty: Type) -> bool {
        matches!(ty, Type::Dict(id) if matches!(self.0.borrow().shapes[id], Shape::DefaultSequenceDict(..)))
    }

    pub(crate) fn deque(&self, element: Type) -> Type {
        Type::Deque(self.intern(Shape::Deque(element)))
    }

    pub(crate) fn deque_element(&self, ty: Type) -> Option<Type> {
        let Type::Deque(id) = ty else {
            return None;
        };
        let Shape::Deque(element) = self.0.borrow().shapes[id] else {
            unreachable!("deque identity has a deque shape")
        };
        Some(element)
    }

    /// Preserve the common element type when an iterator traverses a fixed tuple.
    pub(crate) fn tuple_iteration_element(&self, fields: &[Type]) -> Option<Type> {
        let first = *fields.first()?;
        if fields.iter().all(|ty| *ty == first) {
            return Some(first);
        }
        let non_none = *fields.iter().find(|&&ty| ty != Type::None)?;
        let payload = self.payload(non_none).unwrap_or(non_none);
        fields
            .iter()
            .all(|&ty| ty == Type::None || self.payload(ty).unwrap_or(ty) == payload)
            .then(|| self.optional(payload))
    }

    /// Storage layouts safely borrowed by native numeric reductions.
    pub(crate) fn numeric_sequence(&self, ty: Type) -> bool {
        let numeric = |ty| matches!(ty, Type::Int | Type::Float | Type::Bool);
        match ty {
            Type::ListInt | Type::List(_) => self.element(ty).is_some_and(numeric),
            Type::Tuple(_) => self.fields(ty).unwrap().into_iter().all(numeric),
            Type::VarTuple(_) => self.var_tuple_element(ty).is_some_and(numeric),
            _ => false,
        }
    }

    /// The element contract for an ordinary container or mapping view.
    pub(crate) fn iteration_element(&self, ty: Type, items: bool) -> Option<Type> {
        self.indexed_element(ty)
            .or_else(|| self.var_tuple_element(ty))
            .or_else(|| self.readable_set_element(ty))
            .or_else(|| self.collection_item(ty))
            .or((ty == Type::Str).then_some(Type::Str))
            .or(matches!(ty, Type::Bytes | Type::ByteArray).then_some(Type::Int))
            .or_else(|| {
                self.mapping(ty).map(|(key, value)| {
                    if items {
                        self.tuple(vec![key, value])
                    } else {
                        key
                    }
                })
            })
    }

    /// Mutable sequences with integer positions and distinct storage layouts.
    pub(crate) fn indexed_element(&self, ty: Type) -> Option<Type> {
        self.element(ty).or_else(|| self.deque_element(ty))
    }

    pub(crate) fn set(&self, element: Type) -> Type {
        Type::Set(self.intern(Shape::Set(element)))
    }

    /// Kept separate from list elements so sets cannot acquire indexed operations.
    pub(crate) fn set_element(&self, ty: Type) -> Option<Type> {
        let Type::Set(id) = ty else {
            return None;
        };
        match self.0.borrow().shapes[id] {
            Shape::Set(element) => Some(element),
            _ => unreachable!("set type identity has a set shape"),
        }
    }

    /// Element type for membership and iteration, including immutable set views.
    pub(crate) fn readable_set_element(&self, ty: Type) -> Option<Type> {
        match ty {
            Type::StringKeys | Type::FrozenStrings => Some(Type::Str),
            Type::FrozenInts => Some(Type::Int),
            _ => self.set_element(ty),
        }
    }

    pub(crate) fn optional(&self, element: Type) -> Type {
        if matches!(element, Type::None | Type::Optional(_)) {
            element
        } else {
            Type::Optional(self.intern(Shape::Optional(element)))
        }
    }

    /// A list, tuple, set, or dictionary annotation supplies types to a collection display.
    pub(crate) fn is_display_container(&self, ty: Type) -> bool {
        matches!(
            self.payload(ty).unwrap_or(ty),
            Type::ListInt | Type::List(_) | Type::Tuple(_) | Type::Set(_) | Type::Dict(_)
        )
    }

    pub(crate) fn element(&self, ty: Type) -> Option<Type> {
        match ty {
            Type::ListInt => Some(Type::Int),
            Type::List(id) => match self.0.borrow().shapes[id] {
                Shape::List(element) => Some(element),
                Shape::RecursiveList(_) => self.recursive_element(id),
                Shape::StaticStrings(_) => Some(Type::Str),
                _ => unreachable!("list type identity has a list shape"),
            },
            _ => None,
        }
    }

    pub(crate) fn forward_ref(&self, owner: Type) -> Type {
        let module = self.optional(Type::Str);
        let Type::Tuple(id) = self.tuple(vec![Type::Str, module, owner, Type::Bool, Type::Bool])
        else {
            unreachable!()
        };
        Type::ForwardRef(id)
    }

    pub(crate) fn fields(&self, ty: Type) -> Option<Vec<Type>> {
        let Type::Tuple(id) = ty else {
            return None;
        };
        match &self.0.borrow().shapes[id] {
            Shape::LenFrame(prefix) => Some(prefix.clone()),
            Shape::CallbackArgument(positional) => Some(vec![Type::Str, *positional, Type::Bool]),
            Shape::CallbackPositional => Some(Vec::new()),
            Shape::Tuple(fields)
            | Shape::JsonRow(_, fields)
            | Shape::NamedTuple(_, fields)
            | Shape::PartialFrame(fields)
            | Shape::DeferredCmpFrame(_, fields) => Some(fields.clone()),
            _ => unreachable!("tuple type identity has a tuple shape"),
        }
    }

    /// A runtime tuple read must agree on ownership and storage for every selectable field.
    pub(crate) fn homogeneous_tuple_element(&self, ty: Type) -> Option<Type> {
        let Type::Tuple(id) = ty else {
            return None;
        };
        let shapes = self.0.borrow();
        let (Shape::Tuple(fields) | Shape::NamedTuple(_, fields)) = &shapes.shapes[id] else {
            return None;
        };
        let widen = |t| match t {
            Type::StrLiteral(_) => Type::Str,
            other => other,
        };
        // An empty tuple raises before a result can be observed.
        let element = fields.first().copied().map_or(Type::None, widen);
        fields
            .iter()
            .all(|&field| widen(field) == element)
            .then_some(element)
    }

    /// Enumerates concrete tuple layouts for native field access and destruction.
    pub(crate) fn tuples(&self) -> Vec<(Type, Vec<Type>)> {
        self.0
            .borrow()
            .shapes
            .iter()
            .enumerate()
            .filter_map(|(id, shape)| match shape {
                Shape::LenFrame(prefix) => Some((Type::Tuple(id), prefix.clone())),
                Shape::CallbackArgument(positional) => {
                    Some((Type::Tuple(id), vec![Type::Str, *positional, Type::Bool]))
                }
                Shape::CallbackPositional => Some((Type::Tuple(id), Vec::new())),
                Shape::Tuple(fields)
                | Shape::JsonRow(_, fields)
                | Shape::NamedTuple(_, fields)
                | Shape::PartialFrame(fields)
                | Shape::DeferredCmpFrame(_, fields) => Some((Type::Tuple(id), fields.clone())),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn payload(&self, ty: Type) -> Option<Type> {
        let Type::Optional(id) = ty else {
            return None;
        };
        match self.0.borrow().shapes[id] {
            Shape::Optional(element) => Some(element),
            _ => unreachable!("optional type identity has an optional shape"),
        }
    }

    /// Facts use the original union's tags. Keep a join only when both
    /// incoming views are subsets of that storage, including optional zero.
    /// In particular, related classes need not share a concrete tag, and
    /// an ABI-compatible callback is not proof of a different signature.
    pub(crate) fn join_union_facts(&self, storage: Type, left: Type, right: Type) -> Option<Type> {
        let payload = self.payload(storage).unwrap_or(storage);
        let tags = self.members(payload)?;
        let mut present = Vec::new();
        let mut nullable = false;
        for view in [left, right] {
            if view == Type::None {
                nullable = true;
                continue;
            }
            let part = self.payload(view).unwrap_or(view);
            nullable |= part != view;
            for member in self.members(part).unwrap_or_else(|| vec![part]) {
                if !tags.contains(&member) {
                    return None;
                }
                if !present.contains(&member) {
                    present.push(member);
                }
            }
        }
        if nullable && storage == payload {
            return None;
        }
        if present.len() == tags.len() {
            // Only the presence proof can survive a full set of tags.
            return (!nullable && storage != payload).then_some(payload);
        }
        if let [one] = present.as_slice() {
            return if nullable {
                self.optional_union_member(storage, *one)
                    .then(|| self.optional(*one))
            } else {
                Some(*one)
            };
        }
        // Use declaration order so a change in predecessor order cannot
        // change type identity or the selected ABI. Reject any normalization
        // that would introduce or erase a tag.
        let selected = tags
            .into_iter()
            .filter(|ty| present.contains(ty))
            .collect::<Vec<_>>();
        let view = self.declared_union(&selected)?;
        let actual = self.members(view)?;
        if actual.len() != selected.len() || !actual.iter().all(|ty| selected.contains(ty)) {
            return None;
        }
        Some(if nullable { self.optional(view) } else { view })
    }

    /// A projection must select one of the actual tags of the stored
    /// union. A related class or a callable with a similar ABI is not
    /// sufficient. An optional projection preserves the absent word.
    pub(crate) fn optional_union_member(&self, storage: Type, fact: Type) -> bool {
        let Some(union) = self.payload(storage) else {
            return false;
        };
        let member = self.payload(fact).unwrap_or(fact);
        matches!(
            member,
            Type::Class(_)
                | Type::Callable(_)
                | Type::Str
                | Type::Bytes
                | Type::Int
                | Type::Float
                | Type::Bool
                | Type::BoolLiteral(_)
        ) && self
            .members(union)
            .is_some_and(|members| members.contains(&member))
    }

    pub(crate) fn plain_dict(&self, ty: Type) -> Option<(Type, Type)> {
        if let Type::Dict(id) = ty
            && let Shape::Dict(key, value) = self.0.borrow().shapes[id]
        {
            return Some((key, value));
        }
        None
    }

    pub(crate) fn mapping(&self, ty: Type) -> Option<(Type, Type)> {
        let Type::Dict(id) = ty else {
            return None;
        };
        match self.0.borrow().shapes[id] {
            Shape::TypedDict(ref fields) => Some((Type::Str, fields.storage)),
            Shape::Counter(key) => Some((key, Type::Int)),
            Shape::DispatchRegistry(target) => Some((Type::Str, target)),
            Shape::Dict(key, value)
            | Shape::OrderedDict(key, value)
            | Shape::DefaultSequenceDict(key, value) => Some((key, value)),
            _ => unreachable!("dictionary type identity has a dictionary shape"),
        }
    }

    /// Closing a file or pipe, removing a temporary directory, or releasing a
    /// suspended frame can make the timing of the final drop observable.
    pub(crate) fn may_own_file(
        &self,
        ty: Type,
        class_fields: &[Vec<Type>],
        opaque_callables: bool,
    ) -> bool {
        let mut pending = vec![ty];
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            if !seen.insert(ty) {
                continue;
            }
            match ty {
                // The opaque payload may own an observable resource through a container.
                Type::Tuple(_) if self.is_callback_storage(ty) => return true,
                Type::Cursor(_)
                | Type::SqliteConnection
                | Type::RedirectStdout { .. }
                | Type::WeakKeyDict(_)
                | Type::TextIO
                | Type::TextWrapper
                | Type::StringIO
                | Type::HandlerLock
                | Type::BytesIO
                | Type::BinaryIO
                | Type::CsvReader(_)
                | Type::CsvWriter
                | Type::ZipFile
                | Type::Socket
                | Type::Popen(..)
                | Type::ActivePopen
                | Type::AsyncProcess(_)
                | Type::DirectoryContext(_)
                | Type::Context
                | Type::ContextToken(_)
                | Type::GeneratorContext
                | Type::YieldingContext { .. }
                | Type::ExitStack
                | Type::EventLoop
                | Type::Coroutine(_)
                | Type::Task(_)
                | Type::TaskGroup => return true,
                Type::Callable(_) if opaque_callables => return true,
                Type::Class(class) => {
                    pending.extend_from_slice(&class_fields[class]);
                    // A base-typed reference can own fields introduced by its concrete layout.
                    pending.extend(self.concrete_subclasses(class).iter().copied());
                }
                _ => pending.extend(self.children(ty)),
            }
        }
        false
    }

    /// Enumerates stored types for the class-field acyclicity check.
    pub(crate) fn children(&self, ty: Type) -> Vec<Type> {
        // Like a class, a nominal list is a leaf of the structural DAG.
        if self.recursive_list(ty) {
            return vec![];
        }
        if let Type::ForwardRef(id)
        | Type::AnnotationValue(id)
        | Type::CmpKey(id, _)
        | Type::YieldingContext { item: id, .. }
        | Type::NullContext(id) = ty
        {
            return self.fields(Type::Tuple(id)).unwrap();
        }
        if let Type::ModuleSpec(id) = ty {
            return self.module_spec_fields(id);
        }
        if let Type::VarTuple(id) = ty
            && let Shape::DisplayTuple(parts) = &self.0.borrow().shapes[id]
        {
            return parts.iter().map(|&(field, _)| field).collect();
        }
        if let Type::ChainMap(id) | Type::ReadOnlyMapping(id) | Type::SimpleNamespace(id) = ty {
            return vec![Type::Dict(id)];
        }
        if let Some(element) = self
            .element(ty)
            .or_else(|| self.payload(ty))
            .or_else(|| self.set_element(ty))
            .or_else(|| self.deque_element(ty))
            .or_else(|| self.cursor_element(ty))
            .or_else(|| self.context_value(ty))
            .or_else(|| self.var_tuple_element(ty))
        {
            vec![element]
        } else if let Some((key, value)) = self.mapping(ty) {
            vec![key, value]
        } else {
            self.fields(ty)
                .or_else(|| self.members(ty))
                .unwrap_or_default()
        }
    }

    pub(crate) fn describe(&self, ty: Type, class_name: &impl Fn(usize) -> String) -> String {
        let storage = self.0.borrow();
        let mut description = TypeDescription {
            shapes: &storage.shapes,
            class_name,
            text: String::new(),
            remaining_nodes: 256,
        };
        if description.write_type(ty).is_err() {
            description.text.push_str("...");
        }
        description.text
    }
}

/// A shared type can have an exponentially larger spelling than its source.
struct TypeDescription<'a> {
    shapes: &'a [Shape],
    class_name: &'a dyn Fn(usize) -> String,
    text: String,
    remaining_nodes: usize,
}

impl fmt::Write for TypeDescription<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let remaining = MAX_DESCRIPTION_BYTES - self.text.len();
        if s.len() > remaining {
            self.text.push_str(&s[..s.floor_char_boundary(remaining)]);
            return Err(fmt::Error);
        }
        self.text.push_str(s);
        Ok(())
    }
}

impl TypeDescription<'_> {
    fn write_types(&mut self, types: &[Type], separator: &str) -> fmt::Result {
        for (i, &ty) in types.iter().enumerate() {
            if i != 0 {
                self.write_str(separator)?;
            }
            self.write_type(ty)?;
        }
        Ok(())
    }

    fn write_type(&mut self, ty: Type) -> fmt::Result {
        self.remaining_nodes = self.remaining_nodes.checked_sub(1).ok_or(fmt::Error)?;
        let id = match ty {
            Type::StrLiteral(id)
            | Type::IntLiteral(id)
            | Type::List(id)
            | Type::Cursor(id)
            | Type::VarTuple(id)
            | Type::Tuple(id)
            | Type::Callable(id)
            | Type::ContextVar(id)
            | Type::ContextToken(id)
            | Type::Dict(id)
            | Type::ChainMap(id)
            | Type::ReadOnlyMapping(id)
            | Type::Deque(id)
            | Type::Set(id)
            | Type::Optional(id)
            | Type::Union(id) => id,
            Type::Class(id)
            | Type::NamedException(id)
            | Type::IntEnum(id)
            | Type::StrEnum(id)
            | Type::Enum(id) => {
                return self.write_str(&(self.class_name)(id));
            }
            _ => return write!(self, "{ty}"),
        };
        let shape = &self.shapes[id];
        match shape {
            Shape::IntegerLiterals(values) => {
                self.write_str("Literal[")?;
                for (i, value) in values.iter().enumerate() {
                    if i != 0 {
                        self.write_str(", ")?;
                    }
                    self.write_str(value)?;
                }
            }
            Shape::StringLiterals(values) => {
                self.write_str("Literal[")?;
                for (i, value) in values.iter().enumerate() {
                    if i != 0 {
                        self.write_str(", ")?;
                    }
                    write!(self, "{value:?}")?;
                }
            }
            Shape::LenFrame(prefix) => {
                return self.write_str(if prefix.len() == 3 {
                    "len argument"
                } else {
                    "len cache key"
                });
            }
            Shape::CallbackArgument(_) => return self.write_str("object"),
            Shape::CallbackPositional => return self.write_str("callback positional arguments"),
            Shape::ModuleSpec(_) => return self.write_str("importlib.machinery.ModuleSpec"),
            Shape::JsonRow(..) => return self.write_str("dict[str, Any]"),
            Shape::IndexCallable(callable)
            | Shape::BinaryPredicate(callable)
            | Shape::SourceMethod(callable, ..)
            | Shape::DeclaredCache(callable, _) => {
                return self.write_type(*callable);
            }
            Shape::ContextValue(value) => {
                self.write_str(if matches!(ty, Type::ContextVar(_)) {
                    "ContextVar["
                } else {
                    "Token["
                })?;
                self.write_type(*value)?;
            }
            Shape::CachedCallable(c) => return self.write_type(c.callable),
            Shape::DispatchCallable(d) => return self.write_type(d.callable),
            Shape::RecordConstructor(class, _) => {
                self.write_str("type[")?;
                self.write_type(Type::Class(*class))?;
            }
            Shape::PartialCallable(p) => return self.write_type(p.callable),
            Shape::PrefixWrapper(public, _) => return self.write_type(*public),
            Shape::Callable(params, returns) => {
                self.write_str("Callable[[")?;
                self.write_types(params, ", ")?;
                self.write_str("], ")?;
                self.write_type(*returns)?;
            }
            Shape::VarTuple(element) => {
                self.write_str("tuple[")?;
                self.write_type(*element)?;
                self.write_str(", ...")?;
            }
            Shape::DisplayTuple(parts) => {
                self.write_str("tuple[")?;
                for (i, (ty, repeated)) in parts.iter().enumerate() {
                    if i != 0 {
                        self.write_str(", ")?;
                    }
                    if *repeated {
                        self.write_str("*tuple[")?;
                    }
                    self.write_type(*ty)?;
                    if *repeated {
                        self.write_str(", ...]")?;
                    }
                }
            }
            Shape::Cursor(element) => {
                self.write_str("Iterator[")?;
                self.write_type(*element)?;
            }
            Shape::RecursiveList(_) => return self.write_str("list[...]"),
            Shape::StaticStrings(name) => return write!(self, "read-only {name}"),
            Shape::List(element) | Shape::Set(element) => {
                self.write_str(if matches!(shape, Shape::List(_)) {
                    "list["
                } else {
                    "set["
                })?;
                self.write_type(*element)?;
            }
            Shape::Tuple(fields)
            | Shape::NamedTuple(_, fields)
            | Shape::PartialFrame(fields)
            | Shape::DeferredCmpFrame(_, fields) => {
                self.write_str("tuple[")?;
                self.write_types(fields, ", ")?;
            }
            Shape::Deque(element) => {
                self.write_str("deque[")?;
                self.write_type(*element)?;
            }
            Shape::TypedDict(fields) => return self.write_str(&fields.name),
            Shape::Counter(key) => {
                self.write_str("Counter[")?;
                self.write_type(*key)?;
            }
            Shape::DispatchRegistry(target) => {
                self.write_str("dict[str, ")?;
                self.write_type(*target)?;
            }
            Shape::Dict(key, value)
            | Shape::OrderedDict(key, value)
            | Shape::DefaultSequenceDict(key, value) => {
                self.write_str(match shape {
                    _ if matches!(ty, Type::ChainMap(_)) => "ChainMap[",
                    _ if matches!(ty, Type::ReadOnlyMapping(_)) => "Mapping[",
                    Shape::Dict(..) => "dict[",
                    Shape::OrderedDict(..) => "OrderedDict[",
                    _ => "defaultdict[",
                })?;
                self.write_type(*key)?;
                self.write_str(", ")?;
                self.write_type(*value)?;
            }
            Shape::DirectoryContext(_) | Shape::ProcessArgs(_) | Shape::Awaitable(_) => {
                unreachable!("handled by the nominal type spelling")
            }
            Shape::Optional(element) => {
                self.write_type(*element)?;
                return self.write_str(" | None");
            }
            Shape::Union(members) => return self.write_types(members, " | "),
        }
        self.write_str("]")
    }
}

/// Shared with native emission. Equal tags alone cannot distinguish two
/// storage layouts. Such pairs need an explicit secondary discriminator.
pub(crate) fn native_union_tag(ty: Type) -> u8 {
    match ty {
        Type::Str => 0,
        Type::Bytes => 1,
        // These Object owners occupy disjoint closed unions.
        Type::ByteArray
        | Type::ListInt
        | Type::List(_)
        | Type::Dict(_)
        | Type::FrozenStrings
        | Type::FrozenInts
        | Type::Float
        | Type::ObjectValue => 2,
        // Both stream arms have Object ownership and stay truthy after
        // close. Their pair never coexists with other owners of tags 3 or 6.
        // Regex pairs also own always-true Objects. Only patterns
        // can share their union with the raw str and bytes alternatives.
        Type::RegexPattern | Type::RegexMatch | Type::Set(_) => 3,
        Type::RegexBytesPattern | Type::RegexBytesMatch => 6,
        Type::Exception | Type::LogRecord | Type::TextIO | Type::BuiltinClass => 3,
        Type::Class(_)
        | Type::Tuple(_)
        | Type::VarTuple(_)
        | Type::Callable(_)
        | Type::FunctionValue => 4,
        Type::Enum(_) | Type::IntEnum(_) => 5,
        Type::Path | Type::BinaryIO => 6,
        Type::Int => 7,
        _ => unreachable!("closed native union member"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_joins_never_introduce_or_drop_stored_tags() {
        let types = Types::default();
        let tags = [
            Type::Str,
            Type::Bytes,
            Type::RegexPattern,
            Type::RegexBytesPattern,
            Type::None,
        ];
        let view = |mask: usize| {
            let members = tags
                .iter()
                .enumerate()
                .filter_map(|(bit, &ty)| (mask & (1 << bit) != 0).then_some(ty))
                .collect::<Vec<_>>();
            types.declared_union(&members).unwrap()
        };
        let all = (1 << tags.len()) - 1;
        let storage = view(all);
        for left in 1..all {
            for right in 1..all {
                let merged = types.join_union_facts(storage, view(left), view(right));
                assert_eq!(
                    merged,
                    types.join_union_facts(storage, view(right), view(left))
                );
                if let Some(merged) = merged {
                    assert_eq!(merged, view(left | right), "{left} {right}");
                }
            }
        }
        let patterns = view(12);
        assert_eq!(
            types.join_union_facts(storage, Type::None, patterns),
            Some(view(28))
        );
        assert_eq!(
            types.join_union_facts(storage, view(3), patterns),
            Some(view(15))
        );
        assert_eq!(types.join_union_facts(storage, Type::Bool, patterns), None);
        assert_eq!(types.join_union_facts(view(15), Type::None, patterns), None);
    }

    #[test]
    fn tagged_container_arms_are_canonical_and_invariant() {
        let types = Types::default();
        let text = types.list(Type::Str);
        let nested = types.list(types.declared_union(&[Type::Int, Type::Str]).unwrap());
        let values = types
            .declared_union(&[nested, Type::Str, Type::Bytes])
            .unwrap();
        assert_eq!(
            types.declared_union(&[Type::Bytes, nested, Type::Str]),
            Some(values)
        );
        assert_eq!(
            types.members(values).unwrap(),
            [Type::Str, Type::Bytes, nested]
        );
        for other in [Type::ListInt, text, Type::ByteArray] {
            assert!(types.declared_union(&[nested, Type::Str, other]).is_none());
        }
    }

    #[test]
    fn tuple_views_only_admit_words_already_in_the_target_representation() {
        let types = Types::default();
        let mixed = types.union(&[Type::Str, Type::Path]).unwrap();
        let wider = types.union(&[Type::Str, Type::Path, Type::Int]).unwrap();
        assert!(types.tuple_item_view(Type::Str, mixed));
        assert!(types.tuple_item_view(mixed, wider));
        assert!(!types.tuple_item_view(wider, mixed));
        assert!(!types.tuple_item_view(Type::Path, mixed));
        assert!(!types.tuple_item_view(Type::Int, wider));
        assert!(!types.tuple_item_view(types.list(Type::Str), types.list(mixed)));
        let text = types.tuple(vec![Type::Str, Type::Str]);
        let paths = types.tuple(vec![Type::Path]);
        assert!(types.variable_tuple_view(text, mixed));
        assert!(!types.variable_tuple_view(paths, mixed));
        assert!(types.variable_tuple_view(types.tuple(vec![text]), types.var_tuple(mixed)));
        assert!(!types.variable_tuple_view(types.tuple(vec![paths]), types.var_tuple(mixed)));
    }

    #[test]
    fn tuple_elements_can_own_resources_through_contexts_and_suspended_frames() {
        let types = Types::default();
        for resource in [
            types.directory_context(Type::Str),
            types.coroutine(Type::Int),
            Type::AsyncProcess(1),
        ] {
            assert!(types.may_own_file(types.tuple(vec![resource]), &[], false));
        }
        assert!(!types.may_own_file(types.tuple(vec![Type::Path]), &[], false));
    }

    #[test]
    fn shared_tuple_descriptions_stop_expanding() {
        let types = Types::default();
        let pair = types.tuple(vec![Type::Int, Type::Int]);
        let name = |_| unreachable!();
        assert_eq!(types.describe(pair, &name), "tuple[int, int]");
        let mut ty = pair;
        for _ in 0..30 {
            ty = types.tuple(vec![ty, ty]);
        }
        let text = types.describe(ty, &name);
        assert!(text.starts_with("tuple[tuple[") && text.ends_with("..."));
        assert!(text.len() <= MAX_DESCRIPTION_BYTES + 3);
        let literal = types.string_literal(vec!["雪".repeat(400)]);
        let text = types.describe(literal, &name);
        assert!(text.starts_with("Literal[\"雪") && text.ends_with("..."));
        assert!(text.len() <= MAX_DESCRIPTION_BYTES + 3);
    }
}
