//! Check dataclass construction, including normalized inputs and copies.

use super::*;

pub(super) struct Normalizer<'a> {
    pub field: &'a str,
    pub wrapper: usize,
    pub module: ModuleId,
    pub call: &'a ast::ExprCall,
}

impl<'a> Checker<'a> {
    /// A Python constructor can accept a literal mapping when its first and
    /// only post-init action wraps that field in a generated, side-effect-free
    /// dataclass. Store the normalized value directly in the fixed record.
    pub(super) fn normalized_record_input(&self, class: usize) -> Option<Normalizer<'a>> {
        let owner = &self.classes.declarations.definitions[class];
        if !owner.generated_initializer || !owner.dataclass?.frozen {
            return None;
        }
        let (i, post) = owner
            .methods
            .iter()
            .enumerate()
            .find(|(_, m)| m.name.as_str() == "__post_init__")?;
        let this = post
            .parameters
            .iter_non_variadic_params()
            .next()?
            .name()
            .as_str();
        let [ast::Stmt::If(branch)] = post.body.as_slice() else {
            return None;
        };
        if !branch.elif_else_clauses.is_empty() {
            return None;
        }
        let ast::Expr::Call(test) = &*branch.test else {
            return None;
        };
        let module = owner.method_origins[i].module;
        let builtin = |expr: &ast::Expr, name: &str| self.graph.reads_builtin(module, expr, name);
        let [value, class_spec] = test.arguments.args.as_ref() else {
            return None;
        };
        let field = crate::classes::receiver_field(value, this)?;
        if !builtin(&test.func, "isinstance")
            || !test.arguments.keywords.is_empty()
            || !builtin(class_spec, "dict")
        {
            return None;
        }
        let [ast::Stmt::Expr(stmt)] = branch.body.as_slice() else {
            return None;
        };
        let ast::Expr::Call(set) = &*stmt.value else {
            return None;
        };
        let ast::Expr::Attribute(setter) = &*set.func else {
            return None;
        };
        if setter.attr.as_str() != "__setattr__"
            || !builtin(&setter.value, "object")
            || !set.arguments.keywords.is_empty()
        {
            return None;
        }
        let [
            ast::Expr::Name(receiver),
            ast::Expr::StringLiteral(name),
            ast::Expr::Call(wrap),
        ] = set.arguments.args.as_ref()
        else {
            return None;
        };
        if receiver.id.as_str() != this
            || name.value.to_str() != field
            || !wrap.arguments.args.is_empty()
        {
            return None;
        }
        let [kw] = wrap.arguments.keywords.as_ref() else {
            return None;
        };
        if kw.arg.is_none() || crate::classes::receiver_field(&kw.value, this) != Some(field) {
            return None;
        }
        let Binding::Definition(target) = self.graph.resolve(module, &wrap.func)? else {
            return None;
        };
        let &index = self.classes.declarations.ids.get(&target)?;
        let wrapper = &self.classes.declarations.definitions[index];
        if !wrapper.generated_initializer
            || self.classes.methods[index].contains_key("__post_init__")
            || wrapper
                .fields
                .iter()
                .any(|f| matches!(f.default, Some(crate::classes::FieldDefault::Record { .. })))
        {
            return None;
        }
        let offset = owner.fields.iter().position(|f| f.name == field)?;
        (self.classes.fields[class][offset] == Type::Class(index)).then_some(Normalizer {
            field,
            wrapper: index,
            module,
            call: wrap,
        })
    }
}

