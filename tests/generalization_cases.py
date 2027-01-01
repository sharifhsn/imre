"""Generalization checks with isolated sources, plus independent pinned holdouts."""

import ast
from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path
from zipfile import ZipFile

WHEELS = {
    "more_itertools-10.8.0-py3-none-any.whl": "52d4362373dcf7c52546bc4af9a86ee7c4579df9a8dc268be0a2f949d376cc9b",
    "boltons-25.0.0-py3-none-any.whl": "dc9fb38bf28985715497d1b54d00b62ea866eca3938938ea9043e254a3a6ca62",
    "iniconfig-2.1.0-py3-none-any.whl": "9deba5723312380e77435581c6bf4935c94cbfab9b1ed33ef8d238ea168eb760",
}


def install(path, site):
    for filename, digest in WHEELS.items():
        wheel = path / filename
        assert sha256(wheel.read_bytes()).hexdigest() == digest
        with ZipFile(wheel) as z:
            for name in z.namelist():
                if name.endswith(".py"):
                    dest = site / name
                    assert dest.resolve().is_relative_to(site.resolve())
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    with dest.open("xb") as f:
                        f.write(z.read(name))


@dataclass
class Case:
    family: str
    name: str
    source: str
    # A gap tracks a valid program currently refused by both checks.
    # A rejection guards a counterexample to an unsafe shortcut.
    # Reachable programs still have a separate full-check failure.
    expected: str = "match"
    modules: dict[str, str] | None = None
    reference: str | None = None
    data: dict[str, bytes] | None = None


PROXY = """import io
from typing import Any


class Reservoir:
    def __init__(self, initial: bytes):
        self.pipe = io.BytesIO(initial)
        self.taps = 0
        self.blocked = False

    def __getattr__(self, label: str) -> Any:
        return getattr(self.acquire(), label)

    def acquire(self) -> io.BytesIO:
        self.taps += 1
        print("lookup", self.taps)
        if self.blocked:
            raise ValueError("stop")
        return self.pipe


def width() -> int:
    print("width")
    return 3


def read_twice(vessel: Reservoir) -> None:
    print(vessel.read(width()))
    vessel.blocked = True
    try:
        vessel.read(width())
    except ValueError as error:
        print(str(error))
    vessel.blocked = False
    print(vessel.read(width()), vessel.taps)


read_twice(Reservoir(b"wxyz123"))
"""

STREAM_TUPLE = """import typing as t


class Shell:
    def __init__(self, child: t.IO[t.Any]):
        self.opened = child
        self.mark = 91

    def __getattr__(self, label: str) -> t.Any:
        return getattr(self.opened, label)

    def close(self) -> None:
        print("close", self.mark)
        self.opened.close()


def pick(which: int, mode: str) -> tuple[t.IO[t.Any], bool]:
    out = open("out", mode)
    if which == 2:
        cell = Shell(out)
        return t.cast(t.IO[t.Any], cell), True
    return out, which != 0


def consume(which: int) -> None:
    stream, flag = pick(which, "w")
    print(flag, isinstance(stream, Shell))
    if isinstance(stream, Shell):
        print(stream.mark)
    stream.write(str(which))
    stream.close()


consume(0)
consume(1)
consume(2)
"""

WRAP = """import io


class Channel(io.TextIOWrapper):
    def __del__(self):
        try:
            self.detach()
        except Exception:
            pass

    def isatty(self) -> bool:
        return True


def roundtrip() -> None:
    sink = io.BytesIO()
    wrapper = Channel(sink, encoding="utf-8")
    print(wrapper.isatty(), wrapper.write("Aé"))
    wrapper.flush()
    print(sink.getvalue())
    del wrapper
    print(sink.closed, sink.getvalue())


roundtrip()
"""

CALLBACK = """from collections.abc import Callable


def factory(add: int) -> Callable[[int], int]:
    def shift(item: int) -> int:
        return item + add
    return shift


def pipeline(call: Callable[[int], int], scale: int) -> Callable[[int], int]:
    def apply(item: int) -> int:
        return call(item) * scale
    return apply


def evaluate(items: list[int], call: Callable[[int], int] | None) -> tuple[int, ...]:
    if call is None:
        return tuple(items)
    return tuple(map(call, items))


def check() -> None:
    a = pipeline(factory(2), -3)
    b = pipeline(factory(7), 2)
    print(evaluate([0, 9], a), evaluate([4], b), evaluate([], a))
    print(evaluate([1, 2], None), evaluate([0, 9], a))


check()
"""

GENERATOR = """from typing import Iterator


def rows(prefix: str, data: list[int]) -> Iterator[tuple[int, str, bool]]:
    for i in data:
        print("emit", i)
        yield i, prefix + str(i), i < 0


def walk(prefix: str, data: list[int]) -> None:
    seen = 0
    for i, name, negative in rows(prefix, data):
        if negative:
            continue
        seen += 1
        print(name, i)
        if seen == 2:
            break
    print("count", seen)


walk("ν", [-1, 7, 8, 9])
walk("z", [])
"""

WEAK = """import io
from collections.abc import MutableMapping
from typing import TextIO
from weakref import WeakKeyDictionary


def populate(cache: MutableMapping[TextIO, int], held: TextIO) -> None:
    for i in range(250):
        other = io.StringIO("same")
        cache[other] = i
        if i == 10:
            print(cache.get(held), cache.get(other), len(cache))


def run() -> None:
    entries: MutableMapping[TextIO, int] = WeakKeyDictionary()
    first = io.StringIO("same")
    entries[first] = 0
    alias = first
    first.close()
    del first
    populate(entries, alias)
    print(alias in entries, entries.get(alias), len(entries))
    del alias
    print(len(entries))


run()
"""

TREE = """from __future__ import annotations


class Sample:
    __slots__ = ("reading", "owner", "links", "by_id")
    reading: int
    owner: Sample | None
    links: list[Sample]
    by_id: dict[int, Sample | None]

    def __init__(self, reading: int):
        self.reading = reading
        self.links = []
        self.owner = None
        self.by_id = {}


def group(n: int) -> Sample:
    first = Sample(n)
    second = Sample(-n)
    first.links.append(second)
    first.links.append(second)
    first.by_id[1] = second
    first.by_id[2] = None
    second.owner = first
    return first


def grow() -> None:
    child = group(41).links[0]
    links = group(42).links
    index = group(43).by_id
    for n in range(2400):
        item = group(n)
        if n % 2:
            item.links.clear()
    one = child.owner
    pair = links[0].owner
    saved = index[1]
    assert saved is not None
    last = saved.owner
    assert one is not None and pair is not None and last is not None
    print(one.reading, pair.reading, last.reading)
    print(one.by_id[1] is child, pair.links is links, links[0] is links[1])
    print(last.by_id is index, saved is last.links[0])
    last.links = []
    print(last.by_id[1] is saved, index[2] is None)


grow()
"""

PARTIAL = """from __future__ import annotations


class Seat:
    __slots__ = ("flight", "code")
    flight: Manifest | None
    code: str

    def __init__(self, code: str):
        self.flight = None
        self.code = code


class Manifest:
    __slots__ = ("seats", "by_number", "by_code")
    seats: list[Seat]
    by_number: dict[int, Seat | None] | None
    by_code: dict[str, Seat | None] | None

    def __init__(self, wanted: list[Seat]):
        self.seats = list(wanted)
        for row in self.seats:
            assert row.flight is None, row.code
            row.flight = self
        self.reindex()

    def reindex(self) -> None:
        self.by_number: dict[int, Seat | None] | None = None
        self.by_code: dict[str, Seat | None] | None = None


def issue() -> None:
    a = Seat("A")
    b = Seat("B")
    try:
        Manifest([a, b, b])
    except AssertionError as error:
        print("reject", str(error))
    saved = a.flight
    assert saved is not None
    print(b.flight is saved, len(saved.seats))
    try:
        print(saved.by_code is None)
    except AttributeError as error:
        print(str(error))
    saved.by_code = None
    print(saved.by_code is None)
    try:
        print(saved.by_number is None)
    except AttributeError as error:
        print(str(error))
    saved.reindex()
    print(saved.by_number is None, saved.by_code is None)
    print(Manifest([]).by_number is None)


issue()
"""

