// Target-independent parts of the native ABI. All input expressions have
// already been evaluated into SSA temporaries by the caller.
#include <stdint.h>
#include <stdbool.h>
#include <stdlib.h>
#include <stdio.h>
#include <inttypes.h>
#include <limits.h>
#include <string.h>
#include <math.h>
#include <time.h>
#include <errno.h>
#include <float.h>
_Static_assert(CHAR_BIT == 8 && sizeof(long) == 8 && sizeof(double) == 8 &&
               DBL_MANT_DIG == 53 && DBL_MAX_EXP == 1024, "requires LP64 with binary64");
typedef int64_t word;
typedef uint64_t bits;
typedef struct { const char *p; word n; } text;
static int im_argc;
static char **im_argv;

// Only translation units with live catch regions use the unwind ABI.
// A detail is a length-bearing text span. Never capture a scratch array.
typedef struct {
    const im_error_class *kind;
    text detail;
    bits identity;
#ifdef IM_FRAME_RELEASE
    struct im_release *frames;
#endif
#ifdef IM_CAPTURE_STOP
    struct im_stop *payload;
#endif
} im_error;
// Exceptional unwinding can leave a private generator alive through a
// traceback. Copies share a release record. Re-raising extends its lifetime.
#ifdef IM_FRAME_RELEASE
struct im_release {
    void *owner;
    void (*close)(void *);
    struct im_release *next;
};
static inline void end_handler(im_error error) {
    for (struct im_release *r = error.frames; r; r = r->next) {
        void *owner = r->owner;
        r->owner = NULL;
        if (owner) r->close(owner);
    }
}
#else
#define end_handler(error) ((void)0)
#endif
static inline text im_error_text(const char *s) {return (text){s,(word)strlen(s)};}
static inline im_error make_error(const im_error_class *kind,text detail) {
    static bits serial;
    im_error e={0};
    e.kind=kind;
    e.detail=detail;
    e.identity=++serial;
    return e;
}
static __attribute__((cold)) void report_error(im_error error) {
    fputs(error.kind->name,stderr);
    if (error.detail.n) {
        fputs(": ",stderr);
        fwrite(error.detail.p,1,(size_t)error.detail.n,stderr);
    }
    fputc('\n',stderr);
}
static _Noreturn __attribute__((cold)) void uncaught(im_error error) {
    report_error(error);
    exit(1);
}
static _Noreturn __attribute__((cold)) void raise_error(im_error error) {
#ifdef IM_HANDLERS
    throw error;
#else
    uncaught(error);
#endif
}
static _Noreturn __attribute__((cold)) void fail(const im_error_class *kind, const char *detail) {
#ifdef IM_HANDLERS
    raise_error(make_error(kind,(text){detail,(word)strlen(detail)}));
#else
    fprintf(stderr, "%s: %s\n", kind->name, detail);
    exit(1);
#endif
}

static inline word signed_bits(bits u) {
    word result;
    memcpy(&result, &u, sizeof(result));
    return result;
}
// A fieldless object has no addressable storage in the source language.
// Allocate a distinct identity only in code using this constructor.
static inline word fresh_object(void) {
    static bits serial;
    if (serial==UINT64_MAX) fail(&IM_MemoryError,"object identity space exhausted");
    return signed_bits(++serial);
}
static inline word add64(word a, word b) { return signed_bits((bits)a + (bits)b); }
static inline word sub64(word a, word b) { return signed_bits((bits)a - (bits)b); }
static inline word mul64(word a, word b) { return signed_bits((bits)a * (bits)b); }
static inline word neg64(word a) { return signed_bits(0 - (bits)a); }
static inline word abs64(word a) { return a < 0 ? neg64(a) : a; }

