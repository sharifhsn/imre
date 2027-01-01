//! Sealed enums assign one canonical member to each distinct value.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HttpEnum {
    Status,
    Method,
}

impl HttpEnum {
    /// Only the compiler's immutable CPython source has these sealed __new__ layouts.
    pub(super) fn bundled(module: &SourceModule, node: ast::StmtClassDef<'_>) -> Option<Self> {
        if !module.is_bundled("http") {
            return None;
        }
        match node.name().as_str() {
            "HTTPStatus" => Some(Self::Status),
            "HTTPMethod" => Some(Self::Method),
            _ => None,
        }
    }
}

/// Recognize closed protocols whose effects are already represented by a
/// canonical member. No Python method is invoked while the class is created.
pub(super) fn member_protocol(
    graph: &SourceGraph,
    module: usize,
    owner: &str,
    method: ast::StmtFunctionDef<'_>,
) -> bool {
    let name = method.name().as_str();
    let arity = match name {
        "__copy__" | "__repr__" => 1,
        "__deepcopy__" | "__reduce_ex__" => 2,
        _ => return false,
    };
    let params = &method.parameters();
    if method.is_async()
        || method.type_params().is_some()
        || !method.decorator_list().is_empty()
        || params.len() != arity
        || params.iter_positionals().count() != arity
        || params.iter_non_variadic().any(|p| p.default().is_some())
    {
        return false;
    }
    let Some([ast::StmtKind::Return(ret)]) = method
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let Some(value) = ret.value() else {
        return false;
    };
    let receiver = params.iter_non_variadic().next().unwrap().name().as_str();
    match name {
        "__copy__" | "__deepcopy__" => value.as_name_expr().is_some_and(|n| n.id() == receiver),
        "__reduce_ex__" => {
            // The name-based reducer is inert at declaration. Calls to it
            // and actual pickle serialization are still rejected.
            let ast::ExprKind::Tuple(pair) = value.classify() else {
                return false;
            };
            let Some((function, ast::ExprKind::Tuple(args))) = pair
                .elts()
                .as_array()
                .map(|[node0, node1]| (node0, node1.classify()))
            else {
                return false;
            };
            !params
                .iter_non_variadic()
                .any(|p| p.name().as_str() == "getattr")
                && graph.reads_builtin(module, function, "getattr")
                && matches!(args.elts().as_array(), Some([class, member])
                    if receiver_field(class, receiver) == Some("__class__")
                        && receiver_field(member, receiver) == Some("name"))
        }
        "__repr__" => {
            use ast::InterpolatedStringElementKind::{Interpolation, Literal};
            let ast::ExprKind::FString(display) = value.classify() else {
                return false;
            };
            let mut parts = display.value().iter();
            let Some(ast::FStringPartView::FString(part)) = parts.next() else {
                return false;
            };
            if parts.next().is_some() {
                return false;
            }
            // The display bit means exactly the declaring class name, a
            // dot and the canonical member name. No evaluation is elided
            // for format specs, conversions, debug fields or other text.
            let member = match &part.elements() {
                items0
                    if let Some([Literal(prefix), Interpolation(member)]) =
                        items0.as_array().map(|nodes| nodes.map(|n| n.classify()))
                        && prefix.value().strip_suffix('.') == Some(owner) =>
                {
                    member
                }
                items0
                    if let Some([Interpolation(class), Literal(dot), Interpolation(member)]) =
                        items0.as_array().map(|nodes| nodes.map(|n| n.classify()))
                        && dot.value() == "."
                        && class.conversion() == ast::ConversionFlag::None
                        && class.debug_text().is_none()
                        && class.format_spec().is_none()
                        && class.expression().as_attribute_expr().is_some_and(|attr| {
                            attr.attr().as_str() == "__name__"
                                && receiver_field(attr.value(), receiver) == Some("__class__")
                        }) =>
                {
                    member
                }
                _ => return false,
            };
            member.conversion() == ast::ConversionFlag::None
                && member.debug_text().is_none()
                && member.format_spec().is_none()
                && receiver_field(member.expression(), receiver) == Some("name")
        }
        _ => false,
    }
}

