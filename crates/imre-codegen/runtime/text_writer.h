// Append-only, unpublished UTF-8 bytes. Only completed spans escape.
// Neither element pointers nor borrowed slices refer into this buffer.
typedef struct { char *data; word used, capacity; } text_writer;
static inline void write_span(text_writer *w, text part) {
    if (!part.n) return;
    word end;
    if (__builtin_add_overflow(w->used,part.n,&end))
        fail(&IM_OverflowError,"representation is too long");
    if (end>w->capacity) {
        word next=w->capacity ? w->capacity : 32;
        if (next<end && next<=INT64_MAX/2) next*=2;
        if (next<end) next=end;
        w->data=(char*)(w->data ? resize(w->data,(size_t)next) : atomic_heap((size_t)next));
        w->capacity=next;
    }
    memcpy(w->data+w->used,part.p,(size_t)part.n);
    w->used=end;
}
