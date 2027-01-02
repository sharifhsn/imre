// Python integers retain all 64 immediate bits. The pointer is non-null only
// for normalized values outside the word interval. No heap mutation is ever
// applied to an integer already visible to source code.
#include <gmp.h>
#define IM_WIDE 1
typedef struct { word w; mpz_srcptr z; } integer;
static void *gmp_grow(void *p, size_t old, size_t n) { (void)old; return resize(p,n); }
static void gmp_drop(void *p, size_t n) { (void)n; GC_free(p); }
static inline void integer_init(void) {
    mp_set_memory_functions(heap,gmp_grow,gmp_drop);
}
static inline integer small(word x) { return (integer){x,NULL}; }
static inline bool fits(integer x) { return x.z == NULL; }
static inline bool int_truth(integer x) { return x.z || x.w; }
static inline word exact_word(integer x) {
    if (x.z) fail(&IM_OverflowError,"Python int too large to convert to C long");
    return x.w;
}
// Sequence bounds saturate, unlike indexing by a single integer.
static inline word int_bound(integer x) {
    return !x.z ? x.w : mpz_sgn(x.z) < 0 ? INT64_MIN : INT64_MAX;
}
static inline word int_index(integer x) {
    if (x.z) fail(&IM_IndexError,"cannot fit 'int' into an index-sized integer");
    return x.w;
}
static mpz_ptr fresh_z(void) {
    mpz_ptr out = (mpz_ptr)heap(sizeof(*out));
    mpz_init(out);
    return out;
}
static inline mpz_srcptr as_z(integer x) {
    if (x.z) return x.z;
    mpz_ptr z = fresh_z();
    mpz_set_si(z,x.w);
    return z;
}
static inline integer normalize(mpz_ptr z) {
    if (mpz_fits_slong_p(z)) return small(mpz_get_si(z));
    return (integer){0,z};
}
// The normalization invariant distinguishes every wide value from every
// word. Equal pointers imply either two words or the same immutable wide
// value (with both word lanes zero). Different pointers can still denote
// equal mathematical integers, even after independent allocations.
static __attribute__((cold,noinline)) int compare_unshared(integer x, integer y) {
    if (x.z && y.z) return mpz_cmp(x.z,y.z);
    // A wide operand is always strictly outside the complete word interval.
    return x.z ? mpz_sgn(x.z) : -mpz_sgn(y.z);
}
static inline int int_cmp(integer x, integer y) {
    if (x.z==y.z) return (x.w>y.w)-(x.w<y.w);
    return compare_unshared(x,y);
}
static inline bool int_equal(integer x, integer y) {
    if (x.z==y.z) return x.w==y.w;
    return x.z && y.z && compare_unshared(x,y)==0;
}
static inline bool int_less(integer x, integer y) {
    if (x.z==y.z) return x.w<y.w;
    return compare_unshared(x,y)<0;
}
static inline word int_range_length(integer start, integer stop, integer step) {
    if (!start.z && !stop.z && !step.z) return range_length(start.w,stop.w,step.w);
    if (!int_truth(step)) fail(&IM_ValueError,"range() arg 3 must not be zero");
    int sign=int_cmp(step,small(0));
    if (sign>0 ? int_cmp(start,stop)>=0 : int_cmp(start,stop)<=0) return 0;
    mpz_ptr n=fresh_z();
    mpz_sub(n,as_z(stop),as_z(start));
    mpz_cdiv_q(n,n,as_z(step));
    if (!mpz_fits_slong_p(n)) fail(&IM_OverflowError,"Python int too large to convert to C ssize_t");
    return mpz_get_si(n);
}
static inline integer int_neg(integer x) {
    if (!x.z && x.w != INT64_MIN) return small(-x.w);
    mpz_ptr out=fresh_z();
    mpz_neg(out,as_z(x));
    return normalize(out);
}
static inline integer int_abs(integer x) {
    return int_cmp(x,small(0))<0 ? int_neg(x) : x;
}
static inline integer int_invert(integer x) {
    if (!x.z) return small(~x.w);
    mpz_ptr out=fresh_z();
    mpz_com(out,x.z);
    return normalize(out);
}
static __attribute__((cold,noinline)) integer wide_float(double d) {
    finite_integer(d);
    mpz_ptr z=fresh_z();
    mpz_set_d(z,d);
    return normalize(z);
}
static inline integer int_float(double d) {
    // Ordered comparisons also route NaNs to the exception path.
    if (-0x1p63 <= d && d < 0x1p63) return small((word)d);
    return wide_float(d);
}
static inline word int_hash(integer x) {
    if (!x.z) return hash64(x.w);
    word n = (word)mpz_tdiv_ui(x.z,(UINT64_C(1)<<61)-1);
    if (mpz_sgn(x.z)<0) n = -n;
    return n == -1 ? -2 : n;
}

