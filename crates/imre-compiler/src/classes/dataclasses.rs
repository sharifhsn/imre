//! Recognizes sealed dataclass declarations and synthesizes ordinary structural initializers.

use std::collections::HashSet;

use ruff_python_ast as ast;
use ruff_text_size::Ranged;

use super::{Field, FieldType};
use crate::frontend::phase::Report;
use crate::modules::{Binding, DefinitionId, Intrinsic, SourceGraph, SourceModule};
use crate::syntax::{self, Expression, Syntax};

#[derive(Clone, Copy)]
pub(crate) struct DataclassOptions {
    pub(crate) value_struct: bool,
    pub(crate) init: bool,
    pub(crate) eq: bool,
    pub(crate) repr: bool,
    pub(crate) frozen: bool,
    pub(crate) kw_only: bool,
    pub(crate) slots: bool,
}

#[derive(Clone)]
pub(crate) enum FieldDefault {
    Scalar(Expression),
    Factory(ContainerFactory),
    Record {
        target: DefinitionId,
        lambda: Option<Syntax<ast::kind::ExprLambda>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContainerFactory {
    Counter,
    List,
    Dict,
    Set,
}

/// Decorator identity follows imports and re-exports, never the spelling of an alias.
pub(crate) fn options(
    graph: &SourceGraph,
    module_id: usize,
    node: ast::StmtClassDef<'_>,
) -> Result<Option<DataclassOptions>, String> {
    let module = &graph.modules[module_id];
    let Some([decorator]) = node.decorator_list().as_array() else {
        return Err(module.error(&node, "class decorators cannot be stacked"));
    };
    let (target, arguments) = match decorator.expression().classify() {
        ast::ExprKind::Call(call) => (call.func(), Some(call.arguments())),
        _ => (decorator.expression(), None),
    };
    let value_struct = module.value_structs.contains(&node.start());
    if value_struct && arguments.is_some() {
        return Err(module.error(&decorator, "use bare @imre.struct without options"));
    }
    if !value_struct
        && graph.resolve(module_id, target) != Some(Binding::Intrinsic(Intrinsic::Dataclass))
    {
        return Ok(None);
    }
    let mut options = DataclassOptions {
        value_struct,
        init: true,
        eq: true,
        repr: true,
        frozen: value_struct,
        kw_only: false,
        slots: value_struct,
    };
    if let Some(arguments) = arguments {
        if !arguments.args().is_empty() {
            return Err(module.error(
                &arguments,
                "dataclass decorator options must be keyword arguments",
            ));
        }
        let mut names = HashSet::new();
        for keyword in arguments.keywords() {
            let name = keyword_name(module, keyword, &mut names)?;
            let value = boolean(module, keyword.value())?;
            match name {
                "init" => options.init = value,
                "eq" => options.eq = value,
                "repr" => options.repr = value,
                "frozen" => options.frozen = value,
                "kw_only" => options.kw_only = value,
                // Every Imre record already has a fixed layout. These options
                // do not opt into dynamic attributes or runtime pattern metadata.
                "slots" => options.slots = value,
                "match_args" => {}
                "order" | "unsafe_hash" | "weakref_slot" if !value => {}
                _ => {
                    return Err(
                        module.error(&keyword, &format!("unsupported dataclass option {name:?}"))
                    );
                }
            }
        }
    }
    Ok(Some(options))
}

/// Mutable defaults are constructed per call; a declaration never owns a shared container.
pub(super) fn field(
    graph: &SourceGraph,
    module_id: usize,
    node: ast::StmtAnnAssign<'_>,
    name: &str,
    options: Option<&DataclassOptions>,
    class_names: &HashSet<String>,
) -> Result<Field, Report> {
    let module = &graph.modules[module_id];
    let mut field = Field {
        module: module_id,
        name: name.to_owned(),
        ty: FieldType::capture(module, node.annotation()),
        default: None,
        weak_proxy: false,
        kw_only: options.is_some_and(|options| options.kw_only),
        repr: true,
        compare: true,
    };
    let Some(value) = node.value() else {
        return Ok(field);
    };
    let default = |expr: ast::Expr<'_>| -> Result<FieldDefault, String> {
        if options.is_some()
            && expr.is_name_expr()
            && !shadowed(expr, class_names)
            && let Some(number) = graph.captured_integer(module_id, expr)
        {
            return Ok(FieldDefault::Scalar(number));
        }
        scalar(module, expr)?;
        Ok(FieldDefault::Scalar(Expression::capture(module, expr)))
    };
    if let ast::ExprKind::Call(call) = value.classify()
        && graph.resolve(module_id, call.func())
            == Some(Binding::Intrinsic(Intrinsic::DATACLASS_FIELD))
        && !shadowed(call.func(), class_names)
    {
        if !call.arguments().args().is_empty() {
            return Err(
                module.diagnostic(&call, "dataclass field options must be keyword arguments")
            );
        }
        let mut names = HashSet::new();
        for keyword in call.arguments().keywords() {
            let name = keyword_name(module, keyword, &mut names)?;
            match name {
                "default" => {
                    if field.default.is_some() {
                        return Err(module.diagnostic(
                            &keyword,
                            "field cannot specify both default and default_factory",
                        ));
                    }
                    field.default = Some(default(keyword.value())?);
                }
                "default_factory" => {
                    if field.default.is_some() {
                        return Err(module.diagnostic(
                            &keyword,
                            "field cannot specify both default and default_factory",
                        ));
                    }
                    field.default = Some(factory(graph, module_id, keyword.value(), class_names)?);
                }
                "kw_only" => field.kw_only = boolean(module, keyword.value())?,
                "repr" => field.repr = boolean(module, keyword.value())?,
                "compare" => field.compare = boolean(module, keyword.value())?,
                "init" if boolean(module, keyword.value())? => {}
                "hash" if matches!(keyword.value().classify(), ast::ExprKind::NoneLiteral(_)) => {}
                _ => {
                    return Err(module.diagnostic(
                        &keyword,
                        &format!("unsupported dataclass field option {name:?}"),
                    ));
                }
            }
        }
    } else {
        field.default = Some(default(value)?);
    }
    Ok(field)
}

fn keyword_name<'a>(
    module: &SourceModule,
    keyword: ast::Keyword<'a>,
    names: &mut HashSet<&'a str>,
) -> Result<&'a str, String> {
    let name = keyword
        .arg()
        .as_ref()
        .ok_or_else(|| module.error(&keyword, "dataclass option expansion is unsupported"))?
        .as_str();
    if !names.insert(name) {
        return Err(module.error(&keyword, &format!("duplicate dataclass option {name:?}")));
    }
    Ok(name)
}

