//! Conservative closed-world roots for native compilation of a program entry.

use std::collections::{HashMap, HashSet};

use imre_ast::literal_tuple_element as literal;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_text_size::{Ranged, TextRange};

use super::{Binding, DefinitionId, Intrinsic, MethodId, ModuleId, SourceGraph};

mod declarations;

#[derive(Default)]
pub(super) struct Reachable {
    pub(super) definitions: HashSet<DefinitionId>,
    pub(super) methods: HashSet<MethodId>,
    pub(super) skipped: Vec<Vec<TextRange>>,
    pub(super) unused_globals: HashSet<DefinitionId>,
    unittest_classes: HashSet<DefinitionId>,
    postponed: HashSet<ModuleId>,
    typed_dicts: HashSet<DefinitionId>,
    layout_aliases: HashSet<(ModuleId, usize)>,
    value_reads: HashSet<DefinitionId>,
    // Class initialization alone does not make same-named instance calls
    // on unrelated objects reachable.
    pub(super) initialization_only: HashSet<DefinitionId>,
    attributes: HashSet<String>,
    properties: HashSet<String>,
    class_attributes: HashMap<DefinitionId, HashSet<String>>,
    instance_attributes: HashSet<String>,
    // A same-named operation on a different layout need not use a wrapper.
    // Checked calls recover the exact declaration through MissingMethod.
    pub(super) receiver_methods: HashSet<String>,
    uses_with: bool,
    http_commands: bool,
    uses_logger: bool,
}

struct References<'a, 'syntax> {
    private_owner: Option<&'syntax str>,
    graph: &'a SourceGraph,
    module: ModuleId,
    class: Option<DefinitionId>,
    found: &'a mut Reachable,
}

impl<'a> Visitor<'a> for References<'_, '_> {
    fn visit_body(&mut self, body: ast::Suite<'a>) {
        for (index, statement) in body.iter().enumerate() {
            self.visit_stmt(statement);
            // An unavailable extension can make the remainder of this
            // suite unreachable. Still visit the guard and exception
            // construction. A containing try's handlers run separately.
            if let ast::StmtKind::If(branch) = statement.classify()
                && branch.elif_else_clauses().is_empty()
                && matches!(
                    branch.body().last().map(|node| node.classify()),
                    Some(ast::StmtKind::Raise(_))
                )
                && self.graph.absent_condition(self.module, branch.test()) == Some(true)
            {
                if let (Some(first), Some(last)) = (body.get(index + 1), body.last()) {
                    self.found.skipped[self.module].push(TextRange::new(first.start(), last.end()));
                }
                break;
            }
        }
    }

    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if self
            .graph
            .entry_profile
            .ranges(self.module)
            .any(|range| range.contains_range(stmt.range()))
        {
            return;
        }
        self.found.uses_with |= matches!(stmt.classify(), ast::StmtKind::With(_));
        if let ast::StmtKind::If(branch) = stmt.classify() {
            for (test, body, taken) in self.graph.if_clauses(self.module, branch, true) {
                if let Some(test) = test {
                    if taken.is_some() {
                        self.found.skipped[self.module].push(test.range());
                    } else {
                        self.visit_expr(test);
                    }
                }
                if taken == Some(false) {
                    if let (Some(first), Some(last)) = (body.first(), body.last()) {
                        self.found.skipped[self.module]
                            .push(TextRange::new(first.start(), last.end()));
                    }
                } else {
                    self.visit_body(body);
                }
            }
            return;
        }
        // Only a class suite establishes a new private-name scope.
        // Its decorators and bases are expressions in the enclosing scope.
        if let Some(class) = stmt.as_class_def_stmt() {
            for decorator in class.decorator_list() {
                self.visit_decorator(decorator);
            }
            if let Some(params) = class.type_params() {
                self.visit_type_params(params);
            }
            if let Some(args) = class.arguments() {
                self.visit_arguments(args);
            }
            References {
                private_owner: Some(class.name().as_str()),
                found: &mut *self.found,
                ..*self
            }
            .visit_body(class.body());
            return;
        }
        walk_stmt(self, stmt.classify());
    }

    fn visit_decorator(&mut self, decorator: ast::Decorator<'a>) {
        if !self.graph.identity_decorator(self.module, decorator) {
            self.visit_expr(decorator.expression());
        }
    }

    fn visit_annotation(&mut self, annotation: ast::Expr<'a>) {
        // A postponed reference to a TypedDict describes dictionary
        // storage. It does not evaluate or instantiate the declaration.
        // Ordinary expression reads must still root the runtime class.
        if self.found.postponed.contains(&self.module)
            && let Some(Binding::Definition(id)) = self.graph.resolve_type(self.module, annotation)
            && self.found.typed_dicts.contains(&id)
        {
            return;
        }
        self.found
            .union_layouts(self.graph, self.module, annotation);
        self.visit_expr(annotation);
    }

    fn visit_f_string(&mut self, string: ast::FString<'a>) {
        if string
            .elements()
            .iter()
            .any(|element| matches!(element.classify(), ast::InterpolatedStringElementKind::Interpolation(field) if !literal(field.expression())))
        {
            self.found.attributes.insert("__repr__".into());
            self.found.instance_attributes.insert("__repr__".into());
        }
        ruff_python_ast::visitor::walk_f_string(self, string);
    }

    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        if let ast::ExprKind::If(choice) = expr.classify()
            && let Some(taken) = self.graph.version_pair(self.module, choice.test())
        {
            self.visit_expr(choice.test());
            self.visit_expr(if taken {
                choice.body()
            } else {
                choice.orelse()
            });
            return;
        }
        if let ast::ExprKind::Call(call) = expr.classify()
            && call
                .arguments()
                .args()
                .iter()
                .any(ast::Expr::is_starred_expr)
            && let Some(def) = self
                .graph
                .variadic_body(self.graph.resolve(self.module, call.func()))
        {
            self.found.definitions.insert(def);
        }
        if let ast::ExprKind::Call(call) = expr.classify()
            && let ast::ExprKind::Call(factory) = call.func().classify()
            && self.graph.resolve(self.module, factory.func())
                == Some(Binding::Intrinsic(Intrinsic::AttrGetter))
            && let Some(lookup) = crate::frontend::attrgetter_lookup(factory, call)
        {
            self.visit_expr(call.func());
            self.visit_expr(lookup.root());
            return;
        }
        if let Some(owner) = self.class
            && let ast::ExprKind::Call(call) = expr.classify()
            && let Some(name) = self.graph.class_local_name(self.module, call.func())
        {
            self.found
                .class_attributes
                .entry(owner)
                .or_default()
                .insert(name.to_owned());
        }
        if let ast::ExprKind::Call(call) = expr.classify()
            && self.graph.resolve(self.module, call.func()).is_none()
            && call
                .func()
                .as_name_expr()
                .is_some_and(|n| n.id() == "getattr")
            && call.arguments().keywords().is_empty()
            && let Some([_, key]) = call.arguments().args().as_array()
            && http_command_key(key)
        {
            self.found.http_commands = true;
        }
        if let ast::ExprKind::Call(call) = expr.classify()
            && (self.graph.resolve(self.module, call.func())
                == Some(Binding::Intrinsic(Intrinsic::BuiltinsAscii))
                || (matches!(call.func().classify(), ast::ExprKind::Name(name) if matches!(name.id(), "ascii" | "repr" | "str" | "print"))
                    && self.graph.resolve(self.module, call.func()).is_none()))
            && let Some([argument]) = call.arguments().args().as_array()
            && !literal(argument)
            && call.arguments().keywords().is_empty()
        {
            self.found.attributes.insert("__repr__".into());
            self.found.instance_attributes.insert("__repr__".into());
        }
        if let ast::ExprKind::Call(call) = expr.classify()
            && self.graph.resolve(self.module, call.func())
                == Some(Binding::Intrinsic(Intrinsic::CountElements))
            && call.arguments().args().len() == 2
            && call.arguments().keywords().is_empty()
        {
            for method in ["get", "__setitem__"] {
                self.found.attributes.insert(method.to_owned());
                self.found.instance_attributes.insert(method.to_owned());
            }
        }
        if let ast::ExprKind::Subscript(sub) = expr.classify() {
            let method = match sub.ctx() {
                ast::ExprContext::Store => Some("__setitem__"),
                ast::ExprContext::Load => Some("__getitem__"),
                _ => None,
            };
            if let Some(method) = method {
                self.found.attributes.insert(method.to_owned());
                self.found.instance_attributes.insert(method.to_owned());
            }
        }
        if !matches!(expr.classify(), ast::ExprKind::Name(n) if n.ctx() == ast::ExprContext::Store)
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
        if let ast::ExprKind::Call(call) = expr.classify()
            && let Some(method) = call.func().as_attribute_expr()
            && matches!(method.attr().as_str(), "visit" | "generic_visit")
            && let Some(def) = self
                .graph
                .bundled_definition(super::AST_TRAVERSAL, "generic_visit")
        {
            self.found.definitions.insert(def);
        }
        if let ast::ExprKind::Call(call) = expr.classify()
            && let Some(method) = call.func().as_attribute_expr()
            && matches!(
                method.attr().as_str(),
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
            let argument = call.arguments().args().first().or_else(|| {
                call.arguments()
                    .keywords()
                    .iter()
                    .find(|kw| matches!(kw.arg().as_deref(), Some("module" | "testCaseClass")))
                    .map(|kw| kw.value())
            });
            let target = argument.and_then(|arg| self.graph.resolve(self.module, arg));
            if method.attr().as_str() == "loadTestsFromTestCase" {
                if let Some(Binding::Definition(id)) = target {
                    self.found.root_unittest_class(self.graph, *base, id);
                }
            } else if let Some(Binding::Module(target)) = target {
                self.found.root_unittest_classes(self.graph, *base, target);
                self.found.root_unittest_hook(self.graph, unit, target);
            }
        }
        // Literal text has its exact builtin class, even if a source class defines
        // the same method name. Checked lowering resolves implicit index calls.
        if let ast::ExprKind::Attribute(attr) = expr.classify()
            && !matches!(
                attr.value().classify(),
                ast::ExprKind::StringLiteral(_) | ast::ExprKind::BytesLiteral(_)
            )
        {
            // Match the runtime spelling used in the class layout. In
            // particular cls.__helper must keep the declaring class's
            // classmethod on a derived receiver, even if that receiver
            // defines a different private method with the same source name.
            let raw = attr.attr().as_str();
            let name = self
                .private_owner
                .and_then(|owner| crate::classes::private_field(owner, raw))
                .unwrap_or_else(|| raw.to_owned());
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
            // Expanded getter nodes have no inferred type in the source AST.
            use ruff_python_ast::AstNode as _;
            let synthetic = attr.node_index().as_u32().is_none();
            if let Some(Binding::Definition(owner)) = self.graph.resolve(self.module, attr.value())
            {
                self.found
                    .class_attributes
                    .entry(owner)
                    .or_default()
                    .insert(name.clone());
                self.found.attributes.insert(name);
            } else if !synthetic && self.graph.session.data_attribute(self.module, expr) {
                self.found.properties.insert(name);
            } else if synthetic || !self.graph.session.sealed_native_method(self.module, attr) {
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
        walk_expr(self, expr.classify());
    }
}

pub(super) fn version_condition(
    expr: ast::Expr<'_>,
    resolve: impl Fn(ast::Expr<'_>) -> Option<Binding>,
) -> Option<bool> {
    let test = expr.as_compare_expr()?;
    let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = test.ops().as_array() else {
        return None;
    };
    let (version, expected) = match imre_ast::expr_pair(test.operands())? {
        [ast::ExprKind::Subscript(version), expected]
        | [expected, ast::ExprKind::Subscript(version)] => (version, expected.view()),
        _ => return None,
    };
    if resolve(version.value()) != Some(Binding::Intrinsic(Intrinsic::SysVersionInfo)) {
        return None;
    }
    let integer = |value: ast::Expr<'_>| match &value.as_number_literal_expr()?.value() {
        ast::Number::Int(n) => n.as_i64(),
        _ => None,
    };
    let index = usize::try_from(integer(version.slice())?).ok()?;
    let actual = *crate::version::components(false).get(index)?;
    let equal = i64::from(actual) == integer(expected)?;
    Some(equal == (op == ast::CmpOp::Eq))
}

impl SourceGraph {
    /// This particular name comes from the missing-import handler. The
    /// closed module graph rules out a successful import, and name
    /// resolution rules out local shadowing or a later global write.
    /// The load must still run (e.g. during cyclic initialization).
    pub(crate) fn absent_condition(&self, module: ModuleId, expr: ast::Expr<'_>) -> Option<bool> {
        let test = expr.as_compare_expr()?;
        let Some([op @ (ast::CmpOp::Is | ast::CmpOp::IsNot)]) = test.ops().as_array() else {
            return None;
        };
        let operand = match imre_ast::expr_pair(test.operands())? {
            [value, ast::ExprKind::NoneLiteral(_)] | [ast::ExprKind::NoneLiteral(_), value] => {
                value.view()
            }
            _ => return None,
        };
        let absent = matches!(
            self.absent_value(module, operand)?,
            super::AbsentValue::None
        );
        Some(absent == (op == ast::CmpOp::Is))
    }

    /// A stable, checked result of a failed optional import. Require both
    /// the provider and every consuming binding to keep this exact value.
    pub(crate) fn absent_value(
        &self,
        module: ModuleId,
        operand: ast::Expr<'_>,
    ) -> Option<&super::AbsentValue> {
        let name = operand.as_name_expr()?.id();
        let source = &self.modules[module];
        let &Binding::MemberValue(def, member) = source.bindings.get(name)? else {
            return None;
        };
        // Imported aliases preserve the initializer and member index
        // across re-exports. Check both ends of the binding before
        // treating the captured value as immutable.
        let owner = &self.modules[def.module];
        if owner.rebound_values.contains(&def.statement)
            || self.session.needs_mutable_slot(module, name)
            || self.name_lookup(module, operand, name) != Some(super::NameLookup::Global)
        {
            return None;
        }
        let super::ModuleSnapshot::Absent { values, .. } = owner.snapshots.get(&def.statement)?
        else {
            return None;
        };
        if def.module != module {
            let mut originals = owner
                .bindings
                .iter()
                .filter(|(_, binding)| **binding == Binding::MemberValue(def, member));
            let (key, _) = originals.next()?;
            if originals.next().is_some() || self.session.needs_mutable_slot(def.module, key) {
                return None;
            }
        }
        values.get(member)
    }

