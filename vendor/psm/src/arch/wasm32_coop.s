#include "psm.h"

# wasm32-wasip3 with cooperative threads (wasi-sdk's experimental-coop-threads
# sysroot): wasm-ld --cooperative-threading keeps the stack pointer in a
# thread context slot and rejects objects that use the `__stack_pointer`
# global, so this is wasm32.s with the global replaced by the linker's
# accessor functions. Imre vendors psm for this file (vendor/README.md).
# The shipped wasm32_coop.o was generated with:
#
#    cpp src/arch/wasm32_coop.s | llvm-mc -o src/arch/wasm32_coop.o --arch=wasm32 -filetype=obj

.functype __wasm_get_stack_pointer () -> (i32)
.functype __wasm_set_stack_pointer (i32) -> ()

.globl rust_psm_stack_direction
.type rust_psm_stack_direction,@function
rust_psm_stack_direction:
.functype rust_psm_stack_direction () -> (i32)
    i32.const STACK_DIRECTION_DESCENDING
    end_function

.globl rust_psm_stack_pointer
.type rust_psm_stack_pointer,@function
rust_psm_stack_pointer:
.functype rust_psm_stack_pointer () -> (i32)
    call __wasm_get_stack_pointer
    end_function

.globl rust_psm_on_stack
.type rust_psm_on_stack,@function
rust_psm_on_stack:
.functype rust_psm_on_stack (i32, i32, i32, i32) -> ()
    # switch to the new stack, keeping the old stack pointer in local 3
    local.get 3
    call __wasm_get_stack_pointer
    local.set 3
    call __wasm_set_stack_pointer

    # Call our indirect function specified
    local.get 0
    local.get 1
    local.get 2
    call_indirect (i32, i32) -> ()

    # restore the stack pointer before returning
    local.get 3
    call __wasm_set_stack_pointer
    end_function

.globl rust_psm_replace_stack
.type rust_psm_replace_stack,@function
rust_psm_replace_stack:
.functype rust_psm_replace_stack (i32, i32, i32) -> ()
    local.get 2
    call __wasm_set_stack_pointer
    local.get 0
    local.get 1
    call_indirect (i32) -> ()
    unreachable
    end_function
