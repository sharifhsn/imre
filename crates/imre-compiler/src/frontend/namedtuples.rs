//! Immutable tuple layouts from collections.namedtuple and typing.NamedTuple.

use super::*;
use crate::types::{CACHE_INFO, NamedTuple, TupleOrigin};
use std::rc::Rc;

pub(super) fn collect(graph: &SourceGraph, types: &Types) -> std::result::Result<(), Report> {
    for (module_id, module) in graph.modules.iter().enumerate() {
        for (index, statement) in module.parsed.syntax().body.iter().enumerate() {
            let definition = DefinitionId {
                module: module_id,
                statement: index,
            };
            if !graph.includes(definition) {
                continue;
            }
            let ast::Stmt::Assign(assign) = statement else {
                continue;
            };
            let ast::Expr::Call(call) = &*assign.value else {
                continue;
            };
            if graph.resolve(module_id, &call.func)
                != Some(Binding::Intrinsic(Intrinsic::NamedTuple))
            {
                continue;
            }
            let fail = |message| module.diagnostic(call, message);
            let [ast::Expr::StringLiteral(name), names] = call.arguments.args.as_ref() else {
                return Err(fail(
                    "namedtuple requires a literal type name and field names",
                ));
            };
            if !call.arguments.keywords.is_empty() {
                let error = fail(
                    "these namedtuple options are unsupported. Use a positional name and field list",
                );
                return Err(error.classified(Kind::UnsupportedRepresentation));
            }
            let name = name.value.to_string();
            let fields: Vec<String> = if let ast::Expr::StringLiteral(value) = names {
                value
                    .value
                    .to_str()
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|field| !field.is_empty())
                    .map(str::to_owned)
                    .collect()
            } else if let Some(elements) = pattern_elements(names) {
                elements
                    .iter()
                    .map(|item| match item {
                        ast::Expr::StringLiteral(field) => Ok(field.value.to_string()),
                        _ => Err(fail("namedtuple field names must be literal strings")),
                    })
                    .collect::<std::result::Result<_, _>>()?
            } else {
                return Err(fail(
                    "namedtuple field names require a literal string, list, or tuple",
                ));
            };
            let mut seen = HashSet::new();
            if !ruff_python_stdlib::identifiers::is_identifier(&name)
                || fields.iter().any(|field| {
                    !ruff_python_stdlib::identifiers::is_identifier(field)
                        || field.starts_with('_')
                        || !seen.insert(field)
                })
            {
                return Err(fail("invalid or repeated namedtuple name or field"));
            }
            types.declare_namedtuple(definition, NamedTuple { name, fields });
        }
    }
    Ok(())
}

/// The native tokenizer has one fixed record type in both token modes.
/// The two positions are independent immutable pairs of integers.
pub(super) fn tokenizer_fields(types: &Types) -> Vec<Type> {
    let position = types.tuple(vec![Type::Int, Type::Int]);
    vec![Type::Int, Type::Str, position, position, Type::Str]
}

