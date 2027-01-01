//! Concrete truth tests and ownership-preserving operand selection.

use super::*;

impl Emitter<'_, '_> {
    /// Inspects a borrowed value without invoking user code or consuming an owner.
    /// Nullable pointer/float payloads are read only on the present branch.
    pub(super) fn truth(&mut self, value: &Value) -> Value {
        let operand = if let Some(truth) = self.module.types.truthiness(value.ty) {
            u8::from(truth).to_string()
        } else if let Some(payload) = self.module.types.payload(value.ty) {
            match payload {
                // Zero is absent, one is tagged integer zero, and every other
                // canonical integer word is nonzero (including negative values).
                Type::Int | Type::IntLiteral(_) => {
                    self.instruction(format!("icmp ugt i64 {}, 1", value.operand))
                }
                Type::Bool | Type::BoolLiteral(_) => {
                    self.instruction(format!("icmp eq i64 {}, 2", value.operand))
                }
                _ => {
                    let present = self.instruction(format!("icmp ne i64 {}, 0", value.operand));
                    if self.module.types.truthiness(payload) == Some(true) {
                        present
                    } else {
                        let (inspect, end) = (self.label(), self.label());
                        let absent = self.body.current.clone();
                        self.branch(&present, &inspect, &end);
                        self.start(&inspect);
                        let payload = if payload == Type::Float {
                            self.call("imre_float_unbox", Type::Float, &[value])
                        } else {
                            self.decode_word(value.operand.clone(), payload)
                        };
                        let truth = self.truth(&payload);
                        let inspected = self.body.current.clone();
                        self.jump(&end);
                        self.start(&end);
                        self.instruction(format!(
                            "phi i1 [ false, %{absent} ], [ {}, %{inspected} ]",
                            truth.operand
                        ))
                    }
                }
            }
        } else {
            match value.ty {
                Type::JsonRoot | Type::JsonValue | Type::JsonObject => {
                    let byte = self
                        .instruction(format!("call i32 @imre_json_truth(ptr {})", value.operand));
                    self.instruction(format!("icmp ne i32 {byte}, 0"))
                }
                Type::Enum(_) => "true".into(),
                Type::IntEnum(class) | Type::StrEnum(class) => {
                    // Zero, unlike the null optional word, has an ordinary
                    // member tag. Each integer has one canonical decimal row.
                    let falsy = if matches!(value.ty, Type::IntEnum(_)) {
                        "0"
                    } else {
                        ""
                    };
                    match self.module.class_metadata[class]
                        .enum_members
                        .iter()
                        .position(|(_, value)| value == falsy)
                    {
                        Some(member) => self.instruction(format!(
                            "icmp ne i64 {}, {}",
                            value.operand,
                            self.enum_tag(class, member)
                        )),
                        None => "true".to_owned(),
                    }
                }
                Type::Bool | Type::BoolLiteral(_) => value.operand.clone(),
                Type::Range => {
                    let [start, stop, step] = [0, 1, 2].map(|i| {
                        let pointer = self.field_pointer(value, i);
                        self.field_value(&pointer, Type::Int)
                    });
                    let ascending = self.compare(Compare::Greater, &step, &small(0));
                    let forward = self.compare(Compare::Less, &start, &stop);
                    let backward = self.compare(Compare::Greater, &start, &stop);
                    self.instruction(format!(
                        "select i1 {}, i1 {}, i1 {}",
                        ascending.operand, forward.operand, backward.operand
                    ))
                }
                Type::Int | Type::IntLiteral(_) => {
                    self.instruction(format!("icmp ne i64 {}, 1", value.operand))
                }
                // Unordered-or-not-equal keeps NaN true and both signed zeros false.
                Type::Float => self.instruction(format!("fcmp une double {}, 0.0", value.operand)),
                Type::Str | Type::StrLiteral(_) | Type::Bytes => {
                    let family = if value.ty != Type::Bytes {
                        "str"
                    } else {
                        "bytes"
                    };
                    let byte = self.instruction(format!(
                        "call i32 @imre_{family}_truthy(ptr {})",
                        value.operand
                    ));
                    self.instruction(format!("icmp ne i32 {byte}, 0"))
                }
                Type::Context => {
                    let count = self.instruction(format!(
                        "call i64 @imre_contextvars_len(ptr {})",
                        value.operand
                    ));
                    self.instruction(format!("icmp ne i64 {count}, 1"))
                }
                Type::Calendar(crate::ir::CalendarType::Delta) => self.instruction(format!(
                    "call i1 @imre_calendar_truth(ptr {})",
                    value.operand
                )),
                Type::ObjectValue => {
                    let bit = self.checked_instruction(format!(
                        "call i32 @imre_system_exit_code_truth(ptr {})",
                        value.operand
                    ));
                    self.instruction(format!("icmp ne i32 {bit}, 0"))
                }
                Type::ByteArray => {
                    let len = self.instruction(format!(
                        "call i64 @imre_bytearray_len(ptr {})",
                        value.operand
                    ));
                    self.instruction(format!("icmp ne i64 {len}, 1"))
                }
                Type::StringIterable => {
                    let length = self.instruction(format!(
                        "call i64 @imre_string_iterable_len(i64 {})",
                        value.operand
                    ));
                    self.instruction(format!("icmp ne i64 {length}, 1"))
                }
                Type::Union(_) => {
                    let truth = if self.inline_integer_member(value.ty) {
                        "union_scalar_truth"
                    } else {
                        "imre_union_truthy"
                    };
                    // The closed collection tags are list=2, set=3, tuple=4.
                    // For truth testing both mutable containers use the native
                    // storage length protocol (2). No other union needs a mask.
                    let word = if self.module.types.set_collection_item(value.ty).is_some() {
                        self.instruction(format!("and i64 {}, -2", value.operand))
                    } else {
                        value.operand.clone()
                    };
                    let call = format!("call i32 @{truth}(i64 {word})");
                    let byte = if self.module.types.truth_may_materialize(value.ty) {
                        self.checked_instruction(call)
                    } else {
                        self.instruction(call)
                    };
                    self.instruction(format!("icmp ne i32 {byte}, 0"))
                }
                Type::ChainMap(_) => {
                    let byte = self.instruction(format!(
                        "call i32 @imre_chainmap_truth(ptr {})",
                        value.operand
                    ));
                    self.instruction(format!("icmp ne i32 {byte}, 0"))
                }
                Type::Patch(_) => {
                    let length = self
                        .instruction(format!("call i64 @imre_patch_len(ptr {})", value.operand));
                    self.instruction(format!("icmp ne i64 {length}, 1"))
                }
                Type::List(_) if self.module.types.element(value.ty) == Some(Type::Str) => {
                    let bit = self.checked_instruction(format!(
                        "call i32 @imre_str_list_nonempty(ptr {})",
                        value.operand
                    ));
                    self.instruction(format!("icmp ne i32 {bit}, 0"))
                }
                Type::List(_) => {
                    let helper = self.sequence_helper("sequence_header");
                    let length =
                        self.instruction(format!("call i32 @{helper}(ptr {})", value.operand));
                    self.instruction(format!("icmp ugt i32 {length}, 1"))
                }
                Type::ListInt
                | Type::ExceptionClasses
                | Type::VarTuple(_)
                | Type::Deque(_)
                | Type::Dict(_)
                | Type::ReadOnlyObjectMapping
                | Type::ReadOnlyMapping(_)
                | Type::Set(_)
                | Type::FrozenStrings
                | Type::FrozenInts
                | Type::StringKeys => {
                    let length = self.container_length(value);
                    self.instruction(format!("icmp ne i64 {}, 1", length.operand))
                }
                _ => unreachable!("fixed truth values and optionals were handled above"),
            }
        };
        Value {
            ty: Type::Bool,
            operand,
            small_integer: false,
        }
    }

