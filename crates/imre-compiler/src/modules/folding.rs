//! Closed-world folding of module-level guards for native-only programs.
//!
//! A native executable contains exactly the modules compiled into it. An import that
//! cannot resolve at compile time can therefore only raise `ImportError` at run time, and
//! a test of `sys.version_info`, `sys.platform` or `TYPE_CHECKING` has one value for the
//! whole program. Such guarded statements behave exactly as the branch they select.
//!
//! The selected statements replace the guard in the module body that Imre analyzes, so a
//! definition in a selected branch is addressed like any other module-level statement.
//! Each replacement is a clone of the original node: its source range and ty node index
//! are unchanged, so diagnostics and ty queries see the same syntax.
use super::*;

/// How a guarded module-level statement executes in this program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// `if` or `elif` clause `index` runs; `None` when no clause runs.
    Branch(Option<usize>),
    /// The protected suite runs up to the first import that cannot resolve, then the
    /// `ImportError` handler; `None` when every import resolves and `else` follows.
    Try(Option<usize>),
    /// An annotation-only declaration of a name a later module statement initializes.
    Declaration,
    /// `a = b = literal` binds each name in turn to an equal immutable literal.
    Chained,
}

pub(crate) type Decisions = HashMap<TextRange, Decision>;

/// The module syntax Imre analyzes: ty's parse, with folded guards replaced by their
/// selected statements. Functions that take ty's `ParsedModuleRef` still see the parse.
#[derive(Clone)]
pub(crate) struct ModuleSyntax {
    parsed: ParsedModuleRef,
    folded: Option<(Arc<ast::ModModule>, Arc<Decisions>)>,
}

impl From<ParsedModuleRef> for ModuleSyntax {
    fn from(parsed: ParsedModuleRef) -> Self {
        Self {
            parsed,
            folded: None,
        }
    }
}

impl std::ops::Deref for ModuleSyntax {
    type Target = ParsedModuleRef;

    fn deref(&self) -> &ParsedModuleRef {
        &self.parsed
    }
}

impl ModuleSyntax {
    pub(crate) fn syntax(&self) -> &ast::ModModule {
        match &self.folded {
            Some((module, _)) => module,
            None => self.parsed.syntax(),
        }
    }

    pub(crate) fn suite(&self) -> &ast::Suite {
        &self.syntax().body
    }

    /// Source ranges of statements the folded guards never execute.
    pub(crate) fn dropped_ranges(&self) -> Vec<TextRange> {
        let Some((_, decisions)) = &self.folded else {
            return Vec::new();
        };
        let suite = |body: &[ast::Stmt]| match (body.first(), body.last()) {
            (Some(first), Some(last)) => Some(TextRange::new(first.start(), last.end())),
            _ => None,
        };
        let mut ranges = Vec::new();
        let mut visit = |statement: &ast::Stmt| match (statement, decisions.get(&statement.range())) {
            (ast::Stmt::If(guard), Some(Decision::Branch(chosen))) => {
                if *chosen != Some(0) {
                    ranges.extend(suite(&guard.body));
                }
                for (index, clause) in guard.elif_else_clauses.iter().enumerate() {
                    if *chosen != Some(index + 1) {
                        ranges.push(clause.range());
                    }
                }
            }
            (ast::Stmt::Try(guard), Some(Decision::Try(failure))) => {
                let ast::ExceptHandler::ExceptHandler(handler) = &guard.handlers[0];
                match failure {
                    Some(index) => {
                        let mut protected = Vec::new();
                        for statement in &guard.body {
                            expand(statement, decisions, &mut |s| protected.push(s.range()));
                        }
                        ranges.extend_from_slice(&protected[*index..]);
                        ranges.extend(suite(&guard.orelse));
                    }
                    None => ranges.push(handler.range()),
                }
            }
            (_, Some(Decision::Declaration)) => ranges.push(statement.range()),
            _ => {}
        };
        let mut stack: Vec<&ast::Stmt> = self.parsed.syntax().body.iter().collect();
        while let Some(statement) = stack.pop() {
            visit(statement);
            match statement {
                ast::Stmt::If(guard) => {
                    stack.extend(&guard.body);
                    for clause in &guard.elif_else_clauses {
                        stack.extend(&clause.body);
                    }
                }
                ast::Stmt::Try(guard) => {
                    stack.extend(&guard.body);
                    stack.extend(&guard.orelse);
                    for ast::ExceptHandler::ExceptHandler(handler) in &guard.handlers {
                        stack.extend(&handler.body);
                    }
                }
                _ => {}
            }
        }
        ranges
    }