/// Prove the row source before using a terminal, unmodified _make input
/// as layout evidence. Neither the class name nor the field names carry
/// any type information. The expression checker validates the arguments.
pub(super) fn tokenizer_row_owner(
    graph: &SourceGraph,
    module: ModuleId,
    function: &ast::StmtFunctionDef,
) -> Option<DefinitionId> {
    if function.is_async || !function.decorator_list.is_empty() {
        return None;
    }
    let body = match function.body.as_slice() {
        [ast::Stmt::Expr(doc), tail @ ..] if doc.value.is_string_literal_expr() => tail,
        stmts => stmts,
    };
    let (last, prefix) = body.split_last()?;
    let loop_ = match last {
        ast::Stmt::For(f) => f,
        ast::Stmt::Try(t) if !t.is_star && t.orelse.is_empty() && t.finalbody.is_empty() => {
            let [ast::Stmt::For(f)] = t.body.as_slice() else {
                return None;
            };
            f
        }
        _ => return None,
    };
    if loop_.is_async || !loop_.orelse.is_empty() {
        return None;
    }
    let [ast::Stmt::Expr(stmt)] = loop_.body.as_slice() else {
        return None;
    };
    let call = stmt
        .value
        .as_yield_expr()?
        .value
        .as_deref()?
        .as_call_expr()?;
    let attr = call.func.as_attribute_expr()?;
    let [ast::Expr::Name(item)] = call.arguments.args.as_slice() else {
        return None;
    };
    if !call.arguments.keywords.is_empty()
        || attr.attr.as_str() != "_make"
        || item.id != loop_.target.as_name_expr()?.id
    {
        return None;
    }
    let Binding::Definition(owner) = graph.resolve(module, &attr.value)? else {
        return None;
    };
    let source = |expr: &ast::Expr| {
        let Some(c) = expr.as_call_expr() else {
            return false;
        };
        graph.resolve(module, &c.func)
            == Some(Binding::Intrinsic(Intrinsic::Declaration(
                "_tokenize.TokenizerIter",
            )))
            && matches!(c.arguments.args.as_ref(), [arg] if !arg.is_starred_expr())
            && c.arguments
                .keywords
                .iter()
                .all(|kw| matches!(kw.arg.as_deref(), Some("encoding" | "extra_tokens")))
    };
    let binds = |stmt: &ast::Stmt| {
        matches!(stmt, ast::Stmt::Assign(a)
            if matches!(a.targets.as_slice(), [ast::Expr::Name(n)]
                if loop_.iter.as_name_expr().is_some_and(|i| i.id == n.id))
                && source(&a.value))
    };
    let fixed = match prefix {
        [] => source(&loop_.iter),
        [ast::Stmt::If(test)] => {
            matches!(test.body.as_slice(), [yes] if binds(yes))
                && matches!(test.elif_else_clauses.as_slice(), [other]
                    if other.test.is_none() && matches!(other.body.as_slice(), [no] if binds(no)))
        }
        [stmt] => binds(stmt),
        _ => false,
    };
    fixed.then_some(owner)
}

/// Literal constructors and resolved row producers must agree on one
/// field layout. Never select an answer from import order.
fn inline_layout(
    graph: &SourceGraph,
    def: DefinitionId,
    width: usize,
    types: &Types,
) -> StdResult<Vec<Type>, Report> {
    fn field(types: &Types, expr: &ast::Expr) -> Option<Type> {
        match expr {
            ast::Expr::StringLiteral(_) => Some(Type::Str),
            ast::Expr::NumberLiteral(n) if matches!(n.value, ast::Number::Int(_)) => {
                Some(Type::Int)
            }
            ast::Expr::BooleanLiteral(_) => Some(Type::Bool),
            ast::Expr::Tuple(t) => Some(
                types.tuple(
                    t.elts
                        .iter()
                        .map(|v| field(types, v))
                        .collect::<Option<Vec<_>>>()?,
                ),
            ),
            _ => None,
        }
    }
    let owner = Some(Binding::Definition(def));
    let mut layout = None;
    let mut first = None;
    for (caller, module) in graph.modules.iter().enumerate() {
        for (statement, node) in module.parsed.syntax().body.iter().enumerate() {
            let Some(([ast::Expr::Name(_)], ast::Expr::Call(call))) =
                imre_ast::assignment_parts(node)
            else {
                continue;
            };
            if !call.arguments.keywords.is_empty()
                || (caller == def.module && statement <= def.statement)
                || module.type_guards.binary_search(&statement).is_ok()
                || graph.unused_global(DefinitionId {
                    module: caller,
                    statement,
                })
            {
                continue;
            }
            let args = call.arguments.args.as_slice();
            let spread = match (&*call.func, args) {
                (ast::Expr::Attribute(attr), [raw])
                    if attr.attr.as_str() == "_make"
                        && graph.resolve(caller, &attr.value) == owner =>
                {
                    Some(raw)
                }
                (func, [ast::Expr::Starred(star)]) if graph.resolve(caller, func) == owner => {
                    Some(&*star.value)
                }
                (func, _) if graph.resolve(caller, func) == owner => None,
                _ => continue,
            };
            let items = if let Some(raw) = spread {
                let value = graph.earlier_initializer(caller, raw).unwrap_or(raw);
                let ast::Expr::Tuple(tuple) = value else {
                    continue;
                };
                tuple.elts.as_slice()
            } else {
                args
            };
            if items.len() != width {
                continue;
            }
            let Some(fields) = items
                .iter()
                .map(|e| field(types, e))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            if layout.as_ref().is_some_and(|old| *old != fields) {
                let first: DefinitionId = first.unwrap();
                let previous = &graph.modules[first.module];
                let other = &previous.parsed.syntax().body[first.statement];
                let (primary, site, secondary) = if previous.path > module.path {
                    (previous, other, module)
                } else {
                    (module, node, previous)
                };
                return Err(primary.diagnostic(
                    site,
                    &format!(
                        "conflicting inline namedtuple layouts, other constructor in {}",
                        secondary.path.display()
                    ),
                ));
            }
            layout = Some(fields);
            first = Some(DefinitionId {
                module: caller,
                statement,
            });
        }
    }
    if width == 5 {
        let module = &graph.modules[def.module];
        for (statement, node) in module
            .parsed
            .suite()
            .iter()
            .enumerate()
            .skip(def.statement + 1)
        {
            if let ast::Stmt::FunctionDef(function) = node
                && graph.includes(DefinitionId {
                    module: def.module,
                    statement,
                })
                && module.type_guards.binary_search(&statement).is_err()
                && tokenizer_row_owner(graph, def.module, function) == Some(def)
            {
                let fields = tokenizer_fields(types);
                if layout.as_ref().is_some_and(|other| *other != fields) {
                    return Err(module.diagnostic(
                        node,
                        "conflicting inline namedtuple layouts for tokenizer rows",
                    ));
                }
                layout = Some(fields);
            }
        }
    }
    layout.ok_or_else(|| {
        let module = &graph.modules[def.module];
        module.diagnostic(
            &module.parsed.syntax().body[def.statement],
            "inline namedtuple requires a fixed module-level constructor layout",
        )
    })
}

