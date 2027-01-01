//! A direct wrapper can preserve the selector required by its first operation.
//! Keep the original owner through the call instead of manufacturing an
//! unchecked downcast from an erased Python value.

use super::*;

fn erased_annotation(graph: &SourceGraph, module: ModuleId, annotation: ast::Expr<'_>) -> bool {
    let any = |expr| graph.resolve_type(module, expr) == Some(Binding::Intrinsic(Intrinsic::Any));
    any(annotation)
        || matches!(annotation.classify(), ast::ExprKind::BinOp(union)
        if union.op() == ast::Operator::BitOr
            && ((union.left().is_none_literal_expr() && any(union.right()))
                || (union.right().is_none_literal_expr() && any(union.left()))))
}

// A redundant nominal arm is common on an otherwise erased input.
// Require each explicit arm to have its own place in the destination.
// This only selects a contract. All call sites must still satisfy it.
fn selector_annotation(
    graph: &SourceGraph,
    module: ModuleId,
    annotation: ast::Expr<'_>,
    classes: &Classes,
    types: &Types,
    selector: Type,
) -> bool {
    if erased_annotation(graph, module, annotation) {
        return true;
    }
    let ast::ExprKind::BinOp(union) = annotation.classify() else {
        return false;
    };
    let Some(members) = types.members(selector) else {
        return false;
    };
    let mut erased = false;
    union.op() == ast::Operator::BitOr
        && union_arms(union).all(|arm| {
            if graph.resolve_type(module, arm) == Some(Binding::Intrinsic(Intrinsic::Any)) {
                erased = true;
                return true;
            }
            arm.is_none_literal_expr()
                || annotation_in_class(arm, graph, module, classes, types, None)
                    .is_ok_and(|layout| members.contains(&layout))
        })
        && erased
}

