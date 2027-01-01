//! Import-time type expressions have no observable runtime object in this
//! subset: their names may annotate values, or call a sealed NewType constructor.

use super::*;

mod applications;

pub(crate) enum FunctionBound {
    Class(DefinitionId),
    Function,
    ClassOrFunction(DefinitionId),
}

/// Compare the complete five-field language version with a literal
/// prefix of its numeric components. A tie on all supplied components
/// still orders the longer tuple last. Never convert the tuple to a
/// decimal number or infer a language version from the host compiler.
pub(super) fn version_test(expr: ast::Expr<'_>) -> Option<(ast::Expr<'_>, bool)> {
    let test = expr.as_compare_expr()?;
    let [left, right] = test.operands().as_array()?;
    let (version, prefix, reversed) = match (left.classify(), right.classify()) {
        (_, ast::ExprKind::Tuple(items)) => (left, items.elts(), false),
        (ast::ExprKind::Tuple(items), _) => (right, items.elts(), true),
        _ => return None,
    };
    let actual = crate::version::components(false);
    if prefix.len() > actual.len() {
        return None;
    }
    let mut order = std::cmp::Ordering::Equal;
    for (value, item) in actual.into_iter().zip(prefix) {
        // Validate every operand, even after an unequal leading component.
        // Python evaluates the entire tuple before comparing it.
        let ast::Number::Int(number) = item.as_number_literal_expr()?.value() else {
            return None;
        };
        order = order.then(i64::from(value).cmp(&number.as_i64()?));
    }
    order = order.then(std::cmp::Ordering::Greater);
    if reversed {
        order = order.reverse();
    }
    let [op] = test.ops().as_array()?;
    let selected = match op {
        ast::CmpOp::Eq => order.is_eq(),
        ast::CmpOp::NotEq => order.is_ne(),
        ast::CmpOp::Lt => order.is_lt(),
        ast::CmpOp::LtE => order.is_le(),
        ast::CmpOp::Gt => order.is_gt(),
        ast::CmpOp::GtE => order.is_ge(),
        _ => return None,
    };
    Some((version, selected))
}

