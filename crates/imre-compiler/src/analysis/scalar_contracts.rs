//! Exact scalar contracts and return values of simple functions.

use super::{ScalarMatch, Session, concrete_scalar};
use ruff_db::diagnostic::{Annotation, Diagnostic, Span};
use ruff_db::files::File;
use ruff_python_ast::helpers::Truthiness;
use ruff_python_ast::{Expr, Stmt, StmtFunctionDef};
use ruff_text_size::{Ranged, TextRange};
use ty_python_semantic::{HasType, SemanticModel, types::Type};

pub(super) fn type_declaration(file: File, annotation: &Expr, label: &'static str) -> Annotation {
    Annotation::secondary(Span::from(file).with_range(annotation.range())).message(label)
}

/// These statements cannot run application code or modify another module's namespace.
fn passive(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::FunctionDef(f) => passive_declaration(f),
        Stmt::ClassDef(class) => {
            class.arguments.is_none()
                && class.type_params.is_none()
                && class.decorator_list.is_empty()
                && after_docstring(&class.body).iter().all(inert_declaration)
        }
        Stmt::Assign(a) => {
            a.targets.iter().all(Expr::is_name_expr) && crate::modules::inert_literal(&a.value)
        }
        Stmt::Expr(e) => e.value.is_literal_expr(),
        Stmt::If(guard) => {
            guard.test.is_literal_expr()
                && guard.elif_else_clauses.is_empty()
                && matches!(
                    Truthiness::from_expr(&guard.test, |_| false),
                    Truthiness::Falsey | Truthiness::False | Truthiness::None
                )
        }
        Stmt::Pass(_) => true,
        _ => false,
    }
}

pub(crate) fn inert_declaration(statement: &Stmt) -> bool {
    matches!(
        statement,
        Stmt::FunctionDef(_) | Stmt::Pass(_) | Stmt::Expr(_)
    ) && passive(statement)
}

fn passive_declaration(function: &StmtFunctionDef) -> bool {
    function.decorator_list.is_empty()
        && function.type_params.is_none()
        && function
            .parameters
            .iter_non_variadic_params()
            .all(|p| p.default.as_deref().is_none_or(Expr::is_literal_expr))
}

/// Resolve the first return using the operands available to this caller. An empty
/// result denotes an implicit or bare return. An open operand ends the proof.
pub(super) fn passive_function_return<T>(
    function: &StmtFunctionDef,
    operand: impl Fn(&Expr) -> Option<T>,
) -> Option<Option<(TextRange, T)>> {
    if !passive_declaration(function) {
        return None;
    }
    let mut first_return = None;
    for statement in &function.body {
        match statement {
            Stmt::Return(ret) => {
                let value = match &ret.value {
                    Some(value) => Some((value.range(), operand(value)?)),
                    None => None,
                };
                first_return.get_or_insert(value);
            }
            Stmt::Pass(_) | Stmt::Expr(_) | Stmt::If(_) if passive(statement) => {}
            _ => return None,
        }
    }
    Some(first_return.flatten())
}

fn after_docstring(body: &[Stmt]) -> &[Stmt] {
    let skip = body
        .first()
        .is_some_and(ruff_python_ast::helpers::is_docstring_stmt);
    &body[usize::from(skip)..]
}

