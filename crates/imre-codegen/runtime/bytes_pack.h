// Unpublished byte storage, live only during one constructor. Only
// variable-length sources require growth. No payload contains pointers.
static inline char checked_octet(word n) {
    if ((bits)n>255) fail(&IM_ValueError,"bytes must be in range(0, 256)");
    return (char)(unsigned char)n;
}
static inline text zero_bytes(word n) {
    if (n<0) fail(&IM_ValueError,"negative count");
    if (!n) return (text){"",0};
    // CPython 3.14 LP64 includes its 33-byte basicsize in this check.
    if (n>INT64_MAX-33) fail(&IM_OverflowError,"byte string is too large");
    char *p=(char*)atomic_heap((size_t)n);
    memset(p,0,(size_t)n);
    return (text){p,n};
}
typedef struct { char *p; word size, capacity; } byte_builder;
static inline void push_octet(byte_builder *b, char value) {
    if (b->size==b->capacity) {
        if (b->size>INT64_MAX/2) fail(&IM_MemoryError,"byte string too large");
        b->capacity=b->size ? b->size*2 : 16;
        b->p=(char*)(b->size ? resize(b->p,(size_t)b->capacity) : atomic_heap((size_t)b->capacity));
    }
    b->p[b->size++]=value;
}
