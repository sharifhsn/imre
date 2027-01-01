"""Compare import-time declaration effects to CPython on independent modules."""

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile


ENTRY = "from library import answer\nprint(answer())\n"
FACTORY = (Path(__file__).parent / "fixtures/real_cli/declared_types.py").read_text()
LAZY = '''from typing import Any


def answer() -> int:
    return 42


def lazy(name: str, namespace: dict[str, Any]) -> Any:
    if (value := namespace.get(f"old_{name}")) is None:
        message = f"module {__name__} has no attribute {name}"
        raise AttributeError(message)
    print("hit")
    return value


def __getattr__(name: str) -> Any:
    return lazy(name, namespace=globals())
'''
EFFECT = '''def answer() -> int:
    return 42


def __getattr__(key: str) -> str:
    print("probe", key)
    raise AttributeError(key)
'''


def changed(source, before, after):
    assert source.count(before) == 1, before
    return source.replace(before, after)


def typing_flag_examples():
    # Runtime lookup must distinguish a resolved import from a local object.
    guard = '''import typing as check

def process(keep: bool) -> None:
    def render(prefix: str) -> None:
        if check.TYPE_CHECKING:
            assert not keep
        elif keep:
            print(prefix, "hello")
        else:
            print("bye")
    render("renamed")
'''
    yield (
        "local-checking-deep", {"octets/__init__": "", "octets/paths/__init__": "", "octets/paths/x": guard},
        "from octets.paths.x import process\n\nprocess(False)\nprocess(True)\n", b"bye\nrenamed hello\n", None, True,
    )
    yield (
        "local-checking-alias", {"switches": "from typing import TYPE_CHECKING as active\n"},
        "from switches import active\n\nprint(active)\n", b"False\n", None, True,
    )
    yield (
        "local-checking-reexport", {"lib/__init__": "import typing as tc\n"},
        "import lib\nprint(lib.tc.TYPE_CHECKING)\n", b"False\n", None, True,
    )
    shadow = '''import typing as tags

class Data:
    def __init__(self, x: bool):
        self.TYPE_CHECKING = x


def read() -> None:
    values = [Data(True), Data(False)]
    print([tags.TYPE_CHECKING for tags in values])
    print(tags.TYPE_CHECKING)


read()
'''
    yield "local-checking-scope", {}, shadow, b"[True, False]\nFalse\n", None, True
    effects = '''import typing as shapes

def ping(n: int) -> bool:
    print("ping", n)
    return True


def dispatch() -> None:
    if shapes.TYPE_CHECKING and ping(1):
        print(1)
    if ping(2) and shapes.TYPE_CHECKING:
        print(2)
    if shapes.TYPE_CHECKING or ping(3):
        print(3)
    if not shapes.TYPE_CHECKING or ping(4):
        print(4)


dispatch()
'''
    yield "local-checking-effects", {}, effects, b"ping 2\nping 3\n3\n4\n", None, True
    # Silently folding a modified or uninitialized binding would print False.
    yield (
        "local-checking-changed", {"other": "import typing\ntyping.TYPE_CHECKING = True\n"},
        "import other\nimport typing as t\nprint(t.TYPE_CHECKING)\n", b"True\n", None, False,
    )
    yield (
        "local-checking-called", {"other": "import typing as tt\n\ndef init() -> None:\n    tt.TYPE_CHECKING = True\n"},
        "from other import init\nimport typing as t\ninit()\nprint(t.TYPE_CHECKING)\n", b"True\n", None, False,
    )
    yield (
        "local-checking-early",
        {
            "stages/__init__": "from . import partial\nfrom typing import TYPE_CHECKING as flag\nseen = partial.observed\n",
            "stages/partial": "import stages\ntry:\n    observed = stages.flag\nexcept AttributeError:\n    observed = True\n",
        },
        "import stages\nprint(stages.seen)\n", b"True\n", None, False,
    )


def examples():
    source = '''from typing import Literal
Name = Literal["left", "right", "top"]

def test() -> bool:
    print("test")
    return False

name: Name
if test():
    name = "left"
elif test():
    name = "right"
else:
    name = "top"
code = 3 if test() else 5

def report(label: Name, index: Literal[3, 5]) -> None:
    print(label, index)

def emit() -> None:
    report(name, code)
'''
    use = "from library import emit\nemit()\n"
    yield "branch-domain", source, use, b"test\ntest\ntest\ntop 5\n", None, True
    outside = changed(source, 'name = "top"', 'name = "other"')
    yield "branch-outside", outside, use, b"test\ntest\ntest\nother 5\n", None, False
    source = '''def create() -> list[int]:
    print("create")
    return [1]


left: list[int]
right: list[int]
left = right = create()
tag: str
__tag__: str
__tag__ = tag = "ready"
'''
    use = '''from library import left, right, tag, __tag__
left.append(2)
print(left is right, right, tag, __tag__)
'''
    yield "branch-shared", source, use, b"create\nTrue [1, 2] ready ready\n", None, True
    source = """def enabled(number: int) -> bool:
    print("test", number)
    return number == 2


selected: str
'Choose exactly one value in source order.'
if enabled(1):
    selected = "first"
elif enabled(2):
    selected = "second"
elif enabled(3):
    selected = "third"
else:
    selected = "last"


def read() -> str:
    return selected
"""
    use = "from library import selected, read\nprint(selected, read())\n"
    yield "branch-stores", source, use, b"test 1\ntest 2\nsecond second\n", None, True
    fallback = changed(source, "number == 2", "number == 4")
    yield "branch-final", fallback, use, b"test 1\ntest 2\ntest 3\nlast last\n", None, True
    yield from typing_flag_examples()
    # Each supported case must also compile and execute at both levels.
    yield "factory", FACTORY, ENTRY, b"42\n", None, True
    yield "lazy", LAZY, ENTRY, b"42\n", None, True
    yield "runtime-hook", EFFECT, ENTRY, b"probe __path__\n42\n", None, True
    # An unobserved product cannot justify skipping an effectful factory.
    for label, before, after, stdout, error in [
        ("guard", '"Model" in globals()', '"Model" not in globals()', b"existing\n42\n", None),
        ("constructor", "return result", 'print("ran")\n        return result', b"ran\n42\n", None),
        ("reader", "import annotationlib", 'print("read")\n        import annotationlib', b"read\nread\n42\n", None),
        ("namespace", "(dict,), {})", '(dict,), {"__annotations__": {"n": 8}})', b"8\n42\n", None),
        ("setter", 'Model.__doc__ = "data"', 'Model.__doc__ = print("setter")', b"setter\n42\n", None),
        ("loop", "marker.__doc__ =", 'print("body")\n    marker.__doc__ =', b"body\n42\n", None),
        ("format", "{label} integer", "{missing} integer", b"", "KeyError"),
        ("observed", "return 42", "return len(Model.__doc__)", b"4\n", None),
        ("init", "class Factory(type):", 'class Factory(type):\n    def __init__(cls, *args): print("init")', b"init\n42\n", None),
        ("unbound", "import sys", "import sys as os", b"", "NameError"),
        ("default", "x=sentinel", 'x=print("default")', b"default\n42\n", None),
    ]:
        yield label, changed(FACTORY, before, after), ENTRY, stdout, error, False
    global_store = changed(FACTORY, "return result", "global observed\n        observed = 9\n        return result")
    yield "global", changed(global_store, "return 42", "return observed"), ENTRY, b"9\n", None, False
    for label, name, attr, want in [
        ("read", "Model", "__doc__", b"data\n"),
        ("meta", "Factory", "__name__", b"Factory\n"),
        ("marker", "Number", "__doc__", b"Number integer\n"),
    ]:
        main = f"from library import {name}\nprint({name}.{attr})\n"
        yield label, FACTORY, main, want, None, False
    for label, before, after, stdout, error in [
        ("hit", "def answer", "old___path__ = 17\n\n\ndef answer", b"hit\n42\n", None),
        ("helper-effect", "    if (value", '    print("helper")\n    if (value', b"helper\n42\n", None),
        ("key-effect", 'f"old_{name}"', 'print("key")', b"key\n42\n", None),
        ("message-effect", 'f"module {__name__} has no attribute {name}"', 'print("message")', b"message\n42\n", None),
        ("shadow", "def answer", "AttributeError = RuntimeError\n\n\ndef answer", b"", "RuntimeError"),
        ("wrong-namespace", "namespace=globals()", 'namespace={"old___path__": 7}', b"hit\n42\n", None),
    ]:
        yield label, changed(LAZY, before, after), ENTRY, stdout, error, False


