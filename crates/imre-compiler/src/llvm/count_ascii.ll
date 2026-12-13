; The input stays rooted during this scan. Each selected UTF-8 byte is a
; complete character. Only non-overlapping blocks contribute to the count.
define internal i64 @count_ascii(ptr %text, ptr %table, ptr %match) alwaysinline {
entry:
  %end_slot = alloca ptr
  %start = call ptr @imre_str_bounds(ptr %text, ptr %end_slot)
  %end = load ptr, ptr %end_slot
  %start_addr = ptrtoint ptr %start to i64
  %end_addr = ptrtoint ptr %end to i64
  %length = sub i64 %end_addr, %start_addr
  %result = call i64 @count_ascii_bytes(ptr %start, i64 %length, ptr %table, ptr %match)
  ret i64 %result
}

define internal i64 @count_ascii_bytes(ptr %start, i64 %length, ptr %table, ptr %match) alwaysinline {
entry:
  %has_matcher = icmp ne ptr %match, null
  %whole = and i64 %length, -16
  %limit = select i1 %has_matcher, i64 %whole, i64 0
  br label %blocks
blocks:
  %offset = phi i64 [0, %entry], [%next, %block]
  %total = phi i64 [0, %entry], [%sum, %block]
  %full = icmp ult i64 %offset, %limit
  br i1 %full, label %block, label %tail
block:
  %current = getelementptr inbounds i8, ptr %start, i64 %offset
  %bytes = load <16 x i8>, ptr %current, align 1
  %hits = call i16 %match(<16 x i8> %bytes)
  %mask = zext i16 %hits to i64
  %count = call i64 @llvm.ctpop.i64(i64 %mask)
  %sum = add nuw i64 %total, %count
  %next = add nuw i64 %offset, 16
  br label %blocks
tail:
  %i = phi i64 [%offset, %blocks], [%after, %read]
  %n = phi i64 [%total, %blocks], [%added, %read]
  %more = icmp ult i64 %i, %length
  br i1 %more, label %read, label %done
read:
  %p = getelementptr inbounds i8, ptr %start, i64 %i
  %byte = load i8, ptr %p
  %index = zext i8 %byte to i64
  %slot = getelementptr inbounds i8, ptr %table, i64 %index
  %member = load i8, ptr %slot
  %hit = zext i8 %member to i64
  %added = add nuw i64 %n, %hit
  %after = add nuw i64 %i, 1
  br label %tail
done:
  %shift = shl i64 %n, 1
  %tagged = or i64 %shift, 1
  ret i64 %tagged
}
