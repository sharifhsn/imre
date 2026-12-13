//! Conservative closed-world roots for native compilation of a program entry.

use std::collections::HashSet;

use imre_ast::literal_tuple_element as literal;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use super::{Binding, DefinitionId, Intrinsic, ModuleId, SourceGraph};

#[derive(Default)]
pub(super) struct Reachable {
    pub(super) definitions: HashSet<DefinitionId>,
    pub(super) methods: HashSet<(ModuleId, TextSize)>,
    pub(super) skipped: Vec<Vec<TextRange>>,
    pub(super) unused_literals: HashSet<DefinitionId>,
    unittest_classes: HashSet<DefinitionId>,
    value_reads: HashSet<DefinitionId>,
    // Class initialization alone does not make same-named instance calls
    // on unrelated objects reachable.
    initialization_only: HashSet<DefinitionId>,
    attributes: HashSet<String>,
    properties: HashSet<String>,
    class_attributes: HashSet<(DefinitionId, String)>,
    instance_attributes: HashSet<String>,
    http_commands: bool,
    uses_logger: bool,
}

struct References<'a> {
    graph: &'a SourceGraph,
    module: ModuleId,
    found: &'a mut Reachable,
}

impl References<'_> {
    /// Root an implicit index method only if argument binding can reach conversion.
    fn invokes_index(&self, call: &ast::ExprCall) -> bool {
        let arity = match self.graph.resolve(self.module, &call.func) {
            Some(Binding::Intrinsic(Intrinsic::Fd(crate::ir::FdOperation::CopyFileRange))) => {
                // Every descriptor, count and explicit offset may invoke the index protocol.
                return call.arguments.args.iter().any(|arg| !literal(arg))
                    || call.arguments.keywords.iter().any(|kw| !literal(&kw.value));
            }
            Some(Binding::Intrinsic(
                intrinsic @ (Intrinsic::SysSetRecursionLimit
                | Intrinsic::SysGetFrameModuleName
                | Intrinsic::Fd(crate::ir::FdOperation::DeviceEncoding)),
            )) => {
                return match (
                    call.arguments.args.as_ref(),
                    call.arguments.keywords.as_ref(),
                ) {
                    ([arg], []) => !matches!(arg, ast::Expr::Starred(_)),
                    ([], [kw]) => match intrinsic {
                        Intrinsic::SysGetFrameModuleName => kw.arg.as_deref() == Some("depth"),
                        Intrinsic::Fd(_) => kw.arg.as_deref() == Some("fd"),
                        _ => false,
                    },
                    _ => false,
                };
            }
            Some(Binding::Intrinsic(
                Intrinsic::Adler32
                | Intrinsic::Fd(
                    crate::ir::FdOperation::Read
                    | crate::ir::FdOperation::Write
                    | crate::ir::FdOperation::TcSetPgrp,
                ),
            )) => Some(2),
            Some(Binding::Intrinsic(Intrinsic::Credential(name))) => {
                Some(super::credential_arity(name))
            }
            Some(Binding::Intrinsic(
                Intrinsic::Fd(crate::ir::FdOperation::Pipe2 | crate::ir::FdOperation::TcGetPgrp)
                | Intrinsic::Mktime,
            )) => Some(1),
            _ => None,
        };
        if let Some(arity) = arity {
            return arity != 0
                && call.arguments.keywords.is_empty()
                && (call.arguments.args.len() == arity
                    || call
                        .arguments
                        .args
                        .iter()
                        .any(|arg| matches!(arg, ast::Expr::Starred(_))));
        }
        let ast::Expr::Attribute(attr) = call.func.as_ref() else {
            return false;
        };
        let keyword = match attr.attr.as_str() {
            "zfill" => {
                let unbound = attr
                    .value
                    .as_name_expr()
                    .is_some_and(|name| name.id == "str")
                    && self.graph.resolve(self.module, &attr.value).is_none();
                return call.arguments.keywords.is_empty()
                    && call.arguments.args.len() == 1 + usize::from(unbound)
                    && !literal(call.arguments.args.last().unwrap());
            }
            "expandtabs" => "tabsize",
            "digest" | "hexdigest" => {
                // An unknown hash receiver can be an XOF. Direct fixed-output
                // constructors reject length before invoking its index protocol.
                if let ast::Expr::Call(receiver) = attr.value.as_ref() {
                    match self.graph.resolve(self.module, &receiver.func) {
                        Some(Binding::Intrinsic(Intrinsic::Sha1 | Intrinsic::Sha256)) => {
                            return false;
                        }
                        Some(Binding::Intrinsic(Intrinsic::NamedHash(name)))
                            if !matches!(name, "shake_128" | "shake_256") =>
                        {
                            return false;
                        }
                        _ => {}
                    }
                }
                "length"
            }
            _ => return false,
        };
        match (
            call.arguments.args.as_ref(),
            call.arguments.keywords.as_ref(),
        ) {
            ([arg], []) => !matches!(arg, ast::Expr::Starred(_)) && !literal(arg),
            ([], [kw]) => kw.arg.as_deref() == Some(keyword) && !literal(&kw.value),
            _ => false,
        }
    }
}

