//! The representation-independent program. No parser, type checker, runtime
//! layout or LLVM dependencies belong in this crate.
#![forbid(unsafe_code)]

mod body;
mod diagnostics;
pub use diagnostics::Diagnostics;
mod graph;
mod names;
mod op;
mod policy;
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

#[derive(Debug, Clone)]
pub struct Function {
    pub file: File,
    pub name: Symbol,
    pub params: Vec<Symbol>,
    pub defaults: Vec<Symbol>,
    pub positional_only: usize,
    pub keyword_only: usize,
    pub body: std::sync::Arc<Body>,
}

#[derive(Debug, Clone)]
pub struct ClassDef {
    pub file: File,
    pub name: Symbol,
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

#[derive(Debug, Default, Clone)]
pub struct Program {
    pub names: Names,
    pub files: Vec<Source>,
    pub modules: std::collections::BTreeMap<Symbol, Module>,
    pub functions: Vec<Function>,
    pub versions: Versions,
    pub classes: Vec<ClassDef>,
    /// Keyword names in source order, following all positional arguments.
    pub keywords: Vec<Vec<Symbol>>,
}

impl Program {
    pub const ENTRY: Func = Func::new(0);

    pub fn function(&self, f: Func) -> &Function {
        &self.functions[f.index()]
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
