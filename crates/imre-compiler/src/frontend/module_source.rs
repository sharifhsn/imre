//! Parsed physical module text and the source checks used before preparing registered code.
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use ruff_python_ast as ast;
use ruff_python_ast::token::Tokens;
use ruff_python_parser::{Parsed, ParsedSyntax, UnsupportedSyntaxError};
use ruff_text_size::{TextRange, TextSize};

/// Text and syntax in the same coordinate system. Discovery normalizes physical newlines.
pub(crate) struct ParsedModule<'text, 'syntax> {
    pub(crate) text: Cow<'text, str>,
    pub(crate) parsed: ModuleParse<'syntax>,
}

/// A checked module's syntax and the tokens of the same parse. ty keeps the tokens
/// apart from the tree and loads them through the database that owns the module.
#[derive(Clone, Copy)]
pub(crate) struct CheckedSyntax<'p> {
    pub(crate) syntax: &'p ParsedSyntax<ast::ModModule>,
    pub(crate) tokens: &'p Tokens,
}

/// A parse owned by this preparation, or a checked parse borrowed from its session.
pub(crate) enum ModuleParse<'p> {
    Owned(Parsed<ast::ModModule>),
    Borrowed(CheckedSyntax<'p>),
}

impl ModuleParse<'_> {
    pub(crate) fn syntax(&self) -> &ast::ModModule {
        match self {
            Self::Owned(parsed) => parsed.syntax(),
            Self::Borrowed(checked) => checked.syntax.syntax(),
        }
    }

    pub(crate) fn tokens(&self) -> &Tokens {
        match self {
            Self::Owned(parsed) => parsed.tokens(),
            Self::Borrowed(checked) => checked.tokens,
        }
    }

    pub(crate) fn unsupported_syntax_errors(&self) -> &[UnsupportedSyntaxError] {
        match self {
            Self::Owned(parsed) => parsed.unsupported_syntax_errors(),
            Self::Borrowed(checked) => checked.syntax.unsupported_syntax_errors(),
        }
    }
}

/// Move an owned parser's statements or borrow them from its checked source.
pub(crate) fn into_body(parsed: ModuleParse<'_>) -> Cow<'_, ast::Suite> {
    match parsed {
        ModuleParse::Owned(module) => Cow::Owned(module.into_syntax().body),
        ModuleParse::Borrowed(module) => Cow::Borrowed(&module.syntax.syntax().body),
    }
}

/// A physical file whose checked parser input still matches its executable source.
#[derive(Clone, Copy)]
pub(crate) struct CheckedFile(crate::modules::ModuleId);

impl CheckedFile {
    pub(crate) fn select(
        graph: &crate::modules::SourceGraph,
        id: crate::modules::ModuleId,
    ) -> Option<Self> {
        let module = &graph.modules[id];
        if module.path.extension()? != "py" || module.parsed.has_syntax_errors() {
            return None;
        }
        // Inference may have replaced the parser input with an offset-preserving rewrite.
        let input = imre_ast::indentation::prepare(&module.source);
        graph
            .session
            .matches_parser_input(id, &input.text)
            .then_some(Self(id))
    }

    pub(crate) fn id(self) -> crate::modules::ModuleId {
        self.0
    }

    pub(crate) fn module(
        self,
        modules: &[crate::modules::SourceModule],
    ) -> &crate::modules::SourceModule {
        &modules[self.0]
    }

    pub(crate) fn parsed(self, graph: &crate::modules::SourceGraph) -> ParsedModule<'_, '_> {
        let module = self.module(&graph.modules);
        ParsedModule {
            text: Cow::Borrowed(&module.source),
            parsed: ModuleParse::Borrowed(CheckedSyntax {
                syntax: &module.parsed,
                tokens: graph.session.tokens(&module.parsed),
            }),
        }
    }

    pub(crate) fn entry(graph: &crate::modules::SourceGraph, identity: &Path) -> Option<Self> {
        if graph.modules[graph.entry].path != identity {
            return None;
        }
        Self::select(graph, graph.entry)
    }
}

impl<'a, 'p> ParsedModule<'a, 'p> {
    /// Use the parser selected for these executable bytes, or parse them in place.
    pub(crate) fn with_parser(
        path: &Path,
        text: Cow<'a, str>,
        parsed: Option<ModuleParse<'p>>,
    ) -> Result<Self, String> {
        match parsed {
            Some(parsed) => Ok(Self { text, parsed }),
            None => Self::parse(path, text),
        }
    }

    pub(crate) fn parse(path: &Path, text: Cow<'a, str>) -> Result<Self, String> {
        let parsed = imre_ast::indentation::prepare(&text)
            .parse_module()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(Self {
            text,
            parsed: ModuleParse::Owned(parsed),
        })
    }
}

/// The source bytes and line starts used to report locations in a compilation unit.
pub(crate) struct SourceFile<'a> {
    path: &'a Path,
    pub(crate) text: &'a str,
    newlines: Vec<usize>,
}

