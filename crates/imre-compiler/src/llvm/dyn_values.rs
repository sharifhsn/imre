//! The universal value word: conversions, ownership and class tests.
//!
//! A conversion moves the owner it is given. Small integers, records, exact strings,
//! `None` and booleans change form with at most one instruction; a value with no
//! inline form (a float, bytes, a wide integer) is boxed by the runtime.

use super::*;

/// Class ids and tags shared with the runtime, which includes the same file.
#[allow(dead_code)]
pub(crate) mod layout {
    include!("../../../imre-runtime/src/objects/dyn_classes.rs");
}
use layout::*;

/// Counts change only for heap forms; integers, immediates and the unbound zero return.
const RETAIN_HELPER: &str = "
define internal void @dyn_retain(i64 %word) alwaysinline {
entry:
  %low = and i64 %word, 1
  %small = icmp ne i64 %low, 0
  %tag = and i64 %word, 7
  %immediate = icmp eq i64 %tag, 6
  %absent = icmp eq i64 %word, 0
  %inline = or i1 %small, %immediate
  %skip = or i1 %inline, %absent
  br i1 %skip, label %done, label %heap
heap:
  call void @imre_dyn_retain(i64 %word)
  br label %done
done:
  ret void
}
";

const RELEASE_HELPER: &str = "
define internal void @dyn_release(i64 %word) alwaysinline {
entry:
  %low = and i64 %word, 1
  %small = icmp ne i64 %low, 0
  %tag = and i64 %word, 7
  %immediate = icmp eq i64 %tag, 6
  %absent = icmp eq i64 %word, 0
  %inline = or i1 %small, %immediate
  %skip = or i1 %inline, %absent
  br i1 %skip, label %done, label %heap
heap:
  call void @imre_dyn_release(i64 %word)
  br label %done
done:
  ret void
}
";

/// The class id of a rooted universal word. Small integers, exact strings and class
/// instances answer without a call; boxes, containers and immediates ask the runtime.
fn class_helper() -> String {
    format!(
        "
define internal i32 @dyn_class(i64 %word) alwaysinline {{
entry:
  %low = and i64 %word, 1
  %small = icmp ne i64 %low, 0
  br i1 %small, label %integer, label %tagged
integer:
  ret i32 {CLASS_INT}
tagged:
  %tag = and i64 %word, 7
  switch i64 %tag, label %slow [
    i64 {DYN_TAG_RECORD}, label %record
    i64 {DYN_TAG_STR}, label %text
  ]
record:
  %pointer = inttoptr i64 %word to ptr
  %id = call i32 @imre_class_id(ptr %pointer)
  %instance = icmp ne i32 %id, 0
  br i1 %instance, label %known, label %slow
known:
  ret i32 %id
text:
  ret i32 {CLASS_STR}
slow:
  %other = call i32 @imre_dyn_class_slow(i64 %word)
  ret i32 %other
}}
"
    )
}

impl Emitter<'_, '_> {
    /// Declares one runtime entry in the unit that first calls it, so a program with
    /// no dynamic value names none of them.
    pub(super) fn dyn_runtime(&mut self, name: &'static str) {
        let declaration = match name {
            "imre_dyn_retain" => "declare void @imre_dyn_retain(i64)\n",
            "imre_dyn_release" => "declare void @imre_dyn_release(i64)\n",
            "imre_dyn_from_word" => "declare i64 @imre_dyn_from_word(i32, i64)\n",
            "imre_dyn_into_word" => "declare i32 @imre_dyn_into_word(i64, i32, ptr)\n",
            "imre_dyn_from_float" => "declare i64 @imre_dyn_from_float(double)\n",
            "imre_dyn_from_object" => "declare i64 @imre_dyn_from_object(ptr)\n",
            "imre_dyn_into_object" => "declare ptr @imre_dyn_into_object(i64)\n",
            "imre_dyn_class_slow" => "declare i32 @imre_dyn_class_slow(i64)\n",
            "imre_dyn_type_error" => "declare void @imre_dyn_type_error(i64, ptr, i64)\n",
            "imre_dyn_attribute_error" => {
                "declare void @imre_dyn_attribute_error(i64, ptr, i64)\n"
            }
            _ => unreachable!("undeclared dynamic runtime entry {name}"),
        };
        self.output.local_helper(name, declaration);
    }

    pub(super) fn dyn_reference(&mut self, value: &Value, operation: &str) {
        let (runtime, helper, definition) = if operation == "retain" {
            ("imre_dyn_retain", "dyn_retain", RETAIN_HELPER)
        } else {
            ("imre_dyn_release", "dyn_release", RELEASE_HELPER)
        };
        self.dyn_runtime(runtime);
        self.output.local_helper(helper, definition);
        self.line(format!("call void @{helper}(i64 {})", value.operand));
    }

