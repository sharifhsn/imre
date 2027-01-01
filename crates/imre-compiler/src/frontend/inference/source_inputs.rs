//! A types.ModuleType annotation can describe a linked source module or
//! a native registry such as errno. The two have different operations.
//! A checked assignment of the script module supplies layout evidence even
//! when every caller leaves the optional parameter at its default.

use super::*;

struct Writes<'a> {
    graph: &'a SourceGraph,
    module: ModuleId,
    names: HashSet<String>,
}

impl<'ast> Visitor<'ast> for Writes<'_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
        if let ast::StmtKind::Assign(assign) = stmt.classify()
            && let Some([ast::ExprKind::Name(target)]) = assign
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && let Some(mapping) = source_modules::entry_key(assign.value())
            && self.graph.resolve(self.module, mapping)
                == Some(Binding::Intrinsic(Intrinsic::SysModules))
        {
            self.names.insert(target.id().to_string());
        }
        if !matches!(
            stmt.classify(),
            ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
        ) {
            walk_stmt(self, stmt.classify());
        }
    }
}

pub(super) fn layout(types: &Types, ty: Type) -> Type {
    if types.payload(ty).is_some() {
        types.optional(Type::SourceModule)
    } else {
        Type::SourceModule
    }
}

impl Inference {
    pub(super) fn source_module_inputs(
        &self,
        graph: &SourceGraph,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        types: &Types,
    ) {
        for (module, function, signature) in definitions {
            let function = function.node();
            let eligible = |p: &Parameter| {
                types.payload(p.ty).unwrap_or(p.ty) == Type::NativeModule
                    && p.default
                        .as_ref()
                        .is_none_or(|d| matches!(d.kind, ExprKind::None | ExprKind::Absent(_)))
            };
            if signature.method.is_some()
                || signature.asynchronous
                || !function.decorator_list().is_empty()
                || self.generics.borrow().contains_key(&signature.id)
                || !signature.params.iter().any(eligible)
            {
                continue;
            }
            let mut writes = Writes {
                graph,
                module: *module,
                names: HashSet::new(),
            };
            writes.visit_body(function.body());
            let mut changed = false;
            for (index, param) in signature.params.iter_mut().enumerate() {
                if eligible(param) && writes.names.contains(&param.name) {
                    param.ty = layout(types, param.ty);
                    if let Some(default) = &mut param.default {
                        *default = Expr::absent(param.ty);
                    }
                    self.pending.borrow_mut()[signature.id].params[index] = Some(param.ty);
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
