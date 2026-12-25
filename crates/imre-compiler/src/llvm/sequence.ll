; Every list keeps its elements in the same place: a word holding the doubled
; length, plus one if the elements have their own buffer, followed by up to
; three elements or the address of that buffer. Packed records and unfinished
; views report no elements here, which leaves them to the runtime.

; Find an element, or return null for the runtime to handle. A tagged index is
; also doubled plus one. As unsigned words, negative indexes and those past the
; end are too large, and big integers have no tag. An index that LLVM knows to be
; negative, as in `items[-1]`, counts from the end and gains the doubled length.
; Asking only about what it knows adds nothing to the other lookups.
declare i1 @llvm.is.constant.i1(i1)
define internal ptr @list_slot(ptr %words, i64 %index) alwaysinline nounwind {
  %state = load i64, ptr %words
  %end = or i64 %state, 1
  %negative = icmp slt i64 %index, 0
  %known = call i1 @llvm.is.constant.i1(i1 %negative)
  %from_end = and i1 %known, %negative
  %length = and i64 %state, -2
  %start = select i1 %from_end, i64 %length, i64 0
  %place = add i64 %index, %start
  %below = icmp ult i64 %place, %end
  %small = trunc i64 %index to i1
  %valid = and i1 %small, %below
  br i1 %valid, label %found, label %other, !prof !1
found:
  %data = call ptr @list_data(ptr %words)
  %at = lshr i64 %place, 1
  %slot = getelementptr inbounds i64, ptr %data, i64 %at
  ret ptr %slot
other:
  ret ptr null
}
define internal ptr @list_data(ptr %words) alwaysinline nounwind {
  %state = load i64, ptr %words
  %spilled = trunc i64 %state to i1
  %inline = getelementptr inbounds i8, ptr %words, i64 8
  %heap = load ptr, ptr %inline
  %data = select i1 %spilled, ptr %heap, ptr %inline
  ret ptr %data
}
define internal i64 @list_length(ptr %words) alwaysinline nounwind {
  %state = load i64, ptr %words
  %length = or i64 %state, 1
  ret i64 %length
}
define internal i64 @imre_seq_len_fast(ptr %sequence) alwaysinline nounwind {
  %field = getelementptr inbounds i8, ptr %sequence, i64 8
  %header = load i32, ptr %field, align 4
  %short = icmp ult i32 %header, -2
  br i1 %short, label %cached, label %large, !prof !1
cached:
  %size = zext i32 %header to i64
  %tagged = or i64 %size, 1
  ret i64 %tagged
large:
  %full = call i64 @imre_seq_len(ptr %sequence)
  ret i64 %full
}
define internal ptr @imre_seq_data_readonly_fast(ptr %sequence) alwaysinline nounwind {
  %words = getelementptr inbounds i8, ptr %sequence, i64 16
  %state = load i64, ptr %words
  %ordinary = icmp ugt i64 %state, 1
  br i1 %ordinary, label %direct, label %view, !prof !1
direct:
  %data = call ptr @list_data(ptr %words)
  ret ptr %data
view:
  %resolved = call ptr @imre_seq_data_readonly(ptr %sequence)
  ret ptr %resolved
}
define internal i64 @imre_seq_borrow_index_proven_fast(ptr %sequence, i64 %index) alwaysinline nounwind {
  %data = call ptr @imre_seq_data_readonly_fast(ptr %sequence)
  %available = icmp ne ptr %data, null
  br i1 %available, label %read, label %failed, !prof !1
failed:
  ret i64 0
read:
  %slot = getelementptr inbounds i64, ptr %data, i64 %index
  %word = load i64, ptr %slot
  ret i64 %word
}
