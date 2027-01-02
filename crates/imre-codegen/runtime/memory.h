// Minimal public libgc ABI. Scanned storage can contain pointers. Atomic
// regions are for proven pointer-free payloads and require initialization.
#ifdef __cplusplus
extern "C" {
#endif
extern void GC_init(void);
extern void *GC_malloc(size_t);
extern void *GC_malloc_atomic(size_t);
extern void *GC_realloc(void *,size_t);
extern void GC_free(void *);
#ifdef __cplusplus
}
#endif
static inline void *nonnull(void *p) {
    if (!p) fail(&IM_MemoryError,"native allocation failed");
    return p;
}
static inline void *heap(size_t n) { return nonnull(GC_malloc(n ? n : 1)); }
#ifdef IM_FRAME_RELEASE
static inline void retain_frame(im_error *error, void *owner, void (*close)(void *)) {
    struct im_release *r = (struct im_release *)heap(sizeof(*r));
    *r = (struct im_release){owner, close, error->frames};
    error->frames = r;
}
#endif
static inline void *atomic_heap(size_t n) { return nonnull(GC_malloc_atomic(n ? n : 1)); }
static inline void *resize(void *ptr, size_t n) { return nonnull(GC_realloc(ptr,n ? n : 1)); }
static inline size_t bytes_for(word n, size_t stride) {
    size_t size;
    if (n<0 || __builtin_mul_overflow((size_t)n,stride,&size) || size>PTRDIFF_MAX)
        fail(&IM_MemoryError,"native allocation size overflow");
    return size;
}
// A comprehension may filter every item or mutate its input. Avoid
// speculative, unbounded reservations even for an enormous range.
static inline word list_hint(bits n,size_t width) {
    bits cap=4096/width;
    return (word)(n<cap ? n : cap);
}
static inline word dense_hint(bits n,size_t width) {
    // The growth path retains the original failure behavior for a
    // count that cannot be represented by an addressable allocation.
    return n <= (bits)PTRDIFF_MAX/width ? (word)n : list_hint(n,width);
}
