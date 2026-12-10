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
    /// `name = name` after an unconditional binding of `name` that nothing deletes.
    /// It rebinds the name to the object it already denotes.
    Alias,
    /// The failing import of a folded `try` binds its first names before it raises.
    Partial(usize),
    /// The first initializer of a dropped declaration, which keeps its annotation.
    Annotated(TextRange),
    /// A dropped declaration whose first initializer is the chained assignment at
    /// this range. That target's half of the split carries the annotation.
    DeclaredIn(TextRange),
    /// An import that cannot complete: it raises where it runs, so no later
    /// statement of the module executes.
    Cut,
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
    /// ty's own tree, before any guard is folded. A parse that preparation borrows
    /// from the checked session is this tree, so identity checks compare against it.
    pub(crate) fn checked_syntax(&self) -> &ast::ModModule {
        self.parsed.syntax()
    }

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
                            expand(statement, decisions, &mut |s| protected.push(s));
                        }
                        // A partly completed import still runs; its later names do not.
                        let failed = protected[*index];
                        let skip = match decisions.get(&failed.range()) {
                            Some(&Decision::Partial(count)) => {
                                let aliases = match failed {
                                    ast::Stmt::Import(import) => &import.names[..],
                                    ast::Stmt::ImportFrom(import) => &import.names[..],
                                    _ => &[],
                                };
                                ranges.extend(aliases[count..].iter().map(Ranged::range));
                                1
                            }
                            _ => 0,
                        };
                        ranges.extend(protected[*index + skip..].iter().map(|s| s.range()));
                        ranges.extend(suite(&guard.orelse));
                    }
                    None => ranges.push(handler.range()),
                }
            }
            (_, Some(Decision::Declaration | Decision::DeclaredIn(_) | Decision::Alias)) => {
                ranges.push(statement.range());
            }
            (_, Some(Decision::Cut)) => {
                ranges.push(TextRange::new(statement.end(), self.parsed.syntax().end()));
            }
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
        let mut cut = false;
        for statement in &original.body {
            expand(statement, &decisions, &mut |statement| match statement {
                _ if cut => {}
                ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_)
                    if decisions.get(&statement.range()) == Some(&Decision::Cut) =>
                {
                    cut = true;
                    body.push(statement.clone());
                }
                ast::Stmt::Assign(assign)
                    if decisions.get(&statement.range()) == Some(&Decision::Chained) =>
                {
                    for target in &assign.targets {
                        let range = TextRange::new(target.start(), assign.end());
                        // The declaration this half initializes first, if any.
                        let declared = decisions.iter().find_map(|(&at, decision)| {
                            let Decision::DeclaredIn(chain) = decision else {
                                return None;
                            };
                            let Some(ast::Stmt::AnnAssign(declaration)) =
                                find_statement(&original.body, at)
                            else {
                                return None;
                            };
                            (*chain == assign.range
                                && declaration.target.as_name_expr().map(|n| &n.id)
                                    == target.as_name_expr().map(|n| &n.id))
                            .then_some(declaration)
                        });
                        body.push(match declared {
                            Some(declaration) => ast::Stmt::AnnAssign(ast::StmtAnnAssign {
                                node_index: assign.node_index.clone(),
                                range,
                                target: Box::new(target.clone()),
                                annotation: declaration.annotation.clone(),
                                value: Some(assign.value.clone()),
                                simple: declaration.simple,
                            }),
                            None => ast::Stmt::Assign(ast::StmtAssign {
                                node_index: assign.node_index.clone(),
                                range,
                                targets: vec![target.clone()],
                                value: assign.value.clone(),
                            }),
                        });
                    }
                }
                ast::Stmt::Assign(assign)
                    if let Some(&Decision::Annotated(declaration)) =
                        decisions.get(&statement.range())
                        && let Some(ast::Stmt::AnnAssign(declaration)) =
                            find_statement(&original.body, declaration) =>
                {
                    body.push(ast::Stmt::AnnAssign(ast::StmtAnnAssign {
                        node_index: assign.node_index.clone(),
                        range: assign.range,
                        target: Box::new(assign.targets[0].clone()),
                        annotation: declaration.annotation.clone(),
                        value: Some(assign.value.clone()),
                        simple: declaration.simple,
                    }));
                }
                ast::Stmt::Import(import)
                    if let Some(&Decision::Partial(count)) = decisions.get(&statement.range()) =>
                {
                    let mut import = import.clone();
                    import.names.truncate(count);
                    body.push(ast::Stmt::Import(import));
                }
                ast::Stmt::ImportFrom(import)
                    if let Some(&Decision::Partial(count)) = decisions.get(&statement.range()) =>
                {
                    let mut import = import.clone();
                    import.names.truncate(count);
                    body.push(ast::Stmt::ImportFrom(import));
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

    /// End the module at the import statement at `at`, which cannot complete.
    pub(crate) fn cut(&mut self, at: TextRange) {
        let mut decisions = self
            .folded
            .take()
            .map(|(_, decisions)| Arc::unwrap_or_clone(decisions))
            .unwrap_or_default();
        decisions.insert(at, Decision::Cut);
        self.fold(decisions);
    }

    /// Whether a `try` statement of the module encloses the statement at `at`.
    pub(crate) fn protected(&self, at: TextRange) -> bool {
        fn within(body: &[ast::Stmt], at: TextRange) -> bool {
            body.iter()
                .filter(|statement| statement.range().contains_range(at))
                .any(|statement| match statement {
                    ast::Stmt::Try(_) => true,
                    ast::Stmt::If(guard) => {
                        within(&guard.body, at)
                            || guard
                                .elif_else_clauses
                                .iter()
                                .any(|clause| within(&clause.body, at))
                    }
                    _ => false,
                })
        }
        within(&self.parsed.syntax().body, at)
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

/// The module-level statement with `range`, in any guard's suite.
fn find_statement(body: &[ast::Stmt], range: TextRange) -> Option<&ast::Stmt> {
    for statement in body {
        if statement.range() == range {
            return Some(statement);
        }
        if !statement.range().contains_range(range) {
            continue;
        }
        let found = match statement {
            ast::Stmt::If(guard) => find_statement(&guard.body, range).or_else(|| {
                guard
                    .elif_else_clauses
                    .iter()
                    .find_map(|clause| find_statement(&clause.body, range))
            }),
            ast::Stmt::Try(guard) => find_statement(&guard.body, range)
                .or_else(|| find_statement(&guard.orelse, range))
                .or_else(|| {
                    guard.handlers.iter().find_map(|ast::ExceptHandler::ExceptHandler(h)| {
                        find_statement(&h.body, range)
                    })
                }),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Visit the statements that `statement` executes as, in source order.
pub(crate) fn expand<'a>(
    statement: &'a ast::Stmt,
    decisions: &Decisions,
    out: &mut dyn FnMut(&'a ast::Stmt),
) {
    let selected: &[ast::Stmt] = match (statement, decisions.get(&statement.range())) {
        (_, None) => return out(statement),
        (_, Some(Decision::Declaration | Decision::DeclaredIn(_) | Decision::Alias)) => return,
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
                    // A partly completed import runs with the names it binds.
                    let partial = matches!(
                        decisions.get(&protected[*index].range()),
                        Some(Decision::Partial(_))
                    );
                    (&protected[..*index + usize::from(partial)], &handler.body)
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
    /// The module binds `hasattr` itself.
    shadowed_hasattr: bool,
    /// Every name a module-level statement or import binds.
    bound: HashSet<String>,
    /// The program runs on this host's platform.
    host_target: bool,
    /// Local names that denote an imported module, by module name.
    modules: HashMap<String, String>,
    /// Dotted module names imported without an alias.
    dotted: HashSet<String>,
    /// `hasattr(module, name)` answers for standard-library modules in this program.
    attributes: HashMap<(String, String), bool>,
    /// Module names whose current value is a `True`, `False` or `None` literal, as the
    /// fold walks the module body in execution order.
    constants: std::cell::RefCell<HashMap<String, bool>>,
    /// Names a `global` or `del` statement anywhere in the module can rebind or unbind.
    unstable: HashSet<String>,
    /// Whether the test being decided may read `constants`: only an `if` that chooses
    /// between imports does, so a flag never turns a run-time rebinding into a static one.
    constant_tests: std::cell::Cell<bool>,
}

impl StaticNames {
    fn collect(body: &[ast::Stmt]) -> Self {
        use ast::statement_visitor::{StatementVisitor, walk_stmt};

        #[derive(Default)]
        struct Collect {
            imports: HashMap<String, HashSet<(&'static str, Option<String>)>>,
            other: HashSet<String>,
            dotted: HashSet<String>,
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
                                    if name.contains('.') {
                                        self.dotted.insert(name.to_owned());
                                    }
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
        let mut names = Self {
            shadowed_hasattr: collect.other.contains("hasattr")
                || collect.imports.contains_key("hasattr"),
            bound: collect
                .other
                .iter()
                .chain(collect.imports.keys())
                .cloned()
                .collect(),
            host_target: true,
            dotted: collect.dotted,
            unstable: unstable_names(body),
            ..Self::default()
        };
        for (local, origins) in collect.imports {
            if collect.other.contains(&local) || origins.len() != 1 {
                continue;
            }
            let (kind, Some(origin)) = origins.into_iter().next().unwrap() else {
                continue;
            };
            if kind == "module" {
                names.modules.insert(local.clone(), origin.clone());
            }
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

    /// The value of `sys.platform` or `os.name`, which the host fixes for the program.
    fn host_string(&self, expression: &ast::Expr) -> Option<&'static str> {
        if !self.host_target {
            return None;
        }
        if self.platform(expression) {
            return Some(host_platform());
        }
        match expression {
            ast::Expr::Attribute(attribute)
                if attribute.attr.as_str() == "name"
                    && self.module_name(&attribute.value).as_deref() == Some("os") =>
            {
                Some(host_os_name())
            }
            _ => None,
        }
    }

    /// The imported module an expression denotes.
    fn module_name(&self, expression: &ast::Expr) -> Option<String> {
        match expression {
            ast::Expr::Name(name) => self.modules.get(name.id.as_str()).cloned(),
            ast::Expr::Attribute(attribute) => {
                let dotted = format!("{}.{}", self.module_name(&attribute.value)?, attribute.attr);
                self.dotted.contains(&dotted).then_some(dotted)
            }
            _ => None,
        }
    }

    /// The module and attribute of a `hasattr(module, "name")` test.
    fn has_attribute(&self, expression: &ast::Expr) -> Option<(String, String)> {
        let ast::Expr::Call(call) = expression else {
            return None;
        };
        let (ast::Expr::Name(function), [module, ast::Expr::StringLiteral(attribute)]) =
            (&*call.func, call.arguments.args.as_ref())
        else {
            return None;
        };
        // A module-level name that shadows the builtin binds an import or another value.
        (function.id.as_str() == "hasattr"
            && call.arguments.keywords.is_empty()
            && !self.shadowed_hasattr)
            .then_some(())?;
        Some((self.module_name(module)?, attribute.value.to_str().to_owned()))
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
    /// Record what a statement the module runs does to the literal constants.
    fn run(&self, statement: &ast::Stmt) {
        use ast::visitor::{Visitor, walk_expr};
        // Assignment expressions bind in the module scope, even in a comprehension.
        struct Walrus<'n>(Vec<&'n str>);
        impl<'a> Visitor<'a> for Walrus<'a> {
            fn visit_stmt(&mut self, _: &'a ast::Stmt) {}
            fn visit_expr(&mut self, expr: &'a ast::Expr) {
                if let ast::Expr::Named(named) = expr
                    && let ast::Expr::Name(name) = &*named.target
                {
                    self.0.push(name.id.as_str());
                }
                if !matches!(expr, ast::Expr::Lambda(_)) {
                    walk_expr(self, expr);
                }
            }
        }
        let mut constants = self.constants.borrow_mut();
        let simple = match statement {
            ast::Stmt::Assign(_)
            | ast::Stmt::AnnAssign(_)
            | ast::Stmt::AugAssign(_)
            | ast::Stmt::Expr(_)
            | ast::Stmt::Import(_)
            | ast::Stmt::Pass(_)
            | ast::Stmt::FunctionDef(_)
            | ast::Stmt::ClassDef(_) => true,
            ast::Stmt::ImportFrom(import) => {
                !import.names.iter().any(|alias| alias.name.as_str() == "*")
            }
            _ => false,
        };
        // A compound statement or a star import can bind names the fold does not track.
        if !simple {
            constants.clear();
            return;
        }
        let mut out = Vec::new();
        bound_names(statement, &mut out);
        let mut walrus = Walrus(Vec::new());
        ast::visitor::walk_stmt(&mut walrus, statement);
        for name in out.into_iter().chain(walrus.0) {
            constants.remove(name);
        }
        if let ast::Stmt::Assign(assign) = statement
            && let [ast::Expr::Name(name)] = assign.targets.as_slice()
            && !self.unstable.contains(name.id.as_str())
        {
            let value = match &*assign.value {
                ast::Expr::BooleanLiteral(literal) => Some(literal.value),
                ast::Expr::NoneLiteral(_) => Some(false),
                _ => None,
            };
            if let Some(value) = value {
                constants.insert(name.id.to_string(), value);
            }
        }
    }

    fn truth(&self, expression: &ast::Expr) -> Option<bool> {
        match expression {
            ast::Expr::Name(name)
                if self.constant_tests.get()
                    && let Some(&value) = self.constants.borrow().get(name.id.as_str()) =>
            {
                Some(value)
            }
            ast::Expr::BoolOp(operation) => {
                // Operands run left to right until one decides the test. Each operand
                // the fold evaluates is a constant, so none of them has an effect.
                let decisive = operation.op == ast::BoolOp::Or;
                for value in &operation.values {
                    if self.truth(value)? == decisive {
                        return Some(decisive);
                    }
                }
                Some(!decisive)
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
                if let Some(platform) = self.host_string(left) {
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
            ast::Expr::Call(_) if let Some(key) = self.has_attribute(expression) => {
                self.attributes.get(&key).copied()
            }
            ast::Expr::Call(call)
                if call.arguments.keywords.is_empty()
                    && let ast::Expr::Attribute(method) = &*call.func
                    && method.attr.as_str() == "startswith"
                    && self.platform(&method.value)
                    && let [prefix] = call.arguments.args.as_ref() =>
            {
                let platform = self.host_string(&method.value)?;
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
/// It is the name the runtime reports (`imre_sys_platform`), for a host-target build.
pub(crate) fn host_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// The `os.name` of the host, which matches its `sys.platform`.
fn host_os_name() -> &'static str {
    if cfg!(target_os = "windows") { "nt" } else { "posix" }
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

/// What the one handler of a protected import suite catches.
struct ImportHandler<'a> {
    handler: &'a ast::ExceptHandlerExceptHandler,
    /// `ModuleNotFoundError`: no module of that name exists.
    missing: bool,
    /// Any other `ImportError`: the module exists and lacks the name.
    import: bool,
    attribute: bool,
    /// The handler reads the exception it binds with `as`.
    reads_exception: bool,
}

/// The handler of a protected import suite. The module must not rebind the exception
/// names it lists.
fn import_handler<'a>(guard: &'a ast::StmtTry, names: &StaticNames) -> Option<ImportHandler<'a>> {
    let [ast::ExceptHandler::ExceptHandler(handler)] = guard.handlers.as_slice() else {
        return None;
    };
    if guard.is_star || !guard.finalbody.is_empty() {
        return None;
    }
    fn caught<'e>(expression: &'e ast::Expr, names: &StaticNames) -> Option<&'e str> {
        match expression {
            ast::Expr::Name(name)
                if !names.bound.contains(name.id.as_str())
                && ruff_python_stdlib::builtins::is_python_builtin(
                    name.id.as_str(),
                    crate::version::LANGUAGE.minor,
                    false,
                ) =>
            {
                Some(name.id.as_str())
            }
            _ => None,
        }
    }
    let caught = match handler.type_.as_deref() {
        None => vec!["BaseException"],
        Some(ast::Expr::Tuple(tuple)) => tuple
            .elts
            .iter()
            .map(|element| caught(element, names))
            .collect::<Option<Vec<_>>>()?,
        Some(single) => vec![caught(single, names)?],
    };
    let any = |classes: &[&str]| caught.iter().any(|name| classes.contains(name));
    let missing = any(&["ModuleNotFoundError", "ImportError", "Exception", "BaseException"]);
    let reads_exception = handler.name.as_ref().is_some_and(|bound| {
        use ast::visitor::{Visitor, walk_expr};
        struct Reads<'n>(&'n str, bool);
        impl<'a> Visitor<'a> for Reads<'_> {
            fn visit_expr(&mut self, expr: &'a ast::Expr) {
                if let ast::Expr::Name(name) = expr {
                    self.1 |= name.id.as_str() == self.0;
                }
                walk_expr(self, expr);
            }
        }
        let mut reads = Reads(bound.as_str(), false);
        reads.visit_body(&handler.body);
        reads.1
    });
    missing.then_some(ImportHandler {
        handler,
        missing,
        import: any(&["ImportError", "Exception", "BaseException"]),
        attribute: any(&["AttributeError", "Exception", "BaseException"]),
        reads_exception,
    })
}

/// A module-level `raise` that raises `ImportError` when it runs: `Some(true)` for an
/// import failure, `Some(false)` for another exception, `None` when it is not known.
fn raises_import_error(raise: &ast::StmtRaise) -> Option<bool> {
    let exception = match raise.exc.as_deref()? {
        ast::Expr::Call(call) => &*call.func,
        other => other,
    };
    match exception {
        ast::Expr::Name(name) => Some(matches!(
            name.id.as_str(),
            "ImportError" | "ModuleNotFoundError"
        )),
        _ => None,
    }
}

/// Whether a statement contains a `raise`, outside nested functions and classes
/// when `bodies` is false.
fn contains_raise(statement: &ast::Stmt, bodies: bool) -> bool {
    use ast::statement_visitor::{StatementVisitor, walk_stmt};
    struct Raises(bool, bool);
    impl<'a> StatementVisitor<'a> for Raises {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::Raise(_) => self.0 = true,
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) if !self.1 => {}
                _ => walk_stmt(self, stmt),
            }
        }
    }
    let mut raises = Raises(false, bodies);
    raises.visit_stmt(statement);
    raises.0
}

/// Whether a function or class can raise an import failure when a module statement
/// calls it: it names `ImportError` or `ModuleNotFoundError` in a `raise`.
fn raises_import_error_in_body(statement: &ast::Stmt) -> bool {
    use ast::statement_visitor::{StatementVisitor, walk_stmt};
    struct Raises(bool);
    impl<'a> StatementVisitor<'a> for Raises {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            if let ast::Stmt::Raise(raise) = stmt {
                self.0 |= raises_import_error(raise) != Some(false);
            }
            walk_stmt(self, stmt);
        }
    }
    let mut raises = Raises(false);
    raises.visit_stmt(statement);
    raises.0
}

/// The names a module-level statement binds when it runs.
pub(crate) fn bound_names<'a>(statement: &'a ast::Stmt, out: &mut Vec<&'a str>) {
    fn target<'a>(expression: &'a ast::Expr, out: &mut Vec<&'a str>) {
        match expression {
            ast::Expr::Name(name) => out.push(name.id.as_str()),
            ast::Expr::Tuple(tuple) => tuple.elts.iter().for_each(|e| target(e, out)),
            ast::Expr::List(list) => list.elts.iter().for_each(|e| target(e, out)),
            ast::Expr::Starred(starred) => target(&starred.value, out),
            _ => {}
        }
    }
    match statement {
        ast::Stmt::FunctionDef(function) => out.push(function.name.as_str()),
        ast::Stmt::ClassDef(class) => out.push(class.name.as_str()),
        ast::Stmt::Assign(assign) => assign.targets.iter().for_each(|t| target(t, out)),
        ast::Stmt::AnnAssign(assign) if assign.value.is_some() => target(&assign.target, out),
        ast::Stmt::AugAssign(assign) => target(&assign.target, out),
        ast::Stmt::TypeAlias(alias) => target(&alias.name, out),
        ast::Stmt::Import(import) => out.extend(import.names.iter().map(|alias| {
            alias.asname.as_ref().map_or_else(
                || alias.name.split('.').next().unwrap_or_default(),
                |name| name.as_str(),
            )
        })),
        ast::Stmt::ImportFrom(import) => out.extend(
            import
                .names
                .iter()
                .filter(|alias| alias.name.as_str() != "*")
                .map(|alias| alias.asname.as_ref().unwrap_or(&alias.name).as_str()),
        ),
        _ => {}
    }
}

/// What the closed program knows about one importable module.
#[derive(Debug, Default)]
pub(crate) struct ModuleFacts {
    /// `Some(true)` when importing it completes, `Some(false)` when it raises
    /// `ImportError`, `None` when the fold cannot tell.
    imports: Option<bool>,
    /// Names its module body binds unconditionally.
    binds: HashSet<String>,
    /// It can bind other names: a conditional binding, a star import or `__getattr__`.
    open: bool,
    /// A standard-library module whose names are its typeshed declarations.
    stdlib: bool,
    /// Importing it raises `ModuleNotFoundError`: it, or a module it needs, does not exist.
    missing: bool,
}

/// Where the loader finds a module, by the same search an unguarded import makes.
enum Location {
    Loaded(ModuleId),
    /// An intrinsic or shipped standard-library module, or a native archive.
    Provided { stdlib: bool },
    Source(PathBuf, bool),
    /// A standard-library source compiled into Imre, scanned like a dependency.
    Bundled(&'static str, bool),
    Namespace,
    Missing,
    Unknown,
}

const SCAN_DEPTH: usize = 32;

/// Shipped sources that `load_source` selects by name before the bundled table.
const LOADER_SOURCES: &[&str] = &[
    "cmd",
    "stat",
    "inspect",
    "dataclasses",
    "_imre_socketserver_reader",
    "selectors",
    "doctest",
    "pyexpat",
    "xml.parsers.expat",
    "unittest.signals",
    "pkgutil",
    "zipimport",
    "platform",
    "mimetypes",
    "string",
    "xml.etree.ElementTree",
    "xml.etree.ElementPath",
    "zoneinfo",
    "email.message",
    "unittest",
];

/// The module a guarded import is decided for, and the module whose ty session
/// answers standard-library questions.
#[derive(Clone)]
struct Importer {
    name: String,
    is_package: bool,
    owner: ModuleId,
}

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
        let importer = Importer {
            name: module.name.clone(),
            is_package: module.is_package,
            owner: id,
        };
        let parsed = module.parsed.clone();
        let body = &parsed.syntax().body;
        let decisions = self.decide_module(&importer, body);
        if !decisions.is_empty() {
            self.modules[id].parsed.fold(decisions);
            let folded = self.modules[id].parsed.folded_module();
            self.session.set_folded(id, folded);
        }
    }

    /// The static names of a module body, with its `hasattr` tests answered.
    fn static_names(&mut self, owner: ModuleId, body: &[ast::Stmt]) -> StaticNames {
        let mut names = StaticNames::collect(body);
        names.host_target = self.host_target;
        let mut tests = Vec::new();
        guard_tests(body, &mut tests);
        for test in tests {
            use ast::visitor::{Visitor, walk_expr};
            struct Calls<'n>(&'n StaticNames, Vec<(String, String)>);
            impl<'a> Visitor<'a> for Calls<'_> {
                fn visit_expr(&mut self, expr: &'a ast::Expr) {
                    if let Some(key) = self.0.has_attribute(expr) {
                        self.1.push(key);
                    }
                    walk_expr(self, expr);
                }
            }
            let mut calls = Calls(&names, Vec::new());
            calls.visit_expr(test);
            for (module, attribute) in calls.1 {
                if let Some(present) = self.stdlib_binds(owner, &module, &attribute) {
                    names.attributes.insert((module, attribute), present);
                }
            }
        }
        names
    }

    fn stdlib_binds(&mut self, owner: ModuleId, module: &str, name: &str) -> Option<bool> {
        let stub = self.session.stdlib_stub(owner, module)?;
        let parsed = ruff_python_parser::parse_module(&stub).ok()?;
        stub_binds(parsed.suite(), name)
    }

    /// All fold decisions for one module body.
    fn decide_module(&mut self, importer: &Importer, body: &[ast::Stmt]) -> Decisions {
        let names = self.static_names(importer.owner, body);
        let mut decisions = Decisions::new();
        let mut bound = HashSet::new();
        self.decide_suite(importer, &names, body, &mut decisions, &mut bound);
        let mut flat = Vec::new();
        for statement in body {
            expand(statement, &decisions, &mut |statement| flat.push(statement));
        }
        for statement in &flat {
            // Literals are immutable values, so binding each target to its own equal
            // literal is the same as binding all of them to one.
            if let ast::Stmt::Assign(assign) = statement
                && assign.targets.len() > 1
                && assign.targets.iter().all(ast::Expr::is_name_expr)
                && immutable_literal(&assign.value)
            {
                decisions.insert(statement.range(), Decision::Chained);
            }
        }
        for (index, statement) in flat.iter().enumerate() {
            // An annotation-only declaration is initialized by a later module statement.
            // The first initializer carries its annotation.
            let ast::Stmt::AnnAssign(declaration) = statement else {
                continue;
            };
            let Some(name) = declaration.target.as_name_expr() else {
                continue;
            };
            if declaration.value.is_some() {
                continue;
            }
            match flat[index + 1..]
                .iter()
                .find(|later| initializes(later, name.id.as_str()))
            {
                Some(ast::Stmt::AnnAssign(_)) => {
                    decisions.insert(statement.range(), Decision::Declaration);
                }
                Some(later @ ast::Stmt::Assign(assign)) if assign.targets.len() == 1 => {
                    decisions.insert(statement.range(), Decision::Declaration);
                    decisions.insert(later.range(), Decision::Annotated(statement.range()));
                }
                // A literal that nothing writes again has the declared type's values
                // only, so its own type is the contract. Otherwise its half of the
                // chain carries the annotation that later stores are checked against.
                Some(later)
                    if decisions.get(&later.range()) == Some(&Decision::Chained) =>
                {
                    let binds = |other: &ast::Stmt| {
                        let mut out = Vec::new();
                        bound_names(other, &mut out);
                        out.contains(&name.id.as_str())
                    };
                    // Compound statements and star imports are not scanned for
                    // bindings, so they count as possible writes.
                    let rewritten = flat.iter().filter(|other| binds(other)).count() > 1
                        || declares_global(body, name.id.as_str())
                        || flat.iter().any(|other| {
                            matches!(
                                other,
                                ast::Stmt::If(_)
                                    | ast::Stmt::For(_)
                                    | ast::Stmt::While(_)
                                    | ast::Stmt::With(_)
                                    | ast::Stmt::Try(_)
                                    | ast::Stmt::Match(_)
                            ) || matches!(other, ast::Stmt::ImportFrom(import)
                                if import.names.iter().any(|alias| alias.name.as_str() == "*"))
                        });
                    let decision = if rewritten {
                        Decision::DeclaredIn(later.range())
                    } else {
                        Decision::Declaration
                    };
                    decisions.insert(statement.range(), decision);
                }
                _ => {}
            }
        }
        for range in self_aliases(&flat, body) {
            decisions.insert(range, Decision::Alias);
        }
        decisions
    }

    fn decide_suite(
        &mut self,
        importer: &Importer,
        names: &StaticNames,
        body: &[ast::Stmt],
        decisions: &mut Decisions,
        bound: &mut HashSet<String>,
    ) {
        'statements: for statement in body {
            match statement {
                ast::Stmt::If(guard) => 'guard: {
                    // A bare TYPE_CHECKING suite keeps its type-only declarations.
                    if names.type_checking(&guard.test) {
                        break 'guard;
                    }
                    let mut chosen = None;
                    let tests = std::iter::once(Some(&*guard.test))
                        .chain(guard.elif_else_clauses.iter().map(|c| c.test.as_ref()));
                    let imports = std::iter::once(&guard.body)
                        .chain(guard.elif_else_clauses.iter().map(|c| &c.body))
                        .flatten()
                        .any(|s| matches!(s, ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_)));
                    names.constant_tests.set(imports);
                    let mut undecided = false;
                    for (index, test) in tests.enumerate() {
                        match test.map_or(Some(true), |test| names.truth(test)) {
                            Some(true) => {
                                chosen = Some(index);
                                break;
                            }
                            Some(false) => {}
                            None => {
                                undecided = true;
                                break;
                            }
                        }
                    }
                    names.constant_tests.set(false);
                    if undecided {
                        break 'guard;
                    }
                    decisions.insert(statement.range(), Decision::Branch(chosen));
                    if let Some(index) = chosen {
                        let suite = match index {
                            0 => &guard.body,
                            index => &guard.elif_else_clauses[index - 1].body,
                        };
                        self.decide_suite(importer, names, suite, decisions, bound);
                    }
                    continue 'statements;
                }
                ast::Stmt::Try(guard) => {
                    if let Some(decided) = self.decide_try(importer, names, guard, decisions, bound) {
                        *decisions = decided;
                        continue;
                    }
                }
                _ => {}
            }
            // An undecided compound statement may bind any of its names.
            let mut out = Vec::new();
            bound_names(statement, &mut out);
            match statement {
                ast::Stmt::If(guard) => {
                    for suite in std::iter::once(&guard.body)
                        .chain(guard.elif_else_clauses.iter().map(|c| &c.body))
                    {
                        suite.iter().for_each(|s| bound_names(s, &mut out));
                    }
                }
                ast::Stmt::Try(guard) => {
                    guard.body.iter().for_each(|s| bound_names(s, &mut out));
                    guard.orelse.iter().for_each(|s| bound_names(s, &mut out));
                    for ast::ExceptHandler::ExceptHandler(handler) in &guard.handlers {
                        handler.body.iter().for_each(|s| bound_names(s, &mut out));
                    }
                }
                _ => {}
            }
            names.run(statement);
            bound.extend(out.into_iter().map(str::to_owned));
        }
    }

    /// The decisions after folding `guard`, or `None` when it stays a run-time `try`.
    /// Nested decisions are made in a copy, so a guard that does not fold leaves none.
    fn decide_try(
        &mut self,
        importer: &Importer,
        names: &StaticNames,
        guard: &ast::StmtTry,
        decisions: &Decisions,
        bound: &mut HashSet<String>,
    ) -> Option<Decisions> {
        // The constants as the `try` starts. Deciding the protected suite walks all of
        // it; only the statements that run before the failure count.
        let constants = names.constants.borrow().clone();
        let decided = self.decide_folded_try(importer, names, guard, decisions, bound, &constants);
        if decided.is_none() {
            *names.constants.borrow_mut() = constants;
        }
        decided
    }

    fn decide_folded_try(
        &mut self,
        importer: &Importer,
        names: &StaticNames,
        guard: &ast::StmtTry,
        decisions: &Decisions,
        bound: &mut HashSet<String>,
        constants: &HashMap<String, bool>,
    ) -> Option<Decisions> {
        let ImportHandler {
            handler,
            missing: catches_missing,
            import: catches_import,
            attribute: catches_attribute,
            reads_exception,
        } = import_handler(guard, names)?;
        let mut decided = decisions.clone();
        let mut inner = bound.clone();
        self.decide_suite(importer, names, &guard.body, &mut decided, &mut inner);
        *names.constants.borrow_mut() = constants.clone();
        let mut protected = Vec::new();
        for statement in &guard.body {
            expand(statement, &decided, &mut |statement| protected.push(statement));
        }
        let mut imports = false;
        // (statement index, names it binds before failing)
        let mut failure = None;
        let mut local = bound.clone();
        // Names the protected suite has bound to a module by a completed `import`.
        let mut imported: HashMap<String, String> = HashMap::new();
        for (index, statement) in protected.iter().enumerate() {
            match statement {
                ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_) => {
                    imports = true;
                    let mut out = Vec::new();
                    bound_names(statement, &mut out);
                    // An import that replaces an earlier module binding keeps its
                    // run-time rebinding.
                    if out.iter().any(|name| local.contains(*name)) {
                        return None;
                    }
                    match self.import_failure(importer, statement, 0)? {
                        None => {
                            for name in &out {
                                imported.remove(*name);
                            }
                            if let ast::Stmt::Import(import) = statement {
                                for alias in &import.names {
                                    let (local_name, module) = match &alias.asname {
                                        Some(asname) => (asname.as_str(), alias.name.as_str()),
                                        None => {
                                            let first = alias.name.split('.').next().unwrap_or_default();
                                            (first, first)
                                        }
                                    };
                                    imported.insert(local_name.to_owned(), module.to_owned());
                                }
                            }
                            local.extend(out.into_iter().map(str::to_owned));
                        }
                        Some((count, missing)) => {
                            // An error the handler does not catch leaves the module.
                            let caught = if missing { catches_missing } else { catches_import };
                            if !caught {
                                return None;
                            }
                            failure = Some(Some((index, count)));
                            break;
                        }
                    }
                }
                _ => {
                    match self.inert_protected(importer, names, statement, &local, &imported)? {
                        Inert::Runs => {}
                        Inert::Raises if catches_attribute => {
                            failure = Some(Some((index, 0)));
                            break;
                        }
                        Inert::Raises => return None,
                    }
                    let mut out = Vec::new();
                    bound_names(statement, &mut out);
                    for name in &out {
                        imported.remove(*name);
                    }
                    local.extend(out.into_iter().map(str::to_owned));
                }
            }
            if index + 1 == protected.len() {
                failure = Some(None);
            }
        }
        let failure = failure.filter(|_| imports)?;
        // The handler body would read an exception that the fold does not create.
        if failure.is_some() && reads_exception {
            return None;
        }
        // The statements before the failing one run, and the failing import binds
        // some of its names.
        let ran = failure.map_or(protected.len(), |(index, _)| index + 1);
        for statement in &protected[..ran] {
            names.run(statement);
        }
        decided.insert(
            guard.range(),
            Decision::Try(failure.map(|(index, _)| index)),
        );
        if let Some((index, count)) = failure
            && count != 0
        {
            decided.insert(protected[index].range(), Decision::Partial(count));
        }
        let rest = match failure {
            Some(_) => &handler.body,
            None => &guard.orelse,
        };
        *bound = local;
        self.decide_suite(importer, names, rest, &mut decided, bound);
        Some(decided)
    }

    /// Whether a protected statement other than an import completes: `None` when the
    /// fold cannot tell.
    fn inert_protected(
        &mut self,
        importer: &Importer,
        names: &StaticNames,
        statement: &ast::Stmt,
        bound: &HashSet<String>,
        imported: &HashMap<String, String>,
    ) -> Option<Inert> {
        let value = match statement {
            ast::Stmt::Assign(assign) if assign.targets.iter().all(ast::Expr::is_name_expr) => {
                &*assign.value
            }
            ast::Stmt::AnnAssign(assign) if assign.target.is_name_expr() => {
                assign.value.as_deref()?
            }
            ast::Stmt::Expr(expression)
                if matches!(&*expression.value, ast::Expr::StringLiteral(_)) =>
            {
                return Some(Inert::Runs);
            }
            ast::Stmt::Pass(_) => return Some(Inert::Runs),
            _ => return None,
        };
        match value {
            ast::Expr::Name(name) => (bound.contains(name.id.as_str())
                || ruff_python_stdlib::builtins::is_python_builtin(
                    name.id.as_str(),
                    crate::version::LANGUAGE.minor,
                    false,
                ))
            .then_some(Inert::Runs),
            // A module attribute exists when the module binds it.
            ast::Expr::Attribute(attribute) => {
                // A module the protected suite imported, then one the module imports.
                let module = match &*attribute.value {
                    ast::Expr::Name(name) if let Some(module) = imported.get(name.id.as_str()) => {
                        module.clone()
                    }
                    _ => names.module_name(&attribute.value)?,
                };
                let present = self.module_binds(importer, &module, attribute.attr.as_str(), 0)?;
                Some(if present { Inert::Runs } else { Inert::Raises })
            }
            _ => literal_export(value).then_some(Inert::Runs),
        }
    }

    /// Whether an import statement completes. `Some(None)` when it does, `Some(Some(n))`
    /// when it raises `ImportError` after binding its first `n` names, `None` when the
    /// fold cannot tell.
    fn statement_failure(
        &mut self,
        importer: &Importer,
        statement: &ast::Stmt,
        depth: usize,
    ) -> Option<Option<usize>> {
        Some(
            self.import_failure(importer, statement, depth)?
                .map(|(count, _)| count),
        )
    }

    /// As `statement_failure`, and whether the error is a `ModuleNotFoundError`.
    fn import_failure(
        &mut self,
        importer: &Importer,
        statement: &ast::Stmt,
        depth: usize,
    ) -> Option<Option<(usize, bool)>> {
        match statement {
            ast::Stmt::Import(import) => {
                for (index, alias) in import.names.iter().enumerate() {
                    let facts = self.module_facts(importer, alias.name.as_str(), depth);
                    if !facts.imports? {
                        return Some(Some((index, facts.missing)));
                    }
                }
                Some(None)
            }
            ast::Stmt::ImportFrom(import) => {
                let suffix = import.module.as_ref().map_or("", |name| name.as_str());
                let base = resolve_import(
                    import_package(&importer.name, importer.is_package),
                    import.level,
                    suffix,
                )?;
                if base == "__future__" {
                    return Some(None);
                }
                let facts = self.module_facts(importer, &base, depth);
                if !facts.imports? {
                    return Some(Some((0, facts.missing)));
                }
                for (index, alias) in import.names.iter().enumerate() {
                    let name = alias.name.as_str();
                    if name == "*" {
                        continue;
                    }
                    // The module's own binding wins over a submodule of the same name.
                    let binds = self.module_binds(importer, &base, name, depth);
                    if binds == Some(true) {
                        continue;
                    }
                    let child = format!("{base}.{name}");
                    match self.module_imports(importer, &child, depth) {
                        Some(true) => {}
                        Some(false) if binds == Some(false) => return Some(Some((index, false))),
                        _ => return None,
                    }
                }
                Some(None)
            }
            _ => Some(None),
        }
    }

    /// Whether importing `name` completes in the closed program.
    fn module_imports(&mut self, importer: &Importer, name: &str, depth: usize) -> Option<bool> {
        self.module_facts(importer, name, depth).imports
    }

    /// Whether `module` binds `name` after it is imported. `None` when unknown.
    fn module_binds(
        &mut self,
        importer: &Importer,
        module: &str,
        name: &str,
        depth: usize,
    ) -> Option<bool> {
        let facts = self.module_facts(importer, module, depth);
        if facts.binds.contains(name) {
            Some(true)
        } else if facts.stdlib
            && IntrinsicModule::named(module)
                .and_then(|intrinsic| intrinsic.symbol(name))
                .is_some_and(|binding| binding != Binding::ConditionalValue)
        {
            // The compiler provides this member, though the module's stub may not
            // declare it (`_codecs._imre_bind_module_search` for the shipped encodings).
            Some(true)
        } else if facts.stdlib {
            self.stdlib_binds(importer.owner, module, name)
        } else if facts.open || facts.imports != Some(true) {
            None
        } else {
            Some(false)
        }
    }

    /// The facts about a module, decided once per program.
    fn module_facts(&mut self, importer: &Importer, name: &str, depth: usize) -> Arc<ModuleFacts> {
        if let Some(facts) = self.module_facts.get(name) {
            return facts.clone();
        }
        let facts = Arc::new(self.find_facts(importer, name, depth));
        // A module still being decided is cyclic. Its answer stays provisional.
        if facts.imports.is_some() || depth == 0 {
            self.module_facts.insert(name.to_owned(), facts.clone());
        }
        facts
    }

    fn find_facts(&mut self, importer: &Importer, name: &str, depth: usize) -> ModuleFacts {
        let unknown = ModuleFacts {
            open: true,
            ..ModuleFacts::default()
        };
        if depth > SCAN_DEPTH {
            return unknown;
        }
        if let Some((parent, _)) = name.rsplit_once('.') {
            let parent = self.module_facts(importer, parent, depth + 1);
            match parent.imports {
                Some(true) => {}
                Some(false) => {
                    return ModuleFacts {
                        imports: Some(false),
                        missing: parent.missing,
                        ..ModuleFacts::default()
                    };
                }
                None => return unknown,
            }
        }
        let (source, is_package, stdlib) = match self.locate(name) {
            Location::Loaded(id) => return self.loaded_facts(id),
            Location::Provided { stdlib } => {
                return ModuleFacts {
                    imports: Some(true),
                    open: !stdlib,
                    stdlib,
                    ..ModuleFacts::default()
                };
            }
            Location::Namespace => {
                return ModuleFacts {
                    imports: Some(true),
                    open: true,
                    ..ModuleFacts::default()
                };
            }
            Location::Missing => {
                return ModuleFacts {
                    imports: Some(false),
                    missing: true,
                    ..ModuleFacts::default()
                };
            }
            Location::Unknown => return unknown,
            Location::Source(path, is_package) => {
                let Some(source) = self.read_scanned(&path) else {
                    return unknown;
                };
                (source, is_package, false)
            }
            // The names a standard-library module binds come from its stub.
            Location::Bundled(source, is_package) => (source.to_owned(), is_package, true),
        };
        let Ok(parsed) = ruff_python_parser::parse_module(&source) else {
            return unknown;
        };
        // Mark the module as in progress: a cyclic import completes in the module
        // that started it.
        self.module_facts.insert(
            name.to_owned(),
            Arc::new(ModuleFacts {
                imports: Some(true),
                open: true,
                ..ModuleFacts::default()
            }),
        );
        let dependency = Importer {
            name: name.to_owned(),
            is_package,
            owner: importer.owner,
        };
        let decisions = self.decide_module(&dependency, parsed.suite());
        let mut flat = Vec::new();
        for statement in parsed.suite() {
            expand(statement, &decisions, &mut |statement| flat.push(statement));
        }
        let mut facts = ModuleFacts {
            imports: Some(true),
            stdlib,
            ..ModuleFacts::default()
        };
        for statement in flat {
            let mut out = Vec::new();
            bound_names(statement, &mut out);
            match statement {
                ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_) => {
                    let partial = match decisions.get(&statement.range()) {
                        Some(&Decision::Partial(count)) => Some(count),
                        _ => None,
                    };
                    if let ast::Stmt::ImportFrom(import) = statement
                        && import.names.iter().any(|alias| alias.name.as_str() == "*")
                    {
                        facts.open = true;
                    }
                    if partial.is_none() {
                        match self.import_failure(&dependency, statement, depth + 1) {
                            Some(None) => {}
                            Some(Some((_, missing))) => {
                                facts.imports = Some(false);
                                facts.missing = missing;
                                break;
                            }
                            None => {
                                facts.imports = None;
                                break;
                            }
                        }
                    }
                }
                ast::Stmt::Raise(raise) => {
                    facts.imports = raises_import_error(raise).filter(|&e| e).map(|_| false);
                    break;
                }
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) => {
                    if raises_import_error_in_body(statement) {
                        facts.imports = None;
                        break;
                    }
                }
                ast::Stmt::If(_)
                | ast::Stmt::Try(_)
                | ast::Stmt::For(_)
                | ast::Stmt::While(_)
                | ast::Stmt::With(_)
                | ast::Stmt::Match(_) => {
                    if contains_raise(statement, false) || raises_import_error_in_body(statement) {
                        facts.imports = None;
                        break;
                    }
                    facts.open = true;
                }
                _ => {}
            }
            if out.contains(&"__getattr__") {
                facts.open = true;
            }
            facts.binds.extend(out.into_iter().map(str::to_owned));
        }
        // The caller records the final answer.
        self.module_facts.remove(name);
        facts
    }

    /// Facts from a module the loader has loaded, using its folded body and bindings.
    fn loaded_facts(&mut self, id: ModuleId) -> ModuleFacts {
        let module = &self.modules[id];
        let stdlib = module.bundled;
        let mut facts = ModuleFacts {
            imports: Some(true),
            stdlib,
            open: !stdlib && (self.loading.contains(&id) || module.bindings.contains_key("__getattr__")),
            ..ModuleFacts::default()
        };
        if stdlib || module.archive.is_some() {
            facts.open |= module.archive.is_some();
            return facts;
        }
        for (name, binding) in &module.bindings {
            if *binding == Binding::ConditionalValue {
                facts.open = true;
            } else {
                facts.binds.insert(name.clone());
            }
        }
        for statement in module.parsed.suite() {
            let risky = match statement {
                ast::Stmt::Raise(raise) => {
                    facts.imports = raises_import_error(raise).filter(|&e| e).map(|_| false);
                    break;
                }
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) => {
                    raises_import_error_in_body(statement)
                }
                _ => contains_raise(statement, false) || raises_import_error_in_body(statement),
            };
            if risky {
                facts.imports = None;
                break;
            }
        }
        facts
    }

    /// Read a dependency's source and record it as a build input.
    fn read_scanned(&mut self, path: &Path) -> Option<String> {
        let bytes = self.fs.read_source(path).ok()?;
        let identity = self.fs.canonicalize(path).ok()?;
        let digest = blake3::hash(&bytes).to_hex().to_string();
        if !self
            .inputs
            .declaration_files
            .iter()
            .any(|(scanned, _, _)| scanned == path)
        {
            self.inputs
                .declaration_files
                .push((path.to_owned(), identity, digest));
        }
        let (source, _) = imre_ast::source_encoding::decode_disk_source(bytes, path).ok()?;
        Some(source.to_string())
    }

    /// A shipped standard-library module. A bundled source is scanned, since its own
    /// imports decide whether it loads in this build; the loader's named sources and
    /// shipped interfaces load.
    fn shipped(&self, name: &str) -> Location {
        if LOADER_SOURCES.contains(&name) || shipped_interface(name).is_some() {
            return Location::Provided { stdlib: true };
        }
        match bundled_runtime_source(name) {
            Some((filename, source)) => Location::Bundled(source, filename.ends_with("/__init__.py")),
            None => Location::Provided { stdlib: true },
        }
    }

    /// Find a module in the order `load_source` and `load_new_module` search.
    fn locate(&mut self, name: &str) -> Location {
        if let Some(&id) = self.by_name.get(name) {
            return Location::Loaded(id);
        }
        if matches!(
            name,
            FRACTION_CLASS
                | METADATA_VERSION
                | TEMPFILE_SPOOL
                | INSPECT_FUNCTIONS
                | LOGGING_CLASSES
                | LOGGING_HANDLER_CLASSES
                | TEXTWRAP_FUNCTIONS
                | TEXTWRAP_WRAPPER
        ) {
            return Location::Missing;
        }
        if IntrinsicModule::named(name).is_some() {
            return Location::Provided { stdlib: true };
        }
        match self.native_project_provider(name) {
            Ok(None) => {}
            Ok(Some(_)) | Err(_) => return Location::Unknown,
        }
        // A shipped source wins over the search path, except where the loader searches
        // the path first.
        let shipped = LOADER_SOURCES.contains(&name)
            || shipped_interface(name).is_some()
            || bundled_runtime_source(name).is_some();
        if shipped && !matches!(name, "ssl" | "cmd") {
            return self.shipped(name);
        }
        // A regular package owns its subtree; a namespace searches its portions.
        let roots: Vec<usize> = match name.rsplit_once('.') {
            Some((parent, _)) => match self.by_name.get(parent) {
                Some(&id) => match &self.modules[id].search_roots {
                    SearchRoots::Single(root) => vec![*root],
                    SearchRoots::Namespace(roots) => roots.clone(),
                },
                None => match self.locate(parent) {
                    Location::Source(path, _) => {
                        // The innermost root that contains the parent found it.
                        let found = (0..=self.search_roots.len())
                            .filter(|&index| {
                                path.starts_with(Self::root_at(&self.root, &self.search_roots, index))
                            })
                            .max_by_key(|&index| {
                                Self::root_at(&self.root, &self.search_roots, index)
                                    .components()
                                    .count()
                            });
                        match found {
                            Some(index) => vec![index],
                            None => return Location::Unknown,
                        }
                    }
                    Location::Namespace => (0..=self.search_roots.len()).collect(),
                    Location::Missing => return Location::Missing,
                    // CPython's standard library declares every submodule it has. Any
                    // other child of a shipped standard module is absent, unless a
                    // project file could shadow it.
                    Location::Provided { stdlib: true } | Location::Bundled(..) if !shipped => {
                        if super::vendored_stdlib_declaration(name).is_some() {
                            return Location::Unknown;
                        }
                        let base = Self::root_at(&self.root, &self.search_roots, 0)
                            .join(name.replace('.', "/"));
                        let file = base.with_extension("py");
                        if self.fs.is_dir(&base) || self.fs.is_file(&file) {
                            return Location::Unknown;
                        }
                        self.inputs.missing.push(base);
                        self.inputs.missing.push(file);
                        return Location::Missing;
                    }
                    _ => return Location::Unknown,
                },
            },
            None => (0..=self.search_roots.len()).collect(),
        };
        let relative = name.replace('.', "/");
        let mut namespace = false;
        for index in roots {
            if index == 0 && self.skip_current_root {
                continue;
            }
            let root = Self::root_at(&self.root, &self.search_roots, index).clone();
            if self.zip_sources.contains_key(&root) {
                return Location::Unknown;
            }
            let base = root.join(&relative);
            match self.module_file(name, index, &base, true) {
                Ok(Some((path, _, is_package, _, archive))) => {
                    return if archive.is_some() {
                        Location::Provided { stdlib: false }
                    } else {
                        Location::Source(path, is_package)
                    };
                }
                Ok(None) => {}
                Err(_) => return Location::Unknown,
            }
            if self.fs.is_dir(&base) {
                namespace = true;
            } else {
                self.inputs.missing.push(base);
            }
        }
        if namespace {
            Location::Namespace
        } else if shipped {
            self.shipped(name)
        } else {
            Location::Missing
        }
    }
}

