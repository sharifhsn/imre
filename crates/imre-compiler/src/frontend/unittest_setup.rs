//! Instance attributes with explicit runtime presence, including fields
//! first assigned by a native TestCase fixture.
//! Constructing a case leaves these slots absent. Completing each assignment
//! publishes its value, independently of whether the rest of setUp succeeds.

use std::collections::BTreeMap;

use ruff_python_ast::visitor::{Visitor, walk_stmt};

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Field {
    ready: Option<usize>,
    pub(super) value: usize,
    pub(super) ty: Type,
    pub(super) shared: Option<class_data::Shadow>,
}

impl Field {
    /// Ordinary inferred attributes cannot be confused with a class shadow,
    /// a slot that accepts None, or a descriptor. With Python integers
    /// the unused zero word represents absence, including for 0 (encoded
    /// as 1). A raw i64 needs every bit pattern, including zero.
    pub(super) fn inferred(
        layout: &mut Vec<Type>,
        types: &Types,
        ty: Type,
        graph: &SourceGraph,
    ) -> Self {
        let raw = graph.policy.wraps_integers() && !graph.plain_native;
        let ready = if ty == Type::Int && !raw {
            None
        } else {
            let slot = layout.len();
            layout.push(Type::Bool);
            Some(slot)
        };
        let value = layout.len();
        layout.push(if ready.is_none() {
            types.optional(ty)
        } else {
            ty
        });
        Self {
            ready,
            value,
            ty,
            shared: None,
        }
    }

    pub(super) fn independent_integer(self) -> bool {
        self.ty == Type::Int && self.ready.is_some() && self.shared.is_none()
    }

    fn raw(self, types: &Types, owner: Expr) -> Expr {
        let ty = if self.ready.is_none() {
            types.optional(self.ty)
        } else {
            self.ty
        };
        Expr {
            ty,
            kind: ExprKind::Field(Box::new(owner), self.value),
        }
    }

    pub(super) fn present(self, types: &Types, owner: Expr) -> Expr {
        if let Some(ready) = self.ready {
            return Expr {
                ty: Type::Bool,
                kind: ExprKind::Field(Box::new(owner), ready),
            };
        }
        Expr::not(Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsNone, vec![self.raw(types, owner)]),
        })
    }

    fn read(self, types: &Types, owner: Expr) -> Expr {
        if let Some(shared) = self.shared {
            return shared.payload(&owner);
        }
        let value = self.raw(types, owner);
        if self.ready.is_none() {
            Expr {
                ty: self.ty,
                kind: ExprKind::Unwrap(Box::new(value)),
            }
        } else {
            value
        }
    }
}

pub(super) type Slots = Vec<HashMap<String, Field>>;

struct Writes<'a> {
    receiver: &'a str,
    assignments: Vec<(&'a str, ast::Expr<'a>)>,
    appends: Vec<(&'a str, ast::Expr<'a>)>,
    indexed: Vec<&'a str>,
}

impl<'a> Visitor<'a> for Writes<'a> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if matches!(
            stmt.classify(),
            ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_)
        ) {
            return;
        }
        if let ast::StmtKind::Assign(assign) = stmt.classify() {
            for target in assign.targets() {
                if let ast::ExprKind::Subscript(sub) = target.classify()
                    && let Some(name) = crate::classes::receiver_field(sub.value(), self.receiver)
                {
                    self.indexed.push(name);
                }
                if let ast::ExprKind::Attribute(attr) = target.classify()
                    && attr
                        .value()
                        .as_name_expr()
                        .is_some_and(|n| n.id() == self.receiver)
                {
                    self.assignments
                        .push((attr.attr().as_str(), assign.value()));
                }
            }
        }
        if let ast::StmtKind::Expr(statement) = stmt.classify()
            && let Some(call) = statement.value().as_call_expr()
            && let Some(method) = call.func().as_attribute_expr()
            && method.attr().as_str() == "append"
            && call.arguments().keywords().is_empty()
            && let Some([item]) = call.arguments().args().as_array()
            && let Some(field) = crate::classes::receiver_field(method.value(), self.receiver)
        {
            self.appends.push((field, item));
        }
        walk_stmt(self, stmt.classify());
    }
}

