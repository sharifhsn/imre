//! Checked lowering can finish, report a terminal diagnostic, or wait for a signature.
//! In this result type M is the diagnostic payload. A wait has no diagnostic text.

use std::fmt;
use std::path::{Path, PathBuf};

use ruff_text_size::{Ranged, TextRange};

use crate::modules::{DefinitionId, ModuleId, SourceGraph};

pub(crate) type Result<T, M = String> = std::result::Result<T, Failure<M>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Ordinary,
    MissingFormatter(DefinitionId),
    UnsupportedRepresentation,
    ExactType,
    DeclaredArgument,
    ReturnType,
    GuardedSignature {
        owner: DefinitionId,
        missing_layout: bool,
    },
}

/// The source annotation that supplied an operand's expected type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TypeDeclaration {
    pub(super) module: ModuleId,
    pub(super) annotation: TextRange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Position {
    range: TextRange,
    expected_from: Option<TypeDeclaration>,
    line: usize,
    column: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Diagnostic<M = String> {
    message: M,
    position: Option<Box<Position>>,
    path: Option<PathBuf>,
    pub(crate) kind: Kind,
    following: Box<[Diagnostic<M>]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dependency {
    Signature {
        id: usize,
        missing_callable_parameters: bool,
    },
    Field,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Failure<M = String> {
    Diagnostic(Box<Diagnostic<M>>),
    Pending {
        dependency: Dependency,
        module: ModuleId,
        range: TextRange,
    },
}

impl Diagnostic {
    pub(crate) fn exact_type(
        source: &str,
        operand: &impl Ranged,
        expected: impl fmt::Display,
        actual: impl fmt::Display,
    ) -> Self {
        Self::at(
            source,
            operand,
            format!("expected {expected}, got {actual}"),
        )
        .classified(Kind::ExactType)
    }
}

impl<M> Diagnostic<M> {
    pub(crate) fn plain(message: M) -> Self {
        Self {
            message,
            position: None,
            path: None,
            kind: Kind::Ordinary,
            following: Box::new([]),
        }
    }

    pub(crate) fn at(source: &str, site: &impl Ranged, message: M) -> Self {
        let range = site.range();
        let prefix = &source[..usize::from(range.start())];
        let line = prefix.bytes().filter(|&byte| byte == b'\n').count() + 1;
        let column = prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        Self {
            position: Some(Box::new(Position {
                range,
                expected_from: None,
                line,
                column,
            })),
            ..Self::plain(message)
        }
    }

    pub(crate) fn classified(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    pub(super) fn exact_operand(&self) -> Option<TextRange> {
        (self.kind == Kind::ExactType).then_some(self.position.as_ref()?.range)
    }

    pub(super) fn operand_declaration(&self) -> Option<TypeDeclaration> {
        self.position.as_ref()?.expected_from
    }

    pub(crate) fn reports(&self) -> impl Iterator<Item = &Self> {
        std::iter::once(self).chain(&self.following)
    }

    pub(crate) fn with_path(mut self, path: &std::path::Path) -> Self {
        self.path = Some(path.to_owned());
        self
    }

    pub(super) fn with_following(mut self, reports: impl Iterator<Item = Self>) -> Self {
        self.following = reports.collect();
        self
    }

    pub(crate) fn check_declared_operand<'p>(
        &self,
        mut selected: impl Iterator<Item = (ModuleId, &'p Path)> + Clone,
    ) -> std::result::Result<(), String>
    where
        M: fmt::Display,
    {
        if matches!(self.kind, Kind::ExactType | Kind::DeclaredArgument)
            && self
                .operand_declaration()
                .is_some_and(|owner| selected.clone().any(|(id, _)| id == owner.module))
            && selected.any(|(_, path)| self.path.as_deref() == Some(path))
        {
            Err(self.to_string())
        } else {
            Ok(())
        }
    }

    pub(crate) fn matching_declared_operand(
        &self,
        path: &std::path::Path,
        operand: TextRange,
        module: ModuleId,
        annotation: TextRange,
    ) -> Option<&Self> {
        self.reports().find(|report| {
            report.kind == Kind::ExactType
                && report
                    .path
                    .as_deref()
                    .is_some_and(|reported| crate::modules::same_source_path(reported, path))
                && report.position.as_ref().is_some_and(|position| {
                    position.range == operand
                        && position.expected_from.is_some_and(|declaration| {
                            declaration.module == module
                                && annotation.contains_range(declaration.annotation)
                        })
                })
        })
    }

    pub(crate) fn declared_return(
        &self,
        module: ModuleId,
        path: &Path,
        annotation: TextRange,
    ) -> Option<(TextRange, &Self)> {
        self.reports().find_map(|report| {
            let position = report.position.as_ref()?;
            (report.kind == Kind::ReturnType
                && report
                    .path
                    .as_deref()
                    .is_some_and(|reported| crate::modules::same_source_path(reported, path))
                && position.expected_from == Some(TypeDeclaration { module, annotation }))
            .then_some((position.range, report))
        })
    }

    pub(super) fn in_module(self, graph: &SourceGraph, module: ModuleId) -> Self {
        self.with_path(&graph.modules[module].path)
    }
}

impl<M: fmt::Display> fmt::Display for Diagnostic<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{}:", path.display())?;
        }
        if let Some(p) = &self.position {
            write!(f, "{}:{}: Imre: ", p.line, p.column)?;
        }
        self.message.fmt(f)
    }
}

impl From<&str> for Diagnostic {
    fn from(message: &str) -> Self {
        Self::plain(message.to_owned())
    }
}

impl Kind {
    pub(crate) fn is_representation(self) -> bool {
        self == Self::UnsupportedRepresentation
    }
}

impl From<Diagnostic> for String {
    fn from(error: Diagnostic) -> Self {
        error.to_string()
    }
}

impl From<String> for Diagnostic {
    fn from(message: String) -> Self {
        Self::plain(message)
    }
}

impl<M> From<Diagnostic<M>> for Failure<M> {
    fn from(report: Diagnostic<M>) -> Self {
        Self::Diagnostic(Box::new(report))
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Diagnostic::plain(message).into()
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Failure {
    pub(super) fn expected_from(
        mut self,
        declaration: Option<TypeDeclaration>,
        operand: TextRange,
    ) -> Self {
        if let Some(declaration) = declaration
            && let Self::Diagnostic(error) = &mut self
            && error.kind == Kind::ExactType
            && let Some(position) = &mut error.position
            && position.range == operand
        {
            position.expected_from.get_or_insert(declaration);
        }
        self
    }

    pub(super) fn at_callable_argument(
        mut self,
        site: TextRange,
        declared: impl FnOnce() -> bool,
    ) -> Self {
        if let Self::Diagnostic(d) = &mut self
            && d.kind == Kind::ExactType
            && d.position.as_ref().is_some_and(|p| p.range == site)
            && declared()
        {
            d.kind = Kind::DeclaredArgument;
        }
        self
    }

    pub(super) fn classify(mut self, kind: Kind) -> Self {
        if let Self::Diagnostic(d) = &mut self {
            d.kind = kind;
        }
        self
    }

    /// Use only for the final conversion of an already checked operand when
    /// the destination is known to be inferred. Nested errors remain terminal.
    pub(super) fn is_storage_mismatch(&self, site: &impl Ranged) -> bool {
        matches!(self, Self::Diagnostic(d)
            if d.exact_operand() == Some(site.range()) && d.operand_declaration().is_none())
    }

    pub(super) fn is_representation(&self) -> bool {
        matches!(self, Self::Diagnostic(d) if d.kind.is_representation())
    }

    pub(super) fn map_message(mut self, f: impl FnOnce(String) -> String) -> Self {
        if let Self::Diagnostic(d) = &mut self {
            d.message = f(std::mem::take(&mut d.message));
        }
        self
    }

    pub(super) fn terminal_in(self, graph: &SourceGraph, module: ModuleId) -> Diagnostic {
        match self {
            Self::Diagnostic(d) => d.in_module(graph, module),
            Self::Pending {
                module,
                range,
                dependency,
            } => Diagnostic::at(
                &graph.modules[module].source,
                &range,
                match dependency {
                    Dependency::Signature { .. } => {
                        "inference is waiting for a function return type"
                    }
                    Dependency::Field => "inference is waiting for a field type",
                }
                .to_owned(),
            )
            .in_module(graph, module),
        }
    }
}
