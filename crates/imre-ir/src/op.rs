use crate::{Class, Func, Keywords, Symbol};

// Parameter and constant identities are logical. Even arbitrarily long integer
// literals need just one symbol, regardless of storage and overflow policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Op {
    Param,
    None,
    Bool(bool),
    Int(Symbol),
    Float(Symbol),
    Imaginary(Symbol),
    Str(Symbol),
    Bytes(crate::Blob),
    /// Convert one expression before evaluating the next one.
    Format(Presentation),
    /// The observed template and positional arity must survive later edits.
    CheckPattern(crate::PatternId),
    /// One numeric conversion or a width/precision adjustment of text.
    Render(crate::RenderId),
    /// Implicit method binding starts at the type and never consults
    /// the instance namespace. The invocation remains an ordinary Call.
    Special(Protocol),
    /// Proof obligation for the selected operator order. Erased after
    /// rechecking against the converged class hierarchy and slot facts.
    CheckDispatch(crate::OperatorOrder),
    /// Construct the terminal TypeError after all methods declined.
    OperandError(crate::Operator),
    /// Select a raw accessor after proving data-descriptor precedence.
    /// The caller supplies the instance as an explicit argument.
    Getter(Symbol),
    Setter(Symbol),
    Deleter(Symbol),
    /// Validate the result of an implicit method after the call.
    Require(Contract),
    /// A single already-evaluated component of standard output.
    Output,
    JoinText,
    Function(Func),
    /// Internal lexical references are SSA values. Reading one is a
    /// separate memory operation. Capturing an empty cell is legal.
    Cell(Symbol),
    Capture(Symbol),
    ReadCell,
    StoreCell,
    DeleteCell,
    Class(Class),
    Builtin(Builtin),
    Import(Symbol),
    /// Conditional submodule import for a missing package member.
    ImportChild(Symbol),
    /// Copy module exports after initialization, at the original statement.
    ImportAll,
    /// Import a member. A missing binding has import-specific diagnostics.
    From(Symbol),
    Unbound(Symbol),
    ReadLocal(Symbol),
    /// A required mapping entry (e.g. del x in a class body). A
    /// missing value raises NameError even inside a function.
    ReadName(Symbol),
    /// Resolve a private module binding against its builtin default
    /// without publishing a name to the module namespace.
    Fallback,
    /// Optional operand supplies the outer namespace binding in case
    /// this module does not currently define the name.
    LoadGlobal(Symbol),
    StoreGlobal(Symbol),
    DeleteGlobal(Symbol),
    Get(Symbol),
    Set(Symbol),
    Delete(Symbol),
    Unary(Unary),
    Binary(Binary),
    Augment(Binary),
    Compare(Compare),
    /// Compare abs(complex) to a real threshold, preserving all
    /// exceptional and rounding behavior of the materialized operation.
    Magnitude(Compare),
    Truth,
    /// Exact type test. It never runs an instance check hook.
    IsUnbound,
    IsFunction(Func),
    IsRecord(Class),
    IsBuiltin(Builtin),
    /// Pure inclusive test for a nonnegative integer within a finite domain.
    FitsIndex(u32),
    Call,
    CallNamed(Keywords),
    /// Evaluate an exact native producer as its single-use iterator.
    /// Setup and validation stay at the original call's unwind point.
    Pull(Option<Keywords>),
    List,
    /// Empty builder for a single iterable. The operand may supply
    /// a capacity estimate only. Every actual append remains explicit.
    ListBuilder,
    Tuple,
    SetLiteral,
    Dict,
    Index,
    SetIndex,
    DeleteIndex,
    Unpack(u32),
    Project(u32),
    Iter,
    /// Capture a callback, a truth-converted strict flag and one or more
    /// cursors. Each full row invokes the indicated ordinary SSA function.
    Map(Func),
    Advance,
    /// Drive an iterator on behalf of a delegating generator. Unlike a
    /// loop step, an exhausted delegation transports a completion value.
    Delegate(Resume),
    /// Close the delegated iterator if supported. Its return is ignored.
    CloseDelegate,
    Ready,
    Completion,
    Item,
    /// Read the pending exception at a handler entry.
    Exception,
    /// Traceback of a currently handled error. Can be erased if only
    /// presence and class are observable.
    Traceback,
    /// A handler consumed this exception. Drop references retained solely
    /// by its traceback, including privately owned suspended frames.
    EndHandler,
    /// Dynamic bare raise outside a lexical handler. Resolve the inherited
    /// exception, or synthesize RuntimeError if there is none.
    ActiveError,
    /// Evaluate an except clause against the current exception.
    Handles,
    /// Read the incoming value on a generator resume edge.
    Sent,
    /// A reachable source construct without native semantics is a diagnostic.
    Unsupported(Symbol),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Resume {
    Send,
    Throw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Presentation {
    Default,
    Str,
    Repr,
    Ascii,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Builtin {
    Error(crate::ErrorClass),
    Print,
    Sorted,
    Compile,
    Open,
    Property,
    StaticMethod,
    ClassMethod,
    Object,
    Ellipsis,
    NotImplemented,
    Range,
    Len,
    Int,
    Bool,
    Float,
    Complex,
    Str,
    Bytes,
    Repr,
    Ascii,
    Abs,
    Min,
    Max,
    Pow,
    Divmod,
    Hash,
    List,
    Tuple,
    Slice,
    Set,
    Dict,
    Enumerate,
    Zip,
    Map,
    Sum,
    All,
    Any,
    Iter,
    Next,
    GetAttr,
    SetAttr,
    HasAttr,
    DelAttr,
    Id,
    Type,
    IsInstance,
    IsSubclass,
    Argv,
    SysException,
    Time,
    PerfCounter,
    Monotonic,
    Factorial,
    Math(crate::native::Math),
    Seed,
    Random,
    RandRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Binary {
    Add,
    Sub,
    Mul,
    MatMul,
    TrueDiv,
    FloorDiv,
    Rem,
    Pow,
    And,
    Or,
    Xor,
    Shl,
    Shr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Unary {
    Pos,
    Neg,
    Invert,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Is,
    IsNot,
    In,
    NotIn,
}

impl Builtin {
    pub fn named(name: &str) -> Option<Builtin> {
        use Builtin::*;
        Some(match name {
            "print" => Print,
            "sorted" => Sorted,
            "compile" => Compile,
            "open" => Open,
            "object" => Object,
            "property" => Property,
            "staticmethod" => StaticMethod,
            "classmethod" => ClassMethod,
            "Ellipsis" => Ellipsis,
            "NotImplemented" => NotImplemented,
            "range" => Range,
            "len" => Len,
            "int" => Int,
            "bool" => Bool,
            "float" => Float,
            "complex" => Complex,
            "str" => Str,
            "bytes" => Bytes,
            "repr" => Repr,
            "ascii" => Ascii,
            "abs" => Abs,
            "min" => Min,
            "max" => Max,
            "pow" => Pow,
            "divmod" => Divmod,
            "hash" => Hash,
            "list" => List,
            "tuple" => Tuple,
            "slice" => Slice,
            "set" => Set,
            "dict" => Dict,
            "enumerate" => Enumerate,
            "zip" => Zip,
            "map" => Map,
            "sum" => Sum,
            "all" => All,
            "any" => Any,
            "iter" => Iter,
            "next" => Next,
            "getattr" => GetAttr,
            "setattr" => SetAttr,
            "hasattr" => HasAttr,
            "delattr" => DelAttr,
            "id" => Id,
            "type" => Type,
            "isinstance" => IsInstance,
            "issubclass" => IsSubclass,
            _ => Error(crate::ErrorClass::named(name).filter(|e| e.module() == "builtins")?),
        })
    }

    /// Callable constructors that are themselves class objects. Other
    /// functions, including repr and len, are invalid classinfo targets.
    pub fn class_name(self) -> Option<&'static str> {
        use Builtin::*;
        Some(match self {
            Error(e) => e.name(),
            Object => "object",
            Property => "property",
            StaticMethod => "staticmethod",
            ClassMethod => "classmethod",
            Type => "type",
            Bool => "bool",
            Int => "int",
            Float => "float",
            Complex => "complex",
            Str => "str",
            Bytes => "bytes",
            Range => "range",
            List => "list",
            Tuple => "tuple",
            Slice => "slice",
            Set => "set",
            Dict => "dict",
            Enumerate => "enumerate",
            Zip => "zip",
            Map => "map",
            _ => return None,
        })
    }

    /// Bind the signatures of the iterator consumers. Check the full
    /// syntactic call before expansion. Arguments must still be evaluated
    /// before an invalid call raises. Other families bind independently.
    pub fn bind_consumer(
        self,
        p: &crate::Program,
        count: usize,
        keys: &[Symbol],
    ) -> Result<(), String> {
        match self {
            Self::Math(op) => op.bind(count, keys)?,
            Self::Min | Self::Max => {
                crate::native::Extremum::bind(p, self, count, keys)?;
            }
            Self::Map => {
                if keys.len() > 1 {
                    return Err(format!(
                        "map() takes at most 1 keyword argument ({} given)",
                        keys.len()
                    ));
                }
                if let Some(&k) = keys.first()
                    && p.name(k) != "strict"
                {
                    return Err(format!(
                        "map() got an unexpected keyword argument '{}'",
                        p.name(k)
                    ));
                }
                if count < keys.len() + 2 {
                    return Err("map() must have at least two arguments.".into());
                }
            }
            Self::Sum => {
                if count > 2 {
                    return Err(format!("sum() takes at most 2 arguments ({count} given)"));
                }
                if count == keys.len() {
                    return Err("sum() takes at least 1 positional argument (0 given)".into());
                }
                if let Some(&k) = keys.first()
                    && p.name(k) != "start"
                {
                    return Err(format!(
                        "sum() got an unexpected keyword argument '{}'",
                        p.name(k)
                    ));
                }
            }
            Self::Any | Self::All => {
                let name = if self == Self::All { "all" } else { "any" };
                if !keys.is_empty() {
                    return Err(format!("{name}() takes no keyword arguments"));
                }
                if count != 1 {
                    return Err(format!(
                        "{name}() takes exactly one argument ({count} given)"
                    ));
                }
            }
            _ => (),
        }
        Ok(())
    }

    /// Called only for module objects without a Python implementation
    /// in the source graph. Explicit project modules retain precedence.
    pub fn exported(module: &str, name: &str) -> Option<Self> {
        use Builtin::*;
        Some(match (module, name) {
            ("builtins", name) => return Self::named(name),
            ("sys", "exception") => SysException,
            ("_io", "open") => Open,
            ("_io", "UnsupportedOperation") => Error(crate::ErrorClass::UnsupportedOperation),
            ("_io", "BlockingIOError") => Error(crate::ErrorClass::BlockingIOError),
            ("time", "time") => Time,
            ("time", "perf_counter") => PerfCounter,
            ("time", "monotonic") => Monotonic,
            ("math", "factorial") => Factorial,
            ("math", name) => Math(crate::native::Math::named(name)?),
            ("random", "seed") => Seed,
            ("random", "random") => Random,
            ("random", "randrange") => RandRange,
            _ => return None,
        })
    }
}

impl Op {
    // Avoid embedding a second discriminant and a padded u32 in
    // every instruction. Logical guard tags live at the API boundary.
    pub const fn matches(tag: Alternative) -> Self {
        match tag {
            Alternative::Unbound => Self::IsUnbound,
            Alternative::Function(f) => Self::IsFunction(f),
            Alternative::Record(c) => Self::IsRecord(c),
            Alternative::Builtin(b) => Self::IsBuiltin(b),
        }
    }

    pub const fn tested(self) -> Option<Alternative> {
        Some(match self {
            Self::IsUnbound => Alternative::Unbound,
            Self::IsFunction(f) => Alternative::Function(f),
            Self::IsRecord(c) => Alternative::Record(c),
            Self::IsBuiltin(b) => Alternative::Builtin(b),
            _ => return None,
        })
    }

    /// Includes implicit calls that may become explicit after dispatch.
    pub const fn can_observe_context(self) -> bool {
        matches!(
            self,
            Self::Call
                | Self::Advance
                | Self::Delegate(_)
                | Self::CloseDelegate
                | Self::Get(_)
                | Self::Set(_)
                | Self::Delete(_)
                | Self::SetIndex
                | Self::CallNamed(_)
                | Self::Pull(_)
                | Self::Import(_)
                | Self::ImportChild(_)
                | Self::Truth
                | Self::Format(_)
                | Self::Unary(_)
                | Self::Binary(_)
                | Self::Augment(_)
                | Self::Compare(
                    crate::Compare::Lt
                        | crate::Compare::Le
                        | crate::Compare::Gt
                        | crate::Compare::Ge
                        | crate::Compare::Eq
                        | crate::Compare::Ne
                        | crate::Compare::In
                        | crate::Compare::NotIn
                )
        )
    }

    /// Potential language failure prior to any proof. Allocation failures
    /// for internal compiler metadata are outside the program's semantics.
    pub const fn fallible(self) -> bool {
        use Op::*;
        !matches!(
            self,
            Param
                | None
                | Bool(_)
                | Int(_)
                | Float(_)
                | Imaginary(_)
                | Str(_)
                | Bytes(_)
                | Function(_)
                | Capture(_)
                | Cell(_)
                | StoreCell
                | Builtin(_)
                | Unbound(_)
                | Fallback
                | IsUnbound
                | IsFunction(_)
                | IsRecord(_)
                | IsBuiltin(_)
                | FitsIndex(_)
                | Ready
                | Completion
                | Item
                | Exception
                | ActiveError
                | Traceback
                | EndHandler
                | CheckPattern(_)
                | CheckDispatch(_)
                | OperandError(_)
                | Sent
                | Compare(crate::Compare::Is | crate::Compare::IsNot)
        )
    }

    pub fn accepts(self, arity: usize) -> bool {
        use Op::*;
        match self {
            Param | None | Bool(_) | Int(_) | Float(_) | Imaginary(_) | Str(_) | Bytes(_)
            | Import(_) | ImportChild(_) | Builtin(_) | Unbound(_) | DeleteGlobal(_) | Sent
            | Exception | ActiveError | Unsupported(_) | Cell(_) | Capture(_) => arity == 0,
            Special(Protocol::Rich(c)) if c.reflected().is_none() => false,
            CheckDispatch(crate::OperatorOrder { op, .. }) | OperandError(op) => {
                arity == 2 && crate::Operator::from_op(op.operation()).is_some()
            }
            EndHandler | Traceback | IsUnbound | IsFunction(_) | IsRecord(_) | IsBuiltin(_)
            | FitsIndex(_) | Format(_) | Render(_) | Special(_) | Getter(_) | Setter(_)
            | Deleter(_) | Require(_) | Output | ListBuilder | ReadLocal(_) | ReadName(_)
            | StoreGlobal(_) | Get(_) | From(_) | ImportAll | Delete(_) | Unary(_) | Truth
            | Unpack(_) | Iter | Advance | Ready | Item | Completion | CloseDelegate
            | Project(_) | ReadCell | DeleteCell => arity == 1,
            CheckPattern(_) | Delegate(_) | Handles | Fallback | Set(_) | Binary(_)
            | Augment(_) | Compare(_) | Magnitude(_) | Index | DeleteIndex | StoreCell => {
                arity == 2
            }
            LoadGlobal(_) => arity <= 1,
            SetIndex => arity == 3,
            Map(_) => arity >= 3,
            Call | CallNamed(_) | Pull(_) => arity >= 1,
            Dict => arity.is_multiple_of(2),
            JoinText | Tuple | List | SetLiteral | Function(_) | Class(_) => true,
        }
    }

    pub fn cell(self) -> Option<Symbol> {
        match self {
            Op::Cell(n) | Op::Capture(n) => Some(n),
            _ => None,
        }
    }

    pub fn symbol(self) -> Option<Symbol> {
        use Op::*;
        match self {
            Int(n) | Float(n) | Imaginary(n) | Str(n) | Unbound(n) | ReadLocal(n) | ReadName(n)
            | LoadGlobal(n) | Import(n) | StoreGlobal(n) | DeleteGlobal(n) | Get(n) | Getter(n)
            | Setter(n) | Deleter(n) | From(n) | ImportChild(n) | Set(n) | Delete(n)
            | Unsupported(n) | Cell(n) | Capture(n) => Some(n),
            _ => Option::None,
        }
    }
}

/// Independent property capabilities. A setter and a getter can have
/// different signatures, source definitions and closure environments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Accessor {
    Get,
    Set,
    Delete,
}

impl Accessor {
    pub const ALL: [Self; 3] = [Self::Get, Self::Set, Self::Delete];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn field(self) -> &'static str {
        match self {
            Self::Get => "fget",
            Self::Set => "fset",
            Self::Delete => "fdel",
        }
    }

    pub fn editor(self) -> &'static str {
        match self {
            Self::Get => "getter",
            Self::Set => "setter",
            Self::Delete => "deleter",
        }
    }

    /// Encode the projection in the opcode. A second payload would
    /// widen every instruction, including unrelated scalar operations.
    pub fn select(self, n: Symbol) -> Op {
        match self {
            Self::Get => Op::Getter(n),
            Self::Set => Op::Setter(n),
            Self::Delete => Op::Deleter(n),
        }
    }

    pub fn selected(op: Op) -> Option<(Symbol, Self)> {
        match op {
            Op::Getter(n) => Some((n, Self::Get)),
            Op::Setter(n) => Some((n, Self::Set)),
            Op::Deleter(n) => Some((n, Self::Delete)),
            _ => None,
        }
    }

    pub fn operation(self, n: Symbol) -> Op {
        match self {
            Self::Get => Op::Get(n),
            Self::Set => Op::Set(n),
            Self::Delete => Op::Delete(n),
        }
    }

    pub fn from_op(op: Op) -> Option<(Symbol, Self)> {
        match op {
            Op::Get(n) => Some((n, Self::Get)),
            Op::Set(n) => Some((n, Self::Set)),
            Op::Delete(n) => Some((n, Self::Delete)),
            _ => None,
        }
    }
}

