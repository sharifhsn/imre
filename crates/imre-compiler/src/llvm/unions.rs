//! Representation changes transfer the same owner across a union boundary.

use super::*;

use crate::types::native_union_tag as tag;

impl Emitter<'_, '_> {
    fn scalar_union_helpers(&mut self) {
        self.output
            .local_helper("union_scalar", include_str!("union_scalar.ll"));
    }

    pub(super) fn inline_integer_member(&mut self, ty: Type) -> bool {
        if self.plain_native
            || !self
                .module
                .types
                .members(ty)
                .is_some_and(|arms| arms.contains(&Type::Int))
        {
            return false;
        }
        self.scalar_union_helpers();
        true
    }

    fn integer_member_word(&mut self, word: &str, inject: bool) -> String {
        let function = if self.plain_native {
            if inject {
                "imre_union_from_int"
            } else {
                "imre_union_into_int"
            }
        } else {
            self.scalar_union_helpers();
            if inject {
                "union_pack_int"
            } else {
                "union_unpack_int"
            }
        };
        self.instruction(format!("call i64 @{function}(i64 {word})"))
    }

    /// Use the same tag table for the runtime check and the resulting owner.
    pub(super) fn object_buffer(&mut self, value: &Value, returns: Type) -> Value {
        debug_assert!(self.module.types.text_or_buffer(returns));
        let members = self.module.types.members(returns);
        let mask = members
            .as_deref()
            .unwrap_or(&[returns])
            .iter()
            .fold(0u32, |mask, ty| mask | (1 << tag(*ty)));
        let word = self.checked_instruction(format!(
            "call i64 @imre_object_buffer(ptr {}, i32 {mask})",
            value.operand
        ));
        let payload = if members.is_some() {
            word
        } else {
            self.instruction(format!("and i64 {word}, -8"))
        };
        self.decode_word(payload, returns)
    }

    /// The low bits select the concrete member. A nullable
    /// source preserves its absent zero word when transitioning into a union.
    /// Tag 2 owns an Object. A specialized int list needs a view, including
    /// when its other alternatives are not collections. Preserve the one
    /// absent word across optional widening and narrowing in both directions.
    fn int_list_member(
        &mut self,
        value: &Value,
        word: &str,
        returns: Type,
        inject: bool,
    ) -> String {
        let (sum, list) = if inject {
            (returns, value.ty)
        } else {
            (value.ty, returns)
        };
        let sum = self.module.types.payload(sum).unwrap_or(sum);
        debug_assert!(
            self.module
                .types
                .members(sum)
                .is_some_and(|m| m.contains(&Type::ListInt))
        );
        let absent = (list != Type::ListInt).then(|| {
            let present = self.instruction(format!("icmp ne i64 {word}, 0"));
            let current = self.body.current.clone();
            let (convert, end) = (self.label(), self.label());
            self.branch(&present, &convert, &end);
            self.start(&convert);
            (current, end)
        });
        let converted = if inject {
            let view = self.instruction(format!("call ptr @imre_box_value(i32 4, i64 {word})"));
            let address = self.instruction(format!("ptrtoint ptr {view} to i64"));
            self.reference(value, "release");
            self.instruction(format!("or i64 {address}, {}", tag(Type::ListInt)))
        } else {
            self.instruction(format!("call i64 @imre_union_into_int_list(i64 {word})"))
        };
        if let Some((empty, end)) = absent {
            let present = self.body.current.clone();
            self.jump(&end);
            self.start(&end);
            self.instruction(format!(
                "phi i64 [ 0, %{empty} ], [ {converted}, %{present} ]"
            ))
        } else {
            converted
        }
    }