impl<'a> SourceFile<'a> {
    pub(crate) fn new(path: &'a Path, text: &'a str) -> Self {
        Self {
            path,
            text,
            newlines: text.match_indices('\n').map(|(offset, _)| offset).collect(),
        }
    }

    pub(crate) fn line(&self, offset: TextSize) -> usize {
        self.newlines.partition_point(|&n| n < usize::from(offset)) + 1
    }

    pub(crate) fn line_and_column(&self, offset: TextSize) -> (usize, usize) {
        let line = self.line(offset);
        let start = if line == 1 {
            0
        } else {
            self.newlines[line - 2] + 1
        };
        (line, usize::from(offset) - start)
    }

    /// Registered operands use one-based byte columns for both ends of a diagnostic.
    pub(crate) fn diagnostic_at(&self, range: TextRange, reason: &str) -> String {
        let (first_line, first_column) = self.line_and_column(range.start());
        let (last_line, last_column) = self.line_and_column(range.end());
        format!(
            "{}:{first_line}:{}: {reason} (through {last_line}:{})",
            self.path.display(),
            first_column + 1,
            last_column + 1
        )
    }
}

/// Report a failure before a code-generation frame needs a line index.
pub(crate) fn operand_diagnostic(
    path: &Path,
    source: &str,
    range: TextRange,
    reason: &str,
) -> String {
    SourceFile::new(path, source).diagnostic_at(range, reason)
}

pub(crate) fn validate_syntax(
    path: &Path,
    source: &str,
    parsed: &ModuleParse<'_>,
    checked: Option<&ast::ModModule>,
    bindings: Option<&mut BTreeSet<String>>,
) -> Result<(), String> {
    if let Some((range, reason)) = imre_ast::comprehension::unpacking_error(
        parsed.unsupported_syntax_errors(),
        parsed.tokens(),
    ) {
        let error = super::diagnostic_message(source, &range, &format!("SyntaxError: {reason}"));
        return Err(format!("{}:{error}", path.display()));
    }
    if checked.is_none_or(|previous| !std::ptr::eq(previous, parsed.syntax())) {
        crate::analysis::check_scope_syntax(source, parsed.syntax(), bindings)
            .map_err(|error| format!("{}:{error}", path.display()))?;
    } else if let Some(bindings) = bindings {
        *bindings = imre_ast::module_imports(&parsed.syntax().body);
    }
    if let Some(keyword) = imre_ast::repeated_keyword(parsed.syntax().into()) {
        let name = keyword.arg.as_ref().expect("repeated named argument");
        let reason = format!("SyntaxError: keyword argument repeated: {name}");
        let error = super::diagnostic_message(source, keyword, &reason);
        return Err(format!("{}:{error}", path.display()));
    }
    Ok(())
}

/// During discovery only a docstring can require a surrogate diagnostic.
pub(crate) fn validate_file(
    path: &Path,
    source: &str,
    parsed: &ModuleParse<'_>,
    keep_docstrings: bool,
    bindings: Option<&mut BTreeSet<String>>,
) -> Result<(), String> {
    validate_syntax(path, source, parsed, None, bindings)?;
    super::validate_docstring_literals(source, parsed.syntax(), keep_docstrings, None)
        .map_err(|error| format!("{}:{error}", path.display()))
}

type LiteralReplacements = HashMap<TextRange, Vec<u32>>;

/// Recover literal escapes and determine whether this parse contains templates.
pub(crate) fn literal_values<'a>(
    path: &Path,
    source: &str,
    parsed: &ModuleParse<'_>,
    checked: Option<&'a crate::modules::SourceModule>,
    keep_docstrings: bool,
) -> Result<(Cow<'a, LiteralReplacements>, bool), String> {
    let (replacements, has_templates) = if let Some(module) = checked
        && let Some(values) = module.cached_registered_values()
    {
        let has_templates = if std::ptr::eq(module.parsed.syntax(), parsed.syntax()) {
            values.has_templates
        } else {
            parsed
                .tokens()
                .iter()
                .any(|t| t.kind() == ast::token::TokenKind::TStringStart)
        };
        (Cow::Borrowed(&values.replacements), has_templates)
    } else {
        let (replacements, has_templates) = super::scan_literals(source, parsed.tokens());
        (Cow::Owned(replacements), has_templates)
    };
    super::validate_docstring_literals(source, parsed.syntax(), keep_docstrings, Some(&replacements))
        .map_err(|error| format!("{}:{error}", path.display()))?;
    Ok((replacements, has_templates))
}