impl Session {
    /// Preserve explicitly written scalar arms when ty simplifies a subtype union
    /// such as `int | bool` to `int`.
    pub(super) fn written_scalar_union_accepts<'db>(
        model: &SemanticModel<'db>,
        annotation: &Expr,
        actual: Type<'db>,
    ) -> bool {
        if let Some(Type::TypeAlias(alias)) = annotation.inferred_type(model) {
            // Reject cyclic aliases before following their written union arms.
            if super::annotation_type(model.db(), model, annotation).is_none() {
                return false;
            }
            return super::with_alias_value(
                model.db(),
                &model.program_environment(),
                alias,
                |_, alias_model, value, _| {
                    Self::written_scalar_union_accepts(alias_model, value, actual)
                },
            )
            .unwrap_or(false);
        }
        // PEP 613 and ordinary assignment aliases do not produce a
        // TypeAlias object. Resolve a single declaration in its own
        // lexical scope. Never infer a union from the simplified type
        // alone: an annotation of float also admits int in ty.
        let db = model.db();
        let binding = match annotation {
            Expr::Name(name) => super::resolved_name_definition(
                model,
                name,
                super::ImportAliasResolution::ResolveAliases,
            ),
            Expr::Attribute(attr)
                if !matches!(attr.value.inferred_type(model), Some(Type::Union(_))) =>
            {
                use ty_python_semantic::types::ide_support::ResolvedDefinition;
                match ty_python_semantic::definitions_for_attribute(model, attr).as_slice() {
                    [ResolvedDefinition::Definition(def)] => Some(*def),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(definition) = binding {
            use ty_python_core::definition::DefinitionKind;
            let parsed = ruff_db::parsed::parsed_module(db, definition.python_file(db)).load(db);
            let value = match definition.kind(db) {
                DefinitionKind::Assignment(a)
                    if a.unpack().is_none() && a.target(&parsed).is_name_expr() =>
                {
                    Some(a.value(&parsed))
                }
                DefinitionKind::AnnotatedAssignment(a) if a.target(&parsed).is_name_expr() => {
                    a.value(&parsed)
                }
                _ => None,
            };
            if let Some(value) = value {
                let origin = SemanticModel::new(db, definition.program_file(db));
                return Self::explicit_scalar_arm(&origin, value, actual);
            }
        }
        Self::explicit_scalar_arm(model, annotation, actual)
    }

    fn explicit_scalar_arm<'db>(
        model: &SemanticModel<'db>,
        annotation: &Expr,
        actual: Type<'db>,
    ) -> bool {
        use ruff_python_ast::Operator;
        use ty_python_semantic::types::{KnownClass, SpecialFormType};
        let db = model.db();
        let env = model.program_environment();
        let Some(actual) = Self::scalar_layout(db, &env, actual, ScalarMatch::Assignable) else {
            return false;
        };
        let mut pending = vec![annotation];
        while let Some(arm) = pending.pop() {
            match arm {
                Expr::BinOp(part) if part.op == Operator::BitOr => {
                    pending.extend([part.left.as_ref(), part.right.as_ref()]);
                }
                Expr::Subscript(part)
                    if part.value.inferred_type(model)
                        == Some(Type::SpecialForm(SpecialFormType::Union)) =>
                {
                    match part.slice.as_ref() {
                        Expr::Tuple(members) => pending.extend(members.elts.iter()),
                        member => pending.push(member),
                    }
                }
                _ if std::ptr::eq(arm, annotation) => return false,
                _ => {
                    let Some(ty) = super::annotation_type(db, model, arm) else {
                        continue;
                    };
                    if Self::scalar_layout(db, &env, ty, ScalarMatch::Exact) == Some(actual) {
                        return true;
                    }
                    // Evaluated operators see class objects instead of instances.
                    // Compare the resolved class definition, never the spelling.
                    if ty.is_class_literal() {
                        let class = match actual {
                            crate::ir::Type::Bool => KnownClass::Bool,
                            crate::ir::Type::Int => KnownClass::Int,
                            _ => continue,
                        };
                        if let Some(definition) = ty.definition(db, &env)
                            && class.to_instance(db, &env).definition(db, &env) == Some(definition)
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// Match the fixed call convention for a float used only to compare with zero.
    pub(super) fn sign_argument<'db>(
        model: &SemanticModel<'db>,
        function: &StmtFunctionDef,
        parameter: &str,
        expected: Type<'db>,
        actual: Type<'db>,
    ) -> bool {
        let db = model.db();
        let env = model.program_environment();
        Self::scalar_layout(db, &env, expected, ScalarMatch::Exact) == Some(crate::ir::Type::Float)
            && Self::scalar_layout(db, &env, actual, ScalarMatch::Assignable)
                == Some(crate::ir::Type::Int)
            && crate::frontend::only_compares_zero(&function.body, parameter)
    }

    /// A selected call can check an evaluated scalar against its written parameter.
    /// Dormant source and widened annotations retain the semantic checker's assignability.
    pub(super) fn scalar_contract_error<'db>(
        model: &SemanticModel<'db>,
        expected: Type<'db>,
        operand: &impl Ranged,
        actual: Type<'db>,
        evaluated: impl FnOnce() -> bool,
    ) -> Option<Diagnostic> {
        let db = model.db();
        let env = model.program_environment();
        if !concrete_scalar(db, &env, expected) {
            return None;
        }
        let layout = Self::scalar_layout(db, &env, actual, ScalarMatch::Assignable);
        let expected = if actual.is_assignable_to(db, &env, expected) {
            let parameter = Self::scalar_layout(db, &env, expected, ScalarMatch::Exact)?;
            if layout? == parameter || !evaluated() {
                return None;
            }
            parameter.to_string()
        } else {
            expected.display(db, &env).to_string()
        };
        let actual = layout.map_or_else(|| actual.display(db, &env).to_string(), |t| t.to_string());
        Some(crate::frontend::phase::exact_type(
            Span::from(model.file()).with_range(operand.range()),
            expected,
            actual,
        ))
    }
}