fn boolean(module: &SourceModule, value: ast::Expr<'_>) -> Result<bool, String> {
    if let ast::ExprKind::BooleanLiteral(value) = value.classify() {
        Ok(value.value())
    } else {
        Err(module.error(&value, "dataclass flags require literal True or False"))
    }
}

/// Class-body assignments can shadow imported decorators and container builtins.
fn shadowed(expression: ast::Expr<'_>, names: &HashSet<String>) -> bool {
    match expression.classify() {
        ast::ExprKind::Name(name) => names.contains(name.id()),
        ast::ExprKind::Attribute(attribute) => shadowed(attribute.value(), names),
        _ => false,
    }
}

fn factory(
    graph: &SourceGraph,
    module_id: usize,
    value: ast::Expr<'_>,
    class_names: &HashSet<String>,
) -> Result<FieldDefault, Report> {
    let constructor = if let ast::ExprKind::Lambda(lambda) = value.classify()
        && lambda
            .parameters()
            .as_ref()
            .is_none_or(|params| params.is_empty())
        && let ast::ExprKind::Call(call) = lambda.body().classify()
        && call.arguments().is_empty()
    {
        Some(call.func())
    } else {
        (!shadowed(value, class_names)).then_some(value)
    };
    if let Some(constructor) = constructor
        && let Some(Binding::Definition(id)) = graph.resolve(module_id, constructor)
        && matches!(
            graph.modules[id.module]
                .parsed
                .syntax()
                .body()
                .at(id.statement)
                .classify(),
            ast::StmtKind::ClassDef(_)
        )
    {
        if id.module == module_id
            && !matches!(value.classify(), ast::ExprKind::Lambda(_))
            && graph.modules[id.module]
                .parsed
                .syntax()
                .body()
                .at(id.statement)
                .start()
                >= value.start()
        {
            return Err(graph.modules[module_id]
                .diagnostic(&value, "a direct default factory must already be defined"));
        }
        return Ok(FieldDefault::Record {
            target: id,
            lambda: value
                .as_lambda_expr()
                .map(|node| Syntax::capture(&graph.modules[module_id], node)),
        });
    }
    if !shadowed(value, class_names)
        && graph.resolve(module_id, value) == Some(Binding::Intrinsic(Intrinsic::Counter))
    {
        return Ok(FieldDefault::Factory(ContainerFactory::Counter));
    }
    if graph.resolve(module_id, value).is_none()
        && !shadowed(value, class_names)
        && let ast::ExprKind::Name(name) = value.classify()
    {
        match name.id() {
            "list" => return Ok(FieldDefault::Factory(ContainerFactory::List)),
            "dict" => return Ok(FieldDefault::Factory(ContainerFactory::Dict)),
            "set" => return Ok(FieldDefault::Factory(ContainerFactory::Set)),
            _ => {}
        }
    }
    Err(graph.modules[module_id].diagnostic(
        &value,
        "default_factory requires a supported container or a zero-argument record constructor",
    ))
}

