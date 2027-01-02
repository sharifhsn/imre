// Managed UTF-8 and raw buffers have an explicit length. No operation depends
// on NUL termination and none modifies an already published string.
static text join_text(size_t n,const text parts[]) {
    word total=0;
    for (size_t i=0;i<n;i++) {
        if (__builtin_add_overflow(total,parts[i].n,&total))
            fail(&IM_OverflowError,"joined string is too long");
    }
    if (!total) return (text){"",0};
    char *p=(char*)atomic_heap((size_t)total);
    size_t offset=0;
    for (size_t i=0;i<n;i++) {
        if (parts[i].n) memcpy(p+offset,parts[i].p,(size_t)parts[i].n);
        offset+=(size_t)parts[i].n;
    }
    return (text){p,total};
}
static text repeat_text(text s,word count,bool binary) {
    if (count<=0 || !s.n) return (text){"",0};
    if (count==1) return s;
    word total;
    if (__builtin_mul_overflow(s.n,count,&total))
        fail(&IM_OverflowError,binary ? "repeated bytes are too long" : "repeated string is too long");
    char *p=(char*)atomic_heap((size_t)total);
    memcpy(p,s.p,(size_t)s.n);
    for (word done=s.n;done<total;) {
        word copy=done<total-done ? done : total-done;
        memcpy(p+done,p,(size_t)copy);
        done+=copy;
    }
    return (text){p,total};
}
static text word_text(word x) {
    char *p=(char*)atomic_heap(21);
    int length=snprintf(p,21,"%" PRId64,x);
    return (text){p,length};
}
static text float_text(double x) {
    char *p=(char*)atomic_heap(64);
    float_digits(x,p);
    return (text){p,(word)strlen(p)};
}

#ifdef IM_COMPLEX
static inline text complex_text(im_complex z) {
    char *buf=(char*)atomic_heap(136);
    int n=cx_format(buf,z);
    return (text){buf,n};
}
#endif