/// A protected statement other than an import.
enum Inert {
    Runs,
    /// It raises `AttributeError`.
    Raises,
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

/// The tests of the module-level `if` statements in `body`, including nested suites.
fn guard_tests<'a>(body: &'a [ast::Stmt], tests: &mut Vec<&'a ast::Expr>) {
    for statement in body {
        match statement {
            ast::Stmt::If(guard) => {
                tests.push(&guard.test);
                guard_tests(&guard.body, tests);
                for clause in &guard.elif_else_clauses {
                    tests.extend(clause.test.as_ref());
                    guard_tests(&clause.body, tests);
                }
            }
            ast::Stmt::Try(guard) => {
                guard_tests(&guard.body, tests);
                guard_tests(&guard.orelse, tests);
                for ast::ExceptHandler::ExceptHandler(handler) in &guard.handlers {
                    guard_tests(&handler.body, tests);
                }
            }
            _ => {}
        }
    }
}

/// Whether a standard-library stub binds `name` for this program's version and platform.
/// Typeshed omits some private runtime names, so only a binding found answers for them.
/// Names a `global` or `del` statement anywhere in the module mentions.
fn unstable_names(body: &[ast::Stmt]) -> HashSet<String> {
    use ast::statement_visitor::{StatementVisitor, walk_stmt};
    struct Unstable(HashSet<String>);
    impl<'a> StatementVisitor<'a> for Unstable {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::Global(global) => {
                    self.0.extend(global.names.iter().map(|name| name.to_string()));
                }
                ast::Stmt::Delete(delete) => {
                    for target in &delete.targets {
                        if let ast::Expr::Name(name) = target {
                            self.0.insert(name.id.to_string());
                        }
                    }
                }
                _ => {}
            }
            walk_stmt(self, stmt);
        }
    }
    let mut unstable = Unstable(HashSet::new());
    unstable.visit_body(body);
    unstable.0
}