    /// Converts the already-selected value using the checker's truth-branch
    /// proof. Nullable floats need an unbox; other payloads transfer their word.
    pub(super) fn selected_operand(&mut self, value: Value, returns: Type, truth: bool) -> Value {
        if value.ty == returns {
            return value;
        }
        let target = self.module.types.payload(returns).unwrap_or(returns);
        let source = self.module.types.payload(value.ty).unwrap_or(value.ty);
        if self
            .module
            .types
            .members(target)
            .is_some_and(|members| members.contains(&source))
        {
            return self.union_inject(value, returns);
        }
        let selected = self.module.types.truth_branch(value.ty, truth);
        if selected == Type::None {
            // A false optional with an always-true payload is necessarily absent.
            self.forget(&value);
            return Value {
                ty: returns,
                operand: "0".into(),
                small_integer: false,
            };
        }
        if self.module.types.payload(returns) == Some(value.ty) {
            return self.present(value, returns);
        }
        debug_assert_eq!(self.module.types.payload(value.ty), Some(returns));
        debug_assert!(truth);
        if returns == Type::Float {
            let payload = self.call("imre_float_unbox", Type::Float, &[&value]);
            self.release(&value);
            payload
        } else {
            self.forget(&value);
            let word = if returns == Type::Bool {
                self.instruction(format!("sub i64 {}, 1", value.operand))
            } else {
                value.operand
            };
            self.decode_word(word, returns)
        }
    }
}
