//! Evaluate display operands before packing a small prefix, then consume each starred
//! or streamed operand before evaluating the following expression.
use crate::ir::STACK_USE_GUIDELINE;
use crate::llvm::{
    Emitter, Expr, IndexSign, LIST_APPEND_PAIR, Operand, Ownership, Type, Value,
    representation_kind, structs::PackedRow,
};

enum Element {
    Value(Operand),
    Packed(PackedRow),
}

impl Emitter<'_, '_> {
    pub(in crate::llvm) fn native_sequence(
        &mut self,
        ty: Type,
        items: &[Expr],
        tuple: bool,
    ) -> Value {
        let packed = !tuple
            && self
                .module
                .types
                .element(ty)
                .is_some_and(|element| self.module.types.is_value_struct(element));
        // Bound the buffered prefix the same way CPython bounds its evaluation stack.
        let prefix = if items.len() > STACK_USE_GUIDELINE {
            0
        } else {
            items
                .iter()
                .position(|item| item.spread_operand().is_some())
                .unwrap_or(items.len())
        };
        let values: Vec<_> = if tuple
            && !self.plain_native
            && let [q, r] = items
            && let Some(pair) = self.integer_divmod(q, r, None)
        {
            pair.map(|value| {
                Element::Value(Operand {
                    value,
                    ownership: Ownership::Owned,
                })
            })
            .into()
        } else {
            items[..prefix]
                .iter()
                .map(|expr| self.display_element(expr, packed))
                .collect()
        };
        let container = if tuple {
            self.record(ty)
        } else {
            self.display_mutable(ty)
        };
        let mut elements = values.into_iter().enumerate();
        while let Some((index, value)) = elements.next() {
            if ty == Type::ListInt
                && let Some((_, second)) = elements.next()
            {
                let (Element::Value(first), Element::Value(second)) = (value, second) else {
                    unreachable!("integer list operands")
                };
                self.runtime_call(&LIST_APPEND_PAIR, [&container, &first.value, &second.value]);
                self.release_operand(&second);
                self.release_operand(&first);
            } else {
                self.store_display_element(&container, tuple, index, value);
            }
        }
        for (index, item) in items.iter().enumerate().skip(prefix) {
            if let Some(input) = item.spread_operand() {
                let source = self.operand(input);
                let element = self.module.types.element(ty).expect("list display");
                self.extend_display(&container, &[&source.value], element);
                self.release_operand(&source);
            } else {
                let value = self.display_element(item, packed);
                self.store_display_element(&container, tuple, index, value);
            }
        }
        container
    }

    fn display_element(&mut self, expr: &Expr, packed: bool) -> Element {
        if packed && let Some(row) = self.packed_constructor(expr) {
            Element::Packed(row)
        } else {
            Element::Value(self.operand(expr))
        }
    }

    fn store_display_element(
        &mut self,
        container: &Value,
        tuple: bool,
        index: usize,
        item: Element,
    ) {
        match item {
            Element::Packed(row) => self.append_packed(container, row),
            Element::Value(value) => {
                if matches!(container.ty, Type::Set(_)) {
                    self.set_member(container, &value.value, true);
                } else if tuple && !self.plain_native {
                    self.initialize_field(container, index, &value);
                    return;
                } else if tuple {
                    self.set_field(container, index, &value.value);
                } else {
                    self.append(container, &value);
                    return;
                }
                self.release_operand(&value);
            }
        }
    }

    /// Both operands have been evaluated and are rooted across the copy. Each
    /// loop polls before its length check and owns only the current element.
    pub(in crate::llvm) fn concat_lists(
        &mut self,
        left: &Value,
        right: &Value,
        element: Type,
    ) -> Value {
        if element == Type::Str && !self.plain_native {
            return self.call("imre_str_list_concat", left.ty, &[left, right]);
        }
        let result = self.display_mutable(left.ty);
        self.extend_display(&result, &[left, right], element);
        result
    }

    /// Copy each checked list before evaluating the next display operand.
    fn extend_display(&mut self, result: &Value, sources: &[&Value], element: Type) {
        let cursor = self.entry_alloca("i64");
        for &source in sources {
            // Zero and each following index use the small tagged integer representation.
            self.line(format!("store i64 1, ptr {cursor}"));
            self.loop_region(
                |e, edges| e.jump(&edges.step),
                |e, yes, no| {
                    e.check_interrupt();
                    let index = Value {
                        ty: Type::Int,
                        operand: e.instruction(format!("load i64, ptr {cursor}")),
                        small_integer: true,
                    };
                    let length = e.container_length(source);
                    let more = e.instruction(format!(
                        "icmp ult i64 {}, {}",
                        index.operand, length.operand
                    ));
                    e.branch(&more, yes, no);
                    index
                },
                |e, _, index| {
                    let item = Operand {
                        value: e.get_item(source, &index, element, IndexSign::Nonnegative),
                        ownership: Ownership::Owned,
                    };
                    e.append(result, &item);
                    let next = e.instruction(format!("add nuw nsw i64 {}, 2", index.operand));
                    e.line(format!("store i64 {next}, ptr {cursor}"));
                },
                None::<fn(&mut Self)>,
            );
        }
    }

    fn display_mutable(&mut self, ty: Type) -> Value {
        if ty == Type::ListInt {
            self.call("imre_list_new", ty, &[])
        } else {
            let op = if let Some(element) = self.module.types.set_element(ty) {
                format!(
                    "call ptr @imre_set_new(i32 {})",
                    representation_kind(element, &self.module.types)
                )
            } else {
                let element = self.module.types.element(ty).unwrap();
                if self.module.types.is_value_struct(element) {
                    let layout = self.output.record_layout(element);
                    format!("call ptr @imre_struct_list_new(ptr @{layout})")
                } else {
                    format!(
                        "call ptr @imre_seq_new(i32 {})",
                        representation_kind(element, &self.module.types)
                    )
                }
            };
            let value = Value {
                ty,
                operand: self.instruction(op),
                small_integer: false,
            };
            self.owned(value)
        }
    }
}
