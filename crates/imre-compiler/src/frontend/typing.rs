//! Preserve source function identities, metadata and typing's overload registry.
use super::*;
use crate::types::FunctionSite;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use std::collections::BTreeMap;
use std::result::Result;

struct Sites<'a> {
    types: &'a Types,
    keep_docstrings: bool,
    module: ModuleId,
    name: &'a str,
    line_starts: Vec<usize>,
    scope: Vec<String>,
}
impl<'a> Visitor<'a> for Sites<'_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        match stmt.classify() {
            ast::StmtKind::FunctionDef(node) => {
                self.scope.push(node.name().to_string());
                let start = node
                    .decorator_list()
                    .first()
                    .map_or(node.range().start(), |d| d.range().start());
                let line = self
                    .line_starts
                    .partition_point(|&offset| offset <= start.to_usize())
                    as u32;
                self.types.add_function_site(
                    self.module,
                    node.name().range().start().to_u32(),
                    FunctionSite {
                        module: self.name.into(),
                        qualname: self.scope.join("."),
                        doc: self
                            .keep_docstrings
                            .then(|| docstring(node.body()))
                            .flatten(),
                        line,
                    },
                );
                self.scope.push("<locals>".into());
                self.visit_body(node.body());
                self.scope.pop();
                self.scope.pop();
            }
            ast::StmtKind::ClassDef(node) => {
                self.scope.push(node.name().to_string());
                self.visit_body(node.body());
                self.scope.pop();
            }
            _ => walk_stmt(self, stmt.classify()),
        }
    }
}

pub(super) fn collect_sites(graph: &SourceGraph, types: &Types) {
    // A function may reach an erased value or a dictionary without
    // any syntactically visible metadata lookup in this module graph.
    // Index declarations independently of spelling and use the final
    // IR target proof to decide which runtime records need metadata.
    for (id, m) in graph.modules.iter().enumerate() {
        Sites {
            types,
            keep_docstrings: graph.python_optimization() < 2,
            module: id,
            name: if id == graph.entry {
                "__main__"
            } else {
                &m.name
            },
            line_starts: std::iter::once(0)
                .chain(m.source.match_indices('\n').map(|(i, _)| i + 1))
                .collect(),
            scope: vec![],
        }
        .visit_body(m.parsed.syntax().body());
    }
}