/// A closed `**kwargs` dataclass copy consumes precisely the caller's fixed
/// keyword names. No general variadic dictionary escapes into native code.
pub(super) fn copies_keywords(
    method: &ast::StmtFunctionDef,
    graph: &SourceGraph,
    module: usize,
) -> bool {
    let parameters = &method.parameters;
    let Some(kwargs) = &parameters.kwarg else {
        return false;
    };
    if !method.decorator_list.is_empty()
        || method.is_async
        || parameters.vararg.is_some()
        || parameters.iter_non_variadic_params().count() != 1
        || method
            .returns
            .as_deref()
            .and_then(|r| graph.resolve_type(module, r))
            != Some(Binding::Intrinsic(Intrinsic::SelfType))
    {
        return false;
    }
    let receiver = parameters
        .iter_non_variadic_params()
        .next()
        .unwrap()
        .name()
        .as_str();
    let is_name =
        |expr: &ast::Expr, name: &str| matches!(expr, ast::Expr::Name(n) if n.id.as_str() == name);
    let body = match method.body.as_slice() {
        [ast::Stmt::Expr(s), rest @ ..] if matches!(&*s.value, ast::Expr::StringLiteral(_)) => rest,
        body => body,
    };
    let [ast::Stmt::Return(ret)] = body else {
        return false;
    };
    let Some(ast::Expr::Call(call)) = ret.value.as_deref() else {
        return false;
    };
    let ast::Expr::Call(ty) = &*call.func else {
        return false;
    };
    let [v] = ty.arguments.args.as_ref() else {
        return false;
    };
    if !graph.reads_builtin(module, &ty.func, "type")
        || !is_name(v, receiver)
        || !ty.arguments.keywords.is_empty()
        || !call.arguments.args.is_empty()
    {
        return false;
    }
    let [kw] = call.arguments.keywords.as_ref() else {
        return false;
    };
    let ast::Expr::Dict(d) = &kw.value else {
        return false;
    };
    let [base, updates] = d.items.as_slice() else {
        return false;
    };
    if kw.arg.is_some()
        || base.key.is_some()
        || updates.key.is_some()
        || !is_name(&updates.value, kwargs.name.as_str())
    {
        return false;
    }
    let ast::Expr::Call(asdict) = &base.value else {
        return false;
    };
    graph.resolve(module, &asdict.func) == Some(Binding::Intrinsic(Intrinsic::AsDict))
        && matches!(asdict.arguments.args.as_ref(), [arg] if is_name(arg, receiver))
        && asdict.arguments.keywords.is_empty()
}

