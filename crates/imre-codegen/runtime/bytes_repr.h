// repr(bytes) is ASCII. Neither UTF-8 decoding nor Unicode tables apply.
static inline text quote_bytes(text s) {
    char q=quote_mark(s);
    if (s.n>(INT64_MAX-3)/4) fail(&IM_OverflowError,"repr string too long");
    char *p=(char*)atomic_heap((size_t)s.n*4+3);
    word n=0;
    p[n++]='b';
    p[n++]=q;
    for (word i=0;i<s.n;i++) n=quote_octet(p,n,(unsigned char)s.p[i],q);
    p[n++]=q;
    return (text){p,n};
}
