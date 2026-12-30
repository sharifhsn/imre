; A tagged x is 2*x+1. Clear its tag before isolating the low bit,
; then apply the even delta directly to the tagged base. For the most
; negative immediate the isolated bit itself needs a boxed integer.
define internal i64 @int_low_bit(i64 %word, i1 %update, i1 %subtract) alwaysinline {
entry:
  %tagged = trunc i64 %word to i1
  %fits = icmp ne i64 %word, -9223372036854775807
  %small = and i1 %tagged, %fits
  br i1 %small, label %fast, label %slow, !prof !1
fast:
  %twice = sub i64 %word, 1
  %neg = sub i64 0, %twice
  %bit = and i64 %twice, %neg
  %minus = sub i64 0, %bit
  %delta = select i1 %subtract, i64 %minus, i64 %bit
  %base = select i1 %update, i64 %word, i64 1
  %pair = call { i64, i1 } @llvm.sadd.with.overflow.i64(i64 %base, i64 %delta)
  %overflow = extractvalue { i64, i1 } %pair, 1
  br i1 %overflow, label %slow, label %done, !prof !0
done:
  %result = extractvalue { i64, i1 } %pair, 0
  ret i64 %result
slow:
  %wide = call i64 @int_low_bit_slow(i64 %word, i1 %update, i1 %subtract)
  ret i64 %wide
}

; Runtime opcodes are 0 for add, 1 for subtract, and 5 for bitwise and.
define internal i64 @int_low_bit_slow(i64 %word, i1 %update, i1 %subtract) cold noinline {
entry:
  %neg = call i64 @imre_int_binary(i64 1, i64 %word, i32 1)
  %bit = call i64 @imre_int_binary(i64 %word, i64 %neg, i32 5)
  call void @release_int_nonzero(i64 %neg)
  br i1 %update, label %apply, label %done
apply:
  %op = zext i1 %subtract to i32
  %result = call i64 @imre_int_binary(i64 %word, i64 %bit, i32 %op)
  call void @release_int_nonzero(i64 %bit)
  ret i64 %result
done:
  ret i64 %bit
}