// The mathematical difference and the magnitude of a negative step
// can each exceed INT64_MAX. An inclusive last index avoids wrapping
// distance + stride - 1. range() has already rejected a zero step.
static inline bits range_count(word start,word stop,word step) {
    if (!step) fail(&IM_ValueError,"range() arg 3 must not be zero");
    if (step>0 ? start>=stop : start<=stop) return 0;
    bits distance=step>0 ? (bits)stop-(bits)start : (bits)start-(bits)stop;
    bits stride=step>0 ? (bits)step : 0-(bits)step;
    return (distance-1)/stride+1;
}
// CPython's visible cursor class depends on the conservative one-past
// bound at creation. Advancing the cursor must never change this decision.
static inline bool short_range(word start,word stop,word step) {
    bits n=range_count(start,stop,step);
    if (!n) return true;
    if (n>INT64_MAX) return false;
    return step>0 ? stop<=INT64_MAX-(step-1) : stop>=INT64_MIN+(-1-step);
}
static inline bool ascii_text(text s) {
    for (word i=0;i<s.n;i++) if ((unsigned char)s.p[i]>=128) return false;
    return true;
}
static inline word range_length(word start, word stop, word step) {
    bits n=range_count(start,stop,step);
    if (n>INT64_MAX) fail(&IM_OverflowError,"Python int too large to convert to C ssize_t");
    return (word)n;
}

static inline word floor64(word a, word b) {
    if (!b) fail(&IM_ZeroDivisionError, "division by zero");
    if (b == -1) return neg64(a);
    word q = a / b;
    word r = a % b;
    return q - (r && ((r < 0) != (b < 0)));
}
static inline word rem64(word a, word b) {
    if (!b) fail(&IM_ZeroDivisionError, "division by zero");
    if (b == -1) return 0;
    word r = a % b;
    return r && ((r < 0) != (b < 0)) ? r + b : r;
}
static inline word shl64(word x, word shift) {
    if (shift < 0) fail(&IM_ValueError, "negative shift count");
    return shift >= 64 ? 0 : signed_bits((bits)x << shift);
}
static inline word shr64(word x, word shift) {
    if (shift < 0) fail(&IM_ValueError, "negative shift count");
    if (shift >= 64) return x < 0 ? -1 : 0;
    bits mask = x < 0 ? UINT64_MAX : 0;
    return signed_bits((((bits)x ^ mask) >> shift) ^ mask);
}
static inline word pow64(word x, word n) {
    if (n < 0) fail(&IM_ValueError, "negative exponent in integer operation");
    word result = 1;
    while (n) {
        if (n & 1) result = mul64(result, x);
        n >>= 1;
        if (n) x = mul64(x, x);
    }
    return result;
}

static inline double true_div(double x, double y) {
    if (y == 0.0) fail(&IM_ZeroDivisionError, "division by zero");
    return x / y;
}
// On the supported binary64 libm target a pole at either signed zero
// returns infinity. Infinite exponents have a separate rule, including
// 0.0 ** -inf == inf. Do not read errno (the compiler does not preserve it).
static __attribute__((cold,noinline)) double power_nonfinite(double x, double y, double z) {
    if (!isfinite(x) || !isfinite(y)) return z;
    if (x == 0 && y < 0) fail(&IM_ZeroDivisionError,"zero to a negative power");
    if (isnan(z)) fail(&IM_ValueError,"complex result unavailable");
    fail(&IM_OverflowError,"(34, 'Numerical result out of range')");
}
static inline double power_double(double x, double y) {
    double z = pow(x,y);
    if (__builtin_expect(!isfinite(z),0)) return power_nonfinite(x,y,z);
    return z;
}
static inline void finite_integer(double d) {
    if (isnan(d)) fail(&IM_ValueError,"cannot convert float NaN to integer");
    if (isinf(d)) fail(&IM_OverflowError,"cannot convert float infinity to integer");
}
// Compute the low word of trunc(d) from binary64. No floating to integer
// conversion is performed outside its representable domain.
static inline word trunc64(double d) {
    finite_integer(d);
    if (-0x1p63 <= d && d < 0x1p63) return (word)d;
    bits u;
    memcpy(&u,&d,sizeof(u));
    unsigned exponent = (unsigned)((u >> 52) & 2047) - 1023;
    if (exponent >= 116) return 0;
    bits significand = (u & ((UINT64_C(1) << 52)-1)) | (UINT64_C(1) << 52);
    bits magnitude = significand << (exponent - 52);
    return signed_bits((u >> 63) ? 0 - magnitude : magnitude);
}
static inline word hash64(word x) {
    bits m = (x < 0 ? 0 - (bits)x : (bits)x) % ((UINT64_C(1)<<61)-1);
    word h = x < 0 ? -(word)m : (word)m;
    return h == -1 ? -2 : h;
}
static inline word checked_index(word i, word n) {
    if (i < 0) i += n;
    if ((bits)i >= (bits)n) fail(&IM_IndexError,"list index out of range");
    return i;
}
static inline text argument(word i) {
    const char *s = im_argv[checked_index(i,im_argc)];
    return (text){s, (word)strlen(s)};
}
static inline double clock_seconds(clockid_t source) {
    struct timespec t;
    if (clock_gettime(source, &t)) fail(&IM_OSError,"clock_gettime");
    return (double)t.tv_sec + (double)t.tv_nsec * 1e-9;
}
static inline void print_text(text s) {
    if (s.n) fwrite(s.p, 1, (size_t)s.n, stdout);
}
static inline void print_word(word n) { printf("%" PRId64,n); }
static inline void float_digits(double x,char buf[64]) {
    if (isnan(x)) { strcpy(buf,"nan"); return; }
    if (!isfinite(x)) { strcpy(buf,x < 0 ? "-inf" : "inf"); return; }
    // The first precision which round-trips gives the significant digits.
    int digits = 1;
    for (; digits <= 17; ++digits) {
        snprintf(buf, 64, "%.*e", digits-1, x);
        if (strtod(buf,NULL)==x) break;
    }
    int exponent = atoi(strchr(buf,'e')+1);
    if (exponent >= -4 && exponent < 16) {
        int fractional = digits - 1 - exponent;
        snprintf(buf,64,"%.*f",fractional > 0 ? fractional : 1,x);
    }
}
static inline void print_float(double x) {
    char buf[64];
    float_digits(x,buf);
    fputs(buf,stdout);
}

