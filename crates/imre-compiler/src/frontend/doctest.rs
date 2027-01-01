//! Reflect docstrings from the closed module graph without evaluating module
//! attributes or importing a host Python interpreter.

use super::*;

use crate::modules::doctest::documents;

impl Checker<'_> {
    pub(super) fn doctest_suite(
        &mut self,
        call: ast::ExprCall<'_>,
        binding: Option<Binding>,
    ) -> Result<Option<Expr>, String> {
        if binding == Some(Binding::Intrinsic(Intrinsic::DocExecute)) {
            let def = self.graph.doctest_runner().ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "doctest execution requires a compiled documentation suite",
                )
            })?;
            let sig = self.functions[&def].clone();
            let args = self.arguments(call, &sig.params, None)?;
            self.calls.insert(sig.id);
            return Ok(Some(Expr {
                ty: sig.returns,
                kind: ExprKind::Call(sig.id, args),
            }));
        }
        if let Some(Binding::Intrinsic(
            op @ (Intrinsic::DocCaptureStart
            | Intrinsic::DocCaptureTake
            | Intrinsic::DocExceptionName
            | Intrinsic::DocDisplay),
        )) = binding
        {
            self.reject_builtin_keywords(call)?;
            let (ty, kind) = match (op, call.arguments().args()) {
                (Intrinsic::DocCaptureStart, items0) if let Some([]) = items0.as_array() => (
                    Type::None,
                    ExprKind::Builtin(Builtin::DocCaptureStart, vec![]),
                ),
                (Intrinsic::DocCaptureTake, items0) if let Some([]) = items0.as_array() => (
                    Type::Str,
                    ExprKind::Builtin(Builtin::DocCaptureTake, vec![]),
                ),
                (Intrinsic::DocExceptionName, items0) if let Some([exc]) = items0.as_array() => (
                    Type::Str,
                    ExprKind::Builtin(
                        Builtin::ExceptionName,
                        vec![self.expr_expected(exc, Type::Exception)?],
                    ),
                ),
                (Intrinsic::DocDisplay, items0) if let Some([value]) = items0.as_array() => {
                    let value = self.expr(value)?;
                    if value.ty == Type::None {
                        return Ok(Some(value));
                    }
                    let slot = self.hidden(value.ty);
                    let mut shown = self.local(slot);
                    let optional = self.types.payload(shown.ty);
                    if let Some(ty) = optional {
                        shown = Expr {
                            ty,
                            kind: ExprKind::Unwrap(Box::new(shown)),
                        };
                    }
                    let text = if matches!(shown.ty, Type::Document(_)) {
                        documents::op(ir::DocumentOp::Repr, Type::Str, vec![shown])
                    } else if matches!(shown.ty, Type::Exception | Type::NamedException(_)) {
                        Expr {
                            ty: Type::Str,
                            kind: ExprKind::Builtin(Builtin::ExceptionRepr, vec![shown]),
                        }
                    } else {
                        if !dataclass_values::can_format(shown.ty, self.types, self.classes) {
                            return Err(error(
                                self.source,
                                &call,
                                "doctest display requires a supported native repr",
                            ));
                        }
                        Expr {
                            ty: Type::Str,
                            kind: ExprKind::Builtin(Builtin::Repr, vec![shown]),
                        }
                    };
                    let print = Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::Print, vec![text]),
                    });
                    let display = if optional.is_some() {
                        Statement::If(
                            Expr {
                                ty: Type::Bool,
                                kind: ExprKind::Builtin(Builtin::IsNone, vec![self.local(slot)]),
                            },
                            vec![],
                            vec![print],
                        )
                    } else {
                        print
                    };
                    (
                        Type::None,
                        ExprKind::Scope {
                            body: vec![Statement::Assign(slot, value), display],
                            value: Box::new(Expr::none()),
                            clear: vec![slot],
                        },
                    )
                }
                _ => return Err(error(self.source, &call, "invalid doctest runtime call")),
            };
            return Ok(Some(Expr { ty, kind }));
        }
        let Some(Binding::Definition(def)) = binding else {
            return Ok(None);
        };
        let owner = &self.graph.modules[def.module];
        if owner.name != "doctest"
            || owner.bindings.get("DocTestSuite") != Some(&Binding::Definition(def))
        {
            return Ok(None);
        }
        match (call.arguments().args(), call.arguments().keywords()) {
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([]) = items1.as_array() => {}
            (items0, items1)
                if let Some([_]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                return Ok(None);
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_ref().is_some_and(|arg| arg == "module") =>
            {
                return Ok(None);
            }
            _ => {
                return Err(self.classified_error(
                    Kind::UnsupportedRepresentation,
                    &call,
                    "unsupported DocTestSuite options. Pass only the module",
                ));
            }
        }
        let module = self
            .module_docs(Binding::Module(self.module), &call)?
            .ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "DocTestSuite requires module documentation",
                )
            })?;
        self.source_call(call, &self.functions[&def], Some(module), 1)
            .map(Some)
    }

    /// Module references consumed by a doctest suite retain one identity when
    /// the program loops over a tuple of modules, as JSON's load_tests does.
    pub(super) fn module_docs(
        &mut self,
        target: Binding,
        node: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        if !matches!(target, Binding::Module(_) | Binding::IntrinsicModule(_)) {
            return Ok(None);
        }
        let Some(def) = self
            .graph
            .modules
            .iter()
            .find(|m| m.name == "doctest")
            .and_then(|m| m.bindings.get("_module_docs"))
        else {
            return Ok(None);
        };
        let Binding::Definition(def) = *def else {
            unreachable!()
        };
        let Some(sig) = self.functions.get(&def) else {
            return Ok(None);
        };
        let filename = if let Binding::Module(id) = target {
            if self.graph.modules[id].bindings.contains_key("__test__") {
                return Err(error(
                    self.source,
                    node,
                    "DocTestSuite __test__ additions require static documentation bindings",
                ));
            }
            Some(self.graph.module_filename(id))
        } else {
            None
        };
        let Some((module_name, docs)) = documents(&self.graph.modules, target, &self.graph.session)
        else {
            return Ok(None);
        };
        let mut docs: Vec<_> = docs.iter().collect();
        docs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let optional_line = self.types.optional(Type::Int);
        let entry = self.types.tuple(vec![Type::Str, Type::Str, optional_line]);
        let mut values = Vec::with_capacity(docs.len());
        for (name, doc, offset) in docs {
            let line = match (target, *offset) {
                (Binding::Module(id), Some(offset)) => {
                    Expr::integer(self.graph.session.source_line(id, offset) - 1)
                }
                _ => Expr::none(),
            };
            values.push(Expr {
                ty: entry,
                kind: ExprKind::Tuple(vec![
                    unpacking::string(name),
                    unpacking::string(doc),
                    self.coerce(line, optional_line, node)?,
                ]),
            });
        }
        let catalog = Expr {
            ty: self.types.list(entry),
            kind: ExprKind::List(values),
        };
        let filename =
            filename.map_or_else(Expr::none, |path| unpacking::string(path.to_string_lossy()));
        let filename = self.coerce(filename, self.types.optional(Type::Str), node)?;
        self.calls.insert(sig.id);
        Ok(Some(Expr {
            ty: sig.returns,
            kind: ExprKind::Call(
                sig.id,
                ir::CallArgs::positional(vec![
                    Expr {
                        ty: Type::Str,
                        kind: ExprKind::Str(module_name.to_owned()),
                    },
                    filename,
                    catalog,
                ]),
            ),
        }))
    }
}