    pub(crate) fn folded_module(&self) -> Option<Arc<ast::ModModule>> {
        self.folded.as_ref().map(|(module, _)| module.clone())
    }

    pub(crate) fn is_folded(&self) -> bool {
        self.folded.is_some()
    }

    pub(crate) fn fold(&mut self, decisions: Decisions) {
        if decisions.is_empty() {
            self.folded = None;
            return;
        }
        let original = self.parsed.syntax();
        let mut body = Vec::with_capacity(original.body.len());
        for statement in &original.body {
            expand(statement, &decisions, &mut |statement| match statement {
                ast::Stmt::Assign(assign)
                    if decisions.get(&statement.range()) == Some(&Decision::Chained) =>
                {
                    for target in &assign.targets {
                        body.push(ast::Stmt::Assign(ast::StmtAssign {
                            node_index: assign.node_index.clone(),
                            range: TextRange::new(target.start(), assign.end()),
                            targets: vec![target.clone()],
                            value: assign.value.clone(),
                        }));
                    }
                }
                _ => body.push(statement.clone()),
            });
        }
        let module = ast::ModModule {
            node_index: original.node_index.clone(),
            range: original.range,
            body: body.into(),
        };
        self.folded = Some((Arc::new(module), Arc::new(decisions)));
    }

    /// Replace the parse with a re-parse of the same ranges, keeping the folded guards.
    pub(crate) fn replace(&mut self, parsed: ParsedModuleRef) {
        let decisions = self
            .folded
            .take()
            .map(|(_, decisions)| Arc::unwrap_or_clone(decisions));
        self.parsed = parsed;
        if let Some(decisions) = decisions {
            self.fold(decisions);
        }
    }
}

/// Visit the statements that `statement` executes as, in source order.
pub(crate) fn expand<'a>(
    statement: &'a ast::Stmt,
    decisions: &Decisions,
    out: &mut dyn FnMut(&'a ast::Stmt),
) {
    let selected: &[ast::Stmt] = match (statement, decisions.get(&statement.range())) {
        (_, None) => return out(statement),
        (_, Some(Decision::Declaration)) => return,
        (ast::Stmt::If(guard), Some(Decision::Branch(clause))) => match clause {
            None => &[],
            Some(0) => &guard.body,
            Some(index) => &guard.elif_else_clauses[index - 1].body,
        },
        (ast::Stmt::Try(guard), Some(Decision::Try(failure))) => {
            let mut protected = Vec::new();
            for statement in &guard.body {
                expand(statement, decisions, &mut |statement| protected.push(statement));
            }
            let (completed, rest) = match failure {
                Some(index) => {
                    let ast::ExceptHandler::ExceptHandler(handler) = &guard.handlers[0];
                    (&protected[..*index], &handler.body)
                }
                None => (&protected[..], &guard.orelse),
            };
            for &statement in completed {
                if !matches!(statement, ast::Stmt::Pass(_)) {
                    out(statement);
                }
            }
            rest
        }
        _ => return out(statement),
    };
    for statement in selected {
        // A selected `pass` has no effect at module level.
        if !matches!(statement, ast::Stmt::Pass(_)) {
            expand(statement, decisions, out);
        }
    }
}

/// Module-level names that statically denote `sys`, `typing` and their constants.
#[derive(Default)]
struct StaticNames {
    sys: HashSet<String>,
    version_info: HashSet<String>,
    platform: HashSet<String>,
    typing: HashSet<String>,
    type_checking: HashSet<String>,
}

