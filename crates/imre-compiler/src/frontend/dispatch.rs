//! Dispatch through a fixed-layout base when a program admits several concrete records.

use super::*;

impl Classes<'_> {
    /// Concrete layouts in declaration order, including the base when it is concrete.
    pub(super) fn concrete_layouts(&self, base: usize) -> impl Iterator<Item = usize> {
        self.definitions
            .iter()
            .enumerate()
            .filter(move |(id, class)| {
                self.views_as(*id, base) && class.abstract_methods.is_empty()
            })
            .map(|(id, _)| id)
    }

    /// Whether an instance of `child` can be read through the layout of `parent`:
    /// `parent` is the class itself, lies on its storage lineage, or is an ancestor
    /// without fields. A further base that brings fields is an ancestor only.
    pub(super) fn views_as(&self, child: usize, parent: usize) -> bool {
        if child == parent {
            return true;
        }
        let class = &self.definitions[child];
        class.bases.contains(&parent)
            && (self.definitions[parent].fields.is_empty()
                || std::iter::successors(class.storage_base, |&id| {
                    self.definitions[id].storage_base
                })
                .any(|id| id == parent))
    }
}

impl ClassInfo<'_> {
    /// A generated dataclass repr shadows an inherited override even though the
    /// generated method has no source signature in the method table.
    pub(super) fn has_repr_override(&self, id: usize) -> bool {
        self.repr_override(id).is_some()
    }

    pub(super) fn repr_override(&self, id: usize) -> Option<(DefinitionId, &ast::StmtFunctionDef)> {
        for &owner in std::iter::once(&id).chain(&self.declarations.definitions[id].bases) {
            let class = &self.declarations.definitions[owner];
            if let Some(method) = class.node.body.iter().find_map(|stmt| match stmt {
                ast::Stmt::FunctionDef(f) if f.name.as_str() == "__repr__" => Some(f),
                _ => None,
            }) {
                return Some((class.definition, method));
            }
            if class.dataclass.is_some_and(|options| options.repr) {
                return None;
            }
        }
        None
    }

    pub(super) fn missing_key_reprs(
        &self,
        keys: HashSet<Type>,
        graph: &SourceGraph,
        types: &Types,
        owners: &mut HashSet<DefinitionId>,
    ) {
        let mut pending: Vec<_> = keys.into_iter().collect();
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            if !seen.insert(ty) {
                continue;
            }
            if let Type::Class(id) = ty {
                for layout in self.declarations.concrete_layouts(id) {
                    let class = &self.declarations.definitions[layout];
                    if let Some((owner, method)) = self.repr_override(layout) {
                        if !method.is_async && !graph.includes_method(owner.module, method) {
                            owners.insert(owner);
                        }
                    } else if class.dataclass.is_some_and(|d| d.repr) {
                        pending.extend(
                            class
                                .fields
                                .iter()
                                .zip(&self.fields[layout])
                                .filter_map(|(field, &ty)| field.repr.then_some(ty)),
                        );
                    }
                }
            } else {
                pending.extend(types.children(ty));
            }
        }
    }

    pub(super) fn has_concrete_subclasses(&self, class: usize) -> bool {
        !self.types.concrete_subclasses(class).is_empty()
    }

    /// A concrete Mapping subclass supplies an iterator omitted by its abstract base.
    pub(super) fn has_record_iterator(&self, class: usize) -> bool {
        self.methods[class].contains_key("__iter__")
            || (self.declarations.definitions[class]
                .abstract_methods
                .contains("__iter__")
                && self.has_concrete_subclasses(class))
    }
}

