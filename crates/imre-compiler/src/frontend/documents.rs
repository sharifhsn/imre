//! Typed operations over a document tree. Only document boundaries use a tagged
//! value; its ordered dicts and lists retain their ordinary native storage.

use super::*;
use crate::ir::{DocumentOp as Op, DocumentShape as Shape};

pub(super) const ANY: Type = Type::Document(Shape::Any);
pub(super) const SCALAR: Type = Type::Document(Shape::Scalar);
pub(super) const MAP: Type = Type::Document(Shape::Map);
pub(super) const LIST: Type = Type::Document(Shape::List);

/// A fresh parse or literal and its immediate projections have no aliases.
/// Assigning an existing view to writable storage would silently detach it.
fn fresh_view(value: &Expr) -> bool {
    match &value.kind {
        ExprKind::Builtin(
            Builtin::JsonLoads
            | Builtin::JsonDecoderDecode
            | Builtin::JsonEmptyObject
            | Builtin::Document(Op::ParseTomllib | Op::FreezeMap),
            _,
        ) => true,
        ExprKind::Builtin(
            Builtin::JsonSelect(_)
            | Builtin::JsonGet { .. }
            | Builtin::JsonGetReceiver
            | Builtin::JsonIndex,
            args,
        ) => fresh_view(&args[0]),
        _ => false,
    }
}

/// The number of list wrappers around a resolved Any, including type aliases.
fn list_depth(
    graph: &SourceGraph,
    module: ModuleId,
    expr: ast::Expr<'_>,
    depth: usize,
) -> Option<usize> {
    if depth >= 32 {
        return None;
    }
    match graph.resolve_type(module, expr) {
        Some(Binding::Intrinsic(Intrinsic::Any)) => return Some(0),
        Some(Binding::TypeAlias(origin, index)) => {
            let source = &graph.modules[origin];
            return list_depth(
                graph,
                origin,
                source.aliases[index].annotation_value(source)?,
                depth + 1,
            );
        }
        _ => {}
    }
    match expr.classify() {
        ast::ExprKind::StringLiteral(text) => {
            let parsed = ruff_python_parser::parse_expression(text.value().to_str()).ok()?;
            list_depth(graph, module, parsed.expr(), depth + 1)
        }
        ast::ExprKind::Subscript(sub)
            if sub
                .value()
                .as_name_expr()
                .is_some_and(|name| name.id() == "list")
                && graph.resolve_type(module, sub.value()).is_none() =>
        {
            Some(list_depth(graph, module, sub.slice(), depth + 1)? + 1)
        }
        _ => None,
    }
}

/// The annotation permits this layout when an actual mutable document reaches it.
pub(super) fn annotation(
    graph: &SourceGraph,
    module: ModuleId,
    expr: ast::Expr<'_>,
) -> Option<Type> {
    match list_depth(graph, module, expr, 0)? {
        0 => Some(ANY),
        1 => Some(LIST),
        _ => None,
    }
}

pub(super) fn collects_lists(graph: &SourceGraph, module: ModuleId, expr: ast::Expr<'_>) -> bool {
    list_depth(graph, module, expr, 0) == Some(2)
}