/// The overload registry affects lowering. Keep the optional symbol map
/// separate, even when the program also uses typing.get_overloads.
pub(super) fn profile_sites(
    graph: &SourceGraph,
    definitions: &[FunctionDefinition<'_>],
) -> crate::ProfileSites {
    let sites = Types::default();
    collect_sites(graph, &sites);
    definitions
        .iter()
        .filter_map(|(module, function, signature)| {
            let id = signature.id;
            sites.bind_function_site(*module, function.node().name().range().start().to_u32(), id);
            Some((id, sites.function_site(id)?))
        })
        .collect()
}

/// An inert annotated stub evaluates to None if the original function itself
/// is retrieved. The decorator changes the public binding to a raising dummy.
pub(super) fn strip_overload(def: &mut Declaration<'_>) {
    let node = def.node();
    let mut edit = FunctionEdit::new(node);
    edit.decorators = Some(Default::default());
    if annotations::inert_body(node) {
        edit.returns = Some(None);
        edit.body=Some(edit.builder.copy_nodes(node.body().iter().filter(|s|
            !matches!(s.classify(),ast::StmtKind::Expr(e) if e.value().is_ellipsis_literal_expr()))));
    }
    *def = edit.finish();
}

pub(super) fn is_dummy(graph: &SourceGraph, binding: Option<Binding>) -> bool {
    matches!(binding, Some(Binding::Intrinsic(Intrinsic::OverloadDummy)))
        || matches!(binding, Some(Binding::Definition(d)) if graph.modules[d.module].overloads.contains(&d.statement))
}

/// Both representations own the same callable record. A whole-program check
/// below proves every possible registered source has the requested signature.
pub(super) fn typed_function(value: Expr, signature: Type) -> Expr {
    Expr {
        ty: signature,
        kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
    }
}

pub(super) fn dummy() -> Expr {
    Expr {
        ty: Type::OverloadStub,
        kind: ExprKind::Builtin(Builtin::Typing(ir::TypingOperation::Dummy), vec![]),
    }
}

#[derive(Clone, Copy)]
pub(super) enum ListHints {
    Declared,
    Settled,
}

/// A parameter annotated Callable[..., Any] may also be an instance
/// with a real __call__ method. A resolved isinstance guard supplies
/// a candidate record arm, never evidence that the actual argument
/// has that type. Calls must satisfy the union and uses must narrow it.
pub(super) fn guarded_callable(
    info: &ClassInfo,
    module: ModuleId,
    definition: ast::StmtFunctionDef<'_>,
    parameter: &str,
) -> Option<Type> {
    let mut record = None;
    for stmt in definition.body() {
        let ast::StmtKind::If(test) = stmt.classify() else {
            continue;
        };
        let condition = match test.test().classify() {
            ast::ExprKind::UnaryOp(op) if op.op() == ast::UnaryOp::Not => op.operand(),
            expr => expr.view(),
        };
        let ast::ExprKind::Call(call) = condition.classify() else {
            continue;
        };
        let Some((ast::ExprKind::Name(name), tested)) = call
            .arguments()
            .args()
            .as_array()
            .map(|[node0, node1]| (node0.classify(), node1))
        else {
            continue;
        };
        if name.id() != parameter
            || !call.arguments().keywords().is_empty()
            || !info.graph.reads_builtin(module, call.func(), "isinstance")
        {
            continue;
        }
        let Some(Binding::Definition(target)) = info.graph.resolve(module, tested) else {
            continue;
        };
        let Some(&class) = info.declarations.ids.get(&target) else {
            continue;
        };
        if info.declarations.instance(class) != Type::Class(class)
            || !info.declarations.definitions[class]
                .concrete_methods
                .contains("__call__")
        {
            continue;
        }
        let (_, method) = info.source_method(class, "__call__")?;
        if method.is_async()
            || !method.decorator_list().is_empty()
            || method.type_params().is_some()
            || record.replace(class).is_some_and(|other| other != class)
        {
            return None;
        }
    }
    info.types
        .declared_union(&[Type::Class(record?), Type::FunctionValue])
}

/// An attribute written as [] needs a list layout before its first append.
/// A direct append of an annotated parameter supplies a candidate, never a
/// proof. Every read and write is checked with that invariant list type.
/// Different element layouts for the same public name are ambiguous.
pub(super) fn collect_list_hints(
    types: &Types,
    definition: ast::StmtFunctionDef<'_>,
    signature: &Signature,
    pass: ListHints,
) {
    if !signature.params.iter().any(|param| {
        matches!(param.ty, Type::FunctionValue | Type::Callable(_))
            || types.record_or_callback(param.ty)
    }) {
        return;
    }

    struct Appends<'a> {
        types: &'a Types,
        signature: &'a Signature,
        annotated: Option<ast::Parameters<'a>>,
    }

    impl Appends<'_> {
        fn parameter(&self, operand: ast::Expr<'_>) -> Option<Type> {
            let name = operand.as_name_expr()?.id();
            if let Some(parameters) = self.annotated
                && !parameters.iter_non_variadic().any(|parameter| {
                    parameter.name().as_str() == name && parameter.annotation().is_some()
                })
            {
                return None;
            }
            self.signature
                .params
                .iter()
                .find(|p| p.name == name)
                .map(|p| p.ty)
                .filter(|ty| self.annotated.is_none() || *ty != Type::Unrepresented)
        }
    }

    impl<'a> Visitor<'a> for Appends<'_> {
        fn visit_stmt(&mut self, statement: ast::Stmt<'a>) {
            if !matches!(
                statement.classify(),
                ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_)
            ) {
                walk_stmt(self, statement.classify());
            }
        }

        fn visit_expr(&mut self, expression: ast::Expr<'a>) {
            if let ast::ExprKind::Call(call) = expression.classify()
                && let ast::ExprKind::Attribute(method) = call.func().classify()
                && method.attr().as_str() == "append"
                && let ast::ExprKind::Attribute(attr) = method.value().classify()
                && let Some(receiver) = self.parameter(attr.value())
                && (matches!(receiver, Type::FunctionValue | Type::Callable(_))
                    || self.types.record_or_callback(receiver))
                && call.arguments().keywords().is_empty()
                && let Some([item]) = call.arguments().args().as_array()
                && let Some(element) = self.parameter(item)
                && !reserved_function_attribute(attr.attr().as_str())
            {
                self.types
                    .suggest_function_list(attr.attr().as_str(), element);
            }
            if !matches!(expression.classify(), ast::ExprKind::Lambda(_)) {
                walk_expr(self, expression.classify());
            }
        }
    }

    let annotated: Option<ast::Parameters<'_>> = match pass {
        ListHints::Declared => Some(definition.parameters()),
        ListHints::Settled => None,
    };
    Appends {
        types,
        signature,
        annotated,
    }
    .visit_body(definition.body());
}