/// Resolve only results which have a closed Python type. The ordinary expression
/// checker still checks the call, its arguments and every subsequent assignment.
fn value_type(
    graph: &SourceGraph,
    module: usize,
    classes: &Classes,
    types: &Types,
    value: ast::Expr<'_>,
) -> Option<Type> {
    Some(match value.classify() {
        ast::ExprKind::StringLiteral(_) => Type::Str,
        ast::ExprKind::BytesLiteral(_) => Type::Bytes,
        ast::ExprKind::BooleanLiteral(_) => Type::Bool,
        ast::ExprKind::NoneLiteral(_) => Type::None,
        ast::ExprKind::NumberLiteral(n) => match n.value() {
            ast::Number::Int(_) => Type::Int,
            ast::Number::Float(_) => Type::Float,
            _ => return None,
        },
        ast::ExprKind::Call(c)
            if graph.reads_builtin(module, c.func(), "dict")
                && c.arguments().keywords().is_empty()
                && let Some([env @ ast::ExprKind::Attribute(mapping)]) = c
                    .arguments()
                    .args()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && graph
                    .session
                    .is_stdlib_module(module, mapping.value(), "os") =>
        {
            let item = match graph.resolve(module, env.view()) {
                Some(Binding::Intrinsic(Intrinsic::Environ)) => Type::Str,
                Some(Binding::Intrinsic(Intrinsic::EnvironBytes)) => Type::Bytes,
                _ => return None,
            };
            types.dict(item, item)
        }
        ast::ExprKind::Call(c) => {
            let Binding::Definition(def) = graph.resolve(module, c.func())? else {
                return None;
            };
            if let Some(&id) = classes.ids.get(&def) {
                Type::Class(id)
            } else {
                let ast::StmtKind::FunctionDef(f) = graph.modules[def.module]
                    .parsed
                    .syntax()
                    .body()
                    .at(def.statement)
                    .classify()
                else {
                    return None;
                };
                if !f.decorator_list().is_empty() || f.is_async() {
                    return None;
                }
                annotation_in_class(f.returns()?, graph, def.module, classes, types, None).ok()?
            }
        }
        _ => return None,
    })
}

mod method_fields;
mod property_fields;
mod typed_attributes;

/// A base-typed access uses one offset for every possible receiver.
/// Append after existing fields and hidden slots. A hole is a plain
/// non-owning word, safe to destroy in a partially initialized object.
fn reserve_group(
    group: &[usize],
    fields: &mut [Vec<Type>],
    slots: &mut Slots,
    types: &Types,
    name: &str,
    ty: Type,
    overlaps: bool,
) {
    let end = group.iter().map(|&id| fields[id].len()).max().unwrap();
    let shared = overlaps.then(|| class_data::Shadow::new(end, end + 1, ty, types));
    let field = Field {
        ready: Some(end),
        value: end + 1,
        ty,
        shared,
    };
    let storage = if overlaps { types.optional(ty) } else { ty };
    for &id in group {
        fields[id].resize(end, Type::Bool);
        fields[id].extend([Type::Bool, storage]);
        slots[id].insert(name.to_owned(), field);
    }
}

