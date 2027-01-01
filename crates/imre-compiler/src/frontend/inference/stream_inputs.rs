//! A direct isinstance guard or a checked stream factory can supply
//! candidate layouts for an IO parameter. Every argument and reassignment
//! must fit the full checked domain. Guards still test the actual descriptor.

use super::*;
use crate::classes::AttributeDelegate;

struct Guards<'a> {
    graph: &'a SourceGraph,
    module: ModuleId,
    names: HashMap<String, Vec<DefinitionId>>,
    writers: HashMap<String, Vec<Binding>>,
}

/// A module can install a nullary stream factory returned by another
/// function. Look through only one immutable initializer. No invocation
/// is removed, and dynamic rebinding supplies no storage evidence.
fn written_stream(
    graph: &SourceGraph,
    signatures: &HashMap<DefinitionId, Signature>,
    types: &Types,
    binding: Binding,
) -> Option<Type> {
    let ty = match binding {
        Binding::Definition(id) => signatures.get(&id)?.returns,
        Binding::Value(id) | Binding::MemberValue(id, _) => {
            let module = &graph.modules[id.module];
            if module.rebound_values.contains(&id.statement) {
                return None;
            }
            let statement = module.parsed.suite().get(id.statement)?;
            let ast::StmtKind::Assign(set) = statement.classify() else {
                return None;
            };
            if !matches!(
                set.targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())),
                Some([ast::ExprKind::Name(_)])
            ) {
                return None;
            }
            let call = set.value().as_call_expr()?;
            let factory = graph
                .session
                .operand_types(id.module)
                .function_declaration(call.func())?;
            let (inputs, output) = types.signature(signatures.get(&factory)?.returns)?;
            if !inputs.is_empty() {
                return None;
            }
            output
        }
        _ => return None,
    };
    Some(types.payload(ty).unwrap_or(ty))
}

impl<'ast> Visitor<'ast> for Guards<'_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
        if let ast::StmtKind::Assign(set) = stmt.classify()
            && let Some([ast::ExprKind::Name(target)]) = set
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && self.names.contains_key(target.id())
            && let Some(call) = set.value().as_call_expr()
            && let Some(binding) = self.graph.resolve(self.module, call.func())
        {
            self.writers
                .entry(target.id().to_string())
                .or_default()
                .push(binding);
        }
        if !matches!(
            stmt.classify(),
            ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
        ) {
            walk_stmt(self, stmt.classify());
        }
    }

    fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
        if let ast::ExprKind::Call(call) = expr.classify()
            && call.arguments().keywords().is_empty()
            && let Some((ast::ExprKind::Name(name), classes)) = call
                .arguments()
                .args()
                .as_array()
                .map(|[node0, node1]| (node0.classify(), node1))
            && let Some(targets) = self.names.get_mut(name.id())
            && self
                .graph
                .reads_builtin(self.module, call.func(), "isinstance")
        {
            let operands = self.graph.session.operand_types(self.module);
            let entries = imre_ast::ExpressionSequence::subscript(classes);
            for entry in entries.iter() {
                if let Some(Binding::Definition(id)) = self.graph.resolve(self.module, entry)
                    && operands.class_literal_declaration(entry) == Some(id)
                {
                    targets.push(id);
                }
            }
        }
        if !matches!(expr.classify(), ast::ExprKind::Lambda(_)) {
            walk_expr(self, expr.classify());
        }
    }
}

impl<'a> Checker<'a> {
    /// Choose a helper from a settled local layout, without executing or
    /// duplicating its argument. The regular argument binder still checks
    /// the complete call and all assignments in its selected body.
    pub(in crate::frontend) fn buffer_call(
        &self,
        call: ast::ExprCall<'_>,
        signature: &'a Signature,
    ) -> Result<&'a Signature, String> {
        let Some(copy) = self.classes.buffer_calls.get(&signature.id) else {
            return Ok(signature);
        };
        let param = &signature.params[0];
        let Some(&slot) = param
            .kind
            .known_argument(call.arguments(), 0, &param.name)
            .and_then(ast::Expr::as_name_expr)
            .and_then(|name| self.names.get(name.id()))
        else {
            return Ok(signature);
        };
        let actual = self
            .narrowed
            .get(&slot)
            .copied()
            .unwrap_or(self.locals[slot]);
        let records = match actual {
            Type::Class(id) => vec![id],
            _ => self.types.stream_records(actual).unwrap_or_default(),
        };
        let mut proxies = Vec::new();
        for id in records {
            if self.inherited_stream_member(id, "buffer")
                && let Some(class) = self.wrapper_proxy_class(id)?
            {
                proxies.push(class);
            }
        }
        if proxies.is_empty() {
            return Ok(signature);
        }
        if let Some(inference) = self.inference {
            inference.extend_buffer_output(copy.id, proxies, self.types);
        }
        Ok(copy)
    }
}

