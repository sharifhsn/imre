; These borrowed cells belong to the thread that runs the compiled program.
; There is just one codegen unit, no source workers and no extension entries.
; Keep Rust's counter and error flag authoritative, including runtime callbacks.
@active.depth = internal global ptr null
@active.limit = internal global ptr null
@active.pending = internal global ptr null

define internal void @active_start() alwaysinline {
entry:
  %depth = call ptr @imre_recursion_depth_cell()
  %limit = call ptr @imre_recursion_limit_cell()
  %pending = call ptr @imre_error_pending_cell()
  store ptr %depth, ptr @active.depth
  store ptr %limit, ptr @active.limit
  store ptr %pending, ptr @active.pending
  ret void
}

define internal i32 @active_error_pending() alwaysinline {
entry:
  %cell = load ptr, ptr @active.pending
  %flag = load i8, ptr %cell
  %pending = zext i8 %flag to i32
  ret i32 %pending
}

define internal i1 @active_recursion_available() alwaysinline {
entry:
  %counter = load ptr, ptr @active.depth
  %depth = load i32, ptr %counter
  %cell = load ptr, ptr @active.limit
  %limit = load atomic i32, ptr %cell monotonic, align 4
  %ok = icmp ult i32 %depth, %limit
  ret i1 %ok
}

; The caller has either proved a bounded entry or just checked the limit.
define internal void @active_recursion_charge() alwaysinline {
entry:
  %counter = load ptr, ptr @active.depth
  %depth = load i32, ptr %counter
  %next = add nuw i32 %depth, 1
  store i32 %next, ptr %counter
  ret void
}

define internal void @active_recursion_enter() alwaysinline {
entry:
  %ok = call i1 @active_recursion_available()
  br i1 %ok, label %enter, label %full, !prof !1
enter:
  call void @active_recursion_charge()
  ret void
full:
  ; The runtime counts rejected entries too. Normal cleanup releases them.
  call void @imre_recursion_enter()
  ret void
}

define internal void @active_recursion_leave() alwaysinline {
entry:
  %counter = load ptr, ptr @active.depth
  %depth = load i32, ptr %counter
  %previous = sub i32 %depth, 1
  store i32 %previous, ptr %counter
  ret void
}
