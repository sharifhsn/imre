// Strict binary64 scalar functions with Python's domain and range errors.
// Only handler-bearing programs need a heap copy of a computed message.
static _Noreturn __attribute__((cold)) void im_domain(const char *expected, double x) {
    char buf[64];
    float_digits(x,buf);
#ifdef IM_HANDLERS
    size_t size=strlen(expected)+sizeof(", got ")+strlen(buf);
    char *p=(char *)atomic_heap(size);
    snprintf(p,size,"%s, got %s",expected,buf);
    fail(&IM_ValueError,p);
#else
    fprintf(stderr,"ValueError: %s, got %s\n",expected,buf);
    exit(1);
#endif
}
static inline double im_sqrt(double x) {
    if (x<0) im_domain("expected a nonnegative input",x);
    return sqrt(x);
}
static inline double im_angle(double x) {
    if (isinf(x)) im_domain("expected a finite input",x);
    return x;
}
static inline double im_acos(double x) {
    if (fabs(x)>1) im_domain("expected a number in range from -1 up to 1",x);
    return acos(x);
}
static inline double im_exp(double x) {
    double y=exp(x);
    if (isinf(y) && isfinite(x)) fail(&IM_OverflowError,"math range error");
    return y;
}
static inline double im_log_input(double x) {
    if (x<=0) im_domain("expected a positive input",x);
    return x;
}
static inline double im_positive(word x) {
    if (x<=0) fail(&IM_ValueError,"expected a positive input");
    return (double)x;
}
#ifdef IM_WIDE
static inline double im_log_integer(integer x, double (*f)(double)) {
    if (!x.z) return f(im_positive(x.w));
    if (mpz_sgn(x.z)<0) fail(&IM_ValueError,"expected a positive input");
    size_t n=mpz_sizeinbase(x.z,2);
    if (n<1024) return f(as_double(x));
    // Round once to a binary64 significand, including a possible carry.
    // Large integers have finite logarithms even if float(x) overflows.
    mpz_ptr high=fresh_z();
    size_t shift=n-53;
    mpz_fdiv_q_2exp(high,x.z,shift);
    bits hi=mpz_get_ui(high);
    if (mpz_tstbit(x.z,shift-1) &&
        ((hi&1) || mpz_scan1(x.z,0)<shift-1)) ++hi;
    if (hi==((bits)1<<53)) { hi>>=1; ++n; }
    double m=(double)hi * 0x1p-53;
    if (n==1024) return f(ldexp(m,1024));
    return f(m)+f(2.0)*(double)n;
}
#endif