fn first_call(function: ast::StmtFunctionDef<'_>) -> Option<ast::ExprCall<'_>> {
    let start = usize::from(docstring_literal(function.body()).is_some());
    direct_call(function.body().get(start)?).filter(|call| !calls::has_unpacking(*call))
}

fn direct_call(statement: ast::Stmt<'_>) -> Option<ast::ExprCall<'_>> {
    let value = match statement.classify() {
        ast::StmtKind::Return(ret) => ret.value()?,
        ast::StmtKind::Assign(assign) => assign.value(),
        ast::StmtKind::AnnAssign(assign) => assign.value()?,
        ast::StmtKind::Expr(expr) => expr.value(),
        _ => return None,
    };
    value.as_call_expr()
}

impl Inference {
    /// A selector's nullable representation carries None, nominal instances,
    /// and class objects, which cannot all be placed in the ordinary Any box.
    /// Constrain the wrapper's ABI before checking any callers. Every actual
    /// argument must still pass the receiving parameter's ordinary coercion.
    pub(super) fn forward_selectors(
        &self,
        graph: &SourceGraph,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        classes: &mut ClassInfo,
        types: &Types,
    ) -> bool {
        let mut progress = false;
        for (module, function, signature) in definitions {
            let function = function.node();
            if signature.method.is_some_and(|method| {
                let records = classes.declarations;
                records.definitions[method.class].initializer != Some(method.index)
                    || method.kind(records) != crate::classes::MethodKind::Instance
                    || method.generated_initializer(records)
                    || classes.forwarded_initializers.contains_key(&signature.id)
                    || classes.methods[method.class]
                        .get("__init__")
                        .map(|init| init.id)
                        != Some(signature.id)
            }) || signature.asynchronous
                || !function.decorator_list().is_empty()
                || self.generics.borrow().contains_key(&signature.id)
                || !signature.params.iter().any(|p| p.ty == Type::ObjectValue)
            {
                continue;
            }
            // An initializer can have earlier field writes and calls. A
            // constraint must still refer to the original parameter on
            // every path. Do not reorder or discard the prefix.
            let mut changed = false;
            let start = usize::from(docstring_literal(function.body()).is_some());
            let limit = if signature.method.is_some() {
                function.body().len()
            } else {
                1
            };
            let operands = graph.session.operand_types(*module);
            for call in function
                .body()
                .iter()
                .skip(start)
                .take(limit)
                .filter_map(direct_call)
            {
                let (receiver, bound) = if let Some(method) = signature.method
                    && crate::classes::resolved_super_init(graph, *module, call)
                {
                    // Match the lexical base used by method_context, including
                    // when this is a copy inherited by a more derived class.
                    // Only explicit operands can supply a selector proof.
                    let records = classes.declarations;
                    let origin = records.definitions[method.class].method_origins[method.index];
                    let Some(base) = records.definitions[records.ids[&origin]].storage_base else {
                        continue;
                    };
                    let Some(init) = classes.methods[base].get("__init__") else {
                        continue;
                    };
                    if calls::starred(call)
                        || calls::unpacked_keywords(call)
                            && calls::named_mapping(call, &init.params).is_none()
                        || !init.method.is_some_and(|ctx| {
                            ctx.kind(records) == crate::classes::MethodKind::Instance
                                && !ctx.generated_initializer(records)
                        })
                        || classes.forwarded_initializers.contains_key(&init.id)
                    {
                        continue;
                    }
                    (init, 1)
                } else {
                    let Some(Binding::Definition(target)) = graph.resolve(*module, call.func())
                    else {
                        continue;
                    };
                    let Some(receiver) = signatures.get(&target) else {
                        continue;
                    };
                    if calls::has_unpacking(call)
                        || receiver.method.is_some()
                        || operands.function_declaration(call.func()) != Some(target)
                    {
                        continue;
                    }
                    (receiver, 0)
                };
                if receiver.id == signature.id
                    || receiver.asynchronous
                    || self.generics.borrow().contains_key(&receiver.id)
                    || !receiver.params.iter().any(|p| types.class_selector(p.ty))
                {
                    continue;
                }
                for (position, formal) in receiver.params.iter().skip(bound).enumerate() {
                    let Some(payload @ Type::Union(_)) = types.payload(formal.ty) else {
                        continue;
                    };
                    if !types.class_selector(payload) {
                        continue;
                    }
                    let Some(argument) =
                        formal
                            .kind
                            .known_argument(call.arguments(), position, &formal.name)
                    else {
                        continue;
                    };
                    // A copied keyword can have been split *before* its
                    // parent acquired the selector contract. Its generated
                    // load has no source symbol. Follow only the recorded
                    // split interval at this lexical base initializer.
                    let split = (bound == 1)
                        .then(|| classes.split_options.get(&signature.id))
                        .flatten()
                        .and_then(|range| {
                            let name = argument.as_name_expr()?;
                            if name.id() != formal.name
                                || !matches!(formal.default.as_ref().map(|d| &d.kind),
                                    Some(ExprKind::Absent(v)) if matches!(v.kind, ExprKind::None))
                            {
                                return None;
                            }
                            range.clone().find(|&index| {
                                let p = &signature.params[index];
                                p.name == formal.name && p.kind == ParameterKind::KeywordOnly
                            })
                        });
                    let index = if let Some(index) = split {
                        index
                    } else {
                        let Some(read) = operands.unconditional_parameter(argument) else {
                            continue;
                        };
                        let Some((index, param)) = function
                            .parameters()
                            .iter_non_variadic()
                            .enumerate()
                            .find(|(_, p)| p.name().range() == read)
                        else {
                            continue;
                        };
                        if !param.annotation().is_some_and(|a| {
                            selector_annotation(
                                graph,
                                *module,
                                a,
                                classes.declarations,
                                types,
                                payload,
                            )
                        }) || param.default().is_some_and(|d| !d.is_none_literal_expr())
                        {
                            continue;
                        }
                        index
                    };
                    let Some(input) = signature.params.get_mut(index) else {
                        continue;
                    };
                    if input.ty != Type::ObjectValue {
                        continue;
                    }
                    if let Some(default) = &mut input.default {
                        *default = Expr::absent(formal.ty);
                    }
                    input.ty = formal.ty;
                    let pending = &mut self.pending.borrow_mut()[signature.id];
                    pending.params[index] = Some(formal.ty);
                    pending.document_parameters.retain(|&i| i != index);
                    changed = true;
                }
            }
            if changed {
                signature.plain_source_signature = false;
                if let Some(method) = signature.method {
                    let init = classes.methods[method.class].get_mut("__init__").unwrap();
                    init.params.clone_from(&signature.params);
                    init.plain_source_signature = false;
                    types.set_constructor_signature(
                        method.class,
                        init.params.iter().skip(1).map(|p| p.ty).collect(),
                    );
                } else {
                    signatures.insert(owners[signature.id], signature.clone());
                }
                progress = true;
            }
        }
        progress
    }
}

impl Inference {
    /// A result annotation of TextIO may describe a pass-through operation
    /// that keeps an IO[Any] argument on failure, even a closed binary file.
    /// Select storage from the return sites only. Ordinary checking still
    /// validates every return expression against this complete tagged domain.
    pub(super) fn forward_stream_results(
        &self,
        graph: &SourceGraph,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        classes: &ClassInfo,
        types: &Types,
    ) -> bool {
        let mut progress = false;
        for (module, function, signature) in definitions {
            let function = function.node();
            let nullable = types.payload(signature.returns);
            if nullable.unwrap_or(signature.returns) != Type::TextIO
                || signature.method.is_some()
                || signature.asynchronous
                || !function.decorator_list().is_empty()
                || self.generics.borrow().contains_key(&signature.id)
            {
                continue;
            }
            let mut original = false;
            let mut wrapper = None;
            let operands = graph.session.operand_types(*module);
            for ret in crate::analysis::explicit_returns(function) {
                let Some(value) = ret.value() else {
                    continue;
                };
                if let Some(name) = value.as_name_expr() {
                    original |= signature
                        .params
                        .iter()
                        .any(|param| param.name == name.id() && types.is_io_union(param.ty));
                }
                let Some(call) = value.as_call_expr() else {
                    continue;
                };
                let Some(Binding::Definition(target)) = graph.resolve(*module, call.func()) else {
                    continue;
                };
                let Some(factory) = signatures.get(&target) else {
                    continue;
                };
                if operands.function_declaration(call.func()) != Some(target) {
                    continue;
                }
                let ty = types.payload(factory.returns).unwrap_or(factory.returns);
                if let Type::Class(class) = ty
                    && classes.declarations.definitions[class].text_wrapper()
                {
                    wrapper = Some(class);
                } else if let Some(class) = types.stream_wrapper(ty) {
                    original = true;
                    wrapper = Some(class);
                }
            }
            let Some(ty) = wrapper
                .filter(|_| original)
                .and_then(|id| types.wrapped_stream(id))
            else {
                continue;
            };
            signature.returns = if nullable.is_some() {
                types.optional(ty)
            } else {
                ty
            };
            self.pending.borrow_mut()[signature.id].returns = Some(signature.returns);
            signature.plain_source_signature = false;
            signatures.insert(owners[signature.id], signature.clone());
            progress = true;
        }
        progress
    }
}

/// Only direct, checked uses supply layout hints. The normal argument
/// binder verifies the selected callback at every call, including aliases.
type CallbackUses = HashMap<DefinitionId, (usize, Vec<Option<DefinitionId>>)>;

struct CallbackCalls<'a> {
    graph: &'a SourceGraph,
    module: ModuleId,
    targets: CallbackUses,
}

fn callback_uses(graph: &SourceGraph, targets: CallbackUses) -> CallbackUses {
    let mut calls = CallbackCalls {
        graph,
        module: graph.entry,
        targets,
    };
    for (module, source) in graph.modules.iter().enumerate() {
        calls.module = module;
        for (statement, stmt) in source.parsed.suite().iter().enumerate() {
            // A discarded caller has no checked signature for its callback.
            // Every live caller still has to bind the selected callback type.
            if stmt.is_function_def_stmt() && !graph.includes(DefinitionId { module, statement }) {
                continue;
            }
            calls.visit_stmt(stmt);
        }
    }
    calls.targets
}

impl<'ast> Visitor<'ast> for CallbackCalls<'_> {
    fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
        if let Some(call) = expr.as_call_expr()
            && (call.func().is_name_expr() || call.func().is_attribute_expr())
            && let Some(Binding::Definition(id)) = self.graph.resolve(self.module, call.func())
            && let Some((index, uses)) = self.targets.get_mut(&id)
            && let Some(function) = self.graph.modules[id.module]
                .parsed
                .suite()
                .get(id.statement)
                .and_then(ast::Stmt::as_function_def_stmt)
            && let Some(param) = function.parameters().iter_non_variadic().nth(*index)
        {
            let operands = self.graph.session.operand_types(self.module);
            let target = calls::known_declared_argument(
                call.arguments(),
                function.parameters(),
                *index,
                param.name().as_str(),
            )
            .and_then(|value| operands.function_declaration(value));
            uses.push(target);
        }
        walk_expr(self, expr.classify());
    }
}

