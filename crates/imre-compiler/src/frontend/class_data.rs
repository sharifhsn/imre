//! Plain class data uses one global. Only written names need a rebindable cell and per-instance storage.
use super::*;
#[derive(Clone, Copy)]
struct Cell {
    slot: usize,
    ty: Type,
    inherited: bool,
}
#[derive(Clone, Copy)]
pub(super) struct Shadow {
    ready: usize,
    value: usize,
    ty: Type,
    stored: Type,
}
impl Shadow {
    pub(super) fn new(ready: usize, value: usize, ty: Type, types: &Types) -> Self {
        Self {
            ready,
            value,
            ty,
            stored: types.optional(ty),
        }
    }
    /// Readers check presence before unpacking an optional payload.
    pub(super) fn payload(self, owner: &Expr) -> Expr {
        let value = field(owner, self.value, self.stored);
        if self.ty == self.stored {
            value
        } else {
            Expr {
                ty: self.ty,
                kind: ExprKind::Unwrap(Box::new(value)),
            }
        }
    }
}
#[derive(Default)]
pub(super) struct Storage {
    cells: HashMap<(usize, String), Cell>,
    shadows: HashMap<(usize, String), Shadow>,
    fields: HashMap<usize, Vec<Type>>,
}
impl Storage {
    pub(super) fn binding_count(&self) -> usize {
        self.cells.len() + self.shadows.len()
    }

    fn reserve_shadow(
        &mut self,
        class: usize,
        start: usize,
        name: &str,
        ty: Type,
        types: &Types,
    ) -> Shadow {
        let key = (class, name.to_owned());
        if let Some(shadow) = self.shadows.get(&key) {
            return *shadow;
        }
        let extra = self.fields.entry(class).or_default();
        let ready = start + extra.len();
        let shadow = Shadow::new(ready, ready + 1, ty, types);
        extra.extend([Type::Bool, shadow.stored]);
        self.shadows.insert(key, shadow);
        shadow
    }

