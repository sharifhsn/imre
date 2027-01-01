"""Compare closed unions, exact isinstance tests, narrowing, and owned storage with CPython."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from assignments import main

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "unions"

SEQUENCE = """from typing import Sequence
class Point:
    x: int
    def __init__(self, x: int) -> None:
        self.x = x
class Alternate:
    x: int
    def __init__(self, x: int) -> None:
        self.x = x
def show(items: Sequence[Point] | None) -> None:
    if items is not None:
        print(len(items))
"""


RECORD_TEXT = """class Choice:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

"""

SEQUENCE_COPY = """from typing import Sequence
def normalize(opts: Sequence[str]) -> list[str]:
    {body}
    opts.append("done")
    return opts
normalize(["x"])
"""

SEQUENCE_MARKERS = """import collections.abc as cabc
import enum
import typing as t

class Mark(enum.Enum):
    MISSING = object()
    FLAG = object()


MISSING: t.Literal[Mark.MISSING] = Mark.MISSING
FLAG: t.Literal[Mark.FLAG] = Mark.FLAG
Absent: t.TypeAlias = t.Literal[Mark.MISSING]
Needs: t.TypeAlias = t.Literal[Mark.FLAG]

"""

STREAM_PREDICATE = """\
from io import StringIO
from typing import IO, Any, BinaryIO, cast

def probe(file: IO[Any], on_error: bool = False) -> bool:
    try:
        return isinstance(file.read(0), bytes)
    except Exception:
        return on_error

def select(file: IO[Any], flag: bool) -> BinaryIO | None:
    if probe(file):
        return cast(BinaryIO, file)
    return None

select(StringIO(), True)
"""

STREAM_LOOKUP = """\
import io
from typing import IO, Any

def lookup(stream: IO[Any], key: str) -> str | None:
    found = getattr(stream, key, None)
    return found

print(lookup(io.StringIO(), "encoding"))
"""

CALLBACK_CHECK = """from io import StringIO
from typing import Any, BinaryIO, Callable, IO, cast

def reader(stream: IO[Any], default: bool) -> bool:
    try:
        return isinstance(stream.read(0), bytes)
    except Exception:
        return default

def lying(stream: IO[Any], default: bool) -> bool:
    return True

def check(stream: IO[Any], predicate: Callable[[IO[Any], bool], bool]) -> BinaryIO | None:
    if predicate(stream, False):
        return cast(BinaryIO, stream)
    return None

print(check(StringIO(), reader))
"""

WIDER_INPUT = """from io import BytesIO
from typing import Any, IO, TextIO, cast
def read(stream: TextIO) -> str:
    return stream.read(0)
def show(stream: IO[Any]) -> None:
    print(read(cast(TextIO, stream)))
show(BytesIO())
"""

BUFFER_READER = """import io
from typing import BinaryIO
def read(stream: BinaryIO) -> bytes:
    method = getattr(stream, "read1", None)
    if method is not None:
        return method(1)
    return b""
print(read(io.BytesIO()))
"""

GUARDED_STREAMS = """
import io
import typing as t

class Reader:
    def __init__(self, stream: t.BinaryIO) -> None:
        self.label = "one"
        self.inner = stream
    def __getattr__(self, name: str) -> t.Any:
        return getattr(self.inner, name)

class Outer:
    def __init__(self, stream: Reader) -> None:
        self.inner = stream
        self.marker = "two"
    def __getattr__(self, name: str) -> t.Any:
        return getattr(self.inner, name)

"""


RECORD_ARMS = """from __future__ import annotations

from typing import Union

Part = Union["Header", "Token"]


class Header:
    __slots__ = ("number",)

    number: int

    def __init__(self, number: int):
        self.number = number


class Token:
    __slots__ = ("value", "width")

    value: str
    width: int

    def __init__(self, value: str):
        self.value = value
        self.width = len(value)


"""

def invalid_optional_join(test: str = "callable(seed)", later: str = "") -> str:
    body = (FIXTURES / "union_join_nested.py").read_text().split("print(label(")[0]
    body = body.replace("if callable(seed):", f"if {test}:")
    end = '    return build("default")'
    return body.replace(end, later + end) + """for index in range(2):
    try:
        print(label(sample if index else "TEXT"))
    except AttributeError as exc:
        print("missing", str(exc))
"""


REJECTED = {
    "truth_unknown_bool": 'def f(x: str | bool | None) -> bool:\n    if not bool(x): return False\n    return "a" in x\nprint(f(True))',
    "truth_opposite_literal": 'from typing import Literal\ndef f(x: str | Literal[False]) -> bool:\n    if x: return True\n    return "a" in x\nprint(f(False))',
    "truth_false_supplied_true": 'from typing import Literal\ndef f(x: str | Literal[False]) -> bool:\n    if not x: return False\n    return "a" in x\nprint(f(True))',
    "literal_optional_domain": 'from typing import Literal\ndef f(x: Literal["a", None]) -> None: pass\nf("b")',
    "literal_optional_bad_return": 'from typing import Literal\ndef f() -> Literal[None, 2]: return 0\nprint(f())',
    "proved_falsey": '''class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def show(card: Card) -> list[str]:
    return [card.label] if not card.label else []


print(show(Card("é")), show(Card("")), show(Card(None)))
''',
    "proved_prefix": '''class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def clear(card: Card) -> str:
    card.label = None
    return "clear"


def show(card: Card) -> list[str]:
    return [clear(card), card.label] if card.label else []


print(show(Card("é")), show(Card("")), show(Card(None)))
''',
    "proved_branch": '''class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def clear(card: Card) -> str:
    card.label = None
    return "clear"


def show(card: Card) -> list[str]:
    return [card.label] if card.label and clear(card) else []


print(show(Card("é")), show(Card("")), show(Card(None)))
''',
    "proved_distinct": '''class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def show(card: Card, other: Card) -> list[str]:
    return [other.label] if card.label else []


print(show(Card("yes"), Card(None)))
''',
    "proved_prop": '''class Card:
    def __init__(self, label: str | None) -> None:
        self._name = label

    @property
    def label(self) -> str | None:
        saved = self._name
        self._name = None
        print("read", saved)
        return saved


def show(card: Card) -> list[str]:
    return [card.label] if card.label else []


print(show(Card("é")), show(Card("")), show(Card(None)))
''',
    "proved_user": '''class Name:
    def __init__(self, text: str) -> None:
        self.text = text

    def __bool__(self) -> bool:
        print("test", self.text)
        return True


class Card:
    def __init__(self, label: Name | None) -> None:
        self.label = label


def show(card: Card) -> list[Name]:
    return [card.label] if card.label else []


print(len(show(Card(Name("one")))), len(show(Card(None))))
''',
    "proved_walrus": '''class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def show(card: Card) -> list[str]:
    return [(card := Card(None)).label] if card.label else []


print(show(Card("é")), show(Card("")), show(Card(None)))
''',
    "proved_changed": '''class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def clear(card: Card) -> str:
    card.label = None
    return "clear"


def show(card: Card) -> list[str]:
    pieces = [card.label] if card.label else []
    clear(card)
    return [card.label]


print(show(Card("é")), show(Card("")), show(Card(None)))
''',
    "fieldguard_getter": '''class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.a = label
        self.b = other
        self.calls = 0

    @property
    def label(self) -> str | bool:
        self.calls += 1
        print("get", self.calls)
        if self.calls == 1:
            return self.a
        return self.b


def show(entry: Package) -> None:
    value = entry.label if isinstance(entry.label, str) else "-"
    try:
        print(value + "!")
    except TypeError as e:
        print(str(e))


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
''',
    "fieldguard_mutation": '''class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def switch(entry: Package) -> bool:
    entry.label = True
    return True


def show(entry: Package) -> None:
    value = entry.label if isinstance(entry.label, str) and switch(entry) else "-"
    try:
        print(value + "!")
    except TypeError as e:
        print(str(e))


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
''',
    "fieldguard_otherfield": '''class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def show(entry: Package) -> None:
    value = entry.other if isinstance(entry.label, str) else "-"
    try:
        print(value + "!")
    except TypeError as e:
        print(str(e))


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
''',
    "fieldguard_call": '''class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def read(x: Package) -> Package:
    print("read")
    return Package("ok")


def show(entry: Package) -> None:
    value = entry.label if isinstance(read(entry).label, str) else "-"
    try:
        print(value + "!")
    except TypeError as e:
        print(str(e))


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
''',
    "fieldguard_alias": '''class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def show(entry: Package) -> None:
    key = entry
    value = key.label if isinstance(entry.label, str) else "-"
    print(value + "!")


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
''',
    "fieldguard_shadow": '''class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def isinstance(item: str | bool, kind: type[str]) -> bool:
    return True


def show(entry: Package) -> None:
    value = entry.label if isinstance(entry.label, str) else "-"
    try:
        print(value + "!")
    except TypeError as e:
        print(str(e))


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
''',
    "fieldguard_following": '''class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def show(entry: Package) -> None:
    value = entry.label if isinstance(entry.label, str) else "-"
    entry.label = False
    try:
        print(entry.label + value)
    except TypeError as e:
        print(str(e))


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
''',
    "join_unproved": invalid_optional_join("seed is None"),
    "join_incomplete": invalid_optional_join("callable(seed) and False"),
    "join_alternative": invalid_optional_join("isinstance(seed, str)"),
    "join_late": invalid_optional_join(later="    seed = sample\n"),
    "join_walrus": invalid_optional_join(later='    if (seed := sample):\n        print("assigned")\n'),
    "namespace_live": """COUNT = 1
