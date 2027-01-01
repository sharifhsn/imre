//! Checks concrete JSON/TOML shapes and proves constructors used during decoding.

use super::*;
use crate::ir::{JsonDefault, JsonFallback, JsonField, JsonRecordSchema};
use ruff_python_ast::UnaryOp;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

pub(super) const UPDATE_TARGET: &str =
    "JSON field updates require a local assigned once directly from json.load or json.loads";

/// Trace nested stores back through local bindings. This only selects storage
/// at a fresh parse. The checker still resolves the call and checks every use.
/// Root-only field assignments keep their cheaper, separately validated path.
fn mutable_parses(body: ast::Suite<'_>) -> HashSet<TextRange> {
    #[derive(Default)]
    struct Uses<'n> {
        sources: HashMap<&'n str, Option<ast::Expr<'n>>>,
        stores: Vec<(ast::Expr<'n>, bool)>,
    }
    impl<'n> Visitor<'n> for Uses<'n> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'n>) {
            let binding = match stmt.classify() {
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_) => return,
                ast::StmtKind::Assign(a) if a.targets().len() == 1 => {
                    Some((a.targets().at(0), a.value()))
                }
                ast::StmtKind::AnnAssign(a) => a.value().map(|v| (a.target(), v)),
                ast::StmtKind::For(f)
                    if let ast::ExprKind::Tuple(pair) = f.target().classify()
                        && let Some([_, item]) = pair.elts().as_array()
                        && let ast::ExprKind::Call(call) = f.iter().classify()
                        && matches!(call.func().classify(), ast::ExprKind::Attribute(m) if m.attr().as_str() == "items") =>
                {
                    Some((item, f.iter()))
                }
                _ => None,
            };
            if let Some((target, source)) = binding
                && let Some(name) = target.as_name_expr()
            {
                self.sources
                    .entry(name.id())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(source));
            }
            walk_stmt(self, stmt.classify());
        }

        fn visit_expr(&mut self, expr: ast::Expr<'n>) {
            match expr.classify() {
                ast::ExprKind::Lambda(_)
                | ast::ExprKind::ListComp(_)
                | ast::ExprKind::DictComp(_)
                | ast::ExprKind::SetComp(_)
                | ast::ExprKind::Generator(_) => return,
                ast::ExprKind::Subscript(s) if s.ctx() == ast::ExprContext::Store => {
                    self.stores.push((s.value(), false));
                }
                ast::ExprKind::Call(c)
                    if let ast::ExprKind::Attribute(m) = c.func().classify()
                        && m.attr().as_str() == "setdefault" =>
                {
                    self.stores.push((m.value(), true));
                }
                _ => {}
            }
            walk_expr(self, expr.classify());
        }
    }
    let mut uses = Uses::default();
    uses.visit_body(body);
    let mut seen = HashSet::new();
    let mut parses = HashSet::new();
    for (mut expr, mut nested) in uses.stores {
        loop {
            expr = match expr.classify() {
                ast::ExprKind::Name(n)
                    if seen.insert((n.id(), nested))
                        && let Some(Some(value)) = uses.sources.get(n.id()) =>
                {
                    *value
                }
                ast::ExprKind::Subscript(s) => {
                    nested = true;
                    s.value()
                }
                ast::ExprKind::Call(c)
                    if let ast::ExprKind::Attribute(m) = c.func().classify()
                        && matches!(m.attr().as_str(), "get" | "items" | "setdefault") =>
                {
                    nested = true;
                    m.value()
                }
                ast::ExprKind::Call(c) if nested => {
                    parses.insert(c.range());
                    break;
                }
                _ => break,
            };
        }
    }
    parses
}

/// Updating a parsed document can replace its read-only representation. Every
/// use of the destination must therefore be a store or an encoder input, even
/// in branches and exception handlers that never see the store.
pub(super) fn check_updates(
    function: &ir::Function,
    graph: &SourceGraph,
    module: ModuleId,
) -> StdResult<(), Report> {
    if !function.locals.contains(&Type::JsonRoot) {
        return Ok(());
    }
    let (reads, writes) = function.local_uses();
    let mut allowed = vec![0; reads.len()];
    let mut fresh = vec![false; reads.len()];
    let mut updates = Vec::new();
    ir::walk_nodes(&function.body, &mut |node, _| match node {
        ir::Node::Statement(Statement::Assign(slot, rhs)) => {
            fresh[*slot] = matches!(rhs.kind, ExprKind::Builtin(Builtin::JsonLoads, _));
        }
        ir::Node::Expression(expr) => match &expr.kind {
            ExprKind::Builtin(Builtin::JsonSetField(site), args) => {
                let ExprKind::Local(slot) = args[1].kind else {
                    unreachable!("JSON field stores require a local destination");
                };
                updates.push((slot, *site));
                allowed[slot] += 1;
            }
            // dump[s] captures its first operand before evaluating options.
            // Its private temporary must only be assigned, encoded and cleared.
            ExprKind::Scope { body, value, clear }
                if let ExprKind::Builtin(
                    Builtin::JsonDump(Type::JsonRoot) | Builtin::JsonDumps(Type::JsonRoot),
                    args,
                ) = &value.kind
                    && let Some(Statement::Assign(tmp, source)) = body.first()
                    && let ExprKind::Local(slot) = source.kind
                    && matches!(args[0].kind, ExprKind::Local(id) if id == *tmp)
                    && clear.contains(tmp)
                    && reads[*tmp] == 1
                    && writes[*tmp] == 2 =>
            {
                allowed[slot] += 1;
            }
            _ => {}
        },
        _ => {}
    });
    for (slot, site) in updates {
        let message = if writes[slot] != 1 || !fresh[slot] {
            UPDATE_TARGET
        } else if reads[slot] != allowed[slot] {
            "An updated JSON document may only receive field assignments and go directly to json.dump or json.dumps. Keep read-only inputs in separate variables"
        } else {
            continue;
        };
        return Err(
            Report::at(&graph.modules[module].source, &site, message).in_module(graph, module)
        );
    }
    Ok(())
}

fn unique_string_keys(dict: ast::ExprDict<'_>) -> bool {
    let mut keys = HashSet::new();
    dict.items().iter().all(|entry| {
        matches!(&entry.key.map(|node|node.classify()),
        Some(ast::ExprKind::StringLiteral(key)) if keys.insert(key.value().to_str()))
    })
}

