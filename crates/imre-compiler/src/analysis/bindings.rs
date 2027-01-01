//! Resolve native operands in their lexical scope.
use super::*;
use ruff_db::files::FileRange;
use ty_python_core::definition::{Definition, DefinitionKind, DefinitionState};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum ModuleMember {
    Data,
    Method,
}

impl Session {
    pub(crate) fn class_declaration(&self, id: crate::modules::DefinitionId) -> FileRange {
        let file = self.files[id.module];
        let parsed = self.parsed(file);
        let class = parsed
            .suite()
            .at(id.statement)
            .as_class_def_stmt()
            .expect("source class declaration");
        FileRange::new(file, class.name().range())
    }

    pub(crate) fn positional_contract(
        &self,
        interface: &str,
        function: ruff_python_ast::StmtFunctionDef<'_>,
        types: &crate::types::Types,
    ) -> Option<Vec<crate::ir::Type>> {
        let db = &self.db;
        let source = &function.parameters();
        let positional = source.iter_positionals();
        if positional.clone().all(|p| p.annotation().is_some()) {
            return None;
        }
        let file = ruff_db::files::vendored_path_to_file(db, interface).ok()?;
        let definition = self.final_module_binding(file, function.name().as_str())?;
        let DefinitionKind::Function(declaration) = definition.kind(db) else {
            return None;
        };
        let parsed = self.parsed(file);
        let stub = &declaration.node(&parsed).parameters();
        if source
            .iter_positionals()
            .take_while(|p| p.is_positional_only())
            .count()
            != stub
                .iter_positionals()
                .take_while(|p| p.is_positional_only())
                .count()
            || source.iter_positional_or_keyword().count()
                != stub.iter_positional_or_keyword().count()
        {
            return None;
        }
        let model = SemanticModel::new(db, db.program_file(file));
        positional
            .zip(stub.iter_positionals())
            .map(|(parameter, declared)| {
                if parameter.name().as_str() != declared.name().as_str() {
                    return None;
                }
                Self::contract_layout(&model, &declared.annotation()?, types)
            })
            .collect()
    }

    fn contract_layout(
        model: &SemanticModel<'_>,
        expression: &Expr<'_>,
        types: &crate::types::Types,
    ) -> Option<crate::ir::Type> {
        use ty_python_semantic::types::Type;

        let db = model.db();
        let ty = annotation_type(db, model, *expression)?;
        let nested = |expr: Expr| Self::contract_layout(model, &expr, types).ok_or(());
        match (ty, expression.classify()) {
            (Type::Callable(_), ruff_python_ast::ExprKind::Subscript(subscript)) => {
                crate::frontend::callable_annotation(types, subscript.slice(), nested, |_| ()).ok()
            }
            (Type::Union(_), ruff_python_ast::ExprKind::BinOp(union))
                if union.op() == ruff_python_ast::Operator::BitOr =>
            {
                let members = crate::frontend::union_arms(union)
                    .map(nested)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                types.union(&members)
            }
            _ => Self::scalar_layout(db, &model.program_environment(), ty, ScalarMatch::Exact),
        }
    }

    pub(super) fn final_module_binding(&self, file: File, name: &str) -> Option<Definition<'_>> {
        let mut defs = bindings(&self.db, file, name);
        let def = defs.next()?.definition()?;
        (defs.next().is_none() && def.file(&self.db) == file).then_some(def)
    }

    /// A fresh module can already have this attribute. A from-import
    /// must find it before consulting the filesystem for a child module.
    pub(crate) fn initial_module_member(&self, module: usize, name: &str) -> Option<ModuleMember> {
        use ty_python_core::scope::NodeWithScopeRef;
        use ty_python_semantic::types::{KnownClass, ProgramEnvironment};

        if !name.starts_with("__") {
            return None;
        }
        if name == "__conditional_annotations__"
            || ruff_python_stdlib::builtins::python_magic_globals(crate::PYTHON_VERSION.minor)
                .any(|n| n == name)
        {
            return Some(ModuleMember::Data);
        }

        let db = &self.db;
        let env = ProgramEnvironment::from_file(db.program_file(self.files[module]));
        for class in [KnownClass::ModuleType, KnownClass::Object] {
            let Some(def) = class
                .to_instance(db, &env)
                .definition(db, &env)
                .and_then(|d| d.definition())
            else {
                // Missing builtin declarations cannot prove absence.
                return Some(ModuleMember::Data);
            };
            let DefinitionKind::Class(class) = def.kind(db) else {
                return Some(ModuleMember::Data);
            };
            let parsed = self.parsed(def.file(db));
            let index = ty_python_core::semantic_index(db, def.program_file(db));
            let scope = index.node_scope(NodeWithScopeRef::Class(class.node(&parsed)));
            let Some(id) = index.place_table(scope).symbol_id(name) else {
                continue;
            };
            let method = name_lookup::stores_to(db, index, scope, id).any(|kind| {
                let DefinitionKind::Function(f) = kind else { return false };
                f.node(&parsed).decorator_list().iter().all(|d| {
                    matches!(d.expression().classify(),ruff_python_ast::ExprKind::Name(n) if matches!(n.id(), "classmethod" | "staticmethod"))
                })
            });
            return Some(if method {
                ModuleMember::Method
            } else {
                ModuleMember::Data
            });
        }
        None
    }

    /// The initializer selects the object when every binding at normal exit is an import.
    pub(crate) fn imports_module_member(&self, module: usize, name: &str) -> bool {
        let mut reaching = bindings(&self.db, self.files[module], name).peekable();
        reaching.peek().is_some()
            && reaching.all(|state| {
                state.is_defined_and(|definition| {
                    matches!(
                        definition.kind(&self.db),
                        DefinitionKind::Import(_) | DefinitionKind::ImportFrom(_)
                    )
                })
            })
    }
}

