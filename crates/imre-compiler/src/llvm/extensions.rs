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
        callbacks: &mut Vec<String>,
    ) -> String {
        let tag = match kind {
            Kind::None => return BYTES.to_string(), // None
            Kind::Int => {
                let small = self.instruction(format!("trunc i64 {n} to i1"));
                let big = self.instruction(format!("or i64 {n}, {HEAP_INT}"));
                return self.instruction(format!("select i1 {small}, i64 {n}, i64 {big}"));
            }
            Kind::Bytes => BYTES,
            Kind::ListInt => LIST,
            Kind::Callback => {
                let handle =
                    self.instruction(format!("call ptr @imre_extension_callback(i64 {n})"));
                callbacks.push(handle.clone());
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