// Keep only the word operation and its guards in the caller. In particular,
// constants and proven word arguments can erase one or both pointer tests.
#define INT_WIDE(fn,wide) \
static __attribute__((cold,noinline)) integer fn##_wide(integer x, integer y) { \
    mpz_ptr z=fresh_z(); \
    wide(z,as_z(x),as_z(y)); \
    return normalize(z); \
}
#define INT_CHECKED(fn,check,wide) \
INT_WIDE(fn,wide) \
static inline integer fn(integer x, integer y) { \
    word value; \
    if (!x.z && !y.z && !check(x.w,y.w,&value)) return small(value); \
    return fn##_wide(x,y); \
}
INT_CHECKED(int_add,__builtin_add_overflow,mpz_add)
INT_CHECKED(int_sub,__builtin_sub_overflow,mpz_sub)
INT_CHECKED(int_mul,__builtin_mul_overflow,mpz_mul)
#undef INT_CHECKED

#define INT_BITS(fn,op,wide) \
INT_WIDE(fn,wide) \
static inline integer fn(integer x, integer y) { \
    if (!x.z && !y.z) return small(x.w op y.w); \
    return fn##_wide(x,y); \
}
INT_BITS(int_xor,^,mpz_xor)
INT_BITS(int_and,&,mpz_and)
INT_BITS(int_or,|,mpz_ior)
#undef INT_BITS
#undef INT_WIDE

static inline integer int_floor(integer x, integer y) {
    if (!x.z && !y.z && !(x.w==INT64_MIN && y.w==-1)) return small(floor64(x.w,y.w));
    if (!int_truth(y)) fail(&IM_ZeroDivisionError,"division by zero");
    mpz_ptr z=fresh_z();
    mpz_fdiv_q(z,as_z(x),as_z(y));
    return normalize(z);
}
static inline integer int_rem(integer x, integer y) {
    if (!x.z && !y.z) return small(rem64(x.w,y.w));
    if (!int_truth(y)) fail(&IM_ZeroDivisionError,"division by zero");
    mpz_ptr z=fresh_z();
    mpz_fdiv_r(z,as_z(x),as_z(y));
    return normalize(z);
}
static inline integer int_shr(integer x, integer y) {
    if (int_cmp(y,small(0)) < 0) fail(&IM_ValueError,"negative shift count");
    if (y.z) return small(int_cmp(x,small(0)) < 0 ? -1 : 0);
    if (!x.z) return small(shr64(x.w,y.w));
    mpz_ptr z=fresh_z();
    mpz_fdiv_q_2exp(z,x.z,(bits)y.w);
    return normalize(z);
}
static inline integer int_shl(integer x, integer y) {
    if (int_cmp(y,small(0)) < 0) fail(&IM_ValueError,"negative shift count");
    if (!int_truth(x)) return small(0);
    if (y.z || (bits)y.w > (bits)INT_MAX * 64 - 128) fail(&IM_OverflowError,"too many digits in integer");
    if (!x.z && y.w<64) {
        word candidate = shl64(x.w,y.w);
        if (shr64(candidate,y.w)==x.w) return small(candidate);
    }
    mpz_ptr z=fresh_z();
    mpz_mul_2exp(z,as_z(x),(bits)y.w);
    return normalize(z);
}
static inline integer int_pow(integer x, integer y) {
    if (int_cmp(y,small(0))<0) fail(&IM_ValueError,"negative exponent in integer operation");
    if (!int_truth(y)) return small(1);
    if (!x.z && (x.w==0 || x.w==1)) return x;
    if (!x.z && x.w==-1) return small((y.z ? mpz_odd_p(y.z) : y.w & 1) ? -1 : 1);
    if (y.z || (bits)y.w > (bits)INT_MAX * 64 - 128) fail(&IM_OverflowError,"too many digits in integer");
    integer result=small(1);
    for (bits n=(bits)y.w; n; ) {
        if (n & 1) result=int_mul(result,x);
        n >>= 1;
        if (n) x=int_mul(x,x);
    }
    return result;
}