impl Checker<'_> {
    /// A JSON encoder observes a StrEnum's string, but a Python reader can
    /// observe its nominal identity. Only project fields of an unaliased
    /// accumulator whose sole operation besides insertion is serialization.
    pub(super) fn private_json_rows(
        &self,
        function: ast::StmtFunctionDef<'_>,
    ) -> HashSet<TextRange> {
        #[derive(Default)]
        struct Table {
            init: TextRange,
            encoded: bool,
            record: bool,
            rows: Vec<TextRange>,
        }
        struct Uses<'a, 'b> {
            checker: &'a Checker<'b>,
            tables: HashMap<String, Table>,
            nested: bool,
        }
        impl<'n> Visitor<'n> for Uses<'_, '_> {
            fn visit_stmt(&mut self, stmt: ast::Stmt<'n>) {
                if matches!(
                    stmt.classify(),
                    ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
                ) {
                    let outer = std::mem::replace(&mut self.nested, true);
                    walk_stmt(self, stmt.classify());
                    self.nested = outer;
                    return;
                }
                if self.nested
                    || matches!(
                        stmt.classify(),
                        ast::StmtKind::Global(_) | ast::StmtKind::Nonlocal(_)
                    )
                {
                    if !self.nested {
                        self.tables.clear();
                    }
                    walk_stmt(self, stmt.classify());
                    return;
                }
                if let ast::StmtKind::Assign(a) = stmt.classify()
                    && let Some([ast::ExprKind::Name(name)]) = a
                        .targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && self
                        .tables
                        .get(name.id())
                        .is_some_and(|t| t.init == a.value().range())
                {
                    self.visit_expr(a.value());
                    return;
                }
                if let ast::StmtKind::Assign(a) = stmt.classify()
                    && let Some([ast::ExprKind::Subscript(at)]) = a
                        .targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && let Some(name) = at.value().as_name_expr()
                    && let ast::ExprKind::Dict(row) = a.value().classify()
                    && self.checker.json_record_display(row)
                    && let Some(table) = self.tables.get_mut(name.id())
                    && !table.record
                {
                    table.rows.push(row.range());
                    self.visit_expr(at.slice());
                    self.visit_expr(a.value());
                    return;
                }
                walk_stmt(self, stmt.classify());
            }

            fn visit_expr(&mut self, expr: ast::Expr<'n>) {
                if matches!(
                    expr.classify(),
                    ast::ExprKind::Lambda(_)
                        | ast::ExprKind::ListComp(_)
                        | ast::ExprKind::DictComp(_)
                        | ast::ExprKind::SetComp(_)
                        | ast::ExprKind::Generator(_)
                ) {
                    let outer = std::mem::replace(&mut self.nested, true);
                    walk_expr(self, expr.classify());
                    self.nested = outer;
                    return;
                }
                if !self.nested
                    && let ast::ExprKind::Call(call) = expr.classify()
                    && let Some(Binding::Intrinsic(Intrinsic::JsonDumps | Intrinsic::JsonDump)) =
                        self.checker.resolve(call.func())
                    && let Some(ast::ExprKind::Name(name)) =
                        call.arguments().args().first().map(|node| node.classify())
                    && let Some(table) = self.tables.get_mut(name.id())
                {
                    table.encoded = true;
                    self.visit_expr(call.func());
                    for arg in call.arguments().args().slice(1..) {
                        self.visit_expr(arg);
                    }
                    for kw in call.arguments().keywords() {
                        self.visit_expr(kw.value());
                    }
                    return;
                }
                if let ast::ExprKind::Name(name) = expr.classify() {
                    if matches!(name.id(), "locals" | "vars" | "eval" | "exec") {
                        self.tables.clear();
                    }
                    self.tables.remove(name.id());
                }
                walk_expr(self, expr.classify());
            }
        }
        let mut uses = Uses {
            checker: self,
            tables: HashMap::new(),
            nested: false,
        };
        for stmt in function.body() {
            if let ast::StmtKind::Assign(a) = stmt.classify()
                && let Some([ast::ExprKind::Name(name)]) = a
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && let ast::ExprKind::Dict(dict) = a.value().classify()
                && !self.names.contains_key(name.id())
                && unique_string_keys(dict)
            {
                uses.tables.insert(
                    name.id().to_string(),
                    Table {
                        init: a.value().range(),
                        record: !dict.items().is_empty(),
                        ..Table::default()
                    },
                );
            }
        }
        if !uses.tables.is_empty() {
            uses.visit_body(function.body());
        }
        uses.tables
            .into_values()
            .filter(|t| t.encoded && (t.record || !t.rows.is_empty()))
            .flat_map(|t| t.rows.into_iter().chain([t.init]))
            .collect()
    }

    fn json_record_display(&self, row: ast::ExprDict<'_>) -> bool {
        row.items().iter().all(|entry| {
            matches!(
                entry.key.map(|node| node.classify()),
                Some(ast::ExprKind::StringLiteral(_))
            )
        }) && row.items().iter().any(|entry| {
            matches!(entry.value.classify(), ast::ExprKind::Call(call)
                if self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::AsDict)))
        })
    }

    pub(super) fn json_row(&mut self, row: ast::ExprDict<'_>) -> Result<Expr, String> {
        if row.items().is_empty() {
            let item = self.types.dict(Type::Str, documents::ANY);
            return Ok(Expr {
                ty: self.types.dict(Type::Str, item),
                kind: ExprKind::Dict(vec![]),
            });
        }
        if !self.json_record_display(row) {
            return self.json_object(row);
        }
        let mut entries = Vec::new();
        for item in row.items() {
            let key = self.expr(*item.key.as_ref().unwrap())?;
            let value = self.expr(item.value)?;
            entries.push(ir::DictEntry {
                key: Some(key),
                value: self.json_field(value, item.value)?,
            });
        }
        Ok(Expr {
            ty: self.types.dict(Type::Str, documents::ANY),
            kind: ExprKind::Dict(entries),
        })
    }

    /// A dictionary used exclusively for serialization can keep each field's
    /// exact layout. Tuples retain references until encoding, including fields
    /// whose contents change while later values are evaluated.
    fn json_object(&mut self, row: ast::ExprDict<'_>) -> Result<Expr, String> {
        let mut keys = Vec::with_capacity(row.items().len());
        let mut values = Vec::with_capacity(row.items().len());
        for item in row.items() {
            let Some(ast::ExprKind::StringLiteral(key)) = &item.key.map(|node| node.classify())
            else {
                unreachable!()
            };
            keys.push(key.value().to_str().to_owned());
            let value = match item.value.classify() {
                ast::ExprKind::Dict(nested)
                    if unique_string_keys(nested) && !nested.items().is_empty() =>
                {
                    self.json_object(nested)?
                }
                other => self.expr(other.view())?,
            };
            values.push(value);
        }
        Ok(Expr {
            ty: self
                .types
                .json_row(keys, values.iter().map(|v| v.ty).collect()),
            kind: ExprKind::Tuple(values),
        })
    }

    pub(super) fn scalar_asdict(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let Some([arg]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "asdict requires a dataclass instance",
            ));
        };
        let value = self.expr(arg)?;
        let Type::Class(class) = value.ty else {
            return Err(error(
                self.source,
                &call,
                "asdict requires a dataclass instance",
            ));
        };
        let decl = &self.classes.declarations.definitions[class];
        if self.classes.has_concrete_subclasses(class) {
            return Err(error(
                self.source,
                &call,
                "asdict requires an exact dataclass layout",
            ));
        }
        if !call.arguments().keywords().is_empty()
            || decl.dataclass.is_none()
            || !self.classes.fields[class]
                .iter()
                .all(|&ty| self.types.asdict_scalar(ty))
        {
            return Err(error(
                self.source,
                &call,
                "asdict requires scalar dataclass fields and no custom factory",
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let record = scope.hold(self, value);
        let mut fields = Vec::new();
        for (i, field) in decl.fields.iter().enumerate() {
            let value = Expr {
                ty: self.classes.fields[class][i],
                kind: ExprKind::Field(Box::new(record.clone()), i),
            };
            fields.push(ir::DictEntry {
                key: Some(unpacking::string(&field.name)),
                value: self.json_field(value, arg)?,
            });
        }
        Ok(scope.finish(Expr {
            ty: self.types.dict(Type::Str, documents::ANY),
            kind: ExprKind::Dict(fields),
        }))
    }

    fn json_field(&mut self, value: Expr, at: ast::Expr<'_>) -> Result<Expr, String> {
        if let Some(ty) = self.types.payload(value.ty) {
            let mut scope = calls::ArgumentScope::default();
            let local = scope.hold(self, value);
            let absent = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![local.clone()]),
            };
            let null = self.document_coerce(
                Expr {
                    ty: Type::None,
                    kind: ExprKind::None,
                },
                documents::ANY,
                &at,
            )?;
            let present = self.json_field(
                Expr {
                    ty,
                    kind: ExprKind::Unwrap(Box::new(local)),
                },
                at,
            )?;
            return Ok(scope.finish(Expr {
                ty: documents::ANY,
                kind: ExprKind::Conditional(Box::new(absent), Box::new(null), Box::new(present)),
            }));
        }
        let field = if matches!(value.ty, Type::StrEnum(_)) {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::StrEnumValue, vec![value]),
            }
        } else {
            value
        };
        // The validated output table is only serialized. Read-only views
        // cannot change between insertion and encoding. A mutable JSON root can.
        if matches!(field.ty, Type::JsonObject | Type::JsonValue) {
            return Ok(documents::op(
                ir::DocumentOp::FromJson,
                documents::ANY,
                vec![field],
            ));
        }
        self.document_coerce(field, documents::ANY, &at)
    }
}