REGEX = r"""import re


def normalize(text: str) -> None:
    print(re.sub(r"(?<!\w)fox(?!\w)", "β", text))


normalize("fox foxes caféfox /fox/ fox_ fox１ fox")
normalize("fox\nfox!\nfox")
normalize("雪fox fox雪 Ⅷfox fox² \u0301fox\u0301")
normalize("")
"""

PATHS = """import glob
import os


def expand(pattern: str, hidden: bool) -> None:
    print(sorted(glob.glob(pattern, root_dir="tree", include_hidden=hidden, recursive=True)))
    print(sorted(glob.glob(pattern.encode(), root_dir=b"tree", include_hidden=hidden, recursive=True)))


expand("**/*.txt", True)
expand("**/?.txt", False)
expand("[[]*", True)
print(os.path.expandvars("x/$TINT/${TINT}_$MISSING"))
"""

BASE_FILES = {
    "tree/.root.txt": b"a",
    "tree/.hide/a.txt": b"b",
    "tree/É.txt": b"c",
    "tree/dir/雪.txt": b"d",
    "tree/dir/more/test.txt": b"e",
    "tree/[x]": b"f",
    "tree/file": b"g",
}

IMPORT = """from orchard.reader import measure
print("ready")
print(measure(4), measure(7))
"""

CONSUMER = """def measure(x: int) -> int:
    from .arithmetic import convert as local_step
    return 2 + local_step(x)
"""

PROVIDER = """def convert(x: int) -> int:
    return 3 * x
"""


def local(name, body, consumer=CONSUMER, expected="match", package="orchard"):
    return Case(
        "local_import",
        name,
        IMPORT.replace("orchard", package),
        expected,
        {
            package + "/__init__.py": "",
            package + "/reader.py": consumer,
            package + "/arithmetic.py": body,
        },
    )


WEAK_LOCAL = """import io
from typing import TextIO
from collections.abc import MutableMapping
from weakref import WeakKeyDictionary


def collect() -> None:
    seen: MutableMapping[TextIO, int] = WeakKeyDictionary()
    saved = io.StringIO("s")
    seen[saved] = 0
    second = saved
    saved.close()
    del saved
    for i in range(128):
        fresh = io.StringIO("s")
        seen[fresh] = i
        if i == 35:
            print(len(seen), seen.get(second), seen.get(fresh))
    print(len(seen))
    del fresh
    print(len(seen), second in seen)
    del second
    print(len(seen))


collect()
"""

WEAK_OWNER = """import io
from typing import TextIO
from collections.abc import MutableMapping
from weakref import WeakKeyDictionary


def collect() -> None:
    seen: MutableMapping[TextIO, TextIO] = WeakKeyDictionary()
    first = io.StringIO("a")
    second = io.StringIO("b")
    third = io.StringIO("c")
    seen[first] = second
    seen[second] = third
    del second
    print(len(seen))
    seen[first] = third
    print(len(seen), seen.get(first) is third)
    del first
    print(len(seen), third.read())


collect()
"""

REGEX_ESCAPED = r"""import re


def mark(fragment: str, text: str) -> None:
    print(re.subn(r"(?<!\w)" + re.escape(fragment) + r"(?!\w)", r"<\g<0>>", text))
    print(re.subn(rf"(?<=\W){re.escape(fragment)}(?=\W)", "_", text))


mark("a+", "a+ a+! a+9 |a+| a+a+")
mark("aa", "aaa aaaa aa")
mark("狐", "狐 狐族 !狐! \u0345狐\u0301")
mark("", "a  .")
"""

READ = """from typing import IO, Any
import io


def probe(handle: IO[Any], on_error: bool = False) -> bool:
    try:
        return isinstance(handle.read(0), bytes)
    except Exception:
        return on_error


def inspect(stream: IO[Any]) -> None:
    if probe(stream):
        print(stream.read(1) + b"!")
    else:
        print(stream.read(1) + "?")


inspect(io.StringIO("α"))
inspect(io.BytesIO(b"z"))
"""

CELL = """def observe() -> None:
    multiplier = 5
    data = [1, 2, 3]
    saved = (item * multiplier for item in data)
    data.append(4)
    for value in saved:
        print(value)
        multiplier -= 1


observe()
"""

LOCAL_SHADOW = """def measure(x: int) -> int:
    from .arithmetic import convert as local_step
    local_step = fallback
    return 2 + local_step(x)


def fallback(x: int) -> int:
    return x + 97
"""


TYPE_RECEIVER = """from copy import deepcopy
from typing import TypeVar, Any


Payload = TypeVar("Payload", bound="Envelope")


class Envelope:
    def __init__(self, letter: str):
        self.letter = letter

    def clone(box: Payload) -> Payload:
        return box

    def __deepcopy__(box: Payload, memo: Any) -> Payload:
        return box.clone()


class Reply(Envelope):
    def clone(book) -> "Reply":
        return Reply(book.letter + "!")


def relay(value: Envelope) -> None:
    copy = deepcopy(value)
    print(value is copy, copy.letter, isinstance(copy, Reply))


relay(Envelope("α"))
relay(Reply("γ"))
"""


TIED_PROBE = """import io
from typing import IO, Any


def binary(origin: IO[Any], default: bool = False) -> bool:
    try:
        return isinstance(origin.read(0), bytes)
    except Exception:
        return default


def inspect(value: IO[Any]) -> None:
    if binary(value, False):
        print(value.read(2) + b"+")
    else:
        print("other")


inspect(io.StringIO("abc"))
inspect(io.BytesIO(b"abc"))
closed = io.BytesIO()
closed.close()
inspect(closed)
"""


BINARY_METHOD = """from typing import Callable
import io


def save(source: io.BytesIO) -> Callable[[], bytes]:
    return source.readline


def drive() -> None:
    data = io.BytesIO(b"cat\\nbee\\n")
    held = save(data)
    alternate = held
    data = io.BytesIO(b"new")
    print(held(), data.readline(), alternate(), held())


drive()
"""


ALIAS_WEAK = """from collections.abc import MutableMapping
from weakref import WeakKeyDictionary
from typing import TextIO
import io


def step() -> None:
    cache: MutableMapping[TextIO, int] = WeakKeyDictionary()
    first = io.StringIO("z")
    second = io.StringIO("z")
    keeper = first
    cache[first] = 11
    cache[second] = 12
    first.close()
    first = second
    print(len(cache), cache[keeper], cache[second], keeper in cache)
    cache[keeper] = 98
    print(len(cache), cache.get(keeper), cache.get(second))
    keeper = second
    print(len(cache), cache.get(keeper), cache.get(first))


step()
"""