    pub(super) fn union_inject(&mut self, value: Value, returns: Type) -> Value {
        let source = self.module.types.payload(value.ty).unwrap_or(value.ty);
        // Words 1 and 2 are not tagged live addresses. Reuse optional bool's
        // encoding so widening bool | None preserves absence as well.
        if source.is_bool() {
            self.forget(&value);
            let operand = if value.ty == source {
                let word = self.word(&value);
                self.instruction(format!("add i64 {word}, 1"))
            } else {
                value.operand
            };
            return Value {
                ty: returns,
                operand,
                small_integer: false,
            };
        }
        let tag = tag(source);
        let word = self.word(&value);
        let operand = if source == Type::ListInt {
            self.int_list_member(&value, &word, returns, true)
        } else if source == Type::BuiltinClass {
            self.instruction(format!("call i64 @imre_union_from_class(i64 {word})"))
        } else if source == Type::ObjectValue {
            debug_assert!(self.module.types.value_callback(returns).is_some());
            self.instruction(format!("call i64 @imre_union_from_object(i64 {word})"))
        } else if source == Type::Float {
            self.instruction(format!(
                "call i64 @imre_union_from_float(i64 {word}, i1 {})",
                value.ty != source
            ))
        } else if source == Type::Int {
            self.integer_member_word(&word, true)
        } else if tag != 0 {
            let bits = if matches!(source, Type::Enum(_) | Type::IntEnum(_)) {
                self.instruction(format!("shl i64 {word}, 3"))
            } else {
                word.clone()
            };
            let tagged = self.instruction(format!("or i64 {bits}, {tag}"));
            if value.ty != source {
                let present = self.instruction(format!("icmp ne i64 {word}, 0"));
                self.instruction(format!("select i1 {present}, i64 {tagged}, i64 0"))
            } else {
                tagged
            }
        } else {
            word
        };
        self.forget(&value);
        Value {
            ty: returns,
            operand,
            small_integer: false,
        }
    }

    /// Local flow proves the member before projection. An integer may need to
    /// recover its immediate representation; other owners transfer unchanged.
    pub(super) fn union_project(&mut self, value: Value, returns: Type) -> Value {
        if self
            .module
            .types
            .payload(returns)
            .unwrap_or(returns)
            .is_bool()
        {
            self.forget(&value);
            let operand = if returns.is_bool() {
                self.instruction(format!("icmp eq i64 {}, 2", value.operand))
            } else {
                value.operand
            };
            return Value {
                ty: returns,
                operand,
                small_integer: false,
            };
        }
        if matches!(
            self.module.types.payload(returns).unwrap_or(returns),
            Type::Union(_)
        ) {
            // A narrowed union still uses the original member tags and optional zero.
            self.forget(&value);
            return self.decode_word(value.operand, returns);
        }
        let word =
            if returns == Type::Float || self.module.types.payload(returns) == Some(Type::Float) {
                self.instruction(format!(
                    "call i64 @imre_union_into_float(i64 {}, i1 {})",
                    value.operand,
                    returns != Type::Float
                ))
            } else if self.module.types.payload(returns).unwrap_or(returns) == Type::BuiltinClass {
                self.instruction(format!(
                    "call i64 @imre_union_into_class(i64 {})",
                    value.operand
                ))
            } else if self.module.types.payload(returns).unwrap_or(returns) == Type::ListInt {
                self.int_list_member(&value, &value.operand, returns, false)
            } else if returns == Type::Int {
                self.integer_member_word(&value.operand, false)
            } else if self.module.types.payload(returns) == Some(Type::Int) {
                // Zero is absent. A present integer must recover its canonical key representation.
                let present = self.instruction(format!("icmp ne i64 {}, 0", value.operand));
                let absent = self.body.current.clone();
                let (convert, end) = (self.label(), self.label());
                self.branch(&present, &convert, &end);
                self.start(&convert);
                let integer = self.integer_member_word(&value.operand, false);
                self.jump(&end);
                self.start(&end);
                self.instruction(format!(
                    "phi i64 [ 0, %{absent} ], [ {integer}, %{convert} ]"
                ))
            } else if matches!(returns, Type::Enum(_) | Type::IntEnum(_)) {
                self.instruction(format!("lshr i64 {}, 3", value.operand))
            } else {
                self.instruction(format!("and i64 {}, -8", value.operand))
            };
        self.forget(&value);
        self.decode_word(word, returns)
    }

