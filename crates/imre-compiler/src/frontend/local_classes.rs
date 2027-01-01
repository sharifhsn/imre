//! Name inspection for unconditional local classes whose creation runs no user code.
use super::*;
use std::collections::BTreeMap;

pub(super) type Attributes = BTreeMap<String, Option<bool>>;
pub(super) struct Binding {
    pub(super) site: TextRange,
    pub(super) value: Option<LocalClass>,
}
pub(super) struct LocalClass {
    pub(super) name: String,
    pub(super) qualname: String,
    pub(super) attributes: Attributes,
    pub(super) base: Option<usize>,
    pub(super) abstract_methods: HashSet<String>,
}

/// Recover the lexical owner from source even when an inherited method is called on a subclass.
fn qualified_name(body: ast::Suite<'_>, site: TextRange) -> Option<String> {
    for stmt in body {
        if !stmt.range().contains_range(site) {
            continue;
        }
        return match stmt.classify() {
            ast::StmtKind::ClassDef(c) if c.range() == site => Some(c.name().to_string()),
            ast::StmtKind::ClassDef(c) => {
                Some(format!("{}.{}", c.name(), qualified_name(c.body(), site)?))
            }
            ast::StmtKind::FunctionDef(f) => Some(format!(
                "{}.<locals>.{}",
                f.name(),
                qualified_name(f.body(), site)?
            )),
            _ => None,
        };
    }
    None
}

