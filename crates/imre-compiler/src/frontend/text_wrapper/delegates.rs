//! A text wrapper may own a Python buffer that delegates missing attributes
//! to a binary file. The record and stream have distinct identities.
use super::*;
use crate::classes::{AttributeDelegate, MethodKind};
use crate::ir::ProxyAccess;

#[derive(Clone, Copy)]
struct Delegate {
    class: usize,
    field: usize,
    file: Type,
}

impl Checker<'_> {
    /// The immediately preceding store ties the buffer parameter to a known
    /// record layout. A later write to either field must not change which
    /// record is bound to the wrapper or which layout the runtime reads.
    fn wrapper_delegate(&self, owner: usize) -> Result<Option<Delegate>, String> {
        let class = &self.classes.declarations.definitions[owner];
        if !class.text_wrapper() {
            return Ok(None);
        }
        let Some(init) = class.initializer else {
            return Ok(None);
        };
        let method = &class.methods[init];
        let module = class.method_origins[init].module;
        for pair in imre_ast::statement_pairs(method.node().body()) {
            let Some([ast::StmtKind::Assign(store), ast::StmtKind::Expr(stmt)]) = pair
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                continue;
            };
            let Some([ast::ExprKind::Attribute(field), ast::ExprKind::Name(buffer)]) = store
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                continue;
            };
            let Some(call) = stmt.value().as_call_expr() else {
                continue;
            };
            if !crate::classes::resolved_super_init(self.graph, module, call)
                || !matches!(call.arguments().args().first().map(|node|node.classify()), Some(ast::ExprKind::Name(n)) if n.id() == buffer.id())
                || !matches!(field.value().as_name_expr(), Some(n)
                    if method.node().parameters().iter_non_variadic().next().is_some_and(|p| p.name().as_str() == n.id()))
            {
                continue;
            }
            let Some((slot, _)) = self.declared_field(owner, field.attr().as_str()) else {
                continue;
            };
            let Type::Class(id) = self.read_field_type(owner, slot)? else {
                continue;
            };
            let proxy = &self.classes.declarations.definitions[id];
            let Some(AttributeDelegate::Field(raw)) = proxy.attribute_delegate else {
                continue;
            };
            let file = self.read_field_type(id, raw)?;
            if !matches!(file, Type::BinaryIO | Type::BytesIO) {
                continue;
            }
            return Ok(Some(Delegate {
                class: id,
                field: raw,
                file,
            }));
        }
        Ok(None)
    }

    /// Capability queries execute in
    /// ordinary generated frames, outside every runtime file-state borrow.
    fn proxy_query(
        &mut self,
        proxy: &Delegate,
        value: Expr,
        query: FileQuery,
        name: &str,
        site: &impl Ranged,
    ) -> Result<Expr, String> {
        let class = &self.classes.declarations.definitions[proxy.class];
        if !class.concrete_methods.contains(name) {
            let field = Expr {
                ty: proxy.file,
                kind: ExprKind::Field(Box::new(value), proxy.field),
            };
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::FileQuery(query), vec![field]),
            });
        }
        self.require_protocol(proxy.class, name, site)?;
        let Some(signature) = self.classes.methods[proxy.class].get(name) else {
            return Err(error(self.source, site, "missing stream query method"));
        };
        let sig = if let Some(inference) = self.inference {
            inference.callable_signature(signature, 1, None, self, site)?
        } else {
            Cow::Borrowed(signature)
        };
        if sig.asynchronous
            || sig.params.len() != 1
            || sig.returns != Type::Bool
            || !sig
                .method
                .is_some_and(|m| m.kind(self.classes.declarations) == MethodKind::Instance)
            || self.classes.cached.contains_key(&sig.id)
        {
            return Err(error(
                self.source,
                site,
                "stream queries require a synchronous boolean method",
            ));
        }
        self.calls.insert(sig.id);
        Ok(Expr {
            ty: Type::Bool,
            kind: ExprKind::Call(sig.id, ir::CallArgs::positional(vec![value])),
        })
    }

    /// TextIOWrapper calls read1(size) once per chunk during bounded reads
    /// and readline. The entry borrows the attached buffer as its receiver.
    fn proxy_reader(
        &mut self,
        proxy: &Delegate,
        buffer: Expr,
        site: &impl Ranged,
    ) -> Result<Expr, String> {
        if !self.classes.declarations.definitions[proxy.class]
            .concrete_methods
            .contains("read1")
        {
            return Ok(Expr::none());
        }
        self.require_protocol(proxy.class, "read1", site)?;
        let Some(signature) = self.classes.methods[proxy.class].get("read1") else {
            return Err(error(self.source, site, "missing read1 method"));
        };
        let sig = if let Some(inference) = self.inference {
            inference.callable_signature(signature, 1, None, self, site)?
        } else {
            Cow::Borrowed(signature)
        };
        if sig.asynchronous
            || sig.params.len() != 2
            || sig.params[0].ty != Type::Class(proxy.class)
            || sig.params[1].ty != Type::Int
            || matches!(
                sig.params[1].kind,
                ParameterKind::KeywordOnly | ParameterKind::Variadic | ParameterKind::KeywordRest
            )
            || sig.returns != Type::Bytes
            || !sig
                .method
                .is_some_and(|m| m.kind(self.classes.declarations) == MethodKind::Instance)
            || self.classes.cached.contains_key(&sig.id)
            || self.classes.producer_items.contains_key(&sig.id)
        {
            return Err(error(
                self.source,
                site,
                "buffer read1 requires an instance method accepting one positional int and returning bytes",
            ));
        }
        self.calls.insert(sig.id);
        Ok(Expr {
            ty: self.types.callable(vec![Type::Int], Type::Bytes),
            kind: ExprKind::Callable {
                function: sig.id,
                receiver: Some(Box::new(buffer)),
            },
        })
    }

    pub(super) fn delegated_wrapper(
        &mut self,
        call: ast::ExprCall<'_>,
        detach_on_drop: bool,
    ) -> Result<Option<Expr>, String> {
        let Some(owner) = self.class else {
            return Ok(None);
        };
        if self.super_initializer.is_none()
            || !crate::classes::resolved_super_init(self.graph, self.module, call)
        {
            return Ok(None);
        }
        let Some(proxy) = self.wrapper_delegate(owner)? else {
            return Ok(None);
        };
        let class = &self.classes.declarations.definitions[proxy.class];
        if self.classes.has_concrete_subclasses(proxy.class)
            || self.classes.has_concrete_subclasses(owner)
            || class
                .fields
                .iter()
                .any(|field| crate::classes::stream_member(&field.name))
            || class
                .static_bindings
                .keys()
                .any(|name| crate::classes::stream_member(name))
            || class.concrete_methods.iter().any(|name| {
                crate::classes::stream_member(name)
                    && !matches!(
                        name.as_str(),
                        "readable" | "writable" | "seekable" | "isatty" | "read1"
                    )
            })
        {
            return Err(error(
                self.source,
                &call,
                "the buffer must delegate binary operations to its checked file field",
            ));
        }

        let mut params = parameters(self.types);
        params[0].ty = Type::Class(proxy.class);
        let mut args = self.arguments(call, &params, None)?;
        let mut scope = calls::ArgumentScope::default();
        for arg in &mut args.values {
            *arg = scope.hold(self, arg.clone());
        }
        let mut values = args.into_formal_order();
        let buffer = values.remove(0);
        values.push(Expr::boolean(detach_on_drop));
        let wrapper = scope.hold(
            self,
            Expr {
                ty: Type::TextWrapper,
                kind: ExprKind::Builtin(Builtin::TextWrapperPrepare, values),
            },
        );
        let mut attach = vec![wrapper.clone(), buffer.clone()];
        for (name, query) in [
            ("readable", FileQuery::Readable),
            ("writable", FileQuery::Writable),
            ("seekable", FileQuery::Seekable),
        ] {
            let result = self.proxy_query(&proxy, buffer.clone(), query, name, &call)?;
            attach.push(scope.hold(self, result));
        }
        attach.push(self.proxy_reader(&proxy, buffer, &call)?);
        scope.body.push(Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::TextWrapperAttach { field: proxy.field }, attach),
        }));
        Ok(Some(scope.finish(wrapper)))
    }

    fn proxy_record(&self, owner: Expr, proxy: &Delegate, mode: ProxyAccess) -> Expr {
        let ty = Type::Class(proxy.class);
        let base = Expr {
            ty: Type::TextWrapper,
            kind: ExprKind::Field(Box::new(owner), 0),
        };
        Expr {
            ty: if mode == ProxyAccess::Optional {
                self.types.optional(ty)
            } else {
                ty
            },
            kind: ExprKind::Builtin(Builtin::TextWrapperProxy(mode), vec![base]),
        }
    }

    pub(in crate::frontend) fn wrapper_proxy_class(
        &self,
        owner: usize,
    ) -> Result<Option<usize>, String> {
        Ok(self.wrapper_delegate(owner)?.map(|delegate| delegate.class))
    }

    pub(in crate::frontend) fn proxy_buffer(
        &self,
        receiver: &Expr,
        name: &str,
    ) -> Result<Option<Expr>, String> {
        if name == "buffer"
            && let Type::Class(id) = receiver.ty
            && let class = &self.classes.declarations.definitions[id]
            && !class.concrete_methods.contains(name)
            && !class.static_bindings.contains_key(name)
            && !class.fields.iter().any(|f| f.name == name)
            && let Some(proxy) = self.wrapper_delegate(id)?
        {
            return Ok(Some(self.proxy_record(
                receiver.clone(),
                &proxy,
                ProxyAccess::Optional,
            )));
        }
        Ok(None)
    }

    /// Mixed results dispatch class overrides on the record arm. Fallback
    /// I/O handles continue to use their original text or binary method.
    pub(in crate::frontend) fn proxy_operation(
        &mut self,
        receiver: &Expr,
        attribute: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        if !call.arguments().is_empty() {
            return Ok(None);
        }
        let name = attribute.attr().as_str();
        let query = match name {
            "readable" => FileQuery::Readable,
            "writable" => FileQuery::Writable,
            "seekable" => FileQuery::Seekable,
            "isatty" => FileQuery::Isatty,
            "detach" => {
                if let Type::Class(id) = receiver.ty
                    && !self.classes.declarations.definitions[id]
                        .concrete_methods
                        .contains(name)
                    && let Some(proxy) = self.wrapper_delegate(id)?
                {
                    return Ok(Some(self.proxy_record(
                        receiver.clone(),
                        &proxy,
                        ProxyAccess::Detach,
                    )));
                }
                return Ok(None);
            }
            _ => return Ok(None),
        };
        let mut scope = calls::ArgumentScope::default();
        let (id, record, rest) = if let Type::Class(id) = receiver.ty {
            (id, receiver.clone(), None)
        } else if let Some(id) = self.types.stream_wrapper(receiver.ty) {
            let root = scope.hold(self, receiver.clone());
            let (test, record, other) =
                self.protocol_members(&root, Type::Class(id), self.types.io_union());
            (id, record, Some((test, other)))
        } else {
            return Ok(None);
        };
        let class = &self.classes.declarations.definitions[id];
        if !class.text_wrapper()
            || class.fields.iter().any(|f| f.name == name)
            || class.static_bindings.contains_key(name)
        {
            return Ok(None);
        }
        let result = if class.concrete_methods.contains(name) {
            if rest.is_none() {
                return Ok(None);
            }
            let result = self.class_method_call(call, attribute, id, Some(record))?;
            self.coerce(result, Type::Bool, &call)?
        } else if let Some(proxy) = self.wrapper_delegate(id)? {
            let subject = self.proxy_record(record, &proxy, ProxyAccess::Required);
            self.proxy_query(&proxy, subject, query, name, &call)?
        } else {
            return Ok(None);
        };
        if let Some((test, other)) = rest {
            let fallback = self.io_operation(other, name, None).unwrap();
            Ok(Some(scope.finish(Expr {
                ty: Type::Bool,
                kind: ExprKind::Conditional(Box::new(test), Box::new(result), Box::new(fallback)),
            })))
        } else {
            Ok(Some(result))
        }
    }
}