    /// Only fold tests whose operands are fixed by the resolved native modules.
    fn target_condition(&self, module: ModuleId, expr: ast::Expr<'_>) -> Option<bool> {
        match expr.classify() {
            ast::ExprKind::Call(call) if self.reads_builtin(module, call.func(), "getattr") => self
                .sys_missing_default(call, |expr| self.resolve(module, expr))?
                .as_boolean_literal_expr()
                .map(|literal| literal.value()),
            ast::ExprKind::Call(call) if self.reads_builtin(module, call.func(), "hasattr") => {
                self.sys_attribute_present(call, |expr| self.resolve(module, expr))
            }
            ast::ExprKind::UnaryOp(op) if op.op() == ast::UnaryOp::Not => {
                Some(!self.target_condition(module, op.operand())?)
            }
            ast::ExprKind::BoolOp(op) => {
                let and = op.op() == ast::BoolOp::And;
                for value in op.values() {
                    if self.target_condition(module, value)? != and {
                        return Some(!and);
                    }
                }
                Some(and)
            }
            ast::ExprKind::Compare(test)
                if let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) =
                    test.ops().as_array()
                    && let Some(
                        [
                            ast::ExprKind::Attribute(attr),
                            ast::ExprKind::StringLiteral(text),
                        ]
                        | [
                            ast::ExprKind::StringLiteral(text),
                            ast::ExprKind::Attribute(attr),
                        ],
                    ) = imre_ast::expr_pair(test.operands())
                    && attr.attr().as_str() == "name"
                    && self.resolve(module, attr.value())
                        == Some(Binding::Intrinsic(Intrinsic::SysImplementation)) =>
            {
                let equal = text.value().to_str() == crate::version::IMPLEMENTATION_NAME;
                Some(equal == (op == ast::CmpOp::Eq))
            }
            ast::ExprKind::Compare(_) => self
                .version_pair(module, expr)
                .or_else(|| version_condition(expr, |v| self.resolve(module, v))),
            _ => None,
        }
    }

    /// After a fixed true guard, neither the following tests nor their bodies run.
    pub(crate) fn if_clauses<'a>(
        &self,
        module: ModuleId,
        branch: ast::StmtIf<'a>,
        fold: bool,
    ) -> impl Iterator<Item = (Option<ast::Expr<'a>>, ast::Suite<'a>, Option<bool>)> {
        let mut done = false;
        std::iter::once((Some(branch.test()), branch.body()))
            .chain(
                branch
                    .elif_else_clauses()
                    .iter()
                    .map(|clause| (clause.test(), clause.body())),
            )
            .map(move |(test, body)| {
                if done {
                    return (test, body, Some(false));
                }
                let known = match test {
                    Some(test) if fold => self.target_condition(module, test),
                    Some(_) => None,
                    None => Some(true),
                };
                done = known == Some(true);
                (test, body, known)
            })
    }

    /// A direct comparison of the module name with the main namespace.
    pub(crate) fn imported_main_guard(&self, module: ModuleId, stmt: ast::Stmt<'_>) -> bool {
        module != self.entry && self.main_guard(module, stmt)
    }

    pub(crate) fn main_guard(&self, module: ModuleId, stmt: ast::Stmt<'_>) -> bool {
        if self.modules[module].bindings.contains_key("__name__") {
            return false;
        }
        let ast::StmtKind::If(branch) = stmt.classify() else {
            return false;
        };
        let ast::ExprKind::Compare(test) = branch.test().classify() else {
            return false;
        };
        branch.elif_else_clauses().is_empty()
            && matches!(test.ops().as_array(), Some([ast::CmpOp::Eq]))
            && matches!(test.operands().as_array().map(|nodes|nodes.map(|node|node.classify())),
            Some([ast::ExprKind::Name(name), ast::ExprKind::StringLiteral(text)])
            | Some([ast::ExprKind::StringLiteral(text), ast::ExprKind::Name(name)])
            if name.id() == "__name__" && text.value().to_str() == "__main__")
    }

    /// Class suites run immediately. The final module namespace alone does not
    /// establish a binding at this point, and an earlier class write wins.
    fn class_typing_guard(&self, module: ModuleId, test: ast::Expr<'_>) -> bool {
        let root = super::namespace_root(test);
        let Some(name) = root.as_name_expr().map(|n| n.id()) else {
            return false;
        };
        if name.starts_with("__") && !name.ends_with("__")
            || !self.session.reads_outer_name(module, root)
            || self.name_lookup(module, root, name) != Some(super::NameLookup::Global)
            || self.resolve(module, test) != Some(Binding::Intrinsic(Intrinsic::TypeChecking))
        {
            return false;
        }
        self.modules[module]
            .parsed
            .suite()
            .iter()
            .take_while(|item| item.end() <= root.start())
            .any(|item| {
                let aliases = match item.classify() {
                    ast::StmtKind::Import(import) if !import.is_lazy() => &import.names(),
                    ast::StmtKind::ImportFrom(import) if !import.is_lazy() => &import.names(),
                    _ => return false,
                };
                aliases
                    .iter()
                    .any(|alias| alias.asname().as_ref().unwrap_or(&alias.name()).as_str() == name)
            })
    }

    pub(crate) fn type_only_class_item(&self, module: ModuleId, item: ast::Stmt<'_>) -> bool {
        matches!(item.classify(), ast::StmtKind::If(guard)
        if guard.elif_else_clauses().is_empty()
            && self.class_typing_guard(module, guard.test())
            && guard.body().iter().all(|member| match member.classify() {
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::Pass(_) => true,
                ast::StmtKind::AnnAssign(field) => field.value().is_none(),
                _ => false,
            }))
    }

    /// A type-only method declaration can have a different runtime signature.
    pub(crate) fn runtime_class_item<'a>(
        &self,
        module: ModuleId,
        item: ast::Stmt<'a>,
    ) -> ast::Stmt<'a> {
        if let ast::StmtKind::If(guard) = item.classify()
            && self.class_typing_guard(module, guard.test())
            && let Some([otherwise]) = guard.elif_else_clauses().as_array()
            && otherwise.test().is_none()
            && let Some([method @ ast::StmtKind::FunctionDef(_)]) = otherwise
                .body()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
        {
            method.view()
        } else if let ast::StmtKind::If(guard) = item.classify()
            && let ast::ExprKind::UnaryOp(negation) = guard.test().classify()
            && negation.op() == ast::UnaryOp::Not
            && self.class_typing_guard(module, negation.operand())
            && guard.elif_else_clauses().is_empty()
            && let Some([method @ ast::StmtKind::FunctionDef(_)]) = guard
                .body()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
        {
            method.view()
        } else {
            item
        }
    }
}

