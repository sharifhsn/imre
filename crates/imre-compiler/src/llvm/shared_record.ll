; A record payload starts two words after Header.references (records.rs).
; Only native class instances reach these helpers. At count two an ordinary
; class has no special handling for a function's self-reference. Leave last
; owners, malformed counts and overflow to the runtime, including weak anchors
; and removal from the cycle registry.
define internal void @record_retain_shared(ptr %value) alwaysinline {
entry:
  %absent = icmp eq ptr %value, null
  br i1 %absent, label %done, label %present
present:
  %slot = getelementptr i64, ptr %value, i64 -2
  %count = load i64, ptr %slot, align 8
  %ok = icmp ne i64 %count, -1
  br i1 %ok, label %fast, label %overflow, !prof !1
fast:
  %next = add nuw i64 %count, 1
  store i64 %next, ptr %slot, align 8
  br label %done
overflow:
  call void @imre_record_retain(ptr %value)
  br label %done
done:
  ret void
}

define internal void @record_release_shared(ptr %value) alwaysinline {
entry:
  %absent = icmp eq ptr %value, null
  br i1 %absent, label %done, label %present
present:
  %slot = getelementptr i64, ptr %value, i64 -2
  %count = load i64, ptr %slot, align 8
  %alive = icmp ugt i64 %count, 1
  br i1 %alive, label %fast, label %last, !prof !1
fast:
  %next = sub nuw i64 %count, 1
  store i64 %next, ptr %slot, align 8
  br label %done
last:
  call void @imre_record_release(ptr %value)
  br label %done
done:
  ret void
}
