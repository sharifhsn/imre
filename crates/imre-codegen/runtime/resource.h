// Native resources have one traced token. The external payload contains
// no pointers back into the GC heap. Derived handles hold the token itself.
#ifdef __cplusplus
extern "C" {
#endif
typedef void (*im_finalizer)(void *,void *);
extern void GC_register_finalizer_no_order(void *,im_finalizer,void *,im_finalizer *,void **);
extern void *GC_call_with_alloc_lock(void *(*)(void *),void *);
// Some libgc builds hide the optional statistics hook.
extern void GC_incr_bytes_allocd(size_t) __attribute__((weak));
#ifdef __cplusplus
}
#endif
typedef struct { void *payload; } im_resource;

static void *im_account(void *bytes) {
    GC_incr_bytes_allocd(*(const size_t *)bytes);
    return NULL;
}
static inline void im_hold(im_resource *resource) {
    // The same lifetime barrier as GC_reachable_here on the Clang target.
    __asm__ __volatile__ ("" : : "r"(resource) : "memory");
}
static inline void im_adopt(im_resource *token,void *payload,size_t bytes,im_finalizer release) {
    token->payload=payload;
    GC_register_finalizer_no_order(token,release,NULL,NULL,NULL);
    if (bytes && GC_incr_bytes_allocd)
        GC_call_with_alloc_lock(im_account,&bytes);
    im_hold(token);
}
