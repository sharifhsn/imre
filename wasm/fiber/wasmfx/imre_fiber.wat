;; imre_fiber, backend 1: WebAssembly stack switching (WasmFX proposal).
;;
;; A fiber is a continuation of $ct = cont (func (param i64) (result i64)).
;; The param is the value passed to `resume`; the first resume passes the
;; fiber's `arg` instead, so the body is just `imre_fiber_entry(v)`.
;; `suspend` performs $yield, which the innermost `resume` handles; so nested
;; fibers return to their own resumer, at any call depth.
;;
;; Fiber records live in this module's private memory (multi-memory):
;;   id*16 + 0: arg (i64)   +8: state (0 new, 1 running/suspended, 2 done)
;;   +12: next free id (free list, -1 terminated)
(module
  (type $ft (func (param i64) (result i64)))
  (type $ct (cont $ft))
  (import "imre_main" "imre_fiber_entry" (func $entry (param i64) (result i64)))

  (tag $yield (param i64) (result i64))

  (memory $fm 1)
  (table $conts 0 (ref null $ct))
  (global $next (mut i32) (i32.const 0))
  (global $free (mut i32) (i32.const -1))
  (elem declare func $body)

  (func $body (param $v i64) (result i64)
    (call $entry (local.get $v)))

  (func $alloc (result i32)
    (local $id i32)
    (if (i32.ge_s (global.get $free) (i32.const 0))
      (then
        (local.set $id (global.get $free))
        (global.set $free
          (i32.load $fm offset=12 (i32.shl (local.get $id) (i32.const 4))))
        (return (local.get $id))))
    (local.set $id (global.get $next))
    (global.set $next (i32.add (local.get $id) (i32.const 1)))
    ;; grow the record memory (4096 records per page) and the table
    (if (i32.ge_u (i32.shl (global.get $next) (i32.const 4))
                  (i32.shl (memory.size $fm) (i32.const 16)))
      (then (if (i32.eq (memory.grow $fm (i32.const 1)) (i32.const -1))
              (then unreachable))))
    (if (i32.ge_u (local.get $id) (table.size $conts))
      (then (if (i32.eq (table.grow $conts (ref.null $ct)
                          (i32.add (table.size $conts) (i32.const 64)))
                        (i32.const -1))
              (then unreachable))))
    (local.get $id))

  (func (export "new") (param $arg i64) (result i32)
    (local $id i32) (local $p i32)
    (local.set $id (call $alloc))
    (local.set $p (i32.shl (local.get $id) (i32.const 4)))
    (i64.store $fm (local.get $p) (local.get $arg))
    (i32.store $fm offset=8 (local.get $p) (i32.const 0))
    (table.set $conts (local.get $id) (cont.new $ct (ref.func $body)))
    (local.get $id))

  (func (export "resume") (param $id i32) (param $v i64) (result i64)
    (local $p i32) (local $k (ref null $ct))
    (local.set $p (i32.shl (local.get $id) (i32.const 4)))
    (if (i32.eqz (i32.load $fm offset=8 (local.get $p)))
      (then
        (local.set $v (i64.load $fm (local.get $p)))
        (i32.store $fm offset=8 (local.get $p) (i32.const 1))))
    (block $on_yield (result i64 (ref $ct))
      (resume $ct (on $yield $on_yield)
        (local.get $v) (table.get $conts (local.get $id)))
      ;; the entry returned
      (i32.store $fm offset=8 (local.get $p) (i32.const 2))
      (table.set $conts (local.get $id) (ref.null $ct))
      (return))
    (local.set $k)
    (table.set $conts (local.get $id) (local.get $k)))

  (func (export "done") (param $id i32) (result i32)
    (i32.eq (i32.load $fm offset=8 (i32.shl (local.get $id) (i32.const 4)))
            (i32.const 2)))

  (func (export "suspend") (param $v i64) (result i64)
    (suspend $yield (local.get $v)))

  (func (export "drop") (param $id i32)
    (local $p i32)
    (local.set $p (i32.shl (local.get $id) (i32.const 4)))
    (table.set $conts (local.get $id) (ref.null $ct))
    (i32.store $fm offset=8 (local.get $p) (i32.const 2))
    (i32.store $fm offset=12 (local.get $p) (global.get $free))
    (global.set $free (local.get $id)))
)