/// Whether a function or class body in this module declares `global name`.
fn declares_global(body: &[ast::Stmt], name: &str) -> bool {
    use ast::statement_visitor::{StatementVisitor, walk_stmt};
    struct Globals<'n>(&'n str, bool);
    impl<'a> StatementVisitor<'a> for Globals<'_> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            if let ast::Stmt::Global(global) = stmt {
                self.1 |= global.names.iter().any(|global| global.as_str() == self.0);
            }
            walk_stmt(self, stmt);
        }
    }
    let mut globals = Globals(name, false);
    globals.visit_body(body);
    globals.1
}

fn stub_binds(body: &[ast::Stmt], name: &str) -> Option<bool> {
    // A stub re-exports an import only as `X as X` or through `__all__`.
    let exported = {
        use ast::statement_visitor::{StatementVisitor, walk_stmt};
        struct All(bool, String);
        impl<'a> StatementVisitor<'a> for All {
            fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
                let value = match stmt {
                    ast::Stmt::Assign(assign)
                        if matches!(assign.targets.as_slice(), [ast::Expr::Name(n)] if n.id == "__all__") =>
                    {
                        Some(&*assign.value)
                    }
                    ast::Stmt::AugAssign(update)
                        if matches!(&*update.target, ast::Expr::Name(n) if n.id == "__all__") =>
                    {
                        Some(&*update.value)
                    }
                    _ => None,
                };
                if let Some(ast::Expr::List(ast::ExprList { elts, .. })) = value {
                    self.0 |= elts.iter().any(|item| {
                        matches!(item, ast::Expr::StringLiteral(text) if text.value.to_str() == self.1)
                    });
                }
                if !matches!(stmt, ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)) {
                    walk_stmt(self, stmt);
                }
            }
        }
        let mut all = All(false, name.to_owned());
        all.visit_body(body);
        all.0
    };
    let binds = |statement: &ast::Stmt, name: &str| -> bool {
        let named = |target: &ast::Expr| target.as_name_expr().is_some_and(|n| n.id.as_str() == name);
        match statement {
            ast::Stmt::FunctionDef(function) => function.name.as_str() == name,
            ast::Stmt::ClassDef(class) => class.name.as_str() == name,
            ast::Stmt::Assign(assign) => assign.targets.iter().any(named),
            ast::Stmt::AnnAssign(assign) => named(&assign.target),
            ast::Stmt::TypeAlias(alias) => named(&alias.name),
            ast::Stmt::Import(import) => import.names.iter().any(|alias| {
                let local = alias.asname.as_ref().map_or_else(
                    || alias.name.split('.').next().unwrap_or_default(),
                    |local| local.as_str(),
                );
                local == name && (exported || alias.asname.as_deref() == Some(alias.name.as_str()))
            }),
            ast::Stmt::ImportFrom(import) => import.names.iter().any(|alias| {
                alias.asname.as_ref().unwrap_or(&alias.name).as_str() == name
                    && (exported || alias.asname.as_deref() == Some(alias.name.as_str()))
            }),
            _ => false,
        }
    };
    // Some(true) bound, Some(false) not bound, None unknown.
    fn suite(
        names: &StaticNames,
        body: &[ast::Stmt],
        name: &str,
        binds: &dyn Fn(&ast::Stmt, &str) -> bool,
    ) -> Option<bool> {
        let mut unknown = false;
        for statement in body {
            match statement {
                ast::Stmt::If(guard) => {
                    let clauses = std::iter::once((Some(&*guard.test), &guard.body)).chain(
                        guard
                            .elif_else_clauses
                            .iter()
                            .map(|clause| (clause.test.as_ref(), &clause.body)),
                    );
                    for (test, body) in clauses {
                        match test.map_or(Some(true), |test| names.truth(test)) {
                            Some(true) => {
                                match suite(names, body, name, binds) {
                                    Some(true) => return Some(true),
                                    Some(false) => {}
                                    None => unknown = true,
                                }
                                break;
                            }
                            Some(false) => {}
                            None => {
                                unknown |= suite(names, body, name, binds) != Some(false);
                            }
                        }
                    }
                }
                ast::Stmt::Try(_) => unknown = true,
                ast::Stmt::ImportFrom(import)
                    if import.names.iter().any(|alias| alias.name.as_str() == "*") =>
                {
                    unknown = true;
                }
                _ if binds(statement, name) => return Some(true),
                _ => {}
            }
        }
        (!unknown).then_some(false)
    }
    let names = StaticNames::collect(body);
    match suite(&names, body, name, &binds) {
        // An incomplete stub declares a module __getattr__.
        Some(false) if suite(&names, body, "__getattr__", &binds) != Some(false) => None,
        Some(false) if name.starts_with('_') => None,
        answer => answer,
    }
}

