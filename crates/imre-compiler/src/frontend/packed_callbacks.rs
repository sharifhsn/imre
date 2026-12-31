//! Forward two evaluated argument packs to an erased source callback.
//! The original Python function record is the discriminator. No signature
//! is recovered by casting its entry pointer.

use super::*;
use std::collections::BTreeSet;

pub(super) struct Site {
    module: ModuleId,
    range: TextRange,
    helper: usize,
}

impl Checker<'_> {
    pub(super) fn forward_packs(
        &mut self,
        call: &ast::ExprCall,
        callable: Expr,
    ) -> Result<Expr, String> {
        let source = self.source;
        let refusal = || {
            error(
                source,
                call,
                "callback expansion requires a positional pack and a local keyword dictionary",
            )
        };
        let [ast::Expr::Starred(star)] = call.arguments.args.as_ref() else {
            return Err(refusal());
        };
        let [kw] = call.arguments.keywords.as_ref() else {
            return Err(refusal());
        };
        if kw.arg.is_some() || !kw.value.is_name_expr() || !star.value.is_name_expr() {
            return Err(refusal());
        }
        let args = self.expr(&star.value)?;
        if !matches!(args.kind, ExprKind::Local(slot) if self.positional_pack.as_ref().is_some_and(|(_,s)| *s == slot))
            || !(self.types.var_tuple_element(args.ty).is_some()
                || args.ty == self.types.list(Type::ObjectValue))
        {
            return Err(refusal());
        }
        let keywords = self.expr(&kw.value)?;
        if !matches!(keywords.kind, ExprKind::Local(_))
            || !matches!(keywords.ty, Type::Dict(_))
            || !matches!(self.types.mapping(keywords.ty), Some((Type::Str, _)))
        {
            return Err(refusal());
        }
        // The helper is completed after all bodies and initializers have
        // contributed their stores. It has no Python frame of its own.
        let id = self.helpers.reserve();
        self.helpers.forwarded_calls.borrow_mut().push(Site {
            module: self.module,
            range: call.range(),
            helper: id,
        });
        self.helpers.finish(
            id,
            comprehensions::Helper {
                module: self.module,
                function: ir::Function {
                    params: vec![0, 1, 2],
                    locals: vec![Type::FunctionValue, args.ty, keywords.ty],
                    returns: Type::ObjectValue,
                    body: vec![],
                },
                calls: HashSet::new(),
                binding_reads: HashSet::new(),
                source_frame: false,
            },
        );
        self.calls.insert(id);
        Ok(Expr {
            ty: Type::ObjectValue,
            kind: ExprKind::Call(id, ir::CallArgs::positional(vec![callable, args, keywords])),
        })
    }
}

/// Generate ordinary direct-call edges so recursion, ownership, module
/// initialization and source-frame checks see every possible invocation.
pub(super) fn finish<'a>(
    helpers: &Helpers,
    functions: &mut [ir::Function],
    entry: &ir::Function,
    definitions: &[DefinitionId],
    edges: &mut [HashSet<usize>],
    checker_for: impl Fn(ModuleId) -> Checker<'a>,
) -> StdResult<(), Report> {
    let sites = helpers.forwarded_calls.take();
    let Some(first) = sites.first() else {
        return Ok(());
    };
    let checker = checker_for(first.module);
    let mut targets = crate::callables::TargetCollector::default();
    let mut views = callables::FunctionViews::default();
    for (id, f) in functions.iter().chain([entry]).enumerate() {
        ir::walk_expressions(&f.body, &mut |value| {
            views.record(value);
            targets.inspect(id, checker.types, value);
        });
    }
    let mut sources = BTreeSet::new();
    for ty in views.stored {
        if !targets.plain_sources(ty, |id| {
            definitions
                .get(id)
                .and_then(|d| checker.functions.get(d))
                .is_some_and(|sig| sig.id == id && !sig.asynchronous && sig.method.is_none())
                && checker.types.cache_adapter(id).is_none()
        }) {
            return Err(Report::at(
                checker.source,
                &first.range,
                "callback expansion requires plain synchronous sources",
            ));
        }
        sources.extend(targets.stored_targets(ty).map(|target| target.function));
    }
    if sources.is_empty() {
        return Err(Report::at(
            checker.source,
            &first.range,
            "callback expansion has no proven source",
        ));
    }
    for site in sites {
        let checker = checker_for(site.module);
        let bad = |reason: &str| Report::at(checker.source, &site.range, reason);
        let mut locals = functions[site.helper].locals.clone();
        let kwargs = Expr::local(2, locals[2]);
        let args = Expr::local(1, locals[1]);
        let (_, element) = checker.types.mapping(kwargs.ty).unwrap();
        let slots = checker.types.dict(Type::Int, element);
        locals.extend([slots, kwargs.ty]);
        let mut body = vec![];
        for &id in &sources {
            let key = definitions[id];
            let module = &checker.graph.modules[key.module];
            let Some(ast::Stmt::FunctionDef(decl)) = module.parsed.syntax().body.get(key.statement)
            else {
                return Err(bad("callback expansion requires a source definition"));
            };
            let sig = &checker.functions[&key];
            let f = &functions[id];
            if !module.is_python_source()
                || !decl.decorator_list.is_empty()
                || decl.type_params.is_some()
                || sig.keyword_entry.is_some()
                || sig.returns != f.returns
                || !f
                    .params
                    .iter()
                    .map(|&slot| f.locals[slot])
                    .eq(sig.params.iter().map(|p| p.ty))
                || sig
                    .params
                    .iter()
                    .enumerate()
                    .any(|(i, p)| sig.inferred_formal(i) || p.sign_only)
            {
                return Err(bad(
                    "callback expansion requires an unmodified source signature",
                ));
            }
            let name = format!(
                "{}.{}",
                checker.runtime_module_name(key.module),
                decl.name.as_str()
            );
            let branch = checker
                .packed_branch(sig, name, &args, &kwargs, slots)
                .map_err(bad)?;
            let ty = checker
                .types
                .callable(sig.params.iter().map(|p| p.ty).collect(), sig.returns);
            let value = Expr {
                ty,
                kind: ExprKind::Callable {
                    function: id,
                    receiver: None,
                },
            };
            let singleton = Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::StaticFunction(id), vec![value]),
            };
            let same = Checker::identity_result(
                vec![Expr::local(0, Type::FunctionValue), singleton],
                false,
            );
            body.push(Statement::If(same, branch, vec![]));
            edges[site.helper].insert(id);
        }
        body.push(Statement::Return(calls::type_error(
            Type::ObjectValue,
            vec![],
            "unknown callback target".into(),
        )));
        functions[site.helper].locals = locals;
        functions[site.helper].body = body;
    }
    Ok(())
}

