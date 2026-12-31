/* Separate lifecycle diagnostic, never linked into a timing binary.
 * Mirror the immutable repr(C) descriptor prefixes in objects/records.rs.
 * The weak dictionary is purely an observer. Do not add any strong owners.
 * Single-threaded, as is this program's entire record graph. */
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

struct semantics {
    uint32_t kind, flags;
};

struct descriptor {
    uintptr_t length;
    const uint32_t *kinds;
    const struct semantics *semantics;
};

extern void *__real_imre_record_try_new(const struct descriptor *);
extern void *__real_imre_record_try_new_sized(const struct descriptor *, uintptr_t);
extern void __real_imre_record_collect_cycles(bool);
extern const void *imre_weak_dict_new(void);
extern void imre_weak_dict_set(const void *, const void *, uintptr_t, uint32_t);
extern uintptr_t imre_weak_dict_len(const void *);
extern void imre_object_release(const void *);

static const void *keys;
static size_t created, peak, periodic_drops, effective;

static size_t live(void) {
    if (!keys) return 0;
    /* These bounded lengths fit the runtime's tagged nonnegative Int. */
    uintptr_t n = imre_weak_dict_len(keys);
    if (!(n & 1)) abort();
    return n >> 1;
}

static void *watch(void *record, const struct descriptor *layout) {
    if (record && layout->semantics && layout->semantics->kind == 0
        && (layout->semantics->flags & (1u << 13))) {
        if (!keys) keys = imre_weak_dict_new();
        if (!keys) abort();
        /* Word kind 1 is an unboxed bool. The value never owns the key. */
        imre_weak_dict_set(keys, record, 1, 1);
        ++created;
        size_t n = live();
        if (n > peak) peak = n;
    }
    return record;
}

void *__wrap_imre_record_try_new(const struct descriptor *layout) {
    return watch(__real_imre_record_try_new(layout), layout);
}

void *__wrap_imre_record_try_new_sized(const struct descriptor *layout, uintptr_t size) {
    return watch(__real_imre_record_try_new_sized(layout, size), layout);
}

void __wrap_imre_record_collect_cycles(bool force) {
    size_t before = live();
    __real_imre_record_collect_cycles(force);
    size_t after = live();
    if (after > before) abort();
    if (force) {
        if (!keys) abort();
        fprintf(stderr, "WEAK %zu %zu %zu %zu %zu %zu\n",
                created, peak, effective, periodic_drops, before, after);
        imre_object_release(keys);
        keys = NULL;
    } else if (after < before) {
        ++effective;
        periodic_drops += before - after;
    }
}
