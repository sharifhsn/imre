//! Operations on syntax views used only by the compiler.

use super::NATIVE_ARCHIVE_EXTENSIONS;
use std::collections::BTreeSet;

use ruff_python_ast as ast;
use ruff_python_ast::name::Name;
use ruff_python_ast::visitor::Visitor;
use ruff_python_stdlib::identifiers::is_mangled_private;
use ruff_text_size::{Ranged, TextRange};

/// Python language version used for source checking and native metadata.
pub const PYTHON_VERSION: ruff_python_ast::PythonVersion = ruff_python_ast::PythonVersion::PY314;

/// Filesystem module suffixes in discovery order; match compound suffixes before ".so".
pub fn module_suffixes() -> [String; 7] {
    let version = PYTHON_VERSION;
    let abi = if cfg!(target_os = "macos") {
        "darwin".to_owned()
    } else {
        let libc = if cfg!(target_env = "musl") {
            "musl"
        } else {
            "gnu"
        };
        format!("{}-linux-{libc}", std::env::consts::ARCH)
    };
    let tagged = format!(".cpython-{}{}-{abi}.so", version.major, version.minor);
    let [versioned, legacy] = NATIVE_ARCHIVE_EXTENSIONS.map(|ext| format!(".{ext}"));
    [
        tagged,
        ".abi3.so".into(),
        versioned,
        legacy,
        ".so".into(),
        ".py".into(),
        ".pyc".into(),
    ]
}

/// A borrowed view of the contiguous positional-or-keyword section in
/// a valid Python signature. A slash or star can bound it on either side.
pub fn positional_or_keyword(
    parameters: ast::Parameters<'_>,
) -> ast::NodeList<'_, ast::kind::Parameter> {
    let items = parameters.items();
    let start = items.partition_point(|item| item.is_positional_only());
    let tail = items.slice(start..);
    let len = tail.partition_point(|item| item.is_positional_or_keyword());
    tail.slice(..len)
}

/// Borrow and classify exactly two operands without a temporary vector.
pub fn expr_pair(items: ast::NodeList<'_, ast::kind::Expr>) -> Option<[ast::ExprKind<'_>; 2]> {
    items.as_array().map(|pair| pair.map(|e| e.classify()))
}

/// A fixed prefix and at most one optional positional argument.
pub fn optional_tail<const N: usize>(
    items: ast::NodeList<'_, ast::kind::Expr>,
) -> Option<([ast::Expr<'_>; N], Option<ast::Expr<'_>>)> {
    let (prefix, tail) = items.split_first_chunk()?;
    (tail.len() <= 1).then(|| (prefix, tail.first()))
}

/// A single inline operand or an existing list of arena IDs. Annotated
/// assignments and one-argument subscripts do not have their own list.
#[derive(Clone, Copy)]
pub enum ExpressionSequence<'a> {
    Single(ast::Expr<'a>),
    Multiple(ast::NodeList<'a, ast::kind::Expr>),
}

impl<'a> ExpressionSequence<'a> {
    pub fn as_array<const N: usize>(self) -> Option<[ast::Expr<'a>; N]> {
        match self {
            Self::Single(x) => (N == 1).then_some([x; N]),
            Self::Multiple(items) => items.as_array(),
        }
    }
    pub fn len(self) -> usize {
        match self {
            Self::Single(_) => 1,
            Self::Multiple(items) => items.len(),
        }
    }
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
    pub fn get(self, i: usize) -> Option<ast::Expr<'a>> {
        match self {
            Self::Single(x) => (i == 0).then_some(x),
            Self::Multiple(items) => items.get(i),
        }
    }
    pub fn at(self, i: usize) -> ast::Expr<'a> {
        self.get(i)
            .expect("expression sequence index out of bounds")
    }

    pub fn subscript(slice: ast::Expr<'a>) -> Self {
        match slice.as_tuple_expr() {
            Some(tuple) => Self::Multiple(tuple.elts()),
            None => Self::Single(slice),
        }
    }
    pub fn pair(self) -> Option<[ast::Expr<'a>; 2]> {
        match self {
            Self::Multiple(items) => items.as_array(),
            Self::Single(_) => None,
        }
    }

    pub fn single(self) -> Option<ast::Expr<'a>> {
        match self {
            Self::Single(target) => Some(target),
            Self::Multiple(targets) => targets.as_array().map(|[target]| target),
        }
    }

    pub fn iter(
        self,
    ) -> impl DoubleEndedIterator<Item = ast::Expr<'a>> + ExactSizeIterator + Clone {
        let count = match self {
            Self::Single(_) => 1,
            Self::Multiple(list) => list.len(),
        };
        (0..count).map(move |i| match self {
            Self::Single(target) => target,
            Self::Multiple(list) => list.at(i),
        })
    }
}