MODELS = '''from typing import TypeVar


class Item(object):
    pass


T = TypeVar("T", bound=Item, covariant=True)
U = TypeVar("U", default=int)
'''
ROOT = '''from typing import Generic
from models import T as Param, U


class Parent(Generic[Param, U]):
    n: int

    def __init__(self, n: int) -> None:
        self.n = n

    def read(self) -> int:
        return self.n
'''
MAIN = '''from models import Item as Original
from library import Parent as Base


class Value(Original):
    pass


class Leaf(Base[Value]):
    def adjusted(self) -> int:
        return super().read() + 2


result = Leaf(40)
print(result.adjusted(), isinstance(result, Base))
'''


def generic_examples():
    ref = b"42 True\n"
    yield "imported-default", {"models": MODELS, "library": ROOT}, MAIN, ref, None, True
    yield "imported-full", {"models": MODELS, "library": ROOT}, changed(
        MAIN, "Base[Value]", "Base[Value, str]"
    ), ref, None, True
    nested = ROOT + """
class Intermediate(Parent[Param], Generic[Param]):
    pass
"""
    yield "imported-intermediate", {"models": MODELS, "library": nested}, changed(
        MAIN, "import Parent", "import Intermediate"
    ), ref, None, True
    for label, edit, want, error in [
        ("arity", changed(MAIN, "Base[Value]", "Base[Value, str, int]"), b"", "TypeError"),
        ("unbound-argument", changed(MAIN, "Base[Value]", "Base[Missing]"), b"", "NameError"),
        ("late-type", changed(MAIN, "Base[Value]", "Base[Leaf]"), b"", "NameError"),
        ("argument", changed(MAIN, "Base[Value]", "Base[print('arg') or Value]"), b"arg\n" + ref, None),
        ("rebound", changed(MAIN, "class Leaf(", "Base = int\nclass Leaf("), b"", "TypeError"),
        ("custom-meta", changed(MAIN, "class Value(Original):", "class Meta(type): pass\nclass Value(Original, metaclass=Meta):"), ref, None),
    ]:
        yield label, {"models": MODELS, "library": ROOT}, edit, want, error, False
    for label, edit, want, error in [
        ("duplicate-param", changed(ROOT, "Param, U\n", "Param, T as U\n"), b"", "TypeError"),
        ("required-last", changed(ROOT, "Generic[Param, U]", "Generic[U, Param]"), b"", "TypeError"),
        ("getitem", ROOT + """
    def __class_getitem__(cls, value):
        print("getitem")
        return cls
""", b"getitem\n" + ref, None),
        ("subclass", ROOT + """
    def __init_subclass__(cls):
        print("created")
""", b"created\n" + ref, None),
    ]:
        yield label, {"models": MODELS, "library": edit}, MAIN, want, error, False
    yield "rebound-var", {"models": MODELS + "T = int\n", "library": ROOT}, MAIN, b"", "TypeError", False


DECLARATIONS = '''from __future__ import annotations
from typing import TYPE_CHECKING, Callable, Optional, Union

if TYPE_CHECKING:
    from model import Entry


class Registration:
    complete: Callable[[str], list[Entry] | list[str]] | None

    def __init__(self, complete: Callable[[str], list[Entry] | list[str]] | None = None) -> None:
        self.complete = complete

    def absent(self) -> bool:
        return self.complete is None
'''
PROVIDER = '''print("executed")


class Entry:
    pass
'''
REGISTER = '''from library import Registration


x = Registration()
print(x.absent())
x.complete = None
print(Registration(None).absent())
'''
SUGGEST = '''from library import Registration


def suggest(s: str) -> list[str]:
    return [s]


'''


def provider_examples():
    spelling = "Callable[[str], list[Entry] | list[str]]"
    for name, form in [
        ("bar", spelling + " | None"),
        ("optional", f"Optional[{spelling}]"),
        ("union", f"Union[None, {spelling}]"),
    ]:
        module = DECLARATIONS.replace(spelling + " | None", form)
        yield "absent-" + name, {"library": module, "model": PROVIDER}, REGISTER, b"True\nTrue\n", None, True
    files = {"library": DECLARATIONS, "model": PROVIDER}
    for name, code in [
        ("constructor", "x = Registration(suggest)"),
        ("store", "x = Registration()\nx.complete = suggest"),
    ]:
        yield "present-" + name, files, SUGGEST + code + "\nprint(x.absent())\n", b"False\n", None, False
    module = DECLARATIONS.replace(spelling + " | None", spelling).replace(" = None)", ")")
    yield "required", {"library": module, "model": PROVIDER}, SUGGEST + "x = Registration(suggest)\nprint(x.absent())\n", b"False\n", None, False


DECORATED_METHOD = '''from markers import deprecated, override


class Base:
    def inherited(self) -> int:
        return 33


class Record(Base):
    @deprecated("use the replacement")
    def old(self, *args, **kwargs):
        return 7

    @override
    def inherited(self) -> int:
        return 44

    def live(self) -> int:
        return 42


def call_old() -> int:
    return Record().old()
'''

MARKERS = '''try:
    from warnings import deprecated
except ImportError:
    from typing_extensions import deprecated

from typing import override
'''


def decorator_examples():
    guarded = '''from typing import TypeVar
try:
    from typing import AnyStr
except ImportError:
    AnyStr = TypeVar("AnyStr", str, bytes)

def answer() -> int:
    return 42
'''
    use = "from library import answer\nprint(answer())\n"
    yield "sealed-typevar-fallback", guarded, use, b"42\n", None, True
    # A later executed statement must not disappear with the handler.
    yield "sealed-bad-call", guarded, use.replace("answer()", "answer(1)"), b"", "TypeError", False

    entry = "from library import Record\nprint(Record().live())\n"
    files = {"library": DECORATED_METHOD, "markers": MARKERS}
    yield "unused-markers", files, entry, b"42\n", None, True
    # A used wrapper or metadata lookup must stay live. This is not a
    # license to run the undecorated function in place of its wrapper.
    for name, expr, output in [
        ("message", "Record.old.__deprecated__", b"use the replacement\n"),
        ("override", "Record.inherited.__override__", b"True\n"),
        ("invoke", "call_old()", b"7\n"),
    ]:
        invoke = "from library import Record, call_old\nprint(" + expr + ")\n"
        yield "read-" + name, files, invoke, output, None, False
    for name, before, after, output, error in [
        ("argument", '"use the replacement"', 'print("arg") or "go"', b"arg\n42\n", None),
        ("option", '"use the replacement"', '"go", stacklevel=print("level")', b"level\n42\n", None),
        ("invalid", '"use the replacement"', "33", b"", "TypeError"),
        ("extra", '"use the replacement"', '"go", 1', b"", "TypeError"),
        ("default", "*args", 'value=print("default"), *args', b"default\n42\n", None),
        ("shadow", "class Record(Base):", "class Record(Base):\n    deprecated = 1", b"", "TypeError"),
        ("shadow-override", "class Record(Base):", "class Record(Base):\n    override = 1", b"", "TypeError"),
    ]:
        library = changed(DECORATED_METHOD, before, after)
        yield "marker-" + name, dict(files, library=library), entry, output, error, False