impl Reachable {
    /// A referenced union needs every possible descriptor, even when only
    /// one member is constructed directly. Alias initializers are skipped
    /// as executable statements. Follow their type positions in the module
    /// defining each alias, without treating arbitrary string data or
    /// Literal parameters as class references.
    fn union_layouts(&mut self, graph: &SourceGraph, module: ModuleId, annotation: ast::Expr<'_>) {
        let mut pending = vec![(module, annotation, false)];
        while let Some((module, value, arm)) = pending.pop() {
            let source = &graph.modules[module];
            let binding = match value.classify() {
                ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_) => {
                    graph.resolve_type(module, value)
                }
                ast::ExprKind::StringLiteral(text) => {
                    // A quoted alias name is itself a type expression.
                    // Direct class references only count as union arms.
                    let name = text.value().to_str();
                    if ruff_python_stdlib::identifiers::is_identifier(name) {
                        source
                            .type_bindings
                            .get(name)
                            .or_else(|| source.bindings.get(name))
                            .copied()
                    } else if arm
                        && let Ok(parsed) = ruff_python_parser::parse_expression(name)
                        && parsed.expr().is_attribute_expr()
                    {
                        // Resolve qualified forward names in the alias's
                        // defining module, even through an import rename.
                        graph.resolve_type(module, parsed.expr())
                    } else {
                        continue;
                    }
                }
                ast::ExprKind::Tuple(items) => {
                    pending.extend(items.elts().iter().map(|item| (module, item, arm)));
                    continue;
                }
                ast::ExprKind::List(items) => {
                    pending.extend(items.elts().iter().map(|item| (module, item, false)));
                    continue;
                }
                ast::ExprKind::BinOp(op) if op.op() == ast::Operator::BitOr => {
                    pending.push((module, op.left(), true));
                    pending.push((module, op.right(), true));
                    continue;
                }
                ast::ExprKind::Subscript(sub) => {
                    if let Some(arms) = graph.record_application(module, sub) {
                        for arm in arms {
                            self.initialization_only.remove(&arm.record);
                            self.definitions.insert(arm.record);
                            pending.push((arm.module, arm.argument, true));
                        }
                        continue;
                    }
                    let arm = match graph.resolve_type(module, sub.value()) {
                        Some(Binding::Intrinsic(Intrinsic::Union)) => true,
                        Some(Binding::Intrinsic(
                            Intrinsic::Optional
                            | Intrinsic::Callable
                            | Intrinsic::Mapping
                            | Intrinsic::TYPING_MAPPING,
                        )) => false,
                        None if sub.value().as_name_expr().is_some_and(|n| {
                            matches!(
                                n.id(),
                                "list" | "dict" | "tuple" | "set" | "frozenset" | "type"
                            )
                        }) =>
                        {
                            false
                        }
                        _ => continue,
                    };
                    pending.push((module, sub.slice(), arm));
                    continue;
                }
                _ => continue,
            };
            match binding {
                Some(Binding::TypeAlias(origin, index))
                    if self.layout_aliases.insert((origin, index)) =>
                {
                    let owner = &graph.modules[origin];
                    if let Some(value) = owner.aliases[index].annotation_value(owner) {
                        pending.push((origin, value, false));
                    }
                }
                Some(Binding::Definition(id))
                    if arm
                        && !self.typed_dicts.contains(&id)
                        && graph.modules[id.module]
                            .parsed
                            .syntax()
                            .body()
                            .at(id.statement)
                            .is_class_def_stmt() =>
                {
                    self.initialization_only.remove(&id);
                    self.definitions.insert(id);
                }
                _ => {}
            }
        }
    }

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
            if let ast::StmtKind::ClassDef(c) = graph.modules[def.module]
                .parsed
                .syntax()
                .body()
                .at(def.statement)
                .classify()
                && let Some(args) = &c.arguments()
            {
                for arg in args.args() {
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

    fn reads_class_attribute(&self, owner: DefinitionId, name: &str) -> bool {
        self.class_attributes
            .get(&owner)
            .is_some_and(|names| names.contains(name))
    }

    pub(super) fn inherited_class_method(&self, owner: DefinitionId, name: &str) -> bool {
        self.instance_attributes.contains(name) || self.reads_class_attribute(owner, name)
    }
    pub(super) fn collect(graph: &SourceGraph) -> Self {
        Self::collect_with_methods(graph, &HashSet::new())
    }

    pub(super) fn collect_with_methods(
        graph: &SourceGraph,
        implicit_methods: &HashSet<MethodId>,
    ) -> Self {
        let mut found = Self {
            skipped: vec![Vec::new(); graph.modules.len()],
            ..Self::default()
        };
        let reads_overloads = std::cell::LazyCell::new(|| graph.observes_overloads());
        let mut instances = HashMap::new();
        let mut declarations = Vec::new();
        let mut registrations = HashMap::new();
        let mut tuples = indexmap::IndexMap::new();
        // A consumer can precede its imported module in graph order.
        // Classify inert declarations before visiting any annotations.
        for (module, source) in graph.modules.iter().enumerate() {
            let postponed = postponed_annotations(source);
            if postponed {
                found.postponed.insert(module);
                for (statement, node) in source.parsed.suite().iter().enumerate() {
                    if let ast::StmtKind::ClassDef(class) = node.classify()
                        && inert_typed_dict(graph, module, class, &found.typed_dicts)
                    {
                        found.typed_dicts.insert(DefinitionId { module, statement });
                    }
                }
            }
        }
        for (module, source) in graph.modules.iter().enumerate() {
            found
                .definitions
                .extend(source.path_probes.values().copied());
            let postponed = found.postponed.contains(&module);
            let mut plain_bases = HashSet::new();
            let mut deferred_end = 0;
            for (statement, node) in source.parsed.syntax().body().iter().enumerate() {
                if statement < deferred_end {
                    continue;
                }
                let id = DefinitionId { module, statement };
                if module != graph.entry
                    && let Some(group) = declarations::defer(graph, id)
                {
                    deferred_end = group.statements.end;
                    declarations.push(group);
                    continue;
                }
                match node.classify() {
                    // A run of ordinary overload dummies immediately replaced by
                    // an implementation has no observable registration when the
                    // linked program cannot read the overload registry.
                    ast::StmtKind::FunctionDef(_)
                        if source.overloads.contains(&statement)
                            && !*reads_overloads
                            && crate::classes::overwritten_overload(
                                graph,
                                module,
                                source.parsed.suite().slice(statement..),
                                false,
                            ) =>
                    {
                        found.unused_globals.insert(id);
                        found.skipped[module].push(node.range());
                    }
                    ast::StmtKind::FunctionDef(f) => {
                        if let Some(dispatcher) = dispatch_registration(graph, id, f) {
                            registrations.insert(dispatcher, id);
                        } else if source.function_binding(module, f).is_some()
                            || definition_effect(graph, module, f)
                        {
                            found.definitions.insert(id);
                        }
                    }
                    ast::StmtKind::ClassDef(c) => {
                        // These are safe to leave unrooted, but must never become
                        // ordinary bases or plain instances. A live use still pulls
                        // in the full declaration through References.
                        if found.typed_dicts.contains(&id) {
                            continue;
                        }
                        if crate::classes::inline_namedtuple(graph, module, c).is_some() {
                            continue;
                        }
                        if inert_check_metaclass(graph, module, c)
                            || inert_marker_subclass(graph, module, c)
                            || declarations::factory_method(graph, module, c).is_some()
                        {
                            continue;
                        }
                        // An arbitrary class body or decorator can execute at import time.
                        if class_effect(graph, module, c, &plain_bases, || *reads_overloads) {
                            if found.definitions.insert(id) && !source.bundled {
                                found.initialization_only.insert(id);
                            }
                        } else if c.decorator_list().is_empty()
                            && c.type_params().is_none()
                            && c.bases().iter().all(|base| {
                                matches!(graph.resolve(module, base),
                                Some(Binding::Definition(parent)) if plain_bases.contains(&parent))
                            })
                        {
                            // Every ancestor was already checked in source order.
                            plain_bases.insert(id);
                        }
                    }
                    ast::StmtKind::Try(_)
                        if matches!(
                            source.snapshots.get(&statement),
                            Some(super::ModuleSnapshot::Absent { .. })
                        ) => {}
                    // The only erased try statement is a verified declaration
                    // import. Its fallback has no reachable references.
                    ast::StmtKind::Try(guard)
                        if source.type_guards.binary_search(&statement).is_ok() =>
                    {
                        // ty sees both bindings in e.g. an import followed by
                        // a TypeVar fallback. The loader proved the import
                        // succeeds. Keep checking the import and all later uses.
                        found.skipped[module].extend(guard.handlers().iter().map(|h| h.range()));
                    }
                    // The runtime arm defines one inert class. Its conditional
                    // binding stays a RuntimeClass, so a live read still fails.
                    ast::StmtKind::If(branch)
                        if postponed
                            && graph.resolve(module, branch.test())
                                == Some(Binding::Intrinsic(Intrinsic::TypeChecking))
                            && matches!(branch.elif_else_clauses().as_array(), Some([other])
                                if other.test().is_none()
                                    && matches!(other.body().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::StmtKind::ClassDef(class)])
                                        if source.bindings.get(class.name().as_str())
                                            == Some(&Binding::RuntimeClass)
                                        && inert_typed_dict(graph, module, class, &found.typed_dicts))) =>
                    {
                        found.unused_globals.insert(id);
                        found.skipped[module].push(node.range());
                    }
                    _ if graph.imported_main_guard(module, node) => {}
                    ast::StmtKind::Assign(assign)
                        if let Some(input) = tuple_extension(graph, id, assign, &tuples) =>
                    {
                        tuples.insert(id, input);
                    }
                    ast::StmtKind::Assign(assign)
                        if let Some(class) = plain_instance(graph, id, assign, &plain_bases) =>
                    {
                        instances.insert(id, class);
                    }
                    _ if graph.erased_parameter(id) => {}
                    // The loader validates eager type alias expressions at the
                    // assignment. Their arguments do not instantiate classes.
                    ast::StmtKind::Assign(_)
                        if super::value_name(node).is_some_and(|name| {
                            matches!(source.bindings.get(name), Some(Binding::TypeAlias(..)))
                        }) => {}
                    _ => References {
                        graph,
                        module,
                        class: None,
                        private_owner: None,
                        found: &mut found,
                    }
                    .visit_stmt(node),
                }
            }
        }
        // An import alias has no expression node for the name visitor.
        for source in &graph.modules {
            for snapshot in source.snapshots.values() {
                if let super::ModuleSnapshot::ClassChoice(arms) = snapshot {
                    for &class in arms {
                        found.initialization_only.remove(&class);
                        found.definitions.insert(class);
                    }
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
                found.uses_with,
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
                let node = &source.parsed.syntax().body().at(id.statement);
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
                    class: node.is_class_def_stmt().then_some(id),
                    private_owner: node.as_class_def_stmt().map(|class| class.name().as_str()),
                    found: &mut found,
                };
                if let ast::StmtKind::ClassDef(class) = node.classify() {
                    let items = || {
                        class
                            .body()
                            .iter()
                            .filter(|item| !graph.type_only_class_item(id.module, *item))
                            .map(|item| graph.runtime_class_item(id.module, item))
                    };
                    if expanded.insert(id) {
                        if source.is_bundled(super::LOGGING_CLASSES)
                            && class.name().as_str() == "Handler"
                            && let Some(Binding::Definition(shutdown)) =
                                source.bindings.get("_shutdown_handler")
                        {
                            refs.found.definitions.insert(*shutdown);
                        }
                        if let Some(args) = &class.arguments() {
                            refs.visit_arguments(*args);
                        }
                        for decorator in class.decorator_list() {
                            refs.visit_decorator(decorator);
                        }
                        for field in items() {
                            if !matches!(field.classify(), ast::StmtKind::FunctionDef(_)) {
                                refs.visit_stmt(field);
                            }
                        }
                    }
                    // A property(get, set) declaration reads its local methods while
                    // constructing the descriptor, even when no method is explicitly called.
                    let mut accessors = HashSet::new();
                    let mut stream_factory = None;
                    for item in items() {
                        // An attribute miss can call a factory without spelling its
                        // name at the use site. Keep its actual body and imports.
                        if let ast::StmtKind::FunctionDef(method) = item.classify()
                            && method.name().as_str() == "__getattr__"
                            && !refs.found.initialization_only.contains(&id)
                            && refs
                                .found
                                .attributes
                                .iter()
                                .any(|n| crate::classes::stream_member(n))
                            && let Some(crate::classes::AttributeDelegate::Method(name)) =
                                crate::classes::attribute_delegate(graph, id.module, method)
                        {
                            stream_factory = Some(name);
                        }
                        // Binding a setter reads the preceding property, even when
                        // no later code reads the descriptor through an instance.
                        if let ast::StmtKind::FunctionDef(method) = item.classify()
                            && method.decorator_list().iter().any(|d| {
                                matches!(d.expression().classify(),
                                ast::ExprKind::Attribute(a) if a.attr().as_str() == "setter" &&
                                a.value().as_name_expr().is_some_and(|n| n.id() == method.name().id()))
                            })
                        {
                            accessors.insert(method.name().as_str());
                        }
                        if let ast::StmtKind::Assign(assign) = item.classify()
                            && let Some(operands) =
                                crate::classes::property_accessors(graph, id.module, assign.value())
                        {
                            accessors.extend(operands.iter().filter_map(|operand| {
                                operand.as_name_expr().map(|name| name.id())
                            }));
                        }
                    }
                    for item in items() {
                        if let ast::StmtKind::FunctionDef(method) = item.classify() {
                            let name = method.name().as_str();
                            let implicit = implicit_methods.contains(&(id.module, method.start()));
                            // Resolve state and replacement hooks from the actual
                            // receiver. A spelling used for one layout is not a
                            // reason to compile every unrelated implementation.
                            // Definition effects and class reads still take precedence.
                            let receiver_only = (source.is_python_source()
                                && crate::classes::direct_record_protocol(method))
                                || (!name.starts_with("__")
                                    && (literal_deprecation(graph, id.module, method)
                                        || (source.is_python_source()
                                            && direct_override(graph, id.module, method))));
                            if receiver_only {
                                refs.found.receiver_methods.insert(name.to_owned());
                            }
                            if implicit {
                                // Preserve inherited classmethod bindings without rooting
                                // unrelated methods that have the same name.
                                refs.found.instance_attributes.insert(name.to_owned());
                            }
                            let runtime_name =
                                crate::classes::private_field(class.name().as_str(), name);
                            // These protocols have implicit call sites in the supported language.
                            // An unsupported operator still fails when checking its expression.
                            let property = accessors.contains(name) || (refs.found.properties.contains(name)
                                && method.decorator_list().iter().any(|d|
                                    matches!(d.expression().classify(), ast::ExprKind::Name(n) if n.id() == "property")
                                    || matches!(d.expression().classify(), ast::ExprKind::Attribute(a) if a.attr().as_str() == "setter"
                                        && matches!(&a.value().classify(), ast::ExprKind::Name(n) if n.id() == name))
                                    || graph.resolve(id.module, d.expression()) == Some(Binding::Intrinsic(Intrinsic::CachedProperty))));
                            let assertion_helper = source.bundled
                                && source.name == "unittest"
                                && match class.name().as_str() {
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
                                        && class.name().as_str() == "_MainRunner"
                                        && matches!(name, "_start" | "_run" | "_finish")));
                            let mock_dispatch = source.bundled
                                && source.name == "unittest.mock"
                                && match class.name().as_str() {
                                    "Mock" => matches!(name, "_child" | "_record"),
                                    "_PatchFactory" => name == "_dictionary",
                                    "_DictionaryPatch" => matches!(name, "__enter__" | "_exit"),
                                    _ => false,
                                };
                            // Equality is an implicit call from a paired fixed key protocol.
                            if (property
                                || stream_factory.as_deref() == Some(name)
                                || (name == "__eq__" && !source.bundled && items().any(|item|
                                    matches!(item.classify(), ast::StmtKind::FunctionDef(f) if f.name().as_str() == "__hash__")))
                                || refs.found.reads_class_attribute(id, name)
                                // A skipped private override would expose the base method.
                                || runtime_name.as_ref().is_some_and(|key| refs.found.reads_class_attribute(id, key) || refs.found.attributes.contains(key.as_str()))
                                || unittest_method
                                || assertion_helper
                                || mock_dispatch
                                || (matches!(name, "__lt__" | "__gt__")
                                    && !refs.found.initialization_only.contains(&id)
                                    && is_dataclass(graph, id.module, class))
                                || (refs.found.uses_with
                                    && matches!(name, "__enter__" | "__exit__")
                                    && has_base(graph, id, |module, base| {
                                        crate::classes::context_base(graph, module, base)
                                    }))
                                || (source.closes_context(class.name().as_str())
                                    && matches!(name, "__enter__" | "close"))
                                || (refs.found.http_commands
                                    && (name.starts_with("do_") || name == "__getattr__")
                                    && graph.is_http_handler(id))
                                || (if name == "__repr__" && !implicit_methods.is_empty() {
                                    // Preserve the existing graph. When a newly discovered
                                    // formatter uses an f-string, its field types determine
                                    // any further repr methods during checked lowering.
                                    graph.includes_method(id.module, method)
                                } else {
                                    !receiver_only
                                        && !refs.found.initialization_only.contains(&id)
                                        && refs.found.attributes.contains(name)
                                })
                                || matches!(
                                    name,
                                    "__init__"
                                        | "__post_init__"
                                        | "__bool__"
                                        | "__fspath__"
                                        | "__iter__"
                                        | "__next__"
                                        | "__str__"
                                )
                                // A stored callable can be observed without invoking it.
                                // Typed calls request the concrete implementation via
                                // MissingMethod. Keep providers and special descriptors
                                // eager and retain all definition effects below.
                                || (name == "__call__"
                                    && (!source.is_python_source()
                                        || method.is_async()
                                        || !method.decorator_list().is_empty()
                                        || method.type_params().is_some()
                                        || !inert_defaults(method.parameters())))
                                // Mutable dataclasses with a user hash need
                                // the implementation when hash() selects it.
                                || (name == "__hash__" && !is_dataclass(graph, id.module, class))
                                // A class retained solely to run its definition
                                // cannot receive an implicit length or truth call.
                                || (matches!(name, "__mul__" | "__add__" | "__sub__")
                                    && class.body().iter().any(|statement| {
                                        matches!(statement.classify(), ast::StmtKind::Assign(a)
                                            if matches!(a.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(target)])
                                                if matches!(target.id(), "__rmul__" | "__radd__" | "__rsub__"))
                                            && matches!(&a.value().classify(), ast::ExprKind::Name(source) if source.id() == name))
                                    }))
                                || (name == "__len__" && !refs.found.initialization_only.contains(&id))
                                || (matches!(name, "__getitem__" | "__contains__")
                                    && has_base(graph, id, |module, base| {
                                        crate::classes::mapping_base(graph, module, base)
                                    }))
                                || (name == "__repr__" && exception_base(graph, id))
                                || implicit
                                || method_effect(graph, id.module, method))
                                && refs.found.methods.insert((id.module, method.start()))
                            {
                                refs.visit_stmt(item);
                            }
                        }
                    }
                } else if expanded.insert(id) {
                    if let Some(registration) = registrations.get(&id) {
                        refs.found.definitions.insert(*registration);
                    }
                    refs.visit_stmt(*node);
                }
            }
            // Reading a singleton retains its class, whose methods can in
            // turn read other singletons.
            for (value, class) in &instances {
                if found.value_reads.contains(value) {
                    found.definitions.insert(*class);
                }
            }
            // A read in a newly reached body can make a deferred class or
            // its metadata observable. Restore all its ordinary references.
            let pending = declarations.len();
            declarations.retain(|group| {
                if !group.observed(&found) {
                    return true;
                }
                References {
                    graph,
                    module: group.module,
                    class: None,
                    private_owner: None,
                    found: &mut found,
                }
                .visit_body(
                    graph.modules[group.module]
                        .parsed
                        .suite()
                        .slice(group.statements.clone()),
                );
                false
            });
            if pending == declarations.len()
                && before
                    == (
                        found.definitions.len(),
                        found.initialization_only.len(),
                        found.methods.len(),
                        found.attributes.len(),
                        found.properties.len(),
                        found.uses_with,
                        found.http_commands,
                        found.uses_logger,
                        found.instance_attributes.len(),
                    )
            {
                break;
            }
        }
        for group in declarations {
            let module = group.module;
            for statement in group.statements {
                found
                    .unused_globals
                    .insert(DefinitionId { module, statement });
                found.skipped[module]
                    .push(graph.modules[module].parsed.suite().at(statement).range());
            }
        }
        // An unused concatenation needn't keep its operands alive. Inputs
        // always precede their users, so one backwards pass is sufficient.
        for (id, input) in tuples.iter().rev() {
            if found.value_reads.contains(id) {
                found.value_reads.insert(*input);
            }
        }
        for (module, source) in graph.modules.iter().enumerate() {
            let skipped = &mut found.skipped[module];
            skipped.extend(graph.entry_profile.ranges(module));
            for (statement, node) in source.parsed.syntax().body().iter().enumerate() {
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
                    && (super::module_value(node).is_some_and(|v| {
                        inert_literal(v)
                            || tuples.contains_key(&id)
                            || inert_pattern(graph, module, v)
                            || inert_default_dict(graph, module, v)
                    }) || instances
                        .get(&id)
                        .is_some_and(|class| !found.definitions.contains(class)))
                    && (!matches!(node.classify(), ast::StmtKind::AnnAssign(a) if
                        !super::type_aliases::static_type(&graph.modules, module, a.annotation())))
                {
                    found.unused_globals.insert(id);
                    skipped.push(node.range());
                    continue;
                }
                match node.classify() {
                    ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
                        if !found.definitions.contains(&id) =>
                    {
                        skipped.push(node.range())
                    }
                    ast::StmtKind::ClassDef(class) => {
                        for node in class.body() {
                            let item = graph.runtime_class_item(module, node);
                            if let ast::StmtKind::FunctionDef(method) = item.classify()
                                && !found.methods.contains(&(module, method.start()))
                            {
                                skipped.push(item.range());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        found
    }
}

/// The earlier class declaration is inert. Also rule out user code during
/// construction and finalization before deferring the reference to the class.
fn plain_instance(
    graph: &SourceGraph,
    id: DefinitionId,
    assign: ast::StmtAssign<'_>,
    plain_bases: &HashSet<DefinitionId>,
) -> Option<DefinitionId> {
    let call = assign.value().as_call_expr()?;
    let name = call.func().as_name_expr()?;
    let source = &graph.modules[id.module];
    if id.module == graph.entry
        || !call.arguments().is_empty()
        || source.rebound_values.contains(&id.statement)
        || !matches!(assign.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(target)])
            if source.bindings.get(target.id()) == Some(&Binding::Value(id)))
    {
        return None;
    }
    let Binding::Definition(owner) = graph.resolve(id.module, call.func())? else {
        return None;
    };
    if !plain_bases.contains(&owner) {
        return None;
    }
    let class = source
        .parsed
        .suite()
        .at(owner.statement)
        .as_class_def_stmt()?;
    (class.name().id() == name.id()
        && class.arguments().is_none()
        && class.body().iter().all(|item| match item.classify() {
            ast::StmtKind::Pass(_) => true,
            ast::StmtKind::Expr(s) => s.value().is_string_literal_expr(),
            ast::StmtKind::FunctionDef(f) => {
                !matches!(f.name().as_str(), "__new__" | "__init__" | "__del__")
                    && f.decorator_list().is_empty()
            }
            _ => false,
        }))
    .then_some(owner)
}

/// Building these literals only allocates builtin storage. A dict or set still
/// hashes every key at import time: a nested list/dict/set there must not be elided.
pub(crate) fn inert_literal(expr: ast::Expr<'_>) -> bool {
    match expr.classify() {
        ast::ExprKind::Tuple(t) => t.elts().iter().all(inert_literal),
        ast::ExprKind::List(l) => l.elts().iter().all(inert_literal),
        ast::ExprKind::Set(s) => s.elts().iter().all(literal),
        ast::ExprKind::Dict(d) => d
            .items()
            .iter()
            .all(|i| i.key.is_some_and(literal) && inert_literal(i.value)),
        _ => literal(expr),
    }
}

fn builtin_descriptor(graph: &SourceGraph, module: ModuleId, expr: ast::Expr<'_>) -> bool {
    expr.as_name_expr().is_some_and(|name| {
        matches!(name.id(), "property" | "classmethod" | "staticmethod")
            && graph.reads_builtin(module, expr, name.id())
    })
}

impl SourceGraph {
    /// An import has no runtime global slot. Dropping its name is inert
    /// only if the binding existed, cannot be read again, and cannot escape
    /// via an importing module. Keep the original import and all its effects.
    pub(crate) fn private_import_end(&self, module: ModuleId, delete: ast::StmtDelete<'_>) -> bool {
        let Some([ast::ExprKind::Name(target)]) = delete
            .targets()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return false;
        };
        let source = &self.modules[module];
        let name = target.id();
        if source.is_package
            || name.starts_with("__")
            || !matches!(
                source.bindings.get(name),
                Some(Binding::Module(_) | Binding::IntrinsicModule(_))
            )
        {
            return false;
        }
        let suite = source.parsed.suite();
        let Some(end) = imre_ast::statement_at(suite, delete.start()) else {
            return false;
        };
        if !matches!(suite.at(end).classify(), ast::StmtKind::Delete(node) if node.range() == delete.range())
        {
            return false;
        }
        let mut imported = false;
        for (index, statement) in suite.iter().enumerate() {
            if index == end {
                continue;
            }
            let aliases = match statement.classify() {
                ast::StmtKind::Import(import) => import.names(),
                ast::StmtKind::ImportFrom(import) => import.names(),
                _ => Default::default(),
            };
            if let Some([alias]) = aliases.as_array()
                && (!alias.name().contains('.') || alias.asname().is_some())
                && alias.asname().unwrap_or_else(|| alias.name()).as_str() == name
            {
                if imported || index >= end {
                    return false;
                }
                imported = true;
                continue;
            }
            let one = suite.slice(index..=index);
            if crate::narrowing::assigned_names(one).contains(name) {
                return false;
            }
            // A plain eager RHS may use attributes of the module while
            // it is bound. Never rely on where a deferred body is written.
            let eager = imported
                && index < end
                && matches!(statement.classify(), ast::StmtKind::Assign(a)
                if !ast::helpers::any_over_expr(a.value(), |e| matches!(e.classify(),
                    ast::ExprKind::Lambda(_) | ast::ExprKind::Generator(_))));
            // dir(other_module) observes the other module. dir() and
            // namespace escapes must still keep the local binding visible.
            let mut foreign_dirs = HashSet::new();
            ast::helpers::any_over_body(one, |e| {
                if let ast::ExprKind::Call(call) = e.classify()
                    && let Some([target]) = call.arguments().args().as_array()
                    && call.arguments().keywords().is_empty()
                    && self.reads_builtin(module, call.func(), "dir")
                    && matches!(self.resolve(module, target), Some(Binding::Module(other)) if other != module)
                {
                    foreign_dirs.insert(call.func().range());
                }
                false
            });
            if ast::helpers::any_over_body(one, |e| {
                let ast::ExprKind::Name(n) = e.classify() else {
                    return false;
                };
                if foreign_dirs.contains(&n.range()) {
                    return false;
                }
                (n.id() == name && n.ctx() == ast::ExprContext::Del)
                    || matches!(
                        n.id(),
                        "globals" | "locals" | "vars" | "dir" | "eval" | "exec"
                    )
                    || (!eager
                        && n.id() == name
                        && n.ctx() == ast::ExprContext::Load
                        && self.name_lookup(module, e, name) != Some(super::NameLookup::Slot))
            }) {
                return false;
            }
        }
        if !imported {
            return false;
        }

        struct External<'a> {
            graph: &'a SourceGraph,
            id: ModuleId,
            owner: ModuleId,
            name: &'a str,
            observed: bool,
        }
        impl<'a> Visitor<'a> for External<'_> {
            fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
                if self.observed {
                    return;
                }
                if let ast::StmtKind::ImportFrom(from) = stmt.classify()
                    && from.module().as_deref().is_some_and(|path| {
                        let owner = &self.graph.modules[self.owner].name;
                        owner == path || owner.strip_suffix(path).is_some_and(|p| p.ends_with('.'))
                    })
                    && from
                        .names()
                        .iter()
                        .any(|a| a.name().as_str() == self.name || a.name().as_str() == "*")
                {
                    self.observed = true;
                    return;
                }
                walk_stmt(self, stmt.classify());
            }

            fn visit_expr(&mut self, expr: ast::Expr<'a>) {
                if self.observed {
                    return;
                }
                let owner = Some(Binding::Module(self.owner));
                if let ast::ExprKind::Attribute(a) = expr.classify()
                    && self.graph.resolve(self.id, a.value()) == owner
                {
                    self.observed = a.attr().as_str() == self.name
                        || a.attr().starts_with("__")
                        || a.ctx() != ast::ExprContext::Load;
                    return;
                }
                if matches!(
                    expr.classify(),
                    ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
                ) && self.graph.resolve(self.id, expr) == owner
                {
                    self.observed = true;
                    return;
                }
                walk_expr(self, expr.classify());
            }
        }
        self.modules.iter().enumerate().all(|(id, other)| {
            if id == module {
                return true;
            }
            let mut reads = External {
                graph: self,
                id,
                owner: module,
                name,
                observed: false,
            };
            reads.visit_body(other.parsed.suite());
            !reads.observed
        })
    }

    /// The sealed ABCMeta uses a normal namespace and consults its final
    /// attributes after all definitions have run. Both semantic origin and
    /// the source binding must agree before we rely on those semantics.
    pub(crate) fn abc_metaclass(
        &self,
        module: ModuleId,
        keywords: ast::NodeList<'_, ast::kind::Keyword>,
    ) -> bool {
        matches!(keywords.as_array(), Some([key])
            if key.arg().as_deref() == Some("metaclass")
                && self.resolve(module, key.value()) == Some(Binding::Intrinsic(Intrinsic::AbcMeta))
                && self.session.is_known_class(
                    module, key.value(), ty_python_semantic::types::KnownClass::ABCMeta))
    }

    /// Registration by an overload decorator can be observed by a different
    /// module even when the method itself has no reachable calls.
    pub(crate) fn observes_overloads(&self) -> bool {
        self.modules.iter().enumerate().any(|(id, source)| {
            ast::helpers::any_over_body(source.parsed.suite(), |expr| {
                matches!(
                    expr.classify(),
                    ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
                ) && matches!(
                    self.resolve(id, expr),
                    Some(Binding::Intrinsic(
                        Intrinsic::OverloadRegistry | Intrinsic::GetOverloads
                    ))
                )
            })
        })
    }

    pub(crate) fn fixed_branch_initializer<'a>(
        &self,
        module: ModuleId,
        statement: ast::Stmt<'a>,
    ) -> Option<ast::Expr<'a>> {
        let ast::StmtKind::If(guard) = statement.classify() else {
            return None;
        };
        super::branch_initializer(statement)?;
        if self.target_condition(module, guard.test())? {
            return super::module_value(guard.body().at(0));
        }
        for clause in guard.elif_else_clauses() {
            if let Some(test) = &clause.test()
                && !self.target_condition(module, *test)?
            {
                continue;
            }
            return super::module_value(clause.body().at(0));
        }
        None
    }

    /// A direct call can return its argument without constructing a callable.
    /// Defaults, additional parameters and rebinding all require a real value.
    pub(crate) fn identity_lambda(&self, id: DefinitionId) -> bool {
        let source = &self.modules[id.module];
        if !self.reachable_only() || source.rebound_values.contains(&id.statement) {
            return false;
        }
        let statement = &source.parsed.syntax().body().at(id.statement);
        let value = match statement.classify() {
            ast::StmtKind::Assign(_) => super::module_value(*statement),
            ast::StmtKind::If(_) => self.fixed_branch_initializer(id.module, *statement),
            _ => None,
        };
        let Some(ast::ExprKind::Lambda(lambda)) = value.map(|node| node.classify()) else {
            return false;
        };
        let Some(params) = lambda.parameters() else {
            return false;
        };
        let (Some(parameter), Some(name)) = (
            params.iter_positional_or_keyword().next(),
            lambda.body().as_name_expr(),
        ) else {
            return false;
        };
        params.len() == 1
            && parameter.default().is_none()
            && name.id() == parameter.name().as_str()
            && source
                .value_name_at(id)
                .is_some_and(|name| source.bindings.get(name) == Some(&Binding::Value(id)))
    }

    /// Resolve a constant read in its defining module without removing the
    /// eager import and its side effects. Callers still prove that the
    /// initializer is immutable and safe to reproduce at each call.
    pub(crate) fn captured_initializer(
        &self,
        module: ModuleId,
        expr: ast::Expr<'_>,
    ) -> Option<(ModuleId, ast::Expr<'_>)> {
        let Binding::Value(id) = self.resolve(module, expr)? else {
            return None;
        };
        let source = &self.modules[id.module];
        let value = if id.module == module {
            if self
                .session
                .needs_mutable_slot(module, expr.as_name_expr()?.id())
            {
                return None;
            }
            self.earlier_initializer(module, expr)?
        } else {
            let name = source.value_name_at(id)?;
            // The class body reads a global from the parent scope. It
            // doesn't have a local reaching definition for that import.
            let local = expr.as_name_expr()?.id();
            if self.name_lookup(module, expr, local) != Some(super::NameLookup::Global)
                || !self.earlier_from_import(module, local, name, expr)
                || source.bindings.get(name) != Some(&Binding::Value(id))
                || source.rebound_values.contains(&id.statement)
                || self.session.needs_mutable_slot(id.module, name)
            {
                return None;
            }
            super::module_value(source.parsed.suite().get(id.statement)?)?
        };
        Some((id.module, value))
    }

    pub(crate) fn captured_integer(
        &self,
        module: ModuleId,
        expr: ast::Expr<'_>,
    ) -> Option<crate::syntax::Expression> {
        let (_, value) = self.captured_initializer(module, expr)?;
        let ast::ExprKind::NumberLiteral(number) = value.classify() else {
            return None;
        };
        if !matches!(number.value(), ast::Number::Int(_)) {
            return None;
        }
        // The original range belongs to a different file. Keep errors on
        // the expression which supplied the default, never the other AST.
        let mut builder = ast::Builder::for_rewrite();
        let root = builder.add(ast::build::ExprNumberLiteral {
            range: expr.range(),
            value: number.value(),
        });
        Some(crate::syntax::Expression::finish(builder, root.into()))
    }

    /// Look up an earlier, unconditional module assignment that cannot be replaced.
    pub(crate) fn earlier_initializer(
        &self,
        module: ModuleId,
        expr: ast::Expr<'_>,
    ) -> Option<ast::Expr<'_>> {
        let name = expr.as_name_expr()?;
        if self.name_lookup(module, expr, name.id()) != Some(super::NameLookup::Global) {
            return None;
        }
        self.modules[module].earlier_initializer(module, expr)
    }
}