/// Built-in function/type descriptors and the two separately represented
/// wrapper attributes do not follow an ordinary function dictionary lookup.
pub(super) fn reserved_function_attribute(name: &str) -> bool {
    matches!(
        name,
        "__annotate__"
            | "__annotations__"
            | "__builtins__"
            | "__call__"
            | "__class__"
            | "__closure__"
            | "__code__"
            | "__defaults__"
            | "__delattr__"
            | "__dict__"
            | "__dir__"
            | "__doc__"
            | "__eq__"
            | "__format__"
            | "__ge__"
            | "__get__"
            | "__getattribute__"
            | "__getstate__"
            | "__globals__"
            | "__gt__"
            | "__hash__"
            | "__init__"
            | "__init_subclass__"
            | "__kwdefaults__"
            | "__le__"
            | "__lt__"
            | "__module__"
            | "__name__"
            | "__ne__"
            | "__new__"
            | "__qualname__"
            | "__reduce__"
            | "__reduce_ex__"
            | "__repr__"
            | "__setattr__"
            | "__sizeof__"
            | "__str__"
            | "__subclasshook__"
            | "__type_params__"
            | "__wrapped__"
            | "__deprecated__"
    )
}

impl Checker<'_> {
    /// A list may outlive the function or be shared with a second function.
    /// The same name must have a consistent representation at every site.
    pub(super) fn function_list(&self, receiver: Type, name: &str) -> Option<Type> {
        if !self.types.has_reflected_functions()
            || !matches!(receiver, Type::FunctionValue | Type::Callable(_))
        {
            return None;
        }
        self.function_list_layout(name).ok()
    }

    /// The collector follows values of ordinary dictionaries, lists,
    /// concrete record words and checked object boxes. A callable owns
    /// its actual context, which may differ for identical signatures.
    /// Set elements and dictionary keys must remain detached because
    /// the trial cannot inspect them. Track both paths independently.
    fn untracked_payload(&self, root: Type) -> Option<(Type, Option<(usize, usize)>)> {
        let mut pending = vec![(root, true, None)];
        let mut seen = HashSet::new();
        while let Some((ty, traced, at)) = pending.pop() {
            if !seen.insert((ty, traced)) {
                continue;
            }
            match ty {
                Type::None
                | Type::Bool
                | Type::Int
                | Type::Float
                | Type::Str
                | Type::StrLiteral(_)
                // BuiltinClass uses the string owner ABI (word kind 11).
                | Type::BuiltinClass
                | Type::Bytes
                | Type::RegexMatch
                | Type::Enum(_)
                | Type::StrEnum(_)
                | Type::IntEnum(_)
                | Type::FrozenInts
                | Type::FrozenStrings
                | Type::PlainObject
                | Type::ListInt => {}
                Type::Callable(_) | Type::FunctionValue | Type::ObjectValue if traced => {}
                Type::Class(id) if traced && !self.types.is_value_struct(ty) => {
                    let Some(fields) = self.classes.fields.get(id) else {
                        return Some((ty, at));
                    };
                    pending.extend(
                        fields
                            .iter()
                            .enumerate()
                            .map(|(slot, &field)| (field, true, Some((id, slot)))),
                    );
                    pending.extend(
                        self.types
                            .concrete_subclasses(id)
                            .iter()
                            .map(|&child| (child, true, at)),
                    );
                }
                Type::Dict(_) => {
                    let Some((key, value)) = self.types.plain_dict(ty) else {
                        return Some((ty, at));
                    };
                    pending.extend([(key, false, at), (value, traced, at)]);
                }
                Type::Set(_) => {
                    pending.extend(
                        self.types
                            .children(ty)
                            .into_iter()
                            .map(|child| (child, false, at)),
                    );
                }
                Type::Optional(_) | Type::Union(_) | Type::List(_) => {
                    pending.extend(
                        self.types
                            .children(ty)
                            .into_iter()
                            .map(|child| (child, traced, at)),
                    );
                }
                _ if self.types.is_plain_or_declared_tuple(ty) => {
                    pending.extend(
                        self.types
                            .children(ty)
                            .into_iter()
                            .map(|child| (child, traced, at)),
                    );
                }
                _ => return Some((ty, at)),
            }
        }
        None
    }

    pub(super) fn function_list_layout(&self, name: &str) -> Result<Type, String> {
        let element = self.types.function_list_item(name).ok_or_else(|| {
            format!("function attribute {name:?} has no unambiguous list element type")
        })?;
        let list = self.types.list(element);
        if !matches!(list, Type::List(_)) || self.types.is_value_struct(element) {
            return Err(format!(
                "function attribute {name:?} requires a reference list layout"
            ));
        }
        if let Type::Class(id) = element {
            for (sub, decl) in self.classes.declarations.definitions.iter().enumerate() {
                if sub != id && !self.classes.declarations.subclass(sub, id) {
                    continue;
                }
                if let Some((slot, bad, location)) = self.classes.fields[sub]
                    .iter()
                    .enumerate()
                    .find_map(|(slot, &ty)| {
                        self.untracked_payload(ty).map(|(bad, at)| (slot, bad, at))
                    })
                {
                    let field = decl
                        .fields
                        .get(slot)
                        .map_or("<inferred>", |field| field.name.as_str());
                    let via = location.map_or_else(String::new, |(id, index)| {
                        let nested = self.classes.declarations.definitions[id]
                            .fields
                            .get(index)
                            .map_or("<inferred>", |f| f.name.as_str());
                        format!(" via {}.{nested}", self.type_name(Type::Class(id)))
                    });
                    return Err(format!(
                        "function attribute {name:?} has an unproved ownership path through {}.{field}{via} ({})",
                        self.type_name(Type::Class(sub)),
                        self.type_name(bad)
                    ));
                }
            }
        } else if self.untracked_payload(element).is_some() {
            return Err(format!(
                "function attribute {name:?} cannot own items of type {}",
                self.type_name(element)
            ));
        }
        Ok(list)
    }
}