impl StaticNames {
    fn collect(body: &[ast::Stmt]) -> Self {
        use ast::statement_visitor::{StatementVisitor, walk_stmt};

        #[derive(Default)]
        struct Collect {
            imports: HashMap<String, HashSet<(&'static str, Option<String>)>>,
            other: HashSet<String>,
        }
        impl Collect {
            fn target(&mut self, target: &ast::Expr) {
                match target {
                    ast::Expr::Name(name) => {
                        self.other.insert(name.id.to_string());
                    }
                    ast::Expr::Tuple(tuple) => tuple.elts.iter().for_each(|e| self.target(e)),
                    ast::Expr::List(list) => list.elts.iter().for_each(|e| self.target(e)),
                    ast::Expr::Starred(starred) => self.target(&starred.value),
                    _ => {}
                }
            }
        }
        impl<'a> StatementVisitor<'a> for Collect {
            fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
                match stmt {
                    ast::Stmt::Import(import) => {
                        for alias in &import.names {
                            let name = alias.name.as_str();
                            // An unaliased dotted import binds its first component.
                            let (local, origin) = match &alias.asname {
                                Some(local) => (local.as_str(), name),
                                None => {
                                    let root = name.split('.').next().unwrap();
                                    (root, root)
                                }
                            };
                            self.imports
                                .entry(local.to_owned())
                                .or_default()
                                .insert(("module", Some(origin.to_owned())));
                        }
                    }
                    ast::Stmt::ImportFrom(import) => {
                        let module = import.module.as_ref().map(|m| m.to_string());
                        for alias in &import.names {
                            let local = alias.asname.as_ref().unwrap_or(&alias.name);
                            let origin = (import.level == 0)
                                .then(|| format!("{}.{}", module.as_deref().unwrap_or(""), alias.name))
                                .filter(|_| module.is_some());
                            self.imports
                                .entry(local.to_string())
                                .or_default()
                                .insert(("member", origin));
                        }
                    }
                    ast::Stmt::FunctionDef(function) => {
                        self.other.insert(function.name.to_string());
                    }
                    ast::Stmt::ClassDef(class) => {
                        self.other.insert(class.name.to_string());
                    }
                    ast::Stmt::Assign(assign) => {
                        assign.targets.iter().for_each(|t| self.target(t));
                    }
                    ast::Stmt::AnnAssign(assign) => self.target(&assign.target),
                    ast::Stmt::AugAssign(assign) => self.target(&assign.target),
                    ast::Stmt::For(loop_) => {
                        self.target(&loop_.target);
                        walk_stmt(self, stmt);
                    }
                    ast::Stmt::With(with) => {
                        for item in &with.items {
                            if let Some(vars) = &item.optional_vars {
                                self.target(vars);
                            }
                        }
                        walk_stmt(self, stmt);
                    }
                    ast::Stmt::Delete(delete) => delete.targets.iter().for_each(|t| self.target(t)),
                    ast::Stmt::Try(guard) => {
                        for ast::ExceptHandler::ExceptHandler(handler) in &guard.handlers {
                            if let Some(name) = &handler.name {
                                self.other.insert(name.to_string());
                            }
                        }
                        walk_stmt(self, stmt);
                    }
                    // Walrus targets and match captures are not used to spell these constants.
                    _ => walk_stmt(self, stmt),
                }
            }
        }

        let mut collect = Collect::default();
        collect.visit_body(body);
        let mut names = Self::default();
        for (local, origins) in collect.imports {
            if collect.other.contains(&local) || origins.len() != 1 {
                continue;
            }
            let (_, Some(origin)) = origins.into_iter().next().unwrap() else {
                continue;
            };
            let set = match origin.as_str() {
                "sys" => &mut names.sys,
                "sys.version_info" => &mut names.version_info,
                "sys.platform" => &mut names.platform,
                "typing" | "typing_extensions" => &mut names.typing,
                "typing.TYPE_CHECKING" | "typing_extensions.TYPE_CHECKING" => {
                    &mut names.type_checking
                }
                _ => continue,
            };
            set.insert(local);
        }
        names
    }

    fn is_member(&self, expression: &ast::Expr, modules: &HashSet<String>, member: &str) -> bool {
        matches!(expression, ast::Expr::Attribute(attribute)
            if attribute.attr.as_str() == member
                && matches!(&*attribute.value, ast::Expr::Name(name) if modules.contains(name.id.as_str())))
    }

    fn named(expression: &ast::Expr, names: &HashSet<String>) -> bool {
        matches!(expression, ast::Expr::Name(name) if names.contains(name.id.as_str()))
    }

    fn type_checking(&self, expression: &ast::Expr) -> bool {
        Self::named(expression, &self.type_checking)
            || self.is_member(expression, &self.typing, "TYPE_CHECKING")
    }

    fn platform(&self, expression: &ast::Expr) -> bool {
        Self::named(expression, &self.platform) || self.is_member(expression, &self.sys, "platform")
    }

    /// The value of a `sys.version_info` operand, or a slice, index or field of it.
    fn version(&self, expression: &ast::Expr) -> Option<Constant> {
        let whole = |expression: &ast::Expr| {
            Self::named(expression, &self.version_info)
                || self.is_member(expression, &self.sys, "version_info")
        };
        let [major, minor, micro] = crate::version::components(false).map(i64::from);
        let items = vec![
            Constant::Int(major),
            Constant::Int(minor),
            Constant::Int(micro),
            Constant::Str("final".into()),
            Constant::Int(0),
        ];
        if whole(expression) {
            return Some(Constant::Tuple(items));
        }
        match expression {
            ast::Expr::Subscript(subscript) if whole(&subscript.value) => {
                match &*subscript.slice {
                    ast::Expr::Slice(slice)
                        if slice.lower.is_none() && slice.step.is_none() =>
                    {
                        let end = small_int(slice.upper.as_deref()?)?;
                        Some(Constant::Tuple(items.into_iter().take(end).collect()))
                    }
                    index => items.into_iter().nth(small_int(index)?),
                }
            }
            ast::Expr::Attribute(attribute) if whole(&attribute.value) => {
                let index = crate::version::FIELDS
                    .iter()
                    .position(|field| *field == attribute.attr.as_str())?;
                items.into_iter().nth(index)
            }
            _ => None,
        }
    }

