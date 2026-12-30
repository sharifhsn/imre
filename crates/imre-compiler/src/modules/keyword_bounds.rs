//! Key bounds for a fresh, unaliased keyword-rest dictionary. Covers
//! repeated calls of captured functions, including stores on backedges.

use super::{Binding, DefinitionId, ModuleId, NameLookup, SourceGraph};
use crate::ir::Type;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::{
    Visitor, walk_body, walk_expr, walk_keyword, walk_parameter, walk_stmt,
};
use ruff_text_size::{Ranged, TextRange, TextSize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// For each possible name, keep a concrete scalar only when every
/// producer agrees. Absence is distinct from an unknown value.
#[derive(Clone, Default)]
pub(crate) struct KeywordEntry {
    fields: HashMap<String, Option<Type>>,
}

impl KeywordEntry {
    pub(crate) fn contains(&self, key: &str) -> bool {
        self.fields.contains_key(key)
    }

    fn scalar(value: &ast::Expr) -> Option<Type> {
        match value {
            ast::Expr::StringLiteral(_) | ast::Expr::FString(_) => Some(Type::Str),
            ast::Expr::BooleanLiteral(_) => Some(Type::Bool),
            _ => None,
        }
    }

    fn include(&mut self, name: &str, ty: Option<Type>) {
        self.fields
            .entry(name.to_owned())
            .and_modify(|previous| {
                if *previous != ty {
                    *previous = None;
                }
            })
            .or_insert(ty);
    }

    fn permits(&self, name: &str, ty: Option<Type>) -> bool {
        self.fields
            .get(name)
            .is_some_and(|known| known.is_none() || *known == ty)
    }

    pub(crate) fn accepts(&self, name: &str, value: &ast::Expr) -> bool {
        self.permits(name, Self::scalar(value))
    }
}

#[derive(Default)]
pub(crate) struct KeywordBounds {
    // Source ranges identify the original operands even after lifting.
    entries: HashMap<(ModuleId, TextRange), Arc<KeywordEntry>>,
    absent: HashSet<(ModuleId, TextRange)>,
    defaults: HashMap<(ModuleId, TextRange), Type>,
    elements: HashMap<(ModuleId, TextRange), (Type, bool)>,
    forwards: HashMap<(ModuleId, TextRange), Arc<KeywordEntry>>,
}

impl KeywordBounds {
    pub(crate) fn entry(
        &self,
        module: ModuleId,
        parameter: &ast::Parameter,
    ) -> Option<Arc<KeywordEntry>> {
        self.entries.get(&(module, parameter.range())).cloned()
    }

    pub(crate) fn scalar(&self, module: ModuleId, mapping: &ast::Expr, key: &str) -> Option<Type> {
        if !mapping.is_name_expr() {
            return None;
        }
        self.forwards
            .get(&(module, mapping.range()))?
            .fields
            .get(key)
            .copied()
            .flatten()
    }

    pub(crate) fn accepts_mapping(
        &self,
        module: ModuleId,
        mapping: &ast::Expr,
        destination: &KeywordEntry,
        fixed: impl Fn(&str) -> bool,
    ) -> bool {
        mapping.is_name_expr()
            && self
                .forwards
                .get(&(module, mapping.range()))
                .is_some_and(|entry| {
                    entry
                        .fields
                        .iter()
                        .all(|(name, &ty)| fixed(name) || destination.permits(name, ty))
                })
    }

    pub(crate) fn checked_default(&self, module: ModuleId, call: &ast::ExprCall) -> Option<Type> {
        self.defaults.get(&(module, call.range())).copied()
    }

    pub(crate) fn element(
        &self,
        module: ModuleId,
        parameter: &ast::Parameter,
    ) -> Option<(Type, bool)> {
        self.elements.get(&(module, parameter.range())).copied()
    }

    pub(crate) fn missing_lookup(&self, module: ModuleId, call: &ast::ExprCall) -> bool {
        self.absent.contains(&(module, call.range()))
    }

    pub(crate) fn excludes(&self, module: ModuleId, mapping: &ast::Expr, key: &str) -> bool {
        mapping.is_name_expr()
            && self
                .forwards
                .get(&(module, mapping.range()))
                .is_some_and(|entry| !entry.fields.contains_key(key))
    }

    pub(super) fn collect(graph: &SourceGraph) -> Self {
        let mut candidates = HashMap::new();
        for (module, source) in graph.modules.iter().enumerate() {
            if !source.is_python_source() || !source.source.contains("**") {
                continue;
            }
            for (statement, stmt) in source.parsed.syntax().body.iter().enumerate() {
                let id = DefinitionId { module, statement };
                let ast::Stmt::FunctionDef(f) = stmt else {
                    continue;
                };
                let Some(parameter) = f.parameters.kwarg.as_deref() else {
                    continue;
                };
                if !graph.includes(id)
                    || f.is_async
                    || !f.decorator_list.is_empty()
                    || f.type_params.is_some()
                    || parameter.annotation.is_none()
                    || source.bindings.get(f.name.as_str()) != Some(&Binding::Definition(id))
                    || graph.decorated_functions.contains(&id)
                    || crate::narrowing::assigned_names(&f.body).contains(parameter.name.as_str())
                {
                    continue;
                }
                let mut uses = Uses {
                    graph,
                    module,
                    name: parameter.name.as_str(),
                    escaped: false,
                    effects: KeywordEntry::default(),
                    defaults: Vec::new(),
                    lookups: Vec::new(),
                    forwards: Vec::new(),
                    writes: Vec::new(),
                    open_target: false,
                };
                uses.visit_body(&f.body);
                if uses.escaped || (uses.lookups.is_empty() && uses.forwards.is_empty()) {
                    continue;
                }
                // A positional-only name can itself be in the rest dictionary.
                let fixed = f
                    .parameters
                    .args
                    .iter()
                    .chain(f.parameters.kwonlyargs.iter())
                    .map(|p| p.name().to_string())
                    .collect();
                candidates.insert(
                    id,
                    Candidate {
                        seen: false,
                        input: KeywordEntry::default(),
                        fixed,
                        parameter: parameter.range(),
                        element: if uses.forwards.is_empty() || uses.open_target {
                            None
                        } else {
                            graph.session.keyword_store_layout(module, &uses.writes)
                        },
                        parents: HashSet::new(),
                        effects: uses.effects,
                        defaults: uses.defaults,
                        lookups: uses.lookups,
                        forwards: uses.forwards,
                    },
                );
            }
        }
        let mut bounds = Self::default();
        if candidates.is_empty() {
            return bounds;
        }
        // Resolve a spread only at a use already checked by the lexical
        // visitor, including captured uses. A matching variable name in
        // another function is not proof of dictionary identity.
        let mut sources = HashMap::new();
        for (&id, candidate) in &candidates {
            for &site in &candidate.forwards {
                sources.insert((id.module, site), id);
            }
        }
        for (module, source) in graph.modules.iter().enumerate() {
            let mut cold = HashSet::new();
            for (statement, stmt) in source.parsed.syntax().body.iter().enumerate() {
                if let ast::Stmt::FunctionDef(f) = stmt
                    && !graph.includes(DefinitionId { module, statement })
                    && let Some(first) = f.body.first()
                {
                    cold.insert(first.start());
                }
                if let ast::Stmt::ClassDef(c) = stmt {
                    for item in &c.body {
                        if let ast::Stmt::FunctionDef(f) = item
                            && f.decorator_list.is_empty()
                            && !f.name.as_str().starts_with("__")
                            && !graph.includes_method(module, f)
                            && let Some(first) = f.body.first()
                        {
                            cold.insert(first.start());
                        }
                    }
                }
            }
            Calls {
                graph,
                module,
                cold,
                candidates: &mut candidates,
                sources: &sources,
            }
            .visit_body(&source.parsed.syntax().body);
        }
        // Each successful expansion copies the surviving keys into
        // a fresh **rest. A discarded source or a cycle prevents this
        // proof from reaching downstream consumers.
        let mut dependents: HashMap<_, Vec<_>> = HashMap::new();
        let mut ready = Vec::new();
        for (&id, candidate) in &candidates {
            if candidate.parents.is_empty() {
                ready.push(id);
            }
            for &parent in &candidate.parents {
                dependents.entry(parent).or_default().push(id);
            }
        }
        while let Some(id) = ready.pop() {
            let candidate = candidates.remove(&id).unwrap();
            if !candidate.seen
                || (!candidate.input.fields.is_empty() && candidate.forwards.is_empty())
            {
                continue;
            }
            let module = id.module;
            if candidate.input.fields.is_empty()
                && let Some(layout) = candidate.element
            {
                bounds
                    .elements
                    .insert((module, candidate.parameter), layout);
            }
            let mut contents = candidate.input.clone();
            bounds
                .entries
                .insert((module, candidate.parameter), Arc::new(candidate.input));
            // Include backedges and mutations by repeatedly invoked closures.
            for (key, ty) in candidate.effects.fields {
                contents.include(&key, ty);
            }
            for (site, ty) in candidate.defaults {
                bounds.defaults.insert((module, site), ty);
            }
            for child in dependents.remove(&id).unwrap_or_default() {
                let target = candidates.get_mut(&child).unwrap();
                for (name, &ty) in &contents.fields {
                    if !target.fixed.contains(name) {
                        target.input.include(name, ty);
                    }
                }
                target.parents.remove(&id);
                if target.parents.is_empty() {
                    ready.push(child);
                }
            }
            let keys = Arc::new(contents);
            for (site, key) in candidate.lookups {
                if !keys.fields.contains_key(&key) {
                    bounds.absent.insert((module, site));
                }
            }
            for site in candidate.forwards {
                bounds.forwards.insert((module, site), keys.clone());
            }
        }
        bounds
    }
}

struct Candidate {
    seen: bool,
    input: KeywordEntry,
    fixed: HashSet<String>,
    parameter: TextRange,
    element: Option<(Type, bool)>,
    effects: KeywordEntry,
    defaults: Vec<(TextRange, Type)>,
    parents: HashSet<DefinitionId>,
    lookups: Vec<(TextRange, String)>,
    forwards: Vec<TextRange>,
}

struct Calls<'a> {
    graph: &'a SourceGraph,
    module: ModuleId,
    cold: HashSet<TextSize>,
    candidates: &'a mut HashMap<DefinitionId, Candidate>,
    sources: &'a HashMap<(ModuleId, TextRange), DefinitionId>,
}