pub(crate) fn version_prefix(
    expr: ast::Expr<'_>,
    resolve: impl FnOnce(ast::Expr<'_>) -> Option<Binding>,
) -> Option<bool> {
    let (version, result) = version_test(expr)?;
    (resolve(version) == Some(Binding::Intrinsic(Intrinsic::SysVersionInfo))).then_some(result)
}

impl SourceGraph {
    pub(crate) fn version_pair(&self, module: ModuleId, expr: ast::Expr<'_>) -> Option<bool> {
        version_prefix(expr, |v| self.resolve(module, v))
    }

    /// Resolve the declared name and whether its TypeVar has a default.
    /// Only values with no user calls are admitted at module initialization.
    pub(crate) fn parameter_declaration<'a>(
        &self,
        module: ModuleId,
        statement: ast::Stmt<'a>,
    ) -> Option<(&'a str, bool)> {
        self.checked_parameter(module, statement)
            .map(|(name, default, _)| (name, default))
    }

    /// A validated type parameter only names a type. Its bound classes
    /// need their ordinary import effects but are not constructed by it.
    /// Share this proof between the root collector and module execution.
    pub(crate) fn erased_parameter(&self, id: DefinitionId) -> bool {
        let source = &self.modules[id.module];
        self.parameter_declaration(id.module, source.parsed.suite().at(id.statement))
            .is_some_and(|(name, _)| match source.bindings.get(name) {
                Some(Binding::Value(owner)) => {
                    *owner == id && !source.rebound_values.contains(&id.statement)
                }
                Some(Binding::ConditionalValue) => true,
                _ => false,
            })
    }

    /// Keep the exact call selected by the language version guard so
    /// class annotations and import-time validation cannot disagree.
    fn checked_parameter<'a>(
        &self,
        module: ModuleId,
        statement: ast::Stmt<'a>,
    ) -> Option<(&'a str, bool, ast::ExprCall<'a>)> {
        let selected = if let ast::StmtKind::If(guard) = statement.classify() {
            if self.resolve(module, guard.test())
                != Some(Binding::Intrinsic(Intrinsic::TypeChecking))
            {
                return None;
            }
            let mut chosen = None;
            for clause in guard.elif_else_clauses() {
                if let Some(test) = &clause.test()
                    && !self.version_pair(module, *test)?
                {
                    continue;
                }
                let [stmt] = clause.body().as_array()?;
                chosen = Some(stmt);
                break;
            }
            chosen?
        } else {
            statement
        };
        let ast::StmtKind::Assign(assign) = selected.classify() else {
            return None;
        };
        let Some([ast::ExprKind::Name(target)]) = assign
            .targets()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let ast::ExprKind::Call(call) = assign.value().classify() else {
            return None;
        };
        if self.resolve(module, call.func()) != Some(Binding::Intrinsic(Intrinsic::TypeVar))
            || !matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::StringLiteral(name)])
                if name.value().to_str() == target.id())
        {
            return None;
        }
        let mut options = HashSet::new();
        let mut variance = false;
        for keyword in call.arguments().keywords() {
            let name = keyword.arg().map(|id| id.as_str())?;
            if !options.insert(name) {
                return None;
            }
            match name {
                "covariant" | "contravariant"
                    if !variance
                        && matches!(
                            keyword.value().classify(),
                            ast::ExprKind::BooleanLiteral(_)
                        ) =>
                {
                    variance = true;
                }
                "bound" | "default" if self.closed_generic_argument(module, keyword.value(), 0) => {
                }
                "bound"
                    if self.reads_builtin(module, keyword.value(), "Exception")
                        || self.reads_builtin(module, keyword.value(), "BaseException")
                        || self.callback_bound(module, keyword.value()).is_some()
                        || self.quoted_class_bound(module, keyword.value()).is_some() => {}
                _ => return None,
            }
        }
        Some((target.id(), options.contains("default"), call))
    }

    /// Keep an imported reference only if its sole reaching binding is
    /// an eager, earlier from-import of the declaration. A same-spelled
    /// name inside another scope or a possibly unbound branch is insufficient.
    fn imported_declaration(&self, module: ModuleId, expr: ast::Expr<'_>, declared: &str) -> bool {
        let Some(name) = expr.as_name_expr() else {
            return false;
        };
        let source = &self.modules[module];
        !self.session.needs_mutable_slot(module, name.id())
            && source.parsed.suite().iter().take_while(|s| s.end() <= expr.start()).any(|s| {
                matches!(s.classify(), ast::StmtKind::ImportFrom(import) if !import.is_lazy()
                    && import.names().iter().any(|alias| alias.name().as_str() == declared
                        && alias.asname().as_ref().unwrap_or(&alias.name()).as_str() == name.id()
                        && self.session.has_binding_at(module, expr, alias.range(), &source.parsed)))
            })
    }

    fn type_parameter(
        &self,
        module: ModuleId,
        class: ast::StmtClassDef<'_>,
        item: ast::Expr<'_>,
    ) -> Option<(DefinitionId, bool)> {
        let name = item.as_name_expr()?.id();
        if let Some(Binding::Value(id)) = self.resolve(module, item)
            && id.module != module
        {
            let owner = &self.modules[id.module];
            let (declared, default) =
                self.parameter_declaration(id.module, owner.parsed.suite().get(id.statement)?)?;
            if owner.rebound_values.contains(&id.statement)
                || self.session.needs_mutable_slot(id.module, declared)
                || owner.bindings.get(declared) != Some(&Binding::Value(id))
                || !self.imported_declaration(module, item, declared)
            {
                return None;
            }
            return Some((id, default));
        }
        let mut parameter = None;
        for (statement, stmt) in self.modules[module].parsed.suite().iter().enumerate() {
            if stmt.start() >= class.start() {
                break;
            }
            if !crate::narrowing::assigned_in(stmt).contains(name) {
                continue;
            }
            let (declared, default) = self.parameter_declaration(module, stmt)?;
            if declared != name || parameter.is_some() {
                return None;
            }
            parameter = Some((DefinitionId { module, statement }, default));
        }
        parameter
    }

    fn declared_class(
        &self,
        module: ModuleId,
        item: ast::Expr<'_>,
    ) -> Option<(ModuleId, ast::StmtClassDef<'_>)> {
        let name = item.as_name_expr()?.id();
        let Binding::Definition(id) = self.resolve(module, item)? else {
            return None;
        };
        let owner = &self.modules[id.module];
        let ast::StmtKind::ClassDef(root) = (owner.parsed.suite().get(id.statement)?).classify()
        else {
            return None;
        };
        let declared = root.name().id();
        if owner.bindings.get(declared) != Some(&Binding::Definition(id))
            || self.session.needs_mutable_slot(id.module, declared)
            || if id.module == module {
                root.end() > item.start() || declared != name
            } else {
                !self.imported_declaration(module, item, declared)
            }
        {
            return None;
        }
        Some((id.module, root))
    }

    /// A class argument must have the ordinary type metaclass throughout
    /// its ancestry. Do not infer this from the last class alone.
    fn ordinary_class_argument(&self, module: ModuleId, item: ast::Expr<'_>, depth: usize) -> bool {
        if depth >= 16 {
            return false;
        }
        let Some((owner, class)) = self.declared_class(module, item) else {
            return false;
        };
        // A regular dataclass decorator updates the existing class in place.
        // slots=True can return a different class, so keep rejecting it here.
        if (!self.identity_class_decorators(owner, class)
            && !matches!(crate::classes::dataclass_options(self, owner, class),
                Ok(Some(options)) if !options.value_struct && !options.slots))
            || class.type_params().is_some()
            || self.has_generic_hook(owner, class)
        {
            return false;
        }
        let Some(args) = &class.arguments() else {
            return true;
        };
        args.keywords().is_empty()
            && match args.args() {
                items0 if let Some([]) = items0.as_array() => true,
                items0 if let Some([base]) = items0.as_array() => {
                    self.reads_builtin(owner, base, "object")
                        || self.ordinary_class_argument(owner, base, depth + 1)
                }
                _ => false,
            }
    }

    fn has_generic_hook(&self, module: ModuleId, root: ast::StmtClassDef<'_>) -> bool {
        let hooks = [
            "__class_getitem__",
            "__mro_entries__",
            "__init_subclass__",
            "__parameters__",
            "__typing_subst__",
            "__typing_prepare_subst__",
        ];
        root.body().iter().any(|stmt| {
            if let ast::StmtKind::If(guard) = stmt.classify()
                && guard.elif_else_clauses().is_empty()
                && self.version_pair(module, guard.test()) == Some(false)
            {
                return false;
            }
            matches!(stmt.classify(), ast::StmtKind::FunctionDef(f) if hooks.contains(&f.name().as_str()))
                || crate::narrowing::assigned_in(stmt)
                    .iter()
                    .any(|n| hooks.contains(&n.as_str()))
        })
    }

    /// Ordered type variables on an ordinary Generic declaration. The
    /// optional suffix can be omitted by a subclass, as in PEP 696.
    fn generic_parameters(
        &self,
        module: ModuleId,
        class: ast::StmtClassDef<'_>,
        slice: ast::Expr<'_>,
    ) -> Option<(HashSet<DefinitionId>, usize)> {
        let params = imre_ast::ExpressionSequence::subscript(slice);
        let mut seen = HashSet::new();
        let mut required = 0;
        for (index, param) in params.iter().enumerate() {
            let (id, default) = self.type_parameter(module, class, param)?;
            if !seen.insert(id) {
                return None;
            }
            if !default {
                if index != required {
                    return None;
                }
                required += 1;
            }
        }
        (!seen.is_empty()).then_some((seen, required))
    }

    /// Resolve an application of a prior, unmodified Generic root to
    /// inert type arguments. Only the original nominal parent participates
    /// in fixed storage. A second Generic must bind every free parameter.
    pub(crate) fn applied_generic_bases<'a>(
        &self,
        module: ModuleId,
        class: ast::StmtClassDef<'a>,
    ) -> Option<(ast::Expr<'a>, Option<ast::Expr<'a>>)> {
        let (arity, _) = self.applied_generic_arity(module, class, 0)?;
        let args = &class.arguments().as_ref()?.args();
        let primary = &args.first()?.as_subscript_expr()?.value();
        // Only the typing.Generic marker disappears. An ordinary second
        // base participates in layout, lookup and isinstance checks.
        let companion = args.get(1).filter(|arg| arg.is_name_expr());
        if companion.is_some() && arity != 0 {
            return None;
        }
        Some((*primary, companion))
    }

    /// Only closed class declarations and known typing forms can be
    /// erased here. Arbitrary unions could execute user-defined |.
    fn closed_generic_argument(&self, module: ModuleId, item: ast::Expr<'_>, depth: usize) -> bool {
        if depth >= 16 {
            return false;
        }
        match self.resolve(module, item) {
            Some(Binding::Intrinsic(
                Intrinsic::Any
                | Intrinsic::Calendar(crate::ir::CalendarType::DateTime)
                | Intrinsic::Declaration(
                    "typing.SupportsInt" | "typing.SupportsIndex" | "typing.SupportsFloat",
                ),
            )) => return true,
            // Follow an eager, earlier alias in its defining module. A
            // forward reference, lazy type statement or import is not
            // evidence that the runtime argument has already been evaluated.
            Some(Binding::TypeAlias(owner, index)) if owner == module => {
                let (Some(name), Some(TypeAlias::Expression(expr))) =
                    (item.as_name_expr(), self.modules[owner].aliases.get(index))
                else {
                    return false;
                };
                let expr = expr.node(&self.modules[owner].parsed);
                return expr.end() <= item.start()
                    && !self.session.needs_mutable_slot(module, name.id())
                    && self.closed_generic_argument(owner, expr, depth + 1);
            }
            // These are the compiler's immutable class declarations, with
            // no user metaclass or decorator that could intercept a union.
            Some(Binding::Definition(id)) if self.modules[id.module].bundled => {
                return matches!(self.modules[id.module].parsed.suite().at(id.statement).classify(),
                    ast::StmtKind::ClassDef(class) if class.decorator_list().is_empty()
                        && class.arguments().as_ref().is_none_or(|args| args.keywords().is_empty()));
            }
            Some(Binding::Definition(_)) => {
                return self.ordinary_class_argument(module, item, depth);
            }
            _ => {}
        }
        if ["int", "str", "bytes", "float", "bool", "object"]
            .iter()
            .any(|name| self.reads_builtin(module, item, name))
        {
            return true;
        }
        let known = |expr| self.closed_generic_argument(module, expr, depth + 1);
        match item.classify() {
            ast::ExprKind::Subscript(sub)
                if self.resolve(module, sub.value())
                    == Some(Binding::Intrinsic(Intrinsic::Union)) =>
            {
                matches!(sub.slice().classify(), ast::ExprKind::Tuple(items)
                    if items.elts().len() >= 2 && items.elts().iter().all(known))
            }
            ast::ExprKind::Subscript(sub)
                if self.resolve(module, sub.value())
                    == Some(Binding::Intrinsic(Intrinsic::NominalClass("os.PathLike"))) =>
            {
                known(sub.slice())
            }
            ast::ExprKind::BinOp(op) if op.op() == ast::Operator::BitOr => {
                known(op.left()) && known(op.right())
            }
            ast::ExprKind::Subscript(sub) if self.reads_builtin(module, sub.value(), "tuple") => {
                matches!(sub.slice().classify(), ast::ExprKind::Tuple(fields)
                    if matches!(fields.elts().as_array().map(|[node0,node1]| (node0,node1.classify(),)), Some((element,ast::ExprKind::EllipsisLiteral(_),)) if known(element)))
            }
            ast::ExprKind::Subscript(sub)
                if self.resolve(module, sub.value())
                    == Some(Binding::Intrinsic(Intrinsic::TYPING_IO)) =>
            {
                self.resolve(module, sub.slice()) == Some(Binding::Intrinsic(Intrinsic::Any))
            }
            _ => false,
        }
    }

    fn applied_generic_arity(
        &self,
        module: ModuleId,
        class: ast::StmtClassDef<'_>,
        depth: usize,
    ) -> Option<(usize, usize)> {
        if depth >= 32 {
            return None;
        }
        let args = class.arguments()?;
        if !args.keywords().is_empty()
            || !self.identity_class_decorators(module, class)
            || class.type_params().is_some()
            || args.args().len() > 2
        {
            return None;
        }
        let app = args.args().first()?.as_subscript_expr()?;
        let (owner, root) = self.declared_class(module, app.value())?;
        let (arity, required) = if let Some(marker) = self.generic_marker(owner, root) {
            let sub = root
                .arguments()
                .as_ref()?
                .args()
                .at(marker)
                .as_subscript_expr()?;
            let (params, required) = self.generic_parameters(owner, root, sub.slice())?;
            (params.len(), required)
        } else {
            self.applied_generic_arity(owner, root, depth + 1)?
        };
        if self.has_generic_hook(owner, root) {
            return None;
        }
        let provided = imre_ast::ExpressionSequence::subscript(app.slice());
        if provided.is_empty() || !(required..=arity).contains(&provided.len()) {
            return None;
        }
        let explicit = if let Some(extra) = args.args().get(1)
            && extra.is_name_expr()
            && depth == 0
        {
            // A second local class is checked by the layout resolver. Never
            // assume its type parameters when specializing a later subclass.
            let Binding::Definition(id) = self.resolve(module, extra)? else {
                return None;
            };
            if id.module != module
                || !matches!(self.modules[module].parsed.suite().get(id.statement).map(|node|node.classify()),
                    Some(ast::StmtKind::ClassDef(parent)) if parent.start() < class.start())
            {
                return None;
            }
            None
        } else if let Some(extra) = args.args().get(1) {
            let generic = extra.as_subscript_expr()?;
            if self.resolve(module, generic.value()) != Some(Binding::Intrinsic(Intrinsic::Generic))
            {
                return None;
            }
            Some(self.generic_parameters(module, class, generic.slice())?)
        } else {
            None
        };
        let mut remaining = HashSet::new();
        let mut needed = 0;
        for item in provided.iter() {
            // typing accepts a direct None argument as type(None). This
            // conversion does not apply to expressions like None | None.
            if item.is_none_literal_expr() || self.closed_generic_argument(module, item, 0) {
                continue;
            }
            let (var, default) = self.type_parameter(module, class, item)?;
            if let Some((names, _)) = &explicit {
                if !names.contains(&var) {
                    return None;
                }
            } else if remaining.insert(var) && !default {
                if needed + 1 != remaining.len() {
                    return None;
                }
                needed += 1;
            }
        }
        Some(
            explicit.map_or((remaining.len(), needed), |(names, required)| {
                (names.len(), required)
            }),
        )
    }

    /// An ordinary function binds a legacy variable through its parameters.
    /// Resolve the original declaration before inferring the call layout.
    pub(crate) fn function_parameter(
        &self,
        module: ModuleId,
        function: ast::StmtFunctionDef<'_>,
        item: ast::Expr<'_>,
    ) -> Option<DefinitionId> {
        let (id, call) = self.function_variable(module, function, item)?;
        call.arguments().keywords().is_empty().then_some(id)
    }

    /// A class default and a parsed forward reference both read a module
    /// name without a local reaching definition at the use site. Their
    /// callers separately check the selected binding in its defining module.
    pub(super) fn earlier_from_import(
        &self,
        module: ModuleId,
        local: &str,
        declared: &str,
        before: ast::Expr<'_>,
    ) -> bool {
        !self.session.needs_mutable_slot(module, local)
            && self.modules[module]
                .parsed
                .suite()
                .iter()
                .take_while(|s| s.end() <= before.start())
                .any(|s| {
                    matches!(s.classify(), ast::StmtKind::ImportFrom(import) if !import.is_lazy()
                    && import.names().iter().any(|alias| alias.name().as_str() == declared
                        && alias.asname().as_ref().unwrap_or(&alias.name()).as_str() == local))
                })
    }

    /// Parsed forward references have offsets relative to the string.
    /// Resolve names through eager imports in the declaring module, using
    /// the actual bound as the source position. Do not consult a caller's
    /// namespace or evaluate an arbitrary attribute expression.
    fn callback_bound(&self, module: ModuleId, value: ast::Expr<'_>) -> Option<FunctionBound> {
        let parsed;
        let expression = if let ast::ExprKind::StringLiteral(text) = value.classify() {
            parsed = ruff_python_parser::parse_expression(text.value().to_str()).ok()?;
            parsed.expr()
        } else {
            value
        };
        let ast::ExprKind::Subscript(sub) = expression.classify() else {
            return self
                .quoted_function_bound(module, value)
                .map(FunctionBound::ClassOrFunction);
        };
        let source = &self.modules[module];
        let symbol = |expr: ast::Expr<'_>, member: &str| -> Option<Binding> {
            if let Some(local) = expr.as_name_expr() {
                let name = local.id();
                return self
                    .earlier_from_import(module, name, member, value)
                    .then(|| source.bindings.get(name).copied())
                    .flatten();
            }
            let attr = expr.as_attribute_expr()?;
            let name = attr.value().as_name_expr()?.id();
            let Binding::IntrinsicModule(namespace) = *source.bindings.get(name)? else {
                return None;
            };
            let imported = match namespace {
                IntrinsicModule::Typing => "typing",
                IntrinsicModule::CollectionsAbc => "collections.abc",
                _ => return None,
            };
            if attr.attr().as_str() != member
                || self.session.needs_mutable_slot(module, name)
                || !source
                    .parsed
                    .suite()
                    .iter()
                    .take_while(|s| s.end() <= value.start())
                    .any(|s| {
                        matches!(s.classify(), ast::StmtKind::Import(import) if !import.is_lazy() &&
                        import.names().iter().any(|alias| alias.name().as_str() == imported
                            && alias.asname().as_ref().unwrap_or(&alias.name()).as_str() == name))
                    })
            {
                return None;
            }
            namespace.symbol(member)
        };
        let Some((ast::ExprKind::EllipsisLiteral(_), result)) = sub
            .slice()
            .as_tuple_expr()?
            .elts()
            .as_array()
            .map(|[node0, node1]| (node0.classify(), node1))
        else {
            return None;
        };
        (symbol(sub.value(), "Callable")? == Binding::Intrinsic(Intrinsic::Callable)
            && symbol(result, "Any")? == Binding::Intrinsic(Intrinsic::Any))
        .then_some(FunctionBound::Function)
    }

    /// Resolve a quoted union without treating the parsed expression's
    /// offsets as source indexes. Only two simple, earlier names can
    /// participate and neither is looked up through a user-defined object.
    fn quoted_function_bound(
        &self,
        module: ModuleId,
        value: ast::Expr<'_>,
    ) -> Option<DefinitionId> {
        let ast::ExprKind::StringLiteral(text) = value.classify() else {
            return None;
        };
        let parsed = ruff_python_parser::parse_expression(text.value().to_str()).ok()?;
        let ast::ExprKind::BinOp(union) = parsed.expr().classify() else {
            return None;
        };
        if union.op() != ast::Operator::BitOr {
            return None;
        }
        let source = &self.modules[module];
        let mut record = None;
        let mut function = false;
        for arm in [&union.left(), &union.right()] {
            let name = arm.as_name_expr()?.id();
            if self.session.needs_mutable_slot(module, name) {
                return None;
            }
            match *source.bindings.get(name)? {
                Binding::Definition(id) if record.is_none() => {
                    let origin = &self.modules[id.module];
                    let ast::StmtKind::ClassDef(class) =
                        (origin.parsed.suite().get(id.statement)?).classify()
                    else {
                        return None;
                    };
                    let declared = class.name().as_str();
                    if origin.bindings.get(declared) != Some(&Binding::Definition(id))
                        || self.session.needs_mutable_slot(id.module, declared)
                    {
                        return None;
                    }
                    if id.module == module {
                        if class.end() > value.start() || name != declared {
                            return None;
                        }
                    } else if !self.earlier_from_import(module, name, declared, value) {
                        return None;
                    }
                    record = Some(id);
                }
                Binding::TypeAlias(owner, index) if owner == module && !function => {
                    let TypeAlias::Expression(expr) = source.aliases.get(index)? else {
                        return None;
                    };
                    let expr = expr.node(&source.parsed);
                    let sub = expr.as_subscript_expr()?;
                    if expr.end() > value.start()
                        || self.resolve(module, sub.value())
                            != Some(Binding::Intrinsic(Intrinsic::Callable))
                        || !matches!(sub.slice().classify(), ast::ExprKind::Tuple(items)
                            if matches!(items.elts().as_array().map(|[node0,node1]| (node0.classify(),node1,)), Some((ast::ExprKind::EllipsisLiteral(_),result,))
                                if self.resolve(module, result) == Some(Binding::Intrinsic(Intrinsic::Any))))
                    {
                        return None;
                    }
                    function = true;
                }
                _ => return None,
            }
        }
        function.then_some(record?)
    }

    /// A nominal bound supplies the base view for an ordinary function's
    /// parameters and result. A returned decorator can use the same module
    /// variable in its own signature if the outer scope does not bind it.
    pub(crate) fn function_parameter_bound(
        &self,
        module: ModuleId,
        item: ast::Expr<'_>,
    ) -> Option<FunctionBound> {
        let name = item.as_name_expr()?.id();
        let statements = self.modules[module].parsed.suite();
        let index = statements.partition_point(|stmt| stmt.end() <= item.start());
        let function = statements.get(index)?.as_function_def_stmt()?;
        let contains = |expr: ast::Expr<'_>| expr.range().contains_range(item.range());
        let signature = |f: ast::StmtFunctionDef<'_>| {
            f.type_params().is_none()
                && (f
                    .parameters()
                    .iter_non_variadic()
                    .any(|p| p.annotation().is_some_and(contains))
                    || f.returns().is_some_and(contains))
        };
        if !signature(function)
            && (function.type_params().is_some()
                || !function
                    .body()
                    .iter()
                    .any(|stmt| stmt.as_function_def_stmt().is_some_and(signature))
                || function
                    .parameters()
                    .iter()
                    .any(|p| p.name().as_str() == name)
                || crate::narrowing::assigned_names(function.body()).contains(name))
        {
            return None;
        }
        let (id, call) = self.function_variable(module, function, item)?;
        let [keyword] = call.arguments().keywords().as_array()?;
        if keyword.arg().as_deref()? != "bound" {
            return None;
        }
        if keyword.value().is_name_expr() {
            let Binding::Definition(class) = self.resolve(id.module, keyword.value())? else {
                return None;
            };
            Some(FunctionBound::Class(class))
        } else {
            self.callback_bound(id.module, keyword.value())
        }
    }

    fn function_variable(
        &self,
        module: ModuleId,
        function: ast::StmtFunctionDef<'_>,
        item: ast::Expr<'_>,
    ) -> Option<(DefinitionId, ast::ExprCall<'_>)> {
        item.as_name_expr()?;
        let Binding::Value(id) = self.resolve_type(module, item)? else {
            return None;
        };
        let source = &self.modules[module];
        let Binding::Definition(owner) = *source.bindings.get(function.name().as_str())? else {
            return None;
        };
        if owner.module != module
            || source.parsed.suite().get(owner.statement)?.range() != function.range()
        {
            return None;
        }
        let origin = &self.modules[id.module];
        let stmt = origin.parsed.suite().get(id.statement)?;
        let (declared, _, call) = self.checked_parameter(id.module, stmt)?;
        if origin.bindings.get(declared) != Some(&Binding::Value(id))
            || origin.rebound_values.contains(&id.statement)
            || self.session.needs_mutable_slot(id.module, declared)
            || (id.module == module
                && (stmt.end() > function.start() || item.as_name_expr()?.id() != declared))
            || (id.module != module && !self.imported_declaration(module, item, declared))
        {
            return None;
        }
        Some((id, call))
    }

    /// A quoted simple bound can name the class following its TypeVar.
    /// Resolving its declaration does not load the class at module startup.
    fn quoted_class_bound(&self, module: ModuleId, bound: ast::Expr<'_>) -> Option<DefinitionId> {
        let ast::ExprKind::StringLiteral(text) = bound.classify() else {
            return None;
        };
        let name = text.value().to_str();
        let source = &self.modules[module];
        let Binding::Definition(owner) = *source.bindings.get(name)? else {
            return None;
        };
        if owner.module != module
            || self.session.needs_mutable_slot(module, name)
            || source
                .parsed
                .suite()
                .get(owner.statement)?
                .as_class_def_stmt()?
                .name()
                .as_str()
                != name
        {
            return None;
        }
        Some(owner)
    }

    /// A free legacy type variable on an instance method binds at a call.
    /// A variable supplied by a class base instead belongs to the owner,
    /// even if it has the same spelling as a method's other annotations.
    pub(crate) fn method_parameter(
        &self,
        owner: DefinitionId,
        method: ast::StmtFunctionDef<'_>,
        item: ast::Expr<'_>,
    ) -> Option<DefinitionId> {
        let module = owner.module;
        let source = &self.modules[module];
        let class = source
            .parsed
            .suite()
            .get(owner.statement)?
            .as_class_def_stmt()?;
        let name = item.as_name_expr()?.id();
        let Binding::Value(variable) = self.resolve_type(module, item)? else {
            return None;
        };
        if class.type_params().is_some()
            || method.type_params().is_some()
            || !method.decorator_list().is_empty()
            || !class.body().iter().any(|s| {
                s.as_function_def_stmt()
                    .is_some_and(|f| f.range() == method.range() && f.name() == method.name())
            })
            || crate::narrowing::assigned_names(class.body()).contains(name)
            || self.type_parameter(module, class, item)?.0 != variable
            || class.arguments().as_ref().is_some_and(|bases| {
                bases.args().iter().any(|base| {
                    ast::helpers::any_over_expr(base, |e| {
                        e.is_name_expr()
                            && self.resolve_type(module, e) == Some(Binding::Value(variable))
                    })
                })
            })
        {
            return None;
        }
        let origin = &self.modules[variable.module];
        let (declared, _, call) = self.checked_parameter(
            variable.module,
            origin.parsed.suite().get(variable.statement)?,
        )?;
        (call.arguments().keywords().is_empty()
            && origin.bindings.get(declared) == Some(&Binding::Value(variable))
            && !origin.rebound_values.contains(&variable.statement)
            && !self.session.needs_mutable_slot(variable.module, declared))
        .then_some(variable)
    }

    /// A TypeVar bound to the declaring class and attached to self or
    /// type[T] on a classmethod is specialized like Self on each inherited
    /// physical method. A direct parameter or result must refer to the same
    /// earlier binding. An unrelated factory never supplies receiver evidence.
    pub(crate) fn receiver_parameter(
        &self,
        module: ModuleId,
        owner: DefinitionId,
        item: ast::Expr<'_>,
        variable: DefinitionId,
    ) -> Option<()> {
        if module != owner.module
            || variable.module != module
            || variable.statement >= owner.statement
        {
            return None;
        }
        let source = &self.modules[module];
        let class = source
            .parsed
            .suite()
            .get(owner.statement)?
            .as_class_def_stmt()?;
        let (name, _, call) =
            self.checked_parameter(module, source.parsed.suite().get(variable.statement)?)?;
        let [keyword] = call.arguments().keywords().as_array()?;
        if keyword.arg().as_deref()? != "bound"
            || self.quoted_class_bound(module, keyword.value())? != owner
            || source.bindings.get(name) != Some(&Binding::Value(variable))
            || source.rebound_values.contains(&variable.statement)
            || self.session.needs_mutable_slot(module, name)
            || class.type_params().is_some()
            || crate::narrowing::assigned_names(class.body()).contains(name)
            || self.type_parameter(module, class, item)?.0 != variable
        {
            return None;
        }
        let method = class
            .body()
            .iter()
            .filter_map(ast::Stmt::as_function_def_stmt)
            .find(|method| method.range().contains_range(item.range()))?;
        let mut params = method.parameters().iter_non_variadic();
        let receiver = params.next()?;
        let receiver_type = receiver.annotation()?;
        let declared = if method.decorator_list().is_empty() {
            receiver_type
        } else {
            // Use the descriptor selected by class analysis, including a
            // sealed @override marker. A local class binding can shadow
            // either spelling, so seeing the decorator text is insufficient.
            let subscript = receiver_type.as_subscript_expr()?;
            let names = crate::narrowing::assigned_names(class.body());
            if names.contains("type")
                || !self.reads_builtin(module, subscript.value(), "type")
                || crate::classes::method_kind(self, module, method, &names).ok()?
                    != crate::classes::MethodKind::Class
                || class.arguments().as_ref().is_some_and(|bases| {
                    bases.args().iter().any(|base| {
                        ast::helpers::any_over_expr(base, |e| {
                            e.is_name_expr()
                                && self.resolve_type(module, e) == Some(Binding::Value(variable))
                        })
                    })
                })
            {
                return None;
            }
            subscript.slice()
        };
        if method.type_params().is_some()
            || declared.as_name_expr()?.id() != name
            || self.resolve_type(module, declared) != Some(Binding::Value(variable))
        {
            return None;
        }
        (declared.range() == item.range()
            || method
                .returns()
                .is_some_and(|ret| ret.range() == item.range())
            || params.any(|p| p.annotation().is_some_and(|ty| ty.range() == item.range())))
        .then_some(())
    }

    /// A callback result variable can use the existing erased function
    /// representation when the method result explicitly admits Any. Limit
    /// this rule to the result positions of that one callback and method.
    /// Mutable containers, unrelated parameters and bare T returns still
    /// require a checked specialization.
    pub(crate) fn erased_callback_result(
        &self,
        module: ModuleId,
        owner: DefinitionId,
        item: ast::Expr<'_>,
        variable: DefinitionId,
    ) -> Option<()> {
        if owner.module != module {
            return None;
        }
        let class = self.modules[module]
            .parsed
            .suite()
            .get(owner.statement)?
            .as_class_def_stmt()?;
        let name = item.as_name_expr()?.id();
        if class.type_params().is_some()
            || self.type_parameter(module, class, item)?.0 != variable
            || crate::narrowing::assigned_names(class.body()).contains(name)
        {
            return None;
        }
        let origin = &self.modules[variable.module];
        let (declared, _, call) = self.checked_parameter(
            variable.module,
            origin.parsed.suite().get(variable.statement)?,
        )?;
        if !call.arguments().keywords().is_empty()
            || origin.bindings.get(declared) != Some(&Binding::Value(variable))
            || origin.rebound_values.contains(&variable.statement)
            || self.session.needs_mutable_slot(variable.module, declared)
        {
            return None;
        }
        let method = class
            .body()
            .iter()
            .filter_map(ast::Stmt::as_function_def_stmt)
            .find(|f| f.range().contains_range(item.range()) && f.type_params().is_none())?;
        let any =
            |expr| self.resolve_type(module, expr) == Some(Binding::Intrinsic(Intrinsic::Any));
        let same = |expr: ast::Expr<'_>| {
            expr.as_name_expr().is_some_and(|n| n.id() == name)
                && self.resolve_type(module, expr) == Some(Binding::Value(variable))
        };
        let result = method.returns()?;
        let output = match result.classify() {
            ast::ExprKind::BinOp(union) if union.op() == ast::Operator::BitOr => {
                match (union.left(), union.right()) {
                    (a, b) | (b, a) if any(a) && same(b) => Some(b),
                    _ => return None,
                }
            }
            expr if any(expr.view()) => None,
            _ => return None,
        };
        let callback = |expr: ast::Expr<'_>| {
            let sub = expr.as_subscript_expr()?;
            let Some((ast::ExprKind::EllipsisLiteral(_), value)) = sub
                .slice()
                .as_tuple_expr()?
                .elts()
                .as_array()
                .map(|[node0, node1]| (node0.classify(), node1))
            else {
                return None;
            };
            (self.resolve_type(module, sub.value())
                == Some(Binding::Intrinsic(Intrinsic::Callable))
                && same(value))
            .then_some(value.range())
        };
        let mut found = None;
        for annotation in method
            .parameters()
            .iter_non_variadic()
            .filter_map(|p| p.annotation())
        {
            let position = match annotation.classify() {
                ast::ExprKind::BinOp(union) if union.op() == ast::Operator::BitOr => {
                    callback(union.left()).or_else(|| callback(union.right()))
                }
                other => callback(other.view()),
            };
            if let Some(range) = position
                && found.replace(range).is_some()
            {
                return None;
            }
        }
        (found? == item.range() || output.is_some_and(|expr| expr.range() == item.range()))
            .then_some(())
    }

    /// Verify the declaring TypeVar and its Generic binder before choosing
    /// storage. Unbounded variables can carry checked native data. Numeric
    /// bounds preserve both integer and float words, including large ints.
    pub(crate) fn class_parameter_type(
        &self,
        module: ModuleId,
        owner: DefinitionId,
        item: ast::Expr<'_>,
        binding: Binding,
        types: &crate::types::Types,
        bound_layout: impl Fn(ModuleId, ast::Expr<'_>) -> Option<crate::ir::Type>,
    ) -> Option<crate::ir::Type> {
        use crate::ir::Type;
        if module != owner.module || !item.is_name_expr() {
            return None;
        }
        let ast::StmtKind::ClassDef(root) =
            (self.modules[module].parsed.suite().get(owner.statement)?).classify()
        else {
            return None;
        };
        if !root.range().contains_range(item.range()) {
            return None;
        }
        let parameter = match binding {
            Binding::Value(id) => id,
            Binding::ConditionalValue => {
                // A conditional binding has no unique definition id. Recover
                // only a single earlier, validated TypeVar declaration and
                // exclude any subsequent writes, including after the class.
                let (id, _) = self.type_parameter(module, root, item)?;
                let name = item.as_name_expr()?.id();
                if id.module != module
                    || crate::narrowing::assigned_names(
                        self.modules[module]
                            .parsed
                            .suite()
                            .slice(id.statement + 1..),
                    )
                    .contains(name)
                {
                    return None;
                }
                id
            }
            _ => return None,
        };
        let declaration = &self.modules[parameter.module];
        let stmt = declaration.parsed.suite().get(parameter.statement)?;
        let (declared, _, call) = self.checked_parameter(parameter.module, stmt)?;
        if declaration.rebound_values.contains(&parameter.statement)
            || self.session.needs_mutable_slot(parameter.module, declared)
            || (self.generic_marker(module, root).is_none()
                && self.applied_generic_arity(module, root, 0).is_none())
        {
            return None;
        }
        let bound = root.arguments().as_ref()?.args().iter().any(|base| {
            let Some(sub) = base.as_subscript_expr() else {
                return false;
            };
            let parameters = imre_ast::ExpressionSequence::subscript(sub.slice());
            parameters.iter().any(|expr| {
                self.type_parameter(module, root, expr)
                    .is_some_and(|(id, _)| id == parameter)
            })
        });
        if !bound {
            return None;
        }
        let mut ty = types
            .record_argument(owner, parameter)
            .unwrap_or(Type::ObjectValue);
        for option in call.arguments().keywords() {
            match option.arg().as_deref()? {
                // A default supplies a missing argument. It is not a bound.
                "covariant" | "contravariant" | "default" => {}
                "bound"
                    if matches!(
                        self.resolve(parameter.module, option.value()),
                        Some(Binding::TypeAlias(..) | Binding::Definition(_))
                    ) =>
                {
                    // Preserve a nominal bound through the normal annotation
                    // resolver. Access still uses the declared base layout.
                    ty = bound_layout(parameter.module, option.value())?;
                }
                "bound" if self.reads_builtin(parameter.module, option.value(), "float") => {
                    ty = types.int_or_float();
                }
                "bound"
                    if self.reads_builtin(parameter.module, option.value(), "Exception")
                        || self.reads_builtin(
                            parameter.module,
                            option.value(),
                            "BaseException",
                        ) =>
                {
                    ty = Type::Exception;
                }
                "bound" if self.reads_builtin(parameter.module, option.value(), "str") => {
                    ty = Type::Str
                }
                "bound" if self.reads_builtin(parameter.module, option.value(), "int") => {
                    ty = Type::Int
                }
                "bound" if self.reads_builtin(parameter.module, option.value(), "bytes") => {
                    ty = Type::Bytes
                }
                _ => return None,
            }
        }
        Some(ty)
    }

    /// Resolve the nominal root and arity before either erasing Any or
    /// extracting type-variable evidence from a concrete subclass.
    pub(crate) fn checked_generic_annotation<'a>(
        &self,
        module: ModuleId,
        annotation: ast::ExprSubscript<'a>,
    ) -> Option<Result<(DefinitionId, imre_ast::ExpressionSequence<'a>), &'static str>> {
        let Binding::Definition(id) = self.resolve_type(module, annotation.value())? else {
            return None;
        };
        let ast::StmtKind::ClassDef(root) =
            (self.modules[id.module].parsed.suite().get(id.statement)?).classify()
        else {
            return None;
        };
        if self.has_generic_hook(id.module, root) {
            return None;
        }
        let (arity, required) = if let Some(index) = self.generic_marker(id.module, root) {
            let marker = root
                .arguments()
                .as_ref()?
                .args()
                .at(index)
                .as_subscript_expr()?;
            let (params, required) = self.generic_parameters(id.module, root, marker.slice())?;
            (params.len(), required)
        } else {
            self.applied_generic_arity(id.module, root, 0)?
        };
        let args = imre_ast::ExpressionSequence::subscript(annotation.slice());
        if args.is_empty() || !(required..=arity).contains(&args.len()) {
            return Some(Err(
                "generic annotation has the wrong number of type arguments",
            ));
        }
        Some(Ok((id, args)))
    }

    /// A concrete argument can reuse storage chosen for a declared bound.
    /// Resolve the actual defining parameters in declaration order. The set
    /// used for arity checking alone would lose the correspondence.
    fn fits_bound(
        &self,
        classes: &crate::classes::Classes<'_>,
        module: ModuleId,
        arg: ast::Expr<'_>,
        parameter: DefinitionId,
    ) -> bool {
        use imre_ast::exceptions::Kind;
        let source = &self.modules[parameter.module];
        let Some((_, _, declaration)) = self.checked_parameter(
            parameter.module,
            source.parsed.suite().at(parameter.statement),
        ) else {
            return false;
        };
        let Some(bound) = declaration
            .arguments()
            .keywords()
            .iter()
            .find(|kw| kw.arg().as_deref() == Some("bound"))
            .map(|kw| kw.value())
        else {
            return false;
        };
        let builtin = |name| self.reads_builtin(parameter.module, bound, name);
        for name in ["str", "int", "float", "bytes"] {
            if builtin(name) {
                return self.reads_builtin(module, arg, name)
                    || name == "float" && self.reads_builtin(module, arg, "int");
            }
        }
        let expected = if builtin("Exception") {
            Some(Kind::Exception)
        } else if builtin("BaseException") {
            Some(Kind::BaseException)
        } else {
            None
        };
        match self.resolve_type(module, arg) {
            Some(Binding::Definition(actual)) => {
                if let Some(expected) = expected {
                    // Each user exception has one concrete builtin storage
                    // base. Check it rather than erasing a BaseException-only
                    // subclass to Exception.
                    return classes.exceptions.get(&actual).is_some_and(|&id| {
                        let base = classes
                            .exception_declarations
                            .iter()
                            .find(|class| class.id == id)
                            .map_or(id, |class| class.base);
                        Kind::try_from_raw(base).is_some_and(|kind| kind.matches(expected))
                    });
                }
                if let Some(Binding::Definition(parent)) =
                    self.resolve_type(parameter.module, bound)
                    && let (Some(&child), Some(&parent)) =
                        (classes.ids.get(&actual), classes.ids.get(&parent))
                {
                    return classes.subclass(child, parent);
                }
                false
            }
            None if let Some(expected) = expected
                && let Some(name) = arg.as_name_expr() =>
            {
                let name = name.id();
                self.reads_builtin(module, arg, name)
                    && imre_ast::exceptions::builtin_kind(name)
                        .is_some_and(|kind| kind.matches(expected))
            }
            _ => false,
        }
    }

    /// Annotation-only applications with erased arguments retain the same
    /// nominal layout. Construction and live subscriptions are independent
    /// operations and never go through this path.
    pub(crate) fn erased_generic_annotation(
        &self,
        module: ModuleId,
        annotation: ast::ExprSubscript<'_>,
        classes: &crate::classes::Classes<'_>,
    ) -> Option<Result<DefinitionId, &'static str>> {
        let (id, args) = match self.checked_generic_annotation(module, annotation)? {
            Ok(result) => result,
            Err(message) => return Some(Err(message)),
        };
        let root = self.modules[id.module]
            .parsed
            .suite()
            .at(id.statement)
            .as_class_def_stmt()?;
        let params = self.generic_marker(id.module, root).and_then(|index| {
            let sub = root
                .arguments()
                .as_ref()?
                .args()
                .at(index)
                .as_subscript_expr()?;
            Some(imre_ast::ExpressionSequence::subscript(sub.slice()))
        });
        for (index, arg) in args.iter().enumerate() {
            if self.resolve_type(module, arg) == Some(Binding::Intrinsic(Intrinsic::Any)) {
                continue;
            }
            if let Some(param) = params.and_then(|params| params.get(index))
                && let Some((parameter, _)) = self.type_parameter(id.module, root, param)
                && self.fits_bound(classes, module, arg, parameter)
            {
                continue;
            }
            return Some(Err(
                "erased generic annotation expects Any arguments or types matching fixed bounds",
            ));
        }
        Some(Ok(id))
    }

    /// Class layout and typing must agree on the decorators that
    /// leave the original class object in place.
    fn identity_class_decorators(&self, module: ModuleId, class: ast::StmtClassDef<'_>) -> bool {
        class
            .decorator_list()
            .iter()
            .all(|d| self.identity_decorator(module, d))
    }

    /// Recognize a closed Generic base with at most one ABC marker. Parameter
    /// objects must come from unique earlier definitions or stable imports.
    pub(crate) fn generic_marker(
        &self,
        module: ModuleId,
        class: ast::StmtClassDef<'_>,
    ) -> Option<usize> {
        let args = class.arguments()?;
        if !args.keywords().is_empty()
            || args.args().len() > 2
            || class.type_params().is_some()
            || (!self.identity_class_decorators(module, class)
                && !matches!(crate::classes::dataclass_options(self, module, class),
                    Ok(Some(options)) if !options.value_struct))
        {
            return None;
        }
        let mut marker = None;
        for (index, base) in args.args().iter().enumerate() {
            if self.resolve(module, base) == Some(Binding::Intrinsic(Intrinsic::Abc)) {
                continue;
            }
            let sub = base.as_subscript_expr()?;
            if marker.is_some()
                || self.resolve(module, sub.value()) != Some(Binding::Intrinsic(Intrinsic::Generic))
            {
                return None;
            }
            self.generic_parameters(module, class, sub.slice())?;
            marker = Some(index);
        }
        marker
    }
}

