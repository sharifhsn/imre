//! A from-list probes a non-package module for __path__ before binding names.
use super::*;

impl Loader<'_> {
    pub(super) fn path_probe(
        &mut self,
        target: ModuleId,
        import: &ast::StmtImportFrom,
    ) -> Result<Option<DefinitionId>, String> {
        let source = &self.modules[target];
        let refuse = || {
            format!(
                "from-import checks {:?} for __path__, which may call the module's __getattr__",
                source.name
            )
        };
        let Some(Binding::Definition(def)) = source.bindings.get("__getattr__").copied() else {
            return Err(refuse());
        };
        if def.module != target
            || self.loading.contains_key(&target)
            || source.archive.is_some()
            || source.bundled
            || source.bindings.contains_key("__path__")
            || !self.session.import_precedes_stores(
                target,
                "__path__",
                source.parsed.syntax().end(),
                &source.type_guards,
            )
            || !self
                .session
                .module_function_declarations(target, "__getattr__")
            || import.names.iter().any(|alias| {
                !matches!(
                    source.export(alias.name.as_str()),
                    Some(Binding::Definition(_))
                )
            })
        {
            return Err(refuse());
        }
        let ast::Stmt::FunctionDef(f) = &source.parsed.syntax().body[def.statement] else {
            return Err(refuse());
        };
        if f.name.as_str() != "__getattr__"
            || !self.session.import_precedes_stores(
                target,
                "__getattr__",
                f.start(),
                &source.type_guards,
            )
            || self.session.is_generator_definition(target, f)
            || !crate::frontend::fixed_frame_entry(f)
            || !f.parameters.kwonlyargs.is_empty()
            || f.parameters.iter_non_variadic_params().count() != 1
        {
            return Err(refuse());
        }
        let param = f.parameters.iter_non_variadic_params().next().unwrap();
        if param.default.is_some() {
            return Err(refuse());
        }

        // Only a proven, effect-free negative lookup can be folded. An
        // unrepresentable branch may contain arbitrary code, but it must
        // neither run nor change the lookup of the final exception class.
        if self
            .delegated_path_miss(target, f, param.name().as_str())
            .is_some()
        {
            return Ok(None);
        }
        if let Some(warnings) = self.path_miss(target, f, param.name().as_str()) {
            if warnings
                && self.intrinsic_module("warnings", None)? != Some(IntrinsicModule::Warnings)
            {
                return Err("a module path probe requires the sealed warnings module".into());
            }
            return Ok(None);
        }
        // A normal return means importlib walks the from-list. Every
        // requested name above is already bound, so no child import or
        // second __getattr__ call is needed for these names.
        Ok(Some(def))
    }

    /// A lazy export hook may delegate to a function that consults the
    /// module dictionary. Prove the implicit __path__ request takes an
    /// effect-free AttributeError arm. An existing key, a different helper
    /// or an observable write keeps the original runtime probe.
    fn delegated_path_miss(
        &self,
        target: ModuleId,
        f: &ast::StmtFunctionDef,
        arg: &str,
    ) -> Option<()> {
        let source = &self.modules[target];
        let lookup = |expr: &ast::Expr| {
            self.session
                .name_lookup(target, expr, &source.type_guards, false)
        };
        let implicit = |expr: &ast::Expr, name: &str| {
            expr.as_name_expr().is_some_and(|n| n.id == name)
                && lookup(expr) == Some(NameLookup::Implicit)
        };
        let [ast::Stmt::Return(ret)] = f.body.as_slice() else {
            return None;
        };
        let call = ret.value.as_deref()?.as_call_expr()?;
        let helper = call.func.as_name_expr()?.id.as_str();
        let Binding::Definition(def) = *source.bindings.get(helper)? else {
            return None;
        };
        if def.module != target
            || lookup(&call.func) != Some(NameLookup::Global)
            || !self.session.module_function_declarations(target, helper)
        {
            return None;
        }
        let function = source.parsed.suite()[def.statement].as_function_def_stmt()?;
        let [name, namespace] = function.parameters.args.as_slice() else {
            return None;
        };
        if function.name.as_str() != helper
            || !self.session.import_precedes_stores(
                target,
                helper,
                function.start(),
                &source.type_guards,
            )
            || self.session.is_generator_definition(target, function)
            || !crate::frontend::fixed_frame_entry(function)
            || function.parameters.len() != 2
            || name.default.is_some()
            || namespace.default.is_some()
        {
            return None;
        }
        let name = name.name().as_str();
        let namespace = namespace.name().as_str();
        let (key, globals) = match (
            call.arguments.args.as_ref(),
            call.arguments.keywords.as_ref(),
        ) {
            ([key, dict], []) => (key, dict),
            ([key], [kw]) if kw.arg.as_deref() == Some(namespace) => (key, &kw.value),
            _ => return None,
        };
        let globals = globals.as_call_expr()?;
        if key.as_name_expr()?.id != arg
            || !implicit(&globals.func, "globals")
            || !globals.arguments.is_empty()
        {
            return None;
        }
        let ast::Stmt::If(branch) = function.body.first()? else {
            return None;
        };
        let test = branch.test.as_compare_expr()?;
        let [ast::Expr::Named(store), ast::Expr::NoneLiteral(_)] = test.operands.as_ref() else {
            return None;
        };
        let get = store.value.as_call_expr()?;
        let method = get.func.as_attribute_expr()?;
        let [requested] = get.arguments.args.as_ref() else {
            return None;
        };
        if !matches!(test.ops.as_ref(), [ast::CmpOp::Is])
            || !self
                .session
                .function_local_target(target, store.target.range())
            || store.target.as_name_expr()?.id == name
            || method.attr.as_str() != "get"
            || method.value.as_name_expr()?.id != namespace
            || !get.arguments.keywords.is_empty()
        {
            return None;
        }
        let key = probe_text(requested, name, |_| false)?;
        let absent = |name: &str| {
            !source.bindings.contains_key(name)
                && self.session.import_precedes_stores(
                    target,
                    name,
                    source.parsed.syntax().end(),
                    &source.type_guards,
                )
        };
        if key.starts_with("__") || !absent(&key) || !absent("__name__") {
            return None;
        }
        let [ast::Stmt::Assign(msg), ast::Stmt::Raise(raise)] = branch.body.as_slice() else {
            return None;
        };
        let [ast::Expr::Name(local)] = msg.targets.as_slice() else {
            return None;
        };
        if !self.session.function_local_target(target, local.range()) || raise.cause.is_some() {
            return None;
        }
        probe_text(&msg.value, name, |expr| {
            lookup(expr) == Some(NameLookup::Global)
        })?;
        let exc = raise.exc.as_deref()?.as_call_expr()?;
        (implicit(&exc.func, "AttributeError")
            && exc.arguments.keywords.is_empty()
            && matches!(exc.arguments.args.as_ref(),[ast::Expr::Name(n)] if n.id==local.id))
        .then_some(())
    }

    fn path_miss(&self, target: ModuleId, f: &ast::StmtFunctionDef, arg: &str) -> Option<bool> {
        let (warnings, body) = match f.body.as_slice() {
            [ast::Stmt::Import(i), rest @ ..]
                if !i.is_lazy
                    && arg != "warnings"
                    && matches!(i.names.as_slice(), [a] if a.name.as_str() == "warnings" && a.asname.is_none()) =>
            {
                (true, rest)
            }
            other => (false, other),
        };
        let [guards @ .., ast::Stmt::Raise(raise)] = body else {
            return None;
        };
        // The probe passes the exact string "__path__". Each comparison
        // must miss without running user code, leaving the original name
        // untouched for the next test and the final AttributeError.
        for guard in guards {
            let ast::Stmt::If(branch) = guard else {
                return None;
            };
            let test = branch.test.as_compare_expr()?;
            let [left, right] = test.operands.as_ref() else {
                return None;
            };
            if !branch.elif_else_clauses.is_empty() || left.as_name_expr()?.id.as_str() != arg {
                return None;
            }
            let misses = |key: &ast::Expr| matches!(key, ast::Expr::StringLiteral(s) if s.value.to_str() != "__path__");
            match (test.ops.as_ref(), right) {
                ([ast::CmpOp::Eq], key) if misses(key) => {}
                ([ast::CmpOp::In], ast::Expr::Set(keys)) if keys.elts.iter().all(misses) => {}
                _ => return None,
            }
        }
        let exc = raise.exc.as_deref()?.as_call_expr()?;
        if guards.is_empty()
            || raise.cause.is_some()
            || !exc.arguments.keywords.is_empty()
            || !matches!(exc.arguments.args.as_ref(), [ast::Expr::Name(n)] if n.id.as_str() == arg)
            || exc.func.as_name_expr()?.id.as_str() != "AttributeError"
            || self
                .session
                .name_lookup(target, &exc.func, &self.modules[target].type_guards, false)
                != Some(NameLookup::Implicit)
        {
            return None;
        }
        Some(warnings)
    }
}