LINEAGE = '''from __future__ import annotations


class Context:
    pass


class Root:
    context_class: type[Context] = Context


class Parent(Root):
    pass


class Child(Parent):
    links: list[Parent]

    def __init__(self) -> None:
        self.links = []


def answer() -> int:
    return 42
'''


def lineage_examples():
    yield "plain-lineage", LINEAGE, ENTRY, b"42\n", None, True
    yield "live-child", LINEAGE, "from library import Child\nprint(len(Child().links))\n", b"0\n", None, False
    for label, before, after, expected, error in [
        ("parent-hook", "class Parent(Root):", 'class Parent(Root):\n    def __init_subclass__(cls): print("hook")', b"hook\n42\n", None),
        ("ancestor-hook", "class Root:", 'class Root:\n    def __init_subclass__(cls): print("hook")', b"hook\nhook\n42\n", None),
        ("body", "links: list[Parent]", 'print("body")\n    links: list[Parent]', b"body\n42\n", None),
        ("default", "def __init__(self)", 'def __init__(self, n=print("default"))', b"default\n42\n", None),
        ("keyword", "Child(Parent)", "Child(Parent, unknown=True)", b"", "TypeError"),
        ("earlier", "Child(Parent)", "Child(Future)", b"", "NameError"),
    ]:
        yield "lineage-" + label, changed(LINEAGE, before, after), ENTRY, expected, error, False


BOUNDED = '''from typing import TypeVar, overload
from library import Child

T = TypeVar("T", bound=Child)


@overload
def choose(x: Child) -> int: ...


@overload
def choose(x: int = ...) -> int: ...


def choose(x: int = 0) -> int:
    return x + 1
'''


def overload_examples():
    entry = "from consumer import choose\nprint(choose(41), choose())\n"
    modules = {"library": LINEAGE, "consumer": BOUNDED}
    yield "erased-bounds", modules, entry, b"42 1\n", None, True
    for label, code, result in [
        ("registry", "from typing import get_overloads\nfrom consumer import choose\nprint(len(get_overloads(choose)))\n", b"2\n"),
        ("metadata", "from consumer import T\nprint(T.__bound__.__name__)\n", b"Child\n"),
        ("live", "from consumer import Child\nprint(len(Child().links))\n", b"0\n"),
    ]:
        yield "bounded-" + label, modules, code, result, None, False
    for label, before, after, expected, error in [
        ("bound", "bound=Child", 'bound=print("bound") or Child', b"bound\n42 1\n", None),
        ("unknown", "bound=Child", "bound=Unknown", b"", "NameError"),
        ("stub-default", "x: Child", 'x: Child = print("default")', b"default\n42 1\n", None),
        ("body-default", "x: int = 0", 'x: int = print("implementation") or 0', b"implementation\n42 1\n", None),
    ]:
        consumer = changed(BOUNDED, before, after)
        yield "bounded-" + label, dict(modules, consumer=consumer), entry, expected, error, False


DECORATOR_SOURCE = '''from typing import Callable


def labeled(tag: str) -> Callable[[Callable[[int], int]], Callable[[int], int]]:
    print("make", tag)
    def apply(f: Callable[[int], int]) -> Callable[[int], int]:
        print("apply", tag, f(8))
        return f
    return apply


def evaluate(f: Callable[[int], int]) -> int:
    print("evaluate")
    return f(14)
'''


CONSUMER = '''import labels
from labels import labeled


@labels.evaluate
@labeled("one")
@labels.labeled("two")
def answer(n: int) -> int:
    return n * 3
'''


def application_examples():
    entry = "import library\nfrom library import answer\nprint(answer, library.answer)\n"
    output = b"make one\nmake two\napply two 24\napply one 24\nevaluate\n42 42\n"
    files = {"labels": DECORATOR_SOURCE, "library": CONSUMER}
    yield "decorate-import", files, entry, output, None, True
    yield "decorate-effect", files, "import library\n", output[:-6], None, True
    for label, first, changed_line, want, error in [
        ("outer-type", "@labels.evaluate", '@labeled("zero")\n@labels.evaluate', b"make zero\n" + output[:-6], "TypeError"),
        ("missing-factory-arg", '@labeled("one")', "@labeled()", b"", "TypeError"),
        ("use-later", "@labels.evaluate", "@later", b"", "NameError"),
        ("early-read", "return n * 3", "return answer(n)", b"make one\nmake two\n", "NameError"),
        ("early-global", "return n * 3", "return n * multiplier", b"make one\nmake two\n", "NameError"),
    ]:
        library = changed(CONSUMER, first, changed_line)
        if label == "use-later":
            library += "\ndef later(f): return f\n"
        if label == "early-global":
            library += "\nmultiplier = 3\n"
        yield "decorate-" + label, dict(files, library=library), entry, want, error, False


WRAPPED = '''from warnings import deprecated


class Other:
    def match(self) -> int:
        return 42


class Base:
    def match(self) -> int:
        return -1


class Record(Base):
    @deprecated("old")
    def match(self) -> int:
        return 8

    def number(self) -> int:
        return 6


class Sub(Record):
    def parent(self) -> int:
        return super().match()


def through_base(item: Base) -> int:
    return item.match()


def answer() -> int:
    return Other().match() + Record().number()
'''


def receiver_examples():
    yield "different-receiver", WRAPPED, ENTRY, b"48\n", None, True
    for label, expr, result in [
        ("direct", "Record().match()", "8"),
        ("inherited", "Sub().match()", "8"),
        ("super", "Sub().parent()", "8"),
        ("bound", "Record().match.__deprecated__", "old"),
        ("indirect", "through_base(Record())", "8"),
        ("class", "Record.match.__deprecated__", "old"),
        ("fallback", "99 if getattr(Record(), 'match', None) is None else 8", "8"),
        ("hasattr", "8 if hasattr(Record(), 'match') else 99", "8"),
        ("attrgetter", "attrgetter('match')(Record())()", "8"),
    ]:
        library = changed(WRAPPED, "Other().match() + Record().number()", expr)
        if result == "old":
            library = changed(library, "def answer() -> int:", "def answer() -> str:")
        if label == "attrgetter":
            library = "from operator import attrgetter\n" + library
        yield "wrapped-" + label, library, ENTRY, (result + "\n").encode(), None, False


