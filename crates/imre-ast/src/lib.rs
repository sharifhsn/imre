//! Python syntax and metadata shared by native compilation and runtime helpers.

/// Default wire format shared by Python 3.14 marshal writers and the module export.
pub const MARSHAL_VERSION: i32 = 5;

/// Native archives in import order. The first filename carries the wheel ABI tag.
pub const NATIVE_ARCHIVE_EXTENSIONS: [&str; 2] = ["imre1.a", "imre.a"];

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

/// Unicode Character Database version shipped with the target CPython 3.14 release.
pub const UNICODE_DATA_VERSION: &str = "16.0.0";

/// Heap operations shared by the compiler and native runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Heap {
    Heapify,
    Push,
    Pop,
    Replace,
    PushPop,
    Select,
    Merge,
}

pub mod comprehension;
pub mod document;
#[cfg(target_os = "linux")]
pub mod epoll;
pub mod exceptions;
pub mod executable;
pub mod format_grammar;
pub mod indentation;
pub mod layout;
pub mod lzma;
pub mod markup;
pub mod numbers;
pub mod posixpath;
pub mod providers;
pub mod python_ast;
pub mod source_arguments;
pub mod source_encoding;
pub mod sqlite;
pub mod startup;
pub mod statistics;
pub mod strings;
pub mod tokenizer;
mod type_aliases;
use type_aliases::annotation_scope_error;
pub mod zlib;

use std::collections::BTreeSet;

use ruff_python_ast as ast;
use ruff_python_ast::name::Name;
use ruff_python_ast::visitor::Visitor;
use ruff_python_stdlib::identifiers::is_mangled_private;
use ruff_text_size::{Ranged, TextRange};

/// Extract the targets and value of a simple or annotated assignment.
pub fn assignment_parts(statement: &ast::Stmt) -> Option<(&[ast::Expr], &ast::Expr)> {
    match statement {
        ast::Stmt::Assign(assign) => Some((&assign.targets, &assign.value)),
        ast::Stmt::AnnAssign(assign) => Some((
            std::slice::from_ref(assign.target.as_ref()),
            assign.value.as_deref()?,
        )),
        _ => None,
    }
}

/// A valueless parenthesized name in an annotation neither binds nor reads the name.
pub fn annotation_visits_target(assignment: &ast::StmtAnnAssign) -> bool {
    assignment.simple || assignment.value.is_some() || !assignment.target.is_name_expr()
}

pub fn parameter_defaults(parameters: &ast::Parameters) -> impl Iterator<Item = &ast::Expr> {
    parameters
        .iter_non_variadic_params()
        .filter_map(|parameter| parameter.default.as_deref())
}

/// Visit the defaults evaluated when the enclosing scope creates a lambda.
pub fn visit_lambda_defaults<'a>(visitor: &mut impl Visitor<'a>, lambda: &'a ast::ExprLambda) {
    if let Some(parameters) = &lambda.parameters {
        visitor.visit_parameters(parameters);
    }
}

pub fn decorator_expressions(decorators: &[ast::Decorator]) -> impl Iterator<Item = &ast::Expr> {
    decorators.iter().map(|decorator| &decorator.expression)
}

/// Expressions evaluated in the enclosing scope when a function is defined, in order.
pub fn function_definition_expressions(
    function: &ast::StmtFunctionDef,
) -> impl Iterator<Item = &ast::Expr> {
    decorator_expressions(&function.decorator_list).chain(parameter_defaults(&function.parameters))
}

/// Positional and starred operands are evaluated before keyword operands.
pub fn evaluated_arguments(args: &ast::Arguments) -> impl Iterator<Item = ast::ArgOrKeyword<'_>> {
    args.args
        .iter()
        .map(ast::ArgOrKeyword::Arg)
        .chain(args.keywords.iter().map(ast::ArgOrKeyword::Keyword))
}

/// The value to evaluate and whether Python expands it into positional or keyword arguments.
pub fn call_operands(args: &ast::Arguments) -> impl Iterator<Item = (&ast::Expr, bool)> {
    evaluated_arguments(args).map(|arg| match arg {
        ast::ArgOrKeyword::Arg(ast::Expr::Starred(star)) => (star.value.as_ref(), true),
        ast::ArgOrKeyword::Keyword(keyword) => (&keyword.value, keyword.arg.is_none()),
        _ => (arg.value(), false),
    })
}

/// Values supplied to the call, including the operands of argument expansion.
pub fn argument_values(args: &ast::Arguments) -> impl Iterator<Item = &ast::Expr> {
    call_operands(args).map(|(value, _)| value)
}