def indirect_cases(explicit):
    yield Case(
        "stream",
        "scope_detach",
        explicit.replace(
            "def roundtrip() -> None:\n    sink = io.BytesIO()",
            "def send(sink: io.BytesIO) -> None:",
        ).replace(
            "    del wrapper",
            "\n\ndef roundtrip() -> None:\n    sink = io.BytesIO()\n    send(sink)",
        ),
    )
    yield Case("stream", "renamed_bound", TYPE_RECEIVER)
    yield Case(
        "stream",
        "shadow_receiver",
        PROXY.replace("__getattr__(self", "__getattr__(getattr")
        .replace("getattr(self.acquire(), label)", "getattr(getattr.acquire(), label)")
        .replace(
            'read_twice(Reservoir(b"wxyz123"))',
            'try:\n    Reservoir(b"w").read()\nexcept TypeError as error:\n    print(str(error))',
        ),
        "reject",
    )
    yield Case("callback", "captured_binary", BINARY_METHOD)
    yield Case("weak", "last_alias", ALIAS_WEAK, "gap")
    yield Case("union", "tied_branch", TIED_PROBE)
    yield Case(
        "union",
        "wrong_fallback",
        TIED_PROBE.replace("binary(value, False)", "binary(value, True)").replace(
            "inspect(closed)",
            "try:\n    inspect(closed)\nexcept ValueError as exc:\n    print(str(exc))",
        ),
        "reject",
    )
    yield Case(
        "union",
        "capture_other",
        TIED_PROBE.replace("origin.read(0)", "io.BytesIO().read(0)")
        .replace(
            'inspect(io.StringIO("abc"))',
            'try:\n    inspect(io.StringIO("abc"))\nexcept TypeError as error:\n    print(str(error))',
        )
        .replace(
            "inspect(closed)",
            "try:\n    inspect(closed)\nexcept ValueError as error:\n    print(str(error))",
        ),
        "reject",
    )
    yield Case(
        "initialization",
        "different_layout",
        PARTIAL.replace("Manifest", "Notebook")
        .replace("Seat", "Page")
        .replace("seats", "pages")
        .replace("flight", "book")
        .replace("reindex", "begin")
        .replace("by_number", "left")
        .replace("by_code", "right")
        .replace('("pages", "left", "right")', '("right", "left", "pages")')
        .replace(
            "assert row.book is None, row.code",
            'assert row.book is None, row.code + "!"',
        ),
    )
    yield Case(
        "cycles",
        "indirect_choice",
        TREE.replace(
            "def grow",
            """def borrowed(k: int) -> list[Sample]:
    return group(k + 3).links


def grow""",
        )
        .replace("group(42).links", "borrowed(39)")
        .replace("item.links.clear()", "item.by_id.clear()"),
    )
    for p in ("anemone", "amber.tools"):
        name = p.replace(".", "/")
        yield Case(
            "local_import",
            "package_" + p.replace(".", "_"),
            f"from {p}.orbit import coordinates\nprint(coordinates)\n",
            modules={
                **{
                    "/".join(name.split("/")[: i + 1]) + "/__init__.py": ""
                    for i in range(len(p.split(".")))
                },
                name
                + "/orbit.py": 'coordinates = [f"{__spec__.parent}.near", "far", f"{__spec__.parent}.sun"]\n',
            },
        )
    yield local(
        "shadowed_default",
        'def marker() -> int:\n    print("new-default")\n    return 3\n\n\ndef convert(x=marker()) -> int:\n    return x + 7\n',
        expected="reject",
    )
    children = {
        "orchard/__init__.py": "",
        "orchard/arithmetic.py": 'print("initialize")\n' + PROVIDER,
        "orchard/reader.py": """def measure(x: int) -> int:
    if x > 5:
        from . import arithmetic as math_ops
        return math_ops.convert(x)
    return x
""",
    }
    yield Case(
        "local_import",
        "published_child",
        "from orchard import arithmetic\n" + IMPORT,
        modules=children,
    )
    yield Case(
        "local_import",
        "unpublished_child",
        IMPORT,
        "reject",
        modules=children,
    )
    yield Case(
        "local_import",
        "early_child",
        "from orchard.reader import measure\nfrom orchard import arithmetic\nprint(measure(7))\n",
        "reject",
        modules=children | {
            "orchard/reader.py": children["orchard/reader.py"] + "\nprint(measure(8))\n",
        },
    )
    yield Case(
        "local_import",
        "child_before_binding",
        "from orchard import arithmetic\nfrom orchard.reader import measure\nprint(measure(7))\n",
        "reject",
        modules=children | {
            "orchard/reader.py": """def measure(x: int) -> int:
    if x > 5:
        from . import arithmetic
    return arithmetic.convert(x)
""",
        },
    )
    yield local(
        "nested_shadow",
        PROVIDER,
        consumer=CONSUMER.replace(
            "return 2 + local_step(x)",
            """def nested(local_step: int) -> int:
        return local_step + 13

    return nested(x) + local_step(x)""",
        ),
    )
    yield Case(
        "local_import",
        "shadowed_stdlib",
        IMPORT,
        "reject",
        {
            "orchard/__init__.py": "",
            "orchard/reader.py": CONSUMER,
            "orchard/arithmetic.py": "import textwrap\n" + PROVIDER,
            "textwrap.py": 'print("selected custom module")\n',
        },
    )


SLOT_ERROR = """from typing import Final


class Marker(RuntimeError):
    __slots__ = ("exit_code",)
    exit_code: Final[int]

    def __init__(self, code: int = 0) -> None:
        self.exit_code = code


def observe(error: Marker) -> None:
    print(error.exit_code, str(error), repr(error), repr(error.args))
    held = error.args
    try:
        raise error
    except Marker as saved:
        print(saved is error, saved.args is held)
        saved.__init__(19)
        print(error.exit_code, repr(error.args), held is error.args)


observe(Marker())
observe(Marker(3))
observe(Marker(code=7))
"""


CLASS_ERROR = """from typing import ClassVar


class Problem(Exception):
    exit_code: ClassVar[int] = 4

    def __init__(self, label: str) -> None:
        super().__init__(label)
        self.reason = label


class Specific(Problem):
    exit_code: ClassVar[int] = 88


def run(error: Problem) -> None:
    print(Problem.exit_code, Specific.exit_code, error.exit_code)
    try:
        raise error
    except Problem as saved:
        print(saved.exit_code, saved.reason, str(saved))


run(Problem("base"))
run(Specific("derived"))
"""


RENAMED_METHODS = """class Distance:
    def __init__(target, length: int) -> None:
        target.x = length

    def shifted(me, amount: int) -> int:
        return me.x + amount

    @property
    def size(it) -> int:
        return it.x

    @classmethod
    def offset(owner, length: int) -> int:
        return length + 3


class Offset(Distance):
    def __init__(entity, length: int) -> None:
        super().__init__(length + 2)


def sample(base: Distance) -> None:
    print(base.shifted(6), base.size, Distance.offset(8))


sample(Distance(41))
sample(Offset(50))
"""


def name_cases():
    renamed = (
        SLOT_ERROR.replace("exit_code", "severity")
        .replace("code", "amount")
        .replace("Marker", "Priority")
    )
    yield Case("exception", "slot_original", SLOT_ERROR)
    yield Case("exception", "slot_renamed", renamed)
    yield Case(
        "exception",
        "slot_receiver",
        renamed.replace("self", "problem")
        .replace("RuntimeError", "ValueError")
        .replace("int = 0", "int = 8"),
    )
    yield Case(
        "exception",
        "slot_required",
        renamed.replace("int = 0", "int")
        .replace("observe(Priority())", "observe(Priority(1))")
        .replace("RuntimeError", "Exception"),
    )
    yield Case(
        "exception",
        "slot_calculation",
        renamed.replace("self.severity = amount", "self.severity = amount + 12"),
        "reject",
    )
    yield Case(
        "exception",
        "slot_dynamic",
        renamed.replace(
            "class Priority",
            'def seed() -> int:\n    print("seed")\n    return 8\n\n\nclass Priority',
        ).replace("int = 0", "int = seed()"),
        "reject",
    )
    yield Case(
        "exception",
        "slot_side_effect",
        SLOT_ERROR.replace(
            "self.exit_code = code", "print(code)\n        self.exit_code = code"
        ),
        "reject",
    )
    yield Case("exception", "class_original", CLASS_ERROR)
    yield Case(
        "exception", "class_renamed", CLASS_ERROR.replace("exit_code", "ranking")
    )
    yield Case(
        "exception",
        "class_explicit",
        CLASS_ERROR.replace("exit_code", "priority")
        .replace("self", "subject")
        .replace("super().__init__(label)", "Exception.__init__(subject, label)"),
    )
    yield Case(
        "exception",
        "class_descriptor",
        CLASS_ERROR.replace("exit_code", "args"),
        "reject",
    )
    yield Case(
        "stream",
        "positional_lookup",
        PROXY.replace("self, label: str)", "item, label: str, /)").replace(
            "getattr(self.acquire()", "getattr(item.acquire()"
        ),
    )
    yield Case("receiver", "positional_methods", RENAMED_METHODS)
    yield Case(
        "receiver",
        "wrong_target",
        """class Model:
    def __init__(value, n: int) -> None:
        value.x = n


class Other(Model):
    def __init__(entity, self: Model):
        Model.__init__(self, 98)


m = Model(1)
other = Other(m)
print(m.x, hasattr(other, "x"))
""",
        "reject",
    )
    yield Case(
        "weak",
        "residual_owner",
        ALIAS_WEAK.replace(
            "cache[keeper], cache[second]", "cache.get(keeper), cache.get(second)"
        ),
    )


