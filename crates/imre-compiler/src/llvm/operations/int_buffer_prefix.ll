; Consume only iterations whose input interval fits a stable view of a
; list[int]. A zero stride denotes a step equal to the lowest set bit.
; All committed stores replace immediate words with immediate words.
; Return the first unexecuted index and the current addend (or subtotal).
; The caller always resumes the normal loop, including its interrupt poll.
define internal {i64, i64} @int_buffer_prefix(ptr %data, i64 %len, i64 %index, i64 %limit, i64 %operand, i64 %stride, i1 %back, i1 %closed, i1 %write) alwaysinline {
entry:
  %tags = and i64 %index, %limit
  %all = and i64 %tags, %operand
  %small = trunc i64 %all to i1
  %first = ashr i64 %index, 1
  %bound = ashr i64 %limit, 1
  %skip = select i1 %back, i64 1, i64 -1
  %adjust = select i1 %closed, i64 0, i64 %skip
  %last = add nsw i64 %bound, %adjust
  %lo = select i1 %back, i64 %last, i64 %first
  %hi = select i1 %back, i64 %first, i64 %last
  %lowbit = icmp eq i64 %stride, 0
  %minimum = zext i1 %lowbit to i64
  %lower = icmp sge i64 %lo, %minimum
  %upper = icmp ult i64 %hi, %len
  %ordered = icmp sle i64 %lo, %hi
  %fits = and i1 %lower, %upper
  %range = and i1 %fits, %ordered
  %ready = and i1 %range, %small
  br i1 %ready, label %loop, label %unchanged

loop:
  %i = phi i64 [ %first, %entry ], [ %next, %commit ]
  %sum = phi i64 [ %operand, %entry ], [ %updated, %commit ]
  %signal = load atomic i8, ptr @imre_signal_tripped monotonic, align 1
  %running = icmp eq i8 %signal, 0
  %at = getelementptr inbounds i64, ptr %data, i64 %i
  %word = load i64, ptr %at
  %tag = trunc i64 %word to i1
  %can = and i1 %tag, %running
  br i1 %can, label %compute, label %pause, !prof !1
compute:
  %delta = sub nsw i64 %sum, 1
  %pair = call {i64, i1} @llvm.sadd.with.overflow.i64(i64 %word, i64 %delta)
  %value = extractvalue {i64, i1} %pair, 0
  %overflow = extractvalue {i64, i1} %pair, 1
  br i1 %overflow, label %pause, label %ok, !prof !0
ok:
  br i1 %write, label %store, label %commit
store:
  store i64 %value, ptr %at
  br label %commit
commit:
  %updated = select i1 %write, i64 %operand, i64 %value
  %negative = sub nsw i64 0, %i
  %bit = and i64 %negative, %i
  %distance = select i1 %lowbit, i64 %bit, i64 %stride
  %down = sub nsw i64 0, %distance
  %step = select i1 %back, i64 %down, i64 %distance
  %next = add nsw i64 %i, %step
  %decreasing = icmp sge i64 %next, %last
  %increasing = icmp sle i64 %next, %last
  %more = select i1 %back, i1 %decreasing, i1 %increasing
  br i1 %more, label %loop, label %pack
pause:
  br label %pack
pack:
  %cursor = phi i64 [ %i, %pause ], [ %next, %commit ]
  %result = phi i64 [ %sum, %pause ], [ %updated, %commit ]
  %shift = shl nsw i64 %cursor, 1
  %tagged = or i64 %shift, 1
  %part = insertvalue {i64, i64} poison, i64 %tagged, 0
  %done = insertvalue {i64, i64} %part, i64 %result, 1
  ret {i64, i64} %done
unchanged:
  %keep = insertvalue {i64, i64} poison, i64 %index, 0
  %original = insertvalue {i64, i64} %keep, i64 %operand, 1
  ret {i64, i64} %original
}