/// A string-keyed display with different scalar value types needs a tag on each
/// value. Homogeneous displays keep their ordinary unboxed storage.
pub(super) fn mixed_scalar_fields(checker: &Checker<'_>, dict: ast::ExprDict<'_>) -> bool {
    let mut first = None;
    let mut mixed = false;
    for item in dict.items() {
        if !matches!(
            item.key.map(|node| node.classify()),
            Some(ast::ExprKind::StringLiteral(_))
        ) {
            return false;
        }
        let kind = match item.value.classify() {
            ast::ExprKind::BooleanLiteral(_) => Type::Bool,
            ast::ExprKind::NoneLiteral(_) => Type::None,
            ast::ExprKind::StringLiteral(_) => Type::Str,
            ast::ExprKind::NumberLiteral(n) if matches!(n.value(), ast::Number::Int(_)) => {
                Type::Int
            }
            ast::ExprKind::UnaryOp(n)
                if matches!(n.op(), ast::UnaryOp::UAdd | ast::UnaryOp::USub)
                    && matches!(n.operand().classify(), ast::ExprKind::NumberLiteral(n) if matches!(n.value(), ast::Number::Int(_))) =>
            {
                Type::Int
            }
            ast::ExprKind::Name(name) => match checker
                .names
                .get(name.id())
                .map(|&slot| checker.locals[slot])
            {
                Some(ty @ (Type::None | Type::Bool | Type::Int | Type::Str)) => ty,
                _ => return false,
            },
            ast::ExprKind::Call(call) if checker.unshadowed_builtin(call.func(), "int") => {
                Type::Int
            }
            ast::ExprKind::Call(call) if checker.unshadowed_builtin(call.func(), "str") => {
                Type::Str
            }
            ast::ExprKind::Call(call) if checker.unshadowed_builtin(call.func(), "bool") => {
                Type::Bool
            }
            _ => return false,
        };
        mixed |= *first.get_or_insert(kind) != kind;
    }
    mixed
}

/// A read-only object can own these fresh literals without severing an external alias.
pub(super) fn constant(expr: ast::Expr<'_>) -> bool {
    match expr.classify() {
        ast::ExprKind::StringLiteral(_)
        | ast::ExprKind::BooleanLiteral(_)
        | ast::ExprKind::NumberLiteral(_)
        | ast::ExprKind::NoneLiteral(_) => true,
        ast::ExprKind::List(list) => list.elts().iter().all(constant),
        ast::ExprKind::Dict(dict) => dict.items().iter().all(|entry| {
            matches!(
                entry.key.map(|node| node.classify()),
                Some(ast::ExprKind::StringLiteral(_))
            ) && constant(entry.value)
        }),
        ast::ExprKind::UnaryOp(u) => {
            matches!(u.op(), ast::UnaryOp::USub | ast::UnaryOp::UAdd)
                && matches!(u.operand().classify(), ast::ExprKind::NumberLiteral(_))
        }
        _ => false,
    }
}

/// Only an actual native dict with this invariant layout may cross a
/// dict[str, Any] boundary. A tagged document, a mapping proxy, an
/// ordered dict and a homogeneous container keep their original ABI.
pub(super) fn object_dict(types: &Types, ty: Type) -> bool {
    matches!(ty, Type::Dict(_)) && ty == types.dict(Type::Str, Type::ObjectValue)
}

pub(super) fn plain_display(rhs: ast::Expr<'_>) -> bool {
    matches!(rhs.classify(), ast::ExprKind::Dict(display) if display.items().iter().all(|entry| entry.key.is_some()))
}

/// A fresh literal has no container owner before its destination chooses storage.
pub(super) fn fresh_display(expr: ast::Expr<'_>, document: Type) -> bool {
    matches!(
        (expr.classify(), document),
        (ast::ExprKind::Dict(_), MAP | ANY) | (ast::ExprKind::List(_), LIST | ANY)
    ) && constant(expr)
}

pub(super) fn op(op: Op, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::Document(op), args),
    }
}

/// Python resolves the method before evaluating its arguments.
pub(super) fn map_receiver(method: Op, value: Expr) -> Expr {
    if value.ty == MAP {
        value
    } else {
        op(method, MAP, vec![value])
    }
}

