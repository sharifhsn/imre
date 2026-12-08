/* memory.atomic.wait32/notify for Rust code: core's intrinsics are unstable, Clang's builtins are not. */
#include <stdint.h>

int imre_futex_wait(uint32_t *address, uint32_t expected, int64_t timeout_ns) {
    return __builtin_wasm_memory_atomic_wait32((int32_t *)address, (int32_t)expected, timeout_ns);
}

uint32_t imre_futex_wake(uint32_t *address, uint32_t count) {
    return __builtin_wasm_memory_atomic_notify((int32_t *)address, count);
}
