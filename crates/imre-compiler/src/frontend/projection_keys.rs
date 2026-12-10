//! Plain classes that are dictionary keys and set members by their stored fields.
//!
//! A table hashes and compares the fields of a record key. That agrees with the
//! class when its own `__eq__` is an `isinstance` guard followed by `==` over every
//! stored field, and its own `__hash__` is an expression over those fields that
//! cannot raise. The table never calls either method; `hash(x)` and `x == y` still do.
//!
//! CPython reads the hash once, when a key is stored. A field assigned after that
//! leaves the key under its old hash there and under its new fields here.

use ruff_python_ast as ast;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_text_size::Ranged;

use crate::classes::Class;
use crate::modules::SourceGraph;

/// Whether `class` compares all of its stored fields and hashes only them.
pub(super) fn projects_fields(class: &Class<'_>) -> bool {
    let plain = class.dataclass.is_none()
        && class.enum_members.is_none()
        && class.bases.is_empty()
        && class.storage_base.is_none()
        && !class.abc
        && class.node.decorator_list.is_empty()
        && class
            .node
            .arguments
            .as_ref()
            .is_none_or(|arguments| arguments.is_empty());
    // A presence word marks a field the initializer may leave unset.
    if !plain || class.fields.is_empty() || class.fields.iter().any(|field| !field.compare) {
        return false;
    }
    let method = |name: &str| {
        let mut found = class
            .methods
            .iter()
            .filter(|method| method.name.as_str() == name)
            .map(|method| &*method.function);
        found.next().filter(|_| found.next().is_none())
    };
    let (Some(equal), Some(hash)) = (method("__eq__"), method("__hash__")) else {
        return false;
    };
    let fields = class
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect::<Vec<_>>();
    let Some(mut compared) = compared_fields(equal, &class.name) else {
        return false;
    };
    compared.sort_unstable();
    compared.dedup();
    let mut stored = fields.clone();
    stored.sort_unstable();
    compared == stored && hashes_fields(hash, &fields)
}

/// The receiver and the one other positional parameter of a plain method.
fn receiver_and<'a>(function: &'a ast::StmtFunctionDef, others: usize) -> Option<Vec<&'a str>> {
    let parameters = &function.parameters;
    let plain = function.decorator_list.is_empty()
        && !function.is_async
        && parameters.vararg.is_none()
        && parameters.kwarg.is_none()
        && parameters.kwonlyargs.is_empty();
    let names = parameters
        .posonlyargs
        .iter()
        .chain(&parameters.args)
        .map(|parameter| parameter.parameter.name.as_str())
        .collect::<Vec<_>>();
    (plain && names.len() == others + 1).then_some(names)
}

fn statements(function: &ast::StmtFunctionDef) -> &[ast::Stmt] {
    match function.body.as_slice() {
        [ast::Stmt::Expr(first), rest @ ..] if first.value.is_string_literal_expr() => rest,
        body => body,
    }
}

fn names(expression: &ast::Expr, name: &str) -> bool {
    matches!(expression, ast::Expr::Name(found) if found.id.as_str() == name)
}

/// `isinstance(other, Class)`.
fn instance_test(expression: &ast::Expr, other: &str, class: &str) -> bool {
    matches!(
        expression,
        ast::Expr::Call(call)
            if names(&call.func, "isinstance")
                && call.arguments.keywords.is_empty()
                && matches!(
                    call.arguments.args.as_ref(),
                    [value, tested] if names(value, other) && names(tested, class)
                )
    )
}

/// The field read by `owner.field`.
fn field_of<'a>(expression: &'a ast::Expr, owner: &str) -> Option<&'a str> {
    match expression {
        ast::Expr::Attribute(attribute) if names(&attribute.value, owner) => {
            Some(attribute.attr.as_str())
        }
        _ => None,
    }
}

/// Collect the fields of `self.a == other.a and self.b == other.b`, in either
/// operand order, or of `(self.a, self.b) == (other.a, other.b)`.
fn field_equalities<'a>(
    expression: &'a ast::Expr,
    receiver: &str,
    other: &str,
    fields: &mut Vec<&'a str>,
) -> bool {
    match expression {
        ast::Expr::BoolOp(all) if all.op == ast::BoolOp::And => all
            .values
            .iter()
            .all(|value| field_equalities(value, receiver, other, fields)),
        ast::Expr::Compare(compare) => {
            let ([ast::CmpOp::Eq], [left, right]) = (compare.ops.as_ref(), compare.operands.as_ref())
            else {
                return false;
            };
            let pair = |left: &'a ast::Expr, right: &'a ast::Expr| {
                let (first, second) = (field_of(left, receiver), field_of(right, other));
                let (third, fourth) = (field_of(left, other), field_of(right, receiver));
                match (first, second, third, fourth) {
                    (Some(a), Some(b), ..) | (_, _, Some(a), Some(b)) if a == b => Some(a),
                    _ => None,
                }
            };
            match (left, right) {
                (ast::Expr::Tuple(left), ast::Expr::Tuple(right))
                    if left.elts.len() == right.elts.len() && !left.elts.is_empty() =>
                {
                    left.elts.iter().zip(&right.elts).all(|(left, right)| {
                        pair(left, right).map(|field| fields.push(field)).is_some()
                    })
                }
                (left, right) => pair(left, right).map(|field| fields.push(field)).is_some(),
            }
        }
        _ => false,
    }
}