impl Inference {
    /// A factory returning a zero-argument text callback can wrap another
    /// text callback whose true result also includes a binary fallback or
    /// a wrapper record. Keep that complete representation through the frame.
    pub(super) fn stream_callback_parameters(
        &self,
        graph: &SourceGraph,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        types: &Types,
    ) {
        let mut targets = HashMap::new();
        let input = types.callable(vec![], Type::TextIO);
        for (_, function, sig) in &*definitions {
            let function = function.node();
            if sig.method.is_some()
                || sig.asynchronous
                || !function.decorator_list().is_empty()
                || self.generics.borrow().contains_key(&sig.id)
                || !types.signature(sig.returns).is_some_and(|(args, ty)| {
                    args.is_empty() && types.payload(ty).unwrap_or(ty) == Type::TextIO
                })
            {
                continue;
            }
            let mut candidates = sig
                .params
                .iter()
                .enumerate()
                .filter(|(_, p)| p.ty == input && p.default.is_none());
            if let Some((index, _)) = candidates.next()
                && candidates.next().is_none()
            {
                targets.insert(owners[sig.id], (index, Vec::new()));
            }
        }
        if targets.is_empty() {
            return;
        }
        let mut uses = callback_uses(graph, targets);
        for (_, _, sig) in definitions {
            let owner = owners[sig.id];
            let Some((index, calls)) = uses.remove(&owner) else {
                continue;
            };
            let Some(result) = calls
                .first()
                .copied()
                .flatten()
                .and_then(|id| signatures.get(&id))
                .map(|f| f.returns)
                .filter(|&ty| types.stream_wrapper(ty).is_some())
            else {
                continue;
            };
            if !calls.iter().all(|call| {
                call.and_then(|id| signatures.get(&id))
                    .is_some_and(|f| !f.asynchronous && f.returns == result)
            }) {
                continue;
            }
            let (_, expected) = types.signature(sig.returns).unwrap();
            let out = if types.payload(expected).is_some() {
                types.optional(result)
            } else {
                result
            };
            sig.params[index].ty = types.callable(vec![], result);
            sig.returns = types.callable(vec![], out);
            sig.plain_source_signature = false;
            let mut pending = self.pending.borrow_mut();
            pending[sig.id].params[index] = Some(sig.params[index].ty);
            pending[sig.id].returns = Some(sig.returns);
            signatures.insert(owner, sig.clone());
        }
    }

