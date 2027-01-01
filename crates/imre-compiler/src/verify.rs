//! Structural checks at IR pass boundaries. These validate recorded types and
//! operation shapes, not the alias, dominance or range proofs that produced them.

use crate::ir::{
    self, Builtin, CallArgs, Expr, ExprKind, Function, InstanceType, Module, Statement, Type,
};
use ruff_python_ast::UnaryOp;

/// Checks identities before layouts, then validates statements and expression shapes.
pub(crate) fn module(module: &Module) -> Result<(), String> {
    require(
        module.source_frames.is_empty()
            || (module.source_frames.len() == module.functions.len() + 1
                && module.source_frames.last().is_some_and(Option::is_some)),
        "source frame metadata must cover the functions and module entry",
    )?;
    let classes = module.class_fields.len();
    module.types.verify_shapes(classes)?;
    require(
        module.class_metadata.len() == classes,
        "class metadata/layout count mismatch",
    )?;
    for &ty in module
        .globals
        .iter()
        .chain(module.class_fields.iter().flatten())
    {
        module.types.verify_type(ty, classes)?;
    }
    for schema in &module.json_records {
        let fields = module
            .class_fields
            .get(schema.class)
            .ok_or("invalid JSON record class")?;
        require(
            schema.fields.len() == fields.len(),
            "JSON record field count mismatch",
        )?;
    }
    // Validate every signature before checking references from other functions.
    for function in module.functions.iter().chain([&module.entry]) {
        let verifier = Verifier { module, function };
        for &ty in function.locals.iter().chain([&function.returns]) {
            verifier.ty(ty)?;
        }
        verifier.distinct_slots(&function.params)?;
    }
    let mut global_mutability = vec![None; module.globals.len()];
    for (index, function) in module.functions.iter().chain([&module.entry]).enumerate() {
        let verifier = Verifier { module, function };
        let result = (|| {
            // Shape accessors assume valid identities. Check expression and
            // embedded metadata types before inspecting any operand's shape.
            expressions(&function.body, |value, parent| {
                if matches!(value.kind, ExprKind::Builtin(Builtin::ListSpread, _)) {
                    require(
                        parent.is_some_and(|p| matches!(p.kind, ExprKind::List(_))),
                        "list spread requires an enclosing list display",
                    )?;
                }
                verifier.expression_types(value)
            })?;
            verifier.block(&function.body)?;
            expressions(&function.body, |value, _| {
                verifier.expression(value)?;
                // GlobalSet initializes both kinds. Only fixed reads may borrow across calls.
                let (slot, mutable) = match value.kind {
                    ExprKind::Builtin(Builtin::GlobalGet(slot), _) => (slot, false),
                    ExprKind::Builtin(
                        Builtin::MutableGlobalGet(slot) | Builtin::MutableGlobalSet(slot),
                        _,
                    ) => (slot, true),
                    _ => return Ok(()),
                };
                require(
                    *global_mutability[slot].get_or_insert(mutable) == mutable,
                    "fixed read of a mutable global",
                )
            })
        })();
        result.map_err(|error| {
            let name = if index == module.functions.len() {
                "entry".into()
            } else {
                format!("function #{index}")
            };
            format!("{name}: {error}")
        })?;
    }
    Ok(())
}

fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn same(actual: Type, expected: Type) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("expected {expected}, got {actual}"))
    }
}

fn expressions(
    body: &[Statement],
    mut visit: impl FnMut(&Expr, Option<&Expr>) -> Result<(), String>,
) -> Result<(), String> {
    let mut result = Ok(());
    ir::all_nodes(body, &mut |node, parent| {
        if let ir::Node::Expression(value) = node {
            result = visit(value, parent);
        }
        result.is_ok()
    });
    result
}

struct Verifier<'a> {
    module: &'a Module,
    function: &'a Function,
}

