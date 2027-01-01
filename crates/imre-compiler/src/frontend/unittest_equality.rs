//! Select TestCase's equality routine for the concrete operand type. Arguments
//! still use the regular source-order call binder, including subclass overrides.

use super::*;

impl Checker<'_> {
    fn bundled_case_method_owner(&self, class: usize, name: &str) -> Option<usize> {
        let method = self.classes.methods[class].get(name)?.method?;
        let declarations = &self.classes.declarations;
        let origin = declarations.definitions[method.class].method_origins[method.index];
        let owner = declarations.ids[&origin];
        (declarations.definitions[owner].name == "TestCase"
            && self.graph.modules[origin.module].is_bundled("unittest"))
        .then_some(owner)
    }

    /// Bind the operands in source order. Only exact text and bytes values have
    /// the builtin repr and class identity used by this assertion helper.
    pub(super) fn unittest_text_instance(
        &mut self,
        call: ast::ExprCall<'_>,
        class: usize,
        receiver: &Expr,
    ) -> Result<Option<Expr>, String> {
        let name = "assertIsInstance";
        let record = &self.classes.declarations.definitions[class];
        if self.classes.methods[class].contains_key(name)
            || record.static_bindings.contains_key(name)
            || record.fields.iter().any(|field| field.name == name)
        {
            return Ok(None);
        }
        let method = "_assertTextBytesInstance";
        let Some(owner) = self.bundled_case_method_owner(class, method) else {
            return Ok(None);
        };
        let signature = self.classes.methods[owner][method].clone();
        let params = &signature.params[1..];
        let receiver = self.coerce(receiver.clone(), Type::Class(owner), &call)?;
        let args = self
            .arguments_with(call, params, Some(receiver), |checker, index, arg| {
                let value = checker.expr(arg)?;
                let supported = match index {
                    0 => matches!(value.ty, Type::Str | Type::StrLiteral(_) | Type::Bytes),
                    1 => {
                        checker.unshadowed_builtin(arg, "str")
                            || checker.unshadowed_builtin(arg, "bytes")
                    }
                    _ => true,
                };
                if !supported {
                    return Err(checker.unsupported_builtin("assertIsInstance", &call));
                }
                checker.coerce(value, params[index].ty, &arg)
            })
            .map_err(|_| self.unsupported_builtin("assertIsInstance", &call))?;
        self.calls.insert(signature.id);
        Ok(Some(Expr {
            ty: Type::None,
            kind: ExprKind::Call(signature.id, args),
        }))
    }

    /// Resolve a membership assertion from its container. The ordinary argument
    /// binder still evaluates the receiver, member, container, and message in
    /// source order, including when they are supplied by keyword.
    pub(super) fn unittest_membership(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &str,
        class: usize,
        receiver: &Expr,
    ) -> Result<Option<Expr>, String> {
        if !self.unittest_case(class) {
            return Ok(None);
        }
        if self.classes.methods[class].contains_key(name)
            && self.bundled_case_method_owner(class, name).is_none()
        {
            return Ok(None);
        }
        let operand = |i: usize, key: &str| {
            call.arguments().args().get(i).or_else(|| {
                call.arguments()
                    .keywords()
                    .iter()
                    .find(|kw| kw.arg().as_deref() == Some(key))
                    .map(|kw| kw.value())
            })
        };
        let container = operand(1, "container");
        let method = match container {
            items0
                if let Some(ast::ExprKind::List(list)) = items0.map(|node| node.classify())
                    && list.elts().is_empty() =>
            {
                let Some(member) = operand(0, "member") else {
                    return Ok(None);
                };
                match self.expr(member)?.ty {
                    Type::Str | Type::StrLiteral(_) => "_assertTextListMembership",
                    Type::Int => "_assertIntListMembership",
                    _ => {
                        return Err(error(
                            self.source,
                            &member,
                            "unsupported native unittest list member type",
                        ));
                    }
                }
            }
            items0
                if let Some(ast::ExprKind::Dict(dict)) = items0.map(|node| node.classify())
                    && dict.items().is_empty() =>
            {
                let text = match operand(0, "member") {
                    Some(member) => {
                        matches!(self.expr(member)?.ty, Type::Str | Type::StrLiteral(_))
                    }
                    None => false,
                };
                if text {
                    "_assertTextDictMembership"
                } else {
                    "_assertIntKeyMembership"
                }
            }
            Some(node) => {
                let ty = self.expr(node)?.ty;
                match ty {
                    Type::Str | Type::StrLiteral(_) => "_assertTextMembership",
                    Type::ListInt => "_assertIntListMembership",
                    _ if self.types.element(ty) == Some(Type::Str) => "_assertTextListMembership",
                    _ if self.types.mapping(ty) == Some((Type::Str, Type::Str)) => {
                        "_assertTextDictMembership"
                    }
                    _ if self.types.mapping(ty) == Some((Type::Int, Type::Str)) => {
                        "_assertIntKeyMembership"
                    }
                    _ => {
                        return Err(error(
                            self.source,
                            &node,
                            "unsupported native unittest membership container",
                        ));
                    }
                }
            }
            None => "_assertTextMembership",
        };
        let signature = self.classes.methods[class][method].clone();
        let mut args = self.arguments(
            call,
            &signature.params[1..signature.params.len() - 1],
            Some(receiver.clone()),
        )?;
        args.order.push(args.values.len());
        args.values.push(Expr::boolean(name == "assertIn"));
        self.calls.insert(signature.id);
        Ok(Some(Expr {
            ty: Type::None,
            kind: ExprKind::Call(signature.id, args),
        }))
    }

    pub(super) fn unittest_equality(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &str,
        class: usize,
        receiver: &Expr,
    ) -> Result<Option<Expr>, String> {
        if !self.unittest_case(class) || self.classes.methods[class].contains_key(name) {
            return Ok(None);
        }
        let record = &self.classes.declarations.definitions[class];
        let shadowed = |member: &str| {
            record.static_bindings.contains_key(member)
                || record.fields.iter().any(|field| field.name == member)
        };
        if shadowed(name) {
            return Ok(None);
        }
        if name == "assertEqual"
            && ["_getAssertEqualityFunc", "_type_equality_funcs"]
                .iter()
                .any(|member| shadowed(member) || self.classes.methods[class].contains_key(*member))
        {
            return Err(self.unsupported_builtin("custom unittest equality dispatch", &call));
        }
        let (a, b) = if name == "assertListEqual" {
            ("list1", "list2")
        } else {
            ("first", "second")
        };
        let operand = |i: usize, key: &str| {
            call.arguments().args().get(i).or_else(|| {
                call.arguments()
                    .keywords()
                    .iter()
                    .find(|kw| kw.arg().as_deref() == Some(key))
                    .map(|kw| kw.value())
            })
        };
        let left = operand(0, a);
        let right = operand(1, b);
        // Empty container literals take their element types from the other operand.
        let empty = |arg: ast::Expr<'_>| {
            matches!(arg.classify(), ast::ExprKind::List(list) if list.elts().is_empty())
                || matches!(arg.classify(), ast::ExprKind::Dict(dict) if dict.items().is_empty())
        };
        let ty = if let Some(expr) = left
            .filter(|e| !empty(*e))
            .or_else(|| right.filter(|e| !empty(*e)))
        {
            self.expr(expr)?.ty
        } else if name != "assertListEqual"
            && matches!(
                left.map(|node| node.classify()),
                Some(ast::ExprKind::Dict(_))
            )
        {
            self.types.dict(Type::Str, Type::Str)
        } else if name == "assertListEqual" || left.is_some_and(empty) {
            Type::ListInt
        } else {
            Type::Int
        };
        let optional_text = self.types.optional(Type::Str);
        let text = matches!(ty, Type::Str | Type::StrLiteral(_));
        let text_or_bytes = self.types.is_text_bytes_union(ty);
        let right_type = if text || ty == Type::None || text_or_bytes {
            right
                .map(|arg| self.expr(arg))
                .transpose()?
                .map(|arg| arg.ty)
        } else {
            None
        };
        let right_can_be_optional_text = right_type == Some(optional_text);
        // A bytes operand rules out the registered text comparator, even for a text lhs.
        let bytes_pair =
            ty == Type::Bytes || (text || text_or_bytes) && right_type == Some(Type::Bytes);
        if name == "assertEqual"
            && bytes_pair
            && let Some(owner) = self.bundled_case_method_owner(class, "_baseAssertEqual")
            && let Some(signature) = self
                .graph
                .bundled_definition("unittest", "_baseAssertEqual")
                .and_then(|def| self.functions.get(&def))
                .cloned()
        {
            let receiver = self.coerce(receiver.clone(), Type::Class(owner), &call)?;
            return self
                .source_call(call, &signature, Some(receiver), 1)
                .map(Some);
        }
        if name == "assertEqual" && text && !bytes_pair {
            if shadowed("assertMultiLineEqual") {
                return Err(self.unsupported_builtin("custom unittest text comparator", &call));
            }
            if self
                .bundled_case_method_owner(class, "assertMultiLineEqual")
                .is_none()
            {
                // Bind assertEqual's arguments before looking up the user's comparator.
                // A mixed-type pair can select a different equality function altogether.
                if !matches!(right_type, Some(Type::Str | Type::StrLiteral(_))) {
                    return Err(self.unsupported_builtin("custom unittest text comparator", &call));
                }
                let base = self
                    .bundled_case_method_owner(class, "_assertOptionalTextEqual")
                    .ok_or_else(|| {
                        self.unsupported_builtin("custom unittest text comparator", &call)
                    })?;
                let method = self.classes.methods[base]["_assertOptionalTextEqual"].clone();
                let receiver = self.coerce(receiver.clone(), Type::Class(base), &call)?;
                return self.source_call(call, &method, Some(receiver), 1).map(Some);
            }
        }
        let mut owner = class;
        let method =
            if matches!(ty, Type::List(_) | Type::ListInt) {
                if self.classes.methods[class].contains_key("assertListEqual") {
                    "assertListEqual"
                } else {
                    match self.types.element(ty) {
                        Some(Type::Str) => "_assertTextListEqual",
                        Some(Type::Bytes) => "_assertBytesListEqual",
                        Some(Type::Int) => "_assertIntListEqual",
                        _ => {
                            return Err(error(
                                self.source,
                                &call,
                                "unsupported list element type for unittest equality",
                            ));
                        }
                    }
                }
            } else if name == "assertListEqual" {
                return Err(error(
                    self.source,
                    &call,
                    "native assertListEqual expects list operands",
                ));
            } else if self.types.members(ty).is_some_and(|members| {
                members.as_slice() == [Type::Str, self.types.list(Type::Str)]
            }) {
                "_assertTextOrListEqual"
            } else if self.types.mapping(ty) == Some((Type::Str, Type::Str)) {
                "assertDictEqual"
            } else if (ty == optional_text || right_can_be_optional_text)
                && let Some(base) = self.bundled_case_method_owner(class, "_baseAssertEqual")
            {
                owner = base;
                "_assertOptionalTextEqual"
            } else if text && !bytes_pair {
                "assertMultiLineEqual"
            } else if ty == Type::BuiltinClass
                && let Some(base) = self.bundled_case_method_owner(class, "_baseAssertEqual")
            {
                owner = base;
                "_assertClassEqual"
            } else if matches!(
                ty,
                Type::Calendar(ir::CalendarType::Date | ir::CalendarType::DateTime)
            ) {
                "_assertDateEqual"
            } else if ty == Type::Calendar(ir::CalendarType::Delta) {
                "_assertDeltaEqual"
            } else {
                "_baseAssertEqual"
            };
        let mut signature = self.classes.methods[owner]
            .get(method)
            .cloned()
            .ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    &format!("native TestCase equality method {method} is unavailable"),
                )
            })?;
        signature.params[1].name = a.into();
        signature.params[2].name = b.into();
        let receiver = self.coerce(receiver.clone(), Type::Class(owner), &call)?;
        self.source_call(call, &signature, Some(receiver), 1)
            .map(Some)
    }
}
