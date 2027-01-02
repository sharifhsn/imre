"""End-to-end checks with CPython and independent signed word expectations.

Run with the same Python 3.14 used for correctness baselines.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import tempfile
import textwrap
from pathlib import Path


def signed(x):
    return ((x + (1 << 63)) % (1 << 64)) - (1 << 63)


def lines(*rows):
    return "".join(" ".join(map(str, row)) + "\n" for row in rows).encode()


SAME = {
    "feedback-mutation": """
        def count(xs):
            positive = negative = 0
            for x in xs:
                if x<0:
                    negative+=1
                    continue
                if x==1: xs.append(2)
                if x>0: positive+=1
            return positive-negative
        def score():
            return total+3
        items=[0,1,-2,4]
        total=count(items)
        print(total, score(), len(items))
    """,
    "feedback-descending": """
        def vote(n):
            x=11
            for i in range(n,-1,-1):
                if i%2: x-=3
                x+=1
            return x
        def width(s):
            n=0
            for c in s:
                if c==" ":continue
                n+=1
            return n
        print(vote(10), vote(-1), width("é 月 🌍"))
    """,
    "callback-specialization": """
        def apply(callback, data):
            return callback(data)
        def twice(x):
            return x+x
        def last(x):
            return x[-1]
        print(apply(twice,21),apply(last,"rebound"))
        class Base:
            def result(self):
                return self.value + self.factor
        class A(Base):
            factor=4
            def __init__(self,value):
                self.value=value
        class B(Base):
            factor=8
            def __init__(self,value):
                self.value=value
        a=A(3)
        b=B(7)
        print(a.result(), b.result())
    """,
    "recursive-contexts": """
        def left(value, n):
            if n:
                return right(value, n-1)
            return value
        def right(value, n):
            if n:
                return left(value, n-1)
            return value
        print(left(3,5)+2, left("xy",8)[-1], left(6,1)+1)
    """,
    "context-defaults": """
        def apply(item, history=[]):
            history.append(1)
            return item, len(history)
        a, count_a = apply(2)
        b, count_b = apply("str")
        c, count_c = apply(4)
        print(a, count_a, b, count_b, c, count_c)
    """,
    "inherited-layouts": """
        class Common:
            def __init__(self, x):
                self.x=x
            def read(self):
                return self.x
        class A(Common): pass
        class B(Common): pass
        a=A(22)
        b=B("hello")
        print(a.read()+2,b.read()[-1],b.read()[0])
    """,
    "unicode-index": """
        s = "aπ⚓😁z"
        print(len(s),s[0],s[1],s[2],s[3],s[4],s[-1],s[-2],s[-3],s[-4],s[-5])
        print(s[True],s[False])
        for ch in s:
            print(ch,len(ch))
    """,
    "class-scope": """
        size = 10
        i = -5
        class Values:
            size = 3
            i = 100
            data = [size+i for i in range(size)]
            def at(self, index):
                return self.data[index]
            last = i
        print(len(Values.data), Values().at(1), i, Values.i, Values.last)
    """,
    "class-order": """
        constant = 5
        def trace(value):
            print(value)
            return value
        class Item(object):
            constant = trace(constant + 1)
            raw: int
            twice: int = constant * 2
            constant = 10
            def result(self, first=twice):
                return first + self.constant
        print(constant, Item.twice, Item.constant)
        x = Item()
        print(x.result(), Item.result(x))
        x.constant = -5
        print(Item.constant, x.result())
        del x.constant
        print(x.result())
    """,
    "class-shadow": """
        class Root:
            value = 4
        class Left(Root):
            pass
        class Right(Root):
            value = 5
        class Both(Left, Right):
            pass
        a = Both()
        b = Both()
        print(a.value, b.value)
        alias = Left
        alias.value = 9
        print(a.value, Both.value)
        a.value = 1
        del alias.value
        print(a.value, b.value, Both.value)
        del a.value
        print(a.value)
    """,
    "class-callback": """
        def decorate(original):
            print("decorate")
            return changed
        def changed(obj,n):
            return obj.seed - n
        class Data:
            seed=50
            @decorate
            def compute(self,n):
                return self.seed+n
            alias = compute
        data=Data()
        call = data.alias
        print(data.compute(7), call(3), Data.compute(data,7))
    """,
    "presence": """
        def initialize(item, value=20):
            item.left = value
        class Pair:
            def __init__(self, right):
                initialize(self)
                self.setup(right)
            def setup(self, right):
                self.right = right
        pair = Pair(2)
        alias = pair
        print(pair.left, pair.right)
        del alias.right, pair
        alias.right = 4
        pair = Pair(6)
        print(alias.right, pair.right, pair.left)
    """,
    "reductions": """
        def any_hit(start, stop):
            count = 0
            for i in range(start, stop):
                if (i & 7) == 2:
                    count += 1
                    continue
                if (i & 7) == 6:
                    count += 1
            return not (0 == count)
        def none_hit(n):
            count = 0
            for i in range(2, n, 2):
                if n % i == 0:
                    count -= 1
            return not count
        def observed(n):
            count = 0
            for i in range(n):
                count += 1
                print(i)
            return count == 0
        for i in range(-10, 50):
            print(any_hit(-1, i), any_hit(3, i), none_hit(i))
        print(observed(4))
    """,
    "rotating-phis": """
        a, b, c = 1, 2, 3
        for i in range(1, 60, 3):
            a, b, c = b, c, a
        print(a, b, c)
        n = 0
        for i in range(9223372036854775804, 9223372036854775807, 2):
            n += 1
            print(i)
        for i in range(-9223372036854775805, -9223372036854775808, -2):
            n += 1
            print(i)
        print(n)
    """,
    "mixed": """
        for i in [0, 1, -1, 2**53 + 1, 2**63 - 1, -2**63]:
            f = float(i)
            print(i == f, i <= f, f >= i, f < i, i > f)
            print(i / -3, hash(i), bool(i), i > -2.5)
        print(-7 % 2.5, 1.0 // 0.1, 7 / -4, -0.0)
        print(2 ** -4, pow(-2, -3), abs(-15))
    """,
    "text": """
        print('emoji 😁', "A\\x00Z", 'λ', sep='::', end='!')
        print(len('Café'), 'x' < 'y', 'ÿ' == 'y')
        print(int(' \\t+10_031  '), int('-0'))
    """,
    "record-alias": """
        class Box:
            def __init__(self, x):
                self.value = x
            def bump(self, delta=2):
                self.value += delta
                return self.value
        def bounce(a):
            b = a
            b[0].bump(delta=3)
            b.append(a[0])
        box = Box(5)
        a = [box]
        bounce(a)
        print(a[0] is a[-1], a.pop().bump(), box.value)
        print(len(a))
    """,
    "nullable": """
        class Item:
            def ok(self): return True
        def choose(flag):
            items = [None]
            if flag:
                items[0] = Item()
            item = items[0]
            if item and item.ok():
                return 3
            return 4
        print(choose(False), choose(True))
    """,
    "tables": """
        s = set()
        for i in range(-600, 500):
            s.add(i)
            s.add(i)
        print(len(s), 1 in s, 0 not in s, 600 in s)
        s.clear()
        print(len(s), -3 in s)
        d = {1: 3, 1: 4, 2: 9}
        d[-5] = 30
        print(len(d), -5 in d, d[1], d[-5])
    """,
    "random": """
        import random
        for seed in [0, 1, -4, 2**40, 2**63-1, -2**63]:
            random.seed(seed)
            for i in range(8):
                print(random.randrange(9223372036854775807), random.random())
    """,
    "callbacks": """
        def apply(f, value): return f(value)
        def double(x): return x*2
        print(apply(double, 4))
        def f(n):
            if n <= 0: return 1
            return n * f(n-1)
        print(f(12))
    """,
}

X = 2**63 - 1
MIN = -(2**63)
CASES = {
    "feedback-boundary": (
        """
        def move(start):
            high = 0
            for i in range(2):
                start+=2
                high=start
                start-=1
            return high, start
        big, end = move(9223372036854775805)
        print(big, end)
        """,
        [],
        lines((MIN, X)),
    ),
    "full-turn": (
        """
        def turns(n):
            s = 0
            for i in range(n):
                s += 4611686018427387904
            return s == 0
        print(turns(0), turns(1), turns(4), turns(8))
        """,
        [],
        lines((True, False, True, True)),
    ),
    "abi-overflow": (
        """
        import sys
        class Row:
            def __init__(self, value):
                self.data = [value]
            def update(self, inc=1):
                self.data[0] += inc
                return self.data[0]
        def square(x): return x*x
        r = Row(int(sys.argv[1]))
        x = r.update()
        print(x, r.data[0], square(x), hash(x))
        print(x // -1, x % -1, -x, abs(x), x >> 99, x << 77)
        print(x ** 3, x - 5, x ^ -3, ~x)
    """,
        [str(X)],
        lines(
            (MIN, MIN, 0, hash(MIN)),
            (MIN, 0, MIN, MIN, -1, 0),
            (0, signed(MIN - 5), MIN ^ -3, ~MIN),
        ),
    ),
    "conversions": (
        """
        import sys
        print(18446744073709551617, 0x1_ffff_ffff_ffff_ffff, (2 ** 130 + 13) * 3)
        print(int(sys.argv[1]), int(sys.argv[2]), int(1.25e40), int(-1.234e22))
        print(3 << 63, 5 << 64, -15 >> 65, -1 >> 63)
    """,
        [str(2**131 + 23), str(-(2**145 + 12))],
        lines(
            (1, -1, 39),
            (23, -12, signed(int(1.25e40)), signed(int(-1.234e22))),
            (MIN, 0, -1, -1),
        ),
    ),
    "narrow-after-division": (
        """
        import sys
        x = int(sys.argv[1])
        for y in [1, 2, 3, -1, -2, -3]:
            print(divmod(x, y)[0], x % y, x / y)
    """,
        [str(MIN)],
        lines(*[(signed(MIN // y), MIN % y, MIN / y) for y in [1, 2, 3, -1, -2, -3]]),
    ),
}
ERRORS = {
    "negative-unicode-index": ('print("é"[-9223372036854775808])', "IndexError"),
    "end-unicode-index": ('print("q中"[2])', "IndexError"),
    "empty-index": ('print(""[-1])', "IndexError"),
    "invalid-init": (
        """
        class C:
            def __init__(self, condition):
                print(condition)
                if condition:
                    return 42
        first = C(False)
        second = C(True)
    """,
        "TypeError",
    ),
    "deleted-class": ("class A:\n    x=1\ndel A.x\nprint(A.x)", "AttributeError"),
    "early-observation": (
        """
        class Incomplete:
            def __init__(self):
                self.read()
                self.late = 42
            def read(self):
                print(self.late)
        Incomplete()
        """,
        "AttributeError",
    ),
    "early-global": (
        """
        def read():
            print(value)
        def call():
            read()
        call()
        value = 42
        """,
        "NameError",
    ),
    "deleted-global": ("x = 3\ndel x\nprint(x)", "NameError"),
    "deleted-local": (
        """
        def test(x):
            del x
            return x
        test(4)
        """,
        "UnboundLocalError",
    ),
    "deleted-alias": (
        """
        class Record:
            def __init__(self):
                self.attr = 3
        a = Record()
        b = a
        del a.attr
        print(b.attr)
        """,
        "AttributeError",
    ),
    "later-error": (
        """
        def later(n):
            count = 0
            for i in range(n):
                if 20 // (3 - i):
                    count += 1
            return count == 0
        print(later(6))
        """,
        "ZeroDivisionError",
    ),
    "zero-division": ("print(7//0)", "ZeroDivisionError"),
    "negative-shift": ("print(-3 << -1)", "ValueError"),
    "zero-step": ("for i in range(1, 2, 0): print(i)", "ValueError"),
    "bad-int": ("print(int('1__2'))", "ValueError"),
    "invalid-index": ("print([0, 1][-3])", "IndexError"),
}


def check(opts, folder, name, code, args=(), wrap=None, error=None):
    # A case named for the module it tests (e.g. random) must not install
    # a same-named module on the script search path.
    path = folder / ("case_" + name + ".py")
    path.write_text(textwrap.dedent(code))
    ref = subprocess.run(
        [sys.executable, "-IB", path, *args],
        capture_output=True,
        check=False,
        timeout=10,
    )
    if error:
        assert ref.returncode and ref.stderr.splitlines()[-1].startswith(
            error.encode() + b":"
        )
    else:
        ref.check_returncode()
    for mode in ("python", "wrap64"):
        expected = wrap if mode == "wrap64" and wrap is not None else ref.stdout
        for level in opts.level:
            dest = folder / name
            cmd = [
                opts.compiler,
                "build",
                path,
                "--quiet",
                "--clang",
                opts.clang,
                "-o",
                dest,
                "--opt-level",
                level,
                "-C",
                "int-overflow=" + mode,
            ]
            if opts.ubsan:
                cmd += ["--ubsan"]
            result = subprocess.run(cmd, capture_output=True, check=False, timeout=60)
            if result.returncode:
                raise ValueError((mode, level, result.stderr.decode()[:800]))
            if mode == "wrap64":
                dynamic = subprocess.check_output(["readelf", "-d", dest])
                if b"libgmp" in dynamic:
                    raise ValueError("wrap64 linked GMP")
            proc = subprocess.run(
                [dest, *args], capture_output=True, check=False, timeout=10
            )
            if error:
                if proc.returncode != 1 or not proc.stderr.startswith(
                    error.encode() + b":"
                ):
                    raise ValueError((mode, level, error, proc))
            elif proc.returncode or proc.stderr or proc.stdout != expected:
                raise ValueError(
                    (
                        mode,
                        level,
                        expected[:500],
                        proc.stdout[:500],
                        proc.stderr[:300],
                        proc.returncode,
                    )
                )


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--compiler", type=Path, required=True)
    ap.add_argument("--clang", default="clang")
    ap.add_argument("--level", action="append", choices=["0", "1", "2", "3"])
    ap.add_argument("--ubsan", action="store_true")
    ap.add_argument("--case", action="append", choices=[*SAME, *CASES, *ERRORS])
    opts = ap.parse_args()
    if not opts.level:
        opts.level = ["0", "3"]
    failed = 0
    cases = {k: (s,) for k, s in SAME.items()}
    cases.update(CASES)
    cases.update({k: (s, (), None, e) for k, (s, e) in ERRORS.items()})
    with tempfile.TemporaryDirectory() as td:
        for name in opts.case or cases:
            try:
                check(opts, Path(td), name, *cases[name])
            except (ValueError, subprocess.SubprocessError) as e:
                print("FAIL", name, e, flush=True)
                failed += 1
            else:
                print("ok", name, flush=True)
    if failed:
        raise SystemExit(f"{failed} failed cases")


if __name__ == "__main__":
    main()