/// Folds successive literal subscripts into one traversal. The keys have no
/// evaluation effects; the first failing lookup still determines the exception.
pub(super) fn select(value: Expr, ty: Type, key: Option<String>, literal: Option<Expr>) -> Expr {
    if key.is_none()
        && literal.is_none()
        && matches!(value.kind, ExprKind::Builtin(Builtin::JsonGet { .. }, _))
    {
        return Expr { ty, ..value };
    }
    let (mut path, mut args) = match value {
        Expr {
            ty: Type::JsonValue,
            kind: ExprKind::Builtin(Builtin::JsonSelect(path), args),
        } => (path, args),
        value => (Vec::new(), vec![value]),
    };
    path.extend(key);
    args.extend(literal);
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::JsonSelect(path), args),
    }
}

/// Literal defaults and reads of the same rooted local have no Python side
/// effects. The runtime can add the selected values without boxing either one.
pub(super) fn add(left: Expr, right: Expr) -> Expr {
    fn field(expr: &Expr) -> Option<(&String, &Expr, &Expr, usize)> {
        let ExprKind::Builtin(
            Builtin::JsonGet {
                key: Some(key),
                fallback: JsonFallback::Argument,
            },
            args,
        ) = &expr.kind
        else {
            return None;
        };
        let [receiver, default] = args.as_slice() else {
            return None;
        };
        let ExprKind::Local(slot) = receiver.kind else {
            return None;
        };
        matches!(default.kind, ExprKind::Int(_)).then_some((key, receiver, default, slot))
    }
    let kind = if let (Some((a, receiver, left_default, x)), Some((b, _, right_default, y))) =
        (field(&left), field(&right))
        && x == y
    {
        ExprKind::Builtin(
            Builtin::JsonAddFields(a.clone(), b.clone()),
            vec![
                receiver.clone(),
                left_default.clone(),
                right_default.clone(),
            ],
        )
    } else {
        ExprKind::Builtin(Builtin::JsonAdd, vec![left, right])
    };
    Expr {
        ty: Type::JsonValue,
        kind,
    }
}

pub(super) fn compare(
    values: Vec<Expr>,
    ops: &[ast::CmpOp],
    source: &phase::Source,
    node: ast::Expr<'_>,
) -> Result<Expr, String> {
    let invalid = || {
        error(
            source,
            &node,
            "comparisons of parsed values require == or != with another parsed value or a literal string",
        )
    };
    let [left, right]: [Expr; 2] = values.try_into().map_err(|_| invalid())?;
    let [op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)] = ops else {
        return Err(invalid());
    };
    let result = if matches!(left.kind, ExprKind::Str(_)) {
        select(right, Type::Bool, None, Some(left))
    } else if matches!(right.kind, ExprKind::Str(_)) {
        select(left, Type::Bool, None, Some(right))
    } else {
        let parsed = |ty| matches!(ty, Type::JsonRoot | Type::JsonObject | Type::JsonValue);
        if !parsed(left.ty) || !parsed(right.ty) {
            return Err(invalid().classify(Kind::UnsupportedRepresentation));
        }
        Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::JsonEqual, vec![left, right]),
        }
    };
    Ok(if *op == ast::CmpOp::Eq {
        result
    } else {
        Expr::not(result)
    })
}