impl<'a> Visitor<'a> for References<'_> {
    fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
        if !self
            .graph
            .entry_profile
            .ranges(self.module)
            .any(|range| range.contains_range(stmt.range()))
        {
            walk_stmt(self, stmt);
        }
    }

    fn visit_f_string(&mut self, string: &'a ast::FString) {
        if string
            .elements
            .iter()
            .any(|element| matches!(element, ast::InterpolatedStringElement::Interpolation(field) if !literal(&field.expression)))
        {
            self.found.attributes.insert("__repr__".into());
            self.found.instance_attributes.insert("__repr__".into());
        }
        ruff_python_ast::visitor::walk_f_string(self, string);
    }

    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        if let ast::Expr::Call(call) = expr
            && self.graph.resolve(self.module, &call.func).is_none()
            && call.func.as_name_expr().is_some_and(|n| n.id == "getattr")
            && call.arguments.keywords.is_empty()
            && let [_, key] = call.arguments.args.as_slice()
            && http_command_key(key)
        {
            self.found.http_commands = true;
        }
        if let ast::Expr::Call(call) = expr
            && (self.graph.resolve(self.module, &call.func)
                == Some(Binding::Intrinsic(Intrinsic::BuiltinsAscii))
                || (matches!(call.func.as_ref(), ast::Expr::Name(name) if matches!(name.id.as_str(), "ascii" | "repr" | "str" | "print"))
                    && self.graph.resolve(self.module, &call.func).is_none()))
            && let [argument] = call.arguments.args.as_ref()
            && !literal(argument)
            && call.arguments.keywords.is_empty()
        {
            self.found.attributes.insert("__repr__".into());
            self.found.instance_attributes.insert("__repr__".into());
        }
        if let ast::Expr::Call(call) = expr
            && self.graph.resolve(self.module, &call.func)
                == Some(Binding::Intrinsic(Intrinsic::CountElements))
            && call.arguments.args.len() == 2
            && call.arguments.keywords.is_empty()
        {
            for method in ["get", "__setitem__"] {
                self.found.attributes.insert(method.to_owned());
                self.found.instance_attributes.insert(method.to_owned());
            }
        }
        if let ast::Expr::Subscript(sub) = expr {
            let method = match sub.ctx {
                ast::ExprContext::Store => Some("__setitem__"),
                ast::ExprContext::Load => Some("__getitem__"),
                _ => None,
            };
            if let Some(method) = method {
                self.found.attributes.insert(method.to_owned());
                self.found.instance_attributes.insert(method.to_owned());
            }
        }
        if let ast::Expr::Call(call) = expr
            && self.graph.resolve(self.module, &call.func)
                == Some(Binding::Intrinsic(Intrinsic::ShallowCopy))
        {
            self.found.attributes.insert("__copy__".to_owned());
            self.found.instance_attributes.insert("__copy__".to_owned());
        }
        if let ast::Expr::Call(call) = expr
            && self.invokes_index(call)
        {
            self.found.attributes.insert("__index__".to_owned());
            self.found
                .instance_attributes
                .insert("__index__".to_owned());
        }
        if !matches!(expr, ast::Expr::Name(n) if n.ctx == ast::ExprContext::Store)
            && let Some(Binding::Value(id)) = self.graph.resolve(self.module, expr)
        {
            self.found.value_reads.insert(id);
        }
        if let Some(Binding::Definition(id)) = self.graph.resolve_type(self.module, expr)
            && (self.found.initialization_only.remove(&id) || self.found.definitions.insert(id))
        {
            if self.graph.is_unittest_main(id) {
                self.found.root_unittest_main(self.graph, id.module);
            }
            let module = &self.graph.modules[id.module];
            if module.is_bundled(super::FRACTION_CLASS) {
                // Constructor conversion depends on the checked argument types.
                self.found
                    .definitions
                    .extend(
                        module
                            .bindings
                            .values()
                            .filter_map(|binding| match binding {
                                Binding::Definition(def) => Some(*def),
                                _ => None,
                            }),
                    );
            }
        }
        if let ast::Expr::Call(call) = expr
            && let Some(method) = call.func.as_attribute_expr()
            && matches!(
                method.attr.as_str(),
                "loadTestsFromModule" | "loadTestsFromTestCase"
            )
            && let Some(unit) = self
                .graph
                .modules
                .iter()
                .find(|m| m.bundled && m.name == "unittest")
            && let Some(Binding::Definition(base)) = unit.bindings.get("TestCase")
        {
            self.found.attributes.extend(
                [
                    "_getTestCaseNames",
                    "_getModuleCaseNames",
                    "_missingMethod",
                    "addTest",
                    "_run",
                ]
                .into_iter()
                .map(str::to_owned),
            );
            if let Some(Binding::Definition(suite)) = unit.bindings.get("TestSuite") {
                self.found.definitions.insert(*suite);
            }
            let argument = call.arguments.args.first().or_else(|| {
                call.arguments
                    .keywords
                    .iter()
                    .find(|kw| matches!(kw.arg.as_deref(), Some("module" | "testCaseClass")))
                    .map(|kw| &kw.value)
            });
            let target = argument.and_then(|arg| self.graph.resolve(self.module, arg));
            if method.attr.as_str() == "loadTestsFromTestCase" {
                if let Some(Binding::Definition(id)) = target {
                    self.found.root_unittest_class(self.graph, *base, id);
                }
            } else if let Some(Binding::Module(target)) = target {
                self.found.root_unittest_classes(self.graph, *base, target);
                self.found.root_unittest_hook(self.graph, unit, target);
            }
        }
        // Literal text has its exact builtin class, even if a source class defines
        // the same method name. The call visitor still follows its arguments and
        // implicit callbacks, such as the __index__ used by str.expandtabs.
        if let ast::Expr::Attribute(attr) = expr
            && !matches!(
                attr.value.as_ref(),
                ast::Expr::StringLiteral(_) | ast::Expr::BytesLiteral(_)
            )
        {
            let name = attr.attr.to_string();
            if name == "_runRegistered" {
                for method in ["_missingMethod", "_unsupportedCase", "_run", "_skip"] {
                    self.found.instance_attributes.insert(method.into());
                    self.found.attributes.insert(method.into());
                }
            }
            if name == "getTestCaseNames" {
                self.found.attributes.insert("_getTestCaseNames".into());
            }
            if matches!(name.as_str(), "assertListEqual" | "assertRaises") {
                self.found.attributes.insert(format!("_bound_{name}"));
            }
            if name == "assertIsInstance" {
                self.found
                    .attributes
                    .insert("_assertTextBytesInstance".into());
            }
            if matches!(name.as_str(), "assertRaises" | "assertRaisesRegex") {
                self.found
                    .attributes
                    .insert("_raise_missing_callable".into());
                if let Some(module) = self
                    .graph
                    .modules
                    .iter()
                    .find(|m| m.bundled && m.name == "unittest")
                {
                    for symbol in ["_AssertRaisesContext", "_raise_call_type_error"] {
                        if let Some(Binding::Definition(def)) = module.bindings.get(symbol) {
                            self.found.definitions.insert(*def);
                        }
                    }
                }
            }
            if matches!(name.as_str(), "assertIs" | "assertIsNot") {
                if let Some(Binding::Definition(def)) = self
                    .graph
                    .modules
                    .iter()
                    .find(|m| m.bundled && m.name == "unittest")
                    .and_then(|m| m.bindings.get("_raise_identity_failure"))
                {
                    self.found.definitions.insert(*def);
                }
                self.found.attributes.insert(format!("_bound_{name}"));
                self.found.attributes.insert("__repr__".into());
                self.found.instance_attributes.insert("__repr__".into());
            }
            if matches!(name.as_str(), "assertIn" | "assertNotIn") {
                self.found.attributes.extend(
                    [
                        "_assertTextMembership",
                        "_assertTextListMembership",
                        "_assertIntListMembership",
                        "_assertTextDictMembership",
                        "_assertIntKeyMembership",
                    ]
                    .into_iter()
                    .map(str::to_owned),
                );
            }
            if matches!(name.as_str(), "assertEqual" | "assertListEqual") {
                if name == "assertEqual" {
                    self.found.attributes.extend(
                        [
                            "assertDictEqual",
                            "_getAssertEqualityFunc",
                            "_type_equality_funcs",
                            "_assertOptionalTextEqual",
                        ]
                        .into_iter()
                        .map(str::to_owned),
                    );
                }
                self.found.attributes.extend(
                    [
                        "_baseAssertEqual",
                        "_assertClassEqual",
                        "_assertDateEqual",
                        "_assertDeltaEqual",
                        "assertMultiLineEqual",
                        "assertListEqual",
                        "_assertTextListEqual",
                        "_assertTextOrListEqual",
                        "_assertBytesListEqual",
                        "_assertIntListEqual",
                    ]
                    .into_iter()
                    .map(str::to_owned),
                );
            }
            if let Some(Binding::Definition(owner)) = self.graph.resolve(self.module, &attr.value) {
                self.found.class_attributes.insert((owner, name.clone()));
                self.found.attributes.insert(name);
            } else if self.graph.session.data_attribute(self.module, expr) {
                self.found.properties.insert(name);
            } else if !self.graph.session.sealed_native_method(self.module, attr) {
                self.found.instance_attributes.insert(name.clone());
                self.found.attributes.insert(name);
            }
        }
        match self.graph.resolve(self.module, expr) {
            Some(Binding::Intrinsic(Intrinsic::BasicConfig)) => {
                self.found
                    .definitions
                    .extend(self.graph.logging_definition("_basic_config"));
            }
            Some(Binding::Intrinsic(Intrinsic::LogEmit(_))) => {
                for name in ["_auto_config", "_deliver"] {
                    self.found
                        .definitions
                        .extend(self.graph.logging_definition(name));
                }
            }
            Some(Binding::Intrinsic(
                Intrinsic::GetLogger | Intrinsic::Logger | Intrinsic::LogRoot,
            )) => {
                self.found.uses_logger = true;
            }
            Some(Binding::Intrinsic(Intrinsic::DocExecute)) => {
                if let Some(runner) = self.graph.doctest_runner() {
                    self.found.definitions.insert(runner);
                }
            }
            Some(Binding::Module(_) | Binding::IntrinsicModule(_)) => {
                if let Some(Binding::Definition(docs)) = self
                    .graph
                    .modules
                    .iter()
                    .find(|module| module.bundled && module.name == "doctest")
                    .and_then(|module| module.bindings.get("_module_docs"))
                {
                    self.found.definitions.insert(*docs);
                }
            }
            _ => {}
        }
        walk_expr(self, expr);
    }
}