impl Checker<'_> {
    /// A shallow replacement reads ordinary init fields on the exact runtime
    /// class. There must be no hooks or descriptors involved in those reads.
    pub(super) fn replace_dataclass(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let [object] = call.arguments.args.as_ref() else {
            return Err(error(
                self.source,
                call,
                "dataclasses.replace requires one positional instance",
            ));
        };
        let receiver = self.expr(object)?;
        let Type::Class(class) = receiver.ty else {
            return Err(error(
                self.source,
                object,
                "dataclasses.replace requires a dataclass instance",
            ));
        };
        let owner = &self.classes.declarations.definitions[class];
        let plain = |ty| {
            self.types.asdict_scalar(ty)
                || matches!(ty, Type::Enum(_) | Type::IntEnum(_) | Type::StrEnum(_))
        };
        let fields = &self.classes.fields[class];
        if !owner.generated_initializer
            || owner.dataclass.is_none_or(|d| d.value_struct)
            || !owner.abstract_methods.is_empty()
            || self.classes.has_concrete_subclasses(class)
            || owner.node.arguments.as_ref().is_some_and(|a| !a.is_empty())
            || !owner.node.body.iter().all(|stmt| match stmt {
                ast::Stmt::AnnAssign(field) => field.simple,
                ast::Stmt::Pass(_) => true,
                ast::Stmt::Expr(s) => matches!(&*s.value, ast::Expr::StringLiteral(_)),
                // Generated initializers already invoke a checked self-only
                // post-init. Never bypass a missing or deferred hook.
                ast::Stmt::FunctionDef(f) if f.name.as_str() == "__post_init__" => {
                    f.decorator_list.is_empty()
                        && !f.is_async
                        && !imre_ast::code_flags::is_generator(&f.body)
                        && self.classes.methods[class].contains_key("__post_init__")
                        && self.normalized_record_input(class).is_none()
                }
                ast::Stmt::FunctionDef(f) => {
                    !f.name.starts_with("__") && f.decorator_list.is_empty()
                }
                _ => false,
            })
            || !fields.iter().all(|&ty| {
                plain(ty)
                    || self.types.element(ty).is_some_and(plain)
                    || self.types.set_element(ty).is_some_and(plain)
                    || self
                        .types
                        .plain_dict(ty)
                        .is_some_and(|(k, v)| plain(k) && plain(v))
            })
        {
            return Err(error(
                self.source,
                object,
                "dataclasses.replace requires an exact plain dataclass with a generated initializer",
            ));
        }
        // Every field must have an init parameter of the same layout. Passing
        // all of them also prevents defaults or factories from running again.
        let complete = self.classes.methods[class]
            .get("__init__")
            .is_some_and(|init| {
                owner.fields.len() == fields.len()
                    && init.params.len() == fields.len() + 1
                    && owner.fields.iter().zip(fields).all(|(field, &ty)| {
                        init.params[1..]
                            .iter()
                            .any(|p| p.name == field.name && p.ty == ty)
                    })
            });
        if !complete {
            return Err(error(
                self.source,
                object,
                "dataclasses.replace requires all fields to be initializer parameters",
            ));
        }
        let mut seen = HashSet::new();
        for kw in &call.arguments.keywords {
            let Some(name) = &kw.arg else {
                return Err(error(self.source, kw, calls::UNSUPPORTED_UNPACKING));
            };
            if !seen.insert(name.as_str()) || !owner.fields.iter().any(|f| f.name == name.as_str())
            {
                return Err(error(
                    self.source,
                    kw,
                    "duplicate or unknown dataclasses.replace field",
                ));
            }
        }
        self.construct_copy(class, receiver, &call.arguments.keywords)
    }

    pub(super) fn copy_with_keywords(
        &mut self,
        class: usize,
        receiver: Expr,
        keywords: &[ast::Keyword],
        site: &impl Ranged,
    ) -> Result<Expr, String> {
        let declaration = &self.classes.declarations.definitions[class];
        if !declaration.generated_initializer
            || !declaration.dataclass.is_some_and(|d| d.frozen)
            || !self.classes.fields[class].iter().all(|&ty| {
                matches!(
                    self.types.payload(ty).unwrap_or(ty),
                    Type::None
                        | Type::Int
                        | Type::Bool
                        | Type::Float
                        | Type::Str
                        | Type::Bytes
                        | Type::StrLiteral(_)
                )
            })
        {
            return Err(error(
                self.source,
                site,
                "variadic asdict copies require a frozen scalar dataclass",
            ));
        }
        self.construct_copy(class, receiver, keywords)
    }

    /// Retain the receiver and overrides in call order before reading omitted
    /// fields. Construct a fresh record, retaining shared field owners.
    fn construct_copy(
        &mut self,
        class: usize,
        receiver: Expr,
        keywords: &[ast::Keyword],
    ) -> Result<Expr, String> {
        let declaration = &self.classes.declarations.definitions[class];
        let source = self.hidden(receiver.ty);
        let mut body = vec![Statement::Assign(source, receiver)];
        let mut clear = vec![source];
        let signature = &self.classes.methods[class]["__init__"];
        let mut values = signature.params[1..]
            .iter()
            .map(|p| {
                let index = declaration
                    .fields
                    .iter()
                    .position(|f| f.name == p.name)
                    .unwrap();
                Expr {
                    ty: p.ty,
                    kind: ExprKind::Field(Box::new(self.local(source)), index),
                }
            })
            .collect::<Vec<_>>();
        for keyword in keywords {
            let Some(name) = &keyword.arg else {
                return Err(error(
                    self.source,
                    keyword,
                    "dataclass copies require static keywords",
                ));
            };
            let i = signature.params[1..]
                .iter()
                .position(|p| p.name == name.as_str())
                .ok_or_else(|| {
                    error(
                        self.source,
                        keyword,
                        "unknown field in asdict constructor expansion",
                    )
                })?;
            let arg = self.expr_expected(&keyword.value, values[i].ty)?;
            let slot = self.hidden(arg.ty);
            body.push(Statement::Assign(slot, arg));
            clear.push(slot);
            values[i] = self.local(slot);
        }
        let ty = Type::Class(class);
        self.calls.insert(signature.id);
        let value = Expr {
            ty,
            kind: ExprKind::Construct {
                initializer: signature.id,
                args: ir::CallArgs::positional(values),
            },
        };
        clear.reverse();
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(value),
                clear,
            },
        })
    }
}