impl Checker<'_> {
    /// A checked object yields its actual string keys; arrays and untyped
    /// roots expose JSON values until an element is projected to a Python type.
    pub(super) fn json_iteration(&self, value: Expr) -> Expr {
        let element = match value.ty {
            Type::JsonObject => Type::Str,
            Type::JsonRoot | Type::JsonValue => Type::JsonValue,
            _ => return value,
        };
        Expr {
            ty: self.types.list(element),
            kind: ExprKind::Builtin(Builtin::JsonIter, vec![value]),
        }
    }

    /// Expose loads or a saved decoder's decode method through the ordinary
    /// callable ABI, with the same input and result checks as a direct call.
    pub(super) fn json_load_callable(
        &mut self,
        receiver: Option<Expr>,
        expected: Option<Type>,
        site: &impl Ranged,
    ) -> Result<Expr, String> {
        let (params, returns) = expected
            .and_then(|ty| self.types.signature(ty))
            .unwrap_or_else(|| (vec![Type::Str], Type::JsonRoot));
        let [input] = params.as_slice() else {
            return Err(error(
                self.source,
                site,
                "a JSON decoder callable requires one positional input",
            ));
        };
        if *input != Type::Str && (receiver.is_some() || *input != Type::Bytes) {
            return Err(error(
                self.source,
                site,
                "a JSON decoder callable needs a supported text input",
            ));
        }
        // A callable owns a compiler record as its context. The tuple holds
        // the decoder using its own runtime object's retain/release ABI.
        let context = receiver.map(|value| Expr {
            ty: self.types.tuple(vec![Type::JsonDecoder]),
            kind: ExprKind::Tuple(vec![value]),
        });
        let mut locals = Vec::new();
        let mut operands = Vec::new();
        let builtin = if let Some(context) = &context {
            locals.push(context.ty);
            operands.push(Expr {
                ty: Type::JsonDecoder,
                kind: ExprKind::Field(Box::new(Expr::local(0, context.ty)), 0),
            });
            Builtin::JsonDecoderDecode
        } else {
            Builtin::JsonLoads
        };
        operands.push(Expr::local(locals.len(), *input));
        locals.push(*input);
        let value = self.coerce(
            Expr {
                ty: Type::JsonRoot,
                kind: ExprKind::Builtin(builtin, operands),
            },
            returns,
            site,
        )?;
        let id = self.helpers.reserve();
        self.helpers.finish(
            id,
            comprehensions::Helper {
                module: self.module,
                calls: HashSet::new(),
                binding_reads: HashSet::new(),
                source_frame: false,
                function: ir::Function {
                    params: (0..locals.len()).collect(),
                    locals,
                    returns,
                    body: vec![Statement::Return(value)],
                },
            },
        );
        Ok(Expr {
            ty: self.types.callable(params, returns),
            kind: ExprKind::Callable {
                function: id,
                receiver: context.map(Box::new),
            },
        })
    }

    pub(super) fn json_get(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let (key, default) = match call.arguments().args() {
            items0 if let Some([key]) = items0.as_array() => (key, None),
            items0 if let Some([key, default]) = items0.as_array() => (key, Some(default)),
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "get() on a parsed table takes a key and optional default",
                ));
            }
        };
        let (key, operand) = if let ast::ExprKind::StringLiteral(key) = key.classify() {
            check_string(key, self.source)?;
            (Some(key.value().to_string()), None)
        } else {
            let value = self.expr(key)?;
            if !matches!(value.ty, Type::Str | Type::StrLiteral(_)) {
                return Err(error(
                    self.source,
                    &key,
                    "get() on a parsed table requires a string key",
                ));
            }
            (None, Some(value))
        };
        let (fallback, default) = match default {
            None => (JsonFallback::Argument, Some(Expr::none())),
            items0
                if let Some(ast::ExprKind::List(list)) = items0.map(|node| node.classify())
                    && list.elts().is_empty() =>
            {
                (JsonFallback::EmptyList, None)
            }
            items0
                if let Some(ast::ExprKind::Dict(dict)) = items0.map(|node| node.classify())
                    && dict.items().is_empty() =>
            {
                (JsonFallback::EmptyObject, None)
            }
            Some(default) => {
                let default = self.expr(default)?;
                if !matches!(
                    default.ty,
                    Type::None
                        | Type::Bool
                        | Type::Int
                        | Type::Float
                        | Type::Str
                        | Type::StrLiteral(_)
                ) {
                    return Err(error(
                        self.source,
                        &call,
                        "get() on a parsed table requires a scalar, empty list or empty dict default",
                    ));
                }
                (JsonFallback::Argument, Some(default))
            }
        };
        // Attribute resolution precedes both arguments. Inert reads leave
        // literal-key lookups available to the field-index and addition passes.
        let receiver = if operand.iter().chain(&default).any(|arg| {
            !matches!(
                arg.kind,
                ExprKind::None | ExprKind::Int(_) | ExprKind::Local(_)
            )
        }) {
            Expr {
                ty: receiver.ty,
                kind: ExprKind::Builtin(Builtin::JsonGetReceiver, vec![receiver]),
            }
        } else {
            receiver
        };
        let mut values = vec![receiver];
        values.extend(operand);
        values.extend(default);
        Ok(Expr {
            ty: Type::JsonValue,
            kind: ExprKind::Builtin(Builtin::JsonGet { key, fallback }, values),
        })
    }

    pub(super) fn json_loads(
        &mut self,
        call: ast::ExprCall<'_>,
        file: bool,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([text]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                if file {
                    "json.load requires one open stream"
                } else {
                    "json.loads requires one str or bytes argument"
                },
            ));
        };
        let value = self.expr(text)?;
        let text = if file && matches!(value.ty, Type::BinaryIO | Type::BytesIO) {
            Expr {
                ty: Type::Bytes,
                kind: ExprKind::Builtin(Builtin::BinaryRead, vec![value]),
            }
        } else if file {
            let stream = self.coerce(value, Type::TextIO, &text)?;
            Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::TextRead, vec![stream]),
            }
        } else if value.ty == Type::Bytes {
            value
        } else {
            self.coerce(value, Type::Str, &text)?
        };
        let module = self.graph.modules[self.module].parsed.syntax();
        let nodes = ast::find_node::covering_node(module.into(), call.range());
        let (scope, body) = nodes
            .ancestors()
            .find_map(|n| match n.classify() {
                ast::AnyNode::StmtFunctionDef(f) => Some((f.range(), f.body())),
                _ => None,
            })
            .unwrap_or((module.range(), module.body()));
        let mutable = self
            .graph
            .mutable_json
            .borrow_mut()
            .entry((self.module, scope))
            .or_insert_with(|| mutable_parses(body))
            .contains(&call.range());
        if mutable {
            let parse = if text.ty == Type::Bytes {
                ir::DocumentOp::ParseJsonBytes
            } else {
                ir::DocumentOp::ParseJson
            };
            Ok(documents::op(parse, documents::ANY, vec![text]))
        } else {
            Ok(Expr {
                ty: Type::JsonRoot,
                kind: ExprKind::Builtin(Builtin::JsonLoads, vec![text]),
            })
        }
    }

    /// TOML shares concrete field layouts and defaults, but its document root
    /// is always a table rather than an arbitrary JSON value.
    pub(super) fn toml_decode(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.typed_decode(call, true)
            .map_err(|message| message.map_message(|text| text.replace("JSON", "TOML")))
    }

    /// The schema is a static type expression; no runtime type object is created.
    pub(super) fn json_decode(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.typed_decode(call, false)
    }

    fn typed_decode(&mut self, call: ast::ExprCall<'_>, toml: bool) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([text, schema]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "decode expects text and one record, list, or dictionary schema",
            ));
        };
        let ty = self.json_schema(schema)?;
        if !matches!(
            ty,
            Type::Class(_) | Type::ListInt | Type::List(_) | Type::Dict(_)
        ) {
            return Err(error(
                self.source,
                &schema,
                "decode schema must be a fixed record, list, or string-key dictionary",
            ));
        }
        if toml && matches!(ty, Type::ListInt | Type::List(_)) {
            return Err(error(
                self.source,
                &schema,
                "TOML decode schema must be a fixed record or string-key dictionary",
            ));
        }
        check_type(ty, self.types, &mut Vec::new())
            .map_err(|message| error(self.source, &schema, message))?;
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(
                if toml {
                    Builtin::TomlDecode(ty)
                } else {
                    Builtin::JsonDecode(ty)
                },
                vec![self.expr_expected(text, Type::Str)?],
            ),
        })
    }

    /// Runtime schema expressions cannot use quoted annotations or resolve a
    /// namespace through a local value. Erased class receivers still name their
    /// exact owner where the type checker permits that expression.
    fn json_schema(&self, expression: ast::Expr<'_>) -> Result<Type, String> {
        let invalid = || {
            error(
                self.source,
                &expression,
                "JSON schemas require unshadowed static type expressions",
            )
        };
        if matches!(
            expression.classify(),
            ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
        ) {
            if !self.has_static_namespace_root(expression) {
                return Err(invalid());
            }
            if let Some(class) = self.class_reference(expression) {
                return Ok(self.classes.declarations.instance(class));
            }
        }
        match expression.classify() {
            ast::ExprKind::Name(name) if self.resolve(expression).is_none() => match name.id() {
                "int" => Ok(Type::Int),
                "float" => Ok(Type::Float),
                "bool" => Ok(Type::Bool),
                "str" => Ok(Type::Str),
                _ => Err(invalid()),
            },
            ast::ExprKind::NoneLiteral(_) => Ok(Type::None),
            ast::ExprKind::Subscript(value)
                if self.has_static_namespace_root(value.value())
                    && self.class_reference(value.value()).is_none() =>
            {
                match value.value().classify() {
                    ast::ExprKind::Name(name)
                        if name.id() == "list" && self.resolve(value.value()).is_none() =>
                    {
                        Ok(self.types.list(self.json_schema(value.slice())?))
                    }
                    ast::ExprKind::Name(name)
                        if name.id() == "dict" && self.resolve(value.value()).is_none() =>
                    {
                        let ast::ExprKind::Tuple(arguments) = value.slice().classify() else {
                            return Err(invalid());
                        };
                        let Some([key, value]) = arguments.elts().as_array() else {
                            return Err(invalid());
                        };
                        Ok(self
                            .types
                            .dict(self.json_schema(key)?, self.json_schema(value)?))
                    }
                    _ if matches!(
                        self.resolve(value.value()),
                        Some(Binding::Intrinsic(Intrinsic::Union))
                    ) =>
                    {
                        let members =
                            if let ast::ExprKind::Tuple(arguments) = value.slice().classify() {
                                arguments
                                    .elts()
                                    .iter()
                                    .map(|value| self.json_schema(value))
                                    .collect::<std::result::Result<Vec<_>, _>>()?
                            } else {
                                vec![self.json_schema(value.slice())?]
                            };
                        self.types.union(&members).ok_or_else(invalid)
                    }
                    _ => Err(invalid()),
                }
            }
            ast::ExprKind::BinOp(union) if union.op() == ast::Operator::BitOr => {
                let left = self.json_schema(union.left())?;
                let right = self.json_schema(union.right())?;
                if left == Type::None && right == Type::None {
                    return Err(invalid());
                }
                self.types.union(&[left, right]).ok_or_else(invalid)
            }
            _ => Err(invalid()),
        }
    }

    /// Check an encoding operand using the same schema and display rules for
    /// module functions and encoder instances.
    fn json_encoding_input(
        &mut self,
        source_node: ast::Expr<'_>,
        standard: bool,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let source = match source_node.classify() {
            ast::ExprKind::Dict(row) if standard && self.json_record_display(row) => {
                self.json_row(row)?
            }
            display
                if standard
                    && documents::constant(display.view())
                    && needs_document(display.view()) =>
            {
                self.expr_expected(display.view(), documents::ANY)?
            }
            ast::ExprKind::List(items) if standard && items.elts().is_empty() => {
                self.expr_expected(source_node, Type::ListInt)?
            }
            ast::ExprKind::Dict(items) if standard && items.items().is_empty() => {
                self.expr_expected(source_node, self.types.dict(Type::Str, Type::Int))?
            }
            _ => self.expr(source_node)?,
        };
        let schema = source.ty;
        if standard {
            check_standard_encoding(schema, self.types)
        } else {
            check_type(schema, self.types, &mut Vec::new())
        }
        .map_err(|message| error(self.source, &call, message))?;
        Ok(source)
    }

    pub(super) fn json_encoder_method(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let source = match (call.arguments().args(), call.arguments().keywords()) {
            (items0, items1)
                if let Some([value]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                value
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([keyword]) = items1.as_array()
                    && keyword.arg().as_deref() == Some("o") =>
            {
                keyword.value()
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "JSONEncoder.encode requires one value",
                ));
            }
        };
        let value = self.json_encoding_input(source, true, call)?;
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::JsonEncoderEncode(value.ty), vec![receiver, value]),
        })
    }

    /// Keep source keyword order while passing a fixed native encoding ABI.
    pub(super) fn json_encode(
        &mut self,
        call: ast::ExprCall<'_>,
        op: Intrinsic,
    ) -> Result<Expr, String> {
        let standard = op != Intrinsic::JsonEncode;
        let (source, stream) = match (op, call.arguments().args()) {
            (Intrinsic::JsonDump, items0) if let Some([value, stream]) = items0.as_array() => {
                (value, Some(stream))
            }
            (Intrinsic::JsonEncode | Intrinsic::JsonDumps, items0)
                if let Some([value]) = items0.as_array() =>
            {
                (value, None)
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    if op == Intrinsic::JsonDump {
                        "json.dump requires a value and a text stream"
                    } else {
                        "JSON encoding requires one positional value"
                    },
                ));
            }
        };
        let mut names = HashSet::new();
        for keyword in call.arguments().keywords() {
            let name = keyword.arg().as_ref().map(|name| name.as_str());
            if !(matches!(name, Some("indent" | "ensure_ascii"))
                || standard && matches!(name, Some("allow_nan" | "sort_keys" | "separators")))
                || !names.insert(name)
            {
                return Err(error(
                    self.source,
                    &keyword,
                    "unsupported or repeated JSON encoding option",
                ));
            }
        }
        let source = self.json_encoding_input(source, standard, call)?;
        let schema = source.ty;
        let slot = self.hidden(schema);
        let mut body = vec![Statement::Assign(slot, source)];
        let mut clear = vec![slot];
        let file = if let Some(stream) = stream {
            let stream = self.expr_expected(stream, Type::TextIO)?;
            let file = self.hidden(Type::TextIO);
            body.push(Statement::Assign(file, stream));
            clear.push(file);
            Some(self.local(file))
        } else {
            None
        };
        let optional_int = self.types.optional(Type::Int);
        let mut indent = Expr::absent(optional_int);
        let mut ensure_ascii = Expr::boolean(true);
        let mut allow_nan = ensure_ascii.clone();
        let mut sort_keys = Expr::boolean(false);
        let mut separators = Expr::none();
        for keyword in call.arguments().keywords() {
            let name = keyword.arg().as_ref().unwrap().as_str();
            let value = if name == "separators" {
                let value = match keyword.value().classify() {
                    // The encoder only unpacks this fresh display; its members can
                    // have different types, and each must be evaluated in order.
                    ast::ExprKind::List(items)
                        if !items.elts().iter().any(ast::Expr::is_starred_expr) =>
                    {
                        let values = items
                            .elts()
                            .iter()
                            .map(|item| self.expr(item))
                            .collect::<std::result::Result<Vec<_>, _>>()?;
                        Expr {
                            ty: self.types.tuple(values.iter().map(|v| v.ty).collect()),
                            kind: ExprKind::Tuple(values),
                        }
                    }
                    ast::ExprKind::Dict(items) if items.items().is_empty() => {
                        self.expr_expected(keyword.value(), self.types.dict(Type::Str, Type::Int))?
                    }
                    _ => self.expr(keyword.value())?,
                };
                check_standard_encoding(value.ty, self.types)
                    .map_err(|message| error(self.source, &keyword, message))?;
                value
            } else if name == "sort_keys" {
                self.condition(keyword.value())?
            } else if name == "indent" && standard {
                let value = self.expr(keyword.value())?;
                match self.types.payload(value.ty).unwrap_or(value.ty) {
                    Type::Str | Type::StrLiteral(_) => Self::string_value(value),
                    Type::Bool if value.ty == Type::Bool => Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                    },
                    _ => self.coerce(value, optional_int, &keyword.value())?,
                }
            } else {
                self.expr_expected(
                    keyword.value(),
                    if name == "indent" {
                        optional_int
                    } else {
                        Type::Bool
                    },
                )?
            };
            let slot = self.hidden(value.ty);
            body.push(Statement::Assign(slot, value));
            clear.push(slot);
            match name {
                "indent" => indent = self.local(slot),
                "ensure_ascii" => ensure_ascii = self.local(slot),
                "allow_nan" => allow_nan = self.local(slot),
                "sort_keys" => sort_keys = self.local(slot),
                _ => separators = self.local(slot),
            }
        }
        let mut args = vec![self.local(slot), indent, ensure_ascii];
        if standard {
            args.extend([allow_nan, sort_keys, separators]);
        }
        let (builtin, ty) = if let Some(stream) = file {
            args.push(stream);
            (Builtin::JsonDump(schema), Type::None)
        } else if standard {
            (Builtin::JsonDumps(schema), Type::Str)
        } else {
            (Builtin::JsonEncode(schema), Type::Str)
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Builtin(builtin, args),
                }),
                clear,
            },
        })
    }
}

