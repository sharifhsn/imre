"""Compare fixed-class programs with CPython and reject unsafe class shapes."""

import argparse
import ast
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tokenize

sys.path.insert(0, str(Path(__file__).resolve().parent))
from comprehensions import check_programs


FIXTURES = Path(__file__).resolve().parent / "fixtures" / "classes"
PROJECT = FIXTURES.parents[2]
CELL = """class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

"""


HOOK = """class Build:
    value: int
    def __init__(self) -> None:
        self.prepare()
    def prepare(self) -> None:
        self.value = 1
"""


SUBCLASS_LAYOUT = """class Base: pass
class A(Base):
    label: str
    def __init__(self) -> None: self.label = "only A"
class B(Base): pass
"""


FORMAT_INIT = '''class Formatted:
    def __init__(self):
        self.path = "{v}".format(v=1)
'''


INVALID_OBJECT_BASES = {
    "non_type_object": 'object = 7\nclass Child(object): pass\nprint("done")\n',
    "duplicate_object": 'class Child(object, object): pass\nprint("done")\n',
    "inconsistent_object_mro": 'class Base: pass\nclass Child(object, Base): pass\nprint("done")\n',
}


CONDITIONAL_INIT = """class Record:
    field: int
    def __init__(self, flag: bool) -> None:
        if flag:
            self.field = 1
        else:
            self.field = 2
"""


GENERIC_SIBLINGS = """import typing as t
T = t.TypeVar("T")
class Root(t.Generic[T]):
    def read(self) -> int:
        return 1
class Left(Root[T]):
    value: int
    def __init__(self, value: int) -> None:
        self.value = value
    def get(self) -> int:
        return super().read()
class Right(Root[int]):
    label = "right"
class Both(Left[int], Right): pass
print(Both(1).get())
"""


ERASED_GENERIC = """from typing import Any, Generic, TypeVar
T = TypeVar("T")
U = TypeVar("U")
class Box(Generic[T, U]):
    def read(self) -> int: return 1
def use(value: Box[Any, Any]) -> int:
    return value.read()
print(use(Box()))
"""


TYPED_FIELD = """from typing import TypeVar, Generic
T = TypeVar("T")
U = TypeVar("U")
class Cell(Generic[T]):
    value: T
    def __init__(self, value: T) -> None:
        self.value = value
print(Cell(1).value)
"""
TYPE_FIELD = """import sys
import typing as t

if t.TYPE_CHECKING:
    T = t.TypeVar("T")
elif sys.version_info >= (3, 13):
    T = t.TypeVar("T", default=str)
else:
    T = t.TypeVar("T")
U = t.TypeVar("U")
class Marker(t.Generic[T]):
    kind: type[T] | None
    def __init__(self, kind: type[T] | None = None) -> None:
        self.kind = kind
print(Marker(str).kind is str)
"""


OVERLOADED_METHOD = """from typing import overload
class Test:
    @overload
    @classmethod
    def read(cls, n: int) -> int: ...
    @overload
    @classmethod
    def read(cls, n: bool) -> int: ...
    @classmethod
    def read(cls, n: int) -> int: return n
print(Test.read(1))
"""


STATIC_FACTORY = """class Factory:
    result: int
    def __init__(self, initial: int) -> None:
        if initial:
            value = self.build(initial)
        else:
            value = 0
        self.result = value
    @staticmethod
    def build(n: int) -> int: return n
"""


LINK = """from __future__ import annotations
class Node:
    parent: Node | None
    def __init__(self, parent: Node | None = None) -> None:
        self.parent = parent
"""


TREE = """from __future__ import annotations
from typing import Sequence
class Node:
    def __init__(self, values: list[Node]) -> None:
        self.children: Sequence[Node] = [child for child in values]
node = Node([])
"""


SLOT_BASE = """class Base:
    __slots__ = ("count",)
    count: int
    def __init__(self, count: int) -> None:
        self.count = count
    def value(self) -> int:
        return self.count


class Child(Base):
    __slots__ = ("name",)
    name: str
    def __init__(self, name: str) -> None:
        super().__init__(1)
        self.name = name


print(Child("one").value())
"""


EXPLICIT_INIT = SLOT_BASE.replace("super()", "super(Child, self)")


CLASS_FACTORY = """class Item:
    def __init__(self, n: int) -> None:
        if n > 0:
            assert n != 5, "five"
            n = self.convert(n)
        self.n: int = n

    @classmethod
    def convert(cls, n: int) -> int:
        return n + 1
"""


SLOT_DATA = """from dataclasses import dataclass
@dataclass()
class Entry(object):
    __slots__ = ("label",)
    label: str
"""


SIBLINGS = """class Base:
    value: int
    def __init__(self, n: int) -> None: self.value = n
class Left(Base):
    def only(self) -> int: return self.value
class Right(Base): pass
class Other:
    value: int
    def __init__(self, n: int) -> None: self.value = n
"""


PATH_BOUND = (FIXTURES / "path_bound.py").read_text()
SLOT_LISTS = (FIXTURES / "slot_lists.py").read_text()
ROW_HINTS = (FIXTURES / "row_hints.py").read_text()
NOMINAL_BOUND = (FIXTURES / "nominal_bound.py").read_text()
AUTO_ENUM = "from enum import Enum, auto\nclass Stage(Enum):\n    "


MEMBERSHIP = """class Box:
    def __contains__(self, item: int) -> bool:
        return True


print(1 in Box())
"""
CUSTOM_HASH = """from dataclasses import dataclass
@dataclass
class Box:
    value: int
    def __hash__(self) -> int:
        return self.value


print(hash(Box(3)))
"""

ENUM_DEFAULT = """\
from enum import Enum
from typing import Any
class Marker(Enum):
    X = object()
    Y = object()
"""


ALLOCATION_GUARD = """\
class Tree:
    kind: int
    def __new__(cls, *args, **kwargs):
        assert cls is not Tree, "abstract"
        return object.__new__(cls)
"""


GUARD_EQ = """\
from typing import Any
class Base:
    def __eq__(self, other: Any) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return True
"""


COPY_RECEIVER = """\
from copy import deepcopy
from typing import Any, TypeVar
T = TypeVar("T", bound="Item")
class Item:
    def __deepcopy__(self: T, memo: Any) -> T:
        return self
"""


DISPLAY_FIELDS = """\
from __future__ import annotations
from typing import TypedDict
class Display(TypedDict, total=False):
    name: str
    styles: tuple[str, ...]
"""


READ_ONLY = """\
from collections.abc import Mapping
def test(data: Mapping[str, int]) -> None:
"""


def sequence_forward(body: str, target: str = "Sequence[str]", default: bool = False) -> str:
    value = " = ()" if default else ""
    argument = "" if default else '["x"]'
    return f"""\
from collections.abc import Sequence
class Base:
    count: int
    def __init__(self, items: {target}) -> None:
        self.count = len(items)
class Child(Base):
    def __init__(self, names: Sequence[str]{value}) -> None:
        {body}
Child({argument})
"""


FREE_METHOD = """\
from typing import TypeVar
T = TypeVar("T")
class C:
    def value(self, item: T) -> T:
        return item
print(C().value(1))
"""


SCALAR_KEYS = """\
from collections.abc import Mapping
def read(data: Mapping[object, str]) -> None:
    print(len(data))
"""


BUFFER_PROXY = """import io
from typing import Any, BinaryIO, cast

class Proxy:
    def __init__(self, data: BinaryIO) -> None:
        self.data = data
    def __getattr__(self, name: str) -> Any:
        return getattr(self.data, name)
    METHOD

class Wrapper(io.TextIOWrapper):
    def __init__(self, file: BinaryIO) -> None:
        self.alias = file = cast(BinaryIO, Proxy(file))
        super().__init__(file)

print(Wrapper(io.BytesIO()).read(1))
"""


CYCLE = (FIXTURES / "cycle_strong.py").read_text()
CYCLE_LIST = (FIXTURES / "cycle_children.py").read_text()
CYCLE_HEADER = CYCLE.split("def child_only")[0] + "print(Link(2).value)\n"


PUBLISHED = (FIXTURES / "published_partial.py").read_text().split("def partial")[0]
PUBLISHED += "print(len(Parent([Child('x')]).children))\n"


LATE_FIELD = """class Model:
    label: int

    def __init__(self, label: int) -> None:
        self.label = label


class Counter(Model):
    hits: int


counter = Counter(5)
"""


INT_ENUM_DISPLAY = (FIXTURES / "integer_enum_display.py").read_text().split("\n\n\nprint(")[0]
INT_ENUM_REPR = INT_ENUM_DISPLAY + "\n\n\nprint(repr(Phase.mark), str(Phase.mark), bool(Phase.mark))\n"
INT_ENUM_RANGE = """import enum


class Phase(enum.IntEnum):
    first = {value}


print(Phase.first.value)
"""


def incomplete_load(body: str, *, override: bool = False) -> str:
    reader = (FIXTURES / "init_unpack_normal.py").read_text().split("\n\n\nread =")[0]
    signature = "    def load(self) -> None:\n"
    if override:
        prefix = reader + "\n\n\nclass Child(Reader):\n"
    else:
        prefix = reader.split(signature)[0]
    entry = """


try:
    read = Reader([(-1, "ignore"), (10, "alpha"), (11, "beta")])
    print(read.code, read.label, len(read.queue))
except (AttributeError, NameError, ValueError, IndexError, TypeError) as exc:
    print(type(exc).__name__, str(exc))
"""
    if override:
        entry = entry.replace("read = Reader(", "read = Child(")
    return prefix + signature + "        " + body.replace("\n", "\n        ") + entry


TUPLE_HOOK = (FIXTURES / "tuple_layout_hook.py").read_text()
TUPLE_DIRECT = (FIXTURES / "tuple_layout_simple.py").read_text()


CALL_GRAPH = (FIXTURES / "init_calls_ordinary.py").read_text()
CALL_OVERRIDE = (FIXTURES / "init_calls_override_ok.py").read_text()


ABSENT_INT = (FIXTURES / "absent_short.py").read_text()
ABSENT_STORE = ABSENT_INT.replace("first.payload = 0", "first.payload = 3")


FRESH_RECORD = (FIXTURES / "fresh_record_own.py").read_text()
FRESH_DEFAULT = FRESH_RECORD.split('a = Cursor("a")')[0]
FRESH_CHILD = FRESH_RECORD.replace(
    "@dataclass", "class Holder(Frame):\n    pass\n\n\n@dataclass",
).replace("current: Frame", "current: Holder")


DISABLED_HASH = (FIXTURES / "disabled_hash_base.py").read_text()
HASH_CLASS = DISABLED_HASH.split("a = Node(11)")[0]
HASH_IDENTITY = (FIXTURES / "disabled_hash_identity.py").read_text().split("a = Node(11)")[0]
CATCH_HASH = "except TypeError as exc:\n    print(str(exc))\n"


MATCH_RECORD = (FIXTURES / "class_match_tree_guard.py").read_text()
MATCH_OBJECT = (FIXTURES / "class_match_boxed_root.py").read_text()


POSITIONAL_RECORD = (FIXTURES / "match_args_order.py").read_text().replace(
    '("priority", "label")', '("label", "priority")',
)
POSITIONAL_NAMES = '__match_args__ = ("label", "priority")'
POSITIONAL_ERROR = POSITIONAL_RECORD.split("p = Parcel")[0] + """try:
    match Parcel(3, "a"):
        case Parcel(x, y):
            print(x, y)
        case _:
            print("miss")
except TypeError as exc:
    print(str(exc))
"""


EXTEND_SOURCE = (FIXTURES / "extend_hint_base.py").read_text()
EXTEND_LINE = "out.extend(reversed(incoming))"
EXTEND_WRONG_ARM = EXTEND_SOURCE.replace(
    "out = []", "empty = None\n    out = empty if empty is None else []",
).replace("print(combine())", "try:\n    print(combine())\nexcept AttributeError as exc:\n    print(str(exc))")
EXTEND_MIXED = EXTEND_SOURCE.replace("line += item.text", "line += str(isinstance(item, Unit))")


ABSTRACT_PROPERTY = (FIXTURES / "abc_setter_base.py").read_text()
SETTER_NAME = "    @active.setter\n"
SETTER_BODY = '"""Assign."""'
SETTER_STUB = SETTER_NAME + "    def active(self, value: bool) -> None:\n        " + SETTER_BODY + "\n\n"


ABC_OVERLOAD = (FIXTURES / "abc_overload_typed_base.py").read_text()
CHILD_OVERLOAD = (FIXTURES / "abc_overload_legal_inherited.py").read_text()
OVERLOAD_MARKER = """def mark(f):
    print("evaluated")
    return f


"""
OVERLOAD_META = """class Meta(abc.ABCMeta):
    @classmethod
    def __prepare__(cls, name, bases):
        print("ordered", name)
        return {}


class Formatter(metaclass=Meta):"""


STATE_CLASS = (FIXTURES / "state_define.py").read_text().removesuffix('print("created")\n')
STATE_OBJECT = STATE_CLASS + 'x = Sample("λ", 4)\nprint(x.name, x.size)\n'
STATE_COPY = "import copy\n\n\n" + STATE_CLASS + 'x = Sample("λ", 4)\ny = copy.copy(x)\nprint(y.__getstate__())\n'
STATE_REDUCER = STATE_OBJECT.replace(
    "\n\n\nx =", "\n\n    def __reduce__(self):\n        return Sample, self.__getstate__()\n\n\nx =",
)

SLOT_PREFIX = (FIXTURES / "prefix_plain.py").read_text()
SLOT_PREFIX_ABC = (FIXTURES / "prefix_abc.py").read_text()
SLOT_PREFIX_EMPTY = '''class Parcel:
    __slots__ = ()

    def __init__(self, label: str, size: int):
        self.label = label
        self.size = size


try:
    x = Parcel("empty", 3)
    print("made", x.label, x.size)
except AttributeError as exc:
    print(str(exc))
'''


def invalid_slot_prefix(base: str, slots: str) -> str:
    declaration = base.partition('x = Parcel("λ"')[0].replace('("label", "size")', slots)
    return declaration + "try:\n" + SLOT_PREFIX_EMPTY.partition("try:\n")[2]


FINAL_MAPPING = (FIXTURES / "finalclass_plain.py").read_text()

CACHE_FIELD = """class Item:
    def __init__(self, value: str | None):
        self.value = value

    def cached(self, alias: Item, fallback: str | None) -> str:
        if self.value is None:
            self.value = "ready"
        return self.value


print(Item(None).cached(Item(None), None))
"""

GUARDED_PROPERTY = (FIXTURES / "guarded_property_append.py").read_text()

REJECTED = {
    "mutating_property": GUARDED_PROPERTY.replace(
        'return self._name', 'old = self._name\n        self._name = None\n        return old'
    ),
    "mutating_override": GUARDED_PROPERTY.replace("self.name = name", "self._name = name").replace(
        "class Inherited(Profile):\n    pass",
        """class Inherited(Profile):
    @property
    def name(self) -> str | None:
        old = self._name
        self._name = None
        return old

    @name.setter
    def name(self, value: str | None) -> None:
        self._name = value""",
    ),
    "intervening_setter": GUARDED_PROPERTY.replace(
        'if self.name:', 'if self.name:\n            self.name = None'
    ),
    "second_operand_after_call": GUARDED_PROPERTY.replace(
        'items.append(self.name)', 'items.insert(clear(self), self.name)'
    ).replace('def run(name:', 'def clear(profile: Profile) -> int:\n    profile.name = None\n    return 0\n\n\ndef run(name:'),
    "absent_nullable_fill": CACHE_FIELD.replace('self.value = "ready"', 'self.value = fallback'),
    "absent_other_owner": CACHE_FIELD.replace('self.value = "ready"', 'alias.value = "ready"'),
    "absent_intervening_store": CACHE_FIELD.replace(
        'return self.value', 'alias.value = None\n        return self.value'
    ),
    "listid_base_equal": '''class Shape:
    def __init__(self, name: str) -> None:
        self.name = name

    def __eq__(self, other: object) -> bool:
        print("compare")
        return True



class Tile(Shape):
    pass


class Line(Shape):
    pass


def includes(needle: Tile | None, rows: list[Shape]) -> bool:
    return needle in rows


a = Tile("one")
b = Line("one")
c = Tile("one")
print(includes(a, [a, b]), includes(c, [b, a]), includes(None, [a]))
print(includes(a, []), includes(a, [b, b, a]), includes(c, [a, b, c]))
''',
    "listid_right_decline": '''class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    def __eq__(self, other: object) -> bool:
        print("compare")
        return NotImplemented



def includes(needle: Tile | None, rows: list[Shape]) -> bool:
    return needle in rows


a = Tile("one")
b = Line("one")
c = Tile("one")
print(includes(a, [a, b]), includes(c, [b, a]), includes(None, [a]))
print(includes(a, []), includes(a, [b, b, a]), includes(c, [a, b, c]))
''',
    "listid_custom_needle": '''class Sprite:
    def __init__(self, x: int) -> None:
        self.x = x

    def __eq__(self, other: object) -> bool:
        print("needle")
        return True


class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


def includes(needle: Sprite, rows: list[Shape]) -> bool:
    return needle in rows


print(includes(Sprite(9), [Tile("x")]))
''',
    "listid_comparison_error": '''class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    def __eq__(self, other: object) -> bool:
        raise ValueError("eq")


def includes(needle: Tile | None, rows: list[Shape]) -> bool:
    return needle in rows


a = Tile("one")
b = Line("one")
c = Tile("one")
try:
    print(includes(c, [b, a]))
except ValueError:
    print("caught")
''',
    "listid_data_mutable": '''from dataclasses import dataclass


@dataclass
class Result:
    name: str


def includes(item: Result, others: list[Result]) -> bool:
    return item in others


item = Result("ok")
print(includes(item,[Result("ok")]), includes(item,[item]), includes(item, []))
''',
    "metaread_redirect": '''class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


    @property
    def __class__(self) -> type:
        return str


x = Shape("m")
print(x.__class__.__name__, type(x).__name__)
''',
    "metaread_spoof": '''class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


    __class__ = str


x = Shape("m")
print(x.__class__.__name__, type(x).__name__)
''',
    "metaread_override": '''class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Row(Shape):
    @property
    def __class__(self) -> type:
        return Shape


class Column(Shape):
    pass


x = Row("row")
print(x.__class__.__name__, type(x).__name__)
''',
    "metaread_change": '''class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Row(Shape):
    pass


class Column(Shape):
    pass


x = Row("a")
x.__class__ = Column
print(x.__class__.__name__)
''',
    "lineage_hook": '''import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = ("tag",)

    def __init_subclass__(cls) -> None:
        print('observe')

    @abc.abstractmethod
    def show(self, n: int | str, tail: str | None = None) -> str:
        ...


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Format) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
''',
    "lineage_effect": '''import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = ("tag",)

    @abc.abstractmethod
    def show(self, n: int | str, tail: str | None = None) -> str:
        ...


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = print("execute")) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Format) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
''',
    "lineage_registry": '''import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = ("tag",)

    @abc.abstractmethod
    def show(self, n: int | str, tail: str | None = None) -> str:
        ...


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Format) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
print(len(typing.get_overloads(Card.show)))
''',
    "lineage_body": '''import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = ("tag",)

    @abc.abstractmethod
    def show(self, n: int | str, tail: str | None = None) -> str:
        ...


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        return 'other'

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Format) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
''',
    "lineage_assign": '''import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = tuple(["tag"])

    @abc.abstractmethod
    def show(self, n: int | str, tail: str | None = None) -> str:
        ...


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Format) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
''',
    "lineage_factory": '''import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = tuple()
    __match_args__ = ("tag",)

    @abc.abstractmethod
    def show(self, n: int | str, tail: str | None = None) -> str:
        ...


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Format) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
''',
    "lineage_ancestor": '''import abc
import typing


class Marker(abc.ABCMeta):
    def __new__(cls, name, bases, ns):
        print("decl", name)
        return super().__new__(cls, name, bases, ns)


class Format(metaclass=Marker):
    __slots__ = ()
    __match_args__ = ("tag",)

    @abc.abstractmethod
    def show(self, n: int | str, tail: str | None = None) -> str:
        ...


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Format) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
''',
    "ancestor_free_registry": '''import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = ("tag",)

    def active(self) -> bool:
        return True


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Card) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
print(len(typing.get_overloads(Card.show)))
''',
    "ancestor_free_body": '''import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = ("tag",)

    def active(self) -> bool:
        return True


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        return 'other'

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Card) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
''',
    "pairkey_bad_type": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> int:
        return self.n == other.n


print(Flag.__name__)
''',
    "pairkey_bad_ret": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> str:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


print(Flag.__name__)
''',
    "pairkey_bad_kwargs": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self, n: int = 0) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