/// Ranges of `name = name` statements in `flat` that follow an unconditional binding of
/// `name`. No statement anywhere in the module deletes the name, so it is still bound.
fn self_aliases(flat: &[&ast::Stmt], body: &[ast::Stmt]) -> Vec<TextRange> {
    use ast::statement_visitor::{StatementVisitor, walk_stmt};

    #[derive(Default)]
    struct Deleted(HashSet<String>);
    impl<'a> StatementVisitor<'a> for Deleted {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            if let ast::Stmt::Delete(delete) = stmt {
                for target in &delete.targets {
                    if let Some(name) = target.as_name_expr() {
                        self.0.insert(name.id.to_string());
                    }
                }
            }
            walk_stmt(self, stmt);
        }
    }
    let mut deleted = Deleted::default();
    deleted.visit_body(body);
    let mut bound = HashSet::new();
    let mut aliases = Vec::new();
    for statement in flat {
        match statement {
            ast::Stmt::Assign(assign)
                if let [ast::Expr::Name(target)] = assign.targets.as_slice()
                    && let ast::Expr::Name(value) = &*assign.value
                    && target.id == value.id
                    && bound.contains(target.id.as_str())
                    && !deleted.0.contains(target.id.as_str()) =>
            {
                aliases.push(statement.range());
            }
            ast::Stmt::Import(import) => bound.extend(import.names.iter().map(|alias| {
                alias.asname.as_ref().map_or_else(
                    || alias.name.split('.').next().unwrap_or_default(),
                    |name| name.as_str(),
                )
            })),
            ast::Stmt::ImportFrom(import) => bound.extend(
                import
                    .names
                    .iter()
                    .filter(|alias| alias.name.as_str() != "*")
                    .map(|alias| alias.asname.as_ref().unwrap_or(&alias.name).as_str()),
            ),
            ast::Stmt::FunctionDef(function) => {
                bound.insert(function.name.as_str());
            }
            ast::Stmt::ClassDef(class) => {
                bound.insert(class.name.as_str());
            }
            ast::Stmt::Assign(assign) => bound.extend(
                assign
                    .targets
                    .iter()
                    .filter_map(|target| Some(target.as_name_expr()?.id.as_str())),
            ),
            ast::Stmt::AnnAssign(assign) if assign.value.is_some() => {
                bound.extend(assign.target.as_name_expr().map(|name| name.id.as_str()));
            }
            _ => {}
        }
    }
    aliases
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
    fn os_name_and_known_module_attributes_fold() {
        let posix = host_os_name() == "posix";
        assert_eq!(truth("import os\nif os.name == 'posix': pass\n"), Some(posix));
        assert_eq!(truth("import os\nos = None\nif os.name == 'posix': pass\n"), None);
        let (mut names, parsed) =
            names("import typing\nimport collections.abc\nif hasattr(typing, 'Self'): pass\n");
        let ast::Stmt::If(guard) = &parsed.suite()[2] else { unreachable!() };
        assert_eq!(names.truth(&guard.test), None);
        assert_eq!(
            names.has_attribute(&guard.test),
            Some(("typing".to_owned(), "Self".to_owned()))
        );
        names.attributes.insert(("typing".into(), "Self".into()), true);
        assert_eq!(names.truth(&guard.test), Some(true));
        let call = ruff_python_parser::parse_expression("hasattr(collections.abc, 'Buffer')")
            .unwrap()
            .into_expr();
        assert_eq!(
            names.has_attribute(&call),
            Some(("collections.abc".to_owned(), "Buffer".to_owned()))
        );
    }

    #[test]
    fn stub_bindings_follow_the_language_version() {
        let stub = "\
import sys
from typing import Any as Any
from collections.abc import Mapping
if sys.version_info >= (3, 11):
    class Self: ...
if sys.version_info >= (3, 99):
    def later() -> None: ...
else:
    OLDER: int
if sys.platform == 'plan9':
    PLAN9: int
";
        let parsed = ruff_python_parser::parse_module(stub).unwrap();
        let binds = |name| stub_binds(parsed.suite(), name);
        assert_eq!(binds("Self"), Some(true));
        assert_eq!(binds("Any"), Some(true));
        // A stub's plain import is not a re-export.
        assert_eq!(binds("Mapping"), Some(false));
        assert_eq!(binds("OLDER"), Some(true));
        assert_eq!(binds("later"), Some(false));
        assert_eq!(binds("PLAN9"), Some(false));
        // Typeshed omits private runtime names.
        assert_eq!(binds("_private"), None);
        let starred = ruff_python_parser::parse_module("from os import *\n").unwrap();
        assert_eq!(stub_binds(starred.suite(), "sep"), None);
    }

    #[test]
    fn self_aliases_of_bound_names_are_dropped() {
        let source = "\
early = early
from ._version import __version__
import os.path
__version__ = __version__
os = os
gone = 1
gone = gone
def f():
    global gone
    del gone
";
        let parsed = ruff_python_parser::parse_module(source).unwrap();
        let flat: Vec<_> = parsed.suite().iter().collect();
        let aliases: Vec<_> = self_aliases(&flat, parsed.suite())
            .into_iter()
            .map(|range| &source[range])
            .collect();
        assert_eq!(aliases, ["__version__ = __version__", "os = os"]);
    }

    #[test]
    fn closed_values_read_only_earlier_bindings_and_builtins() {
        let parse = |s: &str| ruff_python_parser::parse_expression(s).unwrap().into_expr();
        let bound = |name: &str| matches!(name, "version_info" | "major" | "str" | "len");
        assert!(super::super::closed_value(&parse("version_info(3, major)"), bound));
        assert!(super::super::closed_value(&parse("str(len('abc'))"), bound));
        assert!(!super::super::closed_value(&parse("later_import.x"), bound));
        assert!(!super::super::closed_value(&parse("[x for x in major]"), bound));
        assert!(!super::super::closed_value(&parse("(y := 1)"), bound));
    }
}