    pub(super) fn extend_layouts(&mut self, layouts: &mut [Vec<Type>]) {
        for (c, f) in self.fields.drain() {
            layouts[c].extend(f);
        }
    }
}
fn field(owner: &Expr, at: usize, ty: Type) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Field(Box::new(owner.clone()), at),
    }
}
fn choose(test: Expr, yes: Expr, no: Expr) -> Expr {
    Expr {
        ty: yes.ty,
        kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
    }
}
impl Checker<'_> {
    pub(super) fn class_storage_value(
        &self,
        class: usize,
        name: &str,
        value: Expr,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let Some(writes) = self.classes.declarations.attribute_writes.get(name) else {
            return Ok(value);
        };
        let mut ty = value.ty;
        if let Some(shadow) = self
            .setup_field(Type::Class(class), name)
            .and_then(|field| field.shared)
        {
            ty = shadow.ty;
        } else if name == "__doc__" && matches!(ty, Type::None | Type::Str) {
            ty = self.types.optional(Type::Str);
        } else if ty == Type::None && writes.len() == 1 {
            ty = self.types.optional(*writes.iter().next().unwrap());
        }
        let value = self.coerce(value, ty, at)?;
        Ok(Expr {
            ty: self.types.list(ty),
            kind: ExprKind::List(vec![value]),
        })
    }
    pub(super) fn record_class_cell(&self, class: usize, name: &str, slot: usize, storage: Type) {
        if !self
            .classes
            .declarations
            .attribute_writes
            .contains_key(name)
        {
            return;
        }
        let ty = self.types.element(storage).unwrap();
        self.globals.class_data.borrow_mut().cells.insert(
            (class, name.to_owned()),
            Cell {
                slot,
                ty,
                inherited: false,
            },
        );
    }
    fn cell(&self, class: usize, name: &str) -> Option<Cell> {
        self.globals
            .class_data
            .borrow()
            .cells
            .get(&(class, name.to_owned()))
            .copied()
    }
    pub(super) fn class_data_type(&self, class: usize, name: &str) -> Option<Type> {
        if self.implicit_documentation(class, name) {
            return Some(self.types.optional(Type::Str));
        }
        self.cell(class, name).map(|cell| cell.ty).or_else(|| {
            self.setup_field(Type::Class(class), name)?
                .shared
                .map(|field| field.ty)
        })
    }
    /// A subclass can gain a new local class binding after its body returns.
    pub(super) fn inherit_class_data(
        &self,
        class: usize,
        mut body: Option<&mut Vec<Statement>>,
    ) -> Result<(), String> {
        let def = &self.classes.declarations.definitions[class];
        let mut names: Vec<_> = def
            .static_bindings
            .iter()
            .filter_map(|(n, b)| {
                (matches!(b, crate::classes::ClassValue::Runtime { .. })
                    && self.classes.declarations.attribute_writes.contains_key(n))
                .then_some(n)
            })
            .collect();
        names.sort_unstable();
        let mut data = self.globals.class_data.borrow_mut();
        for name in names {
            let key = (class, name.clone());
            let cell = if let Some(c) = data.cells.get(&key) {
                *c
            } else {
                let ty = def
                    .bases
                    .iter()
                    .find_map(|b| data.cells.get(&(*b, name.clone())))
                    .map(|c| c.ty)
                    .ok_or_else(|| {
                        error(
                            self.source,
                            &def.node(),
                            "inherited class data is not initialized",
                        )
                    })?;
                let st = self.types.list(ty);
                let c = Cell {
                    slot: self.globals.reserve(st),
                    ty,
                    inherited: true,
                };
                if let Some(body) = body.as_deref_mut() {
                    body.push(Statement::store_global(
                        c.slot,
                        Expr {
                            ty: st,
                            kind: ExprKind::List(vec![]),
                        },
                    ));
                }
                data.cells.insert(key.clone(), c);
                c
            };
            // A class cell can still change, but an instance without a
            // dictionary cannot hide it. Do not invent per-instance
            // storage just because a write occurs somewhere in the graph.
            if def.slots_only || def.dataclass.is_some_and(|options| options.frozen) {
                continue;
            }
            if self
                .setup_field(Type::Class(class), name)
                .is_some_and(|field| field.shared.is_some())
            {
                continue;
            }
            data.reserve_shadow(
                class,
                self.classes.fields[class].len(),
                name,
                cell.ty,
                self.types,
            );
        }
        Ok(())
    }
    // Implicit documentation is not a class-body local when the
    // literal is absent. It becomes a normal shadowable class value
    // when type creates an ordinary Python class.
    pub(super) fn implicit_documentation(&self, class: usize, name: &str) -> bool {
        if name != "__doc__" {
            return false;
        }
        let decl = &self.classes.declarations.definitions[class];
        self.graph.modules[decl.definition.module].is_python_source()
            && decl.node().decorator_list().is_empty()
            && decl.enum_members.is_none()
            && decl.dataclass.is_none()
            && !self.classes.declarations.tuples.contains_key(&class)
            && matches!(
                decl.static_bindings.get(name),
                None | Some(crate::classes::ClassValue::String(_))
            )
            && !decl.fields.iter().any(|field| field.name == name)
            && !decl.concrete_methods.contains(name)
            && !self.has_property(class, name)
    }

    pub(super) fn initial_documentation(
        &self,
        class: usize,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let decl = &self.classes.declarations.definitions[class];
        // An explicit string assignment wins over the leading literal
        // and survives Python's -OO docstring stripping.
        if let Some(crate::classes::ClassValue::String(text)) = decl.static_bindings.get("__doc__")
        {
            return self.coerce(
                unpacking::string(text.clone()),
                self.types.optional(Type::Str),
                at,
            );
        }
        let doc = (self.graph.python_optimization() < 2)
            .then(|| docstring(decl.node().body()))
            .flatten()
            .map_or_else(Expr::none, unpacking::string);
        self.coerce(doc, self.types.optional(Type::Str), at)
    }

    fn shadow(&self, class: usize, name: &str) -> Option<Shadow> {
        // Reserve storage only on observed receivers. Other classes,
        // including unrelated records in imported modules, pay no cost.
        if self.implicit_documentation(class, name)
            && !self.classes.declarations.definitions[class].slots_only
            && self
                .classes
                .declarations
                .attribute_writes
                .contains_key(name)
        {
            return Some(self.globals.class_data.borrow_mut().reserve_shadow(
                class,
                self.classes.fields[class].len(),
                name,
                self.types.optional(Type::Str),
                self.types,
            ));
        }
        self.globals
            .class_data
            .borrow()
            .shadows
            .get(&(class, name.to_owned()))
            .copied()
            .or_else(|| self.setup_field(Type::Class(class), name)?.shared)
    }
    fn cell_item(&self, c: Cell) -> Expr {
        Expr {
            ty: c.ty,
            kind: ExprKind::Builtin(
                Builtin::ListGet(None),
                vec![self.globals.slot_value(c.slot), Expr::integer(0)],
            ),
        }
    }
    fn nonempty(&self, c: Cell) -> Expr {
        Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::Bool, vec![self.globals.slot_value(c.slot)]),
        }
    }
    /// Read the nearest class binding unless this exact instance has its own value.
    pub(super) fn data_attribute(
        &mut self,
        class: usize,
        attr: ast::ExprAttribute<'_>,
        receiver: Option<Expr>,
        original: Expr,
    ) -> Result<Expr, String> {
        let name = attr.attr().as_str();
        if self.implicit_documentation(class, name)
            && !self
                .classes
                .declarations
                .written_class_docs
                .contains(&self.classes.declarations.definitions[class].definition)
        {
            return self.read_shadow(class, attr, receiver, original);
        }
        let Some(_) = self.cell(class, name) else {
            if self
                .classes
                .declarations
                .attribute_writes
                .contains_key(name)
            {
                return Err(error(
                    self.source,
                    &attr,
                    "class value is read before its declaration",
                ));
            }
            return Ok(self.evaluated_receiver(receiver, original));
        };
        let mut value = None;
        for &owner in self.classes.declarations.definitions[class]
            .bases
            .iter()
            .rev()
            .chain(std::iter::once(&class))
        {
            let Some(cell) = self.cell(owner, name) else {
                continue;
            };
            let item = self.cell_item(cell);
            value = Some(if cell.inherited {
                let base = value.ok_or_else(|| {
                    error(
                        self.source,
                        &attr,
                        "inherited class data is not initialized",
                    )
                })?;
                choose(self.nonempty(cell), item, base)
            } else {
                item
            });
        }
        self.read_shadow(class, attr, receiver, value.unwrap())
    }
    fn read_shadow(
        &mut self,
        class: usize,
        attr: ast::ExprAttribute<'_>,
        receiver: Option<Expr>,
        value: Expr,
    ) -> Result<Expr, String> {
        let name = attr.attr().as_str();
        if !self
            .classes
            .declarations
            .attribute_writes
            .contains_key(name)
        {
            return Ok(self.evaluated_receiver(receiver, value));
        }
        let Some(receiver) = receiver else {
            return Ok(value);
        };
        let def = &self.classes.declarations.definitions[class];
        if def.slots_only || def.dataclass.is_some_and(|options| options.frozen) {
            return Ok(self.evaluated_receiver(Some(receiver), value));
        }
        let s = self
            .shadow(class, name)
            .ok_or_else(|| error(self.source, &attr, "class data layout is not initialized"))?;
        let slot = self.hidden(receiver.ty);
        let local = self.local(slot);
        let payload = s.payload(&local);
        Ok(Expr::scope(
            vec![Statement::Assign(slot, receiver)],
            choose(field(&local, s.ready, Type::Bool), payload, value),
            vec![slot],
        ))
    }
    pub(super) fn store_class_data(
        &mut self,
        class: usize,
        attr: ast::ExprAttribute<'_>,
        value: Expr,
    ) -> Result<Statement, String> {
        let c = self
            .cell(class, attr.attr().as_str())
            .ok_or_else(|| error(self.source, &attr, "class data is not initialized"))?;
        self.binding_reads
            .borrow_mut()
            .insert(self.classes.declarations.definitions[class].definition);
        let value = self.coerce(value, c.ty, &attr)?;
        let slot = self.hidden(value.ty);
        let cell = self.globals.slot_value(c.slot);
        let set = Statement::assign_item(cell.clone(), Expr::integer(0), self.local(slot));
        let store = if c.inherited {
            let append = Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::Append, vec![cell, self.local(slot)]),
            });
            Statement::If(self.nonempty(c), vec![set], vec![append])
        } else {
            set
        };
        Ok(Statement::Expr(Expr::scope(
            vec![Statement::Assign(slot, value), store],
            Expr::none(),
            vec![slot],
        )))
    }
    fn read_only_cell(&self, class: usize, name: &str) -> bool {
        let def = &self.classes.declarations.definitions[class];
        def.slots_only
            && !def.dataclass.is_some_and(|d| d.frozen)
            && (self.cell(class, name).is_some() || self.implicit_documentation(class, name))
    }

    pub(super) fn instance_data_target(&self, ty: Type, name: &str) -> Option<usize> {
        let Type::Class(class) = ty else { return None };
        (self.shadow(class, name).is_some() || self.read_only_cell(class, name)).then_some(class)
    }

    // The receiver and any RHS have already been evaluated at dispatch.
    // Choose on the concrete layout, including an unslotted subclass
    // that can shadow the same class attribute as an ordinary instance.
    fn read_only_failure(&self, class: usize, name: &str) -> Expr {
        let cls = &self.classes.declarations.definitions[class].name;
        calls::failed_call(
            Type::None,
            Vec::new(),
            "AttributeError",
            unpacking::string(format!("'{cls}' object attribute '{name}' is read-only")),
        )
    }
    fn writable_shadow(
        &self,
        class: usize,
        attr: ast::ExprAttribute<'_>,
    ) -> Result<Shadow, String> {
        if self.classes.declarations.definitions[class]
            .dataclass
            .is_some_and(|options| options.frozen)
        {
            return Err(error(
                self.source,
                &attr,
                "frozen dataclass attributes cannot be reassigned",
            ));
        }
        self.shadow(class, attr.attr().as_str())
            .ok_or_else(|| error(self.source, &attr, "class data layout is not initialized"))
    }
    /// Assignment evaluates its right hand side before its target, including on failure.
    pub(super) fn store_instance_data(
        &mut self,
        class: usize,
        attr: ast::ExprAttribute<'_>,
        receiver: Expr,
        value: Expr,
    ) -> Result<Statement, String> {
        let slot = self.hidden(value.ty);
        let branch = self.dispatch_record(class, receiver, &attr, |me, concrete, view| {
            let name = attr.attr().as_str();
            let property = me.has_property(concrete, name);
            if !property && me.read_only_cell(concrete, name) {
                return Ok(me.read_only_failure(concrete, name));
            }
            if property || me.shadow(concrete, name).is_none() {
                let setter = me.classes.setters[concrete].get(attr.attr().as_str());
                let put = me.direct_setter(concrete, setter, attr, view, me.local(slot))?;
                return Ok(Expr::scope(vec![put], Expr::none(), Vec::new()));
            }
            let s = me.writable_shadow(concrete, attr)?;
            let v = me.coerce(me.local(slot), s.ty, &attr)?;
            let v = me.coerce(v, s.stored, &attr)?;
            Ok(Expr::scope(
                vec![
                    Statement::set_field(view.clone(), s.value, v),
                    Statement::set_field(view, s.ready, Expr::boolean(true)),
                ],
                Expr::none(),
                Vec::new(),
            ))
        })?;
        Ok(Statement::Expr(Expr::scope(
            vec![Statement::Assign(slot, value)],
            branch,
            vec![slot],
        )))
    }
    pub(super) fn delete_instance_data(
        &mut self,
        class: usize,
        attr: ast::ExprAttribute<'_>,
        receiver: Expr,
    ) -> Result<Statement, String> {
        let name = attr.attr().as_str();
        self.dispatch_record(class, receiver, &attr, |me, concrete, view| {
            if me.read_only_cell(concrete, name) && !me.has_property(concrete, name) {
                return Ok(me.read_only_failure(concrete, name));
            }
            let s = me.writable_shadow(concrete, attr)?;
            let release = me.coerce(Expr::none(), s.stored, &attr)?;
            let cls = &me.classes.declarations.definitions[concrete].name;
            let exc = Expr {
                ty: Type::Exception,
                kind: ExprKind::Exception {
                    kind: exception_kind("AttributeError").unwrap(),
                    message: Some(Box::new(unpacking::string(format!(
                        "'{cls}' object has no attribute '{name}'"
                    )))),
                },
            };
            Ok(Expr::scope(
                vec![Statement::If(
                    field(&view, s.ready, Type::Bool),
                    vec![
                        Statement::set_field(view.clone(), s.value, release),
                        Statement::set_field(view, s.ready, Expr::boolean(false)),
                    ],
                    vec![Statement::raise(exc)],
                )],
                Expr::none(),
                Vec::new(),
            ))
        })
        .map(Statement::Expr)
    }
}
