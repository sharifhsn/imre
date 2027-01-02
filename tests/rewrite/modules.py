"""Compile ordinary source packages and compare execution with CPython 3.14."""

import argparse
import subprocess
import sys
import tempfile
import textwrap
from pathlib import Path

CASES = {
    "deferred-import-through-relative-call": {
        "app.py": """
            from entry import run
            print(run())
        """,
        "entry.py": """
            def run():
                from pack.worker import read
                return read()
            def parked():
                import broken
        """,
        "pack/__init__.py": """
            print("open")
        """,
        "pack/worker.py": """
            def read():
                from . import data
                return data.VALUE
        """,
        "pack/data.py": """
            VALUE = 42
        """,
        "broken.py": """
            not valid source!
        """,
    },
    "deferred-import-global-effects": {
        "app.py": """
            import settings
            def update():
                import change
            print(settings.value)
            update()
            print(settings.value,hasattr(settings, "extra"))
        """,
        "settings.py": """
            value = 110
            extra = 1
        """,
        "change.py": """
            import settings
            settings.value = 220
            delattr(settings, "extra")
        """,
    },
    "deferred-import-ancestors": {
        "app.py": """
            import pack.api
            def load():
                from pack import api, flag, later
                print(api.x + flag + later.value)
            load()
            load()
        """,
        "pack/__init__.py": """
            flag = 89
        """,
        "pack/api.py": """
            x = 93
        """,
        "pack/later.py": """
            print("loaded")
            value = 5
        """,
    },
    "native-module-priority": {
        "_ast.py": """
            print('shadow')
            AST=0
        """,
        "app.py": """
            import _ast as a
            from _ast import AST, Module
            from _ast import *
            print(a.__name__,a.__doc__,a.__package__=='')
            print(AST is a.AST,Module is a.Module, Module.__module__)
            print(issubclass(Module,mod),issubclass(Module,AST),issubclass(Module,stmt))
            print(Name._fields,Name._attributes,Name.__match_args__)
            print(PyCF_ONLY_AST,PyCF_TYPE_COMMENTS,PyCF_ALLOW_TOP_LEVEL_AWAIT,PyCF_OPTIMIZED_AST)
        """,
    },
    "native-module-metadata": {
        "api.py": """
            from _ast import AST, stmt
            class Row(stmt):
                pass
            def read(c):return c._attributes
        """,
        "app.py": """
            from api import Row, AST, stmt, read
            print(issubclass(Row,AST),issubclass(Row,stmt),issubclass(AST,Row))
            print(Row.__module__,Row.__name__,read(Row),read(stmt))
        """,
    },
    "module-locally-bound": {
        "api.py": """
            import api
            def delete_name():
                delattr(api,"slice")
            class slice:pass
            class First(slice):pass
            class Second(slice):pass
            print(issubclass(First,slice),issubclass(Second,slice),slice.__module__)
            delete_name()
            print(slice.__module__)
        """,
        "app.py": """
            import api
        """,
    },
    "module-name-fallback-alternatives": {
        "api.py": """
            def unused(obj):
                delattr(obj,"__name__")
            if __name__=="__main__":
                import unavailable_script_cli
            print(__name__)
        """,
        "app.py": """
            import api
            print(api.__name__)
        """,
    },
    "module-name-after-deletion": {
        "api.py": """
            import api
            print(__name__)
            delattr(api,'__name__')
            if __name__ == 'builtins':
                print(__name__)
            if __name__ == '__main__':
                import unreachable
        """,
        "app.py": """
            import api
        """,
    },
    "module-name-explicit-change": {
        "api.py": """
            import api
            def use(other):
                other.__name__='__main__'
            use(api)
            if __name__=='__main__': print('changed')
        """,
        "app.py": """
            import api
        """,
    },
    "star-readonly-export-list": {
        "api.py": """
            __all__=['n','m']
            n=31
            m=11
        """,
        "app.py": """
            import api
            print(api.__all__)
            from api import *
            print(n,m)
        """,
    },
    "star-readonly-tuple": {
        "api.py": """
            __all__=('n','m')
            n=41
            m=13
        """,
        "app.py": """
            from api import __all__ as fields
            from api import *
            print(fields,m,n)
        """,
    },
    "module-reflect-builtin": {
        "api.py": """
            def len(value): return 13
            import api
            print(len('xyz'))
            delattr(api, 'len')
            print(len('xyz'))
        """,
        "app.py": """
            import api
        """,
    },
    "module-reflect-builtin-alias": {
        "api.py": """
            def len(value): return 13
            import api
            from builtins import delattr as clear
            print(len('xyz'))
            clear(api, 'len')
            print(len('xyz'))
        """,
        "app.py": """
            import api
        """,
    },
    "module-reflect-builtin-store": {
        "api.py": """
            import api
            def separate(value):return 25
            print(len('ab'))
            setattr(api,'len',separate)
            print(len('ab'))
            delattr(api,'len')
            print(len('ab'))
        """,
        "app.py": """
            import api
        """,
    },
    "module-reflect-builtin-key": {
        "api.py": """
            import api
            def len(value): return 42
            def clear(use_len):
                n='len' if use_len else 'zip'
                delattr(api,n)
            clear(True)
            print(len('abc'))
        """,
        "app.py": """
            import api
        """,
    },
    "star-partial-order": {
        "api.py": """
            a=1
            b=2
            __all__=['b','b','missing','a']
        """,
        "app.py": """
            a=91
            b=77
            try:
                from api import *
            except AttributeError as e: print(e)
            print(a,b)
        """,
    },
    "star-typed-data": {
        "api.py": """
            from defns import *
            q=5
        """,
        "defns.py": """
            s='a'
            _hidden=12
        """,
        "app.py": """
            q='unchanged'
            _hidden=51
            from api import *
            print(q,s,_hidden)
        """,
    },
    "star-between-imports": {
        "api.py": """
            x=42
        """,
        "app.py": """
            from api import *
            print(x)
            import api
            del api.x
            x=6
            from api import *
            print(x)
        """,
    },
    "star-empty-binding": {
        "api.py": """
            _private=4
        """,
        "app.py": """
            _private=11
            from api import *
            print(_private)
        """,
    },
    "star-public": {
        "api.py": """
            print('load')
            x = 3
            _y = 5
            def inc(a): return a + x
        """,
        "app.py": """
            _y=99
            from api import *
            print(x,inc(4),_y)
            from api import *
            print(x)
        """,
    },
    "star-literal": {
        "api.py": """
            __all__ = ['z','_p','z']
            x = 3
            z = 9
            _p = 'private'
        """,
        "app.py": """
            x = 17
            from api import *
            print(x,z,_p)
        """,
    },
    "star-empty": {
        "api.py": """
            print('initialized')
            __all__=()
            x = 3
        """,
        "app.py": """
            x = 5
            from api import *
            print(x)
        """,
    },
    "star-conditional": {
        "api.py": """
            flag=False
            if flag: y=13
            x=7
            z=8
            del z
        """,
        "app.py": """
            y=11
            z=33
            from api import *
            print(x,y,z)
        """,
    },
    "star-nested": {
        "data.py": """
            def triple(n):return n*3
            v=5
        """,
        "api.py": """
            from data import *
            def run(n):return triple(n)+v
        """,
        "app.py": """
            from api import *
            print(triple(3),v,run(2))
        """,
    },
    "star-rebind": {
        "api.py": """
            x=10
        """,
        "app.py": """
            import api
            api.x=9
            api.y=7
            from api import *
            api.x=3
            print(x,y,api.x)
        """,
    },
    "star-class": {
        "api.py": """
            class A:
                def __init__(self,x): self.x=x
                def show(self):return self.x
        """,
        "app.py": """
            from api import *
            print(A(17).show())
        """,
    },
    "star-partial": {
        "api.py": """
            a=8
            c=6
            __all__=('a','b','c')
        """,
        "app.py": """
            a=1
            c=9
            try:
                from api import *
            except AttributeError as e: print(e)
            print(a,c)
        """,
    },
    "star-relative": {
        "pkg/__init__.py": """
            from .data import *
        """,
        "pkg/data.py": """
            __all__=['a','fn']
            a=3
            def fn(x):return x+a
        """,
        "app.py": """
            from pkg import *
            print(fn(4),a)
        """,
    },
    "star-cycle": {
        "left.py": """
            a=1
            from right import *
            b=2
        """,
        "right.py": """
            b=17
            from left import *
            print('right',a,b)
        """,
        "app.py": """
            from left import *
            print(a,b)
        """,
    },
    "star-stub": {
        "api.py": """
            __all__=('x',)
            x=53
            y=12
        """,
        "api.pyi": """
            __all__=('y',)
            y:int
        """,
        "app.py": """
            y=3
            from api import *
            print(x,y)
        """,
    },
    "star-mutation": {
        "api.py": """
            x=[1]
            __all__=['x']
        """,
        "app.py": """
            from api import *
            import api
            x.append(3)
            print(api.x,x is api.x)
        """,
    },
    "star-shadow": {
        "api.py": """
            __all__=('len',)
            def len(x): return 73
        """,
        "app.py": """
            print(len('hello'))
            from api import *
            print(len('test'))
            del len
            print(len('abc'))
        """,
    },
    "star-deleted-bound": {
        "api.py": """
            x=7
            z=9
        """,
        "app.py": """
            import api
            delattr(api,'z')
            z=6
            from api import *
            print(x,z)
        """,
    },
    "star-ambient": {
        "api.py": """
            import sys
            print(sys.exception())
            __all__=['x']
            x=2
        """,
        "app.py": """
            try:
                raise ValueError('inside')
            except ValueError:
                from api import *
                print(x)
        """,
    },
    "module-overrides-builtin": {
        "lib.py": """
            def size():
                return len("abc")
        """,
        "app.py": """
            import lib
            def new_len(s):
                return 8
            print(lib.size())
            lib.len = new_len
            print(lib.size())
            del lib.len
            print(lib.size())
        """,
    },
    "qualified-import": {
        "lib.py": """
            class Box:
                class Nested:
                    def read(self): return self
            def run():
                return Box.Nested()
        """,
        "app.py": """
            from lib import Box as Container, run as alias
            print(Container,Container.__module__,Container.__name__)
            print(alias.__module__,alias.__name__,alias.__qualname__)
            item=alias()
            print(item.read.__module__,item.read.__qualname__,type(item))
        """,
    },
    "active-import": {
        "dep.py": "import sys\nprint(sys.exception())",
        "app.py": """
            import sys
            try:
                raise ValueError("value")
            except Exception:
                import dep
            print(sys.exception())
        """,
    },
    "failed-import-retry": {
        "dep.py": "print('start')\nraise ValueError('failed')",
        "app.py": """
            for i in range(2):
                try: import dep
                except ValueError as e: print(i, e)
        """,
    },
    "builtin-shadow": {
        "dep.py": """
            from builtins import len as length
            def measure():
                return len([0])
            before=measure()
            def len(x):
                return length(x)+5
            during=measure()
            del len
        """,
        "app.py": "import dep\nprint(dep.before,dep.during,dep.measure())",
    },
    "deleted-shadow": {
        "dep.py": "len=99\ndel len\nprint(len([0]))",
        "app.py": "from dep import len",
    },
    "runtime-library": {
        "library/tomllib/__init__.py": "from .vendor.helper import total",
        "library/tomllib/vendor/__init__.py": "",
        "library/tomllib/vendor/helper.py": "from ..data import n\ntotal=n+1",
        "library/tomllib/data.py": "n=41",
        "project/app.py": "import tomllib\nprint(tomllib.total)",
    },
    "relative-under-stub": {
        "pkg/__init__.pyi": "result: str",
        "pkg/__init__.py": "from .sub.run import result",
        "pkg/answer.py": "value = 31",
        "pkg/sub/__init__.py": "",
        "pkg/sub/run.pyi": "result: str",
        "pkg/sub/run.py": "from ..answer import value\nfrom .extra import more\nresult = value + more",
        "pkg/sub/extra.py": "more = 11",
        "app.py": "import pkg\nprint(pkg.result)",
    },
    "inherited": {
        "base.py": """
            class Parent:
                factor = 6
                def __init__(self, x):
                    self.value = x
                def scaled(self):
                    return self.factor * self.value
        """,
        "other.py": """
            from base import Parent
            class Left(Parent):
                pass
            class Right(Parent):
                factor = 7
        """,
        "app.py": """
            import other
            Alias = other.Left
            class Child(Alias, other.Right):
                def extra(self, count):
                    self.extra_value = count
                    return self.extra_value + self.scaled()
            obj = Child(4)
            print(Child.factor, obj.extra(3), other.Right.factor)
            fn = obj.scaled
            other.Right.factor = 9
            print(fn(), other.Left.factor)
            del other.Right.factor
            print(fn(), Child.factor)
        """,
    },
    "shadowing": {
        "random.py": "def random(): return 17",
        "sys.py": "print('should not execute')",
        "app.py": "import sys, random\nprint(random.random(), len(sys.argv))",
    },
    "reexports": {
        "pkg/__init__.py": """
            print("init", __name__, __package__)
            from .tools import scale
        """,
        "pkg/tools.py": """
            print("init", __name__, __package__)
            factor = 10
            def scale(value=3):
                return value * factor
        """,
        "app.py": """
            import pkg.tools
            from pkg import scale
            import pkg.tools as other
            from pkg.tools import factor
            print(pkg.tools is other, pkg is other, pkg.tools.__name__)
            print(scale(), pkg.scale(5))
            other.factor = 2
            print(pkg.scale(), factor, pkg.tools.factor)
        """,
    },
    "cycle": {
        "a.py": """
            print("a")
            before = 2
            import b
            after = before + b.result
        """,
        "b.py": """
            print("b")
            from a import before
            result = 2 * before
        """,
        "app.py": """
            import a
            import b
            print(a.before, b.result, a.after)
        """,
    },
    "conditional": {
        "never.py": 'print("should not execute")',
        "used.py": 'print("used")\nx=4',
        "app.py": """
            if False:
                import never
            def use(n):
                import used
                return n + used.x
            print("start")
            print(use(1))
            print(use(2))
        """,
    },
    "members": {
        "tree/__init__.py": "from . import nested",
        "tree/left.py": "value=6",
        "tree/nested/__init__.py": """
            from ..left import value
            from . import lower
        """,
        "tree/nested/lower.py": """
            value = 2
            def read():
                return value
        """,
        "app.py": """
            from tree import nested
            from tree.nested import lower
            from tree.left import value
            print(nested.value, lower.value, value)
            del lower.value
            nested.lower.value = 7
            print(lower.read(), value)
        """,
    },
    "namespace": {
        "space/universe.py": "order=42",
        "app.py": """
            import space.universe
            from space import universe
            print(space.universe.order, universe is space.universe)
        """,
    },
    "same-names": {
        "one.py": """
            class Item:
                def __init__(self):
                    self.value=2
            x=40
            def f():
                return x+Item().value
        """,
        "two.py": """
            class Item:
                def __init__(self):
                    self.value="two"
            x="x"
            def f():
                return Item().value
        """,
        "app.py": """
            import one, two
            x = 3
            print(one.f(), two.f(), x, two.x)
        """,
    },
    "stub": {
        "api.pyi": "def value() -> str: ...",
        "api.py": "def value(): return 7",
        "app.py": "from api import value\nprint(value()+1)",
    },
    "main": {
        "dep.py": """
            import __main__
            print(__main__.x)
            __main__.x = 8
        """,
        "app.py": """
            x = 3
            import dep
            print(x, __name__)
        """,
    },
    "registry": {
        "impl.py": 'print("implementation")\nfield = 10',
        "pkg/__init__.py": """
            import sys, impl
            sys.modules["pkg.extra"] = impl
            extra = impl
        """,
        "app.py": """
            import sys
            from sys import modules
            import pkg.extra as other
            from pkg.extra import field
            import impl
            import __main__
            print(modules["impl"] is impl, sys.modules["__main__"] is __main__)
            print(other is impl, modules["pkg.extra"] is impl, other.field)
            other.field = 17
            print(field, impl.field, sys.modules["pkg.extra"].field)
            del sys.modules["pkg.extra"]
            sys.modules["pkg.extra"] = impl
            import pkg.extra
            print(pkg.extra is impl, pkg.extra.field)
        """,
    },
    "via-sys": {
        "expose.py": """
            from registry import wrapper
            owner = wrapper.modules["__main__"]
            print(owner.n, owner.__name__)
            owner.n = 14
        """,
        "registry.py": "import sys as wrapper",
        "app.py": """
            n = 7
            import expose
            print(n)
        """,
    },
    "from-sys": {
        "app.py": """
            x = 2
            from sys import modules
            modules[__name__].x = 42
            print(x, modules is modules["sys"].modules)
        """,
    },
    "deleted-alias": {
        "impl.py": "n=3",
        "app.py": """
            from sys import modules
            import impl
            modules["alias"] = impl
            import alias
            print(alias.n)
            del modules["alias"]
            import alias
        """,
    },
    "deleted-key": {
        "app.py": """
            import sys
            sys.modules["other"] = sys
            del sys.modules["other"]
            print(sys.modules["other"] is sys)
        """,
    },
    "uninitialized": {
        "dep.py": 'print("should not run")',
        "app.py": """
            import sys
            first = sys.modules["dep"]
            import dep
            print(first is dep)
        """,
    },
    "deleted": {
        "dep.py": "x = 2",
        "app.py": "import dep\ndel dep.x\nprint(dep.x)",
    },
    "missing-from": {
        "dep.py": "x = 2\ndel x",
        "app.py": "from dep import x",
    },
}


