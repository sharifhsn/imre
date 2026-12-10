//! Interns concrete container types while keeping IR type identities small and exact.

use std::cell::{Ref, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write};

use crate::ir::{CalendarType, Type};
use crate::modules::DefinitionId;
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

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Shape {
    StringLiterals(Vec<String>),
    Cursor(Type),
    /// A suspended source generator. Each pull resumes user code, unlike a runtime cursor.
    Generator(Type),
    List(Type),
    Dict(Type, Type),
    OrderedDict(Type, Type),
    DefaultListDict(Type, Type),
    Counter(Type),
    Set(Type),
    /// An immutable set. It shares the set's storage, with the runtime's frozen flag set.
    FrozenSet(Type),
    Deque(Type),
    Tuple(Vec<Type>),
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
    SourceMethod(Type, usize, usize, Option<Type>),
    RecordConstructor(usize, Vec<Type>),
    PartialCallable(PartialFunction),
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
    /// `RUNTIME` stands for a size the decorator computes where the function is defined.
    pub capacity: i64,
    pub typed: bool,
}

impl CachePolicy {
    /// The capacity lives in the cache state, not in the generated code.
    pub(crate) const RUNTIME: i64 = i64::MIN;

    pub(crate) fn runtime(self) -> bool {
        self.capacity == Self::RUNTIME
    }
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

const URL_PARSE_FIELDS: &[&str] = &["scheme", "netloc", "path", "params", "query", "fragment"];
pub(crate) const PARSE_RESULT: TupleOrigin =
    TupleOrigin::LibraryNamedTuple("ParseResult", URL_PARSE_FIELDS);
pub(crate) const PARSE_RESULT_BYTES: TupleOrigin =
    TupleOrigin::LibraryNamedTuple("ParseResultBytes", URL_PARSE_FIELDS);
const URL_DEFRAG_FIELDS: &[&str] = &["url", "fragment"];
pub(crate) const DEFRAG_RESULT: TupleOrigin =
    TupleOrigin::LibraryNamedTuple("DefragResult", URL_DEFRAG_FIELDS);
pub(crate) const DEFRAG_RESULT_BYTES: TupleOrigin =
    TupleOrigin::LibraryNamedTuple("DefragResultBytes", URL_DEFRAG_FIELDS);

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
    pub line: u32,
}
#[derive(Clone, Copy)]
pub(crate) enum CoroutineTarget {
    Coroutine,
    Partial(usize),
}
#[derive(Default)]
struct Storage {
    shapes: Vec<Shape>,
    has_module_spec: bool,
    named_tuples: HashMap<DefinitionId, Rc<NamedTuple>>,
    cache_adapters: HashMap<usize, (CachePolicy, Option<usize>)>,
    source_sites: HashMap<(usize, u32), Rc<FunctionSite>>,
    module_list_appends: HashMap<DefinitionId, ModuleListAppends>,
    document_list_sites: HashSet<(usize, u32, Option<usize>)>,
    function_sites: HashMap<usize, Rc<FunctionSite>>,
    /// Lifted local generator functions and the element each one yields.
    local_producers: HashMap<usize, Type>,
    coroutine_targets: HashMap<usize, CoroutineTarget>,
    plain_callbacks: HashSet<Type>,
    directly_reflected: HashSet<usize>,
    constructor_targets: HashMap<usize, usize>,
    constructor_slots: BTreeMap<usize, usize>,
    exceptions: Vec<NamedException>,
    ids: HashMap<Shape, usize>,
    hashable_records: HashSet<usize>,
    /// Plain classes keyed by the fields their own `__eq__` and `__hash__` read.
    projection_keys: HashSet<usize>,
    value_structs: HashSet<usize>,
    custom_truth: HashSet<usize>,
    /// Synthetic layouts with their own join rule; they never enter a union of classes.
    sealed_records: HashSet<usize>,
    pathlike_records: HashSet<usize>,
    fallible_keys: HashSet<usize>,
    concrete_subclasses: HashMap<usize, Vec<Type>>,
    /// Dense runtime identity per class, indexed like `class_fields`.
    class_ids: Vec<u32>,
    /// Every ancestor of each class in method lookup order, including mixins.
    class_ancestors: Vec<Vec<usize>>,
    /// For each class, the ancestors whose layout is a prefix of its own.
    class_views: Vec<Vec<usize>>,
    /// For each class and field: the presence field of a field that may be
    /// unbound, and the name of the field for the `AttributeError` a read then raises.
    field_presence: Vec<Vec<Option<(usize, String)>>>,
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

#[cfg(any(debug_assertions, test, feature = "verify-ir"))]
impl Types {
    /// Checks an identity without using the unchecked shape accessors below.
    pub(crate) fn verify_type(&self, ty: Type, classes: usize) -> Result<(), String> {
        let storage = self.0.borrow();
        let valid = match ty {
            // Registered object handles cannot enter a fixed-layout module.
            Type::PythonObject => false,
            Type::StrLiteral(id) => {
                matches!(storage.shapes.get(id), Some(Shape::StringLiterals(_)))
            }
            Type::ModuleSpec(id) => {
                matches!(storage.shapes.get(id), Some(Shape::ModuleSpec(fields)) if fields.len() == 8)
            }
            Type::SimpleNamespace(id) => {
                matches!(storage.shapes.get(id), Some(Shape::Dict(Type::Str, _)))
            }
            Type::Cursor(id) => matches!(
                storage.shapes.get(id),
                Some(Shape::Cursor(_) | Shape::Generator(_))
            ),
            Type::List(id) => matches!(storage.shapes.get(id), Some(Shape::List(_))),
            Type::CacheState(id) => matches!(storage.shapes.get(id), Some(Shape::Dict(..))),
            Type::Dict(id) => matches!(
                storage.shapes.get(id),
                Some(
                    Shape::Dict(..)
                        | Shape::OrderedDict(..)
                        | Shape::DefaultListDict(..)
                        | Shape::Counter(_)
                        | Shape::DispatchRegistry(_)
                )
            ),
            Type::Set(id) => matches!(
                storage.shapes.get(id),
                Some(Shape::Set(_) | Shape::FrozenSet(_))
            ),
            Type::ChainMap(id) => matches!(storage.shapes.get(id), Some(Shape::Dict(..))),
            Type::Deque(id) => matches!(storage.shapes.get(id), Some(Shape::Deque(_))),
            Type::Tuple(id) => matches!(
                storage.shapes.get(id),
                Some(
                    Shape::Tuple(_)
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
                        | Shape::SourceMethod(..)
                        | Shape::DeclaredCache(..)
                        | Shape::CachedCallable(_)
                        | Shape::DispatchCallable(_)
                        | Shape::PartialCallable(_)
                )
            ),
            Type::Optional(id) => matches!(storage.shapes.get(id), Some(Shape::Optional(_))),
            Type::Union(id) => matches!(storage.shapes.get(id), Some(Shape::Union(_))),
            Type::RecordUnion(id) => {
                matches!(storage.shapes.get(id), Some(Shape::Union(members))
                    if members.len() > 1 && members.iter().all(|member| matches!(member, Type::Class(_))))
            }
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
            | Type::BuiltinClass
            | Type::Bool
            | Type::Str
            | Type::Bytes
            | Type::ListInt
            | Type::StringIterable
            | Type::FrozenStrings
            | Type::StringKeys
            | Type::Iterator
            | Type::ByteArray
            | Type::ByteOutput
            | Type::TupleBuffer
            | Type::Exception
            | Type::ObjectValue
            | Type::Dyn
            | Type::ReadOnlyObjectMapping
            | Type::ImportException
            | Type::TimeoutExpired
            | Type::TextIO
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
            | Type::PathInfo
            | Type::CodecInfo
            | Type::Poll
            | Type::Socket
            | Type::Thread
            | Type::ThreadLock
            | Type::ThreadPool
            | Type::Native(_)
            | Type::CodecWriterClass
            | Type::CodecWriter
            | Type::TextOutput
            | Type::Hash
            | Type::Tensor
            | Type::JsonDecoder
            | Type::JsonEncoder
            | Type::ZipFile
            | Type::ZipInfo
            | Type::CsvReader
            | Type::RegexPattern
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
                Shape::StringLiterals(_) => Vec::new(),
                Shape::LenFrame(prefix) => prefix.clone(),
                Shape::CallbackArgument(positional) => vec![Type::Str, *positional, Type::Bool],
                Shape::CallbackPositional => Vec::new(),
                Shape::DisplayTuple(parts) => parts.iter().map(|&(ty, _)| ty).collect(),
                Shape::VarTuple(ty)
                | Shape::Cursor(ty)
                | Shape::Generator(ty)
                | Shape::List(ty)
                | Shape::Deque(ty)
                | Shape::Set(ty)
                | Shape::FrozenSet(ty)
                | Shape::Counter(ty)
                | Shape::DispatchRegistry(ty)
                | Shape::Awaitable(ty)
                | Shape::ContextValue(ty)
                | Shape::DirectoryContext(ty)
                | Shape::ProcessArgs(ty)
                | Shape::Optional(ty) => vec![*ty],
                Shape::Dict(key, value)
                | Shape::OrderedDict(key, value)
                | Shape::DefaultListDict(key, value) => vec![*key, *value],
                Shape::Tuple(fields)
                | Shape::ModuleSpec(fields)
                | Shape::NamedTuple(_, fields)
                | Shape::PartialFrame(fields)
                | Shape::DeferredCmpFrame(_, fields)
                | Shape::Union(fields) => fields.clone(),
                Shape::IndexCallable(callable)
                | Shape::SourceMethod(callable, ..)
                | Shape::DeclaredCache(callable, _) => {
                    vec![*callable]
                }
                Shape::PartialCallable(p) => vec![p.callable, p.frame],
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
                | Type::Cursor(child_id)
                | Type::VarTuple(child_id)
                | Type::List(child_id)
                | Type::CacheState(child_id)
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
                | Type::DirectoryContext(child_id)
                | Type::ContextVar(child_id)
                | Type::ContextToken(child_id)
                | Type::Popen(_, _, child_id)
                | Type::RecordUnion(child_id)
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
    pub(crate) fn set_reflected_functions(&self, safe: HashSet<Type>, direct: HashSet<usize>) {
        let mut storage = self.0.borrow_mut();
        storage.plain_callbacks = safe;
        storage.directly_reflected = direct;
    }
    pub(crate) fn needs_function_metadata(&self, ty: Type, id: usize) -> bool {
        let storage = self.0.borrow();
        storage.plain_callbacks.contains(&ty) || storage.directly_reflected.contains(&id)
    }
    pub(crate) fn is_plain_callback(&self, ty: Type) -> bool {
        self.0.borrow().plain_callbacks.contains(&ty)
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
    pub(crate) fn function_site(&self, id: usize) -> Option<Rc<FunctionSite>> {
        self.0.borrow().function_sites.get(&id).cloned()
    }
    pub(crate) fn set_local_producer(&self, id: usize, element: Type) {
        self.0.borrow_mut().local_producers.insert(id, element);
    }

    pub(crate) fn local_producer(&self, id: usize) -> Option<Type> {
        self.0.borrow().local_producers.get(&id).copied()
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

    pub(crate) fn set_hashable_records(&self, records: HashSet<usize>) {
        self.0.borrow_mut().hashable_records = records;
    }

    pub(crate) fn set_pathlike_records(&self, records: HashSet<usize>) {
        self.0.borrow_mut().pathlike_records = records;
    }

    pub(crate) fn set_custom_truth(&self, records: HashSet<usize>) {
        self.0.borrow_mut().custom_truth = records;
    }

    /// Parser namespaces widen to their parent namespace, which is not a base
    /// class. Joining two of them must fail here so that rule still applies.
    pub(crate) fn set_sealed_records(&self, records: HashSet<usize>) {
        self.0.borrow_mut().sealed_records = records;
    }

    pub(crate) fn concrete_subclasses(&self, class: usize) -> Ref<'_, [Type]> {
        Ref::map(self.0.borrow(), |storage| {
            storage
                .concrete_subclasses
                .get(&class)
                .map_or(&[][..], Vec::as_slice)
        })
    }

    pub(crate) fn set_field_presence(&self, presence: Vec<Vec<Option<(usize, String)>>>) {
        self.0.borrow_mut().field_presence = presence;
    }

    /// The presence field to test before reading `field` of `class`, when
    /// the class's `__init__` is not proved to assign that field.
    pub(crate) fn field_presence(&self, class: usize, field: usize) -> Option<(usize, String)> {
        self.0
            .borrow()
            .field_presence
            .get(class)?
            .get(field)?
            .clone()
    }

    /// Numbers every class in preorder over the storage hierarchy, children in
    /// declaration order. A class and the classes that extend its field layout
    /// then occupy one contiguous range. Zero is reserved for records without a class.
    pub(crate) fn set_class_hierarchy(
        &self,
        storage_bases: &[Option<usize>],
        ancestors: Vec<Vec<usize>>,
        views: Vec<Vec<usize>>,
    ) {
        debug_assert_eq!(storage_bases.len(), ancestors.len());
        let count = storage_bases.len();
        let mut children = vec![Vec::new(); count];
        let mut roots = Vec::new();
        for (class, base) in storage_bases.iter().enumerate() {
            match *base {
                Some(base) => children[base].push(class),
                None => roots.push(class),
            }
        }
        let mut ids = vec![0; count];
        let mut next = 1;
        // Reversed pushes pop in declaration order without recursing over a deep lineage.
        let mut pending: Vec<usize> = roots.into_iter().rev().collect();
        while let Some(class) = pending.pop() {
            ids[class] = next;
            next += 1;
            pending.extend(children[class].iter().rev());
        }
        debug_assert!(ids.iter().all(|&id| id != 0));
        let mut storage = self.0.borrow_mut();
        storage.class_ids = ids;
        storage.class_ancestors = ancestors;
        storage.class_views = views;
    }

    /// The identity stored in the class descriptor and compared by type tests.
    /// A module assembled without a hierarchy numbers its classes in table order.
    pub(crate) fn class_id(&self, class: usize) -> u32 {
        self.0
            .borrow()
            .class_ids
            .get(class)
            .copied()
            .unwrap_or_else(|| u32::try_from(class + 1).expect("class table fits the id space"))
    }

    /// Half-open id ranges covering exactly the given classes, in ascending order.
    /// A class together with its storage subclasses always collapses to one range.
    pub(crate) fn class_id_ranges(
        &self,
        classes: impl IntoIterator<Item = usize>,
    ) -> Vec<(u32, u32)> {
        let mut ids: Vec<u32> = classes
            .into_iter()
            .map(|class| self.class_id(class))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for id in ids {
            match ranges.last_mut() {
                Some((_, end)) if *end == id => *end = id + 1,
                _ => ranges.push((id, id + 1)),
            }
        }
        ranges
    }

    /// Whether `child` is `parent` or inherits from it, through storage or a mixin.
    pub(crate) fn is_subclass(&self, child: usize, parent: usize) -> bool {
        child == parent
            || self
                .0
                .borrow()
                .class_ancestors
                .get(child)
                .is_some_and(|ancestors| ancestors.contains(&parent))
    }

    /// Whether an instance of `child` is stored as a value of type `parent`. A
    /// further base that brings its own fields is an ancestor, but not a view.
    pub(crate) fn views_as(&self, child: usize, parent: usize) -> bool {
        child == parent
            || self
                .0
                .borrow()
                .class_views
                .get(child)
                .is_some_and(|views| views.contains(&parent))
    }

    /// The type of a value annotated with `class`. A class that inherits it as a
    /// further storage base keeps its own layout, so it is a separate member of
    /// a union of classes rather than a view of `class`.
    pub(crate) fn declared_class(&self, class: usize) -> Type {
        let mut members = vec![class];
        {
            let storage = self.0.borrow();
            members.extend((0..storage.class_ancestors.len()).filter(|&heir| {
                storage.class_ancestors[heir].contains(&class)
                    && !storage
                        .class_views
                        .get(heir)
                        .is_some_and(|views| views.contains(&class))
            }));
        }
        if members.len() == 1 {
            Type::Class(class)
        } else {
            self.record_union(&members)
        }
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

    pub(crate) fn set_projection_keys(&self, records: HashSet<usize>) {
        self.0.borrow_mut().projection_keys = records;
    }

    pub(crate) fn projection_key(&self, class: usize) -> bool {
        self.0.borrow().projection_keys.contains(&class)
    }

    pub(crate) fn mark_fallible_key(&self, class: usize) -> bool {
        self.0.borrow_mut().fallible_keys.insert(class)
    }

    pub(crate) fn fallible_key(&self, ty: Type) -> bool {
        match ty {
            Type::Class(id) => self.0.borrow().fallible_keys.contains(&id),
            Type::Tuple(_) | Type::Optional(_) => self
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
        ) || matches!(ty, Type::Tuple(_) | Type::Class(_)) && self.immutable_key_field(ty)
            || self
                .frozen_set_element(ty)
                .is_some_and(|member| self.hashable_key(member))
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
            Type::FrozenStrings | Type::Set(_) => self.hashable_key(ty),
            Type::Class(id) => self.0.borrow().hashable_records.contains(&id),
            Type::Tuple(_) if self.is_callback_storage(ty) => false,
            Type::Tuple(_) => self
                .fields(ty)
                .unwrap()
                .into_iter()
                .all(|field| self.immutable_key_field(field)),
            _ => false,
        }
    }

    /// A sealed total order permits native stable sorting without comparison
    /// callbacks. Nullable fields and floats are excluded because they need
    /// fallible comparisons or Python's observable boxed-NaN identity.
    pub(crate) fn ordered_key(&self, ty: Type) -> bool {
        match ty {
            Type::Int
            | Type::Bool
            | Type::Str
            | Type::StrLiteral(_)
            | Type::StrEnum(_)
            | Type::IntEnum(_)
            | Type::Bytes => true,
            Type::Tuple(_) => self
                .fields(ty)
                .unwrap()
                .into_iter()
                .all(|field| field == Type::None || self.ordered_key(field)),
            _ => false,
        }
    }

    /// A selected Python result can hold either operand when one already uses an object handle.
    pub(crate) fn join_results(&self, left: Type, right: Type) -> Option<Type> {
        if left == Type::PythonObject || right == Type::PythonObject {
            Some(Type::PythonObject)
        } else {
            self.join(left, right)
        }
    }

    /// Joins values only when one existing concrete or nullable layout can hold both.
    pub(crate) fn join(&self, left: Type, right: Type) -> Option<Type> {
        if left == Type::Dyn || right == Type::Dyn {
            // The universal word holds either operand, including None.
            return Some(Type::Dyn);
        }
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

    /// Canonicalizes a deliberately bounded union. Mutable container layouts
    /// remain invariant, and distinct numeric kinds keep their Python identity.
    pub(crate) fn union(&self, values: &[Type]) -> Option<Type> {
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
        let ty = match members.as_slice() {
            [] if nullable => Type::None,
            [member] => *member,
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
            [Type::Bool, Type::Int] | [Type::Int, Type::Bool] => {
                Type::Union(self.intern(Shape::Union(vec![Type::Bool, Type::Int])))
            }
            [Type::Bool, Type::LogRecord] | [Type::LogRecord, Type::Bool] => {
                Type::Union(self.intern(Shape::Union(vec![Type::Bool, Type::LogRecord])))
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
            [Type::Str, other] | [other, Type::Str]
                if matches!(
                    other,
                    Type::Bytes | Type::Path | Type::FrozenStrings | Type::Enum(_)
                ) || self.element(*other) == Some(Type::Str) =>
            {
                Type::Union(self.intern(Shape::Union(vec![Type::Str, *other])))
            }
            // One bytes value or a list of them, the binary form of `str | list[str]`.
            [Type::Bytes, list @ Type::List(_)] | [list @ Type::List(_), Type::Bytes]
                if self.element(*list) == Some(Type::Bytes) =>
            {
                Type::Union(self.intern(Shape::Union(vec![Type::Bytes, *list])))
            }
            [Type::Str, record @ Type::Class(id)] | [record @ Type::Class(id), Type::Str]
                if self.0.borrow().pathlike_records.contains(id)
                    && !self.0.borrow().custom_truth.contains(id) =>
            {
                Type::Union(self.intern(Shape::Union(vec![Type::Str, *record])))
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
            // Every record carries its class in its header, so any set of
            // fixed-layout classes shares one untagged pointer representation.
            choices @ [_, _, ..]
                if choices.iter().all(|ty| {
                    matches!(ty, Type::Class(id) if !self.0.borrow().sealed_records.contains(id))
                }) =>
            {
                let classes: Vec<usize> = choices
                    .iter()
                    .map(|ty| match ty {
                        Type::Class(class) => *class,
                        _ => unreachable!(),
                    })
                    .collect();
                self.record_union(&classes)
            }
            _ => return None,
        };
        Some(if nullable { self.optional(ty) } else { ty })
    }

    /// A closed builtin result that can be either a string or an integer.
    /// Narrow the result before using it as either concrete type.
    pub(crate) fn string_or_int(&self) -> Type {
        Type::Union(self.intern(Shape::Union(vec![Type::Str, Type::Int])))
    }

    pub(crate) fn is_bool_or_int(&self, ty: Type) -> bool {
        let Type::Union(id) = ty else { return false };
        matches!(&self.0.borrow().shapes[id], Shape::Union(members) if members == &[Type::Bool, Type::Int])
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
        (self.element(list) == Some(item)).then_some(item)
    }

    /// Whether this is a closed union of fixed-layout classes, stored as a record pointer.
    pub(crate) fn is_record_union(&self, ty: Type) -> bool {
        matches!(ty, Type::RecordUnion(_))
    }

    /// The classes of a record union, in class table order.
    pub(crate) fn record_union_classes(&self, ty: Type) -> Option<Vec<usize>> {
        let Type::RecordUnion(_) = ty else {
            return None;
        };
        Some(
            self.members(ty)?
                .into_iter()
                .map(|member| match member {
                    Type::Class(class) => class,
                    _ => unreachable!("record unions contain only classes"),
                })
                .collect(),
        )
    }

    /// Canonicalizes a union of classes: a class absorbs its subclasses, members
    /// follow class table order, and a single remaining class needs no union.
    fn record_union(&self, classes: &[usize]) -> Type {
        let mut members: Vec<usize> = classes
            .iter()
            .copied()
            .filter(|&class| {
                !classes
                    .iter()
                    .any(|&other| other != class && self.views_as(class, other))
            })
            .collect();
        members.sort_unstable();
        members.dedup();
        match members.as_slice() {
            [class] => Type::Class(*class),
            _ => Type::RecordUnion(
                self.intern(Shape::Union(members.into_iter().map(Type::Class).collect())),
            ),
        }
    }

    /// Whether a value of `source` is always one of the records `target` admits.
    pub(crate) fn record_subtype(&self, source: Type, target: Type) -> bool {
        let classes = |ty| match ty {
            Type::Class(class) => Some(vec![class]),
            _ => self.record_union_classes(ty),
        };
        let (Some(source), Some(target)) = (classes(source), classes(target)) else {
            return false;
        };
        source
            .iter()
            .all(|&class| target.iter().any(|&parent| self.views_as(class, parent)))
    }

    pub(crate) fn members(&self, ty: Type) -> Option<Vec<Type>> {
        let (Type::Union(id) | Type::RecordUnion(id)) = ty else {
            return None;
        };
        match &self.0.borrow().shapes[id] {
            Shape::Union(members) => Some(members.clone()),
            _ => unreachable!("union type identity has a union shape"),
        }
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
            Type::Calendar(crate::ir::CalendarType::Delta) => None,
            Type::Tuple(_) => Some(!self.fields(ty).unwrap().is_empty()),
            Type::Class(id) if self.0.borrow().custom_truth.contains(&id) => None,
            Type::RecordUnion(_) => {
                let custom = self
                    .record_union_classes(ty)
                    .unwrap()
                    .iter()
                    .any(|class| self.0.borrow().custom_truth.contains(class));
                (!custom).then_some(true)
            }
            Type::SimpleNamespace(_) | Type::ModuleSpec(_) => Some(true),
            Type::Class(_)
            | Type::Callable(_)
            | Type::Enum(_)
            | Type::Iterator
            | Type::Cursor(_)
            | Type::CacheState(_)
            | Type::ByteOutput
            | Type::TupleBuffer
            | Type::Exception
            | Type::ImportException
            | Type::TimeoutExpired
            | Type::TextIO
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
            | Type::PathInfo
            | Type::CodecInfo
            | Type::Poll
            | Type::Socket
            | Type::Thread
            | Type::ThreadLock
            | Type::ThreadPool
            | Type::Future(_)
            | Type::Native(_)
            | Type::CodecWriterClass
            | Type::CodecWriter
            | Type::TextOutput
            | Type::Hash
            | Type::Tensor
            | Type::JsonDecoder
            | Type::JsonEncoder
            | Type::ZipFile
            | Type::ZipInfo
            | Type::CsvReader
            | Type::RegexPattern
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

    pub(crate) fn var_tuple_element(&self, ty: Type) -> Option<Type> {
        let Type::VarTuple(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::VarTuple(element) => Some(*element),
            Shape::DisplayTuple(_) => None,
            _ => unreachable!(),
        }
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

    /// Runtime cursors only: a generator is pulled through its own resumable frame.
    pub(crate) fn cursor_element(&self, ty: Type) -> Option<Type> {
        let Type::Cursor(id) = ty else { return None };
        match self.0.borrow().shapes[id] {
            Shape::Cursor(element) => Some(element),
            Shape::Generator(_) => None,
            _ => unreachable!(),
        }
    }

    /// The first-class iterator returned by calling a source generator function.
    pub(crate) fn generator(&self, element: Type) -> Type {
        Type::Cursor(self.intern(Shape::Generator(element)))
    }

    pub(crate) fn generator_element(&self, ty: Type) -> Option<Type> {
        let Type::Cursor(id) = ty else { return None };
        match self.0.borrow().shapes[id] {
            Shape::Generator(element) => Some(element),
            _ => None,
        }
    }

    pub(crate) fn list(&self, element: Type) -> Type {
        if element == Type::Int {
            Type::ListInt
        } else {
            Type::List(self.intern(Shape::List(element)))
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
                    ) || self.payload(field) == Some(Type::Str)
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

    /// The six-field result of urllib.parse.urlparse.
    pub(crate) fn url_parse_result(&self, bytes: bool) -> Type {
        let (origin, field) = if bytes {
            (PARSE_RESULT_BYTES, Type::Bytes)
        } else {
            (PARSE_RESULT, Type::Str)
        };
        self.namedtuple_layout(origin, vec![field; URL_PARSE_FIELDS.len()])
    }

    /// The (url, fragment) result of urllib.parse.urldefrag.
    pub(crate) fn url_defrag_result(&self, bytes: bool) -> Type {
        let (origin, field) = if bytes {
            (DEFRAG_RESULT_BYTES, Type::Bytes)
        } else {
            (DEFRAG_RESULT, Type::Str)
        };
        self.namedtuple_layout(origin, vec![field; URL_DEFRAG_FIELDS.len()])
    }

    pub(crate) fn is_url_split_result(&self, ty: Type) -> bool {
        matches!(
            self.tuple_origin(ty),
            Some(SPLIT_RESULT | SPLIT_RESULT_BYTES)
        )
    }

    pub(crate) fn is_plain_tuple(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(id) if matches!(self.0.borrow().shapes[id], Shape::Tuple(_)))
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

    /// Immutable private storage for the callable and arguments retained by partial.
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

    /// Inspect the synchronous positional signature that a Python frame can call directly.
    pub(crate) fn with_callback_signature<T>(
        &self,
        ty: Type,
        read: impl FnOnce(&[Type], Type) -> T,
    ) -> Option<T> {
        let Type::Callable(id) = ty else { return None };
        let shapes = self.0.borrow();
        let Shape::Callable(params, returns) = &shapes.shapes[id] else {
            return None;
        };
        (!matches!(returns, Type::Coroutine(_))).then(|| read(params, *returns))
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

    pub(crate) fn register_constructor(&self, function: usize, class: usize) {
        self.0
            .borrow_mut()
            .constructor_targets
            .insert(function, class);
    }

    /// Every concrete Python class has one identity across all its type[T] views.
    /// The compilation entry owns each singleton in an ordinary managed global.
    pub(crate) fn reserve_constructor_globals(
        &self,
        globals: &mut Vec<Type>,
        classes: &BTreeMap<usize, Type>,
    ) {
        let mut storage = self.0.borrow_mut();
        for (&class, &ty) in classes {
            storage.constructor_slots.insert(class, globals.len());
            globals.push(ty);
        }
    }

    pub(crate) fn constructor_class(&self, function: usize, ty: Type) -> Option<usize> {
        self.constructor_base(ty)?;
        Some(self.0.borrow().constructor_targets[&function])
    }

    pub(crate) fn constructor_slot(&self, function: usize, ty: Type) -> Option<(usize, usize)> {
        let class = self.constructor_class(function, ty)?;
        let storage = self.0.borrow();
        Some((storage.constructor_slots[&class], class))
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

    pub(crate) fn signature(&self, ty: Type) -> Option<(Vec<Type>, Type)> {
        let Type::Callable(id) = ty else { return None };
        match &self.0.borrow().shapes[id] {
            Shape::Callable(params, returns) => Some((params.clone(), *returns)),
            Shape::RecordConstructor(base, params) => Some((params.clone(), Type::Class(*base))),
            Shape::IndexCallable(callable)
            | Shape::SourceMethod(callable, ..)
            | Shape::DeclaredCache(callable, _) => self.signature(*callable),
            Shape::CachedCallable(c) => self.signature(c.callable),
            Shape::DispatchCallable(d) => self.signature(d.callable),
            Shape::PartialCallable(p) => self.signature(p.callable),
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
    pub(crate) fn default_list_dict(&self, key: Type, value: Type) -> Type {
        debug_assert!(self.element(value).is_some());
        Type::Dict(self.intern(Shape::DefaultListDict(key, value)))
    }

    pub(crate) fn is_default_list_dict(&self, ty: Type) -> bool {
        matches!(ty, Type::Dict(id) if matches!(self.0.borrow().shapes[id], Shape::DefaultListDict(..)))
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
        if fields
            .iter()
            .all(|&ty| ty == Type::None || self.payload(ty).unwrap_or(ty) == payload)
        {
            return Some(self.optional(payload));
        }
        // Instances of different classes share the record pointer of their union.
        let mut nullable = false;
        let mut records = Vec::with_capacity(fields.len());
        for &ty in fields {
            let record = match self.payload(ty) {
                Some(payload) => {
                    nullable = true;
                    payload
                }
                None if ty == Type::None => {
                    nullable = true;
                    continue;
                }
                None => ty,
            };
            if !matches!(record, Type::Class(_) | Type::RecordUnion(_)) {
                return None;
            }
            records.push(record);
        }
        let joined = self.union(&records)?;
        matches!(joined, Type::Class(_) | Type::RecordUnion(_)).then(|| {
            if nullable {
                self.optional(joined)
            } else {
                joined
            }
        })
    }

    /// The element contract for an ordinary container or mapping view.
    pub(crate) fn iteration_element(&self, ty: Type, items: bool) -> Option<Type> {
        self.indexed_element(ty)
            .or_else(|| self.var_tuple_element(ty))
            .or_else(|| self.readable_set_element(ty))
            .or((ty == Type::Str).then_some(Type::Str))
            .or((ty == Type::Bytes).then_some(Type::Int))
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
            Shape::FrozenSet(_) => None,
            _ => unreachable!("set type identity has a set shape"),
        }
    }

    /// `frozenset[T]`. Strings keep their dedicated immutable set.
    pub(crate) fn frozen_set(&self, element: Type) -> Type {
        if element == Type::Str {
            Type::FrozenStrings
        } else {
            Type::Set(self.intern(Shape::FrozenSet(element)))
        }
    }

    /// The member type of any `frozenset[T]`.
    pub(crate) fn frozen_set_element(&self, ty: Type) -> Option<Type> {
        match ty {
            Type::FrozenStrings => Some(Type::Str),
            Type::Set(id) => match self.0.borrow().shapes[id] {
                Shape::FrozenSet(element) => Some(element),
                _ => None,
            },
            _ => None,
        }
    }

    /// CPython's class name for a set value of either kind.
    pub(crate) fn set_name(&self, ty: Type) -> &'static str {
        if self.frozen_set_element(ty).is_some() {
            "frozenset"
        } else {
            "set"
        }
    }

    /// The member type of a `set[T]` or a `frozenset[T]`: what set algebra reads.
    pub(crate) fn any_set_element(&self, ty: Type) -> Option<Type> {
        self.set_element(ty)
            .or_else(|| self.frozen_set_element(ty))
    }

    /// Two set handles need Python's element protocol when either key layout is opaque.
    pub(crate) fn sets_with_object_keys(&self, left: Type, right: Type) -> bool {
        matches!(
            (self.set_element(left), self.set_element(right)),
            (Some(Type::PythonObject), Some(_)) | (Some(_), Some(Type::PythonObject))
        )
    }

    /// Element type for membership and iteration, including immutable set views.
    pub(crate) fn readable_set_element(&self, ty: Type) -> Option<Type> {
        match ty {
            Type::StringKeys => Some(Type::Str),
            _ => self.any_set_element(ty),
        }
    }

    pub(crate) fn optional(&self, element: Type) -> Type {
        if matches!(element, Type::None | Type::Optional(_) | Type::Dyn) {
            // None is already a value of the universal word.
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

    pub(crate) fn mapping(&self, ty: Type) -> Option<(Type, Type)> {
        let Type::Dict(id) = ty else {
            return None;
        };
        match self.0.borrow().shapes[id] {
            Shape::Counter(key) => Some((key, Type::Int)),
            Shape::DispatchRegistry(target) => Some((Type::Str, target)),
            Shape::Dict(key, value)
            | Shape::OrderedDict(key, value)
            | Shape::DefaultListDict(key, value) => Some((key, value)),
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
                | Type::TextIO
                | Type::StringIO
                | Type::HandlerLock
                | Type::BytesIO
                | Type::BinaryIO
                | Type::CsvReader
                | Type::ZipFile
                | Type::Socket
                | Type::Thread
                | Type::ThreadLock
                | Type::ThreadPool
                | Type::Future(_)
                | Type::Native(_)
                | Type::Popen(..)
                | Type::ActivePopen
                | Type::AsyncProcess(_)
                | Type::DirectoryContext(_)
                | Type::Context
                | Type::ContextToken(_)
                | Type::GeneratorContext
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

    /// Whether any stored part of this operand requires a live Python handle.
    pub(crate) fn stores_python_object(&self, ty: Type) -> bool {
        let mut pending = vec![ty];
        let mut visited = std::collections::HashSet::new();
        while let Some(ty) = pending.pop() {
            if ty == Type::PythonObject {
                return true;
            }
            if visited.insert(ty) {
                pending.extend(self.children(ty));
            }
        }
        false
    }

    /// Enumerates stored types for the class-field acyclicity check.
    pub(crate) fn children(&self, ty: Type) -> Vec<Type> {
        if let Type::ForwardRef(id) | Type::AnnotationValue(id) | Type::CmpKey(id, _) = ty {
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
        if let Type::ChainMap(id) | Type::SimpleNamespace(id) = ty {
            return vec![Type::Dict(id)];
        }
        if let Some(element) = self
            .element(ty)
            .or_else(|| self.payload(ty))
            .or_else(|| self.set_element(ty))
            .or_else(|| match ty {
                Type::Set(_) => self.frozen_set_element(ty),
                _ => None,
            })
            .or_else(|| self.deque_element(ty))
            .or_else(|| self.cursor_element(ty))
            .or_else(|| self.generator_element(ty))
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
            | Type::List(id)
            | Type::Cursor(id)
            | Type::VarTuple(id)
            | Type::Tuple(id)
            | Type::Callable(id)
            | Type::ContextVar(id)
            | Type::ContextToken(id)
            | Type::Dict(id)
            | Type::ChainMap(id)
            | Type::Deque(id)
            | Type::Set(id)
            | Type::Optional(id)
            | Type::RecordUnion(id)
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
            Shape::IndexCallable(callable)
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
            Shape::Cursor(element) | Shape::Generator(element) => {
                self.write_str("Iterator[")?;
                self.write_type(*element)?;
            }
            Shape::List(element) | Shape::Set(element) => {
                self.write_str(if matches!(shape, Shape::List(_)) {
                    "list["
                } else {
                    "set["
                })?;
                self.write_type(*element)?;
            }
            Shape::FrozenSet(element) => {
                self.write_str("frozenset[")?;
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
            | Shape::DefaultListDict(key, value) => {
                self.write_str(match shape {
                    _ if matches!(ty, Type::ChainMap(_)) => "ChainMap[",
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn class_ids_number_storage_subtrees_contiguously() {
        let types = Types::default();
        // An unnumbered table falls back to table order, leaving zero for non-classes.
        assert_eq!((types.class_id(0), types.class_id(3)), (1, 4));
        // 0: Shape; 1: Square(Shape); 2: Round(Shape); 3: Circle(Round);
        // 4: Named, a method-only mixin; 5: Badge(Round, Named); 6: Other.
        let storage = [None, Some(0), Some(0), Some(2), None, Some(2), None];
        let ancestors = vec![
            vec![],
            vec![0],
            vec![0],
            vec![2, 0],
            vec![],
            vec![2, 0, 4],
            vec![],
        ];
        types.set_class_hierarchy(&storage, ancestors.clone(), ancestors);
        let ids: Vec<u32> = (0..7).map(|class| types.class_id(class)).collect();
        // Preorder with children in declaration order: Shape, Square, Round, Circle, Badge.
        assert_eq!(ids, [1, 2, 3, 4, 6, 5, 7]);
        let types = &types;
        let subclasses =
            |parent: usize| (0..7).filter(move |&child| types.is_subclass(child, parent));
        assert_eq!(types.class_id_ranges(subclasses(0)), [(1, 6)]);
        assert_eq!(types.class_id_ranges(subclasses(2)), [(3, 6)]);
        assert_eq!(types.class_id_ranges(subclasses(3)), [(4, 5)]);
        // The mixin's instances are its own range and the storage subtree of its heir.
        assert_eq!(types.class_id_ranges(subclasses(4)), [(5, 7)]);
        assert_eq!(types.class_id_ranges([1, 3, 6]), [(2, 3), (4, 5), (7, 8)]);
        assert!(types.class_id_ranges([]).is_empty());
        assert!(types.is_subclass(5, 4) && !types.is_subclass(3, 4) && !types.is_subclass(0, 2));
    }

    #[test]
    fn unions_of_classes_are_canonical_record_pointers() {
        let types = Types::default();
        // 0: Shape; 1: Square(Shape); 2: Tag; 3: Label;
        // 4: Tagged(Shape, Tag), which appends Tag's fields to Shape's layout.
        types.set_class_hierarchy(
            &[None, Some(0), None, None, Some(0)],
            vec![vec![], vec![0], vec![], vec![], vec![0, 2]],
            vec![vec![], vec![0], vec![], vec![], vec![0]],
        );
        let class = Type::Class;
        let pair = types.union(&[class(2), class(0)]).unwrap();
        assert!(types.is_record_union(pair));
        assert_eq!(types.record_union_classes(pair), Some(vec![0, 2]));
        // Member order and repetition do not change the type.
        assert_eq!(types.union(&[class(0), class(2), class(0)]), Some(pair));
        // A base class absorbs its subclasses.
        assert_eq!(types.union(&[class(1), class(0)]), Some(class(0)));
        assert_eq!(types.union(&[class(1), class(2), class(0)]), Some(pair));
        // None selects the nullable form of the same union, and unions flatten.
        let nullable = types.union(&[class(0), Type::None, class(2)]).unwrap();
        assert_eq!(types.payload(nullable), Some(pair));
        let triple = types.union(&[pair, class(3)]).unwrap();
        assert_eq!(types.record_union_classes(triple), Some(vec![0, 2, 3]));
        assert_eq!(
            types.union(&[nullable, class(3)]),
            Some(types.optional(triple))
        );
        assert!(types.record_subtype(class(1), pair));
        assert!(types.record_subtype(pair, triple));
        assert!(!types.record_subtype(triple, pair));
        assert!(!types.record_subtype(class(3), pair));
        assert_eq!(
            types.join(class(2), class(3)),
            types.union(&[class(3), class(2)])
        );
        assert_eq!(types.truthiness(pair), Some(true));
        // A class is absorbed only by a base whose layout it extends.
        assert_eq!(types.union(&[class(4), class(0)]), Some(class(0)));
        let separate = types.union(&[class(4), class(2)]).unwrap();
        assert_eq!(types.record_union_classes(separate), Some(vec![2, 4]));
        assert!(types.is_subclass(4, 2) && !types.views_as(4, 2) && types.views_as(4, 0));
        assert!(!types.record_subtype(class(4), class(2)));
        assert!(types.record_subtype(class(4), pair));
        // An annotation naming Tag admits Tagged as a member of its own.
        assert_eq!(types.declared_class(2), separate);
        assert_eq!(types.declared_class(0), class(0));
        // Other member kinds keep their tagged or rejected forms.
        assert_eq!(types.union(&[class(0), Type::Int]), None);
        assert_eq!(types.union(&[pair, Type::Str]), None);
        assert!(matches!(
            types.union(&[class(0), Type::Exception]),
            Some(Type::Union(_))
        ));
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