ABSENT_LOADER = '''try:
    import imre_test_nonexistent_accelerator
    failure = None
except ModuleNotFoundError as cause:
    imre_test_nonexistent_accelerator = None
    failure = cause.with_traceback(None)
'''
OPTIONAL_BACKEND = '''try:
    import imre_test_nonexistent_accelerator
except ModuleNotFoundError:
    imre_test_nonexistent_accelerator = None
from loader import failure
class Backend:
    def __init__(self, size: int) -> None:
        """Start the optional backend."""
        if imre_test_nonexistent_accelerator is None:
            assert failure is not None, (imre_test_nonexistent_accelerator, failure)
            raise failure
        self.out: tuple[int, int] = (size, 1)
class Variant(Backend):
    out: tuple[int, int, int]
    def __init__(self, size: int) -> None:
        super().__init__(size)
        self.out = (size, 1, 2)
'''
START = '''from library import Variant
def argument() -> int:
    print("argument")
    return 5
try:
    Variant(argument())
except ModuleNotFoundError as exc:
    print(exc.name)
'''


def dependency_examples():
    result = b"argument\nimre_test_nonexistent_accelerator\n"
    guard = "if imre_test_nonexistent_accelerator is None:"
    assertion = "            assert failure is not None, (imre_test_nonexistent_accelerator, failure)\n"
    simple = changed(OPTIONAL_BACKEND, assertion, "")
    error_guard = changed(simple, guard, "if failure is not None:")
    modules = {"loader": ABSENT_LOADER, "library": OPTIONAL_BACKEND}
    yield "missing-module", modules, START, result, None, True
    yield "saved-error", dict(modules, library=error_guard), START, result, None, True
    reverse = changed(OPTIONAL_BACKEND, guard, "if None is imre_test_nonexistent_accelerator:")
    yield "missing-reverse", dict(modules, library=reverse), START, result, None, True
    same = changed(START, "from library", "from loader import failure\nfrom library")
    same = changed(same, "print(exc.name)", "print(exc is failure)")
    yield "saved-identity", modules, same, b"argument\nTrue\n", None, True

    # A receiver widened to Parent can only select layouts that could
    # finish construction. The guard is inherited or forwarded, but a
    # descendant can supply its own constructor and bypass it.
    family = changed(OPTIONAL_BACKEND, "class Backend:", """from typing import override
class Parent:
    def compute(self) -> int:
        return 1
class Backend(Parent):
    @override
    def compute(self) -> int:
        return eval("99")""")
    family += """class Child(Backend):
    def __init__(self, size: int) -> None:
        self.out = (size, 2)
    @override
    def compute(self) -> int:
        return self.out[0] + self.out[1]
"""
    pick = """from library import Parent, Child, Variant
def observe(item: Parent) -> int:
    return item.compute()
print(observe(Parent()), observe(Child(5)))
try:
    Variant(7)
except ModuleNotFoundError:
    print("absent")
"""
    yield "receiver-guard", dict(modules, library=family), pick, b"1 7\nabsent\n", None, True

    # A real installed dependency, a different test or a shadowed name can
    # reach both stores. Refuse unsupported field changes on those paths.
    read = changed(START, "Variant(argument())", "print(Variant(argument()).out)")
    stored = b"argument\n(5, 1, 2)\n"
    present = dict(modules, imre_test_nonexistent_accelerator="print('imported')\n")
    yield "installed-backend", present, read, b"imported\n" + stored, None, False
    for name, body in [
        ("opposite", changed(simple, guard, "if imre_test_nonexistent_accelerator is not None:")),
        ("wrong-error", changed(simple, guard, "if failure is None:")),
        ("continues", changed(simple, "raise failure", "pass")),
        ("parameter", changed(simple, "self, size: int) -> None:\n        \"\"\"", "self, size: int, imre_test_nonexistent_accelerator: int = 0) -> None:\n        \"\"\"")),
        ("shadow", changed(simple, "from loader import failure", "from loader import failure\nimre_test_nonexistent_accelerator = 1")),
    ]:
        yield "optional-" + name, dict(modules, library=body), read, stored, None, False
    unbound = changed(simple, "        self.out: ", "        imre_test_nonexistent_accelerator = 1\n        self.out: ")
    yield "absent-unbound", dict(modules, library=unbound), START, b"argument\n", "UnboundLocalError", False
    gen = changed(simple, "        self.out: ", "        yield 0\n        self.out: ")
    start_base = START.replace("Variant", "Backend")
    yield "absent-generator", dict(modules, library=gen), start_base, b"argument\n", "TypeError", False


FORWARD_PARENT = '''from typing import override
from warnings import deprecated, simplefilter


class Parent:
    def __init__(self, x: int, y: int = 4) -> None:
        self.n = x * 10 + y

    @classmethod
    def compute(cls, first: int, second: int = 3) -> int:
        return first * 10 + second


class Legacy(Parent):
    @deprecated("use Parent")
    def __init__(self, *args, **kw) -> None:
        """Pass through to the original implementation."""
        super().__init__(*args, **kw)

    @override
    @classmethod
    @deprecated("use compute directly")
    def compute(cls, *args, **kw):
        return super().compute(*args, **kw)
'''
FORWARD_CALLS = '''from library import Legacy, Parent
from warnings import simplefilter


def arg(x: int) -> int:
    print("argument", x)
    return x


def run() -> None:
    simplefilter("default", DeprecationWarning)
    for i in range(2):
        print(Legacy(y=arg(7), x=arg(i)).n)
        print(Legacy.compute(second=arg(i), first=arg(5)))
    simplefilter("error", DeprecationWarning)
    try:
        Legacy(arg(6))
    except DeprecationWarning as error:
        print("stopped", str(error))
    try:
        Legacy.compute(arg(9))
    except DeprecationWarning as error:
        print("stopped", str(error))
    simplefilter("ignore", DeprecationWarning)
    legacy = Legacy(1)
    print(legacy.n, legacy.compute(2), Parent.compute(3))


run()
'''
FORWARD_OUTPUT = b"""argument 7
argument 0
7
argument 0
argument 5
50
argument 7
argument 1
17
argument 1
argument 5
51
argument 6
stopped use Parent
argument 9
stopped use compute directly
14 23 33
"""