COPY_LIKE = """from dataclasses import asdict, dataclass
from typing import Self


@dataclass(frozen=True)
class Cost:
    price: int
    unit: str

    def revise(self, **changes) -> Self:
        return type(self)(**{**asdict(self), **changes})


def test() -> None:
    source = Cost(36, "₺")
    try:
        updated = source.revise(price=90)
        print(updated.unit, source.price, updated.price, source is updated)
    except TypeError as error:
        print(str(error))


test()
"""


NORMALIZE = """from dataclasses import dataclass


@dataclass(frozen=True)
class Group:
    names: dict[str, int]


@dataclass(frozen=True)
class Form:
    source: Group
    index: int

    def __post_init__(self) -> None:
        if isinstance(self.source, dict):
            object.__setattr__(self, "source", Group(names=self.source))


def trace(value: int) -> int:
    print("arg", value)
    return value * 2


def test() -> None:
    obj = Form({"a": trace(5)}, trace(3))
    print(obj.source.names["a"], obj.index)
    saved = Group({"h": 81})
    print(Form(saved, 6).source is saved)


test()
"""


FACTORY = """def declare(*args, **kwargs):
    return lambda obj: obj


@declare("fast", label=True)
def run(n: int) -> int:
    return n * 4


print(run(11))
"""


PLATFORM = """from sys import platform as flavor


if flavor.startswith("lin") and not flavor.endswith("32"):
    def mode() -> int:
        return 72
else:
    def mode() -> int:
        return 18


print(mode())
"""


def shadow_cases():
    yield Case("dataclass", "copy_entry", COPY_LIKE)
    yield Case(
        "dataclass", "copy_local", COPY_LIKE.replace("changes", "type"), "reject"
    )
    yield Case(
        "dataclass", "copy_dict", COPY_LIKE.replace("changes", "asdict"), "reject"
    )
    yield Case("dataclass", "copy_bound", COPY_LIKE.replace("self", "type"), "reject")
    yield Case(
        "dataclass",
        "copy_field",
        COPY_LIKE.replace(
            "def revise(self, **changes)", "def revise(price, **changes)"
        ).replace("(self)", "(price)"),
        "reject",
    )
    yield Case(
        "dataclass",
        "copy_mutable",
        COPY_LIKE.replace("unit: str", "unit: list[str]")
        .replace('"₺"', '["₺"]')
        .replace(
            "print(updated.unit,",
            'updated.unit.append("x")\n        print(source.unit, updated.unit,',
        ),
        "reject",
    )
    yield Case("dataclass", "normalize", NORMALIZE)
    yield Case(
        "dataclass",
        "hook_effect",
        NORMALIZE.replace(
            "    names: dict[str, int]",
            """    names: dict[str, int]

    def __post_init__(self) -> None:
        print("group")""",
        ),
        "reject",
    )
    yield Case(
        "dataclass",
        "hook_shadow",
        NORMALIZE.replace("self", "dict").replace(
            "test()\n",
            "try:\n    test()\nexcept TypeError as exc:\n    print(str(exc))\n",
        ),
        "reject",
    )
    yield Case("reachability", "decorator", FACTORY, "reachable")
    yield Case(
        "reachability",
        "decorator_actual",
        FACTORY.replace(
            "@declare(",
            """def key() -> str:
    print("computed")
    return "debug"


@declare(""",
        ).replace('"fast", label', "key(), label"),
        "reject",
    )
    yield Case(
        "reachability",
        "decorator_factory",
        FACTORY.replace(
            "    return lambda", '    print("decorating")\n    return lambda'
        ),
        "reject",
    )
    yield Case(
        "reachability",
        "class_doc",
        """class First:
    pass


class Second:
    pass


for item in (First, Second):
    item.__doc__ = "New {key} text.".format(key=item.__name__)
del item
print("updated")
""",
        "gap",
    )
    yield Case(
        "reachability",
        "class_doc_observed",
        """class First:
    pass


for item in (First,):
    item.__doc__ = "New {key} text.".format(key=item.__name__)
del item
print(First.__doc__)
""",
        "reject",
    )
    yield Case("reachability", "target_platform", PLATFORM)
    yield Case(
        "reachability",
        "changing_platform",
        PLATFORM.replace("if flavor.", 'flavor = "Plan 9"\nif flavor.'),
        "reject",
    )
    yield Case(
        "reachability",
        "mutated_module",
        PLATFORM.replace(
            "from sys import platform as flavor",
            'import sys as runtime\nruntime.platform = "testOS"',
        ).replace("flavor.", "runtime.platform."),
        "reject",
    )
    yield Case(
        "local_import",
        "path_lookup",
        "from teal import square\nprint(square(4))\n",
        modules={"teal.py": """def __getattr__(label: str):
    print("asked about", label)
    raise AttributeError(label)


def square(x: int) -> int:
    return x * x
"""},
    )
    yield Case(
        "local_import",
        "duplicate_binding",
        IMPORT,
        "reject",
        modules={
            "orchard/__init__.py": "",
            "orchard/reader.py": CONSUMER.replace(
                "    return 2 +",
                "    from .separate import convert as local_step\n    return 2 +",
            ),
            "orchard/arithmetic.py": PROVIDER,
            "orchard/separate.py": PROVIDER.replace("3 * x", "x + 100"),
        },
    )
    yield Case(
        "paths",
        "encoded_spelling",
        r"""import glob
import os
from pathlib import Path


for spelling in ["${open $TINT", "pre${TINT}end", "${TINT=}$TINT", "$TINTé", "${\x00}$TINT"]:
    print(os.path.expandvars(spelling))
    print(os.path.expandvars(spelling.encode()))
for name in ["**", "**/", "./**/*.txt", "**/**/?*.txt", ".*/**", "dir//*.txt", "**/[!t]*"]:
    print(name, sorted(glob.glob(name, recursive=True, root_dir="tree")))
print(sorted(glob.glob(b"**/??.txt", recursive=True, root_dir=b"tree")))
""",
        data=BASE_FILES,
    )
    yield Case(
        "regex",
        "overlapping",
        REGEX_ESCAPED[: REGEX_ESCAPED.index('mark("a+"')] + r"""
mark("a a", "za a a!")
mark("++", "+ +++ ++++")
mark("x", "\u2165x\u00b2 .x😺x𐐀 x\u0345")
mark("Σ", "ΣΣ Σ  Σ")
mark("\\", " !\\ @@\\")
mark("\x00", "\x00\x00")
""",
    )
    yield Case(
        "tuple_generator",
        "resumption",
        GENERATOR.replace(
            "    seen = 0",
            """    pairs = rows(prefix, data)
    seen = 0""",
        )
        .replace(" in rows(prefix, data):", " in pairs:")
        .replace(
            '    print("count", seen)',
            '    print("count", seen)\n    for rest in pairs:\n        print(rest)',
        ),
    )
    yield Case(
        "tuple_generator",
        "source_mutation",
        GENERATOR.replace(
            "        seen += 1",
            "        if seen == 0:\n            data.append(391)\n        seen += 1",
        ).replace("if seen == 2:", "if seen == 12:"),
    )
    yield Case(
        "union",
        "casting_side_effect",
        STREAM_TUPLE.replace(
            "class Shell:",
            """def witness():
    print("witness")
    return t.IO[t.Any]


class Shell:""",
        ).replace("t.cast(t.IO[t.Any], cell)", "t.cast(witness(), cell)"),
        "reject",
    )
    yield Case(
        "union",
        "wrong_positional",
        TIED_PROBE.replace(
            "binary(value, False)", "binary(default=False, origin=value)"
        ),
    )