    /// Compare a nullable data-or-callback argument to a singleton. Only
    /// the data tag owns an Object pointer. Both the absent word and a
    /// function record are distinct from every enum member.
    pub(super) fn data_member_identity(&mut self, data: &Value, member: &Value) -> Value {
        debug_assert!(matches!(member.ty, Type::Enum(_)));
        let bits = self.instruction(format!("and i64 {}, 7", data.operand));
        let present = self.instruction(format!("icmp eq i64 {bits}, {}", tag(Type::ObjectValue)));
        let (inspect, end) = (self.label(), self.label());
        let start = self.body.current.clone();
        self.branch(&present, &inspect, &end);
        self.start(&inspect);
        let address = self.instruction(format!("and i64 {}, -8", data.operand));
        let object = self.decode_word(address, Type::ObjectValue);
        let kind = representation_kind(member.ty, &self.module.types);
        let equal = self.instruction(format!(
            "call i32 @imre_exception_field_identity(ptr {}, i32 {kind}, i64 {})",
            object.operand, member.operand
        ));
        let same = self.instruction(format!("icmp ne i32 {equal}, 0"));
        let tested = self.body.current.clone();
        self.jump(&end);
        self.start(&end);
        Value {
            ty: Type::Bool,
            operand: self.instruction(format!("phi i1 [ false, %{start} ], [ {same}, %{tested} ]")),
            small_integer: false,
        }
    }

    /// A record's header retains its actual descriptor through base-class views.
    pub(super) fn exact_record_test(&mut self, value: &Value, class: usize) -> String {
        let layout = self.output.record_layout(Type::Class(class));
        let matched = self.instruction(format!(
            "call i32 @imre_record_has_type(ptr {}, ptr @{layout})",
            value.operand
        ));
        self.instruction(format!("icmp ne i32 {matched}, 0"))
    }

    /// Borrow the payload only if this erased value retains the exact record.
    pub(super) fn boxed_record(&mut self, value: &Value, class: usize) -> String {
        let layout = self.output.record_layout(Type::Class(class));
        self.instruction(format!(
            "call ptr @imre_object_record_payload(ptr {}, ptr @{layout})",
            value.operand
        ))
    }

    pub(super) fn exception_matches(&mut self, exception: &str, kind: u32) -> String {
        let matched = self.instruction(format!(
            "call i32 @imre_exception_matches(ptr {exception}, i32 {kind})"
        ));
        self.instruction(format!("icmp ne i32 {matched}, 0"))
    }

