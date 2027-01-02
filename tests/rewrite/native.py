"""End-to-end checks with CPython and independent signed word expectations.

Run with the same Python 3.14 used for correctness baselines.
"""

from __future__ import annotations

import argparse
import ast
import math
import subprocess
import sys
import tempfile
import textwrap
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


def signed(x):
    return ((x + (1 << 63)) % (1 << 64)) - (1 << 63)


def lines(*rows):
    return "".join(" ".join(map(str, row)) + "\n" for row in rows).encode()


def widened_calls():
    """Build small helpers whose observed inputs outnumber the version budget."""
    declarations = "".join(f"def f{i}(): return {i}\n" for i in range(31))
    methods = "".join(
        f"    @property\n    @decorate\n    def x{i}(self): return {i}\n"
        for i in range(31)
    )
    assign = "".join(f"stamp(f{i})\n" for i in range(31))
    return {
        "inline-decorated-properties": (
            "def decorate(f):\n    f.tag=True\n    return f\nclass A:\n"
            + methods
            + "print(A().x0,A().x30,A.x0.fget.tag,A.x30.fget.tag)\n"
        ),
        "inline-named-once": (
            "def mark(fn,tag):\n    fn.tag=tag\n    return fn\n"
            "count=0\ndef value():\n    global count\n    count+=1\n    return count\n"
            + declarations
            + "".join(f"mark(tag=value(),fn=f{i})\n" for i in range(31))
            + "print(f0.tag,f20.tag,f30.tag,count)\n"
        ),
        "inline-handler": (
            "def stamp(f):\n    f.tag=1\n    return f\n"
            + declarations
            + "class A:\n    def fn(self):return 5\n"
            + "try:\n"
            + textwrap.indent(assign, "    ")
            + "    stamp(A().fn)\nexcept AttributeError as e:\n    print(f30.tag,e)\n"
        ),
        "inline-new-target": (
            "def stamp(f):\n    f.tag=1\n    return f\n"
            "def other(f):\n    f.tag=2\n    return f\n"
            "class Switch:\n"
            "    def __str__(self):\n        global stamp\n        stamp=other\n        return 'switch'\n"
            + declarations
            + assign
            + "print(f0.tag,f30.tag)\nprint(Switch())\n"
            + "print(stamp(f30).tag,f0.tag,f30.tag)\n"
        ),
        "inline-read-field": (
            "def access(obj):return obj.data\n"
            + "".join(
                f"class A{i}:\n    def __init__(self):self.data={i}\n"
                f"v{i}=access(A{i}())\n"
                for i in range(31)
            )
            + "print(v1,v17,v30)\n"
        ),
        "inline-lists": (
            "def replace(a,v):\n    a[0]=v\n    return a\n"
            + "".join(f"v{i}=replace([-1],{i})\n" for i in range(31))
            + "print(v0,v16,v30)\n"
        ),
        "inline-alias": (
            "def mark(f,g):\n    f.tag=17\n    g.alias=f.tag\n    return g\n"
            + declarations
            + "".join(f"mark(f{i},f{i})\n" for i in range(31))
            + "print(f0.tag,f0.alias,f30.tag,f30.alias)\n"
        ),
    }


