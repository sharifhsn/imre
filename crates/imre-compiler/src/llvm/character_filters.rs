//! Build a SIMD membership test for a literal ASCII character class.
use std::fmt::Write;

use super::{Emitter, Output, Type, Value};

impl Emitter<'_, '_> {
    /// Scan either an owned string or an inline file line of known byte length.
    pub(super) fn count_ascii(&mut self, keys: &str, text: &str, len: Option<&str>) -> Value {
        let mut table = vec![0; 256];
        for key in keys.bytes() {
            table[usize::from(key)] = 1;
        }
        let matcher = vector_matcher(self.output, &table, self.strings.len());
        let table = self.byte_array(table);
        self.output
            .local_helper("count_ascii", include_str!("count_ascii.ll"));
        let call = match len {
            Some(n) => format!(
                "call i64 @count_ascii_bytes(ptr {text}, i64 {n}, ptr @{table}, ptr {matcher})"
            ),
            None => format!("call i64 @count_ascii(ptr {text}, ptr @{table}, ptr {matcher})"),
        };
        Value {
            ty: Type::Int,
            operand: self.instruction(call),
            small_integer: true,
        }
    }
}

/// Emit a predicate over 16 bytes when the class consists of a few contiguous ranges.
/// The caller uses the scalar lookup table for more fragmented classes.
pub(super) fn vector_matcher(output: &mut Output, table: &[u8], id: usize) -> String {
    const MAX_RANGES: usize = 10;
    let mut ranges = [(0, 0); MAX_RANGES];
    let mut count = 0;
    let mut start = 0;
    for run in table.chunk_by(|a, b| a == b) {
        if run[0] != 0 {
            let Some(range) = ranges.get_mut(count) else {
                return "null".to_owned();
            };
            *range = (start, run.len() - 1);
            count += 1;
        }
        start += run.len();
    }
    if count == 0 {
        return "null".to_owned();
    }

    let name = format!("ascii_filter_{id}");
    output.define_function(
        output.current,
        &name,
        "i16",
        "<16 x i8> %bytes",
        " alwaysinline",
        |body| {
            let mut mask = "zeroinitializer".to_owned();
            for (index, &(start, span)) in ranges[..count].iter().enumerate() {
                let start = byte_splat(start);
                let span = byte_splat(span);
                // An unsigned wrapping subtraction tests both ends of the range in one comparison.
                writeln!(body, "  %offset{index} = sub <16 x i8> %bytes, {start}").unwrap();
                writeln!(
                    body,
                    "  %hit{index} = icmp ule <16 x i8> %offset{index}, {span}"
                )
                .unwrap();
                writeln!(body, "  %mask{index} = or <16 x i1> {mask}, %hit{index}").unwrap();
                mask = format!("%mask{index}");
            }
            writeln!(
                body,
                "  %bits = bitcast <16 x i1> {mask} to i16\n  ret i16 %bits"
            )
            .unwrap();
        },
    );
    format!("@{name}")
}
/// Spell a portable LLVM constant with the same byte in every lane.
fn byte_splat(value: usize) -> String {
    let lane = format!("i8 {value}");
    format!("<{}>", [lane.as_str(); 16].join(", "))
}

#[test]
fn only_ascii_membership_sums_over_strings_scan_bytes() {
    let source = include_str!("../../../../tests/fixtures/iterator_pipelines/character_sum.py");
    for plain_native in [false, true] {
        let options = crate::CompileOptions {
            plain_native,
            ..Default::default()
        };
        let llvm = crate::compile(source, &options).unwrap();
        assert_eq!(
            llvm.contains("call ptr @imre_text_readline_inline("),
            !plain_native
        );
        assert_eq!(
            llvm.matches("call i64 @count_ascii(").count(),
            if plain_native { 0 } else { 4 }
        );
    }
}
