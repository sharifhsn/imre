//! Checked lowering can finish, report a terminal diagnostic, or wait for a signature.
//! A pending dependency has no diagnostic. Only lowering needs the classification and
//! declaration metadata attached to a report.

use std::fmt;
use std::path::{Path, PathBuf};

use ruff_db::diagnostic::{
    Annotation, Diagnostic, DiagnosticId, DisplayDiagnosticConfig, DummyFileResolver, FileResolver,
    Severity, Span,
};
use ruff_source_file::{SourceFile, SourceFileBuilder};
use ruff_text_size::{Ranged, TextRange};

use crate::modules::{DefinitionId, MethodId, ModuleId, SourceGraph};

pub(crate) type Result<T, M = String> = std::result::Result<T, Failure<M>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Ordinary,
    MissingMethod(MethodId),
    UnsupportedRepresentation,
    /// An indexed annotation provider has no executable module.
    UnlinkedClass,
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

/// The checked source is shared by all spans, including speculative failures.
pub(crate) struct Source(SourceFile);

impl Source {
    pub(crate) fn new(path: &Path, source: String) -> Self {
        Self(SourceFileBuilder::new(path.to_string_lossy(), source).finish())
    }

    pub(super) fn span(&self, site: &impl Ranged) -> Span {
        Span::from(self.0.clone()).with_range(site.range())
    }
}

impl std::ops::Deref for Source {
    type Target = str;

    fn deref(&self) -> &str {
        self.0.source_text()
    }
}

pub(crate) fn exact_type(
    span: Span,
    expected: impl fmt::Display,
    actual: impl fmt::Display,
) -> Diagnostic {
    at(span, format!("expected {expected}, got {actual}"))
}

pub(crate) fn at(span: Span, message: impl fmt::Display) -> Diagnostic {
    diagnostic(message, Annotation::primary(span))
}

pub(crate) fn diagnostic(message: impl fmt::Display, primary: Annotation) -> Diagnostic {
    let mut diagnostic = Diagnostic::new(DiagnosticId::lint("Imre"), Severity::Error, message);
    diagnostic.annotate(primary);
    diagnostic
}