CALLABLE_COPY = """from dataclasses import asdict, dataclass
from typing import Self


@dataclass(frozen=True)
class Cost:
    price: int
    unit: str

    def __call__(self, other: "Cost") -> type["Cost"]:
        print("intercept", other.price)
        return Cost

    def revise(type, **changes) -> Self:
        return type(type)(**{**asdict(type), **changes})


item = Cost(7, "m")
print(item.revise(price=31).price)
"""


def extra_cases():
    yield Case("dataclass", "callable_shadow", CALLABLE_COPY, "reject")
    yield Case(
        "dataclass",
        "callable_kwargs",
        CALLABLE_COPY.replace(
            "def revise(type, **changes)", "def revise(type, **changes: int)"
        ),
        "reject",
    )
    yield Case("dataclass", "collision", COPY_LIKE.replace("price", "self"), "reject")
    yield Case(
        "receiver",
        "base_target",
        """class First:
    def __init__(control, code: int) -> None:
        control.code = code


class Second(First):
    def __init__(holder, self: int):
        super().__init__(self + 2)


print(Second(5).code)
""",
    )
    yield Case(
        "exception",
        "explicit_other",
        """class Error(Exception):
    def __init__(holder, self: Exception, label: str) -> None:
        Exception.__init__(self, label)
        holder.label = label


prior = Exception("prior")
next_error = Error(prior, "changed")
print(prior.args, str(next_error))
""",
        "reject",
    )
    yield Case(
        "exception",
        "slot_positional_only",
        SLOT_ERROR.replace("code: int = 0)", "code: int = 0, /)").replace(
            "Marker(code=7)", "Marker(7)"
        ),
    )
    yield Case(
        "exception",
        "double_store",
        SLOT_ERROR.replace(
            "self.exit_code = code",
            "self.exit_code = code\n        self.exit_code = 923",
        ),
        "reject",
    )
    yield Case(
        "stream",
        "read_when_closed",
        TIED_PROBE.replace(
            "    except Exception:\n        return default",
            "    except Exception:\n        return True",
        ).replace(
            "inspect(closed)",
            "try:\n    inspect(closed)\nexcept ValueError as exc:\n    print(str(exc))",
        ),
        "reject",
    )
    yield Case(
        "reachability",
        "wrong_arity",
        """def leave(*items):
    return lambda obj: obj


try:
    @leave(extra=2)
    def unused() -> int:
        return 9
except TypeError as exc:
    print(str(exc))
""",
        "reject",
    )
    yield Case(
        "reachability",
        "marker_docstring",
        """class Select(type):
    def __instancecheck__(cls, value):
        return True


class Frozen(metaclass=Select):
    pass


class Open(metaclass=Select):
    pass


for item in (Frozen, Open):
    item.__doc__ = "Meaning {label} here".format(label=item.__name__)
del item
print("updated")
""",
        "gap",
    )
    yield Case(
        "reachability",
        "observed_marker",
        """class Select(type):
    def __instancecheck__(cls, value):
        return True


class Frozen(metaclass=Select):
    pass


for item in (Frozen,):
    item.__doc__ = "Meaning {label} here".format(label=item.__name__)
del item
print(Frozen.__doc__)
""",
        "reject",
    )
    yield Case(
        "holdout_package",
        "broken_ini",
        r"""from iniconfig._parse import parse_lines
from iniconfig.exceptions import ParseError


def test(text: str) -> None:
    try:
        print(len(parse_lines("日本語.ini", text.splitlines(True))))
    except ParseError as exc:
        print(exc.path, exc.lineno, exc.msg)
        print(str(exc))


test("[]\n")
test("[user]\n  detail\n")
test("  value\n")
test("invalid\n")
test("[bad\n")
test("[section]\nanswer=42\n")
""",
        "reachable",
    )
    yield Case(
        "holdout_package",
        "config_api",
        r"""from iniconfig import IniConfig


def check(text: str) -> None:
    ini = IniConfig("file", data=text)
    print(ini.get("color", "tint"), ini.lineof("color","tint"))


check("[color]\ntint=黄\n")
""",
        "gap",
    )


def adversarial_cases():
    yield Case(
        "dataclass",
        "callable_dispatch",
        CALLABLE_COPY.replace('type["Cost"]', "type[Self]").replace(
            "return Cost", "return type(self)"
        ),
        "reject",
    )
    yield Case(
        "dataclass",
        "callable_final",
        CALLABLE_COPY.replace("import Self", "import Self, final").replace(
            "@dataclass", "@final\n@dataclass"
        ),
        "reject",
    )
    yield Case(
        "dataclass",
        "callable_untyped",
        CALLABLE_COPY.replace(' -> type["Cost"]', ""),
        "reject",
    )
    yield Case(
        "dataclass",
        "shadowed_dict_operator",
        NORMALIZE.replace("self", "dict")
        .replace("isinstance(dict.source, dict)", "isinstance(dict.source, type(dict))")
        .replace(
            'print(obj.source.names["a"], obj.index)',
            "print(isinstance(obj.source, Group), obj.index)",
        ),
        "reject",
    )
    yield Case(
        "tuple_generator",
        "capture_apply",
        CELL.replace("    data.append(4)\n", "").replace("        multiplier -= 1", ""),
        "match",
    )
    yield Case(
        "tuple_generator",
        "resume_mutate",
        GENERATOR.replace(
            "    seen = 0",
            """    pairs = rows(prefix, data)
    data.append(31)
    data = [71]
    seen = 0""",
        )
        .replace(" in rows(prefix, data):", " in pairs:")
        .replace(
            '    print("count", seen)',
            '    print("count", seen)\n    for rest in pairs:\n        print(rest)',
        ),
    )
    yield Case(
        "cycles",
        "reversed_roots",
        TREE.replace(
            "item = group(n)", "item = group(n)\n        item.links.append(child)"
        ).replace(
            "item.links.clear()",
            "item.links = [saved_child for saved_child in item.links if saved_child is child]",
        ),
    )
    yield Case(
        "initialization",
        "alias_read",
        PARTIAL.replace(
            "assert row.flight is None, row.code",
            "assert row.flight is None, str(row.flight.by_code)",
        ).replace("except AssertionError as error:", "except AttributeError as error:"),
        "gap",
    )


MARKERS = """class Test(type):
    def __instancecheck__(cls, value):
        return True


class Inside(metaclass=Test):
    pass


class Outside(metaclass=Test):
    pass


for token in (Inside, Outside):
    token.__doc__ = "Representing {k}.".format(k=token.__name__)
del token


def count() -> int:
    return 10
"""