// Exact integer division with a single rounding. Before scaling, the ratio
// has exponent -63..63. Its scaled numerator fits in 117 unsigned bits.
static inline double ratio64(word x, word y) {
    if (!y) fail(&IM_ZeroDivisionError,"division by zero");
    bits a=x<0 ? 0-(bits)x : (bits)x, b=y<0 ? 0-(bits)y : (bits)y;
    if (!a || ((a|b) < (UINT64_C(1)<<53))) return (double)x/(double)y;
    __uint128_t u=a, v=b;
    int e=__builtin_clzll(b)-__builtin_clzll(a);
    if (e>=0 ? u < (v<<e) : (u<<-e) < v) e--;
    int k=e-52;
    if (k>=0) v<<=k; else u<<=-k;
    bits q=(bits)(u/v);
    __uint128_t twice=2*(u%v);
    if (twice>v || (twice==v && (q&1))) ++q;
    double result=ldexp((double)q,k);
    return (x<0)!=(y<0) ? -result : result;
}

typedef struct { word low; bool overflow; } decimal;
static inline word escape_code(char *p, word used, uint32_t v) {
    p[used++]='\\';
    p[used++]=v<256 ? 'x' : v<65536 ? 'u' : 'U';
    int digits=v<256 ? 2 : v<65536 ? 4 : 8;
    while(digits) p[used++]="0123456789abcdef"[(v>>(4*--digits))&15];
    return used;
}
static inline char quote_mark(text s) {
    bool single=false, pair=false;
    for (word i=0; i<s.n; i++) {
        single|=s.p[i]=='\'';
        pair|=s.p[i]=='"';
    }
    return single && !pair ? '"' : '\'';
}
static inline bool escape_short(uint32_t v, char q) {
    return v==(uint32_t)q || v=='\\' || v=='\t' || v=='\n' || v=='\r';
}
static inline char escaped(uint32_t v) {
    return v=='\t'?'t':v=='\n'?'n':v=='\r'?'r':(char)v;
}
static inline word quote_octet(char *p, word n, unsigned char v, char q) {
    if (escape_short(v,q)) {
        p[n++]='\\';
        p[n++]=escaped(v);
    } else if (v<32 || v>=127) {
        return escape_code(p,n,v);
    } else {
        p[n++]=(char)v;
    }
    return n;
}
#if defined(IM_HANDLERS) && defined(IM_MANAGED)
static inline void *atomic_heap(size_t n);
#endif