print(Flag.__name__)
''',
    "pairkey_bad_extra": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object, extra: bool = True) -> bool:
        return self.n == other.n


print(Flag.__name__)
''',
    "pairkey_bad_static": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    @staticmethod
    def __hash__() -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


print(Flag.__name__)
''',
    "pairkey_bad_hashonly": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def value(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


print(Flag.__name__)
''',
    "guardkey_root_explicit": '''class Flag:
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n == other.n


class Icon(Flag):
    pass


print(Flag.__eq__(Icon(2), Flag(2)) is NotImplemented)
''',
    "guardkey_abc_direct": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n == other.n


class Icon(Flag):
    pass


print(Flag(2).__eq__(Icon(2)) is NotImplemented)
''',
    "guardkey_abc_asym": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n == other.n


class Icon(Flag):
    def __eq__(self, other: object) -> bool:
        print('second')
        return True


def compare(a: Flag, b: Flag) -> None:
    print(a == b, a != b, b == a, b != a)


compare(Flag(3), Flag(3))
compare(Flag(3), Icon(3))
compare(Icon(5), Flag(3))
compare(Icon(5), Icon(5))
''',
    "guardkey_partial": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n == other.n


class Ticket(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return False
        return self.n + 1 == other.n


def compare(a: Kind, b: Kind) -> None:
    print(a == b, a != b, b == a, b != a)
    print(hash(a), hash(b))


compare(Flag(-1), Flag(-1))
compare(Flag(4), Ticket(4))
compare(Ticket(4), Flag(5))
compare(Ticket(4), Ticket(5))
''',
    "guardkey_shadow": '''NotImplemented = True
from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n == other.n


class Ticket(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n + 1 == other.n


def compare(a: Kind, b: Kind) -> None:
    print(a == b, a != b, b == a, b != a)
    print(hash(a), hash(b))


compare(Flag(-1), Flag(-1))
compare(Flag(4), Ticket(4))
compare(Ticket(4), Flag(5))
compare(Ticket(4), Ticket(5))
''',
    "guardkey_ordered": '''from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n == other.n


class Ticket(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n + 1 == other.n


def compare(a: Kind, b: Kind) -> None:
    print(a == b == a)
    print(hash(a), hash(b))


compare(Flag(-1), Flag(-1))
compare(Flag(4), Ticket(4))
compare(Ticket(4), Flag(5))
compare(Ticket(4), Ticket(5))
''',
    "stopkey_explicit_upper": '''class Flag:
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


class Icon(Flag):
    def __eq__(self, other: object) -> bool:
        return True

    __hash__ = Flag.__hash__


def read(item: Flag) -> None:
    try:
        print(hash(item))
    except TypeError as exc:
        print(str(exc))


read(Flag(-1))
read(Icon(13))
read(Flag(7))
''',
    "stopkey_unbound": '''class Flag:
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


class Icon(Flag):
    def __eq__(self, other: object) -> bool:
        return True


print(Flag.__hash__(Icon(7)))
''',
    "stopkey_called": '''class Flag:
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


class Icon(Flag):
    def __eq__(self, other: object) -> bool:
        return True


try:
    print(Icon(12).__hash__())
except TypeError as e:
    print(str(e))
''',
    "rpl_star": '''import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


a = Meter(3, "s")
b = copy.replace(*(a,), step=6)
print(a.value, a.label, b.value, b.label, a is b)
''',
    "rpl_bound": '''import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


a = Meter(3, "s")
transform = a.__replace__
b = transform( step=5, tag="X")
print(a.value, a.label, b.value, b.label, a is b)
''',
    "rpl_named": '''import copy
from typing import NamedTuple


class Pair(NamedTuple):
    x: int
    y: int


a = Pair(1, 2)
print(copy.replace(a, x=6).x)
''',
    "rpl_dc_plain": '''import copy
from dataclasses import dataclass


@dataclass
class Block:
    n: int
    label: str


a = Block(1, "x")
b = copy.replace(a, n=2)
print(a.n, b.n, b.label)
''',
    "rpl_wrong": '''import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


a = Meter(3, "bad")
try:
    result = copy.replace(a, absent=9)
    print(result.value)
except TypeError as err:
    print(str(err))
''',
    "rpl_absent": '''import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label



a = Meter(3, "bad")
try:
    result = copy.replace(a)
    print(result.value)
except TypeError as err:
    print(str(err))
''',
    "rpl_static": '''import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    @staticmethod
    def __replace__(self: "Meter", *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


a = Meter(3, "s")
b = copy.replace(a, step=5, tag="X")
print(a.value, a.label, b.value, b.label, a is b)
''',
    "rpl_cls": '''import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    @classmethod
    def __replace__(cls, self: "Meter", *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


a = Meter(3, "s")
b = copy.replace(a, step=5, tag="X")
print(a.value, a.label, b.value, b.label, a is b)
''',
    "docshadow_try_slots": '''class Archive:
    """Owner key"""
    __slots__ = ("n",)
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
try:
    a.__doc__ = "manual"
except AttributeError as e:
    print("write", str(e))
try:
    del a.__doc__
except AttributeError as e:
    print("delete", str(e))
print(Archive.__doc__, a.__doc__)
''',
    "docshadow_poly_open": '''class Archive:
    """Tiny"""
    __slots__ = ()


class Parcel(Archive):
    """Open"""


def change(record: Archive, value: str | None) -> None:
    print("before", record.__doc__)
    try:
        record.__doc__ = value
        print("set", record.__doc__)
        del record.__doc__
    except AttributeError as e:
        print("error", str(e))
    print("end", record.__doc__)


a = Archive()
b = Parcel()
change(a, "parent")
change(b, "child")
change(b, None)
print(a.__doc__, b.__doc__, Archive.__doc__, Parcel.__doc__)
''',
    "docshadow_int": '''class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
a.__doc__ = 1
print(a.n, a.__doc__, Archive.__doc__)
''',
    "docshadow_attr": '''class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
print(hasattr(a, "__doc__"), getattr(a, "__doc__", "missing"))
print(a.n, a.__doc__, Archive.__doc__)
''',
    "docshadow_dc": '''from dataclasses import dataclass


@dataclass
class Archive:
    n: int = 1


a = Archive()
print(a.__doc__, Archive.__doc__)
''',
    "docshadow_dynamic": '''class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
setattr(a, "__doc__", "assigned")
print(a.n, a.__doc__, Archive.__doc__)
''',
    "docshadow_twofields": '''class Archive:
    """Owner key"""
    note = "original"
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
a.note = "hidden"
a.__doc__ = "x"
print(a.__doc__, a.note)
del a.note
print(a.__doc__, a.note)
del a.__doc__
print(a.__doc__, a.note)
''',
    "docshadow_init": '''class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n
        self.__doc__ = "init"


a = Archive()
print(a.__doc__, Archive.__doc__)
del a.__doc__
print(a.__doc__)
''',
    "finalclass_table_value": (FIXTURES / "finalclass_table.py").read_text().replace(
        "(START, 42): END,", "(START, 42): 'end',"
    ),
    "finalclass_table_key": (FIXTURES / "finalclass_table.py").read_text().replace(
        "(START, 42): END,", "(START, '42'): END,"
    ),
    "finalclass_intkey": FINAL_MAPPING.replace(": Final =", ": Final[dict[int, str]] ="),
    "finalclass_mismatch": FINAL_MAPPING.replace(": Final =", ": Final[dict[str, int]] ="),
    "finalclass_shadow": FINAL_MAPPING.replace("from typing import Final", "Final = 1"),
    "finalclass_shadow_local": FINAL_MAPPING.replace("class Glossary:", "class Glossary:\n    Final = 15"),
    "finalclass_hidden": FINAL_MAPPING.replace("aliases: Final =", "aliases: 'Final' ="),
    "finalclass_shadowwrite": FINAL_MAPPING.replace(
        'print(a.spell("use")', 'a.aliases = {"use": "private"}\nprint(a.spell("use")',
    ),
    "finalclass_typed_bad": (FIXTURES / "finalclass_typed_int.py").read_text().replace("= 83", "= '3'"),
    "prefix_root": SLOT_PREFIX_EMPTY,
    "prefix_rootmeta": "import abc\n\n\n" + SLOT_PREFIX_EMPTY.replace(
        "class Parcel:", "class Parcel(metaclass=abc.ABCMeta):",
    ),
    "prefix_rootabc": "import abc\n\n\n" + SLOT_PREFIX_EMPTY.replace("class Parcel:", "class Parcel(abc.ABC):"),
    "prefix_child_error": invalid_slot_prefix(SLOT_PREFIX_ABC, "()"),
    "prefix_missing": invalid_slot_prefix(SLOT_PREFIX, '("label",)'),
    "prefix_one": invalid_slot_prefix(SLOT_PREFIX_ABC, '("label",)'),
    "prefix_fieldless": invalid_slot_prefix(SLOT_PREFIX_ABC, '("size",)'),
    "prefix_duplicate": SLOT_PREFIX.replace('("label", "size")', '("size", "label", "size")'),
    "prefix_list": SLOT_PREFIX.replace('("label", "size")', '["label", "size"]'),
    "prefix_weak": SLOT_PREFIX.replace('("label", "size")', '("__weakref__", "label", "size")'),
    "slotref_unsupported": (FIXTURES / "slotref_empty.py").read_text().replace("= ()", '= ("__weakref__",)'),
    "slotattr_empty": (FIXTURES / "slotattr_direct_empty.py").read_text().replace("  # ty: ignore[missing-slot]", ""),
    "state_copy": STATE_COPY,
    "state_deepcopy": STATE_COPY.replace("copy.copy(x)", "copy.deepcopy(x)"),
    "state_copy_effect": STATE_COPY.replace(
        "        return (self.name, self.size)",
        '        print("saving")\n        return (self.name, self.size + 4)',
    ),
    "state_copy_child": "import copy\n\n\n" + STATE_CLASS + (
        'class Record(Sample):\n    pass\n\n\nx = Record("λ", 4)\nprint(copy.copy(x).__getstate__())\n'
    ),
    "state_reduce": STATE_REDUCER,
    "state_reduce_ex": STATE_REDUCER.replace("__reduce__(self)", "__reduce_ex__(self, protocol)"),
    "state_effect_default": STATE_OBJECT.replace("__getstate__(self)", '__getstate__(self, other=print("default"))'),
    "state_set_default": STATE_OBJECT.replace("state: tuple[str, int]", 'state: tuple[str, int] = ("old", 2)'),
    "state_set_wrong": STATE_OBJECT.replace("state: tuple[str, int]", "state: tuple[str, int], extra: int"),
    "state_async": STATE_OBJECT.replace("def __getstate__", "async def __getstate__"),
    "state_generator": STATE_OBJECT.replace("return (self.name", "yield (self.name"),
    "state_pickle": "import pickle\n\n\n" + STATE_CLASS + 'x = Sample("λ", 4)\nprint(len(pickle.dumps(x)) > 5)\n',
    "abc_overload_typed_effect": ABC_OVERLOAD.replace("None = ...", "None = print(105)", 1),
    "abc_overload_typed_registry": ABC_OVERLOAD + "\nprint(len(typing.get_overloads(Formatter.describe)))\n",
    "abc_overload_typed_registry_alias": ABC_OVERLOAD.replace(
        "import typing", "import typing\nfrom typing import get_overloads as read",
    ) + "\nprint(len(read(Formatter.describe)))\n",
    "abc_overload_typed_static": ABC_OVERLOAD.replace(
        "    @typing.overload\n", "    @typing.overload\n    @staticmethod\n", 1,
    ),
    "abc_overload_typed_body": ABC_OVERLOAD.replace("        ...\n", '        print("effect")\n', 1),
    "abc_overload_typed_shadow": ABC_OVERLOAD.replace(
        "class Formatter(", OVERLOAD_MARKER + "class Formatter(",
    ).replace("@typing.overload", "@mark"),
    "abc_overload_typed_meta": ABC_OVERLOAD.replace("class Formatter(metaclass=abc.ABCMeta):", OVERLOAD_META),
    "abc_overload_legal_gap": CHILD_OVERLOAD.replace(
        "...\n\n    def describe(self, n: int | str",
        "...\n\n    flag = 8\n\n    def describe(self, n: int | str",
    ),
    "abc_overload_legal_registry": CHILD_OVERLOAD + "\nprint(len(typing.get_overloads(Compact.describe)))\n",
    "abc_overload_legal_effect": CHILD_OVERLOAD.replace(
        'self.prefix = prefix\n\n    @typing.overload\n    def describe(self, n: int, default: None = ...)',
        'self.prefix = prefix\n\n    @typing.overload\n    def describe(self, n: int, default: None = print(19))',
    ),
    "abc_setter_side": ABSTRACT_PROPERTY.replace(SETTER_BODY, 'print("setter in base")'),
    "abc_setter_wrong": ABSTRACT_PROPERTY.replace(", value: bool", "", 1),
    "abc_setter_default": ABSTRACT_PROPERTY.replace("value: bool", "value: bool = True", 1),
    "abc_setter_extra": ABSTRACT_PROPERTY.replace(SETTER_STUB, SETTER_STUB * 2, 1),
    "abc_setter_bad_decorator": ABSTRACT_PROPERTY.replace("@active.setter", "@active.getter", 1),
    "abc_setter_plain": ABSTRACT_PROPERTY.replace("(metaclass=abc.ABCMeta)", ""),
    "abc_setter_stub": ABSTRACT_PROPERTY.replace(SETTER_BODY, "raise NotImplementedError"),
    "abc_setter_keyword": ABSTRACT_PROPERTY.replace("value: bool", "*, value: bool", 1),
    "abc_setter_abstract_setter": ABSTRACT_PROPERTY.replace("    @abc.abstractmethod\n", "").replace(
        SETTER_NAME, SETTER_NAME + "    @abc.abstractmethod\n", 1,
    ),
    "abc_setter_a_sync": ABSTRACT_PROPERTY.replace(
        SETTER_NAME + "    def", SETTER_NAME + "    async def", 1,
    ),
    "extend_hint_wrong": EXTEND_WRONG_ARM,
    "extend_hint_index": EXTEND_SOURCE.replace('"ζ"', '"s"').replace(
        "reversed(incoming)", "reversed(incoming[1:])",
    ),
    "extend_hint_heterogeneous": EXTEND_MIXED.replace('[Unit("x"), Unit("ζ")]', '(Unit("z"), 15)'),
    "extend_hint_mixed": EXTEND_MIXED.replace(EXTEND_LINE, EXTEND_LINE + "\n    out.extend([9])"),
    "extend_hint_invalid": EXTEND_SOURCE.replace(
        EXTEND_LINE,
        'try:\n        out.extend(reversed(incoming, unexpected=True))\n    except TypeError:\n        return "bad"',
    ),
    "extend_hint_dynamic": EXTEND_SOURCE.replace("reversed(incoming)", "reversed(*([incoming]))"),
    "match_args_empty_pos": POSITIONAL_ERROR.replace(POSITIONAL_NAMES, "__match_args__ = ()"),
    "match_args_repeat": POSITIONAL_ERROR.replace(
        POSITIONAL_NAMES, '__match_args__ = ("label", "label")',
    ),
    "match_args_duplicate": POSITIONAL_ERROR.replace("Parcel(x, y)", "Parcel(x, label=y)"),
    "match_args_missing": POSITIONAL_RECORD.replace(
        POSITIONAL_NAMES, '__match_args__ = ("label", "unknown")',
    ),
    "match_args_too_long": POSITIONAL_ERROR.replace("Parcel(x, y)", "Parcel(x, y, z)"),
    "match_args_annotated": POSITIONAL_RECORD.replace(
        "__match_args__ =", "__match_args__: tuple[str, str] =",
    ),
    "match_args_invalid": POSITIONAL_ERROR.replace(POSITIONAL_NAMES, '__match_args__ = ("label", 1)'),
    "match_args_list": POSITIONAL_ERROR.replace(
        POSITIONAL_NAMES, '__match_args__ = ["label", "priority"]',
    ),
    "match_args_absent": POSITIONAL_ERROR.replace(POSITIONAL_NAMES, ""),
    "match_args_alias": POSITIONAL_RECORD.replace(
        POSITIONAL_NAMES, 'names = ("label", "priority")\n    __match_args__ = names',
    ),
    "match_args_computed": POSITIONAL_RECORD.replace(
        POSITIONAL_NAMES, 'names = ("label",)\n    __match_args__ = names + ("priority",)',
    ),
    "match_args_class_write": POSITIONAL_RECORD.replace(
        "p = Parcel", 'Parcel.__match_args__ = ("priority", "label")\np = Parcel',
    ),
    "match_args_instance_write": POSITIONAL_RECORD.replace(
        "match p:", 'p.__match_args__ = ("priority", "label")\nmatch p:',
    ),
    "match_args_deletion": POSITIONAL_ERROR.replace("try:", "del Parcel.__match_args__\ntry:"),
    "match_args_private": POSITIONAL_RECORD.replace(
        POSITIONAL_NAMES, '__match_args__ = ("__label", "priority")',
    ),
    "class_match_tree_union": MATCH_RECORD.replace(
        "node: Leaf", "node: Oak | Elm",
    ).replace("render(a), ", ""),
    "class_match_layout_unknown": MATCH_RECORD.replace(
        "Oak(n=n, word=label)", "Oak(extra=n, word=label)",
    ),
    "class_match_layout_bogus": MATCH_RECORD.replace(
        "class Oak(Leaf):\n    pass",
        "class Oak(Leaf):\n    @property\n    def extra(self) -> int:\n        return self.n * 2",
    ).replace("Oak(n=n, word=label)", "Oak(extra=n, word=label)"),
    "class_match_layout_notclass": MATCH_RECORD.replace(
        "    match node:", "    F = Oak\n    match node:",
    ).replace("case Oak(", "case F("),
    "class_match_boxed_negative": MATCH_OBJECT.replace("count=n):", "count=n, tag=tag):"),
    "class_match_boxed_many": MATCH_OBJECT.replace(
        "def inspect", "class Special(Packet):\n    __slots__ = ()\n\n\ndef inspect",
    ).replace("inspect(value),", 'inspect(value), inspect(Special("ok")),'),
    "disabled_hash_raise": HASH_CLASS + "try:\n    print(Node(5).__hash__())\n" + CATCH_HASH,
    "disabled_hash_getattr": HASH_CLASS[:-1]
    + 'print(hasattr(Node(1), "__hash__"), getattr(Node(2), "__hash__") is None)\n',
    "disabled_hash_dict": HASH_IDENTITY
    + "try:\n    key = Node(8)\n    m = {key: 1}\n    print(len(m))\n" + CATCH_HASH,
    "disabled_hash_set": HASH_CLASS + "try:\n    key = Node(8)\n    print(len({key}))\n" + CATCH_HASH,
    "disabled_hash_weak": "import weakref\n" + HASH_IDENTITY
    + "\na = Node(1)\ntry:\n    d = weakref.WeakKeyDictionary()\n    d[a] = 2\n    print(len(d))\n"
    + CATCH_HASH,
    "disabled_hash_number": DISABLED_HASH.replace("Any = None", "Any = 77"),
    "disabled_hash_enabled": DISABLED_HASH.replace(
        "__hash__: Any = None", "__hash__ = lambda self: self.key",
    ),
    "disabled_hash_override": HASH_CLASS
    + "class Child(Node):\n    def __hash__(self) -> int:\n        return 42\n\n\nprint(hash(Child(3)))\n",
    "disabled_hash_duplicate": DISABLED_HASH.replace(
        "Any = None", "Any = None\n    __hash__ = 3",
    ),
    "disabled_hash_inert": DISABLED_HASH.replace("Any = None", "list[int] = None"),
    "disabled_hash_annotation": DISABLED_HASH.replace("Any = None", "Any"),
    "disabled_hash_bad_method": DISABLED_HASH.replace(
        "__hash__: Any = None", "def __hash__(self) -> int:\n        return 77",
    ),
    "disabled_hash_wrong_kw": HASH_CLASS[:-1] + "try:\n    print(hash(obj=Node(3)))\n" + CATCH_HASH,
    "disabled_hash_missing": HASH_CLASS[:-1] + "try:\n    print(hash())\n" + CATCH_HASH,
    "disabled_hash_assign_attr": HASH_IDENTITY[:-1]
    + "a = Node(3)\na.__hash__ = 19\nprint(a.__hash__)\ntry:\n    print(hash(a))\n"
    + CATCH_HASH,
    "fresh_record_shadow": FRESH_RECORD.replace('b = Cursor', 'a.current.clean = 16\nb = Cursor'),
    "fresh_record_effect": FRESH_RECORD.replace(
        "        self.mode = Frame.clean", '        print("created")\n        self.mode = Frame.clean',
    ),
    "fresh_record_signature": FRESH_RECORD.replace(
        "__init__(self)", "__init__(self, mode: int = 4)",
    ).replace("self.mode = Frame.clean", "self.mode = mode"),
    "fresh_record_alias": FRESH_RECORD.replace(
        "self.mode = Frame.clean", "state = self\n        state.mode = Frame.clean",
    ),
    "fresh_record_capture": FRESH_RECORD.replace(
        "self.stack: list[int]", "self.owner = self\n        self.stack: list[int]",
    ),
    "fresh_record_mutable": FRESH_RECORD.replace(
        "class Frame:", "shared: list[int] = []\n\n\nclass Frame:",
    ).replace("self.stack: list[int] = []", "self.stack: list[int] = shared"),
    "fresh_record_call": FRESH_RECORD.replace("self.mode = Frame.clean", 'self.mode = int("12")'),
    "fresh_record_inherited": FRESH_CHILD.replace("default_factory=Frame", "default_factory=Holder"),
    "fresh_record_different": FRESH_CHILD,
    "fresh_record_method": FRESH_RECORD.replace(
        "self.mode = Frame.clean", "self.mode = self.reset()",
    ).replace(
        "    def start(self)", "    def reset(self) -> int:\n        return 1\n\n    def start(self)",
    ),
    "fresh_record_required": FRESH_DEFAULT.replace("__init__(self)", "__init__(self, tag: str)")
    + 'try:\n    a = Cursor("a")\nexcept TypeError as exc:\n    print(str(exc))\n',
    "fresh_record_raises": FRESH_DEFAULT.replace(
        "self.mode = Frame.clean", 'raise ValueError("stop")\n        self.mode = Frame.clean',
    ) + 'try:\n    a = Cursor("a")\nexcept ValueError as exc:\n    print(str(exc))\n',
    "absent_branch": ABSENT_INT.replace(
        "        self.tag = n",
        "        self.tag = n\n        if n < 1:\n            self.payload = n",
    ).replace("first.payload = 0", "first.payload = 44"),
    "absent_loop": ABSENT_INT.replace(
        "        self.tag = n",
        "        self.tag = n\n        for v in range(n):\n            self.payload = v",
    ).replace("first.payload = 0", "first.payload = 44"),
    "absent_alias_store": ABSENT_STORE.replace(
        "        self.tag = n",
        "        self.tag = n\n\n    def load(self):\n        alias = self\n        alias.payload = self.tag",
    ),
    "absent_later": ABSENT_STORE.replace(
        "        self.tag = n",
        "        self.tag = n\n\n    def load(self):\n        self.payload = self.tag",
    ),
    "absent_other": ABSENT_STORE.replace(
        "        self.tag = n",
        "        self.tag = n\n\n    def load(self, other):\n        other.payload = self.tag",
    ),
    "absent_mismatch": ABSENT_INT.replace("first.payload = 0", 'first.payload = "string"'),
    "absent_slots": ABSENT_STORE.replace(
        "class Record:", 'class Record:\n    __slots__ = ("tag", "payload")',
    ),
    "absent_private": ABSENT_STORE.replace("payload", "__payload"),
    "absent_no_list": (FIXTURES / "absent_zero.py").read_text().replace(
        "payload: int", "payload: list[int]",
    ).replace("first.payload = 0", "first.payload = [8]"),
    "absent_inherited": ABSENT_INT.replace(
        "first = Record(8)", "class Child(Record):\n    pass\n\n\nfirst = Child(8)",
    ).replace("first.payload = 0", "first.payload = 9"),
    "absent_aug_wrong_type": (FIXTURES / "absent_aug.py").read_text().replace(
        "first.payload += 6", 'first.payload += "six"',
    ),
    "absent_stream_delete": (FIXTURES / "absent_stream_text.py").read_text()
    + 'del first.payload\nprint(hasattr(first, "payload"))\n',
    "init_calls_read": CALL_GRAPH.replace(
        "        return n, str(n)",
        "        return self.code, str(n)",
    ),
    "init_calls_alias": CALL_GRAPH.replace(
        "        return n, str(n)",
        "        again = self\n        return again.count, str(n)",
    ),
    "init_calls_bound": CALL_GRAPH.replace(
        "        return self.pair(self.count)",
        "        operation = self.pair\n        return operation(self.count)",
    ),
    "init_calls_nest_capture": CALL_GRAPH.replace(
        "        return n, str(n)",
        "        def read() -> int:\n            return self.count\n        return read(), \"value\"",
    ),
    "init_calls_drop": CALL_GRAPH.replace(
        "    def pair(self, n: int) -> tuple[int, str]:",
        "    def pair(self, n: int) -> tuple[int, str]:\n        del self.count",
    ),
    "init_calls_early_store": CALL_GRAPH.replace(
        "        return n, str(n)",
        "        self.code = n\n        return self.code, \"value\"",
    ),
    "init_calls_reenter": CALL_GRAPH.replace(
        "    def pair(self, n: int) -> tuple[int, str]:",
        "    def pair(self, n: int) -> tuple[int, str]:\n        if n > 1:\n            self.__init__(1)",
    ),
    "init_calls_next_arg": CALL_GRAPH.replace(
        "        return self.pair(self.count)",
        "        return self.pair(self.code)",
    ),
    "init_calls_rec_read": CALL_GRAPH.replace(
        "        return n, str(n)",
        "        if n > 0:\n            return self.pair(n - 1)\n        return self.code, \"fail\"",
    ),
    "init_calls_override_missing": CALL_OVERRIDE.replace(
        "        return other.count + 3, \"derived\"",
        "        return other.code + 3, \"derived\"",
    ),
    "init_calls_override_alias": CALL_OVERRIDE.replace(
        "        return other.count + 3, \"derived\"",
        "        obj = other\n        return obj.count, \"hidden\"",
    ),
    "init_calls_override_early": CALL_OVERRIDE.replace(
        "        return other.count + 3, \"derived\"",
        "        other.label = \"partial\"\n        return n, other.label",
    ),
    "init_calls_override_desc": CALL_OVERRIDE.replace(
        "        return other.count + 3, \"derived\"",
        "        return other.other(n)\n    \n    def other(other, n: int) -> tuple[int, str]:\n        return other.code, str(n)",
    ),
    "init_calls_override_shadow": CALL_OVERRIDE.replace(
        "    def pair(other, n: int) -> tuple[int, str]:\n        return other.count + 3, \"derived\"",
        "    @staticmethod\n    def pair(n: int) -> tuple[int, str]:\n        return n, \"static\"",
    ),
    "init_calls_override_property": CALL_OVERRIDE.replace(
        "    def pair(other, n: int) -> tuple[int, str]:\n        return other.count + 3, \"derived\"",
        "    @property\n    def pair(other):\n        return 10",
    ),
    "tuple_layout_hook_generator": TUPLE_HOOK.replace(
        "        this.key, this.msg = here", "        this.key, this.msg = here\n        yield this.msg"
    ),
    "tuple_layout_hook_alias": TUPLE_HOOK.replace(
        "    def step(this) -> None:", "    def step(this) -> None:\n        saved = this"
    ),
    "tuple_layout_hook_read": TUPLE_HOOK.replace(
        "    def step(this) -> None:", "    def step(this) -> None:\n        n = this.key"
    ),
    "tuple_layout_hook_danger": TUPLE_HOOK.replace(
        "        here = this.queue.pop(0)\n        this.key, this.msg = here", "        this.__class__, this.msg = 1, 'x'"
    ),
    "tuple_layout_hook_name": TUPLE_HOOK.replace(
        "        here = this.queue.pop(0)\n        this.key, this.msg = here", "        this.step, this.msg = this.queue.pop()"
    ),
    "tuple_layout_hook_branch": TUPLE_HOOK.replace(
        "        agent.step()", "        if samples:\n            agent.step()"
    ),
    "tuple_layout_hook_slot": TUPLE_HOOK.replace(
        "    queue: list[tuple[int, str]]", "    queue: list[tuple[int, str]]\n    __slots__ = ('queue',)"
    ),
    "tuple_layout_hook_property": TUPLE_HOOK.replace(
        "        this.key, this.msg = here", "        this.key, this.msg = here\n\n    @property\n    def key(this) -> int:\n        return 77"
    ),
    "tuple_layout_conditional": TUPLE_DIRECT.replace(
        "        agent.key, agent.msg = samples.pop(0)", "        if len(samples) > 1:\n            agent.key, agent.msg = samples[0]"
    ),
    "tuple_layout_loop": TUPLE_DIRECT.replace(
        "        agent.key, agent.msg = samples.pop(0)", "        for agent.key, agent.msg in samples:\n            break"
    ),
    "tuple_layout_typed_mismatch": TUPLE_DIRECT.replace(
        "    queue: list[tuple[int, str]]", "    queue: list[tuple[int, str]]\n    msg: int"
    ),
    "tuple_layout_uninitialized": TUPLE_DIRECT.replace(
        "        agent.key, agent.msg = samples.pop(0)", "        agent.key, agent.msg = agent.key, \"x\""
    ),
    "tuple_layout_rebind": TUPLE_DIRECT.replace(
        "        agent.key, agent.msg = samples.pop(0)", "        agent.key, agent = 1, \"x\""
    ),
    "tuple_layout_ref": TUPLE_DIRECT.replace("samples.pop(0)", "7, agent").replace("state.msg,", "state.msg is state,"),
    "incomplete_load_read": incomplete_load('saved = self.label\npair = (4, "constant")\nself.code, self.label = pair'),
    "incomplete_load_local_alias": incomplete_load('alias = self\npair = alias.queue[0]\nself.code, self.label = pair'),
    "incomplete_load_read_loop": incomplete_load('pair = self.queue[0]\nwhile self.code < 0:\n    break\nself.code, self.label = pair'),
    "incomplete_load_rebind": incomplete_load('self = self.queue[0]\npair = (4, "constant")\nself.code, self.label = pair'),
    "incomplete_load_loop_sub": incomplete_load('pair = self.queue[0]\nfor self.label in ["change"]:\n    pair = (8, "ok")\nself.code, self.label = pair'),
    "incomplete_load_first": incomplete_load('pair = (4, "constant")\nself.code, self.label = pair\nyield self.label'),
    "incomplete_load_dup": incomplete_load('self.code, self.code = 10, 11\nself.label = "yes"'),
    "incomplete_load_override_read": incomplete_load('n = self.code\npair = (4, "constant")\nself.code, self.label = pair', override=True),
    "incomplete_load_override_miss": incomplete_load('self.label = "changed"', override=True),
    "incomplete_load_override_yield": incomplete_load('pair = (4, "constant")\nself.code, self.label = pair\nyield "later"', override=True),
    "incomplete_load_starred": incomplete_load('self.code, *self.label = (1, "a")'),
    "integer_enum_wrong_class": INT_ENUM_REPR.replace("Phase.{this.name}", "Phase2.{this.name}"),
    "integer_enum_conversion": INT_ENUM_REPR.replace("{this.name}", "{this.name.upper()}"),
    "integer_enum_spec": INT_ENUM_REPR.replace("{this.name}", "{this.name:>30}"),
    "integer_enum_effect": INT_ENUM_REPR.replace("return", 'print("side")\n        return'),
    "integer_enum_negative": INT_ENUM_RANGE.format(value="-1"),
    "integer_enum_overflow": INT_ENUM_RANGE.format(value="65536"),
    "integer_enum_auto": INT_ENUM_RANGE.format(value="65535\n    other = enum.auto()"),
    "publish_err_late_type": LATE_FIELD + 'counter.hits = "free"\nprint(counter.hits)\n',
    "publish_err_late_container": LATE_FIELD.replace("hits: int", "hits: list[int]")
    + 'print(hasattr(counter, "hits"))\ncounter.hits = [3]\nprint(counter.hits[0])\n',
    "publish_err_late_property": LATE_FIELD.replace(
        "\n\nclass Counter", "\n    @property\n    def hits(self) -> int:\n        return 100\n\n\nclass Counter"
    )
    + 'print(counter.hits)\n',
    "publish_err_unassigned": PUBLISHED.replace("        self.reset()", "        pass"),
    "publish_err_rebind": PUBLISHED.replace("for child in", "for self in"),
    "publish_err_other": PUBLISHED.replace("child.parent = self", "child.value = self"),
    "publish_err_missing": PUBLISHED.replace("for child in self.children:", "for child in self.prev:"),
    "publish_err_early": PUBLISHED.replace("child.parent is None", "self.prev is None"),
    "publish_err_required": PUBLISHED.replace(
        "prev: dict[int, Child | None] | None", "prev: int", 1
    ).replace("self.prev: dict[int, Child | None] | None = None", "self.prev = 1"),
    "publish_err_derived": PUBLISHED
    + "\nclass Derived(Parent):\n    __slots__ = ()\n\nprint(len(Derived([]).children))\n",
    "cycle_err_nested": CYCLE_LIST.split("def linked")[0].replace(
        "children: list[Node]", "children: list[list[Node]]"
    ) + "print(Node('x').value)\n",
    "cycle_err_mixed": CYCLE_HEADER.replace("other: Link | None", "other: tuple[Link] | None"),
    "cycle_err_unslotted": CYCLE_HEADER.replace('    __slots__ = ("value", "parent", "other")', ""),
    "cycle_err_badlink": CYCLE.replace("saved.parent = saved", "saved.parent = 1"),
    "cycle_err_early": CYCLE_HEADER.replace("self.parent = None", "self.parent = self"),
    "cycle_err_append": CYCLE_LIST.replace("children.append(child)", "children.append(1)", 1),
    "scalar_update_text_bytes": "class Record:\n    text: str\n    data: bytes\n    def __init__(self) -> None:\n        self.text = \"\"\n        self.data = b\"\"\nv = Record()\nv.text += b\"abc\"\n",
    "scalar_update_bytes_text": "class Record:\n    text: str\n    data: bytes\n    def __init__(self) -> None:\n        self.text = \"\"\n        self.data = b\"\"\nv = Record()\nv.data += \"abc\"\n",
    "scalar_update_subtract": "class Record:\n    text: str\n    data: bytes\n    def __init__(self) -> None:\n        self.text = \"\"\n        self.data = b\"\"\nv = Record()\nv.text -= \"abc\"\n",
    "scalar_update_multiply": "class Record:\n    text: str\n    data: bytes\n    def __init__(self) -> None:\n        self.text = \"\"\n        self.data = b\"\"\nv = Record()\nv.data *= 3\n",
    "buffer_proxy_write": BUFFER_PROXY.replace(
        "METHOD", "def write(self, data: bytes) -> int: return 1"
    ),
    "buffer_proxy_keywords": BUFFER_PROXY.replace(
        "METHOD", 'def read1(self, *, size: int) -> bytes: return b""'
    ),
    "buffer_proxy_result": BUFFER_PROXY.replace(
        "METHOD", "def read1(self, size: int) -> int: return 1"
    ),
    "buffer_proxy_query": BUFFER_PROXY.replace(
        "METHOD", "def readable(self) -> int: return 1"
    ),
    "buffer_proxy_static": BUFFER_PROXY.replace(
        "METHOD", '@staticmethod\n    def read1(size: int) -> bytes: return b""'
    ),
    "selector_wrong_forwarded_class": """from typing import Any


class Mode:
    def __init__(self, key: int) -> None:
        self.key = key


def classify(*, tag: type[Any] | Mode | None) -> bool:
    return tag is int or tag is None


def forward(x: Any) -> bool:
    return classify(tag=x)


print(forward(3))
""",
    "selector_callback_not_class": """from typing import Any, Callable


class Handler:
    label: str
    action: Callable[[Any], Any]

    def __init__(self, action: Callable[[Any], Any]) -> None:
        self.label = action.__name__
        self.action = action


def make(cls: type[Any]) -> Handler:
    return Handler(cls)


original = make(int)


def passthrough(value: Any, second: Any) -> Any:
    return value


print(Handler(passthrough).label)
""",
    "selector_unsafe_invocation": """from typing import Any, Callable


class Handler:
    label: str
    action: Callable[[Any], Any]

    def __init__(self, action: Callable[[Any], Any]) -> None:
        self.label = action.__name__
        self.action = action


def make(cls: type[Any]) -> Handler:
    return Handler(cls)


class Pair:
    def __init__(self, first: int, second: int) -> None:
        self.first = first
        self.second = second


print(make(Pair).action(3))
""",
    "selector_no_runtime_alias": """from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from typing_extensions import Self as Expected


print(Expected)
""",
    "selector_wrong_class_item": """from typing import Any, Sequence


class Item:
    def __init__(self, name: str) -> None:
        self.name = name


class Read:
    def __init__(self, values: Sequence[type[Any] | Item]) -> None:
        self.size = len(values)
        try:
            print(values[self.size] is int)
        except IndexError as error:
            print(str(error))


print(Read((1, 2)).size)
""",
    "selector_type_only_mismatch": """from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from typing_extensions import Self as ReturnType


class Frame:
    def __init__(self, value: int) -> None:
        self.value = value

    def increment(self) -> ReturnType:
        self.value += 1
        return self.value


f = Frame(3)
print(f.increment() is f)
print(f.value)
""",
    "selector_required_argument": """from typing import Any


class Mode:
    def __init__(self, key: int) -> None:
        self.key = key


def classify(*, tag: type[Any] | Mode | None) -> bool:
    return tag is int or tag is None


def forward(x: Any) -> bool:
    return classify(tag=3)


print(forward(None), forward(int), forward(Mode(4)), forward(str))
""",
    "selector_ambiguous_receivers": """from typing import Any


class Mode:
    def __init__(self, key: int) -> None:
        self.key = key


def classify(*, tag: type[Any] | Mode | None) -> bool:
    return tag is int or tag is None


def other(tag: int) -> int:
    return tag + 1


def forward(x: Any) -> bool:
    return classify(tag=other(x))


print(forward(3))
""",
    "selector_mutable_sequence": """from typing import Any, Sequence


class Item:
    def __init__(self, name: str) -> None:
        self.name = name


class Read:
    def __init__(self, values: Sequence[type[Any] | Item]) -> None:
        result = values.append(int)


Read((int,))
""",
    "constructor_builtin_runtime_rebind": """class Holder:
    parse = int


Holder.parse = float
print(Holder.parse("0.5"))
""",
    "constructor_builtin_instance_rebind": """class Holder:
    parse = int


item = Holder()
item.parse = float
print(item.parse("0.5"))
""",
    "constructor_builtin_wrong_result": """class Whole:
    parse = float

    def convert(self, value: str) -> int:
        return self.parse(value)


class Real:
    parse = float

    def convert(self, value: str) -> float:
        return self.parse(value)


print(Whole.parse is int, Real.parse is float, Whole().parse is int)
print(Whole().convert(" 42 "), Real().convert("-3.25"))
print(Whole.parse("101", 2), Real.parse("5e3"))
for s in ["1", "wrong", "3"]:
    try:
        print(Whole().convert(s))
    except ValueError as error:
        print(str(error))
""",
    "constructor_builtin_shadow": """class Holder:
    int = 4
    parse = int


print(Holder.parse("123"))
""",
    "constructor_builtin_number": """class Holder:
    parse = float


print(Holder.parse("1", 2))
""",
    "constructor_builtin_uninitialized": """def use() -> int:
    return Holder.parse("1")


print(use())


class Holder:
    parse = int
""",
    "read_mapping_box_list": SCALAR_KEYS + "read({[1]: \"invalid\"})\n",
    "read_mapping_box_unknown": SCALAR_KEYS + "def other(key: object) -> None:\n    read({key: \"unknown\"})\nother(\"text\")\n",
    "read_mapping_box_float": SCALAR_KEYS + "read({1.0: \"float\"})\n",
    "read_mapping_box_unpack": SCALAR_KEYS + "read({**{\"x\":\"y\"}})\n",
    "read_mapping_box_unsound_get": SCALAR_KEYS + "def other(key: object, data: Mapping[object, str]) -> None:\n    print(data.get(key))\nother(\"x\", {})\n",
    "read_mapping_box_unsound_item": SCALAR_KEYS + "def other(key: object, data: Mapping[object, str]) -> None:\n    print(data[key])\nother(1, {})\n",
    "read_mapping_box_unsound_in": SCALAR_KEYS + "def other(key: object, data: Mapping[object, str]) -> None:\n    print(key in data)\nother(1, {})\n",
    "read_mapping_box_comprehension": SCALAR_KEYS + "def other(keys: list[object]) -> None:\n    read({k:\"test\" for k in keys})\nother([2])\n",
    "read_mapping_box_invariant": SCALAR_KEYS + "d: dict[str, str] = {\"key\": \"v\"}\nread(d)\n",
    "read_mapping_box_unsafe_get": SCALAR_KEYS + "def other(data: Mapping[object, str]) -> None:\n    print(data.get([1]))\nother({})\n",
    "read_mapping_box_object_write": SCALAR_KEYS + "def other(data: Mapping[object, str]) -> None:\n    data[True] = \"wrong\"\nother({})\n",
    "read_mapping_box_incompatible": SCALAR_KEYS + "def other(data: Mapping[bytes, str]) -> None:\n    print(data[\"x\"])\nother({})\n",
    "read_mapping_box_wrong_enum": SCALAR_KEYS + "from enum import Enum\nclass A(Enum):\n    X=\"a\"\nclass B(Enum):\n    X=\"a\"\ndef other(data: Mapping[A, str]) -> None:\n    print(data[B.X])\nother({A.X:\"A\"})\n",
    "free_method_bad_return": FREE_METHOD.replace("return item", "return 'not an int'"),
    "free_method_missing_return": FREE_METHOD.replace("return item", "pass"),
    "free_method_variable_name": FREE_METHOD.replace('TypeVar("T")', 'TypeVar("U")'),
    "free_method_wrong_variable": FREE_METHOD.replace("class C:", 'U = TypeVar("U")\nclass C:').replace("-> T:", "-> U:"),
    "free_method_late_binding": FREE_METHOD.replace('T = TypeVar("T")\n', '') + 'T = TypeVar("T")\n',
    "free_method_shadow": FREE_METHOD.replace("class C:", "class C:\n    T = 4"),
    "free_method_bound": FREE_METHOD.replace('TypeVar("T")', 'TypeVar("T", bound=str)'),
    "free_method_variance": FREE_METHOD.replace('TypeVar("T")', 'TypeVar("T", covariant=True)'),
    "free_method_default": FREE_METHOD.replace("item: T", "item: T = None").replace(".value(1)", ".value()"),
    "free_method_joint": FREE_METHOD.replace("item: T", "item: T, other: T").replace(".value(1)", '.value(1, "bad")'),
    "free_method_unproved_layout": FREE_METHOD + 'print(C().value("different"))\n',
    "free_method_rebound": FREE_METHOD + "T = str\n",
    "sequence_forward_escape": sequence_forward("alias = names\n        super().__init__(alias)"),
    "sequence_forward_write": sequence_forward("names.append(\"x\")\n        super().__init__(names)"),
    "sequence_forward_stored": sequence_forward("names[0] = \"x\"\n        super().__init__(names)"),
    "sequence_forward_spread": sequence_forward("super().__init__(*names)"),
    "sequence_forward_shadow": sequence_forward("super = print\n        super().__init__(names)"),
    "sequence_forward_key": sequence_forward("super().__init__(bad=names)"),
    "sequence_forward_kwspread": sequence_forward("super().__init__(**{\"items\": names})"),
    "sequence_forward_default": sequence_forward("super().__init__(names)", default=True),
    "sequence_forward_mutable": sequence_forward("super().__init__(names)", "list[str]"),
    "sequence_forward_wrong": sequence_forward("super().__init__(names)", "Sequence[int]"),
    "sequence_forward_duplicate": sequence_forward("super().__init__(names, items=names)"),
    "sequence_forward_capture": sequence_forward("def add() -> None:\n            names.append(\"z\")\n        super().__init__(names)"),
    "read_mapping_store": READ_ONLY + "    data[\"x\"] = 9\ntest({\"x\": 1})\n",
    "read_mapping_delete": READ_ONLY + "    del data[\"x\"]\ntest({\"x\": 1})\n",
    "read_mapping_update": READ_ONLY + "    data.update({\"x\": 1})\ntest({\"x\": 1})\n",
    "read_mapping_clear": READ_ONLY + "    data.clear()\ntest({\"x\": 1})\n",
    "read_mapping_pop": READ_ONLY + "    data.pop(\"x\")\ntest({\"x\": 1})\n",
    "read_mapping_default": READ_ONLY + "    data.setdefault(\"x\", 3)\ntest({\"x\": 1})\n",
    "read_mapping_unbound": READ_ONLY + "    dict.update(data, {\"x\": 3})\ntest({\"x\": 1})\n",
    "read_mapping_alias": READ_ONLY + "    alias = data\n    alias[\"x\"] = 3\ntest({\"x\": 1})\n",
    "read_mapping_unsafe_dict": READ_ONLY + "    alias: dict[str, int] = data\ntest({\"x\": 1})\n",
    "read_mapping_default_type": READ_ONLY + "    print(data.get(\"x\", \"bad\"))\ntest({\"x\": 1})\n",
    "read_mapping_equal": READ_ONLY + "    print(data == data)\ntest({\"x\": 1})\n",
    "read_mapping_wrong_key": READ_ONLY + "    print(data[3])\ntest({\"x\": 1})\n",
    "read_mapping_missing_argument": READ_ONLY + "    print(data.get())\ntest({\"x\": 1})\n",
    "read_mapping_keywords": READ_ONLY + "    print(data.get(\"x\", default=1))\ntest({\"x\": 1})\n",
    "read_mapping_bad_value": READ_ONLY + "    print(data[\"x\"])\ntest({\"x\": \"wrong\"})\n",
    "read_mapping_bad_key": READ_ONLY + "    print(data[\"x\"])\ntest({1: 1})\n",
    "read_mapping_bad_typed": READ_ONLY + "    print(data[\"x\"])\nd: dict[str, str] = {\"x\":\"s\"}\ntest(d)\n",
    "read_mapping_erased": READ_ONLY + "    print(data[\"x\"])\ndef use(data: Mapping[str, object]) -> None:\n    test(data)\nuse({\"x\": \"bad\"})\n",
    "read_mapping_mapping_key": READ_ONLY + "    print(data[\"x\"])\ndef call(d: Mapping[list[int], int]) -> None:\n    print(d[[1]])\ncall({})\n",
    "typed_fields_unknown": DISPLAY_FIELDS + "data: Display = {}\ndata[\"style\"] = \"not declared\"\n",
    "typed_fields_wrong": DISPLAY_FIELDS + "data: Display = {}\ndata[\"styles\"] = \"wrong\"\n",
    "typed_fields_wrong_literal": DISPLAY_FIELDS + "data: Display = {\"styles\": \"wrong\"}\n",
    "typed_fields_unknown_literal": DISPLAY_FIELDS + "data: Display = {\"unknown\": \"wrong\"}\n",
    "typed_fields_dynamic": DISPLAY_FIELDS + "def change(data: Display, key: str) -> None:\n    data[key] = \"x\"\nchange({}, \"styles\")\n",
    "typed_fields_read": DISPLAY_FIELDS + "data: Display = {}\nprint(data[\"other\"])\n",
    "typed_fields_alias": DISPLAY_FIELDS + "data: Display = {}\nalias = data\nalias[\"name\"] = (\"bad\",)\n",
    "typed_fields_update": DISPLAY_FIELDS + "data: Display = {}\ndata.update({\"styles\": \"wrong\"})\n",
    "typed_fields_unbound_default": DISPLAY_FIELDS + "data: Display = {}\ndict.setdefault(data, \"styles\", \"bad\")\n",
    "typed_fields_setdefault": DISPLAY_FIELDS + "data: Display = {}\ndata.setdefault(\"name\", (\"bad\",))\n",
    "typed_fields_mapping_alias": DISPLAY_FIELDS + "def change(data: dict[str, str]) -> None:\n    data[\"styles\"] = \"wrong\"\nx: Display = {}\nchange(x)\n",
    "typed_fields_aug": DISPLAY_FIELDS + "data: Display = {\"name\":\"a\"}\ndata[\"name\"] += \"bad\"\n",
    "typed_fields_unpack": DISPLAY_FIELDS + "data: Display = {}\ndata[\"styles\"], other = (\"wrong\", 3)\n",
    "typed_fields_comprehension": DISPLAY_FIELDS + "data: Display = {k: \"x\" for k in [\"styles\"]}\n",
    "typed_fields_missing": DISPLAY_FIELDS + "class Required(TypedDict):\n    name: str\ndata: Required = {}\n",
    "typed_fields_class_call": DISPLAY_FIELDS + "print(Display(name=\"a\"))\n",
    "typed_fields_base_call": DISPLAY_FIELDS + "print(TypedDict(\"Row\", {\"x\": str}))\n",
    "typed_fields_as_value": DISPLAY_FIELDS + "print(Display)\n",
    "typed_fields_mutable": DISPLAY_FIELDS + "class Other(TypedDict):\n    values: list[int]\nd: Other = {\"values\": [1]}\n",
    "typed_fields_wrong_total": DISPLAY_FIELDS + "class Other(TypedDict, total=1):\n    x: int\nd: Other = {}\n",
    "typed_fields_body": DISPLAY_FIELDS + "class Other(TypedDict):\n    print(\"side effect\")\nd: Other = {}\n",
    "typed_fields_expansion": DISPLAY_FIELDS + "data: Display = {**{\"styles\": \"bad\"}}\n",
    "class_eq_super": GUARD_EQ + "class Child(Base):\n    def original(self, other: Base) -> bool:\n        return super().__eq__(other)\nprint(Child().original(Base()))\n",
    "class_eq_shadow_slot": GUARD_EQ + "class Child(Base):\n    __class__ = Base\nprint(Child() == Base())\n",
    "copy_memo_read": COPY_RECEIVER.replace("return self", "print(memo)\n        return self"),
    "copy_memo_escape": COPY_RECEIVER.replace("return self", "self.memo = memo\n        return self"),
    "copy_memo_locals": COPY_RECEIVER.replace("return self", "print(locals())\n        return self"),
    "copy_memo_explicit": COPY_RECEIVER + "print(deepcopy(Item(), {}))\n",
    "copy_memo_arity": COPY_RECEIVER.replace(", memo: Any", ""),
    "copy_memo_wrong": COPY_RECEIVER.replace(", memo: Any", ", memo: str"),
    "copy_memo_classmethod": COPY_RECEIVER.replace("def __deepcopy__", "@classmethod\n    def __deepcopy__"),
    "copy_memo_unsafe": COPY_RECEIVER + "class Plain: pass\ndeepcopy(Plain())\n",
    "copy_memo_duplicate": COPY_RECEIVER + "deepcopy(Item(), None, memo=None)\n",
    "copy_self_name": COPY_RECEIVER.replace('TypeVar("T"', 'TypeVar("V"'),
    "copy_self_bound": COPY_RECEIVER.replace('bound="Item"', 'bound="Other"') + "class Other: pass\n",
    "copy_self_unbound": COPY_RECEIVER.replace(', bound="Item"', ""),
    "copy_self_shadow": COPY_RECEIVER.replace("class Item:", "class Item:\n    T = str"),
    "copy_self_free": COPY_RECEIVER.replace("self: T", "self"),
    "copy_self_late": COPY_RECEIVER.replace('T = TypeVar("T", bound="Item")\n', '') + 'T = TypeVar("T", bound="Item")\n',
    "copy_self_result": COPY_RECEIVER.replace("return self", "return 0"),
    "copy_self_subclass": COPY_RECEIVER.replace("return self", "return Item()") + "class Child(Item): pass\ndeepcopy(Child())\n",
    "copy_self_field": COPY_RECEIVER.replace("class Item:", "class Item:\n    value: T\n    def __init__(self, item: T) -> None: self.value = item"),
    "copy_self_alias": COPY_RECEIVER.replace("class Item:", "U = T\nclass Item:").replace(" -> T:", " -> U:"),
    "class_eq_op": GUARD_EQ.replace('is not', 'is'),
    "class_eq_invalid_return": GUARD_EQ.replace('return True', 'return 1'),
    "class_eq_call": GUARD_EQ.replace('return True', 'return missing()'),
    # A same-class comparison never enters the branch. Force a mismatch
    # before checking that a global cannot act as the built-in sentinel.
    "class_eq_shadow": "NotImplemented = True\n" + GUARD_EQ
    + "class Child(Base): pass\nprint(Base() == Child())\n",
    "class_eq_wrong_parameter": GUARD_EQ.replace('other.__class__', 'self.__class__'),
    "class_eq_mixed": GUARD_EQ + "class Child(Base):\n    def __eq__(self, other: object) -> bool: return True\nprint(Base() == Child())\n",
    "class_eq_different": GUARD_EQ + "class Plain: pass\nprint(Base() == Plain())\n",
    "class_eq_effect": GUARD_EQ.replace("return NotImplemented", "print('bad')\n            return NotImplemented"),
    "class_eq_dunder": GUARD_EQ + "print(Base().__eq__(3))\n",
    "class_eq_notimplemented": GUARD_EQ.replace("return True", "return NotImplemented"),
    "guard_hook_side_effect": ALLOCATION_GUARD.replace("assert cls", "print('new')\n        assert cls"),
    "guard_hook_dynamic": ALLOCATION_GUARD.replace('"abstract"', 'str(args)'),
    "guard_hook_object": "object = 3\n" + ALLOCATION_GUARD,
    "guard_hook_shadow": ALLOCATION_GUARD.replace("*args", "*object"),
    "guard_hook_shadow_owner": ALLOCATION_GUARD.replace("*args", "*Tree"),
    "guard_hook_other_owner": "class Other: pass\n" + ALLOCATION_GUARD.replace("is not Tree", "is not Other"),
    "guard_hook_inverted": ALLOCATION_GUARD.replace("is not", "is"),
    "guard_hook_rebind": ALLOCATION_GUARD + "original = Tree\nTree = 0\noriginal()\n",
    "guard_hook_return": ALLOCATION_GUARD.replace("return object.__new__(cls)", "return None"),
    "guard_hook_forward": ALLOCATION_GUARD.replace("__new__(cls)", "__new__(cls, *args)"),
    "guard_hook_signature": ALLOCATION_GUARD.replace(", **kwargs", ""),
    "guard_hook_method": ALLOCATION_GUARD.replace("def __new__", "@classmethod\n    def __new__"),
    "guard_hook_unset": ALLOCATION_GUARD + "class Child(Tree):\n    def __init__(self) -> None: pass\nChild()\n",
    "guard_hook_inherit": ALLOCATION_GUARD + "class Child(Tree): pass\nChild(1)\n",
    "guard_hook_bypass": ALLOCATION_GUARD + "object.__new__(Tree)\n",
    "guard_hook_bare": ALLOCATION_GUARD + "Tree.__new__(Tree)\n",
    "enum_default_late": ENUM_DEFAULT + """\
def check(value: Any = FLAG): pass
FLAG = Marker.X
""",
    "enum_default_reassigned": ENUM_DEFAULT + """\
FLAG = Marker.X
FLAG = Marker.Y
def check(value: Any = FLAG): pass
""",
    "enum_default_shadow": ENUM_DEFAULT + """\
FLAG = Marker.X
class Test:
    FLAG = 5
    def check(self, value: Marker = FLAG): pass
""",
    "enum_default_wrong": ENUM_DEFAULT + """\
def check(value: str = Marker.X): pass
""",
    "enum_default_wrong_enum": ENUM_DEFAULT + """\
class Other(Enum):
    X = object()
def check(value: Other = Marker.X): pass
""",
    "enum_default_call": ENUM_DEFAULT + """\
def select() -> Marker:
    print("picked")
    return Marker.X
def check(value: Marker = select()): pass
""",
    "enum_default_future_class": ENUM_DEFAULT + """\
def check(value: Any = Future.MISSING): pass
class Future(Enum):
    MISSING = object()
""",
    "enum_default_mutable": ENUM_DEFAULT + """\
FLAG = Marker.X
def change() -> None:
    global FLAG
    FLAG = Marker.Y
change()
def check(value: Marker = FLAG): pass
""",
    "noreturn_runtime": "from typing import NoReturn\nprint(NoReturn)\n",
    "noreturn_call": "from typing import Never\nNever()\n",
    "noreturn_implicit": """\
import typing as t
def bad() -> t.NoReturn:
    print('side effect')
""",
    "noreturn_empty": """\
import typing as t
def bad() -> t.NoReturn:
    return
""",
    "noreturn_explicit": """\
import typing as t
def bad() -> t.Never:
    return None
""",
    "noreturn_branch": """\
import typing as t
def bad(x: int) -> t.NoReturn:
    if x == 1:
        raise ValueError('bad')
""",
    "noreturn_finally": """\
import typing as t
def bad() -> t.NoReturn:
    try:
        raise ValueError('bad')
    finally:
        return
""",
    "noreturn_swallowed": """\
import typing as t
def bad() -> t.Never:
    try:
        raise ValueError('bad')
    except ValueError:
        pass
""",
    "noreturn_arg": """\
import typing as t
def bad(v: t.NoReturn) -> int:
    return 2
""",
    "noreturn_method": """\
import typing as t
class Action:
    def fail(self) -> t.NoReturn:
        return None
""",
    "noreturn_ordinary": """\
import typing as t
def bad() -> t.Never:
    return 3
""",
    "exit_kind_untyped": """\
class Session:
    def __enter__(self) -> None: pass
    def __exit__(self, kind: None, error: BaseException | None, tb: None) -> bool:
        return kind is None
with Session(): pass
""",
    "exit_no_exception_class": "from contextlib import ExitStack\nExitStack().__exit__(42, None, None)\n",
    "exit_no_exception": "from contextlib import ExitStack\nExitStack().__exit__(None, 0, None)\n",
    "exit_no_traceback": "from contextlib import ExitStack\nExitStack().__exit__(None, None, True)\n",
    "exit_wrong_arity": "from contextlib import ExitStack\nExitStack().__exit__(None, None)\n",
    "exit_wrong_keyword": "from contextlib import ExitStack\nExitStack().__exit__(None, None, traceback=None)\n",
    "exit_traceback_frame": """\
from types import TracebackType
def frame(tb: TracebackType) -> None:
    print(tb.tb_frame)
""",
    "exit_kind_identity": "def same(a: type[BaseException], b: type[BaseException]) -> bool:\n    return a is b\n",
    "exit_type_shadowed": """\
BaseException = int
def read(kind: type[BaseException]) -> str:
    return kind.__name__
""",
    "exit_class_construct": "def make(kind: type[BaseException]) -> BaseException:\n    return kind()\n",
    "exit_partial_signature": """\
class Session:
    def __enter__(self) -> int: return 1
    def __exit__(self, error: BaseException | None) -> bool: return True
with Session(): pass
""",
    "exit_unbound_handler": """\
class Session:
    def __enter__(self) -> int: return 1
    @staticmethod
    def __exit__(kind: None, value: BaseException | None, tb: None) -> bool: return True
with Session(): pass
""",
    "context_no_send": """\
from contextlib import contextmanager
from typing import Generator
@contextmanager
def odd() -> Generator[int, int, None]:
    yield 42
""",
    "context_wrong_value": """\
from contextlib import contextmanager
from collections.abc import Iterator
@contextmanager
def odd() -> Iterator[int]:
    yield "text"
""",
    "context_promised_value": """\
from contextlib import contextmanager
from collections.abc import Iterator
@contextmanager
def odd() -> Iterator[int]:
    yield
""",
    "context_twice": """\
from contextlib import contextmanager
from collections.abc import Iterator
@contextmanager
def odd() -> Iterator[int]:
    yield 4
    yield 5
""",
    "context_exit_return": """\
from contextlib import contextmanager
from collections.abc import Iterator
@contextmanager
def odd() -> Iterator[int]:
    try:
        yield 3
    finally:
        return
""",
    "context_generator_with_bare": """\
from contextlib import contextmanager
from collections.abc import Iterator
@contextmanager
def odd() -> Iterator[None]:
    yield 2
""",
    "membership_one": MEMBERSHIP.replace("self, item: int", "self"),
    "membership_kw": MEMBERSHIP.replace("self, item: int", "self, *, item: int"),
    "membership_async": MEMBERSHIP.replace("def __contains__", "async def __contains__"),
    "membership_static": MEMBERSHIP.replace("def __contains__(self, ", "@staticmethod\n    def __contains__("),
    "membership_type": MEMBERSHIP.replace("1 in Box", "'1' in Box"),
    "hash_method_async": CUSTOM_HASH.replace("def __hash__", "async def __hash__"),
    "hash_method_return": CUSTOM_HASH.replace("-> int", "-> str"),
    "hash_method_arity": CUSTOM_HASH.replace("(self)", "(self, key: int)"),
    "hash_method_set": CUSTOM_HASH.replace("hash(Box(3))", "len({Box(3)})"),
    "hash_method_frozen": CUSTOM_HASH.replace("@dataclass", "@dataclass(frozen=True)"),
    "hash_method_derived": CUSTOM_HASH.replace("print(hash(Box(3)))", "class Child(Box): pass\nprint(hash(Child(3)))"),
    "enum_number_keyword": AUTO_ENUM + "X = auto(value=3)\n",
    "enum_number_argument": AUTO_ENUM + "X = auto(2)\n",
    "enum_number_shadow": AUTO_ENUM + "auto = 3\n    X = auto()\n",
    "enum_number_path_shadow": "import enum\n" + AUTO_ENUM + "enum = 1\n    X = enum.auto()\n",
    "enum_number_overflow": AUTO_ENUM + "X = 65535\n    Y = auto()\n",
    "enum_number_string": AUTO_ENUM + "X = 'x'\n    Y = auto()\n",
    "enum_number_object": AUTO_ENUM + "X = object()\n    Y = auto()\n",
    "enum_number_after": AUTO_ENUM + "X = auto()\n    Y = 'y'\n",
    "enum_number_generator": AUTO_ENUM
    + "def _generate_next_value_(name, start, count, seen): return 42\n    X = auto()\n",
    "slot_list_shared": SLOT_LISTS.replace('["regex"]', '["regex", "index"]'),
    "slot_list_duplicate": SLOT_LISTS.replace('["regex"]', '["regex", "regex"]'),
    "slot_list_unknown": SLOT_LISTS.replace('["regex"]', '["missing"]'),
    "slot_list_effect": SLOT_LISTS.replace('["regex"]', '[print("regex")]'),
    "slot_list_private": SLOT_LISTS.replace('["regex"]', '["__regex"]'),
    "slot_list_bad_base": SLOT_LISTS.replace('["include", "index", "directory"]', '["index"]'),
    "slot_list_unfrozen": SLOT_LISTS.replace("frozen=True", "frozen=False", 1),
    "slot_list_generated": SLOT_LISTS.replace("frozen=True", "frozen=True, slots=True", 1),
    "slot_list_replace": SLOT_LISTS.replace("    regex: Union", "    index: int\n    regex: Union"),
    "slot_list_mutation": SLOT_LISTS.replace("    print(b)", "    b.index = 7"),
    "row_hint_narrow_read": ROW_HINTS.replace("index * item.value", "index * item.extra()"),
    "row_hint_unrelated": ROW_HINTS.replace("tuple[int, Filled]", "tuple[int, str]"),
    "row_hint_arity": ROW_HINTS.replace("tuple[int, Filled]", "tuple[int, Filled, int]"),
    "row_hint_scalar": ROW_HINTS.replace("tuple[int, Filled]", "tuple[str, Filled]"),
    "row_hint_write": ROW_HINTS.replace("tuple[int, Filled]]", "tuple[int, Filled]] = []"),
    "nominal_bound_element": NOMINAL_BOUND.replace("Bucket(values)", "Bucket([1])"),
    "nominal_bound_store": NOMINAL_BOUND.replace("Entry(5)", "5"),
    "nominal_bound_mismatch": NOMINAL_BOUND.replace('TypeVar("T"', 'TypeVar("Q"'),
    "bound_path_int": PATH_BOUND.replace('Result("one.txt"', 'Result(7', 1),
    "bound_path_bytes": PATH_BOUND.replace('Result("one.txt"', 'Result(b"one.txt"', 1),
    "bound_path_none": PATH_BOUND.replace('Result("one.txt"', 'Result(None', 1),
    "bound_path_mutate": PATH_BOUND + 'a.file = "other"\n',
    "bound_path_wrong_name": PATH_BOUND.replace('TypeVar("T"', 'TypeVar("S"'),
    "bound_path_wrong_scope": PATH_BOUND.replace("Generic[T]", "Generic[U]").replace(
        "StrPath = Union", 'U = TypeVar("U")\nStrPath = Union'
    ),
    "bound_path_late": PATH_BOUND.replace("StrPath = Union[str, os.PathLike[str]]\n", "")
        + "StrPath = Union[str, os.PathLike[str]]\n",
    "bound_path_effect": PATH_BOUND.replace("os.PathLike[str]", 'os.PathLike[print("effect")]'),
    "bound_path_shadow": PATH_BOUND.replace("StrPath = Union", "str = bytes\nStrPath = Union"),
    "bound_path_decorator": PATH_BOUND.replace("frozen=True", 'frozen=bool(print("effect"))'),
    "bound_path_bad_slots": PATH_BOUND.replace('"file", "include", "index"', '"file", "include"'),
    "bound_path_arity": PATH_BOUND.replace("os.PathLike[str]", "os.PathLike[str, bytes]"),
    "index_record_custom": "class A:\n    def __eq__(self, other: object) -> bool: return True\nvalues = [A()]\nprint(values.index(A()))\n",
    "index_record_pair": "class A:\n    def __eq__(self, other: object) -> bool: return True\n    def __hash__(self) -> int: return 0\nvalues = [A()]\nprint(values.index(A()))\n",
    "index_record_subclass": "class A: pass\nclass B(A):\n    def __eq__(self, other: object) -> bool: return True\nvalues: list[A] = [A()]\nitem: A = B()\nprint(values.index(item))\n",
    "index_record_derived": "class A:\n    def __eq__(self, other: object) -> bool: return True\nclass B(A): pass\nvalues = [B()]\nprint(values.index(B()))\n",
    "index_record_structural": "from dataclasses import dataclass\n@dataclass\nclass A:\n    x: int\nvalues = [A(1)]\nprint(values.index(A(1)))\n",
    "index_record_bounds": "from typing import Sequence\ndef use(xs: Sequence[int]) -> int: return xs.index(1, 1)\nprint(use([1, 1]))\n",
    "index_record_keyword": "from typing import Sequence\ndef use(xs: Sequence[int]) -> int: return xs.index(value=1)\nprint(use([1]))\n",
    "index_record_escaping": "from typing import Sequence\ndef use(xs: Sequence[int]) -> int:\n    lookup = xs.index\n    return lookup(1)\nprint(use([1]))\n",
    "index_record_shadow": "from typing import Sequence\ndef sorted(xs: list[int]) -> list[int]:\n    xs.clear()\n    return xs\ndef use(xs: Sequence[int]) -> list[int]: return sorted(xs)\nprint(use([1]))\n",
    "record_list_narrow": SIBLINGS + "def test() -> None:\n    items = [Left(1), Right(2)]\n    print(items[0].only())\ntest()\n",
    "record_list_invariant": SIBLINGS + "def change(items: list[Base]) -> None: items.append(Right(3))\ndef test() -> None:\n    a = [Left(1)]\n    change(a)\ntest()\n",
    "record_list_unrelated": SIBLINGS + "def test() -> None:\n    items = [Left(1), Other(2)]\n    print(items[0].value)\ntest()\n",
    "record_list_store": SIBLINGS + "def test() -> None:\n    items = [Left(1), Right(2)]\n    items[0] = Other(3)\ntest()\n",
    "slot_data_generated": SLOT_DATA.replace("@dataclass()", "@dataclass(slots=True)"),
    "slot_data_generated_empty": SLOT_DATA.replace("@dataclass()", "@dataclass(slots=True)").replace('("label",)', '()'),
    "slot_data_default": SLOT_DATA.replace("label: str", 'label: str = "default"'),
    "slot_data_missing": SLOT_DATA.replace('("label",)', '()'),
    "slot_data_mismatch": SLOT_DATA.replace('("label",)', '("unrelated",)'),
    "slot_data_repeat": SLOT_DATA.replace('("label",)', '("label", "label")'),
    "slot_data_weakref": SLOT_DATA.replace('("label",)', '("label", "__weakref__")'),
    "init_factory_escape": CLASS_FACTORY.replace("self.convert(n)", "self.convert(self)"),
    "init_factory_early": CLASS_FACTORY.replace("self.convert(n)", "self.convert(self.n)"),
    "init_factory_inject": CLASS_FACTORY.replace("self.convert(n)", "self.convert(print(self))"),
    "init_factory_test": CLASS_FACTORY.replace("assert n != 5", "assert self.n != 5"),
    "init_factory_message": CLASS_FACTORY.replace('"five"', 'self'),
    "init_factory_rebind": CLASS_FACTORY.replace("assert n != 5", "assert (self := n)"),
    "init_factory_instance": CLASS_FACTORY + "class Bad(Item):\n    def convert(self, n: int) -> int: return self.n\n",
    "init_factory_static": CLASS_FACTORY + "class Bad(Item):\n    @staticmethod\n    def convert(n: int) -> int: return n\n",
    "init_factory_count": CLASS_FACTORY + "class Bad(Item):\n    @classmethod\n    def convert(cls) -> int: return 1\n",
    "init_factory_default": CLASS_FACTORY.replace("cls, n: int", "cls, n: int = 1"),
    "typed_init_rebind": SLOT_BASE.replace("super().__init__(1)", "self: int = 2\n        super().__init__(1)"),
    "typed_init_escape": SLOT_BASE.replace("super().__init__(1)", "saved: Child = self\n        super().__init__(1)"),
    "typed_init_early": SLOT_BASE.replace("super().__init__(1)", "n: int = self.count\n        super().__init__(n)"),
    "typed_init_lvalue": SLOT_BASE.replace("self.name = name", "name[0]: str = name\n        self.name = name"),
    "explicit_init_base": EXPLICIT_INIT.replace("super(Child,", "super(Base,"),
    "explicit_init_other": EXPLICIT_INIT.replace("super(Child, self)", "super(Child, name)"),
    "explicit_init_effect": EXPLICIT_INIT.replace("super(Child, self)", "super(Child, print(name))"),
    "explicit_init_star": EXPLICIT_INIT.replace("super(Child, self)", "super(*(Child, self))"),
    "explicit_init_kw": EXPLICIT_INIT.replace("super(Child, self)", "super(Child, obj=self)"),
    "explicit_init_scope": EXPLICIT_INIT.replace("super(Child, self)", "Child = Base\n        super(Child, self)"),
    "explicit_init_shadow": EXPLICIT_INIT.replace("super(Child, self)", "super = Base\n        super(Child, self)"),
    "explicit_init_double": EXPLICIT_INIT.replace("super(Child, self)", "super().__init__(1)\n        super(Child, self)"),
    "explicit_init_unready": EXPLICIT_INIT.replace("__init__(1)", "__init__(self.count)"),
    "slots_inherit_repeat": SLOT_BASE.replace('("name",)', '("count", "name")'),
    "slots_inherit_unbound": SLOT_BASE.replace('("name",)', '("extra", "name")'),
    "slots_inherit_empty": SLOT_BASE.replace('("name",)', "()"),
    "slots_inherit_missing": SLOT_BASE.replace('    __slots__ = ("name",)\n', ""),
    "slots_inherit_dict": SLOT_BASE.replace('("name",)', '("__dict__", "name")'),
    "slots_inherit_private": SLOT_BASE.replace('("name",)', '("__private",)'),
    "slots_inherit_method": SLOT_BASE.replace("name", "value"),
    "slots_inherit_unfixed": SLOT_BASE.replace('("name",)', '["name"]'),
    "slots_inherit_duplicated": SLOT_BASE.replace('("name",)', '("name", "name")'),
    "slots_inherit_empty_parent": SLOT_BASE.replace("class Child(Base):", "class Empty(Base):\n    __slots__ = ()\nclass Child(Empty):").replace('    __slots__ = ("name",)\n', ""),
    "recursive_children_reassign": TREE + "node.children = [node]\n",
    "recursive_children_alias": TREE + "items = node.children\nprint(len(items))\n",
    "recursive_children_narrow": TREE + "items = node.children\nif isinstance(items, list): items.append(node)\n",
    "recursive_children_update": TREE + "node.children[0] = node\n",
    "recursive_children_capture": TREE + "def use(nodes: Sequence[Node]) -> int: return len(nodes)\nprint(use(node.children))\n",
    "recursive_children_borrowed": TREE.replace("[child for child in values]", "values"),
    "recursive_children_self": TREE.replace("[child for", "[self for"),
    "recursive_children_readback": TREE + "match node:\n    case Node(children=items): print(len(items))\n",
    "recursive_children_reflect": TREE.replace("from typing", "import inspect\nfrom typing") + "print(inspect.getattr_static(node, 'children'))\n",
    "recursive_children_shadow": TREE.replace("class Node:", "def len(values: Sequence[Node]) -> int: return 0\nclass Node:") + "print(len(node.children))\n",
    "recursive_children_indirect": TREE.replace("node = Node([])", "        self.others: list[Node] = []\nnode = Node([])"),
    "recursive_children_nonleaf": TREE.replace("node = Node([])", "class Branch(Node): pass\nnode = Node([])"),
    "recursive_children_again": TREE + "node.__init__([node])\n",
    "recursive_link_dataclass_alias": """from __future__ import annotations
from dataclasses import dataclass

@dataclass
class Node:
    value: int
    previous: Node | None = None

node = Node(2)
alias = node
alias.previous = node
""",
    "recursive_link_reassign": LINK + "node = Node()\nnode.parent = node\n",
    "recursive_link_alias": LINK + "node = Node()\nother = node\nother.parent = Node(node)\n",
    "recursive_link_method": LINK + "    def update(self, obj: Node) -> None:\n        self.parent = obj\n",
    "recursive_link_reinit": LINK + "node = Node()\nnode.__init__(node)\n",
    "recursive_link_unbound": LINK + "node = Node()\nNode.__init__(node, node)\n",
    "recursive_link_capture": LINK + "node = Node()\nreset = node.__init__\nreset(node)\n",
    "recursive_link_parent_write": LINK + "        if parent is not None:\n            parent.parent = self\n",
    "recursive_link_self": LINK.replace("self.parent = parent", "self.parent = self"),
    "recursive_link_late": LINK.replace("self.parent = parent", "alias = parent\n        self.parent = alias"),
    "recursive_link_nested": LINK.replace("    parent: Node", "    others: list[Node]\n    parent: Node") + "        self.others = []\n",
    "recursive_link_nonleaf": LINK + "class Child(Node): pass\nChild()\n",
    "keyword_hook_self": STATIC_FACTORY.replace("self.build(initial)", "self.build(n=self)"),
    "keyword_hook_effect": STATIC_FACTORY.replace("self.build(initial)", "self.build(n=print(self))"),
    "keyword_hook_unpack": STATIC_FACTORY.replace("self.build(initial)", "self.build(**{'n': initial})"),
    "keyword_hook_unknown": STATIC_FACTORY.replace("self.build(initial)", "self.build(z=initial)") + "print(Factory(1).result)\n",
    "keyword_hook_shadow": STATIC_FACTORY.replace("self.build(initial)", "self.build(n=initial)") + "class Child(Factory):\n    def build(self, n: int) -> int: return self.result\n",
    "keyword_hook_wrong_override": STATIC_FACTORY.replace("self.build(initial)", "self.build(n=initial)") + "class Child(Factory):\n    @staticmethod\n    def build(m: int) -> int: return m\nprint(Child(1).result)\n",
    "static_factory_escape": STATIC_FACTORY.replace("self.build(initial)", "self.build(self)"),
    "static_factory_early": STATIC_FACTORY.replace("self.build(initial)", "self.build(self.result)"),
    "static_factory_wrong_arity": STATIC_FACTORY.replace("self.build(initial)", "self.build(initial, 1)"),
    "static_factory_shadow": STATIC_FACTORY.replace("    @staticmethod", "    staticmethod = 0\n    @staticmethod"),
    "static_factory_changed": STATIC_FACTORY + "class Child(Factory):\n    def build(self, n: int) -> int: return self.result\n",
    "static_factory_leak": STATIC_FACTORY + "class Child(Factory):\n    def build(self, n: int) -> int:\n        print(self)\n        return n\n",
    "static_factory_property": STATIC_FACTORY + "class Child(Factory):\n    @property\n    def build(self) -> int: return self.result\n",
    "static_factory_bad_override": STATIC_FACTORY + "class Child(Factory):\n    @staticmethod\n    def build(n: int, extra: int) -> int: return n\n",
    "static_factory_nested": STATIC_FACTORY.replace("self.build(initial)", "self.build(print(self))"),
    "static_factory_keyword": STATIC_FACTORY.replace("self.build(initial)", "self.build(n=self.result)"),
    "class_value_unbound": TYPE_FIELD.replace("Generic[T]", "Generic[U]"),
    "class_value_instance": TYPE_FIELD.replace("Marker(str)", "Marker('abc')"),
    "class_value_write": TYPE_FIELD.replace("print(Marker(str).kind is str)", "m = Marker(str)\nm.kind = 5"),
    "class_value_unknown_call": TYPE_FIELD + "print(Marker(str).kind(1))\n",
    "class_value_rebound": TYPE_FIELD.replace("class Marker", "T = U\nclass Marker"),
    "class_value_bad_default": TYPE_FIELD.replace("default=str", "default=print(5)"),
    "class_value_bad_bound": TYPE_FIELD.replace("default=str", "bound=str"),
    "typevar_unbound": TYPED_FIELD.replace("Generic[T]", "Generic[U]"),
    "typevar_bounded": TYPED_FIELD.replace('TypeVar("T")', 'TypeVar("T", bound=str)'),
    "typevar_rebound": TYPED_FIELD.replace("class Cell", "T = U\nclass Cell"),
    "typevar_unsafe_owner": TYPED_FIELD.replace("print(Cell(1).value)", "a = Cell(3)\na.value = a"),
    "overloaded_mismatched": OVERLOADED_METHOD.replace("@classmethod\n    def read(cls, n: int) -> int: return", "@staticmethod\n    def read(n: int) -> int: return"),
    "overloaded_callback": OVERLOADED_METHOD.replace("n: int) -> int: ...", "n: int = print(1)) -> int: ..."),
    "overloaded_class_shadow": OVERLOADED_METHOD.replace("class Test:", "class Test:\n    classmethod = 1"),
    "overloaded_registry": "import typing\n" + OVERLOADED_METHOD + "print(len(typing.get_overloads(Test.read)))\n",
    "typevar_numeric_text": TYPED_FIELD.replace('TypeVar("T")', 'TypeVar("T", bound=float)').replace("Cell(1)", "Cell('1')"),
    "typevar_numeric_unbound": TYPED_FIELD.replace('TypeVar("T")', 'TypeVar("T", bound=float)').replace("Generic[T]", "Generic[U]"),
    "slot_add_stride": "class A:\n    def __add__(self, a: int, b: int) -> int: return a + b\nprint(A() + 3)\n",
    "slot_add_wrong_operand": "class A:\n    def __add__(self, n: int) -> int: return n\nprint(A() + 'x')\n",
    "slot_add_static": "class A:\n    @staticmethod\n    def __add__(n: int) -> int: return n\nprint(A() + 3)\n",
    "slot_add_reflected_wrong_type": "class A:\n    def __radd__(self, n: int) -> int: return n\nprint(2.5 + A())\n",
    "slot_eq_untyped": "class A:\n    def __eq__(self, other): return True\nprint(A() == A())\n",
    "slot_eq_indirect": (
        "class A:\n    def __eq__(self, other: object) -> bool: return True\n"
        + "x = A()\nprint((x,) == (x,))\n"
    ),
    "slot_eq_chain": (
        "class A:\n    def __eq__(self, other: object) -> bool: return True\n"
        + "x = A()\nprint(x == x == x)\n"
    ),
    "slot_eq_wrong_type": (
        "class A:\n    def __eq__(self, other: object) -> bool: return True\n"
        + "print(A() == 3)\n"
    ),
    "length_untyped_wrong_return": "class Size:\n    def __len__(self): return 'x'\nprint(len(Size()))\n",
    "length_stride": "class Size:\n    def __len__(self, n: int) -> int: return n\nprint(len(Size()))\n",
    "length_text": "class Size:\n    def __len__(self) -> str: return '3'\nprint(bool(Size()))\n",
    "length_static": "class Size:\n    @staticmethod\n    def __len__() -> int: return 3\nprint(len(Size()))\n",
    "generic_annotation_short": ERASED_GENERIC.replace("Box[Any, Any]", "Box[Any]"),
    "generic_annotation_extra": ERASED_GENERIC.replace("Box[Any, Any]", "Box[Any, Any, Any]"),
    "generic_annotation_wrong_owner": ERASED_GENERIC.replace("use(Box())", "use(3)"),
    "generic_annotation_unknown": ERASED_GENERIC.replace("Box[Any, Any]", "Box[Unknown, Any]"),
    "generic_annotation_effect": ERASED_GENERIC.replace("Box[Any, Any]", "Box[print(7), Any]"),
    "optional_slot_mismatch": 'class A:\n    x: int | None\n    def __init__(self): self.x = None\nclass B(A):\n    x: str\n',
    "optional_slot_default": 'class A:\n    x: int | None\n    def __init__(self): self.x = None\nclass B(A):\n    x: int = 3\n',
    "nonoptional_union_slot": 'class A:\n    x: int | str\n    def __init__(self): self.x = 2\nclass B(A):\n    x: int\n',
    "branch_unpack_rebind": CONDITIONAL_INIT.replace("self.field = 1", "self.field, self = (1, 2)"),
    "branch_unpack_duplicate": CONDITIONAL_INIT.replace("self.field = 1", "self.field, self.field = (1, 2)"),
    "branch_unpack_early_read": CONDITIONAL_INIT.replace("self.field = 1", "self.field, n = (1, self.field)"),
    "branch_call_escape": CONDITIONAL_INIT.replace("self.field = 1", "print(self)\n            self.field = 1"),
    "branch_call_read": CONDITIONAL_INIT.replace("self.field = 1", "print(self.field)\n            self.field = 1"),
    "branch_partial": CONDITIONAL_INIT.replace("self.field = 2", "pass"),
    "branch_implicit_missing": CONDITIONAL_INIT.split("        else:")[0],
    "branch_read": CONDITIONAL_INIT.replace("self.field = 2", "self.field = self.field"),
    "branch_test_read": CONDITIONAL_INIT.replace("if flag:", "if self.field:"),
    "branch_escape": CONDITIONAL_INIT.replace("self.field = 1", "record = self\n            self.field = 1"),
    "branch_rebind": CONDITIONAL_INIT.replace("self.field = 1", "self = 1\n            self.field = 1"),
    "branch_duplicate": CONDITIONAL_INIT.replace("self.field = 1", "self.field = 1\n            self.field = 3"),
    "branch_bad_type": CONDITIONAL_INIT.replace("self.field = 1", "self.field = 'bad'"),
    "sibling_constructor": GENERIC_SIBLINGS.replace('label = "right"', "def __init__(self): pass"),
    "sibling_overrides_super": GENERIC_SIBLINGS.replace('label = "right"', "def read(self) -> int: return 3"),
    "sibling_storage": GENERIC_SIBLINGS.replace('label = "right"', "value = 2"),
    "sibling_bad_arity": GENERIC_SIBLINGS.replace("Both(Left[int]", "Both(Left[int, str]"),
    "sibling_duplicate": GENERIC_SIBLINGS.replace("Both(Left[int], Right)", "Both(Left[int], Left)"),
    "annotated_mapping_mismatch": "class Bad:\n    values: dict[str, bool] = {'x': 1}\n",
    "annotated_list_mismatch": "class Bad:\n    values: list[str] = ['x', 1]\n",
    "missing_method_annotation": CELL.replace("amount: int", "amount"),
    "untyped_constructor": CELL.replace("def __init__(self, value: int)", "def __init__(self, value)"),
    "staticmethod": CELL.replace("    def add(", "    @staticmethod\n    def add("),
    "contextlib_dormant_bad_annotation": "from contextlib import ExitStack\ndef dormant():\n    status: int = True\n",
    "contextlib_wrong_instance": "from contextlib import ExitStack\ndef consume(stack: ExitStack): pass\nconsume(True)\n",
    "early_class_alias_default": "class Message: pass\ndef create(factory=Alias): return factory()\nAlias = Message\n",
    "private_global_in_class": (
        "__port = 80\n"
        "_Net__port = 443\n"
        "class Net:\n"
        "    default = __port\n"
        "print(Net.default)\n"
    ),
    "private_raw_attribute": "class A:\n    def __f(self) -> int: return 1\nprint(A().__f())\n",
    "private_wrong_owner": "class A:\n    def __f(self) -> int: return 1\nclass B(A):\n    def run(self) -> int: return self.__f()\nprint(B().run())\n",
    "private_duplicate": "class A:\n    def __f(self) -> int: return 1\n    def _A__f(self) -> int: return 2\nprint(A()._A__f())\n",
    "private_bare_lookup": "class A:\n    @staticmethod\n    def __f() -> int: return 1\n    alias = __f\nprint(A.alias())\n",
    "private_ordinary_dunder": "class A:\n    def __unknown__(self) -> int: return 2\nprint(A().__unknown__())\n",
    "private_slot_collision": "class A:\n    __slots__ = ('_A__f',)\n    def __f(self) -> int: return 2\nprint(A()._A__f())\n",
    "private_abstract_lexical": "from abc import ABC, abstractmethod\nclass A(ABC):\n    @abstractmethod\n    def __f(self) -> int: ...\nclass B(A):\n    def __f(self) -> int: return 1\nprint(B()._B__f())\n",
    "super_with_global_class": (
        "class Reader:\n"
        "    def text(self): return 'ok'\n"
        "__class__ = Reader\n"
        "class Stream(Reader):\n"
        "    def text(self):\n"
        "        global __class__\n"
        "        return super().text()\n"
        "print(Stream().text())\n"
    ),
    "private_parameter_written_by_full_name": (
        "class Net:\n"
        "    @staticmethod\n"
        "    def offset(__port: int) -> int:\n"
        "        _Net__port = __port + 1\n"
        "        return __port\n"
        "print(Net.offset(80))\n"
    ),
    "nested_class_bad_return": "class Outer:\n    class Inner:\n        def label(self) -> str:\n            return 42\n",
    "nested_class_with_invalid_sibling": "class Outer:\n    class Inner: pass\n    x: int\n    x: str\n",
    "nested_class_duplicate_name": "class Outer:\n    class Inner: pass\n    class Inner: pass\n",
    "nested_class_before_invalid_class": "class Outer:\n    class Inner: pass\nclass Bad:\n    x: int\n    x: str\n",
    "nested_class_after_invalid_class": "class Bad:\n    x: int\n    x: str\nclass Outer:\n    class Inner: pass\n",
    **INVALID_OBJECT_BASES,
    "local_shadowed_super_base": "def f(super: int):\n    class Proxy(super): pass\n    return Proxy.__name__\nprint(f(7))\n",
    "shadowed_super_base": "super = 7\nclass Child(super): pass\n",
    "weak_proxy_callback": "import weakref\nclass Target:\n    pass\ndef callback(proxy: Target) -> None:\n    pass\ntarget = Target()\nweakref.proxy(target, callback)\n",
    "constructor_uninitialized_container": "class C:\n    data: dict[int, int]\n    def __init__(self):\n        self.data[0] = 1\n        self.data = {}\n",
    "constructor_uninitialized_index": "class C:\n    data: dict[int, int]\n    key: int\n    def __init__(self):\n        self.data = {}\n        self.data[self.key] = 1\n        self.key = 0\n",
    "inferred_field_reads_itself": FORMAT_INIT.replace("v=1", "v=self.path"),
    "inferred_field_invalid_format_arg": FORMAT_INIT.replace("v=1", "v=[1.0]"),
    "inferred_field_type_is_shadowed": "class str: pass\n" + FORMAT_INIT,
    "inferred_field_incompatible_store": FORMAT_INIT + "item = Formatted()\nitem.path = False\n",
    "partially_initialized_self_in_class_data_store": 'class C:\n    shared = [1]\n    n: int\n    def __init__(self):\n        self.shared = expose(self)\n        self.n = 0\ndef expose(v: C) -> list[int]: return [v.n]\nC()\n',
    "class_local_shadows_module_callable": 'def make() -> int: return 1\nclass C:\n    make = [1]\n    wrong = make()\n',
    "read_computed_class_data_before_definition": 'def get() -> list[int]: return Later.items\nvalue = get()\nclass Later:\n    items = [1]\n',
    "class_data_rebinding_changes_type": 'class C:\n    items = [1]\nC.items = "wrong"\n',
    "frozen_inherited_class_data": 'from dataclasses import dataclass\nclass Base:\n    items = [1]\n@dataclass(frozen=True)\nclass Child(Base):\n    n: int\nChild(1).items = [2]\n',
    "sibling_guard_field": SUBCLASS_LAYOUT + "def f(x: Base) -> str:\n    if isinstance(x, (A, B)): return x.label\n    return 'other'\n",
    "reassigned_subclass_field": SUBCLASS_LAYOUT + "def f(x: Base, replacement: Base) -> str:\n    if isinstance(x, A):\n        x = replacement\n        return x.label\n    return 'other'\n",
    "init_popped_pair_does_not_type_unrelated_fields": """class Values:
    def make(self): return {"key": "value"}
    def __init__(self):
        self.data = self.make().copy()
        key, value = self.data.popitem()
        self.unrelated = {"a": 1, "b": (1, 2)}
""",
    "init_hook_value_reads_uninitialized": """class Base:
    value: int
    def __init__(self) -> None:
        self.value = self.make()
    def make(self) -> int:
        return 1
class Child(Base):
    def make(self) -> int:
        return self.value
""",
    "init_hook_skips_field": HOOK + "class Child(Build):\n    def prepare(self) -> None: pass\n",
    "init_hook_reads_before_write": HOOK + "class Child(Build):\n    def prepare(self) -> None: self.value = self.value + 1\n",
    "init_hook_leaks_receiver": HOOK + "def observe(value: Build) -> int: return value.value\nclass Child(Build):\n    def prepare(self) -> None: self.value = observe(self)\n",
    "init_hook_observes_pending_field": HOOK + "class Child(Build):\n    def prepare(self) -> None:\n        print(self.value)\n        super().prepare()\n",
    "init_hook_super_reads_pending_field": HOOK + "    def read(self) -> int: return self.value\nclass Child(Build):\n    def prepare(self) -> None: self.value = super().read()\n",
    "read_class_tuple_before_definition": 'def get() -> tuple[str]:\n    return Later.words\nvalue = get()\nclass Later:\n    words = ("late",)\n',
    "instance_shadows_class_string": 'class C:\n    label = "fixed"\n    def __init__(self, value: str) -> None:\n        self.label = value\nC("instance")\n',
    "incompatible_subclass_class_string": 'class C:\n    label = "first"\nclass D(C):\n    label = 2\n',
    "inherited_name_in_class_expression": 'class C:\n    words = ("a",)\nclass D(C):\n    longer = words + ("b",)\n',
    "copy_hook_wrong_arity": 'import copy\nclass C:\n    def __copy__(self, extra: int) -> int: return extra\ncopy.copy(C())\n',
    "overridden_static_binding": "import hashlib\nclass Base:\n    make = staticmethod(hashlib.sha256)\nclass Child(Base):\n    def make(self, x: int) -> int:\n        return x\n",
    "iter_method_anystr_value": 'from typing import AnyStr\nprint(AnyStr)\n',
    "iter_method_wrong": "from collections.abc import Iterator\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[int]:\n        print(\"acquire\")\n        return self.items\n\nprint(next(iter(Source([1]))))\n",
    "iter_method_wrong_type": "from collections.abc import Iterator\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[str]:\n        print(\"acquire\")\n        return iter(self.items)\n\nprint(next(iter(Source([1]))))\n",
    "iter_method_wrong_noniterator": "from collections.abc import Iterator\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[int]:\n        print(\"acquire\")\n        return 3\n\nprint(next(iter(Source([1]))))\n",
    "iter_method_wrong_eager": "from collections.abc import Iterator\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[int]:\n        print(\"acquire\")\n        yield 1\n        return iter(self.items)\n\nprint(next(iter(Source([1]))))\n",
    "iter_method_no_annotation": "from collections.abc import Iterator\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self):\n        print(\"acquire\")\n        return iter(self.items)\n\nprint(next(iter(Source([1]))))\n",
    "iter_method_early": "from collections.abc import Iterator\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[int]:\n        print(\"acquire\")\n        if self.items:\n            return 1\n        yield from self.items\n\nfor n in Source([1]): print(n)\n",
    "iter_method_shadow": "from collections.abc import Iterator\n\ndef iter(value: list[int]) -> list[int]:\n    return value\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[int]:\n        print(\"acquire\")\n        return iter(self.items)\n\nfor n in Source([1]): print(n)\n",
    "iter_method_mixed": "from collections.abc import Iterator\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[int]:\n        print(\"acquire\")\n        if not self.items:\n            return iter([\"a\"])\n        return iter(self.items)\n\nprint(next(iter(Source([1]))))\n",
    "iter_method_anystr_list": "from collections.abc import Iterator\n\nfrom typing import AnyStr\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[AnyStr]:\n        print(\"acquire\")\n        return iter(self.items)\n\nfor n in Source([1]): print(n)\n",
    "iter_method_bad_default": "from collections.abc import Iterator\n\nclass Source:\n    def __init__(self, items: list[int]) -> None:\n        self.items = items\n\n    def __iter__(self) -> Iterator[int]:\n        print(\"acquire\")\n        return iter(self.items)\n\nprint(next(iter(Source([1])), \"text\"))\n",
    "int_literal_bad": "from typing import Literal\ndef clamp(bound: int, direction: Literal[1, -1], opened: bool) -> int:\n    if not opened:\n        return bound\n    return bound + direction\nprint(clamp(1,0,True))\n",
    "int_literal_bad_bool": "from typing import Literal\ndef clamp(bound: int, direction: Literal[1, -1], opened: bool) -> int:\n    if not opened:\n        return bound\n    return bound + direction\nprint(clamp(1,True,True))\n",
    "int_literal_bad_var": "from typing import Literal\ndef clamp(bound: int, direction: Literal[1, -1], opened: bool) -> int:\n    if not opened:\n        return bound\n    return bound + direction\ndef call(i:int)->int:\n    return clamp(1,i,True)\nprint(call(1))\n",
    "int_literal_bad_default": "from typing import Literal\ndef f(n:Literal[-1,1]=0) -> int:\n    return n\nprint(f())\n",
    "int_literal_reassign": "from typing import Literal\ndef narrow(i: int) -> Literal[-1, 1]:\n    if i == -1:\n        i = 0\n        return i\n    return 1\nprint(narrow(-1))\n",
    "int_literal_float": "from typing import Literal\ndef f(i: Literal[1.0]) -> int:\n    return 0\nprint(f(1))\n",
    "int_literal_empty": "from typing import Literal\ndef f(i: Literal[()]) -> int:\n    return 0\nprint(f(1))\n",
    "int_literal_mutable": "from typing import Literal\na: list[Literal[1]] = [1]\nb: list[int] = a\nb.append(0)\nprint(a)\n",
    "int_literal_wider": "from typing import Literal\ndef narrow(i: Literal[1, -1, 0]) -> Literal[-1, 1]:\n    return i\nprint(narrow(0))\n",
    "int_literal_nested": "from typing import Literal\ndef f(i: Literal[1, -1] | None) -> int:\n    return 0\nprint(f(0))\n",
    "int_literal_wrong_sign": "from typing import Literal\ndef f(i: Literal[-1]) -> int:\n    return i\nprint(f(1))\n",
    "int_literal_computed": "from typing import Literal\ndef f(i: Literal[1 + 2]) -> int:\n    return i\nprint(f(3))\n",
    "identity_key_equality": """class Item:
    def __init__(self, x: int):
        self.x = x
    def __eq__(self, other: object) -> bool:
        return True
key = Item(2)
items: dict[Item, int] = {key: 5}
print(items[key])
""",
    "identity_key_subclass": """class Item:
    def __init__(self, x: int):
        self.x = x
class Child(Item):
    __hash__ = None
def index(key: Item) -> int:
    return len({key: 2})
print(index(Child(3)))
""",
    "int_literal_wrong_bool": "from typing import Literal\ndef f(i: Literal[False]) -> bool:\n    return i\nprint(f(True))\n",
    "int_literal_wrong_flag": "from typing import Literal\ndef f(i: str | Literal[True] | None) -> str:\n    return 'ok'\nprint(f(False))\n",
    "int_literal_zero_flag": "from typing import Literal\ndef f(i: Literal[False]) -> bool:\n    return i\nprint(f(0))\n",
    "int_literal_bool": "from typing import Literal\ndef f(i: Literal[False, 1]) -> int:\n    return 0\nprint(f(1))\n",
    "int_literal_narrow_bool": "from typing import Literal\ndef f(i: bool) -> Literal[1]:\n    if i == 1:\n        return i\n    return 1\nprint(f(True))\n",
    "int_literal_invalidated_alias": "from typing import Literal\ndef f(i: int) -> Literal[1]:\n    if i == 1:\n        i += 1\n        return i\n    return 1\nprint(f(1))\n",
    "int_literal_typo": "from typing import Literal\ndef f(i: Literal[1]) -> Literal[\"1\"]:\n    return i\nprint(f(1))\n",
    "literal_unknown_value": 'from typing import Literal\ndef f(s: Literal["a", "b"]) -> str:\n    return s\nf("c")\n',
    "literal_unproven_string": 'from typing import Literal\ndef f(s: str) -> Literal["a"]:\n    return s\n',
    "literal_wider_domain": 'from typing import Literal\ndef f(s: Literal["a", "b"]) -> Literal["a"]:\n    return s\n',
    "literal_invalid_default": 'from typing import Literal\ndef f(s: Literal["a"] = "b") -> str:\n    return s\n',
    "literal_mutable_alias": 'from typing import Literal\na: list[Literal["a"]] = ["a"]\nb: list[str] = a\nb.append("b")\n',
    "literal_non_string": 'from typing import Literal\nx: Literal["a", 7] = "a"\n',
    "literal_invalidated_guard": 'from typing import Literal\ndef f(s: str) -> Literal["a"]:\n    if s == "a":\n        s = input()\n        return s\n    return "a"\n',
    "direct_base_misnamed_receiver": CELL + "class Child(Cell):\n    def __init__(other, self: Cell) -> None:\n        Cell.__init__(self, 1)\n",
    "forwarded_initializer_pack_escapes": CELL + "class Child(Cell):\n    def __init__(self, *args, **kw):\n        super().__init__(*args, **kw)\n        self.value = len(args)\n",
    "forwarded_initializer_shadows_super": CELL + "class Child(Cell):\n    def __init__(self, *super, **kw):\n        super().__init__(*super, **kw)  # ty: ignore[call-non-callable]\n",
    "direct_base_wrong_receiver": CELL + "class Child(Cell):\n    def __init__(self, other: Cell) -> None:\n        Cell.__init__(other, 1)\n",
    "direct_base_shadowed_parameter": CELL + "class Child(Cell):\n    def __init__(self, Cell: int) -> None:\n        Cell.__init__(self, 1)\n",
    "direct_base_bad_argument": CELL + "class Child(Cell):\n    def __init__(self) -> None:\n        Cell.__init__(self, wrong=1)\n",
    "root_super_wrong_arity": CELL.replace("self.value = value", "super().__init__(value)\n        self.value = value"),
    "init_alias_partial_self": CELL.replace("self.value = value", "alias = self\n        self.value = value"),
    "init_rebind_self": CELL.replace("self.value = value", "self = self\n        self.value = value"),
    "init_assert_unset_field": CELL.replace("self.value = value", "assert self.value\n        self.value = value"),
    "init_eager_message_escape": CELL.replace("self.value = value", "assert value, self\n        self.value = value"),
    "wrong_field_type": CELL + 'value = Cell(1)\nvalue.value = "wrong"\n',
    "wrong_alias_type": CELL + "value = Cell(1)\nalias = value\nalias.value = True\n",
    "ignored_field_type": CELL + 'value = Cell(1)\nvalue.value = "wrong"  # type: ignore\n',
    "wrong_constructor_type": CELL + 'Cell("wrong")\n',
    "wrong_constructor_arity": CELL + "Cell()\n",
    "wrong_method_type": CELL + 'value = Cell(1)\nvalue.add("wrong")\n',
    "wrong_method_arity": CELL + "value = Cell(1)\nvalue.add()\n",
    "indirect_constructor_unknown_keyword": CELL + """    def copy(self, fields: dict[str, int]):
        return type(self)(**fields)
Cell(1).copy({"unknown": 2})
""",
    "explicit_initializer_call": CELL + "value = Cell(1)\nvalue.__init__(2)\n",
    "wrong_method_return": CELL.replace("return self.value", 'return "wrong"'),
    "unbound_receiver_name": CELL.replace("def __init__(self,", "def __init__(other,"),
    "wrong_self_annotation": CELL.replace("def __init__(self,", "def __init__(self: int,"),
    "missing_self": CELL.replace("def add(self, amount: int)", "def add(amount: int)"),
    "method_expression_default": CELL.replace("amount: int)", "amount: int = 1 + 1)"),
    "method_unknown_keyword": CELL + "Cell(1).add(unknown=2)\n",
    "dynamic_attribute": CELL + "value = Cell(1)\nvalue.extra = 2\n",
    "dynamic_lookup": CELL + 'print(getattr(Cell(1), "value"))\n',
    "instance_dictionary": CELL + "print(Cell(1).__dict__)\n",
    "field_default": CELL.replace("    value: int\n", "    value: int = 0\n", 1),
    "duplicate_field": CELL.replace("    value: int\n", "    value: int\n    value: int\n", 1),
    "field_method_collision": CELL.replace("def add(", "def value("),
    "implicit_initializer_bad_assignment": "class Cell:\n    value: int\nx = Cell()\nx.value = 'text'\n",
    "missing_field": CELL.replace("self.value = value", "pass"),
    "duplicate_initialization": CELL.replace("self.value = value", "self.value = value\n        self.value = value"),
    "undeclared_initialization": CELL.replace("self.value = value", "self.other = value"),
    "constructor_self_read": CELL.replace("self.value = value", "self.value = self.add(value)"),
    "constructor_self_escape": CELL.replace("self.value = value", "self.value = escape(self)")
        + "def escape(value: Cell) -> int:\n    return 0\n",
    "constructor_ellipsis_call": CELL.replace("self.value = value", "...()\n        self.value = value"),
    "constructor_side_effect": CELL.replace("self.value = value", "print(value)\n        self.value = value"),
    "constructor_return": CELL.replace("self.value = value", "self.value = value\n        return"),
    "inheritance": CELL + "class Child(Cell):\n    def __init__(self, value: int) -> None:\n        self.value = value\n",
    "metaclass": CELL.replace("class Cell:", "class Cell(metaclass=type):"),
    "unrelated_abc_meta": "class ABCMeta: pass\nclass C(metaclass=ABCMeta): pass\n",
    "abc_meta_late_import": "class C(metaclass=ABCMeta): pass\nfrom abc import ABCMeta\n",
    "abc_meta_dataclass_generated": "import abc\nfrom dataclasses import dataclass\nclass A(metaclass=abc.ABCMeta):\n    @abc.abstractmethod\n    def __init__(self): pass\n@dataclass\nclass B(A):\n    n: int\n",
    "abc_meta_eager_default": "import abc\ndef init() -> int: return 42\nclass A(metaclass=abc.ABCMeta):\n    @abc.abstractmethod\n    def f(self, *, n: int = init()): pass\n",
    "abc_meta_registry_collision": "import abc\nclass Parent: _abc_impl = 42\nclass B(Parent, metaclass=abc.ABCMeta): pass\n",
    "strenum_keeps_its_type_at_a_str_parameter": (
        'from enum import StrEnum\nclass Token(StrEnum):\n    KEY = "value"\n'
        "def is_plain(value: str) -> bool:\n    return type(value) is str\n"
        "print(is_plain(Token.KEY))\n"
    ),
    "enum_literal_missing": 'from enum import Enum\nfrom typing import Literal\nclass C(Enum):\n    A = object()\nvalue: Literal[C.MISSING] = C.A\n',
    "enum_literal_method": 'from enum import Enum\nfrom typing import Literal\nclass C(Enum):\n    A = object()\nvalue: Literal[C.__str__] = C.A\n',
    "branch_default_bad_type": CONDITIONAL_INIT.replace("        if flag:", "        self.field = 1\n        if flag:").replace("self.field = 2", "self.field = 'bad'"),
    "tagged_field_unknown_method": "from typing import Any\nclass C:\n    v: Any\n    def __init__(self): self.v = 1\nprint(C().v.unknown())\n",
    "tagged_field_resource": "from typing import Any\nclass C:\n    v: Any\n    def __init__(self): self.v = open('abc', 'rb')\nprint(C().v)\n",
    "mutable_mapping_bad_key": "from collections.abc import MutableMapping\nclass C:\n    v: MutableMapping[list[int], str]\n    def __init__(self): self.v = {}\n",
    "loop_escape_partial": CONDITIONAL_INIT.replace("        if flag:", "        for item in [1]: print(self)\n        if flag:"),
    "loop_field_read": CONDITIONAL_INIT.replace("        if flag:", "        for item in [1]: print(self.field)\n        if flag:"),
    "loop_early_return": CONDITIONAL_INIT.replace("        if flag:", "        for item in [1]: return\n        if flag:"),
    "loop_assign": CONDITIONAL_INIT.replace("        if flag:", "        for item in [1]: self.field = item\n        if flag:"),
    "branch_import_rebind": CONDITIONAL_INIT.replace("self.field = 1", "import shutil as self\n            self.field = 1"),
    "enum_mixed_object": "from enum import Enum\nclass C(Enum):\n    A = object()\n    B = 0\n",
    "enum_mixed_text": "from enum import Enum\nclass C(Enum):\n    A = '0'\n    B = object()\n",
    "enum_object_args": "from enum import Enum\nclass C(Enum):\n    A = object(1)\n",
    "enum_object_shadow": "from enum import Enum\ndef object(): return 1\nclass C(Enum):\n    A = object()\n",
    "enum_custom_copy": "from enum import Enum\nclass C(Enum):\n    A = object()\n    def __copy__(self): return self.value\n",
    "enum_custom_deepcopy": "from enum import Enum\nclass C(Enum):\n    A = object()\n    def __deepcopy__(self, memo): return 5\n",
    "enum_custom_reducer": "from enum import Enum\nclass C(Enum):\n    A = object()\n    def __reduce_ex__(self, protocol): return 2\n",
    "enum_repr_effect": "from enum import Enum\nclass C(Enum):\n    A = object()\n    def __repr__(self):\n        print(1)\n        return self.name\n",
    "abc_meta_enum_conflict": "import abc\nfrom enum import Enum\nclass C(Enum, metaclass=abc.ABCMeta): pass\n",
    "magic_method": CELL + '    def __bytes__(self) -> bytes:\n        return b"Cell"\n',
    "str_extra_parameter": CELL + '    def __str__(self, detail: bool = False) -> str:\n        return "Cell"\n',
    "str_static_method": CELL + '    @staticmethod\n    def __str__() -> str:\n        return "Cell"\n',
    "str_wrong_result": CELL + '    def __str__(self) -> int:\n        return self.value\n',
    "str_wrong_body": CELL + '    def __str__(self):\n        return self.value\n',
    "private_mangling": CELL.replace("value", "__value"),
    "class_surrogate_docstring": CELL.replace("class Cell:\n", 'class Cell:\n    "\\ud800"\n'),
    "classmethod": CELL.replace("    def add(", "    @classmethod\n    def add("),
    "property": CELL.replace("    def add(", "    @property\n    def add("),
    "read_only_assignment": "class C:\n    @property\n    def value(self) -> int: return 1\nC().value = 2\n",
    "orphan_setter": "class C:\n    @value.setter\n    def value(self, n: int) -> None: pass\n",
    "property_setter_arity": "class C:\n    def get(self) -> int: return 1\n    def put(self) -> None: pass\n    value = property(get, put)\n",
    "unused_dynamic_method": CELL.replace("return self.value", 'if False:\n            eval("1")\n        return self.value'),
    "same_shape_different_nominal_type": CELL
        + CELL.replace("Cell", "Other")
        + "def consume(value: Cell) -> int:\n    return value.value\nconsume(Other(1))\n",
    "direct_field_cycle": 'class Node:\n    next: "Node"\n    def __init__(self, next: "Node") -> None:\n        self.next = next\n',
    "mutual_field_cycle": 'class Left:\n    right: "Right"\n    def __init__(self, right: "Right") -> None:\n        self.right = right\n\nclass Right:\n    left: Left\n    def __init__(self, left: Left) -> None:\n        self.left = left\n',
}


CHECKED = {
    "renamed_initializer": CELL.replace("def __init__(self,", "def __init__(other,").replace("self.value = value", "other.value = value"),
    "constructor_control_flow": CELL.replace("self.value = value", "if value > 0:\n            self.value = value\n        else:\n            self.value = 0"),
    "recursive_method": CELL.replace("return self.value", "return self.add(amount)"),
    "mutual_method_recursion": CELL.replace("return self.value", "return self.other(amount)")
        + "    def other(self, amount: int) -> int:\n        return self.add(amount)\n",
    "constructor_factory_recursion": CELL.replace("self.value = value", "self.value = construct_value(value)")
        + "def construct_value(value: int) -> int:\n    return Cell(value).value\n",
    "recursive_str": CELL + '    def __str__(self) -> str:\n        return str(self)\n',
}

EXPECTED_DIAGNOSTICS = {
    **dict.fromkeys(
        ("membership_one", "membership_kw", "membership_async", "membership_static"),
        "__contains__ requires a synchronous instance method",
    ),
    "membership_type": "expected int, got str",
    **dict.fromkeys(
        ("hash_method_async", "hash_method_return", "hash_method_arity"),
        "an explicit dataclass hash requires def __hash__(self) -> int",
    ),
    "hash_method_set": "set elements must be",
    "hash_method_frozen": (
        "a frozen custom hash must hash a TOML serialization of its exact ordered JSON fields"
    ),
    "hash_method_derived": "inheriting an explicit dataclass hash is unsupported",
    **dict.fromkeys(
        ("recursive_link_reassign", "recursive_link_alias", "recursive_link_method", "recursive_link_dataclass_alias"),
        "a recursive parent link is writable only in its first constructor assignment",
    ),
    "recursive_link_reinit": "special methods cannot be called directly",
    "recursive_link_unbound": "special methods cannot be called directly",
    "recursive_link_capture": "special methods cannot be used as function values",
    "recursive_link_parent_write": "initializer branches must initialize the same fields",
    "recursive_link_self": "__init__ cannot expose self",
    "recursive_link_late": "Node.parent -> Node.parent",
    "recursive_link_nested": "Node.others -> Node.others",
    "recursive_link_nonleaf": "cyclic heap types are unsupported",
    **dict.fromkeys(
        ("static_factory_changed", "static_factory_leak", "static_factory_property",
         "static_factory_bad_override"),
        "an initializer value hook override",
    ),
    **dict.fromkeys(
        ("static_factory_escape", "static_factory_early", "static_factory_wrong_arity",
         "static_factory_nested", "static_factory_keyword"),
        "initializer branches must initialize the same fields",
    ),
    "static_factory_shadow": "unsupported method decorator",
    "class_value_unbound": "unsupported exact type annotation",
    "class_value_instance": "expected type, got str",
    "class_value_write": "expected type, got int",
    "class_value_unknown_call": "unknown class method",
    "class_value_rebound": "the base must be a known fixed-layout class",
    "class_value_bad_default": "the base must be a known fixed-layout class",
    "class_value_bad_bound": "type[T] requires a fixed record class",
    "typevar_unbound": "unsupported exact type annotation",
    "typevar_bounded": "expected str, got int",
    "typevar_rebound": "the base must be a known fixed-layout class",
    "typevar_unsafe_owner": "invalid-assignment",
    "typevar_numeric_text": "expected int | float, got str",
    "typevar_numeric_unbound": "unsupported exact type annotation",
    "overloaded_mismatched": "method decorators cannot be stacked",
    "overloaded_callback": "method decorators cannot be stacked",
    "overloaded_class_shadow": "method decorators cannot be stacked",
    "overloaded_registry": "method decorators cannot be stacked",
    "generic_annotation_short": "generic annotation has the wrong number of type arguments",
    **dict.fromkeys(
        ("dataclass_default_" + case for case in ("late", "shadowed", "rebound", "call", "mutable")),
        "dataclass defaults must be scalar literals",
    ),
    "dataclass_default_wrong_type": "default requires exact type str, got int",
    "generic_annotation_extra": "generic annotation has the wrong number of type arguments",
    "generic_annotation_unknown": "erased generic annotation expects Any arguments",
    "generic_annotation_effect": "erased generic annotation expects Any arguments",
    "generic_annotation_wrong_owner": "Box, got int",
    **dict.fromkeys(INVALID_OBJECT_BASES, "the base must be a known fixed-layout class"),
    "direct_field_cycle": "cyclic heap types are unsupported",
    "mutual_field_cycle": "cyclic heap types are unsupported",
    "private_global_in_class": "class-private name '__port' requires lookup as '_Net__port'",
    "super_with_global_class": "super() requires the defining method's __class__ cell",
    "private_parameter_written_by_full_name": "two spellings of the same binding",
}

DEFAULT_IMPORT = """from dataclasses import dataclass
from limits import LENGTH as DEFAULT


@dataclass
class Mode:
    width: int = DEFAULT


print(Mode())
"""


def default_case(main=DEFAULT_IMPORT, limits="LENGTH = 88\n"):
    return {"main.py": main, "limits.py": limits}


IMPORTED_REJECTIONS = {
    "selector_import_shadow": {
        "main.py": """from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from typing_extensions import Self as Chosen


class Reader:
    def __init__(self, value: int) -> None:
        self.value = value

    def current(self) -> Chosen:
        return self


print(Reader(4).current().value)
""",
        "typing_extensions.py": "Self = int\n",
    },
    "dataclass_default_late": default_case(
        DEFAULT_IMPORT.replace("from limits import LENGTH as DEFAULT\n", "")
        .replace("print(Mode())", "from limits import LENGTH as DEFAULT\nprint(Mode())")
    ),
    "dataclass_default_shadowed": default_case(
        DEFAULT_IMPORT.replace("    width:", "    DEFAULT: int = 4\n    width:")
    ),
    "dataclass_default_rebound": default_case(limits="LENGTH = 88\nLENGTH = 72\n"),
    "dataclass_default_call": default_case(
        limits="def choose() -> int:\n    print('called')\n    return 88\nLENGTH = choose()\n"
    ),
    "dataclass_default_wrong_type": default_case(DEFAULT_IMPORT.replace("width: int", "width: str")),
    "dataclass_default_mutable": default_case(
        limits="LENGTH = 88\ndef change() -> None:\n    global LENGTH\n    LENGTH = 90\nchange()\n"
    ),
    "contextlib_imported_bad_annotation": {
        "main.py": "from contextlib import ExitStack\nimport model\n",
        "model.py": "status: int = True\n",
    },
    "imported_nominal_mismatch": {
        "main.py": "from first import Cell as First\nfrom second import Cell as Second\ndef consume(value: First) -> int:\n    return value.value\nconsume(Second(1))\n",
        "first.py": CELL,
        "second.py": CELL,
    },
    "imported_wrong_field": {
        "main.py": 'from model import Cell\nvalue = Cell(1)\nvalue.value = "wrong"\n',
        "model.py": CELL,
    },
    "unused_imported_bad_class": {
        "main.py": "import model\nprint(1)\n",
        "model.py": CELL.replace("self.value = value", "self.value = escape(self)")
            + "def escape(value: Cell) -> int:\n    return 0\n",
    },
}


def verify_upstream_definitions() -> None:
    def definitions(path: Path, names: set[str]) -> dict[str, str]:
        source = path.read_text()
        lines = source.splitlines(keepends=True)
        tree = ast.parse(source)
        nodes = [(node.name, node) for node in ast.walk(tree)
                 if isinstance(node, (ast.ClassDef, ast.FunctionDef))]
        nodes.extend((f"{cls.name}.{method.name}", method)
                     for cls in tree.body if isinstance(cls, ast.ClassDef)
                     for method in cls.body if isinstance(method, ast.FunctionDef))
        # A surrounding function indents Python code but must preserve multiline string contents.
        literal_lines = set()
        for token in tokenize.generate_tokens(io.StringIO(source).readline):
            if tokenize.tok_name[token.type] in {"STRING", "FSTRING_MIDDLE"}:
                literal_lines.update(range(token.start[0] + 1, token.end[0] + 1))

        result = {}
        for name, node in nodes:
            if name in names:
                start = min([node.lineno, *(d.lineno for d in node.decorator_list)])
                indent = " " * node.col_offset
                result[name] = "".join(
                    lines[i - 1] if i in literal_lines else lines[i - 1].removeprefix(indent)
                    for i in range(start, node.end_lineno + 1)
                )
        return result

    reporter = PROJECT / "examples" / "conformance_report"
    checks = [
        (reporter / "upstream/conformance.py", reporter / "model.py",
         {"Source", "Classification", "Change", "compute_stats", "change", "diagnostics_by_source",
          "classify", "key", "diagnostics_are_equivalent", "group_diagnostics_by_key", "collect_file_stats",
          "TyDiagnostic.__str__", "TyDiagnostic.severity_for_display", "Statistics"}),
        (reporter / "upstream/conformance.py", reporter / "parse.py", {"collect_expected_diagnostics"}),
        (reporter / "upstream/conformance.py", reporter / "render.py",
         {"collect_diagnostic_entries", "render_file_stats_table", "render_test_cases", "render_html_diff_row", "render_diff_row",
          "diff_format", "render_summary"}),
        (PROJECT / "examples/python_catalog/upstream/fetch-download-metadata.py",
         FIXTURES / "uv_variant.py", {"Variant", "variant_sort_key"}),
    ]
    for upstream, actual, names in checks:
        expected = definitions(upstream, names)
        assert expected.keys() == names
        assert definitions(actual, names) == expected, actual


def run(command: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        command,
        cwd=cwd,
        input="",
        text=True,
        capture_output=True,
        timeout=60,
        env={**os.environ, "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1"},
    )


def write_files(root: Path, files: dict[str, str]) -> None:
    for name, source in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")


def require_success(result: subprocess.CompletedProcess[str]) -> None:
    assert result.returncode == 0 and not result.stderr, (result.args, result.stdout, result.stderr)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument("--target")
    parser.add_argument("--opt-levels", nargs="+", choices=["0", "1", "2", "3"], default=["0", "3"])
    parser.add_argument("--sanitize", action="store_true")
    args = parser.parse_args()
    build_flags = ["--quiet"]
    if args.lto_linker is not None:
        build_flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.target is not None:
        build_flags += ["--target", args.target]
    compiler = str(args.compiler.resolve())
    runtime = str(args.runtime.resolve())
    python = str(Path(args.python).resolve()) if "/" in args.python else args.python
    clang = str(Path(args.clang).resolve()) if "/" in args.clang else args.clang
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-classes-") as directory:
        temporary = Path(directory)
        project = temporary / "project"
        shutil.copytree(FIXTURES, project, ignore=shutil.ignore_patterns("__pycache__"))
        verify_upstream_definitions()
        sources = sorted(path.name for path in project.glob("*.py") if not path.name.startswith("_"))
        for relative in [*sources, "imported/main.py", "defaults/main.py"]:
            source = project / relative
            reference = run([python, "-E", str(source)], temporary)
            require_success(reference)
            full = run([compiler, "check", str(source)], temporary)
            if relative == "receiver_override.py":
                # Spare.price contains an intentionally unsupported eval. Full
                # checking visits it, but a Base receiver cannot dispatch there.
                assert full.returncode == 1 and "builtins.eval" in full.stderr, full
            else:
                require_success(full)
            if relative.startswith("private_") or relative == "receiver_override.py":
                require_success(run([compiler, "check", str(source), "--reachable-only"], temporary))
            for level in args.opt_levels:
                executable = temporary / f"{source.parent.name}-{source.stem}-O{level}"
                command = [compiler, "build", str(source), "-o", str(executable),
                           "--runtime", runtime, "--clang", clang, "--opt-level", level]
                command += build_flags
                if args.sanitize:
                    command.append("--sanitize")
                modes = ([], ["--all-definitions"]) if relative == "weak_proxy.py" else ([],)
                for flags in modes:
                    require_success(run(command + flags, temporary))
                    actual = run([str(executable)], temporary)
                    require_success(actual)
                    assert actual.stdout == reference.stdout, (relative, level, flags, actual.stdout, reference.stdout)
                    checks += 1
                executable.unlink()

        checks += check_programs(compiler, temporary, CHECKED)
        rejected = {name: {"main.py": source} for name, source in REJECTED.items()}
        rejected.update(IMPORTED_REJECTIONS)
        for name, files in rejected.items():
            case = temporary / name
            write_files(case, files)
            if name in INVALID_OBJECT_BASES:
                reference = run([python, "-I", str(case / "main.py")], temporary)
                assert reference.returncode and not reference.stdout and "TypeError:" in reference.stderr, name
            modes = [[]]
            if (name in INVALID_OBJECT_BASES or name.startswith(("dataclass_default_", "membership_", "hash_method_", "typed_fields_", "read_mapping_", "sequence_forward_", "free_method_", "int_literal_", "iter_method_", "selector_", "cycle_err_", "publish_err_", "integer_enum_", "incomplete_load_", "tuple_layout_", "init_calls_", "absent_", "fresh_record_", "disabled_hash_", "class_match_", "match_args_", "extend_hint_", "abc_setter_", "abc_overload_", "state_", "prefix_", "slotref_", "slotattr_", "finalclass_"))
                    or name in {"private_raw_attribute", "private_wrong_owner", "private_duplicate"}):
                modes.append(["--reachable-only"])
            for flags in modes:
                result = run([compiler, "check", str(case / "main.py"), *flags], temporary)
                assert result.returncode == 1 and result.stderr, (name, flags, result.stdout, result.stderr)
                assert "panicked" not in result.stderr and "AddressSanitizer" not in result.stderr, (name, flags, result.stderr)
                if name in EXPECTED_DIAGNOSTICS:
                    assert EXPECTED_DIAGNOSTICS[name] in result.stderr, (name, flags, result.stderr)
            checks += 1
    print(f"Passed {checks} class checks ({len(REJECTED) + len(IMPORTED_REJECTIONS)} rejections; optimization levels {args.opt_levels}; ASan={args.sanitize})")


if __name__ == "__main__":
    main()