TRUTH = True
for name, value in globals().items():
    if type(value) is int:
        print(name, value)
""",
    "namespace_observed": """COUNT = 1
TRUTH = True
for name, value in list(globals().items()):
    if type(value) is int:
        print(name, value)
print(name, value)
""",
    "namespace_subclasses": """COUNT = 1
TRUTH = True
for name, value in list(globals().items()):
    if isinstance(value, int):
        print(name, value)
""",
    "namespace_earlier": """COUNT = -9
COUNT = 1
TRUTH = True
for name, value in list(globals().items()):
    if type(value) is int:
        print(name, value)
""",
    "namespace_hidden_write": """COUNT = (X := 1)
TRUTH = True
for name, value in list(globals().items()):
    if type(value) is int:
        print(name, value)
""",
    "maybe_multiple": """from typing import Optional
Maybe = tuple[int, Optional[str,]]
print('done')
""",
    "maybe_invalid": """from typing import Optional
Maybe = Optional['chapter.Title[']
print('done')
""",
    "maybe_hash": """from typing import Optional


class Meta(type):
    def __hash__(cls):
        print("hashed")
        return 4


class Anchor(metaclass=Meta):
    pass


Guess = Optional[Anchor]
print("declared")
""",
    "forward_invalid": """from typing import Union

Maybe = Union[str, "module.class"]
print("should not execute")
""",
    "forward_evaluated": """from typing import Union


class Hook:
    def __class_getitem__(cls, item):
        print("hook")
        return str


Expected = Union[Hook[int], bytes]
print("done")
""",
    "frozen_err_store": """def mutate(keys: frozenset[int]) -> None:
    keys.add(7)
mutate(frozenset([2]))
""",
    "frozen_err_writable": """def add_key(values: set[int]) -> None:
    values.add(4)
add_key(frozenset([9]))
""",
    "frozen_err_payload": """def read(keys: frozenset[int] | None) -> bool:
    return keys is not None and 1 in keys
print(read(frozenset(["x"])))
""",
    "frozen_err_callback": """from typing import Callable
def bind(keys: frozenset[int]) -> Callable[[str], bool]:
    return keys.__contains__
print(bind(frozenset([3]))("3"))
""",
    "alias_err_keyword": """from typing import Union
Alias = Union["class", "Leaf"]
print("not reached")
""",
    "alias_err_hash": """from typing import Union
class Meta(type):
    def __hash__(cls):
        print("hash")
        return 1
class Record(metaclass=Meta): pass
Alias = Union[Record, "Other"]
print("after")
""",
    "alias_err_guard": RECORD_ARMS + """def read(value: Part) -> int:
    if isinstance(value, Token):
        return value.number
    return 0
print(read(Token("x")))
""",
    "alias_err_stale": RECORD_ARMS + """def read(value: Part) -> int:
    if isinstance(value, Header):
        value = Token("bad")
        return value.number
    return 0
print(read(Header(2)))
""",
    "alias_err_unguarded": RECORD_ARMS + """def read(value: Part) -> int:
    return value.number
print(read(Token("x")))
""",
    "alias_err_bad_input": RECORD_ARMS + """def read(value: Part) -> int:
    if isinstance(value, Header):
        return value.number
    return value.width
print(read(7))
""",
    "alias_err_invariant": RECORD_ARMS + """def write(values: list[Part]) -> None:
    values.append(Token("x"))
def read(values: list[Header]) -> None:
    write(values)
    print(values[-1].number)
read([Header(1)])
""",
    "alias_err_subclass": RECORD_ARMS + """class SubHeader(Header):
    __slots__ = ("weight",)
    weight: int
    def __init__(self, number: int, weight: int):
        super().__init__(number)
        self.weight = weight


def read(value: Part) -> int:
    if isinstance(value, Header):
        return value.number
    return value.width


print(read(SubHeader(13, 2)))
""",
    "alias_err_custom_truth": RECORD_ARMS.replace(
        "        self.width = len(value)",
        "        self.width = len(value)\n\n    def __bool__(self) -> bool:\n        return False",
    ) + """def read(value: Part) -> bool:
    return bool(value)
print(read(Token("x")))
""",
    "optional_mapping_nested": """\
def key(n: int) -> str:
    return str(n)


def read(data: dict[str, str] | None) -> str:
    return data[key("wrong")]


print(read({"1": "one"}))
""",
    "optional_mapping_wrong_key": """\
def read(data: dict[str, int] | None) -> int:
    return data[3]


print(read({"3": 2}))
""",
    "optional_mapping_wrong_key_test": """\
def present(data: dict[str, int] | None) -> bool:
    return 3 in data


print(present(None))
""",
    "field_or_list_widen_alias": """\
def gather(item: object) -> None:
    items = []
    items.append("one")
    names: list[str] = items
    items.append(item)
    print(names[1])