/// A homogeneous scalar display already has ordinary typed storage. A fresh
/// mixed or nested JSON display can use the existing native document containers.
fn needs_document(display: ast::Expr<'_>) -> bool {
    fn mixed<'a>(mut values: impl Iterator<Item = ast::Expr<'a>>) -> bool {
        let Some(first) = values.next() else {
            return false;
        };
        let kind = |x: ast::Expr<'_>| match x.classify() {
            ast::ExprKind::StringLiteral(_) => 1,
            ast::ExprKind::BooleanLiteral(_) => 2,
            ast::ExprKind::NoneLiteral(_) => 3,
            ast::ExprKind::NumberLiteral(n) => match n.value() {
                ast::Number::Int(_) => 4,
                ast::Number::Float(_) => 5,
                _ => 6,
            },
            _ => 0,
        };
        let first = kind(first);
        first == 0 || values.any(|v| kind(v) != first)
    }
    match display.classify() {
        ast::ExprKind::List(l) => mixed(l.elts().iter()),
        ast::ExprKind::Dict(d) => mixed(d.items().iter().map(|i| i.value)),
        _ => false,
    }
}

fn check_standard_encoding(ty: Type, types: &Types) -> std::result::Result<(), &'static str> {
    if types.recursive_list(ty) {
        return Err("json.dumps needs a finite encoding schema");
    }
    if let Some(child) = types.payload(ty).or_else(|| types.element(ty)) {
        return check_standard_encoding(child, types);
    }
    if let Some((key, child)) = types.mapping(ty) {
        if !matches!(key, Type::Str | Type::Int) {
            return Err("json.dumps supports dictionaries with string or integer keys");
        }
        return check_standard_encoding(child, types);
    }
    if let Some(fields) = types.fields(ty) {
        for field in fields {
            check_standard_encoding(field, types)?;
        }
        return Ok(());
    }
    match ty {
        Type::None
        | Type::Int
        | Type::Bool
        | Type::Float
        | Type::Str
        | Type::StrLiteral(_)
        | Type::Document(_)
        | Type::JsonRoot
        | Type::JsonValue
        | Type::JsonObject
        | Type::Bytes
        | Type::Set(_)
        | Type::Class(_)
        | Type::Path => Ok(()),
        _ => Err("json.dumps requires concrete builtin values"),
    }
}