/// Typing parses each string into a forward reference at subscription
/// time. No name lookup, user subscription or class hashing occurs inside
/// the string until resolution. Check a restricted expression grammar now
/// and leave layout resolution to the normal annotation checker.
fn inert_forward_type(text: &str) -> bool {
    if ruff_python_stdlib::identifiers::is_identifier(text) {
        return true;
    }
    if text.starts_with(char::is_whitespace)
        || !text.chars().all(|ch| {
            ch.is_alphanumeric() || matches!(ch, '_' | '.' | '[' | ']' | ',' | ' ' | '|' | '\t')
        })
    {
        return false;
    }
    let Ok(parsed) = ruff_python_parser::parse_expression(text) else {
        return false;
    };
    let reference = |item: ast::Expr<'_>| {
        matches!(
            item.classify(),
            ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_) | ast::ExprKind::Subscript(_)
        )
    };
    let mut pending = vec![parsed.expr()];
    while let Some(expr) = pending.pop() {
        match expr.classify() {
            ast::ExprKind::Name(_)
            | ast::ExprKind::NoneLiteral(_)
            | ast::ExprKind::EllipsisLiteral(_) => {}
            ast::ExprKind::Attribute(a) if reference(a.value()) => pending.push(a.value()),
            ast::ExprKind::Subscript(s) if reference(s.value()) => {
                pending.push(s.value());
                pending.push(s.slice());
            }
            ast::ExprKind::Tuple(t) if !t.elts().is_empty() => pending.extend(t.elts().iter()),
            ast::ExprKind::BinOp(op) if op.op() == ast::Operator::BitOr => {
                pending.push(op.left());
                pending.push(op.right());
            }
            _ => return false,
        }
    }
    true
}