/// Bind sealed method owners to ordinary immutable tuple layouts.
pub(super) fn typed_layouts(
    graph: &SourceGraph,
    classes: &mut Classes,
    types: &Types,
) -> StdResult<(), Report> {
    for (id, record) in classes.definitions.iter().enumerate() {
        if record
            .bases
            .iter()
            .any(|base| classes.tuples.contains_key(base))
        {
            return Err(graph.modules[record.definition.module].diagnostic(
                record.node.as_ref(),
                "NamedTuple subclasses are unsupported",
            ));
        }
        if !classes.tuples.contains_key(&id) {
            continue;
        }
        let def = record.definition;
        let module = &graph.modules[def.module];
        let class = module.parsed.syntax().body[def.statement]
            .as_class_def_stmt()
            .unwrap();
        if let Some(fields) = crate::classes::inline_namedtuple(graph, def.module, class) {
            let width = fields.len();
            let layout = inline_layout(graph, def, width, types)?;
            types.declare_namedtuple(
                def,
                NamedTuple {
                    name: record.name.clone(),
                    fields,
                },
            );
            classes.tuples.insert(
                id,
                crate::classes::TupleLayout {
                    ty: types.namedtuple_layout(TupleOrigin::Declaration(def), layout),
                    defaults: vec![None; width],
                },
            );
            continue;
        }
        if !class.decorator_list.is_empty() {
            return Err(module.diagnostic(class, "decorated NamedTuple layouts are unsupported"));
        }
        let mut fields = Vec::new();
        let mut layout = Vec::new();
        let mut seen = HashSet::new();
        let mut defaults = Vec::new();
        let mut checked = HashSet::new();
        for stmt in &class.body {
            let field = match stmt {
                ast::Stmt::AnnAssign(field) => field,
                ast::Stmt::FunctionDef(method)
                    if (!method.name.starts_with('_') || method.name.as_str() == "__str__")
                        && seen.insert(method.name.as_str()) =>
                {
                    continue;
                }
                ast::Stmt::Expr(e) if matches!(&*e.value, ast::Expr::StringLiteral(_)) => continue,
                ast::Stmt::Pass(_) => continue,
                _ => return Err(module.diagnostic(stmt, "unsupported NamedTuple member")),
            };
            let Some(name) = field.target.as_name_expr().filter(|_| field.simple) else {
                return Err(module.diagnostic(stmt, "NamedTuple fields require a bare name"));
            };
            if name.id.starts_with('_') || !seen.insert(name.id.as_str()) {
                return Err(module.diagnostic(stmt, "invalid or repeated NamedTuple field"));
            }
            let ty =
                annotation_in_class(&field.annotation, graph, def.module, classes, types, None)?;
            let mut pending = vec![ty];
            while let Some(nested) = pending.pop() {
                if matches!(nested, Type::Class(c) if classes.tuples.contains_key(&c)) {
                    return Err(module
                        .diagnostic(stmt, "NamedTuple fields require an already resolved layout"));
                }
                if checked.insert(nested) {
                    pending.extend(types.children(nested));
                }
            }
            let default = field
                .value
                .as_ref()
                .map(|expr| calls::scalar_default(expr, ty, types, &module.source))
                .transpose()?;
            if default.is_none() && defaults.last().is_some_and(Option::is_some) {
                return Err(module.diagnostic(stmt, "required NamedTuple field follows a default"));
            }
            fields.push(name.id.to_string());
            layout.push(ty);
            defaults.push(default);
        }
        types.declare_namedtuple(
            def,
            NamedTuple {
                name: record.name.clone(),
                fields,
            },
        );
        classes.tuples.insert(
            id,
            crate::classes::TupleLayout {
                ty: types.namedtuple_layout(TupleOrigin::Declaration(def), layout),
                defaults,
            },
        );
    }
    Ok(())
}