/// Reserve the same private offsets on related cases: a base helper can read a
/// field first written by a subclass. Existing fields and descriptors keep their
/// ordinary access path. These slots participate in the usual ownership checks.
pub(super) fn slots(
    graph: &SourceGraph,
    types: &Types,
    classes: &mut Classes,
    fields: &mut [Vec<Type>],
) -> std::result::Result<Slots, String> {
    let mut slots = vec![HashMap::new(); fields.len()];
    // A slotted receiver can survive a failed constructor. A plain
    // class can also declare attributes never initialized by its constructor.
    // Separate presence from a stored zero, false or Python None.
    for (id, class) in classes.definitions.iter().enumerate() {
        if class.pending_slots.is_empty() {
            continue;
        }
        let inherited = class
            .storage_base
            .map_or(0, |base| classes.definitions[base].fields.len());
        for (value, declaration) in class.fields.iter().enumerate() {
            if !class.pending_slots.contains(&declaration.name) {
                continue;
            }
            let ty = fields[id][value];
            let supported = if !class.fixed_slots {
                // Zeroed references are safe for cleanup. Reads still
                // require the separate ready bit, including for streams.
                matches!(
                    types.payload(ty).unwrap_or(ty),
                    Type::Int
                        | Type::Bool
                        | Type::Float
                        | Type::Str
                        | Type::Bytes
                        | Type::TextIO
                        | Type::BinaryIO
                )
            } else {
                types.payload(ty).is_some()
            };
            if value < inherited
                || !supported
                || !matches!(declaration.ty, crate::classes::FieldType::Annotation(_))
                || declaration.default.is_some()
                || declaration.weak_proxy
            {
                return Err(graph.modules[declaration.module].error(&declaration.ty,
                    if !class.fixed_slots {
                        "an annotation without an initializing store requires a scalar or stream field"
                    } else {
                        "publishing an incomplete instance requires own optional slots with explicit annotations"
                    }));
            }
            let ready = fields[id].len();
            fields[id].push(Type::Bool);
            slots[id].insert(
                declaration.name.clone(),
                Field {
                    ready: Some(ready),
                    value,
                    ty,
                    shared: None,
                },
            );
        }
    }
    method_fields::collect(graph, types, classes, fields, &mut slots);
    property_fields::collect(graph, types, classes, fields, &mut slots);
    let Some(case) = classes.definitions.iter().position(|c| {
        let m = &graph.modules[c.definition.module];
        m.bundled && m.name == "unittest" && c.name == "TestCase"
    }) else {
        return Ok(slots);
    };
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for id in 0..classes.definitions.len() {
        let mut child = id;
        while let Some(base) = classes.definitions[child].storage_base {
            if base == case {
                groups.entry(child).or_default().push(id);
                break;
            }
            child = base;
        }
    }
    let owners: Vec<_> = classes.definitions.iter().map(|c| c.name.clone()).collect();
    for group in groups.values() {
        let mut private = HashSet::new();
        let mut names: BTreeMap<String, Option<Type>> = BTreeMap::new();
        for &id in group {
            let c = &classes.definitions[id];
            let Some(setup) = c.node().body().iter().find_map(|s| match s.classify() {
                ast::StmtKind::FunctionDef(f)
                    if f.name().as_str() == "setUp"
                        && f.decorator_list().is_empty()
                        && !f.is_async() =>
                {
                    Some(f)
                }
                _ => None,
            }) else {
                continue;
            };
            let Some(arg) = setup
                .parameters()
                .iter_positionals()
                .take_while(|p| p.is_positional_only())
                .chain(setup.parameters().iter_positional_or_keyword())
                .next()
            else {
                continue;
            };
            let mut writes = Writes {
                receiver: arg.name().as_str(),
                assignments: vec![],
                appends: Vec::new(),
                indexed: Vec::new(),
            };
            for stmt in setup.body() {
                writes.visit_stmt(stmt);
            }
            for (name, value) in writes.assignments {
                let Some(ty) = value_type(graph, c.definition.module, classes, types, value) else {
                    continue;
                };
                let name = if let Some(key) = crate::classes::private_field(&c.name, name) {
                    // A private field already owned by this class's initializer
                    // keeps its ordinary storage. An inherited spelling may denote
                    // a different lexical name and cannot stand in for a new field.
                    let inherited = c
                        .storage_base
                        .map_or(0, |base| classes.definitions[base].fields.len());
                    let initialized = c.fields[inherited..].iter().any(|f| f.name == name);
                    if group.iter().any(|&id| {
                        let def = &classes.definitions[id];
                        let declared = |member: &str| {
                            def.static_bindings.contains_key(member)
                                || def.fields.iter().any(|f| f.name == member)
                                || def.methods.iter().any(|m| m.name.as_str() == member)
                        };
                        declared(&key) || (!initialized && declared(name))
                    }) {
                        return Err(graph.modules[c.definition.module].error(
                            &value,
                            "private fixture field overlaps a declared class member",
                        ));
                    }
                    if initialized {
                        continue;
                    }
                    private.insert(key.clone());
                    key
                } else if c.fields.iter().any(|f| f.name == name)
                    || c.methods.iter().any(|m| m.name.as_str() == name)
                {
                    continue;
                } else {
                    name.to_owned()
                };
                names
                    .entry(name)
                    .and_modify(|prior| {
                        if let Some(p) = *prior
                            && p != ty
                        {
                            *prior = if p == Type::None {
                                Some(types.optional(ty))
                            } else if ty == Type::None {
                                Some(types.optional(p))
                            } else if types.payload(p) == Some(ty) {
                                Some(p)
                            } else {
                                None
                            };
                        }
                    })
                    .or_insert(Some(ty));
            }
        }
        for (name, ty) in names {
            let Some(ty) = ty else { continue };
            if callables::contains_callable(ty, types) {
                continue;
            }
            // A declared field or descriptor has its own storage and dispatch.
            // Do not invent a second interpretation on a base-typed receiver.
            if group.iter().any(|&id| {
                let c = &classes.definitions[id];
                slots[id].contains_key(&name)
                    || c.fields.iter().any(|f| f.name == name)
                    || c.methods.iter().any(|m| m.name.as_str() == name)
            }) {
                continue;
            }
            // A setup write and an ordinary instance write must publish the same
            // value. A base helper can also read a sibling without a default.
            let mut ty = ty;
            let mut overlaps = false;
            for &id in group {
                let Some(crate::classes::ClassValue::Runtime { owner, ordinal }) =
                    classes.definitions[id].static_bindings.get(&name)
                else {
                    continue;
                };
                overlaps = true;
                let ast::StmtKind::Assign(assign) = classes.definitions[classes.ids[owner]]
                    .node()
                    .body()
                    .at(*ordinal)
                    .classify()
                else {
                    unreachable!()
                };
                if let Some(default) =
                    value_type(graph, owner.module, classes, types, assign.value())
                {
                    if ty == Type::None || types.payload(default) == Some(ty) {
                        ty = types.optional(default);
                    } else if default == Type::None {
                        ty = types.optional(ty);
                    }
                }
            }
            reserve_group(group, fields, &mut slots, types, &name, ty, overlaps);
        }
        if !private.is_empty() {
            // Only source attributes mangle. An inherited method keeps its declaring
            // class, while literal getattr/attrgetter names keep their exact spelling.
            for &id in group {
                let c = &mut classes.definitions[id];
                for (method, origin) in c.methods.iter_mut().zip(&c.method_origins) {
                    crate::classes::mangle_fields(
                        &owners[classes.ids[origin]],
                        &mut method.function,
                        |key| private.contains(key),
                    );
                }
            }
        }
    }
    Ok(slots)
}