def result(proc):
    category = proc.stderr.splitlines()[-1].split(b":", 1)[0] if proc.stderr else None
    return proc.returncode, proc.stdout, category


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--case", action="append", choices=CASES)
    parser.add_argument("--ubsan", action="store_true")
    errors = []
    opts = parser.parse_args()
    for name in opts.case or CASES:
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for file, src in CASES[name].items():
                path = folder / file
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(textwrap.dedent(src))
            # Exercise the stdlib resolver with a small replacement source
            # package. Give CPython the same sources ahead of its library.
            library = folder / "library"
            app = (folder / "project" if library.exists() else folder) / "app.py"
            ref = subprocess.run(
                [sys.executable, "-BSs" if library.exists() else "-BESs", app],
                env={"PYTHONPATH": str(library)} if library.exists() else None,
                capture_output=True,
                check=False,
                timeout=10,
            )
            if name not in (
                "missing-from",
                "deleted-shadow",
                "deleted",
                "deleted-alias",
                "deleted-key",
                "uninitialized",
            ):
                ref.check_returncode()
            else:
                assert ref.returncode == 1
            for mode, level in [("python", "0"), ("python", "3"), ("wrap64", "3")]:
                binary = folder / "app"
                cmd = [
                    opts.compiler,
                    "build",
                    app,
                    "--clang",
                    opts.clang,
                    "--quiet",
                    "-C",
                    f"int-overflow={mode}",
                    "--opt-level",
                    level,
                    "-o",
                    binary,
                ]
                if library.exists():
                    cmd += ["--stdlib", library]
                if opts.ubsan:
                    cmd.append("--ubsan")
                built = subprocess.run(
                    cmd, capture_output=True, check=False, timeout=30
                )
                if built.returncode:
                    errors.append((name, mode, "compile", built.stderr[:400]))
                    break
                got = subprocess.run(
                    [binary], capture_output=True, check=False, timeout=10
                )
                if result(got) != result(ref):
                    errors.append((name, mode, result(ref), result(got)))
                    break
            else:
                print("ok", name, flush=True)
    if errors:
        for err in errors:
            print("FAIL", err)
        raise SystemExit(f"{len(errors)} failures")


if __name__ == "__main__":
    main()
