// Native binary64 pair, including mixed operations with real operands.
// The host uses strict FP and disables contraction. Never manufacture
// an imaginary zero for mixed arithmetic where its sign is observable.
#define IM_COMPLEX 1
typedef struct { double real,imag; } im_complex;
static inline im_complex cx(double r, double i) { return (im_complex){r,i}; }
static inline im_complex cx_add(im_complex a, im_complex b) {
    return cx(a.real+b.real,a.imag+b.imag);
}
static inline im_complex cx_sub(im_complex a, im_complex b) {
    return cx(a.real-b.real,a.imag-b.imag);
}
static inline im_complex cx_mul(im_complex a, im_complex b) {
    // Clang implements the Annex G infinity recovery when both
    // components of an ordinary four-product multiply become NaN.
    __complex__ double x,y;
    __real__ x=a.real; __imag__ x=a.imag;
    __real__ y=b.real; __imag__ y=b.imag;
    __complex__ double z=x*y;
    return cx(__real__ z,__imag__ z);
}
static inline im_complex cx_scale(im_complex z, double c) {
    return cx(z.real*c,z.imag*c);
}
static inline im_complex cx_by_real(im_complex z, double c) {
    if (c==0) fail(&IM_ZeroDivisionError,"division by zero");
    return cx(z.real/c,z.imag/c);
}
static inline double cx_unit(double x) {
    return copysign(isinf(x)?1.0:0.0,x);
}
static inline im_complex cx_div(im_complex a, im_complex b, bool real_input) {
    // Divide through by the larger component before forming the
    // denominator. Keep the same rounding order as Python's quotient.
    double ar=a.real, ai=a.imag, br=b.real, bi=b.imag;
    if (br==0 && bi==0) fail(&IM_ZeroDivisionError,"division by zero");
    im_complex result=cx(NAN,NAN);
    if (fabs(br)>=fabs(bi)) {
        double r=bi/br, d=br+r*bi;
        result=cx((real_input?ar:ar+ai*r)/d,(real_input?-ar*r:ai-ar*r)/d);
    } else if (fabs(bi)>=fabs(br)) {
        double r=br/bi, d=bi+r*br;
        result=cx((real_input?ar*r:ar*r+ai)/d,(real_input?-ar:ai*r-ar)/d);
    }
    if (isnan(result.real) && isnan(result.imag)) {
        if (isfinite(ar) && isfinite(ai) && (isinf(br)||isinf(bi))) {
            double x=cx_unit(br), y=cx_unit(bi);
            result=cx(0.0*(real_input?ar*x:ar*x+ai*y),0.0*(real_input?-ar*y:ai*x-ar*y));
        } else if (!real_input && isfinite(br) && isfinite(bi) && (isinf(ar)||isinf(ai))) {
            double x=cx_unit(ar), y=cx_unit(ai);
            result=cx(INFINITY*(x*br+y*bi),INFINITY*(y*br-x*bi));
        }
    }
    return result;
}
static inline double cx_abs(im_complex z) {
    if (isinf(z.real)||isinf(z.imag)) return INFINITY;
    double r=hypot(z.real,z.imag);
    if (isinf(r)) fail(&IM_OverflowError,"absolute value too large");
    return r;
}
// Conditional magnitude. The threshold square stays in the normal
// range. Outside the guard band two nonnegative products, their sum,
// and the rounded hypot cannot reverse the comparison. Underflow of
// a component at this scale is smaller than the band. Re-evaluate the
// original operation on overflow, nonfinite inputs and near equality.
static inline bool cx_test(im_complex z,double limit,
                           bool below,bool same,bool above,bool unordered) {
    if (limit>=0x1p-450 && limit<=0x1p450) {
        double d=z.real*z.real+z.imag*z.imag;
        double scale=limit*limit;
        if (d<scale*(1-32*DBL_EPSILON)) return below;
        if (d>scale*(1+32*DBL_EPSILON) && isfinite(d)) return above;
    }
    double m=cx_abs(z);
    return m<limit ? below : m>limit ? above : m==limit ? same : unordered;
}
static inline im_complex cx_power(im_complex a, im_complex b) {
    // Repeated squaring first forms the square, then multiplies it by
    // 1+0j. For two finite nonzero results that last product is exact.
    // Preserve the complete product for signed zeros and Annex G cases.
    if (b.real==2.0 && b.imag==0.0) {
        double cross=a.real*a.imag;
        double re=a.real*a.real-a.imag*a.imag, im=cross+cross;
        if (isfinite(re) && isfinite(im) && re!=0.0 && im!=0.0)
            return cx(re,im);
    }
    im_complex p=cx(1,0);
    if (b.imag==0 && fabs(b.real)<=100 && b.real==trunc(b.real)) {
        // Multiplying by the identity is significant for signed zero.
        unsigned n=(unsigned)fabs(b.real);
        while (n) {
            if (n&1) p=cx_mul(p,a);
            n>>=1;
            if (n) a=cx_mul(a,a);
        }
        if (b.real<0) {
            if (p.real==0 && p.imag==0)
                fail(&IM_ZeroDivisionError,"zero to a negative or complex power");
            p=cx_div(cx(1,0),p,false);
        }
    } else if (a.real==0 && a.imag==0) {
        if (b.imag!=0 || b.real<0)
            fail(&IM_ZeroDivisionError,"zero to a negative or complex power");
        return cx(0,0);
    } else {
        errno=0;
        double modulus=hypot(a.real,a.imag), radius=pow(modulus,b.real);
        double angle=atan2(a.imag,a.real), phase=angle*b.real;
        if (b.imag!=0) {
            radius*=exp(-angle*b.imag);
            phase+=b.imag*log(modulus);
        }
        double co=cos(phase), si=sin(phase);
        p=cx(radius*co,radius*si);
        if (errno==EDOM) fail(&IM_ZeroDivisionError,"zero to a negative or complex power");
    }
    if (isinf(p.real) || isinf(p.imag)) fail(&IM_OverflowError,"complex exponentiation");
    return p;
}
static inline void cx_component(char buf[64], double x) {
    float_digits(x,buf);
    size_t n=strlen(buf);
    if (n>=2 && buf[n-2]=='.' && buf[n-1]=='0') buf[n-2]='\0';
}
static inline int cx_format(char buf[136], im_complex z) {
    char real[64],imag[64];
    cx_component(imag,z.imag);
    if (z.real==0 && !signbit(z.real)) return snprintf(buf,136,"%sj",imag);
    cx_component(real,z.real);
    return snprintf(buf,136,"(%s%s%sj)",real,imag[0]=='-'?"":"+",imag);
}
static inline void print_complex(im_complex z) {
    char buf[136]; cx_format(buf,z); fputs(buf,stdout);
}