impl Checker<'_> {
    pub(super) fn setup_field(&self, ty: Type, name: &str) -> Option<Field> {
        let Type::Class(id) = ty else { return None };
        self.classes.setup_fields.get(id)?.get(name).copied()
    }

    fn missing_setup_field(&self, id: usize, name: &str) -> Statement {
        let definition = &self.classes.declarations.definitions[id];
        // A missing slot descriptor uses the qualified owner. An ordinary
        // instance with no such dictionary entry reports the short name.
        let module = definition.definition.module;
        let owner = if definition.fixed_slots
            && definition.pending_slots.contains(name)
            && module != self.graph.entry
        {
            format!("{}.{}", self.graph.modules[module].name, definition.name)
        } else {
            definition.name.clone()
        };
        Statement::raise(Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("AttributeError").unwrap(),
                message: Some(Box::new(unpacking::string(format!(
                    "'{owner}' object has no attribute '{name}'"
                )))),
            },
        })
    }

    fn late_attribute(&self, ty: Type, name: &str) -> Option<(usize, Field)> {
        let Type::Class(id) = ty else { return None };
        let class = &self.classes.declarations.definitions[id];
        if class.fixed_slots
            || !class.pending_slots.contains(name)
            || class.static_bindings.contains_key(name)
        {
            return None;
        }
        Some((id, self.setup_field(ty, name)?))
    }

    /// A cleared word must remain safe to destroy even if no later store
    /// executes. The presence check makes its private value unobservable.
    pub(super) fn delete_late_attribute(
        &mut self,
        receiver: &Expr,
        name: &str,
    ) -> Option<Statement> {
        let (id, field) = self.late_attribute(receiver.ty, name)?;
        let empty = match field.ty {
            Type::Bool => Expr::boolean(false),
            Type::Int => Expr::integer(0),
            Type::Float => Expr {
                ty: Type::Float,
                kind: ExprKind::Float(0.0),
            },
            Type::Str => unpacking::string(""),
            Type::Bytes => Expr {
                ty: Type::Bytes,
                kind: ExprKind::Bytes(Vec::new()),
            },
            ty if self.types.payload(ty).is_some() => Expr::absent(ty),
            _ => return None,
        };
        let slot = self.hidden(receiver.ty);
        let local = self.local(slot);
        let ready = field.present(self.types, local.clone());
        let clear = if let Some(flag) = field.ready {
            vec![
                Statement::set_field(local.clone(), field.value, empty),
                Statement::set_field(local, flag, Expr::boolean(false)),
            ]
        } else {
            vec![Statement::set_field(
                local,
                field.value,
                Expr::absent(self.types.optional(field.ty)),
            )]
        };
        Some(Statement::Scope {
            body: vec![
                Statement::Assign(slot, receiver.clone()),
                Statement::If(ready, clear, vec![self.missing_setup_field(id, name)]),
            ],
            clear: vec![slot],
        })
    }

    /// Both fixed and extra names evaluate the default before testing
    /// presence. Keep its actual type when a tagged alternative is needed.
    fn attribute_default(
        &mut self,
        ready: Expr,
        value: Expr,
        fallback: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let ty = if value.ty == fallback.ty
            || matches!(
                (value.ty, fallback.ty),
                (Type::Str, Type::StrLiteral(_))
                    | (Type::Bool, Type::BoolLiteral(_))
                    | (Type::Int, Type::IntLiteral(_))
            ) {
            value.ty
        } else if fallback.ty == Type::None {
            self.types.optional(value.ty)
        } else if let Some(ty) = self.types.union(&[value.ty, fallback.ty]) {
            ty
        } else {
            return Ok(None);
        };
        let yes = self.coerce(value, ty, &call)?;
        let no = self.coerce(fallback, ty, &call)?;
        Ok(Some(Expr {
            ty,
            kind: ExprKind::Conditional(Box::new(ready), Box::new(yes), Box::new(no)),
        }))
    }

    /// The optional default may itself change the selected attribute.
    /// Keep all operands alive until the call has performed its lookup.
    pub(super) fn late_attribute_builtin(
        &mut self,
        op: &str,
        args: &[Expr],
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let [receiver, key, rest @ ..] = args else {
            return Ok(None);
        };
        let ExprKind::Str(name) = &key.kind else {
            return Ok(None);
        };
        let Some((id, field)) = self.late_attribute(receiver.ty, name) else {
            return Ok(None);
        };
        self.reject_builtin_keywords(call)?;
        let mut scope = calls::ArgumentScope::default();
        let object = scope.hold(self, receiver.clone());
        let result = match (op, rest) {
            ("setattr", [value]) => {
                let value = self.coerce(value.clone(), field.ty, &call)?;
                let value = scope.hold(self, value);
                let stored = if let Some(ready) = field.ready {
                    scope
                        .body
                        .push(Statement::set_field(object.clone(), field.value, value));
                    Statement::set_field(object, ready, Expr::boolean(true))
                } else {
                    let stored = self.coerce(value, self.types.optional(field.ty), &call)?;
                    Statement::set_field(object, field.value, stored)
                };
                scope.body.push(stored);
                Expr::none()
            }
            ("delattr", []) => {
                let Some(delete) = self.delete_late_attribute(&object, name) else {
                    return Ok(None);
                };
                scope.body.push(delete);
                Expr::none()
            }
            ("getattr", [] | [_]) => {
                let ready = field.present(self.types, object.clone());
                let value = field.read(self.types, object);
                if let [default] = rest {
                    let fallback = scope.hold(self, default.clone());
                    let Some(result) = self.attribute_default(ready, value, fallback, call)? else {
                        return Ok(None);
                    };
                    result
                } else {
                    scope.body.push(Statement::If(
                        Expr::not(ready),
                        vec![self.missing_setup_field(id, name)],
                        vec![],
                    ));
                    value
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(scope.finish(result)))
    }

    pub(super) fn read_setup_field(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
        field: Field,
    ) -> Result<Expr, String> {
        let Type::Class(class) = receiver.ty else {
            unreachable!()
        };
        let name = attribute.attr().as_str();
        // The test and successful projection contain no calls, writes or
        // suspension points. Reading a local twice cannot change its owner.
        // Keep dispatch, class defaults and shared nullable storage on the
        // general path, where the missing arm can produce a value.
        if matches!(receiver.kind, ExprKind::Local(_))
            && field.shared.is_none()
            && !self.classes.declarations.definitions[class]
                .static_bindings
                .contains_key(name)
            && self
                .classes
                .declarations
                .concrete_layouts(class)
                .all(|id| id == class)
        {
            let ready = field.present(self.types, receiver.clone());
            let result = field.read(self.types, receiver);
            return Ok(Expr::scope(
                vec![Statement::If(
                    ready,
                    vec![],
                    vec![self.missing_setup_field(class, name)],
                )],
                result,
                vec![],
            ));
        }
        let object = self.hidden(receiver.ty);
        let result = self.hidden(field.ty);
        let local = self.local(object);
        let absent = |checker: &mut Self, id: usize| -> Result<Statement, String> {
            let definition = &checker.classes.declarations.definitions[id];
            if definition.static_bindings.contains_key(name) {
                let default = checker.class_attribute(attribute, id, None, None)?;
                return Ok(Statement::Assign(
                    result,
                    checker.coerce(default, field.ty, &attribute)?,
                ));
            }
            Ok(checker.missing_setup_field(id, name))
        };
        let mut missing = absent(self, class)?;
        for child in self.classes.declarations.concrete_layouts(class) {
            if child != class {
                missing = Statement::If(
                    Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(Builtin::ExactRecord(child), vec![local.clone()]),
                    },
                    vec![absent(self, child)?],
                    vec![missing],
                );
            }
        }
        Ok(Expr {
            ty: field.ty,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(object, receiver),
                    Statement::If(
                        field.present(self.types, local.clone()),
                        vec![Statement::Assign(result, field.read(self.types, local))],
                        vec![missing],
                    ),
                ],
                value: Box::new(self.local(result)),
                clear: vec![object, result],
            },
        })
    }

    pub(super) fn store_setup_field(
        &mut self,
        receiver: Expr,
        value: Expr,
        at: ast::ExprAttribute<'_>,
        field: Field,
    ) -> Result<Statement, String> {
        let value = self.coerce(value, field.ty, &at)?;
        let Some(ready) = field.ready else {
            let value = self.coerce(value, self.types.optional(field.ty), &at)?;
            return Ok(Statement::set_field(receiver, field.value, value));
        };
        let stored = if field.shared.is_some() {
            self.types.optional(field.ty)
        } else {
            field.ty
        };
        let value = self.coerce(value, stored, &at)?;
        if matches!(receiver.kind, ExprKind::Local(_)) {
            // SetField evaluates its RHS first and acquires the new owner
            // before dropping the old one. Publish readiness only after a
            // successful write. Other receivers must still run exactly once.
            return Ok(Statement::Scope {
                body: vec![
                    Statement::set_field(receiver.clone(), field.value, value),
                    Statement::set_field(receiver, ready, Expr::boolean(true)),
                ],
                clear: vec![],
            });
        }
        let (rhs, object) = (self.hidden(stored), self.hidden(receiver.ty));
        Ok(Statement::Scope {
            body: vec![
                Statement::Assign(rhs, value),
                Statement::Assign(object, receiver),
                Statement::set_field(self.local(object), field.value, self.local(rhs)),
                Statement::set_field(self.local(object), ready, Expr::boolean(true)),
            ],
            clear: vec![rhs, object],
        })
    }
}