impl Checker<'_> {
    pub(super) fn local_class(&self, value: ast::Expr<'_>) -> Result<Option<&LocalClass>, String> {
        let Some(binding) = value
            .as_name_expr()
            .and_then(|n| self.local_classes.get(n.id()))
        else {
            return Ok(None);
        };
        binding.value.as_ref().map(Some).ok_or_else(|| {
            error(
                self.source,
                &value,
                "local class is referenced before its definition",
            )
        })
    }

    pub(super) fn runtime_module_name(&self, module: ModuleId) -> &str {
        if module == self.graph.entry {
            "__main__"
        } else {
            &self.graph.modules[module].name
        }
    }

    /// Record method bindings without calling them. Eager defaults, decorators,
    /// arbitrary bases and executable class statements must not be silently elided.
    pub(super) fn define_local_class(&mut self, node: ast::StmtClassDef<'_>) -> Result<(), String> {
        if crate::classes::defines_pickle_reducer(node, false) {
            return Err(self.unsupported_builtin("pickle reducers", &node));
        }
        for base in node.arguments().iter().flat_map(|args| args.args()) {
            if self.graph.session.is_known_class(
                self.module,
                base,
                ty_python_semantic::types::KnownClass::Str,
            ) {
                return Err(self
                    .unsupported_builtin("str subclasses", &base)
                    .classify(Kind::UnsupportedRepresentation));
            }
            if self
                .graph
                .session
                .is_collections_storage_base(self.module, base)
            {
                return Err(self.unsupported_builtin("collections storage subclasses", &base));
            }
        }
        if let Some(base) = node
            .arguments()
            .iter()
            .flat_map(|args| args.args())
            .find(|base| {
                matches!(
                    self.resolve(*base),
                    Some(crate::modules::Binding::Intrinsic(Intrinsic::Named(
                        "contextlib.ContextDecorator"
                    )))
                ) && self.graph.session.is_stdlib_class(
                    self.module,
                    *base,
                    "contextlib",
                    "ContextDecorator",
                )
            })
        {
            return Err(self.unsupported_builtin("contextlib.ContextDecorator", &base));
        }
        if node.type_params().is_some() {
            return Err(error(
                self.source,
                &node,
                "generic classes need a concrete specialization. Declare a class with concrete field types",
            ));
        }
        let name = node.name().as_str();
        for decorator in node.decorator_list() {
            if let Some(crate::modules::Binding::Intrinsic(Intrinsic::Named(name))) =
                self.resolve(decorator.expression())
            {
                return Err(self.unsupported_builtin(name, &decorator));
            }
        }
        if !self
            .local_classes
            .get(name)
            .is_some_and(|b| b.site == node.range() && b.value.is_none())
        {
            return Err(error(
                self.source,
                &node,
                "local class declarations must appear directly in the enclosing function's suite",
            ));
        }
        if !node.decorator_list().is_empty()
            || node
                .arguments()
                .as_ref()
                .is_some_and(|a| !a.keywords().is_empty() || a.args().len() > 1)
        {
            let failure = error(
                self.source,
                &node,
                "local class metadata requires one fixed base and no decorators, metaclass or type parameters",
            );
            let module = &self.graph.modules[self.module];
            if module.value_structs.contains(&node.start()) {
                return Err(failure.classify(Kind::UnsupportedRepresentation));
            }
            if !node.decorator_list().is_empty()
                && node.arguments().iter().all(|args| args.is_empty())
                && node.decorator_list().iter().all(|decorator| {
                    let value = &decorator.expression();
                    value
                        .as_name_expr()
                        .and_then(|name| self.names.get(name.id()))
                        .is_some_and(|&slot| self.locals[slot] == Type::Unrepresented)
                        && self.graph.session.reads_parameter(self.module, *value)
                })
            {
                let failure = failure.classify(Kind::UnsupportedRepresentation);
                if !self.missing_operation(&failure) {
                    return Err(failure);
                }
                // A decorated class binds the decorator's result in this scope.
                self.local_classes.remove(name);
                let slot = self.declare(name, Type::Unrepresented, &node.name())?;
                self.assigned_value(slot, &Expr::unrepresented());
                return Ok(());
            }
            return Err(failure);
        }
        let mut fixed_base = None;
        let mut abstract_methods = HashSet::new();
        let mut attributes =
            if let Some(base) = node.arguments().as_ref().and_then(|a| a.args().first()) {
                if let Some(parent) = self.local_class(base)? {
                    fixed_base = parent.base;
                    abstract_methods.clone_from(&parent.abstract_methods);
                    parent.attributes.clone()
                } else if self.unshadowed_builtin(base, "int") {
                    inspect::INT_ATTRIBUTES
                        .iter()
                        .map(|&(name, callable)| (name.to_owned(), Some(callable)))
                        .collect()
                } else if let Some(id) = self.class_reference(base)
                    && let class = &self.classes.declarations.definitions[id]
                    && let module = &self.graph.modules[class.definition.module]
                    && ((matches!(class.name.as_str(), "TestSuite" | "TestCase")
                        && module.is_bundled("unittest"))
                        || (class.abc && !class.abstract_methods.is_empty()))
                {
                    fixed_base = Some(id);
                    if !class.abstract_methods.is_empty() {
                        abstract_methods.clone_from(&class.abstract_methods);
                    }
                    self.fixed_class_attributes(id)
                } else {
                    if matches!(
                        self.resolve(base),
                        Some(crate::modules::Binding::Intrinsic(Intrinsic::PICKLER))
                    ) {
                        return Err(self.unsupported_builtin("pickle.Pickler", &base));
                    }
                    if let Some(crate::modules::Binding::Intrinsic(intrinsic)) = self.resolve(base)
                        && let Some(name) = intrinsic.scoped_class_base()
                    {
                        return Err(self.unsupported_builtin(name, &base));
                    }
                    if self.graph.session.is_known_class(
                        self.module,
                        base,
                        ty_python_semantic::types::KnownClass::Super,
                    ) {
                        return Err(self.unsupported_builtin("super subclasses", &base));
                    }
                    if self.graph.is_protocol_base(self.module, base) {
                        return Err(self.unsupported_builtin("typing.Protocol", &base));
                    }
                    let python_subclasses = match self.resolve(base) {
                        Some(crate::modules::Binding::Intrinsic(kind))
                            if kind.is_subclassable_calendar() =>
                        {
                            Some("calendar subclasses")
                        }
                        Some(crate::modules::Binding::Definition(parent)) => {
                            self.graph.modules[parent.module].python_subclasses()
                        }
                        _ => None,
                    };
                    if let Some(name) = python_subclasses {
                        return Err(self.unsupported_builtin(name, &base));
                    }
                    return Err(error(
                        self.source,
                        &base,
                        "local class base requires supported native class metadata",
                    ));
                }
            } else {
                Attributes::new()
            };
        for stmt in node.body() {
            match stmt.classify() {
                ast::StmtKind::Pass(_) => {}
                ast::StmtKind::Expr(e)
                    if matches!(e.value().classify(), ast::ExprKind::StringLiteral(_)) => {}
                ast::StmtKind::FunctionDef(f)
                    if f.decorator_list().is_empty()
                        && f.type_params().is_none()
                        && (!f.name().starts_with("__")
                            || matches!(f.name().as_str(), "__enter__" | "__exit__"))
                        && f.parameters()
                            .iter_non_variadic()
                            .all(|p| p.default().is_none()) =>
                {
                    abstract_methods.remove(f.name().as_str());
                    attributes.insert(f.name().to_string(), Some(true));
                }
                ast::StmtKind::Assign(a)
                    if let Some([ast::ExprKind::Name(n)]) = a
                        .targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                        && ((matches!(n.id(), "__enter__" | "__exit__")
                            && matches!(a.value().classify(), ast::ExprKind::NoneLiteral(_)))
                            || (n.id() == "__slots__"
                                && matches!(a.value().classify(), ast::ExprKind::Tuple(t) if t.elts().is_empty()))) =>
                {
                    abstract_methods.remove(n.id());
                    attributes.insert(n.id().to_string(), Some(false));
                }
                ast::StmtKind::Assign(a)
                    if let Some([ast::ExprKind::Name(n)]) = a
                        .targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                        && !n.id().starts_with("__")
                        && matches!(
                            a.value().classify(),
                            ast::ExprKind::StringLiteral(_)
                                | ast::ExprKind::NumberLiteral(_)
                                | ast::ExprKind::BooleanLiteral(_)
                                | ast::ExprKind::NoneLiteral(_)
                        ) =>
                {
                    abstract_methods.remove(n.id());
                    attributes.insert(n.id().to_string(), Some(false));
                }
                _ => {
                    return Err(error(
                        self.source,
                        &stmt,
                        "local class body requires plain methods without defaults or inert class attributes",
                    ));
                }
            }
        }
        let qualname = qualified_name(
            self.graph.modules[self.module].parsed.syntax().body(),
            node.range(),
        )
        .ok_or_else(|| {
            error(
                self.source,
                &node,
                "cannot determine the lexical name of this local class",
            )
        })?;
        self.local_classes.get_mut(name).unwrap().value = Some(LocalClass {
            name: name.to_owned(),
            qualname,
            attributes,
            base: fixed_base,
            abstract_methods,
        });
        Ok(())
    }
}