    /// The class id of a rooted, bound universal word.
    pub(super) fn dyn_class(&mut self, word: &str) -> String {
        self.output
            .local_helper("imre_class_id", super::CLASS_ID_HELPER);
        self.dyn_runtime("imre_dyn_class_slow");
        self.output.local_helper("dyn_class", &class_helper());
        self.instruction(format!("call i32 @dyn_class(i64 {word})"))
    }

    /// Moves an owned value of any representation into the universal word.
    pub(super) fn into_dyn(&mut self, value: Value) -> Value {
        if value.ty == Type::Dyn {
            return value;
        }
        let kind = representation_kind(value.ty, &self.module.types);
        let operand = if value.ty == Type::ObjectValue {
            // The view may wrap a value that has an inline form; the runtime unwraps it.
            self.dyn_runtime("imre_dyn_from_object");
            self.instruction(format!(
                "call i64 @imre_dyn_from_object(ptr {})",
                value.operand
            ))
        } else if kind == WordKind::None as u32 {
            DYN_NONE.to_string()
        } else if kind == WordKind::Bool as u32 {
            self.instruction(format!(
                "select i1 {}, i64 {DYN_TRUE}, i64 {DYN_FALSE}",
                value.operand
            ))
        } else if kind == WordKind::Int as u32 {
            if value.small_integer {
                value.operand.clone()
            } else {
                // A small integer is already its own universal word.
                self.dyn_runtime("imre_dyn_from_word");
                let low = self.instruction(format!("and i64 {}, 1", value.operand));
                let small = self.instruction(format!("icmp ne i64 {low}, 0"));
                let (wide, done) = (self.label(), self.label());
                let entry = self.body.current.clone();
                self.body.conditional(&small, &done, &wide, Some(true));
                self.start(&wide);
                let boxed = self.instruction(format!(
                    "call i64 @imre_dyn_from_word(i32 {kind}, i64 {})",
                    value.operand
                ));
                self.jump(&done);
                self.start(&done);
                self.instruction(format!(
                    "phi i64 [ {}, %{entry} ], [ {boxed}, %{wide} ]",
                    value.operand
                ))
            }
        } else if kind == WordKind::Str as u32 {
            let word = self.word(&value);
            self.instruction(format!("or i64 {word}, {DYN_TAG_STR}"))
        } else if kind == WordKind::Object as u32 {
            // No other statically typed runtime object is a box around an inline value.
            let word = self.word(&value);
            self.instruction(format!("or i64 {word}, {DYN_TAG_OBJECT}"))
        } else if kind == WordKind::Record as u32 {
            self.word(&value)
        } else if kind == WordKind::Float as u32 {
            self.dyn_runtime("imre_dyn_from_float");
            self.instruction(format!(
                "call i64 @imre_dyn_from_float(double {})",
                value.operand
            ))
        } else {
            self.dyn_runtime("imre_dyn_from_word");
            let word = self.word(&value);
            self.instruction(format!(
                "call i64 @imre_dyn_from_word(i32 {kind}, i64 {word})"
            ))
        };
        self.forget(&value);
        Value {
            ty: Type::Dyn,
            operand,
            small_integer: false,
        }
    }

    /// Raises the mismatch of a failed cast. The word is still owned by the
    /// expression temporaries, which the error edge releases.
    fn dyn_cast_failure(&mut self, word: &str, expected: &str) {
        self.dyn_runtime("imre_dyn_type_error");
        let name = self.byte_array(expected.as_bytes().to_vec());
        self.line(format!(
            "call void @imre_dyn_type_error(i64 {word}, ptr @{name}, i64 {})",
            expected.len()
        ));
        self.check_failed("true");
        self.body.end("unreachable");
    }

    /// Continues only when the test holds.
    fn dyn_require(&mut self, word: &str, holds: &str, expected: &str) {
        let (mismatch, matched) = (self.label(), self.label());
        self.body.conditional(holds, &matched, &mismatch, Some(true));
        self.start(&mismatch);
        self.dyn_cast_failure(word, expected);
        self.start(&matched);
    }