/// An earlier tuple plus a literal prefix or suffix cannot dispatch to user
/// code. Requiring a literal on one side also rules out exponential doubling.
fn tuple_extension(
    graph: &SourceGraph,
    id: DefinitionId,
    assign: ast::StmtAssign<'_>,
    tuples: &indexmap::IndexMap<DefinitionId, DefinitionId>,
) -> Option<DefinitionId> {
    let ast::ExprKind::BinOp(add) = assign.value().classify() else {
        return None;
    };
    let source = &graph.modules[id.module];
    if add.op() != ast::Operator::Add
        || id.module == graph.entry
        || source.rebound_values.contains(&id.statement)
        || !matches!(assign.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(target)])
            if source.bindings.get(target.id()) == Some(&Binding::Value(id)))
    {
        return None;
    }
    let (name, literal) = if add.left().is_name_expr() {
        (&add.left(), &add.right())
    } else {
        (&add.right(), &add.left())
    };
    if !literal.is_tuple_expr() || !inert_literal(*literal) {
        return None;
    }
    let prior = graph.earlier_initializer(id.module, *name)?;
    let Binding::Value(input) = graph.resolve(id.module, *name)? else {
        return None;
    };
    (tuples.contains_key(&input) || prior.is_tuple_expr() && inert_literal(prior)).then_some(input)
}

/// The constructor stores the factory without invoking it. A literal
/// initializer must still have hashable keys and effect-free values.
fn inert_default_dict(graph: &SourceGraph, module: ModuleId, value: ast::Expr<'_>) -> bool {
    let ast::ExprKind::Call(call) = value.classify() else {
        return false;
    };
    if graph.resolve(module, call.func()) != Some(Binding::Intrinsic(Intrinsic::DefaultDict))
        || !call.arguments().keywords().is_empty()
    {
        return false;
    }
    let factory = match call.arguments().args() {
        items0 if let Some([factory]) = items0.as_array() => factory,
        items0
            if let Some((factory, initial @ ast::ExprKind::Dict(_))) = items0
                .as_array()
                .map(|[node0, node1]| (node0, node1.classify()))
                && inert_literal(initial.view()) =>
        {
            factory
        }
        _ => return false,
    };
    match factory.classify() {
        ast::ExprKind::Lambda(_) => inert_default(factory),
        ast::ExprKind::Name(name) => {
            matches!(
                name.id(),
                "bool" | "int" | "str" | "list" | "dict" | "set" | "tuple"
            ) && graph.reads_builtin(module, factory, name.id())
        }
        _ => false,
    }
}

/// An unused pattern still has to be valid at import time. Only fold strings
/// from earlier unconditional bindings. Bound the work for repeated aliases.
fn inert_pattern(graph: &SourceGraph, module: ModuleId, value: ast::Expr<'_>) -> bool {
    fn string(
        graph: &SourceGraph,
        module: ModuleId,
        expr: ast::Expr<'_>,
        depth: u8,
    ) -> Option<String> {
        let depth = depth.checked_sub(1)?;
        match expr.classify() {
            ast::ExprKind::StringLiteral(s) => {
                crate::frontend::check_string(s, &graph.modules[module].source).ok()?;
                Some(s.value().to_str().to_owned())
            }
            ast::ExprKind::Name(_) => string(
                graph,
                module,
                graph.earlier_initializer(module, expr)?,
                depth,
            ),
            ast::ExprKind::BinOp(op) if op.op() == ast::Operator::Add => {
                let mut result = string(graph, module, op.left(), depth)?;
                result.push_str(&string(graph, module, op.right(), depth)?);
                Some(result)
            }
            _ => None,
        }
    }
    let ast::ExprKind::Call(call) = value.classify() else {
        return false;
    };
    if graph.resolve(module, call.func()) != Some(Binding::Intrinsic(Intrinsic::RegexCompile))
        || !call.arguments().keywords().is_empty()
    {
        return false;
    }
    let (pattern, flags) = match call.arguments().args() {
        items0 if let Some([pattern]) = items0.as_array() => (pattern, None),
        items0 if let Some([pattern, flags]) = items0.as_array() => (pattern, Some(flags)),
        _ => return false,
    };
    let mut verbose = false;
    let mut alphabet = imre_regex::Alphabet::Unicode;
    let mut pending = Vec::from_iter(flags);
    while let Some(flag) = pending.pop() {
        if let ast::ExprKind::BinOp(op) = flag.classify()
            && op.op() == ast::Operator::BitOr
        {
            pending.extend([&op.left(), &op.right()]);
            continue;
        }
        match graph.resolve(module, flag) {
            Some(Binding::Intrinsic(Intrinsic::RegexVerbose)) => verbose = true,
            Some(Binding::Intrinsic(Intrinsic::RegexIgnoreCase)) => {
                alphabet = imre_regex::Alphabet::UnicodeIgnoreCase
            }
            _ => return false,
        }
    }
    string(graph, module, pattern, 8)
        .is_some_and(|s| imre_regex::valid_unused_pattern(&s, verbose, alphabet))
}

