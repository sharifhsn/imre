//! Closed type tests refine local values without refining aliased heap storage.

use super::*;
use crate::ir::{CalendarType, InstanceType};
use ruff_python_ast::CmpOp;
use ruff_python_ast::UnaryOp;
use ty_python_semantic::types::KnownClass;

/// A runtime-checked base slot, usable only for an immediate read.
#[derive(Clone, Copy)]
pub(super) struct RecordField {
    owner: (usize, usize),
    receiver: Type,
    storage: Type,
    member: Type,
}

/// A pure singleton test partitions one tagged local into three cases.
/// An integer can equal a bool without being either bool singleton.
#[derive(Clone, Copy)]
pub(super) struct BoolCases {
    slot: usize,
    possible: u8,
}

impl BoolCases {
    const TRUE: u8 = 1;
    const FALSE: u8 = 2;
    const BOOL: u8 = Self::TRUE | Self::FALSE;
    const OTHER: u8 = 4;
    const ALL: u8 = Self::BOOL | Self::OTHER;
}

impl Checker<'_> {
    /// Only identity, negation and short-circuit combinations of *the same*
    /// assigned local can carry a proof between clauses. In particular, a
    /// walrus, attribute read, equality or arbitrary call cancels the chain.
    fn singleton_cases(&self, test: ast::Expr<'_>) -> Option<BoolCases> {
        match test.classify() {
            ast::ExprKind::Compare(compare) => {
                let (left, op @ (CmpOp::Is | CmpOp::IsNot), right) = compare.as_single()? else {
                    return None;
                };
                let ((ast::ExprKind::Name(name), ast::ExprKind::BooleanLiteral(b))
                | (ast::ExprKind::BooleanLiteral(b), ast::ExprKind::Name(name))) =
                    (left.classify(), right.classify())
                else {
                    return None;
                };
                let &slot = self.names.get(name.id())?;
                let stored = self.locals[slot];
                if self.module_scope
                    || !self.assigned.contains(&slot)
                    || !matches!(self.types.payload(stored).unwrap_or(stored), Type::Union(_))
                {
                    return None;
                }
                let bit = if b.value() {
                    BoolCases::TRUE
                } else {
                    BoolCases::FALSE
                };
                Some(BoolCases {
                    slot,
                    possible: if op == CmpOp::Is {
                        bit
                    } else {
                        BoolCases::ALL ^ bit
                    },
                })
            }
            ast::ExprKind::UnaryOp(u) if u.op() == UnaryOp::Not => {
                let mut cases = self.singleton_cases(u.operand())?;
                cases.possible ^= BoolCases::ALL;
                Some(cases)
            }
            ast::ExprKind::BoolOp(b) => {
                let mut operands = b.values().iter();
                let mut cases = self.singleton_cases(operands.next()?)?;
                for operand in operands {
                    let other = self.singleton_cases(operand)?;
                    if other.slot != cases.slot {
                        return None;
                    }
                    if b.op() == ast::BoolOp::And {
                        cases.possible &= other.possible;
                    } else {
                        cases.possible |= other.possible;
                    }
                }
                Some(cases)
            }
            _ => None,
        }
    }

    /// Refine only exact, projectable two-member layouts. Unknown tags
    /// and partial exclusions leave storage unchanged. Never discard the
    /// condition or skip checking a suite on a contradictory path.
    pub(super) fn restrict_singletons(
        &mut self,
        test: ast::Expr<'_>,
        truth: bool,
        incoming: Option<BoolCases>,
    ) -> Option<BoolCases> {
        let mut cases = self.singleton_cases(test)?;
        let slot = cases.slot;
        if !truth {
            cases.possible ^= BoolCases::ALL;
        }
        if let Some(previous) = incoming
            && previous.slot == slot
        {
            cases.possible &= previous.possible;
        }
        let storage = self.locals[slot];
        let current = self.narrowed.get(&slot).copied().unwrap_or(storage);
        let payload = self.types.payload(current).unwrap_or(current);
        let members = self.types.members(payload)?;
        let (boolean, other) = match members.as_slice() {
            [a, b] if a.is_bool() => (*a, *b),
            [a, b] if b.is_bool() => (*b, *a),
            _ => return None,
        };
        let ty = match cases.possible {
            0 => return None,
            BoolCases::OTHER if current == payload => other,
            BoolCases::OTHER if self.types.optional_union_member(storage, other) => {
                self.types.optional(other)
            }
            value if value & BoolCases::OTHER == 0 => boolean,
            _ => return Some(cases),
        };
        self.narrowed.insert_mut(slot, ty);
        Some(cases)
    }

    /// A guard on a field cannot refine later reads through aliases. Load both
    /// operands once and in order, then either compare the actual payloads or
    /// handle absence using those same values. Comparing a None for
    /// equality never invokes tuple element comparisons.
    pub(super) fn optional_comparison(&mut self, values: &[Expr], ops: &[CmpOp]) -> Option<Expr> {
        let [op] = ops else { return None };
        let symbol = match op {
            CmpOp::Lt => Some("<"),
            CmpOp::LtE => Some("<="),
            CmpOp::Gt => Some(">"),
            CmpOp::GtE => Some(">="),
            CmpOp::Eq | CmpOp::NotEq => None,
            _ => return None,
        };
        let [a, b] = values else { return None };
        let left = self.types.payload(a.ty).unwrap_or(a.ty);
        let right = self.types.payload(b.ty).unwrap_or(b.ty);
        if left == a.ty && right == b.ty {
            return None;
        }
        // Scalar equality already has direct native operations. Tuples
        // with a common layout can use the ordinary recursive comparator
        // after projecting the optional, including prefix-compatible pairs.
        let tuple = left == right && self.types.ordered_tuple_comparison(left);
        let scalar_order = symbol.is_some()
            && matches!(
                (left, right),
                (Type::Int | Type::Float, Type::Int | Type::Float)
                    | (Type::Str, Type::Str)
                    | (Type::Bytes, Type::Bytes)
            );
        if !(tuple || scalar_order) {
            return None;
        }
        let mut scope = calls::ArgumentScope::default();
        let a = scope.hold(self, a.clone());
        let b = scope.hold(self, b.clone());
        let payload = |value: &Expr, ty: Type| {
            if value.ty == ty {
                value.clone()
            } else {
                Expr {
                    ty,
                    kind: ExprKind::Unwrap(Box::new(value.clone())),
                }
            }
        };
        let present = Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(vec![payload(&a, left), payload(&b, right)], vec![*op]),
        };
        let missing = |left_none: bool, right_none: bool| {
            let Some(symbol) = symbol else {
                return Expr::boolean((left_none == right_none) == (*op == CmpOp::Eq));
            };
            let name = |none, ty| {
                if none {
                    String::from("NoneType")
                } else if tuple {
                    String::from("tuple")
                } else {
                    self.type_name(ty)
                }
            };
            let l = name(left_none, left);
            let r = name(right_none, right);
            calls::type_error(
                Type::Bool,
                Vec::new(),
                format!("'{symbol}' not supported between instances of '{l}' and '{r}'"),
            )
        };
        let select = |value: &Expr, ty: Type, absent: Expr, present: Expr| {
            if value.ty == ty {
                return present;
            }
            let is_none = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![value.clone()]),
            };
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Conditional(Box::new(is_none), Box::new(absent), Box::new(present)),
            }
        };
        let absent = select(&b, right, missing(true, true), missing(true, false));
        let present = select(&b, right, missing(false, true), present);
        Some(scope.finish(select(&a, left, absent, present)))
    }

    /// A literal set can contain a separate None arm without requiring
    /// mutable sets of arbitrary objects. Root the key once, and check all
    /// string literals even when the key is known to be None.
    pub(super) fn optional_text_membership(
        &mut self,
        key: &Expr,
        display: ast::ExprSet<'_>,
    ) -> Result<Option<Expr>, String> {
        let optional = self.types.payload(key.ty) == Some(Type::Str);
        if !optional && !matches!(key.ty, Type::Str | Type::StrLiteral(_) | Type::None) {
            return Ok(None);
        }
        let none = display.elts().iter().any(ast::Expr::is_none_literal_expr);
        if (!optional && !none && key.ty != Type::None)
            || !display.elts().iter().all(|item| {
                matches!(
                    item.classify(),
                    ast::ExprKind::StringLiteral(_) | ast::ExprKind::NoneLiteral(_)
                )
            })
        {
            return Ok(None);
        }
        let mut values = Vec::new();
        for item in display.elts() {
            if !item.is_none_literal_expr() {
                values.push(Self::string_value(self.expr(item)?));
            }
        }
        let mut scope = calls::ArgumentScope::default();
        let key = scope.hold(self, Self::string_value(key.clone()));
        if key.ty == Type::None {
            return Ok(Some(scope.finish(Expr::boolean(none))));
        }
        let text = if optional {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Unwrap(Box::new(key.clone())),
            }
        } else {
            key.clone()
        };
        let found = if values.is_empty() {
            Expr::boolean(false)
        } else {
            let strings = Expr {
                ty: self.types.set(Type::Str),
                kind: ExprKind::Set {
                    element: Type::Str,
                    values,
                },
            };
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::SetContains, vec![text, strings]),
            }
        };
        let result = if optional {
            let absent = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![key]),
            };
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Conditional(
                    Box::new(absent),
                    Box::new(Expr::boolean(none)),
                    Box::new(found),
                ),
            }
        } else {
            found
        };
        Ok(Some(scope.finish(result)))
    }

    /// Every admitted arm has builtin empty formatting equal to str().
    /// The scalar formatter borrows the single rooted word, including
    /// nullable zero and both boolean singletons, and decodes its actual tag.
    pub(super) fn scalar_union_text(&self, value: &Expr) -> Option<Expr> {
        let regex = |ty| {
            matches!(
                ty,
                Type::RegexPattern
                    | Type::RegexBytesPattern
                    | Type::RegexMatch
                    | Type::RegexBytesMatch
            )
        };
        // These exact native objects inherit the default str and format
        // implementations. A union formatter must still distinguish a raw
        // string from the quoted spelling inside a compiled pattern.
        if regex(value.ty) {
            return Some(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Repr, vec![value.clone()]),
            });
        }
        let scalar = |ty| {
            regex(ty)
                || matches!(
                    ty,
                    Type::Str
                        | Type::Bool
                        | Type::Int
                        | Type::Bytes
                        | Type::Float
                        | Type::Path
                        | Type::PurePath(_)
                )
        };
        let payload = self.types.payload(value.ty);
        let ty = payload.unwrap_or(value.ty);
        match self.types.members(ty) {
            Some(arms) if arms.iter().copied().all(scalar) => {}
            None if payload.is_some() && scalar(ty) => {}
            _ => return None,
        }
        Some(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::Str(None), vec![value.clone()]),
        })
    }

    /// Convert a closed scalar union one arm at a time. In particular
    /// asking for int must not round an integer through a float first.
    /// An absent value raises only if that branch executes.
    pub(super) fn scalar_number(
        &mut self,
        value: Expr,
        target: Type,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let name = if target == Type::Int { "int" } else { "float" };
        if let Some(converted) = self.map_protocol_arms(&value, &call, name, |this, arm| {
            this.scalar_number(arm, target, call)
        })? {
            return Ok(converted);
        }
        if value.ty == target {
            return Ok(value);
        }
        if value.ty == Type::None {
            let accepts = if target == Type::Int {
                "a string, a bytes-like object or a real number"
            } else {
                "a string or a real number"
            };
            return Ok(calls::type_error(
                target,
                Vec::new(),
                format!("{name}() argument must be {accepts}, not 'NoneType'"),
            ));
        }
        if !matches!(
            value.ty,
            Type::Str | Type::Bytes | Type::Int | Type::Float | Type::Bool
        ) {
            return Err(self.unsupported_builtin(name, &call));
        }
        let inputs = vec![value];
        let op = if target == Type::Int {
            self.checked_builtin_call(Builtin::Int, call, &inputs)
        } else {
            self.checked_builtin_call(Builtin::Float, call, &inputs)
        };
        Ok(Expr {
            ty: target,
            kind: ExprKind::Builtin(op, inputs),
        })
    }

    /// Store a protocol operand once, then provide the test and exact values for
    /// its two possible layouts. The caller assigns the operand to the returned slot.
    pub(super) fn protocol_alternatives(&mut self, ty: Type) -> Option<(usize, Expr, Expr, Expr)> {
        if self
            .types
            .members(ty)
            .is_some_and(|members| members.len() != 2)
        {
            return None;
        }
        self.split_protocol_union(ty)
    }

    /// Split off one possible layout, keeping the remaining alternatives as a typed union.
    pub(super) fn split_protocol_union(&mut self, ty: Type) -> Option<(usize, Expr, Expr, Expr)> {
        let payload = self.types.payload(ty);
        let members = self.types.members(ty);
        if payload.is_none() && members.is_none() {
            return None;
        }
        let slot = self.hidden(ty);
        let (test, first, second) = if let Some(payload) = payload {
            (
                Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::IsNone, vec![self.local(slot)]),
                },
                Expr::none(),
                Expr {
                    ty: payload,
                    kind: ExprKind::Unwrap(Box::new(self.local(slot))),
                },
            )
        } else {
            let members = members.unwrap();
            let rest = self.types.declared_union(&members[1..])?;
            self.protocol_members(&self.local(slot), members[0], rest)
        };
        Some((slot, test, first, second))
    }

    /// Root a closed protocol operand once, then run only the selected
    /// operation at runtime. Callers check both arms against the same
    /// contract and may recursively split larger unions. A single layout
    /// takes the original direct path without any extra slot or tag.
    pub(super) fn map_protocol_arms(
        &mut self,
        value: &Expr,
        at: &impl Ranged,
        operation: &str,
        mut check: impl FnMut(&mut Self, Expr) -> Result<Expr, String>,
    ) -> Result<Option<Expr>, String> {
        let Some((slot, test, first, second)) = self.split_protocol_union(value.ty) else {
            return Ok(None);
        };
        let mut left = check(self, first)?;
        let mut right = check(self, second)?;
        // A branch that only raises supplies no Python value to the join.
        if matches!(left.kind, ExprKind::Builtin(Builtin::RaiseException, _)) {
            left.ty = right.ty;
        } else if matches!(right.kind, ExprKind::Builtin(Builtin::RaiseException, _)) {
            right.ty = left.ty;
        }
        let ty = self.types.join(left.ty, right.ty).ok_or_else(|| {
            error(
                self.source,
                at,
                &format!("{operation} protocol branches require compatible native return types"),
            )
        })?;
        Ok(Some(Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, value.clone())],
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Conditional(
                        Box::new(test),
                        Box::new(self.coerce(left, ty, at)?),
                        Box::new(self.coerce(right, ty, at)?),
                    ),
                }),
                clear: vec![slot],
            },
        }))
    }

    /// Select the active layout of a rooted union without evaluating its receiver again.
    pub(super) fn protocol_members(
        &self,
        source: &Expr,
        first: Type,
        rest: Type,
    ) -> (Expr, Expr, Expr) {
        // A record stored in the base arm can have any of its concrete layouts.
        let alternatives = match first {
            Type::Class(base) => self
                .classes
                .declarations
                .concrete_layouts(base)
                .map(|class| ir::InstanceType::Exact(Type::Class(class)))
                .collect(),
            ty => vec![ir::InstanceType::Exact(ty)],
        };
        let project = |ty| Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::UnionProject, vec![source.clone()]),
        };
        (
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsInstance(alternatives), vec![source.clone()]),
            },
            project(first),
            project(rest),
        )
    }

    /// A stream union can retain a concrete wrapper or a Python proxy.
    /// Implicit iteration looks up special methods on the type. A proxy
    /// that forwards arbitrary attributes need not be iterable.
    pub(super) fn can_iterate_stream(&self, ty: Type) -> bool {
        if self.types.is_line_stream(ty) {
            return true;
        }
        let Some(records) = self.types.stream_records(ty) else {
            return false;
        };
        self.types.stream_widens(self.types.io_union(), ty)
            && records.into_iter().all(|id| {
                let classes = self.classes.declarations;
                // A subclass can override the special methods or the base's
                // readline. Keep such dispatch out of this sealed operation.
                if !classes.concrete_layouts(id).eq(std::iter::once(id)) {
                    return false;
                }
                let class = &classes.definitions[id];
                if class.text_wrapper() {
                    return ["__iter__", "__next__", "readline"]
                        .iter()
                        .all(|name| self.inherited_stream_member(id, name));
                }
                class.attribute_delegate.is_some()
                    && ["__iter__", "__next__", "__getitem__"].iter().all(|&name| {
                        !class.concrete_methods.contains(name)
                            && !class.static_bindings.contains_key(name)
                            && !class.fields.iter().any(|field| field.name == name)
                    })
            })
    }

    /// A file is its own iterator. Keep the original tagged owner rooted
    /// and project its live handle only for the check or a single pull.
    /// Iteration checks closure at acquisition even without any pulls.
    pub(super) fn stream_iteration(&self, stream: Expr, pull: bool) -> Expr {
        debug_assert!(self.can_iterate_stream(stream.ty));
        let tagged = !self.types.is_stream_handle(stream.ty);
        let operation = |source: Expr| {
            if !pull {
                return Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::FileIterCheck, vec![source]),
                };
            }
            let line = Expr {
                ty: if matches!(source.ty, Type::BinaryIO | Type::BytesIO) {
                    Type::Bytes
                } else {
                    Type::Str
                },
                kind: ExprKind::Builtin(Builtin::FileReadline, vec![source]),
            };
            if !tagged {
                return line;
            }
            Expr {
                ty: self.types.union(&[Type::Str, Type::Bytes]).unwrap(),
                kind: ExprKind::Builtin(Builtin::UnionInject, vec![line]),
            }
        };
        if !tagged {
            return operation(stream);
        }
        let (test, text, binary) = self.protocol_members(&stream, Type::TextIO, Type::BinaryIO);
        let yes = operation(text);
        let mut value = Expr {
            ty: yes.ty,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(operation(binary))),
        };
        for id in self.types.stream_records(stream.ty).unwrap_or_default() {
            let (test, record, _) =
                self.protocol_members(&stream, Type::Class(id), self.types.io_union());
            let class = &self.classes.declarations.definitions[id];
            let selected = if class.text_wrapper() {
                operation(Expr {
                    ty: Type::TextWrapper,
                    kind: ExprKind::Field(Box::new(record), 0),
                })
            } else {
                let reason = if pull { "an iterator" } else { "iterable" };
                calls::type_error(
                    value.ty,
                    vec![],
                    format!("'{}' object is not {reason}", class.node().name()),
                )
            };
            value = Expr {
                ty: value.ty,
                kind: ExprKind::Conditional(Box::new(test), Box::new(selected), Box::new(value)),
            };
        }
        value
    }

    /// The default is evaluated even for present attributes. Keep a widened
    /// stream tagged until the selected arm is known. Binary streams and
    /// StringIO have no underlying binary buffer of their own.
    pub(super) fn stream_getattr(
        &mut self,
        args: &[Expr],
        call: ast::ExprCall<'_>,
        field_names: Option<Type>,
    ) -> Result<Option<Expr>, String> {
        let [receiver, key, default] = args else {
            return Ok(None);
        };
        if let Some(records) = self.types.stream_records(receiver.ty)
            && let ExprKind::Str(name) = &key.kind
            && matches!(name.as_str(), "buffer" | "encoding" | "errors")
            && default.ty == Type::None
            && call.arguments().keywords().is_empty()
            && records
                .iter()
                .all(|&id| self.inherited_stream_member(id, name))
        {
            // Evaluate the arguments once, then look up only the live arm.
            // A wrapped proxy is a record with its own methods and identity.
            let mut scope = calls::ArgumentScope::default();
            let held = scope.hold(self, receiver.clone());
            scope.hold(self, default.clone());
            let native = self.types.io_union();
            let fallback = Expr {
                ty: native,
                kind: ExprKind::Builtin(Builtin::UnionProject, vec![held.clone()]),
            };
            let mut result = self
                .stream_getattr(&[fallback, key.clone(), Expr::none()], call, None)?
                .expect("checked stream attribute");
            let mut proxies = Vec::new();
            for id in records {
                let (test, record, _) = self.protocol_members(&held, Type::Class(id), native);
                let selected = if let Some(value) = self.proxy_buffer(&record, name)? {
                    let Some(Type::Class(proxy)) = self.types.payload(value.ty) else {
                        unreachable!()
                    };
                    proxies.push(proxy);
                    value
                } else {
                    let base = Expr {
                        ty: Type::TextWrapper,
                        kind: ExprKind::Field(Box::new(record), 0),
                    };
                    self.stream_getattr(&[base, key.clone(), Expr::none()], call, None)?
                        .expect("checked text wrapper attribute")
                };
                let ty = if proxies.is_empty() {
                    result.ty
                } else {
                    let Some(layout) = self.types.binary_stream(proxies.clone()) else {
                        return Ok(None);
                    };
                    self.types.optional(layout)
                };
                result = Expr {
                    ty,
                    kind: ExprKind::Conditional(
                        Box::new(test),
                        Box::new(self.coerce(selected, ty, &call)?),
                        Box::new(self.coerce(result, ty, &call)?),
                    ),
                };
            }
            return Ok(Some(scope.finish(result)));
        }
        let union = self.types.is_io_union(receiver.ty);
        if !(union
            || matches!(
                receiver.ty,
                Type::BinaryIO | Type::BytesIO | Type::TextIO | Type::TextWrapper | Type::StringIO
            ))
            || default.ty != Type::None
            || !call.arguments().keywords().is_empty()
        {
            return Ok(None);
        }
        if !union && let ExprKind::Str(name) = &key.kind {
            use ir::FileQuery;
            if name == "read1" && matches!(receiver.ty, Type::BytesIO | Type::BinaryIO) {
                let mut scope = calls::ArgumentScope::default();
                let stream = scope.hold(self, receiver.clone());
                scope.hold(self, default.clone());
                let method = self.binary_read_once_value(stream.clone());
                let ty = self.types.optional(method.ty);
                let value = self.coerce(method, ty, &call)?;
                let lookup = if stream.ty == Type::BytesIO {
                    value
                } else {
                    let buffered = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(
                            Builtin::IsInstance(vec![InstanceType::IoBase(ir::IoBase::Buffered)]),
                            vec![stream],
                        ),
                    };
                    Expr {
                        ty,
                        kind: ExprKind::Conditional(
                            Box::new(buffered),
                            Box::new(value),
                            Box::new(Expr::absent(ty)),
                        ),
                    }
                };
                return Ok(Some(scope.finish(lookup)));
            }
            let query = match name.as_str() {
                "readable" => Some(FileQuery::Readable),
                "writable" => Some(FileQuery::Writable),
                "seekable" => Some(FileQuery::Seekable),
                _ => None,
            };
            if let Some(query) = query {
                let mut scope = calls::ArgumentScope::default();
                let stream = scope.hold(self, receiver.clone());
                scope.hold(self, default.clone());
                let callback = self.stream_query_value(stream, query);
                let ty = self.types.optional(callback.ty);
                return Ok(Some(scope.finish(self.coerce(callback, ty, &call)?)));
            }
        }
        let names = match &key.kind {
            ExprKind::Str(name) => vec![name.clone()],
            kind => {
                let domain = match kind {
                    ExprKind::Builtin(Builtin::LiteralView, args) => Some(args[0].ty),
                    _ => field_names,
                };
                let Some(names) = domain.and_then(|ty| self.types.literal_strings(ty)) else {
                    return Ok(None);
                };
                names.to_vec()
            }
        };
        let buffer = names.len() == 1 && names[0] == "buffer";
        if !buffer
            && (names.is_empty()
                || !names
                    .iter()
                    .all(|name| matches!(name.as_str(), "encoding" | "errors")))
        {
            return Ok(None);
        }
        let mut scope = calls::ArgumentScope::default();
        let stream = scope.hold(self, receiver.clone());
        let key = self.coerce(key.clone(), Type::Str, &call)?;
        let key = scope.hold(self, key);
        scope.hold(self, default.clone());
        let ty = self
            .types
            .optional(if buffer { Type::BinaryIO } else { Type::Str });
        let lookup = |stream: Expr| {
            let get = |op| Expr {
                ty,
                kind: ExprKind::Builtin(op, vec![stream.clone()]),
            };
            if buffer {
                get(Builtin::TextWrapperBuffer { detach: false })
            } else if names.len() == 1 {
                get(Builtin::TextMetadata {
                    errors: names[0] == "errors",
                })
            } else {
                let test =
                    pipelines::compare(Compare::Equal, key.clone(), unpacking::string("errors"));
                Expr {
                    ty,
                    kind: ExprKind::Conditional(
                        Box::new(test),
                        Box::new(get(Builtin::TextMetadata { errors: true })),
                        Box::new(get(Builtin::TextMetadata { errors: false })),
                    ),
                }
            }
        };
        let result = if union {
            let (is_text, text, _) = self.protocol_members(&stream, Type::TextIO, Type::BinaryIO);
            Expr {
                ty,
                kind: ExprKind::Conditional(
                    Box::new(is_text),
                    Box::new(lookup(text)),
                    Box::new(Expr::absent(ty)),
                ),
            }
        } else if matches!(stream.ty, Type::BinaryIO | Type::BytesIO) {
            Expr::absent(ty)
        } else {
            lookup(stream)
        };
        Ok(Some(scope.finish(result)))
    }

    /// A binary sink takes an immutable view for the duration of one write.
    /// The original bytearray and all aliases remain mutable.
    pub(super) fn buffer_snapshot(&mut self, data: Expr) -> Expr {
        debug_assert!(self.types.byte_buffer(data.ty));
        let snapshot = |array| Expr {
            ty: Type::Bytes,
            kind: ExprKind::Builtin(Builtin::Bytes, vec![array]),
        };
        match data.ty {
            Type::Bytes => data,
            Type::ByteArray => snapshot(data),
            _ => {
                let mut scope = calls::ArgumentScope::default();
                let data = scope.hold(self, data);
                let (immutable, bytes, array) =
                    self.protocol_members(&data, Type::Bytes, Type::ByteArray);
                scope.finish(Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Conditional(
                        Box::new(immutable),
                        Box::new(bytes),
                        Box::new(snapshot(array)),
                    ),
                })
            }
        }
    }

    /// Load the target before evaluating the RHS. Only bytes allocate a new
    /// result. A bytearray remains the assignment result even if the RHS
    /// rebinds the target. Preserve an aliased source for the resize check.
    pub(super) fn buffer_iadd(&mut self, left: Expr, right: Expr) -> Expr {
        debug_assert!(self.types.byte_buffer(left.ty) && self.types.byte_buffer(right.ty));
        let mut scope = calls::ArgumentScope::default();
        let left = scope.hold(self, left);
        let right = scope.hold(self, right);
        let concat = |bytes, rhs| Expr {
            ty: Type::Bytes,
            kind: ExprKind::Binary(Binary::Add, Box::new(bytes), Box::new(rhs), None),
        };
        let extend = |checker: &Self, array: Expr, rhs: Expr| {
            let add = |item| Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::ByteArrayExtend { augmented: true },
                    vec![array.clone(), item],
                ),
            };
            let operation = if matches!(rhs.ty, Type::Union(_)) {
                let (immutable, bytes, source) =
                    checker.protocol_members(&rhs, Type::Bytes, Type::ByteArray);
                Statement::If(
                    immutable,
                    vec![Statement::Expr(add(bytes))],
                    vec![Statement::Expr(add(source))],
                )
            } else {
                Statement::Expr(add(rhs))
            };
            Expr::scope(vec![operation], array, Vec::new())
        };
        let result = match left.ty {
            Type::Bytes => concat(left, self.buffer_snapshot(right)),
            Type::ByteArray => extend(self, left, right),
            ty => {
                let (immutable, bytes, array) =
                    self.protocol_members(&left, Type::Bytes, Type::ByteArray);
                let inject = |value| {
                    Box::new(Expr {
                        ty,
                        kind: ExprKind::Builtin(Builtin::UnionInject, vec![value]),
                    })
                };
                Expr {
                    ty,
                    kind: ExprKind::Conditional(
                        Box::new(immutable),
                        inject(concat(bytes, self.buffer_snapshot(right.clone()))),
                        inject(extend(self, array, right)),
                    ),
                }
            }
        };
        scope.finish(result)
    }

    /// The data argument is evaluated even when it cannot be written to the
    /// selected stream. A failed write is catchable by ordinary Python code.
    pub(super) fn io_write(
        &mut self,
        receiver: Expr,
        data: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let data = if matches!(data.ty, Type::StrLiteral(_)) {
            self.coerce(data, Type::Str, &call)?
        } else {
            data
        };
        if !self.types.text_or_buffer(data.ty) {
            return Err(error(
                self.source,
                &call,
                "IO[Any].write requires str, bytes or bytearray",
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let stream = scope.hold(self, receiver);
        let data = scope.hold(self, data);
        let (is_text, text, binary) = self.protocol_members(&stream, Type::TextIO, Type::BinaryIO);
        let write = |stream: Expr, data: Expr| {
            let (op, args) = match (stream.ty, data.ty) {
                (Type::TextIO, Type::Str) => (Builtin::TextWrite, vec![stream, data]),
                (Type::BinaryIO, Type::Bytes) => (Builtin::BinaryWrite, vec![stream, data]),
                (Type::BinaryIO, Type::ByteArray) => {
                    let bytes = Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Builtin(Builtin::Bytes, vec![data]),
                    };
                    (Builtin::BinaryWrite, vec![stream, bytes])
                }
                _ => (
                    Builtin::FileWriteMismatch,
                    vec![stream, Expr::boolean(data.ty == Type::ByteArray)],
                ),
            };
            Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(op, args),
            }
        };
        let select = |test, yes, no| Expr {
            ty: Type::Int,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        };
        let operation = |stream: Expr| {
            let Some(members) = self.types.members(data.ty) else {
                return write(stream, data.clone());
            };
            // Project only the selected member. A mismatch reports the
            // original argument type even for a closed stream.
            let project = |ty| Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::UnionProject, vec![data.clone()]),
            };
            let mut arms = members.into_iter().rev();
            let mut result = write(stream.clone(), project(arms.next().unwrap()));
            for ty in arms {
                let test = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(
                        Builtin::IsInstance(vec![InstanceType::Exact(ty)]),
                        vec![data.clone()],
                    ),
                };
                result = select(test, write(stream.clone(), project(ty)), result);
            }
            result
        };
        Ok(scope.finish(select(is_text, operation(text), operation(binary))))
    }

    /// IO[Any] shares lifecycle operations but preserves the concrete data
    /// ABI of each read. Hold the receiver once, including effectful calls.
    pub(super) fn io_operation(
        &mut self,
        receiver: Expr,
        name: &str,
        size: Option<Expr>,
    ) -> Option<Expr> {
        use ir::FileQuery;
        debug_assert!(self.types.is_io_union(receiver.ty));
        let common = match name {
            "encoding" | "errors" => Some((
                self.types.optional(Type::Str),
                Builtin::TextMetadata {
                    errors: name == "errors",
                },
            )),
            "closed" => Some((Type::Bool, Builtin::FileQuery(FileQuery::Closed))),
            "readable" => Some((Type::Bool, Builtin::FileQuery(FileQuery::Readable))),
            "writable" => Some((Type::Bool, Builtin::FileQuery(FileQuery::Writable))),
            "seekable" => Some((Type::Bool, Builtin::FileQuery(FileQuery::Seekable))),
            "isatty" => Some((Type::Bool, Builtin::FileQuery(FileQuery::Isatty))),
            "fileno" => Some((Type::Int, Builtin::FileFileno)),
            "flush" => Some((Type::None, Builtin::TextFlush)),
            "close" => Some((Type::None, Builtin::TextClose)),
            "read" | "readline" => None,
            _ => return None,
        };
        let mut scope = calls::ArgumentScope::default();
        let stream = scope.hold(self, receiver);
        let size = size.map(|value| scope.hold(self, value));
        let (test, text, binary) = self.protocol_members(&stream, Type::TextIO, Type::BinaryIO);
        let operation = |stream: Expr| {
            if let Some((ty, op)) = &common {
                return Expr {
                    ty: *ty,
                    kind: ExprKind::Builtin(op.clone(), vec![stream]),
                };
            }
            let binary = stream.ty == Type::BinaryIO;
            let op = match (name, binary, size.is_some()) {
                ("readline", _, false) => Builtin::FileReadline,
                ("read", true, true) => Builtin::BinaryReadSize,
                ("read", false, true) => Builtin::TextReadSize,
                ("read", true, false) => Builtin::BinaryRead,
                ("read", false, false) => Builtin::TextRead,
                _ => unreachable!("checked IO method"),
            };
            let mut args = vec![stream];
            args.extend(size.clone());
            let value = Expr {
                ty: if binary { Type::Bytes } else { Type::Str },
                kind: ExprKind::Builtin(op, args),
            };
            Expr {
                ty: self.types.union(&[Type::Str, Type::Bytes]).unwrap(),
                kind: ExprKind::Builtin(Builtin::UnionInject, vec![value]),
            }
        };
        let yes = operation(text);
        let no = operation(binary);
        Some(scope.finish(Expr {
            ty: yes.ty,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        }))
    }

    pub(super) fn collection_members(&self, source: &Expr, item: Type) -> (Expr, Expr, Expr) {
        self.protocol_members(
            source,
            self.types.set(item),
            self.types.sequence_union(self.types.list(item)),
        )
    }

    /// The source and optional index are rooted by the caller. Both arms read the
    /// same item contract, using the selected container's own bounds and errors.
    pub(super) fn sequence_read(
        &self,
        source: &Expr,
        item: Type,
        index: Option<(&Expr, Option<Box<ir::FixedOrigin>>)>,
    ) -> Expr {
        if let Some(item) = self.types.set_collection_item(source.ty) {
            debug_assert!(index.is_none());
            let (test, set, sequence) = self.collection_members(source, item);
            let size = Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Len, vec![set]),
            };
            let rest = self.sequence_read(&sequence, item, None);
            return Expr {
                ty: Type::Int,
                kind: ExprKind::Conditional(Box::new(test), Box::new(size), Box::new(rest)),
            };
        }
        let field = self
            .types
            .sequence_tuple_element(source.ty)
            .expect("sequence tuple arm");
        let (test, list, tuple) =
            self.protocol_members(source, self.types.list(item), self.types.var_tuple(field));
        let operation = |ty, builtin, args| Expr {
            ty,
            kind: ExprKind::Builtin(builtin, args),
        };
        let (yes, no) = if let Some((index, origin)) = index {
            let mut read = operation(field, Builtin::TupleIndex, vec![tuple, index.clone()]);
            if field != item {
                debug_assert!(field == Type::BuiltinClass && self.types.class_selector(item));
                // Widen only this read. The tuple's owner and all stored words
                // retain their normal layout and indexing behavior.
                read = operation(item, Builtin::UnionInject, vec![read]);
            }
            (
                operation(item, Builtin::ListGet(origin), vec![list, index.clone()]),
                read,
            )
        } else {
            (
                operation(Type::Int, Builtin::Len, vec![list]),
                operation(Type::Int, Builtin::Len, vec![tuple]),
            )
        };
        Expr {
            ty: yes.ty,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        }
    }

    pub(super) fn object_buffer_projection(value: Expr, ty: Type) -> Expr {
        debug_assert_eq!(value.ty, Type::ObjectValue);
        let operation = if ty == Type::Str {
            Builtin::ObjectTextProject
        } else {
            Builtin::ObjectBufferProject
        };
        Expr {
            ty,
            kind: ExprKind::Builtin(operation, vec![value]),
        }
    }

    /// Reads a proved member through explicit ownership-preserving projection.
    /// Optional members keep zero intact until a separate non-None proof exists.
    pub(super) fn read_local(&self, slot: usize) -> Expr {
        let value = self.local(slot);
        let Some(&ty) = self.narrowed.get(&slot) else {
            return value;
        };
        if ty == Type::None {
            return Expr {
                ty,
                kind: ExprKind::None,
            };
        }
        if ty == value.ty {
            return value;
        }
        if self.unevaluated_views.contains(&(slot, ty)) {
            return Expr::local(slot, ty);
        }
        let storage = self.types.payload(value.ty).unwrap_or(value.ty);
        if matches!(storage, Type::PythonAst(_)) {
            let view = if storage == value.ty {
                value
            } else {
                Expr {
                    ty: storage,
                    kind: ExprKind::Unwrap(Box::new(value)),
                }
            };
            return python_ast::project(view, ty, self.types);
        }
        if storage == Type::Calendar(CalendarType::Date)
            && ty == Type::Calendar(CalendarType::DateTime)
            || matches!((storage, ty), (Type::Class(parent), Type::Class(child))
                if self.classes.parsers.child_of(child, parent)
                    || self.classes.declarations.definitions[child].bases.contains(&parent))
        {
            let record = if storage == value.ty {
                value
            } else {
                Expr {
                    ty: storage,
                    kind: ExprKind::Unwrap(Box::new(value)),
                }
            };
            return Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![record]),
            };
        }
        if self
            .types
            .partial_function(ty)
            .is_some_and(|p| p.callable == value.ty)
            || self.types.method_signature(ty) == Some(value.ty)
        {
            return Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            };
        }
        if matches!(value.ty, Type::AnnotationValue(_)) {
            let Type::Tuple(layout) = self.types.tuple(vec![ty]) else {
                unreachable!()
            };
            return Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::AnnotationMember(layout), vec![value]),
            };
        }
        if value.ty == Type::BinaryIO && ty == Type::BytesIO {
            return Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            };
        }
        // A probe on an optional object proves two things. The slot is
        // present and the contained object has the tested descriptor.
        // Unwrap the optional word before projecting the erased payload.
        let value = if storage == Type::ObjectValue && storage != value.ty {
            let object = Expr {
                ty: storage,
                kind: ExprKind::Unwrap(Box::new(value)),
            };
            if ty == storage {
                return object;
            }
            object
        } else {
            value
        };
        if value.ty == Type::ObjectValue && self.types.nullary_object_callback(ty) {
            return Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::ObjectProviderProject, vec![value]),
            };
        }
        if value.ty == Type::ObjectValue && self.types.text_or_buffer(ty) {
            return Self::object_buffer_projection(value, ty);
        }
        if value.ty == Type::ObjectValue && matches!(ty, Type::BytesIO | Type::StringIO) {
            return Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::ObjectStreamProject, vec![value]),
            };
        }
        if value.ty == Type::ObjectValue
            && let Type::Class(class) = ty
        {
            return Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::ObjectRecordProject(class), vec![value]),
            };
        }
        if matches!(value.ty, Type::Document(_)) {
            return if ty == Type::Str {
                documents::op(ir::DocumentOp::AsStr, Type::Str, vec![value])
            } else {
                Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
                }
            };
        }
        if matches!(ty, Type::IntLiteral(_)) && matches!(value.ty, Type::Int | Type::IntLiteral(_))
        {
            return literals::view(value, ty);
        }
        if matches!(ty, Type::StrLiteral(_)) && matches!(value.ty, Type::Str | Type::StrLiteral(_))
        {
            return literals::view(value, ty);
        }
        if self.types.payload(value.ty).unwrap_or(value.ty) == Type::Exception
            && matches!(
                ty,
                Type::ImportException | Type::TimeoutExpired | Type::NamedException(_)
            )
        {
            let value = if value.ty == Type::Exception {
                value
            } else {
                Expr {
                    ty: Type::Exception,
                    kind: ExprKind::Unwrap(Box::new(value)),
                }
            };
            return Expr {
                ty,
                kind: ExprKind::Builtin(
                    Builtin::process(ir::ProcessOperation::ExceptionView),
                    vec![value],
                ),
            };
        }
        let source = self.types.payload(value.ty).unwrap_or(value.ty);
        let target = self.types.payload(ty).unwrap_or(ty);
        let kind = if self.types.members(source).is_some_and(|members| {
            members.contains(&target)
                || self
                    .types
                    .members(target)
                    .is_some_and(|subset| subset.iter().all(|member| members.contains(member)))
        }) {
            ExprKind::Builtin(Builtin::UnionProject, vec![value])
        } else {
            debug_assert_eq!(self.types.payload(value.ty), Some(ty));
            ExprKind::Unwrap(Box::new(value))
        };
        Expr { ty, kind }
    }

    /// Keep the nominal tag through isinstance; convert only the selected integer member.
    pub(super) fn int_enum_union_value(&mut self, value: Expr) -> Option<Expr> {
        let members = self.types.members(value.ty)?;
        let [Type::Int, member @ Type::IntEnum(_)] = *members.as_slice() else {
            return None;
        };
        let slot = self.hidden(value.ty);
        let project = |ty| Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::UnionProject, vec![self.local(slot)]),
        };
        let test = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(
                Builtin::IsInstance(vec![InstanceType::Exact(member)]),
                vec![self.local(slot)],
            ),
        };
        Some(Expr {
            ty: Type::Int,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, value)],
                value: Box::new(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Conditional(
                        Box::new(test),
                        Box::new(Self::enum_integer(project(member))),
                        Box::new(project(Type::Int)),
                    ),
                }),
                clear: vec![slot],
            },
        })
    }

    fn number_storage(&self, ty: Type) -> bool {
        let ty = self.types.payload(ty).unwrap_or(ty);
        matches!(ty, Type::Int | Type::Float)
            || matches!(ty, Type::Union(_)) && ty == self.types.int_or_float()
    }

    /// Evaluate the original operands in order once. Only unbox the
    /// selected members, and keep the exact integer result on int/int.
    pub(super) fn number_sign(&mut self, op: ast::UnaryOp, value: Expr) -> Expr {
        if op == ast::UnaryOp::UAdd {
            return value;
        }
        debug_assert_eq!(op, ast::UnaryOp::USub);
        let ty = value.ty;
        let mut scope = calls::ArgumentScope::default();
        let input = scope.hold(self, value);
        let (test, integer, real) = self.protocol_members(&input, Type::Int, Type::Float);
        let negate = |arm: Expr| {
            let scalar = arm.ty;
            Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::UnionInject, vec![Expr::unary(op, arm, scalar)]),
            }
        };
        scope.finish(Expr {
            ty,
            kind: ExprKind::Conditional(
                Box::new(test),
                Box::new(negate(integer)),
                Box::new(negate(real)),
            ),
        })
    }

    /// Capture both operands before testing either tag. A successful
    /// concatenation has the narrower spelling when one input is exact.
    /// The two mismatches have different Python exceptions.
    pub(super) fn text_addition(
        &mut self,
        left: Expr,
        right: Expr,
        node: ast::SyntaxNode<'_>,
    ) -> Result<Expr, String> {
        fn add(
            checker: &mut Checker<'_>,
            a: &Expr,
            b: &Expr,
            node: ast::SyntaxNode<'_>,
        ) -> Result<Expr, String> {
            if let Some(value) =
                checker.map_protocol_arms(a, &node, "concatenation", |cx, arm| {
                    add(cx, &arm, b, node)
                })?
            {
                return Ok(value);
            }
            if let Some(value) =
                checker.map_protocol_arms(b, &node, "concatenation", |cx, arm| {
                    add(cx, a, &arm, node)
                })?
            {
                return Ok(value);
            }
            if a.ty == b.ty {
                return checker.binary_expr(ast::Operator::Add, a.clone(), b.clone(), node);
            }
            let message = if a.ty == Type::Str {
                r#"can only concatenate str (not "bytes") to str"#
            } else {
                "can't concat str to bytes"
            };
            Ok(calls::type_error(a.ty, vec![], message.to_owned()))
        }

        let mut scope = calls::ArgumentScope::default();
        let a = scope.hold(self, left);
        let b = scope.hold(self, right);
        let value = add(self, &a, &b, node)?;
        scope.clear.reverse();
        Ok(scope.finish(value))
    }

    pub(super) fn number_arithmetic(
        &mut self,
        op: ast::Operator,
        left: Expr,
        right: Expr,
        node: ast::SyntaxNode<'_>,
    ) -> Result<Expr, String> {
        let mut scope = calls::ArgumentScope::default();
        let a = scope.hold(self, left);
        // Preserve a known exponent's sign for integer power selection.
        let b = if op == ast::Operator::Pow && right.tagged_integer_literal().is_some() {
            right
        } else {
            scope.hold(self, right)
        };
        let number = self.types.int_or_float();
        let ty = if a.ty == Type::Float || b.ty == Type::Float || op == ast::Operator::Div {
            Type::Float
        } else {
            number
        };
        let variable = if a.ty == number { &a } else { &b };
        let (test, integer, real) = self.protocol_members(variable, Type::Int, Type::Float);
        let mut arm = |selected: Expr| {
            let (lhs, rhs) = if a.ty == number {
                (selected, b.clone())
            } else {
                (a.clone(), selected)
            };
            let result = self.binary_expr(op, lhs, rhs, node)?;
            self.coerce(result, ty, &node)
        };
        let yes = arm(integer)?;
        let no = arm(real)?;
        Ok(scope.finish(Expr {
            ty,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        }))
    }

    /// Numeric alternatives overlap. Keep integers exact until the selected
    /// leaf so a large integer cannot compare equal to its rounded double.
    /// Only built-in numbers can reach this tree. Evaluation and ownership
    /// stay in the caller's left-to-right argument scope.
    fn number_compare(&self, a: &Expr, b: &Expr, op: CmpOp) -> Expr {
        let choose = |test: Expr, yes: Expr, no: Expr| Expr {
            ty: Type::Bool,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        };
        if let Some(ty) = self.types.payload(a.ty) {
            let absent = |value: &Expr| Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![value.clone()]),
            };
            let both = if self.types.payload(b.ty).is_some() {
                absent(b)
            } else {
                Expr::boolean(false)
            };
            let present = Expr {
                ty,
                kind: ExprKind::Unwrap(Box::new(a.clone())),
            };
            return choose(absent(a), both, self.number_compare(&present, b, op));
        }
        if matches!(a.ty, Type::Union(_)) {
            debug_assert_eq!(a.ty, self.types.int_or_float());
            let (test, integer, real) = self.protocol_members(a, Type::Int, Type::Float);
            return choose(
                test,
                self.number_compare(&integer, b, op),
                self.number_compare(&real, b, op),
            );
        }
        if matches!(b.ty, Type::Optional(_) | Type::Union(_)) {
            let reversed = match op {
                CmpOp::Gt => CmpOp::Lt,
                CmpOp::GtE => CmpOp::LtE,
                CmpOp::Lt => CmpOp::Gt,
                CmpOp::LtE => CmpOp::GtE,
                _ => op,
            };
            return self.number_compare(b, a, reversed);
        }
        Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(vec![a.clone(), b.clone()], vec![op]),
        }
    }

    pub(super) fn number_comparison(&mut self, values: &[Expr], ops: &[CmpOp]) -> Option<Expr> {
        let [op @ (CmpOp::Eq | CmpOp::NotEq | CmpOp::Lt | CmpOp::LtE | CmpOp::Gt | CmpOp::GtE)] =
            ops
        else {
            return None;
        };
        let [left, right] = values else { return None };
        if !values
            .iter()
            .any(|v| matches!(v.ty, Type::Optional(_) | Type::Union(_)))
            || !values.iter().all(|v| self.number_storage(v.ty))
            || values
                .iter()
                .all(|v| self.types.payload(v.ty).unwrap_or(v.ty) == Type::Int)
        {
            return None;
        }
        // Ordering None is an error. Keep optional comparisons on the
        // ordinary path unless the operation is equality.
        if !matches!(op, CmpOp::Eq | CmpOp::NotEq)
            && values.iter().any(|v| self.types.payload(v.ty).is_some())
        {
            return None;
        }
        let mut scope = calls::ArgumentScope::default();
        let a = scope.hold(self, left.clone());
        let b = scope.hold(self, right.clone());
        let result = if *op == CmpOp::NotEq {
            Expr::not(self.number_compare(&a, &b, CmpOp::Eq))
        } else {
            self.number_compare(&a, &b, *op)
        };
        Some(scope.finish(result))
    }

    /// Equality with a concrete scalar can skip alternatives whose Python
    /// comparison cannot match it. Function handles are distinct from
    /// callable records with user-defined rich comparisons.
    /// Evaluate both operands even when the union is absent or has a different
    /// tag. Only project a live owner after checking its concrete member.
    pub(super) fn disjoint_union_equality(
        &mut self,
        values: &mut Vec<Expr>,
        ops: &[CmpOp],
    ) -> Option<Expr> {
        let [op @ (CmpOp::Eq | CmpOp::NotEq)] = ops else {
            return None;
        };
        let scalar = |ty| matches!(ty, Type::Str | Type::Int | Type::Bytes | Type::Path);
        let index = if scalar(values[1].ty) {
            0
        } else if scalar(values[0].ty) {
            1
        } else {
            return None;
        };
        let source = values[index].ty;
        let target = values[1 - index].ty;
        let union = self.types.payload(source).unwrap_or(source);
        let members = self.types.members(union)?;
        if !members.contains(&target)
            || !members.into_iter().all(|member| {
                scalar(member)
                    || matches!(
                        member,
                        Type::FunctionValue | Type::Callable(_) | Type::ListInt
                    )
            })
        {
            return None;
        }
        Some(self.compare_member(std::mem::take(values), index, target, *op))
    }

    /// Compare a concrete operand with one arm of a (possibly optional)
    /// owner. Bind both operands in source order, including when the arm
    /// is absent. Optional bool alone needs only the presence guard.
    pub(super) fn compare_member(
        &mut self,
        values: Vec<Expr>,
        index: usize,
        target: Type,
        op: CmpOp,
    ) -> Expr {
        let mut scope = calls::ArgumentScope::default();
        let mut pair: Vec<_> = values
            .into_iter()
            .map(|value| scope.hold(self, value))
            .collect();
        let stored = pair[index].clone();
        let payload = self.types.payload(stored.ty);
        let present = match payload {
            None => stored.clone(),
            Some(ty) => Expr {
                ty,
                kind: ExprKind::Unwrap(Box::new(stored.clone())),
            },
        };
        let guard = if target == present.ty {
            pair[index] = present;
            None
        } else {
            let test = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::IsInstance(vec![InstanceType::Exact(target)]),
                    vec![present.clone()],
                ),
            };
            pair[index] = Expr {
                ty: target,
                kind: ExprKind::Builtin(Builtin::UnionProject, vec![present]),
            };
            Some(test)
        };
        let mut result = match op {
            CmpOp::Is | CmpOp::IsNot => Self::identity_result(pair, op == CmpOp::IsNot),
            _ => Expr {
                ty: Type::Bool,
                kind: ExprKind::Compare(pair, vec![op]),
            },
        };
        let other = Expr::boolean(matches!(op, CmpOp::NotEq | CmpOp::IsNot));
        let select = |test: Expr, yes: Expr, no: Expr| Expr {
            ty: Type::Bool,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        };
        if let Some(matches) = guard {
            result = select(matches, result, other.clone());
        }
        if payload.is_some() {
            let absent = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![stored]),
            };
            result = select(absent, other, result);
        }
        scope.finish(result)
    }

    /// Compare numeric values without changing the stored member used by repr or identity.
    pub(super) fn numeric_union_comparison(&self, values: Vec<Expr>) -> Vec<Expr> {
        if !values.iter().any(|v| self.types.is_bool_or_int(v.ty))
            || !values
                .iter()
                .all(|v| matches!(v.ty, Type::Int | Type::Bool) || self.types.is_bool_or_int(v.ty))
        {
            return values;
        }
        values
            .into_iter()
            .map(|value| self.integer_value(value))
            .collect()
    }

    /// Class arguments are static builtin/nominal classes or tuples of them;
    /// annotations such as list[int] never become runtime class objects.
    pub(super) fn instance_types(
        &self,
        expression: ast::Expr<'_>,
    ) -> Result<Vec<InstanceType>, String> {
        use InstanceType::{Deque, Exact, List, Tuple};
        if let Some(Binding::Intrinsic(Intrinsic::AstClass(kind))) = self.resolve(expression) {
            return Ok(vec![Exact(python_ast::tree(kind))]);
        }

        let classinfo = expression
            .as_subscript_expr()
            .map_or(expression, |item| item.value());
        if self.collection_binding(classinfo)
            == Some(Binding::Intrinsic(Intrinsic::TYPING_SEQUENCE))
        {
            return Err(self.unsupported_builtin("typing.Sequence", &expression));
        }
        let numeric = self.collection_binding(expression);
        let protocol = match numeric {
            Some(Binding::Intrinsic(Intrinsic::Iterable)) => Some(ir::CollectionProtocol::Iterable),
            Some(Binding::Intrinsic(Intrinsic::Iterator)) => Some(ir::CollectionProtocol::Iterator),
            _ if annotations::collection_annotation(numeric) => {
                Some(ir::CollectionProtocol::Collection)
            }
            _ => None,
        };
        if let Some(protocol) = protocol {
            // User classes use the existing exact descriptor tests. Membership
            // follows the class MRO, never attributes on the instance. An
            // inherited Mapping supplies its own __contains__ mixin.
            let mut accepted = vec![InstanceType::CollectionProtocol(protocol)];
            let declarations = self.classes.declarations;
            for (id, class) in declarations.definitions.iter().enumerate() {
                if (class.mapping && protocol != ir::CollectionProtocol::Iterator)
                    || protocol
                        .methods()
                        .iter()
                        .all(|&method| class.concrete_methods.contains(method))
                {
                    accepted.push(Exact(declarations.instance(id)));
                }
            }
            return Ok(accepted);
        }
        let number = numeric == Some(Binding::Intrinsic(Intrinsic::Number));
        if number || numeric == Some(Binding::Intrinsic(Intrinsic::Named("numbers.Rational"))) {
            // Int includes bool and IntEnum; Fraction inherits Rational and Number.
            let mut types = vec![Exact(Type::Int)];
            if number {
                types.push(Exact(Type::Float));
            }
            if let Some(fraction) = (0..self.classes.declarations.definitions.len())
                .find(|&class| self.fraction_class(class))
            {
                types.push(Exact(Type::Class(fraction)));
            }
            return Ok(types);
        }
        match Self::collection_class_name(numeric) {
            Some("os.PathLike") => {
                let mut paths = vec![
                    Exact(Type::Path),
                    Exact(Type::PurePath(ir::PathFlavor::Posix)),
                    Exact(Type::PurePath(ir::PathFlavor::Windows)),
                ];
                paths.extend(
                    self.classes
                        .declarations
                        .definitions
                        .iter()
                        .enumerate()
                        .filter(|(_, class)| class.concrete_methods.contains("__fspath__"))
                        .map(|(id, _)| Exact(Type::Class(id))),
                );
                return Ok(paths);
            }
            Some("collections.deque") => return Ok(vec![Deque]),
            Some("collections.abc.MutableMapping") => return Ok(vec![InstanceType::Dict]),
            Some("collections.abc.MutableSequence") => return Ok(vec![List, Deque]),
            Some("collections.abc.Sequence") => {
                return Ok(vec![
                    List,
                    Deque,
                    Tuple,
                    Exact(Type::Str),
                    Exact(Type::Bytes),
                ]);
            }
            _ => {}
        }
        if let Some(Binding::Intrinsic(Intrinsic::SplitResult { bytes })) = self.resolve(expression)
        {
            return Ok(vec![Exact(self.types.url_split_result(bytes))]);
        }
        if self.resolve(expression) == Some(Binding::Intrinsic(Intrinsic::StructTime)) {
            return Ok(vec![Exact(self.types.struct_time())]);
        }
        if self.resolve(expression) == Some(Binding::Intrinsic(Intrinsic::StatResult)) {
            return Ok(vec![InstanceType::Exact(self.types.stat_result())]);
        }
        let binding = self.resolve(expression);
        if let Some(ty) = annotations::fixed_instance_type(binding)
            && self.graph.session.is_class_object(self.module, expression)
        {
            let mut accepted = vec![Exact(ty)];
            if ty == Type::TextWrapper {
                self.add_stream_subclasses(&mut accepted);
            }
            return Ok(accepted);
        }
        match binding {
            Some(Binding::Intrinsic(Intrinsic::RegexPattern)) => {
                return Ok(vec![
                    Exact(Type::RegexPattern),
                    Exact(Type::RegexBytesPattern),
                ]);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexMatch)) => {
                return Ok(vec![Exact(Type::RegexMatch), Exact(Type::RegexBytesMatch)]);
            }
            Some(Binding::Intrinsic(Intrinsic::Calendar(CalendarType::Date))) => {
                return Ok(vec![
                    Exact(Type::Calendar(CalendarType::Date)),
                    Exact(Type::Calendar(CalendarType::DateTime)),
                ]);
            }
            Some(Binding::Intrinsic(Intrinsic::Calendar(kind))) => {
                return Ok(vec![Exact(Type::Calendar(kind))]);
            }
            Some(Binding::Intrinsic(Intrinsic::ContextVar)) => {
                return Ok(vec![InstanceType::ContextVar]);
            }
            Some(Binding::Intrinsic(Intrinsic::ContextToken)) => {
                return Ok(vec![InstanceType::ContextToken]);
            }
            Some(Binding::Intrinsic(Intrinsic::ModuleSpec)) => {
                return Ok(vec![InstanceType::ModuleSpec]);
            }
            Some(Binding::Intrinsic(Intrinsic::ForwardRef)) => {
                return Ok(vec![InstanceType::ForwardRef]);
            }
            Some(Binding::Intrinsic(Intrinsic::SimpleNamespace)) => {
                return Ok(vec![InstanceType::SimpleNamespace]);
            }
            _ => {}
        }
        if let ast::ExprKind::Tuple(tuple) = expression.classify() {
            let mut result = Vec::new();
            for value in tuple.elts() {
                result.extend(self.instance_types(value)?);
            }
            return Ok(result);
        }
        if let Some(kind) = self.exception_category(expression) {
            return Ok(vec![InstanceType::Exception(kind)]);
        }
        if matches!(
            self.collection_binding(expression),
            Some(Binding::Intrinsic(
                Intrinsic::Mapping | Intrinsic::TYPING_MAPPING
            ))
        ) {
            let mut classes = vec![InstanceType::Dict];
            classes.extend(
                self.classes
                    .declarations
                    .definitions
                    .iter()
                    .enumerate()
                    .filter(|(_, class)| class.mapping)
                    .map(|(id, _)| InstanceType::Exact(Type::Class(id))),
            );
            return Ok(classes);
        }
        if self.resolve(expression)
            == Some(Binding::Intrinsic(Intrinsic::Named("codecs.CodecInfo")))
        {
            return Ok(vec![InstanceType::Exact(Type::CodecInfo)]);
        }
        // Fixed I/O values can answer isinstance without materializing the public ABC.
        let io_base = match self.resolve(expression) {
            Some(Binding::Intrinsic(Intrinsic::IO_BASE)) => Some(ir::IoBase::Any),
            Some(Binding::Intrinsic(Intrinsic::RAW_IO_BASE)) => Some(ir::IoBase::Raw),
            Some(Binding::Intrinsic(Intrinsic::BUFFERED_IO_BASE)) => Some(ir::IoBase::Buffered),
            Some(Binding::Intrinsic(Intrinsic::TEXT_IO_BASE)) => Some(ir::IoBase::Text),
            _ => None,
        };
        if let Some(base) = io_base {
            let mut accepted = vec![InstanceType::IoBase(base)];
            if matches!(base, ir::IoBase::Any | ir::IoBase::Text) {
                self.add_stream_subclasses(&mut accepted);
            }
            return Ok(accepted);
        }
        if self.resolve(expression) == Some(Binding::Intrinsic(Intrinsic::StandardEnum)) {
            return Ok(vec![InstanceType::Enum]);
        }
        if self.resolve(expression) == Some(Binding::Intrinsic(Intrinsic::IntEnum)) {
            return Ok(vec![InstanceType::IntEnum]);
        }
        if self.resolve(expression) == Some(Binding::Intrinsic(Intrinsic::StrEnum)) {
            return Ok(vec![InstanceType::StrEnum]);
        }
        if matches!(
            self.resolve(expression),
            Some(Binding::Intrinsic(Intrinsic::CompletedProcess))
        ) {
            return Ok(vec![InstanceType::Exact(Type::CompletedProcess(
                crate::ir::ProcessCapture::TEXT,
                None,
            ))]);
        }
        if let Some(Binding::Definition(definition)) = self.resolve(expression)
            && self.types.namedtuple(definition).is_some()
        {
            return Ok(self
                .types
                .tuples()
                .into_iter()
                .filter(|(ty, _)| self.types.namedtuple_definition(*ty) == Some(definition))
                .map(|(ty, _)| InstanceType::Exact(ty))
                .collect());
        }
        if let Some(Binding::Definition(definition)) = self.resolve(expression)
            && let Some(&class) = self.classes.declarations.ids.get(&definition)
        {
            let records = &self.classes.declarations;
            return Ok(records
                .definitions
                .iter()
                .enumerate()
                .filter(|(id, _)| records.subclass(*id, class))
                .map(|(id, _)| InstanceType::Exact(records.instance(id)))
                .collect());
        }
        if let ast::ExprKind::Name(name) = expression.classify()
            && !self.is_class_receiver(expression)
            && !self.comprehension_targets.contains(name.id())
            && self.unshadowed_builtin(expression, name.id())
        {
            let ty = match name.id() {
                "str" => InstanceType::Exact(Type::Str),
                "type" => InstanceType::Exact(Type::BuiltinClass),
                "bytes" => InstanceType::Exact(Type::Bytes),
                "bytearray" => InstanceType::Exact(Type::ByteArray),
                "int" => InstanceType::Exact(Type::Int),
                "bool" => InstanceType::Exact(Type::Bool),
                "float" => InstanceType::Exact(Type::Float),
                "list" => InstanceType::List,
                "dict" => InstanceType::Dict,
                "set" => InstanceType::Set,
                "frozenset" => {
                    return Ok(vec![
                        InstanceType::Exact(Type::FrozenStrings),
                        InstanceType::Exact(Type::FrozenInts),
                    ]);
                }
                "tuple" => InstanceType::Tuple,
                _ => {
                    return Err(error(
                        self.source,
                        &expression,
                        "isinstance requires supported static classes",
                    ));
                }
            };
            return Ok(vec![ty]);
        }
        if let Some(Binding::Intrinsic(Intrinsic::Named(name))) = self.resolve(expression) {
            return Err(self.unsupported_builtin(name, &expression));
        }
        Err(error(
            self.source,
            &expression,
            "isinstance requires supported static classes",
        ))
    }

    fn add_stream_subclasses(&self, accepted: &mut Vec<InstanceType>) {
        accepted.extend(
            self.classes
                .declarations
                .definitions
                .iter()
                .enumerate()
                .filter(|(_, class)| class.text_wrapper())
                .map(|(id, _)| InstanceType::Exact(Type::Class(id))),
        );
    }

    pub(super) fn isinstance(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([value, classes]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "isinstance requires a value and static class or tuple of classes",
            ));
        };
        let value = self.expr(value)?;
        if matches!(value.ty, Type::PythonAst(_))
            && let Some(test) = self.python_ast_instance(value.clone(), classes)
        {
            return Ok(test);
        }
        if let Some(test) = self.unittest_failure_isinstance(&value, classes)? {
            return Ok(test);
        }
        if let Some(Binding::Intrinsic(Intrinsic::WeakProxyClass { callable })) =
            self.collection_binding(classes)
        {
            return Ok(self.weak_proxy_instance(value, callable));
        }
        let value = Self::weak_target(value);
        if classes
            .as_attribute_expr()
            .is_some_and(|a| a.attr().as_str() == "failureException")
            && matches!(value.ty, Type::Exception | Type::NamedException(_))
        {
            // Evaluate the candidate before the case, which may select an
            // overridden failure class through a base-typed reference.
            let mut scope = calls::ArgumentScope::default();
            let held = scope.hold(self, value.clone());
            if let Some(test) = self.unittest_failure_class(classes, |kind, _| Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::IsInstance(vec![InstanceType::Exception(kind)]),
                    vec![held.clone()],
                ),
            })? {
                return Ok(scope.finish(test));
            }
        }
        let classes = match self.instance_types(classes) {
            Ok(classes) => classes,
            Err(diagnostic) => {
                if let Ok(target) = self.expr(classes) {
                    match target.ty {
                        Type::BuiltinClass if self.has_plain_factory_metaclass(value.ty) => {
                            let result = self.builtin_subclass_values(
                                annotations::class_value("type"),
                                target,
                                &call,
                            )?;
                            return Ok(self.evaluated_receiver(Some(value), result));
                        }
                        Type::Placeholder(ir::PlaceholderKind::Class) => {
                            // Looking up either operand can run Python code.
                            let mut scope = calls::ArgumentScope::default();
                            let value = scope.hold(self, value);
                            scope.hold(self, target);
                            let class =
                                InstanceType::Exact(Type::Placeholder(ir::PlaceholderKind::Value));
                            return Ok(scope.finish(Expr {
                                ty: Type::Bool,
                                kind: ExprKind::Builtin(
                                    Builtin::IsInstance(vec![class]),
                                    vec![value],
                                ),
                            }));
                        }
                        Type::ForwardRef(_) | Type::Placeholder(ir::PlaceholderKind::Value) => {
                            return Ok(Self::class_check_error(
                                value,
                                target,
                                "isinstance() arg 2 must be a type, a tuple of types, or a union",
                            ));
                        }
                        _ => {}
                    }
                }
                return Err(diagnostic);
            }
        };
        if matches!(value.ty, Type::Document(_)) {
            let op = match classes.as_slice() {
                [InstanceType::Dict] => ir::DocumentOp::IsMap,
                [InstanceType::List] => ir::DocumentOp::IsList,
                [InstanceType::Exact(Type::Str)] => ir::DocumentOp::IsStr,
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        "document isinstance requires a dict, list, or str class",
                    ));
                }
            };
            return Ok(documents::op(op, Type::Bool, vec![value]));
        }
        if matches!(
            self.types.payload(value.ty).unwrap_or(value.ty),
            Type::JsonRoot | Type::JsonValue | Type::JsonObject
        ) {
            use imre_ast::document::ParsedKind as Kind;
            // The input stays a rooted document view. Reuse the class
            // hierarchy for primitive types (notably bool <: int).
            let mut mask = 0;
            for class in classes {
                for (ty, kind) in [
                    (Type::None, Kind::Null),
                    (Type::Bool, Kind::Bool),
                    (Type::Int, Kind::Int),
                    (Type::Float, Kind::Float),
                    (Type::Str, Kind::Str),
                ] {
                    if class.accepts(ty, self.types) {
                        mask |= kind.bit();
                    }
                }
                mask |= match class {
                    InstanceType::CollectionProtocol(protocol)
                        if protocol.accepts(Type::ListInt) =>
                    {
                        Kind::List.bit() | Kind::Dict.bit()
                    }
                    InstanceType::List => Kind::List.bit(),
                    InstanceType::Dict => Kind::Dict.bit(),
                    InstanceType::Exact(Type::Calendar(ir::CalendarType::Date)) => {
                        Kind::Date.bit() | Kind::DateTime.bit()
                    }
                    InstanceType::Exact(Type::Calendar(ir::CalendarType::DateTime)) => {
                        Kind::DateTime.bit()
                    }
                    _ => 0,
                };
            }
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::JsonIsInstance(mask), vec![value]),
            });
        }
        let mut classes = classes;
        if (self.types.payload(value.ty).unwrap_or(value.ty) == Type::ObjectValue
            || self.types.value_callback(value.ty).is_some())
            && classes.iter().any(|c| {
                matches!(
                    c,
                    InstanceType::StrEnum
                        | InstanceType::CollectionProtocol(_)
                        | InstanceType::IntEnum
                        | InstanceType::Exact(Type::Str | Type::Int)
                )
            })
        {
            let records = &self.classes.declarations;
            for (id, decl) in records.definitions.iter().enumerate() {
                if decl.enum_members.is_none() {
                    continue;
                }
                let ty = records.instance(id);
                if classes.iter().any(|c| c.accepts(ty, self.types))
                    && !classes
                        .iter()
                        .any(|c| matches!(c, InstanceType::Exact(t) if *t == ty))
                {
                    classes.push(InstanceType::Exact(ty));
                }
            }
        }
        Ok(Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsInstance(classes), vec![value]),
        })
    }

    /// Class checks evaluate both operands before reporting an invalid class.
    fn class_check_error(first: Expr, second: Expr, message: &str) -> Expr {
        let exception = Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("TypeError").unwrap(),
                message: Some(Box::new(unpacking::string(message))),
            },
        };
        Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::RaiseException, vec![first, second, exception]),
        }
    }

    pub(super) fn issubclass(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([first, second]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "issubclass requires two positional operands",
            ));
        };
        // Either operand can require a runtime class before the other has a static value.
        for operand in [first, second] {
            if let Some(Binding::Intrinsic(Intrinsic::Named(name))) = self.resolve(operand) {
                return Err(self.unsupported_builtin(name, &call));
            }
        }
        let mut class_operand = |operand: ast::Expr<'_>| {
            if self.collection_binding(operand) == Some(Binding::Intrinsic(Intrinsic::Number)) {
                Ok(annotations::class_value("numbers.Number"))
            } else {
                self.expr(operand)
            }
        };
        let first = class_operand(first)?;
        let second = class_operand(second)?;
        self.builtin_subclass_values(first, second, &call)
    }

    /// Compare evaluated class operands or raise for an invalid Python argument.
    pub(super) fn builtin_subclass_values(
        &self,
        first: Expr,
        second: Expr,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        match (first.ty, second.ty) {
            (Type::Unrepresented, _) | (_, Type::Unrepresented) => {
                self.defer_layout_error(at);
                Ok(Expr {
                    ty: Type::Bool,
                    ..Expr::unrepresented()
                })
            }
            (Type::ExceptionClass, Type::ExceptionClasses) => Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::ExceptionMatchesAny, vec![first, second]),
            }),
            (Type::BuiltinClass, Type::BuiltinClass) => Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsBuiltinSubclass, vec![first, second]),
            }),
            (Type::BuiltinClass, Type::ForwardRef(_)) => Ok(Self::class_check_error(
                first,
                second,
                "issubclass() arg 2 must be a class, a tuple of classes, or a union",
            )),
            (
                Type::Bool | Type::Int | Type::Float | Type::Str | Type::None | Type::ForwardRef(_),
                Type::BuiltinClass | Type::ForwardRef(_),
            ) => Ok(Self::class_check_error(
                first,
                second,
                "issubclass() arg 1 must be a class",
            )),
            _ => Err(error(
                self.source,
                at,
                "issubclass requires supported native class objects",
            )),
        }
    }

    /// Follow only ownership-preserving local views. Calls, properties,
    /// subscript reads and other lookups can return a different value.
    fn erased_local(&self, value: &Expr) -> Option<usize> {
        let inner = self.types.payload(value.ty).unwrap_or(value.ty);
        if inner != Type::ObjectValue && self.types.value_callback(inner).is_none() {
            return None;
        }
        match &value.kind {
            ExprKind::Local(slot) => Some(*slot),
            ExprKind::Unwrap(src) if self.types.payload(src.ty) == Some(value.ty) => {
                self.erased_local(src)
            }
            ExprKind::Builtin(Builtin::UnionProject, args)
                if let [src] = args.as_slice()
                    && value.ty == Type::ObjectValue
                    && self.types.value_callback(src.ty).is_some() =>
            {
                self.erased_local(src)
            }
            _ => None,
        }
    }

    pub(super) fn erased_enum_name(
        &self,
        value: &Expr,
        attr: ast::ExprAttribute<'_>,
    ) -> Option<Expr> {
        if attr.attr().as_str() != "name" {
            return None;
        }
        let slot = self.erased_local(value)?;
        if !self.present_fields.iter().any(|proof| {
            matches!(*proof, records::PresentField::EnumName(owner, at)
                if owner == slot && at == attr.range())
        }) {
            return None;
        }
        // This particular use is dominated by the successful member
        // test on the same slot. Neither None nor a callback can pass it.
        let mut object = value.clone();
        if let Some(payload) = self.types.payload(object.ty) {
            object = Expr {
                ty: payload,
                kind: ExprKind::Unwrap(Box::new(object)),
            };
        }
        if self.types.value_callback(object.ty).is_some() {
            object = Expr {
                ty: Type::ObjectValue,
                kind: ExprKind::Builtin(Builtin::UnionProject, vec![object]),
            };
        }
        debug_assert_eq!(object.ty, Type::ObjectValue);
        Some(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::ObjectEnumName, vec![object]),
        })
    }

    /// The selected edge of `and` (true) or `or` (false) evaluated all
    /// operands. Other edges can have skipped a test. Keep at most one
    /// checked layout, dropping it on user code or any possible write.
    pub(super) fn record_edge(
        &self,
        test: &Expr,
        truth: bool,
        prior: Option<RecordField>,
    ) -> Option<RecordField> {
        match &test.kind {
            ExprKind::Unary(UnaryOp::Not, inner) => self.record_edge(inner, !truth, prior),
            ExprKind::Boolean(and, items) if *and == truth => items
                .iter()
                .fold(prior, |fact, item| self.record_edge(item, truth, fact)),
            ExprKind::Builtin(Builtin::IsNone, args)
                if !truth
                    && let [field] = args.as_slice()
                    && let Some(member) = self.types.payload(field.ty)
                    && let ExprKind::Field(owner, index) = &field.kind
                    && let ExprKind::Local(slot) = owner.kind =>
            {
                Some(RecordField {
                    owner: (slot, *index),
                    receiver: owner.ty,
                    storage: field.ty,
                    member,
                })
            }
            ExprKind::Builtin(Builtin::IsInstance(classes), args)
                if truth
                    && let [field] = args.as_slice()
                    && let Type::Class(base) = field.ty
                    && let ExprKind::Field(owner, index) = &field.kind
                    && let ExprKind::Local(slot) = owner.kind
                    && let Some(child) = self.tested_subclass(base, classes)
                    && !self.types.is_value_struct(field.ty)
                    && !self.types.is_value_struct(Type::Class(child)) =>
            {
                Some(RecordField {
                    owner: (slot, *index),
                    receiver: owner.ty,
                    storage: field.ty,
                    member: Type::Class(child),
                })
            }
            _ => prior.filter(|_| self.preserves_record_fields(test)),
        }
    }

    fn preserves_record_fields(&self, expr: &Expr) -> bool {
        let scalar = |ty| {
            matches!(
                self.types.payload(ty).unwrap_or(ty),
                Type::Bool | Type::Int | Type::Float | Type::None
            )
        };
        match &expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::None
            | ExprKind::Local(_) => true,
            ExprKind::Field(owner, _)
            | ExprKind::Present(owner)
            | ExprKind::Absent(owner)
            | ExprKind::Unwrap(owner)
            | ExprKind::Unary(UnaryOp::Not, owner) => self.preserves_record_fields(owner),
            ExprKind::Boolean(_, values) => values
                .iter()
                .all(|value| self.preserves_record_fields(value)),
            ExprKind::Compare(values, _) => values
                .iter()
                .all(|value| scalar(value.ty) && self.preserves_record_fields(value)),
            ExprKind::Conditional(test, yes, no) => {
                self.preserves_record_fields(test)
                    && self.preserves_record_fields(yes)
                    && self.preserves_record_fields(no)
            }
            // The comparison's two private operand roots cannot change
            // any source binding. Still inspect each initializer for calls,
            // assignments, attributes with descriptors, and other effects.
            ExprKind::Scope { body, clear, value } => {
                body.len() == 2
                    && clear.len() == 2
                    && body.iter().zip(clear).all(|(stmt, slot)| {
                        matches!(stmt, Statement::Assign(target, operand)
                            if target == slot
                            && self.number_storage(operand.ty)
                            && self.locals[*slot] == operand.ty
                            && !self.names.values().any(|bound| bound == slot)
                            && self.preserves_record_fields(operand))
                    })
                    && self.preserves_record_fields(value)
            }
            ExprKind::Builtin(Builtin::UnionProject, args) if let [value] = args.as_slice() => {
                self.number_storage(expr.ty)
                    && self.number_storage(value.ty)
                    && self.preserves_record_fields(value)
            }
            ExprKind::Builtin(op, args) if let [value] = args.as_slice() => {
                (matches!(
                    op,
                    Builtin::RecordView | Builtin::IsInstance(_) | Builtin::IsNone
                ) || matches!(op, Builtin::Bool) && scalar(value.ty))
                    && self.preserves_record_fields(value)
            }
            _ => false,
        }
    }

    pub(super) fn record_read(
        &self,
        field: RecordField,
        operand: ast::Expr<'_>,
    ) -> Option<records::PresentField> {
        Some(records::PresentField::Projection {
            owner: field.owner,
            receiver: field.receiver,
            storage: field.storage,
            member: field.member,
            read: self.first_field_read(operand)?.range(),
        })
    }

    /// A direct field can also be the first operand evaluated in a
    /// display. No earlier call, unpacking or descriptor read may intervene.
    /// The proof below is tied to one source range, slot and stored type.
    pub(super) fn projected_field(
        &self,
        test: &Expr,
        truth: bool,
        arm: ast::Expr<'_>,
    ) -> Option<records::PresentField> {
        if let ExprKind::Unary(UnaryOp::Not, inner) = &test.kind {
            return self.projected_field(inner, !truth, arm);
        }
        if let Some(field) = self.record_edge(test, truth, None) {
            return self.record_read(field, arm);
        }
        let read = self.first_field_read(arm)?;
        let ExprKind::Builtin(op, args) = &test.kind else {
            return None;
        };
        let [value] = args.as_slice() else {
            return None;
        };
        if matches!(
            (op, truth),
            (Builtin::IsNone, false) | (Builtin::Bool, true)
        ) && records::true_scalar(self.types, value.ty).is_some()
            && let Some(proof) = self.projected_getter(value, read)
        {
            return Some(proof);
        }
        if truth
            && read.attr().as_str() == "name"
            && let Builtin::IsInstance(classes) = op
            && !classes.is_empty()
            && classes.iter().all(|class| {
                matches!(
                    class,
                    InstanceType::Enum
                        | InstanceType::IntEnum
                        | InstanceType::StrEnum
                        | InstanceType::Exact(Type::Enum(_) | Type::IntEnum(_) | Type::StrEnum(_))
                )
            })
            && let Some(slot) = self.erased_local(value)
        {
            return Some(records::PresentField::EnumName(slot, read.range()));
        }
        // An outer presence guard can authorize the first load in an
        // immediately nested test. Preserve the original storage type for
        // the next read. Never strip a call, property, or other effect.
        let storage = match &value.kind {
            ExprKind::Unwrap(field)
                if self.types.payload(field.ty) == Some(value.ty)
                    && matches!(op, Builtin::IsInstance(_)) =>
            {
                field.as_ref()
            }
            _ => value,
        };
        let ExprKind::Field(receiver, field) = &storage.kind else {
            return None;
        };
        let ExprKind::Local(slot) = receiver.kind else {
            return None;
        };
        let member = match op {
            Builtin::IsInstance(classes) => {
                let mut matching = self.types.members(value.ty)?.into_iter().filter(|&ty| {
                    self.instance_member_matches(value.ty, ty, classes)
                        .is_none_or(|accepts| accepts == truth)
                });
                let (Some(member), None) = (matching.next(), matching.next()) else {
                    return None;
                };
                member
            }
            Builtin::IsNone if !truth => self.types.payload(value.ty)?,
            Builtin::Bool if truth => records::true_scalar(self.types, value.ty)?,
            _ => return None,
        };
        Some(records::PresentField::Projection {
            owner: (slot, *field),
            receiver: receiver.ty,
            storage: storage.ty,
            member,
            read: read.range(),
        })
    }

    /// Project the attribute onto existing type tags. Decline on any open
    /// layout, or when Python subclass matching would accept an extra tag.
    fn presence_tags(&self, ty: Type, key: &str) -> Option<(Vec<InstanceType>, usize)> {
        if matches!(ty, Type::AnnotationValue(_)) {
            return None;
        }
        let members = self.instance_members(ty);
        let mut classes = Vec::new();
        for &member in &members {
            if builtin_attributes::present(member, key)? {
                classes.push(InstanceType::Exact(member));
            }
        }
        for &member in &members {
            if self.instance_member_matches(ty, member, &classes)?
                != builtin_attributes::present(member, key)?
            {
                return None;
            }
        }
        Some((classes, members.len()))
    }

    pub(super) fn builtin_presence(&self, receiver: &Expr, key: &str) -> Option<Expr> {
        let (classes, count) = self.presence_tags(receiver.ty, key)?;
        Some(if classes.is_empty() || classes.len() == count {
            self.evaluated_receiver(Some(receiver.clone()), Expr::boolean(!classes.is_empty()))
        } else {
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsInstance(classes), vec![receiver.clone()]),
            }
        })
    }

    fn presence_guard<'a>(&self, call: ast::ExprCall<'a>) -> Option<(ast::ExprName<'a>, &'a str)> {
        if self.unshadowed_builtin(call.func(), "hasattr")
            && call.arguments().keywords().is_empty()
            && let Some([ast::ExprKind::Name(name), ast::ExprKind::StringLiteral(key)]) = call
                .arguments()
                .args()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
        {
            return Some((name, key.value().to_str()));
        }
        None
    }

    fn instance_members(&self, ty: Type) -> Vec<Type> {
        if matches!(ty, Type::AnnotationValue(_)) {
            return self.types.children(ty);
        }
        let concrete = self.types.payload(ty).unwrap_or(ty);
        let mut members = self
            .types
            .members(concrete)
            .unwrap_or_else(|| vec![concrete]);
        if concrete != ty {
            members.push(Type::None);
        }
        members
    }

    /// Tests for derived records or exception kinds can require runtime inspection.
    /// A stored builtin exception can be either a SystemExit or an Exception.
    fn instance_member_matches(
        &self,
        storage: Type,
        ty: Type,
        classes: &[InstanceType],
    ) -> Option<bool> {
        // An explicit tagged union moves boxed providers into its
        // callable arm. The remaining data arm cannot hold a callable.
        // A standalone object can still own a real provider. Its test
        // must stay dynamic, including in a bare if without an 'and'.
        if ty == Type::ObjectValue
            && let [InstanceType::Exact(callback)] = classes
            && self.types.value_callback(storage) == Some(*callback)
        {
            return Some(false);
        }
        if matches!(ty, Type::ObjectValue | Type::StringIterable) {
            return None;
        }
        let mut unknown = false;
        for &class in classes {
            if ty == Type::Calendar(CalendarType::Date)
                && matches!(
                    class,
                    InstanceType::Exact(Type::Calendar(CalendarType::DateTime))
                )
            {
                unknown = true;
                continue;
            }
            if class.inspect_stream(ty) {
                unknown = true;
                continue;
            }
            if let InstanceType::IoBase(base) = class {
                match base.matches(ty) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => unknown = true,
                }
                continue;
            }
            if let (Type::Class(base), InstanceType::Exact(Type::Class(derived))) = (ty, class)
                && self.classes.declarations.definitions[derived]
                    .bases
                    .contains(&base)
            {
                // A base view can contain either this derived layout or another one.
                unknown = true;
            }
            if let InstanceType::Exception(kind) = class
                && ty == Type::ImportException
            {
                if matches!(kind, 0 | 1 | 41) {
                    return Some(true);
                }
                if kind == 42 || kind >= 256 {
                    unknown = true;
                }
                continue;
            }
            if let InstanceType::Exception(kind) = class
                && ty == Type::TimeoutExpired
            {
                if matches!(kind, 0 | 1 | 25 | 27) {
                    return Some(true);
                }
                continue;
            }
            if let InstanceType::Exception(kind) = class
                && matches!(ty, Type::Exception | Type::NamedException(_))
                && kind != 0
            {
                unknown = true;
            } else if class.accepts(ty, self.types) {
                return Some(true);
            }
        }
        (!unknown).then_some(false)
    }

    /// Keeps exhaustive elif chains definite while still checking every branch.
    /// Evaluating the original condition remains in IR even when its result is known.
    pub(super) fn instance_condition(&self, expression: &Expr) -> Option<bool> {
        match &expression.kind {
            // The operand is still evaluated, even when its only possible
            // successful result is None.
            ExprKind::Builtin(Builtin::Bool, args) if matches!(args.as_slice(), [arg] if arg.ty == Type::None) => {
                Some(false)
            }
            ExprKind::Builtin(Builtin::IsNone, args) if matches!(args.as_slice(), [arg] if arg.ty == Type::None) => {
                Some(true)
            }
            ExprKind::Bool(value) => Some(*value),
            ExprKind::Scope { value, .. } => self.instance_condition(value),
            ExprKind::Boolean(and, values) => {
                // One decisive operand determines the successful result
                // even when an earlier test has an unknown truth value.
                // Keep the original short-circuit evaluation in the IR.
                let mut result = Some(*and);
                for value in values {
                    match self.instance_condition(value) {
                        Some(truth) if truth != *and => return Some(truth),
                        None => result = None,
                        _ => {}
                    }
                }
                result
            }
            ExprKind::Builtin(Builtin::IsInstance(classes), args) => {
                let mut result = None;
                for member in self.instance_members(args[0].ty) {
                    let current = self.instance_member_matches(args[0].ty, member, classes)?;
                    if result.is_some_and(|previous| previous != current) {
                        return None;
                    }
                    result = Some(current);
                }
                result
            }
            ExprKind::Compare(values, ops) => {
                let [left, right] = values.as_slice() else {
                    return None;
                };
                let (ExprKind::Str(left), ExprKind::Str(right)) = (&left.kind, &right.kind) else {
                    return None;
                };
                match ops.as_slice() {
                    [CmpOp::Eq] => Some(left == right),
                    [CmpOp::NotEq] => Some(left != right),
                    _ => None,
                }
            }
            ExprKind::Unary(UnaryOp::Not, value) => {
                self.instance_condition(value).map(|value| !value)
            }
            _ => None,
        }
    }

    /// Recognize exact builtin type comparisons on erased values and typed tuples.
    pub(super) fn exact_object_type<'n>(
        &self,
        left: ast::Expr<'n>,
        right: ast::Expr<'n>,
    ) -> Option<(ast::Expr<'n>, KnownClass)> {
        let (call, name) = if let Some(call) = left.as_call_expr() {
            (call, right)
        } else {
            (right.as_call_expr()?, left)
        };
        let identifier = name.as_name_expr()?.id();
        let class = match identifier {
            "str" => KnownClass::Str,
            "tuple" => KnownClass::Tuple,
            _ => return None,
        };
        if !self.unshadowed_builtin(name, identifier) {
            return None;
        }
        let [value] = call.arguments().args().as_array()?;
        if !call.arguments().keywords().is_empty() || !self.unshadowed_builtin(call.func(), "type")
        {
            return None;
        }
        let local_type = value
            .as_name_expr()
            .and_then(|name| self.names.get(name.id()))
            .map(|slot| {
                self.narrowed
                    .get(slot)
                    .copied()
                    .unwrap_or(self.locals[*slot])
            });
        let exact_tuple = class == KnownClass::Tuple
            && (matches!(local_type, Some(Type::VarTuple(_)))
                // Typeshed exposes the native inventory as Sequence[str].
                || (self.has_static_namespace_root(value)
                    && self.resolve(value) == Some(Binding::Intrinsic(Intrinsic::SysBuiltinModuleNames)))
                || self.graph.session.is_string_tuple(self.module, value));
        ((local_type == Some(Type::ObjectValue) || exact_tuple)
            && self
                .graph
                .session
                .is_known_class(self.module, call.func(), KnownClass::Type)
            && self.graph.session.is_known_class(self.module, name, class))
        .then_some((value, class))
    }

    /// A class constant can discriminate a receiver only when *every*
    /// concrete layout reads a fixed string through the same lookup as
    /// concrete_attribute. Instance fields, runtime class data, properties
    /// and documentation shadows cannot participate. Keep all matching
    /// layouts. tested_subclass will require a single valid view.
    fn class_string_test(
        &self,
        test: ast::ExprCompare<'_>,
        truth: bool,
    ) -> Option<(String, Vec<InstanceType>)> {
        use crate::classes::ClassValue;
        let equal = match test.ops() {
            items0 if let Some([ast::CmpOp::Eq]) = items0.as_array() => truth,
            items0 if let Some([ast::CmpOp::NotEq]) = items0.as_array() => !truth,
            _ => return None,
        };
        let (attr, expected) = match imre_ast::expr_pair(test.operands())? {
            [
                ast::ExprKind::Attribute(attr),
                ast::ExprKind::StringLiteral(text),
            ]
            | [
                ast::ExprKind::StringLiteral(text),
                ast::ExprKind::Attribute(attr),
            ] => (attr, text.value().to_str()),
            _ => return None,
        };
        let name = attr.value().as_name_expr()?.id();
        let slot = *self.names.get(name)?;
        let storage = self.locals[slot];
        let Type::Class(base) = self.types.payload(storage).unwrap_or(storage) else {
            return None;
        };
        let key = attr.attr().as_str();
        let defs = self.classes.declarations;
        if key.starts_with("__") || defs.attribute_writes.contains_key(key) {
            return None;
        }
        let mut candidates = Vec::new();
        for id in defs.concrete_layouts(base) {
            let class = &defs.definitions[id];
            if class.fields.iter().any(|f| f.name == key)
                || self.classes.methods[id].contains_key(key)
                || class.deprecated_forwards.contains_key(key)
            {
                return None;
            }
            let ClassValue::String(text) = class.static_bindings.get(key)? else {
                return None;
            };
            if (text == expected) == equal {
                candidates.push(InstanceType::Exact(Type::Class(id)));
            }
        }
        (!candidates.is_empty()).then(|| (name.to_owned(), candidates))
    }

    /// A later walrus write invalidates earlier tests even inside the same and/or.
    /// Only a closed class discriminator can turn an attribute comparison into
    /// a receiver fact. It never grants a fact about mutable field contents.
    fn instance_facts(
        &self,
        test: ast::Expr<'_>,
        truth: bool,
    ) -> HashMap<String, Vec<(Vec<InstanceType>, bool)>> {
        if let Some((left, op, right)) = self.identity_test(test)
            && let Some((expr, KnownClass::Str)) = self.exact_object_type(left, right)
            && let Some(name) = expr.as_name_expr()
        {
            return HashMap::from([(
                name.id().to_string(),
                vec![(
                    vec![InstanceType::ExactText],
                    truth == (op == ast::CmpOp::Is),
                )],
            )]);
        }
        match test.classify() {
            ast::ExprKind::Compare(compare)
                if let Some((name, layouts)) = self.class_string_test(compare, truth) =>
            {
                HashMap::from([(name, vec![(layouts, true)])])
            }
            ast::ExprKind::Call(call)
                if let Some((name, key)) = self.presence_guard(call)
                    && let Some(&slot) = self.names.get(name.id())
                    && let Some((classes, _)) = self.presence_tags(self.locals[slot], key) =>
            {
                HashMap::from([(name.id().to_string(), vec![(classes, truth)])])
            }
            ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "callable")
                    && let Some([ast::ExprKind::Name(name)]) = call
                        .arguments()
                        .args()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && call.arguments().keywords().is_empty()
                    && let Some(&slot) = self.names.get(name.id())
                    && let Some(callback) = self.types.callable_arm(self.locals[slot]) =>
            {
                HashMap::from([(
                    name.id().to_string(),
                    vec![(vec![InstanceType::Exact(callback)], truth)],
                )])
            }
            ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "isinstance")
                    && call.arguments().args().len() == 2
                    && call.arguments().keywords().is_empty() =>
            {
                let name = match call.arguments().args().at(0).classify() {
                    ast::ExprKind::Name(name) => Some(name),
                    ast::ExprKind::Named(value) => match value.target().classify() {
                        ast::ExprKind::Name(name) => Some(name),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(name) = name
                    && let Ok(classes) = self.instance_types(call.arguments().args().at(1))
                {
                    HashMap::from([(name.id().to_string(), vec![(classes, truth)])])
                } else {
                    HashMap::new()
                }
            }
            ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "bool")
                    && call.arguments().args().len() == 1
                    && self.graph.session.is_known_class(
                        self.module,
                        call.func(),
                        KnownClass::Bool,
                    )
                    && call.arguments().keywords().is_empty() =>
            {
                self.instance_facts(call.arguments().args().at(0), truth)
            }
            ast::ExprKind::Call(call) if let Some((name, arm)) = self.stream_guard(call, truth) => {
                HashMap::from([(name, vec![(vec![InstanceType::Exact(arm)], true)])])
            }
            ast::ExprKind::UnaryOp(value) if value.op() == ast::UnaryOp::Not => {
                self.instance_facts(value.operand(), !truth)
            }
            ast::ExprKind::BoolOp(value) if truth == (value.op() == ast::BoolOp::And) => {
                let mut facts: HashMap<String, Vec<(Vec<InstanceType>, bool)>> = HashMap::new();
                for operand in value.values() {
                    for name in narrowing::expression_assignments(operand) {
                        facts.remove(&name);
                    }
                    for (name, constraints) in self.instance_facts(operand, truth) {
                        facts.entry(name).or_default().extend(constraints);
                    }
                }
                facts
            }
            _ => HashMap::new(),
        }
    }

    /// A successful test proves a derived layout only if every matching class
    /// has that layout. A tuple of siblings cannot expose either's fields.
    fn tested_subclass(&self, base: usize, classes: &[InstanceType]) -> Option<usize> {
        let definitions = &self.classes.declarations.definitions;
        classes.iter().find_map(|class| {
            let InstanceType::Exact(Type::Class(child)) = *class else {
                return None;
            };
            (definitions[child].bases.contains(&base)
                && classes.iter().all(|class| {
                    matches!(*class, InstanceType::Exact(Type::Class(id))
                    if id == child || definitions[id].bases.contains(&child))
                }))
            .then_some(child)
        })
    }

    /// Consider both exits of a short-circuit expression. For example,
    /// after rejecting (x is not None and not isinstance(x, str)), the
    /// surviving values may be either None or str. Only stable, same-slot
    /// tests participate. A binding expression, call with unknown effects
    /// or another local cannot supply a proof about the tested value.
    fn guarded_members(&self, test: ast::Expr<'_>, truth: bool) -> Option<(usize, Vec<Type>)> {
        let local = |name: ast::ExprName<'_>| {
            let &slot = self.names.get(name.id())?;
            let current = self
                .narrowed
                .get(&slot)
                .copied()
                .unwrap_or(self.locals[slot]);
            let payload = self.types.payload(current).unwrap_or(current);
            matches!(payload, Type::Union(_)).then(|| (slot, self.instance_members(current)))
        };
        match test.classify() {
            ast::ExprKind::Name(name) => {
                let (slot, mut members) = local(name)?;
                // Both an empty and a nonempty string can reach this
                // guard. Only remove an arm with a known, opposite truth.
                members.retain(|&ty| self.known_truth(ty).is_none_or(|value| value == truth));
                Some((slot, members))
            }
            ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "bool")
                    && call.arguments().keywords().is_empty()
                    && let Some([arg]) = call.arguments().args().as_array() =>
            {
                self.guarded_members(arg, truth)
            }
            ast::ExprKind::Compare(compare) => {
                let (value, present) = narrowing::none_identity(compare, truth)?;
                let (slot, mut members) = local(value.as_name_expr()?)?;
                members.retain(|&ty| (ty != Type::None) == present);
                Some((slot, members))
            }
            ast::ExprKind::Call(call) if let Some((name, key)) = self.presence_guard(call) => {
                let (slot, mut members) = local(name)?;
                members.retain(|&ty| {
                    builtin_attributes::present(ty, key).is_none_or(|present| present == truth)
                });
                Some((slot, members))
            }
            ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "isinstance")
                    && call.arguments().keywords().is_empty()
                    && let Some((ast::ExprKind::Name(name), target)) = call
                        .arguments()
                        .args()
                        .as_array()
                        .map(|[node0, node1]| (node0.classify(), node1)) =>
            {
                let (slot, mut members) = local(name)?;
                let classes = self.instance_types(target).ok()?;
                members.retain(|&ty| {
                    self.instance_member_matches(self.locals[slot], ty, &classes)
                        .is_none_or(|matches| matches == truth)
                });
                Some((slot, members))
            }
            ast::ExprKind::UnaryOp(unary) if unary.op() == UnaryOp::Not => {
                self.guarded_members(unary.operand(), !truth)
            }
            ast::ExprKind::BoolOp(op) => {
                let mut operands = op.values().iter();
                let (slot, mut result) = self.guarded_members(operands.next()?, truth)?;
                for operand in operands {
                    let (other, members) = self.guarded_members(operand, truth)?;
                    if other != slot {
                        return None;
                    }
                    if truth == (op.op() == ast::BoolOp::And) {
                        result.retain(|ty| members.contains(ty));
                    } else {
                        for ty in members {
                            if !result.contains(&ty) {
                                result.push(ty);
                            }
                        }
                    }
                }
                Some((slot, result))
            }
            _ => None,
        }
    }

    pub(super) fn apply_instance_facts(&mut self, test: ast::Expr<'_>, truth: bool) {
        self.syntax_edge(test, truth);
        // The other boolean exits already accumulate all the guaranteed
        // positive facts below, including richer concrete subclass proofs.
        let mut expression = test;
        let mut branch = truth;
        while let ast::ExprKind::UnaryOp(unary) = expression.classify()
            && unary.op() == UnaryOp::Not
        {
            expression = unary.operand();
            branch = !branch;
        }
        let partition = match expression.classify() {
            ast::ExprKind::Name(_) => true,
            ast::ExprKind::Call(call) => self.unshadowed_builtin(call.func(), "bool"),
            ast::ExprKind::BoolOp(op) => branch != (op.op() == ast::BoolOp::And),
            _ => false,
        };
        if partition
            && let Some((slot, members)) = self.guarded_members(expression, branch)
            && let Some(ty) = self.types.declared_union(&members)
            && self
                .instance_members(ty)
                .iter()
                .all(|m| members.contains(m))
        {
            self.narrowed.insert_mut(slot, ty);
        }
        for (name, constraints) in self.instance_facts(test, truth) {
            let Some(&slot) = self.names.get(&name) else {
                continue;
            };
            let current = self
                .narrowed
                .get(&slot)
                .copied()
                .unwrap_or(self.locals[slot]);
            if current == Type::ObjectValue
                || self.types.payload(current) == Some(Type::ObjectValue)
            {
                for (classes, truth) in &constraints {
                    if *truth
                        && let [InstanceType::Exact(ty)] = classes.as_slice()
                        && self.types.nullary_object_callback(*ty)
                    {
                        self.narrowed.insert_mut(slot, *ty);
                    }
                    if *truth && matches!(classes.as_slice(), [InstanceType::ExactText]) {
                        self.narrowed.insert_mut(slot, Type::Str);
                    }
                    if *truth
                        && let [InstanceType::Exact(ty @ (Type::BytesIO | Type::StringIO))] =
                            classes.as_slice()
                    {
                        self.narrowed.insert_mut(slot, *ty);
                    }
                    if *truth
                        && let [InstanceType::Exact(Type::Class(class))] = classes.as_slice()
                        && self.classes.declarations.definitions[*class].can_instantiate()
                        && !self.types.is_value_struct(Type::Class(*class))
                    {
                        // This is the sole exact class checked by the same
                        // descriptor lookup as ObjectRecordProject.
                        // A class hierarchy needing more than one descriptor
                        // cannot take this path. Erasure at each incoming
                        // store still has to pass object_value_supported.
                        self.narrowed.insert_mut(slot, Type::Class(*class));
                    }
                }
                continue;
            }
            let storage = self.locals[slot];
            if matches!(
                self.types.payload(storage).unwrap_or(storage),
                Type::Class(_)
            ) && let Type::Class(mut base) = self.types.payload(current).unwrap_or(current)
            {
                let mut narrowed = current;
                for (classes, positive) in &constraints {
                    if *positive && let Some(child) = self.tested_subclass(base, classes) {
                        base = child;
                        narrowed = Type::Class(child);
                    }
                }
                if matches!(narrowed, Type::Class(_)) {
                    self.narrowed.insert_mut(slot, narrowed);
                    continue;
                }
            }
            let payload = self.types.payload(current).unwrap_or(current);
            if matches!(payload, Type::PythonAst(_)) {
                for (classes, positive) in &constraints {
                    if *positive && let Some(ty) = python_ast::refine(payload, classes, self.types)
                    {
                        self.narrowed.insert_mut(slot, ty);
                    }
                }
                continue;
            }
            if matches!(current, Type::Document(_)) {
                for (classes, truth) in &constraints {
                    if !*truth {
                        continue;
                    }
                    let ty = match classes.as_slice() {
                        [InstanceType::List] => documents::LIST,
                        [InstanceType::Dict] => documents::MAP,
                        [InstanceType::Exact(Type::Str)] => Type::Str,
                        _ => continue,
                    };
                    self.narrowed.insert_mut(slot, ty);
                }
                continue;
            }
            let mut members = self.instance_members(current);
            for (classes, truth) in &constraints {
                members.retain(|&ty| {
                    self.instance_member_matches(current, ty, classes)
                        .is_none_or(|matches| matches == *truth)
                });
                if *truth
                    && matches!(
                        classes.as_slice(),
                        [InstanceType::Exact(Type::Calendar(CalendarType::DateTime))]
                    )
                {
                    for member in &mut members {
                        if *member == Type::Calendar(CalendarType::Date) {
                            *member = Type::Calendar(CalendarType::DateTime);
                        }
                    }
                }
                if *truth && !classes.is_empty() && classes.iter().all(|c| matches!(c, InstanceType::Exception(kind) if self.is_import_error(*kind))) {
                    for member in &mut members { if *member==Type::Exception { *member=Type::ImportException; } }
                }
                // A positive exact timeout category test establishes the byte
                // payload contract even when the value was stored as Exception.
                if *truth
                    && !classes.is_empty()
                    && classes
                        .iter()
                        .all(|class| matches!(class, InstanceType::Exception(27)))
                {
                    for member in &mut members {
                        if *member == Type::Exception {
                            *member = Type::TimeoutExpired;
                        }
                    }
                }
            }
            if members.is_empty() {
                // A known-dead branch is still checked against a valid member
                // of the declared union; its facts never join a live successor.
                members = self.instance_members(self.locals[slot]);
                for (classes, truth) in &constraints {
                    members.retain(|&ty| {
                        self.instance_member_matches(self.locals[slot], ty, classes)
                            .is_none_or(|matches| matches == *truth)
                    });
                }
            }
            if let Some(ty) = self
                .types
                .declared_union(&members)
                .or_else(|| self.types.guarded_stream_records(storage, &members))
            {
                self.narrowed.insert_mut(slot, ty);
            }
        }
    }
}