fn bindings<'db>(
    db: &'db dyn Db,
    file: File,
    name: &str,
) -> impl Iterator<Item = DefinitionState<'db>> + 'db {
    let index = ty_python_core::semantic_index(db, db.program_file(file));
    let scope = FileScopeId::global();
    index
        .place_table(scope)
        .symbol_id(name)
        .into_iter()
        .flat_map(move |symbol| {
            index
                .use_def_map(db, scope)
                .end_of_scope_symbol_bindings(symbol)
                .map(|b| b.binding)
        })
}

pub(super) fn binding_at_use<'db>(
    db: &'db dyn Db,
    file: File,
    expression: &Expr<'_>,
) -> Option<Definition<'db>> {
    let index = ty_python_core::semantic_index(db, db.program_file(file));
    let scope = index.try_expression_scope_id(expression)?;
    let use_id = index.try_expression_use_id(*expression)?;
    let mut definitions = index.use_def_map(db, scope).bindings_at_use(use_id);
    let first = definitions.next()?.binding.definition()?;
    definitions.next().is_none().then_some(first)
}

/// Follow the sole assignments that reach this use of the operand.
pub(super) fn assigned_value<'a>(
    db: &dyn Db,
    file: File,
    parsed: &'a ParsedModuleRef,
    mut value: Expr<'a>,
    follow: impl Fn(Expr<'a>) -> bool,
) -> Option<Expr<'a>> {
    let mut seen = std::collections::HashSet::new();
    while follow(value)
        && let Some(def) = binding_at_use(db, file, &value)
        && let DefinitionKind::Assignment(assignment) = def.kind(db)
    {
        if !seen.insert(def) || assignment.unpack().is_some() {
            return None;
        }
        value = assignment.value(parsed);
    }
    Some(value)
}

impl Session {
    /// Return the string literal from the single assignment reaching this read.
    pub(crate) fn bound_string_literal(
        &self,
        module: usize,
        name: &Expr,
    ) -> Option<crate::syntax::Expression> {
        let id = name.as_name_expr()?.id();
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let scope = index.try_expression_scope_id(name)?;
        let table = index.place_table(scope);
        let symbol = table.symbol(table.symbol_id(id)?);
        if !symbol.is_local() || symbol.is_reassigned() {
            return None;
        }
        let def = binding_at_use(&self.db, file, name)?;
        let parsed = self.parsed(file);
        let value = match def.kind(&self.db) {
            DefinitionKind::Assignment(a) if a.unpack().is_none() => a.value(&parsed),
            DefinitionKind::AnnotatedAssignment(a) => a.value(&parsed)?,
            _ => return None,
        };
        value.is_string_literal_expr().then(|| {
            let id = ty_python_core::ast_node_ref::AstNodeRef::from_view(&parsed, value);
            crate::syntax::Syntax::Parsed(parsed.clone(), id)
        })
    }

    pub(super) fn parameter_read(
        &self,
        owner: File,
        parsed: &ParsedModuleRef,
        value: &Expr,
    ) -> Option<TextRange> {
        value.as_name_expr()?;
        let kind = self.file_binding(owner, *value)?.kind(&self.db);
        matches!(
            kind,
            DefinitionKind::Parameter(_) | DefinitionKind::LambdaParameter(_)
        )
        .then(|| kind.target_range(parsed))
    }
}