impl SourceGraph {
    /// A direct comparison of the module name with the main namespace.
    pub(crate) fn imported_main_guard(&self, module: ModuleId, stmt: &ast::Stmt) -> bool {
        module != self.entry && self.main_guard(module, stmt)
    }

    pub(crate) fn main_guard(&self, module: ModuleId, stmt: &ast::Stmt) -> bool {
        if self.modules[module].bindings.contains_key("__name__") {
            return false;
        }
        let ast::Stmt::If(branch) = stmt else {
            return false;
        };
        let ast::Expr::Compare(test) = branch.test.as_ref() else {
            return false;
        };
        branch.elif_else_clauses.is_empty()
            && matches!(test.ops.as_ref(), [ast::CmpOp::Eq])
            && matches!(test.operands.as_ref(),
            [ast::Expr::Name(name), ast::Expr::StringLiteral(text)]
            | [ast::Expr::StringLiteral(text), ast::Expr::Name(name)]
            if name.id == "__name__" && text.value.to_str() == "__main__")
    }

    /// A type-only method declaration can have a different runtime signature.
    pub(crate) fn runtime_class_item<'a>(
        &self,
        module: ModuleId,
        item: &'a ast::Stmt,
    ) -> &'a ast::Stmt {
        if let ast::Stmt::If(guard) = item
            && guard.test.is_name_expr()
            && self.resolve(module, &guard.test)
                == Some(Binding::Intrinsic(Intrinsic::TypeChecking))
            && self.session.reads_outer_name(module, &guard.test)
            && let [otherwise] = guard.elif_else_clauses.as_slice()
            && otherwise.test.is_none()
            && let [method @ ast::Stmt::FunctionDef(_)] = otherwise.body.as_slice()
        {
            method
        } else {
            item
        }
    }
}

impl Reachable {
    /// Default unittest discovery observes all TestCase class bindings in the entry module,
    /// including imported aliases; their test methods have no source call sites.
    fn root_unittest_main(&mut self, graph: &SourceGraph, module: ModuleId) {
        let unit = &graph.modules[module].bindings;
        let (Some(Binding::Definition(base)), Some(Binding::Definition(runner))) =
            (unit.get("TestCase"), unit.get("_MainRunner"))
        else {
            return;
        };
        for method in ["_run", "_skip"] {
            self.attributes.insert(method.into());
            self.instance_attributes.insert(method.into());
        }
        self.definitions.insert(*runner);
        self.unittest_classes.insert(*runner);
        if let Some(Binding::Value(loader)) = unit.get("defaultTestLoader") {
            self.value_reads.insert(*loader);
        }
        if let Some(Binding::Definition(suite)) = unit.get("TestSuite") {
            self.definitions.insert(*suite);
        }
        for name in [
            "_runSuite",
            "_getTestCaseNames",
            "_getModuleCaseNames",
            "addTest",
        ] {
            self.attributes.insert(name.into());
        }
        self.root_unittest_hook(graph, &graph.modules[module], graph.entry);

        self.root_unittest_classes(graph, *base, graph.entry);
    }

    fn root_unittest_hook(
        &mut self,
        graph: &SourceGraph,
        unit: &super::SourceModule,
        target: ModuleId,
    ) {
        if let Some(Binding::Definition(hook)) = graph.modules[target].bindings.get("load_tests") {
            self.definitions.insert(*hook);
            if let Some(Binding::Definition(handler)) = unit.bindings.get("_failedModuleTests") {
                self.definitions.insert(*handler);
            }
            if let Some(Binding::Definition(case)) = unit.bindings.get("_FailedTest") {
                self.definitions.insert(*case);
                self.unittest_classes.insert(*case);
            }
        }
    }

    fn root_unittest_classes(&mut self, graph: &SourceGraph, base: DefinitionId, target: ModuleId) {
        for value in graph.modules[target].bindings.values() {
            let Binding::Definition(id) = *value else {
                continue;
            };
            self.root_unittest_class(graph, base, id);
        }
    }

    fn root_unittest_class(&mut self, graph: &SourceGraph, base: DefinitionId, id: DefinitionId) {
        let mut pending = vec![id];
        let mut chain = HashSet::new();
        while let Some(def) = pending.pop() {
            if !chain.insert(def) {
                continue;
            }
            if let ast::Stmt::ClassDef(c) =
                &graph.modules[def.module].parsed.syntax().body[def.statement]
                && let Some(args) = &c.arguments
            {
                for arg in &args.args {
                    if let Some(Binding::Definition(parent)) = graph.resolve_type(def.module, arg) {
                        pending.push(parent);
                    }
                }
            }
        }
        if id != base && chain.contains(&base) {
            self.definitions.extend(chain.iter().copied());
            self.unittest_classes.extend(chain);
        }
    }

    pub(super) fn inherited_class_method(&self, owner: DefinitionId, name: &str) -> bool {
        self.instance_attributes.contains(name)
            || self.class_attributes.contains(&(owner, name.to_owned()))
    }
    pub(super) fn collect(graph: &SourceGraph) -> Self {
        Self::collect_with_reprs(graph, &HashSet::new())
    }