impl Calls<'_> {
    fn target(&self, expr: &ast::Expr) -> Option<DefinitionId> {
        if !matches!(expr, ast::Expr::Name(_) | ast::Expr::Attribute(_)) {
            return None;
        }
        let Binding::Definition(id) = self.graph.resolve(self.module, expr)? else {
            return None;
        };
        self.candidates.contains_key(&id).then_some(id)
    }
}

impl<'ast> Visitor<'ast> for Calls<'_> {
    fn visit_body(&mut self, body: &'ast [ast::Stmt]) {
        // Keep decorators, annotations and defaults even on omitted bodies.
        if !body
            .first()
            .is_some_and(|first| self.cold.contains(&first.start()))
        {
            walk_body(self, body);
        }
    }

    fn visit_expr(&mut self, expr: &'ast ast::Expr) {
        if self.candidates.is_empty() {
            return;
        }
        if let ast::Expr::Call(call) = expr
            && let Some(id) = self.target(&call.func)
        {
            let entry = self.candidates.get_mut(&id).unwrap();
            if call.arguments.keywords.iter().all(|kw| {
                let Some(name) = kw.arg.as_deref() else {
                    let Some(&parent) = self.sources.get(&(self.module, kw.value.range())) else {
                        return false;
                    };
                    entry.parents.insert(parent);
                    return true;
                };
                if !entry.fixed.contains(name) {
                    entry.input.include(name, KeywordEntry::scalar(&kw.value));
                }
                true
            }) {
                entry.seen = true;
            } else {
                self.candidates.remove(&id);
            }
            self.visit_arguments(&call.arguments);
            return;
        }
        // Storing the function or passing it as a value loses the closed
        // set of call sites. Keep its ordinary dictionary implementation.
        if let Some(id) = self.target(expr) {
            self.candidates.remove(&id);
        }
        walk_expr(self, expr);
    }
}