/// A literal type argument is inert even when the two named arguments
/// are reversed. The value is returned unchanged, irrespective of what
/// the string claims. Reject unpacking and ambiguous argument bindings.
pub(super) fn cast_arguments(call: ast::ExprCall<'_>) -> Option<(ast::Expr<'_>, ast::Expr<'_>)> {
    let named = |arg: ast::Keyword<'_>, name: &str| {
        arg.arg().as_ref().is_some_and(|id| id.as_str() == name)
    };
    let (target, value) = match (call.arguments().args(), call.arguments().keywords()) {
        (items0, items1)
            if let Some([target, value]) = items0.as_array()
                && let Some([]) = items1.as_array() =>
        {
            (target, value)
        }
        (items0, items1)
            if let Some([target]) = items0.as_array()
                && let Some([value]) = items1.as_array()
                && named(value, "val") =>
        {
            (target, value.value())
        }
        (items0, items1)
            if let Some([]) = items0.as_array()
                && let Some([target, value]) = items1.as_array()
                && named(target, "typ")
                && named(value, "val") =>
        {
            (target.value(), value.value())
        }
        (items0, items1)
            if let Some([]) = items0.as_array()
                && let Some([value, target]) = items1.as_array()
                && named(target, "typ")
                && named(value, "val") =>
        {
            (target.value(), value.value())
        }
        _ => return None,
    };
    (!target.is_starred_expr() && !value.is_starred_expr()).then_some((target, value))
}

/// A cast is an identity call. A literal alias used at a reachable cast
/// boundary can carry a value outside the annotation. Use ordinary scalar
/// storage for that alias consistently across the module graph. Other
/// aliases, even with the same literal set, retain their own proofs.
pub(super) fn alias_layout(graph: &SourceGraph, alias: (ModuleId, usize), declared: Type) -> Type {
    let storage = match declared {
        Type::StrLiteral(_) => Type::Str,
        Type::IntLiteral(_) => Type::Int,
        Type::BoolLiteral(_) => Type::Bool,
        _ => return declared,
    };
    if graph.reachable_only()
        && graph
            .open_literal_domains
            .get_or_init(|| cast_targets(graph))
            .contains(&alias)
    {
        storage
    } else {
        declared
    }
}