/// Validate even defaults hidden behind an explicit initializer; later type
/// checking verifies that the literal exactly matches the declared field type.
fn scalar(module: &SourceModule, value: ast::Expr<'_>) -> Result<(), String> {
    let valid = match value.classify() {
        ast::ExprKind::NumberLiteral(value) => {
            matches!(value.value(), ast::Number::Int(_) | ast::Number::Float(_))
        }
        ast::ExprKind::BooleanLiteral(_)
        | ast::ExprKind::StringLiteral(_)
        | ast::ExprKind::BytesLiteral(_)
        | ast::ExprKind::NoneLiteral(_) => true,
        ast::ExprKind::UnaryOp(value)
            if matches!(value.op(), ast::UnaryOp::UAdd | ast::UnaryOp::USub) =>
        {
            matches!(value.operand().classify(), ast::ExprKind::NumberLiteral(value) if matches!(value.value(), ast::Number::Int(_) | ast::Number::Float(_)))
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(module.error(&value, "dataclass defaults must be scalar literals; use field(default_factory=list, dict, or set) for fresh containers"))
    }
}

/// Synthesized nodes retain declaration ranges so ordinary checker diagnostics
/// always point into the user's file. Keyword-only parameters move after all
/// positional parameters without changing field initialization order.
pub(super) fn initializer(
    module: &SourceModule,
    node: ast::StmtClassDef<'_>,
    fields: &[Field],
) -> Result<super::ClassMethod, String> {
    let range = node.range();
    // Match dataclasses' collision avoidance for a user field named self.
    let receiver = if fields.iter().any(|field| field.name == "self") {
        "__dataclass_self__"
    } else {
        "self"
    };
    let mut b = ast::Builder::for_rewrite();
    let receiver_name = syntax::ident(&mut b, range, receiver);
    let mut parameters = Vec::with_capacity(fields.len() + 1);
    parameters.push(b.add(ast::build::Parameter {
        range,
        kind: ast::ParameterKind::PositionalOrKeyword,
        name: receiver_name,
        annotation: None,
        default: None,
    }));
    let mut keyword_only = Vec::new();
    let mut statements = Vec::with_capacity(fields.len());
    let mut default_seen = false;
    for field in fields {
        let FieldType::Annotation(annotation) = &field.ty else {
            return Err(module.error(&node, "dataclass fields require an explicit annotation"));
        };
        if !field.kw_only {
            if default_seen && field.default.is_none() {
                return Err(module.error(
                    &field.ty,
                    "a required positional dataclass field cannot follow a field with a default",
                ));
            }
            default_seen |= field.default.is_some();
        }
        let range = field.ty.range();
        let name = syntax::ident(&mut b, range, &field.name);
        let annotation = Some(b.copy_node(annotation.node()));
        // Factories become fresh-container defaults in the closed signature.
        let default = match &field.default {
            Some(FieldDefault::Scalar(value)) => Some(b.copy_node(value.node())),
            _ => None,
        };
        let kind = if field.kw_only {
            ast::ParameterKind::KeywordOnly
        } else {
            ast::ParameterKind::PositionalOrKeyword
        };
        let parameter = b.add(ast::build::Parameter {
            range,
            kind,
            name,
            annotation,
            default,
        });
        if field.kw_only {
            keyword_only.push(parameter);
        } else {
            parameters.push(parameter);
        }
        let value = syntax::load(&mut b, range, receiver);
        let attr = syntax::ident(&mut b, range, &field.name);
        let target = b
            .add(ast::build::ExprAttribute {
                range,
                value,
                attr,
                ctx: ast::ExprContext::Store,
            })
            .into();
        let value = syntax::load(&mut b, range, &field.name);
        statements.push(syntax::assign(&mut b, range, target, value));
    }
    let items = b.list(parameters.into_iter().chain(keyword_only));
    let parameters = b.add(ast::build::Parameters { range, items });
    let name = syntax::ident(&mut b, range, "__init__");
    let returns = Some(b.add(ast::build::ExprNoneLiteral { range }).into());
    let body = b.list(statements);
    let root = b.add(ast::build::StmtFunctionDef {
        range,
        is_async: false,
        decorator_list: Default::default(),
        name,
        type_params: None,
        parameters,
        returns,
        body,
    });
    Ok(super::ClassMethod {
        name: ast::name::Name::new("__init__"),
        function: Syntax::finish(b, root),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classes::{Classes, MethodKind};

    #[test]
    fn imported_decorator_aliases_preserve_keyword_only_and_factory_contracts() {
        let source = r#"from dataclasses import dataclass as record, field as member
@record(slots=True, kw_only=True)
class Item:
    title: str
    count: int = member(default=3, kw_only=False)
    values: list[int] = member(default_factory=list, repr=False, compare=False)
"#;
        let graph = SourceGraph::single(source).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let class = &classes.definitions[0];
        assert!(class.generated_initializer);
        assert_eq!(class.fields[0].name, "title");
        assert_eq!(class.fields[1].name, "count");
        assert!(matches!(
            class.fields[2].default,
            Some(FieldDefault::Factory(ContainerFactory::List))
        ));
        assert!(!class.fields[2].repr);
        assert!(!class.fields[2].compare);
        let parameters = &class.methods[class.initializer.unwrap()]
            .node()
            .parameters();
        assert_eq!(parameters.iter_positional_or_keyword().count(), 2);
        assert_eq!(
            parameters
                .iter_positional_or_keyword()
                .nth(1)
                .unwrap()
                .name()
                .as_str(),
            "count"
        );
        assert_eq!(
            parameters
                .iter_keyword_only()
                .next()
                .unwrap()
                .name()
                .as_str(),
            "title"
        );
        assert_eq!(
            parameters
                .iter_keyword_only()
                .nth(1)
                .unwrap()
                .name()
                .as_str(),
            "values"
        );
    }

    #[test]
    fn generated_initializer_can_bind_a_field_named_self() {
        let graph = SourceGraph::single(
            "from dataclasses import dataclass\n@dataclass\nclass Item:\n    self: int\n",
        )
        .unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let class = &classes.definitions[0];
        let parameters = &class.methods[class.initializer.unwrap()]
            .node()
            .parameters();
        assert_eq!(
            parameters
                .iter_positional_or_keyword()
                .next()
                .unwrap()
                .name()
                .as_str(),
            "__dataclass_self__"
        );
        assert_eq!(
            parameters
                .iter_positional_or_keyword()
                .nth(1)
                .unwrap()
                .name()
                .as_str(),
            "self"
        );
    }

    #[test]
    fn parenthesized_annotations_do_not_silently_become_dataclass_fields() {
        let graph = SourceGraph::single(
            "from dataclasses import dataclass\n@dataclass\nclass Item:\n    (value): int = 3\n",
        )
        .unwrap();
        let error = Classes::collect(&graph).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("unparenthesized name annotation"),
            "{error}"
        );
    }

    #[test]
    fn descriptors_are_classified_without_erasing_source_decorators() {
        let source = r#"from dataclasses import dataclass
@dataclass
class Item:
    value: int
    @property
    def doubled(self) -> int:
        return self.value * 2
    @classmethod
    def make(cls, value: int):
        return cls(value)
    @staticmethod
    def identity(value: int) -> int:
        return value
"#;
        let graph = SourceGraph::single(source).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let class = &classes.definitions[0];
        assert_eq!(
            class.method_kinds,
            [
                MethodKind::Property,
                MethodKind::Class,
                MethodKind::Static,
                MethodKind::Instance,
            ]
        );
        assert_eq!(class.methods[0].node().decorator_list().len(), 1);
    }
}
