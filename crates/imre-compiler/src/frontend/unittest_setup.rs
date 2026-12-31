//! Instance attributes with explicit runtime presence, including fields
//! first assigned by a native TestCase fixture.
//! Constructing a case leaves these slots absent. Completing each assignment
//! publishes its value, independently of whether the rest of setUp succeeds.

use std::collections::BTreeMap;

use ruff_python_ast::visitor::{Visitor, walk_stmt};

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Field {
    pub(super) ready: usize,
    value: usize,
    pub(super) ty: Type,
    pub(super) shared: Option<class_data::Shadow>,
}

pub(super) type Slots = Vec<HashMap<String, Field>>;

struct Writes<'a> {
    receiver: &'a str,
    assignments: Vec<(&'a str, &'a ast::Expr)>,
}

impl<'a> Visitor<'a> for Writes<'a> {
    fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
        if matches!(stmt, ast::Stmt::ClassDef(_) | ast::Stmt::FunctionDef(_)) {
            return;
        }
        if let ast::Stmt::Assign(assign) = stmt {
            for target in &assign.targets {
                if let ast::Expr::Attribute(attr) = target
                    && attr
                        .value
                        .as_name_expr()
                        .is_some_and(|n| n.id == self.receiver)
                {
                    self.assignments.push((attr.attr.as_str(), &assign.value));
                }
            }
        }
        walk_stmt(self, stmt);
    }
}

/// Resolve only results which have a closed Python type. The ordinary expression
/// checker still checks the call, its arguments and every subsequent assignment.
fn value_type(
    graph: &SourceGraph,
    module: usize,
    classes: &Classes,
    types: &Types,
    value: &ast::Expr,
) -> Option<Type> {
    Some(match value {
        ast::Expr::StringLiteral(_) => Type::Str,
        ast::Expr::BytesLiteral(_) => Type::Bytes,
        ast::Expr::BooleanLiteral(_) => Type::Bool,
        ast::Expr::NoneLiteral(_) => Type::None,
        ast::Expr::NumberLiteral(n) => match n.value {
            ast::Number::Int(_) => Type::Int,
            ast::Number::Float(_) => Type::Float,
            _ => return None,
        },
        ast::Expr::Call(c)
            if graph.reads_builtin(module, &c.func, "dict")
                && c.arguments.keywords.is_empty()
                && let [env @ ast::Expr::Attribute(mapping)] = c.arguments.args.as_slice()
                && graph.session.is_stdlib_module(module, &mapping.value, "os") =>
        {
            let item = match graph.resolve(module, env) {
                Some(Binding::Intrinsic(Intrinsic::Environ)) => Type::Str,
                Some(Binding::Intrinsic(Intrinsic::EnvironBytes)) => Type::Bytes,
                _ => return None,
            };
            types.dict(item, item)
        }
        ast::Expr::Call(c) => {
            let Binding::Definition(def) = graph.resolve(module, &c.func)? else {
                return None;
            };
            if let Some(&id) = classes.ids.get(&def) {
                Type::Class(id)
            } else {
                let ast::Stmt::FunctionDef(f) =
                    &graph.modules[def.module].parsed.syntax().body[def.statement]
                else {
                    return None;
                };
                if !f.decorator_list.is_empty() || f.is_async {
                    return None;
                }
                annotation_in_class(
                    f.returns.as_deref()?,
                    graph,
                    def.module,
                    classes,
                    types,
                    None,
                )
                .ok()?
            }
        }
        _ => return None,
    })
}

/// A literal stored after construction can establish the type of an
/// instance field, never its presence. Do not evaluate global initializers
/// or follow aliases. Every actual store still goes through coercion.
fn scalar_hint(graph: &SourceGraph, module: usize, value: &ast::Expr) -> Option<Type> {
    let value = if value.is_name_expr() {
        let (def, index) = match graph.resolve(module, value)? {
            Binding::Value(def) => (def, None),
            Binding::MemberValue(def, member) => (def, Some(member)),
            _ => return None,
        };
        let source = &graph.modules[def.module];
        if source.rebound_values.contains(&def.statement) {
            return None;
        }
        let store = &source.parsed.syntax().body[def.statement];
        if let Some(index) = index {
            crate::modules::literal_members(store)?.1.get(index)?
        } else {
            let ast::Stmt::Assign(assign) = store else {
                return None;
            };
            if !matches!(assign.targets.as_slice(), [ast::Expr::Name(_)]) {
                return None;
            }
            &*assign.value
        }
    } else {
        value
    };
    match value {
        ast::Expr::BooleanLiteral(_) => Some(Type::Bool),
        ast::Expr::StringLiteral(_) => Some(Type::Str),
        ast::Expr::BytesLiteral(_) => Some(Type::Bytes),
        ast::Expr::NumberLiteral(n) => match n.value {
            ast::Number::Int(_) => Some(Type::Int),
            ast::Number::Float(_) => Some(Type::Float),
            _ => None,
        },
        _ => literals::signed_number(value, |ty| matches!(ty, Type::Int | Type::Float))
            .map(|expression| expression.ty),
    }
}