fn cast_targets(graph: &SourceGraph) -> HashSet<(ModuleId, usize)> {
    struct Targets<'g> {
        graph: &'g SourceGraph,
        module: ModuleId,
        targets: HashSet<(ModuleId, usize)>,
    }

    impl<'a> Visitor<'a> for Targets<'_> {
        fn visit_expr(&mut self, expression: ast::Expr<'a>) {
            if let ast::ExprKind::Call(call) = expression.classify()
                && let Some((target, _)) = cast_arguments(call)
                && matches!(
                    target.classify(),
                    ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
                )
                && self.graph.resolve(self.module, call.func())
                    == Some(Binding::Intrinsic(Intrinsic::Cast))
                && let Some(Binding::TypeAlias(owner, index)) =
                    self.graph.resolve(self.module, target)
                && matches!(
                    self.graph.modules[owner].aliases[index],
                    crate::modules::TypeAlias::Expression(_)
                )
            {
                self.targets.insert((owner, index));
            }
            walk_expr(self, expression.classify());
        }
    }

    let mut uses = Targets {
        graph,
        module: graph.entry,
        targets: HashSet::new(),
    };
    for (module, unit) in graph.modules.iter().enumerate() {
        if !unit.is_python_source() {
            continue;
        }
        uses.module = module;
        for (statement, stmt) in unit.parsed.syntax().body().iter().enumerate() {
            match stmt.classify() {
                ast::StmtKind::FunctionDef(_)
                    if !graph.includes(DefinitionId { module, statement }) => {}
                ast::StmtKind::ClassDef(class) => {
                    for member in class.body() {
                        if let ast::StmtKind::FunctionDef(function) = member.classify()
                            && !graph.includes_method(module, function)
                        {
                            continue;
                        }
                        uses.visit_stmt(member);
                    }
                }
                _ => uses.visit_stmt(stmt),
            }
        }
    }
    uses.targets
}

pub(super) fn quoted_cast_arguments(
    call: ast::ExprCall<'_>,
) -> Option<(ast::ExprStringLiteral<'_>, ast::Expr<'_>)> {
    let (first, value) = cast_arguments(call)?;
    let literal = first.as_string_literal_expr()?;
    Some((literal, value))
}

impl Checker<'_> {
    pub(super) fn quoted_cast<'a>(
        &self,
        expression: ast::Expr<'a>,
    ) -> Option<(ast::ExprStringLiteral<'a>, ast::Expr<'a>)> {
        let ast::ExprKind::Call(call) = expression.classify() else {
            return None;
        };
        if !self.has_static_namespace_root(call.func())
            || self.resolve(call.func()) != Some(Binding::Intrinsic(Intrinsic::Cast))
        {
            return None;
        }
        quoted_cast_arguments(call)
    }
}

pub(super) fn attribute_index(name: &str) -> Option<u32> {
    Some(match name {
        "__module__" => 0,
        "__qualname__" => 1,
        "__name__" => 2,
        "__deprecated__" => 3,
        _ => return None,
    })
}

impl Checker<'_> {
    pub(super) fn typing_overload(
        &mut self,
        call: ast::ExprCall<'_>,
        intrinsic: Intrinsic,
    ) -> phase::Result<Expr, String> {
        use ir::TypingOperation as Op;
        let result = |ty, op, args| Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Typing(op), args),
        };
        if intrinsic == Intrinsic::ClearOverloads {
            if !call.arguments().args().is_empty() || !call.arguments().keywords().is_empty() {
                return Err(error(
                    self.source,
                    &call,
                    "clear_overloads() takes no arguments",
                ));
            }
            return Ok(result(Type::None, Op::Clear, vec![]));
        }
        let argument = match (&call.arguments().args(), &call.arguments().keywords()) {
            (items0, items1)
                if let Some([value]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                value
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_ref().is_some_and(|s| s.as_str() == "func") =>
            {
                kw.value()
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "typing overload operations require one function",
                ));
            }
        };
        let register = intrinsic == Intrinsic::Overload;
        let ret = if register {
            Type::OverloadStub
        } else {
            self.types.list(Type::FunctionRef)
        };
        if let Some(name @ ("sum" | "print")) = self.builtin_name(argument) {
            let text = |v: &str| Expr {
                ty: Type::Str,
                kind: ExprKind::Str(v.into()),
            };
            return Ok(result(
                ret,
                if register {
                    Op::RegisterBuiltin
                } else {
                    Op::GetBuiltin
                },
                vec![text("builtins"), text(name)],
            ));
        }
        let f = self.expr(argument)?;
        if f.ty == Type::Unrepresented {
            return Err(self.unsupported_builtin("typing's overload registry", &argument));
        }
        if !matches!(f.ty, Type::Callable(_) | Type::FunctionRef) {
            return Err(error(
                self.source,
                &argument,
                "typing overload operations require a known plain source function",
            ));
        }
        Ok(result(
            ret,
            if register { Op::Register } else { Op::Get },
            vec![f],
        ))
    }
}

