//! Reads of a `T | None` field that an `is not None` test has proved present.
//!
//! `receiver.field is not None` says nothing about the field once other code has
//! run. The walk follows the tested region in evaluation order and keeps the
//! fact only while nothing it cannot see runs: the fact ends at any operation
//! that may call user code, at any store to an attribute of that name, whatever
//! the receiver, and at a rebinding of the receiver.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr};

#[derive(Clone)]
struct Fact<'a> {
    id: u32,
    receiver: &'a str,
    field: &'a str,
}

struct Walk<'c, 'k, 'a> {
    checker: &'c Checker<'k>,
    facts: Vec<Fact<'a>>,
    issued: u32,
    /// Every fact that an operation ended. A loop needs to know that nothing in
    /// its body ends a fact it relies on at the top of the next round.
    ended: Vec<u32>,
    reads: Vec<TextRange>,
}

/// `name.field is None` or `name.field is not None`, and whether it tests presence.
fn none_test(expression: &ast::Expr) -> Option<(&ast::ExprAttribute, bool)> {
    let ast::Expr::Compare(compare) = expression else {
        return None;
    };
    let ([op], [left, right]) = (&*compare.ops, &*compare.operands) else {
        return None;
    };
    let present = match op {
        ast::CmpOp::IsNot => true,
        ast::CmpOp::Is => false,
        _ => return None,
    };
    let ast::Expr::Attribute(attribute) = left else {
        return None;
    };
    (right.is_none_literal_expr() && attribute.value.is_name_expr()).then_some((attribute, present))
}

struct Tests(bool);

impl<'a> Visitor<'a> for Tests {
    fn visit_expr(&mut self, expression: &'a ast::Expr) {
        if none_test(expression).is_some() {
            self.0 = true;
        } else if !self.0 {
            walk_expr(self, expression);
        }
    }
}

fn tests_a_field(expression: &ast::Expr) -> bool {
    let mut tests = Tests(false);
    tests.visit_expr(expression);
    tests.0
}

/// The expressions an f-string interpolates.
struct Interpolated<'a>(Vec<&'a ast::Expr>);

impl<'a> Visitor<'a> for Interpolated<'a> {
    fn visit_expr(&mut self, expression: &'a ast::Expr) {
        self.0.push(expression);
    }
}

/// The result of a method of a built-in value, where a later operation needs it.
fn method_result(types: &Types, receiver: Type, method: &str) -> Option<Type> {
    match (receiver, method) {
        (
            Type::Str | Type::Bytes,
            "startswith" | "endswith" | "isupper" | "islower" | "isalpha" | "isdigit" | "isspace"
            | "isalnum" | "isascii" | "isnumeric" | "isdecimal" | "isidentifier" | "isprintable"
            | "istitle",
        ) => Some(Type::Bool),
        (
            Type::Str | Type::Bytes,
            "lower" | "upper" | "strip" | "lstrip" | "rstrip" | "title" | "capitalize" | "casefold"
            | "swapcase" | "replace" | "removeprefix" | "removesuffix" | "join" | "center" | "ljust"
            | "rjust" | "zfill" | "expandtabs",
        ) => Some(receiver),
        (Type::Str | Type::Bytes, "find" | "rfind" | "index" | "rindex" | "count") => {
            Some(Type::Int)
        }
        // A view yields only what the dictionary holds.
        (_, "items" | "keys" | "values") if types.mapping(receiver).is_some() => Some(receiver),
        _ => None,
    }
}

/// A built-in function that runs no user code on built-in arguments, and its result if known.
fn builtin_result(name: &str) -> Option<Option<Type>> {
    Some(match name {
        "len" | "ord" | "int" | "hash" => Some(Type::Int),
        "float" => Some(Type::Float),
        "bool" => Some(Type::Bool),
        "str" | "chr" | "repr" => Some(Type::Str),
        "range" => Some(Type::Range),
        // Built-in operands are written without a `__str__` of the program's.
        "print" => Some(Type::None),
        "abs" | "min" | "max" | "round" | "sorted" | "sum" | "list" | "tuple" | "enumerate"
        | "zip" | "reversed" => None,
        _ => return None,
    })
}