pub(crate) fn validate_names(
    path: &Path,
    source: &str,
    body: &[ast::Stmt],
    private_names: &imre_ast::Names,
) -> Result<(), String> {
    if private_names.nonlocal_in_generic_class {
        super::function_scope::check_nonlocals(source, body)
            .map_err(|error| format!("{}:{error}", path.display()))?;
    }
    if let Some((range, reason)) = imre_ast::annotation_scope_error(body) {
        let error = super::diagnostic_message(source, &range, &format!("SyntaxError: {reason}"));
        return Err(format!("{}:{error}", path.display()));
    }
    if let Some(param) = &private_names.duplicate_type_parameter {
        let reason = format!("SyntaxError: duplicate type parameter '{}'", param.id);
        let error = super::diagnostic_message(source, param, &reason);
        return Err(format!("{}:{error}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::SourceGraph;

    #[test]
    fn checked_literals_borrow_the_existing_map_and_still_validate_docstrings() {
        let graph = SourceGraph::single("def f():\r\n    '\\ud800'\r\n").unwrap();
        let module = &graph.modules[graph.entry];
        let parsed = ModuleParse::Borrowed(CheckedSyntax {
            syntax: &module.parsed,
            tokens: graph.session.tokens(&module.parsed),
        });
        let validate =
            |checked, keep| literal_values(&module.path, &module.source, &parsed, checked, keep);
        let (independent, has_templates) = validate(None, false).unwrap();
        assert!(!has_templates);
        assert!(matches!(independent, Cow::Owned(_)));
        let map = &module.registered_values(&graph.session).replacements;
        assert_eq!(&*independent, map);
        assert!(matches!(
            validate(Some(module), false).unwrap(),
            (Cow::Borrowed(borrowed), false) if std::ptr::eq(borrowed, map)
        ));
        let error = validate(None, true).unwrap_err();
        assert!(
            error.ends_with(":2:5: Imre: surrogate string escapes are unsupported in docstrings")
        );
        assert_eq!(validate(Some(module), true).unwrap_err(), error);
        let text = format!("{}t'{{name}}'\n", module.source);
        let layout = ParsedModule::parse(&module.path, text.into()).unwrap();
        let borrowed = literal_values(
            &module.path,
            &layout.text,
            &layout.parsed,
            Some(module),
            false,
        )
        .unwrap();
        assert!(matches!(borrowed, (Cow::Borrowed(borrowed), true) if std::ptr::eq(borrowed, map)));
    }

    #[test]
    fn a_separately_parsed_child_still_checks_its_own_scope() {
        let path = Path::new("<string>");
        let checked = ParsedModule::parse(path, "pass\n".into()).unwrap();
        let text = "def bad():\n    from math import *\n";
        let child = ParsedModule::parse(path, text.into()).unwrap();
        let error =
            validate_syntax(path, text, &child.parsed, Some(checked.parsed.syntax()), None)
                .unwrap_err();
        assert_eq!(
            error,
            "<string>:2:22: Imre: SyntaxError: import * only allowed at module level"
        );
    }

    #[test]
    fn discovery_borrows_only_the_original_entry_parse() {
        let path = Path::new("/input.py");
        let graph = SourceGraph::single("value = 1\r\n").unwrap();
        let entry = CheckedFile::entry(&graph, path)
            .unwrap()
            .parsed(&graph);
        assert_eq!(entry.text, "value = 1\n");
        assert!(matches!(entry.parsed, ModuleParse::Borrowed(_)));
        assert!(CheckedFile::entry(&graph, Path::new("/other.py")).is_none());

        // The checked namedtuple declaration replaces the separator escape with spaces.
        let graph = SourceGraph::single(
            "from collections import namedtuple\nPair = namedtuple('Pair', 'left\\x1cright')\n",
        )
        .unwrap();
        assert!(CheckedFile::entry(&graph, path).is_none());
    }
}
