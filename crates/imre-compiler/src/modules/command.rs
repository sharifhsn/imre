//! Resolve a literal sys.path prefix before loading a command's imports.

use super::{
    Binding, Intrinsic, IntrinsicModule, Loader, ModuleId, PathBuf, Range, Session, ast,
    namespace_root, resolve_binding, resolve_members,
};

#[derive(Default)]
pub(super) struct CommandPath {
    pub(super) prelude: Range<usize>,
    pub(super) paths: Vec<PathBuf>,
}

impl Loader<'_> {
    // Root zero always identifies the application, even if an explicit prefix
    // takes precedence or a safe invocation omits it from the search.
    pub(super) fn search_order(&self, last: usize) -> impl Iterator<Item = usize> + use<> {
        let prefix = self.command_path.paths.len();
        (1..=prefix)
            .chain((!self.skip_current_root).then_some(0))
            .chain(prefix + 1..=last)
    }

    pub(super) fn prepare_command_path(&mut self, entry: ModuleId) -> Result<(), String> {
        // Only sealed imports can precede a path change. Resolve aliases just as
        // we do for the rest of the command, before extending the search roots.
        let parsed = self.modules[entry].parsed.clone();
        let suite = parsed.suite();
        let start = usize::from(crate::frontend::docstring_literal(suite).is_some());
        let sealed = |stmt: &ast::Stmt<'_>| match stmt.classify() {
            ast::StmtKind::Import(import) => import
                .names()
                .iter()
                .all(|alias| matches!(alias.name().as_str(), "sys" | "os")),
            ast::StmtKind::ImportFrom(import) => {
                import.level() == 0 && import.module().as_deref() == Some("os")
            }
            _ => false,
        };
        let at = start + suite.slice(start..).iter().take_while(sealed).count();
        let Some(ast::StmtKind::Assign(assign)) = suite.get(at).map(|node| node.classify()) else {
            return Ok(());
        };
        let Some([ast::ExprKind::Attribute(target)]) = assign
            .targets()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return Ok(());
        };
        if target.attr().as_str() != "path" {
            return Ok(());
        }
        for (index, stmt) in suite.slice(..at).iter().enumerate().skip(start) {
            self.import(entry, index, stmt)
                .map_err(|err| self.modules[entry].error(&stmt, &err))?;
        }
        self.command_path.prelude = start..at;
        if resolve_binding(&self.modules, entry, target.value())
            != Some(Binding::IntrinsicModule(IntrinsicModule::Sys))
        {
            return Ok(());
        }
        let invalid = || {
            self.modules[entry].error(
                &assign,
                "prepend a literal list of absolute directories with sys.path = [...] + sys.path",
            )
        };
        let ast::ExprKind::BinOp(add) = assign.value().classify() else {
            return Err(invalid());
        };
        let ast::ExprKind::List(list) = add.left().classify() else {
            return Err(invalid());
        };
        if add.op() != ast::Operator::Add
            || resolve_binding(&self.modules, entry, add.right())
                != Some(Binding::Intrinsic(Intrinsic::SysPath))
        {
            return Err(invalid());
        }
        let mut roots = Vec::new();
        let mut paths = Vec::new();
        for element in list.elts() {
            let path = PathBuf::from(self.constant_string(entry, element)?);
            let module = &self.modules[entry];
            if !path.is_absolute() {
                return Err(module.error(&element, "sys.path entries must be absolute directories"));
            }
            let directory = self.fs.canonicalize(&path).map_err(|err| {
                module.error(
                    &element,
                    &format!("sys.path entry {}: {err}", path.display()),
                )
            })?;
            if !self.fs.is_dir(&directory) {
                return Err(module.error(&element, "sys.path entries must be directories"));
            }
            self.inputs
                .directories
                .push((path.clone(), directory.clone()));
            roots.push(directory);
            paths.push(path);
        }
        self.command_path.prelude.end = at + 1;
        self.command_path.paths = paths;
        if !roots.is_empty() {
            self.archive_roots += roots.len();
            self.search_roots.splice(..0, roots);
            // The sealed prelude can already have loaded bundled Python
            // implementations (e.g. os.path). Rebuild the semantic file index
            // in module order without rerunning their imports or initializers.
            let mut session = Session::new(&self.root, &self.search_roots)?;
            for (id, module) in self.modules.iter_mut().enumerate() {
                let kind = if id == entry {
                    crate::SourceKind::Command
                } else {
                    debug_assert!(module.bundled);
                    crate::SourceKind::File
                };
                module.parsed = session.add(&module.path, &module.source, kind)?;
            }
            self.session = session;
        }
        Ok(())
    }

    /// Fold side-effect-free string expressions before resolving imports.
    fn constant_string(&mut self, entry: ModuleId, expr: ast::Expr<'_>) -> Result<String, String> {
        match expr.classify() {
            ast::ExprKind::StringLiteral(text) => Ok(text.value().to_string()),
            ast::ExprKind::BinOp(add) if add.op() == ast::Operator::Add => {
                let mut text = self.constant_string(entry, add.left())?;
                text.push_str(&self.constant_string(entry, add.right())?);
                Ok(text)
            }
            ast::ExprKind::Call(call)
                if call.arguments().len() == 1
                    && let Some(arg) = call.arguments().find_argument_value("filename", 0)
                    && self.constant_binding(entry, call.func())
                        == Some(Binding::Intrinsic(Intrinsic::FsDecode)) =>
            {
                self.reject_stdlib_shadow("os")?;
                if let ast::ExprKind::BytesLiteral(bytes) = arg.classify() {
                    String::from_utf8(bytes.value().bytes().collect()).map_err(|_| {
                        self.modules[entry].error(&arg, "sys.path bytes must be valid UTF-8")
                    })
                } else {
                    self.constant_string(entry, arg)
                }
            }
            _ => Err(self.modules[entry].error(
                &expr,
                "expected a literal string or a constant path expression",
            )),
        }
    }

    /// Resolve a sealed module referenced by name or a literal builtin import.
    fn constant_binding(&self, entry: ModuleId, expr: ast::Expr<'_>) -> Option<Binding> {
        let Some(call) = namespace_root(expr).as_call_expr() else {
            return resolve_binding(&self.modules, entry, expr);
        };
        if call.func().as_name_expr()?.id() != "__import__"
            || self.modules[entry].bindings.contains_key("__import__")
            || call.arguments().len() != 1
        {
            return None;
        }
        let name = call
            .arguments()
            .find_positional(0)?
            .as_string_literal_expr()?;
        let module = IntrinsicModule::named(name.value().to_str())?;
        resolve_members(
            &self.modules,
            entry,
            expr,
            Binding::IntrinsicModule(module),
            &mut |_, _| {},
        )
    }
}
