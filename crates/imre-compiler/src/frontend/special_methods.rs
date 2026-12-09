//! User-defined special methods on fixed-layout classes.
//!
//! The receiver's concrete class and the other operand's type are static at every
//! operator site. The checker therefore selects the method CPython's protocol
//! would call and lowers the operator to that direct call. A binary method is
//! checked once per operand type: `isinstance(other, T)` and `type(other)` tests
//! are decided before its body is checked, and a returned `NotImplemented`
//! becomes the absent result that selects the next step of the protocol.

use std::cell::Cell;

use ruff_python_ast::visitor::transformer::{self, Transformer};

use super::*;
use crate::classes::MethodKind;

const COMPARISONS: [(&str, &str, &str); 6] = [
    ("__eq__", "__eq__", "=="),
    ("__ne__", "__ne__", "!="),
    ("__lt__", "__gt__", "<"),
    ("__le__", "__ge__", "<="),
    ("__gt__", "__lt__", ">"),
    ("__ge__", "__le__", ">="),
];

const ARITHMETIC: [&str; 13] = [
    "add", "sub", "mul", "matmul", "truediv", "floordiv", "mod", "pow", "lshift", "rshift", "and",
    "xor", "or",
];

fn stem(op: ast::Operator) -> &'static str {
    match op {
        ast::Operator::Add => "add",
        ast::Operator::Sub => "sub",
        ast::Operator::Mult => "mul",
        ast::Operator::MatMult => "matmul",
        ast::Operator::Div => "truediv",
        ast::Operator::FloorDiv => "floordiv",
        ast::Operator::Mod => "mod",
        ast::Operator::Pow => "pow",
        ast::Operator::LShift => "lshift",
        ast::Operator::RShift => "rshift",
        ast::Operator::BitAnd => "and",
        ast::Operator::BitXor => "xor",
        ast::Operator::BitOr => "or",
    }
}

fn comparison(name: &str) -> bool {
    COMPARISONS.iter().any(|(method, _, _)| *method == name)
}

/// A binary special method. Its body is checked once per operand type.
pub(crate) fn template(name: &str) -> bool {
    let Some(stem) = name
        .strip_prefix("__")
        .and_then(|name| name.strip_suffix("__"))
    else {
        return false;
    };
    comparison(name)
        || ARITHMETIC.contains(&stem)
        || stem
            .strip_prefix(['r', 'i'])
            .is_some_and(|stem| ARITHMETIC.contains(&stem))
}

/// A protocol method called with the receiver alone.
pub(crate) fn unary(name: &str) -> bool {
    matches!(
        name,
        "__hash__"
            | "__len__"
            | "__int__"
            | "__float__"
            | "__bytes__"
            | "__neg__"
            | "__pos__"
            | "__invert__"
            | "__abs__"
            | "__reversed__"
            | "__trunc__"
            | "__floor__"
            | "__ceil__"
    )
}

/// Special methods a fixed-layout class may define in addition to the original protocols.
pub(crate) fn admitted(name: &str) -> bool {
    template(name)
        || unary(name)
        || matches!(
            name,
            "__contains__" | "__format__" | "__round__" | "__delitem__"
        )
}

/// A method checked per operand type at its operator sites, not once from its signature.
pub(super) fn templated(class: &crate::classes::Class<'_>, index: usize) -> bool {
    let name = class.methods[index].name.as_str();
    class.method_kinds[index] == MethodKind::Instance
        && (template(name) || (name == "__contains__" && !class.mapping))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Every path returns a value.
    Always,
    /// Some path returns `NotImplemented`, lowered to the absent result.
    Maybe,
    /// Every return is `NotImplemented`; the call only has effects.
    Never,
}

/// One checked body of a binary special method for one operand type.
#[derive(Clone, Copy)]
pub(super) struct Instance {
    id: usize,
    returns: Type,
    value: Type,
    outcome: Outcome,
}

#[derive(Clone, Copy)]
enum Step {
    Method {
        reflected: bool,
        index: usize,
        negate: bool,
    },
    /// An ordering method supplied by `functools.total_ordering` from `root`.
    Derived {
        reflected: bool,
        index: usize,
        root: &'static str,
        name: &'static str,
    },
}

impl Step {
    fn reflected(self) -> bool {
        match self {
            Self::Method { reflected, .. } | Self::Derived { reflected, .. } => reflected,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Method { index, .. } | Self::Derived { index, .. } => index,
        }
    }
}

enum Fallback {
    /// `==` and `!=` finally compare identities.
    Identity(bool),
    Raise(String),
}

/// The operand facts known while one instance of a binary method is checked.
struct Operands<'a> {
    receiver: &'a str,
    class: usize,
    other: &'a str,
    operand: Type,
    /// A rebound operand no longer has the type of the argument.
    rebound: bool,
}

#[derive(Default)]
struct Sentinel {
    mentions: Cell<bool>,
    plain_returns: Cell<bool>,
}

fn not_implemented(expression: &ast::Expr) -> bool {
    matches!(expression, ast::Expr::Name(name) if name.id.as_str() == "NotImplemented")
}

impl Transformer for Sentinel {
    fn visit_stmt(&self, statement: &mut ast::Stmt) {
        if let ast::Stmt::Return(returned) = statement
            && !returned.value.as_deref().is_some_and(not_implemented)
        {
            self.plain_returns.set(true);
        }
        transformer::walk_stmt(self, statement);
    }

    fn visit_expr(&self, expression: &mut ast::Expr) {
        if not_implemented(expression) {
            self.mentions.set(true);
            *expression = ast::Expr::NoneLiteral(ast::ExprNoneLiteral {
                range: expression.range(),
                node_index: ast::AtomicNodeIndex::NONE,
            });
            return;
        }
        if let ast::Expr::Call(call) = expression
            && matches!(&*call.func, ast::Expr::Attribute(method) if template(method.attr.as_str()))
        {
            // An explicit call returns the method's own result, which can be absent.
            self.mentions.set(true);
        }
        transformer::walk_expr(self, expression);
    }
}

struct Rebinds<'a> {
    name: &'a str,
    found: Cell<bool>,
}

impl Transformer for Rebinds<'_> {
    fn visit_expr(&self, expression: &mut ast::Expr) {
        if let ast::Expr::Name(name) = expression
            && name.id.as_str() == self.name
            && !name.ctx.is_load()
        {
            self.found.set(true);
        }
        transformer::walk_expr(self, expression);
    }
}

fn boolean_literal(range: TextRange, value: bool) -> ast::Expr {
    ast::Expr::BooleanLiteral(ast::ExprBooleanLiteral {
        node_index: ast::AtomicNodeIndex::NONE,
        range,
        value,
    })
}

