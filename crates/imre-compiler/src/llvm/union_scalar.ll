; The normal Int word is (n << 1) | 1. The union reserves four tag bits for
; signed 60-bit payloads. Keep encoding and reference operations visible
; to the optimizer. See imre-runtime/src/objects/unions.rs.
define internal i64 @union_pack_int(i64 %word) alwaysinline {
entry:
  %tagged = trunc i64 %word to i1
  %offset = add i64 %word, 1152921504606846976
  %fits = icmp ult i64 %offset, 2305843009213693952
  %small = and i1 %tagged, %fits
  br i1 %small, label %inline, label %other, !prof !1
inline:
  %shift = shl i64 %word, 3
  %packed = or i64 %shift, 7
  ret i64 %packed
other:
  %owner = call i64 @imre_union_from_int(i64 %word)
  ret i64 %owner
}

define internal i64 @union_unpack_int(i64 %word) alwaysinline {
entry:
  %low = and i64 %word, 15
  %plain = icmp eq i64 %low, 15
  br i1 %plain, label %inline, label %other, !prof !1
inline:
  %integer = ashr i64 %word, 3
  ret i64 %integer
other:
  %result = call i64 @imre_union_into_int(i64 %word)
  ret i64 %result
}

; A missing value, False and True are 0, 1 and 2. A heap integer is
; 16-byte aligned with tag 7, so its low nibble can never be 15.
define internal i1 @union_immediate(i64 %word) alwaysinline {
entry:
  %simple = icmp ule i64 %word, 2
  %low = and i64 %word, 15
  %plain = icmp eq i64 %low, 15
  %immediate = or i1 %simple, %plain
  ret i1 %immediate
}

define internal i32 @union_scalar_truth(i64 %word) alwaysinline {
entry:
  %simple = call i1 @union_immediate(i64 %word)
  br i1 %simple, label %inline, label %other
inline:
  %present = icmp ugt i64 %word, 1
  %nonzero = icmp ne i64 %word, 15
  %truth = and i1 %present, %nonzero
  %result = zext i1 %truth to i32
  ret i32 %result
other:
  %runtime = call i32 @imre_union_truthy(i64 %word)
  ret i32 %runtime
}

define internal void @union_scalar_release(i64 %word) alwaysinline {
entry:
  %simple = call i1 @union_immediate(i64 %word)
  br i1 %simple, label %done, label %other
other:
  call void @imre_union_release(i64 %word)
  br label %done
done:
  ret void
}

define internal void @union_scalar_retain(i64 %word) alwaysinline {
entry:
  %simple = call i1 @union_immediate(i64 %word)
  br i1 %simple, label %done, label %other
other:
  call void @imre_union_retain(i64 %word)
  br label %done
done:
  ret void
}