SAME = {
    "extrema_keys": """
        def rank(x):
            print("called",x)
            return x % 3
        print(max([2], key=rank))
        print(min([8, 1, 4, 10], key=rank))
        print(max(2,5,6,1, key=rank))
        print(max([-0.0,0.0]))
        print(min(3, -4, 1))
        print(max(2.0, float("nan"), 1.0))
        print(min("hello",key=None))
    """,
    "extrema_default": """
        def report():
            print("default")
            return 77
        def key(x):
            print("key",x)
            return -x
        print(min(range(3),key=key,default=report()))
        print(max(range(0),default=report(),key=key))
        print(max([],default=None))
        print(min([],default=0,key=key))
        print(max((1,2,3), key=None))
    """,
    "extrema_error": """
        try:
            print(min([]))
        except ValueError as e:
            print(e)
        try:
            print(max(range(0)))
        except ValueError as e:
            print(e)
        try:
            print(min(1,2,default=None))
        except TypeError as e:
            print(e)
        try:
            print(max(key=None))
        except TypeError as e:
            print(e)
        try:
            print(min([],other=True))
        except TypeError as e:
            print(e)
    """,
    "extrema_record": """
        class Score:
            def __init__(self,n):
                self.n=n
            def __gt__(self,other):
                print("cmp",self.n,other.n)
                return self.n > other.n
        a=Score(11)
        b=Score(30)
        c=Score(30)
        print(max([a,b,c]) is b)
        print(min(c,a,b) is a)
        print(max([b,c],key=lambda x: x.n) is b)
    """,
    "extrema_generator": """
        def rows():
            for x in range(5):
                print("row",x)
                yield x
        def rank(x):
            if x == 2: raise ValueError("key")
            return -x
        it=rows()
        try: print(min(it,key=rank))
        except ValueError as exc: print(exc)
        print(max(it))
        print(min(it,default=None))
    """,
    "extrema_alias": """
        def add(xs): xs.append(3)
        xs=[]
        print(min(xs,default=-1))
        add(xs)
        print(max(xs))
        print(min((),default=23))
        print(max(set(),default=9))
        print(max({},default=0))
    """,
    "extrema_callback": """
        def show(k):
            return min([5,3,1,-2],key=k)
        print(show(None))
        print(show(abs))
        f=min
        if len("hello")==5:
            f=max
        print(f(1,2,3))
    """,
    "extrema_set": """
        print(max({3,2,-1}))
        print(min({"b": 1, "a": 2}))
        print(max(b"abc"))
        print(min((2,4,-1)))
        print(max(1,3.2,-1))
    """,
    "extrema_choice": """
        import sys
        def select(debug):
            pick = min if debug else max
            return pick([3,2,9]),pick(2,9)
        print(select(len(sys.argv) > 1))
        print(select(len(sys.argv) < 5))
    """,
    "extrema_empty": """
        print(min(set([]),default=45))
        print(max(set(()),default=17))
        print(min([],default=6,key=3))
    """,
    "builtin_choice": """
        import sys
        def trace(x):
            print("eval")
            return x
        def f(k):
            pick=all if k else any
            return pick(trace([True,False]))
        def g(k):
            pick=min if k else sum
            return pick(trace([3,4,5]))
        print(f(len(sys.argv)>1))
        print(f(len(sys.argv)<8))
        print(g(len(sys.argv)>1))
        print(g(len(sys.argv)<8))
    """,
    "hook_choice": """
        import sys
        class R:
            def __str__(self):
                return "str"
            def __repr__(self):
                return "repr"
        def test(flag):
            show=str if flag else repr
            return show(R())
        print(test(len(sys.argv)>1))
        print(test(len(sys.argv)<8))
    """,
    "percent_nonfinite": """
        for x in [float("inf"), -float("inf"), float("nan"), 9.8]:
            print("%+010g:%010f:% 010E" % (x,x,x))
            try:
                print("%u" % x)
            except (OverflowError, ValueError) as e:
                print(e)
    """,
    "percent_zero": """
        print("%%" % [])
        print("%%" % {})
        print("%%" % b"abcdef")
        print("" % ())
    """,
    "percent_arity": """
        class Show:
            def __str__(self):
                print("convert")
                return "x"
        for _ in range(1):
            try: print("%s %s" % (Show(),))
            except TypeError as e: print(e)
            try: print("%s" % (Show(),Show()))
            except TypeError as e: print(e)
    """,
    "percent_handlers": """
        def generator():
            try:
                raise ValueError("outer")
            except ValueError as previous:
                yield "before"
                try:
                    print("%s" % ())
                except TypeError as e:
                    yield str(e)
                yield str(previous)
        for item in generator():
            print(item)
        try:
            print("%(key)s" % 1)
        except TypeError as missing:
            print(missing)
    """,
    "percent_int": """
        def f(n):
            print("%#x:%#o:%#X:%04d:%.3u:%i:%+07.3d" % (n,n,n,n,n,n,n))
        for n in [0,1,-7,31,255,-2147483648,-9223372036854775808]:
            f(n)
        print("%d" % True)
        print("%d %i %u" % (3.8,-4.9,-0.7))
    """,
    "percent_char": """
        print(repr("A%c%c%c%c" % (65,255,9999,0)))
        print("%%:%4c:%-4c:%c:%c" % ("😀", "é", 0x1f600, 0x10ffff))
        print("%%" % ())
    """,
    "percent_text": """
        class K:
            def __str__(self):
                print("str")
                return "héllo"
            def __repr__(self):
                print("repr")
                return "ñ"
            def __rmod__(self,x):
                print("wrong")
                return "wrong"
        x=K()
        print("%s::%r::%a" % (x,x,x))
        print("%s" % x)
        print("%6.3s%-4.2s" % ("😀éçbc", "σφάγμα"))
    """,
    "percent_float": """
        for x in [2.25,-3.141592,1000000.2,1e-8,-0.0,float("inf"),float("nan")]:
            print("%+#10.1f %.3e %g %#G %F" % (x,x,x,x,x))
    """,
    "percent_mapping": """
        def display(key):
            return "%s" % key
        data={"x":7,"y":3}
        print("%(x)02d%(y)x%(x)i" % data)
        print(display(("hello",)))
        pattern="x=%s"
        print(pattern % "test")
    """,
    "percent_errors": """
        for x in [-1,1114112]:
            try:
                print("%c" % x)
            except OverflowError as exc:
                print(exc)
        try:
            print("%x" % 2.5)
        except TypeError as exc:
            print(exc)
        try:
            print("%c" % "abc")
        except TypeError as exc:
            print(exc)
    """,
    "operator_vector": """
        class V:
            def __init__(self,n):
                self.n=n
            def __add__(self,b):
                return V(self.n+b.n)
            def __sub__(self, other):
                return self + other * -1
            def __mul__(self, b):
                return V(self.n*b)
            __rmul__=__mul__
            def __neg__(self):
                return V(-self.n)
            def __invert__(self):
                return self.n+1
            def __pos__(self):
                return self
        x = V(7)
        y = V(4)
        print((x-y).n, (4*x).n,(-y).n, (~x), (+x).n)
        a=x
        x+=y
        print(a.n,x.n)
    """,
    "operator_decline": """
        class X:
            def __init__(self, n):
                self.n=n
            def __add__(self,other):
                print("forward")
                if self.n>2:
                    return self.n
                return NotImplemented
        class Y:
            def __radd__(self,other):
                print("reflected")
                return other.n+9
        def test(i):
            print(X(i)+Y())
        for i in range(5):
            test(i)
    """,
    "operator_priority": """
        class A:
            def __add__(self, n):
                print("add")
                return 1
            def __radd__(self, n):
                print("radd")
                return 2
        class B(A):
            def __radd__(self, n):
                print("B")
                return NotImplemented
        class C(A):
            pass
        class D(A):
            __radd__ = A.__radd__
        print(A()+B())
        print(A()+C())
        print(A()+D())
        print(B()+A())
    """,
    "operator_inplace": """
        class S:
            def __init__(self,n):
                self.n=n
            def __iadd__(self,y):
                self.n+=1
                if self.n>3:
                    return NotImplemented
                return self
            def __add__(self,y):
                return S(self.n + y)
        x=S(1)
        y=x
        for _ in range(5):
            x+=7
            print(y.n,x.n)
    """,
    "operator_same": """
        class X:
            def __sub__(self, y):
                return NotImplemented
            def __rsub__(self, y):
                print("wrong")
                return 3
        try:
            X()-X()
        except TypeError as e:
            print(e)
        print("after")
    """,
    "operator_rich": """
        class A:
            def __init__(self, x):
                self.x=x
            def __lt__(self, y):
                print("lt",self.x)
                return "less"
            def __gt__(self, y):
                print("gt",self.x)
                return NotImplemented
            def __eq__(self, y):
                print("eq",self.x)
                return self.x-y.x
        class B(A):
            pass
        x=A(2)
        y=B(3)
        print(x<y, x==y, x!=y, x==x, x!=x)
    """,
    "operator_raises": """
        class L:
            def __add__(self,r):
                raise ValueError("hook")
        class R:
            def __radd__(self,l):
                print("wrong")
                return 3
        try:
            L()+R()
        except ValueError as e:
            print("caught",e)
    """,
    "operator_mat": """
        class Vec:
            def __matmul__(self,b):
                return "forward"
            def __rmatmul__(self,b):
                return "reverse"
        class Child(Vec):
            def __rmatmul__(self,b):
                return "priority"
        v=Vec()
        print(v@Child(),v@v,7@v)
        v@=4
        print(v)
    """,
    "operator_unions": """
        class A:
            def __add__(self,x):
                return NotImplemented
            def __radd__(self,x):
                return 9
        class B:
            def __radd__(self, x):
                return 8
        def pick(i):
            if i==0: return A()
            if i==1: return B()
            return 3
        def work(i):
            x=pick(i)
            print(2+x)
        for i in range(3):
            work(i)
    """,
    "operator_eqfallback": """
        class K:
            def __eq__(self,other):
                print("eq")
                return NotImplemented
        x=K()
        y=K()
        print(x==x,x!=x,x==y,x!=y)
        print(x==1,x!=None)
    """,
    "operator_cmp_decline": """
        class X:
            def __le__(self, other):
                print("left")
                return NotImplemented
        class Y:
            def __ge__(self,other):
                print("right")
                return NotImplemented
        try:
            print(X()<=Y())
        except TypeError as e:
            print(e)
    """,
    "operator_all": """
        class X:
            def __add__(self,other): return 0
            def __sub__(self,other): return 1
            def __mul__(self,other): return 2
            def __matmul__(self,other): return 3
            def __truediv__(self,other): return 4
            def __floordiv__(self,other): return 5
            def __mod__(self,other): return 6
            def __pow__(self,other): return 7
            def __and__(self,other): return 8
            def __or__(self,other): return 9
            def __xor__(self,other): return 10
            def __lshift__(self,other): return 11
            def __rshift__(self,other): return 12
        x=X()
        print(x+2,x-2,x*2,x@2,x/2,x//2,x%2,x**2,x&2,x|2,x^2,x<<2,x>>2)
    """,
    "operator_reflect": """
        class Parent:
            def __rsub__(self,other):
                print("parent")
                return 11
            def __sub__(self,other):
                print("sub")
                return NotImplemented
        class Child(Parent):
            def __rsub__(self,other):
                print("child")
                return 22
        print(Parent()-Child(),Child()-Parent())
    """,
    "operator_context": """
        def again():
            raise
        class C:
            def __add__(self,y):
                again()
        try:
            raise ValueError("context")
        except ValueError:
            try:
                C()+5
            except ValueError as e:
                print(e)
    """,
    "operator_sequence": """
        class X:
            def __radd__(self, left):
                return NotImplemented
            def __rmul__(self, left):
                return NotImplemented
            def __mul__(self, right):
                return NotImplemented
        x=X()
        try:
            "abc"+x
        except TypeError as e:
            print(e)
        try:
            x*(1,2)
        except TypeError as e:
            print(e)
        try:
            [1,2]*x
        except TypeError as e:
            print(e)
        try:
            b"x"+x
        except TypeError as e:
            print(e)
    """,
    "operator_identity": """
        class Base:
            def __radd__(self, other):
                print("base reflected")
                return 11
            def __add__(self, other):
                print("base")
                return NotImplemented
        class Sub(Base):
            __radd__ = Base.__radd__
        print(Base()+Sub())
    """,
    "operator_both": """
        class A:
            def __add__(self, x): return 1
            def __radd__(self, x): return 2
        class B:
            def __add__(self, x): return 3
            def __radd__(self, x): return 4
        def pick(i):
            if i==0: return A()
            if i==1: return B()
            return 5
        for i in range(3):
            for j in range(3):
                print(pick(i)+pick(j))
    """,
    "operator_nonbool": """
        class Result:
            def __init__(self,n):
                self.n=n
            def __bool__(self):
                print("truth",self.n)
                return self.n<2
        class L:
            def __init__(self,n):
                self.n=n
            def __lt__(self,b):
                return Result(self.n)
        a = L(3)<L(4)<L(5)
        b = L(1)<L(7)<L(9)
        print(a.n,b.n)
    """,
    "eager_shapes": """
        def mark(i):
            print(i)
            return i
        xs = [3, 8, 2, 5]
        d = {mark(i%3):mark(i*10) for i in xs if i > 2}
        print(len(d),d[0],d[2])
        s = {i+j for i in xs if i<4 for j in range(i) if j>0}
        print(len(s),3 in s,5 in s,1 in s)
    """,
    "eager_unwind": """
        def shadow():
            x = "before"
            try:
                [1//x for x in [2,0]]
            except ZeroDivisionError:
                print(x)
            print([[x+1 for x in range(x)] for x in range(4)])
            print(x)
        shadow()
    """,
    "genexpr_order": """
        def source(x):
            print("source", x)
            return range(x)
        def body(x):
            print("body", x)
            return x
        def run(n):
            delta = 1
            g = (body(i+j+delta) for i in source(n) if i % 2 for j in source(i) if j != 1)
            print("made")
            delta = 3
            print(next(g))
            print(list(g))
            print(sum(x*x for x in range(n)))
        run(5)
    """,
    "genexpr_cells": """
        def f(a):
            ys = [(a*i+j for j in range(2)) for i in range(3)]
            a = 9
            for items in ys:
                print(list(items))
            callbacks = list(lambda: i for i in range(4))
            print(callbacks[0](),callbacks[-1]())
        f(3)
    """,
    "genexpr_walrus": """
        def f(n):
            last = -5
            g = (last := i for i in range(n))
            print(last)
            print(next(g),last)
            print(sum(g),last)
            print([last := i for i in range(3)],last)
        f(8)
    """,
    "genexpr_class": """
        x=23
        class K:
            x=5
            values=(x+i for i in range(x))
            numbers={i:x for i in range(x)}
        print(list(K.values))
        print(K.numbers[3])
    """,
    "genexpr_forward": """
        def f(a):
            def make():
                return (lambda: a+i for i in range(3))
            it = make()
            first = next(it)
            print(first())
            a = 41
            print(first(),next(it)(),first())
            for h in it:
                print(h(),first())
        f(5)
    """,
    "genexpr_outer": """
        def f():
            g = (x+y for x in range(2))
            y = 10
            print(next(g))
            y = 20
            print(next(g))
            x = 42
            g = (x+1 for x in (x,x+1))
            x = 90
            print(list(g))
        f()
    """,
    "eager_walrus": """
        def run(n):
            t = -1
            d = {i:t for i in range(n) if (t := i*2)}
            print(d[1],d[2])
            print(t)
            print([[(t:=t+i+j) for j in range(2)] for i in range(n)])
            print(t)
        run(3)
    """,
    "genexpr_cleanup": """
        def source():
            try:
                yield 2
                yield 3
            finally:
                print("cleanup")
        def test():
            g = (n for n in source())
            print(next(g))
            g.close()
            print("closed")
        test()
    """,
    "genexpr_pep479": """
        def take():
            raise StopIteration()
        def test():
            g = (take() for x in [2])
            try:
                next(g)
            except RuntimeError:
                print("runtime")
            except StopIteration:
                print("bad")
        test()
    """,
    "genexpr_borrow": """
        def source():
            try:
                yield 2
                yield 4
            finally:
                print("end")
        def identity(value):
            return value
        def f():
            s = source()
            g = (x for x in identity(s))
            print(next(g))
            g.close()
            print(next(s))
            s.close()
            t = source()
            h = (x*x for x in t)
            print(next(h))
            h.close()
            print(next(t))
            t.close()
        f()
    """,
    "genexpr_fail": """
        def source():
            try:
                yield 1
                yield 0
            finally:
                print("released")
        def run():
            g = (3//x for x in source())
            print(next(g))
            try:
                print(next(g))
            except ZeroDivisionError:
                print("zero")
            k = (x for x in (y for y in source()))
            print(next(k))
            try:
                k.throw(ValueError("boom"))
            except ValueError:
                print("caught")
            j = (x for x in source())
            j.close()
            print("never started")
        run()
    """,
    "genexpr_handler": """
        def source():
            try:
                yield 7
                yield 4
            finally:
                print("finish")
        def test(mode):
            it = (x for x in source())
            print(next(it))
            try:
                try:
                    it.throw(ValueError("sent"))
                except ValueError as error:
                    print("inner")
                    if mode == 0:
                        raise
                    if mode == 1:
                        return 3
                print("after")
            except ValueError:
                print("outer")
            return 5
        for i in range(3):
            print(test(i))
    """,
    "genexpr_suppress": """
        class Suppress:
            def __enter__(self):
                return self
            def __exit__(self, typ, err, tb):
                print("suppressed")
                return True
        def source():
            try:
                yield 1
                yield 0
            finally:
                print("ended")
        def run():
            with Suppress():
                g = (4//x for x in source())
                print(next(g))
                print(next(g))
            print("after")
        run()
    """,
    "genexpr_wrap": """
        def source():
            try:
                yield 1
                yield 3
            finally:
                print("ended")
        def f(x):
            raise StopIteration("bad")
        def run():
            g = (f(n) for n in source())
            try:
                next(g)
            except RuntimeError as error:
                print(error)
            print("after")
        run()
    """,
    "error-class-base": """
        class A(Exception): pass
        class B(A): pass
        try:
            raise B("boom")
        except A as e:
            print(type(e),type(e).__name__,type(e).__module__,type(e).__qualname__,str(e))
            print(type(e) is B,type(e) is A, type(e) is Exception)
            print(isinstance(e,A),isinstance(e,B),isinstance(e,Exception),isinstance(e,RuntimeError))
            print(issubclass(type(e), A),issubclass(B,type(e)),issubclass(B,BaseException))
    """,
    "error-class-native": """
        from _io import UnsupportedOperation
        try:
            raise TypeError("wrong")
        except Exception as e:
            print(e, type(e), type(e).__name__, type(e) is TypeError)
            print(isinstance(e,ValueError), issubclass(type(e), Exception))
            print(issubclass(UnsupportedOperation, ValueError))
    """,
    "error-class-mix": """
        class Tag: pass
        class Bad(Tag, ValueError, LookupError): pass
        class Last(Bad): pass
        try:
            raise Last
        except (IndexError, LookupError) as e:
            print(type(e),isinstance(e,Tag),issubclass(type(e),LookupError),issubclass(type(e),ValueError))
            print(issubclass(Last,Tag), isinstance(e,(KeyError, Bad)))
    """,
    "error-class-identity": """
        class Trouble(Exception): pass
        One=Trouble
        class Trouble(Exception): pass
        Two=Trouble
        print(One is Two)
        try:
            raise Two("two")
        except One:
            print("wrong")
        except Two as e:
            print(type(e) is Two,type(e) is One, str(e))
    """,
    "error-class-gen": """
        class MyStop(StopIteration): pass
        def g():
            yield 1
            raise MyStop(99)
        it=g()
        print(next(it))
        try:
            print(next(it))
        except RuntimeError as e:
            print(str(e))
    """,
    "error-class-dynamic": """
        def error(cls):
            try:
                raise cls("hello")
            except Exception as e:
                return type(e)
        class A(Exception):pass
        class B(A):pass
        def check(first,second):
            print(issubclass(first,second),issubclass(second,first))
            print(first is second, first, second)
            try:raise B
            except first:print("caught")
            except BaseException: print("passed")
        check(error(A),error(B))
        check(error(ValueError),error(A))
    """,
    "error-class-classes": """
        class A(KeyError): pass
        class B(Exception): pass
        def fail(c):
            raise c('oops')
        def call(b):
            try:
                fail(A if b else B)
            except B as e:print('B',str(e),type(e).__name__)
            except KeyError as e:print('A',str(e),type(e).__name__)
        call(False)
        call(True)
    """,
    "error-class-nested": """
        class Top:
            class Inner(Exception): pass
        def rethrow():
            try:
                raise Top.Inner("gone")
            except Exception as e:
                print(type(e), type(e).__name__,type(e).__qualname__,type(e).__module__)
                raise
        try: rethrow()
        except Top.Inner as e:
            print(e)
    """,
    "error-class-stop": """
        class End(StopIteration): pass
        def f(n):
            if n == 1: raise End(42)
            return n
        it=map(f,[0,1,2])
        print(next(it))
        try:
            next(it)
        except StopIteration as e:
            print(type(e), e.value)
        print(next(it))
    """,
    "error-class-close": """
        class End(GeneratorExit): pass
        def gen():
            try:
                yield 1
            except End as e:
                print(type(e),str(e))
                yield 3
        it=gen()
        print(next(it))
        print(it.throw(End("bye")))
    """,
    "error-class-strong": """
        class A(ValueError): pass
        class B(OSError,A): pass
        try: raise B("test")
        except A as e: print(isinstance(e,OSError), type(e).__name__)
    """,
    "pull_text": """
        def collect(s, n):
            found=[]
            for word in s.split(maxsplit=n):
                found.append(word)
            print(found)
            for field in s.split(maxsplit=n,sep=":"):
                print(repr(field))
            for line in s.splitlines(keepends=True):
                print(repr(line))
        collect("    aé 汉:b ::\\u3000c ::\\r\\nd\\re:\\n", -1)
        collect(":", 0)
        collect("", 2)
        collect("one two three أربع",1)
    """,
    "pull_bytes": """
        def fields(s, sep):
            for x in s.split(sep):
                if x == b"quit": break
                print(x)
            else: print("end")
        fields(b"\\xff\\0\\0quit\\0end", b"\\0")
        fields(b"1\\xff\\x002\\xff\\x00", b"\\xff\\x00")
        try:
            fields(b"",b"")
        except ValueError as e:
            print(str(e))
        for b in b"\\r\\nA\\x85\\t\\n".splitlines(False):
            print(b)
    """,
    "pull_observed": """
        parts="a b".split()
        for i in range(2):
            for p in parts:
                print(p)
            parts.append("c")
        print(parts)
        def gen(x):
            for p in x.split():
                yield p
        print(list(gen("a b c")))
    """,
    "pull_unwind": """
        def val(n):
            print("arg",n)
            return n
        def run(s, sep):
            try:
                for x in s.split(sep, maxsplit=val(0)):
                    print("inner",x)
                    break
            except ValueError as e:
                print(str(e))
        run("x", "")
        run("x y", " ")
        for item in "a b".split():
            for inner in item.splitlines():
                print(inner)
    """,
    "file_context": """
        with open("text", "x", encoding="utf-8") as w:
            print(w.write("a\\r\\nb\\rc\\n🚀 👋"))
            w.flush()
        print(w.closed)
        with open("text", "a") as a:
            print(a.write("é\\0!"))
        def consume(f):
            it=iter(f)
            print(type(f), it is f, f.closed, f.readable(), f.writable())
            print(next(it), repr(f.read(1)))
            rest=list(it)
            print(rest)
            print(next(f,"END"))
        with open("text") as f:
            consume(f)
        print(f.closed, f.close())
        with open("text", newline="\\r") as g:
            consume(g)
        with open("text", newline="") as h:
            line=h.readline
            part=h.read
            print(repr(line(2)),repr(part(3)),repr(line()), repr(part()))
    """,
    "file_boundaries": """
        with open("data","w") as f:
            print(f.write("é"*4095 + "a\\r\\n" + "a"*8191 + "🚀more\\rhello\\n"))
        with open("data",newline="") as g:
            print(len(g.readline()))
            print(g.readline(8192)[-3:])
            print(repr(g.read(3)), repr(g.readline(2)), repr(g.read()))
        with open("data",newline="\\r\\n") as h:
            print(len(h.readline()),len(h.readline()),h.read(0))
        with open("data") as z:
            print(repr(z.readline()[-4:]),z.read()[-13:])
    """,
    "file_binary": """
        with open("ø", "w", encoding="latin1", newline="\\r\\n") as w:
            print(w.write("éø\\n\\0\\n"))
        with open("ø","ab") as a:
            print(a.write(b"\\xff\\x00"))
        with open("ø","rb") as f:
            try: f.read(-2)
            except ValueError as e: print(str(e))
            print(type(f), f.readline(1), f.read(0), list(f), f.read(None))
        try: f.readline()
        except ValueError as e: print(str(e))
        with open("ø",encoding="latin1") as g:
            print(repr(g.read()))
        try:
            with open("ø",encoding="ascii") as h:
                h.read()
        except UnicodeError:
            print(h.closed)
    """,
    "file_errors": """
        from _io import open, UnsupportedOperation
        try:
            open("not here")
        except FileNotFoundError as exc:
            print(type(exc),str(exc))
        try:
            with open("target","w") as out:
                out.write("ok")
                raise RuntimeError("stop")
        except RuntimeError:
            print(out.closed)
        try:
            open("target","x")
        except FileExistsError:
            print("exists")
        with open("target") as f:
            try:
                f.write("oops")
            except OSError as e:
                print(type(e).__name__,type(e).__module__,type(e), str(e))
                print(isinstance(e,ValueError), isinstance(e,UnsupportedOperation))
        try:
            f.read()
        except ValueError as e: print(str(e))
        print(f.writable())
        try:
            f.readable()
        except ValueError as e: print(str(e))
        print(UnsupportedOperation.__module__,issubclass(UnsupportedOperation,ValueError))
    """,
    "file_retention": """
        with open("data","w") as f:
            for i in range(5000):
                f.write(str(i)+" "+("a"*64)+"\\n")
        with open("data") as g:
            saved={}
            for line in g:
                parts=line.split()
                saved[parts[0]]=line
        print(len(saved),saved["15"],saved["4999"])
        with open("data","rb") as h:
            whole=h.read()
            print(len(whole),whole[:8],whole[-4:])
    """,
    "mapping-count": """
        def count(lines):
            wc={}
            for line in lines:
                for w in line.split():
                    wc[w]=wc.get(w,0)+1
            print(len(wc),wc.get("x"),wc.get("none"))
        count(["x y y","x y z","x\\nα"])
    """,
    "mapping-fallback": """
        hits=0
        def helper(v):
            global hits
            hits+=1
            return v
        d={1:4}
        print(d.get(1,helper(99)),hits)
        print(d.get(1.0),d.get("1"),d.get(3))
        print(d.setdefault(3,helper(1)),d.setdefault(3,helper(12)),hits)
        print(d.get(3)==1)
        print(list(d.items()))
        print({}.get("absent"),{}.get("x",4))
    """,
    "mapping-graph": """
        rows={}
        for word in ["a","b","a","b","c","d","e","f","g","x","a"]:
            x=rows.setdefault(word,[])
            x.append(len(rows))
        print(len(rows))
        for key in rows:
            print(key,rows[key])
        print(rows.setdefault("a",[9]) is rows["a"],rows["a"])
    """,
    "mapping-delegated": """
        def helper(get,key):
            return get(key,0)
        def make(n):
            d={}
            for i in range(n):
                d.setdefault(i%50,i)
            return d.get
        print(helper(make(101),12),helper(make(1),52))
        d={1:2}
        print(d.setdefault(1),d.setdefault(3),d.get(3),len(d))
    """,
    "with-simple": """
        class M:
            def __enter__(self):
                print("enter")
                return 42
            def __exit__(self,typ,exc,tb):
                print("leave",typ is None,exc is None,tb is None)
        with M() as x:
            print(x)
    """,
    "with-nested": """
        class Manager:
            def __init__(self,name,suppress):
                self.name=name
                self.suppress=suppress
            def __enter__(self):
                print("enter",self.name)
                return self.name
            def __exit__(self,cls,value,tb):
                print("leave",self.name,cls is ValueError, value is None,tb is not None)
                return self.suppress
        def run(c):
            with Manager("outer",False) as one, Manager("inner",c) as two:
                print(one,two)
                if c:
                    raise ValueError("body")
                return 12
            return 4
        print(run(True),run(False))
    """,
    "with-unpack": """
        class M:
            def __enter__(self):
                return (1,2)
            def __exit__(self,typ,value,tb):
                print(typ.__name__,str(value),type(tb).__name__)
                return True
        with M() as (x,y,z):
            print("never")
        print("ok")
    """,
    "with-loop": """
        class M:
            def __enter__(self): return 7
            def __exit__(self,t,e,b): print("leave")
        for x in range(8):
            with M() as i:
                if x%2: continue
                if x>4: break
                print(i,x)
            print(x)
    """,
    "with-generator": """
        class M:
            def __enter__(self):
                print("in")
                return "v"
            def __exit__(self,t,v,b):
                print("out",t is GeneratorExit,t is None)
        def gen():
            with M() as val:
                yield val
                yield "more"
        g=gen()
        print(next(g))
        g.close()
        print(list(gen()))
    """,
    "with-fail": """
        class Outer:
            def __enter__(self):
                print("outer enter")
            def __exit__(self,t,e,tb):
                print("outer",t is ValueError,tb is not None)
                return True
        class Inner:
            def __enter__(self):
                print("inner enter")
                raise ValueError("no")
            def __exit__(self,t,e,tb): print("inner",t is None)
        with Outer(), Inner(): print("never")
        print("ok")
    """,
    "with-other": """
        def target(seq):
            try:
                a,b=seq
                print(a,b)
            except ValueError as e:
                print(str(e))
        for x in [[1,2],[3],[4,5,6]]:
            target(x)
        a,b="è☀"
        print(a,b)
        try:
            a,b=(1,2,3)
        except ValueError as e:
            print(str(e))
    """,
    "with-exit": """
        class Manager:
            def __enter__(self):
                print("start")
                return self
            def __exit__(self,t,e,tb):
                print("finish",tb is not None)
                raise TypeError("raised by exit")
        try:
            with Manager():
                raise ValueError("original")
        except TypeError as exc: print(str(exc))
    """,
    "span-normalize": """
        def normalize(s):
            return "\\n".join([i.strip() for i in s.splitlines()]).strip()
        for s in ["", "\\n\\n","\\u00a0hëllo\\r\\n 😄\\u2028å\\t\\r\\u0085f\\x1c \\r","\\0"]:
            print(repr(normalize(s)),s.splitlines(True), s.splitlines(keepends=False))
    """,
    "span-split": """
        for s in ["","  ","a ","a b  c d ","\\u00a0a\\t b\\x1c\\u0085c", "ñ🐏🐏d🐏"]:
            print(s.split(),s.split(None,0),s.split(maxsplit=2))
            print(s.split("🐏"),s.split(sep="🐏",maxsplit=1),s.split(" ",-1))
            print(s.lstrip("añ "),s.rstrip("🐏"),s.strip(),s.isspace(),s.isascii())
            print(s.removesuffix("🐏"),s.removeprefix("ñ"))
        try:
            print("".split(""))
        except ValueError as e:
            print(str(e))
        for b in [b"",b"\\x85\\x1c",b"\\x00a\\xff\\rb\\n\\r\\n\\x0b",b"\\t\\n \\x85 \\v\\n"]:
            print(b.split(),b.strip(),b.rstrip(b"\\x00"),b.isspace(),b.isascii())
            print(b.splitlines(True),b.splitlines(),b"#".join(b.split(b"\\0")))
    """,
    "span-join": """
        def parts():
            print("enter")
            yield "x"
            yield "y"
            print("exit")
        def bad(ex):
            print("enter bad")
            yield "x"
            yield 3
            print("finished bad")
            if ex: raise ValueError("producer")
        print(":".join(parts())," ".join(("a","b")))
        for which in [True,False]:
            try:
                print(".".join(bad(which)))
            except (ValueError,TypeError) as e:
                print(type(e).__name__,str(e))
    """,
    "span-callables": """
        def visit(f, text):
            return f(text)
        for fn in ["hello".strip, "hello".lstrip, "hello".rstrip]:
            print(visit(fn,"ho"))
        print(b"1234".removeprefix(b"1").removesuffix(b"34"))
        for chars in [None,"","\\x00🐏"]:
            print("\\x00🐏!🐏".strip(chars))
        for sep in [None," ","🐾"]:
            print("  🐾 🐾".split(sep=sep))
        print(" ".join([])," ".join(["a","b"]), "--".join("åÈ"))
        print(" ".join(("a","b")),b"&".join((b"hi",b"\\xff")))
    """,
    "compact-aliases": """
        def fill(values,x):
            alias=values
            alias[30]=x
            alias.append(-x)
            values[40:41]=[x+1,1]
            print(values.pop(), values[30], values[40], len(alias))
        a=[n for n in range(200)]
        b=[n for n in range(-100,100)]
        fill(a,70000)
        fill(b,2**37)
        print(a[29:32], b[29:32])
    """,
    "compact-widths": """
        def show():
            u8=[i for i in range(256)]
            i8=[i-128 for i in range(256)]
            u16=[i+65280 for i in range(256)]
            i16=[i-32768 for i in range(256)]
            u32=[i+4294967040 for i in range(256)]
            i32=[i-2147483648 for i in range(256)]
            print(u8[0],u8[-1],i8[0],i8[-1],u16[0],u16[-1],i16[0],i16[-1])
            print(u32[0],u32[-1],i32[0],i32[-1])
            print(sum(u8),sum(i8),sum(u16),sum(i16),sum(u32),sum(i32))
            print(i8[::63],u16[-1::-57],i32[:3],u32[:3])
            print(u32[255] + i8[0], i32[0] - u16[0])
            print((u8+u16)[252:260],(i16+u32)[250:260],(i8*2)[252:260])
            print(i8.pop(0),u16.pop(),i16.pop(),i32.pop(),u32.pop())
        show()
    """,
    "compact-slice-mutation": """
        a=[n for n in range(200)]
        rev=a[::-1]
        rev[30]=65535
        print(a[168:171],rev[29:32])
        more=[x+900 for x in range(8)]
        more[2:6]=a[1:9]
        print(more)
        a[0:1]=[233]
        a[0:5]=a[2:7]
        a[:]=a
        del a[1::3]
        print(len(a),sum(a))
        a.extend(a)
        print(a.pop(0),len(a),sum(a))
    """,
    "compact-order": """
        a=[(255-i)%251 for i in range(256)]
        b=[-i for i in range(128)]
        c=list(range(1000))
        a.sort()
        b.sort(reverse=True)
        c.sort(reverse=True)
        print(a[:10],a[-1],b[:5],b[-1],c[0],c[-1])
        print(sorted(a,reverse=True)[0],sorted(b)[0],sorted(c)[0])
    """,
    "compact-outlier": """
        xs=[n for n in range(0,100)]
        ys=xs*2
        q=ys
        q[100]=2**40
        print(xs[0],ys[99:102])
        zs=xs[:]
        zs.append(-1)
        zs[5::50]=[100000,200000]
        print(zs[5],zs[55],zs[-1])
        ys.extend(xs)
        print(ys[199:205])
    """,
    "magnitude-bounds": """
        from math import inf,nan
        def check(z,r):
            print(abs(z)<r,abs(z)<=r,abs(z)==r,abs(z)!=r,abs(z)>=r,abs(z)>r)
            print(r<abs(z),r<=abs(z),r==abs(z),r!=abs(z),r>=abs(z),r>abs(z))
            a=abs(z)
            print(a,a < r,a >= r)
            print(abs(z)==9007199254740993,abs(z)<9007199254740993)
        for z in [0j, -2j, -0j, complex(3,4), complex(1.9999999999999998,-0.0), complex(2.0000000000000004,0.0),complex(1.2,1.6),complex(9007199254740992,0),complex(1e-280,1e-280),complex(1e240,1e240),complex(nan,0),complex(inf,nan),complex(1e308,1e308)]:
            for r in [-1.,0.,1.9999999999999998,2.,2.0000000000000004,5.,1e-280,1e300,inf,nan]:
                check(z,r)
    """,
    "magnitude-order": """
        def mark():
            print("limit")
            return 2
        def below(z):
            return abs(z) <= 2
        for z in [complex(1,1),complex(1.5e308,-1.5e308)]:
            for mode in range(3):
                try:
                    if mode==0:print(abs(z)<2)
                    if mode==1:print(abs(z)<mark())
                    if mode==2:print(below(z))
                except OverflowError as error:print(error)
    """,
    "complex-private": (
        Path(__file__).parents[1] / "fixtures" / "floats" / "private_complex.py"
    ).read_text(),
    "complex-scalar": """
        from math import copysign
        def pair(z):
            print(z, repr(z), str(z), z.real, z.imag, abs(z), bool(z), not z)
            print(z == 1, z != 0, -2 == z, 1.0 != z, z == complex(z))
            print(z*2, -0.5-z, 1+z, z+(-1), z-3.25, z/4, 4*z)
            if z:
                print(z/complex(2, 3), 1/z, z**(-3), z**(1+2j))
            print(z**0,z**2,z**3,z**2.5, copysign(1.0,(z*0).imag))
        pair(complex())
        pair(complex(real=-0.0,imag=-0.0))
        pair(-2j)
        pair(complex(1))
        pair(1.0+0j)
        pair(3.25+2j)
        pair(complex(2,-1))
        print(complex(9007199254740993)==9007199254740993)
    """,
    "complex-exceptions": """
        for z in [0j,1j,complex(-0.0,-0.0)]:
            try:
                print(1/z)
            except ZeroDivisionError as e:
                print(e)
            try:
                print(z**(-1))
            except ZeroDivisionError as e:
                print(e)
            try:
                print(z**(1+1j))
            except ZeroDivisionError as e:
                print(e)
    """,
    "math-scalars": """
        import math
        from math import pi, e, tau, log, exp, acos, lgamma, ceil, floor, sqrt, fabs, log2
        print(pi,e,tau,log(e),log2(2),exp(1),sqrt(4),acos(-1.0),math.acos(0))
        for x in [-0.0,0.25,1.0,1.5,2.0,5.0,-2.125,-3.25,51.25,1e-35]:
            print(fabs(x),ceil(x),floor(x),math.copysign(1,x))
            if x>0.0:
                print(log(x,2),log(x),log2(x),math.log10(x))
            if x:
                print(lgamma(x))
        for y in [math.nan,math.inf,-math.inf,1.5]:
            print(math.isfinite(y),math.isnan(y),math.isinf(y),math.lgamma(y))
        print(floor(9007199254740993),ceil(-9007199254740993),ceil(True))
    """,
    "math-domain": """
        import math
        for x in [-1.5,0.0,-2.0,math.inf,math.nan]:
            try:
                print(math.sqrt(x))
            except ValueError as e:
                print(e)
            try:
                print(math.lgamma(x))
            except ValueError as e:
                print(e)
            try:
                print(math.acos(x))
            except ValueError as e:
                print(e)
            try:
                print(math.sin(x))
            except ValueError as e:
                print(e)
            try:
                print(math.log(x))
            except ValueError as e:
                print(e)
        try:
            print(math.log(-1))
        except ValueError as e:
            print(e)
        try:
            print(math.log(2,1))
        except ZeroDivisionError as e:
            print(e)
    """,
    "float-literals": """
        for s in ['.2', '2.', '345.21e-07', ' -1_23.4_5e-1_1 ', '０.１٢', '１_٢٣e４', ' 12 ', '-INFinity','-NaN','+inf','2e400','1e-500', '1234567890123456789012345678901234567890' * 4]:
            print(float(s))
        for s in ['x','', ' ', '1.2__3','3e_5','._4','+','0x1.1p2','NaN(0)','3\\x005','3_','_2','1_ 2','𐀀']:
            try:
                print(float(s))
            except ValueError as e:
                print(e)
        for b in [b'1e2',b'-inf',b'2_3.4',b'\\xff',b'1\\x000']:
            try:
                print(float(b))
            except ValueError as e:
                print(e)
    """,
    "slice-storage": """
        def piece(items, n):
            return items[:n]
        def use(items, n):
            block=piece(items,n)
            if block:
                block[0]=999
            return len(block)
        a = list(range(170))
        for n in [0,1,100,50,165,5]:
            print(use(a,n),len(a),a[0])
    """,
    "slice-storage-aliased": """
        def grow(x):
            x.extend([55,56])
        def rows(items):
            for n in [0, 1, 67, 7]:
                part=items[:n]
                yield part
        source = list(range(100))
        values = list(rows(source))
        for row in values:
            before=len(row)
            grow(row)
            print(before,len(row),row[-1])
        print(source[-1])
    """,
    "slice-storage-retained": """
        def leaves():
            seed=[[0],[1],[2],[3]]
            for i in range(80):
                yield seed[::-1] + [[i]]
        retained=list(leaves())
        retained[0][0].append(42)
        for i in (0, 10, 79):
            print(retained[i])
    """,
    "order-short": """
        a = [2]
        b = [2]
        rows = [[2, 3], [5], a, [1], b, [2, 1]]
        ascending = sorted(rows, key=None)
        descending = sorted(rows, reverse=True)
        print(rows, ascending, descending)
        alias = rows
        print(rows.sort(reverse=2))
        a.append(8)
        print(ascending, descending, alias)
    """,
    "order-merge": """
        rows = [[i % 7] for i in range(97)]
        original = rows.copy()
        rows.sort(reverse=True, key=None)
        for i, row in enumerate(original):
            row.append(i)
        print(rows)
        for n in (0, 1, 23, 24, 25, 47, 48, 49, 51, 73, 95, 96, 97):
            print(sorted(rows[:n]))
    """,
    "order-scalars": """
        words = [0, 9223372036854775807, -9223372036854775808, -1, 1, -5, 2]
        print(sorted(words))
        print(sorted(["b", "aa", "a", "é", "", "汉", "a", "ä", "ß"]))
        print(sorted([b"ab", b"abc", b"aa", b"", b"a"], reverse=True))
        print(sorted([(2, "b"), (4, "a"), (2, "a")]))
        print(sorted([True, False, True, False]))
        print(sorted(range(1, 21, 3), reverse=True))
        print(sorted({3, 1, 2}))
        print(sorted({3: "a", 1: "b", 2: "c"}))
        print(sorted(("zzz", "a", "z")))
        print(sorted([]))
    """,
    "order-reverse": """
        print(sorted([2, 1], reverse=2147483648))
        print(sorted([2, 1], reverse="yes"))
        print(sorted([2, 1], reverse=None))
        reverse = []
        print(sorted([2, 1], reverse=reverse))
        reverse.append(0)
        print(sorted([2, 1], reverse=reverse))
    """,
    "membership-tuple-prune": """
        def test(s):
            if s in ('no','other'):import unsupported
            if s not in ('no','other'):print('live',s)
        test('our')
        test('yes')
    """,
    "membership-tuple": """
        def hit(n):
            t=('test',n,b'z',None)
            print(1 in t,False in t,'test' in t,b'w' not in t,None in t)
            print((n,'a') in ((1,'a'),(2,'b')), n not in ())
            print(n in (4294967297,42,0.0))
        for i in range(3):
            hit(i)
    """,
    "membership-tuple-order": """
        def mark(s):
            print(s)
            return s
        print(mark(1) in (mark(1),mark(2),mark(3)))
        print(mark(3) not in (mark(1),mark(2),mark(3)))
    """,
    "literal-pair-cross-product": """
        def compare(i,j):
            a='x' if i else 'π'
            b='π' if j else 'λ'
            print(a==b,a!=b,a<=b,a>b,a<'ω',a=='λ',a.startswith('x'))
            k=b'a' if i else b'z'
            m=b'g' if j else b'2'
            print(k==m,k!=m,k<m,k>m,k<=b'z',(k,)<= (m,),k.endswith(b'z'))
        for x in range(2):
            for y in range(2):compare(x,y)
    """,
    "literal-pair-growing-loop": """
        def f(n):
            a='a'
            for i in range(n):
                print(a=='x',a<'b')
                if i%2:a='x'
                else:a='b'
        f(5)
    """,
    "literal-pair-arguments": """
        def test(name):
            if name in ('a','b'):print('hit')
            if name=='a':print('equal')
            if name=='b':print('last')
        test('a')
        test('b')
        test('q')
    """,
    "attr-keys-join": """
        class A:
            x=12
            z=33
        def f(a,flag):
            n="x" if flag else "z"
            print(getattr(a,n))
            print(setattr(a,n,8))
            print(a.x,a.z)
            print(delattr(a,n))
            print(getattr(a,n,70),hasattr(a,n))
        f(A(),1)
        f(A(),0)
    """,
    "attr-keys-missing": """
        class A: x=12
        def work(flag):
            n="x" if flag else "missing"
            print(hasattr(A(),n),getattr(A(),n,789))
            try:
                print(getattr(A(),n))
            except AttributeError as exc:
                print(exc)
        work(True)
        work(False)
    """,
    "attr-keys-order": """
        class A: pass
        def key():
            print("select")
            return True
        def target():
            print("target")
            return A()
        def value():
            print("rhs")
            return 4
        setattr(target(),"n" if key() else "u",value())
    """,
    "attr-keys-cyclic": """
        class T:
            x=12
            y=19
        def use(a):
            s,t="x","y"
            for i in range(6):
                print(getattr(a,s),getattr(a,t))
                s,t=t,s
        use(T())
    """,
    "attr-keys-variants": """
        class A:
            @property
            def x(self):
                return "hello"
            @property
            def y(self):
                raise AttributeError("unavailable")
        def work(n):
            key="x" if n==0 else "y" if n==1 else "x"
            print(getattr(A(),key,"away"),hasattr(A(),key))
        work(0)
        work(1)
        work(2)
    """,
    "attr-keys-published": """
        class A: pass
        def assign(n):
            name="foo" if n else "bar"
            a=A()
            setattr(a,name,31)
            print(getattr(a,name),hasattr(a,"foo"),hasattr(a,"bar"))
        assign(True)
        assign(False)
    """,
    "attr-reflect-absent-deletion": """
        class Base: x=7
        class Child(Base): pass
        a=Child()
        try: delattr(a,"x")
        except AttributeError as e: print(e)
        try: delattr(Child,"x")
        except AttributeError as e: print(e)
        try: delattr(Child,"never")
        except AttributeError as e: print(e)
        print(a.x)
    """,
    "attr-reflect-null": """
        for test in range(2):
            try:
                print(hasattr(None,"z"),getattr(None,"z",5))
                if test: setattr(None,"z",7)
                else: delattr(None,"z")
            except AttributeError as e:
                print(e)
    """,
    "attr-reflect-sometimes": """
        class Box: pass
        def work(show):
            box=Box()
            if show: box.value=5
            print(hasattr(box,"value"),getattr(box,"value",8)+2)
        work(True)
        work(False)
    """,
    "attr-reflect-absent-number": """
        class C: pass
        print(getattr(C(), "missing", 8)+2)
    """,
    "attr-reflect-closure": """
        def make(msg):
            def f(): return msg
            setattr(f,"tag",msg)
            return f
        a=make("first")
        b=make("second")
        print(getattr(a,"tag"),getattr(b,"tag"),a(),b())
        delattr(a,"tag")
        print(hasattr(a,"tag"),hasattr(b,"tag"))
    """,
    "attr-reflect-rebind": """
        def lookup(obj,name,default):
            return 51
        class A:
            x=8
            def __str__(self):
                global getattr
                getattr=lookup
                return "swap"
        a=A()
        print(getattr(a,"x",3))
        print(a)
        print(getattr(a,"x",3))
    """,
    "attr-reflect-name-reuse": """
        class A: z=1
        def check(obj):
            n="z"
            print(getattr(obj,n),hasattr(obj,n))
        check(A())
    """,
    "attr-reflect-strict": """
        class C:
            @property
            def read(self):
                raise AttributeError("property message")
        try:
            getattr(C(),"read")
        except AttributeError as exc:
            print(exc)
    """,
    "attr-reflect-locals": """
        class C:
            @property
            def x(self):
                raise IndexError("wrong kind")
        def body(n):
            x=n
            try:
                x=getattr(C(),"x",n+1)
            except IndexError as e:
                print(e,x)
        body(6)
    """,
    "attr-reflect-readonly": """
        class A:
            @property
            def x(self):
                return 1
        a=A()
        try:
            setattr(a,"x",3)
        except AttributeError as e:
            print(e)
        try:
            delattr(a,"x")
        except AttributeError as e:
            print(e)
        print(getattr(a,"x"))
    """,
    "attr-reflect-never-evaluates": """
        class Box:
            @property
            def val(self):
                return False
        print(hasattr(Box(),"val"),getattr(Box(),"val",True))
    """,
    "attr-reflect-get-multi": """
        class A:
            def __init__(self): self.x=4
        class B: pass
        def choose(flag):
            a=A() if flag else B()
            print(getattr(a,"x",None),hasattr(a,"x"))
        choose(True)
        choose(False)
    """,
    "attr-reflect-static": """
        class A:
            prefix = 5
        a = A()
        print(getattr(a, "prefix"), hasattr(a, "prefix"))
        print(hasattr(a, "x"), getattr(a, "x", 88))
        print(setattr(a, "x", 7), a.x, hasattr(a, "x"))
        print(delattr(a, "x"), hasattr(a, "x"), getattr(a, "x", -2))
    """,
    "attr-reflect-alias": """
        assign = setattr
        get = getattr
        delit = delattr
        def install(f, value):
            key = "tag"
            assign(f, key, value)
            print(get(f, key))
            delit(f, key)
            print(hasattr(f, key))
        def task(): pass
        install(task, 13)
    """,
    "attr-reflect-absent": """
        class A: pass
        a = A()
        print(hasattr(a, "missing"), getattr(a, "missing", 12))
        try:
            getattr(a, "missing")
        except AttributeError as e:
            print(e)
    """,
    "attr-reflect-required": """
        def f(): pass
        print(getattr(f, "__name__"), hasattr(f, "key"))
        try:
            getattr(f,"key")
        except AttributeError as e:
            print(e)
        setattr(f,"key","abc")
        print(hasattr(f,"key"),getattr(f,"key",0),f.key)
        delattr(f,"key")
        print(getattr(f,"key","no"),hasattr(f,"key"))
    """,
    "attr-reflect-bound": """
        class T:
            def m(self): return 7
        setattr(T.m, "tag", 3)
        f = T().m
        print(getattr(f, "tag"),hasattr(f, "tag"),getattr(T(),"m")())
        try:
            setattr(f,"tag",4)
        except AttributeError as e:
            print(e)
        print(T.m.tag)
    """,
    "attr-reflect-class": """
        class Base: x = 3
        class Child(Base): pass
        print(getattr(Child, "x"),hasattr(Child,"x"))
        setattr(Child, "x", 4)
        print(Child().x,getattr(Child, "x",5))
        delattr(Child,"x")
        print(getattr(Child,"x"),hasattr(Child(), "x"))
    """,
    "attr-reflect-property": """
        class A:
            def __init__(self):
                self.n=4
            @property
            def x(self):
                self.n+=1
                print("get",self.n)
                return self.n
            @x.setter
            def x(self,v):
                self.n=v
                return 0
            @x.deleter
            def x(self):
                self.n=0
                return 0
        a=A()
        print(hasattr(a,"x"),getattr(a,"x",9))
        print(setattr(a,"x",27),getattr(a,"x"))
        print(delattr(a,"x"),a.n)
    """,
    "attr-reflect-raises": """
        class A:
            @property
            def x(self):
                print("hidden")
                raise AttributeError("empty")
            @property
            def y(self):
                raise ValueError("wrong error")
        a=A()
        print(getattr(a,"x",5),hasattr(a,"x"))
        try:
            print(getattr(a,"y",8))
        except ValueError as e:
            print(e)
        try:
            print(hasattr(a,"y"))
        except ValueError as e:
            print(e)
    """,
    "attr-reflect-context": """
        import sys
        class C:
            @property
            def test(self):
                print(sys.exception())
                raise AttributeError("handled")
        try:
            raise ValueError("kept")
        except ValueError:
            print(getattr(C(),"test",3),hasattr(C(),"test"),sys.exception())
    """,
    "attr-reflect-once": """
        class C:
            @property
            def x(self):
                print("read")
                return 5
        def base():
            print("base")
            return C()
        def value():
            print("default")
            return 3
        print(getattr(base(),"x",value()))
    """,
    "attr-reflect-default-error": """
        class C:
            @property
            def x(self):
                print("unreachable")
                return 5
        def arg():
            raise AttributeError("raised in argument")
        try:
            print(getattr(C(),"x",arg()))
        except AttributeError as err:
            print(err)
    """,
    "attr-reflect-shadow": """
        def f(): pass
        def getattr(obj,key,default):
            return 3
        print(getattr(f,"x",7),hasattr(f,"x"))
    """,
    "attr-reflect-unicode": """
        class C: pass
        c = C()
        setattr(c,"not λ",5)
        print(hasattr(c,"not λ"),getattr(c,"not λ"))
        delattr(c,"not λ")
        print(hasattr(c,"not λ"))
    """,
    **widened_calls(),
    "doc-module-builtin": """
        "module source"
        import builtins
        print(__doc__,__name__,__package__)
        del __doc__
        del __name__
        del __package__
        print(__doc__==builtins.__doc__, __name__==builtins.__name__, __package__==builtins.__package__)
        print(__name__,repr(__package__),len(__doc__))
    """,
    "doc-nonleading": """
        print(__doc__)
        "later"
        def other():
            print(__doc__)
        other()
    """,
    "doc-function": """
        def f():
            "  Hello world"
            return 1
        def blank():
            ""
        def missing():
            x="not a doc"
            return x
        print(f.__doc__,repr(blank.__doc__),missing.__doc__)
        print((lambda x:x).__doc__)
    """,
    "doc-multiline": """
        def f():
            '''  First
              second
                inner

              end
            '''
        def joined():
            " Hello\\n" "    child\\n" "      leaf\\n"
        def tabs():
            "\\tπ\\tend\\r\\n\\tline\\n   "
        def embedded():
            " x\\n  y\\x00z\\n"
        print(repr(f.__doc__))
        print(repr(joined.__doc__))
        print(repr(tabs.__doc__))
        print(repr(embedded.__doc__))
    """,
    "doc-inert": """
        def f():
            if True:
                "not first"
            return None
        def g():
            b"bytes do not count"
        def gen():
            "generator docs"
            yield 1
        print(f.__doc__,g.__doc__,gen.__doc__)
    """,
    "doc-method": """
        class A:
            def f(self):
                "method"
            @classmethod
            def cls(cls):
                "cls"
            @staticmethod
            def static():
                "static"
        print(A.f.__doc__,A().f.__doc__)
        print(A.cls.__doc__,A().cls.__doc__)
        print(A.static.__doc__,A().static.__doc__)
    """,
    "doc-module": """
        ''' This is the module
            With a margin
        '''
        def info(): return __doc__
        print(repr(__doc__),repr(info()))
    """,
    "doc-module-mutable": """
        "source"
        def info(): return __doc__
        print(__doc__,info())
        __doc__="changed"
        print(__doc__,info())
        del __doc__
        try: print(info())
        except NameError as e: print(e)
    """,
    "doc-mutable": """
        def f():
            "initial"
        alias=f
        print(f.__doc__)
        alias.__doc__=4
        print(f.__doc__)
        del f.__doc__
        print(alias.__doc__)
        del alias.__doc__
        print(f.__doc__)
        f.__doc__="later"
        print(alias.__doc__)
    """,
    "doc-bound-write": """
        class A:
            def f(self):
                "initial"
        m=A().f
        print(m.__doc__)
        A.f.__doc__="new"
        print(m.__doc__)
        try: m.__doc__=1
        except AttributeError as e: print(e)
        try: del m.__doc__
        except AttributeError as e: print(e)
        del m.__func__.__doc__
        print(m.__doc__)
    """,
    "doc-repeated": """
        def make(n):
            def f():
                "base"
                return n
            if n: f.__doc__=n
            return f
        x=make(0)
        y=make(1)
        z=make(2)
        print(x.__doc__,y.__doc__,z.__doc__,x(),y(),z())
        del z.__doc__
        print(x.__doc__,y.__doc__,z.__doc__)
    """,
    "func-tag": """
        def stamp(f):
            f.author="alice"
            return f
        @stamp
        def times(x):return 3*x
        print(times.author,times(5))
        a=times
        a.author=7
        print(times.author)
        del times.author
        try: print(a.author)
        except AttributeError as e:print(e)
        try: del times.author
        except AttributeError as e:print(e)
    """,
    "func-bound-tag": """
        class A:
            def f(self): return 4
        A.f.marker=3
        m=A().f
        print(m.marker,m.__func__.marker)
        try: m.marker=2
        except AttributeError as e:print(e)
        try: del m.marker
        except AttributeError as e:print(e)
        m.__func__.marker=11
        print(m.marker,A.f.marker)
    """,
    "func-class-tag": """
        class A:
            @classmethod
            def f(cls):return cls
        A.f.__func__.mark=9
        print(A.f.mark,A().f.mark,A.f() is A)
        del A.f.__func__.mark
        try: print(A.f.mark)
        except AttributeError as e: print(e)
    """,
    "func-wrap": """
        def tracer(f):
            def wrapper(x): return f(x)+3
            wrapper.__wrapped__=f
            wrapper.__doc__=f.__doc__
            return wrapper
        @tracer
        def twice(x):
            "double"
            return 2*x
        print(twice(4),twice.__wrapped__(4),twice.__doc__)
        print(twice.__wrapped__.__doc__)
    """,
    "func-mark-aliased": """
        def mk(x):
            def f(n):
                return n+x
            f.tag=[x]
            return f
        a=mk(3)
        b=mk(4)
        a.tag.append(9)
        c=b
        c.tag.append(5)
        print(a.tag,b.tag,a(2),b(7),a is b,c is b)
    """,
    "func-mark-empty": """
        def make(i):
            def f():return 5
            f.tag=i
            return f
        x=make(3)
        y=make(8)
        print(x.tag,y.tag,x(),y(),x is y)
        del y.tag
        try: print(y.tag)
        except AttributeError as e: print(e)
        print(x.tag)
    """,
    "func-initially-empty": """
        def inner(): return 2
        try: print(inner.later)
        except AttributeError as e: print(e)
        inner.later=10
        print(inner.later)
        try: del inner.missing
        except AttributeError as e: print(e)
        try: print(inner.never)
        except AttributeError as e: print(e)
    """,
    "func-mark-property": """
        def mark(f):
            f.__isabstractmethod__=True
            return f
        class A:
            @property
            @mark
            def value(self):
                "datum"
                return 2
        print(A.value.fget.__isabstractmethod__,A.value.fget.__doc__)
        print(A().value)
    """,
    "func-dispatch": """
        def a(x):
            "a doc"
            return x
        def b(x):return -x
        a.tag="abc"
        b.tag=6
        for f in [a,b]:
            print(f.tag,f.__doc__,f(4))
            f.done=True
        print(a.done,b.done)
    """,
    "delegate-callback-helper": """
        def bottom(x):
            if x>=3:raise StopIteration(x*4)
            return x
        def proxy(x): return bottom(x)
        def run():
            z=yield from zip(map(proxy,[2,3,4]))
            print(z)
            yield "over"
        print(list(run()))
    """,
    "delegate-callback-next": """
        def data():
            yield 5
            return 6
        it=data()
        def read(x): return next(it)
        def route():
            z=yield from map(read, [1,2])
            print(z)
        print(list(route()))
    """,
    "delegate-callback-retry": """
        def stop(x):
            if x==3:raise StopIteration("pause")
            return x*x
        def test():
            it=map(stop,[2,3,4])
            print((yield from it))
            print((yield from it))
        print(list(test()))
    """,
    "delegate-adapter-suspension": """
        def child():
            yield 5
            return [7]
        def parent():
            a=yield from enumerate(child())
            yield (5,6)
            print(a)
        g=parent()
        print(next(g),next(g))
        print(list(g))
    """,
    "delegate-consume-only": """
        class Pair:
            def __init__(self):
                self.v=1
        def g():
            yield "hello"
            return Pair()
        def p():
            yield from enumerate(g())
            print("end")
        print(list(p()))
    """,
    "delegate-shared-drivers": """
        def gen(a):
            yield 2
            return a
        def test():
            step=enumerate(gen(8))
            print(next(step))
            print((yield from step))
            try: next(step)
            except StopIteration as e: print(e.value)
            step=enumerate(gen(9))
            print(next(step))
            try: next(step)
            except StopIteration as e: print(e.value)
        print(list(test()))
    """,
    "delegate-map-stop": """
        def child():
            yield 11
            return (3,4)
        def test():
            status=yield from map(lambda x:x+1, child())
            print("done",status)
        print(list(test()))
    """,
    "delegate-adapter-return": """
        def child():
            yield 44
            return "payload"
        def parent():
            saved=yield from zip(["x","y"],enumerate(child()))
            return saved
        g=parent()
        print(next(g))
        try: next(g)
        except StopIteration as e: print(e.value)
    """,
    "delegate-map-raise": """
        def f(x):
            if x==4:raise StopIteration((2,"abc"))
            return x
        def run():
            done=yield from map(f,[3,4,5])
            print(done)
            yield 12
        print(list(run()))
    """,
    "delegate-map-strict-raise": """
        def f(x):
            if x==4:raise StopIteration("halt")
            return x
        def run():
            done=yield from enumerate(map(f,[3,4,5],strict=True))
            print(done)
            yield 12
        print(list(run()))
    """,
    "delegate-map-mixed": """
        def child():
            yield 7
            return 9
        def run(strict):
            done=yield from map(lambda x:x, child(), strict=strict)
            print(done)
        print(list(run(True)),list(run(False)))
    """,
    "delegate-propagate-consumed": """
        def child():
            yield 1
            return 91
        def parent():
            it=enumerate(child())
            status=yield from it
            print("first",status)
            status=yield from it
            print("again",status)
        print(list(parent()))
    """,
    "delegate-heterogeneous": """
        def child_a():
            yield 1
            return [10]
        def child_b():
            yield 5
            return 2
        def parent():
            x=yield from enumerate(child_a())
            if x is not None:
                x.append(3)
            print(x)
            y=yield from enumerate(child_b())
            if y is not None: print(y+8)
        print(list(parent()))
    """,
    "delegate-nested-aliased": """
        def child():
            yield 1
            yield 2
            return 55
        def parent():
            data=child()
            status=yield from zip(data,enumerate(data))
            print(status)
        print(list(parent()))
    """,
    "delegate-strict-none": """
        def child():
            yield 1
            return (11,13,17)
        def parent():
            status=yield from map(lambda t:t,child(),strict=True)
            print(status is None)
        print(list(parent()))
    """,
    "delegate-early-lane": """
        def child():
            yield 1
            return 7
        def parent():
            it=child()
            done=yield from zip([21],it)
            print(done)
            try: next(it)
            except StopIteration as ex: print(ex.value)
        print(list(parent()))
    """,
    "delegate-adapter-errors": """
        def broken():
            yield 22
            raise KeyError(3)
        def parent():
            try:
                z=yield from enumerate(broken())
                print("normal",z)
            except KeyError as e:
                print("caught",e)
        print(list(parent()))
    """,
    "delegate-return-record": """
        class Pair:
            def __init__(self,x):
                self.value=x
        def inner():
            yield 7
            return Pair(3)
        def outer():
            got=yield from zip(inner())
            if got is not None:
                print(got.value)
        print(list(outer()))
    """,
    "stop-constructed": """
        a=StopIteration(7)
        b=StopIteration("xyz")
        print(a.value,b.value,StopIteration().value)
        print(a.value,b.value,a,b)
        try:
            raise a
        except StopIteration as c:
            print(c is a,c.value)
    """,
    "stop-active": """
        import sys
        def nested():
            print(sys.exception().value)
        try:
            try:
                raise StopIteration(101)
            except StopIteration as first:
                nested()
                try:
                    raise StopIteration(27)
                except StopIteration as second:
                    print(second.value,first.value)
                    nested()
                raise
        except Exception as last:
            print(last.value)
    """,
    "stop-absent": """
        try:
            raise ValueError(9)
        except ValueError as ex:
            try:
                print(ex.value)
            except AttributeError as error:
                print(error)
    """,
    "stop-repeated": """
        def collect():
            yield None
            return (3,4)
        it=collect()
        next(it)
        try: next(it)
        except StopIteration as e: print(e.value, e)
        try: next(it)
        except StopIteration as e: print(e.value, e)
        try: next(iter([]))
        except StopIteration as e: print(e.value)
    """,
    "stop-container": """
        def collect():
            yield 1
            return [1,2]
        it=collect()
        next(it)
        try: next(it)
        except StopIteration as e:
            data=e.value
            if data is not None:
                data.append(7)
            print(e.value, e.value is data)
    """,
    "stop-indexed": """
        def source(n):
            yield 10
            return n
        it=enumerate(source(12),5)
        print(next(it))
        try: next(it)
        except StopIteration as e:
            print(e.value,e)
        other=zip(source(6),source(8))
        print(next(other))
        try: next(other)
        except StopIteration as e:
            print(e.value,e)
    """,
    "stop-nested": """
        def source():
            yield 20
            return (1,"abc")
        def f(x):return x
        it=zip([1,2],enumerate(map(f,source())))
        print(next(it))
        try: next(it)
        except StopIteration as e: print(e.value,e)
        try: next(it)
        except StopIteration as e: print(e.value)
    """,
    "stop-map-strict": """
        def source(n):
            yield 1
            return n
        def inc(x):return x+1
        def run(strict):
            it=map(inc,source(12),strict=strict)
            print(next(it))
            try: next(it)
            except StopIteration as e: print(e.value, e)
        run(False)
        run(True)
    """,
    "stop-map-callback": """
        def stop(x):
            if x>0: raise StopIteration(x)
            return x
        it=enumerate(map(stop,[1,0],strict=True))
        try: next(it)
        except StopIteration as e:
            print(e.value,e)
        print(next(it))
        print(next(it,99))
    """,
    "stop-send": """
        def echo():
            val=yield None
            return val
        e=echo()
        next(e)
        try: e.send(8)
        except StopIteration as ex: print(ex.value)
        try: e.send(9)
        except StopIteration as ex: print(ex.value)
    """,
    "stop-throw": """
        def work():
            try: yield 4
            except ValueError: return "handled"
        g=work()
        print(next(g))
        try: g.throw(ValueError(3))
        except StopIteration as e: print(e.value,e)
    """,
    "stop-early": """
        def finish():
            yield 0
            return -11
        g=finish()
        print(next(g,None),next(g,10))
        try: next(g)
        except StopIteration as e: print(e.value)
        print(StopIteration(True).value)
    """,
    "transport-functions": """
        from sys import argv
        def keep(item):
            if len(argv)==0:
                raise ValueError("unexpected")
            return item
        @keep
        def f0(n): return n+0
        @keep
        def f1(n): return n+1
        @keep
        def f2(n): return n+2
        @keep
        def f3(n): return n+3
        @keep
        def f4(n): return n+4
        @keep
        def f5(n): return n+5
        @keep
        def f6(n): return n+6
        @keep
        def f7(n): return n+7
        @keep
        def f8(n): return n+8
        @keep
        def f9(n): return n+9
        @keep
        def f10(n): return n+10
        @keep
        def f11(n): return n+11
        @keep
        def f12(n): return n+12
        @keep
        def f13(n): return n+13
        @keep
        def f14(n): return n+14
        @keep
        def f15(n): return n+15
        @keep
        def f16(n): return n+16
        @keep
        def f17(n): return n+17
        @keep
        def f18(n): return n+18
        @keep
        def f19(n): return n+19
        @keep
        def f20(n): return n+20
        @keep
        def f21(n): return n+21
        print(f0(2), f8(1), f15(4), f21(10))
    """,
    "transport-closures": """
        def keep(x):
            print("keep")
            return x
        def wrap(n):
            @keep
            def apply(value):
                return n+value
            return apply
        a=wrap(1)
        b=wrap(7)
        print(a is b, a(9), b(9))
    """,
    "transport-effects": """
        trace=[]
        def keep(x, mark):
            trace.append(mark)
            if mark<0:
                raise ValueError("stop")
            return x
        def call(mark):
            trace.append(mark)
            return mark+3
        print(keep(call(1),call(2)))
        try:
            print(keep(call(7),call(-6)))
        except ValueError as error:
            print(error)
        print(trace)
    """,
    "transport-joined": """
        def keep(item, flag):
            copy = item
            while flag>0:
                old = copy
                flag -= 1
                copy = old
            if flag<0:
                return item
            return copy
        print(keep(3,1), keep("ok",-1), keep(True,2))
    """,
    "transport-mutated": """
        def append_one(x):
            x.append(1)
            return x
        a=[3,4]
        b=[9]
        print(append_one(a) is a, append_one(b) is a)
        print(a,b)
    """,
    "transport-not-alias": """
        def maybe(x,y,on):
            z = x
            if on:
                z=y
            return z
        print(maybe(1,3,True),maybe(8,6,False))
    """,
    "transport-reassign": """
        def change(x,y):
            old=x
            x=y
            return x
        print(change(77,80),change("a","b"))
    """,
    "transport-kwargs": """
        def keep(other, *, value=20):
            print(other)
            return value
        print(keep("default"))
        print(keep(value="abc",other="explicit"))
        print(keep(value=33,other="other"))
    """,
    "transport-generator": """
        def gen(item):
            yield 5
            return item
        g=gen(12)
        print(next(g))
        try:
            next(g)
        except StopIteration as error:
            print(error.value)
    """,
    "transport-records": """
        def keep(x):
            return x
        class X0:
            value=0
        x0=keep(X0())
        class X1:
            value=1
        x1=keep(X1())
        class X2:
            value=2
        x2=keep(X2())
        class X3:
            value=3
        x3=keep(X3())
        class X4:
            value=4
        x4=keep(X4())
        class X5:
            value=5
        x5=keep(X5())
        class X6:
            value=6
        x6=keep(X6())
        class X7:
            value=7
        x7=keep(X7())
        class X8:
            value=8
        x8=keep(X8())
        class X9:
            value=9
        x9=keep(X9())
        class X10:
            value=10
        x10=keep(X10())
        class X11:
            value=11
        x11=keep(X11())
        class X12:
            value=12
        x12=keep(X12())
        class X13:
            value=13
        x13=keep(X13())
        class X14:
            value=14
        x14=keep(X14())
        class X15:
            value=15
        x15=keep(X15())
        class X16:
            value=16
        x16=keep(X16())
        class X17:
            value=17
        x17=keep(X17())
        class X18:
            value=18
        x18=keep(X18())
        class X19:
            value=19
        x19=keep(X19())
        class X20:
            value=20
        x20=keep(X20())
        print(x0.value,x18.value,x20.value, x20 is x0)
    """,
    "transport-objects": """
        class C:
            def __init__(self,n):
                self.n=n
        def keep(x):
            return x
        x0=keep(C(0))
        x1=keep(C(1))
        x2=keep(C(2))
        x3=keep(C(3))
        x4=keep(C(4))
        x5=keep(C(5))
        x6=keep(C(6))
        x7=keep(C(7))
        x8=keep(C(8))
        x9=keep(C(9))
        x10=keep(C(10))
        x11=keep(C(11))
        x12=keep(C(12))
        x13=keep(C(13))
        x14=keep(C(14))
        x15=keep(C(15))
        x16=keep(C(16))
        x17=keep(C(17))
        x18=keep(C(18))
        x19=keep(C(19))
        x20=keep(C(20))
        print(x0.n,x15.n,x20.n,x20 is x0)
    """,
    "transport-alternatives": """
        def first(x,y):return x
        def second(x,y):return y
        def pick(f,x,y):return f(x,y)
        print(pick(first,3,"a"),pick(second,8,"b"))
    """,
    "global-reader-writer": """
        def read(): return len("abc")
        def write():
            global len
            def len(x): return 19
        print(read())
        write()
        print(read())
    """,
    "global-via-method": """
        class A:
            def change(self):
                global len
                def len(x): return 20
            def size(self):
                return len("xx")
        a = A()
        print(a.size())
        a.change()
        print(a.size())
    """,
    "global-private-name": """
        print(__name__, __package__)
        __name__ = "assigned"
        __package__ = "new"
        print(__name__, __package__)
    """,
    "global-conditional-name": """
        def rename(flag):
            global __name__
            print(__name__)
            if flag:
                __name__ = "other"
            print(__name__)
        rename(False)
        rename(True)
        print(__name__)
    """,
    "property-published": """
        def read(self): return 2
        def change(self): return 3
        p = property(read)
        before = p.getter(change)
        print(p.__name__, before.__name__)
        class First:
            one = p
            two = p
        print(p.__name__, before.__name__)
        after = p.getter(change)
        class Last:
            last = p
        print(First.one.__name__, Last.last.__name__, after.__name__)
        print(First().one, Last().last, after.fget(First()))
        try:
            First().one=3
        except AttributeError as e:
            print(e)
    """,
    "property-unnamed": """
        p = property()
        try:
            print(p.__name__)
        except AttributeError as e:
            print(e)
        class C:
            x=p
        print(p.__name__)
        try:
            print(C().x)
        except AttributeError as e:
            print(e)
    """,
    "property-factory-names": """
        def get(self):
            return 7
        def make():
            return property(get)
        first = make()
        second = make()
        print(first.__name__, second.__name__)
        class One:
            left = first
        print(first.__name__, second.__name__)
        class Two:
            right = second
        print(One.left.__name__, Two.right.__name__, One().left, Two().right)
        try:
            Two().right=3
        except AttributeError as e:
            print(e)
    """,
    "property-copy-sequence": """
        def read(self):
            return 2
        def replace(self):
            return 3
        base = property(read)
        class One:
            x = base
        def copy(p):
            return p.getter(replace)
        a=copy(base)
        class Two:
            y = base
        b=copy(base)
        print(a.__name__, b.__name__, base.__name__)
        class Three:
            z = a
        print(a.__name__, b.__name__, base.__name__)
    """,
    "global-fallback-delete": """
        print(len("abc"))
        def len(obj): return 88
        def clear():
            global len
            del len
        print(len("abc"))
        clear()
        print(len("abc"))
    """,
    "global-fallback-conditional": """
        def f(on):
            global len
            if on:
                def len(x): return 42
            print(len("ab"))
        f(False)
        f(True)
    """,
    "global-shadow-rebound": """
        def len(x): return 5
        def set_len():
            global len
            def len(x): return 7
        print(len("a"))
        set_len()
        print(len("a"))
    """,
    "global-shadow-exception": """
        def missing():
            raise ValueError("test")
        try:
            missing()
            def len(x): return 88
        except ValueError:
            print(len("xyz"))
    """,
    "property-get": """
        class Counter:
            def __init__(self, value):
                self.value = value
                self.calls = 0
            @property
            def doubled(self):
                self.calls += 1
                return self.value * 2
        c = Counter(21)
        print(c.doubled, c.calls)
        c.value += 2
        print(c.doubled, c.doubled, c.calls)
        print(type(Counter.doubled) is property, Counter.doubled.fget(c), c.calls)
    """,
    "property-write": """
        class Item:
            def __init__(self, x):
                self.amount = x
            @property
            def amount(self):
                return self._amount
            @amount.setter
            def amount(self, value):
                self._amount = value + 1
                print("set", value)
                return 200
            @amount.deleter
            def amount(self):
                print("delete", self._amount)
                self._amount = -1
        a = Item(4)
        print(a.amount)
        a.amount += 10
        print(a.amount)
        del a.amount
        print(a.amount)
    """,
    "property-inherited": """
        class Base:
            @property
            def size(self):
                return self._n
        class Child(Base):
            @Base.size.setter
            def size(self, x):
                self._n = x * 3
        c = Child()
        c.size = 14
        print(c.size, Child.size.fget is Base.size.fget)
        print(Base.size.fset is None, Child.size.fset.__name__)
        print(Base.size is Child.size)
    """,
    "property-closure": """
        def factory(offset):
            def read(item):
                return item.number + offset
            def write(item, value):
                item.number = value - offset
            class Item:
                x = property(read)
                x = x.setter(write)
            return Item
        C = factory(5)
        a = C()
        a.x = 44
        print(a.x, a.number, C.x.fget(a))
        C.x.fset(a, 19)
        print(a.number, a.x)
    """,
    "property-alias": """
        from builtins import property as field
        def old(obj):
            return obj.value+1
        def new(obj):
            return obj.value*3
        decl = field(old)
        class C:
            before = decl
            after = decl.getter(new)
            value = 8
        print(C().before, C().after)
        print(C.before.fget is old, C.after.fget is new)
        print(C.before.fset is None, C.after.fdel is None)
        print(C.before.__name__, C.after.__name__)
    """,
    "property-no-write": """
        class A:
            @property
            def p(self):
                return 4
        class Child(A):
            pass
        a = Child()
        try:
            a.p = 6
        except AttributeError as exc:
            print(exc)
        try:
            del a.p
        except AttributeError as exc:
            print(exc)
        print(a.p)
    """,
    "property-no-read": """
        class A:
            def put(self, value):
                self.number = value
            x = property(fset=put)
        a = A()
        a.x = 13
        print(a.number)
        try:
            print(a.x)
        except AttributeError as exc:
            print(exc)
    """,
    "property-arguments": """
        def field_read(obj):
            return obj.val + 1
        def field_write(obj, n):
            obj.val = n
        def field_delete(obj):
            obj.val = 0
        class C:
            age = property(field_read, fdel=field_delete, doc="age", fset=field_write)
        a = C()
        a.age = 42
        print(a.age)
        del a.age
        print(a.age)
        print(C.age.fget.__name__, C.age.fset.__name__, C.age.fdel.__name__)
    """,
    "property-throws": """
        class C:
            @property
            def value(self):
                raise ValueError("read")
            @value.setter
            def value(self, n):
                raise IndexError(n)
            @value.deleter
            def value(self):
                raise ValueError("clear")
        x = C()
        try: print(x.value)
        except ValueError as e: print(e)
        try: x.value = 9
        except IndexError as e: print(e)
        try: del x.value
        except ValueError as e: print(e)
    """,
    "property-order": """
        class C:
            def __init__(self):
                self.n = 2
            @property
            def size(self):
                print("read")
                return self.n
            @size.setter
            def size(self, x):
                print("write")
                self.n = x
        def get(c):
            print("object")
            return c
        def value(n):
            print("value")
            return n
        c = C()
        get(c).size = value(4)
        get(c).size += value(6)
        print(c.size)
    """,
    "property-union": """
        class A:
            @property
            def n(self):
                return 10
        class B:
            def __init__(self, n):
                self.n = n
        class C:
            @property
            def n(self):
                return 30
        for obj in [A(),B(20),C()]:
            print(obj.n)
    """,
    "property-override": """
        class Base:
            @property
            def tag(self):
                return 101
        class Child(Base):
            tag = 102
        a = Child()
        a.tag = 103
        print(Base().tag, Child().tag, a.tag)
    """,
    "property-edit-copy": """
        def a(item):
            return 1
        def b(item):
            return 2
        x = property(a)
        edit = x.getter
        y = edit(b)
        print(edit.__self__ is x, x is not y)
        class C:
            left = x
            right = y
        print(C().left, C().right)
        print(C.right.getter(None).fget is b)
    """,
    "property-dynamic-prefix": """
        class Item:
            def __init__(self, text):
                self._prefix = text
            @property
            def prefix(self):
                return self._prefix
            @prefix.setter
            def prefix(self, text):
                self._prefix = text
        class Group:
            def __init__(self, children):
                self.children = children
            @property
            def prefix(self):
                if self.children:
                    return self.children[0].prefix
                return ""
            @prefix.setter
            def prefix(self, text):
                if self.children:
                    self.children[0].prefix = text
        a = Item("start")
        b = Group([a])
        print(b.prefix)
        b.prefix = "end"
        print(a.prefix, b.prefix)
    """,
    "property-ambient": """
        import sys
        class C:
            @property
            def message(self):
                return str(sys.exception())
            @message.setter
            def message(self, ignored):
                print(str(sys.exception()))
        a = C()
        try:
            raise ValueError("inside")
        except ValueError:
            print(a.message)
            a.message = "x"
    """,
    "property-shadow": """
        def property(fn):
            return fn
        class X:
            @property
            def x(self):
                return 3
        print(X().x())
    """,
    "property-blocked-call": """
        class C:
            @property
            def x(self):
                return 3
        try:
            print(C.x(C()))
        except TypeError as exc:
            print(exc)
    """,
    "descriptor-not-present": """
        def run(x):
            return x
        class C:
            work = run
        try:
            print(C.work.__self__)
        except AttributeError as exc:
            print(exc)
        try:
            print(C().work.__wrapped__)
        except AttributeError as exc:
            print(exc)
        try:
            print(staticmethod(run).__self__)
        except AttributeError as exc:
            print(exc)
    """,
    "call-arity-variant": """
        def one(x):
            return x + 1
        def two(x, y):
            return x * y
        def effect():
            print("argument")
            return 41
        for i in range(4):
            f = two if i % 2 else one
            try:
                print(f(effect()))
            except TypeError as exc:
                print(exc)
    """,
    "call-keyword-variant": """
        def left(a):
            return a * 2
        def right(b):
            return b * 3
        for f in [left, right]:
            try:
                print(f(a=9))
            except TypeError as exc:
                print(exc)
    """,
    "call-wrong-count": """
        def f(a, b, /, c=3, *, n):
            print("body")
        try: f()
        except TypeError as e: print(e)
        try: f(a=1)
        except TypeError as e: print(e)
        try: f(1, b=2, a=1)
        except TypeError as e: print(e)
        try: f(1, 2)
        except TypeError as e: print(e)
        try: f(1, 2, c=3, cc=2)
        except TypeError as e: print(e)
        try: f(1, 2, 4, 4, 5, n=2)
        except TypeError as e: print(e)
        try: f(1, 2, 4, c=5)
        except TypeError as e: print(e)
    """,
    "call-missing-keywords": """
        def f(*, a, b=2, c, d, e):
            return a
        try:
            f(c=2)
        except TypeError as exc:
            print(exc)
        def g():
            return 7
        try:
            g(1)
        except TypeError as e:
            print(e)
    """,
    "call-invalid-bound": """
        class A:
            def f(self, item):
                print(item)
            @classmethod
            def g(cls):
                return cls
            @staticmethod
            def h():
                print("error")
        try: A().f()
        except TypeError as e: print(e)
        try: A.g(3)
        except TypeError as e: print(e)
        try: A.h(1)
        except TypeError as e: print(e)
    """,
    "factory-owner": """
        class Root:
            value = 2
            @classmethod
            def scale(cls, x=3):
                return cls.value * x
        class Child(Root):
            value = 7
        print(Root.scale(), Child.scale(x=6))
        print(Root().scale(9), Child().scale())
        print(Child.scale.__self__ is Child, Child().scale.__self__ is Child)
        print(Child.scale == Child().scale, Child.scale == Root.scale)
    """,
    "factory-subclass": """
        class Parent:
            def __init__(self, x):
                self.x = x
            @classmethod
            def make(cls, x):
                return cls(x)
        class Derived(Parent):
            def get(self):
                return self.x + 1
        a = Parent.make(13)
        b = Derived.make(41)
        print(type(a).__name__, a.x, type(b).__name__, b.get())
    """,
    "factory-stored": """
        class Base:
            @classmethod
            def answer(cls):
                return cls.__name__
        class A(Base):
            pass
        class B(Base):
            pass
        def choose(x):
            if x:
                return A.answer
            return B().answer
        for k in range(4):
            f = choose(k % 2)
            print(f(), f.__self__.__name__, f.__func__.__name__)
    """,
    "descriptor-static": """
        class Test:
            @staticmethod
            def calc(x, y=4):
                return x + y
            raw = calc(5)
        class Sub(Test):
            pass
        print(Test.raw, Test.calc(6), Sub().calc(1, y=9))
        print(Test.calc is Sub.calc, Test.calc is Sub().calc)
        print(Test.calc.__qualname__, type(Test.calc).__name__)
    """,
    "descriptor-alias": """
        import builtins
        stat = builtins.staticmethod
        cl = classmethod
        class C:
            @stat
            def identity(x):
                return x
            @cl
            def owner(cls):
                return cls
        print(C().identity(8), C.owner() is C, C().owner() is C)
    """,
    "descriptor-raw": """
        def f(x):
            return x * 2
        s = staticmethod(f)
        c = classmethod(f)
        print(s(4), s.__name__, c.__qualname__)
        print(s.__func__ is f, c.__func__ is f)
        print(s.__wrapped__ is f, c.__wrapped__ is f)
        print(type(s) is staticmethod, type(c) is classmethod)
        print(isinstance(s, staticmethod), isinstance(c, classmethod))
    """,
    "descriptor-cell": """
        def build(n):
            class Scale:
                factor = 5
                @classmethod
                def one(cls, x=2):
                    return x + n * cls.factor
                @staticmethod
                def two(x):
                    return x + n
                def three(self):
                    return self.factor + n
            return Scale
        C = build(9)
        x = C()
        print(x.one(), C.two(100), x.three())
        f = x.one
        print(f(3), f.__func__(C), f.__self__ is C)
        g = x.three
        print(g.__self__ is x, g.__func__(x))
    """,
    "descriptor-fields": """
        def f(x):
            return x + 1
        class Box:
            @classmethod
            def run(cls, x):
                return x * 10
        a = Box()
        b = Box()
        a.run = f
        print(a.run(7), b.run(7), Box.run(7))
        del a.run
        print(a.run(7))
        a.run = staticmethod(f)
        print(type(a.run).__name__, a.run(8))
    """,
    "descriptor-plain": """
        class A:
            def run(self, z=2):
                return self.x * z
        class B(A):
            x = 6
        b = B()
        x = b.run
        print(x.__self__ is b, x.__func__ is A.run, x.__func__(b, 5))
        print(x(), x.__qualname__)
    """,
    "descriptor-switch": """
        class C:
            def f(self, x):
                return x + 1
        a = C()
        def g(x):
            return x + 2
        def h(owner, x):
            return x + 3
        print(a.f(3))
        C.f = staticmethod(g)
        print(a.f(4))
        C.f = classmethod(h)
        print(a.f(5))
    """,
    "descriptor-alternatives": """
        class C:
            pass
        def f(x):
            return x + 1
        def g(x):
            return x * 3
        for k in range(3):
            C.m = staticmethod(f if k else g)
            print(C().m(10))
    """,
    "descriptor-implicit": """
        def build(cls, x):
            return cls.__name__ + x
        class A:
            __class_getitem__ = build
        class B(A):
            pass
        print(B.__class_getitem__("!"), A().__class_getitem__("?"))
        print(B.__class_getitem__.__self__ is B)
        B.__class_getitem__ = build
        print(B().__class_getitem__.__self__.__class__.__name__)
    """,
    "descriptor-implicit-new": """
        class A:
            def __new__(cls, k):
                return cls.__name__ + k
        class B(A):
            pass
        print(type(A.__new__).__name__, B.__new__(B, "*"))
    """,
    "descriptor-shadowed": """
        def staticmethod(f):
            return f
        class C:
            x = 13
            @staticmethod
            def run(self, n):
                return n + self.x
        print(C().run(42))
    """,
    "descriptor-saved-owner": """
        class Left:
            x = 5
            @classmethod
            def f(cls):
                return cls.x
        class Right:
            x = 7
            other = Left.f
        print(Right().other(), Right.other.__self__ is Left)
    """,
    "descriptor-no-chain": """
        class C:
            value = 3
            def one(self, x):
                return self.value + x
        a = C()
        def f(z):
            return z + 10
        x = a.one
        a.one = f
        print(x(3), a.one(3))
        C.one = staticmethod(f)
        print(x(3), C().one(3))
    """,
    "reuse-loop": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def run(xs):
            for n in xs:
                print(rec(n))
        run([0, 0, 1, 1, 7, 7, 6, 5, 0, 8])
    """,
    "reuse-tuple": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def use(row):
            x, n = row
            return rec(n)
        def act(items):
            for row in items: print(use(row))
            print(sum(map(use, items)))
        act([(0, 5), (1, 5), (2, 6), (3, 6), (4, 8)])
    """,
    "reuse-keyword": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def use(first, second):
            return rec(first) + rec(second)
        def act(ns):
            for n in ns: print(use(second=5, first=n))
        act([6, 7, 6, 7, 7, 8])
    """,
    "reuse-key-branch": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def choose(t):
            x, n = t
            if x < 0: return -rec(n)
            return rec(n)
        def act(items):
            print(sum(map(choose, items)))
        act([(0, 9), (-1, 9), (-1, 9), (1, 9), (-2, 8)])
    """,
    "reuse-recursive-positions": """
        def count(n, add):
            if not n: return add
            return count(n-1, add+2)
        def act(items):
            for a, b in items:
                print(count(a, b))
        act([(12, 1), (12, 2), (11, 2), (11, 2), (0, -3)])
    """,
    "reuse-dead-failure": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def check(row):
            ignored, depth = row
            unused = 8 // ignored
            return rec(depth)
        def act(rows):
            for row in rows:
                try:
                    print(check(row))
                except ZeroDivisionError: print("error")
        act([(1, 7), (0, 7), (0, 7), (1, 7), (2, 7)])
    """,
    "reuse-map-retry": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def check(row):
            i, n = row
            return rec(n) // i
        def act(rows):
            it = map(check, rows)
            for i in range(6):
                try: print(next(it))
                except ZeroDivisionError: print("zero")
        act([(1, 8), (1, 8), (0, 8), (0, 8), (2, 8), (1, 8)])
    """,
    "reuse-join": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def select(row):
            if row[0] > 0:
                x = row[1]
            else:
                x = row[2]
            return rec(x)
        def act(rows):
            for row in rows: print(select(row))
        act([(0, 2, 4), (1, 2, 4), (1, 5, 4), (1, 5, 8), (0, 5, 8)])
    """,
    "reuse-input-effects": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def trace(i):
            print("input", i)
            return 6
        def act():
            for i in range(4): print(rec(trace(i)))
        act()
    """,
    "reuse-global-mutation": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        state = [1]
        def read(n): return rec(n) + state[0]
        def act():
            it = map(read, [7, 7, 7, 7])
            for i in range(4):
                state[0] = i
                print(next(it))
        act()
    """,
    "reuse-callback-effects": """
        def observed(n):
            if n: return observed(n-1) + 1
            print("hit")
            return 0
        print(sum(map(observed, [6, 6, 6])))
    """,
    "reuse-cursor-identity": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def act():
            a = map(rec, [6, 6, 7])
            b = map(rec, [8, 8, 8])
            c = a
            print(next(a), next(b), next(c), next(b), next(a), next(b))
        act()
    """,
    "reuse-bool": """
        def even(n):
            if n == 0: return True
            return not even(n-1)
        def run():
            for n in [1, 1, 2, 2, 3, 4, 0, 0]: print(even(n))
        run()
    """,
    "reuse-map-key-order": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def read(a, b):
            return rec(a) + b
        it = map(read, [4,4,4,6,6,6], [1,2,3,1,1,2])
        for result in it: print(result)
    """,
    "reuse-signed-extremes": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def read(x):
            return rec(6) + (1 if x else 0)
        def act(rows):
            for x in rows: print(read(x))
        act([0, 1 << 61, 0, -(1 << 62), 0])
    """,
    "reuse-limit": """
        def rec(n):
            if n <= 1: return n
            return rec(n - 1) + rec(n - 2)
        def read(n):
            return (rec(n) << 62) >> 62
        def act(items):
            for x in items: print(read(x))
        act([0,0,1,1,2,2])
    """,
    "region-many-blocks": """
        class Link:
            def __init__(self, tail):
                self.tail = tail
        def build(n):
            if not n: return Link(None)
            return Link(build(n-1))
        def count(head):
            if head.tail is None: return 1
            return 1 + count(head.tail)
        def consume(a, b):
            x = build(a)
            y = build(b)
            print(count(y), count(x), count(x) + count(y))
        consume(680, 280)
        consume(63, 64)
        consume(320, 319)
    """,
    "region-branch": """
        class Branch:
            def __init__(self, left=None, right=None):
                self.left = left
                self.right = right
        def make(n):
            if n: return Branch(make(n-1), make(n-1))
            return Branch()
        def size(node):
            left, right = node.left, node.right
            if left is None: return 1
            return 1 + size(left) + size(right)
        def read(n):
            return size(make(n))
        print(read(3), read(6), read(11), read(12))
    """,
    "region-mutual": """
        class Pair:
            def __init__(self, tail, odd):
                self.tail = tail
                self.odd = odd
        def red(n):
            return Pair(blue(n-1), True) if n else Pair(None, True)
        def blue(n):
            return Pair(red(n-1), False) if n else Pair(None, False)
        def visit(head):
            here = head.odd
            head.odd = not here
            if head.tail is None: return int(here)
            return here + visit(head.tail)
        def run(n):
            a = red(n)
            print(visit(a), visit(a))
        run(400)
    """,
    "region-unwind": """
        class Node:
            def __init__(self, other, n):
                self.other = other
                if n == 420:
                    raise ValueError("too long")
        def build(n):
            if n: return Node(build(n-1), n)
            return Node(None, n)
        def depth(node):
            if node.other is None: return 1
            return 1 + depth(node.other)
        def run(n):
            return depth(build(n))
        for n in (412, 420, 42, 470, 320):
            try:
                print(run(n))
            except ValueError as exc:
                print(str(exc))
    """,
    "region-nested-default": """
        class Link:
            def __init__(self, tail):
                self.tail = tail
        def build(n):
            if not n: return Link(None)
            return Link(build(n-1))
        def count(head):
            if head.tail is None: return 1
            return 1 + count(head.tail)
        def run(n):
            x = build(n)
            def saved(value=x):
                return count(value)
            return saved
        f = run(350)
        g = run(620)
        print(g(), f())
    """,
    "region-return-tuple": """
        class Link:
            def __init__(self, tail):
                self.tail = tail
        def build(n):
            if not n: return Link(None)
            return Link(build(n-1))
        def count(head):
            if head.tail is None: return 1
            return 1 + count(head.tail)
        def wrapper(n): return ((build(n),),)
        def run(m, n):
            a = wrapper(m)
            b = wrapper(n)
            print(count(a[0][0]), count(b[0][0]))
        run(340, 333)
    """,
    "region-external-write": """
        class Link:
            def __init__(self, tail):
                self.tail = tail
        def build(n):
            if not n: return Link(None)
            return Link(build(n-1))
        def count(head):
            if head.tail is None: return 1
            return 1 + count(head.tail)
        def change(node, n):
            node.tail = build(n)
        def read(n):
            root = build(5)
            change(root, n)
            print(count(root))
        read(360)
    """,
    "region-rebind-init": """
        class Link:
            def __init__(self, tail):
                self.tail = tail
        def build(n):
            if not n: return Link(None)
            return Link(build(n-1))
        def count(head):
            if head.tail is None: return 1
            return 1 + count(head.tail)
        def reset(node, n):
            node.__init__(build(n))
        def read(n):
            root = build(5)
            reset(root, n)
            print(count(root))
        read(388)
    """,
    "region-yield": """
        class Link:
            def __init__(self, tail):
                self.tail = tail
        def build(n):
            if not n: return Link(None)
            return Link(build(n-1))
        def count(head):
            if head.tail is None: return 1
            return 1 + count(head.tail)
        def produce(n):
            head = build(n)
            yield count(head)
            yield count(head)
        a = produce(353)
        b = produce(361)
        print(next(a), next(b), next(a), next(b))
    """,
    "record-send-to-sequence": """
        class FalseRecord:
            def __bool__(self):
                print("not a truth test")
                return False
        def g():
            yield from [1,2,3]
        p=g()
        print(next(p),p.send(None))
        try:p.send(FalseRecord())
        except AttributeError as e:print(e)
        print(next(p,None))
    """,
    "record-send-first": """
        class Node:
            def __init__(self,x):self.x=x
            def __bool__(self):raise ValueError("truth called")
        def gen():
            child=yield None
            if child is not None:yield child.x
        it=gen()
        try:it.send(Node(0))
        except TypeError as e:print(e)
        print(it.send(None),it.send(Node(8)))
    """,
    "generator-late-field-via-bound-call": """
        class Entry:
            def __init__(self):self.cursor=self.begin()
            def begin(self):
                self.x=23
                yield self
        obj=Entry()
        try:print(obj.x)
        except AttributeError:print("absent")
        print(next(obj.cursor) is obj,obj.x)
    """,
    "map-early-in-generator": """
        def gen():
            yield next(map(read,[9]))
        def read(i):return i*factor
        it=gen()
        try:print(next(it))
        except NameError:print("missing")
        factor=7
        print(next(gen()))
    """,
    "map-early-via-method": """
        class C:
            def get(self,x):return x+offset
        read=map(C().get,[5,6]).__next__
        try:print(read())
        except NameError:print("unknown")
        offset=8
        print(read())
    """,
    "map-early-global": """
        def f(x):return late+x
        p=map(f,[1,2])
        try:print(next(p))
        except NameError:print("missing")
        late=7
        print(next(p))
    """,
    "map-early-global-indirect": """
        def value():return late
        def f(x):return value()
        p=map(f,range(2))
        try:print(list(zip(p)))
        except NameError:print("missing")
        late=7
        print(list(p))
    """,
    "generator-early-global": """
        def f():
            yield late
        p=f()
        try:print(next(p))
        except NameError:print("missing")
        late=8
        print(next(f()))
    """,
    "generator-late-global": """
        def f():
            yield late
        p=f()
        late=5
        print(next(p))
    """,
    "generator-published-self": """
        def publish(s):
            s.value=42
            yield 3
        class A:
            def __init__(self):
                self.g=publish(self)
        a=A()
        try:print(a.value)
        except AttributeError:print("missing")
        print(next(a.g),a.value)
    """,
    "generator-sends-self": """
        def f():
            s=yield 1
            try:print(s.x)
            except AttributeError:print("missing")
            yield 2
        p=f()
        class Box:
            def __init__(self):
                print(p.send(self))
                self.x=3
        print(next(p))
        print(Box().x)
    """,
    "map-captured-self": """
        class Box:
            def __init__(self):
                try:print(next(map(self.read,[0])))
                except AttributeError:print("missing")
                self.x=4
            def read(self,i):return self.x+i
        print(Box().x)
    """,
    "constructor-alternatives": """
        class Node:
            def __init__(self,child=None):
                self.child=child
                if child is not None:
                    self.extra=child
        def walk(node):
            while node is not None:
                try:print(node.extra is node.child)
                except AttributeError:print("leaf")
                node=node.child
        walk(Node(Node()))
    """,
    "map-bare-next": """
        it=iter([3])
        def f(x):
            if x==1:return next(it)
            return x
        m=map(f,[1,1,2])
        print(list(m))
        print(next(m))
    """,
    "map-bound-next": """
        it=iter([4])
        def f(x):return it.__next__()
        p=map(f,range(3))
        print(list(p),next(p,9))
    """,
    "map-specialization": """
        def twice(x):return x*2
        def build(f,stream):return map(f,stream)
        a=build(twice,range(4))
        b=build(len,["hi",""])
        print(list(a),list(b))
    """,
    "map-via-caller-context": """
        import sys
        def f(x):
            if x==1:raise StopIteration("halt")
            return sys.exception() is not None
        def build(x):return map(f,x)
        def run(m):return list(m)
        m=build([0,1,2])
        try:raise ValueError("here")
        except ValueError:print(run(m))
        print(run(m))
    """,
    "map-nested-completion": """
        def gen():
            yield -3
            return "finish"
        m=map(int,map(abs,gen()))
        print(next(m))
        try:m.__next__()
        except StopIteration as e:print(e)
    """,
    "map-sequence-completion": """
        def gen():
            yield -2
            return [3,4]
        m=map(abs,gen())
        print(next(m))
        try:next(m)
        except StopIteration as e:print(e)
    """,
    "map-exception-int": """
        try:int(None)
        except TypeError as e:print(e)
        a=map(int,[2,None,3])
        print(next(a))
        try:next(a)
        except TypeError as e:print(e)
        print(next(a))
    """,
    "map-method-next": """
        p=map(abs,[-2,7])
        it=p.__iter__()
        print(p is it,it.__next__())
        read=p.__next__
        print(read())
        try:read()
        except StopIteration:print("done")
    """,
    "cursor-method-next": """
        p=iter([3,4])
        read=p.__next__
        print(p.__iter__() is p,read(),next(p))
        print(list(p))
        print(zip("ab","xy").__next__())
        print(enumerate("ab",4).__next__())
    """,
    "map-bad-input": """
        try:
            p=map(abs,None)
            print("wrong")
        except TypeError as e:print(e)
        try:map(sum,[1],3)
        except TypeError as e:print(e)
    """,
    "map-not-callable": """
        p=map(None,[1,2])
        print("made")
        try:next(p)
        except TypeError as e:print(e)
        print(list(map(None,[])))
    """,
    "map-none-result": """
        def display(i):print(i)
        print(list(map(display,[1,2,3])))
    """,
    "map-outer-stop": """
        def f(x):raise StopIteration("carry")
        m=map(int,map(f,[1]),strict=True)
        try:next(m)
        except StopIteration as e:print("stopped",e)
    """,
    "map-delayed-fill": """
        def f(x):return x+1
        s=[]
        p=map(f,s)
        s.append(7)
        print(next(p))
    """,
    "map-generator-stop": """
        def g():
            yield 4
            return 9
        m=map(abs,g())
        print(next(m))
        try:next(m)
        except StopIteration as e:print("stopped",e)
        print(next(m,None))
    """,
    "map-different-closures": """
        def build(k):
            def worker(i):
                return i*k
            return map(worker,range(9))
        p=build(2)
        q=build(3)
        print(list(p),list(q))
    """,
    "map-no-capture": """
        def f(x):
            return x*2
        def start(f):return map(f,[3,4])
        print(list(start(f)))
    """,
    "map-strict-late-raise": """
        def f(x):
            if x==1:raise RuntimeError("bad")
            return x
        it=iter([1,2,3])
        m=map(f,it,strict=True)
        try:next(m)
        except RuntimeError as e:print(e)
        print(next(m),list(m))
    """,
    "map-through-yield": """
        def g():
            p=map(lambda a,b:a-b,range(4),range(4,8))
            yield next(p)
            yield sum(p)
        print(list(g()))
    """,
    "map-lazy-alias": """
        def add(a,b):print("call",a,b);return a+b
        mapper=map
        it=iter([1,2,3,4,5])
        m=mapper(add,it,it)
        print(type(m) is map, isinstance(m,map),iter(m) is m)
        print(next(m))
        print(list(m),next(it,0),next(m,None))
    """,
    "map-mutating": """
        seq=[1,2]
        def f(i):
            if i==1:seq.append(3)
            return i+i
        m=map(f,seq)
        print(len(seq))
        print(list(m),seq)
    """,
    "map-unused": """
        def f(x):return nonexistent(x)
        m=map(f,[1])
        print(type(m) is map)
    """,
    "map-empty": """
        def never_called(x):return missing(x)
        print(list(map(never_called,[])))
        print(next(map(never_called,()),42))
    """,
    "map-optional-strict": """
        def plus(a,b):return a+b
        def run(flag):
            left=iter([1,2,3])
            right=iter([4])
            m=map(plus,left,right,strict=flag)
            try:print(list(m))
            except ValueError as e:print(e)
            print(next(left),next(right,None))
        run(False)
        run(True)
    """,
    "map-strict-long": """
        def f(a,b,c):return a+b+c
        it=iter([3,4,5])
        m=map(f,[1],[2],it,strict=True)
        print(next(m))
        try:next(m)
        except ValueError as e:print(e)
        print(next(it),next(m,None))
    """,
    "map-strict-short": """
        def f(a,b,c):return a+b+c
        it=iter([3,4,5])
        m=map(f,[1,2],it,[9],strict=True)
        try:print(list(m))
        except ValueError as e:print(e)
        print(next(it),next(m,None))
    """,
    "map-strict-hook": """
        class Flag:
            def __bool__(self):
                print("flag")
                return True
        m=map(abs,[-1,2],strict=Flag())
        print("constructed")
        print(list(m))
    """,
    "map-strict-exception": """
        def bad():
            yield 1
            raise KeyError("x")
        def f(a,b):return a+b
        m=map(f,[5],bad(),strict=True)
        print(next(m))
        try:next(m)
        except KeyError as e:print(e)
        print(next(m,None))
    """,
    "map-continue": """
        def f(x):
            if x==1:raise ValueError("oops")
            return -x
        m=map(f,range(4))
        print(next(m))
        try:next(m)
        except ValueError as e:print(e)
        print(list(m))
    """,
    "map-stop": """
        def f(x):
            if x%2==0:raise StopIteration(x)
            return -x
        m=map(f,range(6))
        try:next(m)
        except StopIteration as e:print("caught",e)
        print(next(m),next(m,None),list(m),list(m))
    """,
    "map-nested-stop": """
        def f(x):
            if x==1:raise StopIteration("inner")
            return x
        m=map(abs,map(f,[1,2]))
        try:next(m)
        except StopIteration as e:print(e)
        print(list(m))
    """,
    "map-nested-fold": """
        def add(a,b):return a+b
        print(sum(map(abs,map(add,[1,2,3],[-5,-4,-3]))))
        print(any(map(bool,[0,1])))
    """,
    "map-pairs": """
        def add(t,h=abs):
            a,b=t
            return h(a-b)
        def chunks():
            yield [(2,1),(8,6)]
            yield [(11,10)]
        print(sum(map(add,[(1,2),(3,5)])))
        for c in chunks():print(sum(map(add,c)))
    """,
    "map-closure": """
        def build(k):
            def make(x,n=3):
                return x*n+k
            m=map(make,range(4))
            k=5
            return m
        print(list(build(2)))
    """,
    "map-method": """
        class Adder:
            def __init__(self,k):self.k=k
            def inc(self,i):return i+self.k
        a=Adder(4)
        m=map(a.inc,[0,5])
        a.k=7
        print(list(m))
    """,
    "map-callable": """
        class Adder:
            def __init__(self,k):self.k=k
            def __call__(self,i):return i+self.k
        print(list(map(Adder(9),[1,2])))
    """,
    "map-context": """
        import sys
        def f(i):return sys.exception() is None
        def consume(m):return next(m)
        m=map(f,range(3))
        try:raise KeyError("active")
        except KeyError:print(consume(m))
        print(consume(m),list(m))
    """,
    "map-invalid": """
        try:map(int)
        except TypeError as e:print(e)
        try:map(abs,[1],unexpected=True)
        except TypeError as e:print(e)
    """,
    "map-generator": """
        def g():
            yield from map(lambda x:x+1,range(3))
        print(list(g()))
    """,
    "map-may-union": """
        def f(x):return x+2
        def h(x):return x-1
        def apply(p):
            op=f if p else h
            return list(map(op,range(3)))
        print(apply(True),apply(False))
    """,
    "map-constructor": """
        class Box:
            def __init__(self,x):
                self.x=x
        m=map(Box,[2,3])
        a=next(m)
        b=next(m)
        print(a.x,b.x,a is b)
    """,
    "map-defaults": """
        def init():
            print("init")
            return 6
        def apply(x,i=init()):return x+i
        print(list(map(apply,[1,2,3])))
    """,
    "map-shared-generator": """
        def seq():
            yield 1
            yield 2
            yield 3
        it=seq()
        print(next(it))
        print(list(map(abs,it)),next(it,0))
    """,
    "generator-empty-raise": """
        def g():
            if False:
                yield 1
            return 4
        p=g()
        try:
            next(p)
        except StopIteration as e:
            print("result",e)
        print(next(p,"done"))
    """,
    "generator-empty-method": """
        def g():
            if False:
                yield 10
            return 4
        p=g()
        try:
            p.send(None)
        except StopIteration as e:
            print("result",e)
        print(p.close())
    """,
    "generator-empty-iteration": """
        def nothing():
            print("body")
            if False:
                yield "bad"
        print(list(nothing()))
        for x in nothing():
            print("no")
        print("done")
    """,
    "generator-real-none": """
        def g():
            yield
            yield 5
        def h():
            x=yield from g()
            yield x
        print(list(h()))
    """,
    "delegate-tuple-result": """
        def child():
            yield "go"
            return 4,8
        def parent():
            result=yield from child()
            print(result)
            if result is not None:
                yield result[0]
        print(list(parent()))
    """,
    "delegate-cycle-list": """
        def relay(seq):
            i=0
            while i<2:
                yield from seq
                i+=1
        a=[3,4]
        it=relay(a)
        print(next(it))
        a.append(5)
        print(list(it))
    """,
    "delegate-nested-empty": """
        def g():
            if False:
                yield 7
            return 41
        def h():
            a=yield from g()
            return a
        def k():
            x=yield from h()
            yield x
        print(list(k()))
    """,
    "delegate-generator-instance": """
        class Source:
            def __init__(self,a):
                self.a=a
            def child(self):
                yield self.a
                self.a+=4
                return self.a
            def relay(self):
                value=yield from self.child()
                yield value
        a=Source(7)
        print(list(a.relay()),a.a)
    """,
    "delegate-global-method": """
        def child():
            yield 4
            return 12
        def outer():
            one=yield from child()
            two=yield from child()
            yield one,two
        g=outer()
        n=g.__next__
        print(n(),n(),n(),next(g,-1))
    """,
    "delegate-empty-close": """
        def g():
            try:
                yield from ()
            finally:
                print("finished")
        it=g()
        print(it.close(),next(it,4))
        print(next(g(),9))
    """,
    "delegate-seq-abandon": """
        def relay(src):
            try:
                yield from src
            finally:
                print("outer")
        g=relay([1,2,3])
        print(next(g),g.close(),next(g,0))
    """,
    "delegate-list-return-exception": """
        def child():
            yield 4
            return ["a","b"]
        g=child()
        print(next(g))
        try:
            next(g)
        except StopIteration as e:
            print(e)
    """,
    "delegate-empty-only": """
        def empty():
            return (yield from [])
        p=empty()
        print(next(p,7),next(p,9))
    """,
    "generator-dead-branch": """
        def g():
            if False:
                yield "dead"
            print("runs")
            return 88
        def relay():
            x=yield from g()
            print(x)
            yield True
        print("start")
        print(next(g(),None))
        print(list(relay()))
    """,
    "delegate-list-return": """
        def child():
            yield 4
            return [3,11]
        def relay():
            value=yield from child()
            if value is not None:
                value[0]+=1
            yield value
        print(list(relay()))
    """,
    "delegate-handler": """
        import sys
        def leaf():
            print("leaf",sys.exception())
            yield 1
            print("leaf",sys.exception())
        def relay():
            try:
                raise ValueError("active")
            except ValueError:
                yield from leaf()
            print("outer",sys.exception())
        g=relay()
        print(next(g))
        try:
            raise TypeError("later")
        except TypeError:
            print(next(g,-1))
    """,
    "delegate-context-switch": """
        import sys
        def gen():
            print(sys.exception())
            yield 3
            print(sys.exception())
            yield 5
        def wrap():
            yield from gen()
        g=wrap()
        try:
            raise ValueError("first")
        except ValueError:
            print(next(g))
        try:
            raise TypeError("second")
        except TypeError:
            print(next(g))
        print(next(g,0))
    """,
    "delegate-return-error": """
        def bad():
            yield 8
            raise StopIteration("not a return")
        def outer():
            try:
                yield from bad()
            except RuntimeError as e:
                print(e)
                yield 9
        print(list(outer()))
    """,
    "delegate-close-error": """
        def source():
            try:
                yield 5
            finally:
                raise ValueError("cannot close")
        def relay():
            try:
                yield from source()
            except ValueError as e:
                print("caught",e)
                return 17
        p=relay()
        print(next(p),p.close(),next(p,-1))
    """,
    "delegate-reentry": """
        def child():
            try:
                yield next(p)
            except ValueError as e:
                print(e)
                yield 8
        def relay():
            yield from child()
        p=relay()
        print(next(p),next(p,-1))
    """,
    "delegate-sequence-effects": """
        def get(x):
            print("get",x)
            return x
        def stream(xs):
            for x in xs:
                yield from get(x)
        print(list(stream([[2,7],[12,3]])))
    """,
    "delegate-zip": """
        def stream(n):
            yield from zip(range(n),"abcdef")
        print(list(stream(3)))
    """,
    "delegate-sent-text": """
        def child():
            value=yield "?"
            if value is not None:
                yield value+"!"
        def outer():
            yield from child()
        p=outer()
        print(next(p),p.send("ok"),next(p,"done"))
    """,
    "delegate-return-wide": """
        def leaf():
            yield 71
            return 9223372036854775807
        def wrap():
            result=yield from leaf()
            if result is not None:
                yield result//17
        print(list(wrap()))
    """,
    "delegate-plain-close": """
        def parent(it):
            try:
                yield from it
            finally:
                print("cleanup")
        it=iter([3,8,9])
        g=parent(it)
        print(next(g),g.close(),next(it))
    """,
    "delegate-send-ascii": """
        def gen(text):
            yield from text
        def run(text):
            g=gen(text)
            print(next(g))
            try:
                g.send(True)
            except AttributeError as e:
                print(e)
        run("a")
        run("π")
    """,
    "format-list-nested": """
        a=[("a","é"),("猫","y")]
        b=[a,a]
        print(b)
        print(str(b),repr(b),ascii(b))
        print(f"{b!a}")
    """,
    "format-list-values": """
        a=[1,2,3]
        b=[4,8]
        print(a,b,[])
        a.append(4)
        print(str(a),repr(a),ascii(a))
        print([None,True,7,"aa",b"hi"])
        print([1.5,-0.0])
    """,
    "format-list-growth": """
        a=[]
        for i in range(120):
            a.append(i-11)
        print(repr(a))
        print(len(str(a)),ascii([a,a]))
    """,
    "format-list-inline": """
        def result(x):
            a=[x,3,4]
            print(repr(a))
            a[0]=9
            return str(a)
        print(result(8))
    """,
    "format-list-wide": """
        a=[(1<<62)+1,-(1<<62)]
        print(repr(a),str(a),ascii(a))
    """,
    "format-utf8-list": """
        a=["π", "a\\nb", "e'f", 's"t', "\\x00\\x01", "🚲"]
        print(a)
        print(ascii(a))
        print((a,"猫"))
    """,
    "delegate-sequences": """
        def values(a):
            q=yield from a
            print("list",q)
            yield from range(2,7,2)
            yield from (11,12)
            yield from "dog"
        print(list(values([9,4])))
    """,
    "delegate-return": """
        def child(n):
            yield n-1
            yield n
            return n+1
        def parent():
            result=yield from child(5)
            print("finish",result)
            if result is not None:
                yield result+2
        p=parent()
        print(next(p),next(p))
        print(next(p),next(p,-1),next(p,-2))
    """,
    "delegate-exhausted": """
        def child():
            yield 8
            return 12
        def parent(it):
            x=yield from it
            y=yield from it
            print("completed",x,y)
        it=child()
        for y in parent(it):
            print("item",y)
        print(next(it,-1))
    """,
    "delegate-send": """
        def leaf(n):
            x=yield n
            if x is not None:
                yield n+x
            return x
        def inner():
            return (yield from leaf(4))
        def outer():
            value=yield from inner()
            yield value
        g=outer()
        print(next(g),g.send(6),next(g),next(g,-1))
    """,
    "delegate-throw-yield": """
        def child():
            try:
                yield 6
            except ValueError as e:
                print("child",e)
                yield 7
            return "end"
        def parent():
            value=yield from child()
            print("parent",value)
            yield 9
        p=parent()
        print(next(p),p.throw(ValueError("recover")),next(p),next(p,0))
    """,
    "delegate-throw-return": """
        def leaf():
            try:
                yield 7
            except TypeError:
                return 91
        def relay():
            result=yield from leaf()
            yield result
        p=relay()
        print(next(p),p.throw(TypeError),next(p,-1))
    """,
    "delegate-throw-through": """
        def leaf():
            try:
                yield 1
            finally:
                print("inner")
        def parent():
            try:
                yield from leaf()
            except ValueError as e:
                print("caught",e)
                yield 9
            finally:
                print("outer")
        p=parent()
        print(next(p),p.throw(ValueError("hi")),next(p,0))
    """,
    "delegate-close": """
        def leaf():
            try:
                yield 1
            finally:
                print("inner")
        def outer():
            try:
                yield from leaf()
            finally:
                print("outer")
        p=outer()
        print(next(p),p.close(),p.close(),next(p,-1))
    """,
    "delegate-exit": """
        def child():
            try:
                yield 1
            except GeneratorExit as e:
                print("in delegate",str(e))
                return 31
        def relay():
            try:
                p=yield from child()
                print("result",p)
            except GeneratorExit as e:
                print("in parent",str(e))
                return 43
        a=relay()
        print(next(a),a.close())
        b=relay()
        print(next(b))
        try:
            b.throw(GeneratorExit("text"))
        except StopIteration as e:
            print(str(e))
    """,
    "delegate-close-ignored": """
        def child():
            try:
                yield 4
            except GeneratorExit:
                yield 8
        def parent(it):
            try:
                yield from it
            finally:
                print("outer")
        it=child()
        g=parent(it)
        print(next(g))
        try:
            g.close()
        except RuntimeError as e:
            print(e)
        print(next(g,-1),it.close())
    """,
    "delegate-missing-send": """
        def y():
            try:
                yield from [1,2,3]
            except AttributeError as e:
                print(e)
                yield -7
        g=y()
        print(next(g),g.send(9),next(g,-1))
    """,
    "delegate-missing-throw": """
        def y(it):
            try:
                yield from it
            except ValueError as e:
                print(e)
                yield -7
        it=iter([1,2,3])
        g=y(it)
        print(next(g),g.throw(ValueError("hi")),next(g,-1))
        print(next(it))
    """,
    "delegate-empty": """
        def relay():
            x=yield from []
            y=yield from ()
            print(x,y)
            yield 99
        print(list(relay()))
    """,
    "delegate-recursion": """
        def walk(n):
            if n:
                yield from walk(n-1)
            yield n
        print(list(walk(7)))
    """,
    "delegate-lambda": """
        f=lambda a:(yield from a)
        it=f((4,7,8))
        print(next(it),next(it),next(it),next(it,0))
    """,
    "generator-invalid-throw": """
        def relay():
            try:
                yield 1
            except TypeError:
                yield -7
            yield 2
        g=relay()
        print(next(g))
        try:
            g.throw(17)
        except TypeError as e:
            print(e)
        print(next(g),next(g,0))
    """,
    "generator-send": """
        def values(n):
            x=yield n
            if x is not None:
                yield x+7
            y=yield n+2
            print("last",y)
        g=values(10)
        send=g.send
        print(send(None),send(7),g.__next__())
        print(next(g,33))
    """,
    "generator-throw-before": """
        def values():
            print("no")
            yield 42
        g=values()
        try:
            g.throw(ValueError("early"))
        except ValueError as e:
            print(e)
        print(next(g,-1))
        try:
            g.throw(TypeError("done"))
        except TypeError as e:
            print(e)
    """,
    "generator-close": """
        def items(n):
            try:
                yield n
                print("not reached")
            finally:
                print("cleanup",n)
        a=items(5)
        print(a.close(),next(a,0))
        b=items(8)
        print(next(b))
        print(b.close(),b.close(),next(b,-1))
    """,
    "generator-close-value": """
        def items():
            try:
                yield 1
            except GeneratorExit:
                return 41
        a=items()
        print(next(a),a.close(),a.close())
    """,
    "generator-close-yields": """
        def items():
            try:
                yield 1
            except GeneratorExit:
                yield 2
            yield 3
        g=items()
        print(next(g))
        try:
            g.close()
        except RuntimeError as e:
            print(e)
        print(next(g),next(g,-1))
    """,
    "generator-close-raise": """
        def items():
            try:
                yield 1
            finally:
                raise ValueError("failed")
        g=items()
        print(next(g))
        try:
            g.close()
        except ValueError as e:
            print(e)
        print(g.close(),next(g,-1))
    """,
    "generator-send-start": """
        def seq():
            n=yield 3
            yield n
        g=seq()
        try:
            g.send(7)
        except TypeError as e:
            print(e)
        print(next(g),g.send(2),next(g,5))
    """,
    "generator-return": """
        def numbers():
            yield 11
            return 413
        g=numbers()
        print(g.__iter__() is g,next(g))
        for i in range(3):
            try:
                print(next(g))
            except StopIteration as e:
                print("end",i,str(e))
    """,
    "generator-return-tuple": """
        def numbers():
            yield "warm"
            return "word", 3
        g=numbers()
        print(next(g))
        try:
            g.send(None)
        except StopIteration as e:
            print(str(e))
    """,
    "generator-throw": """
        import sys
        def items():
            try:
                yield 1
            except ValueError as e:
                print("caught",e)
                yield 2
                print(sys.exception() is e)
            finally:
                print("finished")
            yield 3
        g=items()
        print(next(g),g.throw(ValueError("detail")))
        print(next(g), next(g,-1))
    """,
    "generator-throw-class": """
        def items():
            try:
                yield 1
            except TypeError:
                yield 2
            yield 3
        g=items()
        print(next(g))
        print(g.throw(TypeError))
        g.close()
        print(next(g,-1))
    """,
    "generator-reenter": """
        def items():
            try:
                yield next(g)
            except ValueError as e:
                print(e)
                yield 10
        g=items()
        print(next(g),next(g,-1))
    """,
    "generator-channel-merges": """
        def items():
            for i in range(4):
                value=yield i
                print(value)
        g=items()
        print(next(g))
        print(g.send(3),g.send("hi"),g.send(None))
        print(next(g,8))
    """,
    "generator-send-outer-error": """
        import sys
        def child():
            print("first",sys.exception())
            yield 2
            print("next",sys.exception())
            yield 3
        try:
            raise RuntimeError("before")
        except RuntimeError:
            g=child()
        print(g.send(None))
        try:
            raise ValueError("now")
        except ValueError:
            print(g.send(None))
        g.close()
    """,
    "generator-creation": """
        def seq(n):
            print("enter",n)
            yield n
            print("after",n)
            yield n+1
            print("done")
            return 12
        a=seq(4)
        print("created")
        print(iter(a) is a, next(a))
        print(next(a),next(a,-1),next(a,-1))
    """,
    "generator-range": """
        def seq(n):
            t=0
            for i in range(n):
                t+=i
                if i%3==0:
                    yield t
                    yield i
            yield t
        for x in seq(9):
            print(x)
        print(sum(seq(12)), sum(seq(0)))
    """,
    "generator-multiple": """
        def seq(n):
            for j in range(n,0,-1):
                yield j
        x=seq(4)
        y=seq(7)
        print(x is y,type(x).__name__,type(x) is type(y))
        print(next(y), next(x), next(x),next(y))
        for a,b in zip(x,y):
            print(a,b)
        print(next(y,-1),next(x,-1))
    """,
    "generator-dead": """
        def dead():
            print("started")
            return
            yield 1
        it=dead()
        print("before")
        print(next(it,3),next(it,4))
    """,
    "generator-list": """
        def runs(n):
            a=[]
            for i in range(n):
                a.append(i)
                if len(a)==3:
                    yield a
                    a=[]
            if len(a)>0:
                yield a
        for a in runs(11):
            print(len(a),sum(a))
    """,
    "generator-factory-alias": """
        def source(lst):
            yield lst[0]
            yield lst[1]
        def build(i):
            a=[i,i+1]
            g=source(a)
            a[1]=7
            return g
        print(sum(build(4)))
    """,
    "generator-lambda": """
        fn=lambda x: (yield x*2)
        q=fn(6)
        print(next(q))
        print(next(q,"default"))
    """,
    "generator-default": """
        def factory():
            print("default")
            return 5
        def items(n=factory()):
            yield n
            yield n+1
        print(sum(items()),sum(items(n=4)))
    """,
    "generator-recursive": """
        def descend(n):
            if n>0:
                for y in descend(n-1):
                    yield y+1
            yield 0
        for i,y in enumerate(descend(5)):
            print(i,y)
    """,
    "generator-closure": """
        def outer(x):
            def seq(t):
                yield x+t
                yield x+t+1
            return seq(4)
        a=outer(10)
        b=outer(20)
        print(next(a),next(b),next(a),next(b))
    """,
    "generator-unwind": """
        def values(n):
            try:
                yield n
                yield n//(n-n)
            except ZeroDivisionError:
                yield n+2
            finally:
                print("cleanup",n)
        for x in values(7):
            print(x)
    """,
    "generator-escaping-error": """
        def values():
            yield 4
            raise ValueError("broken")
        g=values()
        print(next(g))
        try:
            print(next(g,8))
        except ValueError as e:
            print("caught",e)
        print(next(g,9))
    """,
    "generator-stop": """
        def values():
            yield 4
            raise StopIteration("done")
        g=values()
        print(next(g))
        try:
            print(next(g,8))
        except RuntimeError as e:
            print("caught",e)
        print(next(g,9))
    """,
    "generator-none": """
        def values():
            a=yield
            print(a)
            yield a
        g=values()
        print(next(g,2),next(g,3),next(g,4))
    """,
    "generator-active-exception": """
        import sys
        def seq():
            print("initial",sys.exception())
            try:
                raise KeyError("inside")
            except KeyError as e:
                yield 3
                print(sys.exception() is e)
                yield 5
            print("resumed",sys.exception())
        q=seq()
        try:
            raise ValueError("one")
        except ValueError as outer:
            print(next(q),sys.exception() is outer)
        print(next(q),sys.exception())
        try:
            raise ValueError("two")
        except ValueError as outer:
            print(next(q,8),sys.exception() is outer)
    """,
    "generator-handler-consumer": """
        import sys
        def values():
            print(sys.exception())
            yield 4
            print(sys.exception())
        def get(g):
            for i,v in enumerate(g):
                print(i,v)
        q=values()
        try:
            raise ValueError("active")
        except ValueError:
            get(q)
    """,
    "generator-catch-end": """
        def values():
            yield 42
        g=values()
        print(next(g))
        try:
            print(next(g))
        except StopIteration:
            print("done")
        print(next(g,7))
    """,
    "choice-add": """
        def update(a,n):
            if n>=a[0]:
                a[0]+=1
            return a[0]
        a=[2,4]
        for n in [0,2,2,4,0,7]:
            print(update(a,n))
    """,
    "choice-invert": """
        def update(a,n):
            if n<a[0]:
                pass
            else:
                a[0]=n
            return a[0]
        a=[0]
        for n in [1,2,0,-1,7,3,10]:
            print(update(a,n))
    """,
    "choice-alias": """
        def update(a,n):
            b=a
            if n<=a[0]:
                b[0]^=3
            return a[0]
        a=[4]
        for n in [4,9,-1,13]:
            print(update(a,n))
    """,
    "choice-bounds-loop": """
        def apply(a):
            for i in range(len(a)):
                for j in range(i-1,-1,-1):
                    if a[j] <= a[i]:
                        a[i]+=1
            for i in range(len(a)):
                print(a[i])
        apply([5,1,2,3,2,1,7,-5])
        apply([0,10])
    """,
    "choice-mutation": """
        def edit(a):
            a[0]=9
            return 99
        def change(a):
            if a[0]>edit(a):
                a[0]+=1
            print(a[0])
        change([2])
    """,
    "choice-index": """
        def change(a,i):
            if a[0]>5:
                a[i]+=1
            print(a[0])
        change([1],5)
        change([7],0)
    """,
    "choice-failure": """
        def change(a,i):
            if a[0]>5:
                a[0]+=7//i
            print(a[0])
        change([1],0)
        change([7],2)
    """,
    "choice-join": """
        def change(a,i):
            x=42
            if i<=a[0]:
                x=i
                a[0]-=3
            print(x,a[0])
        change([2],1)
        change([1],2)
    """,
    "choice-store-optional": """
        def change(a,i):
            if i is not None and a[0]<i:
                a[0]=i+4
            print(a[0])
        change([4],None)
        change([4],3)
        change([4],8)
    """,
    "choice-exception": """
        def change(a):
            try:
                if a[0]>2:
                    a[0]+=3
                print(a[0])
            except IndexError:
                print("missing")
        change([])
        change([3])
        change([1])
    """,
    "choice-subscript-callback": """
        def select(a):
            a[0]=99
            return 0
        def change(a):
            if a[0]>1:
                a[select(a)]+=1
            print(a[0])
        change([7])
        change([1])
    """,
    "choice-skipped-unbound": """
        def change(a,ok):
            if ok:
                value=6
            if a[0]>2:
                a[0]=value
            print(a[0])
        change([1],False)
        change([7],True)
    """,
    "relation-ranges": """
        def exercise(n):
            a=[0]*n
            for i in range(n):
                a[i]=i
            for i in range(len(a)-1,-1,-1):
                for j in range(i-1,-1,-2):
                    if a[i]>=a[j]:
                        a[i]+=1
            for i in range(1,len(a),2):
                a[i-1]+=a[i]
            return a
        for n in range(-3,12):
            a=exercise(n)
            print(n,len(a),sum(a))
    """,
    "relation-reflected": """
        def table(n):
            a=n*[3,1]
            for i in range(n):
                a[i]+=i
            for j in range(len(a)):
                a[j]+=1
            return sum(a)
        print(table(-2),table(0),table(11))
    """,
    "relation-resize": """
        def shrink(a):
            a.pop()
        def f(n):
            a=[1]*n
            alias=a
            for i in range(len(a)):
                if i==1:
                    shrink(alias)
                try:
                    print(a[i])
                except IndexError:
                    print("absent",i)
        f(4)
    """,
    "relation-distinct": """
        def check(x,y):
            a=[3]*x
            for i in range(y):
                try:
                    print(a[i])
                except IndexError:
                    print("index",i)
        check(1,4)
        check(4,1)
    """,
    "relation-alias-choice": """
        def check(n,flag):
            a=[1]*n
            b=[2]*1
            x=a if flag else b
            for i in range(len(a)):
                try:
                    print(x[i])
                except IndexError:
                    print("index",i)
        check(3,True)
        check(4,False)
    """,
    "relation-mutable-count": """
        class Size:
            def __init__(self,n):
                self.n=n
        def check(s):
            a=[1]*s.n
            s.n+=1
            for i in range(s.n):
                try:
                    print(a[i])
                except IndexError:
                    print("index",i)
        check(Size(3))
    """,
    "relation-empty-repeat": """
        def check(n,flag):
            base=[4] if flag else []
            a=base*n
            for i in range(n):
                try:
                    a[i]=i
                except IndexError:
                    return -1
            return sum(a)
        print(check(5,True),check(3,False))
    """,
    "relation-success": """
        from math import factorial,log,sqrt
        def check(n):
            p=[1]*n
            k=factorial(n)
            for i in range(n-1,-1,-1):
                p[i]=i
            print(k,sum(p),n>=0)
        def positive(n):
            log(n)
            return n>0
        def nonnegative(n):
            sqrt(n)
            return n>=0
        for i in range(1,10):
            check(i)
            print(positive(i),nonnegative(i))
    """,
    "relation-handler": """
        from math import factorial
        def check(n):
            try:
                factorial(n)
                print(n>=0)
            except ValueError:
                print(n,n<0)
            print(n,n>=0)
        check(-3)
        check(4)
    """,
    "relation-bypass": """
        from math import factorial
        def test(x,skip):
            if not skip:
                factorial(x)
            print(x,x<0)
        test(-2,True)
        test(2,False)
    """,
    "relation-shift": """
        def check(n):
            try:
                x=42>>n
                print(x,n>=0)
            except ValueError:
                print(n,n<0)
            print(n<0)
        check(-1)
        check(2)
    """,
    "relation-indices": """
        def get(i):
            a=[1,2,3]
            try:
                x=a[i]
                print(i,x,a[i])
            except IndexError:
                print(i,i>2)
            print(i,i<-3)
        for i in range(-6,6):
            get(i)
    """,
    "relation-same-site": """
        def table(n):
            return [n]*n
        a=table(1)
        b=table(3)
        for i in range(len(b)):
            try:
                print(a[i])
            except IndexError:
                print("missing",i)
    """,
    "relation-endpoints": """
        def check(n):
            a=[1]*n
            for i in range(1,n+1):
                try:
                    print(i,a[i],a[i-1])
                except IndexError:
                    print("bad",i)
            for j in range(-2,n):
                try:
                    print(j,a[j])
                except IndexError:
                    print("bad",j)
        for n in range(5):
            check(n)
    """,
    "tuple-format": """
        a=("λ",b"bytes",1,(False,None), ("'",), (), 0.5)
        print((),a,(5,))
        print(repr(a),str(a),ascii(a))
        print(f"{a!a}",f"{a!r}",f"{a}")
    """,
    "tuple-format-choice": """
        import sys
        def identity(x): return x
        x=9 if len(sys.argv)==1 else ("a",)
        t=("hello", identity(x), (4.2,"Hi"))
        print(t,str(t),repr(t),ascii(t))
    """,
    "class-condition-closure": """
        import sys
        def make(x):
            class C:
                if len(sys.argv)==1:
                    def f(self): return x
                else:
                    def f(self): return 0
            return C()
        c=make(42)
        print(c.f(),c.f.__qualname__)
    """,
    "class-combination": """
        import sys
        class A:
            if len(sys.argv)==1:
                def f(self):return 13
            else:
                f=None
        c=A()
        if c.f is not None: print(c.f())
    """,
    "class-attribute-message": """
        class Base:
            bar="one"
            del bar
        for obj in [Base,Base()]:
            try:
                print(obj.bar)
            except AttributeError as e: print(e)
    """,
    "class-missing-delete": """
        def f():
            class C:
                x=1
                del x
                try:
                    del x
                except NameError as exc:
                    message=str(exc)
            return C.message
        print(f())
    """,
    "class-conditional": """
        import sys
        flag = len(sys.argv) == 1
        class Base:
            q=90
            t=12
        class A(Base):
            if flag:
                q=4
                label="yes"
            else:
                t=32
                label="no"
            copy=label
        print(A.q,A.t,A().q,A().t,A.label,A.copy)
    """,
    "class-local-fallback": """
        import sys
        x=45
        def factory(x):
            class A:
                before=x
                if len(sys.argv)>1:
                    x=19
                after=x
                if len(sys.argv)==1:
                    x=20
                end=x
            print(x,A.before,A.after,A.end,A.x)
        factory(77)
        print(x)
    """,
    "class-delete-local": """
        x=1
        class A:
            x=2
            seen=x
            del x
            other=x
            try:
                del x
            except NameError as error:
                message=str(error)
        print(A.seen,A.other,A.message,x)
        try: print(A.x)
        except AttributeError: print("gone")
    """,
    "class-loop": """
        class A:
            total=1
            for i in range(6):
                if i==3: continue
                total+=i
            else:
                total+=1
            while total<16:
                total+=2
            result=(i,total)
        print(A.result,A.i)
    """,
    "class-control-nesting": """
        x=9
        class Outer:
            x=10
            if x:
                class Inner:
                    a=x
                    b=__qualname__
                    m=__module__
                y=x
            z=x+1
        print(Outer.Inner.a,Outer.Inner.b,Outer.Inner.m,Outer.y,Outer.z)
    """,
    "class-failure": """
        import sys
        C=4
        try:
            class C:
                first=C
                if len(sys.argv)==1:
                    raise ValueError("fail")
                q=42
        except ValueError as exc:
            print(str(exc))
        print(C)
    """,
    "class-enclosing": """
        published=0
        def f(x,y):
            class X:
                y=12
                class Y:
                    global published
                    nonlocal x
                    x+=1
                    published=y+x
                    a=x+y
            return x,X.Y.a,X.y
        print(f(5,50),published)
    """,
    "class-condition-method": """
        import sys
        class A:
            if len(sys.argv)==1:
                def x(self): return "left"
            else:
                def x(self): return "right"
        print(A().x())
    """,
    "class-protected": """
        class Example:
            state=10
            try:
                state+=1
                raise RuntimeError("x")
            except RuntimeError as e:
                seen=str(e)
                state+=1
            finally:
                state+=2
        print(Example.seen,Example.state)
        try: print(Example.e)
        except AttributeError: print("cleared")
    """,
    "class-same-name": """
        class A:
            if True:
                before="ok"
            val=before
        print(A.val)
        try:
            class Missing:
                Missing=Missing
        except NameError as e:
            print(e)
    """,
    "class-conditional-delete": """
        import sys
        class A:
            x=7
        class B(A):
            x=11
            if len(sys.argv)==1:
                del x
        print(B.x,B().x)
    """,
    "qualified-global": """
        def outer():
            global Published
            class Published:
                class Local:
                    def local(self):
                        def nested(): return 1
                        return nested
            return Published
        T=outer()
        print(T, T.Local.__qualname__,T.Local().local().__qualname__)
        print(Published is T)
    """,
    "qualified-closures": """
        def f(x):
            return lambda: lambda: x
        foo=f(1)
        print(foo.__name__,foo.__qualname__,foo().__qualname__,foo()())
    """,
    "qualified-class": """
        class Outer:
            class Inner:
                def method(self):
                    return type(self)
            def method(self):
                return self.Inner()
        instance=Outer.Inner()
        print(Outer,Outer.__name__,Outer.__qualname__,Outer.__module__)
        print(type(instance),type(instance).__name__,Outer.Inner.__qualname__)
        print(instance.method.__qualname__,instance.method.__module__,instance.method.__name__)
        print(Outer.method.__qualname__,Outer.Inner.method.__qualname__)
        print(str(Outer.Inner),repr(Outer.Inner),f"{instance.method()}")
    """,
    "qualified-functions": """
        def outer(x):
            def inner():
                return x
            return inner
        f=outer(41)
        g=lambda n:n+1
        print(outer.__name__,outer.__qualname__,outer.__module__)
        print(f.__name__,f.__qualname__,f.__module__,g(f()))
        print(g.__name__,g.__qualname__)
    """,
    "qualified-lexical": """
        def create():
            class Tree:
                class Leaf:
                    def name(self): return self.__class__.__qualname__
            return Tree.Leaf()
        leaf=create()
        print(leaf.name(),leaf.name.__qualname__)
        print(type(leaf),leaf.__class__.__module__)
    """,
    "qualified-unicode": """
        class É:
            class Α: pass
        print(É.__name__, É.__qualname__, É.Α.__qualname__,ascii(É),repr(É.Α),ascii(É.Α))
    """,
    "qualified-builtin": """
        import sys
        print(type(None),int,bool,bytes,list,type,type(len),type(sys.implementation))
        print(type(None).__module__,str.__qualname__,TypeError.__name__)
        print(type(sys.implementation).__module__,type(sys.implementation).__qualname__)
        try:
            raise ZeroDivisionError("zero")
        except Exception as e:
            print(type(e),repr(type(e)),type(e).__qualname__,type(e).__module__)
    """,
    "qualified-class-choice": """
        class Left:pass
        class Right:pass
        for x in [Left(),Right(),1, None]:
            obj=type(x)
            print(obj,obj.__name__,obj.__qualname__,obj.__module__)
    """,
    "cursor-set": """
        s={0,1,-4,5,6,7,8,9,10,120,421,0,-4}
        print(sum(s),len(s),all(s),any(s))
        copy=list(s)
        print(len(copy),sum(copy),sum(set(s)))
        s.clear()
        print(sum(s),len(s))
        for i in range(100):
            s.add(i)
        print(sum(s),len(list(s)))
        print(sum({0}),sum({1}),sum({10,0}))
    """,
    "cursor-set-checked": """
        s={"a","b","c"}
        it=iter(s)
        print(next(it) in s)
        s.add("d")
        for n in range(2):
            try: print(next(it))
            except RuntimeError as e:print(e)
        empty=iter(s)
        for x in empty: pass
        s.add("e")
        print(next(empty, "end"))
    """,
    "cursor-set-zip": """
        print(sum({1,2,3}))
        total=0
        for i,n in enumerate({0,1,2,3,4,5}):
            total+=i+n
        print(total)
        print(sum(list({False,True})))
    """,
    "type-iterator": """
        print(type(iter(b"")).__name__, type(iter("")).__name__, type(iter("ü")).__name__)
        print(type(iter([])).__name__,type(iter(())).__name__,type(iter(set())).__name__)
        print(type(iter({})).__name__,type(iter({}.keys())).__name__)
        print(type(iter({}.items())).__name__,type(iter({}.values())).__name__)
        print(type(iter(zip())) is zip, type(iter(enumerate([]))) is enumerate)
        print(type(iter({})) is type(iter({}.keys())),type(range(4)).__name__)
    """,
    "type-text-iterator": """
        def test(s):
            it=iter(s)
            cls=type(it)
            print(cls.__name__,isinstance(it,type(iter(""))),it.__class__ is cls)
            print(next(it,"empty"))
            print(type(it).__name__,isinstance(it,cls))
        for x in ["abc","ϕ","aé",""]:
            test(x)
    """,
    "type-range-observed": """
        def f(start,stop,step):
            it=iter(range(start,stop,step))
            old=type(it)
            print(old.__name__,isinstance(it,type(iter(range(1)))))
            print(next(it,None))
            print(it.__class__.__name__,old is type(it),isinstance(it,old))
        big=9223372036854775807
        f(0,10,3)
        f(0,0,-1)
        f(big-1,big,3)
        f(-big,-big-1,-4)
        f(-big-1,big,1)
        f(0,-3,-big-1)
    """,
    "type-iterator-name": """
        import sys
        for i in range(3):
            x=iter(range(i))
            print(x.__class__.__name__,type(x) is type(iter(range(10))))
        print(type(sys.implementation).__name__)
    """,
    "type-view": """
        print(type({}.keys()).__name__,type({}.values()).__name__,type({}.items()).__name__)
        print(type({}.keys()) is type({}.items()))
    """,
    "type-instance-refine": """
        class Base:
            def size(self):return 99
        class First(Base):pass
        class Second(Base):
            def size(self):return 42
        for v in [First(),3,Second(),9]:
            if isinstance(v,Base):
                print(v.size())
            else:
                print(v+1)
    """,
    "type-exact-refine": """
        for v in [1,True,"hello"]:
            if type(v) is int:
                print(v+2)
            elif str is type(v):
                print(v.startswith("h"))
            else:
                print(not v)
    """,
    "type-tuple-refine": """
        def run(check, value):
            alias=value
            if check(value, (int,(float,))):
                print(alias+2)
            else:
                print(alias.startswith("q"))
        for x in [42,1.5,"qwerty"]:
            run(isinstance,x)
    """,
    "type-negated-refine": """
        class Item:
            def score(self):return 3
        for obj in [Item(),7]:
            if type(obj) is not Item:
                print(obj+1)
            else:
                print(obj.score())
    """,
    "type-subclass-refine": """
        class A:
            value=3
        class B(A):pass
        class Other:
            label="other"
        for cls in [B,Other]:
            if issubclass(cls,A):
                print(cls.value)
            else:
                print(cls.label)
    """,
    "type-known-unreachable": """
        class A:pass
        def f(x):
            if isinstance(x, (A,str)):
                return mystery(x)
            if issubclass(type(x),int):return x+1
            return missing(x)
        print(f(41))
    """,
    "type-late-identity": """
        def test(x):
            t=type(x)
            if t is float: print("float")
            elif t is bool: print("bool")
            elif t is int: print("integer")
            else: print("other")
        for x in [False,1,2.3,None]:test(x)
    """,
    "type-scalars": """
        print(type(True) is bool,isinstance(True,int),isinstance(1,bool))
        print(type(1) is int,type(1.5) is float,type(False) is int)
        print(isinstance(b"t",bytes),isinstance("t",str),type(()) is tuple,type([]) is list)
        print(type({}) is dict,type({1}) is set,type(slice(1)) is slice,type(range(3)) is range)
        print(type(1).__name__,type(None).__name__,isinstance(None,type(None)))
        print(type(1)("35")+1,issubclass(bool,int),issubclass(int,bool))
    """,
    "type-hierarchy": """
        class Base: pass
        class Left(Base): pass
        class Right(Base): pass
        class Child(Left,Right): pass
        x=Child()
        print(type(x).__name__,type(x) is Child,x.__class__ is Child,type(Child) is type)
        print(issubclass(Child,Right),issubclass(Base,Child),isinstance(x,Base))
        print(isinstance(x,(int,(str,Right))),isinstance(x,type),isinstance(Child,type),isinstance(x,object))
        print(issubclass(type,type),issubclass(type,object),isinstance(int,type),isinstance(str,object))
    """,
    "type-select": """
        import sys
        a = 9 if len(sys.argv)>0 else "f"
        print(type(a).__name__,type(a) is int,isinstance(a,(str,int)),isinstance(a,float))
        cls=str if len(sys.argv)>1 else int
        print(isinstance(a,cls),issubclass(cls,object),cls.__name__,type(cls) is type)
        for x in [True, 2, "a", None]:
            print(type(x).__name__,type(x) is int,isinstance(x,(int,str)))
    """,
    "type-optional": """
        class Box:pass
        def show(obj):
            print(obj.__class__.__name__,type(obj) is Box, isinstance(obj,Box))
        for a in [Box(), None]:
            show(a)
    """,
    "type-identity": """
        def make(): return object()
        a=make()
        b=a
        c=make()
        print(a is b,a is c,a==c,b!=c,type(a) is object,isinstance(a, object),type(a).__name__)
        for i in range(4):
            current=make()
            print(current is a)
            a=current
    """,
    "type-singletons": """
        from builtins import Ellipsis as dots
        print(... is dots, ... is Ellipsis, ... is not None)
        print(type(...).__name__,type(NotImplemented).__name__,...,NotImplemented)
        print(str(...),repr(NotImplemented),bool(...))
        try:print(bool(NotImplemented))
        except TypeError as e: print(e)
        Ellipsis=None
        print(... is Ellipsis, ... is dots)
    """,
    "type-functions": """
        import sys
        def f():pass
        class A:
            def bound(self):return 1
        print(type(A.bound).__name__,type(A().bound).__name__,type(f).__name__)
        print(type(len).__name__,type([1].append).__name__,type(sys).__name__)
        print(isinstance(f,type(A.bound)),isinstance(len,type(sys.exception)))
    """,
    "type-invalid": """
        print(isinstance(1,(int,4)),issubclass(int,(int,4)),issubclass(3,()))
        try: print(isinstance(1,(str,4,int)))
        except TypeError as e:print(e)
        try: print(isinstance(1,len))
        except TypeError as e:print(e)
        try: print(issubclass(3,()))
        except TypeError as e:print(e)
        try: print(issubclass(3,int))
        except TypeError as e:print(e)
        try: print(issubclass(int,2))
        except TypeError as e:print(e)
    """,
    "type-exception": """
        for i in range(2):
            try:
                if i==0: raise IndexError("index")
                raise KeyError("key")
            except LookupError as e:
                print(type(e).__name__,e.__class__ is IndexError,type(e) is KeyError)
                print(isinstance(e,IndexError),isinstance(e,LookupError),isinstance(e,Exception))
                cls=type(e)
                print(issubclass(cls,KeyError),issubclass(IndexError,cls),issubclass(cls,cls))
                print(type(cls) is type,isinstance(cls,type),e.__class__ is cls)
        print(issubclass(KeyError, LookupError),issubclass(BaseException,Exception))
    """,
    "type-shadow": """
        import builtins
        def check(isinstance,type):
            print(isinstance("4"),type("6"))
        check(int,int)
        print(builtins.isinstance("4",str),builtins.type("6") is str)
    """,
    "type-evaluation": """
        def source():
            print("value")
            return 1
        def test():
            print("class")
            return int
        print(type(source()) is int)
        print(isinstance(source(),(test(),test())))
    """,
    "exception-scoped-recursion": """
        import sys
        def outer(n):
            try: raise KeyError(n)
            except LookupError: return inner(n)
        def inner(n):
            if n: return outer(n-1)
            return sys.exception()
        def quiet():
            return 7
        print(outer(4),quiet())
    """,
    "exception-call-format": """
        import sys
        class A:
            def __str__(self):
                print("active",sys.exception())
                if sys.exception() is not None:
                    raise ValueError("hook")
                return "ok"
        try:
            raise RuntimeError("outer")
        except RuntimeError:
            try:print(A())
            except ValueError as e:print(e,sys.exception())
            print(sys.exception())
        print(A())
    """,
    "exception-call-truth": """
        import sys
        class Truth:
            def __bool__(self):
                if sys.exception() is not None:
                    raise
                return False
        a=Truth()
        print(not a)
        try:
            raise ValueError("first")
        except ValueError:
            try: print(not a)
            except ValueError as e:print(e)
            try: print(bool(a))
            except ValueError as e:print(e)
            try:
                if a: print("oops")
            except ValueError as e: print(e)
    """,
    "exception-call-length": """
        class Bad:
            def __len__(self):
                return -1
        try:
            original=20
            print(len(Bad()))
            original=42
        except ValueError as e:print(e,original)
        try: assert Bad()
        except ValueError as e:print(e)
    """,
    "exception-call-fold": """
        import sys
        class Test:
            def __bool__(self):
                print("item",sys.exception())
                if sys.exception() is not None:
                    raise LookupError("inner")
                return True
        xs=[Test(),Test()]
        try:
            raise KeyError("outer")
        except LookupError:
            try:print(all(xs))
            except LookupError as e:print(e)
            print(sys.exception())
        try:print(any(xs))
        finally: print("done")
    """,
    "exception-numeric-consumers": """
        try:
            print(sum([1,2,3]),sum([1.0,3.0],2))
            print(all([1,0]),any([0,1]))
            print(sum([]),all([]),any([]))
        except Exception: print("oops")
    """,
    "exception-conversion-state": """
        import sys
        class Show:
            def __repr__(self):
                if sys.exception() is None:
                    return "none"
                return "active"
        x=Show()
        def render():
            return f"{x!r}"
        try:
            raise RuntimeError("frame")
        except Exception:
            print(render(),str(x),repr(x))
        print(render())
    """,
    "exception-implicit-rethrow": """
        def reraise():
            raise
        def relay(n):
            if n>0:
                return relay(n-1)
            reraise()
        try:
            try:
                raise KeyError("from outer")
            except LookupError:
                relay(3)
        except KeyError: print("reached")
        try:
            reraise()
        except RuntimeError as e:print(e)
    """,
    "exception-observe": """
        import sys
        def report():
            print(sys.exception())
        report()
        try:
            raise ValueError("first")
        except ValueError as e:
            report()
            print(sys.exception() is e)
            try:
                raise TypeError("second")
            except Exception as nested:
                print(sys.exception() is nested)
                report()
            report()
        report()
    """,
    "exception-observe-finally": """
        from sys import exception
        def report():
            return exception()
        try:
            try:raise RuntimeError("pending")
            finally:print(report(),exception())
        except RuntimeError as exc:print(exc)
        print(report())
    """,
    "exception-observe-filter": """
        import sys
        def which():
            print(sys.exception())
            return RuntimeError
        try:
            raise RuntimeError("here")
        except which() as e:
            print(e)
    """,
    "exception-observe-method": """
        import sys
        class Box:
            def __init__(self):
                self.ex=sys.exception()
            def get(self):
                return self.ex
        def make():
            return Box()
        try:
            raise ArithmeticError("outer")
        except Exception as e:
            b=make()
            print(b.get() is e)
        print(b.get(),sys.exception())
    """,
    "exception-shadow-context": """
        import sys
        def caught():
            try:
                raise TypeError("new")
            except Exception: print(sys.exception())
            print(sys.exception())
        try:
            raise KeyError
        except KeyError:
            caught()
        print(sys.exception())
    """,
    "exception-local-none": """
        import sys
        print(sys.exception() is None)
        try:
            raise ValueError
        except ValueError as e:
            print(sys.exception() is not None,e is sys.exception())
        print(sys.exception() is None)
    """,
    "exception-incoming-slot": """
        def f(v):
            if v: x=11
            else: x=7
            try:
                print(4//v)
                x=3
            except ZeroDivisionError:
                print("prior",x)
            return x
        print(f(0),f(2))
    """,
    "exception-phi-loop": """
        def step(n):
            result=0
            for i in range(n):
                try:
                    j=9//(i-2)
                    result+=j
                    if i==3:continue
                    if i==4:break
                except ArithmeticError:
                    result+=20
                finally:
                    result+=2
            else:
                result-=1
            return result
        print(step(0),step(3),step(9))
    """,
    "exception-record-write": """
        class Box:
            def __init__(self):
                self.v=1
        def mutate(box):
            box.v=2
            raise RuntimeError("change")
        def test():
            b=Box()
            try:
                mutate(b)
            except RuntimeError as exc:
                print(exc,b.v)
            return b.v
        print(test())
    """,
    "exception-array-write": """
        def update(a):
            a[0]=84
            a[2]=7
            a[0]=2
        def test():
            items=[3,5]
            try:update(items)
            except (IndexError,TypeError):print(items[0])
            return items[1]
        print(test())
    """,
    "exception-redirect": """
        try:
            try:
                raise RuntimeError("discard")
            finally:
                raise ValueError("new")
        except ValueError as e:
            print(e)
    """,
    "exception-delete-name": """
        def f():
            err=1
            try:
                1//0
            except Exception as err:
                print("caught")
            try:
                print(err)
            except UnboundLocalError:
                print("deleted")
        f()
    """,
    "exception-hierarchy": """
        def test(n):
            try:
                if n==0: raise KeyError
                if n==1: raise IndexError
                if n==2: raise KeyboardInterrupt
                if n==3: raise FileNotFoundError
                raise ZeroDivisionError
            except LookupError:print("lookup")
            except IOError:print("io")
            except Exception:print("regular")
            except BaseException:print("base")
        for i in range(5):test(i)
    """,
    "exception-invalid-target": """
        def run(x):
            try:
                try:
                    raise ValueError
                except (Exception,x):
                    print("bad")
            except TypeError:print("invalid type")
        run(42)
    """,
    "exception-identity": """
        exc=RuntimeError("first")
        try:
            raise exc
        except RuntimeError as e:
            print(e is exc, e is RuntimeError("first"))
            kept=e
        print(kept is exc,str(kept))
    """,
    "exception-string-conversion": """
        for src in ["222","bad","23"]:
            try: print(int(src))
            except ValueError as exc:print(str(exc))
        try: print(int(b"a\\x00"))
        except ValueError as msg: print(msg)
    """,
    "exception-late-name": """
        try:
            try:
                raise ValueError("late")
            except not_bound:
                print("wrong")
        except NameError:
            print("name error")
        not_bound=ValueError
    """,
    "exception-container-mutation": """
        def mutate():
            d={3:5,4:8}
            try:
                for k,v in d.items():
                    print(k,v)
                    d[6]=7
            except RuntimeError:print("changed")
            try:
                a=[1,2,3,4]
                a[1::2]=[6]
            except ValueError as err:print(err)
        mutate()
    """,
    "exception-repr": """
        try:
            raise ValueError(42)
        except ValueError as e:
            print(str(e),f"{e}")
    """,
    "exception-exit-nested": """
        def f(x):
            try:
                try:
                    return 12
                finally:
                    for k in range(x):
                        if k==2:break
                        print(k)
            finally:
                print("done")
        print(f(4))
    """,
    "exception-local-versions": """
        def f(n):
            x=0
            try:
                x=1
                print(18//n)
                x=2
                print(21//(n-1))
                x=3
            except ArithmeticError:
                print("caught",x)
            else:
                print("ok",x)
            return x
        for n in range(3):print(f(n))
    """,
    "exception-callee": """
        def divide(x):
            return 42//x
        def run(n):
            try:
                print(divide(n))
            except (KeyError,OverflowError):
                print("unexpected")
            except ZeroDivisionError:
                print("zero")
            except:
                print("other")
        for i in [0,2]:run(i)
    """,
    "exception-raise": """
        def bad(text):
            raise ValueError(text)
        try:
            bad("bad")
        except LookupError:
            print("lookup")
        except ValueError as e:
            print("caught",e,str(e))
    """,
    "exception-nested-else": """
        def step(x):
            try:
                try:
                    if x==1:raise IndexError
                    print("normal")
                except LookupError:
                    print("caught")
                else:
                    raise ValueError("else")
            except ValueError as e:
                print(e)
            finally:
                print("finally")
        for k in [0,1]:step(k)
    """,
    "exception-assert": """
        def message():
            print("message")
            return "oops"
        def f(x):
            assert x>3,message()
            return x+2
        for i in [5,0]:
            try:print(f(i))
            except AssertionError as e:print(str(e))
    """,
    "exception-return-finally": """
        def f(x):
            try:
                if x>1:return 3*x
                raise ValueError("raised")
            finally:
                print("cleanup",x)
                if x==0:return 17
        for i in [0,1,2]:
            try:print(f(i))
            except ValueError as e: print(str(e))
    """,
    "exception-reraise": """
        try:
            try:
                raise TypeError("inner")
            except Exception as e:
                print(e)
                raise
        except TypeError as outer:
            print("outer",outer)
    """,
    "power-nonfinite": """
        inf=1e999
        nan=inf-inf
        for x in [0.0,-0.0,1.0,-1.0,0.75,1.25,-2.0,inf,-inf,nan]:
            for y in [-inf,inf,nan,0.0,1.0,2.0,3.0]:
                print(x**y)
    """,
    "power-sign": """
        for x in [-0.0,0.0,-1.0,-2.0,-1e999,1e999]:
            for y in [0.0,2.0,3.0,4.0]:
                print(pow(x,y))
        for x in [1.0,2.0,-1.0,-2.0,1e999,-1e999]:
            print(x**-3.0,x**-4.0)
    """,
    "power-normal": """
        for x in [0.01,0.2,1.0,2.0,3.0,17.5,255.0,1e180]:
            for y in [-1.5,-0.5,0.5,1.5]:
                print(x**y)
    """,
    "inline-mutating-graph": """
        class V:
            def __init__(self,a):
                self.q=a
        def offset(v):
            v.q[0]+=3
            v.q[-1]-=1
            return v.q
        a=[1.25,-2.75]
        b=V(a)
        x=offset(b)
        c=V([1.25,-2.75])
        print(x is a,c.q is a,x[0],x[1],c.q[-1])
        for v in [b,c]:
            for y in offset(v):print(y)
    """,
    "inline-nested-borrow": """
        def pair(x):
            return [x,x+1]
        def caller(x):
            a=pair(x)
            b=pair(x+4)
            both=[a,b]
            both[1][0]=b[-1]+a[1]
            return a[0]+b[0]
        print(caller(5),caller(7))
    """,
    "inline-cross-shape-copy": """
        def combine(a,b):
            c=a+b
            c.extend(a)
            c[2:3]=b
            return c
        x=[8,4]
        y=[9,7,5]
        for val in combine(x,y): print(val)
        print(len(x),len(y),bool(x),sum(x[:]),sum(y.copy()),sum(2*x),sum(3*y))
        print(sum(list(x)),len(list(y)))
    """,
    "inline-escaped-cursor": """
        def make(a):
            return iter([a,2*a,3*a])
        x=make(7)
        print(next(x))
        for a in x:print(a)
    """,
    "inline-word-references": """
        class R:
            def __init__(self,n):
                self.x=n
        def make(n):
            return [R(n),R(n+1)]
        a=make(6)
        b=make(7)
        a[1]=b[0]
        b[0].x=19
        print(a[1].x,b[1].x,a[1] is b[0])
    """,
    "index-common-min": """
        def replace(a,i):
            a[-1]=a[i]+a[0]
            a[i]=a[1]+a[-2]
            return a[0]+a[1]+a[-1]
        print(replace([6,9],-2),replace([6,8,10],1))
    """,
    "index-exact-unpack": """
        def coordinates(p):
            x,y,z=p
            p[0]=y
            p[-1]=x
            return z+y
        points=[[10,20,30],[0,2,4],[1,-2,9]]
        for p in points:
            print(coordinates(p),p[-3],p[-1])
    """,
    "index-grow-via-alias": """
        def grow(a):
            a.append(a[-1]+1)
        def change(a):
            b=a
            grow(b)
            x,y,z=a
            return x+y+a[-1]+z
        print(change([11,13]))
    """,
    "index-left-or-right": """
        def read(a,k):
            return a[k]
        x=[4,5,6,7]
        for i in range(-4,4):print(read(x,i))
        print(x[True],x[False])
    """,
    "view-keyword-order": """
        def read(**kwargs):
            for k,v in kwargs.items():print(k,v)
            return sum(kwargs.values())
        print(read(z=1, c=2, b=3, a=4))
    """,
    "view-alias-empty": """
        def assign(d):
            d[3]=4
        def read(view):
            for x in view: print(x)
        d={}
        v=d.values()
        read(v)
        assign(d)
        read(v)
        print(list(v)[0])
    """,
    "view-zero-dict": """
        def f():
            d=dict()
            for x in d.values():
                print(x)
            return len(d)
        print(f())
    """,
    "view-membership": """
        d={0:"a",2:"b",3:"c"}
        a=d.keys()
        b=d.values()
        c=d.items()
        print(-0.0 in a, 2 in a, True not in a)
        print("b" in b, "c" in b,"e" not in b)
        print((0,"a") in c, (False,"a") in c, (2,"c") not in c, (8,"a") in c, 0 in c)
        d.clear()
        print((0,"a") not in c,"a" in b,0 in a)
    """,
    "view-same-size": """
        d={0:2,1:3,2:4}
        for k in d:
            print(k)
            if k==0:
                d.clear()
                d[8]=5
                d[7]=6
                d[6]=7
        print(any(d.keys()),all(d.values()),sum(d))
        for x in d.values():print(x)
    """,
    "view-empty": """
        d={}
        a=d.keys()
        b=d.values()
        c=d.items()
        print(bool(a),len(b),bool(c),len(list(a)),len(list(b)),len(list(c)))
        print(1 in a,2 in b,(1,2) in c)
        for k,v in c: print(1)
    """,
    "view-retain-cursor": """
        d={"x":2,"y":3}
        it=iter(d.values())
        a=d.values()
        d["y"]=4
        print(sum(it),len(a))
        d["z"]=6
        print(sum(it),sum(a),len(a))
    """,
    "view-overwrite-grow": """
        d={1:0,2:0,3:0,4:0,5:0,6:0}
        for i,v in d.items():
            print(i,v)
            d[6]+=1
        print(d[6])
    """,
    "dict-views-live": """
        d={"b":1,"a":2,"b":3}
        v=d.values()
        k=d.keys()
        it=d.items()
        print(len(v),bool(it),len(k))
        for x in v: print(x)
        d["b"]=4
        d["c"]=5
        for x in k: print(x)
        for x,y in it: print(x,y)
        print(list(d)[1],list(v)[0],list(k)[2],list(it)[1][1])
        d.clear()
        print(bool(v),len(k),len(it))
        d["z"]=6
        print(list(v)[0])
        for a in d: print(a)
    """,
    "dict-views-grow": """
        def fill(d):
            for i in range(200):
                d[(i*71)%203]=i
                if i%3==0:
                    d[0]=-i
        d={}
        view=d.items()
        fill(d)
        n=0
        for i,(k,v) in enumerate(view):
            if i%10==0: print(i,k,v)
            n+=k+v
        print(n,len(d))
        n=0
        for x,y in zip(d.keys(),d.values()):
            n+=(d[x]==y)
        print(n)
        a=list(view)
        d.clear()
        print(a[34][0],a[150][1],len(view))
        fill(d)
        print(len(view),list(view)[34][0],list(view)[150][1])
    """,
    "dict-views-identity": """
        d={0:5}
        a=d.keys()
        b=a
        c=d.keys()
        print(a is b, a is c, c is not b)
        x=d.values()
        print(x is x,x is d.values(),x is a)
        def f(d): return d.items()
        print(f(d) is f(d))
    """,
    "dict-views-replacement": """
        d={0:2,1:3,2:4,3:5}
        for k,v in d.items():
            print(k,v)
            d[3]=d[3]+1
        for i in d.values(): print(i)
        it=iter(d.keys())
        for k in it: print(k)
        d[8]=99
        for k in it: print(k)
    """,
    "dict-views-retained": """
        def values(d): return d.values()
        def make(): return values({"a":10,"b":20})
        v=make()
        print(len(v))
        for x in v: print(x)
        for x in v: print(x)
    """,
    "dict-views-alias": """
        def populate(d):
            d[8]=4
            d[9]=3
        def it(d):
            return iter(d.values())
        d={1:2}
        populate(d)
        a=it(d)
        d[1]=-1
        for v in a: print(v)
        d[7]=8
        print(sum(d.values()))
    """,
    "table-order-independent": """
        def update(s,n):
            if n%2: s.add(0)
            for i in range(1000):
                k=(i*241+n)%1171
                if i%4==0: s.add(-k)
                s.add(k)
                s.add(k*4294967296)
            s.add(-9223372036854775807-1)
        def check(s):
            n=0
            for i in range(-1199,1199):
                if i in s: n+=1
                if i*4294967296 in s: n+=2
                if i*1048576 in s: n+=3
            print(len(s),n,0 in s,-9223372036854775807-1 in s,-2 in s)
        a=set()
        b=a
        for j in range(7):
            update(b,j)
            check(a)
            if j%3: a.clear()
            check(b)
    """,
    "table-float-miss": """
        s={1,3,9223372036854775807}
        for x in [1e300,9223372036854775808.0,3.0,0.0,1.25]:
            print(x in s)
    """,
    "table-checked-probe": """
        a = {0, 1, 7}
        b = {0: 1, 1: 2, 7: 3}
        def check(x):
            print(x in a, x not in b)
        for x in [-1,0,1,2,7]:
            check(x)
        print(True in a,False in a,1.0 in a,-0.0 in a,0.7 in a)
        print(b[True], b[False], b[7.0])
        print(1e300 in a, 1e999 in b, (1e999-1e999) in b)
        print("0" in b, b'q' in a, None not in a)
    """,
    "table-bool-probe": """
        a = {True,False}
        b = {False: "no",True:"yes"}
        for x in [0,1,2,-1]:
            print(x in a, x in b)
        print(0.0 in a,1.0 in a,2.0 in a,-1.0 in a,b[1],b[0])
    """,
    "table-used-zero": """
        def fill(s):
            s.add(0)
            s.add(0)
            print(len(s),0 in s,1 in s)
            for i in range(-257,258):
                s.add(i * 1048576)
            for x in [9223372036854775807,-9223372036854775807-1, -1, 0, 1]:
                s.add(x)
            print(len(s), 0 in s, -1 in s, -9223372036854775807-1 in s)
            n=0
            for j in range(-400,401):
                n+=j*1048576 in s
            print(n)
            s.clear()
            print(len(s), 0 in s,-1 in s)
        s=set()
        fill(s)
        fill(s)
        s.add(5)
        print(0 in s, 5 in s,len(s))
    """,
    "table-zero-member": """
        s = {0}
        s.clear()
        s.add(0)
        print(len(s),1 in s, -1 in s, 0 in s)
        s.clear()
        print(1 in s,0 in s,len(s))
        print(None in s,"x" in s)
    """,
    "float-amplitude": """
        import random
        class Sample:
            def __init__(self, n):
                self.scale = float(n)
            def step(self):
                return int(random.random() * self.scale)
        def noise(x):
            return int(abs(x) * -0.8 + 0.1), int(x / -2.0), int(-x)
        random.seed(42)
        for n in [0,17,9223372036854775807]:
            s=Sample(n)
            for j in range(4):
                print(s.step())
        for v in [-1.1, -0.00002, 1e10, 9007199254740992.0]:
            a,b,c=noise(v)
            print(a,b,c)
    """,
    "float-signed-limits": """
        print(int(9223372036854774784.0),int(-9223372036854775808.0))
        print(int(0.0),int(-0.0),int(5e-324),int(-5e-324))
        x = (1.0 - 1.1102230246251565e-16) * 9223372036854775807
        print(int(x))
    """,
    "float-merge": """
        def bounded(x):
            return int(x*0.125)
        for scale in [2.5,-5.75,12345]:
            print(bounded(scale))
    """,
    "binary-window-matrix": """
        def check(x,start,stop):
            print(x[start:stop],x[start:stop:-1],x[start:stop:2],x[start:stop:-3])
            for y in [b"",b"\\x00",b"\\xff",b"\\xc3\\xa9",b"\\xa9"]:
                print(x.startswith(y,start,stop),x.endswith(y,start,stop),x.startswith((y,b"\\xff",b"ab"),start,stop))
        for x in [b"",b"\\xff",b"ab\\x00\\xff\\xc3\\xa9\\xff"]:
            for start in [-9223372036854775808,-9,-7,-4,-1,0,1,4,7,9,9223372036854775807]:
                for stop in [-9223372036854775808,-9,-7,-4,-1,0,1,4,7,9,9223372036854775807]:
                    check(x,start,stop)
    """,
    "binary-build": """
        print(bytes(),bytes(3),bytes(False),bytes(True),bytes(b"\\xff"))
        print(bytes((0,1,True,255)),bytes([0,17,34,51,68]+[250,255]))
        print(bytes(range(8)),bytes(range(255,-1,-1)))
        print(bytes([]),bytes(()),bytes(range(0)))
        def pack(x):return bytes(x)
        print(pack([1,2,3]),pack([255,34]))
    """,
    "binary-build-cursor": """
        data=bytes(range(256))
        it=iter(data)
        print(next(it),bytes(it),next(it,None))
        print(bytes(iter(b'')),bytes(iter((1,2,3))),bytes(iter(range(25))))
        print(bytes(list(data))==data,len(set(data)),len(set(iter(data))),len(set("ááa")))
        a=list("á🍏")
        a.extend("bc")
        print(len(a),a[0],a[1],a[2],a[3])
        b=list((1,2))
        b.extend(range(3,6))
        print(len(b),sum(b))
    """,
    "binary-build-whole": """
        data=bytes(range(256))
        print(data,repr(data),str(data),ascii(data))
        def subseq(d,x):
            return x in d
        for i in range(256):
            part=bytes([i])
            print(part,subseq(data,part),part in data[:i],data.startswith(part,i),data.endswith(part,None,i+1))
        print(data[:127]+data[127:] == data)
    """,
    "binary-literals": """
        def get():return b"\\x00" b"\\x80\\xff" b"1\\x7f?\\n"
        x=get()
        print(x, repr(x), ascii(x),str(x),x[0],x[1],x[-1],len(x),bool(x),bool(b""))
        print(b"'",b'\\"',b"a'\\t\\r\\v\\f\\a\\b\\\\\\"\\n\\xff")
        print(f"{x} {x!s} {x!a} {x!r}", int(b" -1_2\\t"))
        print(b"\\xc3\\xa9"[1],len(b"\\xc3\\xa9"),len("é"))
    """,
    "binary-union": """
        def f(x):
            if x=="hi": return 3
            return x
        print(f("hi"),f(42),f(b"hi"),f(None))
        def g(x):
            print(x,x==b"x",x=="x",x!=b"x",bool(x),repr(x))
        g("x")
        g(b"x")
        g(b"")
        g("")
    """,
    "binary-table": """
        def blob(x):return x
        keys={b"\\xaa":1,b"\\xbb":2,b"":3,b"\\x00\\xaa":4}
        print(keys[blob(b"\\xaa")],keys[b"\\xbb"],keys[b""],keys[blob(b"\\x00\\xaa")])
        keys[b"\\x00"]=8
        print(len(keys),keys[blob(b"\\x00")],blob(b"\\x00") in keys)
        print(len({b"\\xaa",b"\\xbb",b"\\xbb"}), (b"\\xbb",0)>(b"\\xaa",9))
    """,
    "binary-slices": """
        def select(x,k): return x[k]
        for x in [b"\\x00\\x01\\x80\\xff",b"",b"hello",b"\\xed\\xed"]:
            print(x[:],x[::-1],x[-3:],x[-10:50],x[2:1])
            for step in [-5,-2,-1,1,2,5]:
                print(select(x,slice(None,None,step)),x[-2:1:step],x[3:0:step])
    """,
    "binary-affix": """
        def check(method,s):
            print(method((b"\\xff",b"\\xc3"),s,-1),method(b"",s,None),method((),s))
        for x in [b"\\xff\\x00\\xc3\\xa9",b"\\xff",b""]:
            for s in [-8,-2,0,2,4,6]:
                check(x.startswith,s)
                check(x.endswith,s)
        print(b"x".startswith((b"x",1)), b"\\x01".endswith(b"\\x01"), b"".startswith(b"",1))
    """,
    "binary-cursors": """
        def expand(x):
            out=list(x)
            out.extend(x)
            print(len(out),sum(out),sum(x),all(x),any(x))
            for i,b in enumerate(x):print(i,b,out[i])
            it=iter(x)
            print(next(it,None),sum(it))
        expand(b"\\xff\\x00\\xaa")
        expand(b"")
    """,
    "binary-membership": """
        def test(x,y):
            print(0 in x,255 not in x,True in x,b"" in x,b"\\x00\\xff" in x,y in x,x<y,x>=y)
        test(b"A\\x00\\xff",b"\\xff")
        test(b"",b"\\xff")
        test(b"\\xff\\x01AA",b"A")
        print("🍊" in "a🍊b","" in "","abc" not in "ab")
    """,
    "binary-combine": """
        def f(x,y,n):
            print((x+y)*n,n*x,x*y[0],x+b"")
        f(b"\\xaa",b"\\x02\\xff",2)
        f(b"",b"\\xfe",0)
        f(b"\\xff",b"\\x00",-2)
    """,
    "stream-index": """
        class Box:
            def __init__(self,i): self.v=i
            def bump(self): self.v+=7
            def merge(self,other):
                self.v=self.v-other.v if self.v>20 else self.v+other.v
                return self
        def fold(rows):
            total=rows[0]
            for other in rows[1:]:
                total=total.merge(other)
            return total
        def build(n):
            rows=[None]*n
            for i in range(n): rows[i]=Box(i)
            for x in rows: x.bump()
            return fold(rows)
        a=build(1)
        b=build(1)
        print(a is b,a.v,b.v,build(253).v)
        a.bump()
        print(a.v,b.v)
    """,
    "stream-appended": """
        class Box:
            def __init__(self,i): self.v=i
            def bump(self): self.v+=7
            def merge(self,other):
                self.v=self.v-other.v if self.v>20 else self.v+other.v
                return self
        def fold(rows):
            total=rows[0]
            for other in rows[1:]:
                total=total.merge(other)
            return total
        def build(n):
            rows=[]
            for i in range(n): rows.append(Box(i))
            for x in rows: x.bump()
            acc=rows[0]
            for item in rows[1:]: acc=acc.merge(item)
            return acc
        print(build(2).v,build(11).v)
    """,
    "stream-free": """
        class Vector:
            def __init__(self,i):
                self.v=i
                self.w=-2
        def change(x): x.w+=x.v
        def update(acc,x):
            acc.v+=x.w
            acc.w-=x.v
            return acc
        def work(n):
            xs=[Vector(i) for i in range(n)]
            for x in xs: change(x)
            for x in xs: change(x)
            acc=xs[0]
            for x in xs[1:]: acc=update(acc,x)
            return acc
        r=work(155)
        print(r.v,r.w)
    """,
    "stream-escaped": """
        saved=[]
        class Box:
            def __init__(self,i): self.v=i; saved.append(self)
            def bump(self): self.v+=7
            def merge(self,other):
                self.v=self.v-other.v if self.v>20 else self.v+other.v
                return self
        def fold(rows):
            total=rows[0]
            for other in rows[1:]:
                total=total.merge(other)
            return total
        def build(n):
            rows=[None]*n
            for i in range(n): rows[i]=Box(i)
            for x in rows: x.bump()
            return fold(rows)
        x=build(6)
        print(x is saved[0],x.v,len(saved))
        for item in saved: print(item.v)
    """,
    "stream-choice": """
        class Box:
            def __init__(self,i): self.v=i
            def bump(self): self.v+=7
            def merge(self,other):
                self.v=self.v-other.v if self.v>20 else self.v+other.v
                return other
        def fold(rows):
            total=rows[0]
            for other in rows[1:]:
                total=total.merge(other)
            return total
        def build(n):
            rows=[None]*n
            for i in range(n): rows[i]=Box(i)
            for x in rows: x.bump()
            return fold(rows)
        print(build(7).v)
    """,
    "stream-math": """
        from math import sin,cos,sqrt
        class Radius:
            def __init__(self,n):
                self.u=cos(n)
                self.v=sin(n)
            def scale(self):
                z=sqrt(self.v*self.v+self.u*self.u)
                self.u/=z
                self.v/=z
            def add(self,y):
                self.u+=y.u
                self.v+=y.v
                return self
        def run(n):
            points=[Radius(i) for i in range(n)]
            for p in points: p.scale()
            acc=points[0]
            for q in points[1:]: acc=acc.add(q)
            return acc
        v=run(1000)
        print(v.u,v.v)
    """,
    "transcendental-pair": """
        from math import sin,cos,log
        def pair(x):
            print(sin(x),cos(x))
        for x in [-0.,2.4,-1.5,5e-324,1e-99,1e99,1.7976931348623157e308]:
            pair(x)
            if x>0: print(log(x),x**0.5)
    """,
    "hook-delimiter": """
        class T:
            def __repr__(self): return '#'
        for s in [None,"!"]:
            print(T(),T(),sep=s,end=s)
            print(1,2,sep=s,end=s)
    """,
    "hook-alias-change": """
        def instead(x):
            print("alternate")
        show=print
        class X:
            def __repr__(self):
                global show
                show=instead
                return "first"
        x=X()
        show(x)
        show(x)
    """,
    "hook-change-arity": """
        def other(values): return False
        test=any
        class X:
            def __bool__(self):
                global test
                test=other
                return True
        values=[X()]
        print(test(values),test(values))
    """,
    "hook-late-kind": """
        class A:
            def __init__(self): self.values=[self]
            def __bool__(self):
                self.values.append("new")
                return True
            def __str__(self): return "old"
        a=A()
        print(a.values[0])
        if a: print(a.values[1])
    """,
    "hook-mixed-payloads": """
        class Zero:
            def __len__(self): return 0
            def __str__(self): return "zero"
        class Yes:
            def __bool__(self): return True
            def __repr__(self): return "yes"
            def __format__(self,spec): return "formatted"
        for x in [Zero(), True, 0, Yes(), "a", None]:
            print(x, f"{x}", bool(x), not x)
            if x: print("taken")
    """,
    "hook-consumers": """
        class A:
            def __init__(self,x): self.x=x
            def __bool__(self):
                print('bool',self.x)
                return self.x
        class B:
            def __len__(self):
                print('len')
                return 1
        x=[A(False), B(), A(True)]
        print(any(x), all(x))
        print(all([B(),B()]))
    """,
    "hook-bool-order": """
        class A:
            def __init__(self,x): self.x=x
            def __bool__(self):
                print('test', self.x)
                return self.x
            def __repr__(self): return str(self.x)
        a,b = A(False), A(True)
        if a and b or a: print("failed")
        print((a and b) or a)
        print(not (a and b))
        if not (a and b): print("ok")
        print(2 if (b or a) and b else 9)
        print(len([x for x in [a,b] if x and b]))
        while a and b: print("failed")
    """,
    "hook-side-effect": """
        class Appender:
            def __init__(self): self.items=[self]
            def __repr__(self):
                self.items.append(None)
                return "x"
        a=Appender()
        print(a.items[0])
        print(a.items[1])
    """,
    "hook-implicit": """
        class Parent:
            def __repr__(self): return f"é{self.n}😊'"
            def __init__(self, n): self.n=n
        class Child(Parent):
            def __str__(self): return "child"
        for a in [Parent(1), Child(2)]:
            print(a, str(a), repr(a), ascii(a), f"({a}){a!s} {a!a} {a!r}")
    """,
    "hook-shadow": """
        class Tag:
            def __str__(self): return "class"
            def __len__(self): return 0
        def shadow(): return "instance"
        v=Tag()
        v.__str__=shadow
        v.__len__=shadow
        print(str(v), v.__str__(), len(v), bool(v), v.__len__())
    """,
    "hook-order": """
        class Echo:
            def __init__(self,n): self.n=n
            def __str__(self):
                print('see',self.n,end='.')
                return str(self.n)
        def arg(n):
            print("arg",n,end='!')
            return Echo(n)
        print("a",arg(1),arg(2),123,sep="+",end="?")
        print(arg(3),sep=None,end=None)
    """,
    "hook-format": """
        class Example:
            def __str__(self): return "str"
            def __format__(self, spec): return "fmt" + spec
            def __repr__(self): return "repr"
        x=Example()
        print(f"{x} {x!s} {x!r} {x!a}")
    """,
    "hook-boolean": """
        class Maybe:
            def __init__(self,n): self.n=n
            def __len__(self):
                print('length')
                return self.n
            def __bool__(self):
                print('bool')
                return self.n == 0
        for m in [Maybe(0), Maybe(1)]:
            print(len(m), bool(m), not m)
            if m: print('yes')
            print(m and 4 or 1)
    """,
    "hook-optional": """
        class OnlyLen:
            def __init__(self,n): self.n=n
            def __len__(self): return self.n
            def __repr__(self): return str(self.n)
        def show(item):
            print(item, bool(item), not item, f"{item!a}")
            if item: print('yes')
        show(OnlyLen(0))
        show(None)
        show(OnlyLen(4))
    """,
    "hook-aliased": """
        class A:
            def __len__(self): return True
            def __repr__(self): return "💻"
        a=A()
        f=len
        g=ascii
        print(f(a),g(a),repr(a),not a)
    """,
    "hook-expansion-chain": """
        class A:
            def __init__(self,x): self.x=x
            def __str__(self): return str(self.x)
        class B:
            def __str__(self): return 'B'
        print(A(B()))
    """,
    "slice-insert-delete": """
        def mutate(a,b,step):
            x=list(range(6))
            x[a:b]=[7,8,9]
            alias=x
            original=alias[a:b:step]
            x[a:b:step]=original[::-1]
            for v in alias: print(v)
            print(len(alias))
        for p in range(-8,9):
            for q in range(-8,9):
                mutate(p,q,-3)
                mutate(p,q,2)
    """,
    "slice-optional": """
        x=[None,None,None]
        a=x[1:]
        a.append("ok")
        print(a[0] is None,a[1] is None,a[2])
        a[:]=x
        print(len(a),a[0] is None)
        x=[]
        y=x[:]
        y.append(1)
        print(y[0])
    """,
    "slice-raw": """
        def indices(values, key):
            print(key.start,key.stop,key.step)
            for x in values[key]:print(x)
        indices([1,2,3],slice(-99,99,2))
        indices([1,2,3],slice(None,None,-2))
        a=slice("bad",0,0)
        print(a.start,a.stop,a.step)
    """,
    "slice-assignment": """
        def dump(x):
            print(len(x))
            for v in x:print(v)
        x=[1,2,3,4,5]
        alias=x
        x[::-1]=alias
        dump(x)
        x[1:3]=x
        dump(alias)
        alias[4:2]=(9,8)
        dump(x)
        x[2:8:2]=[77,88,99]
        dump(alias)
        x[8:1:-3]=range(3)
        dump(alias)
        x[1:-2]=[]
        dump(alias)
        x[:]=[1,3,5]
        dump(x)
        x[:]=[]
        dump(alias)
    """,
    "slice-delete": """
        def remove(lo,hi,step):
            x=[1,2,3,4,5]
            del x[lo:hi:step]
            print(len(x))
            for v in x:print(v)
        for lo in range(-6,7):
            for hi in range(-6,7):
                for step in (1,-1,2,-2,3,-3):
                    remove(lo,hi,step)
        x=[5,6,7]
        del x[::-1]
        print(len(x))
        x.append(42)
        print(x[0])
    """,
    "slice-record-alias": """
        class Item:
            def __init__(self,n):self.n=n
        x=[Item(1),Item(2),Item(3)]
        y=x[::-1]
        y[0].n=4
        print(x[2].n,y[0] is x[-1])
        x[1:]=y
        print(x[0].n,x[1].n,x[2].n,x[3].n,x[0] is x[3])
        del y[:]
        print(x[1].n,len(y))
    """,
    "slice-iterator": """
        x=[1,2,3,4]
        x[1:3]=iter(x)
        for v in x:print(v)
        y=["a","b","c"]
        y[0:2]="Ω🐍"
        print(y[0],y[1],y[2])
        x[2:5]+=x[3:]
        for v in x:print(v)
    """,
    "slice-limits": """
        x=[1,2,3,4]
        n=-9223372036854775808
        m=9223372036854775807
        s='é🐍🐈z'
        print(s[n:m],s[m:n:n],s[::n],s[::m])
        print(x[m:n:n][0],x[::m][0],x[::n][0])
        del x[m:n:n]
        print(len(x),x[-1])
        x[::n]=[8]
        print(x[-1])
    """,
    "slice-utf8": """
        def show(text):
            for lo in range(-6,7):
                for hi in range(-6,7):
                    for n in (1,2,3,-1,-2,-3):
                        print(text[lo:hi:n])
            print(text[:],text[::-1],text[1:-1],text[-2::-2],text[:0:-1],text[1::2])
        show("a🐍é\\0z")
        show("èéàa")
        show("")
    """,
    "slice-list": """
        def show(values):
            a=values[::-1]
            a[0]=101
            print(a[0],values[-1],len(values[1:3]),len(values[4:1]))
            for lo in range(-6,7):
                for hi in range(-6,7):
                    for step in (1,2,3,-1,-2,-3):
                        result=values[lo:hi:step]
                        print(len(result))
                        for item in result: print(item)
        show([10,20,30,40,50])
    """,
    "slice-tuple": """
        v=('red', 100, 2.5, True, 'blue')
        a,b,c=v[::-2]
        print(a,b,c,len(v[4:1]),len(v[:0:-1]))
        print(v[1:3][0],v[-4::-1][1])
        print(v[False:True][0],v[None:None:-2][0])
    """,
    "slice-descriptor": """
        def f(s,k):
            print(k.start,k.stop,k.step,bool(k),s[k])
        f("déjà",slice(3))
        f("déjà",slice(1,3))
        f("déjà",slice(None,None,-1))
        f("déjà",slice(2,None,None))
        def local(slice):
            print(slice,slice[1:])
        local("shadow")
    """,
    "slice-order": """
        def mark(n):
            print(n)
            return n
        def source():
            print("source")
            return [1,2,3,4]
        def data():
            print("data")
            return [8,9]
        print(source()[mark(0):mark(2):mark(1)][0])
        source()[mark(0):mark(2):mark(1)]=data()
        del source()[mark(1):mark(3):mark(2)]
    """,
    "slice-widen": """
        def cut(k):
            return "aéΩ"[k]
        print(cut(slice(None,2)),cut(slice(1,None)),cut(slice(None,None,-1)))
        def result(x):
            return x[-1::-1]
        a=result([1,2,3])
        a.append(7)
        print(a[0],a[3])
    """,
    "affix-gates": """
        import sys
        if not sys.platform.startswith(("freebsd", "lin")):
            import no_linux
        if sys.platform.endswith("d", 0, -1):
            import another_target
        if not sys.platform.endswith("n", 1, 3):
            import missing_target
        print(sys.platform, "a".endswith(("a", 3)), "".startswith(("",None)))
        print("".startswith(()), "abc".endswith(()), bool("".startswith))
    """,
    "affix-window": """
        def show(s):
            for start in range(-6,7):
                for end in range(-6,7):
                    print(s.startswith("é",start,end),s.endswith("🐍",start,end),
                          s.startswith("",start,end),s.endswith("",start,end),
                          s.startswith(("a","🐍"), start,end),s.endswith(("é","\\0"), start,end))
        show("a🐍é\\0")
        show("")
        show("éa🐍")
        print("🦎b".startswith("b",True), "a🦎b".endswith("🦎",None,-1))
    """,
    "affix-alias": """
        def test(matches,needle,i):
            return matches(needle,i)
        for i in range(-2,4):
            first="🍌abc".startswith
            last="b".endswith
            print(test(first,"a",i),test(last,"b",i))
            choose=first if i%2 else last
            print(choose(("b","🍌")),choose("abc",i,None))
    """,
    "affix-widen": """
        def gate(s,prefix):
            starts=s.startswith
            if starts(prefix,1):
                print("one")
            else:
                print("two")
        gate("ax",("x","y"))
        gate("ab",("f","g"))
        gate("ay",("x","y"))
    """,
    "affix-dynamic-bounds": """
        def check(s,start,end):
            return s.endswith(("y","🐍"),start,end)
        print(check("xy",None,2),check("a🐍y",0,None),check("🐍",1,None))
        print("a".endswith("a",-9223372036854775808,9223372036854775807))
    """,
    "version-gates": """
        import sys
        v=sys.version_info
        print(v >= (3,14), v <= (3,14), v < (3,14,9), (3,15) > v)
        print(v == (3,14,5,'final',0),v != (3,14,5))
        if sys.platform=="win32":
            import not_for_this_platform
        elif v < (3,12):
            import not_for_this_python
        else:
            print(v[0],v.minor,sys.platform)
        print(sys.implementation.name == sys.implementation.name,sys.implementation.version.major>=0)
    """,
    "tuple-order": """
        def run(a,b):
            print(a==b,a!=b,a<b,a>b,a>=b,a<=b)
        for n in range(-1,3):
            run((1,n,'b'),(1,1,'a'))
            run((1,3,'b'),(1,n,'b'))
        print((0,9)<(5,"foo"),(2,"hi")>(1,4))
        print((1,True)==(1,1),()<=(),(1,2)>(1,))
    """,
    "tuple-runtime-version": """
        from sys import version_info
        def f(n):
            return version_info>=(3,n)
        for n in range(12,17):
            print(f(n))
    """,
    "system-fields": """
        import sys
        from sys import platform, maxsize, version_info
        print(platform,sys.platform,sys.byteorder,maxsize,sys.maxunicode,sys.hexversion)
        print(version_info.major,sys.version_info.minor,version_info.micro)
        print(version_info.releaselevel,version_info.serial,version_info[-2])
        a,b,c,d,e=sys.version_info
        print(a,b,c,d,e,len(version_info))
    """,
    "sys-passed": """
        from sys import version_info
        def get(v):
            return v.minor,v[1],v[3],v.releaselevel
        a,b,c,d=get(version_info)
        print(a,b,c,d)
    """,
    "float-compensation": """
        print(sum([1e16,1.0,-1e16]))
        print(sum([1.0,-1e16],10000000000000000))
        print(sum([1.0,-1e16],10000000000000000.0))
        print(sum([1e16,1.0,-1e16],True))
        print(sum([0.1]*100))
        print(sum([1e16,1.0,-1e16]*17,0.25))
    """,
    "float-special": """
        import math
        print(sum([-0.0,-0.0],start=-0.0),sum([-0.0]),sum([-0.0],0.0))
        print(sum([1e308,1e308]),sum([-1e308,-1e308]),sum([1e309,1.0]))
        print(math.isfinite(sum([1e308,1e308])),math.isfinite(3.0))
        print(math.isfinite(sum([1e309,-1e309])))
    """,
    "float-iterator": """
        def run(n):
            it=iter([0.25*i for i in range(n)])
            print(sum(it),sum(it),sum(it,-0.0))
        run(0)
        run(5)
        run(17)
    """,
    "float-seed": """
        print(sum(range(10),start=0.25))
        print(sum([1,1,1,1,1],1e16))
        print(sum([True,False],start=True),sum([],start=True))
        print(sum([10**16,1,-10**16],0.0))
    """,
    "global-rebinding": """
        def query():
            return len([0,1])
        print(query())
        def len(x):
            return 'own'
        print(query())
        del len
        print(query())
    """,
    "global-annotation": """
        abs: int
        def f(x):
            return abs(x)
        print(f(-5))
    """,
    "builtin-value-join": """
        for yes in [True,False]:
            if yes:
                len=6
            print(len is None)
            if yes:
                del len
    """,
    "module-builtin": """
        f=sum
        def sum(xs):
            return 77
        print(f([1,2]),sum([1]))
        del sum
        print(sum([1,2]))
    """,
    "conditional-builtin": """
        def alt(x):
            return 20
        for t in [True,False]:
            if t:
                len=alt
            print(len([1,2]))
            if t:
                del len
    """,
    "builtin-namespace": """
        import builtins
        from builtins import all as every
        print(builtins.sum([1,2,3]),every([1,2]),builtins.len([1,2]))
    """,
    "sum-borrow": """
        def total(xs):
            return sum([k*k for k in xs])
        def f(xs,n):
            x=101
            for i in range(n):
                x+=total(xs)
            y=x
            for j in range(n):
                y-=total(xs)
            return x,y
        x,y=f([1,3,5],21)
        print(x,y)
        x,y=f([8,7],0)
        print(x,y)
    """,
    "sum-int": """
        print(sum(range(-12,57,3)),sum((1,2,3)),sum([1,2,3],-26))
        print(sum([True,False,True]),sum([6,7],start=4))
        print(sum([sum(range(i)) for i in range(14)]))
        def nums(a):
            a.append(6)
            return a
        def seed(a):
            a.append(-1)
            return 4
        x=[3]
        print(sum(nums(x),start=seed(x)))
    """,
    "empty-folds": """
        print(all(()),any(()),sum(()))
        print(all([]),any([]),sum([],43))
        print(all(range(0)),any(range(0)),sum(range(0),start=9))
    """,
    "early-folds": """
        it=iter([0,0,5,8,0,33,9])
        print(any(it),next(it,-1),all(it),next(it,-1))
        print(sum(it),next(it,-1))
        print(all([1,2,-1]),any((0,-1,0)),all([1,2,0]),any([0,0]))
        print(any(""),all("a"),any(["","ok"]),all(["ok",""]))
    """,
    "fold-callables": """
        def run(values,op):
            return op(values)
        def yes(x):
            return -9
        print(run([1,0,2],all),run([1,2,3],sum),run([0,0,0],any),run([1],yes))
    """,
    "repeat-borrow": """
        def total(xs):
            t=0
            for k in [i*i for i in xs]:
                t+=k
            return t
        def f(xs,n):
            x=101
            for i in range(n):
                x+=total(xs)
            y=x
            for j in range(n):
                y-=total(xs)
            return x,y
        x,y=f([1,3,5],21)
        print(x,y)
        x,y=f([8,7],0)
        print(x,y)
    """,
    "repeat-random": """
        import random
        def draw(a):
            return random.randrange(a)
        def f(n):
            total=0
            for i in range(n):
                total+=draw(32)
            return total
        random.seed(8)
        print(f(8),f(16))
    """,
    "repeat-branches": """
        def term(n):
            return n*n+1
        def f(n,a):
            s=1
            for i in range(n):
                if a:
                    b=term(7)
                else:
                    b=term(10)
                s+=b
            return s
        print(f(30,True),f(31,False))
    """,
    "repeat-order": """
        def kernel(x):
            t=0.0
            for j, v in enumerate([x*0.1, x*0.3, x*0.7]):
                t+=v*j
            return t
        def repeated(n,x):
            total=0.0001
            for i in range(n):
                total+=kernel(x)
            return total
        print(repeated(0,3),repeated(19,2),repeated(55,17))
    """,
    "repeat-nested": """
        def f(n, x):
            total=81
            for i in range(n):
                amounts=[j+x for j in range(5)]
                p=0
                for j,k in zip(amounts,amounts):
                    p+=j*k
                total-=p
            return total
        print(f(0,3),f(17,1),f(37,9))
    """,
    "repeat-empty": """
        def term(x):
            return 10//x
        def f(n,x):
            answer=6
            for i in range(n):
                answer+=term(x)
            return answer
        print(f(0,0),f(-1,0),f(13,5),f(7,3))
    """,
    "repeat-mutators": """
        def step(x):
            x[0]+=3
            return x[0]
        def f(n):
            x=[1]
            total=0
            it=iter([9,5,7])
            for i in range(n):
                total+=step(x)
            print(total,x[0])
            for i in range(n):
                total+=next(it,-9)
            return total
        print(f(0),f(2),f(10))
    """,
    "repeat-dependence": """
        def f(n):
            total=0
            for i in range(n):
                partial=0
                for j in range(5):
                    partial+=i+j+total
                total+=partial
            return total
        print(f(0),f(7))
    """,
    "copy-observations": """
        def mutate(a):
            a[0]=10
            return 0
        a=[7,8]
        print(len(list(a)),bool(a.copy()),list(a)[-1])
        print(a.copy()[mutate(a)],a[0])
        print(list(a) is a,a.copy() is a)
        it=iter(a)
        print(len(list(it)),next(it,-1))
        b=list(a)
        a.clear()
        print(len(b),len(a))
    """,
    "copy-reduction": """
        def f(xs):
            n=len(list(xs))
            total=0
            for i in range(1,n):
                if n%i==0:total+=1
            return total==0
        print(f([1,2,3]), f([1]))
    """,
    "division-signs": """
        def parts(i,j):
            return i//j, i%j, 1.0/j,-0.0/j
        for i in range(6):
            for j in range(1,4):
                a,b,c,d=parts(i,j)
                print(a,b,c,d)
        for i in range(-12,4):
            print(i//3,i%3,-1.0/(i-9))
        print(8.0/True,7//True)
    """,
    "extend-alias": """
        a=[1,2,3]
        b=a
        a.extend(b)
        a.extend((5,7))
        it=iter(range(4))
        next(it)
        a.extend(it)
        print(next(it,44),a is b,len(a),b[5],b[6],b[-1])
        text=list("x🤖")
        text.extend("Ä🖋")
        print(len(text),text[1],text[-1])
    """,
    "source-resize": """
        def f(a):
            if len(a)<7: a.append(len(a)+2)
            return len(a)
        a=[0,2]
        b=[f(a) for i in a if i!=1]
        for i,x in enumerate(b): print(i,x)
        print(len(a),len(b))
    """,
    "copy-size": """
        def alter(a):
            a.append(8)
            a*=-3
            a.extend([1,2])
        x=[0]*5
        a=[i+len(x) for i in range(len(list(x))) if i!=3]
        b=a.copy()
        alter(a)
        print(len(x), len(a), len(b))
        for i,n in enumerate(b): print(i*n)
    """,
    "builder-bound": """
        def transform(seq):
            return [i+len(seq) for i in range(len(list(seq)))]
        def transform2(seq):
            return [seq[i] + 1 for i in range(len(seq)) if i%2==0]
        items=[4]*17
        for _ in range(4):
            items=transform(items)
            for i,n in enumerate(transform2(items)): print(i,n,i*n)
    """,
    "list-alias-resize": """
        def f(n):
            a=[x for x in range(6)]
            for i in range(n):
                b=a
                b+=[i]
            return a
        print(len(f(4)))
    """,
    "nested-builders": """
        def f(n):
            for j in range(n):
                a=[i+j for i in range(j) if i%2]
                print(j,len(a))
            a=[i*j for i in range(n) for j in range(i)]
            print(len(a))
        f(7)
    """,
    "enumerate-start": """
        def pairs(items, start):
            for i,v in enumerate(items,start=start):
                print(i,v)
        pairs("x🦄z",-3)
        pairs("x🦄z",0)
        for i,v in enumerate(range(9,-1,-2), True):
            print(i,v)
    """,
    "shared-iterator": """
        a=iter([10,20,30,40,50])
        print(a is iter(a))
        print(next(a))
        for x,y in zip(a,a):
            print(x,y)
            break
        print(next(a),next(a),next(a,-1))
    """,
    "partial-zip": """
        a=iter(range(9))
        z=zip(a,[2])
        for i,j in z: print(i,j)
        print(next(a))
        for i,j in z: print(i,j)
        print(next(a))
        for i in a: print(i)
    """,
    "nested-products": """
        def make():
            return enumerate(zip("abc", [1,2], [True,False]),-1)
        pairs=make()
        for n,(a,b,c) in pairs: print(n,c,b,a)
        for x in zip(range(3)):
            print(x[0])
        for a,b in zip((1,3), (7,8)):
            print(a,b)
    """,
    "materialize-cursor": """
        data=[1,2,3]
        it=iter(data)
        print(next(it,0))
        data.append(4)
        tail=list(it)
        print(len(tail), tail[-1])
        data.append(5)
        print(next(it,0), next(it,9))
        p=list(enumerate([10,20,30]))
        print(p[2][0],p[0][1])
    """,
    "cursor-fallback": """
        it=iter(range(2))
        print(next(it,None),next(it,None),next(it,None))
        print(len(list(zip())))
    """,
    "bounded-motion": """
        def reverse(a, i,j):
            while not j<=i:
                a[i],a[j]=a[j],a[i]
                i+=1
                j-=1
            return i,j
        a=[i*i for i in range(39)]
        first,last=reverse(a,1,37)
        print(first,last,a[0],a[1],a[36],a[37],a[38])
    """,
    "bounded-float-edges": """
        def check(i):
            if i<17.5: print("less",i)
            if 17.5<i: print("more",i)
            while i<18.4: i+=1
            return i
        for j in range(16,21):
            print(check(j))
    """,
    "nested-updates": """
        def fresh():
            a=3*[3]
            for i in range(7):
                for j in range(10, -1, -1):
                    if j==i: continue
                    a[j%3]+=4
                    a[i%3]=a[1]-2
            return a
        for i in range(8):
            a=fresh()
            while i>0:
                a[0],a[1],a[2]=a[2],a[0],a[1]
                i-=1
            print(a[0], a[1], a[2])
    """,
    "growth-alias": """
        def change(a): a[-1]+=7
        def f():
            a=[2]+[4]
            for i in range(20):
                b=a if i%2 else [5,6]
                b[0]+=3
                change(b)
            a.append(a[0])
            print(a[0],a[1],a[2])
        f()
    """,
    "return-buffer": """
        def data(n):
            return [-3]*n
        for n in [0,1,31,32,64,65,230,4]:
            items=data(n)
            if n:
                items[n-1]=n
                print(items[0],items[-1],len(items))
            else: print(len(items))
    """,
    "previous-buffer": """
        def make(n):
            return [n]*3
        old=make(-1)
        for n in range(7):
            new=make(n)
            print(new[0],old[0])
            old=new
    """,
    "single-buffer-carry": """
        def make(n):
            return [n]*5
        old=[-1]
        for n in range(6):
            current=make(n)
            old[0]+=8
            print(current[0],old[0])
            old=current
    """,
    "resize-buffer": """
        def make(n):
            return [n]
        for i in range(8):
            a=make(i)
            for j in range(16):
                a.append(j)
            print(a[0],a[-1])
    """,
    "buffer-store": """
        def make(n):
            return [n]*2
        saved=[]
        for i in range(5):
            values=make(i)
            saved.append(values)
            values[1]=9
        for a in saved:print(a[0],a[1])
    """,
    "repeat-alias": """
        class Item:
            def __init__(self,x): self.x=x
        a=[Item(10)]
        b=4*a
        c=b*2
        b[1].x=88
        print(a[0].x,c[6].x,b is a,c is b,b[3] is a[0])
        b[1]=Item(-1)
        print(a[0].x,b[1].x,c[5].x)
        same=b
        b*=3
        print(b is same, len(b), b[-3].x)
        b*=-50
        print(len(same),same is b)
        b.append(Item(11))
        print(same[0].x)
    """,
    "concat-alias": """
        a=[1,2,3,4,5]
        b=a
        a+=a
        print(len(b),a is b,a[6],a[-1])
        c=b+a
        c[1]=10
        print(c is b,c[1],a[1],c[-5])
        d=[] + [1] + [] + ["hello"]
        d += d
        for x in d:print(x)
        n=2
        n*=[True,False]
        print(n[-2],len(n))
    """,
    "repeat-layout": """
        class Item:
            def __init__(self,n): self.n=n
        items=[None]*11
        for i in range(len(items)):
            items[i]=Item(i)
        for item in items:print(item.n)
        print(len([1]*False),len([]*52))
        a=[1,2]*0
        a+=["test"]
        print(a[0])
    """,
    "format-fields": """
        small=-83
        what="月 = \\x00 café"
        print(f"v{small} {small!s} {small!r} {small!a}")
        print(f"{small = } {what=} { what = !s} {what:}")
        print("pre" f" {{ {what} }}" " post" f"{-8.125} {True} {None}")
        print(f"{str()}:{bool()}:{42/5}:{2**61+1}")
    """,
    "format-quotes": """
        for s in ["", "café", "mañana", "🙂", "墨", "'", "'\\"", "\\v\\n\\r\\t\\f\\x7f\\x1f\\u009f", "\\u00a0\\u2028\\u2029\\u200d\\u3000\\u0378\\U000e0001", "\\\\"]:
            print(f"{s!s}:{s!a}:{s!r}:{s=}")
            print(s, repr(s), ascii(s), len(repr(s)))
    """,
    "format-order": """
        def mark(n):
            print(n)
            return n*10
        print(f"{{{mark(1)}{mark(2)}{mark(3)}}}")
        x="ha"
        x += "!"
        print(3*x, x * -5, x*True, x * 0)
        x*=2
        print(x+" ends", len(x))
    """,
    "format-variant": """
        for x in [True, 1, 3.18, "no", None]:
            print(f"{x!r}?", str(x), ascii(x))
    """,
    "math-primitives": """
        import math
        from time import monotonic, perf_counter
        print(monotonic() <= monotonic(), perf_counter() <= perf_counter())
        for n in [-8,-3,0,1,2,1000000]:
            print(math.sin(n), math.cos(n))
        for k in range(21):
            print(math.factorial(k))
        print(math.factorial(True), math.factorial(False))
    """,
    "range-materialize": """
        a=-9223372036854775808
        b=9223372036854775807
        for start,stop,step in [(a,b,b),(b,a,a),(5,5,3),(b,b-13,-3),(a,a+10,4),(b,a,1),(a,b,-1)]:
            span=range(start,stop,step)
            result=list(span)
            print(len(span),len(result))
            for i in result:print(i)
            for i in span:print(i)
    """,
    "builder-mutation": """
        source=[1,2,3]
        def extend_one(n):
            if n<5:
                source.append(n+10)
            return n
        items=[extend_one(k) for k in source if k!=2]
        items.append(22)
        source.clear()
        print(len(source),len(items))
        for x in items:print(x)
        matrix=[x+y for x in range(3) for y in range(x+1)]
        print(len(matrix),matrix[5])
    """,
    "builder-at-minimum": """
        for i in range(1):
            print(len([j for j in range(-9223372036854775808,-9223372036854775803)]))
    """,
    "dynamic-exponent": """
        for e in [-5, -1, 0, 2, 7]:
            print(pow(-2,e),(-2)**e)
        for x in [2.0, 3, True]:
            print(pow(x,0.5), pow(x,2), x**2)
        for x in [False, True, 2]:
            print(x & True, x ^ False, x | True)
    """,
    "dynamic-divmod": """
        for a in [2,3.5,-2.0,-5]:
            for b in [3,-2,-1.5]:
                d,r=divmod(a,b)
                print(d,r,a//b,a%b,a/b)
    """,
    "true-division-rounded": """
        for a in [-2**63,2**63-1, 2**53+1]:
            for b in [3, 2**53+3, -7, 2**63-1]:
                print(a/b)
    """,
    "capture-comprehension": """
        def values(x):
            f=lambda: x
            seq=[x+1 for x in range(2)]
            first=[lambda: x for x in range(4)]
            second=[lambda: x for x in range(2)]
            return f,seq,first,second
        f,s,a,b=values(7)
        print(f(),s[0],s[1],a[0](),a[2](),b[1]())
    """,
    "capture-loop-comprehension": """
        def create():
            rows=[]
            for x in range(4):
                row=[lambda: (x,y) for y in range(x+1)]
                rows.append(row[0])
            return rows
        for f in create():
            x,y=f()
            print(x,y)
    """,
    "capture-comprehension-default": """
        fs=[lambda z=i:z+i for i in range(3)]
        for f in fs:
            print(f(),f(9))
    """,
    "closure-default-factory": """
        def factory(n):
            def report(x=n):
                return x
            return report
        one=factory(1)
        two=factory(2)
        print(one(),two(),one(7),two())
    """,
    "closure-mutable-default": """
        def factory():
            def add(x,data=[]):
                data.append(x)
                return len(data)
            return add
        a=factory()
        b=factory()
        print(a(2),a(3),b(4),a(5))
    """,
    "closure-deleted-rebind": """
        def maker():
            def read():
                return n
            def later(x):
                nonlocal n
                n = x
            n = 4
            del n
            return read,later
        a,b=maker()
        b(9)
        print(a())
    """,
    "closure-method-snapshot": """
        def add(n):
            return lambda obj: obj.x+n
        class C:
            read=add(3)
        a=C()
        a.x=4
        b=a.read
        C.read=add(6)
        print(b(),a.read(),b==a.read,b==b)
    """,
    "closure-varargs": """
        def capture(*xs,**ys):
            return lambda n:xs[0]+ys["y"]+n
        f=capture(9,y=5)
        g=capture(7,y=2)
        print(f(7),g(4))
    """,
    "closure-wide": """
        def factory(n):
            def inc():
                nonlocal n
                n=n+1
                return n
            return inc
        f=factory(10**12)
        print(f(),f())
    """,
    "closure-counters": """
        def counter(value):
            def add(delta=1):
                nonlocal value
                value += delta
                return value
            def read():
                return value
            return add, read
        a, ra = counter(5)
        b, rb = counter(9)
        print(ra(), rb(), a(), a(4), b(2), ra(), rb(), a is b)
    """,
    "closure-relay": """
        def outer(x):
            def relay():
                def writer(y):
                    nonlocal x
                    x = y
                return writer, lambda: x
            before = relay()
            x = x + 10
            return relay, before
        mk, pair = outer(3)
        update, get = pair
        set2, get2 = mk()
        print(get(),get2())
        set2(7)
        print(get())
        update(2)
        print(get2())
    """,
    "closure-loop": """
        def make():
            fs = []
            for i in range(4):
                fs.append(lambda: i)
            return fs
        fs = make()
        for f in fs:
            print(f(),f is fs[0])
    """,
    "closure-defaults": """
        def factory(n):
            def report(value=n):
                return value+n
            n = n * 2
            return report
        f = factory(4)
        g = factory(6)
        print(f(),g(),g(8),f(1),f is g, f == f)
    """,
    "closure-decorator": """
        def add(n):
            def decorate(fn):
                def wrapped(x):
                    return n+fn(x)
                return wrapped
            return decorate
        @add(7)
        def inc(x):
            return x+1
        @add(4)
        def square(x):
            return x*x
        print(inc(2), square(3), inc(7))
    """,
    "closure-recursion": """
        def fibs(n):
            def fib(x):
                if x < 2:
                    return x
                return fib(x-1)+fib(x-2)
            return fib(n)
        print(fibs(8), fibs(12))
    """,
    "closure-identity": """
        def make():
            return lambda: 1
        a=make()
        b=make()
        print(a==b,a is b,a is a,a(),b())
    """,
    "closure-method": """
        def factory(base):
            class Scale:
                def __init__(self, n=3):
                    self.n=n+base
                def __call__(self,x):
                    return self.n*x + base
                def value(self):
                    return self.n-base
            return Scale
        T=factory(4)
        s=T()
        t=T(2)
        f=s.value
        print(s(2),f(),t.value(),f==s.value,f==t.value)
    """,
    "closure-shadow": """
        def foo(x):
            class C:
                x=47
                def read(self):
                    return x
            a=C()
            return a.read
        f=foo(7)
        print(f())
    """,
    "packed-calls": """
        def ordered(x, /, y=2, *args, z=3, **kw):
            print(x, y, len(args), z, len(kw))
            print(kw["x"], kw["args"], kw["kw"], "é" in kw)
            kw["x"] += y
            return kw["x"]
        print(ordered(6,x=7,args=4,kw=1))
        print(ordered(7,5,4,3,z=8,x=2,args=2,kw=4,é=6))
    """,
    "packed-receiver": """
        class Count:
            def __init__(*args):
                args[0].val = args[1]
            def add(*args):
                return args[0].val + args[1]
        c = Count(7)
        print(c.add(3))
    """,
    "packed-extra": """
        def collect(*items):
            return items
        def bind(**kv):
            return kv
        t = collect(7, "x")
        s = collect(4)
        print(t[0], t[1], s[0], len(collect()))
        a = bind(x=3)
        b = bind(x=4)
        b["x"] += 1
        print(a["x"], b["x"], len(bind()))
    """,
    "packed-discard": """
        def side(x):
            print(x)
            return x
        def decorator(*args, **kwargs):
            return lambda f:f
        @decorator(side(1), side(2), a=side(3), b=side(4))
        def inc(x):
            return x+1
        print(inc(9), decorator(1)(inc)(4))
    """,
    "text-keys": """
        d={"":1,"é":2,"😀":3,"x\\0y":4}
        d["é"] = 5
        d["Hello"] = 7
        d["World"] = 8
        d["World!"] = 9
        d["😀😀"] = 10
        print(len(d),d[""], d["é"], d["😀"],d["x\\0y"],d["World"])
        print("x" in d, "😀" in d, "😀😀" in d)
        s={"😀","abc","😀","xy"}
        print("ab" in s,"😀" in s,"xy" in s,len(s))
    """,
    "lambda-default": """
        x = 7
        def side(n):
            print(n)
            return n
        f = lambda a=side(3), *, y=side(x): a+y+x
        x = 20
        print(f(), f(6,y=1), (lambda: x)())
    """,
    "lambda-decorator": """
        def tag():
            return lambda obj: obj
        @tag()
        def twice(x):
            return x + x
        print(twice(7), tag()(twice)(8))
    """,
    "lambda-choice": """
        fs = [lambda a: a+1, lambda b: b*2, lambda c: 3-c]
        for fn in fs:
            print(fn(7), fn(1))
    """,
    "choice-identity": """
        def f():return 1
        def g():return 2
        class A:
            def read(self):return 3
        class B(A):pass
        a=A()
        b=A()
        for cb in [g,f]:
            print(cb is f, cb is not g, cb == g)
        for typ in [A,B]:
            print(typ is B, typ is not A)
        for getter in [a.read, b.read]:
            print(getter == a.read, getter != b.read, getter())
    """,
    "choice-callable": """
        class Shift:
            def __init__(self,n):
                self.n=n
            def __call__(self,x,*,y=4):
                self.n+=1
                return x+y+self.n
        class Derived(Shift):
            pass
        def replacement(x, y=9):return x*y
        def run(fn, n):return fn(n,y=2)
        shift=Derived(10)
        shift.__call__=replacement
        print(shift(4), shift.__call__(4))
        for cb in [shift, replacement]:
            print(run(cb,5))
    """,
    "choice-writes": """
        class Base:
            n=77
        class B(Base):
            pass
        for i in [0,1,0]:
            obj=Base() if i else B()
            obj.n=i
            print(obj.n)
            del obj.n
            print(obj.n)
    """,
    "choice-optional": """
        def inc(x):return x+1
        def times(x):return x*4
        def apply(f,x):
            if f is not None:
                return f(x)
            return -1
        for cb in [inc,times,None]:
            print(apply(cb,3))
    """,
    "choice-keywords": """
        def test(a=7, *, b=8):return a*10+b
        def other(b=3, a=11):return b-a
        def select(i):return test if i else other
        def tick(log,value):
            log.append(value)
            return value
        log=[]
        for i in [0,1,1,0]:
            handler=select(tick(log,i))
            print(handler(b=tick(log,4)),len(log))
    """,
    "choice-functions": """
        def first(n):return n+1
        def second(n):return 'text'
        def third(n):return n==2
        def apply(fn,x):return fn(x)
        functions=[first, second, third]
        for fn in functions:
            print(apply(fn,2))
        print(functions[1](4))
    """,
    "choice-methods": """
        class Counter:
            def __init__(self,x):self.x=x
            def add(self,n=2):
                self.x+=n
                return self.x
            def sub(self,n=3):
                self.x-=n
                return self.x
        a=Counter(10)
        b=Counter(20)
        ops=[a.add, a.sub, b.add]
        for op in ops:
            print(op())
        print(a.x, b.x)
    """,
    "choice-receivers": """
        class Base:
            def apply(self,x):return self.value+x
        class A(Base):
            def __init__(self,x):self.value=x
        class B(Base):
            def __init__(self,x):
                self.pad=88
                self.value=x+4
        class C(A):
            def apply(self,x):return self.value-x
        for i in [0,1,2]:
            factory=A if i==0 else (B if i==1 else C)
            item=factory(7)
            saved=item.apply
            item.value+=1
            print(item.value,saved(3),item.apply(8))
    """,
    "choice-defaults": """
        def first(x,items=[]):
            items.append(x)
            return len(items)
        def second(x,items=[1,2,3]):
            items.append(x)
            return len(items)
        def invoke(s,x):return s(x)
        for i in [0,1,1,0]:
            f=first if i else second
            print(invoke(f,i))
    """,
    "choice-bound-free": """
        def free(x): return x+20
        class Cell:
            def call(self,x):return x*10
        c=Cell()
        for x in [1,2,3,4]:
            callback=c.call if x%2 else free
            print(callback(x))
    """,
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
            # Cross several refills, visiting both recurrence boundaries.
            for i in range(640):
                print(random.randrange(9223372036854775807), random.random(),
                      random.randrange(-139, 35, 3))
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


def signed_order():
    rows = []
    for a in (0, 1, -1, 2**63 - 1, -(2**63), 2**64, -(2**130), 2**130):
        x = signed(a)
        for b in (1, -7, 0, 2**130, 2**64, -(2**130), x, signed(signed(x + 1) - 1)):
            y = signed(b)
            rows.append((x == y, x != y, x < y, x > y, x <= y, x >= y))
        rows.append((x in {0, 42}, x == 0, 0 < x, x < 0, x != 42, x >= 1, x <= 1))
    return lines(*rows)


CASES = {
    "percent_wide": (
        """
        for n in [2**90, -(2**90)+7]:
            print("%#034X %#o %d %.2g" % (n,n,n,n))
        """,
        (),
        lines(*[("%#034X %#o %d %.2g" % (n, n, n, n),) for n in (0, 7)]),
    ),
    "math-wide": (
        """
        import math
        for bits in [1023, 1024, 1025, 4097]:
            x = (1 << bits) + 3
            print(math.log2(x), math.log(x), math.log10(x))
            print(math.ceil(x) == x, math.floor(-x) == -x)
        """,
        (),
        lines(*[(math.log2(3), math.log(3), math.log10(3)), (True, True)] * 4),
    ),
    "reuse-wide-input": (
        """
        def rec(n):
            if not n: return 0
            return 1 + rec(n-1)
        def read(x):
            return rec(6) + (1 if x else 0)
        def act(items):
            for x in items: print(read(x))
        act([0, 1 << 71, 0, -(1 << 75), 0])
        """,
        (),
        lines(*[(6,)] * 5),
    ),
    "reuse-wide-output": (
        """
        def rec(n):
            if n == 0: return 1
            return 2 * rec(n-1)
        def act(items):
            for x in items: print(rec(x))
        act([4, 4, 71, 71, 75, 75, 3, 3])
        """,
        (),
        lines((16,), (16,), (0,), (0,), (0,), (0,), (8,), (8,)),
    ),
    "relation-wrap-min": (
        """
        from sys import argv
        def check(n):
            a=[1]*n
            for i in range(n-1,-1,-1):
                try:
                    return a[i]
                except IndexError:
                    return 123
            return 456
        print(check(int(argv[1])))
        """,
        (str(MIN),),
        lines((123,)),
    ),
    "class-conditional-other": (SAME["class-conditional"], ("other",), None),
    "class-condition-method-other": (SAME["class-condition-method"], ("other",), None),
    "class-local-fallback-other": (SAME["class-local-fallback"], ("other",), None),
    "class-condition-closure-other": (
        SAME["class-condition-closure"],
        ("other",),
        None,
    ),
    "class-combination-other": (SAME["class-combination"], ("other",), None),
    "class-conditional-delete-other": (
        SAME["class-conditional-delete"],
        ("other",),
        None,
    ),
    "class-failure-other": (SAME["class-failure"], ("other",), None),
    "tuple-format-choice-other": (SAME["tuple-format-choice"], ("other",), None),
    "type-wide-range-cursor": (
        """
        big=1<<1000
        for start,stop,step in [(0,big,1),(big,0,-1),(0,1,big),(big,big,1)]:
            try:
                it=iter(range(start,stop,step))
                print(type(it).__name__)
            except ValueError: print("zero")
        """,
        (),
        lines(
            *[("range_iterator",), ("range_iterator",), ("zero",), ("range_iterator",)]
        ),
    ),
    "table-float-wide": (
        """
        keys={2**99,-2**63,0}
        print(float(2**99) in keys, 6.338253001141147e29 in keys, -9223372036854775808.0 in keys)
        """,
        (),
        lines((True, False, True)),
    ),
    "table-huge-probe": (
        """
        s={0,1}
        m={0:"zero",1:"one"}
        def present(n):
            print(n in s, n in m, n not in s)
        present(1<<200)
        present(-(1<<200))
        present((1<<200)+1)
        present(-1)
        """,
        (),
        lines(*([(True, True, False)] * 3 + [(False, False, True)])),
    ),
    "float-crossing": (
        """
        def conv(x):
            return int(x)
        print(conv(0.5), conv(9223372036854775808.0), conv(-9223372036854777856.0))
        print(int(float(9223372036854775807)),int(-1e300),int(1e300))
        """,
        (),
        lines((0, MIN, X - 2047), (MIN, 0, 0)),
    ),
    "integer-order": (
        """
        def show(a,b):
            print(a==b,a!=b,a<b,a>b,a<=b,a>=b)
        for x in [0,1,-1,2**63-1,-2**63,2**64,-2**130,2**130]:
            for y in [1,-7,0,2**130,2**64,-2**130]:
                show(x,y)
            show(x,x)
            show(x+1-1,x)
            print(x in {2**64,2**130,-2**130,42},x==0,0<x,x<0,x!=42,x>=1,x<=1)
    """,
        (),
        signed_order(),
    ),
    "hook-wide-len": (
        """
        class C:
            def __len__(self): return (1 << 80)+7
        print(len(C()))
    """,
        (),
        b"7\n",
        "OverflowError",
    ),
    "slice-huge": (
        """
        n=2**120+1
        k=slice(-n,n,n)
        print(k.start,k.stop,k.step)
        print("abé"[k],"abc"[::n],"abc"[::-n])
        x=[0,1,2,3]
        print(len(x[k]),len(x[::n]))
        """,
        (),
        lines((-1, 1, 1), ("", "abc", "cba"), (0, 4)),
    ),
    "slice-argv": (
        """
        import sys
        print(len(sys.argv[1:]))
        for arg in sys.argv[:0:-1]: print(arg)
        """,
        ("foo", "bar", "🍌"),
        None,
    ),
    "affix-huge": (
        """
        n=2**120
        s='éabc'
        print(s.startswith("",n),s.endswith("bc",None,n),s.startswith("é",-n),s.endswith("",-n,-n))
        """,
        (),
        lines((True, False, True, True)),
    ),
    "sum-initial-width": (
        """
        def f(x):
            return sum([-18446744073709551616.0,1e16,1.0,-1e16],start=x)
        print(f(2**64),f(9),f(-2**64))
        """,
        (),
        lines(
            tuple(
                sum([-18446744073709551616.0, 1e16, 1.0, -1e16], signed(x))
                for x in [2**64, 9, -(2**64)]
            )
        ),
    ),
    "sum-input-overflow": (
        "print(sum([2**1200],start=0.25))",
        (),
        lines((0.25,)),
        "OverflowError",
    ),
    "sum-boundaries": (
        """
        x=9223372036854775807
        print(sum([x,1]),sum([x,x,x]),sum([x,-x,1],start=2**68))
        """,
        (),
        lines((MIN, X - 2, 1)),
    ),
    "enumerate-cross-word": (
        """
        for i,j in enumerate([3,4,5],9223372036854775807): print(i,j)
        for i,j in enumerate([6,7],2**73+1): print(i,j)
        """,
        (),
        lines((X, 3), (MIN, 4), (MIN + 1, 5), (1, 6), (2, 7)),
    ),
    "counter-wide-escape": (
        """
        def make():
            i = 0
            while i<27:
                i+=1
                if i==13:
                    i=2**71+43
                    break
            return i
        print(make())
        """,
        (),
        lines((43,)),
    ),
    "counter-strict-limits": (
        """
        def less(i):
            if i < -9223372036854775808:
                print("low", i)
            if i > 9223372036854775807:
                print("high", i)
            print(i)
        less(-9223372036854775809)
        less(9223372036854775808)
        """,
        (),
        lines((X,), (MIN,)),
    ),
    "nested-update-overflow": (
        """
        def f():
            a=[9223372036854775790, -9223372036854775790]
            for i in range(8):
                for j in range(6):
                    a[0]+=1
                    a[1]-=1
            print(a[0],a[1])
        f()
        """,
        (),
        lines((signed(X + 31), signed(-X - 31))),
    ),
    **{
        f"guard-{n}": (
            """
            import math, sys
            def source():
                print("read")
                return int(sys.argv[1])
            def add(x,y):return x+y
            n=source()
            print("start", n)
            for i in range(math.factorial(n)):
                print(add(i,n))
                if i==2:break
            print("end")
        """,
            [str(n)],
            lines(
                ("read",),
                ("start", n),
                *((n + i,) for i in range(min(3, signed(math.factorial(n))))),
                ("end",),
            ),
        )
        for n in (0, 1, 2, 4, 20, 21, 23)
    },
    **{
        f"power-guard-{n}": (
            """
            import sys
            n=int(sys.argv[1])
            for i in range(2**n):
                print(i)
                if i==2:break
            print(n)
        """,
            [str(n)],
            b"63\n" if n == 63 else None,
        )
        for n in (2, 62, 63)
    },
    "format-big": (
        """
        for x in [2**99,-(2**99),2**63,2**63-1]:
            print(f"[{x}] {str(x)} {x!r} {x!a}")
    """,
        [],
        "".join(f"[{v}] {v} {v} {v}\n" for v in [0, 0, MIN, X]).encode(),
    ),
    "factorial-policies": (
        """
        import math
        for n in [0,1,20,21,22,40,63,64,65,66,67,1024]:
            print(math.factorial(n))
    """,
        [],
        lines(
            *[
                (signed(math.factorial(n)),)
                for n in (0, 1, 20, 21, 22, 40, 63, 64, 65, 66, 67, 1024)
            ]
        ),
    ),
    "range-high-start": (
        """
        n=2**112
        s=range(n+1,n+10,3)
        print(len(s))
        for x in list(s):print(x)
        d=range(n+10,n+1,-4)
        print(len(d))
        for x in list(d):print(x)
    """,
        [],
        b"3\n1\n4\n7\n3\n10\n6\n2\n",
    ),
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
    "descriptor-class-raw-call": (
        """
        def f(cls):
            return cls
        raw = classmethod(f)
        raw()
    """,
        "TypeError",
    ),
    "power-zero-negative": (
        """
        x=-0.0
        print(x**-0.5)
    """,
        "ZeroDivisionError",
    ),
    "power-finite-overflow": (
        """
        print(1e-200**-2.0)
    """,
        "OverflowError",
    ),
    "index-shrunk-inside-call": (
        """
        def shrink(b):
            b.pop()
        def last(a):
            shrink(a)
            return a[1]
        print(last([3,7]))
    """,
        "IndexError",
    ),
    "index-assign-after-shrink": (
        """
        def shrink(b):
            b.pop()
        a=[1,2]
        shrink(a)
        a[-2]=9
        print(a[-1])
    """,
        "IndexError",
    ),
    "index-unpack-alias": (
        """
        def resize(a):
            a.append(5)
        a=[3,4]
        b=a
        resize(b)
        x,y=a
        print(x,y)
    """,
        "ValueError",
    ),
    "index-common-min-error": (
        """
        def read(a):
            return a[-3]
        print(read([1,2,3]))
        print(read([7,8]))
    """,
        "IndexError",
    ),
    "dict-view-mutation": (
        """
        d={1:10,2:20}
        for x in d.values():
            print(x)
            d[3]=0
    """,
        "RuntimeError",
    ),
    "dict-key-mutation": (
        """
        a={1:10}
        for k in a:
            a[2]=1
    """,
        "RuntimeError",
    ),
    "dict-view-pre-step": (
        """
        d={0:1}
        x=iter(d.items())
        d.clear()
        for k,v in x: print(k,v)
    """,
        "RuntimeError",
    ),
    "float-overflow-trunc": (
        """
        print(int((1e300*1e300)/1e300))
    """,
        "OverflowError",
    ),
    "float-nan-trunc": (
        """
        x=1e999
        print(int(x-x))
    """,
        "ValueError",
    ),
    "float-inf-trunc": (
        """
        print(int(-1e999))
    """,
        "OverflowError",
    ),
    "binary-negative-count": (
        """
        print(bytes(-1))
    """,
        "ValueError",
    ),
    "binary-invalid-range": (
        """
        print(bytes(range(257)))
    """,
        "ValueError",
    ),
    "binary-invalid-cursor": (
        """
        print(bytes(iter((1,2,-1))))
    """,
        "ValueError",
    ),
    "binary-invalid-text": (
        """
        print(bytes('abc'))
    """,
        "TypeError",
    ),
    "binary-invalid-item": (
        """
        print(bytes([1,'x']))
    """,
        "TypeError",
    ),
    "binary-count-size": (
        """
        print(bytes(9223372036854775807))
    """,
        "OverflowError",
    ),
    "binary-bad-index": (
        """
        print(b'x'[-2])
    """,
        "IndexError",
    ),
    "binary-bad-window": (
        """
        print(b'xyz'.endswith((b'x',1)))
    """,
        "TypeError",
    ),
    "binary-bad-needle": (
        """
        print('xy' in b'xyz')
    """,
        "TypeError",
    ),
    "binary-bad-order": (
        """
        print(b'xy'<'xyz')
    """,
        "TypeError",
    ),
    "binary-bad-int": (
        """
        print(int(b"\\x00\\xff"))
    """,
        "ValueError",
    ),
    "binary-bad-byte": (
        """
        print(256 in b'')
    """,
        "ValueError",
    ),
    "binary-bad-stride": (
        """
        print(b''[::0])
    """,
        "ValueError",
    ),
    "stream-empty": (
        """
        class Box:
            def __init__(self,i): self.v=i
            def bump(self): self.v+=7
            def merge(self,other):
                self.v=self.v-other.v if self.v>20 else self.v+other.v
                return self
        def fold(rows):
            total=rows[0]
            for other in rows[1:]:
                total=total.merge(other)
            return total
        def build(n):
            rows=[None]*n
            for i in range(n): rows[i]=Box(i)
            for x in rows: x.bump()
            return fold(rows)
        print(build(4).v)
        print(build(0).v)
    """,
        "IndexError",
    ),
    "stream-negative": (
        """
        class Box:
            def __init__(self,i): self.v=i
            def bump(self): self.v+=7
            def merge(self,other):
                self.v=self.v-other.v if self.v>20 else self.v+other.v
                return self
        def fold(rows):
            total=rows[0]
            for other in rows[1:]:
                total=total.merge(other)
            return total
        def build(n):
            rows=[None]*n
            for i in range(n): rows[i]=Box(i)
            for x in rows: x.bump()
            return fold(rows)
        print(build(-1).v)
    """,
        "IndexError",
    ),
    "stream-precedence": (
        """
        from math import sqrt
        class Box:
            def __init__(self,i): self.v=1.0/(i-4)
            def bump(self): self.v=sqrt(self.v)
            def merge(self,other):
                self.v=self.v-other.v if self.v>20 else self.v+other.v
                return self
        def fold(rows):
            total=rows[0]
            for other in rows[1:]:
                total=total.merge(other)
            return total
        def build(n):
            rows=[None]*n
            for i in range(n): rows[i]=Box(i)
            for x in rows: x.bump()
            return fold(rows)
        print(build(8).v)
    """,
        "ZeroDivisionError",
    ),
    "stream-map-error": (
        """
        class Box:
            def __init__(self,i): self.v=i
            def bump(self): self.v=1.0/(self.v-4)
            def merge(self,other):
                self.v=self.v-other.v if self.v>20 else self.v+other.v
                return self
        def fold(rows):
            total=rows[0]
            for other in rows[1:]:
                total=total.merge(other)
            return total
        def build(n):
            rows=[None]*n
            for i in range(n): rows[i]=Box(i)
            for x in rows: x.bump()
            return fold(rows)
        print(build(7).v)
    """,
        "ZeroDivisionError",
    ),
    "hook-delimiter-error": (
        """
        class T:
            def __repr__(self): return '#'
        print(T(),sep=4)
    """,
        "TypeError",
    ),
    "hook-object-error": (
        """
        class T:
            def __repr__(self): return self
        print(T())
    """,
        "TypeError",
    ),
    "hook-bad-str": (
        """
        class A:
            def __str__(self): return 1
        a=A()
        print(str(a))
    """,
        "TypeError",
    ),
    "hook-bad-repr": (
        """
        class A:
            def __repr__(self): return None
        a=A()
        print(ascii(a))
    """,
        "TypeError",
    ),
    "hook-bad-format": (
        """
        class A:
            def __format__(self,spec): return 0
        a=A()
        print(f"{a}")
    """,
        "TypeError",
    ),
    "hook-bad-bool": (
        """
        class A:
            def __bool__(self): return 1
        a=A()
        print(not a)
    """,
        "TypeError",
    ),
    "hook-bad-len": (
        """
        class A:
            def __len__(self): return -1
        a=A()
        print(bool(a))
    """,
        "ValueError",
    ),
    "hook-bad-length": (
        """
        class A:
            def __len__(self): return None
        a=A()
        print(len(a))
    """,
        "TypeError",
    ),
    "len-none": (
        """
        print(len(None))
    """,
        "TypeError",
    ),
    "len-scalar": (
        """
        print(len(1+2))
    """,
        "TypeError",
    ),
    "len-slice": (
        """
        print(len(slice(1,2)))
    """,
        "TypeError",
    ),
    "slice-zero-str": (
        """
        print("abc"[::0])
    """,
        "ValueError",
    ),
    "slice-zero-tuple": (
        """
        print(len((1,2)[::0]))
    """,
        "ValueError",
    ),
    "slice-zero-list": (
        """
        del [1,2][::0]
    """,
        "ValueError",
    ),
    "slice-zero-priority": (
        """
        print("abc"["bad":"bad":0])
    """,
        "ValueError",
    ),
    "slice-length-mismatch": (
        """
        x=[1,2,3]
        x[::2]=[1]
    """,
        "ValueError",
    ),
    "slice-invalid": (
        """
        print("abc"["bad":1])
    """,
        "TypeError",
    ),
    "affix-prefix-miss": (
        """
        print("test".startswith(("no",2,"te")))
    """,
        "TypeError",
    ),
    "affix-suffix-miss": (
        """
        print("test".endswith(("st",None)))
        print("test".endswith(("zzz",None)))
    """,
        "TypeError",
    ),
    "affix-index-type": (
        """
        print("test".startswith((),0,1.5))
    """,
        "TypeError",
    ),
    "tuple-cross-order": (
        """
        print((1,3)<(1,'hi'))
    """,
        "TypeError",
    ),
    "invalid-sum-positional": (
        """
        sum(iterable=[1,2])
    """,
        "TypeError",
    ),
    "invalid-sum-start": (
        """
        sum([1],2,start=0)
    """,
        "TypeError",
    ),
    "invalid-sum-key": (
        """
        sum([1],s=0)
    """,
        "TypeError",
    ),
    "invalid-all-count": (
        """
        all([True],False)
    """,
        "TypeError",
    ),
    "invalid-any-key": (
        """
        any(x=[1])
    """,
        "TypeError",
    ),
    "scalar-not-callable": (
        """
        x=1
        x(2)
    """,
        "TypeError",
    ),
    "conditional-not-callable": (
        """
        for yes in [False, True]:
            if yes:
                len=0
            len([1,2])
    """,
        "TypeError",
    ),
    "builtin-del-unbound": (
        """
        del sum
    """,
        "NameError",
    ),
    "builtin-del-repeated": (
        """
        len=42
        del len
        del len
    """,
        "NameError",
    ),
    "builtin-local-before-init": (
        """
        def f():
            print(len)
            len=7
            return len
        print(f())
    """,
        "UnboundLocalError",
    ),
    "repeat-raises": (
        """
        def term(x):
            return 10//x
        def f(n,x):
            answer=6
            for i in range(n):
                answer+=term(x)
            return answer
        print(f(2,0))
    """,
        "ZeroDivisionError",
    ),
    "division-sign-change": (
        """
        def f(j):
            return 1.0/j
        for j in range(3,-1,-1):
            print(f(j))
    """,
        "ZeroDivisionError",
    ),
    "exhausted-iterator": (
        """
        it=iter([1])
        next(it)
        next(it)
    """,
        "StopIteration",
    ),
    "negative-power-range": (
        """
        import sys
        n=int('-1')
        for i in range(2**n):print(i)
    """,
        "TypeError",
    ),
    "negative-factorial-range": (
        """
        import math
        n=int('-20')
        for i in range(math.factorial(n)):print(i)
    """,
        "ValueError",
    ),
    "repeat-overflow": (
        """
        a=[42,43]*9223372036854775807
    """,
        "MemoryError",
    ),
    "factorial-negative": (
        """
        from math import factorial
        print(factorial(-1))
    """,
        "ValueError",
    ),
    "factorial-float": (
        """
        import math
        print(math.factorial(2.0))
    """,
        "TypeError",
    ),
    "range-len-overflow": (
        """
        print(len(range(-9223372036854775808,9223372036854775807)))
    """,
        "OverflowError",
    ),
    "range-list-overflow": (
        """
        print(len(list(range(-9223372036854775808,9223372036854775807))))
    """,
        "OverflowError",
    ),
    "range-comprehension-first": (
        """
        print(len([1//(i-i) for i in range(-9223372036854775808,9223372036854775807)]))
    """,
        "ZeroDivisionError",
    ),
    "invalid-floating-operator": (
        """
        print(1.0 & 7)
    """,
        "TypeError",
    ),
    "zero-runtime-negative": (
        """
        for e in [1,-1]:print(pow(0,e))
    """,
        "ZeroDivisionError",
    ),
    "closure-deleted": (
        """
        def run(x):
            def get():return x
            del x
            return get
        print(run(1)())
    """,
        "NameError",
    ),
    "closure-owner-empty": (
        """
        def run():
            def get():return x
            print(x)
            x=4
            return get
        run()
    """,
        "UnboundLocalError",
    ),
    "closure-never-bound": (
        """
        def run():
            def get():return x
            if False: x=4
            return get
        print(run()())
    """,
        "NameError",
    ),
    "closure-delete-twice": (
        """
        def run(x):
            def remove():
                nonlocal x
                del x
            remove()
            remove()
        run(1)
    """,
        "NameError",
    ),
    "choice-none": (
        """
        def f():return 1
        for cb in [f,None]:
            print(cb())
        """,
        "TypeError",
    ),
    "choice-invalid-init": (
        """
        class A:
            pass
        class B:
            def __init__(self):return 1
        for make in [A,B]:
            x=make()
        """,
        "TypeError",
    ),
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
    # Each run starts with the same empty working directory. Output
    # files, including their contents, are observable program results.
    def execute(command, label):
        cwd = folder / label
        cwd.mkdir()
        result = subprocess.run(
            command, cwd=cwd, capture_output=True, check=False, timeout=10
        )
        return result, {
            str(p.relative_to(cwd)): p.read_bytes()
            for p in cwd.rglob("*") if p.is_file()
        }

    ref, files = execute([sys.executable, "-IB", path, *args], "reference")
    if error:
        # Message-less exceptions such as MemoryError have no colon.
        assert ref.returncode == 1
        assert ref.stderr.splitlines()[-1].partition(b":")[0] == error.encode()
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
            proc, actual = execute([dest, *args], f"{mode}-{level}")
            if files != actual:
                changed = sorted(k for k in set(files) | set(actual) if files.get(k) != actual.get(k))
                raise ValueError((mode, level, "output file mismatch", changed))
            # An explicit word oracle also covers a Python exception
            # avoided by the different integer contract in wrap64.
            if error and (mode == "python" or wrap is None):
                if proc.returncode != 1 or not proc.stderr.startswith(
                    error.encode() + b":"
                ):
                    raise ValueError((mode, level, error, proc))
            elif proc.returncode or proc.stderr or proc.stdout != expected:
                first = next(
                    (i for i, (a, b) in enumerate(zip(expected, proc.stdout)) if a != b),
                    min(len(expected), len(proc.stdout)),
                )
                start = max(0, first - 80)
                raise ValueError(
                    (
                        mode,
                        level,
                        f"offset {first}",
                        expected[start : start + 500],
                        proc.stdout[start : start + 500],
                        proc.stderr[:300],
                        proc.returncode,
                    )
                )


def case_names():
    # Dict construction silently overwrites a reused literal label. Check
    # the source as well as collisions between the assembled suites.
    tree = ast.parse(Path(__file__).read_text(encoding="utf-8"))
    for stmt in tree.body:
        if isinstance(stmt, ast.Assign) and isinstance(stmt.value, ast.Dict):
            seen = {}
            for key in stmt.value.keys:
                if isinstance(key, ast.Constant) and isinstance(key.value, str):
                    if key.value in seen:
                        raise ValueError(
                            f"duplicate case {key.value} on lines {seen[key.value]} and {key.lineno}"
                        )
                    seen[key.value] = key.lineno
    labels = [*SAME, *CASES, *ERRORS]
    if len(set(labels)) != len(labels):
        raise ValueError("case name shared between suites")
    return labels


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--compiler", type=Path, required=True)
    ap.add_argument("--clang", default="clang")
    ap.add_argument("--level", action="append", choices=["0", "1", "2", "3"])
    ap.add_argument("--ubsan", action="store_true")
    ap.add_argument(
        "--jobs", type=int, default=1, help="Concurrent independent case directories"
    )
    ap.add_argument("--case", action="append", choices=case_names())
    opts = ap.parse_args()
    if opts.jobs < 1:
        ap.error("--jobs must be positive")
    if not opts.level:
        opts.level = ["0", "3"]
    failed = 0
    cases = {k: (s,) for k, s in SAME.items()}
    cases.update(CASES)
    cases.update({k: (s, (), None, e) for k, (s, e) in ERRORS.items()})

    def run(name):
        with tempfile.TemporaryDirectory() as td:
            try:
                check(opts, Path(td), name, *cases[name])
            except (ValueError, subprocess.SubprocessError) as error:
                return name, error
        return name, None

    # Keep per-case policy and optimization order fixed. Isolate source
    # resolution, executables and cleanup even for repeated --case names.
    with ThreadPoolExecutor(max_workers=opts.jobs) as pool:
        for name, error in pool.map(run, opts.case or cases):
            if error is None:
                print("ok", name, flush=True)
            else:
                print("FAIL", name, error, flush=True)
                failed += 1
    if failed:
        raise SystemExit(f"{failed} failed cases")


if __name__ == "__main__":
    main()