/// Unused ordinary classes remain unrestricted by this explicit decoding boundary.
pub(super) fn schemas(
    graph: &SourceGraph,
    classes: &ClassInfo,
    types: &Types,
    decoded: &[Type],
    encoded: &[Type],
) -> std::result::Result<Vec<JsonRecordSchema>, String> {
    let mut decode_pending = Vec::new();
    let mut encode_pending = Vec::new();
    for (roots, pending) in [
        (decoded, &mut decode_pending),
        (encoded, &mut encode_pending),
    ] {
        for &ty in roots {
            check_type(ty, types, pending).map_err(str::to_owned)?;
        }
    }
    let mut visited = HashSet::new();
    let mut schemas = Vec::new();
    // Finish all decoding roots first: encoding alone never needs constructor
    // restrictions, but a type used in both directions must satisfy decoding.
    while let Some((class, decoding)) = decode_pending
        .pop()
        .map(|class| (class, true))
        .or_else(|| encode_pending.pop().map(|class| (class, false)))
    {
        if !visited.insert(class) {
            continue;
        }
        let declaration = &classes.declarations.definitions[class];
        let module = &graph.modules[declaration.definition.module];
        let pending = if decoding {
            &mut decode_pending
        } else {
            &mut encode_pending
        };
        for (field, &ty) in declaration.fields.iter().zip(&classes.fields[class]) {
            check_type(ty, types, pending).map_err(|message| module.error(&field.ty, message))?;
        }
        if !decoding {
            schemas.push(JsonRecordSchema {
                class,
                fields: declaration
                    .fields
                    .iter()
                    .map(|field| JsonField {
                        name: field.name.clone(),
                        default: None,
                    })
                    .collect(),
            });
            continue;
        }
        if declaration.generated_initializer && classes.methods[class].contains_key("__post_init__")
        {
            return Err(module.error(
                &declaration.node(),
                "typed record decoding requires an initializer without __post_init__",
            ));
        }
        let initializer =
            &declaration.methods[declaration.initializer.expect("validated record schema")];
        let parameters = &classes.methods[class]["__init__"].params[1..];
        if parameters.len() != declaration.fields.len()
            || parameters.iter().any(|parameter| {
                !declaration
                    .fields
                    .iter()
                    .any(|field| field.name == parameter.name)
            })
        {
            return Err(module.error(
                initializer,
                "JSON record parameters must match every declared field exactly",
            ));
        }
        let mut values = HashMap::new();
        for statement in initializer.node().body() {
            match statement.classify() {
                _ if let Some((target, value)) =
                    crate::classes::initializer_slot(initializer.node(), statement) =>
                {
                    let ast::ExprKind::Attribute(target) = target.classify() else {
                        return Err(module.error(
                            &statement,
                            "JSON constructors require individual self.field assignments",
                        ));
                    };
                    values.insert(target.attr().as_str(), value);
                }
                ast::StmtKind::Pass(_) => {}
                ast::StmtKind::Expr(value)
                    if matches!(value.value().classify(), ast::ExprKind::StringLiteral(_)) => {}
                _ => {
                    return Err(module.error(
                        &statement,
                        "JSON constructors require one structural field assignment per statement",
                    ));
                }
            }
        }
        let mut fields = Vec::new();
        for (field, &ty) in declaration.fields.iter().zip(&classes.fields[class]) {
            let parameter = parameters
                .iter()
                .find(|parameter| parameter.name == field.name)
                .unwrap();
            let value = values[field.name.as_str()];
            let default = if is_name(value, &field.name) && parameter.ty == ty {
                parameter
                    .default
                    .as_ref()
                    .map(scalar_default)
                    .transpose()
                    .map_err(|message| module.error(&value, message))?
            } else if types.element(ty).is_some()
                && types.payload(parameter.ty) == Some(ty)
                && parameter.default.as_ref().is_some_and(is_none_default)
                && fresh_list(value, &field.name)
            {
                Some(JsonDefault::EmptyList)
            } else {
                return Err(module.error(&value, "JSON constructors may only copy matching fields or replace a missing optional list with []"));
            };
            fields.push(JsonField {
                name: field.name.clone(),
                default,
            });
        }
        schemas.push(JsonRecordSchema { class, fields });
    }
    schemas.sort_by_key(|schema| schema.class);
    Ok(schemas)
}

