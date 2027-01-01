//! `imre check --all-blockers`: list every construct the compiler refuses, not only the first.
//!
//! An ordinary check stops at its first diagnostic. This driver records that diagnostic,
//! together with the other function-body reports the same pass had already collected,
//! takes each reported construct out of an in-memory copy of its source, and checks the
//! program again until it passes. Files on disk are never modified and the ordinary
//! check path does not run any of this code.
//!
//! Granularity. The unit taken out is the innermost statement at the diagnostic. If the
//! same place is reported again the unit grows: the enclosing compound statement, the
//! whole function body, the definition, the class member, the class, and finally the
//! module (every import of it in the program is taken out).
//!
//! Cascades. Taking code out can itself produce diagnostics: a name is gone, a class
//! lost a field or its constructor, a call that fixed a parameter type is gone. A later
//! diagnostic is marked as a cascade when its statement reads something taken out
//! earlier or derived from it. The test is syntactic (names, `self.attribute`, imports,
//! base classes), so it can err in both directions; each cascade names its cause.
//! A cascade hides whatever else is wrong with its statement until the cause is fixed,
//! so the count of blockers is a lower bound on the work left.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{self as ast, Expr, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::watch::{FileSystem, SourceOverlay};
use crate::{CompileOptions, modules};

/// One refused construct.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Blocker {
    /// Source path as the compiler prints it; empty when the diagnostic has no location.
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    /// Dotted module name; empty when unknown.
    pub module: String,
    /// Enclosing top-level function, class, or `Class.method`; empty at module level.
    pub definition: String,
    /// The diagnostic exists only because something it refers to was already reported.
    pub cascade: bool,
    /// What the cascade refers to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

/// One first-party source module of the import closure.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CheckedModule {
    pub path: String,
    pub module: String,
    /// Lines that hold code: not blank and not only a comment.
    pub lines: usize,
    pub blockers: usize,
    pub cascades: usize,
    /// No blocker and no cascade was reported in this module.
    pub compiled: bool,
    /// First-party modules of the closure that this module imports.
    pub imports: Vec<String>,
    /// Distinct top-level functions and class members (`Class.member`; a class without
    /// members counts once). Definitions that exist only under `if TYPE_CHECKING:` are
    /// not counted.
    pub definitions: usize,
    /// The definitions that hold a blocker or a cascade.
    pub failed_definitions: Vec<String>,
}

/// Everything one `--all-blockers` run found.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct BlockerReport {
    pub entry: String,
    /// False when the search stopped at a diagnostic it could not take out (one with no
    /// source location, or one in the entry module as a whole); later blockers are missing.
    pub complete: bool,
    /// Number of times the program was checked.
    pub passes: usize,
    pub blockers: Vec<Blocker>,
    pub modules: Vec<CheckedModule>,
}

impl CheckedModule {
    fn new(path: String, module: String) -> Self {
        Self {
            path,
            module,
            lines: 0,
            blockers: 0,
            cascades: 0,
            compiled: true,
            imports: Vec::new(),
            definitions: 0,
            failed_definitions: Vec::new(),
        }
    }
}

impl BlockerReport {
    /// Blockers that are not cascades.
    pub fn count(&self) -> usize {
        self.blockers.iter().filter(|b| !b.cascade).count()
    }
}

/// Checks an entry and its import closure and reports every blocker found.
pub fn all_blockers(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
) -> BlockerReport {
    let mut driver = Driver::new(path, module_root, options);
    let mut passes = 0;
    let complete = loop {
        passes += 1;
        let mut capture = Capture::default();
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check_once(path, module_root, options, &driver.overlay, &mut capture)
        }));
        driver.learn(capture.modules);
        let message = match checked {
            Ok(Ok(())) => break true,
            Ok(Err(message)) => message,
            Err(_) => {
                driver.record_unlocated("internal compiler error: the checker panicked");
                break false;
            }
        };
        let mut primary = Diagnosed::parse(&message);
        if primary.chain.is_empty()
            && let Some(located) = capture.primary.as_deref().map(Diagnosed::parse)
            && !located.chain.is_empty()
        {
            primary = located;
        }
        let mut reports = vec![primary];
        reports.extend(
            capture
                .reports
                .iter()
                .map(|report| Diagnosed::parse(report)),
        );
        let provisional: Vec<_> = capture
            .provisional
            .iter()
            .map(|report| Diagnosed::parse(report))
            .collect();
        if !driver.take_out(&reports, &provisional, &[]) {
            break false;
        }
        if passes == MAX_PASSES {
            driver.record_unlocated("the blocker search reached its pass limit");
            break false;
        }
    };
    driver.finish(path, complete, passes)
}

/// A program with more refused statements than this is not worth listing one by one.
const MAX_PASSES: usize = 20_000;

const STUB: &str = "raise NotImplementedError";
/// What a reader of a module value reports when the initializer of the value's module
/// did not reach the statement that binds it.
const UNINITIALIZED: &str = "module value is not initialized on this path";
/// How many `from ... import` statements a module value is followed through.
const IMPORT_HOPS: usize = 8;
const SEPARATOR: &str = ": Imre: ";
const REFUSED: &str = "native-only compilation refused the general-purpose Python runtime: ";

/// What one pass of the ordinary checker exposed besides its error text.
#[derive(Default)]
struct Capture {
    modules: Vec<LoadedModule>,
    /// The refusal, when the checker reports it.
    primary: Option<String>,
    reports: Vec<String>,
    /// Reports the checker may still settle. They are not blockers yet, but each
    /// shows where the pass stopped.
    provisional: Vec<String>,
}

struct LoadedModule {
    name: String,
    path: PathBuf,
    first_party: bool,
    is_package: bool,
    /// Absolute names this module imports; kept only for modules that cannot be edited.
    imports: Vec<String>,
}

/// The ordinary explicit check, reading edited sources from memory.
fn check_once(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
    overlay: &SourceOverlay,
    capture: &mut Capture,
) -> Result<(), String> {
    let mut probes = modules::SiteProbes::default();
    let mut graph = options.load_graph(
        path,
        module_root,
        FileSystem::overlaid(overlay),
        &mut probes,
    )?;
    graph.plain_native = options.plain_native;
    capture.modules = graph.modules.iter().map(loaded_module).collect();
    let lowered = crate::checked_lower_observing(&mut graph, None, |graph, refusal| {
        let locate = |text: String| {
            if Diagnosed::parse(&text).chain.is_empty()
                && let Some(module) = sole_start(&graph.modules, &text)
            {
                return format!("{}:{text}", module.path.display());
            }
            text
        };
        capture.primary = Some(locate(refusal.to_string()));
        for report in refusal.reports().skip(1) {
            let text = locate(report.to_string());
            if refusal.kind.is_representation() || !report.kind.is_representation() {
                capture.reports.push(text);
            } else {
                capture.provisional.push(text);
            }
        }
    });
    lowered.map(drop)
}

/// The only module with a type annotation, or failing that with any expression or
/// statement, that starts at the line and column the report text starts with. A guess
/// for reports that name no file: it is made only when one loaded module fits.
fn sole_start<'a>(
    modules: &'a [modules::SourceModule],
    report: &str,
) -> Option<&'a modules::SourceModule> {
    let (place, _) = report.split_once(SEPARATOR)?;
    let (line, column) = place.split_once(':')?;
    let (line, column) = (line.parse().ok()?, column.parse().ok()?);
    let starts = |module: &modules::SourceModule, annotations: bool| {
        let Some(offset) = offset_at(&module.source, line, column) else {
            return false;
        };
        let found = std::cell::Cell::new(false);
        let mut roots = Vec::new();
        walk(
            module.parsed.suite(),
            |stmt| {
                match stmt.classify() {
                    ruff_python_ast::StmtKind::FunctionDef(node) => roots.extend(
                        node.parameters()
                            .iter()
                            .filter_map(|parameter| parameter.annotation())
                            .chain(node.returns()),
                    ),
                    ruff_python_ast::StmtKind::AnnAssign(node) => roots.push(node.annotation()),
                    _ => {}
                }
                found.set(found.get() || !annotations && stmt.start() == offset);
                true
            },
            |expr| found.set(found.get() || !annotations && expr.start() == offset),
        );
        each_expr(roots, |expr| {
            found.set(found.get() || expr.start() == offset);
        });
        found.get()
    };
    [true, false].into_iter().find_map(|annotations| {
        let mut owners = modules.iter().filter(|module| starts(module, annotations));
        let owner = owners.next()?;
        owners.next().is_none().then_some(owner)
    })
}

fn loaded_module(module: &modules::SourceModule) -> LoadedModule {
    let first_party = !module.bundled && module.archive.is_none();
    let imports = if first_party {
        Vec::new()
    } else {
        imported_names(module.parsed.suite(), &module.name, module.is_package)
            .into_iter()
            .flat_map(|(_, names)| names)
            .collect()
    };
    LoadedModule {
        name: module.name.clone(),
        path: module.path.clone(),
        first_party,
        is_package: module.is_package,
        imports,
    }
}

