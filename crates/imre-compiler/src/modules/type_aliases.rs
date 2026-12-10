//! Import-time type expressions have no observable runtime object in this
//! subset: their names may annotate values, or call a sealed NewType constructor.

use super::*;

pub(super) fn type_statement(stmt: &ast::Stmt) -> bool {
    matches!(stmt, ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_))
        || matches!(stmt, ast::Stmt::Assign(assign) if matches!(assign.targets.as_slice(), [ast::Expr::Name(_)]))
}

/// Refuse dynamic subscriptions and unbound names: module-level aliases
/// really evaluate in Python and may raise before the next statement.
pub(super) fn static_type(modules: &[SourceModule], module: ModuleId, value: &ast::Expr) -> bool {
    match value {
        ast::Expr::Name(n) if !modules[module].bindings.contains_key(n.id.as_str()) => {
            matches!(
                n.id.as_str(),
                "str"
                    | "object"
                    | "bytes"
                    | "bytearray"
                    | "memoryview"
                    | "bool"
                    | "int"
                    | "float"
                    | "complex"
                    | "list"
                    | "dict"
                    | "set"
                    | "frozenset"
                    | "tuple"
                    | "type"
            )
        }
        ast::Expr::Name(_) | ast::Expr::Attribute(_) => {
            let binding = resolve_binding(modules, module, value);
            type_form(binding) || declared_class(modules, binding)
        }
        ast::Expr::Tuple(t) => t.elts.iter().all(|v| static_type(modules, module, v)),
        ast::Expr::NoneLiteral(_) | ast::Expr::EllipsisLiteral(_) | ast::Expr::StringLiteral(_) => {
            true
        }
        // The parameter list of `Callable[[T, ...], R]`.
        ast::Expr::List(list) => list.elts.iter().all(|v| static_type(modules, module, v)),
        // `X | Y` of two types. A string operand raises TypeError in Python, and so
        // does `None | None`: only a type or an alias gives the operator its meaning.
        ast::Expr::BinOp(union) if union.op == ast::Operator::BitOr => {
            let operand = |side: &ast::Expr| {
                !matches!(
                    side,
                    ast::Expr::StringLiteral(_)
                        | ast::Expr::EllipsisLiteral(_)
                        | ast::Expr::Tuple(_)
                        | ast::Expr::List(_)
                ) && static_type(modules, module, side)
            };
            operand(&union.left)
                && operand(&union.right)
                && !(union.left.is_none_literal_expr() && union.right.is_none_literal_expr())
        }
        ast::Expr::Subscript(s) => {
            let builtin = s.value.as_name_expr().is_some_and(|n| {
                matches!(
                    n.id.as_str(),
                    "tuple" | "list" | "set" | "frozenset" | "dict" | "type"
                ) && !modules[module].bindings.contains_key(n.id.as_str())
            });
            let receiver = resolve_binding(modules, module, &s.value);
            if receiver == Some(Binding::Intrinsic(Intrinsic::Literal)) {
                return literal_arguments(&s.slice);
            }
            (builtin || type_form(receiver)) && static_type(modules, module, &s.slice)
        }
        _ => false,
    }
}

/// A typing special form, an abstract collection class or an alias: a name whose
/// subscription or union builds a type and runs no code of the program.
fn type_form(binding: Option<Binding>) -> bool {
    match binding {
        Some(Binding::TypeAlias(..)) => true,
        Some(Binding::Intrinsic(intrinsic)) => {
            matches!(
                intrinsic,
                Intrinsic::BinaryIO
                    | Intrinsic::TextIO
                    | Intrinsic::TYPING_IO
                    | Intrinsic::Iterable
                    | Intrinsic::Iterator
                    | Intrinsic::TYPING_SEQUENCE
                    | Intrinsic::NominalClass("collections.abc.Sequence")
                    | Intrinsic::Mapping
                    | Intrinsic::TYPING_MAPPING
                    | Intrinsic::AbstractSet
                    | Intrinsic::ObjectRuntimeExport("collections.abc.Collection")
                    | Intrinsic::Literal
                    | Intrinsic::Union
                    | Intrinsic::Optional
                    | Intrinsic::Callable
                    | Intrinsic::Any
            ) || crate::frontend::typing_generic(binding).is_some()
        }
        _ => false,
    }
}

/// A class of the program. Its statement has run when the alias is evaluated: the
/// loader binds a module's names in source order.
fn declared_class(modules: &[SourceModule], binding: Option<Binding>) -> bool {
    matches!(binding, Some(Binding::Definition(def))
        if matches!(
            modules[def.module].parsed.syntax().body[def.statement],
            ast::Stmt::ClassDef(_)
        ))
}

