// Module-level MT19937 draws. The generator and Python semantics are
// distributed under licenses/MT19937.txt and licenses/CPython.txt.
#include <sys/random.h>
static uint32_t mt[624];
static unsigned mt_next=625;

static void seed_words(const uint32_t *key,size_t count) {
    mt[0]=19650218;
    for (uint32_t i=1;i<624;i++) {
        uint32_t x=mt[i-1];
        mt[i]=(x^(x>>30))*1812433253u + i;
    }
    unsigned i=1;
    for (size_t k=0; k<624 || k<count; k++) {
        size_t j=k%count;
        uint32_t x=mt[i-1];
        mt[i]=(mt[i]^((x^(x>>30))*1664525u))+key[j]+(uint32_t)j;
        if (++i==624) {mt[0]=mt[623]; i=1;}
    }
    for (unsigned k=1;k<624;k++) {
        uint32_t x=mt[i-1];
        mt[i]=(mt[i]^((x^(x>>30))*1566083941u))-i;
        if (++i==624) {mt[0]=mt[623]; i=1;}
    }
    mt[0]=0x80000000u;
    mt_next=624;
}
static void seed_entropy(void) {
    uint32_t words[624];
    size_t got=0;
    while (got<sizeof(words)) {
        ssize_t n=getrandom((char*)words+got,sizeof(words)-got,0);
        if (n<0 && errno==EINTR) continue;
        if (n<=0) fail("OSError","random source unavailable");
        got+=(size_t)n;
    }
    seed_words(words,624);
}
static void seed64(word x) {
    bits n=x<0 ? 0-(bits)x : (bits)x;
    uint32_t words[2]={(uint32_t)n,(uint32_t)(n>>32)};
    seed_words(words,words[1] ? 2 : 1);
}
// The second run reads words produced by the first run. The final
// element also reads the newly written mt[0]. Keep both dependencies
// explicit so the interior of each run uses contiguous array accesses.
static inline uint32_t twist(uint32_t a,uint32_t b,uint32_t source) {
    uint32_t y=(a&0x80000000u)|(b&0x7fffffffu);
    return source^(y>>1)^((0u-(y&1u))&0x9908b0dfu);
}
static void refill(void) {
    if (mt_next>624) seed_entropy();
    for (unsigned i=0;i<227;i++) mt[i]=twist(mt[i],mt[i+1],mt[i+397]);
    for (unsigned i=227;i<623;i++) mt[i]=twist(mt[i],mt[i+1],mt[i-227]);
    mt[623]=twist(mt[623],mt[0],mt[396]);
    mt_next=0;
}
static inline uint32_t draw32(void) {
    if (mt_next>=624) refill();
    uint32_t x=mt[mt_next++];
    x^=x>>11;
    x^=(x<<7)&0x9d2c5680u;
    x^=(x<<15)&0xefc60000u;
    return x^(x>>18);
}
static inline double uniform01(void) {
    uint32_t a=draw32()>>5;
    uint32_t b=draw32()>>6;
    return (a*67108864.0+b)*0x1p-53;
}
static inline bits below64(bits bound) {
    if (!bound) fail("ValueError","empty range for randrange()");
    unsigned k=64-__builtin_clzll(bound);
    bits result;
    do {
        result=draw32();
        if (k<=32) result>>=32-k;
        else result|=(bits)(draw32()>>(64-k))<<32;
    } while (result>=bound);
    return result;
}
static inline word draw_range(word start,word stop,word step) {
    if (!step) fail("ValueError","zero step for randrange()");
    if (step>0 ? start>=stop : start<=stop) fail("ValueError","empty range for randrange()");
    bits distance=step>0 ? (bits)stop-(bits)start : (bits)start-(bits)stop;
    bits stride=step>0 ? (bits)step : 0-(bits)step;
    return signed_bits((bits)start + below64((distance-1)/stride+1)*(bits)step);
}