#if !defined(IM_HANDLERS) || defined(IM_MANAGED)
// A failing binding reports the count before dispatching any destination
// stores. CPython 3.14 reports the excess count only for known sequences.
static inline void check_unpack(word n,word expected,bool known) {
    if (n==expected) return;
#ifdef IM_HANDLERS
    char *msg=(char*)atomic_heap(128);
#else
    char msg[128];
#endif
    if (n>expected && !known)
        snprintf(msg,128,"too many values to unpack (expected %" PRId64 ")",expected);
    else
        snprintf(msg,128,"%s values to unpack (expected %" PRId64 ", got %" PRId64 ")",
                 n<expected?"not enough":"too many",expected,n);
    fail(&IM_ValueError,msg);
}
#endif

static _Noreturn void invalid_literal(text s, bool binary, const char *prefix) {
#ifdef IM_CAUGHT_LITERALS
    if(s.n>(INT64_MAX-64)/4) fail(&IM_MemoryError,"numeric literal too large");
    char *p=(char*)atomic_heap((size_t)s.n*4+64);
    word n=(word)strlen(prefix);
    memcpy(p,prefix,(size_t)n);
    if(binary) p[n++]='b';
    char q=quote_mark(s);
    p[n++]=q;
    for(word i=0;i<s.n;i++){
        unsigned char c=(unsigned char)s.p[i];
        if(!binary && c>=128) p[n++]=(char)c;
        else n=quote_octet(p,n,c,q);
    }
    p[n++]=q;
    raise_error(make_error(&IM_ValueError,(text){p,n}));
#else
    fprintf(stderr,"ValueError: %s",prefix);
    if (binary) {
        char q=quote_mark(s);
        fputc('b',stderr);
        fputc(q,stderr);
        for (word i=0;i<s.n;i++) {
            char bytes[4];
            word n=quote_octet(bytes,0,(unsigned char)s.p[i],q);
            fwrite(bytes,1,(size_t)n,stderr);
        }
        fputc(q,stderr);
    } else {
        fputc('\'',stderr);
        fwrite(s.p,1,(size_t)s.n,stderr);
        fputc('\'',stderr);
    }
    fputc('\n',stderr);
    exit(1);
#endif
}
static _Noreturn void invalid_int(text s, bool binary) {
    invalid_literal(s,binary,"invalid literal for int() with base 10: ");
}
static inline bool ascii_space(char c) { return c==' ' || ('\t'<=c && c<='\r'); }
static inline decimal parse_decimal(text s, bool binary) {
    word i=0, end=s.n;
    while (i<end && ascii_space(s.p[i])) ++i;
    while (i<end && ascii_space(s.p[end-1])) --end;
    bool negative=i<end && s.p[i]=='-';
    if (negative || (i<end && s.p[i]=='+')) ++i;
    bits n=0, limit=(bits)INT64_MAX+negative;
    bool digit=false, overflow=false;
    for (;i<end;++i) {
        char c=s.p[i];
        if (c=='_' && digit) { digit=false; continue; }
        if (c<'0' || c>'9') invalid_int(s,binary);
        digit=true;
        unsigned d=(unsigned)(c-'0');
        overflow |= n > limit/10 || (n==limit/10 && d > limit%10);
        n=n*10+d;
    }
    if (!digit) invalid_int(s,binary);
    return (decimal){signed_bits(negative ? 0-n : n),overflow};
}

static inline double from_bits(bits u) {
    double x;
    memcpy(&x,&u,sizeof(x));
    return x;
}
// The caller handles NaNs separately. Comparing the integer first keeps
// the exact ordering of neighbors beyond the binary64 mantissa.
static inline int word_float_cmp(word x, double y) {
    if (isnan(y)) return 0;
    if (y>=0x1p63) return -1;
    if (y< -0x1p63) return 1;
    word n=(word)y;
    if (x!=n) return x>n ? 1 : -1;
    return ((double)n>y)-((double)n<y);
}
static inline double float_divmod(double a,double b,bool quotient) {
    if (!b) fail(&IM_ZeroDivisionError,"division by zero");
    double r=fmod(a,b), d=(a-r)/b;
    if (r) {
        if ((b<0)!=(r<0)) {r+=b;d-=1;}
    } else r=copysign(0.,b);
    if (!quotient) return r;
    if (!d) return copysign(0.,a/b);
    double n=floor(d);
    return d-n>0.5 ? n+1 : n;
}
// Internal table placement only. Python's observable hash is separate.
// Equality uses the same byte slice, including any embedded NULs.
static inline bits text_hash(text s) {
    bits h=UINT64_C(14695981039346656037);
    for (word i=0;i<s.n;i++) h=(h^(unsigned char)s.p[i])*UINT64_C(1099511628211);
    return h;
}
static inline int text_cmp(text a,text b) {
    word n=a.n<b.n ? a.n : b.n;
    int cmp=n ? memcmp(a.p,b.p,(size_t)n) : 0;
    return cmp ? cmp : (a.n>b.n)-(a.n<b.n);
}
static inline word text_len(text x) {
    word n=0;
    for (word i=0;i<x.n;i++) n+=((unsigned char)x.p[i]&0xc0)!=0x80;
    return n;
}