gather(11)
""",
    "field_or_list_explicit": """\
def show(value: object) -> None:
    parts: list[str] = []
    parts.append("yes")
    parts.append(value)
    try:
        print("|".join(parts))
    except TypeError as exc:
        print(exc)


show(3)
""",
    "field_or_list_nested_failure": """\
def incorrect(n: int) -> list[object]:
    print(n)
    return ["é"]


print(",".join(incorrect("bad")))
""",
    "field_or_list_callback": """\
class Task:
    label: str | None

    def __init__(self, label: str | None):
        self.label = label


def mutate(other: Task) -> None:
    other.label = None


def display(item: Task) -> str:
    shown = "missing"
    if item.label is not None:
        mutate(item)
        shown = item.label
    return shown.upper()


try:
    print(display(Task("hello")))
except AttributeError:
    print("updated")
""",
    "field_or_list_alias_clear": """\
class Task:
    label: str | None

    def __init__(self, label: str | None):
        self.label = label


def display(item: Task) -> str:
    shown = "missing"
    alias = item
    if item.label is not None:
        alias.label = None
        shown = item.label
    return shown.upper()


try:
    print(display(Task("hello")))
except AttributeError:
    print("updated")
""",
    "field_or_list_other_instance": """\
class Task:
    label: str | None

    def __init__(self, label: str | None):
        self.label = label


def display(item: Task) -> str:
    shown = "missing"
    other = Task(None)
    if item.label is not None:
        shown = other.label
    return shown.upper()


try:
    print(display(Task("hello")))
except AttributeError:
    print("updated")
""",
    "field_or_list_custom_property": """\
class Task:
    raw: str | None

    def __init__(self, label: str | None):
        self.raw = label

    @property
    def label(self) -> str | None:
        value = self.raw
        self.raw = None
        return value


def display(item: Task) -> str:
    shown = "missing"
    if item.label is not None:
        shown = item.label
    return shown.upper()


try:
    print(display(Task("hello")))
except AttributeError:
    print("updated")
""",
    "class_factory_wrong_cast": """\
import typing as t


class Menu:
    label: str

    def __init__(self, label: str):
        self.label = label


class Fancy(Menu):
    def __init__(self, label: str):
        super().__init__(label.upper())


class Elsewhere:
    label: str

    def __init__(self, label: str):
        self.label = "elsewhere"


def create(cls: type[Menu] | None, text: str) -> Menu:
    if cls is None:
        cls = t.cast("type[Menu]", Elsewhere)
    return cls(text)


print(create(None, "hello").label)
print(create(Fancy, "blue").label)
""",
    "class_factory_optional_sub": """\
import typing as t


class Menu:
    label: str

    def __init__(self, label: str):
        self.label = label


class Fancy(Menu):
    def __init__(self, label: str, flag: bool = False):
        super().__init__(label.upper())


def create(cls: type[Menu] | None, text: str) -> Menu:
    if cls is None:
        cls = t.cast("type[Menu]", Fancy)
    return cls(text)


print(create(None, "hello").label)
print(create(Fancy, "blue").label)
""",
    "class_factory_wrong_name": """\
from typing import cast


class Menu:
    label: str

    def __init__(self, label: str):
        self.label = label


class Fancy(Menu):
    def __init__(self, label: str):
        super().__init__(label.upper())


def pick(target: str, original: type[Menu]) -> type[Menu]:
    print("replacement")
    return Fancy


def make() -> Menu:
    cast = pick
    chosen: type[Menu] = cast("type[Menu]", Menu)
    return chosen("red")


print(make().label)
""",
    "class_factory_effectful": """\
import typing as t


class Menu:
    label: str

    def __init__(self, label: str):
        self.label = label


class Fancy(Menu):
    def __init__(self, label: str):
        super().__init__(label.upper())


def pick():
    print("type expression")
    return type[Menu]


def create(cls: type[Menu] | None, text: str) -> Menu:
    if cls is None:
        cls = t.cast(pick(), Menu)
    return cls(text)


print(create(None, "hello").label)
print(create(Fancy, "blue").label)
""",
    "checked_loop_nested_call": """\
def get(n: int) -> object:
    print("called", n)
    return [7, 5]


for item in get("wrong"):
    print(item)
""",
    "class_factory_different_keyword": """\
import typing as t


class Menu:
    label: str

    def __init__(self, label: str):
        self.label = label


class Fancy(Menu):
    def __init__(other, color: str):
        super().__init__(color.upper())


def create(cls: type[Menu] | None, text: str) -> Menu:
    if cls is None:
        cls = t.cast("type[Menu]", Menu)
    return cls(label=text)


print(create(None, "hello").label)
try:
    print(create(Fancy, "blue").label)
except TypeError as exc:
    print("rejected", exc)
""",
    "class_factory_receiver_keyword": """\
import typing as t


class Menu:
    label: str

    def __init__(self, label: str, **kwargs: str):
        self.label = label


class Fancy(Menu):
    def __init__(owner, label: str, **kwargs: str):
        super().__init__(label.upper())


def create(cls: type[Menu] | None, text: str) -> Menu:
    if cls is None:
        cls = t.cast("type[Menu]", Menu)
    return cls(text, owner="other")


print(create(None, "hello").label)
try:
    print(create(Fancy, "blue").label)
except TypeError as exc:
    print("rejected", exc)
""",
    "guard_invalidated": """\
class Point:
    x = 123


def examine(p: object, other: object) -> None:
    try:
        if isinstance(p, Point) and (p := other):
            print(p.x)
    except AttributeError:
        print("changed")


examine(Point(), "hi")
""",
    "guard_shadowed": """\
class Point:
    x = 123


def predicate(a: object, b: object) -> bool:
    return True


def examine(p: object, other: object) -> None:
    try:
        isinstance = predicate
        if isinstance(p, other):
            print(p.x)
    except AttributeError:
        print("changed")


examine("hi", "hello")
""",
    "guard_other_arm": """\
class Point:
    x = 123


class Shadow:
    y = 1


def examine(p: object, other: object) -> None:
    try:
        if isinstance(p, (Point, Shadow)):
            print(p.x)
    except AttributeError:
        print("changed")


examine(Shadow(), "hi")
""",
    "guard_rebound": """\
class Point:
    x = 123


def examine(p: object, other: object) -> None:
    try:
        if isinstance(p, Point):
            p = other
            print(p.x)
    except AttributeError:
        print("changed")


examine(Point(), "hi")
""",
    "guard_method_shape": """\
class Ticket:
    value: int

    def __eq__(self, other: object) -> bool:
        print('different equality')
        return True

    def __init__(owner, count: int) -> None:
        owner.value = count


def read(it: object) -> int:
    if isinstance(it, Ticket):
        return it.value
    return -1


t = Ticket(41)
print(read(t), read(3), read(None))
t.value += 1
print(read(t))
""",
    "guard_base": """\
class Reading:
    value = 17


class Sub(Reading):
    value = 23


def examine(v: object) -> None:
    if isinstance(v, Reading):
        print(v.value)


examine(Reading())
examine(Sub())
""",
    "guard_dunder": """\
class Number:
    n: int

    def __init__(self, n: int):
        self.n = n

    def __bool__(self) -> bool:
        print("testing")
        return self.n > 0


