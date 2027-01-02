// Coefficients and evaluation order from CPython 3.14.5, Modules/mathmodule.c.
// Python Software Foundation license, see licenses/CPython.txt. Specialize
// the reflection term for a positive magnitude and use native errors.
#define LANCZOS_N 13
static const double lanczos_g = 6.024680040776729583740234375;
static const double lanczos_num_coeffs[LANCZOS_N] = {
    23531376880.410759688572007674451636754734846804940,
    42919803642.649098768957899047001988850926355848959,
    35711959237.355668049440185451547166705960488635843,
    17921034426.037209699919755754458931112671403265390,
    6039542586.3520280050642916443072979210699388420708,
    1439720407.3117216736632230727949123939715485786772,
    248874557.86205415651146038641322942321632125127801,
    31426415.585400194380614231628318205362874684987640,
    2876370.6289353724412254090516208496135991145378768,
    186056.26539522349504029498971604569928220784236328,
    8071.6720023658162106380029022722506138218516325024,
    210.82427775157934587250973392071336271166969580291,
    2.5066282746310002701649081771338373386264310793408
};

/* denominator is x*(x+1)*...*(x+LANCZOS_N-2) */
static const double lanczos_den_coeffs[LANCZOS_N] = {
    0.0, 39916800.0, 120543840.0, 150917976.0, 105258076.0, 45995730.0,
    13339535.0, 2637558.0, 357423.0, 32670.0, 1925.0, 66.0, 1.0};

static double im_lgamma(double x) {
    if (!isfinite(x)) return fabs(x);
    if (x==floor(x) && x<=2.0) {
        if (x<=0.0) im_domain("expected a noninteger or positive integer",x);
        return 0.0;
    }
    double a=fabs(x);
    if (a<1e-20) return -log(a);
    double num=0,den=0;
    if (a<5) {
        for (int i=LANCZOS_N-1;i>=0;i--) {
            num=num*a+lanczos_num_coeffs[i];
            den=den*a+lanczos_den_coeffs[i];
        }
    } else {
        for (int i=0;i<LANCZOS_N;i++) {
            num=num/a+lanczos_num_coeffs[i];
            den=den/a+lanczos_den_coeffs[i];
        }
    }
    double r=log(num/den)-lanczos_g;
    r+=(a-0.5)*(log(a+lanczos_g-0.5)-1);
    if (x<0) {
        const double pi=0x1.921fb54442d18p+1;
        double y=fmod(a,2.0),s;
        switch ((int)round(y*2)) {
            case 0: s=sin(pi*y); break;
            case 1: s=cos(pi*(y-0.5)); break;
            case 2: s=sin(pi*(1-y)); break;
            case 3: s=cos(pi*(y-1.5)); break;
            default: s=sin(pi*(y-2)); break;
        }
        r=1.144729885849400174143427351353058711647-log(fabs(s))-log(a)-r;
    }
    if (isinf(r)) fail(&IM_OverflowError,"math range error");
    return r;
}
#undef LANCZOS_N