pub(super) fn type_statement(stmt: ast::Stmt<'_>) -> bool {
    matches!(
        stmt.classify(),
        ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_)
    ) || matches!(stmt.classify(), ast::StmtKind::Assign(assign) if matches!(assign.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(_)])))
}

/// A scalar constructor stored in a module cell remains a runtime value.
/// Recover its type separately for annotations, including imported aliases.
/// Keep later rebindings and names that shadow a builtin out of this path.
fn scalar_assignment(modules: &[SourceModule], id: DefinitionId) -> Option<(&str, ast::Expr<'_>)> {
    let source = &modules[id.module];
    let ast::StmtKind::Assign(stmt) = (source.parsed.suite().get(id.statement)?).classify() else {
        return None;
    };
    let Some([ast::ExprKind::Name(name)]) = stmt
        .targets()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let builtin = stmt.value().as_name_expr()?.id();
    if !matches!(builtin, "int" | "str" | "bytes" | "float" | "bool")
        || source.bindings.contains_key(builtin)
        || source.bindings.get(name.id()) != Some(&Binding::Value(id))
        || source.rebound_values.contains(&id.statement)
    {
        return None;
    }
    Some((name.id(), stmt.value()))
}

impl SourceGraph {
    pub(crate) fn scalar_annotation(&self, id: DefinitionId) -> Option<&str> {
        let (alias, rhs) = scalar_assignment(&self.modules, id)?;
        let name = rhs.as_name_expr()?.id();
        (!self.session.needs_mutable_slot(id.module, alias)
            && self.reads_builtin(id.module, rhs, name))
        .then_some(name)
    }
}