def forwarding_examples():
    calls = """from collections.abc import Callable
from library import Legacy, Parent
from warnings import simplefilter


def regular(value: int) -> Parent:
    return Parent(value + 1)


def build(factory: Callable[[int], Parent] | type[Parent], value: int) -> Parent:
    return factory(value)


def fail() -> int:
    raise ValueError("argument")


def run() -> None:
    simplefilter("always", DeprecationWarning)
    print(build(regular, 1).n)
    print(build(Parent, 2).n)
    print(build(Legacy, 3).n)
    try:
        build(Legacy, fail())
    except ValueError as exc:
        print(str(exc))
    simplefilter("error", DeprecationWarning)
    print(build(regular, 4).n)
    try:
        build(Legacy, 5)
    except DeprecationWarning as warning:
        print(str(warning))


run()
"""
    yield "forward-factory", FORWARD_PARENT, calls, b"24\n24\n34\nargument\n54\nuse Parent\n", ("use Parent",), True
    messages = ("use Parent", "use compute directly")
    slotted = changed(FORWARD_PARENT, "class Parent:\n", 'class Parent:\n    __slots__ = ("n",)\n')
    yield "forward-default", FORWARD_PARENT, FORWARD_CALLS, FORWARD_OUTPUT, messages, True
    yield "forward-slots", slotted, FORWARD_CALLS, FORWARD_OUTPUT, messages, True
    always = changed(FORWARD_CALLS, '"default"', '"always"')
    yield "forward-always", FORWARD_PARENT, always, FORWARD_OUTPUT, messages * 2, True
    library = FORWARD_PARENT + """
class Another(Legacy):
    pass


class Own(Legacy):
    def __init__(self, x: int) -> None:
        super().__init__(x)
"""
    calls = 'from library import Another, Own\nprint(Another(1).n, Own(2).n)\n'
    yield "forward-inherited", library, calls, b"14 24\n", ("use Parent",), True
    calls = """from library import Legacy
from warnings import simplefilter
simplefilter("always", DeprecationWarning)
def fail() -> int:
    raise ValueError("stopped")
try:
    Legacy(fail())
except ValueError as exc:
    print(str(exc))
"""
    yield "forward-argument-failure", FORWARD_PARENT, calls, b"stopped\n", None, True

    hooks = '''from warnings import deprecated
class Base:
    def __init__(self, value: int) -> None:
        self.n = self.to_value(value)

    @classmethod
    def to_value(cls, value: int) -> int:
        return value + 10


class Legacy(Base):
    @classmethod
    @deprecated("old hook")
    def to_value(cls, *args, **kwargs):
        return super().to_value(*args, **kwargs)
'''
    hook_call = 'from library import Legacy\nfrom warnings import simplefilter\nsimplefilter("always")\nprint(Legacy(8).n)\n'
    yield "forward-class-hook", hooks, hook_call, b"18\n", ("old hook",), True

    quiet = """from library import Legacy
from warnings import simplefilter
simplefilter("ignore", DeprecationWarning)
"""
    init = quiet + "print(Legacy(3).n)\n"
    for name, old, new, got in [
        ("extra", "super().__init__(*args, **kw)", "super().__init__(2, *args, **kw)", b"23\n"),
        ("drop", "super().__init__(*args, **kw)", "super().__init__(*args)", b"34\n"),
        ("effect", "super().__init__(*args, **kw)", 'print("effect")\n        super().__init__(*args, **kw)', b"effect\n34\n"),
        ("receiver", "self, *args", "other, *args", b"34\n"),
        ("category", 'deprecated("use Parent")', 'deprecated("use Parent", category=None)', b"34\n"),
        ("level", 'deprecated("use Parent")', 'deprecated("use Parent", stacklevel=2)', b"34\n"),
    ]:
        yield "forward-" + name, changed(FORWARD_PARENT, old, new), init, got, None, False
    for name, code, output in [
        ("callback", "call = Legacy.compute\nprint(call(4))", b"43\n"),
        ("metadata", "print(Legacy.compute.__deprecated__)", b"use compute directly\n"),
        ("wrapped", "print(Legacy.compute.__wrapped__.__name__)", b"compute\n"),
        ("dictionary", "print(Legacy(1).__dict__)", b"{}\n"),
        ("storage", "a = Legacy(2)\na.new = 3\nprint(a.new)", b"3\n"),
    ]:
        yield "forward-" + name, slotted, quiet + code + "\n", output, None, False