/// A diagnostic split into its chain of source locations and its message.
struct Diagnosed {
    /// Outermost first. An import failure names the importing statement before the cause.
    chain: Vec<Location>,
    message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Location {
    file: String,
    line: u32,
    column: u32,
}

impl Location {
    /// `PATH:LINE:COLUMN`, where the path may itself contain colons.
    fn parse(text: &str) -> Option<Self> {
        let (rest, column) = text.rsplit_once(':')?;
        let (file, line) = rest.rsplit_once(':')?;
        Some(Self {
            file: (!file.is_empty()).then(|| file.to_owned())?,
            line: line.parse().ok()?,
            column: column.parse().ok()?,
        })
    }
}

impl Diagnosed {
    fn parse(text: &str) -> Self {
        let first = text.lines().next().unwrap_or_default();
        let headline = first
            .split_once(REFUSED)
            .map_or(first, |(_, reason)| reason);
        if headline.contains(SEPARATOR) {
            let mut chain = Vec::new();
            let mut rest = headline;
            while let Some((site, tail)) = rest.split_once(SEPARATOR)
                && let Some(location) = Location::parse(site)
            {
                chain.push(location);
                rest = tail;
            }
            return Self {
                chain,
                message: rest.to_owned(),
            };
        }
        // ty renders its own diagnostics: the rule and message, then `--> PATH:LINE:COLUMN`.
        let chain = text
            .lines()
            .find_map(|line| Location::parse(line.trim_start().strip_prefix("--> ")?))
            .into_iter()
            .collect();
        Self {
            chain,
            message: headline.to_owned(),
        }
    }
}

/// `class NAME has no fixed layout: REASON (PATH:LINE:COLUMN)`, where a reason inherited
/// from a base reads `its base BASE has no fixed layout: REASON`: the class, the first
/// reason of the lineage and its location.
fn layout_failure(message: &str) -> Option<(&str, &str, Location)> {
    const NO_LAYOUT: &str = " has no fixed layout: ";
    let (class, rest) = message.strip_prefix("class ")?.split_once(NO_LAYOUT)?;
    let (reason, location) = rest.strip_suffix(')')?.rsplit_once(" (")?;
    let root = reason.rsplit(NO_LAYOUT).next().unwrap_or(reason);
    Some((class, root, Location::parse(location)?))
}

/// Line and byte column of a statement start. Taking code out keeps every line in place,
/// so this identifies a statement across edits where a byte offset does not.
type Site = (u32, u32);

fn site(text: &str, offset: TextSize) -> Site {
    let prefix = &text[..usize::from(offset)];
    let line = prefix.bytes().filter(|&byte| byte == b'\n').count();
    let column = prefix.len() - prefix.rfind('\n').map_or(0, |newline| newline + 1);
    (
        u32::try_from(line + 1).unwrap_or(u32::MAX),
        u32::try_from(column).unwrap_or(u32::MAX),
    )
}

/// Byte offset of a one-based line and character column, as diagnostics count them.
fn offset_at(text: &str, line: u32, column: u32) -> Option<TextSize> {
    let mut start = 0;
    for _ in 1..line {
        start += text[start..].find('\n')? + 1;
    }
    let rest = &text[start..];
    let rest = &rest[..rest.find('\n').unwrap_or(rest.len())];
    let within = match column.checked_sub(1)? {
        0 => 0,
        skipped => rest
            .char_indices()
            .nth(usize::try_from(skipped).ok()?)
            .map_or(rest.len(), |(index, _)| index),
    };
    TextSize::try_from(start + within).ok()
}

/// One-based line and character column of an offset, as diagnostics count them.
fn position(text: &str, offset: TextSize) -> (u32, u32) {
    let prefix = &text[..usize::from(offset)];
    let start = prefix.rfind('\n').map_or(0, |newline| newline + 1);
    let column = prefix[start..].chars().count() + 1;
    (
        site(text, offset).0,
        u32::try_from(column).unwrap_or(u32::MAX),
    )
}

/// Lines that hold code: not blank and not only a comment.
fn code_lines(text: &str) -> usize {
    text.lines()
        .map(str::trim_start)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .count()
}

/// The statement lists directly inside a statement.
fn blocks(stmt: Stmt<'_>) -> Vec<ruff_python_ast::Suite<'_>> {
    match stmt.classify() {
        ruff_python_ast::StmtKind::FunctionDef(node) => vec![node.body()],
        ruff_python_ast::StmtKind::ClassDef(node) => vec![node.body()],
        ruff_python_ast::StmtKind::For(node) => vec![node.body(), node.orelse()],
        ruff_python_ast::StmtKind::While(node) => vec![node.body(), node.orelse()],
        ruff_python_ast::StmtKind::With(node) => vec![node.body()],
        ruff_python_ast::StmtKind::If(node) => std::iter::once(node.body())
            .chain(node.elif_else_clauses().iter().map(|clause| clause.body()))
            .collect(),
        ruff_python_ast::StmtKind::Match(node) => {
            node.cases().iter().map(|case| case.body()).collect()
        }
        ruff_python_ast::StmtKind::Try(node) => std::iter::once(node.body())
            .chain(node.handlers().iter().map(|handler| handler.body()))
            .chain([node.orelse(), node.finalbody()])
            .collect(),
        _ => Vec::new(),
    }
}

/// The statements containing an offset, outermost first.
fn statement_path<'a>(
    body: ruff_python_ast::Suite<'a>,
    offset: TextSize,
    path: &mut Vec<Stmt<'a>>,
) {
    let Some(stmt) = body.iter().find(|stmt| stmt.range().contains(offset)) else {
        return;
    };
    path.push(stmt);
    for block in blocks(stmt) {
        if let (Some(first), Some(last)) = (block.first(), block.last())
            && first.start() <= offset
            && offset < last.end()
        {
            statement_path(block, offset, path);
            return;
        }
    }
}

/// The enclosing top-level function, class, or `Class.member`.
fn definition(path: &[Stmt<'_>]) -> String {
    let mut names = path.iter().filter_map(|stmt| match stmt.classify() {
        ruff_python_ast::StmtKind::FunctionDef(node) => Some((node.name().as_str(), false)),
        ruff_python_ast::StmtKind::ClassDef(node) => Some((node.name().as_str(), true)),
        _ => None,
    });
    match (names.next(), names.next()) {
        (Some((class, true)), Some((member, _))) => format!("{class}.{member}"),
        (Some((name, _)), _) => name.to_owned(),
        (None, _) => String::new(),
    }
}

/// The statements of a scope, through compound statements but not into definitions.
fn scope_statements<'a>(body: ruff_python_ast::Suite<'a>, into: &mut Vec<Stmt<'a>>) {
    for stmt in body {
        into.push(stmt);
        if !matches!(
            stmt.classify(),
            ruff_python_ast::StmtKind::FunctionDef(_) | ruff_python_ast::StmtKind::ClassDef(_)
        ) {
            for block in blocks(stmt) {
                scope_statements(block, into);
            }
        }
    }
}

/// The statements of one scope, each with whether it only runs under a type checker:
/// inside `if TYPE_CHECKING:` or the other arms of `if not TYPE_CHECKING:`.
fn visible_statements<'a>(
    body: ruff_python_ast::Suite<'a>,
    hidden: bool,
    type_checking: &dyn Fn(Expr<'_>) -> bool,
    into: &mut Vec<(Stmt<'a>, bool)>,
) {
    for stmt in body {
        into.push((stmt, hidden));
        match stmt.classify() {
            ruff_python_ast::StmtKind::FunctionDef(_) | ruff_python_ast::StmtKind::ClassDef(_) => {}
            ruff_python_ast::StmtKind::If(node) => {
                let negated = match node.test().classify() {
                    ruff_python_ast::ExprKind::UnaryOp(test) if test.op() == ast::UnaryOp::Not => {
                        type_checking(test.operand())
                    }
                    _ => false,
                };
                let first = hidden || type_checking(node.test());
                visible_statements(node.body(), first, type_checking, into);
                for clause in node.elif_else_clauses() {
                    visible_statements(clause.body(), hidden || negated, type_checking, into);
                }
            }
            _ => {
                for block in blocks(stmt) {
                    visible_statements(block, hidden, type_checking, into);
                }
            }
        }
    }
}

/// The distinct names `definition` can give in a module. A definition that exists only
/// for a type checker never runs, so it is not one: every spelling of `TYPE_CHECKING`
/// counts (the name, an imported alias of it, and `X.TYPE_CHECKING`).
fn definitions(body: ruff_python_ast::Suite<'_>) -> BTreeSet<String> {
    fn name(stmt: Stmt<'_>) -> Option<&str> {
        match stmt.classify() {
            ruff_python_ast::StmtKind::FunctionDef(node) => Some(node.name().as_str()),
            ruff_python_ast::StmtKind::ClassDef(node) => Some(node.name().as_str()),
            _ => None,
        }
    }
    let mut aliases: HashSet<&str> = HashSet::from(["TYPE_CHECKING"]);
    let mut stack: Vec<Stmt<'_>> = body.iter().collect();
    while let Some(stmt) = stack.pop() {
        if let ruff_python_ast::StmtKind::ImportFrom(import) = stmt.classify() {
            aliases.extend(import.names().iter().filter_map(|alias| {
                (alias.name().as_str() == "TYPE_CHECKING")
                    .then(|| alias.asname().as_ref().map(|name| name.as_str()))
                    .flatten()
            }));
        }
        stack.extend(blocks(stmt).into_iter().flatten());
    }
    let type_checking = |test: Expr<'_>| match test.classify() {
        ruff_python_ast::ExprKind::Name(name) => aliases.contains(name.id()),
        ruff_python_ast::ExprKind::Attribute(attribute) => {
            attribute.attr().as_str() == "TYPE_CHECKING"
        }
        _ => false,
    };
    let mut top = Vec::new();
    visible_statements(body, false, &type_checking, &mut top);
    let (mut inside, mut outside) = (BTreeSet::new(), BTreeSet::new());
    for (stmt, hidden) in top {
        let names = if hidden { &mut inside } else { &mut outside };
        match stmt.classify() {
            ruff_python_ast::StmtKind::FunctionDef(node) => {
                names.insert(node.name().as_str().to_owned());
            }
            ruff_python_ast::StmtKind::ClassDef(node) => {
                let class = node.name().as_str();
                let mut members = Vec::new();
                visible_statements(node.body(), hidden, &type_checking, &mut members);
                let mut any = false;
                for (member, member_hidden) in members {
                    if let Some(member) = name(member) {
                        any = true;
                        let names = if member_hidden {
                            &mut inside
                        } else {
                            &mut outside
                        };
                        names.insert(format!("{class}.{member}"));
                    }
                }
                if !any {
                    let names = if hidden { &mut inside } else { &mut outside };
                    names.insert(class.to_owned());
                }
            }
            _ => {}
        }
    }
    outside
}

/// The expressions of a statement outside its nested statement lists.
fn header(stmt: Stmt<'_>) -> Vec<Expr<'_>> {
    match stmt.classify() {
        ruff_python_ast::StmtKind::FunctionDef(node) => node
            .decorator_list()
            .iter()
            .map(|decorator| decorator.expression())
            .chain(
                node.parameters()
                    .iter()
                    .flat_map(|parameter| [parameter.annotation(), parameter.default()])
                    .flatten(),
            )
            .chain(node.returns())
            .collect(),
        ruff_python_ast::StmtKind::ClassDef(node) => node
            .decorator_list()
            .iter()
            .map(|decorator| decorator.expression())
            .chain(class_bases(node))
            .collect(),
        ruff_python_ast::StmtKind::Return(node) => node.value().into_iter().collect(),
        ruff_python_ast::StmtKind::Delete(node) => node.targets().iter().collect(),
        ruff_python_ast::StmtKind::TypeAlias(node) => vec![node.value()],
        ruff_python_ast::StmtKind::Assign(node) => {
            node.targets().iter().chain([node.value()]).collect()
        }
        ruff_python_ast::StmtKind::AugAssign(node) => vec![node.target(), node.value()],
        ruff_python_ast::StmtKind::AnnAssign(node) => [node.target(), node.annotation()]
            .into_iter()
            .chain(node.value())
            .collect(),
        ruff_python_ast::StmtKind::For(node) => vec![node.target(), node.iter()],
        ruff_python_ast::StmtKind::While(node) => vec![node.test()],
        ruff_python_ast::StmtKind::If(node) => std::iter::once(node.test())
            .chain(
                node.elif_else_clauses()
                    .iter()
                    .filter_map(|clause| clause.test()),
            )
            .collect(),
        ruff_python_ast::StmtKind::With(node) => node
            .items()
            .iter()
            .flat_map(|item| [Some(item.context_expr()), item.optional_vars()])
            .flatten()
            .collect(),
        ruff_python_ast::StmtKind::Match(node) => std::iter::once(node.subject())
            .chain(node.cases().iter().filter_map(|case| case.guard()))
            .collect(),
        ruff_python_ast::StmtKind::Raise(node) => {
            node.exc().into_iter().chain(node.cause()).collect()
        }
        ruff_python_ast::StmtKind::Try(node) => node
            .handlers()
            .iter()
            .filter_map(|handler| handler.type_())
            .collect(),
        ruff_python_ast::StmtKind::Assert(node) => {
            std::iter::once(node.test()).chain(node.msg()).collect()
        }
        ruff_python_ast::StmtKind::Expr(node) => vec![node.value()],
        _ => Vec::new(),
    }
}

fn class_bases(class: ast::StmtClassDef<'_>) -> impl Iterator<Item = Expr<'_>> {
    class.arguments().into_iter().flat_map(|arguments| {
        arguments
            .args()
            .iter()
            .chain(arguments.keywords().iter().map(|keyword| keyword.value()))
    })
}

/// Calls `on_stmt` for every statement and `on_expr` for every expression. A statement
/// for which `on_stmt` returns false is not entered.
struct Each<S, E> {
    on_stmt: S,
    on_expr: E,
}

impl<'a, S: FnMut(Stmt<'a>) -> bool, E: FnMut(Expr<'a>)> Visitor<'a> for Each<S, E> {
    fn visit_stmt(&mut self, stmt: Stmt<'a>) {
        if (self.on_stmt)(stmt) {
            visitor::walk_stmt(self, stmt.classify());
        }
    }

    fn visit_expr(&mut self, expr: Expr<'a>) {
        (self.on_expr)(expr);
        visitor::walk_expr(self, expr.classify());
    }
}

fn walk<'a>(
    body: ruff_python_ast::Suite<'a>,
    on_stmt: impl FnMut(Stmt<'a>) -> bool,
    on_expr: impl FnMut(Expr<'a>),
) {
    let mut each = Each { on_stmt, on_expr };
    each.visit_body(body);
}

fn each_expr<'a>(roots: impl IntoIterator<Item = Expr<'a>>, on_expr: impl FnMut(Expr<'a>)) {
    let mut each = Each {
        on_stmt: |_: Stmt<'a>| true,
        on_expr,
    };
    for root in roots {
        each.visit_expr(root);
    }
}

/// Visits the statements and expressions of one scope: a nested function or class is
/// reported to `on_stmt` and not entered.
fn walk_scope<'a>(
    body: ruff_python_ast::Suite<'a>,
    mut on_stmt: impl FnMut(Stmt<'a>),
    on_expr: impl FnMut(Expr<'a>),
) {
    walk(
        body,
        |stmt| {
            on_stmt(stmt);
            !matches!(
                stmt.classify(),
                ruff_python_ast::StmtKind::FunctionDef(_) | ruff_python_ast::StmtKind::ClassDef(_)
            )
        },
        on_expr,
    );
}

fn is_super_call(expr: Expr<'_>) -> bool {
    matches!(expr.classify(), ruff_python_ast::ExprKind::Call(call) if matches!(&call.func().classify(), ruff_python_ast::ExprKind::Name(name) if name.id() == "super"))
}

/// Names and `self` attributes that the statements of one scope bind.
#[derive(Default)]
struct Bound {
    names: BTreeSet<String>,
    attributes: BTreeSet<String>,
}

impl Bound {
    fn of(body: ruff_python_ast::Suite<'_>) -> Self {
        let bound = RefCell::new(Self::default());
        walk_scope(
            body,
            |stmt| {
                let mut bound = bound.borrow_mut();
                match stmt.classify() {
                    ruff_python_ast::StmtKind::FunctionDef(node) => bound.name(node.name()),
                    ruff_python_ast::StmtKind::ClassDef(node) => bound.name(node.name()),
                    ruff_python_ast::StmtKind::Import(node) => {
                        for alias in node.names() {
                            match &alias.asname() {
                                Some(asname) => bound.name(*asname),
                                None => {
                                    let top = alias.name().as_str().split('.').next();
                                    bound.names.insert(top.unwrap_or_default().to_owned());
                                }
                            }
                        }
                    }
                    ruff_python_ast::StmtKind::ImportFrom(node) => {
                        for alias in node.names() {
                            bound.name(*alias.asname().as_ref().unwrap_or(&alias.name()));
                        }
                    }
                    ruff_python_ast::StmtKind::Assign(node) => {
                        node.targets().iter().for_each(|t| bound.target(t))
                    }
                    ruff_python_ast::StmtKind::AugAssign(node) => bound.target(node.target()),
                    ruff_python_ast::StmtKind::AnnAssign(node) => bound.target(node.target()),
                    ruff_python_ast::StmtKind::For(node) => bound.target(node.target()),
                    ruff_python_ast::StmtKind::With(node) => {
                        for item in node.items() {
                            if let Some(target) = &item.optional_vars() {
                                bound.target(*target);
                            }
                        }
                    }
                    ruff_python_ast::StmtKind::Try(node) => {
                        for handler in node.handlers() {
                            if let Some(name) = &handler.name() {
                                bound.name(*name);
                            }
                        }
                    }
                    _ => {}
                }
            },
            |expr| {
                if let ruff_python_ast::ExprKind::Named(named) = expr.classify() {
                    bound.borrow_mut().target(named.target());
                }
            },
        );
        bound.into_inner()
    }

    fn name(&mut self, name: ast::Identifier<'_>) {
        self.names.insert(name.as_str().to_owned());
    }

    fn target(&mut self, target: Expr<'_>) {
        match target.classify() {
            ruff_python_ast::ExprKind::Name(name) => {
                self.names.insert(name.id().to_owned());
            }
            ruff_python_ast::ExprKind::Tuple(tuple) => {
                tuple.elts().iter().for_each(|elt| self.target(elt))
            }
            ruff_python_ast::ExprKind::List(list) => {
                list.elts().iter().for_each(|elt| self.target(elt))
            }
            ruff_python_ast::ExprKind::Starred(starred) => self.target(starred.value()),
            ruff_python_ast::ExprKind::Attribute(attribute) => {
                if matches!(attribute.value().classify(), ruff_python_ast::ExprKind::Name(name) if matches!(name.id(), "self" | "cls"))
                {
                    self.attributes.insert(attribute.attr().as_str().to_owned());
                }
            }
            _ => {}
        }
    }
}

/// How the statements of one scope leave it and what they rely on.
#[derive(Default)]
struct Flow {
    /// A `return` or `raise`.
    terminates: bool,
    /// A `return` with a value other than `None`.
    returns_value: bool,
    yields: bool,
    calls_super: bool,
}

impl Flow {
    fn of(body: ruff_python_ast::Suite<'_>) -> Self {
        let flow = RefCell::new(Self::default());
        walk_scope(
            body,
            |stmt| {
                let mut flow = flow.borrow_mut();
                match stmt.classify() {
                    ruff_python_ast::StmtKind::Return(node) => {
                        flow.terminates = true;
                        flow.returns_value |= node.value().is_some_and(|value| {
                            !matches!(value.classify(), ruff_python_ast::ExprKind::NoneLiteral(_))
                        });
                    }
                    ruff_python_ast::StmtKind::Raise(_) => flow.terminates = true,
                    _ => {}
                }
            },
            |expr| {
                let mut flow = flow.borrow_mut();
                flow.yields |= matches!(
                    expr.classify(),
                    ruff_python_ast::ExprKind::Yield(_) | ruff_python_ast::ExprKind::YieldFrom(_)
                );
                flow.calls_super |= is_super_call(expr);
            },
        );
        flow.into_inner()
    }
}

/// Every name and attribute name read or written under the statements.
fn references(body: ruff_python_ast::Suite<'_>, into: &mut HashSet<String>) {
    walk(
        body,
        |_| true,
        |expr| match expr.classify() {
            ruff_python_ast::ExprKind::Name(name) => {
                into.insert(name.id().to_owned());
            }
            ruff_python_ast::ExprKind::Attribute(attribute) => {
                into.insert(attribute.attr().as_str().to_owned());
            }
            _ => {}
        },
    );
}

/// The dotted module named by an import, resolved against the importing module.
fn absolute_import(
    importer: &str,
    is_package: bool,
    level: u32,
    module: Option<&str>,
) -> Option<String> {
    if level == 0 {
        return module.map(str::to_owned);
    }
    let mut package: Vec<&str> = importer.split('.').collect();
    if !is_package {
        package.pop();
    }
    for _ in 1..level {
        package.pop()?;
    }
    package.extend(module);
    (!package.is_empty()).then(|| package.join("."))
}

/// Every import statement at any depth, with the absolute module names it loads:
/// the named module, its parent packages, and each imported name that may be a submodule.
fn imported_names<'a>(
    body: ruff_python_ast::Suite<'a>,
    importer: &str,
    is_package: bool,
) -> Vec<(Stmt<'a>, Vec<String>)> {
    fn with_parents(name: &str, into: &mut Vec<String>) {
        let mut end = 0;
        for part in name.split('.') {
            end += part.len();
            into.push(name[..end].to_owned());
            end += 1;
        }
    }
    let mut found = Vec::new();
    walk(
        body,
        |stmt| {
            let mut names = Vec::new();
            match stmt.classify() {
                ruff_python_ast::StmtKind::Import(node) => {
                    for alias in node.names() {
                        with_parents(alias.name().as_str(), &mut names);
                    }
                }
                ruff_python_ast::StmtKind::ImportFrom(node) => {
                    let module = node.module().as_ref().map(|name| name.as_str());
                    if let Some(base) = absolute_import(importer, is_package, node.level(), module)
                    {
                        with_parents(&base, &mut names);
                        for alias in node.names() {
                            names.push(format!("{base}.{}", alias.name().as_str()));
                        }
                    }
                }
                _ => return true,
            }
            found.push((stmt, names));
            false
        },
        |_| {},
    );
    found
}

/// A statement that is never the construct to take out.
fn fixed(stmt: Stmt<'_>) -> bool {
    match stmt.classify() {
        ruff_python_ast::StmtKind::Pass(_) => true,
        ruff_python_ast::StmtKind::Expr(node) => node.value().is_string_literal_expr(),
        ruff_python_ast::StmtKind::ImportFrom(node) => node
            .module()
            .as_ref()
            .is_some_and(|module| module.as_str() == "__future__"),
        _ => false,
    }
}

/// Methods whose statements decide what an instance holds.
const CONSTRUCTORS: [&str; 4] = ["__init__", "__new__", "__post_init__", "__init_subclass__"];

/// Names of one module that were taken out or derive from something taken out, each
/// with its cause, and the local names that refer to other source modules.
#[derive(Default)]
struct Taint {
    names: HashMap<String, String>,
    modules: HashMap<String, PathBuf>,
}

/// A replacement of part of one source text. Applying it keeps the line count.
struct Edit {
    file: PathBuf,
    range: TextRange,
    replacement: String,
}

/// A diagnostic placed in its source, before anything is taken out for its pass.
struct Finding {
    record: Blocker,
    /// The location chain with canonical paths, innermost last.
    sites: Vec<(PathBuf, Location)>,
    /// Imported names to drop instead of the whole import statement.
    lost_imports: Vec<String>,
}

struct KnownModule {
    name: String,
    display: String,
    first_party: bool,
    is_package: bool,
    imports: Vec<String>,
}

struct Driver {
    entry: PathBuf,
    roots: Vec<PathBuf>,
    /// Edited sources by canonical path.
    overlay: SourceOverlay,
    known: BTreeMap<PathBuf, KnownModule>,
    by_name: HashMap<String, PathBuf>,
    /// Module-level names taken out of each module.
    failed: HashMap<PathBuf, BTreeSet<String>>,
    /// Class members taken out, by class name.
    class_members: HashMap<String, BTreeSet<String>>,
    /// Local names taken out of a function, by the function's site.
    locals: HashMap<(PathBuf, Site), BTreeSet<String>>,
    /// Classes that lost a member or part of a constructor.
    damaged: HashSet<(PathBuf, Site)>,
    /// Every name mentioned in code that was taken out. A definition whose uses are
    /// gone can fail to infer its parameter types.
    lost_references: HashSet<String>,
    removed: HashMap<PathBuf, HashSet<Site>>,
    stubbed: HashMap<PathBuf, HashSet<Site>>,
    records: Vec<(Blocker, Option<PathBuf>)>,
    seen: HashSet<(String, u32, u32, String)>,
    taint: RefCell<HashMap<PathBuf, Rc<Taint>>>,
    taint_in_progress: RefCell<HashSet<PathBuf>>,
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

fn source_file(base: &Path) -> Option<PathBuf> {
    let package = base.join("__init__.py");
    if package.is_file() {
        return Some(canonical(&package));
    }
    let module = base.with_extension("py");
    module.is_file().then(|| canonical(&module))
}

impl Driver {
    fn new(entry: &Path, module_root: Option<&Path>, options: &CompileOptions) -> Self {
        let entry = canonical(entry);
        let mut roots: Vec<PathBuf> = module_root
            .map(Path::to_owned)
            .or_else(|| entry.parent().map(Path::to_owned))
            .into_iter()
            .collect();
        roots.extend(options.extension_paths.iter().cloned());
        Self {
            entry,
            roots,
            overlay: SourceOverlay::default(),
            known: BTreeMap::new(),
            by_name: HashMap::new(),
            failed: HashMap::new(),
            class_members: HashMap::new(),
            locals: HashMap::new(),
            damaged: HashSet::new(),
            lost_references: HashSet::new(),
            removed: HashMap::new(),
            stubbed: HashMap::new(),
            records: Vec::new(),
            seen: HashSet::new(),
            taint: RefCell::default(),
            taint_in_progress: RefCell::default(),
        }
    }

    fn learn(&mut self, modules: Vec<LoadedModule>) {
        for module in modules {
            let first_party = module.first_party && module.path.is_file();
            let path = if first_party {
                canonical(&module.path)
            } else {
                module.path.clone()
            };
            self.by_name.insert(module.name.clone(), path.clone());
            self.known.insert(
                path,
                KnownModule {
                    name: module.name,
                    display: module.path.display().to_string(),
                    first_party,
                    is_package: module.is_package,
                    imports: module.imports,
                },
            );
        }
    }

    /// The path of a source as the compiler prints it.
    fn shown(&self, file: &Path) -> String {
        match self.known.get(file) {
            Some(module) => module.display.clone(),
            None => file.display().to_string(),
        }
    }

    /// The current text of an editable source: valid UTF-8 without a byte order mark.
    fn text(&self, file: &Path) -> Option<String> {
        if self
            .known
            .get(file)
            .is_some_and(|module| !module.first_party)
        {
            return None;
        }
        let bytes = match self.overlay.get(file) {
            Some(bytes) => bytes.clone(),
            None => std::fs::read(file).ok()?,
        };
        let text = String::from_utf8(bytes).ok()?;
        Some(match text.strip_prefix('\u{feff}') {
            Some(stripped) => stripped.to_owned(),
            None => text,
        })
    }

    fn parse(
        &self,
        file: &Path,
    ) -> Option<(String, ruff_python_parser::Parsed<ast::kind::ModModule>)> {
        let text = self.text(file)?;
        let suite = ruff_python_parser::parse_module(&text).ok()?;
        Some((text, suite))
    }

    /// Dotted name and whether the file is a package initializer.
    fn module_identity(&self, file: &Path) -> (String, bool) {
        if let Some(module) = self.known.get(file) {
            return (module.name.clone(), module.is_package);
        }
        if !file.is_file() {
            return (String::new(), false);
        }
        let is_package = file.file_name().is_some_and(|name| name == "__init__.py");
        let mut parts = Vec::new();
        if !is_package && let Some(stem) = file.file_stem() {
            parts.push(stem.to_string_lossy().into_owned());
        }
        let mut directory = file.parent();
        while let Some(current) = directory
            && current.join("__init__.py").is_file()
            && let Some(name) = current.file_name()
        {
            parts.push(name.to_string_lossy().into_owned());
            directory = current.parent();
        }
        parts.reverse();
        (parts.join("."), is_package)
    }

    /// The source file an import names, when it is a source module of this program.
    fn resolve(&self, importer: &Path, level: u32, module: Option<&str>) -> Option<PathBuf> {
        let parts = module.into_iter().flat_map(|name| name.split('.'));
        if level > 0 {
            let mut base = importer.parent()?;
            for _ in 1..level {
                base = base.parent()?;
            }
            let mut base = base.to_owned();
            base.extend(parts);
            return source_file(&base);
        }
        if let Some(path) = self.by_name.get(module?) {
            return Some(path.clone());
        }
        let parts: Vec<_> = parts.collect();
        self.roots.iter().find_map(|root| {
            let mut base = root.clone();
            base.extend(&parts);
            source_file(&base)
        })
    }

    /// Module-level names of a file that are gone or derive from something gone.
    fn module_taint(&self, file: &Path) -> Rc<Taint> {
        if let Some(taint) = self.taint.borrow().get(file) {
            return Rc::clone(taint);
        }
        let mut taint = Taint::default();
        for name in self.failed.get(file).into_iter().flatten() {
            taint.names.insert(name.clone(), name.clone());
        }
        // An import cycle sees only what the other module lost directly.
        if !self.taint_in_progress.borrow_mut().insert(file.to_owned()) {
            return Rc::new(taint);
        }
        if let Some((_, body)) = self.parse(file) {
            let body = body.suite();
            self.import_taint(file, body, &mut taint);
            self.derive_taint(body, &mut taint);
        }
        self.taint_in_progress.borrow_mut().remove(file);
        let taint = Rc::new(taint);
        self.taint
            .borrow_mut()
            .insert(file.to_owned(), Rc::clone(&taint));
        taint
    }

    fn import_taint(&self, file: &Path, body: ruff_python_ast::Suite<'_>, taint: &mut Taint) {
        let mut imports = Vec::new();
        walk(
            body,
            |stmt| {
                if matches!(
                    stmt.classify(),
                    ruff_python_ast::StmtKind::Import(_) | ruff_python_ast::StmtKind::ImportFrom(_)
                ) {
                    imports.push(stmt);
                }
                true
            },
            |_| {},
        );
        for stmt in imports {
            match stmt.classify() {
                ruff_python_ast::StmtKind::ImportFrom(node) => {
                    let module = node.module().as_ref().map(|name| name.as_str());
                    let Some(source) = self.resolve(file, node.level(), module) else {
                        continue;
                    };
                    let gone = self.module_taint(&source);
                    for alias in node.names() {
                        let name = alias.name().as_str();
                        let local = alias.asname().as_ref().unwrap_or(&alias.name()).as_str();
                        if name == "*" {
                            for (name, cause) in &gone.names {
                                taint.names.entry(name.clone()).or_insert(cause.clone());
                            }
                        } else if let Some(cause) = gone.names.get(name) {
                            taint.names.entry(local.to_owned()).or_insert(cause.clone());
                        } else {
                            let submodule = match module {
                                Some(module) => format!("{module}.{name}"),
                                None => name.to_owned(),
                            };
                            if let Some(path) = self.resolve(file, node.level(), Some(&submodule)) {
                                taint.modules.insert(local.to_owned(), path);
                            }
                        }
                    }
                }
                ruff_python_ast::StmtKind::Import(node) => {
                    for alias in node.names() {
                        // `import a.b` binds `a`; `import a.b as c` binds the module `a.b`.
                        let (local, module) = match &alias.asname() {
                            Some(asname) => (asname.as_str(), alias.name().as_str()),
                            None => {
                                let top =
                                    alias.name().as_str().split('.').next().unwrap_or_default();
                                (top, top)
                            }
                        };
                        if let Some(path) = self.resolve(file, 0, Some(module)) {
                            taint.modules.insert(local.to_owned(), path);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// A class with a tainted base, a value computed from a tainted name, and a function
    /// whose decorators or declared result mention one are tainted as well.
    fn derive_taint(&self, body: ruff_python_ast::Suite<'_>, taint: &mut Taint) {
        let mut statements = Vec::new();
        scope_statements(body, &mut statements);
        loop {
            let mut changed = false;
            for stmt in &statements {
                let (names, sources): (Vec<&str>, Vec<Expr<'_>>) = match stmt.classify() {
                    ruff_python_ast::StmtKind::ClassDef(node) => {
                        (vec![node.name().as_str()], header(*stmt))
                    }
                    ruff_python_ast::StmtKind::FunctionDef(node) => (
                        vec![node.name().as_str()],
                        node.decorator_list()
                            .iter()
                            .map(|decorator| decorator.expression())
                            .chain(node.returns())
                            .collect(),
                    ),
                    ruff_python_ast::StmtKind::Assign(node) => (
                        node.targets()
                            .iter()
                            .filter_map(|target| Some(target.as_name_expr()?.id()))
                            .collect(),
                        vec![node.value()],
                    ),
                    ruff_python_ast::StmtKind::AnnAssign(node) => (
                        node.target()
                            .as_name_expr()
                            .map(|name| name.id())
                            .into_iter()
                            .collect(),
                        node.value().into_iter().collect(),
                    ),
                    _ => continue,
                };
                if names.iter().all(|name| taint.names.contains_key(*name)) {
                    continue;
                }
                if let Some(cause) = self.mention(sources, &taint.names, &taint.modules, &[]) {
                    for name in names {
                        taint.names.entry(name.to_owned()).or_insert(cause.clone());
                    }
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// The first read of something taken out, as the cause of a cascade.
    fn mention<'a>(
        &self,
        roots: impl IntoIterator<Item = Expr<'a>>,
        names: &HashMap<String, String>,
        modules: &HashMap<String, PathBuf>,
        own_classes: &[String],
    ) -> Option<String> {
        let lost_member = |class: &str, member: &str| {
            self.class_members
                .get(class)
                .is_some_and(|members| members.contains(member))
        };
        let own_member = |member: &str| own_classes.iter().any(|class| lost_member(class, member));
        let mut cause = None;
        each_expr(roots, |expr| {
            if cause.is_some() {
                return;
            }
            match expr.classify() {
                ruff_python_ast::ExprKind::Name(name)
                    if !matches!(name.ctx(), ast::ExprContext::Store) =>
                {
                    cause = names.get(name.id()).cloned();
                }
                ruff_python_ast::ExprKind::Attribute(attribute)
                    if !matches!(attribute.ctx(), ast::ExprContext::Store) =>
                {
                    let member = attribute.attr().as_str();
                    match attribute.value().classify() {
                        ruff_python_ast::ExprKind::Name(base) => {
                            let base = base.id();
                            if let Some(module) = modules.get(base) {
                                cause = self.module_taint(module).names.get(member).cloned();
                            } else if matches!(base, "self" | "cls") && own_member(member)
                                || lost_member(base, member)
                            {
                                cause = Some(format!("{base}.{member}"));
                            }
                        }
                        receiver if is_super_call(receiver.view()) && own_member(member) => {
                            cause = Some(format!("super().{member}"));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        });
        cause
    }

    /// A class and the classes it names as bases, transitively within its module.
    fn class_family(body: ruff_python_ast::Suite<'_>, class: ast::StmtClassDef<'_>) -> Vec<String> {
        let mut classes = HashMap::new();
        walk(
            body,
            |stmt| {
                if let ruff_python_ast::StmtKind::ClassDef(node) = stmt.classify() {
                    classes.insert(node.name().as_str(), node);
                }
                true
            },
            |_| {},
        );
        let mut family = vec![class.name().as_str().to_owned()];
        let mut next = 0;
        while let Some(name) = family.get(next).cloned() {
            next += 1;
            let Some(node) = classes.get(name.as_str()) else {
                continue;
            };
            each_expr(class_bases(*node), |expr| {
                let base = match expr.classify() {
                    ruff_python_ast::ExprKind::Name(name) => name.id(),
                    ruff_python_ast::ExprKind::Attribute(attribute) => attribute.attr().as_str(),
                    _ => return,
                };
                if !family.iter().any(|known| known == base) {
                    family.push(base.to_owned());
                }
            });
        }
        family
    }

    /// Why a diagnostic at the innermost statement of `path` follows from code already
    /// taken out, and which imported names of that statement are gone.
    fn cascade(
        &self,
        file: &Path,
        text: &str,
        body: ruff_python_ast::Suite<'_>,
        path: &[Stmt<'_>],
        offset: TextSize,
    ) -> Option<(String, Vec<String>)> {
        let stmt = *path.last()?;
        let taint = self.module_taint(file);
        if let ruff_python_ast::StmtKind::ImportFrom(node) = stmt.classify()
            && let Some(source) = self.resolve(
                file,
                node.level(),
                node.module().as_ref().map(|name| name.as_str()),
            )
        {
            let gone = self.module_taint(&source);
            let lost: Vec<String> = node
                .names()
                .iter()
                .map(|alias| alias.name().as_str())
                .filter(|name| gone.names.contains_key(*name))
                .map(str::to_owned)
                .collect();
            if let Some(first) = lost.first() {
                return Some((gone.names[first].clone(), lost));
            }
        }
        let mut own_classes = Vec::new();
        for class in path.iter().filter_map(|stmt| stmt.as_class_def_stmt()) {
            if let Some(cause) = self.mention(class_bases(class), &taint.names, &taint.modules, &[])
            {
                return Some((cause, Vec::new()));
            }
            own_classes.extend(Self::class_family(body, class));
        }
        let mut names = taint.names.clone();
        let functions: Vec<_> = path
            .iter()
            .filter_map(|stmt| stmt.as_function_def_stmt())
            .collect();
        for function in &functions {
            let key = (file.to_owned(), site(text, function.start()));
            for name in self.locals.get(&key).into_iter().flatten() {
                names.entry(name.clone()).or_insert_with(|| name.clone());
            }
        }
        if let Some(outermost) = functions.first() {
            self.spread(*outermost, &mut names, &taint.modules, &own_classes);
        }
        if let Some(cause) = self.mention(header(stmt), &names, &taint.modules, &own_classes) {
            return Some((cause, Vec::new()));
        }
        // A diagnostic on a definition as a whole, not on one of its expressions.
        let (name, decorators) = match stmt.classify() {
            ruff_python_ast::StmtKind::FunctionDef(node) => (&node.name(), &node.decorator_list()),
            ruff_python_ast::StmtKind::ClassDef(node) => (&node.name(), &node.decorator_list()),
            _ => return None,
        };
        if offset > name.end() || decorators.iter().any(|d| d.range().contains(offset)) {
            return None;
        }
        let name = name.as_str();
        if self
            .damaged
            .contains(&(file.to_owned(), site(text, stmt.start())))
        {
            return Some((format!("members of {name}"), Vec::new()));
        }
        // What the checker infers for a definition depends on all of its code.
        let (first, last) = (site(text, stmt.start()).0, site(text, stmt.end()).0);
        if self
            .removed
            .get(file)
            .is_some_and(|sites| sites.iter().any(|&(line, _)| first < line && line <= last))
        {
            return Some((format!("code taken out of {name}"), Vec::new()));
        }
        self.lost_references
            .contains(name)
            .then(|| (format!("uses of {name}"), Vec::new()))
    }

    /// Adds the local names of a function that receive a tainted value.
    fn spread(
        &self,
        function: ast::StmtFunctionDef<'_>,
        names: &mut HashMap<String, String>,
        modules: &HashMap<String, PathBuf>,
        own_classes: &[String],
    ) {
        fn parameters<'a>(
            function: ast::StmtFunctionDef<'a>,
            flows: &mut Vec<(BTreeSet<String>, Expr<'a>)>,
        ) {
            for parameter in function.parameters().iter() {
                if let Some(annotation) = parameter.annotation() {
                    let name = parameter.name().as_str().to_owned();
                    flows.push((BTreeSet::from([name]), annotation));
                }
            }
        }
        fn targets<'a>(targets: impl IntoIterator<Item = Expr<'a>>) -> BTreeSet<String> {
            let mut bound = Bound::default();
            targets.into_iter().for_each(|target| bound.target(target));
            bound.names
        }
        let flows = RefCell::new(Vec::new());
        parameters(function, &mut flows.borrow_mut());
        walk(
            function.body(),
            |stmt| {
                let mut flows = flows.borrow_mut();
                match stmt.classify() {
                    ruff_python_ast::StmtKind::Assign(node) => {
                        flows.push((targets(node.targets()), node.value()))
                    }
                    ruff_python_ast::StmtKind::AugAssign(node) => {
                        flows.push((targets([node.target()]), node.value()))
                    }
                    ruff_python_ast::StmtKind::AnnAssign(node) => {
                        if let Some(value) = node.value() {
                            flows.push((targets([node.target()]), value));
                        }
                    }
                    ruff_python_ast::StmtKind::For(node) => {
                        flows.push((targets([node.target()]), node.iter()))
                    }
                    ruff_python_ast::StmtKind::With(node) => {
                        for item in node.items() {
                            if let Some(target) = item.optional_vars() {
                                flows.push((targets([target]), item.context_expr()));
                            }
                        }
                    }
                    ruff_python_ast::StmtKind::FunctionDef(node) => parameters(node, &mut flows),
                    _ => {}
                }
                true
            },
            |expr| {
                if let ruff_python_ast::ExprKind::Named(named) = expr.classify() {
                    flows
                        .borrow_mut()
                        .push((targets([named.target()]), named.value()));
                }
            },
        );
        let flows = flows.into_inner();
        loop {
            let mut changed = false;
            for (targets, source) in &flows {
                if targets.iter().all(|target| names.contains_key(target)) {
                    continue;
                }
                if let Some(cause) = self.mention([*source], names, modules, own_classes) {
                    for target in targets {
                        names.entry(target.clone()).or_insert(cause.clone());
                    }
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn record_unlocated(&mut self, message: &str) {
        let message = message.lines().next().unwrap_or_default().to_owned();
        if self.seen.insert((String::new(), 0, 0, message.clone())) {
            let record = Blocker {
                file: String::new(),
                line: 0,
                column: 0,
                message,
                module: String::new(),
                definition: String::new(),
                cascade: false,
                cause: None,
            };
            self.records.push((record, None));
        }
    }

    /// Places a diagnostic in the sources its pass was checked with.
    fn place(&self, report: &Diagnosed) -> Option<Finding> {
        let sites: Vec<_> = report
            .chain
            .iter()
            .map(|location| (canonical(Path::new(&location.file)), location.clone()))
            .collect();
        let (file, location) = sites.last()?;
        let (line, column) = (&location.line, &location.column);
        let mut record = Blocker {
            file: location.file.clone(),
            line: *line,
            column: *column,
            message: report.message.clone(),
            module: self.module_identity(file).0,
            definition: String::new(),
            cascade: false,
            cause: None,
        };
        let mut lost_imports = Vec::new();
        if let Some((text, body)) = self.parse(file)
            && let Some(offset) = offset_at(&text, *line, *column)
        {
            let body = body.suite();
            let mut path = Vec::new();
            statement_path(body, offset, &mut path);
            record.definition = definition(&path);
            if let Some((cause, lost)) = self.cascade(file, &text, body, &path, offset) {
                record.cascade = true;
                record.cause = Some(cause);
                lost_imports = lost;
            }
        }
        Some(Finding {
            record,
            sites,
            lost_imports,
        })
    }

    /// Where the initializer of each module stopped in this pass: the start of its
    /// first statement outside a function that holds a report, and which report.
    fn halts<'a>(
        &self,
        reports: impl Iterator<Item = &'a Diagnosed>,
    ) -> BTreeMap<PathBuf, (TextSize, usize)> {
        let mut halts = BTreeMap::new();
        for (index, report) in reports.enumerate() {
            for location in &report.chain {
                let file = canonical(Path::new(&location.file));
                let Some((text, body)) = self.parse(&file) else {
                    continue;
                };
                let body = body.suite();
                let Some(offset) = offset_at(&text, location.line, location.column) else {
                    continue;
                };
                let mut path = Vec::new();
                statement_path(body, offset, &mut path);
                let Some(top) = path.first().map(|stmt| stmt.start()) else {
                    continue;
                };
                if path.iter().any(|stmt| stmt.is_function_def_stmt()) {
                    continue;
                }
                let halt = halts.entry(file).or_insert((top, index));
                if top < halt.0 {
                    *halt = (top, index);
                }
            }
        }
        halts
    }

    /// The module-level statements that hold one of `reports`, each with the first such
    /// report.
    fn statements<'a>(
        &self,
        reports: impl Iterator<Item = (usize, &'a Diagnosed)>,
    ) -> BTreeMap<(PathBuf, TextSize), usize> {
        let mut statements = BTreeMap::new();
        for (index, report) in reports {
            let Some(location) = report.chain.last() else {
                continue;
            };
            let file = canonical(Path::new(&location.file));
            let top = self.parse(&file).and_then(|(text, body)| {
                let body = body.suite();
                let offset = offset_at(&text, location.line, location.column)?;
                let mut path = Vec::new();
                statement_path(body, offset, &mut path);
                let inside = path.iter().any(|stmt| stmt.is_function_def_stmt());
                path.first().filter(|_| !inside).map(|stmt| stmt.start())
            });
            if let Some(top) = top {
                statements.entry((file, top)).or_insert(index);
            }
        }
        statements
    }

    /// The module and name of the module value that `name` is in `file`, through the
    /// imports that pass it on.
    fn value_owner(&self, file: &Path, name: &str, hops: usize) -> Option<(PathBuf, String)> {
        let (_, body) = self.parse(file)?;
        let body = body.suite();
        let mut statements = Vec::new();
        scope_statements(body, &mut statements);
        let import = statements.iter().find_map(|stmt| {
            let node = stmt.as_import_from_stmt()?;
            let alias = node
                .names()
                .iter()
                .find(|alias| alias.asname().as_ref().unwrap_or(&alias.name()).as_str() == name)?;
            Some((node, alias.name().as_str()))
        });
        let Some((node, original)) = import else {
            return Some((file.to_owned(), name.to_owned()));
        };
        let module = node.module().as_ref().map(|name| name.as_str());
        let source = self.resolve(file, node.level(), module)?;
        if hops == 0 {
            return None;
        }
        self.value_owner(&source, original, hops - 1)
    }

    /// The module value read at `offset` of `file`: a name, an attribute of an imported
    /// module, or the value whose attribute or method is used.
    fn value_read(
        &self,
        file: &Path,
        body: ruff_python_ast::Suite<'_>,
        offset: TextSize,
    ) -> Option<(PathBuf, String)> {
        let mut read = None;
        walk(
            body,
            |_| true,
            |expr| {
                if read.is_none()
                    && expr.start() == offset
                    && matches!(
                        expr.classify(),
                        ruff_python_ast::ExprKind::Name(_)
                            | ruff_python_ast::ExprKind::Attribute(_)
                    )
                {
                    read = Some(expr);
                }
            },
        );
        match (read?).classify() {
            ruff_python_ast::ExprKind::Name(name) => self.value_owner(file, name.id(), IMPORT_HOPS),
            ruff_python_ast::ExprKind::Attribute(outer) => {
                // The leftmost name of `base.first.second` and the attribute next to it.
                let mut attribute = outer;
                let base = loop {
                    match attribute.value().classify() {
                        ruff_python_ast::ExprKind::Name(base) => break base,
                        ruff_python_ast::ExprKind::Attribute(inner) => attribute = inner,
                        _ => return None,
                    }
                };
                let mut statements = Vec::new();
                scope_statements(body, &mut statements);
                let module = statements.iter().find_map(|stmt| match stmt.classify() {
                    ruff_python_ast::StmtKind::Import(node) => {
                        node.names().iter().find_map(|alias| {
                            let bound = alias
                                .asname()
                                .as_ref()
                                .map_or(alias.name().as_str(), |n| n.as_str());
                            (bound == base.id())
                                .then(|| self.resolve(file, 0, Some(alias.name().as_str())))
                                .flatten()
                        })
                    }
                    ruff_python_ast::StmtKind::ImportFrom(node) => {
                        node.names().iter().find_map(|alias| {
                            let bound = alias.asname().as_ref().unwrap_or(&alias.name()).as_str();
                            let package = node.module().as_ref().map(|name| name.as_str());
                            let member = match package {
                                Some(package) => format!("{package}.{}", alias.name().as_str()),
                                None => alias.name().as_str().to_owned(),
                            };
                            (bound == base.id())
                                .then(|| self.resolve(file, node.level(), Some(&member)))
                                .flatten()
                        })
                    }
                    _ => None,
                });
                // An attribute of a module, or else of a module value.
                match module {
                    Some(module) => {
                        self.value_owner(&module, attribute.attr().as_str(), IMPORT_HOPS)
                    }
                    None => self.value_owner(file, base.id(), IMPORT_HOPS),
                }
            }
            _ => None,
        }
    }

    /// A module value reported as uninitialized because of its module's initializer in
    /// this pass: the initializer stopped at a refused statement, the one that binds
    /// the value or an earlier one, or it left the statement that binds the value to
    /// the Python runtime. The report is gone once that statement is taken out; if it
    /// is not, it comes back. Gives the report that names the statement.
    fn waits_on_initializer(
        &self,
        report: &Diagnosed,
        halts: &BTreeMap<PathBuf, (TextSize, usize)>,
        deferred: &BTreeMap<(PathBuf, TextSize), usize>,
    ) -> Option<usize> {
        if report.message != UNINITIALIZED {
            return None;
        }
        let location = report.chain.last()?;
        let file = canonical(Path::new(&location.file));
        let (text, body) = self.parse(&file)?;
        let body = body.suite();
        let offset = offset_at(&text, location.line, location.column)?;
        let (owner, name) = self.value_read(&file, body, offset)?;
        let (_, body) = self.parse(&owner)?;
        let body = body.suite();
        let binding = body
            .iter()
            .enumerate()
            .find(|(index, _)| {
                Bound::of(body.slice(*index..*index + 1))
                    .names
                    .contains(&name)
            })?
            .1
            .start();
        match halts.get(&owner) {
            Some(&(halt, shown_by)) if binding >= halt => Some(shown_by),
            _ => deferred.get(&(owner, binding)).copied(),
        }
    }

    /// Records the diagnostics of one pass and takes their constructs out of the
    /// sources. False when the pass left nothing that can be taken out.
    fn take_out(
        &mut self,
        reports: &[Diagnosed],
        provisional: &[Diagnosed],
        deferred: &[Diagnosed],
    ) -> bool {
        let stopping = reports.len() + provisional.len();
        let all: Vec<&Diagnosed> = reports.iter().chain(provisional).chain(deferred).collect();
        let halts = self.halts(all[..stopping].iter().copied());
        let deferred = self.statements(all.iter().copied().enumerate().skip(stopping));
        let waiting: Vec<Option<usize>> = reports
            .iter()
            .map(|report| self.waits_on_initializer(report, &halts, &deferred))
            .collect();
        let mut listed: Vec<&Diagnosed> = reports
            .iter()
            .zip(&waiting)
            .filter(|(_, waits)| waits.is_none())
            .map(|(report, _)| report)
            .collect();
        // A module of a package may leave a statement that needs Python objects to the
        // Python runtime, and then only the readers of its value are reported. The
        // statement is what blocks them, so it is listed and taken out in their place.
        let needed: BTreeSet<usize> = waiting
            .iter()
            .flatten()
            .copied()
            .filter(|&shown_by| shown_by >= reports.len())
            .collect();
        listed.extend(needed.into_iter().map(|shown_by| all[shown_by]));
        // Reports that only wait on each other are taken as they are.
        if listed.is_empty() {
            listed = reports.iter().collect();
        }
        // Every report describes the sources as they were checked, so place them all
        // before the first edit and its bookkeeping.
        let findings: Vec<Finding> = listed
            .into_iter()
            .filter_map(|report| self.place(report))
            .collect();
        let mut edits = Vec::new();
        for finding in findings {
            if self.take_layout_reason(&finding, &mut edits) {
                continue;
            }
            let record = &finding.record;
            let key = (
                record.file.clone(),
                record.line,
                record.column,
                record.message.clone(),
            );
            let innermost = finding.sites.len() - 1;
            let taken = finding
                .sites
                .iter()
                .enumerate()
                .rev()
                .find(|(index, (file, location))| {
                    let lost = if *index == innermost {
                        finding.lost_imports.as_slice()
                    } else {
                        &[]
                    };
                    self.take_statement(file, location.line, location.column, lost, &mut edits)
                })
                .map(|(index, _)| index);
            let file = &finding.sites[innermost].0;
            if self.seen.insert(key) {
                self.records
                    .push((finding.record.clone(), Some(file.clone())));
            }
            let failed = self.module_identity(file).0;
            match taken {
                Some(index) if index == innermost => {}
                // The construct cannot be taken out of its own module, so the import
                // that leads to it goes, and the importer waits on the module.
                Some(index) => {
                    let (importer, location) = &finding.sites[index];
                    self.record_import(importer, location, &record.message, Some(&failed));
                }
                None => {
                    self.fail_module(file, &record.message, true, &mut edits);
                }
            }
        }
        if edits.is_empty()
            && let Some(primary) = reports.first()
            && primary.chain.is_empty()
        {
            self.record_unlocated(&primary.message);
        }
        if edits.is_empty() {
            return false;
        }
        self.apply(edits);
        true
    }

    /// A use of a class without a fixed layout names the first reason, with its location.
    /// The reason is the blocker: it is listed and taken out, and the use is listed as its
    /// cascade. False when the report is not of this form or the reason cannot be taken out.
    fn take_layout_reason(&mut self, finding: &Finding, edits: &mut Vec<Edit>) -> bool {
        let Some((class, root, location)) = layout_failure(&finding.record.message) else {
            return false;
        };
        let reason = Diagnosed {
            chain: vec![location.clone()],
            message: root.to_owned(),
        };
        let Some(placed) = self.place(&reason) else {
            return false;
        };
        let reason_file = placed.sites[0].0.clone();
        if !self.take_statement(&reason_file, location.line, location.column, &[], edits) {
            return false;
        }
        let owner = if placed.record.definition.is_empty() {
            class.to_owned()
        } else {
            placed.record.definition.clone()
        };
        let mut cascade = finding.record.clone();
        cascade.cascade = true;
        cascade.cause = Some(format!("code taken out of {owner}"));
        let use_file = finding.sites.last().unwrap().0.clone();
        for (record, file) in [(placed.record, reason_file), (cascade, use_file)] {
            let key = (
                record.file.clone(),
                record.line,
                record.column,
                record.message.clone(),
            );
            if self.seen.insert(key) {
                self.records.push((record, Some(file)));
            }
        }
        true
    }

    /// Records that a module waits on one it imports: the import statement was taken
    /// out because of a diagnostic in the imported module.
    fn record_import(
        &mut self,
        importer: &Path,
        location: &Location,
        message: &str,
        failed: Option<&str>,
    ) {
        let key = (
            location.file.clone(),
            location.line,
            location.column,
            message.to_owned(),
        );
        if !self.seen.insert(key) {
            return;
        }
        let mut record = Blocker {
            file: location.file.clone(),
            line: location.line,
            column: location.column,
            message: message.to_owned(),
            module: self.module_identity(importer).0,
            definition: String::new(),
            cascade: failed.is_some(),
            cause: failed.map(|failed| format!("module {failed}")),
        };
        if let Some((text, body)) = self.parse(importer)
            && let Some(offset) = offset_at(&text, location.line, location.column)
        {
            let body = body.suite();
            let mut path = Vec::new();
            statement_path(body, offset, &mut path);
            record.definition = definition(&path);
        }
        self.records.push((record, Some(importer.to_owned())));
    }

    /// Takes out the construct at a location. False when the location is not in an
    /// editable source or everything around it is already gone.
    fn take_statement(
        &mut self,
        file: &Path,
        line: u32,
        column: u32,
        lost_imports: &[String],
        edits: &mut Vec<Edit>,
    ) -> bool {
        let Some((text, body)) = self.parse(file) else {
            return false;
        };
        let body = body.suite();
        let Some(offset) = offset_at(&text, line, column) else {
            return false;
        };
        // An earlier report of this pass already takes the surrounding code out.
        if edits
            .iter()
            .any(|edit| edit.file == file && edit.range.contains(offset))
        {
            return true;
        }
        let mut path = Vec::new();
        statement_path(body, offset, &mut path);
        let Some(&innermost) = path.last() else {
            return false;
        };
        if let ruff_python_ast::StmtKind::ImportFrom(node) = innermost.classify()
            && !lost_imports.is_empty()
            && lost_imports.len() < node.names().len()
        {
            edits.push(self.drop_imports(file, &text, &path, node, lost_imports));
            return true;
        }
        let removed = self.removed.get(file);
        let gone = |stmt: Stmt<'_>| {
            removed.is_some_and(|sites| sites.contains(&site(&text, stmt.start())))
        };
        let mut index = path.len() - 1;
        let whole_body = loop {
            if !gone(path[index]) && !fixed(path[index]) {
                break false;
            }
            let Some(outer) = index.checked_sub(1) else {
                return false;
            };
            index = outer;
            if path[index].is_function_def_stmt()
                && !gone(path[index])
                && !self
                    .stubbed
                    .get(file)
                    .is_some_and(|sites| sites.contains(&site(&text, path[index].start())))
            {
                break true;
            }
        };
        edits.push(self.elide(file, &text, body, &path[..=index], whole_body));
        true
    }

    /// Marks names as gone from the scope that bound them.
    fn fail(
        &mut self,
        file: &Path,
        text: &str,
        scope: Option<Stmt<'_>>,
        names: impl IntoIterator<Item = String>,
    ) {
        match scope {
            None => self
                .failed
                .entry(file.to_owned())
                .or_default()
                .extend(names),
            items0
                if let Some(ruff_python_ast::StmtKind::ClassDef(class)) =
                    items0.map(|node| node.classify()) =>
            {
                self.class_members
                    .entry(class.name().as_str().to_owned())
                    .or_default()
                    .extend(names);
                self.damaged
                    .insert((file.to_owned(), site(text, class.start())));
            }
            Some(scope) => self
                .locals
                .entry((file.to_owned(), site(text, scope.start())))
                .or_default()
                .extend(names),
        }
    }

    /// Keeps the imported names that still exist.
    fn drop_imports(
        &mut self,
        file: &Path,
        text: &str,
        path: &[Stmt<'_>],
        node: ast::StmtImportFrom<'_>,
        lost: &[String],
    ) -> Edit {
        let (kept, dropped): (Vec<_>, Vec<_>) = node
            .names()
            .iter()
            .partition(|alias| !lost.iter().any(|name| name == alias.name().as_str()));
        let scope = path[..path.len() - 1].iter().rev().copied().find(|stmt| {
            matches!(
                stmt.classify(),
                ruff_python_ast::StmtKind::FunctionDef(_) | ruff_python_ast::StmtKind::ClassDef(_)
            )
        });
        self.fail(
            file,
            text,
            scope,
            dropped.iter().map(|alias| {
                alias
                    .asname()
                    .as_ref()
                    .unwrap_or(&alias.name())
                    .as_str()
                    .to_owned()
            }),
        );
        let names: Vec<String> = kept
            .iter()
            .map(|alias| match &alias.asname() {
                Some(asname) => format!("{} as {}", alias.name().as_str(), asname.as_str()),
                None => alias.name().as_str().to_owned(),
            })
            .collect();
        let dots = ".".repeat(usize::try_from(node.level()).unwrap_or_default());
        let module = node.module().as_ref().map_or("", |name| name.as_str());
        Edit {
            file: file.to_owned(),
            range: node.range(),
            replacement: format!("from {dots}{module} import {}", names.join(", ")),
        }
    }

    /// Takes out the last statement of `path`, or the body of that function, and
    /// remembers what the rest of the program loses with it.
    fn elide(
        &mut self,
        file: &Path,
        text: &str,
        body: ruff_python_ast::Suite<'_>,
        path: &[Stmt<'_>],
        whole_body: bool,
    ) -> Edit {
        let (&stmt, outer) = path.split_last().expect("a statement to take out");
        let definitions: Vec<Stmt<'_>> = outer
            .iter()
            .copied()
            .filter(|stmt| {
                matches!(
                    stmt.classify(),
                    ruff_python_ast::StmtKind::FunctionDef(_)
                        | ruff_python_ast::StmtKind::ClassDef(_)
                )
            })
            .collect();
        let scope = definitions.last().copied();
        // The function that loses code and the definitions around it.
        let (function, around) = match stmt.as_function_def_stmt() {
            Some(function) if whole_body => (Some(function), definitions.as_slice()),
            _ => match definitions
                .iter()
                .rposition(|stmt| stmt.is_function_def_stmt())
            {
                Some(index) => (
                    definitions[index].as_function_def_stmt(),
                    &definitions[..index],
                ),
                None => (None, definitions.as_slice()),
            },
        };
        let siblings = outer
            .last()
            .map_or_else(|| vec![body], |parent| blocks(*parent));
        let taken: ruff_python_ast::Suite<'_> = match function {
            Some(function) if whole_body => function.body(),
            _ => siblings
                .iter()
                .find_map(|block| {
                    let index = block
                        .iter()
                        .position(|item| ast::AstNode::is_same_node(item, stmt))?;
                    Some(block.slice(index..index + 1))
                })
                .expect("statement belongs to its enclosing suite"),
        };
        let bound = Bound::of(taken);
        let flow = Flow::of(taken);
        references(taken, &mut self.lost_references);
        let sites = self.removed.entry(file.to_owned()).or_default();
        if whole_body {
            sites.insert(site(text, taken.at(0).start()));
            self.stubbed
                .entry(file.to_owned())
                .or_default()
                .insert(site(text, stmt.start()));
        } else {
            sites.insert(site(text, stmt.start()));
            self.fail(file, text, scope, bound.names);
        }
        if let Some(function) = function {
            // Code in a method decides what an instance holds: its fields, and for a
            // constructor or a call of the base class also how it is built.
            if let Some(index) = around.iter().rposition(|stmt| stmt.is_class_def_stmt())
                && let Some(class) = around[index].as_class_def_stmt()
            {
                let constructor = definitions
                    .iter()
                    .chain(whole_body.then_some(&stmt))
                    .filter_map(|stmt| stmt.as_function_def_stmt())
                    .any(|function| CONSTRUCTORS.contains(&function.name().as_str()));
                if constructor || flow.calls_super || !bound.attributes.is_empty() {
                    let holder = around[..index].last().copied();
                    self.fail(file, text, holder, [class.name().as_str().to_owned()]);
                }
                self.fail(file, text, Some(around[index]), bound.attributes);
            }
            // The result of a function without a declared one is inferred from its body.
            if flow.yields || flow.returns_value && function.returns().is_none() {
                let holder = around.last().copied();
                self.fail(file, text, holder, [function.name().as_str().to_owned()]);
            }
        }
        if whole_body {
            let last = taken.last().expect("a function body");
            return Edit {
                file: file.to_owned(),
                range: TextRange::new(taken.at(0).start(), last.end()),
                replacement: STUB.to_owned(),
            };
        }
        // Inside a function, keep the control flow: where the statement left the
        // function, the replacement leaves it too.
        let last_in_block = siblings.iter().any(|block| {
            block
                .last()
                .is_some_and(|last| ast::AstNode::is_same_node(last, stmt))
        });
        let leaves = scope.is_some_and(Stmt::is_function_def_stmt)
            && (matches!(
                stmt.classify(),
                ruff_python_ast::StmtKind::Return(_) | ruff_python_ast::StmtKind::Raise(_)
            ) || flow.terminates && last_in_block);
        // The `@overload` stubs of a function taken out go with it: without their
        // implementation they would be reported again, though the fold drops them.
        let mut start = stmt.start();
        if let ruff_python_ast::StmtKind::FunctionDef(function) = stmt.classify()
            && let Some(block) = siblings.iter().find(|block| {
                block
                    .iter()
                    .any(|item| ast::AstNode::is_same_node(item, stmt))
            })
        {
            let index = block
                .iter()
                .position(|item| ast::AstNode::is_same_node(item, stmt))
                .unwrap();
            for earlier in block.slice(..index).iter().rev() {
                let ruff_python_ast::StmtKind::FunctionDef(stub) = earlier.classify() else {
                    break;
                };
                let overload = stub.decorator_list().iter().any(|decorator| {
                    match decorator.expression().classify() {
                        ruff_python_ast::ExprKind::Name(name) => name.id() == "overload",
                        ruff_python_ast::ExprKind::Attribute(attribute) => {
                            attribute.attr().as_str() == "overload"
                        }
                        _ => false,
                    }
                });
                // Identifiers compare their ranges too; compare the names.
                if stub.name().as_str() != function.name().as_str() || !overload {
                    break;
                }
                start = stub.start();
                self.removed
                    .entry(file.to_owned())
                    .or_default()
                    .insert(site(text, stub.start()));
            }
        }
        Edit {
            file: file.to_owned(),
            range: TextRange::new(start, stmt.end()),
            replacement: if leaves { STUB } else { "pass" }.to_owned(),
        }
    }

    /// A module failed as a whole: takes out every import of it. When only modules
    /// that cannot be edited import it, they fail with it. Each import is recorded as a
    /// cascade of the module, or as the blocker itself when the module holds no report.
    fn fail_module(
        &mut self,
        file: &Path,
        message: &str,
        cascade: bool,
        edits: &mut Vec<Edit>,
    ) -> bool {
        let (name, _) = self.module_identity(file);
        if name.is_empty() {
            return false;
        }
        let mut failed = vec![name.clone()];
        let sources: BTreeSet<PathBuf> = self
            .known
            .iter()
            .filter(|(_, module)| module.first_party)
            .map(|(path, _)| path.clone())
            .chain([self.entry.clone()])
            .filter(|path| path != file)
            .collect();
        loop {
            let before = edits.len();
            for source in &sources {
                let Some((text, body)) = self.parse(source) else {
                    continue;
                };
                let body = body.suite();
                let (importer, is_package) = self.module_identity(source);
                let imports: Vec<TextSize> = imported_names(body, &importer, is_package)
                    .into_iter()
                    .filter(|(_, names)| names.iter().any(|name| failed.contains(name)))
                    .map(|(stmt, _)| stmt.start())
                    .collect();
                for offset in imports {
                    if edits
                        .iter()
                        .any(|edit| edit.file == *source && edit.range.contains(offset))
                    {
                        continue;
                    }
                    let mut path = Vec::new();
                    statement_path(body, offset, &mut path);
                    if !path.is_empty() {
                        edits.push(self.elide(source, &text, body, &path, false));
                        let (line, column) = position(&text, offset);
                        let location = Location {
                            file: self.shown(source),
                            line,
                            column,
                        };
                        self.record_import(source, &location, message, cascade.then_some(&name));
                    }
                }
            }
            if edits.len() > before {
                return true;
            }
            let more: Vec<String> = self
                .known
                .values()
                .filter(|module| !module.first_party && !failed.contains(&module.name))
                .filter(|module| module.imports.iter().any(|name| failed.contains(name)))
                .map(|module| module.name.clone())
                .collect();
            if more.is_empty() {
                return false;
            }
            failed.extend(more);
        }
    }

    fn apply(&mut self, edits: Vec<Edit>) {
        let mut by_file: BTreeMap<PathBuf, Vec<Edit>> = BTreeMap::new();
        for edit in edits {
            by_file.entry(edit.file.clone()).or_default().push(edit);
        }
        for (file, mut edits) in by_file {
            let Some(mut text) = self.text(&file) else {
                continue;
            };
            // Outermost first, then drop the edits inside another one.
            edits.sort_by_key(|edit| (edit.range.start(), std::cmp::Reverse(edit.range.end())));
            let mut end = TextSize::default();
            edits.retain(|edit| {
                let outer = edit.range.end() > end;
                if outer {
                    end = edit.range.end();
                }
                outer
            });
            for edit in edits.iter().rev() {
                let range = usize::from(edit.range.start())..usize::from(edit.range.end());
                let lines = text[range.clone()].matches('\n').count();
                text.replace_range(
                    range,
                    &format!("{}{}", edit.replacement, "\n".repeat(lines)),
                );
            }
            self.overlay.insert(file, text.into_bytes());
        }
        self.taint.borrow_mut().clear();
    }

    fn finish(self, entry: &Path, complete: bool, passes: usize) -> BlockerReport {
        let mut modules: BTreeMap<PathBuf, CheckedModule> = self
            .known
            .iter()
            .filter(|(_, module)| module.first_party)
            .map(|(path, module)| {
                (
                    path.clone(),
                    CheckedModule::new(module.display.clone(), module.name.clone()),
                )
            })
            .collect();
        let mut failed: HashMap<PathBuf, BTreeSet<&str>> = HashMap::new();
        for (record, file) in &self.records {
            let Some(file) = file.as_ref().filter(|file| file.is_file()) else {
                continue;
            };
            let module = modules
                .entry(file.clone())
                .or_insert_with(|| CheckedModule::new(record.file.clone(), record.module.clone()));
            if !record.definition.is_empty() {
                failed
                    .entry(file.clone())
                    .or_default()
                    .insert(&record.definition);
            }
            if record.cascade {
                module.cascades += 1;
            } else {
                module.blockers += 1;
            }
            module.compiled = false;
        }
        let first_party: HashSet<&str> = self
            .known
            .values()
            .filter(|module| module.first_party)
            .map(|module| module.name.as_str())
            .collect();
        for (path, module) in &mut modules {
            // Sizes and definitions describe the file on disk, not the edited copy.
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            module.lines = code_lines(&text);
            let Ok(parsed) = ruff_python_parser::parse_module(&text) else {
                continue;
            };
            let body = parsed.suite();
            let is_package = self.known.get(path).is_some_and(|known| known.is_package);
            let imports: BTreeSet<String> = imported_names(body, &module.module, is_package)
                .into_iter()
                .flat_map(|(_, names)| names)
                .filter(|name| *name != module.module && first_party.contains(name.as_str()))
                .collect();
            module.imports = imports.into_iter().collect();
            let names = definitions(body);
            let failed = failed.get(path);
            module.definitions = names.len();
            module.failed_definitions = names
                .into_iter()
                .filter(|name| {
                    let class = name.split_once('.').map(|(class, _)| class);
                    failed.is_some_and(|failed| {
                        failed.contains(name.as_str())
                            || class.is_some_and(|class| failed.contains(class))
                    })
                })
                .collect();
        }
        let mut blockers: Vec<Blocker> =
            self.records.into_iter().map(|(record, _)| record).collect();
        blockers.sort_by(|a, b| {
            (a.file.is_empty(), &a.file, a.line, a.column, &a.message).cmp(&(
                b.file.is_empty(),
                &b.file,
                b.line,
                b.column,
                &b.message,
            ))
        });
        BlockerReport {
            entry: entry.display().to_string(),
            complete,
            passes,
            blockers,
            modules: modules.into_values().collect(),
        }
    }
}

impl std::fmt::Display for Blocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.file.is_empty() {
            write!(f, "{}:{}:{}: ", self.file, self.line, self.column)?;
        }
        write!(f, "Imre: {}", self.message)?;
        if let Some(cause) = &self.cause {
            write!(f, " (cascade of {cause})")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_failure_names_the_class_and_the_first_reason_of_its_lineage() {
        let (class, reason, location) = layout_failure(
            "class Child has no fixed layout: its base Parent has no fixed layout: \
             pickle reducers require the object runtime (/src/a:b.py:12:5)",
        )
        .unwrap();
        assert_eq!(class, "Child");
        assert_eq!(reason, "pickle reducers require the object runtime");
        assert_eq!(
            location,
            Location {
                file: "/src/a:b.py".to_owned(),
                line: 12,
                column: 5,
            }
        );
        assert!(layout_failure("operation requires its compiled object representation").is_none());
    }

    #[test]
    fn a_diagnostic_names_its_location_chain_outermost_first() {
        let lowering = Diagnosed::parse(
            "app.py: native-only compilation refused the general-purpose Python runtime: /src/pkg/core.py:11:5: Imre: unsupported statement in the Imre subset",
        );
        assert_eq!(
            lowering.chain,
            [Location {
                file: "/src/pkg/core.py".into(),
                line: 11,
                column: 5
            }]
        );
        assert_eq!(lowering.message, "unsupported statement in the Imre subset");

        let import = Diagnosed::parse(
            "app.py:1:1: Imre: /src/pkg/__init__.py:47:1: Imre: /src/pkg/compat.py:82:1: Imre: standard-library imports and shadowing are unsupported: \"http\"\n  help: ignored",
        );
        let sites: Vec<_> = import
            .chain
            .iter()
            .map(|location| (location.file.as_str(), location.line))
            .collect();
        assert_eq!(
            sites,
            [
                ("app.py", 1),
                ("/src/pkg/__init__.py", 47),
                ("/src/pkg/compat.py", 82)
            ]
        );
        assert_eq!(
            import.message,
            "standard-library imports and shadowing are unsupported: \"http\""
        );
    }

    #[test]
    fn a_ty_diagnostic_and_an_unlocated_refusal_are_recognized() {
        let ty = Diagnosed::parse(
            "app.py: native-only compilation refused the general-purpose Python runtime: error[unresolved-reference]: Name `f` used when not defined\n   --> pkg/six.py:120:16\n    |\n",
        );
        assert_eq!(ty.chain.len(), 1);
        assert_eq!(
            (
                ty.chain[0].file.as_str(),
                ty.chain[0].line,
                ty.chain[0].column
            ),
            ("pkg/six.py", 120, 16)
        );
        assert_eq!(
            ty.message,
            "error[unresolved-reference]: Name `f` used when not defined"
        );

        let plain = Diagnosed::parse(
            "app.py: native-only compilation refused the general-purpose Python runtime: the checked program requires a registered entry",
        );
        assert!(plain.chain.is_empty());
        assert_eq!(
            plain.message,
            "the checked program requires a registered entry"
        );

        // A location without a path cannot be placed in a file.
        let pathless = Diagnosed::parse(
            "app.py: native-only compilation refused the general-purpose Python runtime: 224:72: Imre: only list[T] is supported",
        );
        assert!(pathless.chain.is_empty());
    }

    #[test]
    fn columns_count_characters_and_sites_count_bytes() {
        let text = "a = 1\nés = f(x)\n";
        let offset = offset_at(text, 2, 6).unwrap();
        assert_eq!(&text[usize::from(offset)..usize::from(offset) + 1], "f");
        assert_eq!(site(text, offset), (2, 6));
        assert_eq!(offset_at(text, 1, 1), Some(TextSize::default()));
        assert_eq!(offset_at(text, 9, 1), None);
    }

    #[test]
    fn code_lines_skip_blank_and_comment_lines() {
        assert_eq!(
            code_lines("# c\n\nx = 1  # kept\n    # c\n\"\"\"doc\"\"\"\n"),
            2
        );
    }

    fn located(
        text: &str,
        needle: &str,
    ) -> (ruff_python_parser::Parsed<ast::kind::ModModule>, TextSize) {
        let suite = ruff_python_parser::parse_module(text).unwrap();
        (
            suite,
            TextSize::try_from(text.find(needle).unwrap()).unwrap(),
        )
    }

    #[test]
    fn a_definition_is_the_top_level_function_or_class_member() {
        let text = "class A:\n    def m(self):\n        def inner():\n            return qq\n\ndef f():\n    return rr\n\nz = zz\n";
        for (needle, expected) in [("qq", "A.m"), ("rr", "f"), ("zz", ""), ("def m", "A.m")] {
            let (suite, offset) = located(text, needle);
            let mut path = Vec::new();
            statement_path(suite.suite(), offset, &mut path);
            assert_eq!(definition(&path), expected, "{needle}");
        }
    }

    #[test]
    fn definitions_are_functions_and_class_members() {
        let text = "def f(): pass\nif x:\n    def g(): pass\nclass A:\n    def m(self): pass\n    class B: pass\nclass C:\n    x = 1\n";
        let (suite, _) = located(text, "def");
        let names: Vec<_> = definitions(suite.suite()).into_iter().collect();
        assert_eq!(names, ["A.B", "A.m", "C", "f", "g"]);
    }

    #[test]
    fn definitions_only_a_type_checker_sees_are_not_counted() {
        let text = "import typing as t\nfrom typing import TYPE_CHECKING as TC\nif TYPE_CHECKING:\n    def a(): pass\nif t.TYPE_CHECKING:\n    class P:\n        def m(self): pass\nelse:\n    def b(): pass\nif not TC:\n    def c(): pass\nelse:\n    def d(): pass\nif TC:\n    def e(): pass\ndef e(): pass\nclass V:\n    if TYPE_CHECKING:\n        def h(self): pass\n    def k(self): pass\n";
        let (suite, _) = located(text, "def");
        let names: Vec<_> = definitions(suite.suite()).into_iter().collect();
        assert_eq!(names, ["V.k", "b", "c", "e"]);
    }

    #[test]
    fn relative_imports_resolve_against_the_importing_package() {
        assert_eq!(
            absolute_import("pkg.sub.mod", false, 1, Some("x")).as_deref(),
            Some("pkg.sub.x")
        );
        assert_eq!(
            absolute_import("pkg.sub", true, 1, Some("x")).as_deref(),
            Some("pkg.sub.x")
        );
        assert_eq!(
            absolute_import("pkg.sub.mod", false, 2, None).as_deref(),
            Some("pkg")
        );
        assert_eq!(absolute_import("mod", false, 2, Some("x")), None);
        let text = "import a.b\ndef f():\n    from .c import d\n";
        let (suite, _) = located(text, "import");
        let names: Vec<_> = imported_names(suite.suite(), "pkg.mod", false)
            .into_iter()
            .map(|(_, names)| names)
            .collect();
        assert_eq!(names, [vec!["a", "a.b"], vec!["pkg", "pkg.c", "pkg.c.d"]]);
    }
}