/// Refuse dynamic subscriptions and unbound names: module-level aliases
/// really evaluate in Python and may raise before the next statement.
pub(super) fn static_type(
    modules: &[SourceModule],
    module: ModuleId,
    value: ast::Expr<'_>,
) -> bool {
    static_argument(modules, module, value, false)
}

/// Prove that constructing the evaluated union cannot call user code.
/// Validate each operator before layout flattening: None | None raises even
/// inside a larger union, and a metaclass can overload either direction.
/// Tuple arguments are type expressions, never arbitrary subscriptions.
fn eager_union(modules: &[SourceModule], module: ModuleId, value: ast::Expr<'_>) -> bool {
    let mut todo = vec![(module, value, false)];
    let mut expanded = HashSet::new();
    while let Some((module, node, argument)) = todo.pop() {
        let source = &modules[module];
        match node.classify() {
            ast::ExprKind::BinOp(op)
                if op.op() == ast::Operator::BitOr
                    && !(op.left().is_none_literal_expr() && op.right().is_none_literal_expr()) =>
            {
                todo.push((module, op.left(), false));
                todo.push((module, op.right(), false));
            }
            ast::ExprKind::Name(n) if !source.bindings.contains_key(n.id()) => {
                if !static_type(modules, module, node) {
                    return false;
                }
            }
            ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_) => {
                match resolve_binding(modules, module, node) {
                    Some(Binding::Definition(id)) if ordinary_alias_class(modules, id) => {}
                    Some(Binding::TypeAlias(owner, index)) => {
                        let Some(TypeAlias::Expression(expr)) = modules[owner].aliases.get(index)
                        else {
                            return false;
                        };
                        let expr = expr.node(&modules[owner].parsed);
                        if owner == module && expr.end() > node.start() {
                            return false;
                        }
                        if expanded.insert((owner, index)) {
                            todo.push((owner, expr, false));
                        }
                    }
                    _ => return false,
                }
            }
            ast::ExprKind::Subscript(s)
                if s.value().as_name_expr().is_some_and(|n| {
                    n.id() == "tuple" && !source.bindings.contains_key("tuple")
                }) =>
            {
                match s.slice().classify() {
                    ast::ExprKind::Tuple(items) => {
                        todo.extend(items.elts().iter().map(|item| (module, item, true)));
                    }
                    item => todo.push((module, item.view(), true)),
                }
            }
            ast::ExprKind::EllipsisLiteral(_) if argument => {}
            ast::ExprKind::NoneLiteral(_) => {}
            _ => return false,
        }
    }
    true
}

