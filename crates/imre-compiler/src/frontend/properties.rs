//! Assignment to a fixed property uses the concrete receiver's descriptor.

use super::*;

impl<'a> Checker<'a> {
    /// Select the field offset or getter on the concrete layout. A
    /// matching attribute name does not imply that offsets coincide.
    pub(super) fn read_union_attribute(
        &mut self,
        layouts: Vec<usize>,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        self.dispatch_record_union(layouts, receiver, &attr, |me, class, view| {
            let name = attr.attr().as_str();
            if let Some(field) = me.setup_field(view.ty, name) {
                return me.read_setup_field(view, attr, field);
            }
            if me.has_property(class, name) {
                return me.class_attribute(attr, class, Some(view), None);
            }
            let (owner, index, ty) = me.field_value(attr, view)?;
            Ok(me.loaded_field(attr, owner, index, ty))
        })
    }

    /// Hold the RHS before evaluating the target. Every alternative must
    /// accept the same value without changing any other layout's fields.
    pub(super) fn write_union_attribute(
        &mut self,
        layouts: Vec<usize>,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
        value: Expr,
    ) -> Result<Statement, String> {
        let rhs = self.hidden(value.ty);
        let branch = self.dispatch_record_union(layouts, receiver, &attr, |me, class, view| {
            let name = attr.attr().as_str();
            let value = me.local(rhs);
            let store = if let Some(field) = me.setup_field(view.ty, name) {
                me.store_setup_field(view, value, attr, field)?
            } else if me.has_property(class, name) {
                let setter = me.classes.setters[class].get(name);
                me.direct_setter(class, setter, attr, view, value)?
            } else {
                let (owner, index, _) = me.writable_field_value(attr, view)?;
                let ty = me.field_store_type(class, index, attr, value.ty)?;
                Statement::set_field(owner, index, me.coerce(value, ty, &attr)?)
            };
            Ok(Expr::scope(vec![store], Expr::none(), Vec::new()))
        })?;
        Ok(Statement::Expr(Expr::scope(
            vec![Statement::Assign(rhs, value)],
            branch,
            vec![rhs],
        )))
    }

    /// Frozen instances retain their existing assignment diagnostic.
    pub(super) fn writable_property(
        &self,
        ty: Type,
        attr: ast::ExprAttribute<'_>,
    ) -> Option<(usize, &'a Signature)> {
        let (Type::Class(class) | Type::NamedException(class)) = ty else {
            return None;
        };
        let declaration = &self.classes.declarations.definitions[class];
        if declaration.dataclass.as_ref().is_some_and(|d| d.frozen) {
            return None;
        }
        Some((
            class,
            self.classes.setters[class].get(attr.attr().as_str())?,
        ))
    }

    /// Evaluate the RHS before the receiver, then call the concrete setter.
    pub(super) fn set_property(
        &mut self,
        (class, setter): (usize, &Signature),
        attr: ast::ExprAttribute<'_>,
        receiver: Expr,
        value: Expr,
    ) -> Result<Statement, String> {
        let receiver = Self::exception_record(receiver);
        if !self.classes.has_concrete_subclasses(class) {
            return self.direct_setter(class, Some(setter), attr, receiver, value);
        }
        self.store_instance_data(class, attr, receiver, value)
    }

    /// An abstract layout keeps the descriptor contract even when
    /// every concrete implementation has its own signature.
    pub(super) fn abstract_descriptor(&self, class: usize, name: &str) -> bool {
        let base = &self.classes.declarations.definitions[class];
        !base.abstract_methods.is_empty()
            && (base.abstract_methods.contains(name)
                || (base.concrete_methods.contains(name)
                    && base.methods.iter().enumerate().any(|(index, method)| {
                        method.name.as_str() == name
                            && base.method_kinds[index] == crate::classes::MethodKind::Property
                    })))
    }

    pub(super) fn has_property(&self, class: usize, name: &str) -> bool {
        self.classes.methods[class].get(name).is_some_and(|s| {
            s.method.unwrap().kind(self.classes.declarations)
                == crate::classes::MethodKind::Property
        })
    }

