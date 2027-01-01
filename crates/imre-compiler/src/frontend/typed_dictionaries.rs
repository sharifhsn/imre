//! Native storage for fixed-key TypedDict annotations. A field read must
//! still probe the table, including when a total=False key is absent.
use super::*;
use crate::types::DictionaryFields;

pub(super) fn annotation(
    graph: &SourceGraph,
    module: ModuleId,
    class: ast::StmtClassDef<'_>,
    classes: &Classes,
    types: &Types,
    depth: usize,
) -> StdResult<Type, Report> {
    let source = &graph.modules[module];
    let total = !class.arguments().as_ref().is_some_and(|args| {
        args.keywords()
            .iter()
            .any(|kw| matches!(kw.value().classify(), ast::ExprKind::BooleanLiteral(flag) if !flag.value()))
    });
    let mut entries = Vec::new();
    for stmt in class.body() {
        let ast::StmtKind::AnnAssign(field) = stmt.classify() else {
            continue;
        };
        let key = field
            .target()
            .as_name_expr()
            .expect("checked TypedDict field");
        let ty = annotation_with_aliases(
            field.annotation(),
            graph,
            (module, &source.source),
            classes,
            types,
            None,
            depth + 1,
        )?;
        if !matches!(ty, Type::Str | Type::Int | Type::Bool)
            && !matches!(types.var_tuple_element(ty), Some(Type::Str | Type::Int))
        {
            return Err(source.diagnostic(&field, "unsupported TypedDict field type"));
        }
        entries.push((key.id().to_string(), ty));
    }
    types
        .typed_dict(class.name().to_string(), total, entries)
        .ok_or_else(|| {
            source.diagnostic(
                &class,
                "TypedDict fields require a common checked storage layout",
            )
        })
}

pub(super) fn field(fields: &DictionaryFields, index: ast::Expr<'_>) -> Option<Type> {
    let ast::ExprKind::StringLiteral(text) = index.classify() else {
        return None;
    };
    fields.member(text.value().to_str())
}

impl Checker<'_> {
    pub(super) fn checked_dictionary_field(
        &self,
        fields: &DictionaryFields,
        index: ast::Expr<'_>,
    ) -> Result<Type, String> {
        field(fields, index).ok_or_else(|| {
            error(
                self.source,
                &index,
                "a TypedDict index must be a literal declared field name",
            )
        })
    }

    pub(super) fn typed_display(
        &mut self,
        dict: ast::ExprDict<'_>,
        ty: Type,
        fields: &DictionaryFields,
    ) -> Result<Expr, String> {
        let mut filled = HashSet::new();
        let mut entries = Vec::with_capacity(dict.items().len());
        for item in dict.items() {
            let key = item.key.as_ref().ok_or_else(|| {
                error(
                    self.source,
                    &dict,
                    "TypedDict construction cannot expand a dynamic mapping",
                )
            })?;
            let member = self.checked_dictionary_field(fields, *key)?;
            let ast::ExprKind::StringLiteral(text) = key.classify() else {
                unreachable!()
            };
            filled.insert(text.value().to_str());
            let key = self.expr_expected(*key, Type::Str)?;
            let value = self.expr_expected(item.value, member)?;
            let value = self.coerce(value, fields.storage, &item.value)?;
            entries.push(ir::DictEntry {
                key: Some(key),
                value,
            });
        }
        if fields.total && filled.len() != fields.entries.len() {
            return Err(error(
                self.source,
                &dict,
                "missing required TypedDict field",
            ));
        }
        Ok(Expr {
            ty,
            kind: ExprKind::Dict(entries),
        })
    }
}