/// `Literal[...]` takes constants, which are never names to resolve.
fn literal_arguments(slice: &ast::Expr) -> bool {
    let constant = |value: &ast::Expr| match value {
        ast::Expr::StringLiteral(_)
        | ast::Expr::BytesLiteral(_)
        | ast::Expr::BooleanLiteral(_)
        | ast::Expr::NoneLiteral(_) => true,
        ast::Expr::NumberLiteral(number) => number.value.is_int(),
        ast::Expr::UnaryOp(sign) => {
            sign.op == ast::UnaryOp::USub
                && matches!(&*sign.operand, ast::Expr::NumberLiteral(n) if n.value.is_int())
        }
        _ => false,
    };
    match slice {
        ast::Expr::Tuple(values) => !values.is_empty() && values.elts.iter().all(constant),
        value => constant(value),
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
        stmt: &ast::Stmt,
    ) -> Result<bool, String> {
        if let ast::Stmt::AnnAssign(declared) = stmt {
            return self.explicit_alias(module, declared);
        }
        let ast::Stmt::Assign(assign) = stmt else {
            return Ok(false);
        };
        let [ast::Expr::Name(name)] = assign.targets.as_slice() else {
            return Ok(false);
        };
        // A fixed class has one definition. Public aliases such as
        // selectors.DefaultSelector must construct that very same class.
        if matches!(&*assign.value, ast::Expr::Name(_))
            && let Some(binding @ Binding::Definition(def)) =
                resolve_binding(&self.modules, module, &assign.value)
            && matches!(
                &self.modules[def.module].parsed.syntax().body[def.statement],
                ast::Stmt::ClassDef(_)
            )
        {
            self.bind(module, name.id.as_str(), binding, name)?;
            return Ok(true);
        }
        // A second name for an alias is that alias.
        if matches!(&*assign.value, ast::Expr::Name(_) | ast::Expr::Attribute(_))
            && let Some(binding @ Binding::TypeAlias(..)) =
                resolve_binding(&self.modules, module, &assign.value)
        {
            self.bind(module, name.id.as_str(), binding, name)?;
            return Ok(true);
        }
        let alias = match &*assign.value {
            ast::Expr::Call(call)
                if resolve_binding(&self.modules, module, &call.func)
                    == Some(Binding::Intrinsic(Intrinsic::NewType)) =>
            {
                let [ast::Expr::StringLiteral(label), value] = call.arguments.args.as_ref() else {
                    return Ok(false);
                };
                if !call.arguments.keywords.is_empty()
                    || label.value.to_str() != name.id.as_str()
                    || !matches!(value, ast::Expr::Name(_))
                    || !static_type(&self.modules, module, value)
                {
                    return Ok(false);
                }
                TypeAlias::NewType(value.clone())
            }
            value @ ast::Expr::Subscript(_) if static_type(&self.modules, module, value) => {
                TypeAlias::Expression(value.clone())
            }
            // `|` also combines sets, flags and integers: the checker says which
            // module-level `X | Y` is a union of types.
            value @ ast::Expr::BinOp(_)
                if static_type(&self.modules, module, value)
                    && self.session.is_type_form_value(module, value) =>
            {
                TypeAlias::Expression(value.clone())
            }
            _ => return Ok(false),
        };
        let binding = self.add_alias(module, alias);
        self.bind(module, name.id.as_str(), binding, name)?;
        Ok(true)
    }

    /// `Name: TypeAlias = value` declares an alias whatever the value's form: a class,
    /// a typing form, or a quoted type that is never evaluated.
    fn explicit_alias(
        &mut self,
        module: ModuleId,
        declared: &ast::StmtAnnAssign,
    ) -> Result<bool, String> {
        let (ast::Expr::Name(name), Some(value)) = (&*declared.target, declared.value.as_deref())
        else {
            return Ok(false);
        };
        // The spelling selects the few candidates; the checker confirms the form.
        let spelled = match &*declared.annotation {
            ast::Expr::Name(marker) => marker.id.as_str() == "TypeAlias",
            ast::Expr::Attribute(marker) => marker.attr.as_str() == "TypeAlias",
            _ => false,
        };
        if !spelled
            || !self.session.is_special_form(
                module,
                &declared.annotation,
                ty_python_semantic::types::SpecialFormType::TypeAlias,
            )
            || !static_type(&self.modules, module, value)
            || value.is_none_literal_expr()
            || value.is_ellipsis_literal_expr()
            || value.is_tuple_expr()
            || value.is_list_expr()
        {
            return Ok(false);
        }
        let binding = self.add_alias(module, TypeAlias::Expression(value.clone()));
        self.bind(module, name.id.as_str(), binding, name)?;
        Ok(true)
    }
}
