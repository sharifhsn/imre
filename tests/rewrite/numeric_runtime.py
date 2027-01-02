"""Compare native integer primitives with exact CPython results.

Run with Python 3.14 and a Clang executable, for example
python tests/rewrite/numeric_runtime.py --clang clang --sanitize
"""

from __future__ import annotations

import argparse
import random
import struct
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MASK = (1 << 64) - 1


def signed(x):
    return ((x + (1 << 63)) & MASK) - (1 << 63)


def bits(x):
    return struct.pack(">d", x)


def samples(n):
    rng = random.Random(147)
    marks = [
        0,
        1,
        2,
        63,
        64,
        65,
        2**53 + 1,
        2**63 - 1,
        -(2**63),
        -1,
        -3,
        2**64,
        2**200 + 1,
        -(2**300 - 13),
    ]
    for a in marks:
        for b in marks:
            yield a, b or 1
    for _ in range(n):
        yield (signed(rng.getrandbits(64)), signed(rng.getrandbits(64)) or 1)
    for _ in range(n // 4):
        yield (
            rng.getrandbits(rng.randrange(1, 501)) * rng.choice([-1, 1]),
            (rng.getrandbits(rng.randrange(1, 501)) or 1) * rng.choice([-1, 1]),
        )
    for i in range(1040, 1150):
        yield 1, 2**i
        yield -3, 2**i + 1
        yield 5, -(2**i - 1)


def expected(a, b):
    x = signed(a)
    y = signed(b) or 1
    n = b % 130
    f = x / y
    g = a / b
    yield from (
        signed(x + y),
        signed(x - y),
        signed(x * y),
        signed(-x),
        signed(x // y),
        signed(x % y),
        signed(x << n),
        signed(x >> n),
        signed(pow(x, n, 2**64)),
        hash(x),
        signed(int(f)),
    )
    yield from (
        a + b,
        a - b,
        a * b,
        -a,
        a // b,
        a % b,
        a << n,
        a >> n,
        a & b,
        a | b,
        a ^ b,
        ~a,
        hash(a),
        abs(a),
        int(g),
    )
    for value, ref in [(x, f), (a, g), (x, float(x)), (a, float(a))]:
        yield (value > ref) - (value < ref)
    yield from (
        (a > b) - (a < b),
        a == b,
        a < b,
        b < a,
        a == x,
        b < x,
        x < b,
        True,
        False,
        True,
    )
    yield from (f, g, float(a))


DRIVER = r"""
#define W(e) do {print_word(e);putchar(' ');} while (0)
#define I(e) do {print_integer(e);putchar(' ');} while (0)
static int signcmp(int x) {return (x>0)-(x<0);}
int main(void) {
    GC_init();
    integer_init();
    char aa[2048],bb[2048];
    long n;
    while(scanf("%2047s %2047s %ld",aa,bb,&n)==3){
        text sa={aa,(word)strlen(aa)},sb={bb,(word)strlen(bb)};
        integer a=parse_integer(sa,false), b=parse_integer(sb,false), count=small(n);
        word x=parse_decimal(sa,false).low, y=parse_decimal(sb,false).low;
        if (!y) y=1;
        double f=ratio64(x,y),g=int_div(a,b);
        W(add64(x,y)); W(sub64(x,y)); W(mul64(x,y)); W(neg64(x));
        W(floor64(x,y)); W(rem64(x,y)); W(shl64(x,n)); W(shr64(x,n));
        W(pow64(x,n)); W(hash64(x)); W(trunc64(f));
        I(int_add(a,b)); I(int_sub(a,b)); I(int_mul(a,b)); I(int_neg(a));
        I(int_floor(a,b)); I(int_rem(a,b)); I(int_shl(a,count)); I(int_shr(a,count));
        I(int_and(a,b)); I(int_or(a,b)); I(int_xor(a,b)); I(int_invert(a));
        W(int_hash(a)); I(int_abs(a)); I(int_float(g));
        W(signcmp(word_float_cmp(x,f))); W(signcmp(int_float_cmp(a,g)));
        W(signcmp(word_float_cmp(x,(double)x))); W(signcmp(int_float_cmp(a,as_double(a))));
        W(signcmp(int_cmp(a,b))); W(int_equal(a,b)); W(int_less(a,b)); W(int_less(b,a));
        W(int_equal(a,small(x))); W(int_less(b,small(x))); W(int_less(small(x),b));
        W(int_equal(a,a)); W(int_less(a,a)); W(int_equal(a,parse_integer(sa,false)));
        printf("%a %a %a\n",f,g,as_double(a));
    }
}
"""


def run(opts, mode, args):
    source = (
        "".join(
            (ROOT / f"crates/imre-codegen/runtime/{name}.h").read_text()
            for name in ["core", "memory", "integer"]
        )
        + DRIVER
    )
    pairs = list(samples(opts.samples))
    with tempfile.TemporaryDirectory() as td:
        binary = Path(td) / "driver"
        subprocess.run(
            [
                opts.clang,
                "-std=gnu11",
                "-fno-fast-math",
                "-fno-math-errno",
                "-fno-builtin-pow",
                "-fno-builtin-log",
                "-ffp-contract=off",
                *args,
                "-x",
                "c",
                "-",
                "-o",
                binary,
                "-l:libgc.so.1",
                "-lgmp",
                "-lm",
            ],
            input=source,
            check=True,
            text=True,
        )
        stdin = "".join(f"{a} {b} {b % 130}\n" for a, b in pairs)
        lines = subprocess.run(
            [binary], input=stdin, check=True, text=True, stdout=subprocess.PIPE
        ).stdout.splitlines()
        for (a, b), line in zip(pairs, lines, strict=True):
            for index, (ref, field) in enumerate(
                zip(expected(a, b), line.split(), strict=True)
            ):
                actual = float.fromhex(field) if isinstance(ref, float) else int(field)
                ok = (
                    bits(actual) == bits(ref)
                    if isinstance(ref, float)
                    else actual == ref
                )
                if not ok:
                    raise AssertionError((mode, index, a, b, ref, actual))
    print(mode, len(pairs), "pairs", len(list(expected(0, 1))), "checks per pair")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--samples", type=int, default=4096)
    parser.add_argument("--sanitize", action="store_true")
    opts = parser.parse_args()
    for level in (0, 3):
        run(opts, f"O{level}", [f"-O{level}"])
    if opts.sanitize:
        run(
            opts,
            "UBSan",
            ["-O2", "-fsanitize=undefined,float-cast-overflow", "-fsanitize-trap=all"],
        )


if __name__ == "__main__":
    main()