/// Identify a freshly constructed unbound function or its module-level singleton.
fn direct_source(expr: &Expr, types: &Types) -> Option<usize> {
    let id = expr.unbound_function()?;
    (types.function_site(id).is_some()
        && types.dispatcher(expr.ty).is_none()
        && types.cache_adapter(id).is_none()
        && types.constructor_base(expr.ty).is_none())
    .then_some(id)
}

/// Only unbound source functions with a known adapter can enter an overload result.
pub(super) fn validate_functions(
    functions: &[ir::Function],
    entry: &ir::Function,
    types: &Types,
    graph: &SourceGraph,
    definitions: &[DefinitionId],
    targets: &crate::callables::TargetCollector,
    class_fields: &[Vec<Type>],
) -> Result<(), String> {
    let mut reflected = HashSet::new();
    let mut copies = HashSet::new();
    let mut indirect = BTreeMap::<usize, Vec<&Expr>>::new();
    let mut direct = HashSet::new();
    let mut registered = HashSet::new();
    let mut recovered = HashSet::new();
    let mut erased_sources = HashSet::new();
    let mut observes_erased = false;
    let mut boxed = HashSet::new();
    let mut tuple_functions = HashSet::new();
    let mut incompatible_union = false;
    for (id, function) in functions.iter().chain([entry]).enumerate() {
        ir::walk_expressions(&function.body, &mut |e| {
            // Retaining or displaying a tuple needs the concrete function's
            // metadata, never an erased calling convention. Named exceptions
            // can store the tuple directly, even without a read of .args.
            let tuple = match &e.kind {
                ExprKind::Builtin(Builtin::BoxValue, values) => Some(values[0].ty),
                ExprKind::Builtin(
                    Builtin::NamedException {
                        message_field,
                        tuple_args: true,
                        ..
                    },
                    values,
                ) => {
                    let Type::Class(id) = values[0].ty else {
                        unreachable!()
                    };
                    Some(class_fields[id][*message_field])
                }
                _ => None,
            };
            if let Some(ty) = tuple
                && types.is_plain_tuple(ty)
                && let Some(fields) = types.fields(ty)
            {
                for field in fields {
                    if matches!(field, Type::Callable(_)) {
                        reflected.insert(field);
                        tuple_functions.insert(field);
                    }
                }
                return;
            }
            let operand = match &e.kind {
                ExprKind::Builtin(Builtin::FunctionWrappedSet { assigned, updated }, args) => {
                    if *assigned || *updated {
                        copies.insert((e.ty, args[1].ty));
                    }
                    return;
                }
                ExprKind::Builtin(Builtin::BoxValue, args)
                    if matches!(args[0].ty, Type::Callable(_)) =>
                {
                    boxed.insert(args[0].ty);
                    reflected.insert(args[0].ty);
                    return;
                }
                ExprKind::Builtin(Builtin::UnionInject, args)
                    if types.payload(args[0].ty).unwrap_or(args[0].ty) == Type::ObjectValue =>
                {
                    if let Some(target) = types.value_callback(e.ty) {
                        incompatible_union |= !types.nullary_object_callback(target);
                    }
                    return;
                }
                ExprKind::Builtin(Builtin::RecordView, args)
                    if e.ty == Type::FunctionValue && matches!(args[0].ty, Type::Callable(_)) =>
                {
                    erased_sources.insert(args[0].ty);
                    return;
                }
                ExprKind::Builtin(Builtin::Typing(op), args) => {
                    use ir::TypingOperation::*;
                    let receiver = match op {
                        Register | Get | Doc | Attr(_) | GetList | HasList | DeleteList => &args[0],
                        SetAttr(_) | SetList => &args[1],
                        _ => return,
                    };
                    if receiver.ty == Type::FunctionValue {
                        observes_erased = true;
                        return;
                    }
                    if !matches!(receiver.ty, Type::Callable(_)) {
                        return;
                    }
                    if *op == Register {
                        registered.insert(receiver.ty);
                    }
                    receiver
                }
                ExprKind::Builtin(Builtin::RecordView, args)
                    if args[0].ty == Type::FunctionRef && matches!(e.ty, Type::Callable(_)) =>
                {
                    recovered.insert(e.ty);
                    return;
                }
                _ => return,
            };
            reflected.insert(operand.ty);
            if let Some(source) = direct_source(operand, types) {
                direct.insert(source);
            } else {
                indirect.entry(id).or_default().push(operand);
            }
        });
    }
    let safe: HashSet<_> = reflected
        .iter()
        .chain(&erased_sources)
        .copied()
        .filter(|&ty| {
            types.dispatcher(ty).is_none()
                && types.constructor_base(ty).is_none()
                && targets.plain_sources(ty, |function| {
                    types.function_site(function).is_some()
                        && types.cache_adapter(function).is_none()
                })
        })
        .collect();
    let factories = targets.factory_layouts(types);
    if tuple_functions
        .difference(&safe)
        .any(|ty| !factories.contains(ty))
    {
        return Err("boxed tuple fields require known unbound source functions or a closed set of class constructors".into());
    }
    // A provider may be routed through an alias or a mutable mapping.
    // Repacking an erased owner into a tagged union is sound only if
    // that union calls the function with the same ABI.
    if !boxed.is_empty() && incompatible_union {
        return Err("an erased callback cannot enter an incompatible callable union".into());
    }
    let mut providers = HashSet::new();
    for ty in boxed {
        if !types.nullary_object_callback(ty) || !safe.contains(&ty) {
            return Err(
                "erased callable values require a closed nullary function returning object".into(),
            );
        }
        providers.extend(targets.stored_targets(ty).map(|target| target.function));
    }
    // A Callable[..., Any] loses the precise call ABI. Every source
    // signature that enters it must still own a metadata-bearing
    // unbound function. FunctionViews separately checks target closure.
    if observes_erased {
        if erased_sources.iter().any(|ty| !safe.contains(ty)) {
            return Err(
                "function metadata requires plain source functions with known declarations".into(),
            );
        }
        reflected.extend(erased_sources);
    }
    // The public link needs no metadata copies when no operation can
    // see them. Require a uniform source layout only for observed copies.
    let mut observed = HashSet::new();
    for (wrapper, wrapped) in copies {
        if reflected.contains(&wrapper) {
            if wrapper != wrapped || !targets.metadata_sources(wrapper, types) {
                return Err(
                    "copying function metadata requires compatible source functions".into(),
                );
            }
            observed.insert(wrapper);
        }
    }
    types.set_wrapper_copies(observed);
    let reflectable = reflected
        .iter()
        .copied()
        .filter(|&ty| {
            types.dispatcher(ty).is_none()
                && types.constructor_base(ty).is_none()
                && targets.metadata_sources(ty, types)
        })
        .collect::<HashSet<_>>();
    indirect.retain(|_, operands| {
        operands.retain(|value| !reflectable.contains(&value.ty));
        !operands.is_empty()
    });
    // All source declarations have already been checked. A closed native body with no
    // incoming call needs a callable layout only if the entry can publish its definition.
    let entry_may_call = graph.entry_may_call();
    crate::callables::retain_unproven_operands(
        functions,
        entry,
        types,
        &mut indirect,
        |_| None,
        |value| direct_source(value, types).is_some(),
        |id| definitions.get(id).is_none_or(&entry_may_call),
    );
    if !indirect.is_empty() {
        return Err(
            "function metadata and typing overloads require plain source functions for every possible argument".into(),
        );
    }
    if !recovered.is_empty() && (registered.len() != 1 || recovered != registered) {
        return Err(
            "calling a retrieved overload requires one proven registered source signature".into(),
        );
    }
    // Exclude actual bound methods. A lifted closure has its own attribute row.
    for ty in &reflected {
        direct.extend(
            targets
                .stored_targets(*ty)
                .filter(|target| !target.bound || types.is_source_closure(target.function))
                .map(|target| target.function),
        );
    }
    reflected.retain(|ty| safe.contains(ty));
    types.set_reflected_functions(reflected, direct, providers, factories);
    Ok(())
}