struct Uses<'a, 'ast> {
    graph: &'a SourceGraph,
    module: ModuleId,
    name: &'a str,
    writes: Vec<&'ast ast::Expr>,
    open_target: bool,
    escaped: bool,
    effects: KeywordEntry,
    defaults: Vec<(TextRange, Type)>,
    lookups: Vec<(TextRange, String)>,
    forwards: Vec<TextRange>,
}

impl Uses<'_, '_> {
    fn parameter(&self, expr: &ast::Expr) -> bool {
        matches!(expr, ast::Expr::Name(n) if n.id == self.name && n.ctx == ast::ExprContext::Load)
            && self.graph.name_lookup(self.module, expr, self.name) == Some(NameLookup::Slot)
    }
}

impl<'ast> Visitor<'ast> for Uses<'_, 'ast> {
    fn visit_body(&mut self, body: &'ast [ast::Stmt]) {
        if !self.escaped {
            walk_body(self, body);
        }
    }

    fn visit_stmt(&mut self, stmt: &'ast ast::Stmt) {
        if self.escaped {
            return;
        }
        match stmt {
            ast::Stmt::Assign(a)
                if let [ast::Expr::Subscript(target)] = a.targets.as_slice()
                    && self.parameter(&target.value)
                    && let ast::Expr::StringLiteral(key) = target.slice.as_ref() =>
            {
                self.effects.include(&key.value.to_string(), None);
                self.writes.push(&a.value);
                self.visit_expr(&a.value);
                return;
            }
            // A competing binding in any child scope would make a bare
            // name insufficient to identify this particular dictionary.
            ast::Stmt::FunctionDef(f) => {
                self.escaped |= f.name.as_str() == self.name
                    || f.type_params.is_some()
                    || crate::narrowing::assigned_names(&f.body).contains(self.name);
            }
            ast::Stmt::Global(_)
            | ast::Stmt::Nonlocal(_)
            | ast::Stmt::ClassDef(_)
            | ast::Stmt::Import(_)
            | ast::Stmt::ImportFrom(_)
            | ast::Stmt::TypeAlias(_) => {
                self.escaped = true;
            }
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    fn visit_parameter(&mut self, parameter: &'ast ast::Parameter) {
        self.escaped |= parameter.name.as_str() == self.name;
        walk_parameter(self, parameter);
    }

    fn visit_expr(&mut self, expr: &'ast ast::Expr) {
        if self.escaped {
            return;
        }
        match expr {
            ast::Expr::UnaryOp(op) if op.op == ast::UnaryOp::Not && self.parameter(&op.operand) => {
                return;
            }
            ast::Expr::Call(call)
                if let ast::Expr::Attribute(attr) = call.func.as_ref()
                    && attr.attr.as_str() == "setdefault"
                    && self.parameter(&attr.value)
                    && call.arguments.keywords.is_empty()
                    && let [ast::Expr::StringLiteral(key), default] =
                        call.arguments.args.as_ref()
                    && !default.is_starred_expr() =>
            {
                // Inferred types are a hint. Every contributing value
                // is checked again where it enters the actual dictionary.
                let ty = KeywordEntry::scalar(default).or_else(|| {
                    match self
                        .graph
                        .session
                        .keyword_store_layout(self.module, &[default])
                    {
                        Some((ty @ (Type::Str | Type::Bool), false)) => Some(ty),
                        _ => None,
                    }
                });
                if let Some(ty) = ty {
                    self.defaults.push((call.range(), ty));
                }
                self.effects.include(&key.value.to_string(), ty);
                self.writes.push(default);
                self.visit_arguments(&call.arguments);
                return;
            }
            ast::Expr::Call(call)
                if let ast::Expr::Attribute(attr) = call.func.as_ref()
                    && matches!(attr.attr.as_str(), "get" | "pop")
                    && self.parameter(&attr.value)
                    && call.arguments.keywords.is_empty()
                    && let [ast::Expr::StringLiteral(key), rest @ ..] =
                        call.arguments.args.as_ref() =>
            {
                // A missing pop without a default must still raise KeyError.
                if (rest.is_empty() && attr.attr.as_str() == "get")
                    || matches!(rest, [ast::Expr::NoneLiteral(_)])
                {
                    self.lookups.push((call.range(), key.value.to_string()));
                }
                self.visit_arguments(&call.arguments);
                return;
            }
            ast::Expr::Call(call)
                if call
                    .arguments
                    .keywords
                    .iter()
                    .any(|keyword| keyword.arg.is_none() && self.parameter(&keyword.value)) =>
            {
                // An open target may need the original erased dictionary
                // for its own rest parameter. Do not change that ABI.
                if let Some(Binding::Definition(id)) = self.graph.resolve(self.module, &call.func)
                    && let ast::Stmt::FunctionDef(target) =
                        &self.graph.modules[id.module].parsed.syntax().body[id.statement]
                    && target.parameters.kwarg.is_some()
                {
                    self.open_target = true;
                }
            }
            ast::Expr::Name(n)
                if n.id == self.name
                    || matches!(n.id.as_str(), "locals" | "vars" | "eval" | "exec") =>
            {
                self.escaped = true
            }
            ast::Expr::Attribute(attr)
                if attr.attr.as_str() == "__closure__" || attr.attr.as_str() == "_getframe" =>
            {
                self.escaped = true
            }
            _ => {}
        }
        walk_expr(self, expr);
    }

    fn visit_keyword(&mut self, keyword: &'ast ast::Keyword) {
        if keyword.arg.is_none() && self.parameter(&keyword.value) {
            self.forwards.push(keyword.value.range());
        } else {
            walk_keyword(self, keyword);
        }
    }
}