    pub(super) fn collect_with_reprs(
        graph: &SourceGraph,
        key_reprs: &HashSet<DefinitionId>,
    ) -> Self {
        let mut found = Self::default();
        for (module, source) in graph.modules.iter().enumerate() {
            for (statement, node) in source.parsed.syntax().body.iter().enumerate() {
                let id = DefinitionId { module, statement };
                match node {
                    ast::Stmt::FunctionDef(f) => {
                        if source.function_binding(module, f).is_some()
                            || definition_effect(graph, module, f)
                        {
                            found.definitions.insert(id);
                        }
                    }
                    ast::Stmt::ClassDef(c) => {
                        // An arbitrary class body or decorator can execute at import time.
                        if class_effect(graph, module, c)
                            && found.definitions.insert(id)
                            && !source.bundled
                        {
                            found.initialization_only.insert(id);
                        }
                    }
                    _ if graph.imported_main_guard(module, node) => {}
                    _ => References {
                        graph,
                        module,
                        found: &mut found,
                    }
                    .visit_stmt(node),
                }
            }
        }
        let case_base = graph.bundled_definition("unittest", "TestCase");
        let mut inspected_cases = HashSet::new();
        let mut expanded = HashSet::new();
        loop {
            let before = (
                found.definitions.len(),
                found.initialization_only.len(),
                found.methods.len(),
                found.attributes.len(),
                found.properties.len(),
                found.http_commands,
                found.uses_logger,
                found.instance_attributes.len(),
            );
            if case_base.is_some_and(|base| found.definitions.contains(&base))
                && found.attributes.contains("assertEqual")
            {
                found
                    .definitions
                    .extend(graph.bundled_definition("unittest", "_baseAssertEqual"));
            }
            // Logger and adapter methods lower to bundled functions without a Python call site.
            let adapter = graph
                .logging_definition("LoggerAdapter")
                .is_some_and(|id| found.definitions.contains(&id));
            if (found.uses_logger || adapter)
                && [
                    "log", "debug", "info", "warning", "error", "critical", "fatal",
                ]
                .iter()
                .any(|name| found.instance_attributes.contains(*name))
            {
                found
                    .definitions
                    .extend(graph.logging_definition("_deliver"));
                if adapter {
                    for name in ["_adapter_enabled", "_adapter_process"] {
                        found.definitions.extend(graph.logging_definition(name));
                    }
                }
            }
            for id in found.definitions.iter().copied().collect::<Vec<_>>() {
                let source = &graph.modules[id.module];
                let node = &source.parsed.syntax().body[id.statement];
                // Explicitly constructed cases have no loader call to mark their
                // callbacks. A reachable suite run must also retain these methods.
                if found.attributes.contains("_runRegistered")
                    && node.is_class_def_stmt()
                    && let Some(base) = case_base
                    && inspected_cases.insert(id)
                {
                    found.root_unittest_class(graph, base, id);
                }
                let mut refs = References {
                    graph,
                    module: id.module,
                    found: &mut found,
                };
                if let ast::Stmt::ClassDef(class) = node {
                    let items = || {
                        class
                            .body
                            .iter()
                            .map(|item| graph.runtime_class_item(id.module, item))
                    };
                    if expanded.insert(id) {
                        if source.is_bundled(super::LOGGING_CLASSES)
                            && class.name.as_str() == "Handler"
                            && let Some(Binding::Definition(shutdown)) =
                                source.bindings.get("_shutdown_handler")
                        {
                            refs.found.definitions.insert(*shutdown);
                        }
                        if let Some(args) = &class.arguments {
                            refs.visit_arguments(args);
                        }
                        for decorator in &class.decorator_list {
                            refs.visit_decorator(decorator);
                        }
                        for field in items() {
                            if !matches!(field, ast::Stmt::FunctionDef(_)) {
                                refs.visit_stmt(field);
                            }
                        }
                    }
                    // A property(get, set) declaration reads its local methods while
                    // constructing the descriptor, even when no method is explicitly called.
                    let mut accessors = HashSet::new();
                    for item in items() {
                        // Binding a setter reads the preceding property, even when
                        // no later code reads the descriptor through an instance.
                        if let ast::Stmt::FunctionDef(method) = item
                            && method.decorator_list.iter().any(|d| {
                                matches!(&d.expression,
                                ast::Expr::Attribute(a) if a.attr.as_str() == "setter" &&
                                a.value.as_name_expr().is_some_and(|n| n.id == method.name.id))
                            })
                        {
                            accessors.insert(method.name.as_str());
                        }
                        if let ast::Stmt::Assign(assign) = item
                            && let Some(operands) =
                                crate::classes::property_accessors(graph, id.module, &assign.value)
                        {
                            accessors.extend(operands.iter().filter_map(|operand| {
                                operand.as_name_expr().map(|name| name.id.as_str())
                            }));
                        }
                    }
                    for item in items() {
                        if let ast::Stmt::FunctionDef(method) = item {
                            let name = method.name.as_str();
                            // These protocols have implicit call sites in the supported language.
                            // An unsupported operator still fails when checking its expression.
                            let property = accessors.contains(name) || (refs.found.properties.contains(name)
                                && method.decorator_list.iter().any(|d|
                                    matches!(&d.expression, ast::Expr::Name(n) if n.id == "property")
                                    || matches!(&d.expression, ast::Expr::Attribute(a) if a.attr.as_str() == "setter"
                                        && matches!(&*a.value, ast::Expr::Name(n) if n.id.as_str() == name))
                                    || graph.resolve(id.module, &d.expression) == Some(Binding::Intrinsic(Intrinsic::CachedProperty))));
                            let assertion_helper = source.bundled
                                && source.name == "unittest"
                                && match class.name.as_str() {
                                    "_AssertRaisesContext" => {
                                        matches!(name, "_missing" | "_check_regex")
                                    }
                                    "_SubTestContext" => {
                                        matches!(name, "__enter__" | "_handle" | "_leave")
                                    }
                                    _ => false,
                                };
                            let unittest_method = refs.found.unittest_classes.contains(&id)
                                && (name.starts_with("test")
                                    || matches!(
                                        name,
                                        "setUp"
                                            | "tearDown"
                                            | "setUpClass"
                                            | "tearDownClass"
                                            | "runTest"
                                            | "run"
                                            | "__call__"
                                            | "doCleanups"
                                            | "doClassCleanups"
                                            | "shortDescription"
                                            | "defaultTestResult"
                                    )
                                    || (source.bundled
                                        && class.name.as_str() == "_MainRunner"
                                        && matches!(name, "_start" | "_run" | "_finish")));
                            let mock_dispatch = source.bundled
                                && source.name == "unittest.mock"
                                && match class.name.as_str() {
                                    "Mock" => matches!(name, "_child" | "_record"),
                                    "_PatchFactory" => name == "_dictionary",
                                    "_DictionaryPatch" => matches!(name, "__enter__" | "_exit"),
                                    _ => false,
                                };
                            if (property
                                || unittest_method
                                || assertion_helper
                                || mock_dispatch
                                || (matches!(name, "__lt__" | "__gt__")
                                    && !refs.found.initialization_only.contains(&id)
                                    && is_dataclass(graph, id.module, class))
                                || (source.closes_context(class.name.as_str())
                                    && matches!(name, "__enter__" | "close"))
                                || (refs.found.http_commands
                                    && (name.starts_with("do_") || name == "__getattr__")
                                    && graph.is_http_handler(id))
                                || (if name == "__repr__" && !key_reprs.is_empty() {
                                    // Preserve the existing graph. When a newly discovered
                                    // formatter uses an f-string, its field types determine
                                    // any further repr methods during checked lowering.
                                    graph.includes_method(id.module, method)
                                } else {
                                    !refs.found.initialization_only.contains(&id)
                                        && refs.found.attributes.contains(name)
                                })
                                || matches!(
                                    name,
                                    "__init__"
                                        | "__post_init__"
                                        | "__hash__"
                                        | "__bool__"
                                        | "__call__"
                                        | "__fspath__"
                                        | "__iter__"
                                        | "__str__"
                                )
                                || (matches!(name, "__getitem__" | "__len__" | "__contains__")
                                    && has_base(graph, id, |module, base| {
                                        crate::classes::mapping_base(graph, module, base)
                                    }))
                                || (name == "__repr__"
                                    && (exception_base(graph, id) || key_reprs.contains(&id)))
                                || definition_effect(graph, id.module, method))
                                && refs.found.methods.insert((id.module, method.start()))
                            {
                                refs.visit_stmt(item);
                            }
                        }
                    }
                } else if expanded.insert(id) {
                    refs.visit_stmt(node);
                }
            }
            if before
                == (
                    found.definitions.len(),
                    found.initialization_only.len(),
                    found.methods.len(),
                    found.attributes.len(),
                    found.properties.len(),
                    found.http_commands,
                    found.uses_logger,
                    found.instance_attributes.len(),
                )
            {
                break;
            }
        }
        for (module, source) in graph.modules.iter().enumerate() {
            let mut skipped = graph.entry_profile.ranges(module).collect::<Vec<_>>();
            for (statement, node) in source.parsed.syntax().body.iter().enumerate() {
                let id = DefinitionId { module, statement };
                if graph.imported_main_guard(module, node) {
                    skipped.push(node.range());
                    continue;
                }
                if module != graph.entry
                    && !found.value_reads.contains(&id)
                    && !source.rebound_values.contains(&statement)
                    && super::value_name(node)
                        .is_some_and(|name| source.bindings.get(name) == Some(&Binding::Value(id)))
                    && super::module_value(node).is_some_and(inert_literal)
                    && (!matches!(node, ast::Stmt::AnnAssign(a) if
                        !super::type_aliases::static_type(&graph.modules, module, &a.annotation)))
                {
                    found.unused_literals.insert(id);
                    skipped.push(node.range());
                    continue;
                }
                match node {
                    ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)
                        if !found.definitions.contains(&id) =>
                    {
                        skipped.push(node.range())
                    }
                    ast::Stmt::ClassDef(class) => {
                        for node in &class.body {
                            let item = graph.runtime_class_item(module, node);
                            if let ast::Stmt::FunctionDef(method) = item
                                && !found.methods.contains(&(module, method.start()))
                            {
                                skipped.push(item.range());
                            }
                        }
                    }
                    _ => {}
                }
            }
            found.skipped.push(skipped);
        }
        found
    }
}

