; Scan at most sixteen more links, counting every logical Python call.
; Raw keys have no tag. For a tagged heap integer use
; the ordinary frame, since different owners can still represent equal keys.
; A failed guard must enter the original frame with an untouched graph.
walk_start:
  %first_pair = and i64 %own_key, %next_key
  %first_small = trunc i64 %first_pair to i1
  %keys_known = or i1 RAW, %first_small
  br i1 %keys_known, label %walk_begin, label %full_frame, !prof !1
walk_begin:
  %depth_pointer = load ptr, ptr @active.depth
  %depth_now = load i32, ptr %depth_pointer
  %limit_pointer = load ptr, ptr @active.limit
  %limit_now = load atomic i32, ptr %limit_pointer monotonic, align 4
  %room = sub i32 %limit_now, %depth_now
  %permitted = icmp ult i32 %depth_now, %limit_now
  %headroom = select i1 %permitted, i32 %room, i32 0
  br label %walk
walk:
  %level = phi i32 [ 1, %walk_begin ], [ %next_level, %walk_again ]
  %current = phi ptr [ %edge, %walk_begin ], [ %following, %walk_again ]
  %incoming = phi ptr [ %edge_slot, %walk_begin ], [ %outgoing, %walk_again ]
  %current_key = phi i64 [ %next_key, %walk_begin ], [ %following_key, %walk_again ]
  %may_enter = icmp ult i32 %level, %headroom
  %flag_slot = getelementptr inbounds %CLASS, ptr %current, i32 0, i32 READY
  %flag_value = load i64, ptr %flag_slot
  %initialized = trunc i64 %flag_value to i1
  %can_visit = and i1 %may_enter, %initialized
  br i1 %can_visit, label %walk_read, label %full_frame, !prof !1
walk_read:
  %path_index = sub nuw i32 %level, 1
  %save = getelementptr inbounds [16 x ptr], ptr %path, i32 0, i32 %path_index
  store ptr %incoming, ptr %save
  %outgoing = getelementptr inbounds %CLASS, ptr %current, i32 0, i32 LINK
  %following = load ptr, ptr %outgoing
  %following_slot = getelementptr inbounds %CLASS, ptr %following, i32 0, i32 KEY
  %following_key = load i64, ptr %following_slot
  %equal = icmp eq i64 %current_key, %following_key
  br i1 %equal, label %walk_found, label %walk_unequal
walk_unequal:
  %simple = trunc i64 %following_key to i1
  %short = icmp ult i32 %level, 16
  %key_known = or i1 RAW, %simple
  %more = and i1 %key_known, %short
  br i1 %more, label %walk_again, label %full_frame, !prof !1
walk_again:
  %next_level = add nuw i32 %level, 1
  br label %walk
; Hold the result before replacing any edge. From the leaf back to the
; root, the next destination is still reachable from the argument. Each
; ready bit was set on the way in and remains true throughout the walk.
walk_found:
  call void @record_retain_shared(ptr %following)
  br i1 %arg1, label %unwind, label %walk_done
unwind:
  %remaining = phi i32 [ %level, %walk_found ], [ %parent, %unwind_next ]
  %parent = sub nuw i32 %remaining, 1
  %saved = getelementptr inbounds [16 x ptr], ptr %path, i32 0, i32 %parent
  %destination = load ptr, ptr %saved
  %old = load ptr, ptr %destination
  %already = icmp eq ptr %old, %following
  br i1 %already, label %unwind_next, label %replace
replace:
  call void @record_retain_shared(ptr %following)
  store ptr %following, ptr %destination
  call void @record_release_shared(ptr %old)
  br label %unwind_next
unwind_next:
  %complete = icmp eq i32 %parent, 0
  br i1 %complete, label %walk_done, label %unwind
walk_done:
  ret ptr %following