def platform_examples():
    # Prefer the known export. The same local name in the handler would
    # give a different output if the import resolver selected the fallback.
    guarded = """try:
    from math import degrees as convert
except ImportError:
    from math import radians as convert

def use() -> bool:
    return convert(1.0) > 1.0
"""
    entry = "from library import use\nprint(use())\n"
    yield "local-sealed-math", guarded, entry, b"True\n", None, True
    yield "local-sealed-absent", guarded.replace("degrees", "missing_export"), entry, b"False\n", None, False
    yield "local-sealed-else", guarded.replace("\ndef use", 'else:\n    print("done")\n\ndef use'), entry, b"done\nTrue\n", None, False
    yield "local-sealed-body", guarded.replace("try:\n", 'try:\n    print("first")\n'), entry, b"first\nTrue\n", None, False
    files = {"library": guarded.replace("math", "provider"),
             "provider": "def degrees(x: float) -> float:\n    return 0.0\n"}
    yield "local-sealed-provider", files, entry, b"False\n", None, False
    yield "local-sealed-shadow", {"library": guarded, "math": files["provider"].replace("0.0", "2.0")}, entry, b"True\n", None, False
    yield "local-sealed-name", guarded.replace("radians as convert", "radians"), entry, b"True\n", None, False
    yield "local-sealed-finally", guarded.replace("\ndef use", 'finally:\n    print("end")\n\ndef use'), entry, b"end\nTrue\n", None, False
    if hasattr(os, "geteuid"):
        cred = """try:
    from os import geteuid
except ImportError:
    from os import getuid as geteuid

def use() -> bool:
    return geteuid() >= 0
"""
        yield "local-sealed-uid", cred, entry, b"True\n", None, True

    base = '''class Base:
    def __init__(self, *, n: int = 3) -> None:
        self.n = n

    def read(self) -> int:
        return self.n
'''
    providers = {"root": base}
    for name, delta in (("small", 1), ("large", 2)):
        providers[name] = f'''from root import Base
print("{name}")

class Impl(Base):
    def read(self) -> int:
        return self.n + {delta}
'''
    entry = "from library import use\nprint(use())\n"
    header = '''import small
import large

def enabled() -> bool:
    print("test")
    return {flag}

'''
    tail = '''Alias = Choice

def use() -> int:
    print(Alias().read(), end=" ")
    return Choice(n=10).read()
'''
    branch = '''if enabled():
    from small import Impl as Choice
else:
    from large import Impl as Choice

'''
    assign = branch.replace("from small import Impl as Choice", "Choice = small.Impl").replace(
        "from large import Impl as Choice", "Choice = large.Impl"
    )
    for flag, want in ((False, b"5 12\n"), (True, b"4 11\n")):
        output = b"small\nlarge\ntest\n" + want
        for tag, selection in (("import", branch), ("assign", assign)):
            library = header.format(flag=flag) + selection + tail
            yield f"local-choice-{tag}-{flag}", dict(providers, library=library), entry, output, None, True

    # A conditional first import initializes only the selected provider.
    # The same module may occur in both arms and twice in one arm.
    # First-use order and single execution must hold on both paths.
    fresh = header.replace("import small\nimport large\n", 'print("prefix")\n')
    both = dict(
        providers,
        alpha='print("alpha")\n',
        beta='print("beta")\n',
        small="import alpha\nimport beta\nimport alpha\n" + providers["small"],
        large="import beta\nimport alpha\n" + providers["large"],
    )
    for flag, order in (
        (False, b"beta\nalpha\nlarge\n5 12\n"),
        (True, b"alpha\nbeta\nsmall\n4 11\n"),
    ):
        library = fresh.format(flag=flag) + branch + tail
        output = b"prefix\ntest\n" + order
        yield f"local-choice-first-{flag}", dict(both, library=library), entry, output, None, True
        # The entry module also has to run the right initializer, even
        # when its only use of the class is via a function and an alias.
        direct = library.removeprefix('print("prefix")\n') + "\nprint(use())\n"
        yield f"local-choice-entry-{flag}", both, direct, b"test\n" + order, None, True

    # The first provider is already present. Its initializer must never
    # run a second time. The other provider must never run at all.
    mixed = "import small\n" + fresh.format(flag=True) + branch + tail
    failing = providers["large"] + '\nraise ValueError("unused provider")\n'
    yield "local-choice-failure", dict(providers, library=mixed, large=failing), entry, b"small\nprefix\ntest\n4 11\n", None, True

    # Parent initialization can select its own child. A second hop to a
    # shared sibling does not publish either unchosen provider.
    relative = branch.replace("from small", "from .small").replace("from large", "from .large")
    package = {
        "library/__init__": fresh.format(flag=True) + relative + tail,
        "library/base": 'print("base")\n' + base,
        "library/small": providers["small"].replace("from root", "from .base"),
        "library/large": providers["large"].replace("from root", "from .base"),
    }
    yield "local-choice-package", package, entry, b"prefix\ntest\nbase\nsmall\n4 11\n", None, True

    # A module imported inside a branch selector may also occur on one
    # initialization path. Both paths share the same proof of completion.
    selector = """print("prefix")

def enabled() -> bool:
    print("test")
    from .state import choose as active
    return active()

"""
    after = "from library import use, enabled\nprint(use())\nprint(enabled())\n"
    for flag, suffix in ((False, b"large\n5 12\ntest\nFalse\n"), (True, b"small\n4 11\ntest\nTrue\n")):
        for cached, deco in (("plain", ""), ("memo", "@lru_cache(maxsize=1)\n")):
            modules = dict(package)
            modules["library/__init__"] = selector + relative + tail
            modules["library/state"] = (
                'from functools import lru_cache\nprint("state")\n'
                'from .base import Base\nprint("ready")\n'
                + deco + f"def choose() -> bool:\n    return {flag}\n"
            )
            modules["library/small"] = "from .state import choose\n" + package["library/small"]
            expected = b"prefix\ntest\nstate\nbase\nready\n" + suffix
            yield f"local-choice-use-{cached}-{flag}", modules, after, expected, None, True

    # A separate unconditional import needs its own publication proof.
    library = fresh.format(flag=False) + branch + tail
    later = "from library import use\nimport small\nprint(use())\n"
    yield "local-choice-reject-reimport", dict(providers, library=library), later, b"prefix\ntest\nlarge\nsmall\n5 12\n", None, False

    # A different keyword contract on the unchosen class is still unsafe
    # for the shared constructor adapter. Never bypass module __getattr__.
    mismatch = providers["large"].replace(
        "    def read", "    def __init__(self, *, other: int) -> None:\n        self.n = other\n\n    def read"
    )
    protocol = providers["large"] + '\ndef __getattr__(name: str) -> int:\n    return 1\n'
    library = header.format(flag=True) + branch + tail
    for tag, body in (("signature", mismatch), ("protocol", protocol)):
        modules = dict(providers, library=library, large=body)
        yield "local-choice-reject-" + tag, modules, entry, b"small\nlarge\ntest\n4 11\n", None, False

    providers = {"selected": 'print("provider")\n\ndef value() -> int: return 42\n'}
    select = '''from sys import platform as target
if target == "not-a-real-target":
    from missing import value
elif target.endswith("never"):
    from missing_again import value
else:
    from selected import value
'''
    yield "platform-import-only", {**providers, "library": select}, "from library import value\nprint(value())\n", b"provider\n42\n", None, True
    dynamic = select.replace('target == "not-a-real-target"', 'test()').replace(
        'if test():', 'def test() -> bool:\n    print("guard")\n    return False\nif test():'
    )
    yield "platform-dynamic-import", {**providers, "library": dynamic}, "import library\n", b"guard\nprovider\n", None, False

    # Resolve the guard in an imported module. A taken operand can
    # publish effects, even when a later comparison is always false.
    yield "platform-guard", '''import sys

WIN = sys.platform.startswith("win")


def side() -> bool:
    print("unexpected")
    return True


if sys.platform.startswith("impossible-platform-") and WIN:
    from unselected_console import printer

    def selected() -> str:
        return printer()
else:
    def selected() -> str:
        return "first"

    def other(number: int) -> int:
        return number + 1


if sys.platform.startswith("never") and side():
    def extra() -> str:
        return "wrong"
else:
    def extra() -> str:
        return "second"


print(selected(), other(4), extra())
''', "import library\n", b"first 5 second\n", None, True

    yield "platform-alias", '''import sys as runtime
from sys import platform as target

if runtime.platform == "not-an-os":
    def describe() -> str:
        return "unknown"
elif target.endswith("no-such-target"):
    def describe() -> str:
        return "dead"
elif target != "not-an-os" or unknown_call():
    def describe() -> str:
        return """first
    # literal whitespace
        last"""
else:
    from invalid_module_name import x

print(describe())
''', "import library\n", b"first\n    # literal whitespace\n        last\n", None, True

    yield "platform-import", '''import sys

if not sys.platform.startswith("nonexistent") or missing():
    from math import isqrt

    def find(value: int) -> int:
        return isqrt(value)
else:
    def find(value: int) -> int:
        return 0

print(find(100))
''', "import library\n", b"10\n", None, True

    yield "platform-bad-assign", '''from sys import platform as key
key = "custom"
if key == "custom":
    def f() -> int: return 0
else:
    def f() -> int: return 1

print(f())
''', "import library\n", b"0\n", None, False

    yield "platform-bad-effect", '''import sys

def side() -> bool:
    print("first")
    return True

if side() and sys.platform.startswith("never"):
    def f() -> int: return 0
else:
    def f() -> int: return 1

print(f())
''', "import library\n", b"first\n1\n", None, False

    yield "platform-bad-keyword", '''import sys

if sys.platform.startswith(prefix="never"):
    def f() -> int: return 0
else:
    def f() -> int: return 1

print(f())
''', "import library\n", b"", "TypeError", False

    yield "platform-bad-selected", '''import sys

if sys.platform == "no-os":
    def f() -> int: return 0
else:
    def f() -> int:
        return "wrong type"

print(f())
''', "import library\n", b"wrong type\n", None, False

    yield "platform-bad-shadow", '''import sys

class Fake:
    def __init__(self) -> None:
        self.platform = "my-runtime"

sys = Fake()
if sys.platform.startswith("my-"):
    def f() -> int: return 0
else:
    def f() -> int: return 1

print(f())
''', "import library\n", b"0\n", None, False

    yield "platform-bad-skip", '''import sys

def hook() -> bool:
    print("called")
    return True

if sys.platform.startswith("never") or hook():
    def f() -> int: return 1
else:
    def f() -> int: return 0
print(f())
''', "import library\n", b"called\n1\n", None, False

    yield "platform-bad-syntax", '''import sys

if sys.platform == "no-os":
    def invalid(x: int):
        return !x
else:
    def valid() -> int:
        return 1

print(valid())
''', "import library\n", b"", "SyntaxError", False