/// Building these literals only allocates builtin storage. A dict or set still
/// hashes every key at import time: a nested list/dict/set there must not be elided.
pub(crate) fn inert_literal(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::Tuple(t) => t.elts.iter().all(inert_literal),
        ast::Expr::List(l) => l.elts.iter().all(inert_literal),
        ast::Expr::Set(s) => s.elts.iter().all(literal),
        ast::Expr::Dict(d) => d
            .items
            .iter()
            .all(|i| i.key.as_ref().is_some_and(literal) && inert_literal(&i.value)),
        _ => literal(expr),
    }
}

fn known_decorator(graph: &SourceGraph, module: ModuleId, expr: &ast::Expr) -> bool {
    let callee = if let ast::Expr::Call(call) = expr {
        &*call.func
    } else {
        expr
    };
    matches!(
        graph.resolve(module, callee),
        Some(Binding::Intrinsic(
            Intrinsic::Dataclass
                | Intrinsic::AbstractMethod
                | Intrinsic::ContextManager
                | Intrinsic::CachedProperty
                | Intrinsic::FunctionCache
                | Intrinsic::LruCache
        ))
    ) || matches!(expr, ast::Expr::Name(name) if matches!(name.id.as_str(), "property" | "classmethod" | "staticmethod") && graph.resolve(module, expr).is_none())
}

fn definition_effect(graph: &SourceGraph, module: ModuleId, func: &ast::StmtFunctionDef) -> bool {
    func.decorator_list
        .iter()
        .any(|d| !known_decorator(graph, module, &d.expression))
        || !inert_defaults(&func.parameters)
}

/// Creating a lambda does not execute its body, but its own parameter defaults
/// still run immediately, even on a function that is never called.
pub(crate) fn inert_defaults(parameters: &ast::Parameters) -> bool {
    imre_ast::parameter_defaults(parameters).all(|default| match default {
        ast::Expr::Lambda(lambda) => lambda.parameters.as_deref().is_none_or(inert_defaults),
        _ => literal(default),
    })
}

/// A bare dataclass with ordinary marker bases can create its fields without
/// running user code. Check positional default order: the decorator itself
/// raises when a later required positional field follows an optional one.
fn simple_dataclass(graph: &SourceGraph, module: ModuleId, class: &ast::StmtClassDef) -> bool {
    if !matches!(class.decorator_list.as_slice(), [d] if graph.resolve(module, &d.expression) == Some(Binding::Intrinsic(Intrinsic::Dataclass)))
    {
        return false;
    }
    let mut inherited_names = HashSet::new();
    if let Some(bases) = &class.arguments
        && (!bases.keywords.is_empty()
            || bases.args.iter().any(|base| {
                let Some(Binding::Definition(id)) = graph.resolve(module, base) else {
                    return true;
                };
                let ast::Stmt::ClassDef(base) =
                    &graph.modules[id.module].parsed.syntax().body[id.statement]
                else {
                    return true;
                };
                !base.decorator_list.is_empty()
                    || base.arguments.is_some()
                    || !base.body.iter().all(|stmt| match stmt {
                        ast::Stmt::Pass(_) => true,
                        ast::Stmt::Expr(expr) => {
                            matches!(&*expr.value, ast::Expr::StringLiteral(_))
                        }
                        ast::Stmt::FunctionDef(f) => {
                            inherited_names.insert(f.name.as_str());
                            f.name.as_str() != "__init_subclass__"
                        }
                        _ => false,
                    })
            }))
    {
        return false;
    }
    let mut had_default = false;
    let mut names = HashSet::new();
    for stmt in &class.body {
        match stmt {
            ast::Stmt::FunctionDef(f) => {
                if !names.insert(f.name.as_str()) {
                    return false;
                }
            }
            ast::Stmt::Assign(_) => return false,
            _ => {}
        }
        if let ast::Stmt::AnnAssign(field) = stmt {
            let ast::Expr::Name(name) = &*field.target else {
                return false;
            };
            if !names.insert(name.id.as_str())
                || inherited_names.contains(name.id.as_str())
                || !field.simple
                || !annotation_without_calls(&field.annotation)
            {
                return false;
            }
            let has_default = match field.value.as_deref() {
                None => false,
                Some(value) if literal(value) => true,
                Some(value) if empty_field(graph, module, value, &names) => false,
                _ => return false,
            };
            if had_default && !has_default {
                return false;
            }
            had_default |= has_default;
        }
    }
    true
}

fn annotation_without_calls(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::Name(_)
        | ast::Expr::StringLiteral(_)
        | ast::Expr::NoneLiteral(_)
        | ast::Expr::EllipsisLiteral(_) => true,
        ast::Expr::Attribute(attr) => annotation_without_calls(&attr.value),
        ast::Expr::Tuple(tuple) => tuple.elts.iter().all(annotation_without_calls),
        ast::Expr::Subscript(sub) => {
            annotation_without_calls(&sub.value) && annotation_without_calls(&sub.slice)
        }
        ast::Expr::BinOp(op) if op.op == ast::Operator::BitOr => {
            annotation_without_calls(&op.left) && annotation_without_calls(&op.right)
        }
        _ => false,
    }
}