def edge_cases():
    re_module = "import re\n\n\n"
    yield Case(
        "regex",
        "fixed_edges",
        re_module + r"""
def show(text: str) -> None:
    print(re.subn(r"(?<!\w)a\+(?!\w)", r"{\g<0>}", text))
    print(re.subn(r"(?<=\W)雪(?=\W)", r"|", text))
    print(re.subn(r"(?<=\w)ä", "e", text))
    print(re.subn(r"\((?!\w)", ".", text))
    print(re.subn(r"(?<!\W)\\(?!\W)", r"\\", text))
    print(re.subn(r"(?<!\w)(?!\w)", "+", text))


show("a+ xxä/雪!+a+ß ( \\ \\a \\b\\")
show("")
show("雪 吾 雪 Ⅹa+ a+\u0303")
""",
    )
    yield Case(
        "regex",
        "word_group",
        re_module + r'print(re.sub(r"(?<!\w)(fox)(?!\w)", r"(\1)", "fox fox."))' + "\n",
        "reject",
    )
    yield Case(
        "regex",
        "word_repeat",
        re_module + r'print(re.sub(r"(?<!\w)fo+x(?!\w)", r"\g<0>", "fooox"))' + "\n",
        "reject",
    )
    yield Case(
        "regex",
        "word_wild",
        re_module + r'print(re.subn(r"(?<!\w)f.x(?!\w)", "z", "fax f.x"))' + "\n",
        "reject",
    )
    yield Case(
        "regex",
        "word_flags",
        re_module
        + r'print(re.subn(r"(?<!\w)x(?!\w)", ".", "αx", flags=re.ASCII))'
        + "\n",
        "reject",
    )
    yield Case(
        "regex",
        "word_escapes",
        re_module + r'print(re.subn(r"(?<!\w)\x41(?!\w)", ".", "A"))' + "\n",
        "reject",
    )
    yield Case(
        "regex",
        "word_escaped_escape",
        re_module + r'print(re.sub(r"(?<!\w)\\n(?!\w)", "N", "\\n\nn"))' + "\n",
    )
    yield Case(
        "initialization",
        "pending_indirect",
        PARTIAL.replace(
            "assert row.flight is None, row.code",
            'assert row.flight is None, "ok" if row.flight.by_code is None else "fail"',
        ).replace("except AssertionError as error:", "except AttributeError as error:"),
    )
    yield Case(
        "reachability",
        "relocated_markers",
        "from storage import count\nprint(count())\n",
        "reachable",
        modules={"storage.py": MARKERS},
    )
    yield Case(
        "reachability",
        "used_markers",
        "from storage import count\nprint(count())\n",
        "reject",
        modules={
            "storage.py": MARKERS.replace("return 10", "return len(Inside.__doc__)")
        },
    )
    yield Case(
        "reachability",
        "noisy_markers",
        "from storage import count\nprint(count())\n",
        "reject",
        modules={
            "storage.py": MARKERS.replace(
                "    token.__doc__ =", '    print("set")\n    token.__doc__ ='
            )
        },
    )
    yield Case(
        "weak",
        "zero_value",
        ALIAS_WEAK.replace("cache[first] = 11", "cache[first] = 0")
        .replace("cache[keeper], cache[second]", "cache.get(keeper), cache.get(second)")
        .replace(
            "    first = second",
            '    print(cache.get(io.StringIO("z")))\n    first = second',
        ),
    )
    yield Case(
        "weak",
        "referenced_chain",
        WEAK_OWNER.replace("seen[second] = third", "seen[second] = first").replace(
            "    del second", "    print(seen.get(second) is first)\n    del second"
        ),
    )


READER_OWNER = """from typing import Callable

class Meter:
    def __init__(self, name: str) -> None:
        self.name = name

    def poll(self) -> bytes:
        return b"ok"


"""

READER_NAME = """def describe(hook: Callable[[], bytes]) -> None:
    try:
        print(hook.__self__.name)
    except AttributeError as why:
        print(str(why))
    print(hook())


"""

READER_FILE = """with open("海.bin", "rb") as stream:
    describe(stream.readline)
"""


def reader_cases():
    bound = READER_OWNER + READER_NAME + 'describe(Meter("München").poll)\n'
    typed = bound.replace(
        "def describe(hook: Callable[[], bytes]) -> None:",
        "def describe(meter: Meter) -> None:\n    hook: Callable[[], bytes] = meter.poll",
    ).replace('").poll)', '"))')
    yield Case("reader", "erased_source", bound, "gap")
    yield Case(
        "reader", "erased_missing", bound.replace("self.name =", "self.label ="), "gap"
    )
    yield Case("reader", "exact_local", typed)
    yield Case(
        "reader", "exact_inferred", bound.replace("hook: Callable[[], bytes]", "hook")
    )
    yield Case(
        "reader",
        "renamed_local",
        typed.replace("self,", "device,")
        .replace("self)", "device)")
        .replace("self.name =", "device.name ="),
    )
    yield Case(
        "reader",
        "erased_relay",
        bound.replace(
            'describe(Meter("München").poll)',
            """def via(reader: Callable[[], bytes]) -> None:
    describe(reader)


via(Meter("München").poll)""",
        ),
        "gap",
    )
    yield Case(
        "reader",
        "live_owner",
        typed.replace("    try:", '    meter.name = "new"\n    try:')
        .replace("Meter", "Gauge")
        .replace("describe", "consume"),
    )
    yield Case(
        "reader",
        "local_property",
        typed.replace(
            "self.name = name",
            """self.label = name

    @property
    def name(self) -> str:
        print("lookup")
        return self.label""",
        ),
    )
    yield Case(
        "reader",
        "rebound_method",
        typed.replace("    try:", '    hook = Meter("next").poll\n    try:'),
    )
    yield Case(
        "reader",
        "alias_owner",
        typed.replace("    try:", "    clone = hook\n    try:").replace(
            "hook.__self__", "clone.__self__"
        ),
    )
    yield Case(
        "reader",
        "stored_or_plain",
        READER_OWNER
        + """def plain() -> bytes:
    return b"plain"


"""
        + READER_NAME
        + """describe(plain)
describe(Meter("seen").poll)
""",
        "gap",
    )
    yield Case(
        "reader",
        "plain_function",
        "from typing import Callable\n\n" + READER_NAME + """def free() -> bytes:
    return b"free"


describe(free)
""",
    )
    yield Case(
        "reader",
        "buffer_method",
        "from typing import Callable\nimport io\n\n"
        + READER_NAME
        + 'describe(io.BytesIO(b"head\\ntail").readline)\n',
    )
    inputs = {"海.bin": b"first\r\nsecond"}
    yield Case(
        "reader",
        "named_file",
        "from typing import Callable\n\n" + READER_NAME + READER_FILE,
        data=inputs,
    )
    yield Case(
        "reader",
        "independent_method",
        READER_OWNER
        + READER_NAME
        + """def unrelated(fetch: Callable[[], bytes]) -> None:
    print(fetch())


unrelated(Meter("other").poll)
"""
        + READER_FILE,
        data=inputs,
    )
    yield Case(
        "reader",
        "keyword_reader",
        READER_OWNER
        + READER_NAME
        + """def pipe(x: int, source: Callable[[], bytes], y: int) -> None:
    print(x, y)
    describe(source)


with open("海.bin", "rb") as stream:
    pipe(source=stream.readline, y=2, x=7)
""",
        data=inputs,
    )
    yield Case(
        "reader",
        "crossed_args",
        READER_OWNER
        + READER_NAME
        + """def swap(a: Callable[[], bytes], b: Callable[[], bytes]) -> None:
    print(a())
    describe(b)


with open("海.bin", "rb") as stream:
    swap(b=Meter("device").poll, a=stream.readline)
""",
        "gap",
        data=inputs,
    )

    # The frame stores arguments in formal order even when source order
    # is different. Only one of the two callbacks reaches the projection.
    generator = (
        "from typing import Iterator\n"
        + READER_OWNER
        + READER_NAME
        + """def relay(first: Callable[[], bytes], second: Callable[[], bytes]) -> Iterator[int]:
    for turn in range(2):
        print(first())
        describe(second)
        yield turn


with open("海.bin", "rb") as stream:
    for mark in relay(second=stream.readline, first=Meter("seen").poll):
        print(mark)
"""
    )
    yield Case("reader", "reader_frame", generator, data=inputs)
    yield Case(
        "reader",
        "crossed_frame",
        generator.replace(
            "second=stream.readline, first=", "first=stream.readline, second="
        ),
        "gap",
        data=inputs,
    )
    yield Case(
        "reader",
        "branch_owners",
        READER_OWNER + READER_NAME + """def choose(use_record: bool) -> None:
    with open("海.bin", "rb") as stream:
        if use_record:
            saved: Callable[[], bytes] = Meter("device").poll
        else:
            saved = stream.readline
        describe(saved)


choose(False)
choose(True)
""",
        "gap",
        data=inputs,
    )
    yield Case(
        "reader",
        "indirect_observer",
        READER_OWNER
        + READER_NAME
        + """def route(action: Callable[[Callable[[], bytes]], None]) -> None:
    action(Meter("routed").poll)


route(describe)
""",
        "gap",
    )


