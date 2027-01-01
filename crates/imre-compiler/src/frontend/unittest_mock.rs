//! Bind variadic mock calls at their actual call sites. The native source owns
//! the mock tree, call history, exception side effects and assertion decisions.

use super::*;

impl Checker<'_> {
    pub(super) fn mock_implementation_method(&self, class: usize, name: &str) -> bool {
        self.native_mock(class)
            && self.module
                != self.classes.declarations.definitions[class]
                    .definition
                    .module
            && matches!(
                name,
                "_at" | "_child" | "_get_child" | "_attach" | "_record" | "_name"
            )
    }

    pub(super) fn native_mock(&self, class: usize) -> bool {
        self.bundled_mock_class(class, "Mock")
    }

    pub(super) fn native_mock_instance(&self, ty: Type) -> bool {
        matches!(ty, Type::Class(class) if self.native_mock(class))
    }

    pub(super) fn bundled_mock_class(&self, class: usize, name: &str) -> bool {
        let record = &self.classes.declarations.definitions[class];
        let module = &self.graph.modules[record.definition.module];
        module.bundled && module.name == "unittest.mock" && record.name == name
    }

    pub(super) fn mock_call_record(&self, ty: Type) -> bool {
        matches!(self.types.payload(ty).unwrap_or(ty), Type::Class(class) if self.bundled_mock_class(class, "_Call"))
    }

    pub(super) fn mock_state_member(name: &str) -> bool {
        matches!(
            name,
            "called" | "call_count" | "call_args" | "call_args_list" | "side_effect" | "_mock_name"
        )
    }

    /// Each alias owns the same node; the table uses integer child indices so
    /// dropping the last alias releases even deeply nested mocks without cycles.
    pub(super) fn mock_node(&self, value: Expr, class: usize) -> Expr {
        let field = self.classes.declarations.definitions[class]
            .fields
            .iter()
            .position(|f| f.name == "_node")
            .unwrap();
        Expr {
            ty: self.classes.fields[class][field],
            kind: ExprKind::Field(Box::new(value), field),
        }
    }

    pub(super) fn mock_child(
        &mut self,
        class: usize,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        let name = attr.attr().as_str();
        if matches!(
            name,
            "attach_mock" | "configure_mock" | "mock_calls" | "method_calls" | "assert_has_calls"
        ) {
            return Err(self.unsupported_builtin(&format!("unittest.mock.Mock.{name}"), &attr));
        }
        // An unimplemented real member must never become a successful child mock.
        if name.starts_with('_')
            || Self::mock_state_member(name)
            || matches!(
                name,
                "assert_any_call"
                    | "assert_called_once_with"
                    | "assert_called_with"
                    | "mock_add_spec"
                    | "reset_mock"
            )
            || self.classes.declarations.definitions[class]
                .fields
                .iter()
                .any(|field| field.name == name)
        {
            return Err(error(
                self.source,
                &attr,
                "unsupported native unittest.mock member",
            ));
        }
        let child = &self.classes.methods[class]["_child"];
        self.calls.insert(child.id);
        Ok(Expr {
            ty: Type::Class(class),
            kind: ExprKind::Call(
                child.id,
                ir::CallArgs::positional(vec![receiver, unpacking::string(name)]),
            ),
        })
    }

    fn mock_argument(&mut self, node: ast::Expr<'_>) -> Result<Expr, String> {
        let value = self.evaluated_argument(node)?;
        if !matches!(
            value.ty,
            Type::Int | Type::Bool | Type::Str | Type::StrLiteral(_) | Type::Bytes | Type::None
        ) {
            return Err(self.unsupported_builtin("unittest.mock object arguments", &node));
        }
        self.coerce(value, Type::ObjectValue, &node)
    }

    pub(super) fn record_mock_call(
        &mut self,
        call: ast::ExprCall<'_>,
        class: usize,
        receiver: Expr,
    ) -> Result<Expr, String> {
        let target = self.classes.methods[class]
            .get("_record")
            .ok_or_else(|| error(self.source, &call, "missing native mock call recorder"))?;
        let (function, returns, positional, keywords) = (
            target.id,
            target.returns,
            target.params[1].ty,
            target.params[2].ty,
        );
        let args = call
            .arguments()
            .args()
            .iter()
            .map(|expr| self.mock_argument(expr))
            .collect::<Result<Vec<_>, _>>()?;
        let tuple = Expr {
            ty: self.types.tuple(vec![Type::ObjectValue; args.len()]),
            kind: ExprKind::Tuple(args),
        };
        let args = self.coerce(tuple, positional, &call)?;
        let kwargs = call
            .arguments()
            .keywords()
            .iter()
            .map(|kw| {
                let name = kw.arg().ok_or_else(|| {
                    error(
                        self.source,
                        &kw,
                        "native mock keyword unpacking requires fixed names",
                    )
                })?;
                Ok((
                    unpacking::string(name.as_str()),
                    self.mock_argument(kw.value())?,
                ))
            })
            .collect::<Result<_, String>>()?;
        self.calls.insert(function);
        Ok(Expr {
            ty: returns,
            kind: ExprKind::Call(
                function,
                ir::CallArgs::positional(vec![
                    receiver,
                    args,
                    Expr {
                        ty: keywords,
                        kind: ExprKind::dict_pairs(kwargs),
                    },
                ]),
            ),
        })
    }
}