/// These two flags only change generated method metadata. A default, a factory,
/// or a more general expression still requires checking the whole declaration.
fn empty_field(
    graph: &SourceGraph,
    module: ModuleId,
    expr: &ast::Expr,
    shadowed: &HashSet<&str>,
) -> bool {
    let ast::Expr::Call(call) = expr else {
        return false;
    };
    let root = match &*call.func {
        ast::Expr::Name(n) => Some(n.id.as_str()),
        ast::Expr::Attribute(a) => a.value.as_name_expr().map(|n| n.id.as_str()),
        _ => None,
    };
    let mut options = HashSet::new();
    root.is_some_and(|name| !shadowed.contains(name))
        && graph.resolve(module, &call.func) == Some(Binding::Intrinsic(Intrinsic::DATACLASS_FIELD))
        && call.arguments.args.is_empty()
        && call.arguments.keywords.iter().all(|kw| {
            kw.arg.as_ref().is_some_and(|arg| {
                matches!(arg.as_str(), "repr" | "compare") && options.insert(arg.as_str())
            }) && matches!(kw.value, ast::Expr::BooleanLiteral(_))
        })
}

fn is_dataclass(graph: &SourceGraph, module: ModuleId, class: &ast::StmtClassDef) -> bool {
    class.decorator_list.iter().any(|d| {
        let expr = if let ast::Expr::Call(call) = &d.expression {
            &*call.func
        } else {
            &d.expression
        };
        graph.resolve(module, expr) == Some(Binding::Intrinsic(Intrinsic::Dataclass))
    })
}
fn class_effect(graph: &SourceGraph, module: ModuleId, class: &ast::StmtClassDef) -> bool {
    let dataclass = is_dataclass(graph, module, class);
    let verified = dataclass && simple_dataclass(graph, module, class);
    class
        .decorator_list
        .iter()
        .any(|d| !known_decorator(graph, module, &d.expression))
        || class.arguments.as_ref().is_some_and(|args| {
            !args.keywords.is_empty()
                || args.args.iter().enumerate().any(|(i, base)| {
                    if !base.as_name_expr().is_some_and(|name| name.id == "object") {
                        return !matches!(base, ast::Expr::Name(_) | ast::Expr::Attribute(_));
                    }
                    // Putting the universal root before another base always fails MRO construction.
                    if graph.session.builtin_object_base(module, base) {
                        return i + 1 < args.args.len();
                    }
                    // Keep a possibly invalid binding even if the class itself is unused.
                    !matches!(graph.resolve(module, base), Some(Binding::Definition(id))
                        if args.args.len() == 1 && matches!(
                            &graph.modules[id.module].parsed.syntax().body[id.statement],
                            ast::Stmt::ClassDef(parent) if id.module != module || parent.start() < class.start()))
                })
        })
        || class.body.iter().any(|s| match graph.runtime_class_item(module, s) {
            ast::Stmt::Pass(_) => false,
            ast::Stmt::Expr(s) => !matches!(&*s.value, ast::Expr::StringLiteral(_)),
            ast::Stmt::Assign(s) => !literal(&s.value),
            ast::Stmt::AnnAssign(s) => s.value.as_deref().is_some_and(|v| {
                // A tuple is a constant; dataclass must also accept the declaration.
                if matches!(v, ast::Expr::Tuple(_)) && dataclass {
                    !verified || !literal(v)
                } else {
                    !literal(v) && !(verified && matches!(v, ast::Expr::Call(_)))
                }
            }),
            ast::Stmt::FunctionDef(f) => definition_effect(graph, module, f),
            ast::Stmt::If(branch) => !inert_platform_methods(graph, module, branch),
            _ => true,
        })
}

/// An unused class can choose methods using sys.platform without running either
/// method body. Keep the class whenever the guard or a definition can run user code.
fn inert_platform_methods(graph: &SourceGraph, module: ModuleId, branch: &ast::StmtIf) -> bool {
    let ast::Expr::Compare(test) = branch.test.as_ref() else {
        return false;
    };
    let [ast::Expr::Attribute(attr), ast::Expr::StringLiteral(_)] = test.operands.as_ref() else {
        return false;
    };
    let methods_only = |body: &[ast::Stmt]| {
        body.iter().all(|stmt| {
        matches!(stmt, ast::Stmt::FunctionDef(f) if f.decorator_list.is_empty() && inert_defaults(&f.parameters))
    })
    };
    matches!(test.ops.as_ref(), [ast::CmpOp::Eq | ast::CmpOp::NotEq])
        && attr.attr.as_str() == "platform"
        && matches!(attr.value.as_ref(), ast::Expr::Name(_))
        && graph.resolve(module, &test.operands[0])
            == Some(Binding::Intrinsic(Intrinsic::SysPlatform))
        && graph.session.is_stdlib_module(module, &attr.value, "sys")
        && methods_only(&branch.body)
        && branch
            .elif_else_clauses
            .iter()
            .all(|clause| clause.test.is_none() && methods_only(&clause.body))
}

/// Rich exception display overrides are reachable through base-class catches.
fn exception_base(graph: &SourceGraph, id: DefinitionId) -> bool {
    has_base(graph, id, |module, base| {
        graph.resolve(module, base).is_none()
            && base
                .as_name_expr()
                .and_then(|n| crate::frontend::exception_kind(n.id.as_str()))
                .is_some()
    })
}

/// The HTTP dispatcher constructs a method name from a fixed prefix and the request command.
pub(crate) fn http_command_key(key: &ast::Expr) -> bool {
    matches!(key, ast::Expr::BinOp(add) if add.op == ast::Operator::Add &&
        matches!(&*add.left, ast::Expr::StringLiteral(lit) if lit.value.to_str() == "do_"))
}

impl SourceGraph {
    pub(crate) fn is_http_handler(&self, class: DefinitionId) -> bool {
        let is_base = |id: DefinitionId| {
            let module = &self.modules[id.module];
            module.is_bundled("http.server")
                && matches!(&module.parsed.syntax().body[id.statement],
                ast::Stmt::ClassDef(c) if c.name.as_str() == "BaseHTTPRequestHandler")
        };
        is_base(class)
            || has_base(
                self,
                class,
                |module, base| matches!(self.resolve_type(module, base), Some(Binding::Definition(parent)) if is_base(parent)),
            )
    }
}