def filename_cases():
    observer = "from typing import Callable\n\n\n" + READER_NAME.replace(
        "print(hook.__self__.name)", "print(repr(hook.__self__.name))"
    )
    source = observer + """with open("data.bin", "rb") as stream:
    observe(stream.readline)
"""
    source = source.replace("describe", "observe")
    data = {"data.bin": b"abc\r\n"}
    yield Case("reader", "reader_text_path", source, data=data)
    yield Case(
        "reader",
        "reader_keyword_path",
        source.replace('open("data.bin", "rb")', 'open(mode="rb", file="data.bin")'),
        data=data,
    )
    yield Case(
        "reader",
        "reader_bytes_path",
        source.replace('open("data.bin"', 'open(b"data.bin"'),
        "gap",
        data=data,
    )
    yield Case(
        "reader",
        "reader_descriptor",
        source.replace('open("data.bin", "rb")', 'open(0, "rb", closefd=False)'),
        "gap",
    )
    yield Case(
        "reader",
        "reader_nontext_unobserved",
        source + """
with open(b"data.bin", "rb") as independent:
    callback = independent.readline
    print(callback())
""",
        data=data,
    )
    yield Case(
        "reader",
        "reader_raw",
        source.replace('open("data.bin", "rb")', 'open("data.bin", "rb", buffering=0)'),
        data=data,
    )
    forwarded = """def report(stream: BinaryIO) -> None:
    observe(stream.readline)


"""
    passed = "from typing import BinaryIO\n" + source.replace(
        "with open", forwarded + "with open"
    ).replace(
        "as stream:\n    observe(stream.readline)", "as stream:\n    report(stream)"
    )
    yield Case("reader", "reader_path_alias", passed, data=data)
    yield Case(
        "reader",
        "reader_bytes_alias",
        passed.replace('open("data.bin"', 'open(b"data.bin"'),
        "gap",
        data=data,
    )


def constructor_cases():
    twice = """class Batches:
    def __init__(self, chunks):
        self.rows = list(chunks)
        self.remainder = list(chunks)


report = Batches(i + 1 for i in [3, 4])
print(report.rows)
print(report.remainder)
"""
    stream = "i + 1 for i in [3, 4]"
    single = twice.replace(
        "self.remainder = list(chunks)", "self.remainder = list(self.rows)"
    )
    yield Case("tuple_generator", "ctor_single", single)
    yield Case(
        "tuple_generator",
        "ctor_rebound",
        twice.replace(
            "self.rows = list(chunks)",
            "chunks = list(chunks)\n        self.rows = chunks",
        ),
    )
    yield Case("tuple_generator", "ctor_renamed", single.replace("self", "this"))
    yield Case("tuple_generator", "ctor_reused", twice.replace("self", "this"), "gap")
    yield Case("tuple_generator", "ctor_repeatable", twice.replace(stream, "[1, 7]"))
    yield Case("tuple_generator", "ctor_twice", twice, "gap")
    yield Case(
        "tuple_generator",
        "ctor_iterable",
        "from typing import Iterable\n\n\n"
        + twice.replace("self, chunks", "self, chunks: Iterable[int]"),
        "gap",
    )
    yield Case(
        "tuple_generator",
        "ctor_keyword",
        twice.replace(stream, "chunks=(" + stream + ")"),
        "gap",
    )
    yield Case(
        "tuple_generator",
        "ctor_saved",
        twice.replace(
            "self.remainder = list(chunks)", "self.remainder = chunks"
        ).replace("print(report.remainder)", "print(list(report.remainder))"),
        "gap",
    )
    yield Case(
        "tuple_generator",
        "ctor_length",
        twice.split("report =")[0].replace(
            "self.remainder = list(chunks)", "self.remainder = len(chunks)"
        )
        + """try:
    report = Batches(i + 1 for i in [3, 4])
    print(report.remainder)
except TypeError as problem:
    print(str(problem))
""",
        "gap",
    )
    for source, suffix, expected in (
        (single, "single", "match"),
        (twice, "twice", "gap"),
    ):
        yield Case(
            "tuple_generator",
            "ctor_diff_" + suffix,
            "from difflib import ndiff\n\n\n"
            + source.replace(stream, 'ndiff(["A"], ["A", "B"])'),
            expected,
        )
    for source, suffix, expected in (
        (single, "single", "match"),
        (twice, "twice", "gap"),
    ):
        provider, consumer = source.split("report = ")
        yield Case(
            "tuple_generator",
            "ctor_cross_" + suffix,
            """from grouping import Batches


class Report(Batches):
    pass


report = """ + consumer.replace("Batches(", "Report("),
            expected,
            modules={"grouping.py": provider},
        )
    yield Case(
        "tuple_generator",
        "ctor_effect",
        single.replace("chunks):", "chunks, extra: int):").replace(
            "report = Batches(" + stream + ")",
            """def observe(n: int) -> int:
    print("observed", n)
    return n


report = Batches((observe(i) for i in [3, 4]), observe(7))""",
        ),
        "reject",
    )