pub(crate) fn render(diagnostic: &Diagnostic, resolver: &dyn FileResolver) -> String {
    let config = DisplayDiagnosticConfig::new("imre")
        .hide_severity(true)
        .context(0);
    let rendered = diagnostic.display(resolver, &config).to_string();
    let text = rendered.trim_end_matches('\n');
    // Keep Imre's clickable path:line:column prefix on the headline. Ruff prints
    // the location on the line immediately following the title.
    let title = format!("{}: {}", diagnostic.id(), diagnostic.headline_message());
    if let Some(rest) = text.strip_prefix(&title)
        && let Some(header) = rest.trim_start().strip_prefix("--> ")
        && let Some((location, body)) = header.split_once('\n')
    {
        let location = location.strip_prefix(':').unwrap_or(location);
        return format!("{location}: {title}\n{body}");
    }
    text.to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Payload<M> {
    Plain(M),
    Located(Diagnostic),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Report<M = String> {
    payload: Payload<M>,
    expected_from: Option<TypeDeclaration>,
    path: Option<PathBuf>,
    pub(crate) kind: Kind,
    following: Box<[Report<M>]>,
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
    Diagnostic(Box<Report<M>>),
    Pending {
        dependency: Dependency,
        module: ModuleId,
        range: TextRange,
    },
}

impl Report {
    pub(crate) fn new(diagnostic: Diagnostic) -> Self {
        Self::from_payload(Payload::Located(diagnostic))
    }

    pub(crate) fn at(source: &Source, site: &impl Ranged, message: impl fmt::Display) -> Self {
        Self::new(at(source.span(site), message))
    }

    /// A quoted expression has offsets within the string, but following a
    /// type alias can bring us back to an actual source file. Preserve that
    /// diagnostic and its primary span. Re-rendering it as message text
    /// would turn the context prefix into part of the path in --all-blockers.
    pub(super) fn in_quoted_annotation(self, invalid: impl FnOnce(&str) -> Self) -> Self {
        if self.has_named_source() {
            self
        } else {
            invalid(&format!("invalid quoted annotation: {self}")).classified(self.kind)
        }
    }

    pub(crate) fn unnamed(source: &str, site: &impl Ranged, message: impl fmt::Display) -> Self {
        let file = SourceFileBuilder::new("", source).finish();
        Self::new(at(Span::from(file).with_range(site.range()), message))
    }
}

impl<M> Report<M> {
    fn from_payload(payload: Payload<M>) -> Self {
        Self {
            payload,
            expected_from: None,
            path: None,
            kind: Kind::Ordinary,
            following: Box::new([]),
        }
    }

    pub(crate) fn plain(message: M) -> Self {
        Self::from_payload(Payload::Plain(message))
    }

    fn has_named_source(&self) -> bool {
        matches!(&self.payload, Payload::Located(diagnostic)
                if diagnostic.primary_span().is_some_and(|span| matches!(span.file(), ruff_db::diagnostic::UnifiedFile::Ruff(file) if !file.name().is_empty())))
    }

    fn range(&self) -> Option<TextRange> {
        match &self.payload {
            Payload::Plain(_) => None,
            Payload::Located(diagnostic) => diagnostic.range(),
        }
    }

    pub(crate) fn classified(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    pub(super) fn exact_operand(&self) -> Option<TextRange> {
        (self.kind == Kind::ExactType).then_some(self.range()?)
    }

    pub(super) fn operand_declaration(&self) -> Option<TypeDeclaration> {
        self.expected_from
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
                && report.range() == Some(operand)
                && report.expected_from.is_some_and(|declaration| {
                    declaration.module == module
                        && annotation.contains_range(declaration.annotation)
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
            let range = report.range()?;
            (report.kind == Kind::ReturnType
                && report
                    .path
                    .as_deref()
                    .is_some_and(|reported| crate::modules::same_source_path(reported, path))
                && report.expected_from == Some(TypeDeclaration { module, annotation }))
            .then_some((range, report))
        })
    }
}

impl Report {
    pub(super) fn in_module(self, graph: &SourceGraph, module: ModuleId) -> Self {
        let mut report = self.with_path(&graph.modules[module].path);
        let Some(declaration) = report.operand_declaration() else {
            return report;
        };
        let owner = &graph.modules[declaration.module];
        let label = match report.kind {
            Kind::ReturnType => "return type declared here",
            Kind::DeclaredArgument => "parameter type declared here",
            _ => "type declared here",
        };
        if let Payload::Located(diagnostic) = &mut report.payload {
            diagnostic.annotate(
                Annotation::secondary(owner.source.span(&declaration.annotation)).message(label),
            );
        }
        report
    }
}

impl<M: fmt::Display> fmt::Display for Report<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path
            && !self.has_named_source()
        {
            write!(f, "{}:", path.display())?;
        }
        match &self.payload {
            Payload::Plain(message) => message.fmt(f),
            Payload::Located(diagnostic) => f.write_str(&render(diagnostic, &DummyFileResolver)),
        }
    }
}

impl From<&str> for Report {
    fn from(message: &str) -> Self {
        Self::plain(message.to_owned())
    }
}

impl Kind {
    pub(crate) fn is_representation(self) -> bool {
        matches!(self, Self::UnsupportedRepresentation | Self::UnlinkedClass)
    }
}

impl From<Report> for String {
    fn from(error: Report) -> Self {
        error.to_string()
    }
}

impl From<String> for Report {
    fn from(message: String) -> Self {
        Self::plain(message)
    }
}

impl<M> From<Report<M>> for Failure<M> {
    fn from(report: Report<M>) -> Self {
        Self::Diagnostic(Box::new(report))
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Report::plain(message).into()
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Failure {
    pub(super) fn help(mut self, help: impl fmt::Display) -> Self {
        if let Self::Diagnostic(report) = &mut self
            && let Payload::Located(diagnostic) = &mut report.payload
        {
            diagnostic.help(help);
        }
        self
    }

    pub(super) fn expected_from(
        mut self,
        declaration: Option<TypeDeclaration>,
        operand: TextRange,
    ) -> Self {
        if let Some(declaration) = declaration
            && let Self::Diagnostic(error) = &mut self
            && error.kind == Kind::ExactType
            && error.range() == Some(operand)
        {
            error.expected_from.get_or_insert(declaration);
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
            && d.range() == Some(site)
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
            match &mut d.payload {
                Payload::Plain(message) => *message = f(std::mem::take(message)),
                Payload::Located(diagnostic) => {
                    diagnostic.set_headline_message(f(diagnostic.headline_message().to_owned()))
                }
            }
        }
        self
    }

    pub(super) fn terminal_in(self, graph: &SourceGraph, module: ModuleId) -> Report {
        match self {
            Self::Diagnostic(d) => d.in_module(graph, module),
            Self::Pending {
                module,
                range,
                dependency,
            } => Report::at(
                &graph.modules[module].source,
                &range,
                match dependency {
                    Dependency::Signature { .. } => {
                        "inference is waiting for a function return type"
                    }
                    Dependency::Field => "inference is waiting for a field type",
                },
            )
            .in_module(graph, module),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_alias_errors_preserve_the_definition_location() {
        let source = Source::new(Path::new("defs.py"), "Type = Alias".into());
        let range = TextRange::default();
        let located = Report::at(&source, &range, "type alias cycle");
        let same = located.in_quoted_annotation(|_| panic!("alias already has a source file"));
        assert!(
            same.to_string()
                .starts_with("defs.py:1:1: Imre: type alias cycle")
        );
        let unlocated = Report::unnamed("Bad", &range, "invalid type")
            .in_quoted_annotation(|message| Report::at(&source, &range, message));
        assert!(
            unlocated
                .to_string()
                .starts_with("defs.py:1:1: Imre: invalid quoted annotation")
        );
    }
}