fn literal_default(value: &Expr) -> bool {
    match &value.kind {
        ExprKind::Int(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::Float(_)
        | ExprKind::Bytes(_)
        | ExprKind::None => true,
        ExprKind::Present(v) | ExprKind::Absent(v) => literal_default(v),
        _ => false,
    }
}

impl Checker<'_> {
    fn packed_value(&self, value: Expr, expected: Type) -> StdResult<Expr, &'static str> {
        if value.ty == expected {
            return Ok(value);
        }
        if expected == Type::ObjectValue && self.object_value_supported(value.ty) {
            return Ok(value.into_object_value());
        }
        Err("callback argument pack does not prove the declared parameter type")
    }

    fn packed_branch(
        &self,
        sig: &Signature,
        name: String,
        args: &Expr,
        kwargs: &Expr,
        slots_ty: Type,
    ) -> StdResult<Vec<Statement>, &'static str> {
        let (_, kw) = self.types.mapping(kwargs.ty).unwrap();
        let pos = self
            .types
            .var_tuple_element(args.ty)
            .unwrap_or(Type::ObjectValue);
        let slots = Expr::local(3, slots_ty);
        let rest = Expr::local(4, kwargs.ty);
        let count = pipelines::collection_length(args.clone());
        let empty = |ty| Expr {
            ty,
            kind: ExprKind::Dict(vec![]),
        };
        let mut branch = vec![
            Statement::Assign(3, empty(slots_ty)),
            Statement::Assign(4, empty(kwargs.ty)),
            Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::BindSourceKeywords,
                    vec![
                        kwargs.clone(),
                        slots.clone(),
                        rest.clone(),
                        unpacking::string(name),
                        self.keyword_signature(&sig.params),
                        Expr {
                            ty: self.types.tuple(vec![]),
                            kind: ExprKind::Tuple(vec![]),
                        },
                        count.clone(),
                    ],
                ),
            }),
        ];
        // Binding above checks arity, missing slots, positional-only
        // keywords, duplicate values and unknown names. Each mapped slot
        // is loaded only in the selected arm. The rest dict is fresh.
        let mut actuals = Vec::new();
        let mut fixed = 0;
        for p in &sig.params {
            match p.kind {
                ParameterKind::Variadic => {
                    if sig.params.iter().any(|q| q.kind.accepts_positional()) || args.ty != p.ty {
                        return Err(
                            "callback requires the complete positional pack with matching elements",
                        );
                    }
                    actuals.push(args.clone());
                }
                ParameterKind::KeywordRest => {
                    if kwargs.ty != p.ty {
                        return Err("callback keyword dictionary needs matching elements");
                    }
                    actuals.push(rest.clone());
                }
                _ => {
                    let key = Expr::integer(fixed);
                    let select = |test, a, b| Expr {
                        ty: p.ty,
                        kind: ExprKind::Conditional(Box::new(test), Box::new(a), Box::new(b)),
                    };
                    let mut value = if let Some(default) = &p.default {
                        if default.ty != p.ty || !literal_default(default) {
                            return Err("callback requires a scalar default");
                        }
                        default.clone()
                    } else {
                        // The binder rejects the missing case before this
                        // code, including for a required positional-only slot.
                        calls::type_error(p.ty, vec![], "missing bound callback argument".into())
                    };
                    if p.kind != ParameterKind::PositionalOnly {
                        let has = Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Builtin(
                                Builtin::DictContains,
                                vec![key.clone(), slots.clone()],
                            ),
                        };
                        let mapped = Expr {
                            ty: kw,
                            kind: ExprKind::Builtin(
                                Builtin::DictGet,
                                vec![slots.clone(), key.clone()],
                            ),
                        };
                        value = select(has, self.packed_value(mapped, p.ty)?, value);
                    }
                    if p.kind.accepts_positional() {
                        let has = Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Compare(
                                vec![key.clone(), count.clone()],
                                vec![CmpOp::Lt],
                            ),
                        };
                        let item = pipelines::indexed_item(args.clone(), key, pos, false);
                        value = select(has, self.packed_value(item, p.ty)?, value);
                    }
                    actuals.push(value);
                    fixed += 1;
                }
            }
        }
        let call = Expr {
            ty: sig.returns,
            kind: ExprKind::Call(sig.id, ir::CallArgs::positional(actuals)),
        };
        let result = self
            .packed_value(call, Type::ObjectValue)
            .map_err(|_| "callback result cannot enter an object value")?;
        branch.push(Statement::Return(result));
        Ok(branch)
    }
}
