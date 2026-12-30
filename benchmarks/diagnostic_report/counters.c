/* Diagnostic links only. The uninstrumented timing binaries never include this file.
 * Counts calls made via the executable's linker-visible allocation references.
 * Shared library internals and inline or pooled allocations are not counted. */
#define _POSIX_C_SOURCE 200809L
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

void *__real_malloc(size_t);
void *__real_calloc(size_t, size_t);
void *__real_realloc(void *, size_t);
int __real_posix_memalign(void **, size_t, size_t);
void __real_free(void *);

static uint64_t allocations, bytes, frees, resizes, entries, active, forced;
static uint64_t active_ns, collector_allocations, collector_bytes;

void *__wrap_malloc(size_t size) {
    ++allocations;
    bytes += size;
    return __real_malloc(size);
}
void *__wrap_calloc(size_t count, size_t size) {
    ++allocations;
    bytes += count * size;
    return __real_calloc(count, size);
}
void *__wrap_realloc(void *pointer, size_t size) {
    ++allocations;
    ++resizes;
    bytes += size;
    return __real_realloc(pointer, size);
}
int __wrap_posix_memalign(void **dest, size_t alignment, size_t size) {
    ++allocations;
    bytes += size;
    return __real_posix_memalign(dest, alignment, size);
}
void __wrap_free(void *pointer) {
    if (pointer) ++frees;
    __real_free(pointer);
}

#ifdef COLLECT
void __real_imre_record_collect_cycles(bool force);
static uint64_t cpu_ns(void) {
    struct timespec stamp;
    if (clock_gettime(CLOCK_THREAD_CPUTIME_ID, &stamp)) abort();
    return (uint64_t)stamp.tv_sec * UINT64_C(1000000000) + stamp.tv_nsec;
}

void __wrap_imre_record_collect_cycles(bool force) {
    ++entries;
    forced += force;
    uint64_t count = allocations, requested = bytes;
    uint64_t start = cpu_ns();
    __real_imre_record_collect_cycles(force);
    if (allocations != count) {
        active_ns += cpu_ns() - start;
        ++active;
        collector_allocations += allocations - count;
        collector_bytes += bytes - requested;
    }
}
#endif

__attribute__((destructor))
static void report(void) {
    fprintf(stderr, "COUNTERS %" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64
                    " %" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64
                    " %" PRIu64 " %" PRIu64 "\n",
            allocations, bytes, frees, resizes, entries, active, forced,
            active_ns, collector_allocations, collector_bytes);
}
