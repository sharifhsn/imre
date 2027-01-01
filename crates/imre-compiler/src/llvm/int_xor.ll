; Canonical inline words are either signed with a low 1 or nonnegative
; with low bits 10. Shift just the latter by one to align the payloads.
; For nonnegative inputs, bit 62 of the result is set exactly when
; their low tag bits differ. A mixed pair with negative aligned XOR
; needs sign extension past the inline range, so use the runtime.
; All shift counts are 0 or 1, even when an input is a heap word.
define internal i64 @int_xor(i64 %a, i64 %b) alwaysinline {
entry:
  %at = and i64 %a, 3
  %bt = and i64 %b, 3
  %ia = icmp ne i64 %at, 0
  %ib = icmp ne i64 %bt, 0
  %inlines = and i1 %ia, %ib
  %ai = and i64 %a, 1
  %bi = and i64 %b, 1
  %ax = xor i64 %ai, 1
  %bx = xor i64 %bi, 1
  %mixed = xor i64 %ai, %bi
  %av = lshr i64 %a, %ax
  %bv = lshr i64 %b, %bx
  %combined = xor i64 %av, %bv
  %negative = icmp slt i64 %combined, 0
  %wide = icmp ne i64 %mixed, 0
  %outofrange = and i1 %wide, %negative
  %slowpath = select i1 %inlines, i1 %outofrange, i1 true
  br i1 %slowpath, label %slow, label %scalar, !prof !0
scalar:
  %short = or i64 %combined, 1
  %word = shl i64 %short, %mixed
  ret i64 %word
slow:
  %fallback = call i64 @imre_int_binary(i64 %a, i64 %b, i32 7) cold
  ret i64 %fallback
}