impl Checker<'_> {
    /// A bare inner dict specifies no key or value layout. Retain the
    /// document and check its nested shapes at their points of use.
    pub(super) fn document_table_hint(&self, annotation: ast::Expr<'_>) -> bool {
        if let ast::ExprKind::Subscript(sub) = annotation.classify()
            && let ast::ExprKind::Tuple(args) = sub.slice().classify()
            && let Some([key, value]) = args.elts().as_array()
        {
            self.unshadowed_builtin(sub.value(), "dict")
                && self.unshadowed_builtin(key, "str")
                && self.unshadowed_builtin(value, "dict")
        } else {
            false
        }
    }

    pub(super) fn document_string_equality(
        &mut self,
        values: &mut Vec<Expr>,
        ops: &[ast::CmpOp],
    ) -> Option<Expr> {
        let ([left, right], [op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = (values.as_slice(), ops)
        else {
            return None;
        };
        let reverse = match (left.ty, right.ty) {
            (Type::Document(_), Type::Str | Type::StrLiteral(_)) => false,
            (Type::Str | Type::StrLiteral(_), Type::Document(_)) => true,
            _ => return None,
        };
        let mut args = ir::CallArgs::positional(std::mem::take(values));
        if reverse {
            args.order.swap(0, 1);
        }
        let eq = self.ordered_builtin(Builtin::Document(Op::EqualsStr), Type::Bool, args);
        Some(if *op == ast::CmpOp::Eq {
            eq
        } else {
            Expr::not(eq)
        })
    }

    pub(super) fn map_field_source(&self, owner: Type, index: usize) -> Option<TypeDeclaration> {
        let Type::Class(class) = owner else {
            return None;
        };
        let field = self.classes.declarations.definitions[class]
            .fields
            .get(index)?;
        Some(TypeDeclaration {
            module: field.module,
            annotation: field.ty.range(),
        })
    }

    pub(super) fn map_origins(&self, receiver: &Expr) -> Vec<TypeDeclaration> {
        match self.value_source(receiver) {
            Some(ValueSource::MapOrigins(origins)) => origins.to_vec(),
            _ => self.value_declaration(receiver).into_iter().collect(),
        }
    }

    pub(super) fn writable_map_site(&self, site: Option<TypeDeclaration>) -> bool {
        site.is_some_and(|site| {
            self.types
                .writable_map(site.module, site.annotation.start().to_u32())
        })
    }

    // A rejected store or a native consumer can identify a declaration
    // whose literal or parameter needs a writable dictionary. The
    // discovery pass records demand only. It never converts a parsed
    // owner or detaches an existing alias, and lowering must still check
    // the receiver and every stored value with the selected layout.
    pub(super) fn require_writable_map(&self, receiver: &Expr) {
        if receiver.ty == Type::JsonObject
            && let Some(inference) = self.inference
        {
            for owner in self.map_origins(receiver) {
                if self
                    .types
                    .request_writable_map(owner.module, owner.annotation.start().to_u32())
                {
                    inference.layout_changed();
                }
            }
        }
    }

    /// Carry an existing document owner across an annotation. Other values keep
    /// the ordinary annotation context, including JSON projections and fresh displays.
    pub(super) fn document_annotation_value(
        &mut self,
        rhs: ast::Expr<'_>,
        ordinary: Type,
        document: Type,
    ) -> Result<Expr, String> {
        if let ast::ExprKind::If(branch) = rhs.classify() {
            // Check the bound arm first so its owner supplies the context for a fresh display.
            let mut sibling = ordinary;
            return self.conditional_with(
                branch,
                fresh_display(branch.body(), document),
                |checker, arm| {
                    let value = if sibling == document && fresh_display(arm, document) {
                        checker.expr_expected(arm, document)?
                    } else {
                        checker.document_annotation_value(arm, ordinary, document)?
                    };
                    sibling = value.ty;
                    Ok(value)
                },
            );
        }
        // A Python dictionary display is writable even if it currently
        // holds only JSON scalars. Keep its owner through an alias,
        // a field assignment or a return. Parsed data still supplies
        // its own layout below.
        let writable = ordinary == Type::JsonObject && document == MAP;
        if writable && plain_display(rhs) {
            return self.expr_expected(rhs, self.types.dict(Type::Str, Type::ObjectValue));
        }
        let retained = |actual| {
            actual == document || actual == ANY || document == ANY && matches!(actual, LIST | MAP)
        };
        let value = self.expr_expected_if(rhs, ordinary, |checker, ty| {
            retained(ty)
                || writable && object_dict(checker.types, ty)
                || ordinary == Type::ObjectValue && matches!(ty, Type::PythonAst(_))
        })?;
        if retained(value.ty) {
            self.document_coerce(value, document, &rhs)
        } else {
            Ok(value)
        }
    }

    /// A spread's declared type decides the representation of its fresh outer table.
    /// Inspect only field/local bindings here; evaluation happens once inside the display.
    pub(super) fn probe_document(&self, expr: ast::Expr<'_>) -> bool {
        match expr.classify() {
            ast::ExprKind::Name(n) => self
                .names
                .get(n.id())
                .is_some_and(|&slot| matches!(self.locals[slot], Type::Document(_))),
            ast::ExprKind::Attribute(a) => {
                let ast::ExprKind::Name(n) = a.value().classify() else {
                    return false;
                };
                let Some(&slot) = self.names.get(n.id()) else {
                    return false;
                };
                let Type::Class(class) = self.locals[slot] else {
                    return false;
                };
                self.classes.declarations.definitions[class]
                    .fields
                    .iter()
                    .position(|field| field.name == a.attr().as_str())
                    .is_some_and(|index| {
                        matches!(self.classes.fields[class][index], Type::Document(_))
                    })
            }
            ast::ExprKind::If(branch) => {
                self.probe_document(branch.body()) || self.probe_document(branch.orelse())
            }
            _ => false,
        }
    }

    pub(super) fn document_coerce(
        &self,
        value: Expr,
        expected: Type,
        site: &impl Ranged,
    ) -> Result<Expr, String> {
        if value.ty == expected {
            return Ok(value);
        }
        let actual = value.ty;
        if expected == SCALAR {
            if !matches!(
                actual,
                Type::None | Type::Bool | Type::Int | Type::Str | Type::StrLiteral(_)
            ) {
                return Err(error(
                    self.source,
                    site,
                    "this dictionary holds None, bool, int or str values",
                ));
            }
            let tagged = self.document_coerce(value, ANY, site)?;
            return Ok(Expr {
                ty: SCALAR,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![tagged]),
            });
        }
        match (actual, expected) {
            (Type::Document(_), ANY) => Ok(Expr {
                ty: ANY,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            }),
            (Type::Document(_), MAP) => Ok(op(Op::RequireMap, MAP, vec![value])),
            (Type::Document(_), LIST) => Ok(op(Op::RequireList, LIST, vec![value])),
            (Type::Document(_), Type::Str) => Ok(op(Op::AsStr, Type::Str, vec![value])),
            (_, Type::Document(shape)) => {
                let (kind, ty) = match actual {
                    Type::None => (Op::Null, ANY),
                    Type::Bool => (Op::FromBool, ANY),
                    Type::Int => (Op::FromInt, ANY),
                    Type::Float => (Op::FromFloat, ANY),
                    Type::Str | Type::StrLiteral(_) => (Op::FromStr, ANY),
                    Type::JsonRoot | Type::JsonValue | Type::JsonObject => {
                        if !fresh_view(&value) {
                            return Err(error(
                                self.source,
                                site,
                                "cannot preserve aliases when storing a read-only document in mutable storage. Select a typed scalar or use a fresh parse",
                            ));
                        }
                        (Op::FromJson, ANY)
                    }
                    t if self.types.mapping(t) == Some((Type::Str, Type::None)) => {
                        if !matches!(value.kind, ExprKind::Dict(_)) {
                            return Err(error(
                                self.source,
                                site,
                                "cannot preserve aliases when storing a typed dictionary in a mutable document. Use a fresh dictionary literal",
                            ));
                        }
                        (Op::BoxNullMap, MAP)
                    }
                    t if self.types.element(t) == Some(ANY) => (Op::WrapList, LIST),
                    t if self.types.mapping(t) == Some((Type::Str, ANY)) => (Op::WrapMap, MAP),
                    _ => return Err(error(self.source, site, "unsupported document value")),
                };
                let value = op(kind, ty, vec![value]);
                if shape == Shape::Any || value.ty == expected {
                    Ok(Expr {
                        ty: expected,
                        ..value
                    })
                } else {
                    self.document_coerce(value, expected, site)
                }
            }
            _ => Err(error(self.source, site, "unsupported document conversion")),
        }
    }

    pub(super) fn document_literal(
        &mut self,
        expr: ast::Expr<'_>,
        expected: Type,
    ) -> Result<Option<Expr>, String> {
        let value = match expr.classify() {
            ast::ExprKind::Dict(dict) => {
                let slot = self.hidden(MAP);
                let mut body = vec![Statement::Assign(slot, op(Op::EmptyMap, MAP, vec![]))];
                for item in dict.items() {
                    if let Some(key) = &item.key {
                        let key = self.expr_expected(*key, Type::Str)?;
                        let value = self.expr_expected(item.value, ANY)?;
                        body.push(Statement::assign_item(
                            self.document_map(self.local(slot)),
                            key,
                            value,
                        ));
                    } else {
                        let value = self.expr_expected(item.value, MAP)?;
                        body.push(Statement::Expr(op(
                            Op::UpdateMap,
                            MAP,
                            vec![self.local(slot), value],
                        )));
                    }
                }
                Expr {
                    ty: MAP,
                    kind: ExprKind::Scope {
                        body,
                        value: Box::new(self.local(slot)),
                        clear: vec![slot],
                    },
                }
            }
            ast::ExprKind::List(list) if list.elts().is_empty() => op(Op::EmptyList, LIST, vec![]),
            ast::ExprKind::List(list) => {
                let values = list
                    .elts()
                    .iter()
                    .map(|v| self.expr_expected(v, ANY))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                op(
                    Op::WrapList,
                    LIST,
                    vec![Expr {
                        ty: self.types.list(ANY),
                        kind: ExprKind::List(values),
                    }],
                )
            }
            _ => return Ok(None),
        };
        self.document_coerce(value, expected, &expr).map(Some)
    }

    pub(super) fn document_map(&self, value: Expr) -> Expr {
        op(Op::MapView, self.types.dict(Type::Str, ANY), vec![value])
    }
    pub(super) fn document_list(&self, value: Expr) -> Expr {
        op(Op::ListView, self.types.list(ANY), vec![value])
    }

    pub(super) fn document_iteration(&self, value: Expr) -> Expr {
        match value.ty {
            MAP => self.document_map(value),
            LIST => self.document_list(value),
            _ => value,
        }
    }

    pub(super) fn document_method(
        &mut self,
        call: ast::ExprCall<'_>,
        attribute: ast::ExprAttribute<'_>,
        receiver: Expr,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        match (
            attribute.attr().as_str(),
            imre_ast::optional_tail(call.arguments().args()),
        ) {
            (method @ ("get" | "setdefault" | "pop"), Some(([key], default))) => {
                let key = self.expr_expected(key, Type::Str)?;
                let default = match default {
                    Some(value) => self.expr_expected(value, ANY)?,
                    None if method != "pop" => op(Op::Null, ANY, vec![]),
                    None => {
                        return Err(error(
                            self.source,
                            &call,
                            "document pop requires an explicit default",
                        ));
                    }
                };
                if method == "pop" {
                    let receiver = if receiver.ty == MAP {
                        receiver
                    } else {
                        op(Op::PopReceiver, ANY, vec![receiver])
                    };
                    return Ok(op(Op::PopDefault, ANY, vec![receiver, key, default]));
                }
                if method == "setdefault" {
                    let receiver = map_receiver(Op::SetDefaultReceiver, receiver);
                    return Ok(op(Op::SetDefault, ANY, vec![receiver, key, default]));
                }
                let receiver = map_receiver(Op::GetReceiver, receiver);
                Ok(Expr {
                    ty: ANY,
                    kind: ExprKind::Builtin(
                        Builtin::DictGetDefault,
                        vec![self.document_map(receiver), key, default],
                    ),
                })
            }
            _ => Err(error(self.source, &call, "unsupported document method")),
        }
    }

    /// The writer never publishes a mutable reference to its input.
    fn toml_writer_input(&mut self, source: ast::Expr<'_>) -> Result<Expr, String> {
        let value = self.expr_expected_if(source, MAP, |_, ty| {
            matches!(ty, Type::JsonRoot | Type::JsonObject | Type::JsonValue)
        })?;
        if value.ty == MAP {
            return Ok(value);
        }
        self.document_coerce(op(Op::FromJson, ANY, vec![value]), MAP, &source)
    }

    pub(super) fn document_call(
        &mut self,
        kind: Intrinsic,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        match (kind, call.arguments().args()) {
            (Intrinsic::TomliLoads, items0) if let Some([text]) = items0.as_array() => Ok(op(
                Op::ParseToml,
                MAP,
                vec![self.expr_expected(text, Type::Str)?],
            )),
            (Intrinsic::TomliLoad, items0) if let Some([file]) = items0.as_array() => {
                let file = self.expr_expected(file, Type::BinaryIO)?;
                let bytes = Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Builtin(Builtin::BinaryRead, vec![file]),
                };
                let text = Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::Decode, vec![bytes]),
                };
                Ok(op(Op::ParseToml, MAP, vec![text]))
            }
            (Intrinsic::TomlDumps, items0) if let Some([source]) = items0.as_array() => Ok(op(
                Op::DumpToml,
                Type::Str,
                vec![self.toml_writer_input(source)?],
            )),
            (Intrinsic::TomliDump, items0) if let Some([source, file]) = items0.as_array() => {
                Ok(op(
                    Op::WriteToml,
                    Type::None,
                    vec![
                        self.toml_writer_input(source)?,
                        self.expr_expected(file, Type::BinaryIO)?,
                    ],
                ))
            }
            _ => Err(error(
                self.source,
                &call,
                "TOML I/O requires a document and a binary file or string",
            )),
        }
    }
}