/// Adjacent statements stay in the source arena, including across an empty suite.
pub fn statement_pairs(body: ast::Suite<'_>) -> impl Iterator<Item = ast::Suite<'_>> {
    (1..body.len()).map(move |i| body.slice(i - 1..=i))
}

/// Look up a statement in a parsed suite, in source order.
pub fn statement_at(body: ast::Suite<'_>, start: ruff_text_size::TextSize) -> Option<usize> {
    let index = body.partition_point(|s| s.start() < start);
    body.get(index)
        .filter(|s| s.start() == start)
        .map(|_| index)
}

/// A single assignment target without allocating a temporary list.
pub fn single_assignment(statement: ast::Stmt<'_>) -> Option<(ast::Expr<'_>, ast::Expr<'_>)> {
    let (targets, value) = assignment_parts(statement)?;
    Some((targets.single()?, value))
}

/// Extract the targets and value of a simple or annotated assignment.
pub fn assignment_parts(
    statement: ast::Stmt<'_>,
) -> Option<(ExpressionSequence<'_>, ast::Expr<'_>)> {
    match statement.classify() {
        ast::StmtKind::Assign(a) => Some((ExpressionSequence::Multiple(a.targets()), a.value())),
        ast::StmtKind::AnnAssign(a) => Some((ExpressionSequence::Single(a.target()), a.value()?)),
        _ => None,
    }
}

/// A valueless parenthesized name in an annotation neither binds nor reads the name.
pub fn annotation_visits_target(assignment: ast::StmtAnnAssign<'_>) -> bool {
    assignment.simple() || assignment.value().is_some() || !assignment.target().is_name_expr()
}

pub fn parameter_defaults(parameters: ast::Parameters<'_>) -> impl Iterator<Item = ast::Expr<'_>> {
    parameters.iter_defaults()
}

/// Visit the defaults evaluated when the enclosing scope creates a lambda.
pub fn visit_lambda_defaults<'a>(visitor: &mut impl Visitor<'a>, lambda: ast::ExprLambda<'a>) {
    if let Some(parameters) = lambda.parameters() {
        visitor.visit_parameters(parameters);
    }
}

pub fn decorator_expressions(
    decorators: ast::NodeList<'_, ast::kind::Decorator>,
) -> impl Iterator<Item = ast::Expr<'_>> {
    decorators.iter().map(|decorator| decorator.expression())
}

/// Expressions evaluated in the enclosing scope when a function is defined, in order.
pub fn function_definition_expressions(
    function: ast::StmtFunctionDef<'_>,
) -> impl Iterator<Item = ast::Expr<'_>> {
    decorator_expressions(function.decorator_list())
        .chain(parameter_defaults(function.parameters()))
}

/// Positional and starred operands are evaluated before keyword operands.
pub fn evaluated_arguments(
    args: ast::Arguments<'_>,
) -> impl Iterator<Item = ast::ArgOrKeyword<'_>> {
    args.args()
        .iter()
        .map(ast::ArgOrKeyword::Arg)
        .chain(args.keywords().iter().map(ast::ArgOrKeyword::Keyword))
}