/// Walk the finite class graph before fixed layouts are resolved.
fn has_base(
    graph: &SourceGraph,
    id: DefinitionId,
    matches: impl Fn(ModuleId, &ast::Expr) -> bool,
) -> bool {
    let mut pending = vec![id];
    let mut seen = HashSet::new();
    while let Some(def) = pending.pop() {
        if !seen.insert(def) {
            continue;
        }
        let ast::Stmt::ClassDef(c) = &graph.modules[def.module].parsed.syntax().body[def.statement]
        else {
            continue;
        };
        let Some(args) = &c.arguments else {
            continue;
        };
        for base in &args.args {
            if matches(def.module, base) {
                return true;
            }
            if let Some(Binding::Definition(parent)) = graph.resolve(def.module, base) {
                pending.push(parent);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    fn reachable(source: &str) -> Result<String, String> {
        compile(
            source,
            &CompileOptions {
                reachable_only: true,
                ..Default::default()
            },
        )
    }

    #[test]
    fn missing_record_key_roots_only_its_display_methods() {
        let source = r#"from dataclasses import dataclass

@dataclass(frozen=True)
class Detail:
    n: int
    def __repr__(self) -> str:
        return f"detail-{self.n}"

@dataclass(frozen=True)
class Part:
    n: int
    def __repr__(self) -> str:
        return repr(Detail(self.n))

@dataclass(frozen=True)
class Key:
    part: Part

@dataclass(frozen=True)
class Other:
    n: int
    def __repr__(self) -> str:
        return "unrelated-key"

other = Other(1)
records = {Key(Part(1)): 0}
records[Key(Part(2))]
"#;
        let ir = reachable(source).unwrap();
        let callbacks = ir
            .lines()
            .filter(|line| line.starts_with("@semantics_class_") && line.contains(", ptr @fn_"));
        assert_eq!(callbacks.count(), 2);
        let invalid = source.replace(r#"return f"detail-{self.n}""#, "return 3");
        assert!(reachable(&invalid).unwrap_err().contains("expected str"));
    }

    #[test]
    fn only_platform_methods_without_definition_time_effects_can_be_skipped() {
        let source = r#"import sys
class Unused:
    if sys.platform == "win32":
        def method(self):
            return globals()
    else:
        def method(self):
            pass
print(42)
"#;
        // A shadowed attribute lookup and a method default both run while the
        // module defines the class, even when nothing instantiates it.
        for (source, retained) in [
            (source.to_owned(), false),
            (source.replace("    if", "    sys = 1\n    if"), true),
            (
                source.replace("method(self)", "method(self, x=globals())"),
                true,
            ),
        ] {
            let graph = super::SourceGraph::single_with_mode(&source, true).unwrap();
            let class = super::DefinitionId {
                module: graph.entry,
                statement: 1,
            };
            assert_eq!(graph.includes(class), retained, "{source}");
            if retained {
                let error = reachable(&source).unwrap_err();
                assert!(error.contains("conditional method definitions"), "{error}");
            } else {
                reachable(&source).unwrap();
            }
        }
    }

    #[test]
    fn follows_native_logging_calls() {
        for source in [
            "from logging import basicConfig as configure\nconfigure()",
            "from logging import warning\nwarning('root')",
            "from logging import getLogger\ngetLogger('child').info('child')",
        ] {
            reachable(source).unwrap();
        }

        // An unrelated info() method must not make its unused handle() reachable.
        reachable(
            r#"
import logging
class Other:
    def info(self) -> int:
        return 42
    def handle(self):
        return globals()
print(Other().info())
"#,
        )
        .unwrap();
    }

    #[test]
    fn follows_adapter_event_calls() {
        reachable(include_str!(
            "../../../../tests/fixtures/files/logging_adapter_events.py"
        ))
        .unwrap();
        // An unrelated info() method must not make process() reachable.
        reachable(
            r#"
import logging
class Other:
    def info(self) -> int:
        return 42
    def process(self):
        return globals()
print(Other().info())
"#,
        )
        .unwrap();
    }

    #[test]
    fn follows_aliases_and_methods_transitively() {
        let source = r#"
class Used:
    def __init__(self) -> None:
        pass
    def value(self) -> int:
        return answer()
    def unused(self):
        return globals()

def answer() -> int:
    return 42

def cold():
    return globals()

def run() -> None:
    print(Used().value())

run()
"#;
        assert!(compile(source, &CompileOptions::default()).is_err());
        reachable(source).unwrap();
        assert!(
            reachable(&source.replace("print(Used().value())", "print(Used().unused())")).is_err()
        );
    }

    #[test]
    fn imported_main_and_unused_methods_do_not_hide_class_initialization() {
        let directory = tempfile::tempdir().unwrap();
        let entry = directory.path().join("app.py");
        let library = directory.path().join("library.py");
        let source = r#"from collections.abc import Generator
class Cold:
    tags = ["a"]
    def run(self) -> Generator:
        yield 0
class Live:
    def run(self) -> int:
        return 7
if __name__ == "__main__":
    print(list(Cold().run()))
"#;
        let options = CompileOptions {
            reachable_only: true,
            ..Default::default()
        };
        std::fs::write(&entry, "from library import Live\nprint(Live().run())\n").unwrap();
        std::fs::write(&library, source).unwrap();
        crate::check_file_with_options(&entry, None, &options).unwrap();
        assert!(crate::check_file_with_options(&library, None, &options).is_err());
        assert!(crate::check_file_with_options(&entry, None, &CompileOptions::default()).is_err());
        // Cold's class body still runs on import. The method cannot hide an
        // unsupported side effect during class construction.
        std::fs::write(
            &library,
            source.replace("tags = [\"a\"]", "tags = globals()"),
        )
        .unwrap();
        assert!(crate::check_file_with_options(&entry, None, &options).is_err());
    }

    #[test]
    fn only_unread_literal_module_storage_can_be_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("main.py");
        let library = dir.path().join("library.py");
        let check = |program: &str, body: &str| {
            std::fs::write(&entry, program).unwrap();
            std::fs::write(&library, body).unwrap();
            crate::check_file_with_options(
                &entry,
                None,
                &CompileOptions {
                    reachable_only: true,
                    ..Default::default()
                },
            )
        };
        let body = "from collections.abc import Mapping\nTABLE: Mapping[tuple[str, str], str] = {('a','b'): 'value'}\n";
        check("import library\nprint(1)\n", body).unwrap();
        // A read even through an import alias keeps its initialization and type check.
        assert!(check("from library import TABLE as x\nprint(len(x))\n", body).is_err());
        // Both produce an observable error despite their result never being read.
        assert!(check("import library\n", "TABLE = {([],): 'value'}\n").is_err());
        assert!(check("import library\n", "TABLE = [globals()]\n").is_err());
        assert!(check("import library\n", "TABLE: missing() = []\n").is_err());
    }

    #[test]
    fn cold_lambda_defaults_preserve_definition_time_evaluation() {
        let source =
            "def cold(callback = lambda x: globals()):\n    return callback(0)\nprint(42)\n";
        reachable(source).unwrap();
        assert!(reachable(&source.replace("lambda x:", "lambda x=globals():")).is_err());
        assert!(reachable(&source.replace("print(42)", "print(cold())")).is_err());
    }

    #[test]
    fn bound_native_methods_do_not_retain_unrelated_methods_with_the_same_name() {
        let source = "from pathlib import Path\nclass Local:\n    def __init__(self) -> None:\n        pass\n    def exists(self):\n        return globals()\nlocal = Local()\nprint(Path('.').exists())\n";
        reachable(source).unwrap();
        assert!(reachable(&source.replace("Path('.').exists()", "local.exists()")).is_err());
    }

    #[test]
    fn sys_index_protocol_follows_argument_binding() {
        let source = r#"
from sys import setrecursionlimit as set_limit, _getframemodulename as frame_name
class Indexed:
    def __index__(self) -> int:
        return 12
"#;
        for (call, expected) in [
            ("set_limit(Indexed())", true),
            ("frame_name(Indexed())", true),
            ("frame_name(depth=Indexed())", true),
            ("set_limit(limit=Indexed())", false),
            ("set_limit(Indexed(), Indexed())", false),
            ("frame_name()", false),
            ("frame_name(other=Indexed())", false),
            ("frame_name(Indexed(), depth=Indexed())", false),
        ] {
            let source = format!("{source}\n{call}\n");
            let graph = super::SourceGraph::single_with_mode(&source, true).unwrap();
            let super::ast::Stmt::ClassDef(class) =
                &graph.modules[graph.entry].parsed.syntax().body[1]
            else {
                panic!("expected Indexed");
            };
            let super::ast::Stmt::FunctionDef(index) = &class.body[0] else {
                panic!("expected __index__");
            };
            assert_eq!(
                graph.includes_method(graph.entry, index),
                expected,
                "{call}"
            );
        }
    }

    #[test]
    fn hash_length_binding_roots_the_implicit_index_callback() {
        let source = r#"
from hashlib import shake_128 as factory, sha256, new
class Length:
    def __index__(self) -> int:
        return 3
"#;
        for (call, expected) in [
            ("factory().digest(Length())", true),
            ("new('shake_256').hexdigest(length=Length())", true),
            ("h = factory().copy()\nh.digest(Length())", true),
            ("factory().digest()", false),
            ("factory().digest(3)", false),
            ("factory().hexdigest(other=Length())", false),
            ("factory().digest(Length(), length=Length())", false),
            ("sha256().digest(Length())", false),
        ] {
            let graph =
                super::SourceGraph::single_with_mode(&format!("{source}\n{call}\n"), true).unwrap();
            let super::ast::Stmt::ClassDef(class) =
                &graph.modules[graph.entry].parsed.syntax().body[1]
            else {
                panic!("expected Length")
            };
            let super::ast::Stmt::FunctionDef(index) = &class.body[0] else {
                panic!("expected __index__")
            };
            assert_eq!(
                graph.includes_method(graph.entry, index),
                expected,
                "{call}"
            );
        }
    }

    #[test]
    fn literal_text_methods_do_not_root_unrelated_source_methods() {
        let source = r#"
class Token:
    def strip(self, *args):
        return args
    def decode(self, *args):
        return args
    def expandtabs(self, *args):
        return args
    def __index__(self) -> int:
        return 3
    def clean(self):
        return " padded ".strip() + b"!".decode() + "x\ty".expandtabs(self)
print(Token().clean())
"#;
        let assert_rooted = |source: &str, expected: Option<&str>| {
            let graph = super::SourceGraph::single_with_mode(source, true).unwrap();
            let super::ast::Stmt::ClassDef(token) =
                &graph.modules[graph.entry].parsed.syntax().body[0]
            else {
                panic!("expected the Token class");
            };
            for statement in &token.body {
                if let super::ast::Stmt::FunctionDef(method) = statement {
                    let name = method.name.as_str();
                    if matches!(name, "strip" | "decode" | "expandtabs") {
                        assert_eq!(
                            graph.includes_method(graph.entry, method),
                            Some(name) == expected,
                            "{name}"
                        );
                    }
                }
            }
        };
        reachable(source).unwrap();
        assert_rooted(source, None);
        for (before, after, method) in [
            (r#"" padded ".strip()"#, "self.strip()", "strip"),
            (r#"b"!".decode()"#, "self.decode()", "decode"),
            (
                r#""x\ty".expandtabs(self)"#,
                "self.expandtabs()",
                "expandtabs",
            ),
            (
                r#"" padded ".strip()"#,
                r#"" padded ".strip(self.strip())"#,
                "strip",
            ),
        ] {
            assert_rooted(&source.replace(before, after), Some(method));
        }
    }

    #[test]
    fn reachable_only_checks_import_bindings_but_can_skip_cold_calls() {
        let source = "from math import sqrt as root\ndef cold():\n    return root(9)\nprint(42)\n";
        reachable(source).unwrap();
        crate::check(source).unwrap();
        reachable(&source.replace("print(42)", "print(cold())")).unwrap();
        let invalid = source.replace("sqrt", "Missing");
        assert!(reachable(&invalid).unwrap_err().contains("Missing"));

        let missing = "import math\n\ndef cold() -> int:\n    return math.Missing()\n\nprint(42)\n";
        reachable(missing).unwrap();
        for error in [
            crate::check(missing).unwrap_err(),
            reachable(&missing.replace("print(42)", "print(cold())")).unwrap_err(),
        ] {
            assert!(error.contains("4:12:"), "{error}");
        }
        assert!(reachable("import this\nprint(42)\n").is_err());
    }

    #[test]
    fn a_declaration_in_an_unused_function_cannot_supply_a_runtime_value() {
        // PyPA installer imports ConfigParser, but wheel RECORD validation never calls it.
        let source = "from configparser import ConfigParser as parser\ndef cold():\n    return parser()\nprint(42)\n";
        reachable(source).unwrap();
        let error = reachable(&source.replace("print(42)", "cold()")).unwrap_err();
        assert!(
            error.contains("3:12:") && error.contains("configparser.ConfigParser"),
            "{error}"
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.py");
        std::fs::write(&file, source).unwrap();
        let diagnostic = crate::check_file(&file, None).unwrap_err();
        assert!(diagnostic.contains("configparser"), "{diagnostic}");
    }

    #[test]
    fn cold_tuple_defaults_and_field_options_do_not_hide_definition_errors() {
        let cold = "from dataclasses import dataclass, field\n@dataclass\nclass Cold:\n    key: int = field(repr=False)\n    items: tuple[int, ...] = ()\n    def unused(self):\n        return globals()\nprint(42)\n";
        reachable(cold).unwrap();
        assert!(
            reachable(&cold.replace("    def unused", "    required: str\n    def unused"))
                .is_err()
        );
        assert!(reachable(&cold.replace("repr=False", "repr=globals()")).is_err());
    }

    #[test]
    fn conditional_class_method_roots_its_runtime_callee_when_used() {
        let source = r#"from typing import TYPE_CHECKING
def helper(value: int) -> int:
    return value
class Owner:
    if TYPE_CHECKING:
        def read(self) -> int: ...
    else:
        def read(self):
            return helper(7)
owner = Owner()
"#;
        for (call, reached) in [("", false), ("read = owner.read\nprint(read())", true)] {
            let graph =
                super::SourceGraph::single_with_mode(&format!("{source}{call}\n"), true).unwrap();
            let module = graph.entry;
            let body = &graph.modules[module].parsed.syntax().body;
            let class = body[2].as_class_def_stmt().unwrap();
            let method = graph
                .runtime_class_item(module, &class.body[0])
                .as_function_def_stmt()
                .unwrap();
            assert_eq!(
                graph.includes(super::DefinitionId {
                    module,
                    statement: 1
                }),
                reached
            );
            assert_eq!(graph.includes_method(module, method), reached);
        }
    }

    #[test]
    fn retains_definition_time_side_effects() {
        let source = "def unused(value=globals()):\n    pass\nprint(42)\n";
        assert!(reachable(source).is_err());
        let source = "def wrap(f):\n    return f\n@wrap\ndef unused():\n    pass\nprint(42)\n";
        assert!(reachable(source).is_err());
    }
}