#[test]
fn mutable_documents_cannot_detach_read_only_aliases() {
    let source = r#"
import tomli, tomli_w, tomllib
def run(text: str):
    table = tomllib.loads(text)
    out = tomli.loads("")
    out["sub"] = tomllib.loads(text)["sub"]
    out["sub"]["n"] = 4
    print(tomli_w.dumps(table))
run("[sub]\nn=2")
"#;
    crate::check(source).unwrap();
    for store in [r#"out["sub"] = table["sub"]"#, "out = {**out, **table}"] {
        let alias = source.replace(r#"out["sub"] = tomllib.loads(text)["sub"]"#, store);
        let error = crate::check(&alias).unwrap_err();
        assert!(error.contains("cannot preserve aliases"), "{error}");
    }
}

#[test]
fn generated_toml_record_checks_the_callers_document() {
    let source = r#"
from dataclasses import dataclass, field
from typing import Any
import tomli_w
@dataclass(frozen=True)
class Settings:
    table: dict[str, Any] = field(default_factory=dict)
    def __hash__(self) -> int:
        return hash(tomli_w.dumps({"table": self.table}))
print(tomli_w.dumps(Settings().table))
print(tomli_w.dumps(Settings(table={"n": 7}).table))
"#;
    crate::check(source).unwrap();
    let alias = format!(
        "import tomllib\n{source}\ndef store(text: str):\n    table = tomllib.loads(text)\n    return Settings(table=table)\nstore('n=7')\n"
    );
    let error = crate::check(&alias).unwrap_err();
    assert!(error.contains("cannot preserve aliases"), "{error}");
}