def cases():
    yield Case(
        "import",
        "absent_reexport",
        """from worker import Worker

try:
    Worker().start()
except ModuleNotFoundError:
    print("unavailable")
""",
        "reachable",
        modules={
            "connector.py": """try:
    import missing_engine_q17
    error = None
except ModuleNotFoundError as exc:
    missing_engine_q17 = None
    error = exc.with_traceback(None)
""",
            "public.py": "from connector import error as startup_error\n",
            "worker.py": """from __future__ import annotations

from public import startup_error as problem
from typing import override


class Worker:
    def start(self) -> None:
        if problem is not None:
            print("observed")
            raise problem
        self.initialize(1)

    @override
    @staticmethod
    def initialize(data: missing_engine_q17.Payload) -> None:
        data.launch()
""",
        },
    )
    yield Case(
        "import",
        "absent_guard",
        """from provider import Engine, shadow

print(shadow("present"))
try:
    Engine().query()
except RuntimeError as exc:
    print(str(exc))
""",
        "reachable",
        modules={
            "provider.py": """from __future__ import annotations

try:
    import absent_driver_x02
except ModuleNotFoundError:
    absent_driver_x02 = None


def shadow(absent_driver_x02: str) -> str:
    if absent_driver_x02 is None:
        raise RuntimeError("bad guard")
    return absent_driver_x02.upper()


class Engine:
    def query(self) -> int:
        if absent_driver_x02 is None:
            print("checked")
            raise RuntimeError("missing")
        return self._run(absent_driver_x02.Handle())

    def _run(self, handle: absent_driver_x02.Handle) -> int:
        return handle.read()
"""
        },
    )

    yield from constructor_cases()
    yield from filename_cases()
    yield from reader_cases()
    yield from edge_cases()
    yield from adversarial_cases()
    yield from extra_cases()
    yield from shadow_cases()
    yield from name_cases()
    explicit = WRAP.replace(
        "import io", "import io\nfrom typing import BinaryIO"
    ).replace(
        "    def __del__",
        """    def __init__(self, stream: BinaryIO, encoding: str):
        super().__init__(stream, encoding)

    def __del__""",
    )
    yield from indirect_cases(explicit)
    yield Case("stream", "initialized_detach", explicit, "gap")
    yield Case(
        "stream",
        "visible_cleanup",
        explicit.replace(
            "self.detach()", "print('detaching')\n            self.detach()"
        ),
        "reject",
    )
    yield Case("weak", "closed_alias", WEAK_LOCAL, "gap")
    yield Case("weak", "value_chain", WEAK_OWNER)
    yield Case("regex", "escaped_edges", REGEX_ESCAPED)
    yield Case(
        "regex",
        "escaped_repr",
        REGEX_ESCAPED.replace("{re.escape(fragment)}", "{re.escape(fragment)!r}"),
        "reject",
    )
    yield Case(
        "regex",
        "escaped_padded",
        REGEX_ESCAPED.replace("{re.escape(fragment)}", "{re.escape(fragment):>5}"),
        "reject",
    )
    yield Case("tuple_generator", "captured_cell", CELL, "gap")
    yield Case("union", "inferred_stream", READ, "gap")
    yield Case(
        "union",
        "lying_stream",
        READ.replace(
            "return isinstance(handle.read(0), bytes)",
            "return not isinstance(handle.read(0), bytes)",
        ).replace(
            'inspect(io.StringIO("α"))\ninspect(io.BytesIO(b"z"))',
            """try:
    inspect(io.StringIO("α"))
except TypeError as error:
    print(str(error))""",
        ),
        "reject",
    )
    yield local("rebind_import", PROVIDER, consumer=LOCAL_SHADOW)
    yield Case("stream", "method_lookup", PROXY)
    yield Case(
        "stream",
        "renamed_lookup",
        PROXY.replace("__getattr__(self", "__getattr__(tank").replace(
            "getattr(self.acquire()", "getattr(tank.acquire()"
        ),
    )
    yield Case(
        "stream",
        "key_shadow",
        PROXY.replace("label", "getattr").replace(
            'read_twice(Reservoir(b"wxyz123"))',
            """try:
    read_twice(Reservoir(b"wxyz123"))
except TypeError as error:
    print(str(error))""",
        ),
        "reject",
    )
    yield Case("stream", "detach", WRAP, "gap")
    yield Case(
        "stream",
        "observable_finalizer",
        WRAP.replace("self.detach()", "print('detaching')\n            self.detach()"),
        "reject",
    )
    yield Case("union", "tuple_result", STREAM_TUPLE)
    yield Case(
        "union",
        "tuple_bad_guard",
        STREAM_TUPLE.replace(
            "if isinstance(stream, Shell):", "if not isinstance(stream, Shell):"
        ).replace(
            "consume(0)\nconsume(1)\nconsume(2)",
            """try:
    consume(1)
except AttributeError as error:
    print(str(error))""",
        ),
        "reject",
    )
    yield Case("callback", "nested", CALLBACK)
    yield Case(
        "callback",
        "late_cell",
        CALLBACK.replace("    return shift", "    add += 10\n    return shift"),
        "reject",
    )
    yield Case("tuple_generator", "named_rows", GENERATOR)
    yield Case(
        "tuple_generator",
        "early_exit",
        GENERATOR.replace("seen == 2", "i == 7").replace("i, prefix", "i + 2, prefix"),
    )
    yield Case("weak", "aliases", WEAK, "gap")
    yield Case(
        "weak",
        "strong_value",
        WEAK.replace("cache[other] = i", "cache[held] = i").replace(
            "entries[first] = 0", "entries[first] = 7"
        ),
        "gap",
    )
    yield Case("cycles", "external", TREE)
    yield Case(
        "cycles",
        "untraced_vertex",
        TREE.replace('    __slots__ = ("reading", "owner", "links", "by_id")\n', ""),
        "reject",
    )
    yield Case("initialization", "publication", PARTIAL)
    yield Case(
        "initialization",
        "early_access",
        PARTIAL.replace(
            "            row.flight = self",
            "            print(self.by_code)\n            row.flight = self",
        ).replace(
            "\nissue()\n",
            "\ntry:\n    issue()\nexcept AttributeError as error:\n    print(str(error))\n",
        ),
        "reject",
    )
    yield Case("regex", "word_boundary", REGEX)
    yield Case("regex", "literal_backslash", REGEX.replace('"β"', r'r"\\0"'))
    yield Case("paths", "recursive_names", PATHS, data=BASE_FILES)
    yield local("sibling", PROVIDER)
    yield local("relocated", PROVIDER.replace("3 * x", "x * -3"), package="delta9")
    yield local("effect", 'print("initialized")\n' + PROVIDER, expected="reject")
    yield local(
        "default_effect",
        """def load() -> int:
    print("default")
    return 3

def convert(x: int, factor: int = load()) -> int:
    return factor*x
""",
        expected="reject",
    )
    yield Case(
        "reachability",
        "dormant",
        """def dormant():
    return eval("4 + 7")


print("used")
""",
        "reachable",
    )
    yield Case(
        "reachability",
        "class_initializer",
        """class Dormant:
    print("initialized")


print("used")
""",
        "reject",
    )
    yield Case(
        "reachability",
        "observed_factory",
        """def create() -> int:
    print("called")
    return 9


def dormant(x: int = create()) -> int:
    return x


print("used")
""",
        "gap",
    )
    yield Case(
        "reachability",
        "identity_effect",
        """def watch(target):
    print("decorator")
    return target


@watch
def dormant() -> int:
    return 9


print("used")
""",
        "reject",
    )


def pieces(site, module, names):
    source = (site / (module.replace(".", "/") + ".py")).read_text()
    found = {}
    for stmt in ast.parse(source).body:
        if isinstance(stmt, ast.FunctionDef) and stmt.name in names:
            assert not stmt.decorator_list
            found[stmt.name] = ast.get_source_segment(source, stmt)
    assert set(found) == set(names)
    return "\n\n".join(found[name] for name in names) + "\n"


def heldout(site):
    # The installed package is the reference for both executions. Slices
    # retain exact function bodies and use the original standard imports.
    config = (site / "iniconfig/_parse.py").read_text()
    [marker] = [
        ast.get_source_segment(config, stmt)
        for stmt in ast.parse(config).body
        if isinstance(stmt, ast.Assign)
        and isinstance(stmt.targets[0], ast.Name)
        and stmt.targets[0].id == "COMMENTCHARS"
    ]
    for label, module, names, imports, driver in [
        (
            "first_n",
            "more_itertools.recipes",
            ["take"],
            "from itertools import islice\n",
            """def limit(n: int, xs: list[int]) -> None:
    print(take(n, xs))


limit(2, [9, 3, 7])
limit(4, [])
limit(0, [5, 8])
""",
        ),
        (
            "recipes",
            "more_itertools.recipes",
            ["take", "flatten", "prepend"],
            "from itertools import chain, islice\n",
            """def run(groups: list[list[int]], n: int) -> None:
    print(take(n, prepend(-1, flatten(groups))))


run([[4, 5], [], [6, 7]], 4)
run([], 3)
run([[8]], 0)
""",
        ),
        (
            "strip",
            "boltons.iterutils",
            ["lstrip_iter", "lstrip"],
            "",
            """print(lstrip([0, 0, 3, 0, 1], 0))
print(lstrip([0, 0], 0))
print(lstrip([4, 0, 3], 0))
""",
        ),
        (
            "abbreviate",
            "boltons.strutils",
            ["a10n"],
            "",
            """for label in ["", "λ", "界λ", "长い名前", "Straße", "accessibility"]:
    print(a10n(label))
""",
        ),
        (
            "comments",
            "iniconfig._parse",
            ["iscommentline"],
            marker + "\n",
            """for row in ["", "  ", "; hi", "#", "  # noqa", "É", "a=b", " ;z"]:
    print(iscommentline(row))
""",
        ),
    ]:
        original = f"from {module} import {', '.join(names)}\n" + driver
        yield Case(
            "holdout_package",
            label + "_package",
            original,
            "reachable" if label == "comments" else "gap",
        )
        yield Case(
            "holdout_body",
            label + "_body",
            imports + pieces(site, module, names) + "\n" + driver,
            "gap" if label in {"recipes", "strip"} else "match",
            reference=original,
        )
    yield Case(
        "holdout_package",
        "parse_ini",
        r"""from iniconfig._parse import parse_lines


def read(text: str) -> None:
    records = parse_lines("sample.ini", text.splitlines())
    for item in records:
        print(item.lineno, item.section, item.name, repr(item.value))


read("[alpha]\nkey=value\n  continued\n# annotation\n[β] ;tail\ngamma: λ\n")
read("foo=bar\n; ignored")
""",
        "reachable",
    )
