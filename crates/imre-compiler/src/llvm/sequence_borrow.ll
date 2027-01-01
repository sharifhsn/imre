; The cache holds twice the length plus an inline-buffer bit. For a
; nonnegative tagged index (2*i+1), unsigned comparison works with either
; bit value. A saturated length still supplies a valid lower bound. All
; negative, deferred, large or unchecked cases keep the runtime lookup.
define internal i64 @imre_seq_borrow_checked(ptr %sequence, i64 %index) alwaysinline nounwind {
  %offset = load i64, ptr @sequence_layout
  %field = getelementptr inbounds i8, ptr %sequence, i64 %offset
  %header = load i32, ptr %field, align 4
  %ordinary = icmp ne i32 %header, -1
  %limit = zext i32 %header to i64
  %inside = icmp ult i64 %index, %limit
  %tagged = trunc i64 %index to i1
  %small = and i1 %tagged, %inside
  %direct = and i1 %ordinary, %small
  br i1 %direct, label %read, label %fallback, !prof !1
read:
  %position = lshr i64 %index, 1
  %word = call i64 @imre_seq_borrow_index_proven_fast(ptr %sequence, i64 %position)
  ret i64 %word
fallback:
  %checked = call i64 @imre_seq_borrow(ptr %sequence, i64 %index)
  ret i64 %checked
}
