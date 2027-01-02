// Input is validated UTF-8. Python's printable set excludes separators
// other than space, control characters and unassigned code points.
static bool printable_code(uint32_t cp) {
    if (cp<128) return cp>=32 && cp<127;
    size_t lo=0, hi=sizeof(nonprinting)/sizeof(nonprinting[0]);
    while (lo<hi) {
        size_t mid=lo+(hi-lo)/2;
        if (cp<nonprinting[mid][0]) hi=mid;
        else if (cp>nonprinting[mid][1]) lo=mid+1;
        else return false;
    }
    return true;
}
static uint32_t codepoint(text c) {
    const unsigned char *b=(const unsigned char *)c.p;
    if (c.n==1) return b[0];
    if (c.n<2 || c.n>4) fail("UnicodeError","invalid code point");
    uint32_t v=b[0] & (0x7fu>>c.n);
    for (word i=1;i<c.n;i++) v=(v<<6)|(b[i]&63u);
    return v;
}
static word escape_code(char *p, word used, uint32_t v) {
    p[used++]='\\';
    p[used++]=v<256 ? 'x' : v<65536 ? 'u' : 'U';
    int digits=v<256 ? 2 : v<65536 ? 4 : 8;
    while(digits) p[used++]="0123456789abcdef"[(v>>(4*--digits))&15];
    return used;
}
// A user __repr__ already produced the punctuation. ascii() escapes
// non-ASCII characters only, including inside an unquoted result.
static text ascii_repr(text s) {
    word pos=0;
    while (pos<s.n && (unsigned char)s.p[pos]<128) ++pos;
    if (pos==s.n) return s;
    if (s.n>INT64_MAX/4) fail("OverflowError","repr string too long");
    char *dst=atomic_heap((size_t)s.n*4);
    memcpy(dst,s.p,(size_t)pos);
    word used=pos;
    while(pos<s.n){
        text c=text_next(s,&pos);
        if(c.n==1) dst[used++]=*c.p;
        else used=escape_code(dst,used,codepoint(c));
    }
    return (text){dst,used};
}
static text quote_text(text s,bool ascii) {
    bool single=false, pair=false;
    for (word i=0; i<s.n; i++) {
        single|=s.p[i]=='\'';
        pair|=s.p[i]=='"';
    }
    char q=single && !pair ? '"' : '\'';
    if (s.n>(INT64_MAX-2)/4) fail("OverflowError","repr string too long");
    // The longest expansion per UTF-8 byte is \xNN for an ASCII byte.
    char *p=atomic_heap((size_t)s.n*4+2);
    word used=0;
    p[used++]=q;
    for (word i=0;i<s.n;) {
        text c=text_next(s,&i);
        uint32_t v=codepoint(c);
        if (v==(uint32_t)q || v=='\\' || v=='\t' || v=='\n' || v=='\r') {
            p[used++]='\\';
            p[used++]=v=='\t'?'t':v=='\n'?'n':v=='\r'?'r':(char)v;
        } else if ((ascii && v>=128) || !printable_code(v)) {
            used=escape_code(p,used,v);
        } else {
            memcpy(p+used,c.p,(size_t)c.n);
            used+=c.n;
        }
    }
    p[used++]=q;
    return (text){p,used};
}