    pub(super) fn predicate_parameters(
        &self,
        graph: &SourceGraph,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        types: &Types,
    ) {
        let mut targets = HashMap::new();
        for (module, function, signature) in &*definitions {
            let function = function.node();
            if signature.method.is_some()
                || signature.asynchronous
                || !function.decorator_list().is_empty()
                || self.generics.borrow().contains_key(&signature.id)
                || !signature.params.iter().any(|p| types.is_io_union(p.ty))
            {
                continue;
            }
            let start = usize::from(docstring_literal(function.body()).is_some());
            let Some(ast::StmtKind::If(branch)) =
                function.body().get(start).map(|stmt| stmt.classify())
            else {
                continue;
            };
            let Some(call) = branch.test().as_call_expr() else {
                continue;
            };
            if !matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(_), ast::ExprKind::BooleanLiteral(flag)]) if !flag.value())
                || !call.arguments().keywords().is_empty()
            {
                continue;
            }
            let operands = graph.session.operand_types(*module);
            if let Some(read) = operands.unconditional_parameter(call.func())
                && let Some(index) = function
                    .parameters()
                    .iter_non_variadic()
                    .position(|p| p.name().range() == read && p.default().is_none())
                && let Some(param) = signature.params.get(index)
                && param.ty == types.callable(vec![types.io_union(), Type::Bool], Type::Bool)
                && !narrowing::assigned_names(function.body()).contains(&param.name)
            {
                targets.insert(owners[signature.id], (index, Vec::new()));
            }
        }
        if targets.is_empty() {
            return;
        }
        let mut uses_by_owner = callback_uses(graph, targets);
        for (_, _, signature) in definitions {
            let owner = owners[signature.id];
            if let Some((index, uses)) = uses_by_owner.remove(&owner)
                && !uses.is_empty()
                && uses.into_iter().all(|target| {
                    target.is_some_and(|id| {
                        signatures.get(&id).is_some_and(|sig| {
                            stream_guards::binary_predicate(graph, types, id, sig)
                        })
                    })
                })
            {
                let ty = types.binary_predicate(signature.params[index].ty);
                signature.params[index].ty = ty;
                signature.plain_source_signature = false;
                self.pending.borrow_mut()[signature.id].params[index] = Some(ty);
                signatures.insert(owner, signature.clone());
            }
        }
    }
}