    /// Evaluate a test whose value is fixed for the program.
    fn truth(&self, expression: &ast::Expr) -> Option<bool> {
        match expression {
            ast::Expr::BoolOp(operation) => {
                let values = operation
                    .values
                    .iter()
                    .map(|value| self.truth(value))
                    .collect::<Vec<_>>();
                // The operands have no effects, so a known deciding operand decides the test.
                let decisive = operation.op == ast::BoolOp::Or;
                if values.contains(&Some(decisive)) {
                    Some(decisive)
                } else if values.iter().all(Option::is_some) {
                    Some(!decisive)
                } else {
                    None
                }
            }
            ast::Expr::UnaryOp(operation) if operation.op == ast::UnaryOp::Not => {
                self.truth(&operation.operand).map(|value| !value)
            }
            _ if self.type_checking(expression) => Some(false),
            ast::Expr::Compare(compare) => {
                let ([op], [left, right]) = (compare.ops.as_ref(), compare.operands.as_ref()) else {
                    return None;
                };
                if let Some(version) = self.version(left) {
                    return version.compare(*op, &Constant::literal(right)?);
                }
                if self.platform(left) {
                    let platform = host_platform();
                    return match (op, right) {
                        (ast::CmpOp::Eq | ast::CmpOp::NotEq, ast::Expr::StringLiteral(text)) => {
                            Some((text.value.to_str() == platform) == (*op == ast::CmpOp::Eq))
                        }
                        (
                            ast::CmpOp::In | ast::CmpOp::NotIn,
                            ast::Expr::Tuple(ast::ExprTuple { elts, .. })
                            | ast::Expr::List(ast::ExprList { elts, .. })
                            | ast::Expr::Set(ast::ExprSet { elts, .. }),
                        ) => {
                            let mut found = false;
                            for item in elts {
                                let ast::Expr::StringLiteral(text) = item else {
                                    return None;
                                };
                                found |= text.value.to_str() == platform;
                            }
                            Some(found == (*op == ast::CmpOp::In))
                        }
                        _ => None,
                    };
                }
                None
            }
            ast::Expr::Call(call)
                if call.arguments.keywords.is_empty()
                    && let ast::Expr::Attribute(method) = &*call.func
                    && method.attr.as_str() == "startswith"
                    && self.platform(&method.value)
                    && let [prefix] = call.arguments.args.as_ref() =>
            {
                let platform = host_platform();
                match prefix {
                    ast::Expr::StringLiteral(text) => {
                        Some(platform.starts_with(text.value.to_str()))
                    }
                    ast::Expr::Tuple(tuple) => {
                        let mut found = false;
                        for item in &tuple.elts {
                            let ast::Expr::StringLiteral(text) = item else {
                                return None;
                            };
                            found |= platform.starts_with(text.value.to_str());
                        }
                        Some(found)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

fn small_int(expression: &ast::Expr) -> Option<usize> {
    match expression {
        ast::Expr::NumberLiteral(ast::ExprNumberLiteral {
            value: ast::Number::Int(value),
            ..
        }) => value.as_usize(),
        _ => None,
    }
}

/// The `sys.platform` that ty assumes when it checks this program, which is the host's.
pub(crate) fn host_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else {
        "linux"
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Constant {
    Int(i64),
    Str(String),
    Tuple(Vec<Constant>),
}

impl Constant {
    fn literal(expression: &ast::Expr) -> Option<Self> {
        match expression {
            ast::Expr::NumberLiteral(ast::ExprNumberLiteral {
                value: ast::Number::Int(value),
                ..
            }) => Some(Self::Int(value.as_i64()?)),
            ast::Expr::StringLiteral(text) => Some(Self::Str(text.value.to_str().to_owned())),
            ast::Expr::Tuple(tuple) => Some(Self::Tuple(
                tuple
                    .elts
                    .iter()
                    .map(Self::literal)
                    .collect::<Option<_>>()?,
            )),
            _ => None,
        }
    }

    /// Python's ordering of ints, strs and tuples of them; `None` where it raises.
    fn order(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Self::Int(left), Self::Int(right)) => Some(left.cmp(right)),
            (Self::Str(left), Self::Str(right)) => Some(left.cmp(right)),
            (Self::Tuple(left), Self::Tuple(right)) => {
                for (left, right) in left.iter().zip(right) {
                    if left != right {
                        return left.order(right);
                    }
                }
                Some(left.len().cmp(&right.len()))
            }
            _ => None,
        }
    }

    fn compare(&self, op: ast::CmpOp, other: &Self) -> Option<bool> {
        use std::cmp::Ordering::*;
        let same_kind = std::mem::discriminant(self) == std::mem::discriminant(other);
        match op {
            ast::CmpOp::Eq => Some(same_kind && self.order(other) == Some(Equal)),
            ast::CmpOp::NotEq => Some(!same_kind || self.order(other) != Some(Equal)),
            ast::CmpOp::Lt => Some(self.order(other)? == Less),
            ast::CmpOp::LtE => Some(self.order(other)? != Greater),
            ast::CmpOp::Gt => Some(self.order(other)? == Greater),
            ast::CmpOp::GtE => Some(self.order(other)? != Less),
            _ => None,
        }
    }
}

/// A handler that catches exactly the import failure of a protected suite.
fn import_handler(guard: &ast::StmtTry) -> Option<&ast::ExceptHandlerExceptHandler> {
    let [ast::ExceptHandler::ExceptHandler(handler)] = guard.handlers.as_slice() else {
        return None;
    };
    fn caught(expression: &ast::Expr) -> Option<&str> {
        match expression {
            ast::Expr::Name(name) => matches!(
                name.id.as_str(),
                "ImportError" | "ModuleNotFoundError" | "AttributeError"
            )
            .then_some(name.id.as_str()),
            _ => None,
        }
    }
    let names = match handler.type_.as_deref()? {
        ast::Expr::Tuple(tuple) => tuple.elts.iter().map(caught).collect::<Option<Vec<_>>>()?,
        single => vec![caught(single)?],
    };
    (!guard.is_star
        && guard.finalbody.is_empty()
        && handler.name.is_none()
        && names.contains(&"ImportError"))
    .then_some(handler)
}

/// A protected statement other than an import that cannot raise `ImportError`.
fn inert_protected(statement: &ast::Stmt) -> bool {
    fn inert(expression: &ast::Expr) -> bool {
        match expression {
            ast::Expr::Name(_) => true,
            // A missing attribute is a compile-time error in the closed program.
            ast::Expr::Attribute(attribute) => inert(&attribute.value),
            _ => literal_export(expression),
        }
    }
    match statement {
        ast::Stmt::Assign(assign) => {
            assign.targets.iter().all(ast::Expr::is_name_expr) && inert(&assign.value)
        }
        ast::Stmt::AnnAssign(assign) => {
            assign.target.is_name_expr() && assign.value.as_deref().is_some_and(inert)
        }
        ast::Stmt::Expr(expression) => matches!(&*expression.value, ast::Expr::StringLiteral(_)),
        ast::Stmt::Pass(_) => true,
        _ => false,
    }
}

/// Where the closed program finds a module.
enum Location {
    /// Already in the graph, an intrinsic module, a namespace or a declared native archive.
    Available,
    /// Python source whose unconditional imports also execute.
    Source(PathBuf, bool),
    Bundled(&'static str, bool),
    Missing,
    Unknown,
}

const SCAN_DEPTH: usize = 32;

impl Loader<'_> {
    /// Decide the module-level guards of `id` and fold them into its analyzed syntax.
    pub(super) fn fold_guards(&mut self, id: ModuleId) {
        let module = &self.modules[id];
        if !crate::NATIVE_ONLY
            || module.bundled
            || module.archive.is_some()
            || module.checked_declaration.is_some()
            || module.parsed.is_folded()
        {
            return;
        }
        let parsed = module.parsed.clone();
        let body = &parsed.syntax().body;
        let names = StaticNames::collect(body);
        let mut decisions = Decisions::new();
        self.decide_suite(id, &names, body, &mut decisions);
        // An annotation-only declaration is initialized by a later module statement.
        let mut flat = Vec::new();
        for statement in body {
            expand(statement, &decisions, &mut |statement| flat.push(statement));
        }
        for (index, statement) in flat.iter().enumerate() {
            // Literals are immutable values, so binding each target to its own equal
            // literal is the same as binding all of them to one.
            if let ast::Stmt::Assign(assign) = statement
                && assign.targets.len() > 1
                && assign.targets.iter().all(ast::Expr::is_name_expr)
                && immutable_literal(&assign.value)
            {
                decisions.insert(statement.range(), Decision::Chained);
                continue;
            }
            let ast::Stmt::AnnAssign(declaration) = statement else {
                continue;
            };
            let Some(name) = declaration.target.as_name_expr() else {
                continue;
            };
            if declaration.value.is_none()
                && flat[index + 1..]
                    .iter()
                    .any(|later| initializes(later, name.id.as_str()))
            {
                decisions.insert(statement.range(), Decision::Declaration);
            }
        }
        if !decisions.is_empty() {
            self.modules[id].parsed.fold(decisions);
            let folded = self.modules[id].parsed.folded_module();
            self.session.set_folded(id, folded);
        }
    }

    fn decide_suite(
        &mut self,
        id: ModuleId,
        names: &StaticNames,
        body: &[ast::Stmt],
        decisions: &mut Decisions,
    ) {
        for statement in body {
            match statement {
                ast::Stmt::If(guard) => {
                    // A bare TYPE_CHECKING suite keeps its type-only declarations.
                    if names.type_checking(&guard.test) {
                        continue;
                    }
                    let mut chosen = None;
                    let tests = std::iter::once(Some(&*guard.test))
                        .chain(guard.elif_else_clauses.iter().map(|c| c.test.as_ref()));
                    let mut decided = true;
                    for (index, test) in tests.enumerate() {
                        match test.map_or(Some(true), |test| names.truth(test)) {
                            Some(true) => {
                                chosen = Some(index);
                                break;
                            }
                            Some(false) => {}
                            None => {
                                decided = false;
                                break;
                            }
                        }
                    }
                    if !decided {
                        continue;
                    }
                    decisions.insert(statement.range(), Decision::Branch(chosen));
                    if let Some(index) = chosen {
                        let suite = match index {
                            0 => &guard.body,
                            index => &guard.elif_else_clauses[index - 1].body,
                        };
                        self.decide_suite(id, names, suite, decisions);
                    }
                }
                ast::Stmt::Try(guard) => {
                    let Some(handler) = import_handler(guard) else {
                        continue;
                    };
                    self.decide_suite(id, names, &guard.body, decisions);
                    let mut protected = Vec::new();
                    for statement in &guard.body {
                        expand(statement, decisions, &mut |statement| protected.push(statement));
                    }
                    let mut imports = false;
                    let mut failure = None;
                    for (index, statement) in protected.iter().enumerate() {
                        if matches!(statement, ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_)) {
                            imports = true;
                            match self.import_available(id, statement) {
                                Some(true) => {}
                                Some(false) => {
                                    failure = Some(Some(index));
                                    break;
                                }
                                None => break,
                            }
                        } else if !inert_protected(statement) {
                            break;
                        }
                        if index + 1 == protected.len() {
                            failure = Some(None);
                        }
                    }
                    let Some(failure) = failure.filter(|_| imports) else {
                        continue;
                    };
                    decisions.insert(statement.range(), Decision::Try(failure));
                    let rest = match failure {
                        Some(_) => &handler.body,
                        None => &guard.orelse,
                    };
                    self.decide_suite(id, names, rest, decisions);
                }
                _ => {}
            }
        }
    }

    /// Whether every module this import statement executes resolves in the closed program.
    fn import_available(&mut self, id: ModuleId, statement: &ast::Stmt) -> Option<bool> {
        let module = &self.modules[id];
        let (name, is_package) = (module.name.clone(), module.is_package);
        let mut visiting = HashSet::new();
        self.statement_available(&name, is_package, statement, 0, &mut visiting)
    }

    fn statement_available(
        &mut self,
        importer: &str,
        is_package: bool,
        statement: &ast::Stmt,
        depth: usize,
        visiting: &mut HashSet<String>,
    ) -> Option<bool> {
        match statement {
            ast::Stmt::Import(import) => {
                for alias in &import.names {
                    if !self.module_available(alias.name.as_str(), depth, visiting)? {
                        return Some(false);
                    }
                }
                Some(true)
            }
            ast::Stmt::ImportFrom(import) => {
                let suffix = import.module.as_ref().map_or("", |name| name.as_str());
                let base =
                    resolve_import(import_package(importer, is_package), import.level, suffix)?;
                if base == "__future__" {
                    return Some(true);
                }
                if !self.module_available(&base, depth, visiting)? {
                    return Some(false);
                }
                for alias in &import.names {
                    if alias.name.as_str() == "*" {
                        continue;
                    }
                    // A member that is not a submodule is an attribute of the loaded module.
                    let child = format!("{base}.{}", alias.name);
                    match self.locate(&child) {
                        Location::Missing => {}
                        _ => {
                            if !self.module_available(&child, depth, visiting)? {
                                return Some(false);
                            }
                        }
                    }
                }
                Some(true)
            }
            _ => Some(true),
        }
    }

    /// Whether importing `name` completes in the closed program. A module whose
    /// unconditional imports cannot resolve raises `ImportError` when it executes.
    fn module_available(
        &mut self,
        name: &str,
        depth: usize,
        visiting: &mut HashSet<String>,
    ) -> Option<bool> {
        if depth > SCAN_DEPTH {
            return None;
        }
        if let Some((parent, _)) = name.rsplit_once('.')
            && !self.module_available(parent, depth, visiting)?
        {
            return Some(false);
        }
        if !visiting.insert(name.to_owned()) {
            // A cycle completes in the first module that started it.
            return Some(true);
        }
        let (source, is_package) = match self.locate(name) {
            Location::Available => return Some(true),
            Location::Missing => return Some(false),
            Location::Unknown => return None,
            Location::Bundled(source, is_package) => (source.to_owned(), is_package),
            Location::Source(path, is_package) => {
                let bytes = self.fs.read_source(&path).ok()?;
                let identity = self.fs.canonicalize(&path).ok()?;
                let digest = blake3::hash(&bytes).to_hex().to_string();
                self.inputs.declaration_files.push((path.clone(), identity, digest));
                let (source, _) =
                    imre_ast::source_encoding::decode_disk_source(bytes, &path).ok()?;
                (source.to_string(), is_package)
            }
        };
        let parsed = ruff_python_parser::parse_module(&source).ok()?;
        for statement in parsed.suite() {
            if !self.statement_available(name, is_package, statement, depth + 1, visiting)? {
                return Some(false);
            }
        }
        Some(true)
    }

    fn locate(&mut self, name: &str) -> Location {
        if self.by_name.contains_key(name) || IntrinsicModule::named(name).is_some() {
            return Location::Available;
        }
        if let Some((filename, source)) = bundled_runtime_source(name) {
            return Location::Bundled(source, filename.ends_with("/__init__.py"));
        }
        let relative = name.replace('.', "/");
        let mut namespace = false;
        for index in 0..=self.search_roots.len() {
            if index == 0 && self.skip_current_root {
                continue;
            }
            let root = Self::root_at(&self.root, &self.search_roots, index).clone();
            if self.zip_sources.contains_key(&root) {
                return Location::Unknown;
            }
            let base = root.join(&relative);
            for (path, is_package) in [
                (base.join("__init__.py"), true),
                (base.with_added_extension("py"), false),
            ] {
                let present = self.fs.is_file(&path);
                self.inputs.file_checks.insert(path.clone(), present);
                if present {
                    return Location::Source(path, is_package);
                }
            }
            // A rebuilt native archive is declared by a stub beside it.
            for stub in [base.join("__init__.pyi"), base.with_added_extension("pyi")] {
                let present = self.fs.is_file(&stub);
                self.inputs.file_checks.insert(stub, present);
                if present {
                    return Location::Unknown;
                }
            }
            namespace |= self.fs.is_dir(&base);
        }
        if namespace {
            Location::Available
        } else {
            Location::Missing
        }
    }
}

/// A literal whose value has no identity a program can mutate.
fn immutable_literal(expression: &ast::Expr) -> bool {
    match expression {
        ast::Expr::NoneLiteral(_)
        | ast::Expr::BooleanLiteral(_)
        | ast::Expr::NumberLiteral(_)
        | ast::Expr::StringLiteral(_)
        | ast::Expr::BytesLiteral(_) => true,
        ast::Expr::Tuple(tuple) => tuple.elts.iter().all(immutable_literal),
        _ => false,
    }
}

/// A module statement that binds `name` to a value.
fn initializes(statement: &ast::Stmt, name: &str) -> bool {
    let named = |target: &ast::Expr| target.as_name_expr().is_some_and(|n| n.id.as_str() == name);
    match statement {
        ast::Stmt::Assign(assign) => assign.targets.iter().any(named),
        ast::Stmt::AnnAssign(assign) => assign.value.is_some() && named(&assign.target),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(source: &str) -> (StaticNames, ruff_python_parser::Parsed<ast::ModModule>) {
        let parsed = ruff_python_parser::parse_module(source).unwrap();
        (StaticNames::collect(parsed.suite()), parsed)
    }

    fn truth(source: &str) -> Option<bool> {
        let (names, parsed) = names(source);
        let ast::Stmt::If(guard) = parsed.suite().last().unwrap() else {
            panic!("expected an if statement");
        };
        names.truth(&guard.test)
    }

    #[test]
    fn version_tests_fold_against_the_language_version() {
        let [major, minor, _] = crate::version::components(false);
        assert_eq!(major, 3);
        assert!(minor >= 11);
        assert_eq!(truth("import sys\nif sys.version_info >= (3, 11): pass\n"), Some(true));
        assert_eq!(truth("import sys\nif sys.version_info < (3, 8): pass\n"), Some(false));
        assert_eq!(truth("import sys\nif sys.version_info[:2] == (3, 9): pass\n"), Some(false));
        assert_eq!(truth("import sys\nif sys.version_info[0] == 3: pass\n"), Some(true));
        assert_eq!(truth("import sys\nif sys.version_info.major >= 3: pass\n"), Some(true));
        assert_eq!(truth("from sys import version_info as v\nif v > (3,): pass\n"), Some(true));
        assert_eq!(
            truth("import sys\nif sys.version_info >= (3, 11) and not sys.version_info >= (4,): pass\n"),
            Some(true)
        );
        // A version operand and a string compare unequal but cannot be ordered.
        assert_eq!(truth("import sys\nif sys.version_info == 'x': pass\n"), Some(false));
        assert_eq!(truth("import sys\nif sys.version_info < 'x': pass\n"), None);
    }

    #[test]
    fn platform_and_type_checking_tests_fold() {
        let host = host_platform();
        assert_eq!(truth(&format!("import sys\nif sys.platform == {host:?}: pass\n")), Some(true));
        assert_eq!(truth("import sys\nif sys.platform == 'plan9': pass\n"), Some(false));
        assert_eq!(
            truth(&format!("import sys\nif sys.platform in ('plan9', {host:?}): pass\n")),
            Some(true)
        );
        assert_eq!(
            truth(&format!("import sys\nif sys.platform.startswith({:?}): pass\n", &host[..2])),
            Some(true)
        );
        assert_eq!(truth("import typing\nif not typing.TYPE_CHECKING: pass\n"), Some(true));
        assert_eq!(
            truth("from typing import TYPE_CHECKING\nif TYPE_CHECKING or sys.platform == 'x': pass\n"),
            None
        );
        // `or` with one known-true operand is decided by it.
        assert_eq!(
            truth("import sys\nif sys.platform == 'plan9' or sys.version_info >= (3,): pass\n"),
            Some(true)
        );
    }

    #[test]
    fn rebound_or_unknown_names_do_not_fold() {
        assert_eq!(truth("import sys\nsys = object()\nif sys.version_info >= (3,): pass\n"), None);
        assert_eq!(truth("import os as sys\nif sys.version_info >= (3,): pass\n"), None);
        assert_eq!(truth("if sys.version_info >= (3,): pass\n"), None);
        assert_eq!(truth("import sys\nif sys.version_info >= (3,) and len(x): pass\n"), None);
    }

    #[test]
    fn expansion_selects_branches_and_failed_imports() {
        let source = "\
import sys
if sys.version_info >= (3, 11):
    A = 1
    pass
else:
    A = 2
try:
    import first
    B = 1
    import missing
    C = 1
except ImportError:
    B = None
version: str
version = 'x'
";
        let parsed = ruff_python_parser::parse_module(source).unwrap();
        let body = parsed.suite();
        let mut decisions = Decisions::new();
        decisions.insert(body[1].range(), Decision::Branch(Some(0)));
        decisions.insert(body[2].range(), Decision::Try(Some(2)));
        decisions.insert(body[3].range(), Decision::Declaration);
        let mut out = Vec::new();
        for statement in body {
            expand(statement, &decisions, &mut |s| out.push(&source[s.range()]));
        }
        assert_eq!(
            out,
            ["import sys", "A = 1", "import first", "B = 1", "B = None", "version = 'x'"]
        );
    }

    #[test]
    fn only_immutable_literals_split_chained_assignments() {
        let parse = |s: &str| ruff_python_parser::parse_expression(s).unwrap().into_expr();
        assert!(immutable_literal(&parse("(2, 8, 'x', None)")));
        assert!(!immutable_literal(&parse("[]")));
        assert!(!immutable_literal(&parse("(1, [])")));
        assert!(!immutable_literal(&parse("f()")));
    }

    #[test]
    fn closed_values_read_only_earlier_bindings_and_builtins() {
        let parse = |s: &str| ruff_python_parser::parse_expression(s).unwrap().into_expr();
        let bound = |name: &str| matches!(name, "version_info" | "major");
        assert!(super::super::closed_value(&parse("version_info(3, major)"), bound));
        assert!(super::super::closed_value(&parse("str(len('abc'))"), bound));
        assert!(!super::super::closed_value(&parse("later_import.x"), bound));
        assert!(!super::super::closed_value(&parse("[x for x in major]"), bound));
        assert!(!super::super::closed_value(&parse("(y := 1)"), bound));
    }
}
