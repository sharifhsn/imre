// Count and copy selected UTF-8 spans. Each pass visits at most the
// original byte length, regardless of stride or the number of result
// characters. The native allocation is exactly the output size.
static inline word select_chars(text s, section r, char *dst) {
    word pos = text_advance(s,0,r.first);
    word bytes = 0;
    for (word i = 0; i < r.count; ++i) {
        word after = pos;
        text part = text_next(s,&after);
        if (dst) memcpy(dst+bytes,part.p,(size_t)part.n);
        bytes += part.n;
        if (i+1 == r.count) break;
        if (r.stride > 0) {
            pos = text_advance(s,after,r.stride-1);
        } else {
            for (word n = r.stride; n < 0; ++n) {
                do { --pos; } while (continuation(s.p[pos]));
            }
        }
    }
    return bytes;
}
static inline text text_section(text s, word start, word stop, word step) {
    if (step == 1) return text_contiguous(s,start,stop);
    section r = section_of(text_len(s),start,stop,step);
    if (!r.count) return (text){"",0};
    if (r.count == 1) return text_at(s,r.first);
    word size = select_chars(s,r,NULL);
    char *dst = (char*)atomic_heap((size_t)size);
    select_chars(s,r,dst);
    return (text){dst,size};
}

static inline text bytes_section(text s, word start, word stop, word step) {
    if (step==1) return bytes_contiguous(s,start,stop);
    section r=section_of(s.n,start,stop,step);
    if (!r.count) return (text){"",0};
    if (r.count==1) return (text){s.p+r.first,1};
    char *dst=(char*)atomic_heap((size_t)r.count);
    for (word i=0; i<r.count; i++) dst[i]=s.p[section_offset(r,i)];
    return (text){dst,r.count};
}