/// A union evaluates and hashes its arguments immediately. Follow a single
/// ordinary class chain to the root. A custom metaclass on any ancestor can
/// intercept hashing and must remain on the executable path.
fn ordinary_alias_class(modules: &[SourceModule], mut id: DefinitionId) -> bool {
    for _ in 0..32 {
        let module = &modules[id.module];
        let Some(ast::StmtKind::ClassDef(class)) = module
            .parsed
            .suite()
            .get(id.statement)
            .map(|node| node.classify())
        else {
            return false;
        };
        // The uncalled stdlib dataclass decorator preserves the class
        // and its metaclass. Arbitrary decorators can return other values.
        if !(class.decorator_list().is_empty()
            || matches!(class.decorator_list().as_array(), Some([d])
                if resolve_binding(modules, id.module, d.expression())
                    == Some(Binding::Intrinsic(Intrinsic::Dataclass))))
            || class.type_params().is_some()
            || module.bindings.get(class.name().as_str()) != Some(&Binding::Definition(id))
        {
            return false;
        }
        let Some(args) = class.arguments() else {
            return true;
        };
        if !args.keywords().is_empty() {
            return false;
        }
        let Some([base]) = args.args().as_array() else {
            return args.args().is_empty();
        };
        if !base.is_name_expr() {
            return false;
        }
        let binding = resolve_binding(modules, id.module, base);
        // Explicit object is the same default base as an empty list
        // only when it resolves to the unshadowed builtin.
        if binding.is_none()
            && base
                .as_name_expr()
                .is_some_and(|name| name.id() == "object")
            && !module.bindings.contains_key("object")
        {
            return true;
        }
        // The standard EnumType inherits type's equality, hashing and
        // union operators. Passing the class itself as a type argument
        // is inert. Calling or subscripting it still invokes EnumType.
        if matches!(
            binding,
            Some(Binding::Intrinsic(
                Intrinsic::StandardEnum | Intrinsic::IntEnum | Intrinsic::StrEnum
            ))
        ) {
            return true;
        }
        let Some(Binding::Definition(parent)) = binding else {
            return false;
        };
        if parent.module == id.module && parent.statement >= id.statement {
            return false;
        }
        id = parent;
    }
    false
}