/// Render only literal text and the exact string supplied by the importer.
/// The module name is not needed to form a dictionary key. A discarded
/// exception message may also read the checked loader name.
fn probe_text(
    expr: &ast::Expr,
    arg: &str,
    allow_module: impl Fn(&ast::Expr) -> bool,
) -> Option<String> {
    if let Some(s) = expr.as_string_literal_expr() {
        return Some(s.value.to_str().to_owned());
    }
    let ast::Expr::FString(value) = expr else {
        return None;
    };
    let mut text = String::new();
    for part in value.value.iter() {
        match part {
            ast::FStringPartRef::Literal(s) => text.push_str(s),
            ast::FStringPartRef::FString(f) => {
                for item in &f.elements {
                    match item {
                        ast::InterpolatedStringElement::Literal(s) => text.push_str(&s.value),
                        ast::InterpolatedStringElement::Interpolation(field)
                            if field.debug_text.is_none()
                                && field.format_spec.is_none()
                                && field.conversion == ast::ConversionFlag::None =>
                        {
                            let id = field.expression.as_name_expr()?.id.as_str();
                            if id == arg {
                                text.push_str("__path__");
                            } else if id != "__name__" || !allow_module(&field.expression) {
                                return None;
                            }
                        }
                        _ => return None,
                    }
                }
            }
        }
    }
    Some(text)
}