/// The fields `__eq__` compares when it is a guard on the other operand's class
/// and nothing else.
fn compared_fields<'a>(function: &'a ast::StmtFunctionDef, class: &str) -> Option<Vec<&'a str>> {
    let parameters = receiver_and(function, 1)?;
    let (receiver, other) = (parameters[0], parameters[1]);
    let mut fields = Vec::new();
    let complete = match statements(function) {
        // if not isinstance(other, Class): return NotImplemented
        [ast::Stmt::If(guard), ast::Stmt::Return(result)] => {
            let rejects = matches!(
                &*guard.test,
                ast::Expr::UnaryOp(not)
                    if not.op == ast::UnaryOp::Not && instance_test(&not.operand, other, class)
            );
            let unequal = matches!(
                guard.body.as_slice(),
                [ast::Stmt::Return(unequal)] if unequal.value.as_deref().is_some_and(|value| {
                    names(value, "NotImplemented")
                        || matches!(value, ast::Expr::BooleanLiteral(literal) if !literal.value)
                })
            );
            rejects
                && unequal
                && guard.elif_else_clauses.is_empty()
                && result.value.as_deref().is_some_and(|value| {
                    field_equalities(value, receiver, other, &mut fields)
                })
        }
        // return isinstance(other, Class) and self.a == other.a
        [ast::Stmt::Return(result)] => match result.value.as_deref() {
            Some(ast::Expr::BoolOp(all)) if all.op == ast::BoolOp::And => {
                matches!(
                    all.values.as_slice(),
                    [test, rest @ ..] if instance_test(test, other, class)
                        && !rest.is_empty()
                        && rest.iter().all(|value| {
                            field_equalities(value, receiver, other, &mut fields)
                        })
                )
            }
            _ => false,
        },
        _ => false,
    };
    complete.then_some(fields)
}

/// `hash`, tuples, constants and wrapping integer operators over fields: an
/// expression with no effect that cannot raise for hashable fields.
fn pure_hash(expression: &ast::Expr, receiver: &str, fields: &[&str]) -> bool {
    match expression {
        ast::Expr::Attribute(_) => {
            field_of(expression, receiver).is_some_and(|field| fields.contains(&field))
        }
        ast::Expr::Call(call) => {
            names(&call.func, "hash")
                && call.arguments.keywords.is_empty()
                && matches!(
                    call.arguments.args.as_ref(),
                    [value] if pure_hash(value, receiver, fields)
                )
        }
        ast::Expr::Tuple(tuple) => tuple
            .elts
            .iter()
            .all(|value| pure_hash(value, receiver, fields)),
        ast::Expr::BinOp(binary) => {
            matches!(
                binary.op,
                ast::Operator::BitXor
                    | ast::Operator::BitAnd
                    | ast::Operator::BitOr
                    | ast::Operator::Add
                    | ast::Operator::Sub
                    | ast::Operator::Mult
            ) && pure_hash(&binary.left, receiver, fields)
                && pure_hash(&binary.right, receiver, fields)
        }
        ast::Expr::NumberLiteral(number) => matches!(number.value, ast::Number::Int(_)),
        ast::Expr::StringLiteral(_)
        | ast::Expr::BytesLiteral(_)
        | ast::Expr::BooleanLiteral(_)
        | ast::Expr::NoneLiteral(_) => true,
        _ => false,
    }
}

fn hashes_fields(function: &ast::StmtFunctionDef, fields: &[&str]) -> bool {
    let Some(parameters) = receiver_and(function, 0) else {
        return false;
    };
    matches!(
        statements(function),
        [ast::Stmt::Return(result)] if result.value.as_deref().is_some_and(|value| {
            pure_hash(value, parameters[0], fields)
        })
    )
}