/// The default subscription of a plain, single-parameter Generic by its
/// own TypeVar creates an inert alias. Do not extend this to arbitrary
/// class subscriptions, where even evaluating an unused alias can run code.
fn generic_identity(
    modules: &[SourceModule],
    module: ModuleId,
    app: ast::ExprSubscript<'_>,
) -> Option<(DefinitionId, DefinitionId)> {
    let origin = app.value().as_name_expr()?;
    let parameter = app.slice().as_name_expr()?;
    let source = &modules[module];
    let &Binding::Definition(id) = source.bindings.get(origin.id())? else {
        return None;
    };
    let var = applications::variable(modules, module, app.slice())?;
    if id.module != module || var.module != module || var.statement >= id.statement {
        return None;
    }
    let ast::StmtKind::ClassDef(class) = (source.parsed.suite().get(id.statement)?).classify()
    else {
        return None;
    };
    let args = class.arguments()?;
    if !class.decorator_list().is_empty()
        || class.name().as_str() != origin.id()
        || class.end() > app.start()
        || class.type_params().is_some()
        || !args.keywords().is_empty()
        || !matches!(args.args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Subscript(base)])
            if resolve_binding(modules, module, base.value()) == Some(Binding::Intrinsic(Intrinsic::Generic))
                && matches!(&base.slice().classify(), ast::ExprKind::Name(n) if n.id() == parameter.id()))
    {
        return None;
    }
    class
        .body()
        .iter()
        .all(|stmt| match stmt.classify() {
            ast::StmtKind::Pass(_) => true,
            ast::StmtKind::Expr(s) => s.value().is_string_literal_expr(),
            ast::StmtKind::FunctionDef(method) => {
                method.decorator_list().is_empty()
                    && (method.name().as_str() == "__init__" || !method.name().starts_with("__"))
            }
            _ => false,
        })
        .then_some((id, var))
}

// The additional proof is local to eager aliases. Reachability, a
// separately evaluated annotation and NewType use the old predicate.
fn static_argument(
    modules: &[SourceModule],
    module: ModuleId,
    value: ast::Expr<'_>,
    alias: bool,
) -> bool {
    let nested = |expr: ast::Expr<'_>| static_argument(modules, module, expr, alias);
    match value.classify() {
        ast::ExprKind::BinOp(_) if alias => eager_union(modules, module, value),
        // Alias expressions such as tuple[Id, str] can include a prior
        // scalar binding. Annotation lowering rechecks the final binding
        // and rejects writes from nested scopes before choosing a layout.
        ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
            if alias
                && matches!(resolve_binding(modules, module, value),
                Some(Binding::Value(id)) if scalar_assignment(modules, id).is_some()) =>
        {
            true
        }
        ast::ExprKind::Name(n) if !modules[module].bindings.contains_key(n.id()) => {
            matches!(
                n.id(),
                "str"
                    | "object"
                    | "bytes"
                    | "bool"
                    | "int"
                    | "float"
                    | "list"
                    | "dict"
                    | "set"
                    | "tuple"
                    | "type"
            )
        }
        ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_) => matches!(
            resolve_binding(modules, module, value),
            Some(
                Binding::TypeAlias(..)
                    | Binding::Intrinsic(
                        Intrinsic::BinaryIO
                            | Intrinsic::TextIO
                            | Intrinsic::Iterable
                            | Intrinsic::Iterator
                            | Intrinsic::TYPING_SEQUENCE
                            | Intrinsic::NominalClass("collections.abc.Sequence")
                            | Intrinsic::Mapping
                            | Intrinsic::TYPING_MAPPING
                            | Intrinsic::Declaration(
                                "collections.abc.Collection" | "typing.Collection"
                            )
                            | Intrinsic::Literal
                    )
            )
        ),
        ast::ExprKind::Tuple(t) => t.elts().iter().all(nested),
        ast::ExprKind::NoneLiteral(_)
        | ast::ExprKind::EllipsisLiteral(_)
        | ast::ExprKind::StringLiteral(_) => true,
        ast::ExprKind::Subscript(s) => {
            let builtin = s.value().as_name_expr().is_some_and(|n| {
                matches!(n.id(), "tuple" | "list" | "set" | "dict" | "type")
                    && !modules[module].bindings.contains_key(n.id())
            });
            let binding = resolve_binding(modules, module, s.value());
            // A bound class is safe only if evaluating this alias cannot
            // observe custom metaclass behavior. Use the same proof for
            // built-in generics and typing aliases, including imported names.
            let type_argument = |arg: ast::Expr<'_>| match resolve_binding(modules, module, arg) {
                Some(Binding::Definition(id)) => ordinary_alias_class(modules, id),
                _ => nested(arg),
            };
            let argument = |arg: ast::Expr<'_>| match arg.classify() {
                ast::ExprKind::Tuple(_) | ast::ExprKind::EllipsisLiteral(_) => false,
                ast::ExprKind::StringLiteral(text) => inert_forward_type(text.value().to_str()),
                _ => type_argument(arg),
            };
            // os.PathLike uses the builtin generic alias machinery. Limit
            // erased declarations to recognized, unshadowed result types.
            if binding == Some(Binding::Intrinsic(Intrinsic::NominalClass("os.PathLike"))) {
                return matches!(s.slice().classify(), ast::ExprKind::Name(item)
                    if matches!(item.id(), "str" | "bytes")
                        && !modules[module].bindings.contains_key(item.id()));
            }
            if binding == Some(Binding::Intrinsic(Intrinsic::Named("typing.Tuple"))) {
                return match s.slice().classify() {
                    ast::ExprKind::Tuple(items) => match items.elts() {
                        items0
                            if let Some((item, ast::ExprKind::EllipsisLiteral(_))) = items0
                                .as_array()
                                .map(|[node0, node1]| (node0, node1.classify())) =>
                        {
                            argument(item)
                        }
                        items => items.iter().all(argument),
                    },
                    item => argument(item.view()),
                };
            }
            if binding == Some(Binding::Intrinsic(Intrinsic::Callable)) {
                let ast::ExprKind::Tuple(items) = s.slice().classify() else {
                    return false;
                };
                return match items.elts() {
                    items0
                        if let Some((ast::ExprKind::List(params), result)) = items0
                            .as_array()
                            .map(|[node0, node1]| (node0.classify(), node1)) =>
                    {
                        params.elts().iter().all(argument) && argument(result)
                    }
                    // This erases the shape of the signature only. Projecting
                    // a function for a call still needs the whole-program proof.
                    items0
                        if let Some((ast::ExprKind::EllipsisLiteral(_), result)) = items0
                            .as_array()
                            .map(|[node0, node1]| (node0.classify(), node1)) =>
                    {
                        resolve_binding(modules, module, result)
                            == Some(Binding::Intrinsic(Intrinsic::Any))
                    }
                    _ => false,
                };
            }
            if matches!(
                binding,
                Some(Binding::Intrinsic(Intrinsic::Union | Intrinsic::Optional))
            ) {
                // Both constructors hash their parameters. A custom
                // metaclass could run user code even in an unused alias.
                // Reuse only ordinary aliases already proved inert at
                // binding time, never a lazy declaration or a NewType.
                let member = |value: ast::Expr<'_>| match resolve_binding(modules, module, value) {
                    Some(Binding::Intrinsic(Intrinsic::Path | Intrinsic::Any)) => true,
                    Some(Binding::Definition(id)) if alias && value.is_name_expr() => {
                        ordinary_alias_class(modules, id)
                    }
                    None if alias
                        && matches!(value.classify(), ast::ExprKind::Subscript(app)
                        if generic_identity(modules, module, app).is_some()) =>
                    {
                        true
                    }
                    Some(Binding::Value(id)) if alias => scalar_assignment(modules, id).is_some(),
                    Some(Binding::TypeAlias(origin, index)) => matches!(
                        modules[origin].aliases.get(index),
                        Some(TypeAlias::Expression(expr)) if expr.node(&modules[origin].parsed).is_subscript_expr()
                    ),
                    None | Some(Binding::Definition(_)) => {
                        value.is_none_literal_expr()
                            || (value.is_name_expr()
                                || value.is_subscript_expr()
                                || value.is_string_literal_expr())
                                && argument(value)
                    }
                    _ => false,
                };
                // Optional[T,] passes a tuple and raises before the next
                // statement. Do not unpack a singleton here.
                if binding == Some(Binding::Intrinsic(Intrinsic::Optional)) {
                    return member(s.slice());
                }
                return matches!(s.slice().classify(), ast::ExprKind::Tuple(items)
                    if items.elts().len() > 1 && items.elts().iter().all(member));
            }
            if binding == Some(Binding::Intrinsic(Intrinsic::Literal))
                && let ast::ExprKind::Attribute(member) = s.slice().classify()
                && let Some(Binding::Definition(id)) =
                    resolve_binding(modules, module, member.value())
                && let ast::StmtKind::ClassDef(class) = modules[id.module]
                    .parsed
                    .syntax()
                    .body()
                    .at(id.statement)
                    .classify()
                && let Some(args) = &class.arguments()
                && let Some([base]) = args.args().as_array()
                && args.keywords().is_empty()
                && class.decorator_list().is_empty()
                && resolve_binding(modules, id.module, base)
                    == Some(Binding::Intrinsic(Intrinsic::StandardEnum))
            {
                // Literal hashes its argument when the alias is created.
                // Only a declared constant with ordinary Enum lookup and
                // identity equality is safe to erase from initialization.
                return !member.attr().starts_with('_')
                    && class.body().iter().any(|stmt| {
                        matches!(stmt.classify(), ast::StmtKind::Assign(a)
                            if matches!(a.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)])
                                if n.id() == member.attr().as_str()))
                    })
                    && !class.body().iter().any(|stmt| {
                        matches!(stmt.classify(), ast::StmtKind::FunctionDef(f)
                            if matches!(f.name().as_str(),
                                "__eq__" | "__hash__" | "__getattribute__" | "__new__" | "__init__"))
                    });
            }
            // Literal values can be signed integers or bool singletons.
            // Keep their domains distinct even where False == 0. Do not
            // extend this exception to arbitrary subscriptions.
            if binding == Some(Binding::Intrinsic(Intrinsic::Literal)) {
                let items = imre_ast::ExpressionSequence::subscript(s.slice());
                if !items.is_empty()
                    && (items.iter().all(|item| {
                        item.is_none_literal_expr() || crate::frontend::integer_text(item).is_some()
                    }) || items.iter().all(|item| {
                        item.is_none_literal_expr()
                            || matches!(item.classify(), ast::ExprKind::BooleanLiteral(_))
                    }))
                {
                    return true;
                }
            }
            if builtin && alias {
                return match s.slice().classify() {
                    ast::ExprKind::Tuple(items) => items.elts().iter().all(type_argument),
                    item => type_argument(item.view()),
                };
            }
            if builtin || binding == Some(Binding::Intrinsic(Intrinsic::Literal)) {
                return nested(s.slice());
            }
            // typing generics check arity and parse forward references at
            // subscription time, even if nobody later uses the alias.
            let arity = match binding {
                Some(Binding::Intrinsic(Intrinsic::Mapping | Intrinsic::TYPING_MAPPING)) => 2,
                Some(Binding::Intrinsic(
                    Intrinsic::Named("typing.List")
                    | Intrinsic::Iterable
                    | Intrinsic::Iterator
                    | Intrinsic::TYPING_SEQUENCE
                    | Intrinsic::NominalClass("collections.abc.Sequence")
                    | Intrinsic::Declaration("collections.abc.Collection" | "typing.Collection"),
                )) => 1,
                _ => return false,
            };
            let arguments = imre_ast::ExpressionSequence::subscript(s.slice());
            arguments.len() == arity && arguments.iter().all(argument)
        }
        _ => false,
    }
}