impl Checker<'_> {
    /// The method CPython finds on the concrete class, including an inherited one.
    fn special_method(&self, class: usize, name: &str) -> Option<usize> {
        let record = &self.classes.declarations.definitions[class];
        record
            .methods
            .iter()
            .position(|method| method.name.as_str() == name)
            .filter(|&index| record.method_kinds[index] == MethodKind::Instance)
    }

    fn total_ordering(&self, class: usize) -> bool {
        let classes = &self.classes.declarations;
        std::iter::once(class)
            .chain(classes.definitions[class].bases.iter().copied())
            .any(|id| {
                let record = &classes.definitions[id];
                record.node.decorator_list.iter().any(|decorator| {
                    self.graph.session.is_stdlib_function(
                        record.definition.module,
                        &decorator.expression,
                        "functools",
                        "total_ordering",
                    )
                })
            })
    }

    fn special_type_name(&self, ty: Type) -> String {
        match ty {
            Type::Class(class) => self.classes.declarations.definitions[class].name.clone(),
            Type::None => "NoneType".to_owned(),
            _ if self.types.mapping(ty).is_some() => "dict".to_owned(),
            _ if self.types.element(ty).is_some() => "list".to_owned(),
            _ => ty.builtin_scalar_name().unwrap_or("object").to_owned(),
        }
    }

    /// Whether the checker knows every runtime class an operand of this type can have.
    fn special_exact_type(&self, ty: Type) -> bool {
        match ty {
            Type::Class(class) => self.classes.declarations.definitions[class]
                .enum_members
                .is_none(),
            Type::None | Type::Int | Type::Bool | Type::Float | Type::Str | Type::Bytes => true,
            _ => self.types.element(ty).is_some() || self.types.mapping(ty).is_some(),
        }
    }

    fn fold_operand(&self, expression: &ast::Expr, known: &Operands<'_>) -> Option<Type> {
        let name = expression.as_name_expr()?.id.as_str();
        if name == known.receiver {
            Some(Type::Class(known.class))
        } else if name == known.other && !known.rebound && self.special_exact_type(known.operand)
        {
            Some(known.operand)
        } else {
            None
        }
    }

    /// The class named by `type(x)`, `x.__class__` or a class reference.
    fn fold_class(&self, expression: &ast::Expr, known: &Operands<'_>) -> Option<Type> {
        match expression {
            ast::Expr::Call(call)
                if self.unshadowed_builtin(&call.func, "type")
                    && call.arguments.keywords.is_empty() =>
            {
                let [value] = call.arguments.args.as_ref() else {
                    return None;
                };
                self.fold_operand(value, known)
            }
            ast::Expr::Attribute(attribute) if attribute.attr.as_str() == "__class__" => {
                self.fold_operand(&attribute.value, known)
            }
            _ => {
                if let Some(Binding::Definition(definition)) = self.resolve(expression) {
                    return self
                        .classes
                        .declarations
                        .ids
                        .get(&definition)
                        .map(|&class| Type::Class(class));
                }
                let name = expression.as_name_expr()?;
                if !self.unshadowed_builtin(expression, name.id.as_str()) {
                    return None;
                }
                Some(match name.id.as_str() {
                    "int" => Type::Int,
                    "bool" => Type::Bool,
                    "float" => Type::Float,
                    "str" => Type::Str,
                    "bytes" => Type::Bytes,
                    _ => return None,
                })
            }
        }
    }

    fn fold_isinstance(
        &self,
        operand: Type,
        classes: &ast::Expr,
        known: &Operands<'_>,
    ) -> Option<bool> {
        if let ast::Expr::Tuple(tuple) = classes {
            let members: Vec<_> = tuple
                .elts
                .iter()
                .map(|member| self.fold_isinstance(operand, member, known))
                .collect();
            return if members.contains(&Some(true)) {
                Some(true)
            } else if members.iter().all(|member| *member == Some(false)) {
                Some(false)
            } else {
                None
            };
        }
        if let ast::Expr::Name(name) = classes
            && self.unshadowed_builtin(classes, name.id.as_str())
        {
            let builtin = name.id.as_str();
            if builtin == "object" {
                return Some(true);
            }
            let instance = match operand {
                Type::Class(_) | Type::None => false,
                Type::Int => builtin == "int",
                Type::Bool => matches!(builtin, "bool" | "int"),
                Type::Float => builtin == "float",
                Type::Str => builtin == "str",
                Type::Bytes => builtin == "bytes",
                _ if self.types.mapping(operand).is_some() => builtin == "dict",
                _ if self.types.element(operand).is_some() => builtin == "list",
                _ => return None,
            };
            return matches!(
                builtin,
                "int"
                    | "bool"
                    | "float"
                    | "str"
                    | "bytes"
                    | "list"
                    | "dict"
                    | "tuple"
                    | "set"
                    | "frozenset"
                    | "complex"
                    | "bytearray"
            )
            .then_some(instance);
        }
        let Type::Class(target) = self.fold_class(classes, known)? else {
            return None;
        };
        match operand {
            Type::Class(class) => Some(self.classes.declarations.subclass(class, target)),
            _ => Some(false),
        }
    }

    /// Decide a test from the operand classes alone.
    fn fold_truth(&self, expression: &ast::Expr, known: &Operands<'_>) -> Option<bool> {
        match expression {
            ast::Expr::BooleanLiteral(literal) => Some(literal.value),
            ast::Expr::UnaryOp(unary) if unary.op == UnaryOp::Not => {
                self.fold_truth(&unary.operand, known).map(|value| !value)
            }
            ast::Expr::BoolOp(boolean) => {
                let decides = boolean.op == ast::BoolOp::Or;
                let values: Vec<_> = boolean
                    .values
                    .iter()
                    .map(|value| self.fold_truth(value, known))
                    .collect();
                if values.contains(&Some(decides)) {
                    Some(decides)
                } else if values.iter().all(|value| *value == Some(!decides)) {
                    Some(!decides)
                } else {
                    None
                }
            }
            ast::Expr::Call(call)
                if self.unshadowed_builtin(&call.func, "isinstance")
                    && call.arguments.keywords.is_empty() =>
            {
                let [value, classes] = call.arguments.args.as_ref() else {
                    return None;
                };
                let operand = self.fold_operand(value, known)?;
                self.fold_isinstance(operand, classes, known)
            }
            ast::Expr::Compare(compare) => {
                let ([op], [left, right]) = (compare.ops.as_ref(), compare.operands.as_ref())
                else {
                    return None;
                };
                let negate = match op {
                    CmpOp::Is | CmpOp::Eq => false,
                    CmpOp::IsNot | CmpOp::NotEq => true,
                    _ => return None,
                };
                if let (Some(left), Some(right)) =
                    (self.fold_class(left, known), self.fold_class(right, known))
                {
                    return Some((left == right) != negate);
                }
                if !matches!(op, CmpOp::Is | CmpOp::IsNot) {
                    return None;
                }
                let operand = match (left, right) {
                    (value, ast::Expr::NoneLiteral(_)) | (ast::Expr::NoneLiteral(_), value) => {
                        self.fold_operand(value, known)?
                    }
                    _ => return None,
                };
                Some((operand == Type::None) != negate)
            }
            _ => None,
        }
    }

    fn fold_expr(&self, expression: &mut ast::Expr, known: &Operands<'_>) {
        if let Some(value) = self.fold_truth(expression, known) {
            *expression = boolean_literal(expression.range(), value);
            return;
        }
        match expression {
            ast::Expr::BoolOp(boolean) => {
                // An undecided operation has no deciding operand; the others are neutral.
                let neutral = boolean.op == ast::BoolOp::And;
                for value in &mut boolean.values {
                    self.fold_expr(value, known);
                }
                boolean.values.retain(
                    |value| !matches!(value, ast::Expr::BooleanLiteral(l) if l.value == neutral),
                );
                if boolean.values.len() == 1 {
                    *expression = boolean.values.pop().unwrap();
                }
            }
            ast::Expr::UnaryOp(unary) if unary.op == UnaryOp::Not => {
                self.fold_expr(&mut unary.operand, known);
            }
            ast::Expr::If(choice) => {
                self.fold_expr(&mut choice.body, known);
                self.fold_expr(&mut choice.orelse, known);
                match self.fold_truth(&choice.test, known) {
                    Some(true) => *expression = (*choice.body).clone(),
                    Some(false) => *expression = (*choice.orelse).clone(),
                    None => self.fold_expr(&mut choice.test, known),
                }
            }
            _ => {}
        }
    }

    /// Remove the branches the operand classes exclude.
    fn fold_suite(&self, suite: &[ast::Stmt], known: &Operands<'_>) -> Vec<ast::Stmt> {
        let mut folded = Vec::new();
        for statement in suite {
            match statement {
                ast::Stmt::If(conditional) => {
                    let mut kept = conditional.clone();
                    let mut first = None;
                    kept.elif_else_clauses.clear();
                    let clauses = std::iter::once((Some(&*conditional.test), &conditional.body, None))
                        .chain(
                            conditional
                                .elif_else_clauses
                                .iter()
                                .map(|clause| (clause.test.as_ref(), &clause.body, Some(clause))),
                        );
                    let mut inline = None;
                    for (test, body, clause) in clauses {
                        let decided = test.map(|test| self.fold_truth(test, known));
                        if decided == Some(Some(false)) {
                            continue;
                        }
                        let mut body = self.fold_suite(body, known);
                        if body.is_empty() {
                            body.push(ast::Stmt::Pass(ast::StmtPass {
                                node_index: ast::AtomicNodeIndex::NONE,
                                range: conditional.range,
                            }));
                        }
                        let test = match (test, decided) {
                            (Some(test), Some(None)) => {
                                let mut test = test.clone();
                                self.fold_expr(&mut test, known);
                                Some(test)
                            }
                            _ => None,
                        };
                        match (test, first.is_some(), clause) {
                            (Some(test), false, _) => {
                                first = Some(());
                                *kept.test = test;
                                kept.body = body.into();
                            }
                            (None, false, _) => {
                                inline = Some(body);
                                break;
                            }
                            (test, true, clause) => {
                                let closes = test.is_none();
                                let mut next = clause.unwrap().clone();
                                next.test = test;
                                next.body = body.into();
                                kept.elif_else_clauses.push(next);
                                if closes {
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(body) = inline {
                        folded.extend(body);
                    } else if first.is_some() {
                        folded.push(ast::Stmt::If(kept));
                    }
                }
                ast::Stmt::Return(returned) => {
                    let mut returned = returned.clone();
                    if let Some(value) = &mut returned.value {
                        self.fold_expr(value, known);
                    }
                    folded.push(ast::Stmt::Return(returned));
                }
                _ => folded.push(statement.clone()),
            }
            if matches!(
                folded.last(),
                Some(ast::Stmt::Return(_) | ast::Stmt::Raise(_))
            ) {
                break;
            }
        }
        folded
    }

    /// Check the method body for one operand type and return its callable instance.
    fn special_instance(
        &mut self,
        class: usize,
        index: usize,
        operand: Type,
        at: &impl Ranged,
    ) -> Result<Instance, String> {
        let key = (class, index, operand);
        if let Some(instance) = self.helpers.special.borrow().get(&key) {
            return instance.ok_or_else(|| {
                error(
                    self.source,
                    at,
                    "a recursive special method needs a return annotation",
                )
            });
        }
        let classes = &self.classes.declarations;
        let record = &classes.definitions[class];
        let origin = record.method_origins[index];
        let module = origin.module;
        let source = &self.graph.modules[module].source;
        let mut definition: ast::StmtFunctionDef = (*record.methods[index].function).clone();
        let name = record.methods[index].name.to_string();
        let parameters = &definition.parameters;
        if parameters.posonlyargs.len() + parameters.args.len() != 2
            || parameters.len() != 2
            || parameters
                .iter_non_variadic_params()
                .any(|parameter| parameter.default.is_some())
            || definition.is_async
            || !definition.decorator_list.is_empty()
        {
            return Err(error(
                source,
                &definition,
                &format!("{name} must be a plain method taking self and one operand"),
            ));
        }
        let mut names: Vec<_> = parameters
            .iter_non_variadic_params()
            .map(|parameter| parameter.name().to_string())
            .collect();
        let other = names.pop().unwrap();
        let receiver = names.pop().unwrap();
        let annotation = definition.returns.take();
        for parameter in definition
            .parameters
            .posonlyargs
            .iter_mut()
            .chain(definition.parameters.args.iter_mut())
            .skip(1)
        {
            parameter.parameter.annotation = None;
        }

        let mut helper = Checker::new(
            self.graph,
            module,
            self.functions,
            self.classes,
            self.types,
            self.helpers,
            self.globals,
        );
        helper.frame = LexicalFrame::Named(definition.name.id.clone());
        helper.inference = self.inference;
        let rebinds = Rebinds {
            name: &other,
            found: Cell::new(false),
        };
        rebinds.visit_body(&mut definition.body);
        let known = Operands {
            receiver: &receiver,
            class,
            other: &other,
            operand,
            rebound: rebinds.found.get(),
        };
        definition.body = helper.fold_suite(&definition.body, &known).into();
        let sentinel = Sentinel::default();
        sentinel.visit_body(&mut definition.body);
        let outcome = match (sentinel.mentions.get(), sentinel.plain_returns.get()) {
            (false, _) => Outcome::Always,
            (true, true) => Outcome::Maybe,
            (true, false) => Outcome::Never,
        };
        let declared = annotation.as_deref().and_then(|annotation| {
            annotation_in_class(
                annotation,
                self.graph,
                module,
                classes,
                self.types,
                Some(class),
            )
            .ok()
        });
        let mut value = match (outcome, declared) {
            (Outcome::Never, _) => Some(Type::None),
            (_, Some(ty)) => Some(ty),
            (_, None) if comparison(&name) => Some(Type::Bool),
            (Outcome::Always, None) => None,
            // The operator normally builds a value of the class that declares it.
            (Outcome::Maybe, None) => Some(Type::Class(classes.ids[&origin])),
        };
        if comparison(&name) && value != Some(Type::Bool) && outcome != Outcome::Never {
            return Err(error(
                source,
                &definition,
                &format!("{name} must return bool"),
            ));
        }
        let returns = match (outcome, value) {
            (Outcome::Maybe, Some(ty)) => {
                if matches!(ty, Type::None | Type::Optional(_)) {
                    return Err(error(
                        source,
                        &definition,
                        &format!("{name} cannot return both None and NotImplemented"),
                    ));
                }
                self.types.optional(ty)
            }
            (_, Some(ty)) => ty,
            (_, None) => Type::None,
        };
        let mut signature = Signature {
            id: self.helpers.reserve(),
            physical_frame: false,
            asynchronous: false,
            parameter_declarations: Arc::from(Vec::new()),
            word_parameters: Arc::default(),
            params: [(receiver, classes.instance(class)), (other, operand)]
                .into_iter()
                .map(|(name, ty)| Parameter {
                    name,
                    ty,
                    kind: ParameterKind::PositionalOrKeyword,
                    default: None,
                    sign_only: false,
                })
                .collect(),
            returns,
            method: Some(records::MethodContext { class, index }),
        };
        let entry = |value: Option<Type>, returns| {
            value.map(|value| Instance {
                id: signature.id,
                returns,
                value,
                outcome,
            })
        };
        self.helpers
            .special
            .borrow_mut()
            .insert(key, entry(value, returns));
        let mut params = Vec::new();
        helper.bind_function_signature(&definition, &signature, |slot| params.push(slot))?;
        helper.inferred_returns = value.is_none().then(Vec::new);
        let mut body = self.inference.is_none().then(Vec::new);
        let falls = helper.function_body(&definition, &definition.body, body.as_mut(), None)?;
        if let Some(mut found) = helper.inferred_returns.take() {
            if falls || found.is_empty() {
                found.push(Type::None);
            }
            let result = found[0];
            if !found.iter().all(|&ty| ty == result) {
                return Err(error(
                    source,
                    &definition,
                    &format!("{name} needs a return annotation for its result types"),
                ));
            }
            value = Some(result);
            signature.returns = result;
        }
        if falls && (outcome != Outcome::Always || signature.returns != Type::None) {
            return Err(error(
                source,
                &definition,
                &format!("{name} must return on every path"),
            ));
        }
        helper.finish_region(Ok(()))?;
        let instance = entry(value, signature.returns).unwrap();
        self.helpers.special.borrow_mut().insert(key, Some(instance));
        if let Some(mut body) = body {
            helper.fault_frame(&mut body, &name, definition.start());
            self.helpers.finish(
                signature.id,
                comprehensions::Helper {
                    module,
                    function: ir::Function {
                        params,
                        returns: signature.returns,
                        locals: helper.locals,
                        body,
                    },
                    calls: helper.calls,
                    class_reads: helper.class_reads.into_inner(),
                    source_frame: true,
                },
            );
        }
        Ok(instance)
    }

    fn special_call(&mut self, instance: Instance, receiver: Expr, other: Expr) -> Expr {
        self.calls.insert(instance.id);
        Expr {
            ty: instance.returns,
            kind: ExprKind::Call(
                instance.id,
                ir::CallArgs::positional(vec![receiver, other]),
            ),
        }
    }

    fn special_join(
        &self,
        left: Expr,
        right: Expr,
        at: &impl Ranged,
    ) -> Result<(Expr, Expr), String> {
        if left.ty == right.ty {
            return Ok((left, right));
        }
        let ty = self.types.join(left.ty, right.ty).ok_or_else(|| {
            error(
                self.source,
                at,
                "special methods selected here must return one type",
            )
        })?;
        Ok((self.coerce(left, ty, at)?, self.coerce(right, ty, at)?))
    }

    /// Select the concrete class of a pure operand before choosing its methods.
    fn special_exact<R: Ranged>(
        &mut self,
        value: Expr,
        at: &R,
        invoke: &mut dyn FnMut(&mut Self, Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        match value.ty {
            Type::Class(base) if self.classes.has_concrete_subclasses(base) => {
                self.dispatch_record(base, value, at, |checker, _, view| invoke(checker, view))
            }
            Type::Optional(_) => {
                let payload = self.types.payload(value.ty).unwrap();
                let absent = invoke(self, Expr::none())?;
                let present = self.special_exact(
                    Expr {
                        ty: payload,
                        kind: ExprKind::Unwrap(Box::new(value.clone())),
                    },
                    at,
                    invoke,
                )?;
                let (absent, present) = self.special_join(absent, present, at)?;
                Ok(Expr {
                    ty: present.ty,
                    kind: ExprKind::Conditional(
                        Box::new(Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Builtin(Builtin::IsNone, vec![value]),
                        }),
                        Box::new(absent),
                        Box::new(present),
                    ),
                })
            }
            _ => invoke(self, value),
        }
    }

    /// Evaluate both operands once, left first, then lower each concrete pairing.
    fn special_operands<R: Ranged>(
        &mut self,
        left: Expr,
        right: Expr,
        at: &R,
        invoke: &mut dyn FnMut(&mut Self, &Expr, &Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let (left_slot, right_slot) = (self.hidden(left.ty), self.hidden(right.ty));
        let (left_value, right_value) = (self.local(left_slot), self.local(right_slot));
        let value = self.special_exact(left_value, at, &mut |checker, left| {
            checker.special_exact(right_value.clone(), at, &mut |checker, right| {
                invoke(checker, &left, &right)
            })
        })?;
        Ok(Expr::scope(
            vec![
                Statement::Assign(left_slot, left),
                Statement::Assign(right_slot, right),
            ],
            value,
            vec![left_slot, right_slot],
        ))
    }

    fn special_concrete(&self, ty: Type) -> Vec<Type> {
        match ty {
            Type::Class(base) => {
                let layouts: Vec<_> = self
                    .classes
                    .declarations
                    .concrete_layouts(base)
                    .map(Type::Class)
                    .collect();
                if layouts.is_empty() { vec![ty] } else { layouts }
            }
            Type::Optional(_) => {
                let mut types = self.special_concrete(self.types.payload(ty).unwrap());
                types.push(Type::None);
                types
            }
            _ => vec![ty],
        }
    }

    fn special_record(&self, ty: Type) -> bool {
        matches!(self.types.payload(ty).unwrap_or(ty), Type::Class(_))
    }

    fn comparison_step(&self, class: usize, name: &'static str, reflected: bool) -> Option<Step> {
        if let Some(index) = self.special_method(class, name) {
            return Some(Step::Method {
                reflected,
                index,
                negate: false,
            });
        }
        if name == "__ne__" {
            // object.__ne__ inverts the result of __eq__ unless it is NotImplemented.
            return self
                .special_method(class, "__eq__")
                .map(|index| Step::Method {
                    reflected,
                    index,
                    negate: true,
                });
        }
        if name == "__eq__" || !self.total_ordering(class) {
            return None;
        }
        ["__lt__", "__le__", "__gt__", "__ge__"]
            .into_iter()
            .find_map(|root| {
                self.special_method(class, root).map(|index| Step::Derived {
                    reflected,
                    index,
                    root,
                    name,
                })
            })
    }

    fn comparison_steps(&self, op: CmpOp, left: Type, right: Type) -> Vec<Step> {
        let Some(&(name, swapped, _)) = COMPARISONS.get(match op {
            CmpOp::Eq => 0,
            CmpOp::NotEq => 1,
            CmpOp::Lt => 2,
            CmpOp::LtE => 3,
            CmpOp::Gt => 4,
            CmpOp::GtE => 5,
            _ => usize::MAX,
        }) else {
            return Vec::new();
        };
        let class = |ty| match ty {
            Type::Class(class) => Some(class),
            _ => None,
        };
        let forward = class(left).and_then(|class| self.comparison_step(class, name, false));
        let reverse = class(right).and_then(|class| self.comparison_step(class, swapped, true));
        // A proper subclass on the right answers first.
        let priority = matches!((class(left), class(right)), (Some(left), Some(right))
            if left != right && self.classes.declarations.subclass(right, left));
        let order = if priority {
            [reverse, forward]
        } else {
            [forward, reverse]
        };
        order.into_iter().flatten().collect()
    }

    fn arithmetic_steps(
        &self,
        op: ast::Operator,
        in_place: bool,
        left: Type,
        right: Type,
    ) -> Vec<Step> {
        if op == ast::Operator::Mod && matches!(left, Type::Str | Type::Bytes) {
            // The string's own formatting operator accepts every right operand.
            return Vec::new();
        }
        let class = |ty| match ty {
            Type::Class(class) => Some(class),
            _ => None,
        };
        let stem = stem(op);
        let method = |reflected, index| Step::Method {
            reflected,
            index,
            negate: false,
        };
        let mut steps = Vec::new();
        if in_place
            && let Some(index) =
                class(left).and_then(|class| self.special_method(class, &format!("__i{stem}__")))
        {
            steps.push(method(false, index));
        }
        let forward =
            class(left).and_then(|class| self.special_method(class, &format!("__{stem}__")));
        let reflected = format!("__r{stem}__");
        let reverse = class(right)
            .filter(|&right| class(left) != Some(right))
            .and_then(|class| self.special_method(class, &reflected));
        // A proper subclass on the right answers first when it overrides the reflected method.
        let priority = match (class(left), class(right), reverse) {
            (Some(left), Some(right), Some(index)) => {
                let classes = &self.classes.declarations;
                classes.subclass(right, left)
                    && self.special_method(left, &reflected).is_none_or(|base| {
                        classes.definitions[left].method_origins[base]
                            != classes.definitions[right].method_origins[index]
                    })
            }
            _ => false,
        };
        let forward = forward.map(|index| method(false, index));
        let reverse = reverse.map(|index| method(true, index));
        if priority {
            steps.extend([reverse, forward].into_iter().flatten());
        } else {
            steps.extend([forward, reverse].into_iter().flatten());
        }
        steps
    }

    /// `==` on operands with no remaining user method.
    fn special_plain_equal(
        &mut self,
        left: &Expr,
        right: &Expr,
        negate: bool,
        identity: bool,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        if left.ty == Type::None && right.ty == Type::None {
            return Ok(Expr::boolean(!negate));
        }
        if !matches!((left.ty, right.ty), (Type::Class(_), Type::Class(_))) {
            // A record is neither equal nor identical to a value of a builtin class.
            return Ok(Expr::boolean(negate));
        }
        if identity {
            let op = if negate { CmpOp::IsNot } else { CmpOp::Is };
            return self.identity_values(left.clone(), right.clone(), op, at);
        }
        Ok(Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(
                vec![left.clone(), right.clone()],
                vec![if negate { CmpOp::NotEq } else { CmpOp::Eq }],
            ),
        })
    }

    fn special_equal(
        &mut self,
        left: &Expr,
        right: &Expr,
        negate: bool,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let op = if negate { CmpOp::NotEq } else { CmpOp::Eq };
        let steps = self.comparison_steps(op, left.ty, right.ty);
        if steps.is_empty() {
            return self.special_plain_equal(left, right, negate, false, at);
        }
        let hint = Cell::new(None);
        self.special_chain(&steps, left, right, Fallback::Identity(negate), &hint, at)
    }

    fn special_step_value(
        &mut self,
        step: Step,
        value: Expr,
        receiver: &Expr,
        other: &Expr,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let Step::Derived { root, name, .. } = step else {
            return Ok(match step {
                Step::Method { negate: true, .. } => Expr::not(value),
                _ => value,
            });
        };
        // functools.total_ordering derives the other three orderings from one root.
        let strict = |name: &str| matches!(name, "__lt__" | "__gt__");
        let less = |name: &str| matches!(name, "__lt__" | "__le__");
        if strict(root) != strict(name) && less(root) != less(name) {
            return Ok(Expr::not(value));
        }
        let combine = |all, first, second| Expr {
            ty: Type::Bool,
            kind: ExprKind::Boolean(all, vec![first, second]),
        };
        Ok(match (strict(root), less(root) == less(name)) {
            (true, false) => {
                let differs = self.special_equal(receiver, other, true, at)?;
                combine(true, Expr::not(value), differs)
            }
            (true, true) => {
                let equal = self.special_equal(receiver, other, false, at)?;
                combine(false, value, equal)
            }
            (false, true) => {
                let differs = self.special_equal(receiver, other, true, at)?;
                combine(true, value, differs)
            }
            (false, false) => {
                let equal = self.special_equal(receiver, other, false, at)?;
                combine(false, Expr::not(value), equal)
            }
        })
    }

    /// Apply the selected methods in protocol order to one concrete operand pairing.
    fn special_chain(
        &mut self,
        steps: &[Step],
        left: &Expr,
        right: &Expr,
        fallback: Fallback,
        hint: &Cell<Option<Type>>,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let mut plans = Vec::new();
        let mut result = None;
        for &step in steps {
            let (receiver, other) = if step.reflected() {
                (right, left)
            } else {
                (left, right)
            };
            let Type::Class(class) = receiver.ty else {
                unreachable!("a special method has a record receiver")
            };
            let instance = self.special_instance(class, step.index(), other.ty, at)?;
            if instance.outcome != Outcome::Never {
                let derived = !matches!(step, Step::Method { negate: false, .. });
                if derived && instance.value != Type::Bool {
                    return Err(error(self.source, at, "comparison methods must return bool"));
                }
                if result.is_some_and(|ty| ty != instance.value) {
                    return Err(error(
                        self.source,
                        at,
                        "special methods selected here must return one type",
                    ));
                }
                result = Some(instance.value);
            }
            plans.push((step, instance, receiver, other));
            if instance.outcome == Outcome::Always {
                break;
            }
        }
        if result.is_some() {
            hint.set(result);
        }
        let ty = result.or(hint.get()).unwrap_or(match fallback {
            Fallback::Identity(_) => Type::Bool,
            Fallback::Raise(_) => Type::None,
        });
        let mut rest = match fallback {
            Fallback::Identity(negate) => {
                self.special_plain_equal(left, right, negate, !steps.is_empty(), at)?
            }
            Fallback::Raise(message) => calls::type_error(ty, Vec::new(), message),
        };
        for (step, instance, receiver, other) in plans.into_iter().rev() {
            let call = self.special_call(instance, receiver.clone(), other.clone());
            rest = match instance.outcome {
                Outcome::Never => Expr::scope(vec![Statement::Expr(call)], rest, Vec::new()),
                Outcome::Always => self.special_step_value(step, call, receiver, other, at)?,
                Outcome::Maybe => {
                    let slot = self.hidden(instance.returns);
                    let local = self.local(slot);
                    let present = Expr {
                        ty: instance.value,
                        kind: ExprKind::Unwrap(Box::new(local.clone())),
                    };
                    let value = self.special_step_value(step, present, receiver, other, at)?;
                    Expr::scope(
                        vec![Statement::Assign(slot, call)],
                        Expr {
                            ty,
                            kind: ExprKind::Conditional(
                                Box::new(Expr {
                                    ty: Type::Bool,
                                    kind: ExprKind::Builtin(Builtin::IsNone, vec![local]),
                                }),
                                Box::new(rest),
                                Box::new(value),
                            ),
                        },
                        vec![slot],
                    )
                }
            };
        }
        Ok(rest)
    }

    fn special_applies(
        &self,
        left: Type,
        right: Type,
        steps: impl Fn(&Self, Type, Type) -> Vec<Step>,
    ) -> bool {
        (self.special_record(left) || self.special_record(right))
            && self.special_concrete(left).into_iter().any(|left| {
                self.special_concrete(right)
                    .into_iter()
                    .any(|right| !steps(self, left, right).is_empty())
            })
    }

    /// `left op right` or `left op= right` through a user-defined arithmetic method.
    pub(super) fn special_binary(
        &mut self,
        op: ast::Operator,
        in_place: bool,
        left: &Expr,
        right: &Expr,
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        if !self.special_applies(left.ty, right.ty, |checker, left, right| {
            checker.arithmetic_steps(op, in_place, left, right)
        }) {
            return Ok(None);
        }
        let hint = Cell::new(None);
        let untyped = Cell::new(false);
        let build = |checker: &mut Self| {
            checker.special_operands(left.clone(), right.clone(), at, &mut |checker, left, right| {
                let steps = checker.arithmetic_steps(op, in_place, left.ty, right.ty);
                let message = if op == ast::Operator::Mult
                    && (matches!(left.ty, Type::Str | Type::Bytes)
                        || checker.types.element(left.ty).is_some())
                {
                    // The sequence's own repetition reports the operand last.
                    format!(
                        "can't multiply sequence by non-int of type '{}'",
                        checker.special_type_name(right.ty)
                    )
                } else {
                    format!(
                        "unsupported operand type(s) for {}{}: '{}' and '{}'",
                        op.as_str(),
                        if in_place { "=" } else { "" },
                        checker.special_type_name(left.ty),
                        checker.special_type_name(right.ty),
                    )
                };
                let value =
                    checker.special_chain(&steps, left, right, Fallback::Raise(message), &hint, at)?;
                if hint.get().is_none() {
                    untyped.set(true);
                }
                Ok(value)
            })
        };
        let value = build(self)?;
        if untyped.get() && hint.get().is_some() {
            // A pairing that only raises takes the result type of the others.
            return build(self).map(Some);
        }
        Ok(Some(value))
    }

    fn special_compare(
        &mut self,
        op: CmpOp,
        left: Expr,
        right: Expr,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let hint = Cell::new(Some(Type::Bool));
        self.special_operands(left, right, at, &mut |checker, left, right| {
            let steps = checker.comparison_steps(op, left.ty, right.ty);
            let fallback = match op {
                CmpOp::Eq => Fallback::Identity(false),
                CmpOp::NotEq => Fallback::Identity(true),
                _ => Fallback::Raise(format!(
                    "'{}' not supported between instances of '{}' and '{}'",
                    op.as_str(),
                    checker.special_type_name(left.ty),
                    checker.special_type_name(right.ty),
                )),
            };
            checker.special_chain(&steps, left, right, fallback, &hint, at)
        })
    }

    /// A comparison whose operands define rich comparison methods.
    pub(super) fn special_comparison(
        &mut self,
        ops: &[CmpOp],
        values: &[Expr],
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        let applies = |checker: &Self, index: usize| {
            checker.special_applies(
                values[index].ty,
                values[index + 1].ty,
                |checker, left, right| checker.comparison_steps(ops[index], left, right),
            )
        };
        if !(0..ops.len()).any(|index| applies(self, index)) {
            return Ok(None);
        }
        if let ([op], [left, right]) = (ops, values) {
            return self
                .special_compare(*op, left.clone(), right.clone(), at)
                .map(Some);
        }
        if !(0..ops.len()).all(|index| applies(self, index)) {
            return Err(error(
                self.source,
                at,
                "a chained comparison must use special methods for every pair",
            ));
        }
        // Every operand of the chain is evaluated before the first comparison.
        let slots: Vec<_> = values.iter().map(|value| self.hidden(value.ty)).collect();
        let mut tests = Vec::new();
        for (index, &op) in ops.iter().enumerate() {
            let (left, right) = (self.local(slots[index]), self.local(slots[index + 1]));
            tests.push(self.special_compare(op, left, right, at)?);
        }
        Ok(Some(Expr::scope(
            slots
                .iter()
                .zip(values)
                .map(|(&slot, value)| Statement::Assign(slot, value.clone()))
                .collect(),
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Boolean(true, tests),
            },
            slots,
        )))
    }

    /// `receiver.__op__(other)` returns the method's own result; an absent result
    /// stands for `NotImplemented`.
    pub(super) fn special_explicit_call(
        &mut self,
        call: &ast::ExprCall,
        attribute: &ast::ExprAttribute,
        class: usize,
        receiver: &Expr,
    ) -> Result<Option<Expr>, String> {
        let name = attribute.attr.as_str();
        let Some(index) = self.special_method(class, name).filter(|&index| {
            templated(&self.classes.declarations.definitions[class], index)
        }) else {
            return Ok(None);
        };
        let ([argument], true) = (
            call.arguments.args.as_ref(),
            call.arguments.keywords.is_empty(),
        ) else {
            return Err(error(
                self.source,
                call,
                &format!("{name} takes one positional operand"),
            ));
        };
        let other = self.expr(argument)?;
        let (receiver_slot, other_slot) = (self.hidden(receiver.ty), self.hidden(other.ty));
        let (target, operand) = (self.local(receiver_slot), self.local(other_slot));
        let value = self.special_exact(operand, call, &mut |checker, other| {
            let instance = checker.special_instance(class, index, other.ty, call)?;
            Ok(checker.special_call(instance, target.clone(), other))
        })?;
        Ok(Some(Expr::scope(
            vec![
                Statement::Assign(receiver_slot, receiver.clone()),
                Statement::Assign(other_slot, other),
            ],
            value,
            vec![receiver_slot, other_slot],
        )))
    }

    /// The record class whose every concrete layout registers the method `name`.
    pub(super) fn special_slot(&self, ty: Type, name: &str) -> Option<usize> {
        let Type::Class(class) = ty else { return None };
        let mut layouts = self.classes.declarations.concrete_layouts(class).peekable();
        layouts.peek()?;
        layouts
            .all(|layout| self.classes.methods[layout].contains_key(name))
            .then_some(class)
    }

    /// `-value`, `+value` and `~value` through the operand's own method.
    pub(super) fn special_unary(
        &mut self,
        op: UnaryOp,
        value: &Expr,
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        let name = match op {
            UnaryOp::USub => "__neg__",
            UnaryOp::UAdd => "__pos__",
            UnaryOp::Invert => "__invert__",
            UnaryOp::Not => return Ok(None),
        };
        if self.special_slot(value.ty, name).is_none() {
            return Ok(None);
        }
        self.record_primitive(value.clone(), name, &[], at).map(Some)
    }

    /// Supply the declared defaults of trailing parameters the protocol call omits.
    fn special_arguments(&self, class: usize, name: &str, supplied: &[Expr]) -> Vec<Expr> {
        let mut arguments = supplied.to_vec();
        let parameters = &self.classes.methods[class][name].params;
        for parameter in parameters.iter().skip(1 + supplied.len()) {
            match &parameter.default {
                Some(default) => arguments.push(default.clone()),
                None => break,
            }
        }
        arguments
    }

    /// A builtin function whose first argument's class implements its protocol method.
    pub(super) fn special_builtin(
        &mut self,
        name: &str,
        args: &[Expr],
        call: &ast::ExprCall,
    ) -> Result<Option<Expr>, String> {
        let Some(value) = args.first() else {
            return Ok(None);
        };
        if !matches!(value.ty, Type::Class(_)) || !self.unshadowed_builtin(&call.func, name) {
            return Ok(None);
        }
        let has = |checker: &Self, method| checker.special_slot(value.ty, method);
        let (method, result) = match (name, args.len()) {
            ("hash", 1) if has(self, "__hash__").is_some() => ("__hash__", Type::Int),
            ("len", 1)
                if has(self, "__len__").is_some() && self.mapping_class(value.ty).is_none() =>
            {
                return self.mapping_length(value.clone(), call).map(Some);
            }
            ("int", 1) if has(self, "__int__").is_some() => ("__int__", Type::Int),
            ("float", 1) if has(self, "__float__").is_some() => ("__float__", Type::Float),
            ("bytes", 1) if has(self, "__bytes__").is_some() => ("__bytes__", Type::Bytes),
            ("reversed", 1) if has(self, "__reversed__").is_some() => {
                return self
                    .record_primitive(value.clone(), "__reversed__", &[], call)
                    .map(Some);
            }
            ("round", 1 | 2) => {
                let Some(class) = has(self, "__round__") else {
                    return Ok(None);
                };
                let arguments = self.special_arguments(class, "__round__", &args[1..]);
                return self
                    .record_primitive(value.clone(), "__round__", &arguments, call)
                    .map(Some);
            }
            ("format", 1 | 2) if has(self, "__format__").is_some() => {
                let spec = args
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| unpacking::string(""));
                let text = self.record_primitive(value.clone(), "__format__", &[spec], call)?;
                self.expect(Type::Str, text.ty, call)?;
                return Ok(Some(text));
            }
            _ => return Ok(None),
        };
        let mut converted = self.record_primitive(value.clone(), method, &[], call)?;
        if result == Type::Int && converted.ty == Type::Bool {
            converted = Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![converted]),
            };
        }
        self.expect(result, converted.ty, call)?;
        if name != "hash" {
            return Ok(Some(converted));
        }
        // hash() never returns -1, which reports an error inside CPython.
        let slot = self.hidden(Type::Int);
        let reserved = pipelines::compare(Compare::Equal, self.local(slot), Expr::integer(-1));
        Ok(Some(Expr::scope(
            vec![Statement::Assign(slot, converted)],
            Expr {
                ty: Type::Int,
                kind: ExprKind::Conditional(
                    Box::new(reserved),
                    Box::new(Expr::integer(-2)),
                    Box::new(self.local(slot)),
                ),
            },
            Vec::new(),
        )))
    }

    /// A formatted field or `format()` of a record with its own `__format__`.
    pub(super) fn special_formatted(
        &mut self,
        value: &Expr,
        spec: &str,
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        if self.special_slot(value.ty, "__format__").is_none() {
            return Ok(None);
        }
        let text =
            self.record_primitive(value.clone(), "__format__", &[unpacking::string(spec)], at)?;
        self.expect(Type::Str, text.ty, at)?;
        Ok(Some(text))
    }

    /// `key in container` through the container's own `__contains__`.
    pub(super) fn special_membership(
        &mut self,
        key: &Expr,
        container: &Expr,
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        if let Some(element) = self.types.element(container.ty) {
            return self.special_list_membership(key, container, element, at);
        }
        let Type::Class(base) = container.ty else {
            return Ok(None);
        };
        if self.classes.declarations.definitions[base].mapping
            || !self.special_concrete(container.ty).into_iter().all(|ty| {
                matches!(ty, Type::Class(class)
                    if self.special_method(class, "__contains__").is_some())
            })
        {
            return Ok(None);
        }
        // The needle is evaluated before the container.
        let (key_slot, owner_slot) = (self.hidden(key.ty), self.hidden(container.ty));
        let (needle, owner) = (self.local(key_slot), self.local(owner_slot));
        let value = self.special_exact(owner, at, &mut |checker, owner| {
            checker.special_exact(needle.clone(), at, &mut |checker, needle| {
                let Type::Class(class) = owner.ty else {
                    unreachable!("the container is a record")
                };
                let index = checker.special_method(class, "__contains__").unwrap();
                let instance = checker.special_instance(class, index, needle.ty, at)?;
                if instance.outcome != Outcome::Always {
                    return Err(error(
                        checker.source,
                        at,
                        "__contains__ cannot return NotImplemented",
                    ));
                }
                let found = checker.special_call(instance, owner.clone(), needle);
                checker.test_truth(found, at)
            })
        })?;
        Ok(Some(Expr::scope(
            vec![
                Statement::Assign(key_slot, key.clone()),
                Statement::Assign(owner_slot, container.clone()),
            ],
            value,
            vec![key_slot, owner_slot],
        )))
    }

    /// `needle in items` for a list of records: each item is tested by identity and
    /// then with `item == needle`, as `list.__contains__` does.
    fn special_list_membership(
        &mut self,
        key: &Expr,
        container: &Expr,
        element: Type,
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        if !matches!((element, key.ty), (Type::Class(_), Type::Class(_)))
            || !self.special_applies(element, key.ty, |checker, left, right| {
                checker.comparison_steps(CmpOp::Eq, left, right)
            })
        {
            return Ok(None);
        }
        let (key_slot, owner_slot) = (self.hidden(key.ty), self.hidden(container.ty));
        let (cursor, item, found) = (
            self.hidden(Type::Int),
            self.hidden(element),
            self.hidden(Type::Bool),
        );
        let length = Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Len, vec![self.local(owner_slot)]),
        };
        let equal = self.special_compare(CmpOp::Eq, self.local(item), self.local(key_slot), at)?;
        let hit = vec![
            Statement::Assign(found, Expr::boolean(true)),
            Statement::Assign(cursor, length.clone()),
        ];
        let advance = Statement::Assign(
            cursor,
            Expr {
                ty: Type::Int,
                kind: ExprKind::Binary(
                    Binary::Add,
                    Box::new(self.local(cursor)),
                    Box::new(Expr::integer(1)),
                ),
            },
        );
        let mut test = Statement::If(equal, hit.clone(), vec![advance]);
        if let Ok(same) =
            self.identity_values(self.local(item), self.local(key_slot), CmpOp::Is, at)
        {
            test = Statement::If(same, hit, vec![test]);
        }
        Ok(Some(Expr::scope(
            vec![
                Statement::Assign(key_slot, key.clone()),
                Statement::Assign(owner_slot, container.clone()),
                Statement::Assign(found, Expr::boolean(false)),
                Statement::Assign(cursor, Expr::integer(0)),
                Statement::While(
                    pipelines::compare(Compare::Less, self.local(cursor), length),
                    vec![
                        Statement::Assign(
                            item,
                            Expr {
                                ty: element,
                                kind: ExprKind::Builtin(
                                    Builtin::ListGet(None),
                                    vec![self.local(owner_slot), self.local(cursor)],
                                ),
                            },
                        ),
                        test,
                    ],
                    Vec::new(),
                ),
            ],
            self.local(found),
            vec![key_slot, owner_slot, cursor, item],
        )))
    }

    /// A fixed tuple of immutable scalars, which the runtime hashes field by field.
    pub(super) fn special_hashable_tuple(&self, ty: Type) -> bool {
        self.types.fields(ty).is_some_and(|fields| {
            !fields.is_empty()
                && fields.into_iter().all(|field| {
                    let field = self.types.payload(field).unwrap_or(field);
                    matches!(field, Type::Int | Type::Bool | Type::Str | Type::Bytes)
                        || self.special_hashable_tuple(field)
                })
        })
    }

    /// Whether sorting values of this type calls a user-defined `<`.
    pub(super) fn special_ordered(&self, element: Type) -> bool {
        self.special_applies(element, element, |checker, left, right| {
            checker.comparison_steps(CmpOp::Lt, left, right)
        })
    }

    /// A `(left, right) -> int` comparator that orders two records with their own `<`.
    pub(super) fn special_comparator(
        &mut self,
        element: Type,
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        if !self.special_ordered(element) {
            return Ok(None);
        }
        let id = self.helpers.reserve();
        let mut helper = Checker::new(
            self.graph,
            self.module,
            self.functions,
            self.classes,
            self.types,
            self.helpers,
            self.globals,
        );
        helper.inference = self.inference;
        let (left, right) = (helper.hidden(element), helper.hidden(element));
        let (first, second) = (helper.local(left), helper.local(right));
        let less = helper.special_compare(CmpOp::Lt, first.clone(), second.clone(), at)?;
        let greater = helper.special_compare(CmpOp::Lt, second, first, at)?;
        let choose = |test, yes, no| Expr {
            ty: Type::Int,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        };
        let order = choose(
            less,
            Expr::integer(-1),
            choose(greater, Expr::integer(1), Expr::integer(0)),
        );
        self.helpers.finish(
            id,
            comprehensions::Helper {
                module: self.module,
                function: ir::Function {
                    params: vec![left, right],
                    returns: Type::Int,
                    locals: helper.locals,
                    body: vec![Statement::Return(order)],
                },
                calls: helper.calls,
                class_reads: helper.class_reads.into_inner(),
                source_frame: false,
            },
        );
        self.calls.insert(id);
        Ok(Some(Expr {
            ty: self.types.callable(vec![element, element], Type::Int),
            kind: ExprKind::Callable {
                function: id,
                receiver: None,
            },
        }))
    }

    /// `min` and `max` of records ordered by their own `<` and `>`.
    pub(super) fn special_extremum(
        &mut self,
        call: &ast::ExprCall,
        minimum: bool,
    ) -> Result<Option<Expr>, String> {
        fn plain(expression: &ast::Expr) -> bool {
            match expression {
                ast::Expr::Name(_) => true,
                ast::Expr::Attribute(attribute) => plain(&attribute.value),
                _ => false,
            }
        }
        let arguments = &call.arguments;
        let name = if minimum { "min" } else { "max" };
        if !arguments.keywords.is_empty()
            || arguments.args.is_empty()
            || !arguments.args.iter().all(plain)
            || !self.unshadowed_builtin(&call.func, name)
        {
            return Ok(None);
        }
        // Reading a name or an attribute again has no effect, so the ordinary
        // lowering can still evaluate these arguments when no record is involved.
        let values = arguments
            .args
            .iter()
            .map(|argument| self.expr(argument))
            .collect::<Result<Vec<_>, _>>()?;
        let op = if minimum { CmpOp::Lt } else { CmpOp::Gt };
        let ordered = |checker: &Self, ty| {
            matches!(ty, Type::Class(_))
                && checker.special_applies(ty, ty, |checker, left, right| {
                    checker.comparison_steps(op, left, right)
                })
        };
        let (element, list) = match values.as_slice() {
            [list] => match self.types.element(list.ty) {
                Some(element) => (element, true),
                None => return Ok(None),
            },
            [first, rest @ ..] if rest.iter().all(|value| value.ty == first.ty) => {
                (first.ty, false)
            }
            _ => return Ok(None),
        };
        if !ordered(self, element) {
            return Ok(None);
        }
        let best = self.hidden(element);
        let mut body = Vec::new();
        let mut clear = Vec::new();
        if list {
            let source = self.hidden(values[0].ty);
            clear.push(source);
            body.push(Statement::Assign(source, values.into_iter().next().unwrap()));
            let length = Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Len, vec![self.local(source)]),
            };
            let empty = pipelines::compare(Compare::Equal, length.clone(), Expr::integer(0));
            let message = format!("{name}() iterable argument is empty");
            let mut failure = calls::type_error(Type::None, Vec::new(), message);
            if let ExprKind::Builtin(_, operands) = &mut failure.kind
                && let Some(Expr {
                    kind: ExprKind::Exception { kind, .. },
                    ..
                }) = operands.last_mut()
            {
                *kind = exception_kind("ValueError").unwrap();
            }
            body.push(Statement::If(
                empty,
                vec![Statement::Expr(failure)],
                Vec::new(),
            ));
            let item_at = |checker: &Self, index: Expr| Expr {
                ty: element,
                kind: ExprKind::Builtin(
                    Builtin::ListGet(None),
                    vec![checker.local(source), index],
                ),
            };
            body.push(Statement::Assign(best, item_at(self, Expr::integer(0))));
            let (cursor, item) = (self.hidden(Type::Int), self.hidden(element));
            clear.extend([cursor, item]);
            let better = self.special_compare(op, self.local(item), self.local(best), call)?;
            body.push(Statement::Assign(cursor, Expr::integer(1)));
            body.push(Statement::While(
                pipelines::compare(Compare::Less, self.local(cursor), length),
                vec![
                    Statement::Assign(item, item_at(self, self.local(cursor))),
                    Statement::If(
                        better,
                        vec![Statement::Assign(best, self.local(item))],
                        Vec::new(),
                    ),
                    Statement::Assign(
                        cursor,
                        Expr {
                            ty: Type::Int,
                            kind: ExprKind::Binary(
                                Binary::Add,
                                Box::new(self.local(cursor)),
                                Box::new(Expr::integer(1)),
                            ),
                        },
                    ),
                ],
                Vec::new(),
            ));
        } else {
            let mut values = values.into_iter();
            body.push(Statement::Assign(best, values.next().unwrap()));
            for value in values {
                let slot = self.hidden(element);
                clear.push(slot);
                body.push(Statement::Assign(slot, value));
                let better = self.special_compare(op, self.local(slot), self.local(best), call)?;
                body.push(Statement::If(
                    better,
                    vec![Statement::Assign(best, self.local(slot))],
                    Vec::new(),
                ));
            }
        }
        Ok(Some(Expr::scope(body, self.local(best), clear)))
    }
}
