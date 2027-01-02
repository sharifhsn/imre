// Compare host libm entry points without letting Clang combine the
// separate calls. This measures a specific platform, not an accuracy
// guarantee for other libm implementations.
#define _GNU_SOURCE
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static double (*volatile separate_sin)(double) = sin;
static double (*volatile separate_cos)(double) = cos;

static int check(double x) {
    if (!isfinite(x)) return 0;
    double a, b, left = separate_sin(x), right = separate_cos(x);
    sincos(x, &a, &b);
    if (memcmp(&a, &left, sizeof a) || memcmp(&b, &right, sizeof b)) {
        printf("mismatch %a sin %a/%a cos %a/%a\n", x, left, a, right, b);
        return 1;
    }
    return 0;
}

int main(void) {
    _Static_assert(sizeof(double) == sizeof(uint64_t), "requires binary64");
    for (long i = 0; i < 10000000; i++) {
        if (check((double)i)) return 1;
    }
    puts("all 10000000 index arguments agree");
    for (long i = -4096; i <= 4096; i++) {
        double x = i * M_PI_2;
        if (check(x) || check(nextafter(x, INFINITY)) || check(nextafter(x, -INFINITY))) {
            return 1;
        }
    }
    uint64_t bits = UINT64_C(0x97e3ac6cdb4279ad);
    for (long i = 0; i < 10000000; i++) {
        bits ^= bits << 13;
        bits ^= bits >> 7;
        bits ^= bits << 17;
        double x;
        memcpy(&x, &bits, sizeof x);
        if (check(x)) return 1;
    }
    puts("all finite sampled arguments agree");
}