/// A top-level binding of `hash` or `isinstance` gives those names another meaning
/// inside the class's methods.
pub(super) fn rebinds_builtins(body: &[ast::Stmt]) -> bool {
    let rebound = |name: &str| matches!(name, "hash" | "isinstance" | "NotImplemented");
    body.iter().any(|statement| match statement {
        ast::Stmt::FunctionDef(function) => rebound(function.name.as_str()),
        ast::Stmt::ClassDef(class) => rebound(class.name.as_str()),
        ast::Stmt::Assign(assign) => assign
            .targets
            .iter()
            .any(|target| matches!(target, ast::Expr::Name(name) if rebound(name.id.as_str()))),
        ast::Stmt::AnnAssign(assign) => {
            matches!(&*assign.target, ast::Expr::Name(name) if rebound(name.id.as_str()))
        }
        ast::Stmt::Import(import) => import.names.iter().any(|alias| {
            rebound(alias.asname.as_ref().unwrap_or(&alias.name).as_str())
        }),
        ast::Stmt::ImportFrom(import) => import.names.iter().any(|alias| {
            rebound(alias.asname.as_ref().unwrap_or(&alias.name).as_str())
        }),
        _ => false,
    })
}

/// Whether any statement outside the class's own `__init__` stores or deletes an
/// attribute with the name of one of its fields. Names are compared, not receiver
/// types, so a same-named field of another class also counts, unless a method of
/// that class stores it on its own receiver: the keyed class has no subclass, so
/// that receiver is never one of its instances.
pub(super) fn stored_after_construction(graph: &SourceGraph, class: &Class<'_>) -> bool {
    struct Stores<'a> {
        fields: Vec<&'a str>,
        class: Option<ruff_text_size::TextRange>,
        initializer: Option<ruff_text_size::TextRange>,
        /// Inside the body of some other class, outside its methods.
        foreign: bool,
        /// The receiver parameter of the enclosing method of another class.
        receiver: Option<String>,
        found: bool,
    }
    impl<'ast> Visitor<'ast> for Stores<'_> {
        fn visit_stmt(&mut self, statement: &'ast ast::Stmt) {
            if self.found {
                return;
            }
            match statement {
                ast::Stmt::FunctionDef(function)
                    if Some(function.range()) == self.initializer => {}
                ast::Stmt::ClassDef(other) if Some(other.range()) != self.class => {
                    let outer = (std::mem::replace(&mut self.foreign, true), self.receiver.take());
                    walk_stmt(self, statement);
                    (self.foreign, self.receiver) = outer;
                }
                ast::Stmt::FunctionDef(function) => {
                    let outer = (self.foreign, self.receiver.clone());
                    let unbound = function.decorator_list.iter().any(|decorator| {
                        match &decorator.expression {
                            ast::Expr::Name(name) => name.id.as_str() == "staticmethod",
                            ast::Expr::Attribute(name) => name.attr.as_str() == "staticmethod",
                            _ => false,
                        }
                    });
                    if std::mem::take(&mut self.foreign) && !unbound {
                        let parameters = &function.parameters;
                        self.receiver = parameters
                            .posonlyargs
                            .iter()
                            .chain(&parameters.args)
                            .next()
                            .map(|first| first.parameter.name.as_str().to_owned());
                    }
                    walk_stmt(self, statement);
                    (self.foreign, self.receiver) = outer;
                }
                _ => walk_stmt(self, statement),
            }
        }

        fn visit_expr(&mut self, expression: &'ast ast::Expr) {
            match expression {
                ast::Expr::Attribute(attribute)
                    if attribute.ctx != ast::ExprContext::Load
                        && self.fields.contains(&attribute.attr.as_str())
                        && !matches!(
                            (&*attribute.value, &self.receiver),
                            (ast::Expr::Name(name), Some(receiver))
                                if name.id.as_str() == receiver
                        ) =>
                {
                    self.found = true;
                }
                // setattr(x, "field", value), object.__setattr__(x, "field", value)
                ast::Expr::Call(call)
                    if matches!(
                        &*call.func,
                        ast::Expr::Name(name)
                            if matches!(name.id.as_str(), "setattr" | "delattr")
                    ) || matches!(
                        &*call.func,
                        ast::Expr::Attribute(method)
                            if matches!(method.attr.as_str(), "__setattr__" | "__delattr__")
                    ) =>
                {
                    self.found |= call.arguments.args.iter().any(|argument| {
                        matches!(
                            argument,
                            ast::Expr::StringLiteral(name)
                                if self.fields.contains(&name.value.to_str())
                        )
                    });
                }
                _ => {}
            }
            if !self.found {
                walk_expr(self, expression);
            }
        }
    }
    let initializer = class
        .methods
        .iter()
        .find(|method| method.name.as_str() == "__init__")
        .map(|method| method.function.range());
    graph.modules.iter().enumerate().any(|(id, module)| {
        let own = id == class.definition.module;
        let mut stores = Stores {
            fields: class.fields.iter().map(|field| field.name.as_str()).collect(),
            class: own.then(|| class.node.range()),
            initializer: initializer.filter(|_| own),
            foreign: false,
            receiver: None,
            found: false,
        };
        for statement in &module.parsed.syntax().body {
            stores.visit_stmt(statement);
        }
        stores.found
    })
}