def test(value: object) -> bool:
    return bool(value)


print(test(Number(0)), test(Number(2)))
""",
    "guard_optional_sibling": """\
class Item:
    weight: int

    def __init__(self,n: int) -> None:
        self.weight = n


class Leaf(Item):
    marker = 11


def classify(value: object | None) -> int:
    if isinstance(value, Item):
        return value.weight
    return -1


print(classify(Leaf(11)), classify(Item(2)), classify("nothing"))
""",
    "guard_short_exit": """\
class Frame:
    count = 55


def test(x: object | None, flag: bool) -> None:
    try:
        if flag or isinstance(x, Frame):
            print(x.count)
    except AttributeError:
        print("not a frame")


test(None, True)
test(4, True)
test(Frame(), False)
""",
    "guard_classvar": """\
class Line:
    label = "base"

    def __init__(self, name: str) -> None:
        self.label = name


def print_label(value: object) -> None:
    if isinstance(value, Line):
        print(value.label)


print_label(Line("other"))
""",
    "guard_rebind_opaque": """\
class Point:
    x = 113


def test(value: object | None) -> None:
    if isinstance(value, Point):
        if True:
            value = 4
        try:
            print(value.x)
        except AttributeError:
            print("updated")


test(Point())
""",
    "scalar_update_text_ge_int": "def bad(a: str | None) -> bool: return a >= 1\nprint(bad(None))\n",
    "scalar_update_bytes_lt_text": "def bad(a: bytes | None) -> bool: return a < 'a'\nprint(bad(b'a'))\n",
    "scalar_update_object_order": "def bad(a: object | None) -> bool: return a < 3\nprint(bad(None))\n",
    "module_lookup_bad": """
import sys
import errno
from types import ModuleType
def inspect(module: ModuleType | None = None) -> None:
    if module is None:
        module = sys.modules["__main__"]
    print(module.__package__)
inspect(errno)
""",
    "module_lookup_rebound": """
import sys
__package__ = "other"
print(sys.modules["__main__"].__package__)
""",
    "module_lookup_unknown": """
import sys
name = "__main__"
print(sys.modules[name].__name__)
""",
    "module_lookup_shadow": """
import sys
def read(sys: int) -> None:
    print(sys.modules["__main__"].__name__)
read(8)
""",
    "module_lookup_store": """
import sys
sys.modules["__main__"] = 42
print(sys.modules["__main__"].__name__)
""",
    "module_lookup_arbitrary": """
import sys
print(sys.modules["os"].__name__)
""",
    "module_lookup_wrong_member": """
import sys
print(sys.modules["__main__"].EDOM)
""",
    "module_lookup_default": """
import sys
print(getattr(sys.modules["__main__"], "__file__", missing()))
""",
    "module_lookup_illegal_set": """
value: str | None = None
print(value in {None, "abc", missing()})
""",
    "module_lookup_not_proof": """
def bad(value: str | None) -> str:
    if value not in {None, ""}:
        value = None
        return value
    return "ok"
print(bad("yes"))
""",
    "flow_buffer_reject_direct": """
import io
import typing as t
def wrong(f: t.IO[t.Any]) -> t.BinaryIO:
    return t.cast(t.BinaryIO, f)
wrong(io.StringIO())
""",
    "flow_buffer_reject_override": """
import io
import typing as t
class Wrapper(io.TextIOWrapper):
    def __init__(self, raw:t.BinaryIO) -> None:
        super().__init__(raw,"utf-8")
    def write(self, data:bytes) -> int:
        return len(data)

def accepts(f: t.IO[t.Any]) -> bool:
    try:
        f.write(b"")
    except Exception:
        return False
    return True

def bad(f: t.IO[t.Any]) -> t.BinaryIO | None:
    if isinstance(f, Wrapper):
        pass
    if accepts(f):
        return f
    return None
bad(Wrapper(io.BytesIO()))
""",
    "flow_buffer_reject_attribute": """
import io
import typing as t
class Custom(io.TextIOWrapper):
    def __init__(self, stream:t.BinaryIO) -> None:
        super().__init__(stream, "utf8")
        self.color = True
def has(f: t.IO[t.Any]) -> t.BinaryIO | None:
    if isinstance(f, Custom):
        pass
    if hasattr(f, "color"):
        return f
    return None
has(Custom(io.BytesIO()))
""",
    "flow_buffer_reject_narrow": """
import typing as t
import io
def binary(f: t.BinaryIO) -> bool:
    return True
def invoke(action: t.Callable[[t.IO[t.Any]], bool]) -> bool:
    return action(io.StringIO())
print(invoke(binary))
""",
    "flow_buffer_path_exit": """
import os
from pathlib import Path
def wrong(name: str | bytes | Path, flag: bool) -> str:
    if flag:
        name = os.fspath(name)
    if isinstance(name, bytes):
        return ""
    return name
wrong(Path("name"), False)
""",
    "flow_buffer_path_union": """
import os
from pathlib import Path
def wrong(name: str | bytes | Path) -> str:
    return os.path.basename(name)
wrong(b"abc")
""",
    "flow_buffer_path_rebind": """
import os
from pathlib import Path
def wrong(name: str | bytes | Path) -> str:
    name = os.fspath(name)
    name = Path("a")
    return name
wrong("abc")
""",
    "buffer_case_no_test": """
def unsafe(value: object) -> bytes:
    return value
unsafe("other")
""",
    "buffer_case_ambiguous": """
def unsafe(value: object) -> bytes:
    match value:
        case bytes() | bytearray():
            return value
        case _:
            return b""
unsafe(bytearray())
""",
    "buffer_case_failed_guard": """
def unsafe(value: object, flag: bool) -> None:
    match value:
        case bytearray() if flag:
            return
        case _:
            value.append(1)
unsafe(12, False)
""",
    "buffer_case_after": """
def unsafe(value: object) -> None:
    match value:
        case bytearray():
            value.append(1)
    value.append(2)
unsafe(b"bad")
""",
    "buffer_case_keyword": """
def unsafe(value: object) -> None:
    match value:
        case bytes(missing=field):
            print(field)
unsafe(b"")
""",
    "buffer_case_local_shadow": """
def unsafe(value: object, bytearray: int) -> None:
    match value:
        case bytearray():
            print("bad")
unsafe(None, 3)
""",
    "buffer_case_wrong_add": """
def unsafe(value: bytes | bytearray) -> None:
    value += "x"
unsafe(bytearray())
""",
    "buffer_case_optional_add": """
def unsafe(value: bytes | bytearray | None) -> None:
    value += b"z"
unsafe(None)
""",
    "buffer_case_bad_write": """
import io
import typing as t
def unsafe(stream: t.IO[t.Any], value: int) -> None:
    stream.write(value)
unsafe(io.BytesIO(), 7)
""",
    "guard_mixed_slots": """
def limited(first: str | int | None, second: str | int | None) -> str | None:
    if first is None or isinstance(second, str):
        return first
    return None

print(limited(37, "wrong"))
""",
    "guard_walrus_overwrite": """
def invalid(x: str | int | None) -> str | None:
    if x is None or isinstance(x, str) or (x := 1):
        return x
    return None