fn check_type(
    ty: Type,
    types: &Types,
    pending: &mut Vec<usize>,
) -> std::result::Result<(), &'static str> {
    if types.recursive_list(ty) {
        return Err("JSON schemas cannot contain a recursive list alias");
    }
    if types.is_default_sequence_dict(ty) || types.is_counter(ty) || types.is_ordered_dict(ty) {
        return Err("JSON schemas require ordinary dictionaries");
    }
    if let Some(inner) = types.payload(ty).or_else(|| types.element(ty)) {
        return check_type(inner, types, pending);
    }
    if let Some((key, value)) = types.mapping(ty) {
        return if key == Type::Str {
            check_type(value, types, pending)
        } else {
            Err("JSON dictionaries require exact str keys")
        };
    }
    match ty {
        Type::Int | Type::Float | Type::Bool | Type::Str | Type::None => Ok(()),
        Type::Class(class) => {
            pending.push(class);
            Ok(())
        }
        _ => Err(
            "JSON values require int, float, bool, str, None, optional, list, dict[str, T], or fixed record types",
        ),
    }
}

fn is_name(value: ast::Expr<'_>, expected: &str) -> bool {
    matches!(value.classify(), ast::ExprKind::Name(name) if name.id() == expected)
}

fn fresh_list(value: ast::Expr<'_>, name: &str) -> bool {
    let ast::ExprKind::If(value) = value.classify() else {
        return false;
    };
    let ast::ExprKind::Compare(test) = value.test().classify() else {
        return false;
    };
    let Some([left, right]) = test.operands().as_array() else {
        return false;
    };
    test.ops().as_array() == Some([ast::CmpOp::Is])
        && is_name(left, name)
        && matches!(right.classify(), ast::ExprKind::NoneLiteral(_))
        && matches!(value.body().classify(), ast::ExprKind::List(list) if list.elts().is_empty())
        && is_name(value.orelse(), name)
}

fn is_none_default(value: &Expr) -> bool {
    match &value.kind {
        ExprKind::None => true,
        ExprKind::Absent(value) => is_none_default(value),
        _ => false,
    }
}