def local_examples():
    helper = "def value(n: int) -> int:\n    return n + 3\n"
    user = """def answer(n: int) -> int:
    from .helper import value as operation
    return operation(n)
"""
    entry = "from pkg.api import answer\nprint('before')\nprint(answer(2), answer(4))\n"

    def package(body=user, implementation=helper):
        return {"pkg/__init__": "", "pkg/api": body, "pkg/helper": implementation}

    # The spec is bound before the first source statement. Initializers
    # that depend only on its parent retain their normal container shape.
    spec = """names = {f"{__spec__.parent}.a", "far", f"{__spec__.parent}.a"}
items = (__spec__.parent, f"{__spec__.parent}.b")
path = [f"{__spec__.parent}.c"]
base = __spec__.parent
from . import child


def describe() -> None:
    print(base, len(names), "pkg.a" in names)
    print(items[0], items[1], path[0])
"""
    for provider in ("pkg/__init__", "pkg/api"):
        files = {"pkg/__init__": "", "pkg/child": "print('loaded')\n", provider: spec}
        root = "pkg" if provider.endswith("/__init__") else "pkg.api"
        yield "installed-local-spec-" + root, files, f"from {root} import describe\ndescribe()\n", b"loaded\npkg 2 True\npkg pkg.b pkg.c\n", None, True

    missing = """from contextlib import suppress


def answer(n: int) -> int:
    with suppress(ImportError):
        from imre_test_nonexistent_accelerator import result, run
        return run(result, n)
    return n + 3
"""
    yield "installed-local-suppress", package(missing), entry, b"before\n5 7\n", None, True
    single = changed(missing, "from imre_test_nonexistent_accelerator import result, run\n        return run(result, n)", "import imre_test_nonexistent_accelerator as lib\n        return lib.add(n)")
    nested = changed(single, "suppress(ImportError)", "suppress(KeyError), suppress(ModuleNotFoundError)")
    yield "installed-local-suppress-pair", package(nested), entry, b"before\n5 7\n", None, True
    uncaught = changed(single, "suppress(ImportError)", "suppress(KeyError)")
    outer = """from pkg.api import answer
try:
    print(answer(5))
except ModuleNotFoundError as exc:
    print(exc.name)
"""
    yield "installed-local-suppress-outer", package(uncaught), outer, b"imre_test_nonexistent_accelerator\n", None, True
    existing = {**package(single), "imre_test_nonexistent_accelerator": "def add(n: int) -> int:\n    return n * 3\n"}
    yield "installed-local-suppress-present", existing, entry, b"before\n6 12\n", None, False

    yield "installed-local-import", package(), entry, b"before\n5 7\n", None, True
    yield "installed-local-optional", package("""def answer(n: int) -> int:
    count = None
    for i in range(n):
        if count is None:
            count = i + 3
    if count is None:
        return -1
    return count + n
"""), entry, b"before\n5 7\n", None, True
    yield "installed-local-deque", package("""from collections import deque
from collections.abc import Sequence


def copy(values: Sequence[int]) -> int:
    values = deque(values)
    first = values.popleft()
    return first + len(values)


def answer(n: int) -> int:
    original = [n, 7]
    return copy(original) + len(original)
"""), entry, b"before\n5 7\n", None, True
    yield "installed-local-wrong", package("""def answer(n: int) -> int:
    count: None = None
    for i in range(n):
        if count is None:
            count = i + 3
    if count is None:
        return -1
    return count + n
"""), entry, b"before\n5 7\n", None, False
    yield "installed-local-rebound", package("""from collections import deque
from collections.abc import Sequence


def copy(values: Sequence[int]) -> int:
    if values:\n        values = deque(values)
    first = values.popleft()
    return first + len(values)


def answer(n: int) -> int:
    original = [n, 7]
    return copy(original) + len(original)
"""), entry, b"before\n5 7\n", None, False
    yield "local-alias", package(), entry, b"before\n5 7\n", None, True
    yield "local-class", package(
        user.replace("operation(n)", "operation(n).result"),
        """class value:
    result: int
    def __init__(self, n: int) -> None:
        self.result = n + 3
""",
    ), entry, b"before\n5 7\n", None, True
    yield "local-nested", {
        "pkg/__init__": "", "pkg/helper": helper, "pkg/sub/__init__": "",
        "pkg/sub/api": user.replace("from .helper", "from ..helper"),
    }, entry.replace("pkg.api", "pkg.sub.api"), b"before\n5 7\n", None, True
    yield "local-method", package(
        """class Adder:
    def __init__(self, n: int) -> None:
        self.n = n

    def add(self) -> int:
        from .helper import value
        return value(self.n)


def answer(n: int) -> int:
    return Adder(n).add()
"""
    ), entry, b"before\n5 7\n", None, True
    yield "local-closure", package(
        """def operation(n: int) -> int:
    return n + 1


def inner(n: int) -> int:
    from .helper import value as operation
    return operation(n)


def answer(n: int) -> int:
    return inner(n) + operation(n)
"""
    ), entry, b"before\n8 12\n", None, True
    yield "local-before", package(
        user.replace("    from", "    print(operation(n))\n    from")
    ), entry, b"before\n", "UnboundLocalError", False
    yield "local-rebound", package(
        user.replace("    return", "    operation = 3\n    return")
    ), entry, b"before\n", "TypeError", False
    yield "local-conditional", package(
        user.replace("    from", "    if n == 2:\n        from")
    ), entry, b"before\n", "UnboundLocalError", False
    yield "local-missing", package(user.replace("value as", "missing as")), entry, b"before\n", "ImportError", False
    yield "local-top-level-call", package(
        user, "print('initialize')\n" + helper
    ), entry, b"before\ninitialize\n5 7\n", None, False
    yield "local-default", package(
        user, helper.replace("n: int", "n: int, marker: None = print('default')")
    ), entry, b"before\ndefault\n5 7\n", None, False
    yield "local-decorator", package(user, """def trace(f):
    print('decorate')
    return f


@trace
""" + helper), entry, b"before\ndecorate\n5 7\n", None, False
    yield "local-class-body", package(
        user, "class C:\n    print('class')\n" + helper
    ), entry, b"before\nclass\n5 7\n", None, False
    yield "local-transitive", package(
        user, "from .other import marker\n" + helper
    ) | {"pkg/other": "print('other')\nmarker = 3\n"}, entry, b"before\nother\n5 7\n", None, False
    yield "local-early-member", package(), entry.replace(
        "print('before')", "import pkg\nprint(pkg.helper.value(7))"
    ), b"", "AttributeError", False

    # A sealed local import must still honor a project provider. An
    # initializer at this point cannot be moved to program startup.
    project = """print("provider")


def escape(text: str) -> str:
    return text + "!"
"""
    use = """def escape() -> str:
    import re

    return re.escape("a.b")


print(escape())
"""
    yield "local-project-regex", {"re": project}, use, b"provider\na.b!\n", None, False
    yield "local-project-symbol", {"re": project}, use.replace(
        "import re", "from re import escape as quote"
    ).replace("re.escape", "quote"), b"provider\na.b!\n", None, False
    yield "local-project-guard", {"re/__init__": project}, """def escape() -> str:
    if __debug__:
        import re as pattern

        return pattern.escape("a.b")
    return "default"


print(escape())
""", b"provider\na.b!\n", None, False

    formatted = "notes.py:19: UserWarning: café\n  message()\n\n".encode()
    main = "from clinic import label\n\nprint(label())\n"
    clinic = """def label() -> str:
    import warnings
    return warnings.formatwarning("café", UserWarning, "notes.py", 19, line="  message()  ")
"""
    yield "local-warning-module", {"clinic": clinic}, main, formatted, None, True
    yield "local-warning-as", {"clinic": clinic.replace(
        "import warnings", "import warnings as w"
    ).replace("warnings.formatwarning", "w.formatwarning")}, main, formatted, None, True
    yield "local-warning-debug", {"clinic": """def label(flag: bool) -> str:
    if __debug__:
        from warnings import formatwarning as render
        return render("café", UserWarning, "notes.py", 19, line="  message()  ")
    return "other"
"""}, main.replace("label()", "label(False)"), formatted, None, True
    yield "local-warning-shadow", {"clinic": clinic, "warnings": """print("provider")


def formatwarning(text: str, category: type, path: str, line_number: int, line: str) -> str:
    return "custom " + text
"""}, main, "provider\ncustom café\n".encode(), None, False
    yield "local-warning-skipped", {}, """import warnings


def report(flag: bool) -> str:
    if flag:
        import warnings
    return warnings.formatwarning("late", UserWarning, "notes.py", 3)


print(report(False))
""", b"", "UnboundLocalError", False

    # A local import can reuse a provider that has already run. The
    # proof must hold at the point of use even when a caller discards
    # the imported binding or reaches it through a callback.
    init = "from .client import run\nfrom .worker import compute\n"
    client = """def run(n: int) -> int:
    if n > 0:
        from .worker import compute as add
        return add(n)
    return 0
"""
    unused = client.replace("return add(n)", "return n")
    worker = """print("provider")

def compute(n: int) -> int:
    return n + 2
"""
    entry = 'from lib import run\n\nprint("entry")\nprint(run(3), run(0))\n'
    output = b"provider\nentry\n5 0\n"
    package = {"lib/__init__": init, "lib/client": client, "lib/worker": worker}
    yield "local-loaded", package, entry, output, None, True
    # The imported name is stable. Updates inside the original dictionary
    # must still be visible, and its initializer must run just once.
    tables = {
        "lib/__init__": "from .client import run\nfrom .worker import labels\n",
        "lib/client": """def run(index: int) -> str:
    if index >= 0:
        from .worker import labels as names
        return names.get(index, "other")
    return "negative"
""",
        "lib/worker": """from typing import Final

print("provider")
labels: Final[dict[int, str]] = {}
labels[3] = "three"
""",
    }
    use_table = 'from lib import run\nprint("entry")\nprint(run(3), run(0), run(-1))\n'
    yield "local-loaded-table", tables, use_table, b"provider\nentry\nthree other negative\n", None, True
    early_table = "from .client import run\nprint(run(3))\n" + tables["lib/worker"]
    yield "local-table-too-early", tables | {"lib/worker": early_table}, use_table, b"", "ImportError", False
    branched = client.replace("if n > 0:", "if n == 1:\n        return 1\n    elif n > 0:")
    yield "local-loaded-elif", package | {"lib/client": branched}, entry, output, None, True
    ignored = package | {"lib/client": unused}
    yield "local-loaded-unused", ignored, entry, b"provider\nentry\n3 0\n", None, True

    renamed = {
        "store/__init__": "",
        "store/catalog/__init__": "from .reader import price\nfrom .backend import quote\n",
        "store/catalog/reader": client.replace("run", "price").replace(
            "worker", "backend"
        ).replace("compute", "quote").replace("add", "charge"),
        "store/catalog/backend": worker.replace("compute", "quote"),
    }
    relocated = entry.replace("lib", "store.catalog").replace("run", "price")
    yield "local-loaded-elsewhere", renamed, relocated, output, None, True

    dynamic = worker + """

def __getattr__(key: str) -> int:
    print(key)
    return 44
"""
    rebound_worker = worker + """

def plus(n: int) -> int:
    return n * 3


compute = plus
"""
    yield "local-loaded-lazy", package | {"lib/worker": dynamic}, entry, (
        b"provider\n__path__\nentry\n__path__\n5 0\n"
    ), None, False
    yield "local-loaded-rebound", package | {"lib/worker": rebound_worker}, entry, (
        b"provider\nentry\n9 0\n"
    ), None, False

    callback = """from typing import Callable
from .client import run


def relay(operation: Callable[[int], int]) -> int:
    return operation(6)


print("starting")
print(relay(run))
print("done")


def marker() -> int:
    return 3
"""
    direct = """from .client import run

print(run(6))


def marker() -> int:
    return 3
"""
    started = 'from lib import run, marker\n\nprint("entry")\nprint(run(2), run(0), marker())\n'
    ready = init + "from .start import marker\n"
    early = init.replace("from .worker", "from .start import marker\nfrom .worker")
    for label, base, start, before, after in [
        ("callback", package, callback, b"starting\nprovider\n8\n", b"provider\nstarting\n8\n"),
        ("unused", ignored, direct, b"provider\n6\n", b"provider\n6\n"),
    ]:
        tail = b"done\nentry\n4 0 3\n" if start == callback else b"entry\n2 0 3\n"
        for state, header, want, ok in [
            ("ready", ready, after + tail, True),
            ("early", early, before + tail, False),
        ]:
            modules = base | {"lib/__init__": header, "lib/start": start}
            yield f"local-{state}-{label}", modules, started, want, None, ok

    entering = """from .client import run

def compute(n: int) -> int:
    return n + 2

print(run(7))
print("ready")
"""
    partial = """from .client import run

print("partial")
print(run(4))


def compute(n: int) -> int:
    return n + 2
"""
    yield "local-during-worker", ignored | {"lib/worker": entering}, entry, (
        b"7\nready\nentry\n3 0\n"
    ), None, False
    yield "local-before-compute", ignored | {"lib/worker": partial}, entry, (
        b"partial\npartial\n"
    ), "ImportError", False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--clang", type=Path, required=True)
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    native = rejected = 0
    with tempfile.TemporaryDirectory(prefix="imre-declarations-") as folder:
        root = Path(folder)
        for label, library, entry, want, error, supported in (*examples(), *generic_examples(), *provider_examples(), *decorator_examples(), *lineage_examples(), *overload_examples(), *application_examples(), *receiver_examples(), *dependency_examples(), *forwarding_examples(), *platform_examples(), *local_examples()):
            case = root / label
            case.mkdir()
            modules = {"library": library} if isinstance(library, str) else library
            installed = label.startswith("installed-local-")
            provider = case / "site" if installed else case
            flags = ["--site-packages", str(provider)] if installed else []
            for name, content in modules.items():
                path = provider / f"{name}.py"
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(content)
            (case / "main.py").write_text(entry)

            def run(*command):
                return subprocess.run(command, cwd=case, capture_output=True, timeout=90)

            python = ["-c", "import sys\nsys.path.append('site')\nimport main"] if installed else ["main.py"]
            ref = run(sys.executable, "-EBS", *python)
            assert ref.stdout == want, (label, ref)
            if isinstance(error, tuple):
                # Pin the warning sequence separately from comparing the
                # complete call-site lines and paths to the native output.
                messages = tuple(
                    line.split(b": DeprecationWarning: ", 1)[1].decode()
                    for line in ref.stderr.splitlines() if b": DeprecationWarning: " in line
                )
                assert ref.returncode == 0 and messages == error, (label, ref)
            elif error:
                assert ref.returncode and (error + ":").encode() in ref.stderr, (label, ref)
            else:
                assert (ref.returncode, ref.stderr) == (0, b""), (label, ref)
            if "model" in modules:
                strict = run(compiler, "check", "main.py")
                assert strict.returncode == 1 and b"no linked native layout" in strict.stderr, (label, strict)
            result = run(compiler, "check", "--reachable-only", *flags, "main.py")
            if installed or label.startswith("local-"):
                strict = run(compiler, "check", *flags, "main.py")
                assert strict.returncode == (0 if supported else 1) and b"panicked" not in strict.stderr, (label, strict)
            if label.startswith("present-"):
                assert b"expected None, got Callable" in result.stderr, (label, result)
            if not supported:
                assert result.returncode == 1 and b"Imre:" in result.stderr, (label, result)
                assert b"panicked" not in result.stderr, (label, result)
                assert b"imports must precede" not in result.stderr, (label, result)
                rejected += 1
                continue
            assert result.returncode == 0, (label, result)
            for opt in ("0", "3"):
                exe = case / "native"
                build = run(
                    compiler, "build", "--no-cache", "main.py", "--opt-level", opt, *flags,
                    "--runtime", args.runtime.resolve(), "--clang", args.clang.resolve(),
                    "-o", exe,
                )
                assert build.returncode == 0, (label, opt, build)
                got = run(exe)
                assert (got.returncode, got.stdout, got.stderr) == (0, want, ref.stderr), (label, opt, got)
                exe.unlink()
                native += 1
    print(f"Passed {native} native import comparisons and {rejected} rejection cases")


if __name__ == "__main__":
    main()
