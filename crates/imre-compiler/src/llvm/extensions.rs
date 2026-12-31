//! Construct borrowed Python.h handles from statically checked native words.

use super::Emitter;
use crate::extension_calls::Kind;

// Tags in imre-runtime/src/extensions/handles.rs.
const TEXT: u8 = 8;
const LIST: u8 = 4;
const BUFFER: u8 = 12;
const HEAP_INT: u8 = 6;
const BYTES: u8 = 2;

impl Emitter<'_, '_> {
    pub(super) fn extension_handle(
        &mut self,
        n: String,
        kind: Kind,
        temporary_handles: &mut Vec<(String, Option<String>)>,
    ) -> String {
        let tag = match kind {
            Kind::None => return BYTES.to_string(), // None
            Kind::Int => {
                let small = self.instruction(format!("trunc i64 {n} to i1"));
                let big = self.instruction(format!("or i64 {n}, {HEAP_INT}"));
                let borrowed = self.instruction(format!("select i1 {small}, i64 {n}, i64 {big}"));
                // The C API already uses the low 10 tag. Only this extra
                // immediate form needs a temporary owner at an FFI boundary.
                let tag = self.instruction(format!("and i64 {n}, 3"));
                let wide = self.instruction(format!("icmp eq i64 {tag}, 2"));
                let previous = self.body.current.clone();
                let (convert, end) = (self.label(), self.label());
                self.branch(&wide, &convert, &end);
                self.start(&convert);
                let owner = self.instruction(format!("call ptr @imre_extension_integer(i64 {n})"));
                let handle = self.instruction(format!("ptrtoint ptr {owner} to i64"));
                self.jump(&end);
                self.start(&end);
                let word = self.instruction(format!(
                    "phi i64 [ {borrowed}, %{previous} ], [ {handle}, %{convert} ]"
                ));
                let pointer = self.instruction(format!("inttoptr i64 {word} to ptr"));
                temporary_handles.push((pointer, Some(wide)));
                return word;
            }
            Kind::Bytes => BYTES,
            Kind::ListInt => LIST,
            Kind::Callback => {
                let handle =
                    self.instruction(format!("call ptr @imre_extension_callback(i64 {n})"));
                temporary_handles.push((handle.clone(), None));
                return self.instruction(format!("ptrtoint ptr {handle} to i64"));
            }
            Kind::FloatArray | Kind::FloatView | Kind::ByteView => BUFFER,
            Kind::Text => TEXT,
            Kind::TextOrBytes => {
                // A native str | bytes tags bytes in the low bit.
                let bytes = self.instruction(format!("trunc i64 {n} to i1"));
                let delta =
                    self.instruction(format!("select i1 {bytes}, i64 {}, i64 {TEXT}", BYTES - 1));
                return self.instruction(format!("add i64 {n}, {delta}"));
            }
        };
        self.instruction(format!("or i64 {n}, {tag}"))
    }
}