print(invalid(10))
""",
    "guard_maybe_none": """
def invalid(x: str | int | None) -> str:
    if x is not None and not isinstance(x, str):
        return ""
    return x
print(invalid(None))
""",
    "guard_unreached_scalar": """
def invalid(x: str | int | None) -> str | None:
    if not (x is not None and isinstance(x, str)):
        return x
    return None
print(invalid(3))
""",
    "guard_stream_joint_field": GUARDED_STREAMS + """
def read(f: t.IO[t.Any]) -> None:
    if isinstance(f, (Reader, Outer)):
        print(f.marker)

read(Reader(io.BytesIO()))
""",
    "guard_stream_outside": GUARDED_STREAMS + """
def read(f: t.IO[t.Any]) -> None:
    print(f.inner)
    if isinstance(f, (Reader, Outer)):
        print('wrapped')

read(io.BytesIO())
""",
    "guard_stream_unverified": GUARDED_STREAMS + """
def read(f: t.IO[t.Any]) -> None:
    if hasattr(f, "inner"):
        print(f.inner)

read(io.BytesIO())
""",
    "guard_stream_attribute": 'import io\nprint(hasattr(io.StringIO(), "not_a_member", 3))',
    "guard_stream_attribute_type": 'import io\nprint(hasattr(io.BytesIO(), 123))',
    "stream_method_wrong_size": BUFFER_READER.replace("method(1)", 'method("1")'),
    "stream_method_query": BUFFER_READER.replace('"read1"', '"readable"'),
    "stream_method_missing": BUFFER_READER.replace('"read1"', '"not_read1"'),
    "stream_method_branch": "import io\nfrom typing import Any, BinaryIO, cast\n\n\nclass Proxy:\n    def __init__(self, stream: BinaryIO) -> None:\n        self.data = stream\n\n    def __getattr__(self, name: str) -> Any:\n        return getattr(self.data, name)\n\n    def isatty(self) -> bool:\n        return True\n\n\nclass Holder:\n    def __init__(self, stream: BinaryIO) -> None:\n        if stream.readable():\n            stream = cast(BinaryIO, Proxy(stream))\n        self.proxy = stream\n        self.flag = stream.isatty()\n        self.same = self.proxy is stream\n\n\nsource = io.BytesIO(b\"hello\")\nvalue = Holder(source)\nprint(value.flag, value.same, value.proxy.read(2), source.tell())\n",
    "stream_proof_target": CALLBACK_CHECK + "print(check(StringIO(), lying))\n",
    "stream_proof_flag": CALLBACK_CHECK.replace("predicate(stream, False)", "predicate(stream, True)"),
    "stream_proof_alias": CALLBACK_CHECK + "saved = check\nprint(saved(StringIO(), lying))\n",
    "stream_proof_lambda": CALLBACK_CHECK + "saved = check\nprint(saved(StringIO(), lambda s, d: True))\n",
    "stream_proof_assign": CALLBACK_CHECK.replace("    if predicate", "    predicate = lying\n    if predicate"),
    "stream_proof_handler": CALLBACK_CHECK.replace("return default", "return True"),
    "stream_proof_false": CALLBACK_CHECK.replace("if predicate", "if not predicate"),
    "stream_proof_rebind": CALLBACK_CHECK.replace("return cast", "stream = StringIO()\n        return cast"),
    "stream_proof_text": WIDER_INPUT,
    "stream_proof_binary": WIDER_INPUT.replace("TextIO", "BinaryIO").replace("-> str", "-> bytes"),
    "buffer_selector_alias": STREAM_LOOKUP + 'read = lookup\nprint(read(io.BytesIO(), "buffer"))\n',
    "buffer_selector_dynamic": STREAM_LOOKUP + 'def call(key: str) -> None: print(lookup(io.StringIO(), key))\ncall("name")\n',
    "buffer_selector_rebound": STREAM_LOOKUP.replace("    found", '    key = "buffer"\n    found'),
    "buffer_selector_wrong_return": STREAM_LOOKUP.replace('"encoding"', '"buffer"'),
    "buffer_selector_unchecked": 'import io\nfrom typing import IO, Any, BinaryIO\ndef f(s: IO[Any]) -> BinaryIO: return getattr(s, "buffer", None)\nprint(f(io.StringIO()).read())\n',
    "guard_fallback": STREAM_PREDICATE.replace("if probe(file)", "if probe(file, True)"),
    "guard_keyword": STREAM_PREDICATE.replace("if probe(file)", "if probe(file, on_error=True)"),
    "guard_unknown": STREAM_PREDICATE.replace("if probe(file)", "if probe(file, flag)"),
    "guard_failed": STREAM_PREDICATE.replace("if probe(file)", "if not probe(file)"),
    "guard_unchecked": STREAM_PREDICATE.replace("if probe(file)", "if True"),
    "guard_disjunction": STREAM_PREDICATE.replace("if probe(file)", "if probe(file) or flag"),
    "guard_shadow": STREAM_PREDICATE.replace(
        "def probe",
        "def isinstance(data: str | bytes, kind: type) -> bool: return True\ndef probe",
    ),
    "guard_mutate": STREAM_PREDICATE.replace(
        "return cast", "file = StringIO()\n        return cast",
    ),
    "guard_writer": STREAM_PREDICATE.replace(
        "return isinstance(file.read(0), bytes)", 'file.write(b"x")\n        return True'
    ).replace("return on_error", "return True"),
    "guard_finally": STREAM_PREDICATE.replace(
        "return on_error", "return on_error\n    finally:\n        return True"
    ),
    "io_read_size": 'from typing import IO, Any\ndef f(s: IO[Any]) -> None: s.read("bad")\nimport io\nf(io.StringIO())\n',
    "io_read_extra": 'from typing import IO, Any\ndef f(s: IO[Any]) -> None: s.read(0, 1)\nimport io\nf(io.StringIO())\n',
    "io_write_int": 'from typing import IO, Any\ndef f(s: IO[Any]) -> None: s.write(42)\nimport io\nf(io.StringIO())\n',
    "io_write_unknown": 'from typing import IO, Any\ndef f(s: IO[Any], data: Any) -> None: s.write(data)\nimport io\nf(io.StringIO(), 1)\n',
    "io_write_missing": 'from typing import IO, Any\ndef f(s: IO[Any]) -> None: s.write()\nimport io\nf(io.StringIO())\n',
    "io_data_narrow": 'from typing import IO, Any\ndef f(s: IO[Any]) -> bytes: return s.read(0)\nimport io\nf(io.StringIO())\n',
    "sequence_copy_wrong_value": SEQUENCE_COPY.format(body="opts = [len(opt) for opt in opts]"),
    "sequence_copy_wrong_before": SEQUENCE_COPY.format(body="opts.append('oops')\n    opts = [opt.strip() for opt in opts]"),
    "sequence_copy_escape": SEQUENCE_COPY.format(body="saved = opts\n    opts = [opt.strip() for opt in opts]"),
    "sequence_copy_rhs_alias": SEQUENCE_COPY.format(body="opts = [str(opts.append(opt)) for opt in opts]"),
    "sequence_copy_rhs_filter": SEQUENCE_COPY.format(body="opts = [opt.strip() for opt in opts if opts.append(opt)]"),
    "sequence_copy_closure": SEQUENCE_COPY.format(body="def see() -> str:\n        return opts[0]\n    opts = [opt.strip() for opt in opts]"),
    "sequence_copy_branch": SEQUENCE_COPY.format(body="if opts:\n        opts = [opt.strip() for opt in opts]"),
    "sequence_copy_wrong_source": SEQUENCE_COPY.format(body="opts = [opt.strip() for opt in ('x','y')]"),
    "sequence_copy_store": SEQUENCE_COPY.format(body="opts[0] = \"a\"\n    opts = [opt.strip() for opt in opts]"),
    "sequence_copy_walrus": SEQUENCE_COPY.format(body="opts = [(opts := opt) for opt in opts]"),
    "sequence_copy_marker_items": SEQUENCE_MARKERS + "def show(item: str | cabc.Sequence[str] | Absent | Needs) -> None: pass\nshow([Mark.FLAG])\n",
    "sequence_copy_marker_plain": SEQUENCE_MARKERS + "def show(item: str | cabc.Sequence[str] | Absent | Needs) -> None: pass\nshow((Mark.FLAG,))\n",
    "sequence_copy_marker_other": SEQUENCE_MARKERS + "def show(item: str | cabc.Sequence[str] | Absent | Needs) -> None: pass\nclass Other(enum.Enum):\n    ITEM = object()\nshow(Other.ITEM)\n",
    "sequence_copy_marker_multi": SEQUENCE_MARKERS + "class Other(enum.Enum):\n    ITEM = object()\ndef f(item: cabc.Sequence[str] | Mark | Other) -> None: pass\nf(Other.ITEM)\n",
    "sequence_copy_marker_uncertain": SEQUENCE_MARKERS + "def f(item: str | cabc.Sequence[str] | Absent | Needs) -> str:\n    return item[0]\nprint(f(MISSING))\n",
    "record_text_attribute": RECORD_TEXT + "def show(x: Choice | str) -> int:\n    return x.value\nprint(show(\"x\"))\n",
    "record_text_method": RECORD_TEXT + "def show(x: Choice | str) -> str:\n    return x.strip()\nprint(show(Choice(1)))\n",
    "record_text_unrelated": RECORD_TEXT + "class Different:\n    pass\n\ndef show(x: Choice | str) -> str:\n    return \"\"\nprint(show(Different()))\n",
    "record_text_custom_truth": RECORD_TEXT + "    def __bool__(self) -> bool:\n        return False\n\n\ndef show(x: Choice | str) -> bool:\n    return bool(x)\nprint(show(Choice(1)))\n",
    "record_text_none": RECORD_TEXT + 'def f(item: Choice | str) -> None: pass\nf(None)\n',
    "record_text_bytes": RECORD_TEXT + 'def f(item: Choice | str) -> None: pass\nf(b"x")\n',
    "record_text_invariant": RECORD_TEXT + 'x: list[str] = ["a"]\ny: list[Choice | str] = x\ny.append(Choice(1))\n',
    "record_text_reassign": RECORD_TEXT + 'def f(item: Choice | str) -> str:\n    if isinstance(item, str):\n        item = Choice(2)\n        return item.strip()\n    return "no"\nprint(f("yes"))\n',
    "record_text_unchecked": RECORD_TEXT + 'def f(item: Choice | str) -> Choice: return item\nf("no")\n',
    "record_text_many_owners": RECORD_TEXT + 'class More:\n    pass\ndef f(x: str | Choice | More) -> None: pass\nf("x")\n',
    "sequence_format_spec": """\