/// Arguments of the built-in slice constructor, in start/stop/step
/// order. Subscription syntax evaluates the same three raw values.
/// Index conversion is intentionally deferred to the consumer.
pub fn slice_fields<T>(args: &[T]) -> Option<[Option<&T>; 3]> {
    Some(match args {
        [stop] => [None, Some(stop), None],
        [start, stop] => [Some(start), Some(stop), None],
        [start, stop, step] => [Some(start), Some(stop), Some(step)],
        _ => return None,
    })
}

/// Implicit lookup is an ordered choice of hooks. Different signatures
/// use distinct operations, even when the called function is shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Protocol {
    Positive,
    Negative,
    Invert,
    Forward(Binary),
    Reflected(Binary),
    InPlace(Binary),
    Rich(Compare),
    Enter,
    Exit,
    Str,
    DefaultStr,
    Repr,
    Format,
    Length,
    Bool,
    TruthLength,
}
impl Protocol {
    pub fn members(self) -> &'static [&'static str] {
        match self {
            Self::Positive => &["__pos__"],
            Self::Negative => &["__neg__"],
            Self::Invert => &["__invert__"],
            Self::Forward(b) => b.slot().1,
            Self::Reflected(b) => b.slot().2,
            Self::InPlace(b) => b.slot().3,
            Self::Rich(c) => c.rich_slot().1,
            Self::Enter => &["__enter__"],
            Self::Exit => &["__exit__"],
            Self::Str | Self::DefaultStr => &["__str__", "__repr__"],
            Self::Repr => &["__repr__"],
            Self::Format => &["__format__"],
            Self::Length | Self::TruthLength => &["__len__"],
            Self::Bool => &["__bool__"],
        }
    }
    /// This fallback has a different signature or result requirement
    /// from the operation which precedes it. Recheck absence after edits.
    pub fn prerequisite(self) -> Option<&'static str> {
        match self {
            Self::DefaultStr => Some("__format__"),
            Self::TruthLength => Some("__bool__"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Contract {
    Delimiter { end: bool },
    Text(Presentation),
    Length,
    Bool,
}

/// Observable identities in a closed set of native alternatives.
/// The test has no Python calls or user-defined equality semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Alternative {
    Unbound,
    /// The lexical function, independent of a specialized implementation.
    Function(Func),
    Record(Class),
    Builtin(Builtin),
}
