; Sift through the prefix of an array-backed binary heap where both the
; keys and any companion words can move without ownership changes. Stop
; before a break, pending interrupt, or non-immediate value. The ordinary
; loop resumes at the returned (tagged) position, even on exhaustion.
define internal i64 @int_sift_prefix(ptr %keys, i64 %n, ptr %values, i64 %m, i64 %position, i64 %limit, i64 %threshold, i1 %maximum, i1 %paired) alwaysinline {
entry:
  %indices = and i64 %position, %limit
  %tags = and i64 %indices, %threshold
  %small = trunc i64 %tags to i1
  %first = ashr i64 %position, 1
  %bound = ashr i64 %limit, 1
  %inside = icmp ult i64 %first, %bound
  %fits = icmp ule i64 %bound, %n
  %long = icmp ule i64 %bound, %m
  %distinct = icmp ne ptr %keys, %values
  %independent = and i1 %long, %distinct
  %payload = select i1 %paired, i1 %independent, i1 true
  %valid = and i1 %small, %inside
  %views = and i1 %fits, %payload
  %ready = and i1 %valid, %views
  br i1 %ready, label %loop, label %unchanged
unchanged:
  ret i64 %position
loop:
  %i = phi i64 [ %first, %entry ], [ %child, %commit ]
  ; A view has at most isize::MAX / 8 words, so both children fit.
  %twice = shl nsw i64 %i, 1
  %left = or i64 %twice, 1
  %hasChild = icmp ult i64 %left, %bound
  %signal = load atomic i8, ptr @imre_signal_tripped monotonic, align 1
  %running = icmp eq i8 %signal, 0
  %proceed = and i1 %hasChild, %running
  br i1 %proceed, label %choose, label %pause
choose:
  %right = add nsw i64 %left, 1
  %both = icmp ult i64 %right, %bound
  %other = select i1 %both, i64 %right, i64 %left
  %lp = getelementptr inbounds i64, ptr %keys, i64 %left
  %rp = getelementptr inbounds i64, ptr %keys, i64 %other
  %a = load i64, ptr %lp
  %b = load i64, ptr %rp
  %greater = icmp sgt i64 %b, %a
  %less = icmp slt i64 %b, %a
  %prefer = select i1 %maximum, i1 %greater, i1 %less
  %child = select i1 %prefer, i64 %other, i64 %left
  %key = select i1 %prefer, i64 %b, i64 %a
  %dest = getelementptr inbounds i64, ptr %keys, i64 %i
  %previous = load i64, ptr %dest
  %pair = and i64 %a, %b
  %words = and i64 %pair, %previous
  %immediate = trunc i64 %words to i1
  %above = icmp sgt i64 %key, %threshold
  %below = icmp slt i64 %key, %threshold
  %move = select i1 %maximum, i1 %above, i1 %below
  %can = and i1 %immediate, %move
  br i1 %can, label %copy, label %pause
copy:
  br i1 %paired, label %check, label %commit
check:
  %from = getelementptr inbounds i64, ptr %values, i64 %child
  %to = getelementptr inbounds i64, ptr %values, i64 %i
  %item = load i64, ptr %from
  %old = load i64, ptr %to
  %items = and i64 %item, %old
  %plain = trunc i64 %items to i1
  br i1 %plain, label %store, label %pause, !prof !1
store:
  store i64 %item, ptr %to
  br label %commit
commit:
  store i64 %key, ptr %dest
  br label %loop
pause:
  %shifted = shl nsw i64 %i, 1
  %tagged = or i64 %shifted, 1
  ret i64 %tagged
}
