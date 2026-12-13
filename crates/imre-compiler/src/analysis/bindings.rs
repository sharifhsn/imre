//! Resolve native operands in their lexical scope.
use super::*;
use ruff_db::files::FileRange;
use ty_python_core::definition::{Definition, DefinitionKind, DefinitionState};

impl Session {
    pub(crate) fn class_declaration(&self, id: crate::modules::DefinitionId) -> FileRange {
        let file = self.files[id.module];
        let parsed = self.parsed(file);
        let class = parsed.suite()[id.statement]
            .as_class_def_stmt()
            .expect("source class declaration");
        FileRange::new(file, class.name.range())
    }

    pub(crate) fn positional_contract(
        &self,
        interface: &str,
        function: &ruff_python_ast::StmtFunctionDef,
        types: &crate::types::Types,
    ) -> Option<Vec<crate::ir::Type>> {
        let db = &self.db;
        let source = &function.parameters;
        let positional = source.posonlyargs.iter().chain(&source.args);
        if positional.clone().all(|p| p.annotation().is_some()) {
            return None;
        }
        let file = ruff_db::files::vendored_path_to_file(db, interface).ok()?;
        let definition = self.final_module_binding(file, function.name.as_str())?;
        let DefinitionKind::Function(declaration) = definition.kind(db) else {
            return None;
        };
        let parsed = self.parsed(file);
        let stub = &declaration.node(&parsed).parameters;
        if source.posonlyargs.len() != stub.posonlyargs.len()
            || source.args.len() != stub.args.len()
        {
            return None;
        }
        let model = SemanticModel::new(db, db.program_file(file));
        positional
            .zip(stub.posonlyargs.iter().chain(&stub.args))
            .map(|(parameter, declared)| {
                if parameter.name().as_str() != declared.name().as_str() {
                    return None;
                }
                Self::contract_layout(&model, declared.annotation()?, types)
            })
            .collect()
    }

    fn contract_layout(
        model: &SemanticModel<'_>,
        expression: &Expr,
        types: &crate::types::Types,
    ) -> Option<crate::ir::Type> {
        use ty_python_semantic::types::Type;

        let db = model.db();
        let ty = annotation_type(db, model, expression)?;
        let nested = |expr: &Expr| Self::contract_layout(model, expr, types).ok_or(());
        match (ty, expression) {
            (Type::Callable(_), Expr::Subscript(subscript)) => {
                crate::frontend::callable_annotation(types, &subscript.slice, nested, |_| ()).ok()
            }
            (Type::Union(_), Expr::BinOp(union))
                if union.op == ruff_python_ast::Operator::BitOr =>
            {
                crate::frontend::union_annotation(types, union, nested, || ()).ok()
            }
            _ => Self::scalar_layout(db, &model.program_environment(), ty, ScalarMatch::Exact),
        }
    }

    pub(super) fn final_module_binding(&self, file: File, name: &str) -> Option<Definition<'_>> {
        let mut defs = bindings(&self.db, file, name);
        let def = defs.next()?.definition()?;
        (defs.next().is_none() && def.file(&self.db) == file).then_some(def)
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
    expression: &Expr,
) -> Option<Definition<'db>> {
    let index = ty_python_core::semantic_index(db, db.program_file(file));
    let scope = index.try_expression_scope_id(expression)?;
    let use_id = index.try_expression_use_id(expression.into())?;
    let mut definitions = index.use_def_map(db, scope).bindings_at_use(use_id);
    let first = definitions.next()?.binding.definition()?;
    definitions.next().is_none().then_some(first)
}

/// Follow the sole assignments that reach this use of the operand.
pub(super) fn assigned_value<'a>(
    db: &dyn Db,
    file: File,
    parsed: &'a ParsedModuleRef,
    mut value: &'a Expr,
    follow: impl Fn(&Expr) -> bool,
) -> Option<&'a Expr> {
    let mut seen = std::collections::HashSet::new();
    while follow(value)
        && let Some(def) = binding_at_use(db, file, value)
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
    pub(crate) fn bound_string_literal(&self, module: usize, name: &Expr) -> Option<Expr> {
        let id = name.as_name_expr()?.id.as_str();
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let scope = index.try_expression_scope_id(name)?;
        let table = index.place_table(scope);
        let symbol = table.symbol(table.symbol_id(id)?);
        if !symbol.is_local() || symbol.is_reassigned() {
            return None;
        }
        let def = binding_at_use(&self.db, file, name)?;
        let DefinitionKind::Assignment(assignment) = def.kind(&self.db) else {
            return None;
        };
        let parsed = self.parsed(file);
        let value = assignment.value(&parsed);
        (assignment.unpack().is_none() && value.is_string_literal_expr()).then(|| value.clone())
    }

    pub(super) fn parameter_read(
        &self,
        owner: File,
        parsed: &ParsedModuleRef,
        value: &Expr,
    ) -> Option<TextRange> {
        value.as_name_expr()?;
        let kind = self.file_binding(owner, value)?.kind(&self.db);
        matches!(
            kind,
            DefinitionKind::Parameter(_) | DefinitionKind::LambdaParameter(_)
        )
        .then(|| kind.target_range(parsed))
    }
}