/// A registration on a freshly created dispatcher can be dropped together
/// with it. Implicit registration evaluates annotations via get_type_hints.
fn dispatch_registration(
    graph: &SourceGraph,
    id: DefinitionId,
    func: ast::StmtFunctionDef<'_>,
) -> Option<DefinitionId> {
    let [decorator] = func.decorator_list().as_array()?;
    let attr = decorator.expression().as_attribute_expr()?;
    if attr.attr().as_str() != "register" || !attr.value().is_name_expr() {
        return None;
    }
    let Binding::Definition(owner) = graph.resolve(id.module, attr.value())? else {
        return None;
    };
    let source = &graph.modules[id.module];
    if owner.module != id.module
        || owner.statement + 1 != id.statement
        || source.function_binding(id.module, func).is_some()
        || !inert_defaults(func.parameters())
        || func.type_params().is_some()
    {
        return None;
    }
    let dispatch = source
        .parsed
        .syntax()
        .body()
        .at(owner.statement)
        .as_function_def_stmt()?;
    if !matches!(dispatch.decorator_list().as_array(), Some([d]) if
        graph.resolve(id.module, d.expression()) == Some(Binding::Intrinsic(Intrinsic::SingleDispatch)))
    {
        return None;
    }
    func.parameters().iter().next()?.annotation()?;
    func.parameters()
        .iter()
        .filter_map(|p| p.annotation())
        .chain(func.returns())
        .all(|a| {
            a.as_name_expr().is_some_and(|n| {
                matches!(
                    n.id(),
                    "int" | "str" | "bool" | "float" | "bytes" | "object"
                ) && !source.bindings.contains_key(n.id())
            })
        })
        .then_some(owner)
}

/// A default can read a name supplied by an earlier unconditional import.
/// It still runs if the definition is retained. Do not conflate a type-only
/// binding, a delayed import or a later global with the actual eager read.
fn imported_default(graph: &SourceGraph, module: ModuleId, default: ast::Expr<'_>) -> bool {
    let Some(name) = default.as_name_expr() else {
        return false;
    };
    if !matches!(graph.resolve(module, default), Some(Binding::Intrinsic(_))) {
        return false;
    }
    let source = &graph.modules[module];
    source.parsed.suite().iter().take_while(|s| s.end() <= default.start()).any(|s|
        matches!(s.classify(), ast::StmtKind::ImportFrom(import) if !import.is_lazy()
            && import.names().iter().any(|a| a.asname().as_ref().unwrap_or(&a.name()).as_str() == name.id()
                && graph.session.has_binding_at(module, default, a.range(), &source.parsed))))
}

/// A plain @override method is still an ordinary instance method.
/// A same-named call on another class does not use its body. Definition
/// effects and explicit descriptor reads are handled separately above.
fn direct_override(
    graph: &SourceGraph,
    module: ModuleId,
    method: ast::StmtFunctionDef<'_>,
) -> bool {
    !method.is_async()
        && method.type_params().is_none()
        && !(!method.parameters().any_positional_only()
            && method
                .parameters()
                .iter_positional_or_keyword()
                .next()
                .is_none())
        && matches!(method.decorator_list().as_array(), Some([d])
            if graph.resolve(module, d.expression()) == Some(Binding::Intrinsic(Intrinsic::Override)))
}

fn literal_deprecation(
    graph: &SourceGraph,
    module: ModuleId,
    func: ast::StmtFunctionDef<'_>,
) -> bool {
    !func.is_async()
        && func.type_params().is_none()
        && matches!(func.decorator_list().as_array(), Some([d])
            if matches!(d.expression().classify(), ast::ExprKind::Call(c)
                if c.arguments().keywords().is_empty()
                    && matches!(c.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::StringLiteral(_)]))
                    && graph.resolve(module, c.func()) == Some(Binding::Intrinsic(Intrinsic::Declaration("warnings.deprecated")))))
}

fn definition_effect(
    graph: &SourceGraph,
    module: ModuleId,
    func: ast::StmtFunctionDef<'_>,
) -> bool {
    if !imre_ast::parameter_defaults(func.parameters()).all(|default| {
        // The initializer still runs. Looking up its result again when
        // creating an unused function cannot execute user code.
        inert_default(default)
            || graph.earlier_initializer(module, default).is_some()
            || imported_default(graph, module, default)
    }) {
        return true;
    }
    if !func.decorator_list().is_empty()
        && func
            .decorator_list()
            .iter()
            .all(|d| graph.identity_decorator(module, d))
    {
        return false;
    }
    // Decorators apply from the inside out. A descriptor can wrap a function
    // decorator, but e.g. @abstractmethod over @classmethod raises immediately.
    let decorator = match func.decorator_list() {
        items0 if let Some([]) = items0.as_array() => return false,
        items0
            if let Some([one]) = items0.as_array()
                && builtin_descriptor(graph, module, one.expression()) =>
        {
            return false;
        }
        items0 if let Some([one]) = items0.as_array() => one,
        // typing.override sets metadata on the fresh builtin descriptor.
        // Reading that descriptor still roots the definition. An arbitrary
        // decorator or a call in either position may have other effects.
        items0
            if let Some([outer, inner]) = items0.as_array()
                && builtin_descriptor(graph, module, inner.expression())
                && matches!(
                    outer.expression().classify(),
                    ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
                )
                && graph.resolve(module, outer.expression())
                    == Some(Binding::Intrinsic(Intrinsic::Override))
                && !func.is_async()
                && func.type_params().is_none() =>
        {
            return false;
        }
        items0
            if let Some([outer, inner]) = items0.as_array()
                && builtin_descriptor(graph, module, outer.expression()) =>
        {
            inner
        }
        _ => return true,
    };
    let expr = decorator.expression();
    let callee = expr.as_call_expr().map_or(expr, |call| call.func());
    let binding = graph.resolve(module, callee);
    // The standard factories below only change the decorated function
    // (or wrap it). A read still roots the real definition, including any
    // warning it might emit on invocation. Validate the entire application
    // here, with no stacking, user option evaluation or dynamic messages.
    if func.decorator_list().len() == 1 && !func.is_async() && func.type_params().is_none() {
        match (binding, expr.classify()) {
            _ if literal_deprecation(graph, module, func) => return false,
            (
                Some(Binding::Intrinsic(Intrinsic::Override)),
                ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_),
            ) => return false,
            _ => {}
        }
    }
    if let ast::ExprKind::Call(call) = expr.classify() {
        // Recognizing the factory alone says nothing about evaluation of its
        // arguments or whether it accepts them. Share the native option checks.
        return binding != Some(Binding::Intrinsic(Intrinsic::LruCache))
            || crate::frontend::function_caches::configuration(graph, module, call).is_err();
    }
    !matches!(
        binding,
        Some(Binding::Intrinsic(
            Intrinsic::AbstractMethod
                | Intrinsic::SingleDispatch
                | Intrinsic::ContextManager
                | Intrinsic::CachedProperty
                | Intrinsic::FunctionCache
                | Intrinsic::LruCache
        ))
    )
}

/// Creating a lambda does not execute its body, but its own parameter defaults
/// still run immediately, even on a function that is never called.
pub(crate) fn inert_defaults(parameters: ast::Parameters<'_>) -> bool {
    imre_ast::parameter_defaults(parameters).all(inert_default)
}

fn inert_default(default: ast::Expr<'_>) -> bool {
    match default.classify() {
        ast::ExprKind::Lambda(lambda) => lambda.parameters().is_none_or(inert_defaults),
        _ => literal(default),
    }
}

/// A bare dataclass with ordinary marker bases can create its fields without
/// running user code. Check positional default order: the decorator itself
/// raises when a later required positional field follows an optional one.
fn simple_dataclass(
    graph: &SourceGraph,
    module: ModuleId,
    class: ast::StmtClassDef<'_>,
    base: Option<ast::StmtClassDef<'_>>,
) -> bool {
    if !matches!(class.decorator_list().as_array(), Some([d]) if graph.resolve(module, d.expression()) == Some(Binding::Intrinsic(Intrinsic::Dataclass)))
    {
        return false;
    }
    let mut inherited_names = HashSet::new();
    if let Some(base) = base {
        for stmt in base.body() {
            match stmt.classify() {
                ast::StmtKind::Pass(_) => {}
                ast::StmtKind::Expr(expr)
                    if matches!(expr.value().classify(), ast::ExprKind::StringLiteral(_)) => {}
                ast::StmtKind::FunctionDef(f) => {
                    inherited_names.insert(f.name().as_str());
                }
                _ => return false,
            }
        }
    }
    let mut had_default = false;
    let mut names = HashSet::new();
    for stmt in class.body() {
        match stmt.classify() {
            ast::StmtKind::FunctionDef(f) => {
                if !names.insert(f.name().as_str()) {
                    return false;
                }
            }
            ast::StmtKind::Assign(_) => return false,
            _ => {}
        }
        if let ast::StmtKind::AnnAssign(field) = stmt.classify() {
            let ast::ExprKind::Name(name) = field.target().classify() else {
                return false;
            };
            if !names.insert(name.id())
                || inherited_names.contains(name.id())
                || crate::classes::inherited_dataclass_default(name.id(), field)
                || !field.simple()
            {
                return false;
            }
            let has_default = match field.value() {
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
    // Dataclass reads the finished class namespace. Even a later class
    // binding can shadow a builtin or imported type in a field annotation.
    class.body().iter().all(|stmt| match stmt.classify() {
        ast::StmtKind::AnnAssign(field) => {
            !ast::helpers::any_over_expr(field.annotation(), |expr| {
                expr.as_name_expr().is_some_and(|n| names.contains(n.id()))
            }) && inert_annotation(graph, module, field.annotation())
        }
        _ => true,
    })
}

/// Dataclass construction reads field annotations. Even subscripting a
/// user-defined type can call Python code via __class_getitem__.
fn inert_annotation(graph: &SourceGraph, module: ModuleId, expr: ast::Expr<'_>) -> bool {
    let builtin = |ty: ast::Expr<'_>| {
        ty.as_name_expr()
            .is_some_and(|n| graph.reads_builtin(module, ty, n.id()))
            && super::type_aliases::static_type(&graph.modules, module, ty)
    };
    match expr.classify() {
        // Dataclasses interpret quoted markers such as "dataclasses.KW_ONLY".
        // A plain forward reference or static type alias cannot supply one.
        ast::ExprKind::StringLiteral(s) => {
            let name = s.value().to_str();
            ruff_python_stdlib::identifiers::is_identifier(name)
                && matches!(
                    graph.modules[module].bindings.get(name),
                    None | Some(Binding::TypeAlias(..))
                )
        }
        ast::ExprKind::BinOp(op) if op.op() == ast::Operator::BitOr => {
            builtin(op.left()) && (builtin(op.right()) || op.right().is_none_literal_expr())
        }
        _ => super::type_aliases::static_type(&graph.modules, module, expr),
    }
}

/// These two flags only change generated method metadata. A default, a factory,
/// or a more general expression still requires checking the whole declaration.
fn empty_field(
    graph: &SourceGraph,
    module: ModuleId,
    expr: ast::Expr<'_>,
    shadowed: &HashSet<&str>,
) -> bool {
    let ast::ExprKind::Call(call) = expr.classify() else {
        return false;
    };
    let root = match call.func().classify() {
        ast::ExprKind::Name(n) => Some(n.id()),
        ast::ExprKind::Attribute(a) => a.value().as_name_expr().map(|n| n.id()),
        _ => None,
    };
    let mut options = HashSet::new();
    root.is_some_and(|name| !shadowed.contains(name))
        && graph.resolve(module, call.func())
            == Some(Binding::Intrinsic(Intrinsic::DATACLASS_FIELD))
        && call.arguments().args().is_empty()
        && call.arguments().keywords().iter().all(|kw| {
            kw.arg().as_ref().is_some_and(|arg| {
                matches!(arg.as_str(), "repr" | "compare") && options.insert(arg.as_str())
            }) && matches!(kw.value().classify(), ast::ExprKind::BooleanLiteral(_))
        })
}

fn is_dataclass(graph: &SourceGraph, module: ModuleId, class: ast::StmtClassDef<'_>) -> bool {
    class.decorator_list().iter().any(|d| {
        let expr = if let ast::ExprKind::Call(call) = d.expression().classify() {
            &call.func()
        } else {
            &d.expression()
        };
        graph.resolve(module, *expr) == Some(Binding::Intrinsic(Intrinsic::Dataclass))
    })
}

fn method_effect(graph: &SourceGraph, module: ModuleId, method: ast::StmtFunctionDef<'_>) -> bool {
    // type.__new__ consumes these namespace entries even on unused classes.
    // Subclass creation can also invoke a hook without any explicit reference.
    matches!(
        method.name().as_str(),
        "__slots__" | "__qualname__" | "__classcell__" | "__classdictcell__" | "__init_subclass__"
    ) || definition_effect(graph, module, method)
}

fn empty_class_item(stmt: ast::Stmt<'_>) -> bool {
    matches!(stmt.classify(), ast::StmtKind::Pass(_))
        || matches!(stmt.classify(), ast::StmtKind::Expr(s) if matches!(&s.value().classify(), ast::ExprKind::StringLiteral(_)))
}

fn postponed_annotations(source: &super::SourceModule) -> bool {
    source.parsed.suite().iter().any(|stmt| {
        matches!(stmt.classify(), ast::StmtKind::ImportFrom(import) if import.level() == 0
            && import.module().as_ref().is_some_and(|m| m.as_str() == "__future__")
            && import.names().iter().any(|n| n.name().as_str() == "annotations"))
    })
}

impl SourceGraph {
    /// An annotation can use an inert, direct TypedDict without materializing
    /// its Python class. An executed reference still requires that class.
    pub(crate) fn dictionary_declaration(&self, id: DefinitionId) -> Option<ast::StmtClassDef<'_>> {
        let source = &self.modules[id.module];
        let class = source
            .parsed
            .suite()
            .get(id.statement)?
            .as_class_def_stmt()?;
        let [base] = class.arguments().as_ref()?.args().as_array()?;
        if self.resolve(id.module, base)
            != Some(Binding::Intrinsic(Intrinsic::Declaration(
                "typing.TypedDict",
            )))
            || self
                .reachable
                .as_deref()
                .is_some_and(|r| r.definitions.contains(&id))
            || !postponed_annotations(source)
            || !inert_typed_dict(self, id.module, class, &HashSet::new())
        {
            return None;
        }
        Some(class)
    }
}

/// With postponed annotations a TypedDict field contributes only its
/// string annotation. Keep inert declarations separate from ordinary
/// classes. A live use, including a dynamic base, still roots the class.
fn inert_typed_dict(
    graph: &SourceGraph,
    module: ModuleId,
    class: ast::StmtClassDef<'_>,
    earlier: &HashSet<DefinitionId>,
) -> bool {
    let Some(args) = &class.arguments() else {
        return false;
    };
    let Some([base]) = args.args().as_array() else {
        return false;
    };
    let total = matches!(args.keywords().as_array(), Some([kw])
        if kw.arg().as_deref() == Some("total")
        && kw.value().is_boolean_literal_expr());
    if !class.decorator_list().is_empty()
        || class.type_params().is_some()
        || (!args.keywords().is_empty() && !total)
    {
        return false;
    }
    match graph.resolve(module, base) {
        Some(Binding::Intrinsic(Intrinsic::Declaration("typing.TypedDict"))) => {}
        Some(Binding::Definition(id))
            if earlier.contains(&id) && earlier_class(graph, module, base, class).is_some() => {}
        _ => return false,
    }
    let mut names = HashSet::new();
    class.body().iter().all(|stmt| {
        empty_class_item(stmt)
            || matches!(stmt.classify(), ast::StmtKind::AnnAssign(a) if a.simple() && a.value().is_none()
                && matches!(&a.target().classify(), ast::ExprKind::Name(n)
                    if !n.id().starts_with("__") && names.insert(n.id())))
    })
}

/// Creating a direct subclass of type does not invoke its instance or
/// subclass checks. Exclude all hooks that could change class construction.
fn inert_check_metaclass(graph: &SourceGraph, module: ModuleId, c: ast::StmtClassDef<'_>) -> bool {
    c.decorator_list().is_empty()
        && c.type_params().is_none()
        && c.arguments().as_ref().is_some_and(|args| {
            args.keywords().is_empty()
                && matches!(args.args().as_array(), Some([base])
                    if graph.reads_builtin(module, base, "type")
                    && graph.session.is_known_class(module, base, ty_python_semantic::types::KnownClass::Type))
        })
        && c.body().iter().all(|stmt| {
            empty_class_item(stmt)
                || matches!(stmt.classify(), ast::StmtKind::FunctionDef(f)
                    if matches!(f.name().as_str(), "__instancecheck__" | "__subclasscheck__")
                    && f.decorator_list().is_empty() && f.type_params().is_none()
                    && inert_defaults(f.parameters()))
        })
}

/// Prove a marker's class construction is inert, independently of
/// effects of constructing its bases. Those keep their own initialization
/// roots. Only walk earlier local declarations, never arbitrary expressions.
fn inert_marker_subclass(graph: &SourceGraph, module: ModuleId, c: ast::StmtClassDef<'_>) -> bool {
    let Some(args) = &c.arguments() else {
        return false;
    };
    let Some([kw]) = args.keywords().as_array() else {
        return false;
    };
    if kw.arg().as_deref() != Some("metaclass")
        || !c.decorator_list().is_empty()
        || c.type_params().is_some()
        || !earlier_class(graph, module, kw.value(), c)
            .is_some_and(|meta| inert_check_metaclass(graph, module, meta))
    {
        return false;
    }
    match args.args() {
        items0 if let Some([base]) = items0.as_array() => {
            c.body().iter().all(empty_class_item) && plain_lineage(graph, module, c, base, false)
        }
        // Defining a constructor does not call it. Only defaults run here.
        items0 if let Some([]) = items0.as_array() => c.body().iter().all(|stmt| {
            empty_class_item(stmt)
                || matches!(stmt.classify(), ast::StmtKind::FunctionDef(f)
                if f.name().as_str() == "__new__" && f.type_params().is_none()
                    && f.decorator_list().is_empty() && !definition_effect(graph, module, f))
        }),
        _ => false,
    }
}

fn earlier_class<'a>(
    graph: &'a SourceGraph,
    module: ModuleId,
    expr: ast::Expr<'_>,
    child: ast::StmtClassDef<'_>,
) -> Option<ast::StmtClassDef<'a>> {
    let name = expr.as_name_expr()?;
    let Binding::Definition(id) = graph.resolve(module, expr)? else {
        return None;
    };
    if id.module != module {
        return None;
    }
    let parent = graph.modules[module]
        .parsed
        .syntax()
        .body()
        .at(id.statement)
        .as_class_def_stmt()?;
    (parent.name().id() == name.id() && parent.start() < child.start()).then_some(parent)
}