static inline void print_integer(integer x) {
    if (!x.z) { print_word(x.w); return; }
    char *s = mpz_get_str(NULL,10,x.z);
    fputs(s,stdout);
}

// Round the exact magnitude ratio to nearest, ties to even. The quotient
// handed to ldexp has at most 53 significant bits, even at the subnormal edge.
static double big_ratio(integer x, integer y) {
    if (!int_truth(y)) fail(&IM_ZeroDivisionError,"division by zero");
    bool negative = (int_cmp(x,small(0))<0)!=(int_cmp(y,small(0))<0);
    if (!int_truth(x)) return negative ? -0.0 : 0.0;
    mpz_ptr a=fresh_z(), b=fresh_z(), scratch=fresh_z();
    mpz_abs(a,as_z(x)); mpz_abs(b,as_z(y));
    word e=(word)mpz_sizeinbase(a,2)-(word)mpz_sizeinbase(b,2);
    if (e>1024) fail(&IM_OverflowError,"integer division result too large for a float");
    if (e < -1075) return negative ? -0.0 : 0.0;
    if (e>=0) {
        mpz_mul_2exp(scratch,b,(bits)e);
        if (mpz_cmp(a,scratch)<0) e--;
    } else {
        mpz_mul_2exp(scratch,a,(bits)-e);
        if (mpz_cmp(scratch,b)<0) e--;
    }
    int k=e < -1022 ? -1074 : (int)e-52;
    if (k>=0) mpz_mul_2exp(b,b,(bits)k); else mpz_mul_2exp(a,a,(bits)-k);
    mpz_ptr q=fresh_z(), r=fresh_z();
    mpz_tdiv_qr(q,r,a,b);
    mpz_mul_2exp(r,r,1);
    int cmp=mpz_cmp(r,b);
    if (cmp>0 || (cmp==0 && mpz_odd_p(q))) mpz_add_ui(q,q,1);
    double result=ldexp(mpz_get_d(q),k);
    if (isinf(result)) fail(&IM_OverflowError,"integer division result too large for a float");
    return negative ? -result : result;
}
static inline double int_div(integer a, integer b) {
    return !a.z && !b.z ? ratio64(a.w,b.w) : big_ratio(a,b);
}
static __attribute__((cold,noinline)) double wide_double(integer x) {
    if (mpz_sizeinbase(x.z,2)>1024) fail(&IM_OverflowError,"int too large to convert to float");
    return big_ratio(x,small(1));
}
static inline double as_double(integer x) {
    return x.z ? wide_double(x) : (double)x.w;
}
static inline integer parse_integer(text s, bool binary) {
    decimal d=parse_decimal(s,binary);
    if (!d.overflow) return small(d.low);
    char *buf=(char*)atomic_heap((size_t)s.n+1);
    size_t n=0;
    for (word i=0;i<s.n;i++) {
        char c=s.p[i];
        if (c=='-' || ('0'<=c && c<='9')) buf[n++]=c;
    }
    buf[n]=0;
    mpz_ptr z=fresh_z();
    if (mpz_set_str(z,buf,10)) invalid_int(s,binary);
    return normalize(z);
}
static inline integer literal_integer(const char *s) {
    mpz_ptr z=fresh_z();
    if (mpz_set_str(z,s,0)) fail(&IM_ValueError,"invalid integer literal");
    return normalize(z);
}

static inline int int_float_cmp(integer x, double y) {
    if (!x.z) return word_float_cmp(x.w,y);
    if (isnan(y)) return 0;
    if (isinf(y)) return y<0 ? 1 : -1;
    return mpz_cmp_d(x.z,y);
}

static inline integer int_factorial(integer n) {
    if (int_cmp(n,small(0))<0) fail(&IM_ValueError,"factorial() not defined for negative values");
    if (n.z) fail(&IM_OverflowError,"factorial() argument exceeds the native limit");
    if (n.w<=20) return small(factorial64(n.w));
    // At least n-1 bits are needed. Avoid passing an impossible
    // limb count into a library whose size field is a signed int.
    if ((bits)n.w>(bits)INT_MAX * GMP_NUMB_BITS) fail(&IM_OverflowError,"too many digits in integer");
    mpz_ptr result=fresh_z();
    mpz_fac_ui(result,(unsigned long)n.w);
    return normalize(result);
}

// Kept here so programs with only word-sized fields need no GMP declarations.
static inline text wide_decimal(integer x) {
    char *digits=mpz_get_str(NULL,10,as_z(x));
    return (text){digits,(word)strlen(digits)};
}