    /// A trivial property exposes its backing field without running
    /// arbitrary Python. Prove the exact getter and storage before
    /// transferring a guard to the next eagerly evaluated operand.
    pub(super) fn projected_getter(
        &self,
        value: &Expr,
        read: ast::ExprAttribute<'_>,
    ) -> Option<records::PresentField> {
        let slot = self.stored_name(read.value().as_name_expr()?.id())?;
        let name = read.attr().as_str();
        let class = self.every_record_call(value, slot, |layout, function| {
            self.backing_field_type(layout, function, name) == Some(value.ty)
        })?;
        Some(records::PresentField::Getter {
            slot,
            class,
            storage: value.ty,
            read: read.range(),
        })
    }

    fn backing_field_type(&self, class: usize, function: usize, name: &str) -> Option<Type> {
        if !self.has_property(class, name) {
            return None;
        }
        let signature = self.classes.methods[class].get(name)?;
        let context = signature.method?;
        if signature.id != function
            || self
                .classes
                .cached_properties
                .contains_key(&(context.class, context.index))
        {
            return None;
        }
        let layout = &self.classes.declarations.definitions[class];
        if layout.attribute_delegate.is_some()
            || ["__getattribute__", "__getattr__"]
                .iter()
                .any(|&name| layout.concrete_methods.contains(name))
        {
            return None;
        }
        let owner = &self.classes.declarations.definitions[context.class];
        let getter = owner.methods[context.index].node();
        let [decorator] = getter.decorator_list().as_array()?;
        if !self.graph.reads_builtin(
            owner.method_origins[context.index].module,
            decorator.expression(),
            "property",
        ) {
            return None;
        }
        let this = getter
            .parameters()
            .iter_non_variadic()
            .next()?
            .name()
            .as_str();
        let body = getter.body();
        let body = body.slice(usize::from(function_text::docstring_literal(body).is_some())..);
        let [ret] = body.as_array()?;
        let field = crate::classes::receiver_field(ret.as_return_stmt()?.value()?, this)?;
        if self.has_property(class, field) {
            return None;
        }
        let ty = if let Some(slot) = self.setup_field(Type::Class(class), field) {
            slot.shared.is_none().then_some(slot.ty)?
        } else {
            let (index, ty) = self.declared_field(class, field)?;
            (!layout.fields[index].weak_proxy).then_some(ty)?
        };
        Some(ty)
    }

    /// Discard the setter's return value. An override can remove the setter.
    pub(super) fn direct_setter(
        &mut self,
        class: usize,
        setter: Option<&Signature>,
        attr: ast::ExprAttribute<'_>,
        receiver: Expr,
        value: Expr,
    ) -> Result<Statement, String> {
        let name = attr.attr().as_str();
        let Some(setter) = setter else {
            if self.has_property(class, name) {
                let owner = &self.classes.declarations.definitions[class].name;
                return Ok(Statement::raise(Expr {
                    ty: Type::Exception,
                    kind: ExprKind::Exception {
                        kind: exception_kind("AttributeError").unwrap(),
                        message: Some(Box::new(unpacking::string(format!(
                            "property '{name}' of '{owner}' object has no setter"
                        )))),
                    },
                }));
            }
            let (receiver, index, ty) = self.writable_field_value(attr, receiver)?;
            return Ok(Statement::set_field(
                receiver,
                index,
                self.coerce(value, ty, &attr)?,
            ));
        };
        let expected = if let Some(inference) = self.inference {
            inference.learn_parameter(setter.id, 1, value.ty);
            inference.parameter(setter.id, 1).unwrap()
        } else {
            setter.params[1].ty
        };
        let value = self.coerce(value, expected, &attr)?;
        self.calls.insert(setter.id);
        Ok(Statement::Expr(self.accessor_call(
            setter,
            attr,
            ir::CallArgs {
                values: vec![value, receiver],
                order: vec![1, 0],
                site: ir::CallSite::None,
                exhaustive_enum_match: false,
            },
        )))
    }
}
