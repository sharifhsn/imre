// Structural operations on a typed list. The caller checks the size of
// its backing allocation and snapshots overlapping input before reserve.
static inline word replacement_length(word old, section r, word n) {
    if (r.stride != 1 && n != r.count) {
        char *detail=(char*)atomic_heap(160);
        snprintf(detail,160,
            "attempt to assign sequence of size %" PRId64 " to extended slice of size %" PRId64,
            n,r.count);
        fail(&IM_ValueError,detail);
    }
    word length;
    if (__builtin_add_overflow(old-r.count,n,&length))
        fail(&IM_MemoryError,"list is too large");
    return length;
}
static inline void replace_items(void *data, size_t width, word old,
        section r, const void *source, word n) {
    char *dst = (char*)data;
    const char *src = (const char*)source;
    if (r.stride == 1) {
        word tail = old - r.first - r.count;
        if (tail && n != r.count) {
            memmove(dst+(r.first+n)*width,dst+(r.first+r.count)*width,(size_t)tail*width);
        }
        if (n) memcpy(dst+r.first*width,src,n*width);
        if (n < r.count) memset(dst+(old-r.count+n)*width,0,(r.count-n)*width);
    } else {
        for (word i=0; i<n; ++i)
            memcpy(dst+section_offset(r,i)*width,src+i*width,width);
    }
}
static inline void delete_items(void *data, size_t width, word old, section r) {
    if (!r.count) return;
    if (r.stride < 0) {
        r.first = section_offset(r,r.count-1);
        r.stride = -r.stride;
    }
    if (r.stride == 1) {
        replace_items(data,width,old,r,NULL,0);
        return;
    }
    // Move each retained run once in increasing address order. Live
    // elements preserve identity. Clear the scanned tail after compaction.
    char *dst = (char*)data;
    for (word i=0; i<r.count; ++i) {
        word from = section_offset(r,i)+1;
        word stop = i+1 == r.count ? old : section_offset(r,i+1);
        if (from < stop)
            memmove(dst+(from-1-i)*width,dst+from*width,(stop-from)*width);
    }
    memset(dst+(old-r.count)*width,0,r.count*width);
}