/// An ordinary class namespace cannot expose overwritten overload dummies
/// through a custom metaclass or an inherited class construction hook.
pub(crate) fn plain_class_namespace(
    graph: &SourceGraph,
    module: ModuleId,
    c: ast::StmtClassDef<'_>,
) -> bool {
    if c.type_params().is_some() {
        return false;
    }
    // Generic ancestry has already been checked for metaclasses, custom
    // subscriptions and construction hooks. Exclude an ordinary second base.
    if graph.generic_marker(module, c).is_some()
        || matches!(graph.applied_generic_bases(module, c), Some((_, None)))
    {
        return true;
    }
    let Some(args) = &c.arguments() else {
        return true;
    };
    (args.keywords().is_empty() || graph.abc_metaclass(module, args.keywords()))
        && match args.args() {
            items0 if let Some([]) = items0.as_array() => true,
            items0 if let Some([base]) = items0.as_array() => {
                plain_lineage(graph, module, c, base, true)
            }
            _ => false,
        }
}

fn plain_lineage(
    graph: &SourceGraph,
    module: ModuleId,
    c: ast::StmtClassDef<'_>,
    base: ast::Expr<'_>,
    overload_namespace: bool,
) -> bool {
    // ABCMeta inspects the final namespace, after the concrete method
    // replaces its overloads. A separate explicit metaclass could conflict
    // with ABCMeta, so never use this exception for a marker subclass.
    let abc = |base: ast::Expr<'_>| {
        overload_namespace
            && graph.resolve(module, base) == Some(Binding::Intrinsic(Intrinsic::Abc))
    };
    if abc(base) {
        return true;
    }
    let mut next = earlier_class(graph, module, base, c);
    while let Some(parent) = next {
        if !parent.decorator_list().is_empty()
            || parent.type_params().is_some()
            || !parent.body().iter().all(|stmt| match stmt.classify() {
                ast::StmtKind::FunctionDef(f) => f.name().as_str() != "__init_subclass__",
                // This proves only that the final class namespace hides
                // overload dummies. Do not widen the class effect check.
                ast::StmtKind::Assign(a)
                    if overload_namespace && crate::classes::literal_class_metadata(a) =>
                {
                    true
                }
                ast::StmtKind::Assign(a) => a
                    .targets()
                    .iter()
                    .all(|t| t.as_name_expr().is_some_and(|n| !n.id().starts_with("__"))),
                ast::StmtKind::AnnAssign(a) => a
                    .target()
                    .as_name_expr()
                    .is_some_and(|n| !n.id().starts_with("__")),
                _ => empty_class_item(stmt),
            })
        {
            return false;
        }
        let Some(args) = &parent.arguments() else {
            return true;
        };
        if !(args.keywords().is_empty()
            || (overload_namespace && graph.abc_metaclass(module, args.keywords())))
        {
            return false;
        }
        match args.args() {
            items0 if let Some([]) = items0.as_array() => return true,
            items0
                if let Some([base]) = items0.as_array()
                    && abc(base) =>
            {
                return true;
            }
            items0 if let Some([base]) = items0.as_array() => {
                next = earlier_class(graph, module, base, parent)
            }
            _ => return false,
        }
    }
    false
}

fn class_effect(
    graph: &SourceGraph,
    module: ModuleId,
    class: ast::StmtClassDef<'_>,
    plain_bases: &HashSet<DefinitionId>,
    reads_overloads: impl Fn() -> bool,
) -> bool {
    // Only prune a single ordinary base known to exist at class creation.
    // Keywords, dynamic bases and multiple inheritance need full validation.
    let mut parent = None;
    if let Some(args) = &class.arguments() {
        if !args.keywords().is_empty() || args.args().len() > 1 {
            return true;
        }
        if let Some(base) = args.args().first()
            && !graph.session.builtin_object_base(module, base)
        {
            // NamedTuple normally evaluates the field types at class creation.
            // With postponed annotations only the field names need validation.
            if graph.resolve(module, base) == Some(Binding::Intrinsic(Intrinsic::TypedNamedTuple))
                && class.decorator_list().is_empty()
                && class.type_params().is_none()
                && graph.modules[module].parsed.suite().iter().any(|stmt| {
                    matches!(stmt.classify(), ast::StmtKind::ImportFrom(import) if import.level() == 0
                        && import.module().as_ref().is_some_and(|m| m.as_str() == "__future__")
                        && import.names().iter().any(|n| n.name().as_str() == "annotations"))
                })
            {
                let mut names = HashSet::new();
                return !class.body().iter().all(|stmt| {
                    matches!(stmt.classify(), ast::StmtKind::AnnAssign(a) if a.simple() && a.value().is_none()
                        && matches!(&a.target().classify(), ast::ExprKind::Name(n) if !n.id().starts_with('_') && names.insert(n.id())))
                });
            }
            // IntEnum consumes each assignment at class creation. Restrict
            // elision to distinct ordinary member names and integer literals.
            if graph.resolve(module, base) == Some(Binding::Intrinsic(Intrinsic::IntEnum))
                && class.decorator_list().is_empty()
                && class.type_params().is_none()
            {
                let mut names = HashSet::new();
                return !class.body().iter().all(|stmt| {
                    matches!(stmt.classify(), ast::StmtKind::Assign(a)
                        if matches!(a.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)])
                            if !n.id().starts_with('_') && n.id() != "mro" && names.insert(n.id()))
                        && matches!(&a.value().classify(), ast::ExprKind::NumberLiteral(lit)
                            if matches!(lit.value(), ast::Number::Int(_))))
                });
            }
            let Some(Binding::Definition(id)) = graph.resolve(module, base) else {
                return true;
            };
            let ast::StmtKind::ClassDef(parent_class) = graph.modules[id.module]
                .parsed
                .syntax()
                .body()
                .at(id.statement)
                .classify()
            else {
                return true;
            };
            // A base's class data can require its own initialization without
            // making subclass creation observable. Check the complete local
            // ancestry for construction hooks before dropping the child.
            if (parent_class.arguments().is_some()
                && (!class.decorator_list().is_empty()
                    || (!plain_bases.contains(&id)
                        && !plain_lineage(graph, module, class, base, false))))
                || !parent_class.decorator_list().is_empty()
                || (id.module == module && parent_class.start() >= class.start())
            {
                return true;
            }
            parent = Some(parent_class);
        }
    }
    let decorated = !class.decorator_list().is_empty();
    let plain_name = |e: ast::Expr<'_>| e.as_name_expr().is_some_and(|n| !n.id().starts_with("__"));
    (decorated && !simple_dataclass(graph, module, class, parent))
        || class
            .body()
            .iter()
            .any(|s| match graph.runtime_class_item(module, s).classify() {
                ast::StmtKind::Pass(_) => false,
                ast::StmtKind::Expr(s) => !matches!(s.value().classify(), ast::ExprKind::StringLiteral(_)),
                ast::StmtKind::Assign(s) => {
                    !(s.targets().iter().all(plain_name) && (literal(s.value()) || inert_pattern(graph, module, s.value()))
                        || crate::classes::inert_slots(class, s))
                }
                // simple_dataclass already checked all field defaults.
                ast::StmtKind::AnnAssign(s) => {
                    !plain_name(s.target())
                        || (!decorated && s.value().is_some_and(|v| !literal(v)))
                }
                ast::StmtKind::FunctionDef(f)
                    if !decorated && !f.name().starts_with("__")
                        && matches!(f.decorator_list().as_array(), Some([d]) if
                            graph.resolve(module, d.expression()) == Some(Binding::Intrinsic(Intrinsic::Overload)))
                        && inert_defaults(f.parameters())
                        && !reads_overloads() => false,
                ast::StmtKind::FunctionDef(f) => method_effect(graph, module, f),
                ast::StmtKind::If(branch) => !inert_platform_methods(graph, module, branch),
                _ => true,
            })
}

/// An unused class can choose methods using sys.platform without running either
/// method body. Keep the class whenever the guard or a definition can run user code.
fn inert_platform_methods(graph: &SourceGraph, module: ModuleId, branch: ast::StmtIf<'_>) -> bool {
    let ast::ExprKind::Compare(test) = branch.test().classify() else {
        return false;
    };
    let Some(
        [
            ast::ExprKind::Attribute(attr),
            ast::ExprKind::StringLiteral(_),
        ],
    ) = test
        .operands()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let methods_only = |body: ast::Suite<'_>| {
        body.iter().all(|stmt| {
            matches!(stmt.classify(), ast::StmtKind::FunctionDef(f)
                if f.decorator_list().is_empty() && !method_effect(graph, module, f))
        })
    };
    matches!(
        test.ops().as_array(),
        Some([ast::CmpOp::Eq | ast::CmpOp::NotEq])
    ) && attr.attr().as_str() == "platform"
        && matches!(attr.value().classify(), ast::ExprKind::Name(_))
        && graph.resolve(module, test.operands().at(0))
            == Some(Binding::Intrinsic(Intrinsic::SysPlatform))
        && graph.session.is_stdlib_module(module, attr.value(), "sys")
        && methods_only(branch.body())
        && branch
            .elif_else_clauses()
            .iter()
            .all(|clause| clause.test().is_none() && methods_only(clause.body()))
}

/// Rich exception display overrides are reachable through base-class catches.
pub(crate) fn exception_base(graph: &SourceGraph, id: DefinitionId) -> bool {
    has_base(graph, id, |module, base| {
        graph.resolve(module, base).is_none()
            && base
                .as_name_expr()
                .and_then(|n| crate::frontend::exception_kind(n.id()))
                .is_some()
    })
}

/// The HTTP dispatcher constructs a method name from a fixed prefix and the request command.
pub(crate) fn http_command_key(key: ast::Expr<'_>) -> bool {
    matches!(key.classify(), ast::ExprKind::BinOp(add) if add.op() == ast::Operator::Add &&
        matches!(&add.left().classify(), ast::ExprKind::StringLiteral(lit) if lit.value().to_str() == "do_"))
}