// Text stores UTF-8 bytes, including embedded zeroes. Return a borrowed
// slice at a code point boundary. Advancing an iterator keeps a byte
// offset, so a complete traversal takes linear time.
static inline bool continuation(char c) {
    return ((unsigned char)c & 0xc0) == 0x80;
}
static inline text text_next(text s, word *offset) {
    word first = *offset;
    if (first >= s.n) fail(&IM_IndexError,"string index out of range");
    word end = first + 1;
    while (end < s.n && continuation(s.p[end])) end++;
    *offset = end;
    return (text){s.p + first, end - first};
}
static uint32_t codepoint(text c) {
    const unsigned char *b=(const unsigned char *)c.p;
    if (c.n==1) return b[0];
    if (c.n<2 || c.n>4) fail(&IM_UnicodeError,"invalid code point");
    uint32_t v=b[0] & (0x7fu>>c.n);
    for (word i=1;i<c.n;i++) v=(v<<6)|(b[i]&63u);
    return v;
}
static inline text text_at(text s, word index) {
    if (index < 0) {
        // Walk backwards without negating the minimum signed index.
        word pos = s.n, end;
        do {
            if (!pos) fail(&IM_IndexError,"string index out of range");
            end = pos;
            do { pos--; } while (pos && continuation(s.p[pos]));
        } while (++index < 0);
        return (text){s.p + pos, end - pos};
    }
    word pos = 0;
    while (index > 0) {
        (void)text_next(s, &pos);
        index--;
    }
    return text_next(s, &pos);
}

// From 66! onward at least 64 factors of two divide the product.
// The native path is also exact on the entire proven range [0,20].
static inline word factorial64(word n) {
    if (n<0) fail(&IM_ValueError,"factorial() not defined for negative values");
    static const word exact[21]={
        INT64_C(1),INT64_C(1),INT64_C(2),
        INT64_C(6),INT64_C(24),INT64_C(120),
        INT64_C(720),INT64_C(5040),INT64_C(40320),
        INT64_C(362880),INT64_C(3628800),INT64_C(39916800),
        INT64_C(479001600),INT64_C(6227020800),INT64_C(87178291200),
        INT64_C(1307674368000),INT64_C(20922789888000),INT64_C(355687428096000),
        INT64_C(6402373705728000),INT64_C(121645100408832000),INT64_C(2432902008176640000)
    };
    if (n<=20) return exact[n];
    if (n>=66) return 0;
    bits result=(bits)exact[20];
    for (word i=21;i<=n;i++) result*=(bits)i;
    return signed_bits(result);
}
// Length-delimited spans can contain any byte, including 0x00. For
// UTF-8 text a valid needle can only match at code point boundaries.
static inline bool span_contains(text s, text part) {
    if (!part.n) return true;
    if (part.n>s.n) return false;
    word last=s.n-part.n;
    for (word i=0; i<=last;) {
        const char *p=(const char*)memchr(s.p+i,(unsigned char)part.p[0],(size_t)(last-i+1));
        if (!p) return false;
        if (part.n==1 || !memcmp(p+1,part.p+1,(size_t)part.n-1)) return true;
        i=(p-s.p)+1;
    }
    return false;
}
static inline bool contains_byte(text s, word value) {
    if ((bits)value>255) fail(&IM_ValueError,"byte must be in range(0, 256)");
    return s.n && memchr(s.p,(int)value,(size_t)s.n)!=NULL;
}
static inline word byte_at(text s, word i) {
    if (i<0) i+=s.n;
    if ((bits)i>=(bits)s.n) fail(&IM_IndexError,"index out of range");
    return (word)(unsigned char)s.p[i];
}