    /// Inspect exception and record layouts only after proving the payload is present
    /// and selecting its tag if it is part of a finite union.
    pub(super) fn instance_test(&mut self, value: &Value, classes: &[InstanceType]) -> String {
        if matches!(value.ty, Type::AnnotationValue(_)) {
            let kind = self.instruction(format!(
                "call i32 @imre_annotation_kind(ptr {})",
                value.operand
            ));
            let mut result = "false".to_string();
            for member in self.module.types.children(value.ty) {
                if classes
                    .iter()
                    .any(|class| class.accepts(member, &self.module.types))
                {
                    let tag = super::representation_kind(member, &self.module.types);
                    let is_member = self.instruction(format!("icmp eq i32 {kind}, {tag}"));
                    result = self.instruction(format!("or i1 {result}, {is_member}"));
                }
            }
            return result;
        }
        if let Some(payload) = self.module.types.payload(value.ty) {
            let present = self.instruction(format!("icmp ne i64 {}, 0", value.operand));
            let (inspect, end) = (self.label(), self.label());
            let absent = self.body.current.clone();
            self.branch(&present, &inspect, &end);
            self.start(&inspect);
            let payload = self.decode_word(value.operand.clone(), payload);
            let result = self.instance_test(&payload, classes);
            let inspected = self.body.current.clone();
            self.jump(&end);
            self.start(&end);
            return self.instruction(format!(
                "phi i1 [ false, %{absent} ], [ {result}, %{inspected} ]"
            ));
        }
        if value.ty == Type::Calendar(ir::CalendarType::Date) {
            if classes
                .iter()
                .any(|class| class.accepts(value.ty, &self.module.types))
            {
                return "true".to_owned();
            }
            if classes.iter().any(|class| {
                class.accepts(
                    Type::Calendar(ir::CalendarType::DateTime),
                    &self.module.types,
                )
            }) {
                return self.instruction(format!(
                    "call i1 @imre_calendar_is_datetime(ptr {})",
                    value.operand
                ));
            }
        }
        // Frontend class tests include every descendant. If they include the
        // declared base, all layouts which can reach this view already match.
        if matches!(value.ty, Type::Class(_))
            && classes
                .iter()
                .any(|class| class.accepts(value.ty, &self.module.types))
        {
            return "true".to_owned();
        }
        if let Some(callback) = self.module.types.value_callback(value.ty) {
            let bits = self.instruction(format!("and i64 {}, 7", value.operand));
            let is_function = self.instruction(format!("icmp eq i64 {bits}, {}", tag(callback)));
            if matches!(classes, [InstanceType::Exact(ty)] if *ty == callback) {
                return is_function;
            }
            // Compare data by its concrete descriptor, never by the outer tag.
            let (inspect, end) = (self.label(), self.label());
            let function = self.body.current.clone();
            self.branch(&is_function, &end, &inspect);
            self.start(&inspect);
            let address = self.instruction(format!("and i64 {}, -8", value.operand));
            let data = self.decode_word(address, Type::ObjectValue);
            let matched = self.instance_test(&data, classes);
            let inspected = self.body.current.clone();
            self.jump(&end);
            self.start(&end);
            return self.instruction(format!(
                "phi i1 [ false, %{function} ], [ {matched}, %{inspected} ]"
            ));
        }
        if value.ty == Type::ObjectValue {
            if matches!(classes,[InstanceType::Exact(ty)] if self.module.types.nullary_object_callback(*ty))
            {
                let kind = self.instruction(format!(
                    "call i32 @imre_system_exit_code_kind(ptr {})",
                    value.operand
                ));
                return self.instruction(format!("icmp eq i32 {kind}, 14"));
            }
            // The view retains its heterogeneous payload. None is not a class
            // accepted by this subset, and bool is also an instance of int.
            let mask = [
                (0, Type::None),
                (1, Type::Bool),
                (2, Type::Int),
                (3, Type::Str),
                (4, Type::ListInt),
                (5, Type::Dict(0)),
                (6, Type::Tuple(0)),
                (7, Type::Float),
                (8, Type::Bytes),
                (12, Type::Set(0)),
                (19, Type::BytesIO),
                (20, Type::StringIO),
                (21, Type::ByteArray),
            ]
            .iter()
            .filter(|(_, ty)| {
                classes
                    .iter()
                    .any(|class| class.accepts(*ty, &self.module.types))
            })
            .fold(0, |mask, (kind, _)| mask | 1 << *kind);
            let mut matched = (mask != 0).then(|| {
                let kind = self.instruction(format!(
                    "call i32 @imre_system_exit_code_kind(ptr {})",
                    value.operand
                ));
                let bit = self.instruction(format!("shl i32 1, {kind}"));
                let found = self.instruction(format!("and i32 {bit}, {mask}"));
                self.instruction(format!("icmp ne i32 {found}, 0"))
            });
            // A boxed Enum retains its canonical one-based tag, even
            // when its public value compares equal to a plain int or str.
            let mut enum_tag = None;
            for class in classes {
                let mut member_tag = || {
                    enum_tag
                        .get_or_insert_with(|| {
                            self.instruction(format!(
                                "call i64 @imre_object_enum_tag(ptr {})",
                                value.operand
                            ))
                        })
                        .clone()
                };
                let found = match class {
                    InstanceType::Enum => {
                        let tag = member_tag();
                        self.instruction(format!("icmp ne i64 {tag}, 0"))
                    }
                    InstanceType::Exact(Type::Enum(id) | Type::StrEnum(id) | Type::IntEnum(id)) => {
                        let tag = member_tag();
                        let first = self.enum_tag(*id, 0);
                        let count = self.module.class_metadata[*id].enum_members.len();
                        // Unsigned subtraction also excludes zero (a non-enum).
                        let index = self.instruction(format!("sub i64 {tag}, {first}"));
                        self.instruction(format!("icmp ult i64 {index}, {count}"))
                    }
                    InstanceType::Exact(Type::Class(class)) => {
                        let ptr = self.boxed_record(value, *class);
                        self.instruction(format!("icmp ne ptr {ptr}, null"))
                    }
                    InstanceType::Exception(kind) => {
                        let child = self.instruction(format!(
                            "call i32 @imre_exception_field_matches(ptr {}, i32 {kind})",
                            value.operand
                        ));
                        self.instruction(format!("icmp ne i32 {child}, 0"))
                    }
                    _ => continue,
                };
                matched = Some(match matched {
                    Some(previous) => self.instruction(format!("or i1 {previous}, {found}")),
                    None => found,
                });
            }
            return matched.unwrap_or_else(|| "false".into());
        }
        let mut result = "false".to_owned();
        for &class in classes {
            let current = if value.ty == Type::StringIterable {
                match class {
                    InstanceType::CollectionProtocol(protocol) => {
                        protocol.accepts(value.ty).to_string()
                    }
                    InstanceType::Tuple | InstanceType::List => {
                        let tag = if matches!(class, InstanceType::List) {
                            2
                        } else {
                            4
                        };
                        let bits = self.instruction(format!("and i64 {}, 7", value.operand));
                        self.instruction(format!("icmp eq i64 {bits}, {tag}"))
                    }
                    _ => "false".into(),
                }
            } else if let Some(members) = self.module.types.members(value.ty) {
                let accepts_tag = |ty| {
                    class.accepts(ty, &self.module.types)
                        || class.inspect_stream(ty)
                        || matches!(
                            (class, ty),
                            (InstanceType::Exact(Type::Class(_)), Type::Class(_))
                        )
                };
                let inspect_io = |ty| {
                    class.inspect_stream(ty)
                        || matches!(class, InstanceType::IoBase(base) if base.matches(ty).is_none())
                };
                // A tag is sufficient to choose candidate branches, but
                // distinct classes can share that tag. In a narrowed union
                // of only records, every tag can match even when the
                // requested class is only one of several possible layouts.
                if members.iter().copied().all(accepts_tag)
                    && !members.iter().copied().any(inspect_io)
                    && !matches!(class, InstanceType::Exact(Type::Class(_)))
                {
                    "true".to_owned()
                } else {
                    let mut matched = None;
                    let bits = self.instruction(format!("and i64 {}, 7", value.operand));
                    let records = members
                        .iter()
                        .filter(|t| matches!(t, Type::Class(_)))
                        .count();
                    let shared_records = records > 1
                        || records == 1
                            && members.iter().any(|t| {
                                matches!(
                                    t,
                                    Type::Tuple(_)
                                        | Type::VarTuple(_)
                                        | Type::Callable(_)
                                        | Type::FunctionValue
                                )
                            });
                    let sized_tuples = self.module.types.tuple_pair(value.ty).is_some();
                    for selected in members.into_iter().filter(|&ty| accepts_tag(ty)) {
                        let found = if selected.is_bool() {
                            // Exclude zero (None) and every tagged integer owner.
                            let offset = self.instruction(format!("sub i64 {}, 1", value.operand));
                            self.instruction(format!("icmp ult i64 {offset}, 2"))
                        } else {
                            self.instruction(format!("icmp eq i64 {bits}, {}", tag(selected)))
                        };
                        // Tuples, callable records and fixed classes share a
                        // tag. Test the descriptor before treating one as a class.
                        let inspect_tuple = (shared_records || sized_tuples)
                            && matches!(selected, Type::Tuple(_) | Type::VarTuple(_));
                        let current = if inspect_tuple
                            || matches!(
                                (class, selected),
                                (InstanceType::Exception(1..), Type::Exception)
                                    | (InstanceType::Exact(Type::Class(_)), Type::Class(_))
                            )
                            || inspect_io(selected)
                        {
                            let (inspect, end) = (self.label(), self.label());
                            let other = self.body.current.clone();
                            self.branch(&found, &inspect, &end);
                            self.start(&inspect);
                            let word = self.instruction(format!("and i64 {}, -8", value.operand));
                            let payload = self.decode_word(word, selected);
                            let matches = if sized_tuples {
                                let count = self.module.types.fields(selected).unwrap().len();
                                let length = self.instruction(format!(
                                    "call i64 @imre_tuple_len(ptr {})",
                                    payload.operand
                                ));
                                self.instruction(format!(
                                    "icmp eq i64 {length}, {}",
                                    (count << 1) | 1
                                ))
                            } else if inspect_tuple {
                                self.instruction(format!(
                                    "call zeroext i1 @imre_record_is_exact_tuple(ptr {})",
                                    payload.operand
                                ))
                            } else if shared_records
                                && let InstanceType::Exact(Type::Class(id)) = class
                                && matches!(selected, Type::Class(_))
                            {
                                // A base view is not yet proven here. The same
                                // tag can still denote a tuple or callback.
                                self.exact_record_test(&payload, id)
                            } else {
                                self.instance_test(&payload, &[class])
                            };
                            let inspected = self.body.current.clone();
                            self.jump(&end);
                            self.start(&end);
                            self.instruction(format!(
                                "phi i1 [ false, %{other} ], [ {matches}, %{inspected} ]"
                            ))
                        } else {
                            found
                        };
                        matched = Some(match matched {
                            None => current,
                            Some(prior) => self.instruction(format!("or i1 {prior}, {current}")),
                        });
                    }
                    matched.unwrap_or_else(|| "false".to_owned())
                }
            } else if class.inspect_stream(value.ty) {
                let text = value.ty == Type::TextIO;
                let matched = self.instruction(format!(
                    "call ptr @imre_memory_stream_payload(ptr {}, i1 false, i1 {text})",
                    value.operand
                ));
                let comparison = if matches!(class, InstanceType::Exact(Type::TextWrapper)) {
                    "eq"
                } else {
                    "ne"
                };
                self.instruction(format!("icmp {comparison} ptr {matched}, null"))
            } else if let InstanceType::IoBase(base) = class
                && base.matches(value.ty).is_none()
            {
                let raw =
                    self.instruction(format!("call i32 @imre_file_is_raw(ptr {})", value.operand));
                let comparison = if base == crate::ir::IoBase::Raw {
                    "ne"
                } else {
                    "eq"
                };
                self.instruction(format!("icmp {comparison} i32 {raw}, 0"))
            } else if let (InstanceType::Exact(Type::Class(class)), Type::Class(_)) =
                (class, value.ty)
            {
                self.exact_record_test(value, class)
            } else if let InstanceType::Exception(kind) = class
                && matches!(
                    value.ty,
                    Type::Exception
                        | Type::ImportException
                        | Type::TimeoutExpired
                        | Type::NamedException(_)
                )
            {
                self.exception_matches(&value.operand, kind)
            } else {
                u8::from(class.accepts(value.ty, &self.module.types)).to_string()
            };
            result = self.instruction(format!("or i1 {result}, {current}"));
        }
        result
    }
}