/// The value to evaluate and whether Python expands it into positional or keyword arguments.
pub fn call_operands(args: ast::Arguments<'_>) -> impl Iterator<Item = (ast::Expr<'_>, bool)> {
    evaluated_arguments(args).map(|arg| match arg {
        ast::ArgOrKeyword::Arg(value) => value
            .as_starred_expr()
            .map_or((value, false), |star| (star.value(), true)),
        ast::ArgOrKeyword::Keyword(keyword) => (keyword.value(), keyword.arg().is_none()),
    })
}

/// Values supplied to the call, including the operands of argument expansion.
pub fn argument_values(args: ast::Arguments<'_>) -> impl Iterator<Item = ast::Expr<'_>> {
    call_operands(args).map(|(value, _)| value)
}

/// Generic class arguments run in the type-parameter scope. Decorators always run outside it.
pub fn class_definition_expressions(
    class: ast::StmtClassDef<'_>,
) -> impl Iterator<Item = ast::Expr<'_>> {
    let arguments = class.arguments().filter(|_| class.type_params().is_none());
    decorator_expressions(class.decorator_list())
        .chain(arguments.into_iter().flat_map(argument_values))
}

/// Diagnose the positional-only range constructor before converting any bounds.
pub fn range_constructor_error(positional: usize, keywords: bool) -> Option<String> {
    if keywords {
        Some("range() takes no keyword arguments".into())
    } else {
        match positional {
            0 => Some("range expected at least 1 argument, got 0".into()),
            1..=3 => None,
            n => Some(format!("range expected at most 3 arguments, got {n}")),
        }
    }
}

/// Context.run takes its callable positionally and forwards the remaining arguments.
pub fn context_run_arguments(
    positional: ast::NodeList<'_, ast::kind::Expr>,
) -> Result<(ast::Expr<'_>, ast::NodeList<'_, ast::kind::Expr>), &'static str> {
    positional
        .split_first()
        .ok_or("run() missing 1 required positional argument")
}

#[derive(Default)]
struct ScopedImports<'a> {
    bindings: Option<&'a mut BTreeSet<String>>,
    nested: bool,
    invalid: Option<TextRange>,
}

impl<'a> ast::visitor::Visitor<'a> for ScopedImports<'_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if self.invalid.is_some() {
            return;
        }
        if self.nested
            && let ast::StmtKind::ImportFrom(import) = stmt.classify()
            && let Some(alias) = import
                .names()
                .iter()
                .find(|alias| alias.name().as_str() == "*")
        {
            self.invalid = Some(alias.range());
            return;
        }
        let outer = self.nested;
        self.nested |= matches!(
            stmt.classify(),
            ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_)
        );
        stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || {
            ast::visitor::walk_stmt(self, stmt.classify())
        });
        self.nested = outer;
    }

    fn visit_alias(&mut self, alias: ast::Alias<'a>) {
        if !self.nested
            && let Some(bindings) = &mut self.bindings
        {
            let name = alias.asname().as_ref().map_or_else(
                || alias.name().as_str().split('.').next().unwrap(),
                |asname| asname.as_str(),
            );
            bindings.insert(name.to_owned());
        }
    }

    fn visit_expr(&mut self, _: ast::Expr<'a>) {}
}

/// Validate wildcard imports and optionally collect the names bound in the module.
pub fn check_import_scopes(
    body: ast::Suite<'_>,
    bindings: Option<&mut BTreeSet<String>>,
) -> Option<TextRange> {
    use ast::visitor::Visitor;
    let mut imports = ScopedImports {
        bindings,
        ..Default::default()
    };
    imports.visit_body(body);
    imports.invalid
}

/// Wildcard imports can only publish names in a module body.
pub fn misplaced_star_import(body: ast::Suite<'_>) -> Option<TextRange> {
    check_import_scopes(body, None)
}

/// A display of literal values is held by the code's constant table in CPython.
pub use ruff_python_ast::helpers::is_constant as literal_tuple_element;