/// Ordinary classes often initialize a group of attributes in a reset
/// method. Limit these private offsets to a single concrete dictionary
/// layout with no descriptor, inherited or class-level fallback.
fn method_fields(
    graph: &SourceGraph,
    types: &Types,
    classes: &mut Classes,
    fields: &mut [Vec<Type>],
    slots: &mut Slots,
) {
    for (id, class) in classes.definitions.iter_mut().enumerate() {
        let module = class.definition.module;
        if graph.modules[module].bundled
            || !class.can_instantiate()
            || class.initializer.is_none()
            || class.fixed_slots
            || class.dataclass.is_some()
            || class.enum_members.is_some()
            || class.attribute_delegate.is_some()
            || class.forwarder.is_some()
            || !class.bases.is_empty()
            || !types.concrete_subclasses(id).is_empty()
            || !class.node.decorator_list.is_empty()
            || class.node.arguments.as_ref().is_some_and(|a| !a.is_empty())
            || [
                "__getattr__",
                "__setattr__",
                "__delattr__",
                "__getattribute__",
            ]
            .iter()
            .any(|&key| class.concrete_methods.contains(key))
        {
            continue;
        }
        let mut names = BTreeMap::new();
        for statement in &class.node.body {
            let ast::Stmt::FunctionDef(method) = statement else {
                continue;
            };
            if method.name.as_str() == "__init__" || !method.decorator_list.is_empty() {
                continue;
            }
            let Some(first) = method
                .parameters
                .posonlyargs
                .iter()
                .chain(&method.parameters.args)
                .next()
            else {
                continue;
            };
            let mut writes = Writes {
                receiver: first.parameter.name.as_str(),
                assignments: Vec::new(),
            };
            for stmt in &method.body {
                writes.visit_stmt(stmt);
            }
            for (name, value) in writes.assignments {
                if name.starts_with("__")
                    || class.static_bindings.contains_key(name)
                    || class.concrete_methods.contains(name)
                    || class.fields.iter().any(|field| field.name == name)
                    || class
                        .methods
                        .iter()
                        .any(|method| method.name.as_str() == name)
                {
                    continue;
                }
                if let Some(ty) = scalar_hint(graph, module, value) {
                    names
                        .entry(name)
                        .and_modify(|old| {
                            if *old != Some(ty) {
                                *old = None;
                            }
                        })
                        .or_insert(Some(ty));
                }
            }
        }
        for (name, ty) in names {
            let Some(ty) = ty else { continue };
            let ready = fields[id].len();
            fields[id].extend([Type::Bool, ty]);
            class.pending_slots.insert(name.to_owned());
            slots[id].insert(
                name.to_owned(),
                Field {
                    ready,
                    value: ready + 1,
                    ty,
                    shared: None,
                },
            );
        }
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
                    ready,
                    value,
                    ty,
                    shared: None,
                },
            );
        }
    }
    method_fields(graph, types, classes, fields, &mut slots);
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
            let Some(setup) = c.node.body.iter().find_map(|s| match s {
                ast::Stmt::FunctionDef(f)
                    if f.name.as_str() == "setUp" && f.decorator_list.is_empty() && !f.is_async =>
                {
                    Some(f)
                }
                _ => None,
            }) else {
                continue;
            };
            let Some(arg) = setup
                .parameters
                .posonlyargs
                .iter()
                .chain(&setup.parameters.args)
                .next()
            else {
                continue;
            };
            let mut writes = Writes {
                receiver: arg.parameter.name.as_str(),
                assignments: vec![],
            };
            for stmt in &setup.body {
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
                            value,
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
        let mut end = group.iter().map(|&id| fields[id].len()).max().unwrap();
        for (name, ty) in names {
            let Some(ty) = ty else { continue };
            if callables::contains_callable(ty, types) {
                continue;
            }
            // A declared field or descriptor has its own storage and dispatch.
            // Do not invent a second interpretation on a base-typed receiver.
            if group.iter().any(|&id| {
                let c = &classes.definitions[id];
                c.fields.iter().any(|f| f.name == name)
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
                let ast::Stmt::Assign(assign) =
                    &classes.definitions[classes.ids[owner]].node.body[*ordinal]
                else {
                    unreachable!()
                };
                if let Some(default) =
                    value_type(graph, owner.module, classes, types, &assign.value)
                {
                    if ty == Type::None || types.payload(default) == Some(ty) {
                        ty = types.optional(default);
                    } else if default == Type::None {
                        ty = types.optional(ty);
                    }
                }
            }
            let shared = overlaps.then(|| class_data::Shadow::new(end, end + 1, ty, types));
            let field = Field {
                ready: end,
                value: end + 1,
                ty,
                shared,
            };
            for &id in group {
                fields[id].resize(end, Type::Bool);
                fields[id].extend([Type::Bool, if overlaps { types.optional(ty) } else { ty }]);
                slots[id].insert(name.to_owned(), field);
            }
            end += 2;
        }
        if !private.is_empty() {
            // Only source attributes mangle. An inherited method keeps its declaring
            // class, while literal getattr/attrgetter names keep their exact spelling.
            for &id in group {
                let c = &mut classes.definitions[id];
                for (method, origin) in c.methods.iter_mut().zip(&c.method_origins) {
                    crate::classes::mangle_fields(
                        &owners[classes.ids[origin]],
                        method.function.make_mut(),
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
        let ready = Expr {
            ty: Type::Bool,
            kind: ExprKind::Field(Box::new(local.clone()), field.ready),
        };
        Some(Statement::Scope {
            body: vec![
                Statement::Assign(slot, receiver.clone()),
                Statement::If(
                    ready,
                    vec![
                        Statement::set_field(local.clone(), field.value, empty),
                        Statement::set_field(local, field.ready, Expr::boolean(false)),
                    ],
                    vec![self.missing_setup_field(id, name)],
                ),
            ],
            clear: vec![slot],
        })
    }

    /// The optional default may itself change the selected attribute.
    /// Keep all operands alive until the call has performed its lookup.
    pub(super) fn late_attribute_builtin(
        &mut self,
        op: &str,
        args: &[Expr],
        call: &ast::ExprCall,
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
                let value = self.coerce(value.clone(), field.ty, call)?;
                let value = scope.hold(self, value);
                scope
                    .body
                    .push(Statement::set_field(object.clone(), field.value, value));
                scope.body.push(Statement::set_field(
                    object,
                    field.ready,
                    Expr::boolean(true),
                ));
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
                let ready = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Field(Box::new(object.clone()), field.ready),
                };
                let value = Expr {
                    ty: field.ty,
                    kind: ExprKind::Field(Box::new(object), field.value),
                };
                if let [default] = rest {
                    let fallback = scope.hold(self, default.clone());
                    let ty = if field.ty == fallback.ty {
                        field.ty
                    } else if fallback.ty == Type::None {
                        self.types.optional(field.ty)
                    } else if let Some(ty) = self.types.union(&[field.ty, fallback.ty]) {
                        ty
                    } else {
                        return Ok(None);
                    };
                    let yes = self.coerce(value, ty, call)?;
                    let no = self.coerce(fallback, ty, call)?;
                    Expr {
                        ty,
                        kind: ExprKind::Conditional(Box::new(ready), Box::new(yes), Box::new(no)),
                    }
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
        attribute: &ast::ExprAttribute,
        field: Field,
    ) -> Result<Expr, String> {
        let Type::Class(class) = receiver.ty else {
            unreachable!()
        };
        let name = attribute.attr.as_str();
        let object = self.hidden(receiver.ty);
        let result = self.hidden(field.ty);
        let local = self.local(object);
        let load = |index, ty| Expr {
            ty,
            kind: ExprKind::Field(Box::new(local.clone()), index),
        };
        let absent = |checker: &mut Self, id: usize| -> Result<Statement, String> {
            let definition = &checker.classes.declarations.definitions[id];
            if definition.static_bindings.contains_key(name) {
                let default = checker.class_attribute(attribute, id, None, None)?;
                return Ok(Statement::Assign(
                    result,
                    checker.coerce(default, field.ty, attribute)?,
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
                        load(field.ready, Type::Bool),
                        vec![Statement::Assign(
                            result,
                            field
                                .shared
                                .map_or_else(|| load(field.value, field.ty), |s| s.payload(&local)),
                        )],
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
        at: &ast::ExprAttribute,
        field: Field,
    ) -> Result<Statement, String> {
        let value = self.coerce(value, field.ty, at)?;
        let stored = if field.shared.is_some() {
            self.types.optional(field.ty)
        } else {
            field.ty
        };
        let value = self.coerce(value, stored, at)?;
        let (rhs, object) = (self.hidden(stored), self.hidden(receiver.ty));
        Ok(Statement::Scope {
            body: vec![
                Statement::Assign(rhs, value),
                Statement::Assign(object, receiver),
                Statement::set_field(self.local(object), field.value, self.local(rhs)),
                Statement::set_field(self.local(object), field.ready, Expr::boolean(true)),
            ],
            clear: vec![rhs, object],
        })
    }
}