fn scalar_default(value: &Expr) -> std::result::Result<JsonDefault, &'static str> {
    Ok(match &value.kind {
        ExprKind::Int(value) => JsonDefault::Int(value.clone()),
        ExprKind::Float(value) if value.is_finite() => JsonDefault::Float(*value),
        ExprKind::Bool(value) => JsonDefault::Bool(*value),
        ExprKind::Str(value) => JsonDefault::Str(value.clone()),
        ExprKind::None => JsonDefault::None,
        ExprKind::List(values) if values.is_empty() => JsonDefault::EmptyList,
        ExprKind::Present(value) | ExprKind::Absent(value) => return scalar_default(value),
        ExprKind::Unary(UnaryOp::USub, value) => match &value.kind {
            ExprKind::Int(value) => JsonDefault::Int(format!("-{value}")),
            ExprKind::Float(value) if value.is_finite() => JsonDefault::Float(-value),
            _ => return Err("JSON defaults require finite scalar literals"),
        },
        _ => return Err("JSON defaults require finite scalar literals"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lower(source: &str) -> std::result::Result<ir::Module, String> {
        super::super::lower(&SourceGraph::single(source)?)
    }

    #[test]
    fn only_nested_updates_choose_mutable_storage_at_parse() {
        let module = lower(
            r#"
import json
from json import loads as parse
def run(text: str):
    original = parse(text)
    patched = parse(text)
    root = parse(text)
    child = patched["child"]
    child["key"] = 3
    root["copy"] = original["child"]
    print(json.dumps(root), json.dumps(patched))
run('{"child":{}}')
"#,
        )
        .unwrap();
        let mut mutable_parses = 0;
        let mut root_stores = 0;
        for function in &module.functions {
            ir::walk_expressions(&function.body, &mut |value| match &value.kind {
                ExprKind::Builtin(Builtin::Document(ir::DocumentOp::ParseJson), _) => {
                    mutable_parses += 1;
                }
                ExprKind::Builtin(Builtin::JsonSetField(_), _) => root_stores += 1,
                _ => {}
            });
        }
        assert_eq!((mutable_parses, root_stores), (1, 1));
    }

    #[test]
    fn nullable_json_roots_and_fields_project_null_once() {
        for (lookup, path_bytes) in [("", 0), (r#"["version"]"#, 11)] {
            let source = format!(
                r#"import json


def f(text: str, flag: bool) -> bool:
    value = json.loads(text){lookup} if flag else None
    return value is None


print(f(input(), input() == "take"))
"#
            );
            let llvm = crate::compile(&source, &crate::CompileOptions::default()).unwrap();
            assert_eq!(llvm.matches("call ptr @imre_json_loads(").count(), 1);
            let mut selects = llvm
                .lines()
                .filter(|line| line.contains("call i64 @imre_json_select("));
            let selector = selects.next().unwrap();
            assert!(selector.contains(&format!("i64 {path_bytes}, i32 256,")));
            assert!(selects.next().is_none());
        }
    }

    #[test]
    fn mixed_comparisons_keep_the_following_constructor_check() {
        let source = r#"
import json
from dataclasses import dataclass

@dataclass
class Package:
    name: str

def collect(text: str) -> list[Package]:
    data = json.loads(text)
    members = set(data["members"])
    packages = []
    for item in data["packages"]:
        if item["id"] not in members:
            continue
        if item.get("publish") == []:
            continue
        packages.append(Package(name=17))
    return packages
"#;
        let error = lower(source)
            .err()
            .expect("invalid package name was accepted");
        assert!(error.contains("expected str, got int"), "{error}");
    }

    #[test]
    fn json_schemas_resolve_class_receivers_instead_of_same_named_definitions() {
        let module = lower(include_str!(
            "../../../../tests/fixtures/json_records/class_schemas.py"
        ))
        .unwrap();
        assert_eq!(module.json_records.len(), 1);
        assert_eq!(module.json_records[0].class, 1);
    }

    #[test]
    fn json_schema_expressions_do_not_use_annotation_only_names() {
        for schema in [
            "\"Record\"",
            "list[\"Record\"]",
            "dict[\"str\", Record]",
            "list[cls.Union[int, None]]",
        ] {
            let source = format!(
                "import typing as cls\nfrom imre.json import decode\nclass Record:\n    value: int\n    def __init__(self, value: int) -> None:\n        self.value = value\n    @classmethod\n    def parse(cls, text: str) -> None:\n        decode(text, {schema})\n"
            );
            let message = lower(&source).err().expect("runtime schema was accepted");
            assert!(
                message.contains("unshadowed static type expressions"),
                "{message}"
            );
        }
    }

    #[test]
    fn json_schemas_keep_required_fields_and_fresh_defaults_distinct() {
        let module = lower(
            r#"
import imre.json
class Item:
    name: str
    amount: int
    note: str | None
    def __init__(self, name: str, amount: int = -7, note: str | None = None) -> None:
        self.note = note
        self.amount = amount
        self.name = name
class Report:
    items: list[Item]
    def __init__(self, items: list[Item] | None = None) -> None:
        self.items = [] if items is None else items
report = imre.json.decode("{}", Report)
"#,
        )
        .unwrap();
        assert_eq!(module.json_records.len(), 2);
        let item = &module.json_records[0];
        assert_eq!(item.class, 0);
        assert_eq!(
            item.fields
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["name", "amount", "note"]
        );
        assert!(item.fields[0].default.is_none());
        assert!(matches!(&item.fields[1].default, Some(JsonDefault::Int(value)) if value == "-7"));
        assert!(matches!(item.fields[2].default, Some(JsonDefault::None)));
        assert!(matches!(
            module.json_records[1].fields[0].default,
            Some(JsonDefault::EmptyList)
        ));
    }

    #[test]
    fn json_rejects_computed_constructor_writes_without_restricting_other_classes() {
        for assignment in ["value + 1", "int(value)", "abs(value)"] {
            let class = format!(
                "class Item:\n    value: int\n    def __init__(self, value: int) -> None:\n        self.value = {assignment}\n"
            );
            assert!(lower(&format!("{class}print(Item(1).value)\n")).is_ok());
            let error = lower(&format!(
                "from imre.json import decode\n{class}item = decode(\"{{}}\", Item)\n"
            ))
            .err()
            .unwrap();
            assert!(
                error.contains("JSON constructors may only copy matching fields"),
                "{error}"
            );
        }
        let error = lower(
            r#"
from imre.json import decode
class Item:
    value: float
    def __init__(self, value: float = 1e999) -> None:
        self.value = value
item = decode("{}", Item)
"#,
        )
        .err()
        .unwrap();
        assert!(error.contains("finite scalar literals"), "{error}");
    }
}
