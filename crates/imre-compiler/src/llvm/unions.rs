//! Representation changes transfer the same owner across a union boundary.

use super::*;

fn tag(ty: Type) -> u8 {
    match ty {
        Type::Str => 0,
        Type::Bytes => 1,
        // Both are Object owners and occupy separate closed unions with str.
        Type::ListInt | Type::List(_) | Type::Dict(_) | Type::FrozenStrings | Type::Float => 2,
        // These owners share the always-true Object tag. No admitted union
        // contains both an exception and a LogRecord.
        Type::Exception | Type::LogRecord => 3,
        Type::Class(_) | Type::Tuple(_) | Type::VarTuple(_) => 4,
        Type::Enum(_) | Type::IntEnum(_) => 5,
        Type::Path => 6,
        Type::Int => 7,
        _ => unreachable!("closed native union member"),
    }
}

impl Emitter<'_, '_> {
    /// The low bits select the concrete member. A nullable
    /// source preserves its absent zero word when transitioning into a union.
    pub(super) fn union_inject(&mut self, value: Value, returns: Type) -> Value {
        if let Some(view) = self.record_union_view(&value, returns) {
            return view;
        }
        let source = self.module.types.payload(value.ty).unwrap_or(value.ty);
        // Words 1 and 2 are not tagged live addresses. Reuse optional bool's
        // encoding so widening bool | None preserves absence as well.
        if source == Type::Bool {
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
            debug_assert_eq!(value.ty, source);
            debug_assert_eq!(
                self.module.types.sequence_union_element(returns),
                Some(Type::Int)
            );
            // Tag 2 owns an Object. The int list keeps its specialized allocation inside that view.
            let view = self.instruction(format!("call ptr @imre_box_value(i32 4, i64 {word})"));
            let address = self.instruction(format!("ptrtoint ptr {view} to i64"));
            self.reference(&value, "release");
            self.instruction(format!("or i64 {address}, {tag}"))
        } else if source == Type::Float {
            self.instruction(format!(
                "call i64 @imre_union_from_float(i64 {word}, i1 {})",
                value.ty != source
            ))
        } else if source == Type::Int {
            self.instruction(format!("call i64 @imre_union_from_int(i64 {word})"))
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
        if let Some(view) = self.record_union_view(&value, returns) {
            return view;
        }
        if returns == Type::Bool || self.module.types.payload(returns) == Some(Type::Bool) {
            self.forget(&value);
            let operand = if returns == Type::Bool {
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
            } else if returns == Type::ListInt {
                debug_assert_eq!(
                    self.module.types.sequence_union_element(value.ty),
                    Some(Type::Int)
                );
                self.output.local_helper(
                    "imre_union_into_int_list",
                    "declare i64 @imre_union_into_int_list(i64)\n",
                );
                self.instruction(format!(
                    "call i64 @imre_union_into_int_list(i64 {})",
                    value.operand
                ))
            } else if returns == Type::Int {
                self.instruction(format!(
                    "call i64 @imre_union_into_int(i64 {})",
                    value.operand
                ))
            } else if self.module.types.payload(returns) == Some(Type::Int) {
                // Zero is absent. A present integer must recover its canonical key representation.
                let present = self.instruction(format!("icmp ne i64 {}, 0", value.operand));
                let absent = self.body.current.clone();
                let (convert, end) = (self.label(), self.label());
                self.branch(&present, &convert, &end);
                self.start(&convert);
                let integer = self.instruction(format!(
                    "call i64 @imre_union_into_int(i64 {})",
                    value.operand
                ));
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

    /// A union of classes is the record pointer itself, and its nullable form is
    /// the same word with zero for None. Entering or leaving the union therefore
    /// only changes the static type; the owner transfers unchanged.
    fn record_union_view(&mut self, value: &Value, returns: Type) -> Option<Value> {
        let types = &self.module.types;
        let record = |ty: Type| {
            let ty = types.payload(ty).unwrap_or(ty);
            types.is_record_union(ty).then_some(ty)
        };
        if record(value.ty).is_none() && record(returns).is_none() {
            return None;
        }
        debug_assert!(matches!(
            types.payload(value.ty).unwrap_or(value.ty),
            Type::Class(_) | Type::RecordUnion(_)
        ));
        debug_assert!(matches!(
            types.payload(returns).unwrap_or(returns),
            Type::Class(_) | Type::RecordUnion(_)
        ));
        let nullable = |ty: Type| types.payload(ty).is_some();
        let operand = match (nullable(value.ty), nullable(returns)) {
            (false, true) => self.instruction(format!("ptrtoint ptr {} to i64", value.operand)),
            (true, false) => self.instruction(format!("inttoptr i64 {} to ptr", value.operand)),
            _ => value.operand.clone(),
        };
        // Like every other member transfer, the result takes over the operand's owner.
        self.forget(value);
        Some(Value {
            ty: returns,
            operand,
            small_integer: false,
        })
    }

    /// A record's header retains its actual descriptor through base-class views.
    /// The descriptor carries the class id, so no runtime call compares layouts.
    pub(super) fn record_class_id(&mut self, value: &Value) -> String {
        self.output
            .local_helper("imre_class_id", super::CLASS_ID_HELPER);
        self.instruction(format!("call i32 @imre_class_id(ptr {})", value.operand))
    }

    pub(super) fn exact_record_test(&mut self, value: &Value, class: usize) -> String {
        let id = self.record_class_id(value);
        let expected = self.module.types.class_id(class);
        self.instruction(format!("icmp eq i32 {id}, {expected}"))
    }

    /// Tests membership in a set of classes with one load. Ids are numbered in
    /// preorder, so a class listed with all of its storage subclasses is a single
    /// unsigned range compare; a class reached through a mixin adds one more range.
    pub(super) fn record_class_test(&mut self, value: &Value, classes: &[usize]) -> String {
        let ranges = self.module.types.class_id_ranges(classes.iter().copied());
        if ranges.is_empty() {
            return "false".to_owned();
        }
        let id = self.record_class_id(value);
        let mut result = None;
        for (start, end) in ranges {
            let current = if end - start == 1 {
                self.instruction(format!("icmp eq i32 {id}, {start}"))
            } else {
                let offset = self.instruction(format!("sub i32 {id}, {start}"));
                self.instruction(format!("icmp ult i32 {offset}, {}", end - start))
            };
            result = Some(match result {
                None => current,
                Some(previous) => self.instruction(format!("or i1 {previous}, {current}")),
            });
        }
        result.unwrap()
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
        if value.ty == Type::Dyn {
            return self.dyn_instance_test(value, classes);
        }
        if value.ty == Type::ObjectValue {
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
            for class in classes {
                let found = match class {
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
        // Every class named for a record view is tested together against its header id.
        let record_classes: Vec<usize> =
            if matches!(value.ty, Type::Class(_) | Type::RecordUnion(_)) {
                classes
                    .iter()
                    .filter_map(|class| match class {
                        InstanceType::Exact(Type::Class(class)) => Some(*class),
                        _ => None,
                    })
                    .collect()
            } else {
                Vec::new()
            };
        if !record_classes.is_empty() {
            result = self.record_class_test(value, &record_classes);
        }
        for &class in classes {
            if !record_classes.is_empty() && matches!(class, InstanceType::Exact(Type::Class(_))) {
                continue;
            }
            let current = if matches!(value.ty, Type::RecordUnion(_)) {
                // Only classes inhabit this union; any other kind of test is false.
                "false".into()
            } else if value.ty == Type::StringIterable {
                match class {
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
                        || matches!(
                            (class, ty),
                            (InstanceType::Exact(Type::Class(_)), Type::Class(_))
                        )
                };
                let inspect_io =
                    |ty| matches!(class, InstanceType::IoBase(base) if base.matches(ty).is_none());
                if members.iter().copied().all(accepts_tag)
                    && !members.iter().copied().any(inspect_io)
                {
                    "true".to_owned()
                } else {
                    let mut matched = None;
                    let bits = self.instruction(format!("and i64 {}, 7", value.operand));
                    for selected in members.into_iter().filter(|&ty| accepts_tag(ty)) {
                        let found = if selected == Type::Bool {
                            // Exclude zero (None) and every tagged integer owner.
                            let offset = self.instruction(format!("sub i64 {}, 1", value.operand));
                            self.instruction(format!("icmp ult i64 {offset}, 2"))
                        } else {
                            self.instruction(format!("icmp eq i64 {bits}, {}", tag(selected)))
                        };
                        let current = if matches!(
                            (class, selected),
                            (InstanceType::Exception(1..), Type::Exception)
                                | (InstanceType::Exact(Type::Class(_)), Type::Class(_))
                        ) || inspect_io(selected)
                        {
                            let (inspect, end) = (self.label(), self.label());
                            let other = self.body.current.clone();
                            self.branch(&found, &inspect, &end);
                            self.start(&inspect);
                            let word = self.instruction(format!("and i64 {}, -8", value.operand));
                            let payload = self.decode_word(word, selected);
                            let matches = self.instance_test(&payload, &[class]);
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
            } else if matches!(
                (value.ty, class),
                (Type::BinaryIO, InstanceType::Exact(Type::BytesIO))
                    | (Type::TextIO, InstanceType::Exact(Type::StringIO))
            ) {
                let text = value.ty == Type::TextIO;
                let matched = self.instruction(format!(
                    "call ptr @imre_memory_stream_payload(ptr {}, i1 false, i1 {text})",
                    value.operand
                ));
                self.instruction(format!("icmp ne ptr {matched}, null"))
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

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    const SHAPES: &str = "\
class Shape:
    def __init__(self) -> None:
        pass
    def name(self) -> str:
        return 'shape'
class Round(Shape):
    def name(self) -> str:
        return 'round'
class Circle(Round):
    def name(self) -> str:
        return 'circle'
class Square(Shape):
    def name(self) -> str:
        return 'square'
def pick(n: int) -> Shape:
    if n == 0:
        return Shape()
    if n == 1:
        return Round()
    if n == 2:
        return Circle()
    return Square()
def is_round(shape: Shape) -> bool:
    return isinstance(shape, Round)
def is_circle(shape: Shape) -> bool:
    return isinstance(shape, Circle)
def describe(shape: Shape) -> str:
    return shape.name()
import sys
shape = pick(len(sys.argv))
print(is_round(shape), is_circle(shape), describe(shape))
";

    fn function<'a>(ir: &'a str, needle: &str) -> &'a str {
        ir.split("\ndefine ")
            .find(|body| body.contains(needle))
            .unwrap_or_else(|| panic!("no function contains {needle}"))
    }

    #[test]
    fn class_tests_compare_header_ids_without_runtime_calls() {
        let ir = compile(SHAPES, &CompileOptions::default()).unwrap();
        assert!(!ir.contains("imre_record_has_type"));
        assert!(ir.contains("define internal i32 @imre_class_id(ptr %record) alwaysinline"));
        // Preorder: Shape 1, Round 2, Circle 3, Square 4.
        for id in 1..=4 {
            assert!(
                ir.contains(&format!(", i32 {id} }}\n")),
                "missing layout id {id}"
            );
        }
        // Round and its subclass Circle are the range [2, 4): one subtraction and compare.
        let round = function(&ir, "icmp ult i32");
        assert_eq!(round.matches("call i32 @imre_class_id(").count(), 1);
        assert!(round.contains(", 2\n") && round.contains("sub i32"));
        assert!(!round.contains("icmp eq i32"));
        // A leaf class is a single equality.
        assert!(ir.split("\ndefine ").any(|body| {
            body.contains("icmp eq i32") && body.contains("call i32 @imre_class_id(")
        }));
    }

    const UNION: &str = "\
class Circle:
    def __init__(self, radius: int) -> None:
        self.radius = radius
    def area(self) -> int:
        return 3 * self.radius * self.radius
class Square:
    def __init__(self, side: int) -> None:
        self.side = side
    def area(self) -> int:
        return self.side * self.side
def measure(shape: Circle | Square) -> int:
    if isinstance(shape, Circle):
        return shape.radius
    return shape.side
def area(shape: Circle | Square | None) -> int:
    if shape is None:
        return 0
    return shape.area()
def pick(flag: bool) -> Circle | Square:
    if flag:
        return Circle(2)
    return Square(3)
shapes: list[Circle | Square] = [pick(True), pick(False)]
print(measure(shapes[0]), measure(shapes[1]), area(shapes[1]), area(None))
";

    #[test]
    fn unions_of_classes_are_pointers_selected_by_the_header_id() {
        let llvm = compile(UNION, &CompileOptions::default()).unwrap();
        // The union is the record pointer itself: nothing tags, untags or boxes it.
        for line in llvm.lines() {
            assert!(
                !(line.contains("call") && line.contains("@imre_union_")),
                "{line}"
            );
        }
        assert!(!llvm.contains("imre_record_has_type"));
        // Narrowing and the method call both read the class id.
        assert!(llvm.matches("call i32 @imre_class_id(").count() >= 2);
    }
}
