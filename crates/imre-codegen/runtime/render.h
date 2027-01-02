// Inputs are parsed and checked in the compiler. Each field sees an
// already-evaluated native value. Width and precision count code points.
typedef struct {
    word width, precision;
    bool alternate, zero, left, plus, blank;
} im_field;

static text im_render_text(text s, im_field f) {
    if (!f.width && f.precision<0) return s;
    word units=0, end=0;
    while (end<s.n && (f.precision<0 || units<f.precision)) {
        text_next(s,&end);
        units++;
    }
    if (units>=f.width) return (text){s.p,end};
    word pad=f.width-units, size;
    if (__builtin_add_overflow(end,pad,&size))
        fail(&IM_OverflowError,"formatted string is too long");
    char *p=(char*)atomic_heap((size_t)size);
    memset(p+(f.left?end:0),' ',(size_t)pad);
    if (end) memcpy(p+(f.left?0:pad),s.p,(size_t)end);
    return (text){p,size};
}

static text im_render_char(text s,im_field f) {
    word n=text_len(s);
    if (n!=1) {
        char *msg=(char*)atomic_heap(128);
        snprintf(msg,128,"%%c requires an int or a unicode character, not a string of length %" PRId64,n);
        fail(&IM_TypeError,msg);
    }
    f.precision=-1;
    return im_render_text(s,f);
}

static text im_codepoint(word c) {
    if ((bits)c>0x10ffffu) fail(&IM_OverflowError,"%c arg not in range(0x110000)");
    // A one-byte code point can borrow a byte from the static alphabet.
    if (c<128) {
        static const unsigned char ascii[128]={0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127};
        return (text){(const char*)ascii+c,1};
    }
    word n=c<2048 ? 2 : c<65536 ? 3 : 4;
    unsigned char *p=(unsigned char*)atomic_heap((size_t)n);
    for (word i=n-1;i>0;i--) {
        p[i]=(unsigned char)(0x80u|(c&63));
        c>>=6;
    }
    p[0]=(unsigned char)((n==2?0xc0u:n==3?0xe0u:0xf0u)|c);
    return (text){(const char*)p,n};
}

static text im_render_digits(const char *digits, word n, bool negative, char code, im_field f) {
    char sign=negative ? '-' : f.plus ? '+' : f.blank ? ' ' : 0;
    bool prefix=f.alternate && (code=='x' || code=='X' || code=='o');
    word zeros=f.precision>n ? f.precision-n:0;
    word count=n+zeros+(sign!=0)+2*prefix;
    word size=count>f.width ? count:f.width;
    word pad=size-count;
    char *data=(char*)atomic_heap((size_t)size), *p=data;
    if (f.zero && !f.left) { zeros+=pad; pad=0; }
    if (!f.left) {memset(p,' ',(size_t)pad);p+=pad;}
    if (sign) *p++=sign;
    if (prefix) {*p++='0';*p++=code;}
    memset(p,'0',(size_t)zeros);p+=zeros;
    memcpy(p,digits,(size_t)n);
    if (f.left) memset(p+n,' ',(size_t)pad);
    return (text){data,size};
}

static text im_render_word(word x,char code,im_field f) {
    char buffer[24],*end=buffer+sizeof(buffer),*p=end;
    bits magnitude=x<0 ? (bits)0-(bits)x:(bits)x;
    const char *digits=code=='X'?"0123456789ABCDEF":"0123456789abcdef";
    unsigned base=(code=='x'||code=='X')?16u:code=='o'?8u:10u;
    do { *--p=digits[magnitude%base];magnitude/=base; } while (magnitude);
    return im_render_digits(p,end-p,x<0,code,f);
}
#ifdef IM_WIDE
static text im_render_integer(integer x,char code,im_field f) {
    if (!x.z) return im_render_word(x.w,code,f);
    int base=code=='X'?-16:code=='x'?16:code=='o'?8:10;
    const char *p=mpz_get_str(NULL,base,x.z);
    bool negative=*p=='-';
    p+=negative;
    return im_render_digits(p,(word)strlen(p),negative,code,f);
}
#endif
static text im_render_integral_double(double x,char code,im_field f) {
    finite_integer(x);
    double integral=trunc(x);
    char buffer[320];
    int n=snprintf(buffer,sizeof(buffer),"%.0f",fabs(integral));
    if (n<0 || (size_t)n>=sizeof(buffer)) fail(&IM_OverflowError,"integer conversion failed");
    return im_render_digits(buffer,n,integral<0.0,code,f);
}
static text im_render_float(double x,const char *pattern,char code,im_field f) {
    // snprintf ignores zero padding on infinities and NaNs. Python
    // applies the usual sign and padding rules and discards NaN's sign.
    if (!isfinite(x)) {
        bool upper=code=='E'||code=='F'||code=='G';
        const char *s=isnan(x)?(upper?"NAN":"nan"):(upper?"INF":"inf");
        f.precision=-1;
        return im_render_digits(s,3,x<0.0,code,f);
    }
    int n=snprintf(NULL,0,pattern,x);
    if (n<0) fail(&IM_OverflowError,"formatted float is too long");
    char *p=(char*)atomic_heap((size_t)n+1);
    snprintf(p,(size_t)n+1,pattern,x);
    return (text){p,n};
}