impl Inference {
    /// The original helper remains callable on plain handles. Keep an
    /// independently checked copy for a direct caller whose buffer can be
    /// a Python proxy. The two return layouts have different native ABIs.
    pub(in crate::frontend) fn prepare_buffer_calls<'a>(
        &self,
        classes: &mut ClassInfo,
        definitions: &mut Vec<FunctionDefinition<'a>>,
        owners: &mut Vec<DefinitionId>,
        types: &Types,
    ) {
        if !classes
            .declarations
            .definitions
            .iter()
            .any(|d| d.text_wrapper())
            || !classes
                .declarations
                .definitions
                .iter()
                .any(|d| matches!(d.attribute_delegate, Some(AttributeDelegate::Field(_))))
        {
            return;
        }
        let count = definitions.len();
        for index in 0..count {
            let (module, declaration, signature) = &definitions[index];
            let function = declaration.node();
            let [param] = signature.params.as_slice() else {
                continue;
            };
            if signature.method.is_some()
                || signature.asynchronous
                || types.payload(signature.returns) != Some(Type::BinaryIO)
                || !types.is_io_union(param.ty)
                || param.default.is_some()
                || !function.decorator_list().is_empty()
                || function.type_params().is_some()
                || function.parameters().first_vararg().is_some()
                || function.parameters().last_kwarg().is_some()
                || self.generics.borrow().contains_key(&signature.id)
            {
                continue;
            }
            let mut copy = signature.clone();
            copy.id = self.duplicate_producer(signature.id);
            copy.plain_source_signature = false;
            debug_assert_eq!(copy.id, definitions.len());
            classes.buffer_calls.insert(signature.id, copy.clone());
            owners.push(owners[index]);
            definitions.push((*module, declaration.clone(), copy));
        }
    }

    fn extend_buffer_output(&self, id: usize, mut records: Vec<usize>, types: &Types) {
        let Some(current) = self.pending.borrow()[id].returns else {
            return;
        };
        let Some(target) = types.payload(current) else {
            return;
        };
        if let Some(existing) = types.stream_records(target) {
            records.extend(existing);
        }
        if let Some(layout) = types.binary_stream(records)
            && layout != target
        {
            self.pending.borrow_mut()[id].returns = Some(types.optional(layout));
            self.layout_changed();
        }
    }

    /// Flow a checked stream layout through a direct helper call. More
    /// callers can add arms, but no call can discard an earlier descriptor
    /// or remove the None arm of a parameter.
    pub(super) fn forward_stream_input(
        &self,
        signature: &Signature,
        index: usize,
        expected: Type,
        actual: Type,
        checker: &Checker<'_>,
    ) -> Option<Type> {
        let types = checker.types;
        if !matches!(expected, Type::Union(_) | Type::Optional(_)) || expected == actual {
            return None;
        }
        let current = self.parameter(signature.id, index).unwrap_or(expected);
        let target = types.payload(current).unwrap_or(current);
        if !matches!(target, Type::Union(_))
            || signature.method.is_some()
            || signature.asynchronous
            || signature.params[index]
                .default
                .as_ref()
                .is_some_and(|v| !matches!(v.kind, ExprKind::Absent(_) | ExprKind::None))
            || self.generics.borrow().contains_key(&signature.id)
        {
            return None;
        }
        let mut classes = if types.is_io_union(target) {
            Vec::new()
        } else {
            types.stream_records(target)?
        };
        let source = types.payload(actual).unwrap_or(actual);
        if source != actual && current == target {
            return None;
        }
        if let Type::Class(id) = source
            && checker.classes.declarations.definitions[id].text_wrapper()
        {
            classes.push(id);
        } else {
            classes.extend(types.stream_records(source)?);
        }
        let result = types.record_stream(classes)?;
        if result != target {
            let widened = if current == target {
                result
            } else {
                types.optional(result)
            };
            self.widen_parameter(signature.id, index, widened);
            return Some(widened);
        }
        (current != expected).then_some(current)
    }

    pub(super) fn guarded_stream_inputs(
        &self,
        graph: &SourceGraph,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        classes: &ClassInfo,
        types: &Types,
    ) {
        for (module, function, signature) in definitions {
            let function = function.node();
            if classes
                .buffer_calls
                .values()
                .any(|copy| copy.id == signature.id)
                || signature.method.is_some()
                || signature.asynchronous
                || !function.decorator_list().is_empty()
                || self.generics.borrow().contains_key(&signature.id)
            {
                continue;
            }
            let mut guards = Guards {
                graph,
                module: *module,
                writers: HashMap::new(),
                names: signature
                    .params
                    .iter()
                    .filter(|p| {
                        types.is_io_union(types.payload(p.ty).unwrap_or(p.ty))
                            && p.default.as_ref().is_none_or(|d| {
                                matches!(d.kind, ExprKind::None | ExprKind::Absent(_))
                            })
                    })
                    .map(|p| (p.name.clone(), Vec::new()))
                    .collect(),
            };
            if guards.names.is_empty() {
                continue;
            }
            guards.visit_body(function.body());
            let mut changed = false;
            for (index, param) in signature.params.iter_mut().enumerate() {
                let Some(tests) = guards.names.get(&param.name) else {
                    continue;
                };
                let mut records: Vec<_> = tests
                    .iter()
                    .filter_map(|target| {
                        let &id = classes.declarations.ids.get(target)?;
                        let class = &classes.declarations.definitions[id];
                        (class.text_wrapper()
                            || matches!(
                                class.attribute_delegate,
                                Some(AttributeDelegate::Field(_))
                            ))
                        .then_some(id)
                    })
                    .collect();
                for &binding in guards.writers.get(&param.name).into_iter().flatten() {
                    if let Some(ty) = written_stream(graph, signatures, types, binding)
                        && let Some(classes) = types.stream_records(ty)
                    {
                        records.extend(classes);
                    }
                }
                if !records.is_empty()
                    && let Some(ty) = types.record_stream(records)
                {
                    let ty = if types.payload(param.ty).is_some() {
                        types.optional(ty)
                    } else {
                        ty
                    };
                    if let Some(default) = &mut param.default {
                        *default = Expr::absent(ty);
                    }
                    param.ty = ty;
                    self.pending.borrow_mut()[signature.id].params[index] = Some(ty);
                    changed = true;
                }
            }
            if changed {
                signature.plain_source_signature = false;
                signatures.insert(owners[signature.id], signature.clone());
            }
        }
    }
}