#[derive(Default)]
pub(crate) struct Members {
    pub(crate) plain: bool,
    pub(crate) object_values: bool,
    pub(crate) qualified_repr: bool,
    pub(crate) int_enum: bool,
    pub(crate) http: Option<HttpEnum>,
    pub(crate) http_members: Vec<crate::ir::HttpMember>,
    pub(crate) values: Vec<(String, String)>,
    pub(crate) names: HashMap<String, usize>,
    pub(crate) declared: Vec<String>,
    indices: HashMap<String, usize>,
    highest_code: Option<u16>,
}

impl Members {
    /// Plain Enum members remain nominal tags even with integer values.
    pub(crate) fn plain_integer(&self) -> bool {
        self.plain && !self.http_members.is_empty()
    }

    // Integer aliases share the first canonical tag. A later auto() uses
    // the largest value assigned so far, even after out-of-order literals.
    fn integer_value(&mut self, code: u16) -> String {
        let value = code.to_string();
        if !self.indices.contains_key(&value) {
            self.highest_code = Some(self.highest_code.unwrap_or(0).max(code));
            self.http_members.push(crate::ir::HttpMember {
                code: Some(code),
                phrase: String::new(),
                description: String::new(),
            });
        }
        value
    }

    pub(super) fn declare(
        &mut self,
        graph: &SourceGraph,
        module: &SourceModule,
        module_id: usize,
        member: ast::StmtAssign<'_>,
        bindings: &HashSet<String>,
    ) -> Result<String, String> {
        let Some([ast::ExprKind::Name(target)]) = member
            .targets()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return Err(module.error(&member, "a StrEnum member requires one name"));
        };
        let name = target.id();
        // A single leading underscore does not make an enum member
        // private. Keep special names and class name mangling out.
        let ordinary_marker = self.int_enum && !name.starts_with("__") && !name.ends_with('_');
        if name.starts_with('_') && !ordinary_marker
            || matches!(name, "name" | "value" | "mro")
            || bindings.contains(name)
        {
            return Err(module.error(&target, "duplicate or reserved enum member name"));
        }
        let value = match member.value().classify() {
            ast::ExprKind::Call(call)
                if (self.int_enum || self.plain)
                    && call.arguments().is_empty()
                    && !shadowed(call.func(), bindings)
                    && graph.resolve(module_id, call.func())
                        == Some(Binding::Intrinsic(Intrinsic::EnumAuto)) =>
            {
                if self.plain && !self.values.is_empty() && !self.plain_integer() {
                    return Err(module.error(&member, "Enum auto() requires integer predecessors"));
                }
                let code = self
                    .highest_code
                    .unwrap_or(0)
                    .checked_add(1)
                    .ok_or_else(|| module.error(&member, "automatic enum value is out of range"))?;
                self.integer_value(code)
            }
            ast::ExprKind::Tuple(tuple) if let Some(http) = self.http => {
                let invalid = || module.error(&member, "invalid bundled HTTP enum member");
                let string = |expr: ast::Expr<'_>| {
                    expr.as_string_literal_expr()
                        .map(|s| s.value().to_str().to_owned())
                        .ok_or_else(invalid)
                };
                let (code, value, phrase, description) = match (http, tuple.elts()) {
                    (HttpEnum::Status, items0)
                        if let Some(([number, phrase], rest)) = items0.split_first_chunk()
                            && rest.len() <= 1 =>
                    {
                        let ast::Number::Int(number) =
                            &number.as_number_literal_expr().ok_or_else(invalid)?.value()
                        else {
                            return Err(invalid());
                        };
                        let code = number
                            .as_i64()
                            .and_then(|n| u16::try_from(n).ok())
                            .ok_or_else(invalid)?;
                        (
                            Some(code),
                            code.to_string(),
                            string(phrase)?,
                            rest.first().map(string).transpose()?.unwrap_or_default(),
                        )
                    }
                    (HttpEnum::Method, items0)
                        if let Some([value, description]) = items0.as_array() =>
                    {
                        (None, string(value)?, String::new(), string(description)?)
                    }
                    _ => return Err(invalid()),
                };
                self.http_members.push(crate::ir::HttpMember {
                    code,
                    phrase,
                    description,
                });
                value
            }
            ast::ExprKind::Call(call)
                if self.plain
                    && call.arguments().is_empty()
                    && !shadowed(call.func(), bindings)
                    && graph.reads_builtin(module_id, call.func(), "object") =>
            {
                if !self.values.is_empty() && !self.object_values {
                    return Err(module.error(&member, "mixed object and scalar Enum payloads"));
                }
                // Every object() produces a fresh identity. An alias copies
                // the canonical index key without allocating another owner.
                self.object_values = true;
                self.values.len().to_string()
            }
            ast::ExprKind::NumberLiteral(_) | ast::ExprKind::StringLiteral(_)
                if self.object_values =>
            {
                return Err(module.error(&member, "mixed object and scalar Enum payloads"));
            }
            ast::ExprKind::NumberLiteral(literal)
                if (self.plain || self.int_enum)
                    && let ast::Number::Int(number) = &literal.value() =>
            {
                if self.plain && !self.values.is_empty() && !self.plain_integer() {
                    return Err(module.error(&member, "mixed integer and string Enum payloads"));
                }
                // Use the existing immediate integer column. Aliases must not
                // add rows or shift the value of the next canonical member.
                let code = number
                    .as_i64()
                    .and_then(|n| u16::try_from(n).ok())
                    .ok_or_else(|| module.error(&member, "Enum integer is out of range"))?;
                self.integer_value(code)
            }
            ast::ExprKind::Name(previous) if let Some(&index) = self.names.get(previous.id()) => {
                self.values[index].1.clone()
            }
            _ if self.int_enum => {
                return Err(module.error(&member, "IntEnum members require a small nonnegative integer, auto(), or an earlier member"));
            }
            ast::ExprKind::StringLiteral(_) if self.plain_integer() => {
                return Err(module.error(&member, "mixed integer and string Enum payloads"));
            }
            ast::ExprKind::StringLiteral(literal) => {
                crate::frontend::check_string(literal, &module.source)?;
                literal.value().to_str().to_owned()
            }
            ast::ExprKind::Call(call)
                if call.arguments().args().is_empty()
                    && call.arguments().keywords().is_empty()
                    && !shadowed(call.func(), bindings)
                    && !self.plain
                    && graph.resolve(module_id, call.func())
                        == Some(Binding::Intrinsic(Intrinsic::EnumAuto)) =>
            {
                if !name.is_ascii() {
                    return Err(
                        module.error(&target, "StrEnum auto() requires an ASCII member name")
                    );
                }
                name.to_ascii_lowercase()
            }
            // Arbitrary payloads have no fixed member table representation.
            _ if self.plain => {
                return Err(module.error(
                    &member.value(),
                    "native Enum members require a literal string, a small nonnegative integer, auto(), or an earlier member",
                ));
            }
            _ => {
                return Err(module.error(
                    &member.value(),
                    "StrEnum members require a literal string, auto(), or an earlier member",
                ));
            }
        };
        let index = *self.indices.entry(value.clone()).or_insert_with(|| {
            let index = self.values.len();
            self.values.push((name.to_owned(), value));
            index
        });
        self.names.insert(name.to_owned(), index);
        self.declared.push(name.to_owned());
        Ok(name.to_owned())
    }
}

fn shadowed(mut expression: ast::Expr<'_>, bindings: &HashSet<String>) -> bool {
    while let ast::ExprKind::Attribute(attribute) = expression.classify() {
        expression = attribute.value();
    }
    matches!(expression.classify(), ast::ExprKind::Name(name) if bindings.contains(name.id()))
}