from typing import Sequence
def f(seq: Sequence[str]) -> str:
    return "{items:03}".format(items=seq)
""",
    "sequence_format_default": """\
from typing import Sequence
def f(seq: Sequence[str] = ()) -> str:
    return "{items!s}".format(items=seq)
""",
    "sequence_format_escape": """\
from typing import Sequence
class Sink:
    def format(self, items: list[str]) -> None:
        items.append("end")
def f(seq: Sequence[str]) -> None:
    Sink().format(items=seq)
""",
    "sequence_format_shadow": """\
from typing import Sequence
class Sink:
    def format(self, items: list[str]) -> None:
        items.append("end")
def _(text: str) -> Sink:
    return Sink()
def f(seq: Sequence[str]) -> None:
    _("{items!r}").format(items=seq)
""",
    "sequence_format_alias": """\
from typing import Sequence
def f(seq: Sequence[str], fmt: str) -> str:
    x = seq
    x.append("more")
    return fmt.format(items=seq)
""",
    "fixed_integer_bool": "def identity(x: int | str | tuple[int, int]) -> bool: return isinstance(x, bool)\nprint(identity(True))\n",
    "fixed_integer_bools": "def first(x: int | str | tuple[int, int]) -> bool:\n    if isinstance(x, tuple): return isinstance(x[0], bool)\n    return False\nprint(first((True, 1)))\n",
    "fixed_integer_shadow": "def type(x: Exception) -> str: return \"unexpected\"\ntry:\n    raise ValueError(\"bad\")\nexcept Exception as error:\n    print(type(error).__name__)\n",
    "fixed_integer_nomember": "def f(x: int | str | tuple[int, int]) -> None: pass\nf(None)\n",
    "fixed_integer_conflict": "def f(x: tuple[int, int] | tuple[int] | int) -> None: pass\nf((1, 2))\n",
    "fixed_integer_var_tuple": "def f(x: tuple[int, ...] | int | str) -> None: pass\nf((3, 4))\n",
    "fixed_integer_name": "def f(x: tuple[int, int] | str | int) -> str: return x.upper()\nprint(f(1))\n",
    "fixed_integer_layout": "def f(x: tuple[int, str] | str | int) -> None: pass\nf((1,\"yes\"))\n",
    "fixed_integer_wrong": "def f(x: tuple[int, int] | str | int) -> None: pass\nf((1,))\n",
    "fixed_integer_fmt": "def f(fmt: str, x: tuple[int, str]) -> None: print(fmt.format(x=x))\nf(\"{x}\", (1, \"two\"))\n",
    "fixed_integer_unused": "def f(fmt: str, x: str | bytes) -> None: print(fmt.format(x=x))\nf(\"{x}\", b\"text\")\n",
    "group_wrong_text": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f() -> Sequence[str | Mark]: return [1]\n",
    "group_other_enum": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f() -> str | tuple[str | Mark, ...] | Other: return Other.B\n",
    "group_wrong_tuple": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f() -> tuple[str | Mark, ...]:\n    items: list[Other] = [Other.B]\n    return tuple(items)\n",
    "group_unshifted_enum": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f() -> tuple[str | Mark, ...]:\n    items: list[Mark] = [Mark.A]\n    return tuple(items)\n",
    "group_mutable_covariance": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f(items: list[str]) -> Sequence[str | Mark]: return items\n",
    "group_mixed_owner": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f() -> Sequence[str | Sequence[str | Mark] | Other]: return []\n",
    "group_inconsistent_lists": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f() -> list[str | Mark] | list[str | Other]: return []\n",
    "group_unsupported_leaf": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f() -> Sequence[str | Sequence[int | str] | Mark]: return []\n",
    "group_reassign": "from enum import Enum\nfrom typing import Sequence\nclass Mark(Enum):\n    A = \"a\"\nclass Other(Enum):\n    B = \"b\"\ndef f() -> None:\n    a: list[str | tuple[str | Mark, ...] | Mark] = []\n    a.append(Other.B)\n",
    "copy_tail_method": "from collections import deque\nfrom typing import Sequence\ndef f(v: Sequence[str], discard: bool) -> list[str]:\n    v = deque(v)\n    if discard:\n        v = []\n    v.popleft()\n    return list(v)\n",
    "copy_tail_observed": "from collections import deque\nfrom typing import Sequence\ndef f(v: Sequence[str], discard: bool) -> list[str]:\n    v = deque(v)\n    if discard:\n        v = []\n    print(v)\n    return list(v)\n",
    "copy_tail_mutated": "from collections import deque\nfrom typing import Sequence\ndef f(v: Sequence[str], discard: bool) -> list[str]:\n    v = deque(v)\n    if discard:\n        v = []\n    v.append('bad')\n    return list(v)\n",
    "copy_tail_alias": "from collections import deque\nfrom typing import Sequence\ndef f(v: Sequence[str], discard: bool) -> list[str]:\n    v = deque(v)\n    if discard:\n        v = []\n    other = v\n    return list(v)\n",
    "copy_tail_capture": "from collections import deque\nfrom typing import Sequence\ndef f(v: Sequence[str], discard: bool) -> list[str]:\n    v = deque(v)\n    if discard:\n        v = []\n    def old() -> list[str]: return list(v)\n    return list(v)\n",
    "copy_tail_loop": "from collections import deque\nfrom typing import Sequence\ndef f(v: Sequence[str], discard: bool) -> list[str]:\n    v = deque(v)\n    while discard:\n        v = []\n        break\n    return list(v)\n",
    "copy_tail_declared": "from collections import deque\ndef f(discard: bool) -> list[str]:\n    v: deque[str] = deque()\n    if discard:\n        v = []\n    return list(v)\n",
    "copy_tail_helper": "from collections import deque\nfrom typing import Sequence\ndef f(v: Sequence[str], discard: bool) -> list[str]:\n    v = deque(v)\n    def captured() -> list[str]: return list(v)\n    if discard:\n        v = []\n    return list(v)\n",
    "deque_copy_wrong": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    a = deque(a)\n    a.append(1)\n",
    "deque_copy_write": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    a.append('x')\n    a = deque(a)\n",
    "deque_copy_item": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    a[0] = 'x'\n    a = deque(a)\n",
    "deque_copy_conditional": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    if len(a):\n        a = deque(a)\n    a.popleft()\n",
    "deque_copy_capture": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    def old() -> int:\n        return len(a)\n    a = deque(a)\n    print(old())\n",
    "deque_copy_alias": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    other = a\n    a = deque(a)\n    other.append('x')\n",
    "deque_copy_other": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    a = deque(['a'])\n",
    "deque_copy_arity": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    a = deque(a, 2, 3)\n",
    "deque_copy_list": "from collections import deque\nfrom typing import Sequence\ndef f(a: list[str]) -> None:\n    a = deque(a)\n",
    "deque_copy_shadow": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str], deque: int) -> None:\n    a = deque(a)\n    a.append('x')\n",
    "deque_copy_local": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    a = deque(a)\n    deque = 3\n",
    "deque_copy_unbound": "from collections import deque\nfrom typing import Sequence\ndef f(a: Sequence[str]) -> None:\n    a = deque(*a)\n",
    "pathlike_invalid": "import os\ndef read(v: os.PathLike[int]) -> None: pass\n",
    "pathlike_bad_arity": "import os\ndef read(v: os.PathLike[str, bytes]) -> None: pass\n",
    "pathlike_wrong_text": "from os import PathLike\ndef read(v: PathLike[str]) -> None: pass\nread('plain')\n",
    "pathlike_wrong_bytes": "from os import PathLike\ndef read(v: PathLike[bytes]) -> None: pass\nread(b'plain')\n",
    "pathlike_path_as_bytes": "from os import PathLike\nfrom pathlib import Path\ndef read(v: PathLike[bytes]) -> None: pass\nread(Path('plain'))\n",
    "pathlike_wrong_result": "import os\nclass Text:\n    def __fspath__(self) -> str: return 'a'\ndef read(v: os.PathLike[bytes]) -> None: pass\nread(Text())\n",
    "pathlike_raw_bytes_union": "import os\ndef read(v: os.PathLike[str] | os.PathLike[bytes]) -> None: pass\nread(b'file')\n",
    "pathlike_bad_structural": "import os\nclass Fake:\n    def __fspath__(self) -> int: return 1\ndef read(v: os.PathLike[str]) -> None: pass\nread(Fake())\n",
    "pathlike_bad_member": "import os\ndef read(v: str | int | os.PathLike[str]) -> None: pass\nread(b'file')\n",
    "pathlike_bad_guard": "import os\ndef read(v: os.PathLike[str] | str) -> bool: return isinstance(v, os.PathLike[str])\nprint(read('a'))\n",
    "pathlike_rebound": "import os\ndef read(v: os.PathLike[str] | str) -> str:\n    name = v\n    if isinstance(v, str): return name.lower()\n    return 'a'\n",
    "tuple_prefix_unsafe_pair": "def unsafe_pair(x: tuple[str] | tuple[int, str]) -> int:\n    return 1\nprint(unsafe_pair((\"ok\",)))\n",
    "tuple_prefix_equal_width": "def invalid(x: tuple[int, str] | tuple[str, int]) -> None:\n    print(x)\ninvalid((1, \"x\"))\n",
    "tuple_prefix_invalid_order": "def cmp(a: tuple[int] | tuple[int, list[int]], b: tuple[int] | tuple[int, list[int]]) -> bool:\n    return a < b\nprint(cmp((1,), (1, [])))\n",
    "selector_wrong_tag": "class A: pass\ndef read(x: type | A) -> None: pass\nread('str')\n",
    "selector_tuple_values": "class A: pass\ndef read(x: type | A | tuple[type, ...]) -> None: pass\nread((1, 2))\n",
    "selector_other_record": "class A: pass\nclass B: pass\ndef read(x: A | type) -> None: pass\nread(B())\n",
    "selector_record_truth": "class A:\n    def __bool__(self) -> bool: return False\ndef read(x: A | type) -> bool: return bool(x)\nprint(read(A()))\n",
    "selector_access": "class A: pass\ndef read(x: type | A) -> str: return x.__name__\nprint(read(A()))\n",
    "selector_call": "class A: pass\ndef read(x: type | A): return x()\nprint(read(A()))\n",
    "selector_unrelated": "class A: pass\nclass B: pass\ndef read(x: type | A | B) -> None: pass\nread(A())\n",
    "selector_tuple_str": "class A: pass\ndef read(x: type | A | tuple[str, ...]) -> None: pass\nread(('int',))\n",
    "selector_none": "class A: pass\ndef read(x: type | A) -> None: pass\nread(None)\n",
    "sequence_record_wrong": SEQUENCE + "show([Alternate(1)])\n",
    "sequence_record_mixed": SEQUENCE + "show((Point(1), Alternate(2)))\n",
    "sequence_record_write": SEQUENCE.replace("print(len(items))", "items.append(Point(3))") + "show((Point(1),))\n",
    "sequence_record_store": SEQUENCE.replace("print(len(items))", "items[0] = Point(3)") + "show((Point(1),))\n",
    "sequence_mixed": (
        "from typing import Sequence\n"
        + "def take(v: str | Sequence[str] | None) -> None: pass\ntake(('key', 3))\n"
    ),
    "sequence_wrong_list": (
        "from typing import Sequence\n"
        + "def take(v: Sequence[str] | None) -> None: pass\ntake([1, 2])\n"
    ),
    "sequence_write": (
        "from collections.abc import Sequence\n"
        + "def take(v: Sequence[str] | None) -> None:\n"
        + "    if v is not None:\n        v.append('write')\ntake(('key',))\n"
    ),
    "default_wrong_arity": (
        "from typing import Any, Callable\n"
        + "def provider(x: int) -> Any: return x\n"
        + "def read(v: Any | Callable[[], Any] | None) -> None: print(callable(v))\n"
        + "read(provider)\n"
    ),
    "default_unguarded_call": (
        "from typing import Any, Callable\n"
        + "def read(v: Any | Callable[[], Any] | None) -> Any: return v()\nread(1)\n"
    ),
    "default_changed_after_test": (
        "from typing import Any, Callable\n"
        + "def provider() -> Any: return 42\n"
        + "def read(v: Any | Callable[[], Any] | None) -> Any:\n"
        + "    if callable(v):\n        v = False\n        return v()\n    return None\n"
        + "print(read(provider))\n"
    ),
    "default_bound_receiver": (
        "from typing import Any, Callable\n"
        + "class Holder:\n    data: Any | Callable[[], Any] | None\n"
        + "    def __init__(self) -> None: self.data = None\n"
        + "    def get(self) -> Any: return 1\n"
        + "h = Holder()\nh.data = h.get\n"
    ),
    "boolean_text_integer": "def take(value: bool | str) -> None:\n    pass\ntake(1)\n",
    "boolean_text_bytes": "def bad() -> str | bool:\n    return b'x'\n",
    "boolean_text_method": "def bad(value: bool | str) -> str:\n    return value.lower()\n",
    "boolean_text_alias": "texts: list[str] = []\nvalues: list[bool | str] = texts\n",
    "wrong_argument": "def accept(value: str | bytes) -> None:\n    pass\naccept(1)\n",
    "wrong_return": "def bad() -> str | bytes:\n    return 1\n",
    "numeric_import_wrong_return": "from numbers import Number\ndef bad() -> int:\n    return 'wrong'\nprint(bad())\n",
    "numeric_registration": "from numbers import Number\nNumber.register(str)\n",
    "any_parameter_wrong_return": "from typing import Any\ndef bad(value: Any) -> int:\n    return 'wrong'\nprint(bad(3))\n",
    "annotated_text_reassignment": "def bad() -> None:\n    value: str = 'text'\n    value = b'bytes'\n",
    "wrong_store": "value: str | bytes = 'ok'\nvalue = 1\n",
    "none_needs_optional": "value: str | bytes = None\n",
    "optional_argument": "def accept(value: str | bytes) -> None:\n    pass\ndef bad(value: str | None) -> None:\n    accept(value)\n",
    "member_needs_guard": "def bad(value: str | bytes) -> str:\n    return value.decode()\n",
    "invariant_lists": "texts: list[str] = []\nvalues: list[str | bytes] = texts\n",
    "invariant_dicts": "texts: dict[str, str] = {}\nvalues: dict[str, str | bytes] = texts\n",
    "wrong_list_element": "values: list[str | bytes] = [1]\n",
    "wrong_union_list_element": "value: str | list[str] | None = [1]\n",
    "invariant_union_list_member": "items: list[int] = []\nvalue: str | list[str] = items\n",
    "wrong_dictionary_value": "values: dict[str, str | bytes] = {'bad': 1}\n",
    "union_key": "values: dict[str | bytes, int] = {}\n",
    "union_set_element": "values: set[str | bytes] = set()\n",
    "comparison_wrong_return": (
        "def bad(left: str | bytes, right: str | bytes) -> bool:\n"
        "    if left == right:\n"
        "        return 'wrong'\n"
        "    return False\n"
        "print(bad('a', 'a'))\n"
    ),
    "alias_item_fact": "def bad(values: list[str | bytes]) -> str:\n    if isinstance(values[0], bytes):\n        return values[0].decode()\n    return ''\n",
    "walrus_invalidates_fact": "def bad(value: str | bytes) -> str:\n    if isinstance(value, str) and not isinstance((value := b'new'), str):\n        return value + 'bad'\n    return ''\n",
    # len works on both alternatives. The next iteration must still reject a
    # str-only operation after the loop body has rebound the parameter to bytes.
    "loop_invalidates_fact": """def nonempty(text: str) -> bool:
    return len(text) > 0