pub(super) fn annotation(
    graph: &SourceGraph,
    module: ModuleId,
    expression: &ast::Expr,
    types: &Types,
) -> Option<DefinitionId> {
    let Binding::Definition(definition) = graph.resolve_type(module, expression)? else {
        return None;
    };
    // Only untyped collections.namedtuple declarations need call-site inference.
    graph.modules[definition.module].parsed.syntax().body[definition.statement].as_assign_stmt()?;
    types.namedtuple(definition).map(|_| definition)
}

impl Checker<'_> {
    pub(super) fn tuple_class(&self, ty: Type) -> Option<usize> {
        let TupleOrigin::Declaration(def) = self.types.tuple_origin(ty)? else {
            return None;
        };
        self.classes.declarations.ids.get(&def).copied()
    }

    /// Resolve the same declaration for a namedtuple constructor and its class attributes.
    pub(super) fn namedtuple_factory(
        &self,
        binding: Option<Binding>,
    ) -> Option<(TupleOrigin, Rc<NamedTuple>)> {
        let origin = match binding? {
            Binding::Definition(id) => TupleOrigin::Declaration(id),
            Binding::Intrinsic(Intrinsic::CacheInfo) => CACHE_INFO,
            Binding::Intrinsic(Intrinsic::SplitResult { bytes: false }) => {
                crate::types::SPLIT_RESULT
            }
            Binding::Intrinsic(Intrinsic::SplitResult { bytes: true }) => {
                crate::types::SPLIT_RESULT_BYTES
            }
            _ => return None,
        };
        Some((origin, self.types.namedtuple_metadata(origin)?))
    }

    /// Use the generated Python method for both saved attributes and direct calls.
    pub(super) fn check_namedtuple_asdict(
        &self,
        attribute: &ast::ExprAttribute,
        receiver: Option<Type>,
    ) -> Result<(), String> {
        if attribute.attr.as_str() == "_asdict" {
            let declared = match receiver {
                Some(ty) => self.types.namedtuple_definition(ty).is_some(),
                None => matches!(
                    self.namedtuple_factory(self.resolve(&attribute.value)),
                    Some((TupleOrigin::Declaration(_), _))
                ),
            };
            if declared {
                return Err(self.unsupported_builtin("namedtuple._asdict", attribute));
            }
        }
        Ok(())
    }

    /// Read immutable attributes from a static namedtuple factory.
    pub(super) fn namedtuple_class_attribute(
        &self,
        attribute: &ast::ExprAttribute,
        declaration: &NamedTuple,
    ) -> Result<Expr, String> {
        self.check_namedtuple_asdict(attribute, None)?;
        match attribute.attr.as_str() {
            "_fields" | "__match_args__" => Ok(self.namedtuple_fields(declaration)),
            "__name__" => Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Str(declaration.name.clone()),
            }),
            _ => Err(error(
                self.source,
                attribute,
                "unsupported namedtuple class attribute",
            )),
        }
    }

    /// Evaluate an instance once before projecting a field or reading its metadata.
    pub(super) fn namedtuple_instance_attribute(
        &self,
        attribute: &ast::ExprAttribute,
        receiver: Expr,
        declaration: &NamedTuple,
    ) -> Result<Expr, String> {
        self.check_namedtuple_asdict(attribute, Some(receiver.ty))?;
        if attribute.attr.as_str() == "__match_args__"
            || (attribute.attr.as_str() == "_fields"
                && !matches!(
                    self.types.tuple_origin(receiver.ty),
                    Some(TupleOrigin::StructSequence(..) | TupleOrigin::StructTime(..))
                ))
        {
            let fields = self.namedtuple_fields(declaration);
            return Ok(Expr {
                ty: fields.ty,
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(receiver)],
                    clear: Vec::new(),
                    value: Box::new(fields),
                },
            });
        }
        let index = declaration
            .fields
            .iter()
            .position(|name| name == attribute.attr.as_str())
            .ok_or_else(|| error(self.source, attribute, "unknown namedtuple field"))?;
        Ok(Expr {
            ty: self.types.fields(receiver.ty).unwrap()[index],
            kind: ExprKind::Field(Box::new(receiver), index),
        })
    }

    fn namedtuple_fields(&self, declaration: &NamedTuple) -> Expr {
        let fields: Vec<_> = declaration
            .fields
            .iter()
            .map(|field| Expr {
                ty: Type::Str,
                kind: ExprKind::Str(field.clone()),
            })
            .collect();
        Expr {
            ty: self.types.tuple(vec![Type::Str; fields.len()]),
            kind: ExprKind::Tuple(fields),
        }
    }

    /// Build a new record, preserving each field's identity. Hold the
    /// input once even when all fields are replaced or the tuple is empty.
    fn namedtuple_fields_from(
        &mut self,
        scope: &mut calls::ArgumentScope,
        source: Expr,
        count: usize,
        call: &ast::ExprCall,
    ) -> Result<Vec<Option<Expr>>, String> {
        let Some(fields) = self.types.fields(source.ty) else {
            return Err(error(
                self.source,
                call,
                "namedtuple input requires a fixed tuple",
            ));
        };
        if fields.len() != count {
            return Err(error(
                self.source,
                call,
                "namedtuple input requires the exact field count",
            ));
        }
        let row = scope.hold(self, source);
        Ok(fields
            .into_iter()
            .enumerate()
            .map(|(index, ty)| {
                Some(Expr {
                    ty,
                    kind: ExprKind::Field(Box::new(row.clone()), index),
                })
            })
            .collect())
    }

    pub(super) fn namedtuple_make(
        &mut self,
        origin: TupleOrigin,
        declaration: &NamedTuple,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let [source] = call.arguments.args.as_ref() else {
            return Err(error(
                self.source,
                call,
                "namedtuple._make requires one tuple",
            ));
        };
        if !call.arguments.keywords.is_empty() || source.is_starred_expr() {
            return Err(error(
                self.source,
                call,
                "namedtuple._make requires one positional tuple",
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let source = self.expr(source)?;
        if !self.types.is_plain_tuple(source.ty) {
            return Err(error(
                self.source,
                call,
                "namedtuple._make requires a fixed plain tuple",
            ));
        }
        let fields =
            self.namedtuple_fields_from(&mut scope, source, declaration.fields.len(), call)?;
        self.finish_namedtuple(origin, call, scope, fields)
    }

    pub(super) fn namedtuple_replace(
        &mut self,
        origin: TupleOrigin,
        declaration: &NamedTuple,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let (scope, fields) = self.replacements(declaration, receiver, call)?;
        self.finish_namedtuple(origin, call, scope, fields)
    }

    pub(super) fn is_inline_tuple(&self, class: usize) -> bool {
        let def = self.classes.declarations.definitions[class].definition;
        self.graph.modules[def.module].parsed.syntax().body[def.statement]
            .as_class_def_stmt()
            .is_some_and(|node| matches!(node.bases(), [ast::Expr::Call(_)]))
    }

    /// Percent formatting consumes the positional fields directly. A changed
    /// field type can only live in this temporary argument tuple, never in a
    /// record that could invoke methods checked against the original layout.
    pub(super) fn replacement_arguments(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let declaration = self
            .types
            .tuple_metadata(receiver.ty)
            .ok_or_else(|| error(self.source, call, "expected a namedtuple receiver"))?;
        let (scope, fields) = self.replacements(&declaration, receiver, call)?;
        let values = fields
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| error(self.source, call, "expected complete namedtuple fields"))?;
        Ok(scope.finish(Expr {
            ty: self.types.tuple(values.iter().map(|v| v.ty).collect()),
            kind: ExprKind::Tuple(values),
        }))
    }

    fn replacements(
        &mut self,
        declaration: &NamedTuple,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<(calls::ArgumentScope, Vec<Option<Expr>>), String> {
        if !call.arguments.args.is_empty() {
            return Err(error(
                self.source,
                call,
                "namedtuple._replace requires keyword arguments",
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let mut fields =
            self.namedtuple_fields_from(&mut scope, receiver, declaration.fields.len(), call)?;
        let mut seen = HashSet::new();
        for keyword in &call.arguments.keywords {
            let index = keyword
                .arg
                .as_ref()
                .and_then(|name| {
                    declaration
                        .fields
                        .iter()
                        .position(|field| field == name.as_str())
                })
                .ok_or_else(|| {
                    error(self.source, keyword, "unknown namedtuple replacement field")
                })?;
            if !seen.insert(index) {
                return Err(error(
                    self.source,
                    keyword,
                    "duplicate namedtuple replacement field",
                ));
            }
            let value = self.expr(&keyword.value)?;
            fields[index] = Some(scope.hold(self, value));
        }
        Ok((scope, fields))
    }

    pub(super) fn namedtuple_call(
        &mut self,
        origin: TupleOrigin,
        declaration: &NamedTuple,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let mut fields = Vec::with_capacity(declaration.fields.len());
        let mut scope = calls::ArgumentScope::default();
        for arg in &call.arguments.args {
            if let ast::Expr::Starred(star) = arg {
                fields.extend(scope.spread(self, star)?.into_iter().map(Some));
            } else {
                let value = self.expr(arg)?;
                fields.push(Some(scope.hold(self, value)));
            }
        }
        if fields.len() > declaration.fields.len() {
            return Err(error(self.source, call, "too many namedtuple arguments"));
        }
        fields.resize(declaration.fields.len(), None);
        for keyword in &call.arguments.keywords {
            let index = keyword
                .arg
                .as_ref()
                .and_then(|name| {
                    declaration
                        .fields
                        .iter()
                        .position(|field| field == name.as_str())
                })
                .ok_or_else(|| {
                    error(self.source, keyword, "unknown namedtuple keyword argument")
                })?;
            if fields[index].is_some() {
                return Err(error(
                    self.source,
                    keyword,
                    "multiple values for namedtuple field",
                ));
            }
            let value = self.expr(&keyword.value)?;
            fields[index] = Some(scope.hold(self, value));
        }
        self.finish_namedtuple(origin, call, scope, fields)
    }

    fn finish_namedtuple(
        &mut self,
        origin: TupleOrigin,
        call: &ast::ExprCall,
        scope: calls::ArgumentScope,
        mut fields: Vec<Option<Expr>>,
    ) -> Result<Expr, String> {
        let classes = self.classes.declarations;
        if let TupleOrigin::Declaration(def) = origin
            && let Some(tuple) = classes.ids.get(&def).and_then(|id| classes.tuples.get(id))
        {
            let layout = self.types.fields(tuple.ty).unwrap();
            for ((field, ty), default) in fields.iter_mut().zip(layout).zip(&tuple.defaults) {
                *field = match field.take() {
                    Some(value) => Some(self.coerce(value, ty, call)?),
                    None => default.clone(),
                };
            }
        }
        let fields = fields
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| error(self.source, call, "missing namedtuple field argument"))?;
        if matches!(
            origin,
            crate::types::SPLIT_RESULT | crate::types::SPLIT_RESULT_BYTES
        ) && fields.iter().any(|value| match origin {
            crate::types::SPLIT_RESULT => !matches!(value.ty, Type::Str | Type::StrLiteral(_)),
            _ => value.ty != Type::Bytes,
        }) {
            return Err(error(
                self.source,
                call,
                "URL result fields must match their string or bytes layout",
            ));
        }
        let ty = self
            .types
            .namedtuple_layout(origin, fields.iter().map(|field| field.ty).collect());
        Ok(scope.finish(Expr {
            ty,
            kind: ExprKind::Tuple(fields),
        }))
    }
}