/// Generic class arguments run in the type-parameter scope. Decorators always run outside it.
pub fn class_definition_expressions(class: &ast::StmtClassDef) -> impl Iterator<Item = &ast::Expr> {
    let arguments = class
        .arguments
        .as_deref()
        .filter(|_| class.type_params.is_none());
    decorator_expressions(&class.decorator_list)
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
pub fn context_run_arguments<T>(positional: &[T]) -> Result<(&T, &[T]), &'static str> {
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
    fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
        if self.invalid.is_some() {
            return;
        }
        if self.nested
            && let ast::Stmt::ImportFrom(import) = stmt
            && let Some(alias) = import.names.iter().find(|alias| alias.name.as_str() == "*")
        {
            self.invalid = Some(alias.range());
            return;
        }
        let outer = self.nested;
        self.nested |= matches!(stmt, ast::Stmt::ClassDef(_) | ast::Stmt::FunctionDef(_));
        stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || {
            ast::visitor::walk_stmt(self, stmt)
        });
        self.nested = outer;
    }

    fn visit_alias(&mut self, alias: &'a ast::Alias) {
        if !self.nested
            && let Some(bindings) = &mut self.bindings
        {
            let name = alias.asname.as_ref().map_or_else(
                || alias.name.as_str().split('.').next().unwrap(),
                |asname| asname.as_str(),
            );
            bindings.insert(name.to_owned());
        }
    }

    fn visit_expr(&mut self, _: &'a ast::Expr) {}
}

/// Validate wildcard imports and optionally collect the names bound in the module.
pub fn check_import_scopes(
    body: &[ast::Stmt],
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
pub fn misplaced_star_import(body: &[ast::Stmt]) -> Option<TextRange> {
    check_import_scopes(body, None)
}

/// A display of literal values is held by the code's constant table in CPython.
pub use ruff_python_ast::helpers::is_constant as literal_tuple_element;

pub mod annotations;
pub mod async_generators;
pub mod class_attributes;
pub mod code_flags;

/// CPython omits the caret for the whole call in these assignment and return statements.
pub fn unhighlighted_call(stmt: &ast::Stmt) -> Option<ruff_text_size::TextRange> {
    match stmt {
        ast::Stmt::Assign(v)
            if matches!(v.targets.as_slice(), [ast::Expr::Name(_)])
                && matches!(&*v.value, ast::Expr::Call(_)) =>
        {
            Some(v.value.range())
        }
        ast::Stmt::Return(v) => v.value.as_deref().and_then(|e| match e {
            ast::Expr::Call(c) if matches!(&*c.func, ast::Expr::Name(_)) => Some(e.range()),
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
pub fn repeated_keyword(node: ast::AnyNodeRef<'_>) -> Option<&ast::Keyword> {
    use ast::visitor::source_order::{SourceOrderVisitor, TraversalSignal};

    struct Children<'a>(Vec<ast::AnyNodeRef<'a>>);
    impl<'a> SourceOrderVisitor<'a> for Children<'a> {
        fn enter_node(&mut self, node: ast::AnyNodeRef<'a>) -> TraversalSignal {
            self.0.push(node);
            TraversalSignal::Skip
        }
    }

    let mut pending = Children(vec![node]);
    while let Some(node) = pending.0.pop() {
        let args = match node {
            // A call's own keyword list is validated before its callable is compiled.
            ast::AnyNodeRef::ExprCall(call) => Some(&call.arguments),
            ast::AnyNodeRef::StmtClassDef(class) => class.arguments.as_deref(),
            _ => None,
        };
        if let Some(args) = args {
            for (index, keyword) in args.keywords.iter().enumerate() {
                if let Some(name) = &keyword.arg
                    && let Some(repeated) = args.keywords[index + 1..].iter().find(|other| {
                        other
                            .arg
                            .as_ref()
                            .is_some_and(|id| id.as_str() == name.as_str())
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
pub fn future_annotations(body: &[ast::Stmt]) -> bool {
    future_import(body, "annotations")
}

/// Whether the module imports a given compiler feature from __future__.
pub fn future_import(body: &[ast::Stmt], feature: &str) -> bool {
    future_features(body).any(|name| name == feature)
}

/// Future directives form one contiguous prefix after the optional module docstring.
fn future_features(body: &[ast::Stmt]) -> impl Iterator<Item = &str> {
    ast::helpers::body_without_leading_docstring(body)
        .iter()
        .map_while(future_statement)
        .flat_map(|import| import.names.iter().map(|alias| alias.name.as_str()))
}

fn future_statement(stmt: &ast::Stmt) -> Option<&ast::StmtImportFrom> {
    let ast::Stmt::ImportFrom(import) = stmt else {
        return None;
    };
    (import.level == 0 && import.module.as_deref() == Some("__future__")).then_some(import)
}

fn private_name(owner: &str, name: &str) -> Option<Name> {
    let owner = owner.trim_start_matches('_');
    (is_mangled_private(name) && !name.contains('.') && !owner.is_empty())
        .then(|| Name::new(format!("_{owner}{name}")))
}