    /// Moves an owned universal word into `returns`, checking what it holds.
    pub(super) fn dyn_cast(
        &mut self,
        value: Value,
        returns: Type,
        classes: &[usize],
        expected: &str,
    ) -> Value {
        debug_assert_eq!(value.ty, Type::Dyn);
        if returns == Type::Dyn {
            return value;
        }
        let word = value.operand.clone();
        if returns == Type::ObjectValue {
            self.dyn_runtime("imre_dyn_into_object");
            self.forget(&value);
            return Value {
                ty: returns,
                operand: self.instruction(format!("call ptr @imre_dyn_into_object(i64 {word})")),
                small_integer: false,
            };
        }
        let payload = self.module.types.payload(returns);
        let target = payload.unwrap_or(returns);
        let kind = representation_kind(target, &self.module.types);
        let absent = payload
            .is_some()
            .then(|| self.instruction(format!("icmp eq i64 {word}, {DYN_NONE}")));
        // Each inline form yields a test and the payload word the test proves.
        let inline = if kind == WordKind::Record as u32 {
            let tag = self.instruction(format!("and i64 {word}, {DYN_TAG_MASK}"));
            let record = self.instruction(format!("icmp eq i64 {tag}, {DYN_TAG_RECORD}"));
            let bound = self.instruction(format!("icmp ne i64 {word}, 0"));
            let candidate = self.instruction(format!("and i1 {record}, {bound}"));
            let (inspect, tested) = (self.label(), self.label());
            let entry = self.body.current.clone();
            self.branch(&candidate, &inspect, &tested);
            self.start(&inspect);
            let pointer = self.decode_word(word.clone(), target);
            let member = self.record_class_test(&pointer, classes);
            let inspected = self.body.current.clone();
            self.jump(&tested);
            self.start(&tested);
            let holds = self.instruction(format!(
                "phi i1 [ false, %{entry} ], [ {member}, %{inspected} ]"
            ));
            Some((holds, word.clone()))
        } else if kind == WordKind::Str as u32 {
            let tag = self.instruction(format!("and i64 {word}, {DYN_TAG_MASK}"));
            let holds = self.instruction(format!("icmp eq i64 {tag}, {DYN_TAG_STR}"));
            let pointer = self.instruction(format!("and i64 {word}, -8"));
            Some((holds, pointer))
        } else if kind == WordKind::Bool as u32 {
            let yes = self.instruction(format!("icmp eq i64 {word}, {DYN_TRUE}"));
            let no = self.instruction(format!("icmp eq i64 {word}, {DYN_FALSE}"));
            let holds = self.instruction(format!("or i1 {yes}, {no}"));
            let bit = self.instruction(format!("zext i1 {yes} to i64"));
            // An optional bool keeps zero for None: False is 1 and True is 2.
            let bit = if payload.is_some() {
                self.instruction(format!("add i64 {bit}, 1"))
            } else {
                bit
            };
            Some((holds, bit))
        } else if kind == WordKind::None as u32 {
            let holds = self.instruction(format!("icmp eq i64 {word}, {DYN_NONE}"));
            Some((holds, "0".to_owned()))
        } else {
            None
        };
        if let Some((holds, converted)) = inline {
            let (holds, converted) = match &absent {
                Some(absent) => (
                    self.instruction(format!("or i1 {holds}, {absent}")),
                    self.instruction(format!("select i1 {absent}, i64 0, i64 {converted}")),
                ),
                None => (holds, converted),
            };
            self.dyn_require(&word, &holds, expected);
            self.forget(&value);
            return self.decode_word(converted, returns);
        }
        // The runtime owns every other check and consumes the word either way.
        self.dyn_runtime("imre_dyn_into_word");
        self.forget(&value);
        let nullable = if payload.is_some() {
            WordKind::Nullable as u32
        } else {
            0
        };
        let slot = self.entry_alloca("i64");
        let convert = |emitter: &mut Self| {
            let status = emitter.instruction(format!(
                "call i32 @imre_dyn_into_word(i64 {word}, i32 {}, ptr {slot})",
                nullable | kind
            ));
            let failed = emitter.instruction(format!("icmp eq i32 {status}, 0"));
            emitter.check_failed(&failed);
            emitter.instruction(format!("load i64, ptr {slot}"))
        };
        let converted = if returns == Type::Int {
            // A small integer is the result itself.
            let low = self.instruction(format!("and i64 {word}, 1"));
            let small = self.instruction(format!("icmp ne i64 {low}, 0"));
            let (other, done) = (self.label(), self.label());
            let entry = self.body.current.clone();
            self.body.conditional(&small, &done, &other, Some(true));
            self.start(&other);
            let wide = convert(self);
            let converted = self.body.current.clone();
            self.jump(&done);
            self.start(&done);
            self.instruction(format!(
                "phi i64 [ {word}, %{entry} ], [ {wide}, %{converted} ]"
            ))
        } else {
            convert(self)
        };
        self.decode_word(converted, returns)
    }
}