fn arithmetic_result(op: ast::Operator, left: Type, right: Type) -> Option<Type> {
    let number = |ty| matches!(ty, Type::Int | Type::Bool);
    match (left, right) {
        (left, right) if number(left) && number(right) => Some(if op == ast::Operator::Div {
            Type::Float
        } else {
            Type::Int
        }),
        (Type::Float, right) if number(right) || right == Type::Float => Some(Type::Float),
        (left, Type::Float) if number(left) => Some(Type::Float),
        (Type::Str, _) if matches!(op, ast::Operator::Add | ast::Operator::Mult | ast::Operator::Mod) => {
            Some(Type::Str)
        }
        _ => None,
    }
}

impl<'a> Walk<'_, '_, 'a> {
    fn end_all(&mut self) {
        self.ended.extend(self.facts.drain(..).map(|fact| fact.id));
    }

    fn end_where(&mut self, ends: impl Fn(&Fact<'a>) -> bool) {
        let ended = &mut self.ended;
        self.facts.retain(|fact| {
            let end = ends(fact);
            if end {
                ended.push(fact.id);
            }
            !end
        });
    }

    fn ids(&self) -> Vec<u32> {
        self.facts.iter().map(|fact| fact.id).collect()
    }

    /// Leave a scope whose outcome is unknown. Nothing ended here.
    fn keep(&mut self, ids: &[u32]) {
        self.facts.retain(|fact| ids.contains(&fact.id));
    }

    /// Truth, comparison, hashing, formatting and iteration of these values run no user code.
    fn plain(&self, ty: Type) -> bool {
        let types = &self.checker.types;
        match ty {
            Type::Int
            | Type::Float
            | Type::Bool
            | Type::Str
            | Type::StrLiteral(_)
            | Type::Bytes
            | Type::None
            | Type::Range
            | Type::ListInt
            | Type::FrozenStrings => true,
            Type::Optional(_) => types.payload(ty).is_some_and(|inner| self.plain(inner)),
            Type::Tuple(_) => types
                .fields(ty)
                .is_some_and(|fields| fields.into_iter().all(|field| self.plain(field))),
            Type::List(_) => types.element(ty).is_some_and(|member| self.plain(member)),
            Type::Set(_) => types
                .set_element(ty)
                .or_else(|| types.frozen_set_element(ty))
                .is_some_and(|member| self.plain(member)),
            Type::Dict(_) => types
                .mapping(ty)
                .is_some_and(|(key, value)| self.plain(key) && self.plain(value)),
            _ => false,
        }
    }

    fn plain_value(&mut self, expression: &'a ast::Expr) -> bool {
        let ty = self.expr(expression);
        ty.is_some_and(|ty| self.plain(ty))
    }

    /// Walk a test and leave the facts that hold when it comes out `truth`.
    fn condition(&mut self, expression: &'a ast::Expr, truth: bool) {
        match expression {
            ast::Expr::UnaryOp(unary) if unary.op == ast::UnaryOp::Not => {
                self.condition(&unary.operand, !truth);
            }
            ast::Expr::BoolOp(boolean) => self.boolean(boolean, truth),
            _ => {
                if let Some((attribute, present)) = none_test(expression) {
                    // The tested read keeps its declared type.
                    if present == truth
                        && let Some(receiver) = attribute.value.as_name_expr()
                    {
                        self.issued += 1;
                        self.facts.push(Fact {
                            id: self.issued,
                            receiver: receiver.id.as_str(),
                            field: attribute.attr.as_str(),
                        });
                    }
                } else if !self.plain_value(expression) {
                    self.end_all();
                }
            }
        }
    }

    fn boolean(&mut self, boolean: &'a ast::ExprBoolOp, truth: bool) {
        let and = boolean.op == ast::BoolOp::And;
        let entry = self.ids();
        // Each operand runs only after every earlier one came out `and`.
        for value in &boolean.values {
            self.condition(value, and);
        }
        if truth != and {
            self.keep(&entry);
        }
    }

    fn conditional(&mut self, value: &'a ast::ExprIf) -> Option<Type> {
        let (entry, known) = (self.facts.clone(), self.ids());
        self.condition(&value.test, true);
        let body = self.expr(&value.body);
        let first = self.ids();
        self.facts = entry;
        self.condition(&value.test, false);
        let orelse = self.expr(&value.orelse);
        self.facts
            .retain(|fact| known.contains(&fact.id) && first.contains(&fact.id));
        body.filter(|_| body == orelse)
    }

    fn attribute(&mut self, attribute: &'a ast::ExprAttribute) -> Option<Type> {
        let owner = self.expr(&attribute.value);
        let field = attribute.attr.as_str();
        if let Some(Type::Class(class)) = owner
            && let Some(ty) = self.checker.stored_attribute(class, field)
        {
            if let Some(receiver) = attribute.value.as_name_expr()
                && self
                    .facts
                    .iter()
                    .any(|fact| fact.receiver == receiver.id.as_str() && fact.field == field)
                && let Some(payload) = self.checker.types.payload(ty)
            {
                self.reads.push(attribute.range());
                return Some(payload);
            }
            return Some(ty);
        }
        // A module's attribute is a plain load. Any other may be a property.
        if !matches!(
            self.checker.resolve(&attribute.value),
            Some(Binding::Module(_))
        ) {
            self.end_all();
        }
        None
    }

    fn call(&mut self, call: &'a ast::ExprCall) -> Option<Type> {
        let receiver = match &*call.func {
            ast::Expr::Attribute(method) => self.expr(&method.value),
            ast::Expr::Name(_) => None,
            callee => self.expr(callee),
        };
        let mut plain = true;
        for argument in &call.arguments.args {
            plain &= self.plain_value(argument) && !argument.is_starred_expr();
        }
        for keyword in &call.arguments.keywords {
            plain &= self.plain_value(&keyword.value) && keyword.arg.is_some();
        }
        let result = match &*call.func {
            ast::Expr::Name(name) if self.checker.unshadowed_builtin(&call.func, name.id.as_str()) => {
                if name.id.as_str() == "isinstance" {
                    // The class of a value is read without running its code.
                    Some(Some(Type::Bool))
                } else {
                    builtin_result(name.id.as_str()).filter(|_| plain)
                }
            }
            ast::Expr::Attribute(method) => receiver
                .filter(|&ty| plain && self.plain(ty))
                .map(|ty| method_result(&self.checker.types, ty, method.attr.as_str())),
            _ => None,
        };
        result.unwrap_or_else(|| {
            self.end_all();
            None
        })
    }

    fn expr(&mut self, expression: &'a ast::Expr) -> Option<Type> {
        match expression {
            ast::Expr::NoneLiteral(_) => Some(Type::None),
            ast::Expr::BooleanLiteral(_) => Some(Type::Bool),
            ast::Expr::StringLiteral(_) => Some(Type::Str),
            ast::Expr::BytesLiteral(_) => Some(Type::Bytes),
            ast::Expr::NumberLiteral(number) => match number.value {
                ast::Number::Int(_) => Some(Type::Int),
                ast::Number::Float(_) => Some(Type::Float),
                ast::Number::Complex { .. } => None,
            },
            ast::Expr::Name(name) => self
                .checker
                .names
                .get(name.id.as_str())
                .map(|&slot| self.checker.locals[slot]),
            ast::Expr::Attribute(attribute) => self.attribute(attribute),
            ast::Expr::BoolOp(boolean) => {
                // Which operand ended the chain is unknown here.
                self.boolean(boolean, boolean.op != ast::BoolOp::And);
                None
            }
            ast::Expr::If(value) => self.conditional(value),
            ast::Expr::UnaryOp(unary) => match self.expr(&unary.operand) {
                Some(ty) if self.plain(ty) => Some(match unary.op {
                    ast::UnaryOp::Not => Type::Bool,
                    _ if ty == Type::Bool => Type::Int,
                    _ => ty,
                }),
                _ => {
                    self.end_all();
                    None
                }
            },
            ast::Expr::BinOp(binary) => {
                match (self.expr(&binary.left), self.expr(&binary.right)) {
                    (Some(left), Some(right)) if self.plain(left) && self.plain(right) => {
                        arithmetic_result(binary.op, left, right)
                    }
                    _ => {
                        self.end_all();
                        None
                    }
                }
            }
            ast::Expr::Compare(compare) => {
                let mut plain = true;
                for operand in &compare.operands {
                    plain &= self.plain_value(operand);
                }
                let identity = compare
                    .ops
                    .iter()
                    .all(|op| matches!(op, ast::CmpOp::Is | ast::CmpOp::IsNot));
                if !(plain || identity) {
                    self.end_all();
                    return None;
                }
                Some(Type::Bool)
            }
            ast::Expr::Subscript(subscript) => {
                let container = self.expr(&subscript.value);
                let mut plain = true;
                let sliced = match &*subscript.slice {
                    ast::Expr::Slice(slice) => {
                        for bound in [&slice.lower, &slice.upper, &slice.step].into_iter().flatten() {
                            plain &= self.plain_value(bound);
                        }
                        true
                    }
                    index => {
                        plain = self.plain_value(index);
                        false
                    }
                };
                match container {
                    Some(ty) if plain && self.plain(ty) => {
                        let types = &self.checker.types;
                        if sliced || ty == Type::Str {
                            Some(ty)
                        } else {
                            types
                                .mapping(ty)
                                .map(|(_, value)| value)
                                .or_else(|| types.element(ty))
                        }
                    }
                    _ => {
                        self.end_all();
                        None
                    }
                }
            }
            ast::Expr::Call(call) => self.call(call),
            ast::Expr::FString(_) => {
                let mut parts = Interpolated(Vec::new());
                walk_expr(&mut parts, expression);
                for part in parts.0 {
                    if !self.plain_value(part) {
                        self.end_all();
                    }
                }
                Some(Type::Str)
            }
            ast::Expr::Tuple(ast::ExprTuple { elts, .. })
            | ast::Expr::List(ast::ExprList { elts, .. }) => {
                for member in elts {
                    self.expr(member);
                }
                None
            }
            ast::Expr::Set(set) => {
                for member in &set.elts {
                    if !self.plain_value(member) {
                        self.end_all();
                    }
                }
                None
            }
            ast::Expr::Dict(dict) => {
                for item in &dict.items {
                    if !item.key.as_ref().is_some_and(|key| self.plain_value(key)) {
                        self.end_all();
                    }
                    self.expr(&item.value);
                }
                None
            }
            ast::Expr::Starred(starred) => {
                if !self.plain_value(&starred.value) {
                    self.end_all();
                }
                None
            }
            ast::Expr::Named(named) => {
                let ty = self.expr(&named.value);
                self.store(&named.target);
                ty
            }
            // Its body runs when it is called, and a call ends every fact.
            ast::Expr::Lambda(_) => None,
            _ => {
                self.end_all();
                None
            }
        }
    }

    fn store(&mut self, target: &'a ast::Expr) {
        match target {
            ast::Expr::Name(name) => self.end_where(|fact| fact.receiver == name.id.as_str()),
            ast::Expr::Attribute(attribute) => {
                let owner = self.expr(&attribute.value);
                let field = attribute.attr.as_str();
                if matches!(owner, Some(Type::Class(class)) if self.checker.stored_attribute(class, field).is_some())
                {
                    self.end_where(|fact| fact.field == field);
                } else {
                    self.end_all();
                }
            }
            ast::Expr::Subscript(subscript) => {
                let container = self.plain_value(&subscript.value);
                if subscript.slice.is_slice_expr()
                    || !(self.plain_value(&subscript.slice) && container)
                {
                    self.end_all();
                }
            }
            ast::Expr::Tuple(ast::ExprTuple { elts, .. })
            | ast::Expr::List(ast::ExprList { elts, .. }) => {
                for member in elts {
                    self.store(member);
                }
            }
            ast::Expr::Starred(starred) => self.store(&starred.value),
            _ => self.end_all(),
        }
    }

    fn assigned(&mut self, value: &'a ast::Expr, targets: impl Iterator<Item = &'a ast::Expr>) {
        let mark = self.reads.len();
        let ty = self.expr(value);
        // A name bound to the bare field keeps the declared type, so it can hold None later.
        if matches!(value, ast::Expr::Attribute(read) if read.value.is_name_expr()) {
            self.reads.truncate(mark);
        }
        for target in targets {
            if matches!(target, ast::Expr::Tuple(_) | ast::Expr::List(_))
                && !ty.is_some_and(|ty| self.plain(ty))
            {
                self.end_all();
            }
            self.store(target);
        }
    }

    /// A loop body runs again after everything in it, so a fact that anything
    /// in the loop ends is not known at the top of the body.
    fn repeated(&mut self, test: Option<&'a ast::Expr>, body: &'a [ast::Stmt]) {
        let (entry, reads, mark) = (self.facts.clone(), self.reads.len(), self.ended.len());
        for collect in [false, true] {
            if let Some(test) = test {
                self.condition(test, true);
            }
            self.statements(body);
            if collect {
                break;
            }
            self.reads.truncate(reads);
            self.facts = entry
                .iter()
                .filter(|fact| !self.ended[mark..].contains(&fact.id))
                .cloned()
                .collect();
        }
        let ended = &self.ended[mark..];
        self.facts = entry
            .into_iter()
            .filter(|fact| !ended.contains(&fact.id))
            .collect();
    }

    fn iterates_plainly(&mut self, iterable: &'a ast::Expr) -> bool {
        if let ast::Expr::Call(call) = iterable
            && call.arguments.keywords.is_empty()
            && ["range", "enumerate", "zip", "reversed", "sorted"]
                .iter()
                .any(|name| self.checker.unshadowed_builtin(&call.func, name))
        {
            let mut plain = true;
            for argument in &call.arguments.args {
                plain &= self.plain_value(argument);
            }
            return plain;
        }
        self.plain_value(iterable)
    }

    /// Whether control reaches the statement after the `if`.
    fn branch(&mut self, branch: &'a ast::StmtIf) -> bool {
        let mut ends = Vec::new();
        let entry = self.facts.clone();
        self.condition(&branch.test, true);
        if self.statements(&branch.body) {
            ends.push(self.facts.clone());
        }
        // Each later clause runs after every earlier test came out false.
        self.facts = entry;
        self.condition(&branch.test, false);
        let mut closed = false;
        for clause in &branch.elif_else_clauses {
            let Some(test) = &clause.test else {
                closed = true;
                if self.statements(&clause.body) {
                    ends.push(self.facts.clone());
                }
                break;
            };
            let before = self.facts.clone();
            self.condition(test, true);
            if self.statements(&clause.body) {
                ends.push(self.facts.clone());
            }
            self.facts = before;
            self.condition(test, false);
        }
        if !closed {
            ends.push(std::mem::take(&mut self.facts));
        }
        let Some((first, rest)) = ends.split_first() else {
            return false;
        };
        self.facts = first
            .iter()
            .filter(|fact| rest.iter().all(|end| end.iter().any(|other| other.id == fact.id)))
            .cloned()
            .collect();
        true
    }

    /// Whether control reaches the end of the suite.
    fn statements(&mut self, body: &'a [ast::Stmt]) -> bool {
        body.iter().all(|statement| self.statement(statement))
    }

    /// Whether control reaches the next statement.
    fn statement(&mut self, statement: &'a ast::Stmt) -> bool {
        match statement {
            ast::Stmt::Expr(value) => {
                self.expr(&value.value);
            }
            ast::Stmt::Assign(assign) => self.assigned(&assign.value, assign.targets.iter()),
            ast::Stmt::AnnAssign(assign) => {
                if let Some(value) = &assign.value {
                    self.assigned(value, std::iter::once(&*assign.target));
                }
            }
            ast::Stmt::AugAssign(assign) => {
                let plain = self.plain_value(&assign.value);
                match &*assign.target {
                    ast::Expr::Name(name)
                        if plain
                            && self
                                .checker
                                .names
                                .get(name.id.as_str())
                                .is_some_and(|&slot| self.plain(self.checker.locals[slot])) =>
                    {
                        self.end_where(|fact| fact.receiver == name.id.as_str());
                    }
                    // A declared field of a built-in type: no hook runs for the read or the store.
                    ast::Expr::Attribute(attribute)
                        if plain
                            && let Some(Type::Class(class)) = self.expr(&attribute.value)
                            && let Some((_, ty)) =
                                self.checker.declared_field(class, attribute.attr.as_str())
                            && self.plain(ty) =>
                    {
                        self.end_where(|fact| fact.field == attribute.attr.as_str());
                    }
                    _ => self.end_all(),
                }
            }
            ast::Stmt::Return(ret) => {
                if let Some(value) = &ret.value {
                    self.expr(value);
                }
                return false;
            }
            ast::Stmt::Raise(raise) => {
                for part in [&raise.exc, &raise.cause].into_iter().flatten() {
                    self.expr(part);
                }
                return false;
            }
            ast::Stmt::If(branch) => return self.branch(branch),
            ast::Stmt::While(repeat) => {
                self.repeated(Some(&repeat.test), &repeat.body);
                if !repeat.orelse.is_empty() {
                    self.end_all();
                }
            }
            ast::Stmt::For(repeat) => {
                if repeat.is_async || !self.iterates_plainly(&repeat.iter) {
                    self.end_all();
                }
                self.store(&repeat.target);
                self.repeated(None, &repeat.body);
                if !repeat.orelse.is_empty() {
                    self.end_all();
                }
            }
            ast::Stmt::Assert(assert) => {
                // The message runs only when the test fails, and the test may be compiled out.
                let entry = self.ids();
                self.condition(&assert.test, true);
                self.keep(&entry);
            }
            ast::Stmt::Pass(_) => {}
            ast::Stmt::Break(_) | ast::Stmt::Continue(_) => return false,
            // try, with, match, del, definitions, imports and scope declarations.
            _ => self.end_all(),
        }
        true
    }
}

impl<'k> Checker<'k> {
    /// An attribute whose read and store run no code: a declared field, or class
    /// data of a class nothing derives from, so that no subclass can put a
    /// property in its place.
    fn stored_attribute(&self, class: usize, name: &str) -> Option<Type> {
        if let Some((_, ty)) = self.declared_field(class, name) {
            return Some(ty);
        }
        let declaration = &self.classes.declarations.definitions[class];
        (matches!(
            declaration.static_bindings.get(name),
            Some(crate::classes::ClassValue::Runtime { .. })
        ) && !self.classes.has_concrete_subclasses(class))
        .then(|| self.class_data_type(class, name))
        .flatten()
    }