impl Verifier<'_> {
    fn ty(&self, ty: Type) -> Result<(), String> {
        self.module
            .types
            .verify_type(ty, self.module.class_fields.len())
    }

    fn local(&self, slot: usize) -> Result<Type, String> {
        self.function
            .locals
            .get(slot)
            .copied()
            .ok_or_else(|| format!("invalid local #{slot}"))
    }

    fn slots(&self, slots: &[usize]) -> Result<(), String> {
        for &slot in slots {
            self.local(slot)?;
        }
        Ok(())
    }

    fn distinct_slots(&self, slots: &[usize]) -> Result<(), String> {
        let mut seen = vec![false; self.function.locals.len()];
        for &slot in slots {
            self.local(slot)?;
            require(
                !seen[slot],
                "duplicate local in parameter or iterator slots",
            )?;
            seen[slot] = true;
        }
        Ok(())
    }

    fn callee(&self, id: usize) -> Result<&Function, String> {
        self.module
            .functions
            .get(id)
            .ok_or_else(|| format!("invalid function #{id}"))
    }

    fn arguments(&self, args: &CallArgs, params: &[Type]) -> Result<(), String> {
        require(
            args.values.len() == params.len() && args.order.len() == params.len(),
            "call argument count does not match signature",
        )?;
        let mut seen = vec![false; args.values.len()];
        for (&index, &expected) in args.order.iter().zip(params) {
            let value = args
                .values
                .get(index)
                .ok_or("call argument order has an invalid index")?;
            require(!seen[index], "call argument order is not a permutation")?;
            seen[index] = true;
            same(value.ty, expected)?;
        }
        Ok(())
    }

    fn field(&self, receiver: Type, field: usize, value: Type) -> Result<(), String> {
        let fields = match receiver {
            Type::Class(class) => self.module.class_fields[class].clone(),
            Type::Tuple(_) => self.module.types.fields(receiver).unwrap(),
            Type::ModuleSpec(id) => self.module.types.module_spec_fields(id),
            Type::Range => vec![Type::Int; 3],
            Type::SysImplementation => crate::version::implementation_fields(&self.module.types),
            Type::CompletedProcess(capture, cmd) => {
                return match field {
                    0 => same(value, self.module.types.completed_command(cmd)),
                    1 => same(value, Type::Int),
                    2 | 3 => same(value, capture.stream(field == 2)),
                    _ => Err(format!("invalid process field #{field}")),
                };
            }
            _ => return Err(format!("field access on {receiver}")),
        };
        same(
            value,
            *fields
                .get(field)
                .ok_or_else(|| format!("invalid field #{field} on {receiver}"))?,
        )
    }

    fn item(&self, receiver: Type, index: Type) -> Result<Type, String> {
        if let Some(element) = self.module.types.indexed_element(receiver) {
            same(index, Type::Int)?;
            Ok(element)
        } else if let Some((key, value)) = self.module.types.mapping(receiver) {
            same(index, key)?;
            Ok(value)
        } else {
            Err(format!("item assignment on {receiver}"))
        }
    }

    fn block(&self, body: &[Statement]) -> Result<(), String> {
        for (index, statement) in body.iter().enumerate() {
            self.statement(statement)
                .map_err(|error| format!("statement {index}: {error}"))?;
        }
        Ok(())
    }

    fn statement(&self, statement: &Statement) -> Result<(), String> {
        match statement {
            Statement::Assign(slot, value) => same(value.ty, self.local(*slot)?),
            Statement::UnpackSplitInts {
                input,
                length,
                items,
                mapped_origin,
            } => {
                require(
                    matches!(
                        (&input.kind, mapped_origin),
                        (ExprKind::Builtin(Builtin::SplitIntList { .. }, _), None)
                            | (ExprKind::Builtin(Builtin::Split, _), Some(_))
                    ),
                    "integer unpack requires an eager or mapped split conversion",
                )?;
                same(self.local(*length)?, Type::Int)?;
                for &slot in items {
                    same(self.local(slot)?, Type::Int)?;
                }
                Ok(())
            }
            Statement::Move(target, source) => same(self.local(*source)?, self.local(*target)?),
            Statement::Clear(slot) => self.local(*slot).map(|_| ()),
            Statement::Scope { body, clear } => {
                self.slots(clear)?;
                self.block(body)
            }
            Statement::SetItem(_, receiver, index, value) => {
                same(value.ty, self.item(receiver.ty, index.ty)?)
            }
            Statement::AugmentItem(receiver, index, ir::Binary::Wrap64(_), rhs) => {
                same(self.item(receiver.ty, index.ty)?, Type::Int)?;
                same(rhs.ty, Type::Int)
            }
            Statement::AugmentItem(receiver, index, _, _) => {
                self.item(receiver.ty, index.ty).map(|_| ())
            }
            Statement::SetField(receiver, field, value) => {
                self.field(receiver.ty, *field, value.ty)
            }
            Statement::AugmentField(receiver, field, ir::Binary::Wrap64(_), rhs) => {
                same(rhs.ty, Type::Int)?;
                self.field(receiver.ty, *field, Type::Int)
            }
            Statement::AugmentField(receiver, field, _, _) => {
                let Type::Class(class) = receiver.ty else {
                    return Err("augmented field assignment needs a class receiver".into());
                };
                require(
                    *field < self.module.class_fields[class].len(),
                    "invalid augmented field index",
                )
            }
            Statement::If(test, yes, no) | Statement::While(test, yes, no) => {
                same(test.ty, Type::Bool)?;
                self.block(yes)?;
                self.block(no)
            }
            Statement::For {
                target,
                cursor,
                stop,
                step,
                args,
                body,
                orelse,
            } => {
                for slot in [target, cursor, stop, step] {
                    same(self.local(*slot)?, Type::Int)?;
                }
                require(
                    (1..=3).contains(&args.len()),
                    "range loop needs one to three arguments",
                )?;
                for arg in args {
                    same(arg.ty, Type::Int)?;
                }
                self.block(body)?;
                self.block(orelse)
            }
            Statement::IterNext {
                iterator,
                key,
                value,
                ready,
                kind,
            } => {
                let ty = self.local(*iterator)?;
                let element = self.module.types.cursor_element(ty);
                let item_type = match kind {
                    crate::ir::IterNextKind::String => Some(Type::Str),
                    crate::ir::IterNextKind::SplitField => {
                        require(
                            matches!(element, Some(Type::Str | Type::Bytes)),
                            "expected a split field cursor",
                        )?;
                        None
                    }
                    crate::ir::IterNextKind::CodePoint | crate::ir::IterNextKind::Utf8Byte => {
                        Some(Type::Int)
                    }
                    crate::ir::IterNextKind::Generic => None,
                };
                if let Some(ty) = item_type {
                    same(self.local(*key)?, ty)?;
                    require(value.is_none(), "a string cursor yields one item")?;
                }
                if let Some(element) = element {
                    same(self.local(*key)?, element)?;
                    require(value.is_none(), "a typed cursor yields one item")?;
                } else {
                    same(ty, Type::Iterator)?;
                }
                same(self.local(*ready)?, Type::Bool)?;
                let slots = [*iterator, *key, *ready]
                    .into_iter()
                    .chain(*value)
                    .collect::<Vec<_>>();
                self.distinct_slots(&slots)
            }
            Statement::Return(value) => same(value.ty, self.function.returns),
            Statement::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } => {
                self.block(body)?;
                for handler in handlers {
                    if let Some(slot) = handler.name {
                        self.local(slot)?;
                    }
                    self.block(&handler.body)?;
                }
                self.block(orelse)?;
                self.block(finalbody)
            }
            Statement::Raise(Some(value)) => {
                require(
                    matches!(
                        value.exception.ty,
                        Type::Exception | Type::ImportException | Type::TimeoutExpired
                    ),
                    "raise needs an exception",
                )?;
                require(
                    value.cause.as_ref().is_none_or(|cause| {
                        self.module.types.payload(cause.ty) == Some(Type::Exception)
                    }),
                    "raise cause needs an optional exception",
                )
            }
            Statement::Raise(None)
            | Statement::Expr(_)
            | Statement::Break
            | Statement::Continue
            | Statement::Exhaust => Ok(()),
        }
    }

    fn expression_types(&self, value: &Expr) -> Result<(), String> {
        self.ty(value.ty)?;
        match &value.kind {
            ExprKind::Builtin(Builtin::Unrepresented, _) => {
                Err("unrepresented source operand in executable IR".into())
            }
            ExprKind::Set { element, .. } => self.ty(*element),
            ExprKind::Builtin(
                Builtin::JsonDecode(ty)
                | Builtin::JsonEncode(ty)
                | Builtin::JsonEncoderEncode(ty)
                | Builtin::JsonDumps(ty)
                | Builtin::JsonDump(ty)
                | Builtin::TomlDecode(ty)
                | Builtin::DictTryGet(ty)
                | Builtin::ChainMapGet(ty)
                | Builtin::DictTryPop(ty),
                _,
            ) => self.ty(*ty),
            ExprKind::Builtin(Builtin::IsInstance(kinds), _) => {
                for kind in kinds {
                    if let InstanceType::Exact(ty) = kind {
                        self.ty(*ty)?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn expression(&self, value: &Expr) -> Result<(), String> {
        let types = &self.module.types;
        match &value.kind {
            ExprKind::Int(_) => same(value.ty, Type::Int),
            ExprKind::Float(_) => same(value.ty, Type::Float),
            ExprKind::Bool(_) => same(value.ty, Type::Bool),
            ExprKind::Str(text) => {
                require(
                    matches!(value.ty, Type::Str | Type::StrLiteral(_)),
                    "string literal has non-string type",
                )?;
                require(
                    types
                        .literal_strings(value.ty)
                        .is_none_or(|choices| choices.contains(text)),
                    "string literal is outside its recorded domain",
                )
            }
            ExprKind::Bytes(_) => same(value.ty, Type::Bytes),
            ExprKind::None => same(value.ty, Type::None),
            ExprKind::Local(slot) => same(value.ty, self.local(*slot)?),
            ExprKind::Bind(slot, inner) => {
                same(value.ty, inner.ty)?;
                let storage = self.local(*slot)?;
                let payload = types.payload(storage).unwrap_or(storage);
                let source = types.payload(inner.ty).unwrap_or(inner.ty);
                require(
                    storage == inner.ty
                        || types.payload(storage) == Some(inner.ty)
                        || (types.payload(storage).is_some() && inner.ty == Type::None)
                        || (types
                            .members(payload)
                            .is_some_and(|members| members.contains(&source))
                            && (types.payload(inner.ty).is_none()
                                || types.payload(storage).is_some())),
                    "binding value cannot be promoted to its local storage",
                )
            }
            ExprKind::Scope {
                body,
                value: inner,
                clear,
            } => {
                self.slots(clear)?;
                same(value.ty, inner.ty)?;
                self.block(body)
            }
            ExprKind::List(values) => {
                let element = types
                    .element(value.ty)
                    .ok_or("list expression has non-list type")?;
                for value in values {
                    if let ExprKind::Builtin(Builtin::ListSpread, operands) = &value.kind {
                        let [input] = operands.as_slice() else {
                            return Err("list spread requires one operand".into());
                        };
                        same(value.ty, input.ty)?;
                        same(
                            types
                                .element(input.ty)
                                .ok_or("list spread requires a list")?,
                            element,
                        )?;
                    } else {
                        same(value.ty, element)?;
                    }
                }
                Ok(())
            }
            ExprKind::Dict(entries) => {
                let (key, item) = types
                    .mapping(value.ty)
                    .ok_or("dictionary expression needs mapping storage")?;
                self.ty(key)?;
                self.ty(item)?;
                for entry in entries {
                    let k = entry
                        .key
                        .as_ref()
                        .ok_or("fixed dictionary display cannot expand a mapping")?;
                    same(k.ty, key)?;
                    same(entry.value.ty, item)?;
                }
                Ok(())
            }
            ExprKind::Set { element, values } => {
                require(
                    types.set_element(value.ty) == Some(*element),
                    "set expression has inconsistent element type",
                )?;
                for value in values {
                    same(value.ty, *element)?;
                }
                Ok(())
            }
            ExprKind::Tuple(values) => {
                let fields = if let Type::ModuleSpec(id) = value.ty {
                    types.module_spec_fields(id)
                } else {
                    types
                        .fields(value.ty)
                        .ok_or("tuple expression has non-tuple type")?
                };
                require(fields.len() == values.len(), "tuple field count mismatch")?;
                for (value, field) in values.iter().zip(fields) {
                    same(value.ty, field)?;
                }
                Ok(())
            }
            ExprKind::Present(inner) => require(
                types.payload(value.ty) == Some(inner.ty),
                "present value does not match optional payload",
            ),
            ExprKind::Absent(_) => require(
                types.payload(value.ty).is_some(),
                "absent value must have optional storage",
            ),
            ExprKind::Unwrap(inner) => require(
                types.payload(inner.ty) == Some(value.ty),
                "unwrap result does not match optional payload",
            ),
            ExprKind::Compare(values, ops) => {
                same(value.ty, Type::Bool)?;
                require(
                    !ops.is_empty() && values.len() == ops.len() + 1,
                    "comparison operand/operator count mismatch",
                )
            }
            ExprKind::Boolean(_, values) => {
                same(value.ty, Type::Bool)?;
                require(!values.is_empty(), "boolean expression has no operands")?;
                for value in values {
                    same(value.ty, Type::Bool)?;
                }
                Ok(())
            }
            ExprKind::Conditional(test, yes, no) => {
                same(test.ty, Type::Bool)?;
                same(yes.ty, value.ty)?;
                same(no.ty, value.ty)
            }
            ExprKind::Unary(UnaryOp::Not, _) => same(value.ty, Type::Bool),
            ExprKind::Unary(_, operand) => same(value.ty, operand.ty),
            ExprKind::Call(id, args) => {
                let callee = self.callee(*id)?;
                same(value.ty, callee.returns)?;
                self.arguments(
                    args,
                    &callee
                        .params
                        .iter()
                        .map(|&slot| callee.locals[slot])
                        .collect::<Vec<_>>(),
                )
            }
            ExprKind::Callable { function, receiver } => {
                let callee = self.callee(*function)?;
                let (params, returns) = types
                    .signature(value.ty)
                    .ok_or("callable expression has non-callable type")?;
                let mut expected = callee.params.iter().map(|&slot| callee.locals[slot]);
                if let Some(receiver) = receiver {
                    same(
                        receiver.ty,
                        expected
                            .next()
                            .ok_or("bound callable target has no receiver parameter")?,
                    )?;
                }
                require(
                    params.into_iter().eq(expected),
                    "callable parameter types do not match target",
                )?;
                // A cold callable returns the coroutine to Python. Its native
                // adapter runs the target body when awaited and returns its payload.
                let native_result = if matches!(returns, Type::Coroutine(_)) {
                    types.awaited(returns).unwrap()
                } else {
                    returns
                };
                same(native_result, callee.returns)
            }
            ExprKind::Invoke { callable, args } => {
                let (params, returns) = types
                    .signature(callable.ty)
                    .ok_or("indirect call needs a callable")?;
                same(value.ty, returns)?;
                self.arguments(args, &params)
            }
            ExprKind::Construct { initializer, args } => {
                require(
                    matches!(value.ty, Type::Class(_)),
                    "constructor result must be a class",
                )?;
                let callee = self.callee(*initializer)?;
                same(callee.returns, Type::None)?;
                let mut params = callee.params.iter().map(|&slot| callee.locals[slot]);
                same(
                    value.ty,
                    params
                        .next()
                        .ok_or("initializer has no receiver parameter")?,
                )?;
                self.arguments(args, &params.collect::<Vec<_>>())
            }
            ExprKind::Exception { message, .. } => {
                same(value.ty, Type::Exception)?;
                if let Some(message) = message {
                    same(message.ty, Type::Str)?;
                }
                Ok(())
            }
            ExprKind::Field(receiver, field) => {
                if self.module.word_field(receiver.ty, *field) {
                    return Err("a raw integer field cannot be read as a tagged owner".into());
                }
                self.field(receiver.ty, *field, value.ty)
            }
            ExprKind::Builtin(operation, args) => {
                match operation {
                    Builtin::BoxedResultCallable(adapter) => {
                        let [entry] = args.as_slice() else {
                            return Err("a callable result view needs one source".into());
                        };
                        let body = self.callee(*adapter)?;
                        let (params, result) = types
                            .signature(entry.ty)
                            .ok_or("the boxed provider must be callable")?;
                        require(
                            matches!(entry.kind, ExprKind::Builtin(Builtin::StaticFunction(_), _))
                                && params.is_empty()
                                && result != Type::ObjectValue
                                && types.nullary_object_callback(value.ty)
                                && body.params.is_empty()
                                && body.returns == Type::ObjectValue,
                            "the boxed provider requires an unbound nullary function and a checked adapter",
                        )?;
                    }
                    Builtin::DefaultCallable(adapter) => {
                        let [entry] = args.as_slice() else {
                            return Err("a defaulted callback needs one source function".into());
                        };
                        require(
                            matches!(entry.kind, ExprKind::Builtin(Builtin::StaticFunction(_), _)),
                            "a defaulted callback must preserve a static function",
                        )?;
                        let (full, result) = types
                            .signature(entry.ty)
                            .ok_or("defaulted source is not callable")?;
                        let (prefix, returns) = types
                            .signature(value.ty)
                            .ok_or("shortened view is not callable")?;
                        let body = self.callee(*adapter)?;
                        same(result, returns)?;
                        same(body.returns, returns)?;
                        require(
                            full.len() > prefix.len()
                                && full.starts_with(&prefix)
                                && prefix
                                    .into_iter()
                                    .eq(body.params.iter().map(|&slot| body.locals[slot])),
                            "defaulted callback does not match its positional prefix",
                        )?;
                    }
                    Builtin::StaticFunction(function) => {
                        let [entry] = args.as_slice() else {
                            return Err("static function needs one callable".into());
                        };
                        same(value.ty, entry.ty)?;
                        require(
                            matches!(crate::callables::singleton_entry(entry).kind,
                                ExprKind::Callable { function: target, receiver: None } if target == *function),
                            "static function does not own its declared entry",
                        )?;
                    }
                    Builtin::StringFormat(labels) => {
                        let Some((template, fields)) = args.split_first() else {
                            return Err("str.format needs a template".into());
                        };
                        same(value.ty, Type::Str)?;
                        same(template.ty, Type::Str)?;
                        require(
                            labels.len() == fields.len()
                                && fields
                                    .iter()
                                    .all(|field| self.module.types.named_format_field(field.ty)),
                            "str.format needs one supported value per field label",
                        )?;
                    }
                    Builtin::FindTypedAttribute
                    | Builtin::SetTypedAttribute
                    | Builtin::DeleteTypedAttribute => {
                        let Some(Type::Class(id)) = args.first().map(|arg| arg.ty) else {
                            return Err("typed attribute receiver must be a class".into());
                        };
                        let types = &self.module.types;
                        let payload = self
                            .module
                            .class_metadata
                            .get(id)
                            .and_then(|meta| meta.attribute_type)
                            .ok_or("missing typed attribute payload")?;
                        require(
                            payload.is_attribute_payload()
                                && (value.ty == Type::None
                                    || types.payload(value.ty) == Some(payload))
                                && args.get(2).is_none_or(|item| item.ty == payload),
                            "attribute operation differs from the declared payload",
                        )?;
                        for layout in std::iter::once(Type::Class(id))
                            .chain(types.concrete_subclasses(id).iter().copied())
                        {
                            let Type::Class(class) = layout else {
                                return Err("invalid typed attribute subclass".into());
                            };
                            let info = self
                                .module
                                .class_metadata
                                .get(class)
                                .ok_or("missing typed attribute metadata")?;
                            let fields = self
                                .module
                                .class_fields
                                .get(class)
                                .ok_or("missing typed attribute layout")?;
                            let count = info.fields.len();
                            let storage = match fields.get(2 * count..) {
                                Some([]) => {
                                    args.len() == 2
                                        || matches!(
                                            &args[1].kind,
                                            ExprKind::Str(name) if info.fields.iter().any(|f| f.name == *name)
                                        )
                                }
                                Some([slot]) => {
                                    types.payload(*slot).and_then(|dict| types.mapping(dict))
                                        == Some((Type::Str, payload))
                                }
                                _ => false,
                            };
                            require(
                                info.attribute_type == Some(payload)
                                    && storage
                                    && fields[..count].iter().all(|&t| t == payload)
                                    && fields[count..2 * count].iter().all(|&t| t == Type::Bool),
                                "inconsistent typed attribute layout",
                            )?;
                        }
                    }
                    Builtin::RecordFromFields => {
                        let layout: &[Type] = match value.ty {
                            Type::Range => &[Type::Int; 3],
                            Type::Class(id) => self
                                .module
                                .class_fields
                                .get(id)
                                .ok_or("unknown class layout")?,
                            _ => return Err("nominal record layout required".into()),
                        };
                        require(
                            layout.len() == args.len(),
                            "record field count differs from its layout",
                        )?;
                        for (field, expected) in args.iter().zip(layout) {
                            same(field.ty, *expected)?;
                        }
                    }
                    Builtin::IsFactorySlot(slot) => {
                        let [arg] = args.as_slice() else {
                            return Err("factory identity needs one callable".into());
                        };
                        let &ty = self
                            .module
                            .globals
                            .get(*slot)
                            .ok_or("invalid constructor slot")?;
                        same(arg.ty, ty)?;
                        same(value.ty, Type::Bool)?;
                    }
                    Builtin::GlobalGet(slot) | Builtin::MutableGlobalGet(slot) => {
                        let ty = *self
                            .module
                            .globals
                            .get(*slot)
                            .ok_or("invalid global slot")?;
                        require(args.is_empty(), "global read takes no arguments")?;
                        same(value.ty, ty)?;
                    }
                    Builtin::GlobalSet(slot) | Builtin::MutableGlobalSet(slot) => {
                        let ty = *self
                            .module
                            .globals
                            .get(*slot)
                            .ok_or("invalid global slot")?;
                        let [arg] = args.as_slice() else {
                            return Err("global write needs one argument".into());
                        };
                        same(arg.ty, ty)?;
                        same(value.ty, Type::None)?;
                    }
                    Builtin::StrEnumMember { class, member } => {
                        let metadata = self
                            .module
                            .class_metadata
                            .get(*class)
                            .ok_or("invalid enum class")?;
                        require(*member < metadata.enum_members.len(), "invalid enum member")?;
                        require(
                            matches!(value.ty, Type::IntEnum(id) | Type::StrEnum(id) | Type::Enum(id) if id == *class),
                            "enum member result has the wrong class",
                        )?;
                    }
                    Builtin::SortedRecordRows { class, columns } => {
                        let fields = self
                            .module
                            .class_fields
                            .get(*class)
                            .ok_or("invalid sorted row class")?;
                        require(
                            fields.len() == columns.len()
                                && columns
                                    .iter()
                                    .all(|&column| usize::from(column) <= args.len()),
                            "invalid sorted row columns",
                        )?;
                    }
                    _ => {}
                }
                operation
                    .verify_specialization(args, value.ty, self.module)
                    .map_err(str::to_owned)
            }
            // Arithmetic and value-selecting boolean semantics remain the
            // frontend's responsibility; all child identities are still checked.
            ExprKind::BooleanValue(_, left, _, Some(predicate)) => {
                same(left.ty, self.local(predicate.receiver)?)?;
                same(predicate.condition.ty, Type::Bool)
            }
            ExprKind::Binary(ir::Binary::Wrap64(_), left, right, _) => {
                same(left.ty, Type::Int)?;
                same(right.ty, Type::Int)?;
                same(value.ty, Type::Int)
            }
            ExprKind::Binary(..) | ExprKind::BooleanValue(..) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> Module {
        Module {
            types: Default::default(),
            class_fields: Vec::new(),
            class_metadata: Vec::new(),
            policy: crate::OptimizationPolicy::default(),
            command_flags: None,
            json_records: Vec::new(),
            globals: Vec::new(),
            source_frames: Vec::new(),
            recursive_functions: Default::default(),
            functions: Vec::new(),
            entry: Function {
                params: Vec::new(),
                returns: Type::None,
                locals: Vec::new(),
                body: Vec::new(),
            },
        }
    }

    fn reject(module: &Module, expected: &str) {
        let error = super::module(module).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }

    #[test]
    fn mutable_global_cannot_be_read_as_fixed() {
        let mut module = empty();
        module.globals.push(Type::Int);
        module.functions.push(Function {
            body: vec![Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::MutableGlobalSet(0), vec![Expr::integer(2)]),
            })],
            ..module.entry.clone()
        });
        let read = |op| {
            Statement::Expr(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(op, vec![]),
            })
        };
        module.entry.body = vec![
            Statement::store_global(0, Expr::integer(1)),
            read(Builtin::GlobalGet(0)),
        ];
        reject(&module, "fixed read of a mutable global");
        module.entry.body[1] = read(Builtin::MutableGlobalGet(0));
        super::module(&module).unwrap();
    }

    #[test]
    fn rejects_inference_markers_in_storage_and_executable_operations() {
        let mut module = empty();
        module.entry.locals.push(Type::Unrepresented);
        reject(&module, "unrepresented value");
        module.entry.locals.clear();

        module.entry.body = vec![Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::Unrepresented, vec![]),
        })];
        reject(&module, "unrepresented source operand");
    }

    #[test]
    fn list_spread_requires_a_display_and_an_operand() {
        let mut module = empty();
        let spread = Expr {
            ty: Type::ListInt,
            kind: ExprKind::Builtin(Builtin::ListSpread, vec![]),
        };
        module.entry.body = vec![Statement::Expr(spread.clone())];
        reject(&module, "enclosing list display");
        module.entry.body = vec![Statement::Expr(Expr {
            ty: Type::ListInt,
            kind: ExprKind::List(vec![spread]),
        })];
        reject(&module, "list spread requires one operand");
    }

    #[test]
    fn checks_format_field_labels_and_types_before_emission() {
        let mut module = empty();
        let format = |fields: Vec<Expr>| {
            let mut args = vec![Expr {
                ty: Type::Str,
                kind: ExprKind::Str("{item}".into()),
            }];
            args.extend(fields);
            Statement::Expr(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::StringFormat(vec!["item".into()]), args),
            })
        };
        for field in [Expr::integer(1), Expr::none()] {
            module.entry.body = vec![format(vec![field])];
            super::module(&module).unwrap();
        }
        let unsupported = Expr {
            ty: Type::Bytes,
            kind: ExprKind::Bytes(vec![1]),
        };
        for invalid in [
            vec![],
            vec![unsupported],
            vec![Expr::none(), Expr::integer(1)],
        ] {
            module.entry.body = vec![format(invalid)];
            reject(&module, "str.format needs one supported value");
        }
    }

    #[test]
    fn extra_attributes_depend_on_checked_uses_and_exact_payloads() {
        let source = "class Cell:\n    value: int\n\nx = Cell()\nx.value = 7\nprint(x.value)\n";
        let check = |input: &str| {
            let graph = crate::modules::SourceGraph::single(input).unwrap();
            crate::frontend::lower(&graph).unwrap()
        };
        let plain = check(source);
        let cell = plain
            .class_metadata
            .iter()
            .position(|c| c.name == "Cell")
            .unwrap();
        assert_eq!(plain.class_metadata[cell].attribute_type, None);
        assert_eq!(plain.class_fields[cell], [Type::Int, Type::Bool]);
        let reads = check(&format!(
            "{source}def remove(cell: Cell, name: str) -> None:\n    delattr(cell, name)\nremove(x, 'value')\nprint(getattr(x, 'missing', 8))\n"
        ));
        super::module(&reads).unwrap();
        assert_eq!(reads.class_metadata[cell].attribute_type, Some(Type::Int));
        assert_eq!(reads.class_fields[cell], plain.class_fields[cell]);
        let mut module = check(&format!(
            "{source}def put(cell: Cell, name: str) -> None:\n    setattr(cell, name, 9)\nput(x, 'extra')\n"
        ));
        super::module(&module).unwrap();
        assert_eq!(module.class_metadata[cell].attribute_type, Some(Type::Int));
        assert_eq!(&module.class_fields[cell][..2], &plain.class_fields[cell]);
        assert_eq!(module.class_fields[cell].len(), 3);
        module.class_metadata[cell].attribute_type = Some(Type::Bytes);
        reject(&module, "attribute operation differs");
        module.class_metadata[cell].attribute_type = Some(Type::Int);
        module.class_fields[cell][2] = Type::Int;
        reject(&module, "inconsistent typed attribute layout");
        module.class_fields[cell].pop();
        reject(&module, "inconsistent typed attribute layout");
    }

    #[test]
    fn checks_type_identities_before_using_shape_accessors() {
        for ty in [Type::List(usize::MAX), Type::Class(0), Type::Callable(0)] {
            let mut module = empty();
            module.entry.locals.push(ty);
            reject(&module, "invalid type identity");
        }
        let mut module = empty();
        let Type::List(id) = module.types.list(Type::Str) else {
            unreachable!()
        };
        module.entry.locals.push(Type::Dict(id));
        reject(&module, "invalid type identity");

        let module = empty();
        module.types.list(Type::List(0));
        reject(&module, "forward or cyclic reference");
    }

    #[test]
    fn checks_call_permutations_types_and_results() {
        let mut module = empty();
        module.functions.push(Function {
            params: vec![0, 1],
            returns: Type::None,
            locals: vec![Type::Int, Type::Float],
            body: Vec::new(),
        });
        let mut args = CallArgs {
            site: ir::CallSite::None,
            exhaustive_enum_match: false,
            values: vec![
                Expr {
                    ty: Type::Float,
                    kind: ExprKind::Float(2.0),
                },
                Expr::integer(1),
            ],
            order: vec![1, 0],
        };
        let call = |args| {
            Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Call(0, args),
            })
        };
        module.entry.body = vec![call(args.clone())];
        super::module(&module).unwrap();
        for (order, error) in [
            (vec![1, 1], "not a permutation"),
            (vec![1, 2], "invalid index"),
            (vec![1], "argument count"),
            (vec![0, 1], "expected int, got float"),
        ] {
            args.order = order;
            module.entry.body = vec![call(args.clone())];
            reject(&module, error);
        }
        module.entry.body = vec![Statement::Expr(Expr {
            ty: Type::Int,
            kind: ExprKind::Call(
                0,
                CallArgs::positional(vec![Expr::integer(1), Expr::integer(1)]),
            ),
        })];
        reject(&module, "expected None, got int");
        module.entry.body = vec![Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Call(1, CallArgs::positional(Vec::new())),
        })];
        reject(&module, "invalid function #1");
    }

    #[test]
    fn checks_bound_targets_and_indirect_signatures() {
        let mut module = empty();
        module.functions.push(Function {
            params: vec![0, 1],
            returns: Type::Int,
            locals: vec![Type::Str, Type::Int],
            body: Vec::new(),
        });
        let signature = module.types.callable(vec![Type::Int], Type::Int);
        let receiver = Expr {
            ty: Type::Str,
            kind: ExprKind::Str("receiver".into()),
        };
        let callable = Expr {
            ty: signature,
            kind: ExprKind::Callable {
                function: 0,
                receiver: Some(Box::new(receiver)),
            },
        };
        let invoke = |args| {
            Statement::Expr(Expr {
                ty: Type::Int,
                kind: ExprKind::Invoke {
                    callable: Box::new(callable.clone()),
                    args,
                },
            })
        };
        module.entry.body = vec![invoke(CallArgs::positional(vec![Expr::integer(1)]))];
        super::module(&module).unwrap();
        module.entry.body = vec![invoke(CallArgs::positional(Vec::new()))];
        reject(&module, "argument count");
        module.functions[0].locals[0] = Type::Float;
        module.entry.body = vec![Statement::Expr(callable)];
        reject(&module, "expected float, got str");
    }

    #[test]
    fn checks_the_awaited_result_of_a_coroutine_callback() {
        let mut module = empty();
        module.functions.push(Function {
            params: Vec::new(),
            returns: Type::Int,
            locals: Vec::new(),
            body: vec![Statement::Return(Expr::integer(1))],
        });
        let make_callback = |result| {
            Statement::Expr(Expr {
                ty: module
                    .types
                    .callable(Vec::new(), module.types.coroutine(result)),
                kind: ExprKind::Callable {
                    function: 0,
                    receiver: None,
                },
            })
        };
        module.entry.body = vec![make_callback(Type::Int)];
        super::module(&module).unwrap();
        module.entry.body = vec![make_callback(Type::Float)];
        reject(&module, "expected int, got float");
    }

    #[test]
    fn weak_proxy_upgrade_returns_its_referent_class() {
        let module = empty();
        let check = |input, result| {
            let arg = Expr::local(0, input);
            Builtin::WeakProxyTarget.verify_specialization(&[arg], result, &module)
        };
        assert!(check(Type::WeakProxy(0), Type::Class(0)).is_ok());
        assert!(check(Type::WeakProxy(0), Type::Class(1)).is_err());
        assert!(check(Type::Class(0), Type::Class(0)).is_err());
    }

    #[test]
    fn callable_context_returns_the_bound_method_receiver_class() {
        let source = "\
from enum import Enum
class Mode(Enum):
    ON = 'on'
    def label(self, value: int = 1) -> int:
        return value
class Item:
    def label(self, value: int = 1) -> int:
        return value
";
        let graph = crate::modules::SourceGraph::single(source).unwrap();
        let module = crate::frontend::lower(&graph).unwrap();
        let class = |name| {
            module
                .class_metadata
                .iter()
                .position(|c| c.name == name)
                .unwrap()
        };
        let item = class("Item");
        let mode = class("Mode");
        let receiver = Type::Class(item);
        let signature = module.types.callable(vec![Type::Int], Type::Int);
        let method = |owner| {
            Expr::local(
                0,
                module
                    .types
                    .source_method(signature, owner, 0, Some(Type::Class(owner))),
            )
        };
        let check = |args: &[Expr], result| {
            Builtin::CallableContext.verify_specialization(args, result, &module)
        };
        assert!(check(&[method(item)], receiver).is_ok());
        assert!(check(&[method(item)], Type::Class(mode)).is_err());
        assert!(check(&[method(mode)], Type::Class(mode)).is_err());
        assert!(check(&[method(item)], Type::Int).is_err());
        assert!(check(&[Expr::local(0, signature)], receiver).is_err());
        assert!(check(&[Expr::integer(1)], receiver).is_err());
        assert!(check(&[], receiver).is_err());
        assert!(check(&[method(item), method(item)], receiver).is_err());
    }

    #[test]
    fn checks_sumprod_float_result_requires_a_nonempty_list_literal() {
        let mut module = empty();
        let floats = module.types.list(Type::Float);
        module.entry.locals = vec![floats, Type::Float];
        let unknown = Expr::local(0, floats);
        let literal = |items| Expr {
            ty: floats,
            kind: ExprKind::List(items),
        };
        let empty = literal(vec![]);
        let spread = literal(vec![Expr {
            ty: floats,
            kind: ExprKind::Builtin(Builtin::ListSpread, vec![unknown.clone()]),
        }]);
        let nonempty = literal(vec![Expr::local(1, Type::Float)]);
        let exposed = Expr {
            ty: floats,
            kind: ExprKind::Bind(0, Box::new(nonempty.clone())),
        };
        let mut verify = |left, right, result| {
            module.entry.body = vec![Statement::Expr(Expr {
                ty: result,
                kind: ExprKind::Builtin(Builtin::Sumprod, vec![left, right]),
            })];
            super::module(&module)
        };
        verify(nonempty.clone(), unknown.clone(), Type::Float).unwrap();
        verify(unknown.clone(), nonempty.clone(), Type::Float).unwrap();
        verify(unknown.clone(), unknown.clone(), Type::ObjectValue).unwrap();
        verify(empty.clone(), empty.clone(), Type::ObjectValue).unwrap();
        verify(spread.clone(), spread.clone(), Type::ObjectValue).unwrap();

        let ints = Expr {
            ty: Type::ListInt,
            kind: ExprKind::List(vec![Expr::integer(1)]),
        };
        for (left, right) in [
            (unknown.clone(), unknown.clone()),
            (empty.clone(), empty),
            (spread.clone(), spread),
            (exposed, unknown),
            (ints, nonempty),
        ] {
            let error = verify(left, right, Type::Float).unwrap_err();
            assert!(error.contains("invalid specialized operation"), "{error}");
        }
    }

    #[test]
    fn checks_specialized_shapes_and_bounds_without_reproving_them() {
        let mut module = empty();
        module.entry.locals = vec![Type::ListInt, Type::Int];
        let read = |min, max, args| {
            Statement::Expr(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::ListGetBoundedInBounds { min, max }, args),
            })
        };
        let args = vec![Expr::local(0, Type::ListInt), Expr::local(1, Type::Int)];
        module.entry.body = vec![read(0, 10, args.clone())];
        super::module(&module).unwrap();
        for (min, max, args) in [
            (10, 0, args.clone()),
            (0, 1_i64 << 62, args.clone()),
            (0, 10, vec![]),
            (
                0,
                10,
                vec![
                    Expr {
                        ty: Type::ListInt,
                        kind: ExprKind::List(Vec::new()),
                    },
                    Expr::integer(1),
                ],
            ),
            (
                0,
                10,
                vec![Expr::local(0, Type::ListInt), Expr::integer(-1)],
            ),
        ] {
            module.entry.body = vec![read(min, max, args)];
            reject(&module, "invalid specialized operation");
        }
    }

    #[test]
    fn visits_hidden_scopes_and_reports_the_failing_stage() {
        let mut module = empty();
        module.entry.body = vec![Statement::If(
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Bool(false),
            },
            vec![Statement::Expr(Expr {
                ty: Type::Int,
                kind: ExprKind::Scope {
                    body: vec![Statement::Clear(7)],
                    value: Box::new(Expr::integer(1)),
                    clear: Vec::new(),
                },
            })],
            Vec::new(),
        )];
        let error = crate::verify_after(&module, "list bounds specialization").unwrap_err();
        assert!(
            error.contains("after list bounds specialization: entry:"),
            "{error}"
        );
        assert!(error.contains("invalid local #7"), "{error}");
        module.entry.locals.push(Type::Int);
        module.entry.body = vec![Statement::Scope {
            body: Vec::new(),
            clear: vec![0, 0],
        }];
        // Repeated cleanup is harmless because Clear restores the empty value.
        super::module(&module).unwrap();
        module.entry.params = vec![0, 0];
        reject(&module, "duplicate local");
    }

    #[test]
    fn rejects_inconsistent_expression_storage() {
        let mut module = empty();
        module.entry.locals.push(Type::Bool);
        module.entry.body = vec![Statement::Assign(0, Expr::integer(1))];
        reject(&module, "expected bool, got int");
        module.entry.body = vec![Statement::Expr(Expr {
            ty: module.types.tuple(vec![Type::Int]),
            kind: ExprKind::Tuple(Vec::new()),
        })];
        reject(&module, "tuple field count");
        module.entry.body = vec![Statement::Expr(Expr {
            ty: module.types.optional(Type::Str),
            kind: ExprKind::Present(Box::new(Expr::integer(1))),
        })];
        reject(&module, "optional payload");
    }
}