def bad(value: str | bytes) -> None:
    if isinstance(value, str):
        while nonempty(value):
            value = b'new'
""",
    "branch_may_not_assign": "def bad(value: str | bytes | None) -> str:\n    if isinstance(value, str):\n        result = value\n    elif isinstance(value, bytes):\n        result = value.decode()\n    return result\n",
    "dead_branch_still_checked": "def bad(value: bytes) -> None:\n    if isinstance(value, str):\n        missing()\n",
    "parameterized_isinstance": "print(isinstance([], list[int]))\n",
    "dynamic_isinstance": "name = 'str'\nprint(isinstance('ok', name))\n",
    "keyword_isinstance": "print(isinstance('ok', classinfo=str))\n",
}


LOOKUP_REJECTIONS = {
    name: {"main.py": source, "state_ids/__init__.py": (FIXTURES / "state_ids/__init__.py").read_text()}
    for name, source in {
        "lookup_backedge": """import state_ids
for key in ("PLAY", "PAUSE"):
    for i in range(2):
        print(getattr(state_ids, key))
        key = "MESSAGE"
""",
        "lookup_mixed": """import state_ids
for key in ("PLAY", "MESSAGE"):
    print(getattr(state_ids, key))
""",
        "lookup_missing": """import state_ids
for key in ("PLAY", "OTHER"):
    print(getattr(state_ids, key, 5))
""",
        "lookup_rebind": """import state_ids
state_ids.STOP = 23
print(getattr(state_ids, "STOP"))
""",
        "lookup_conflict": """import state_ids as sign

rows = "A PLAY\\r\\nB\\u001fPAUSE\\x85C\\u2003STOP\\u2028\\nA STOP\\n"
commands = {}
for row in rows.splitlines():
    if row:
        label, member = row.split()
        commands[label] = getattr(sign, member)
commands["A"] = "conflict"
print(commands["A"])
""",
        "lookup_unknown": """import state_ids


def read(key: str) -> int:
    return getattr(state_ids, key)


print(read("PAUSE"))
""",
    }.items()
}


if __name__ == "__main__":
    main(
        fixtures=FIXTURES,
        rejections=REJECTED,
        imported_rejections=LOOKUP_REJECTIONS,
        errors={},
        label="finite union",
        description=__doc__,
    )