/// CPython omits the caret for the whole call in these assignment and return statements.
pub fn unhighlighted_call(stmt: ast::Stmt<'_>) -> Option<ruff_text_size::TextRange> {
    match stmt.classify() {
        ast::StmtKind::Assign(v)
            if v.targets()
                .as_array()
                .is_some_and(|[target]| target.is_name_expr())
                && matches!(v.value().classify(), ast::ExprKind::Call(_)) =>
        {
            Some(v.value().range())
        }
        ast::StmtKind::Return(v) => v.value().and_then(|e| match e.classify() {
            ast::ExprKind::Call(c) if matches!(c.func().classify(), ast::ExprKind::Name(_)) => {
                Some(e.range())
            }
            _ => None,
        }),
        _ => None,
    }
}

/// Locate the delimiter after a call target or subscription receiver on a traceback line.
pub fn traceback_delimiter(
    source: &[u8],
    prefix_end: usize,
    end: usize,
    opener: u8,
) -> Option<usize> {
    let suffix = source.get(prefix_end..end)?;
    Some(prefix_end + suffix.iter().position(|&b| b == opener)?)
}

/// Check explicit keyword names before lowering can mangle class-private names.
pub fn repeated_keyword(node: ast::AnyNode<'_>) -> Option<ast::Keyword<'_>> {
    use ast::visitor::source_order::{SourceOrderVisitor, TraversalSignal};

    struct Children<'a>(Vec<ast::AnyNode<'a>>);
    impl<'a> SourceOrderVisitor<'a> for Children<'a> {
        fn enter_node(&mut self, node: ast::AnyNode<'a>) -> TraversalSignal {
            self.0.push(node);
            TraversalSignal::Skip
        }
    }

    let mut pending = Children(vec![node]);
    while let Some(node) = pending.0.pop() {
        let args = match node {
            // A call's own keyword list is validated before its callable is compiled.
            ast::AnyNode::ExprCall(call) => Some(call.arguments()),
            ast::AnyNode::StmtClassDef(class) => class.arguments(),
            _ => None,
        };
        if let Some(args) = args {
            for (index, keyword) in args.keywords().iter().enumerate() {
                if let Some(name) = keyword.arg()
                    && let Some(repeated) =
                        args.keywords().slice(index + 1..).iter().find(|other| {
                            other.arg().is_some_and(|id| id.as_str() == name.as_str())
                        })
                {
                    return Some(repeated);
                }
            }
        }
        let start = pending.0.len();
        node.visit_source_order(&mut pending);
        pending.0[start..].reverse();
    }
    None
}

/// Whether source opts in to stringized annotations via a future import.
pub fn future_annotations(body: ast::Suite<'_>) -> bool {
    future_import(body, "annotations")
}

/// Whether the module imports a given compiler feature from __future__.
pub fn future_import(body: ast::Suite<'_>, feature: &str) -> bool {
    future_features(body).any(|name| name == feature)
}

/// Future directives form one contiguous prefix after the optional module docstring.
fn future_features(body: ast::Suite<'_>) -> impl Iterator<Item = &str> {
    ast::helpers::body_without_leading_docstring(body)
        .iter()
        .map_while(future_statement)
        .flat_map(|import| import.names().iter().map(|alias| alias.name().as_str()))
}

pub(crate) fn future_statement(stmt: ast::Stmt<'_>) -> Option<ast::StmtImportFrom<'_>> {
    let ast::StmtKind::ImportFrom(import) = stmt.classify() else {
        return None;
    };
    (import.level() == 0 && import.module().as_deref() == Some("__future__")).then_some(import)
}

pub(crate) fn private_name(owner: &str, name: &str) -> Option<Name> {
    let owner = owner.trim_start_matches('_');
    (is_mangled_private(name) && !name.contains('.') && !owner.is_empty())
        .then(|| Name::new(format!("_{owner}{name}")))
}