/// A helper taking a string selector can read a finite set of attributes.
/// Collect literal call-site evidence only for a direct first getattr. The
/// resulting literal parameter is then enforced by the ordinary binder at
/// every call, including aliases, so discovery cannot authorize an unknown key.
struct AttributeCalls<'a> {
    graph: &'a SourceGraph,
    module: ModuleId,
    targets: HashMap<DefinitionId, (usize, Vec<String>)>,
}

impl<'ast> Visitor<'ast> for AttributeCalls<'_> {
    fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
        if let Some(call) = expr.as_call_expr()
            && !calls::has_unpacking(call)
            && (call.func().is_name_expr() || call.func().is_attribute_expr())
            && let Some(Binding::Definition(id)) = self.graph.resolve(self.module, call.func())
            && let Some((index, keys)) = self.targets.get_mut(&id)
            && let Some(function) = self.graph.modules[id.module]
                .parsed
                .suite()
                .get(id.statement)
                .and_then(ast::Stmt::as_function_def_stmt)
            && let Some(param) = function.parameters().iter_non_variadic().nth(*index)
            && let Some(ast::ExprKind::StringLiteral(key)) = calls::known_declared_argument(
                call.arguments(),
                function.parameters(),
                *index,
                param.name().as_str(),
            )
            .map(|node| node.classify())
            && self
                .graph
                .session
                .operand_types(self.module)
                .function_declaration(call.func())
                == Some(id)
        {
            keys.push(key.value().to_str().to_owned());
        }
        walk_expr(self, expr.classify());
    }
}

impl Inference {
    pub(super) fn attribute_selectors(
        &self,
        graph: &SourceGraph,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        types: &Types,
    ) {
        let mut targets = HashMap::new();
        for (module, function, signature) in &*definitions {
            let function = function.node();
            if signature.method.is_some()
                || signature.asynchronous
                || !function.decorator_list().is_empty()
                || self.generics.borrow().contains_key(&signature.id)
            {
                continue;
            }
            let Some(call) = first_call(function) else {
                continue;
            };
            let Some(([receiver, key], _)) = imre_ast::optional_tail(call.arguments().args())
            else {
                continue;
            };
            let operands = graph.session.operand_types(*module);
            if !graph.reads_builtin(*module, call.func(), "getattr")
                || !call.arguments().keywords().is_empty()
            {
                continue;
            }
            let Some(stream) = operands.unconditional_parameter(receiver) else {
                continue;
            };
            let Some(index) = function
                .parameters()
                .iter_non_variadic()
                .position(|p| p.name().range() == stream)
            else {
                continue;
            };
            if !signature.params.get(index).is_some_and(|p| {
                matches!(
                    p.ty,
                    Type::TextIO
                        | Type::StringIO
                        | Type::TextWrapper
                        | Type::BinaryIO
                        | Type::BytesIO
                ) || types.is_io_union(p.ty)
            }) {
                continue;
            }
            let Some(read) = operands.unconditional_parameter(key) else {
                continue;
            };
            if let Some((index, _)) = function
                .parameters()
                .iter_non_variadic()
                .enumerate()
                .find(|(_, p)| p.name().range() == read && p.default().is_none())
                && signature
                    .params
                    .get(index)
                    .is_some_and(|param| param.ty == Type::Str)
                && !narrowing::assigned_names(function.body())
                    .contains(&signature.params[index].name)
            {
                targets.insert(owners[signature.id], (index, Vec::new()));
            }
        }
        if targets.is_empty() {
            return;
        }
        let mut calls = AttributeCalls {
            graph,
            module: graph.entry,
            targets,
        };
        for (module, source) in graph.modules.iter().enumerate() {
            calls.module = module;
            calls.visit_body(source.parsed.suite());
        }
        for (_, _, signature) in definitions {
            let owner = owners[signature.id];
            if let Some((index, keys)) = calls.targets.remove(&owner)
                && !keys.is_empty()
            {
                let domain = types.string_literal(keys);
                signature.params[index].ty = domain;
                signature.plain_source_signature = false;
                self.pending.borrow_mut()[signature.id].params[index] = Some(domain);
                signatures.insert(owner, signature.clone());
            }
        }
    }
}