impl Loader<'_> {
    pub(super) fn add_alias(&mut self, module: ModuleId, alias: TypeAlias) -> Binding {
        let aliases = &mut self.modules[module].aliases;
        let index = aliases.len();
        aliases.push(alias);
        Binding::TypeAlias(module, index)
    }

    pub(super) fn alias_declaration(
        &mut self,
        module: ModuleId,
        stmt: ast::Stmt<'_>,
    ) -> Result<bool, String> {
        let (name, value) = match stmt.classify() {
            ast::StmtKind::Assign(assign)
                if let Some([ast::ExprKind::Name(name)]) = assign
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                (name, assign.value())
            }
            ast::StmtKind::AnnAssign(assign)
                if assign.simple()
                    && resolve_binding(&self.modules, module, assign.annotation())
                        == Some(Binding::Intrinsic(Intrinsic::Named("typing.TypeAlias")))
                    && let Some(name) = assign.target().as_name_expr()
                    && let Some(value) = assign.value() =>
            {
                (name, value)
            }
            _ => return Ok(false),
        };
        // A fixed class has one definition. Public aliases such as
        // selectors.DefaultSelector must construct that very same class.
        if matches!(value.classify(), ast::ExprKind::Name(_))
            && let Some(binding @ Binding::Definition(def)) =
                resolve_binding(&self.modules, module, value)
            && matches!(
                self.modules[def.module]
                    .parsed
                    .syntax()
                    .body()
                    .at(def.statement)
                    .classify(),
                ast::StmtKind::ClassDef(_)
            )
        {
            self.bind(module, name.id(), binding, &name)?;
            return Ok(true);
        }
        let alias = match value.classify() {
            ast::ExprKind::Call(call)
                if resolve_binding(&self.modules, module, call.func())
                    == Some(Binding::Intrinsic(Intrinsic::NewType)) =>
            {
                let Some((ast::ExprKind::StringLiteral(label), value)) = call
                    .arguments()
                    .args()
                    .as_array()
                    .map(|[node0, node1]| (node0.classify(), node1))
                else {
                    return Ok(false);
                };
                if !call.arguments().keywords().is_empty()
                    || label.value().to_str() != name.id()
                    || !matches!(value.classify(), ast::ExprKind::Name(_))
                    || !static_type(&self.modules, module, value)
                {
                    return Ok(false);
                }
                TypeAlias::NewType(AliasExpr::from_view(&self.modules[module].parsed, value))
            }
            ast::ExprKind::BinOp(_) if eager_union(&self.modules, module, value) => {
                TypeAlias::Expression(AliasExpr::from_view(&self.modules[module].parsed, value))
            }
            ast::ExprKind::Subscript(app)
                if static_argument(&self.modules, module, value, true)
                    || applications::inert_application(&self.modules, module, app) =>
            {
                TypeAlias::Expression(AliasExpr::from_view(&self.modules[module].parsed, value))
            }
            _ => return Ok(false),
        };
        let binding = self.add_alias(module, alias);
        self.bind(module, name.id(), binding, &name)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collected(source: &str) -> bool {
        let Ok(graph) = SourceGraph::single(source) else {
            return false;
        };
        matches!(
            graph.modules[graph.entry].bindings.get("Choice"),
            Some(Binding::TypeAlias(..))
        )
    }

    #[test]
    fn eager_aliases_check_each_operation_and_the_class_lineage() {
        let source = "class Base: pass\nclass Leaf(Base): pass\nChoice = Leaf | str\n";
        assert!(collected(source));
        assert!(collected(
            &source.replace("Leaf | str", "str | Leaf | None")
        ));
        assert!(collected("Choice = str | (int | bytes)\n"));
        assert!(collected(
            "from dataclasses import dataclass\n@dataclass\nclass Info:\n    n: int\nChoice = tuple[Info, str]\n"
        ));
        for form in [
            "list[Leaf]",
            "tuple[Leaf, ...]",
            "dict[str, tuple[Leaf, int]]",
        ] {
            let good = source.replace("Leaf | str", form);
            assert!(collected(&good), "{good}");
            let custom = good.replace(
                "class Base:",
                "class Meta(type): pass\nclass Base(metaclass=Meta):",
            );
            assert!(!collected(&custom), "{custom}");
        }
        for unsafe_source in [
            source.replace(
                "class Base:",
                "class Meta(type): pass\nclass Base(metaclass=Meta):",
            ),
            source.replace("Leaf | str", "Leaf | (None | None)"),
            source.replace("Leaf | str", "'Leaf' | str"),
            source.replace("Leaf | str", "str | Leaf[0]"),
            source.replace("Leaf | str", "Leaf | (int, str)"),
            source.replace("Leaf | str", "Leaf | str()"),
            source.replace("Leaf | str", "Leaf + str"),
            source.replace(
                "class Leaf",
                "def factory(cls): return 1\n@factory\nclass Leaf",
            ),
        ] {
            assert!(!collected(&unsafe_source), "{unsafe_source}");
        }
    }

    #[test]
    fn explicit_object_base_requires_the_builtin() {
        let source =
            "from typing import Callable\nclass A(object): pass\nChoice = Callable[[A], A]\n";
        assert!(collected(source));
        let custom = source.replace("class A", "object = factory()\nclass A");
        assert!(!collected(&custom));
    }

    #[test]
    fn standard_enum_is_inert_as_an_argument_but_not_a_subscription() {
        let base = "from enum import Enum as E\nfrom collections.abc import Callable, Collection\nclass Flag(E): A = 1\n";
        let alias = "Choice = Callable[[Collection[Flag]], Flag]\n";
        assert!(collected(&format!("{base}{alias}")));
        assert!(!collected(&format!("{base}Choice = Flag['A']\n")));
        assert!(!collected(&format!("{base}Choice = Flag(1)\n")));
        let custom = base.replace("Flag(E)", "Flag(E, metaclass=Custom)");
        assert!(!collected(&format!("{custom}{alias}")));
        let rebound = base.replace(
            "from enum import Enum as E",
            "def factory(): return object\nE = factory()",
        );
        assert!(!collected(&format!("{rebound}{alias}")));
    }

    #[test]
    fn eager_tuple_arms_do_not_run_arbitrary_subscriptions() {
        let s = "Key = tuple[int, ...]\nChoice = tuple[int, Key] | tuple[int, Key, str]\n";
        assert!(collected(s));
        assert!(!collected(&s.replace("Key, str", "Key, missing")));
        assert!(!collected(&s.replace("Key, str", "Key, func()")));
        assert!(!collected(&s.replace("Key, str", "Key, foreign[int]")));
    }

    #[test]
    fn an_eager_union_requires_ordinary_metaclasses_throughout() {
        let source = "from typing import Union\nclass Root: pass\nclass Leaf(Root): pass\nclass Branch(Root): pass\nChoice = Union[Leaf, Branch]\n";
        assert!(collected(source));
        let custom = source.replace(
            "class Root:",
            "class Meta(type): pass\nclass Root(metaclass=Meta):",
        );
        assert!(!collected(&custom));
    }

    #[test]
    fn eager_subscriptions_require_the_original_generic_and_parameter() {
        let source = "from typing import Generic, TypeVar, Union\nT = TypeVar('T')\nE = TypeVar('E', bound=Exception)\nclass Item(Generic[T]): pass\nclass Failure(Generic[E]): pass\nChoice = Union[Item[T], Failure[E]]\n";
        assert!(collected(source));
        for variant in [
            source.replace("Item[T]", "Item[E]"),
            source.replace(
                "class Item(Generic[T]): pass",
                "class Item(Generic[T]):\n    def __class_getitem__(cls, key): return key",
            ),
            source.replace("Generic[E]", "Generic[E], metaclass=Meta"),
        ] {
            assert!(!collected(&variant));
        }
    }
}