    fn field_walk<'c>(&'c self) -> Walk<'c, 'k, '_> {
        Walk {
            checker: self,
            facts: Vec::new(),
            issued: 0,
            ended: Vec::new(),
            reads: Vec::new(),
        }
    }

    /// Add the field reads that the tests of a boolean chain prove present.
    /// The caller truncates `present_reads` to the returned length when the
    /// chain is lowered. These three keep their work out of the frames of the
    /// recursive lowering functions that call them.
    pub(super) fn prove_boolean_field_reads(&mut self, boolean: &ast::ExprBoolOp) -> usize {
        let proved = self.present_reads.len();
        if boolean.values.iter().any(tests_a_field) {
            let mut walk = self.field_walk();
            walk.boolean(boolean, true);
            let reads = walk.reads;
            self.present_reads.extend(reads);
        }
        proved
    }

    pub(super) fn prove_conditional_field_reads(&mut self, value: &ast::ExprIf) -> usize {
        let proved = self.present_reads.len();
        if tests_a_field(&value.test) {
            let mut walk = self.field_walk();
            walk.conditional(value);
            let reads = walk.reads;
            self.present_reads.extend(reads);
        }
        proved
    }

    /// An `if` that tests a field, with the statements that follow it in its
    /// suite. The reads stay proved until the suite has been lowered.
    pub(super) fn prove_suite_field_reads(&mut self, statements: &[ast::Stmt]) {
        let Some(ast::Stmt::If(first)) = statements.first() else {
            return;
        };
        if !tests_a_field(&first.test)
            && !first
                .elif_else_clauses
                .iter()
                .any(|clause| clause.test.as_ref().is_some_and(tests_a_field))
        {
            return;
        }
        let mut walk = self.field_walk();
        walk.statements(statements);
        let reads = walk.reads;
        self.present_reads.extend(reads);
    }
}