impl SourceGraph {
    pub(crate) fn is_http_handler(&self, class: DefinitionId) -> bool {
        let is_base = |id: DefinitionId| {
            let module = &self.modules[id.module];
            module.is_bundled("http.server")
                && matches!(module.parsed.syntax().body().at(id.statement).classify(),
                ast::StmtKind::ClassDef(c) if c.name().as_str() == "BaseHTTPRequestHandler")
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
    matches: impl Fn(ModuleId, ast::Expr<'_>) -> bool,
) -> bool {
    let mut pending = vec![id];
    let mut seen = HashSet::new();
    while let Some(def) = pending.pop() {
        if !seen.insert(def) {
            continue;
        }
        let ast::StmtKind::ClassDef(c) = graph.modules[def.module]
            .parsed
            .syntax()
            .body()
            .at(def.statement)
            .classify()
        else {
            continue;
        };
        let Some(args) = &c.arguments() else {
            continue;
        };
        for base in args.args() {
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
    fn class_data_mixin_retains_the_kind_of_an_unused_static_helper() {
        let source = r#"
from collections import defaultdict
from typing import ClassVar

class Source:
    def __init__(self, n: int) -> None:
        self.offset = n

class Cache:
    entries: ClassVar[dict[tuple[int, str], tuple[int, ...]]] = defaultdict(tuple)

    @staticmethod
    def key(n: int) -> tuple[int, str]:
        return n, "source"

class Reader(Source, Cache):
    pass

print(Reader(1).offset)
"#;
        reachable(source).unwrap();
        let other = source.replace("@staticmethod", "@classmethod");
        assert!(reachable(&other).is_err());
    }

    #[test]
    fn a_freezer_guard_requires_the_resolved_sys_module_and_literal_default() {
        let source = r#"
import sys as host

def other() -> None:
    print(globals())

def run() -> None:
    if getattr(host, "frozen", False):
        other()
    print(getattr(host, "frozen", True))

run()
"#;
        reachable(source).unwrap();
        for live in [
            source.replace("False", "True"),
            source.replace("False", "bool(0)"),
            source.replace("def run()", "def run(host)"),
            source.replace("def run()", "def run(getattr)"),
            source.replace("frozen", "not_frozen"),
        ] {
            let graph = super::SourceGraph::single_with_mode(&live, true).unwrap();
            let other = super::DefinitionId {
                module: graph.entry,
                statement: 1,
            };
            assert!(graph.includes(other), "pruned {live}");
        }
    }

    #[test]
    fn target_attributes_require_proof_of_both_owner_and_platform() {
        let source = r#"
import sys as runtime

def other() -> None:
    print(globals())

def run() -> None:
    if hasattr(runtime, "getandroidapilevel"):
        other()

run()
"#;
        let retained = |source: &str, target| {
            let graph = super::SourceGraph::single_for_target(source, true, Some(target)).unwrap();
            graph.includes(super::DefinitionId {
                module: graph.entry,
                statement: 1,
            })
        };
        assert!(!retained(source, "linux"));
        assert!(retained(source, "android"));
        assert!(retained(source, "unknown"));
        let windows = source.replace("getandroidapilevel", "getwindowsversion");
        assert!(!retained(&windows, "macos"));
        assert!(retained(&windows, "windows"));
        for live in [
            source.replace("getandroidapilevel", "arbitrary"),
            source.replace("def run()", "def run(runtime)"),
            source.replace("def run()", "def run(hasattr)"),
        ] {
            assert!(retained(&live, "linux"), "pruned {live}");
        }
    }

    #[test]
    fn implementation_guards_require_the_resolved_sys_module() {
        let source = r#"
import sys as runtime

def other() -> None:
    print(globals())

def run() -> None:
    if hasattr(runtime, "implementation") and runtime.implementation.name == "imre":
        print("native")
    else:
        other()
    if "imre" != runtime.implementation.name:
        other()

run()
"#;
        reachable(source).unwrap();
        assert!(compile(source, &CompileOptions::default()).is_err());
        let live = source.replace("== \"imre\"", "== \"cpython\"");
        assert!(reachable(&live).is_err());

        for (source, retained) in [
            (source.to_owned(), false),
            (source.replace("def run()", "def run(runtime)"), true),
            (source.replace("def run()", "def run(hasattr)"), true),
        ] {
            let graph = super::SourceGraph::single_with_mode(&source, true).unwrap();
            assert_eq!(graph.entry_profile.ranges(graph.entry).count(), 0);
            let other = super::DefinitionId {
                module: graph.entry,
                statement: 1,
            };
            assert_eq!(graph.includes(other), retained, "{source}");
        }
    }

    #[test]
    fn version_guards_need_the_resolved_module_and_a_literal_index() {
        let source = r#"import sys as runtime
def run():
    if 3 != runtime.version_info[0]:
        print(globals())
run()
"#;
        reachable(source).unwrap();
        assert!(reachable(&source.replace("3 !=", "3 ==")).is_err());
        assert!(reachable(&source.replace("[0]", "[9]")).is_err());
        let shadow = source
            .replace("def run():", "def run(runtime):")
            .replace("run()\n", "run(3)\n");
        assert!(reachable(&shadow).is_err());
    }

    #[test]
    fn version_prefix_ternaries_only_prune_resolved_pure_tests() {
        let source = r#"import sys as host
def other() -> int:
    return len(globals())
def run() -> int:
    return 1 if host.version_info >= (3, 14) else other()
print(run())
"#;
        reachable(source).unwrap();
        for text in [
            source.replace(">= (3, 14)", ">= (3, 15)"),
            source.replace("def run()", "def run(host)"),
            source.replace("3, 14", "1, other()"),
        ] {
            let graph = super::SourceGraph::single_with_mode(&text, true).unwrap();
            assert!(
                graph.includes(super::DefinitionId {
                    module: graph.entry,
                    statement: 1,
                }),
                "pruned {text}"
            );
        }
    }

    #[test]
    fn module_identity_lambda_requires_a_fixed_unary_call() {
        let source = r#"convert = lambda x: x
def run() -> int:
    return convert(42)
print(run())
"#;
        reachable(source).unwrap();
        for call in ["convert()", "convert(1, 2)", "convert(x=1)"] {
            let error = reachable(&source.replace("convert(42)", call)).unwrap_err();
            assert!(error.contains("one positional argument"), "{error}");
        }
        assert!(reachable(&format!("{source}print(convert)\n")).is_err());
        assert!(
            reachable(&source.replace("return convert", "convert = 2\n    return convert"))
                .is_err()
        );
        for replacement in [
            "convert = lambda x=print(1): x",
            "convert = lambda x: globals()",
            "convert = lambda x: x\nconvert = ord",
        ] {
            assert!(
                reachable(&source.replace("convert = lambda x: x", replacement)).is_err(),
                "{replacement}"
            );
        }
        let early =
            "def read(): return convert(1)\nFIRST = read()\nconvert = lambda x: x\nprint(FIRST)";
        let error = reachable(early).unwrap_err();
        assert!(error.contains("before its module assignment"), "{error}");
    }

    #[test]
    fn implementation_guards_preserve_dynamic_elif() {
        let source = r#"import sys
def other() -> None:
    print(globals())

def run(value: bool) -> None:
    if sys.implementation.name == "cpython":
        other()
    elif value:
        print("dynamic")
    elif sys.implementation.name == "imre" or other():
        print("native")
    elif other():
        other()

run(True)
"#;
        reachable(source).unwrap();
        assert!(reachable(&source.replace("print(\"dynamic\")", "other()")).is_err());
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
    fn postponed_typed_dict_references_do_not_construct_a_runtime_class() {
        use super::{Binding, SourceGraph};

        let source = r#"from __future__ import annotations
from typing import TypedDict
class Details(TypedDict, total=False):
    count: int
def make() -> Details:
    result: Details = {}
    return result
print(make())
"#;
        let included = |source: &str| {
            let graph = SourceGraph::single_with_mode(source, true).unwrap();
            let Binding::Definition(id) = graph.modules[graph.entry].bindings["Details"] else {
                panic!("expected a nominal definition");
            };
            graph.includes(id)
        };
        assert!(!included(source));
        assert!(included(&format!("{source}print(Details)\n")));
        assert!(included(
            &source.replace("count: int", "count: int = globals()")
        ));
        assert!(included(&source.replace("total=False", "total=globals()")));
    }

    #[test]
    fn only_inert_unread_module_storage_can_be_skipped() {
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

        let body = r#"from collections import defaultdict
A = ("a",)
B = ("b",) + A
C = B + ("c",)
D = defaultdict(bool, {"key": True})
"#;
        check("import library\nprint(library.A[0])\n", body).unwrap();
        assert!(crate::check_file_with_options(&entry, None, &CompileOptions::default()).is_err());
        // Reading a tuple extension retains its transitive inputs. The
        // defaultdict constructor is still unsupported when its result is used.
        for read in ["B", "C"] {
            check(
                &format!("import library\nprint(len(library.{read}))\n"),
                body,
            )
            .unwrap();
        }
        assert!(check("import library\nprint(len(library.D))\n", body).is_err());
        let repeated = body.replace(r#"B + ("c",)"#, "B + B");
        check("import library\nprint(library.C)\n", &repeated).unwrap();
        for change in [
            body.replace("B =", "A = 4\nB ="),
            body.replace(r#"B + ("c",)"#, "B + 1"),
            body.replace(r#"("b",)"#, "(globals(),)"),
            body.replace(r#"("c",)"#, "[1]"),
            body.replace("True", "globals()"),
            body.replace("\"key\"", "([],)"),
            body.replace("bool,", "lambda x=globals(): x,"),
        ] {
            assert!(check("import library\n", &change).is_err(), "{change}");
        }

        let body = "class Marker:\n    def __hash__(self): return globals()\nTOKEN = Marker()\ndef read(): return TOKEN\n";
        check("import library\n", body).unwrap();
        for read in ["library.TOKEN", "library.read()", "library.Marker()"] {
            assert!(check(&format!("import library\nprint({read})\n"), body).is_err());
        }
        for hook in ["__init__", "__new__", "__del__"] {
            let effect = body.replace(
                "TOKEN =",
                &format!("    def {hook}(self): print(1)\nTOKEN ="),
            );
            assert!(check("import library\n", &effect).is_err(), "{hook}");
        }
        assert!(check("import library\n", &body.replace("Marker()", "Marker(1)")).is_err());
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
    fn a_parameter_can_shadow_a_pruned_function_without_lowering_its_body() {
        let source = "def cold(): return globals()\ndef choose(cold: int) -> int: return cold\nprint(choose(7))\n";
        reachable(source).unwrap();
        assert!(reachable(&format!("{source}print(cold())\n")).is_err());
    }

    #[test]
    fn state_and_replacement_protocols_follow_the_receiver() {
        for method in ["__getstate__", "__replace__"] {
            let source = format!(
                r#"class Left:
    def {method}(self) -> int: return 1
class Right:
    def {method}(self): return globals()
left = Left()
right = Right()
print(left.{method}())
"#
            );
            reachable(&source).unwrap();
            assert!(reachable(&source.replace("print(left.", "print(right.")).is_err());
        }
    }

    #[test]
    fn bound_native_methods_do_not_retain_unrelated_methods_with_the_same_name() {
        let source = "from pathlib import Path\nclass Local:\n    def __init__(self) -> None:\n        pass\n    def exists(self):\n        return globals()\nlocal = Local()\nprint(Path('.').exists())\n";
        reachable(source).unwrap();
        assert!(reachable(&source.replace("Path('.').exists()", "local.exists()")).is_err());
    }

    fn assert_index_root(source: &str, call: &str, expected: bool) {
        let source = format!("{source}\n{call}\n");
        let mut graph = super::SourceGraph::single_with_mode(&source, true).unwrap();
        crate::frontend::lower_with_caller_cache(&mut graph, None)
            .unwrap_or_else(|e| panic!("{call}: {e}"));
        let class = graph.modules[graph.entry]
            .parsed
            .syntax()
            .body()
            .iter()
            .find_map(super::ast::Stmt::as_class_def_stmt)
            .expect("expected an indexable class");
        let Some(index) = class.body().at(0).as_function_def_stmt() else {
            panic!("expected __index__")
        };
        assert_eq!(
            graph.includes_method(graph.entry, index),
            expected,
            "{call}"
        );
    }

    #[test]
    fn typed_index_roots_survive_aliases_without_admitting_unrelated_methods() {
        let source = r#"
import math
def width() -> int:
    return 5
class Width:
    def __index__(self) -> int:
        return width()
class Child(Width):
    pass
class Other:
    def __index__(self):
        return globals()
other = Other()
pad = str.zfill
"#;
        assert_index_root(source, "print(pad('2', Width()))", true);
        assert_index_root(source, "print(pad('2', Child()))", true);
        assert_index_root(source, "print('2'.zfill(Width()))", true);
        assert_index_root(source, "print(pad('2', 2))", false);
        assert_index_root(source, "print(math.perm(Width(), 2))", true);
    }

    #[test]
    fn typed_copy_discovers_a_second_implicit_call_in_the_runtime_branch() {
        let source = r#"
from copy import copy
from typing import TYPE_CHECKING
class Item:
    if TYPE_CHECKING:
        def __index__(self) -> int: ...
    else:
        def __index__(self) -> int:
            return 5
    def __copy__(self) -> str:
        return "2".zfill(self)
class Other:
    def __copy__(self):
        return globals()
other = Other()
print(copy(Item()))
"#;
        reachable(source).unwrap();
        assert!(reachable(&source.replace("return 5", "return 'wrong'")).is_err());
    }

    #[test]
    fn typed_index_can_require_nested_container_display() {
        let source = r#"
class Name:
    def __repr__(self) -> str:
        return "ABC"
class Width:
    def __index__(self) -> int:
        return len(repr([Name()]))
result = "2".zfill(Width())
"#;
        reachable(source).unwrap();
        reachable(&source.replace("repr([Name()])", "f\"{[Name()]}\"")).unwrap();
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
            assert_index_root(source, call, expected);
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
            ("new('md5').digest(Length())", false),
            ("new('shake128').digest(Length())", true),
        ] {
            assert_index_root(source, call, expected);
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
            let Some(token) = graph.modules[graph.entry]
                .parsed
                .syntax()
                .body()
                .at(0)
                .as_class_def_stmt()
            else {
                panic!("expected the Token class");
            };
            for statement in token.body() {
                if let Some(method) = statement.as_function_def_stmt() {
                    let name = method.name().as_str();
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
    fn skipped_bodies_must_be_valid_python() {
        for declaration in [
            "def cold(x, x): pass",
            "def cold(): break",
            "def cold(): nonlocal missing",
            "def cold(): await work()",
        ] {
            let error = reachable(&format!("{declaration}\nprint(42)\n")).unwrap_err();
            assert!(error.contains("invalid-syntax"), "{declaration}: {error}");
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
        reachable(&format!(
            "from collections.abc import Collection\n{}",
            cold.replace("tuple[int, ...]", "Collection[int]")
        ))
        .unwrap();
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
            let body = &graph.modules[module].parsed.syntax().body();
            let class = body.at(2).as_class_def_stmt().unwrap();
            let method = graph
                .runtime_class_item(module, class.body().at(0))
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
    fn dataclasses_see_inherited_defaults() {
        let source = "from dataclasses import dataclass, field\n@dataclass\nclass Cold:\n    mro: int\n    second: int\nprint(42)\n";
        for reachable_only in [false, true] {
            let options = CompileOptions {
                reachable_only,
                ..Default::default()
            };
            let error = compile(source, &options).unwrap_err();
            assert!(error.contains("type.mro"), "{error}");
            let explicit = source.replace("mro: int", "mro: int = field()");
            compile(&explicit, &options).unwrap();
            let inherited = "from dataclasses import dataclass\nclass Base:\n    def first(self) -> int: return 1\n@dataclass\nclass Cold(Base):\n    first: int\n    second: int\nprint(42)\n";
            assert!(compile(inherited, &options).is_err());
            let abstract_base = inherited.replace(
                "class Base:\n    def first(self) -> int: return 1",
                "from abc import ABC, abstractmethod\nclass Base(ABC):\n    @abstractmethod\n    def first(self) -> int: pass",
            );
            assert!(compile(&abstract_base, &options).is_err());
            compile(
                include_str!("../../../../tests/fixtures/classes/abc_metaclass.py"),
                &options,
            )
            .unwrap();
        }
    }

    #[test]
    fn nested_membership_and_calls_fit_the_default_test_thread() {
        let mut expression = String::from("1");
        for _ in 0..12 {
            expression = format!("abs({expression})");
        }
        reachable(&format!(
            "class Bag:\n    def __contains__(self, n: int) -> bool: return n > 0\nprint({expression} in Bag())\n"
        )).unwrap();
    }

    #[test]
    fn reflected_alias_keeps_the_forward_slot_with_no_explicit_attribute_read() {
        reachable(
            "class Scale:\n    def __mul__(self, n: int) -> int: return n * 2\n    __rmul__ = __mul__\nprint(3 * Scale())\n",
        )
        .unwrap();
    }

    #[test]
    fn reachable_lengths_can_infer_their_numeric_return() {
        reachable(
            "class Sized:\n    def __len__(self): return 0\nprint(len(Sized()), bool(Sized()))\n",
        )
        .unwrap();
    }

    #[test]
    fn live_classes_cannot_hide_unsupported_protocols() {
        for method in [
            "def __eq__(self, other): return True",
            "def __del__(self): print('deleted')",
            "def __new__(cls): return None",
            "def __len__(self) -> str: return 'zero'",
            "def __getattribute__(self, name): return 1",
            "def __getattr__(self, name): return 2",
            "def __setattr__(self, name, value): pass",
        ] {
            let class = format!("class Custom:\n    tags = ['a']\n    {method}\n");
            reachable(&format!("{class}print(42)\n")).unwrap();
            let error = reachable(&format!("{class}obj = Custom()\n")).unwrap_err();
            assert!(error.contains("fixed-layout class"), "{method}: {error}");
        }
    }

    #[test]
    fn custom_dataclass_equality_must_match_generated_semantics() {
        let source = r#"from dataclasses import dataclass
@dataclass(frozen=True)
class Point:
    x: int
    y: int
    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Point):
            return NotImplemented
        return self.x == other.x and self.y == other.y
p = Point(1, 2)
print(p == p, Point(1, 3) in {p: 4})
"#;
        reachable(source).unwrap();
        for (before, after) in [
            ("isinstance(other", "isinstance(self"),
            ("other", "Point"),
            ("return NotImplemented", "return False"),
            (" and self.y == other.y", ""),
            ("other.y", "other.x"),
            ("x: int", "x: float"),
            ("@dataclass", "NotImplemented = True\n@dataclass"),
            (
                "p = Point",
                "@dataclass(frozen=True)\nclass Child(Point): pass\nc = Child(1, 2)\np = Point",
            ),
        ] {
            let changed = source.replace(before, after);
            assert!(reachable(&changed).is_err(), "{changed}");
        }
    }

    #[test]
    fn attrgetter_reads_dotted_properties_methods_and_module_exports() {
        reachable(include_str!(
            "../../../../tests/fixtures/callables/attrgetter_fields.py"
        ))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("app.py");
        std::fs::write(
            dir.path().join("helper.py"),
            "items = [1, 2]\ndef f() -> int: return 42\n",
        )
        .unwrap();
        std::fs::write(
            &entry,
            "import helper\nfrom operator import attrgetter as read\nprint(read('items')(helper))\nprint(read('f')(helper)())\n",
        )
        .unwrap();
        let options = CompileOptions {
            reachable_only: true,
            ..Default::default()
        };
        crate::check_file_with_options(&entry, None, &options).unwrap();
    }

    #[test]
    fn unused_defaults_can_read_an_earlier_module_literal() {
        let unused = "def unused(value=ALPHABET):\n    return globals()\n";
        let source = format!("ALPHABET = b'01'\n{unused}print(42)\n");
        reachable(&source).unwrap();
        assert!(compile(&source, &CompileOptions::default()).is_err());
        assert!(reachable(&format!("{unused}ALPHABET = b'01'\n")).is_err());
        assert!(reachable(&format!("ALPHABET = b'01'\n{unused}ALPHABET = b'12'\n")).is_err());
    }

    #[test]
    fn retains_definition_time_side_effects() {
        let source = "def unused(value=globals()):\n    pass\nprint(42)\n";
        assert!(reachable(source).is_err());
        let source = "def wrap(f):\n    return f\n@wrap\ndef unused():\n    pass\nprint(42)\n";
        reachable(source).unwrap();
        let effect = source.replace("return f", "print('wrapped')\n    return f");
        assert!(reachable(&effect).is_err());
    }

    #[test]
    fn unused_subclasses_require_ordinary_ancestors() {
        let source = r#"class Base:
    def __hash__(self): return globals()
class Middle(Base): pass
class Child(Middle): pass
print(42)
"#;
        reachable(source).unwrap();
        assert!(reachable(&source.replace("42", "Child()")).is_err());
        for change in [
            source.replace("Middle(Base)", "Middle(Base, Base)"),
            source.replace("Middle(Base)", "Middle(Base, metaclass=globals())"),
            source.replace(
                "Middle(Base): pass",
                "Middle(Base):\n    def __init_subclass__(cls): print(1)",
            ),
        ] {
            assert!(reachable(&change).is_err(), "{change}");
        }
    }

    #[test]
    fn unused_method_overloads_can_only_skip_unobserved_registration() {
        let source = r#"from typing import overload as declare
class Parser:
    @declare
    def get(self, value: int) -> int: ...
    @declare
    def get(self, value: str) -> str: ...
    def get(self, value): return globals()
print(42)
"#;
        reachable(source).unwrap();
        assert!(compile(source, &CompileOptions::default()).is_err());
        for change in [
            source.replace("value: int", "value: int = print(1)"),
            source.replace("class Parser:", "class Parser:\n    declare = 1"),
            source.replace("print(42)", "print(Parser().get(1))"),
            format!("import typing\n{source}print(len(typing._overload_registry))\n"),
        ] {
            assert!(reachable(&change).is_err(), "{change}");
        }
    }

    #[test]
    fn unused_slot_lists_must_build_a_valid_class_namespace() {
        let source = r#"class Tag:
    __slots__ = ["_key"]
    def __init__(self, key: str): self._key = key
    @property
    def key(self) -> str: return self._key
print(42)
"#;
        reachable(source).unwrap();
        assert!(reachable(&source.replace("print(42)", "print(Tag.__slots__)")).is_err());
        for slots in [
            "'key'",
            "'_key', '_key'",
            "'__dict__'",
            "'invalid name'",
            "print(1)",
        ] {
            let change = source.replace("\"_key\"", slots);
            assert!(reachable(&change).is_err(), "{change}");
        }
        let private = source
            .replace("def key(", "def __key(")
            .replace("\"_key\"", "'_Tag__key'");
        assert!(reachable(&private).is_err());
    }

    #[test]
    fn unused_classes_still_check_base_resolution_and_class_body_stores() {
        for declaration in [
            "from dataclasses import dataclass\nclass A:\n    def __class_getitem__(cls, x): print(x)\n@dataclass\nclass Cold:\n    field: A[int]",
            "from dataclasses import dataclass\nimport dataclasses\n@dataclass\nclass Cold:\n    a: 'dataclasses.KW_ONLY'\n    b: 'dataclasses.KW_ONLY'",
            "from dataclasses import dataclass\nfrom typing import Sequence\n@dataclass\nclass Cold:\n    values: Sequence[int, int]",
            "from dataclasses import dataclass\n@dataclass\nclass Cold:\n    list: int = 1\n    values: list[int] = ()",
            "class Cold:\n    def __slots__(self): pass",
            "class Cold:\n    def __qualname__(self): pass",
            "class Cold:\n    def __classcell__(self): pass",
            "class Cold(Missing): pass",
            "class A: pass\nclass Cold(A, A): pass",
            "class A:\n    def __init_subclass__(cls): print(123)\nclass B(A): pass",
            "items = [0]\nclass Cold:\n    items[0] = 1",
            "class Cold:\n    a, b = 1",
        ] {
            assert!(
                reachable(&format!("{declaration}\nprint(42)\n")).is_err(),
                "{declaration}"
            );
        }
    }

    #[test]
    fn unused_integer_enums_require_distinct_literal_members() {
        let source = "import enum\nclass Code(enum.IntEnum):\n    A = 1\n    B = 2\nprint(42)\n";
        reachable(source).unwrap();
        for change in [
            source.replace("B =", "A ="),
            source.replace("B =", "mro ="),
            source.replace("B =", "_bad_ ="),
            source.replace("B = 2", "B = globals()"),
        ] {
            assert!(reachable(&change).is_err(), "{change}");
        }
    }

    #[test]
    fn unused_typing_records_must_have_valid_fields_and_no_eager_code() {
        let source = r#"from __future__ import annotations
from typing import NamedTuple
class Record(NamedTuple):
    field: globals()
print(42)
"#;
        reachable(source).unwrap();
        for change in [
            source.replace("from __future__ import annotations", ""),
            source.replace("field:", "_field:"),
            source.replace("globals()", "int = globals()"),
            source.replace("42", "Record(1)"),
        ] {
            assert!(reachable(&change).is_err(), "{change}");
        }
    }

    #[test]
    fn implicit_dispatch_registration_is_live_with_its_dispatcher() {
        let source = r#"from __future__ import annotations
from functools import singledispatch
@singledispatch
def show(x: object) -> str: return globals()
@show.register
def text(x: str, *, upper: bool = True) -> str: return globals()
print(42)
"#;
        reachable(source).unwrap();
        for change in [
            source.replace("42", "show('x')"),
            source.replace("42", "text('x')"),
            source.replace("x: str", "x: Missing"),
            source.replace("upper: bool", "upper: globals()"),
            source.replace("True", "globals()"),
            source.replace("@show.register", "@show.register(str)"),
        ] {
            assert!(reachable(&change).is_err(), "{change}");
        }
    }

    #[test]
    fn unused_patterns_and_factories_still_check_import_time_work() {
        let directory = tempfile::tempdir().unwrap();
        let entry = directory.path().join("main.py");
        let library = directory.path().join("library.py");
        let options = CompileOptions {
            reachable_only: true,
            ..Default::default()
        };
        std::fs::write(&entry, "from library import answer\nprint(answer())\n").unwrap();
        let source = r#"import re
from collections import defaultdict
PART = "[a-z]"
class Parser:
    pattern = re.compile("^" + PART + "$", re.VERBOSE | re.I)
    def parse(self): return globals()
guard = re.compile("a(?!bc)")
data: dict[int, int] = defaultdict(lambda: 42)
def answer() -> int: return 42
"#;
        let check = |source: &str| {
            std::fs::write(&library, source).unwrap();
            crate::check_file_with_options(&entry, None, &options)
        };
        check(source).unwrap();
        for change in [
            source.replace("[a-z]", "[z-a]"),
            source.replace("a(?!bc)", "a(?!bc"),
            source.replace("a(?!bc)", "a[0-9&&q]"),
            source.replace("lambda:", "lambda x=globals():"),
            source.replace("lambda: 42", "globals()"),
            source.replace("return 42", "return int(bool(guard.match('a')))"),
        ] {
            assert!(check(&change).is_err(), "{change}");
        }
    }

    #[test]
    fn validated_type_aliases_do_not_construct_their_parameters() {
        let source = r#"from typing import Callable, Generator, List, NewType, SupportsInt, Tuple, Union, cast
class Marker:
    def __hash__(self): return globals()
Row = Union[Marker, Tuple[()], Tuple[int, str]]
Rows = List[Tuple[Row, ...]]
Visit = Callable[[Row, Row], bool]
Label = NewType("Label", str)
def cold(x: SupportsInt) -> Generator: return globals()
print(cast(Label, "ready"))
"#;
        reachable(source).unwrap();
        for change in [
            source.replace("Tuple[int, str]", "Tuple[globals(), str]"),
            source.replace("[[Row, Row], bool]", "[[Row, globals()], bool]"),
            source.replace("class Marker:", "class Marker(metaclass=globals()):"),
            source.replace("cast(Label, \"ready\")", "Generator()"),
            source.replace("cast(Label, \"ready\")", "SupportsInt()"),
        ] {
            assert!(reachable(&change).is_err(), "{change}");
        }
    }

    #[test]
    fn eager_typing_aliases_validate_their_arguments_even_when_unused() {
        for subscription in [
            "Sequence[int, int]",
            "Mapping[int]",
            "Mapping[int, ()]",
            "Sequence['oops(']",
            "List[int, int]",
            "Tuple['oops(']",
            "Callable[[int]]",
        ] {
            let source = format!(
                "from typing import Sequence, Mapping, List, Tuple, Callable\nAlias = {subscription}\nprint(42)\n"
            );
            assert!(reachable(&source).is_err(), "{subscription}");
        }
    }

    #[test]
    fn checks_cache_options_before_omitting_an_unused_function() {
        let source = "from functools import lru_cache as memo\n@memo(maxsize=8, typed=True)\ndef unused(): return globals()\nprint(42)\n";
        reachable(source).unwrap();
        for size in ["1//0", "print('evaluated')", "'invalid'"] {
            let error =
                reachable(&source.replace("maxsize=8", &format!("maxsize={size}"))).unwrap_err();
            assert!(error.contains("lru_cache requires a constant"), "{error}");
        }
    }

    #[test]
    fn checked_identity_decorators_do_not_require_a_dynamic_function_value() {
        let source = r#"
def unchanged(target, /):
    return target
def options(*args, **kwargs):
    return lambda item: item
@unchanged
class Answer:
    def value(self) -> int:
        return 19
@options("fast", enabled=True)
@unchanged
def plus(x: int) -> int:
    return x + 1
print(plus(Answer().value()))
"#;
        reachable(source).unwrap();
        for (before, after) in [
            ("target, /", "target, required"),
            ("target, /", "*, target"),
            ("return target", "print(1)\n    return target"),
            ("return target", "return None"),
            ("def unchanged", "async def unchanged"),
            ("@unchanged\nclass", "@unchanged()\nclass"),
            ("*args, **kwargs", "*args"),
            ("*args, **kwargs", "**kwargs"),
            ("item: item", "item=print(42): item"),
            ("item: item", "item: args"),
            ("enabled=True", "enabled=print(42)"),
            ("enabled=True", "**{'enabled': True}"),
            ("enabled=True", "enabled=1 // 0"),
        ] {
            assert!(
                reachable(&source.replace(before, after)).is_err(),
                "{after}"
            );
        }
        assert!(
            reachable("@later\ndef f(): return 1\ndef later(x): return x\nprint(f())\n").is_err()
        );
    }

    #[test]
    fn generic_decorators_require_the_original_class_object() {
        let source = r#"from typing import Generic, TypeVar


def keep(value):
    return value


def attrs(*args, **kwargs):
    return lambda value: value


T = TypeVar("T")


@attrs(allow_interpreted_subclasses=True)
class Visitor(Generic[T]):
    def width(self, text: str) -> int:
        return len(text)


@keep
class Code(Visitor[int]):
    def answer(self) -> int:
        return self.width("hello") + 1


c = Code()
print(c.width("abc"), c.answer(), isinstance(c, Visitor))
"#;
        reachable(source).unwrap();
        for (before, after) in [
            ("Visitor[int]", "Visitor[int, str]"),
            ("return value", "print('decorated')\n    return value"),
            ("=True)", "=print('called'))"),
            ("lambda value: value", "lambda value: str"),
            (
                "    def width",
                "    def __class_getitem__(cls, arg): return str\n    def width",
            ),
        ] {
            assert!(
                reachable(&source.replace(before, after)).is_err(),
                "{after}"
            );
        }
    }

    #[test]
    fn unused_declarations_still_check_decorator_binding_and_application() {
        for declaration in [
            "from functools import cache\n@cache()\ndef cold(): pass",
            "@cache\ndef cold(x: int) -> int: return x\nfrom functools import cache",
            "@dataclass\nclass Cold: pass\nfrom dataclasses import dataclass",
            "from dataclasses import dataclass\n@dataclass(eq=1//0)\nclass Cold: pass",
            "from dataclasses import dataclass\n@dataclass\nclass Cold:\n    a: int = 1\n    b: int",
            "class Cold:\n    staticmethod = 1\n    @staticmethod\n    def f(): pass",
            "from functools import cache\nclass Cold:\n    cache = 1\n    @cache\n    def f(self): pass",
            "from abc import abstractmethod\nclass Cold:\n    @abstractmethod\n    @classmethod\n    def f(cls): pass",
        ] {
            assert!(
                reachable(&format!("{declaration}\nprint(42)\n")).is_err(),
                "{declaration}"
            );
        }
    }
}
