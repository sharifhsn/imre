//! The representation-independent program. No parser, type checker, runtime
//! layout or LLVM dependencies belong in this crate.
#![forbid(unsafe_code)]

mod body;
mod components;
pub use components::components;
mod catalog;
pub use catalog::*;
mod diagnostics;
pub use diagnostics::Diagnostics;
mod errors;
pub use errors::ErrorClass;
mod graph;
mod names;
pub mod native;
mod op;
mod operators;
pub use operators::*;
mod policy;
mod suspension;
pub use suspension::Suspension;
mod verify;
mod versions;

pub use body::*;
pub use graph::*;
pub use names::*;
pub use op::*;
pub use policy::*;
pub use verify::*;
pub use versions::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    /// Half-open byte offsets in the UTF-8 source owned by the function.
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }
    pub fn range(self) -> std::ops::Range<usize> {
        self.start as usize..self.end as usize
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub file: File,
    pub span: Span,
    pub message: String,
}

impl Problem {
    pub fn new(file: File, span: Span, message: impl Into<String>) -> Self {
        Self {
            file,
            span,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Source {
    pub name: String,
    pub text: std::sync::Arc<str>,
}

impl Source {
    /// Compute user-visible columns only for diagnostics, never on the hot path.
    pub fn position(&self, at: u32) -> (usize, usize) {
        let prefix = &self.text[..self.text.floor_char_boundary(at as usize)];
        let line = 1 + prefix.bytes().filter(|b| *b == b'\n').count();
        let col = prefix
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count()
            + 1;
        (line, col)
    }
}

/// Declaration order, also the monotone order required by a legal signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ParamMode {
    PositionalOnly,
    PositionalOrKeyword,
    Varargs,
    KeywordOnly,
    Kwargs,
}
impl ParamMode {
    pub fn positional(self) -> bool {
        matches!(self, Self::PositionalOnly | Self::PositionalOrKeyword)
    }
    pub fn keyword(self) -> bool {
        matches!(self, Self::PositionalOrKeyword | Self::KeywordOnly)
    }
    pub fn packed(self) -> bool {
        matches!(self, Self::Varargs | Self::Kwargs)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: Symbol,
    pub mode: ParamMode,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub file: File,
    pub name: Symbol,
    pub params: Vec<Param>,
    pub defaults: Vec<Symbol>,
    /// The cells following the evaluated defaults on each Function
    /// instruction. Versions share this lexical interface.
    pub captures: Vec<Symbol>,
    pub body: std::sync::Arc<Body>,
}

impl Function {
    pub fn unused_pack(&self, v: Value) -> bool {
        self.params
            .iter()
            .zip(self.body.params(Body::ENTRY))
            .any(|(p, &formal)| formal == v && p.mode.packed())
            && !self.body.reads(v)
    }
}

pub use imre_ast_schema as syntax;

/// A native provider can publish ordinary nominal classes while retaining
/// its own instantiation and instance layout contract. Names alone never
/// authorize a native operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeClass {
    Syntax(syntax::Kind),
}

impl NativeClass {
    pub fn module(self) -> &'static str {
        match self {
            Self::Syntax(_) => "ast",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClassDef {
    pub file: File,
    pub native: Option<NativeClass>,
    pub name: Symbol,
    pub qualname: Symbol,
    /// The operands of Op::Class begin with the evaluated bases in
    /// declaration order. Each remaining operand is the final binding of
    /// one member. Runtime identity and dispatch are solved after linking.
    pub base_count: usize,
    pub members: Vec<Symbol>,
}

/// A Python source (or an empty namespace package) has one initializer.
/// Its globals are keyed by file, independent of the importing scope.
#[derive(Debug, Clone, Copy)]
pub struct Module {
    pub file: File,
    pub init: Func,
    pub package: bool,
    /// Publish the child on the parent after the first successful import.
    pub parent: Option<(File, Symbol)>,
}

/// Evidence for specializing a format operation. Only a tuple supplies
/// multiple positional arguments. Recheck the source and shape after the
/// inserted implicit calls have expanded and effects have stabilized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interpolation {
    pub literal: Symbol,
    pub input: FormatInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatInput {
    Tuple(u32),
    Single,
    Dict,
    Sequence,
    NonMapping,
}

/// Parsed fields live in a side table. Keep large widths out of the
/// instruction stream and user-provided strings out of native printf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderSpec {
    pub code: char,
    pub alternate: bool,
    pub zero: bool,
    pub left: bool,
    pub plus: bool,
    pub blank: bool,
    pub width: u32,
    pub precision: Option<u32>,
}

#[derive(Debug, Default, Clone)]
pub struct Program {
    pub names: Names,
    pub bytes: BinaryLiterals,
    pub catalog: Catalog,
    pub files: Vec<Source>,
    pub modules: std::collections::BTreeMap<Symbol, Module>,
    /// Real source targets discovered only through deferred execution.
    /// Reaching any such import requires expanding this graph and solving
    /// again before a physical plan can be produced.
    pub deferred: std::collections::BTreeSet<Symbol>,
    /// Source modules requested by a wildcard. Some records an ordered
    /// declaration candidate. None still needs an absence proof.
    pub star_sources: std::collections::BTreeMap<File, Option<Box<[Symbol]>>>,
    pub functions: Vec<Function>,
    /// Initial docstrings of lexical definitions and module initializers.
    /// Optimizer-created versions inherit the original metadata.
    pub docstrings: std::collections::BTreeMap<Func, Symbol>,
    pub versions: Versions,
    pub classes: Vec<ClassDef>,
    /// Keyword names in source order, following all positional arguments.
    pub keywords: Vec<Vec<Symbol>>,
    pub patterns: Vec<Interpolation>,
    pub formats: Vec<RenderSpec>,
}

impl Program {
    pub const ENTRY: Func = Func::new(0);

    pub fn function(&self, f: Func) -> &Function {
        &self.functions[f.index()]
    }
    pub fn docstring(&self, f: Func) -> Option<Symbol> {
        self.docstrings.get(&self.versions.definition(f)).copied()
    }
    pub fn module_name(&self, file: File) -> Option<&str> {
        self.modules
            .iter()
            .find(|(_, m)| m.file == file)
            .map(|(&n, _)| self.name(n))
    }
    pub fn class(&self, c: Class) -> &ClassDef {
        &self.classes[c.index()]
    }
    pub fn name(&self, s: Symbol) -> &str {
        self.names.get(s)
    }
    pub fn at(&self, f: Func, v: Value, msg: impl Into<String>) -> Problem {
        let fun = self.function(f);
        Problem::new(fun.file, fun.body.span(v), msg)
    }
    pub fn display(&self, issue: &Problem) -> String {
        let Some(source) = self.files.get(issue.file.index()) else {
            return format!("Imre: {}", issue.message);
        };
        let (line, col) = source.position(issue.span.start);
        format!("{}:{line}:{col}: Imre: {}", source.name, issue.message)
    }
}
