;; imre_fiber, backend 2: binaryen Asyncify, for engines without stack switching.
;;
;; Fibers are asymmetric, so a fiber always runs nested inside its resumer:
;; `resume` calls `imre_fiber_entry` directly (first time) or rewinds it.
;; Only `suspend` is an Asyncify import: it unwinds the fiber's wasm frames
;; back to that call in `resume`, which stops the unwind and returns the
;; yielded value. A nested fiber's unwind stops at its own resumer's `resume`.
;;
;; The program is instrumented first:
;;   wasm-opt --asyncify --pass-arg=asyncify-imports@imre_fiber.suspend
;; and this module is then merged in with wasm-merge. Everything it needs
;; from the program (entry, memory, __stack_pointer, asyncify_*) is imported.
;;
;; A fiber id is the address of the region the caller passed to `new`:
;;   +0  arg (i64)         +8  state (0 new, 1 suspended, 2 running, 3 done)
;;   +12 saved sp (i32)    +16 input (i64)     +24 yielded (i64)
;;   +32 asyncify data {current: i32, end: i32}; save area from +40 up to
;;       base + size/4
;;   shadow stack: from base + size down to base + size/4
(module
  (import "imre_main" "imre_fiber_entry" (func $entry (param i64) (result i64)))
  (import "imre_main" "memory" (memory 0))
  (import "imre_main" "__stack_pointer" (global $sp (mut i32)))
  (import "imre_main" "asyncify_start_unwind" (func $start_unwind (param i32)))
  (import "imre_main" "asyncify_stop_unwind" (func $stop_unwind))
  (import "imre_main" "asyncify_start_rewind" (func $start_rewind (param i32)))
  (import "imre_main" "asyncify_stop_rewind" (func $stop_rewind))
  (import "imre_main" "asyncify_get_state" (func $get_state (result i32)))

  ;; the innermost running fiber, 0 on the root stack
  (global $current (mut i32) (i32.const 0))

  (func (export "new") (param $arg i64) (param $stack i64) (param $size i64) (result i32)
    (local $p i32) (local $n i32)
    (local.set $p (i32.wrap_i64 (local.get $stack)))
    (local.set $n (i32.wrap_i64 (local.get $size)))
    ;; this backend needs a region for the save area and the shadow stack
    (if (i32.or (i32.eqz (local.get $p)) (i32.lt_u (local.get $n) (i32.const 4096)))
      (then unreachable))
    (i64.store (local.get $p) (local.get $arg))
    (i32.store offset=8 (local.get $p) (i32.const 0))
    ;; the C ABI keeps the stack pointer 16-byte aligned
    (i32.store offset=12 (local.get $p)
      (i32.and (i32.add (local.get $p) (local.get $n)) (i32.const -16)))
    (i32.store offset=36 (local.get $p)
      (i32.add (local.get $p) (i32.shr_u (local.get $n) (i32.const 2))))
    (local.get $p))

  (func (export "resume") (param $p i32) (param $v i64) (result i64)
    (local $caller_sp i32) (local $outer i32) (local $result i64) (local $state i32)
    (local.set $state (i32.load offset=8 (local.get $p)))
    (if (i32.ge_u (local.get $state) (i32.const 2)) (then unreachable))
    (local.set $caller_sp (global.get $sp))
    (local.set $outer (global.get $current))
    (global.set $current (local.get $p))
    (i32.store offset=8 (local.get $p) (i32.const 2))
    (global.set $sp (i32.load offset=12 (local.get $p)))
    (if (local.get $state)
      (then
        (i64.store offset=16 (local.get $p) (local.get $v))
        (call $start_rewind (i32.add (local.get $p) (i32.const 32)))))
    ;; on a rewind the entry's own locals, including its arg, are restored
    (local.set $result (call $entry (i64.load (local.get $p))))
    (if (i32.eq (call $get_state) (i32.const 1))
      (then
        (call $stop_unwind)
        (i32.store offset=12 (local.get $p) (global.get $sp))
        (i32.store offset=8 (local.get $p) (i32.const 1))
        (local.set $result (i64.load offset=24 (local.get $p))))
      (else
        (i32.store offset=8 (local.get $p) (i32.const 3))))
    (global.set $sp (local.get $caller_sp))
    (global.set $current (local.get $outer))
    (local.get $result))

  (func (export "done") (param $p i32) (result i32)
    (i32.eq (i32.load offset=8 (local.get $p)) (i32.const 3)))

  (func (export "suspend") (param $v i64) (result i64)
    (local $p i32)
    (local.set $p (global.get $current))
    (if (i32.eqz (local.get $p)) (then unreachable))
    (if (i32.eq (call $get_state) (i32.const 2))
      (then
        ;; rewound back to this call: the resume's value is the result
        (call $stop_rewind)
        (return (i64.load offset=16 (local.get $p)))))
    (i64.store offset=24 (local.get $p) (local.get $v))
    (i32.store offset=32 (local.get $p) (i32.add (local.get $p) (i32.const 40)))
    (call $start_unwind (i32.add (local.get $p) (i32.const 32)))
    (i64.const 0))

  ;; the region belongs to the caller; nothing to free
  (func (export "drop") (param $p i32))
)