impl Checker<'_> {
    /// Expose positional inputs accepted by every target and a common result.
    /// Each adapter calls its selected method with that method's native layout.
    fn adapt_bound_methods(
        &self,
        alternatives: &mut [(usize, Expr)],
        at: &impl Ranged,
    ) -> Result<(), String> {
        let Some(abi) = alternatives
            .first()
            .and_then(|(_, v)| self.types.method_signature(v.ty))
        else {
            return Ok(());
        };
        if alternatives
            .iter()
            .all(|(_, v)| self.types.common_method_signature(v.ty, abi) == Some(abi))
        {
            return Ok(());
        }
        let (mut inputs, _) = self.types.signature(abi).unwrap();
        let mut methods = Vec::new();
        for (class, value) in alternatives {
            let ExprKind::Callable {
                function,
                receiver: Some(receiver),
            } = &mut value.kind
            else {
                return Ok(());
            };
            if receiver.ty != Type::Class(*class)
                || self.types.source_method_site(value.ty).is_none()
                || self.classes.cached.contains_key(function)
            {
                return Ok(());
            }
            let (params, returns) = self.types.signature(value.ty).unwrap();
            if params.len() != inputs.len() {
                return Ok(());
            }
            // A present operand is accepted by both T and Optional[T].
            for (input, &param) in inputs.iter_mut().zip(&params) {
                if *input != param && self.types.payload(param) != Some(*input) {
                    if self.types.payload(*input) != Some(param) {
                        return Ok(());
                    }
                    *input = param;
                }
            }
            methods.push((function, &mut value.ty, receiver.ty, params, returns));
        }
        let returns: Vec<_> = methods.iter().map(|method| method.4).collect();
        let Some(result) = self.types.union(&returns) else {
            return Ok(());
        };
        if !matches!(result, Type::Union(_) | Type::Optional(_))
            && !returns.iter().all(|&ty| ty == result)
        {
            return Ok(());
        }
        for (function, ty, receiver, formals, returns) in methods {
            if returns == result && inputs == formals {
                continue;
            }
            let target = *function;
            let params = std::iter::once(receiver)
                .chain(inputs.iter().copied())
                .collect();
            *function = self.call_result_adapter(params, target, result, at, |args| {
                let operands = args
                    .values
                    .into_iter()
                    .zip(std::iter::once(receiver).chain(formals))
                    .map(|(value, formal)| self.coerce(value, formal, at))
                    .collect::<Result<_, _>>()?;
                Ok(Expr {
                    ty: returns,
                    kind: ExprKind::Call(target, ir::CallArgs::positional(operands)),
                })
            })?;
            *ty = self.types.callable(inputs.clone(), result);
        }
        Ok(())
    }

    /// Evaluates the receiver once. Only the selected branch evaluates arguments
    /// or default factories. The record header already carries its concrete layout.
    pub(super) fn dispatch_record(
        &mut self,
        base: usize,
        receiver: Expr,
        at: &impl Ranged,
        mut invoke: impl FnMut(&mut Self, usize, Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let slot = self.hidden(Type::Class(base));
        let includes_base = self.classes.declarations.definitions[base]
            .abstract_methods
            .is_empty();
        let count = self.types.concrete_subclasses(base).len() + usize::from(includes_base);
        let mut alternatives = Vec::with_capacity(count);
        for class in self.classes.declarations.concrete_layouts(base) {
            let view = Expr {
                ty: Type::Class(class),
                kind: ExprKind::Builtin(Builtin::RecordView, vec![self.local(slot)]),
            };
            alternatives.push((class, invoke(self, class, view)?));
        }
        self.adapt_bound_methods(&mut alternatives, at)?;
        // Start with a result layout supplied by a concrete override. A sibling can
        // also return None without changing any member of that union.
        let results = || alternatives.iter().map(|(_, expr)| expr.ty);
        let union_result = results()
            .filter_map(|ty| match ty {
                Type::Union(_) if results().any(|other| other == Type::None) => {
                    Some(self.types.optional(ty))
                }
                Type::Optional(_) | Type::Union(_) => Some(ty),
                _ => None,
            })
            .find(|&ty| results().all(|other| self.types.join(other, ty) == Some(ty)));
        let union_result = union_result.or_else(|| {
            // A checked Python call contributes its result contract without a fixed slot.
            // Concrete overrides must still agree with each other on their result layout.
            let homogeneous = |unrepresented| {
                let mut types = alternatives.iter().filter_map(|(_, expr)| {
                    (matches!(expr.kind, ExprKind::Builtin(Builtin::UnrepresentedCall, _))
                        == unrepresented)
                        .then_some(expr.ty)
                });
                let ty = types.next()?;
                types.all(|other| other == ty).then_some(ty)
            };
            self.types.join(homogeneous(true)?, homogeneous(false)?)
        });
        let Some((_, mut value)) = alternatives.pop() else {
            return Err(error(
                self.source,
                at,
                "abstract record has no concrete implementation",
            ));
        };
        while let Some((class, mut next)) = alternatives.pop() {
            if next.ty != value.ty {
                let ty = if let Some(ty) = union_result {
                    ty
                } else if let Some(abi) = self.types.common_method_signature(next.ty, value.ty) {
                    abi
                } else if matches!((next.ty, value.ty), (Type::Class(a), Type::Class(b)) if
                    (a == base || self.classes.declarations.definitions[a].bases.contains(&base)) &&
                    (b == base || self.classes.declarations.definitions[b].bases.contains(&base)))
                {
                    Type::Class(base)
                } else {
                    return Err(error(
                        self.source,
                        at,
                        "record overrides must have a common result layout",
                    ));
                };
                next = self.coerce(next, ty, at)?;
                value = self.coerce(value, ty, at)?;
            }
            let test = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::ExactRecord(class), vec![self.local(slot)]),
            };
            // A store has no result to merge. Its remaining layouts can all raise.
            value = if value.ty == Type::None {
                Expr::scope(
                    vec![Statement::If(
                        test,
                        vec![Statement::Expr(next)],
                        vec![Statement::Expr(value)],
                    )],
                    Expr::none(),
                    Vec::new(),
                )
            } else {
                Expr {
                    ty: value.ty,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(next), Box::new(value)),
                }
            };
        }
        Ok(Expr::scope(
            vec![Statement::Assign(slot, receiver)],
            value,
            vec![slot],
        ))
    }

    /// Every class whose instances satisfy `isinstance(value, class)`.
    pub(super) fn record_instances(&self, class: usize) -> Vec<ir::InstanceType> {
        let records = &self.classes.declarations;
        (0..records.definitions.len())
            .filter(|&id| records.subclass(id, class))
            .map(|id| ir::InstanceType::Exact(Type::Class(id)))
            .collect()
    }

    /// The classes whose instances are stored as a value of type `class`.
    fn record_layout_instances(&self, class: usize) -> Vec<ir::InstanceType> {
        let records = &self.classes.declarations;
        (0..records.definitions.len())
            .filter(|&id| records.views_as(id, class))
            .map(|id| ir::InstanceType::Exact(Type::Class(id)))
            .collect()
    }

    /// Evaluates a receiver typed as a union of classes once, selects the member
    /// from the class id in its header and lowers the operation for that member.
    /// A member with subclasses then dispatches among them as any base view does.
    /// Only the selected branch evaluates the operation's own operands.
    pub(super) fn dispatch_union(
        &mut self,
        receiver: Expr,
        at: &impl Ranged,
        mut invoke: impl FnMut(&mut Self, Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let classes = self
            .types
            .record_union_classes(receiver.ty)
            .expect("union dispatch requires a union of classes");
        let slot = self.hidden(receiver.ty);
        let mut alternatives = Vec::with_capacity(classes.len());
        for &class in &classes {
            let view = Expr {
                ty: Type::Class(class),
                kind: ExprKind::Builtin(Builtin::RecordView, vec![self.local(slot)]),
            };
            alternatives.push((class, invoke(self, view)?));
        }
        let mut result = alternatives[0].1.ty;
        for (_, value) in &alternatives[1..] {
            // Results that are classes join into a union of classes. Members whose
            // results share no native slot need Python object operations, as an
            // unannotated mix of classes did before unions of classes existed.
            result = self.types.join(result, value.ty).ok_or_else(|| {
                self.scoped_builtin_error("a result that differs between union members", at)
            })?;
        }
        let (_, last) = alternatives.pop().expect("a union has members");
        let mut value = self.coerce(last, result, at)?;
        while let Some((class, next)) = alternatives.pop() {
            let next = self.coerce(next, result, at)?;
            let test = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::IsInstance(self.record_layout_instances(class)),
                    vec![self.local(slot)],
                ),
            };
            // A store has no result to merge.
            value = if result == Type::None {
                Expr::scope(
                    vec![Statement::If(
                        test,
                        vec![Statement::Expr(next)],
                        vec![Statement::Expr(value)],
                    )],
                    Expr::none(),
                    Vec::new(),
                )
            } else {
                Expr {
                    ty: result,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(next), Box::new(value)),
                }
            };
        }
        Ok(Expr::scope(
            vec![Statement::Assign(slot, receiver)],
            value,
            vec![slot],
        ))
    }

    /// Reads a field, property or bound class value from one member of a union.
    pub(super) fn union_member_attribute(
        &mut self,
        attribute: &ast::ExprAttribute,
        receiver: Expr,
    ) -> Result<Expr, String> {
        let Type::Class(class) = receiver.ty else {
            unreachable!("union members are fixed-layout classes")
        };
        let name = attribute.attr.as_str();
        if let Some(field) = self.setup_field(receiver.ty, name) {
            return self.read_setup_field(receiver, attribute, field);
        }
        if self.classes.methods[class].contains_key(name)
            || matches!(
                self.classes.declarations.definitions[class]
                    .static_bindings
                    .get(name),
                Some(
                    crate::classes::ClassValue::Runtime { .. }
                        | crate::classes::ClassValue::String(_)
                        | crate::classes::ClassValue::Strings { .. }
                )
            )
        {
            return self.class_attribute(attribute, class, Some(receiver), None);
        }
        let (receiver, field, ty) = self.field_value(attribute, receiver)?;
        Ok(Expr {
            ty,
            kind: ExprKind::Field(Box::new(receiver), field),
        })
    }

    /// Invoke the concrete slot, including overrides on a fixed-layout subclass.
    pub(super) fn record_primitive(
        &mut self,
        receiver: Expr,
        name: &str,
        arguments: &[Expr],
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let Type::Class(class) = receiver.ty else {
            unreachable!("record primitives require a fixed-layout receiver")
        };
        let direct = |checker: &mut Self, class: usize, receiver: Expr| {
            checker.record_slot(class, receiver, name, arguments, at)
        };
        if self.classes.has_concrete_subclasses(class) {
            self.dispatch_record(class, receiver, at, direct)
        } else {
            direct(self, class, receiver)
        }
    }

    /// Lower a primitive after its concrete receiver has been selected.
    pub(super) fn record_slot(
        &mut self,
        class: usize,
        receiver: Expr,
        name: &str,
        arguments: &[Expr],
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        self.record_slot_at(class, receiver, name, arguments, at, ir::CallSite::None)
    }

    pub(super) fn record_slot_at(
        &mut self,
        class: usize,
        receiver: Expr,
        name: &str,
        arguments: &[Expr],
        at: &impl Ranged,
        site: ir::CallSite,
    ) -> Result<Expr, String> {
        let method = self.classes.methods[class]
            .get(name)
            .ok_or_else(|| error(self.source, at, "missing record primitive"))?
            .clone();
        if method.params.len() != arguments.len() + 1
            || (matches!(name, "get" | "__setitem__")
                && method.method.unwrap().kind(self.classes.declarations)
                    != crate::classes::MethodKind::Instance)
        {
            return Err(error(
                self.source,
                at,
                "unsupported record primitive signature",
            ));
        }
        let mut inputs = vec![receiver];
        for (index, (argument, param)) in arguments.iter().zip(&method.params[1..]).enumerate() {
            let ty = if let Some(inference) = self.inference {
                inference.learn_parameter(method.id, index + 1, argument.ty);
                inference.parameter(method.id, index + 1).unwrap()
            } else {
                param.ty
            };
            inputs.push(self.coerce(argument.clone(), ty, at)?);
        }
        self.calls.insert(method.id);
        Ok(self.call_value(
            &method,
            method.returns,
            ir::CallArgs::positional_at(inputs, site),
        ))
    }

    /// `type(record)()` uses the default constructor of the actual fixed layout.
    pub(super) fn construct_receiver_type(
        &mut self,
        call: &ast::ExprCall,
    ) -> Result<Option<Expr>, String> {
        let ast::Expr::Call(ty) = &*call.func else {
            return Ok(None);
        };
        if !matches!(&*ty.func, ast::Expr::Name(n) if n.id == "type" && !self.names.contains_key("type") && self.resolve(&ty.func).is_none())
            || !ty.arguments.keywords.is_empty()
        {
            return Ok(None);
        }
        let [arg] = ty.arguments.args.as_ref() else {
            return Ok(None);
        };
        let receiver = self.expr(arg)?;
        let Type::Class(base) = receiver.ty else {
            return Err(error(
                self.source,
                arg,
                "type(value) construction requires a fixed record",
            ));
        };
        let value = self.dispatch_record(base, receiver, call, |checker, class, _| {
            checker.construct(call, class)
        })?;
        Ok(Some(value))
    }
}
