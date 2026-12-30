"""Compare exact callable values, callback pipelines, and ownership with CPython."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from assignments import main

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "callables"
IMPORT = "from typing import Callable\n"
FUNCTION = "def identity(value: int) -> int:\n    return value\n"

TYPEVAR = 'from typing import TypeVar\nT = TypeVar("T")\n'
IDENTITY = "def select(x: T) -> T: return x\n"


MANAGER = "from contextlib import contextmanager\nfrom typing import Iterator\n@contextmanager\n"
BARE = MANAGER + "def manage() -> Iterator[None]:\n    yield\n"


INIT_CALLBACKS = (
    IMPORT
    + "def safe(x: int) -> int: return x + 1\n"
    + "def early(x: int) -> int: return late(x)\n"
    + "def apply(x: int, fn: Callable[[int], int]) -> int:\n"
)
APPLY = INIT_CALLBACKS + "    return fn(x)\n"
LATE = "def late(x: int) -> int: return x + 10\nprint(apply(7, early))\n"


PROJECT = (
    "from typing import Generic, TypeVar, Union\n"
    "A = TypeVar('A')\nB = TypeVar('B')\nT = TypeVar('T')\n"
    "class Converter(Generic[A, B]): pass\n"
    "class ToInt(Converter[int, str]): pass\n"
    "class ToText(Converter[str, str]): pass\n"
    "class WrongInput(Converter[int, bytes]): pass\n"
)
CHOOSE = PROJECT + "def choose(x: T, p: Converter[T, str] | type[T] | None = None) -> T: return x\n"


GUARDED = (
    "class A:\n    def read(self) -> int: return 3\n"
    "def select(flag: bool) -> A | None:\n    if flag: return A()\n    return None\n"
    "saved = select(True)\nmissing = select(False)\n"
)
LATER = "\n\ndef late() -> int: return 2\nprint(late())\n"

CALLBACK_NAMES = (FIXTURES / "callback_names.py").read_text()
BOUNDED_FACTORY = (FIXTURES / "bounded_factory.py").read_text()
FACTORY_RESULT = (FIXTURES / "factory_result.py").read_text()
FACTORY_KEYWORDS = (FIXTURES / "factory_keywords.py").read_text()
PACK_IDENTITY = (FIXTURES / "pack_identity.py").read_text()
PACK_CAPTURE = (FIXTURES / "pack_capture.py").read_text()
ACTION_DECORATOR = (FIXTURES / "action_decorator.py").read_text()


RESULT_HEADER = """\
from typing import Any, Callable, TypeVar
V = TypeVar("V")
class Step:
    def __init__(self, n: int):
        self.n = n
class Runner:
"""


DEFAULT_CALLBACK = """from typing import Callable


def both(encoding: str | None = None, errors: str | None = None) -> str:
    if encoding is None:
        return "none"
    return encoding


def invoke(f: Callable[[], str]) -> str:
    return f()

print(invoke(both))
"""

MAPPING_CALLBACK = """from collections.abc import Callable, Mapping


def one() -> int:
    return 1


def plus(n: int = 3) -> int:
    return n + 10


handlers: Mapping[str, Callable[[], int]] = {"a": one, "b": plus}
print(handlers["a"](), handlers["b"]())
"""


CALLABLE_BOUND = (FIXTURES / "callable_bound.py").read_text()
CALLABLE_BOUND_ALIAS = (FIXTURES / "callable_bound_alias.py").read_text()

WEAK_STREAM = """from collections.abc import MutableMapping
from typing import TextIO
from weakref import WeakKeyDictionary
import io

def check() -> None:
    cache: MutableMapping[TextIO, TextIO] = WeakKeyDictionary()
    key = io.StringIO()
    value = io.StringIO()
    cache[key] = value
    print(cache.get(key) is value)
check()
"""

SHADOW = (
    'def prompt(label: str) -> str:\n    return label.upper()\n\n'
    'def run(flag: bool) -> None:\n'
)


FUNCTION_ATTRIBUTES = """from typing import Any, Callable


def label(fn: Callable[..., Any], entry: str) -> None:
    if not hasattr(fn, "entries"):
        fn.entries = []
    fn.entries.append(entry)


def add(x: int) -> int:
    return x + 1


label(add, "first")
"""


ERASED_GUARD = """from typing import Any


def call(fn: Any) -> Any:
    if callable(fn):
        return fn()
    return "fallback"
"""


CHECKED_FIELD = """from typing import cast


class Row:
    text: str | None

    def __init__(self, text: str | None):
        self.text = text


def clear(r: Row) -> str:
    r.text = None
    print("cleared")
    return "str"


"""


FUNCTION_RING = (FIXTURES / "function_ring.py").read_text().split("def run()")[0]


FUNCTION_ORIGINS = (FIXTURES / "function_origins.py").read_text()


def refused_owner(call: str) -> str:
    return FUNCTION_ORIGINS.replace(
        "    call(value.eval, identity)",
        "    try:\n        " + call + '\n    except AttributeError:\n        print("correctly refused")',
    )


def invalidated_capture(change: str, error: str = "TypeError") -> str:
    prefix = (FIXTURES / "capture_optional_class.py").read_text().split('    return build("doc")')[0]
    return prefix + change + f'''
    return build("doc")


try:
    print(render(None, {{"caption": "one"}}).title)
except {error} as exc:
    print(type(exc).__name__, exc)
'''


REST_BRANCH = (FIXTURES / "kw_pack_reset_branch.py").read_text()
REST_LITERAL = (FIXTURES / "kw_pack_rest_literal.py").read_text()
REST_ROW = (FIXTURES / "kw_pack_rest_row_item.py").read_text()
REST_LOCAL = (FIXTURES / "kw_pack_local_base.py").read_text()
REST_COUNT = REST_LOCAL.replace("return take(**items)", "return len(items)")
REST_MAPPING = (FIXTURES / "kw_pack_spread_basic.py").read_text().replace(
    'return options["limit"]', "return len(options)",
)


KEYWORD_ABSENT = (FIXTURES / "kw_none.py").read_text()
KEYWORD_WRITE = (FIXTURES / "hint_text.py").read_text()

REJECTED = {
    "packwrite_listed": '''def read(*items: str) -> None:
    items = ["x"]
    print(len(items))


read()
read("p","r")
''',
    "packwrite_mixed": '''def read(*items: str) -> None:
    items = ("s", 8)
    print(items[1])


read()
read("p","r")
''',
    "packwrite_incompatible": '''def read(*items: str) -> None:
    items = (2,)
    print(items[0])


read()
read("p","r")
''',
    "packwrite_flag": '''def read(*items: int) -> None:
    items = (True,)
    print(items[0])


read()
read(2,3)
''',
    "packwrite_typed": '''def read(*items: float) -> None:
    items = (1,)
    print(type(items[0]))


read()
read(1.0,3.0)
''',
    "packwrite_chain": '''def read(*items: str) -> None:
    copy = items = ("abc",)
    print(copy is items)


read()
read("p","r")
''',
    "packwrite_default_objs": '''def process(*extra: object) -> None:
    if not extra:
        extra = (3,4)
    print(len(extra), extra[-1], extra[0])
    for value in extra:
        print(value)


process()
process(3,4)
''',
    "relaypack_checked": '''from typing import Any, Callable


def destination(name: int) -> int:
    return name + 3


def relay(callback: Callable[..., Any], /, *args: Any, **kwargs: Any) -> Any:
    return callback(*args, **kwargs)


print(relay(destination, 4))
print(relay(destination, name=2))
''',
    "relaypack_duplicate": '''from typing import Any, Callable


def destination(*items: Any, **opts: Any) -> Any:
    return len(opts)


def relay(callback: Callable[..., Any], /, *args: Any, **kwargs: Any) -> Any:
    return callback(*args, extra=3, **kwargs)


print(relay(destination, tag=1))
try:
    relay(destination, extra=4)
except TypeError as error:
    print(str(error))
''',
    "packed_untyped": '''from typing import Callable, Any


def scale(n: int, size: int = 3, *, bump: int = 7) -> int:
    return n * size + bump


def relay(fn: Callable[..., Any], /, *a: Any, **kw: Any) -> Any:
    return fn(*a, **kw)


print(relay(scale, 4))
print(relay(scale, 5, 7))
print(relay(scale, size=6, n=3))
print(relay(scale, 5, bump=2, size=4))
''',
    "packed_mismatch": '''from typing import Callable, Any


def label(value: str) -> str:
    return value


def relay(fn: Callable[..., Any], /, *a: int, **kw: int) -> Any:
    return fn(*a, **kw)


print(relay(label, 7))
''',
    "packed_prefix": '''from typing import Callable, Any


def f(prefix: int, *rest: int, **extra: int) -> int:
    return prefix + len(rest) + len(extra)


def relay(fn: Callable[..., Any], /, *a: int, **kw: int) -> Any:
    return fn(*a, **kw)


print(relay(f, 1, 2, 3, a=4))
''',
    "boundkeys_other": '''from typing import Any, Callable


def write(label: str = "none", size: int = 3, **extra: Any) -> str:
    return label + ":" + str(size) + "/" + str(len(extra))


def emit(**fields: Any) -> str:
    return write(**fields)


print(emit(label="A"))
try:
    print(emit(label=1))
except TypeError as exc:
    print(str(exc))
''',
    "boundkeys_alias": '''from typing import Any, Callable


def write(label: str = "none", size: int = 3, **extra: Any) -> str:
    return label + ":" + str(size) + "/" + str(len(extra))


def emit(**fields: Any) -> str:
    temp = fields
    temp["label"] = "alias"
    return write(**fields)


print(emit(label="up", priority=2))
print(emit(priority=3))
print(emit(label="down"))
''',
    "boundkeys_callback": '''from typing import Any, Callable


def write(label: str = "none", size: int = 3, **extra: Any) -> str:
    return label + ":" + str(size) + "/" + str(len(extra))


def emit(**fields: Any) -> str:
    return write(**fields)


print(emit(label="up", priority=2))
print(emit(priority=3))
print(emit(label="down"))

def on(fn: Callable[..., str]) -> None:
    print(fn(label="late"))


on(emit)
''',
    "boundkeys_late": '''from typing import Any, Callable


def write(label: str = "none", size: int = 3, **extra: Any) -> str:
    return label + ":" + str(size) + "/" + str(len(extra))


def emit(**fields: Any) -> str:
    def render() -> str:
        return write(**fields)
    print(render())
    fields["label"] = "changed"
    return render()


print(emit(label="up", priority=2))
print(emit(priority=3))
print(emit(label="down"))
''',
    "boundkeys_expression": '''from typing import Any, Callable


def write(label: str = "none", size: int = 3, **extra: Any) -> str:
    return label + ":" + str(size) + "/" + str(len(extra))


def emit(**fields: Any) -> str:
    return write(**fields)


print(emit(label="a" + "b"))
''',
    "keypanel_overwrite": '''from typing import Any


class Panel:
    def __init__(self, title: str, label: str | None = None, prompt: str | bool = False, size: int = 4, **rest: Any) -> None:
        self.title = title
        self.label = label
        self.prompt = prompt
        self.size = size
        self.extra = len(rest)

    def show(self) -> str:
        name = self.label if self.label is not None else "none"
        current = self.prompt
        tag = current if isinstance(current, str) else "-"
        return self.title + "|" + name + "|" + tag + ":" + str(self.size) + "+" + str(self.extra)


def present(title: str, klass: type[Panel] | None = None, **values: Any) -> str:
    if klass is None:
        klass = Panel
    def visit() -> str:
        return klass(title, **values).show()
    print(visit())
    values['prompt'] = True
    return visit()


print(present("one", label="first", priority=7))
print(present("two", prompt="enter", label="second"))
print(present("three"))
''',
    "keypanel_mixed": '''from typing import Any


class Panel:
    def __init__(self, title: str, label: str | None = None, prompt: str | bool = False, size: int = 4, **rest: Any) -> None:
        self.title = title
        self.label = label
        self.prompt = prompt
        self.size = size
        self.extra = len(rest)

    def show(self) -> str:
        name = self.label if self.label is not None else "none"
        current = self.prompt
        tag = current if isinstance(current, str) else "-"
        return self.title + "|" + name + "|" + tag + ":" + str(self.size) + "+" + str(self.extra)


def present(title: str, klass: type[Panel] | None = None, **values: Any) -> str:
    if klass is None:
        klass = Panel
    return klass(title, **values).show()


print(present("one", label="first", priority=7))
print(present("two", prompt="enter", label="second"))
print(present("three"))
print(present("four",label=None))
''',
    "bindtarget_mapped": '''class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


a = Keeper()
opts: dict[str, int] = {"self": 8}
try:
    print(a.observe(**opts))
except TypeError as e:
    print(type(e).__name__, str(e))
''',
    "bindtarget_unbound": '''class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


a = Keeper()
opts: dict[str, int] = {"self": 8}
try:
    print(Keeper.observe(a, self=4))
except TypeError as e:
    print(type(e).__name__, str(e))
''',
    "bindmore_double": '''class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


a = Keeper()
try:
    print(a.observe(**{"self": 1, "self": 2}))
except TypeError as e:
    print(str(e))
''',
    "initbind_cast": '''class Field:
    def __init__(self, **marks: int) -> None:
        self.m = len(marks)


def effect(n: int) -> int:
    print(n)
    return n


items = {'self': effect(1), 'x': effect(2)}
try:
    print(Field(**items).m)
except TypeError as error:
    print(str(error))
except ValueError as error:
    print("value", str(error))
''',
    "initbind_alias": '''class Field:
    def __init__(self, **marks: int) -> None:
        self.m = len(marks)


def effect(n: int) -> int:
    print(n)
    return n


def worker(new: type[Field]) -> None:
    try:
        print(new(self=9).m)
    except TypeError as error:
        print(str(error))
    except ValueError as error:
        print("value", str(error))


worker(Field)
''',
    "initbind_mixed": '''class Field:
    def __init__(self, n: int = 3, **marks: int) -> None:
        self.m = len(marks) + n


def effect(n: int) -> int:
    print(n)
    return n


try:
    print(Field(self=1, n=effect(2)).m)
except TypeError as error:
    print(str(error))
except ValueError as error:
    print("value", str(error))
''',
    "guarded_missingcall": '''from typing import Any, Callable, TypeVar


class Packet:
    def __init__(self, text: str) -> None:
        self.text = text


class Report:
    def __init__(self, title: str) -> None:
        self.title = title
        self.items: list[Packet] = []

    def measure(self, n: int) -> int:
        return n + len(self.items)


def sample(n: int) -> int:
    return n * 3


def show(item: Callable[..., Any]) -> None:
    if isinstance(item, Report):
        print("object", item.title)
    else:
        print("plain", item.__name__)


show(sample)
show(Report("tag"))
''',
    "guarded_notguard": '''from typing import Any, Callable, TypeVar


class Packet:
    def __init__(self, text: str) -> None:
        self.text = text


class Report:
    def __init__(self, title: str) -> None:
        self.title = title
        self.items: list[Packet] = []

    def __call__(self, n: int) -> int:
        return n + len(self.items)


def sample(n: int) -> int:
    return n * 3


def show(item: Callable[..., Any]) -> None:
    if callable(item):
        print("object")
    else:
        print("plain", item.__name__)


show(sample)
show(Report("tag"))
''',
    "guarded_alias_local": '''from typing import Any, Callable, TypeVar


class Packet:
    def __init__(self, text: str) -> None:
        self.text = text


class Report:
    def __init__(self, title: str) -> None:
        self.title = title
        self.items: list[Packet] = []

    def __call__(self, n: int) -> int:
        return n + len(self.items)


def sample(n: int) -> int:
    return n * 3


def show(item: Callable[..., Any]) -> None:
    other = item
    if isinstance(other, Report):
        print("object", other.title)
    else:
        print("plain", other.__name__)


show(sample)
show(Report("tag"))
''',
    "guarded_wrongattr": '''from typing import Any, Callable, TypeVar


class Packet:
    def __init__(self, text: str) -> None:
        self.text = text


class Report:
    def __init__(self, title: str) -> None:
        self.title = title
        self.items: list[Packet] = []

    def __call__(self, n: int) -> int:
        return n + len(self.items)


def sample(n: int) -> int:
    return n * 3


def show(item: Callable[..., Any]) -> None:
    if isinstance(item, Report):
        try:
            print(item.__name__)
        except AttributeError as e:
            print(str(e))
    else:
        print("plain", item.__name__)


show(sample)
show(Report("tag"))
''',
    "guarded_unknown_caught": '''from typing import Any, Callable, TypeVar


class Packet:
    def __init__(self, text: str) -> None:
        self.text = text


class Report:
    def __init__(self, title: str) -> None:
        self.title = title
        self.items: list[Packet] = []

    def __call__(self, n: int) -> int:
        return n + len(self.items)


def sample(n: int) -> int:
    return n * 3


def show(item: Callable[..., Any]) -> None:
    if isinstance(item, Report):
        print("object", item.title)
    else:
        print("plain", item.__name__)


show(sample)
show(Report("tag"))

try:
    show(Packet("other"))
except AttributeError as e:
    print(str(e))
''',
    "guarded_local_caught": '''from typing import Any, Callable, TypeVar


class Packet:
    def __init__(self, text: str) -> None:
        self.text = text


class Report:
    def __init__(self, title: str) -> None:
        self.title = title
        self.items: list[Packet] = []

    def __call__(self, n: int) -> int:
        return n + len(self.items)


def sample(n: int) -> int:
    return n * 3


def show(item: Callable[..., Any]) -> None:
    Report = Packet
    if isinstance(item, Report):
        print("object", item.text)
    else:
        print("plain", item.__name__)


show(sample)
try:
    show(Report("tag"))
except AttributeError as e:
    print(str(e))
''',
    "postguard_mutate": '''from typing import Any, Callable


class Entry:
    def __init__(self, label: str):
        self.label = label


def render(parts: list[Entry] | None = None, title: str | None = None, size: int = 5) -> str:
    text = title if title is not None else "untitled"
    if parts is not None:
        for part in parts:
            text += "|" + part.label
    return text + " " + str(size)


class Tool:
    def __init__(self, theme: str) -> None:
        self.theme = theme
        self.cells: list[Entry] = []

    def __call__(self) -> None:
        print(self.theme)


def store(callback: Callable[..., Any], value: Entry) -> None:
    if isinstance(callback, Tool):
        callback.cells.append(value)
        return
    if not hasattr(callback, "__cargo__"):
        callback.__cargo__ = []
    callback.__cargo__.append(value)


def sample() -> None:
    print("executed")


def gather(f: Callable[..., Any], **opts: Any) -> str:
    if isinstance(f, Tool):
        raise ValueError(f.theme)
    supplied = opts.pop("parts", None)
    fields = supplied if supplied is not None else []
    f = Tool("change")
    try:
        extra = f.__cargo__
    except AttributeError:
        pass
    else:
        del f.__cargo__
        fields.extend(reversed(extra))
    return render(parts=fields)


store(sample, Entry("a"))
store(sample, Entry("b"))
print(gather(sample))
print(gather(sample))
''',
    "postguard_outside": '''from typing import Any, Callable


class Entry:
    def __init__(self, label: str):
        self.label = label


def render(parts: list[Entry] | None = None, title: str | None = None, size: int = 5) -> str:
    text = title if title is not None else "untitled"
    if parts is not None:
        for part in parts:
            text += "|" + part.label
    return text + " " + str(size)


class Tool:
    def __init__(self, theme: str) -> None:
        self.theme = theme
        self.cells: list[Entry] = []

    def __call__(self) -> None:
        print(self.theme)


def store(callback: Callable[..., Any], value: Entry) -> None:
    if isinstance(callback, Tool):
        callback.cells.append(value)
        return
    if not hasattr(callback, "__cargo__"):
        callback.__cargo__ = []
    callback.__cargo__.append(value)


def sample() -> None:
    print("executed")


def gather(f: Callable[..., Any], **opts: Any) -> str:
    supplied = opts.pop("parts", None)
    fields = supplied if supplied is not None else []
    if isinstance(f, Tool):
        raise ValueError(f.theme)
    try:
        extra = f.__cargo__
    except AttributeError:
        pass
    else:
        del f.__cargo__
        fields.extend(reversed(extra))
    return render(parts=fields)


store(sample, Entry("a"))
store(sample, Entry("b"))
print(gather(sample))
print(gather(sample))
''',
    "postguard_wrong": '''from typing import Any, Callable


class Entry:
    def __init__(self, label: str):
        self.label = label


def render(parts: list[Entry] | None = None, title: str | None = None, size: int = 5) -> str:
    text = title if title is not None else "untitled"
    if parts is not None:
        for part in parts:
            text += "|" + part.label
    return text + " " + str(size)


class Tool:
    def __init__(self, theme: str) -> None:
        self.theme = theme
        self.cells: list[Entry] = []

    def __call__(self) -> None:
        print(self.theme)


def store(callback: Callable[..., Any], value: Entry) -> None:
    if isinstance(callback, Tool):
        callback.cells.append(value)
        return
    if not hasattr(callback, "__cargo__"):
        callback.__cargo__ = []
    callback.__cargo__.append(value)


def sample() -> None:
    print("executed")


def gather(f: Callable[..., Any], **opts: Any) -> str:
    if isinstance(f, Tool):
        raise ValueError(f.theme)
    supplied = opts.pop("parts", None)
    fields: list[int] = supplied if supplied is not None else []
    try:
        extra = f.__cargo__
    except AttributeError:
        pass
    else:
        del f.__cargo__
        fields.extend(reversed(extra))
    return str(len(fields))


store(sample, Entry("a"))
store(sample, Entry("b"))
print(gather(sample))
print(gather(sample))
''',
    "kw_alias": KEYWORD_ABSENT.split("def make")[0] + '''def make(**opts: Any) -> str:
    alias = opts
    supplied = alias.pop("parts", None)
    fields = supplied if supplied is not None else []
    fields.append(Entry("added"))
    return render(parts=fields)


items = [Entry("first")]
print(make(parts=items))
print(items[-1].label)
''',
    "kw_wrong_items": KEYWORD_ABSENT.split("def make")[0] + '''def make(**opts: Any) -> str:
    supplied = opts.pop("parts", None)
    fields = supplied if supplied is not None else []
    fields.append(Entry("added"))
    return render(parts=fields)


try:
    print(make(parts=["oops"]))
except AttributeError as exc:
    print(type(exc).__name__, exc)
''',
    "kw_restart": KEYWORD_ABSENT.split("def make")[0] + '''def make(**opts: Any) -> Callable[[], str]:
    def decorate() -> str:
        supplied = opts.pop("parts", None)
        fields = supplied if supplied is not None else []
        opts["parts"] = "again"
        fields.append(Entry("added"))
        return render(parts=fields)

    return decorate


apply = make()
print(apply())
try:
    print(apply())
except AttributeError as exc:
    print(type(exc).__name__, exc)
''',
    "kw_other": KEYWORD_ABSENT.split("def make")[0] + '''def make(**opts: Any) -> str:
    opts["parts"] = "bad"
    supplied = opts.pop("parts", None)
    fields = supplied if supplied is not None else []
    fields.append(Entry("added"))
    return render(parts=fields)


try:
    print(make())
except AttributeError as exc:
    print(type(exc).__name__, exc)
''',
    "hint_alias": KEYWORD_WRITE.split("def package")[0] + '''def package(**cfg: Any) -> str:
    peer = cfg
    peer["label"] = "β"
    return display(**cfg)


print(package())
''',
    "hint_mixed": KEYWORD_WRITE.split("def package")[0] + '''def package(ok: bool, **cfg: Any) -> str:
    if ok:
        cfg["label"] = "a"
    else:
        cfg["count"] = 5
    return display(**cfg)


print(package(True), package(False))
''',
    "hint_mixin": KEYWORD_WRITE.split("def package")[0] + '''def package(**cfg: Any) -> str:
    cfg["visible"] = True
    cfg["count"] = 9
    return display(**cfg)


print(package())
''',
    "hint_dynamic": KEYWORD_WRITE.split("def package")[0] + '''def package(**cfg: Any) -> str:
    key = "label"
    cfg[key] = "result"
    return display(**cfg)


print(package())
''',
    "hint_second": KEYWORD_WRITE.split("def package")[0] + '''def package(**cfg: Any) -> str:
    cfg["label"] = "x"
    return display(**cfg)


print(package(), package(count=77))
''',
    "hint_escape": KEYWORD_WRITE.split("def package")[0] + '''def package(**cfg: Any) -> str:
    cfg["label"] = "x"
    return display(**cfg)


def use(query: Callable[..., str]) -> None:
    print(query(count=8))


print(package())
use(package)
''',
    "hint_restored": KEYWORD_WRITE.split("def package")[0] + '''def package(**cfg: Any) -> Callable[[], str]:
    def next_value() -> str:
        if cfg.get("label") is None:
            cfg["label"] = "x"
        else:
            cfg["label"] = None
        return display(**cfg)
    return next_value


apply = package()
print(apply(), apply(), apply())
''',
    "hint_unpacking": KEYWORD_WRITE.split("def package")[0] + '''def package(**cfg: Any) -> str:
    cfg["label"] = "a"
    return display(**cfg, **{"count": 77})


print(package())
''',
    "kw_pack_reset_bad_type": REST_BRANCH.replace("**options: int", "**options: str").replace(
        "value=9", 'value="str"',
    ),
    "kw_pack_rest_flag": REST_LITERAL.replace('{"n": 0}', '{"n": True}'),
    "kw_pack_rest_hidden": REST_LITERAL.replace('opts = {"n": 0}', 'opts["n"] = 6 if not flag else True'),
    "kw_pack_rest_key": REST_LITERAL.replace('{"n": 0}', "{1: 8}").replace('str(opts["n"])', "str(len(opts))"),
    "kw_pack_rest_key_write": REST_LITERAL.replace('opts = {"n": 0}', "opts[3] = 6").replace(
        'str(opts["n"])', "str(len(opts))",
    ),
    "kw_pack_rest_string": REST_LITERAL.replace('{"n": 0}', '{"n": "no"}'),
    "kw_pack_rest_mismatch": REST_LITERAL.replace('{"n": 0}', '{"n": 4.75}'),
    "kw_pack_rest_row_wrong": REST_ROW.replace("[0] = 6", "[0] = False"),
    "kw_pack_rest_row_store_bad": REST_ROW.replace('opts["n"][0] = 6', 'opts = {"n": [True]}'),
    "kw_pack_local_bad": REST_COUNT.replace("value=5", 'value="bad"'),
    "kw_pack_local_badflag": REST_COUNT.replace("value=5", "value=True"),
    "kw_pack_local_noannotation": REST_COUNT.replace("**items: int", "**items").replace("value=5", "value=2"),
    "kw_pack_local_retbad": REST_LOCAL.replace("return take(**items)", 'return "invalid"'),
    "kw_pack_local_itemflag": REST_COUNT.replace("return len(items)", 'items["value"] = True\n        return len(items)'),
    "kw_pack_local_itemwrong": REST_COUNT.replace("return len(items)", 'items["item"] = "no"\n        return len(items)'),
    "kw_pack_spread_wrong": REST_MAPPING.replace("dict[str, int]", "dict[str, str]").replace(
        '{"limit": 9}', '{"limit": "π"}',
    ),
    "kw_pack_spread_flag": REST_MAPPING.replace("dict[str, int]", "dict[str, bool]").replace(
        '{"limit": 9}', '{"limit": True}',
    ),
    "optional_capture_delete": invalidated_capture("    del target", "NameError"),
    "optional_capture_handler": invalidated_capture(
        "    try:\n        raise ValueError('test')\n    except ValueError as target:\n        print('handler')",
        "NameError",
    ),
    "optional_capture_loop": invalidated_capture("    for target in [None]:\n        print('next')"),
    "optional_capture_walrus": invalidated_capture("    if (target := None) is None:\n        print('reset')"),
    "optional_capture_branch": invalidated_capture("    if len(args):\n        target = None"),
    "optional_capture_finally": invalidated_capture(
        "    try:\n        print('using')\n    finally:\n        target = None"
    ),
    "metadata_owner_wrong_order": refused_owner("call(value.eval, identity)").replace(
        "send(other=operation, owner=destination)", "send(owner=operation, other=destination)"
    ),
    "metadata_owner_bad_second": refused_owner(
        "call(value.eval, identity)\n        call(identity, value.eval)"
    ),
    "metadata_owner_poison": refused_owner("call(value.eval, identity)").replace(
        '    write(owner, "ready")', '    owner = other\n    write(owner, "ready")'
    ),
    "metadata_owner_exposed": refused_owner(
        "call(value.eval, identity)\n        alias = call\n        alias(identity, value.eval)"
    ),
    "function_attr_bad_result": FUNCTION_RING + """def run() -> None:
    watch = configure(advance, twice)
    advance.hooks[0].action = str
    inspect_fn(advance)
    alive(watch)
    del advance.hooks
    alive(watch)


run()
""",
    "function_attr_bound_owner": FUNCTION_RING + """class Multiplier:
    def __init__(self, factor: int):
        self.factor = factor

    def step(self, x: int) -> int:
        return self.factor * x


def run() -> None:
    try:
        configure(Multiplier(3).step, advance)
    except AttributeError:
        print("bound")


run()
""",
    "erased_map_self_reference": """
from typing import Any


def main() -> None:
    table: dict[str, Any] = {}
    table["x"] = table
    print(len(table))


main()
""",
    "erased_map_wrong_storage": """
from typing import Any


def update(values: dict[str, Any]) -> None:
    values["k"] = "wrong"


def run() -> None:
    table: dict[str, int] = {"k": 1}
    update(table)
    print(table["k"])


run()
""",
    "erased_identity_unknown": """
from typing import Any


def count() -> int:
    print("count")
    return 42


def title() -> str:
    print("title")
    return "snow 雪"


def check(x: Any, y: Any) -> None:
    print(x is y)


check(count, count)
check(count, title)
""",
    "optional_call_wrong_type": """
class Outlet:
    value: str

    def __init__(self, value: str):
        self.value = value

    def echo(self, n: int) -> str:
        return self.value * n

    @property
    def display(self) -> str:
        print("property")
        return self.value.upper()


def get(active: bool) -> Outlet | None:
    print("get", active)
    if active:
        return Outlet("é")
    return None


def number() -> int:
    print("number")
    return 2


try:
    print(get(True).echo("wrong"))
except TypeError as error:
    print(error)
""",
    "erased_incompatible_union": ERASED_GUARD + """
from typing import Callable


def left() -> Any:
    return 11


def typed(item: Any | Callable[[int], Any] | None) -> Any:
    if callable(item):
        return item(7)
    return None


def pass_on(x: Any) -> Any:
    return typed(x)


try:
    print(pass_on(left))
except TypeError as exc:
    print(exc)
""",
    "erased_replaced_guard": ERASED_GUARD + """
def fake(value: Any) -> bool:
    return True


def bad(fn: Any) -> Any:
    callable = fake
    if callable(fn):
        return fn()
    return 0


try:
    print(bad(0))
except TypeError as exc:
    print(exc)
""",
    "erased_invalid_arity": ERASED_GUARD + """
def typed(k: int) -> int:
    return k


try:
    print(call(typed))
except TypeError as exc:
    print(exc)
""",
    "erased_unproven_receiver": ERASED_GUARD + """
class B:
    def __init__(self, k: int):
        self.k = k

    def emit(self) -> int:
        return self.k


print(call(B(4).emit))
""",
    "erased_closure": ERASED_GUARD + """
def hidden(k: int) -> None:
    def make() -> int:
        return k + 1
    print(call(make))


hidden(3)
""",
    "erased_walrus": ERASED_GUARD + """
def left() -> Any:
    return 11


def replace(fn: Any) -> None:
    if callable(fn) and (fn := "different"):
        print(fn())


try:
    replace(left)
except TypeError as exc:
    print(exc)
""",
    "cast_field_second_read": CHECKED_FIELD + """
def extract(r: Row) -> str:
    if r.text is not None:
        old = cast("str", r.text)
        clear(r)
        print(old)
        return cast("str", r.text)
    return "empty"


print(extract(Row("ok")), extract(Row(None)))
""",
    "cast_field_effect": CHECKED_FIELD + """
def extract(r: Row) -> str:
    if r.text is None:
        return "empty"
    return cast(clear(r), r.text)


print(extract(Row("ok")), extract(Row(None)))
""",
    "cast_field_other_receiver": CHECKED_FIELD + """
def extract(r: Row) -> str:
    x = Row(None)
    if r.text is None:
        return "empty"
    return cast("str", x.text)


print(extract(Row("ok")), extract(Row(None)))
""",
    "cast_field_property": """
from typing import cast


class Row:
    original: str | None

    def __init__(self, text: str | None):
        self.original = text

    @property
    def text(self) -> str | None:
        value = self.original
        self.original = None
        return value


def clear(r: Row) -> str:
    r.original = None
    print("cleared")
    return "str"


def extract(r: Row) -> str:
    if r.text is None:
        return "empty"
    return cast("str", r.text)


print(extract(Row("ok")), extract(Row(None)))
""",
    "metadata_bound": IMPORT + FUNCTION + """
class Base:
    def __init__(self, value: int):
        self.value = value

    def run(self, x: int) -> int:
        return x + self.value


def see(fn: Callable[[int], int]) -> None:
    print(fn.__name__)


see(identity)
see(Base(3).run)
""",
    "metadata_partial": IMPORT + FUNCTION + """
from functools import partial


def bind(a: int, b: int) -> int:
    return a - b


def see(fn: Callable[[int], int]) -> None:
    print(fn.__doc__)


see(identity)
see(partial(bind, 5))
""",
    "list_record_conflict": (FIXTURES / "function_records.py").read_text() + """

def foreign(handler: Callable[..., Any], text: str) -> None:
    handler.labels = []
    handler.labels.append(text)


foreign(title, "unrelated")
print(title.labels[0])
""",
    "function_list_conflict": FUNCTION_ATTRIBUTES + """
def mark(fn: Callable[..., Any], x: bytes) -> None:
    fn.entries.append(x)


mark(add, b"other")
""",
    "function_list_wrong_append": FUNCTION_ATTRIBUTES + 'add.entries.append(b"wrong")\n',
    "function_list_unknown": FUNCTION_ATTRIBUTES + "print(add.missing)\n",
    "function_list_wrong_owner": FUNCTION_ATTRIBUTES + 'label("value", "another")\n',
    "function_doc_write": FUNCTION_ATTRIBUTES + 'add.__doc__ = "new"\n',
    "shadow_err_before": SHADOW + "    print(prompt(\"before\"))\n    prompt = \"local\"\n    print(prompt)\nrun(False)\n",
    "shadow_err_rhs": SHADOW + "    prompt = prompt(\"before\")\n    print(prompt)\nrun(False)\n",
    "shadow_err_conditional": SHADOW + "    if flag:\n        prompt = \"later\"\n    print(prompt)\nrun(False)\n",
    "shadow_err_shadowed_call": SHADOW + "    prompt = \"local\"\n    print(prompt(\"wrong\"))\nrun(False)\n",
    "shadow_err_global": SHADOW + "    global prompt\n    prompt = \"changed\"\n    print(prompt)\nrun(False)\n",
    "shadow_err_bad_rebind": SHADOW + "    prompt = \"local\"\n    prompt = 1\n    print(prompt)\nrun(False)\n",
    "stream_cache_key_type": WEAK_STREAM.replace("key = io.StringIO()", "key = io.BytesIO()"),
    "stream_cache_value_type": WEAK_STREAM.replace("value = io.StringIO()", "value = io.BytesIO()"),
    "stream_cache_key_lookup": WEAK_STREAM.replace("cache.get(key)", "cache.get(io.BytesIO())"),
    "stream_cache_value_rebind": WEAK_STREAM.replace("print(cache.get(key) is value)", "cache[key] = 42"),
    "stream_cache_nullable": """import sys
from typing import TextIO

def use(stream: TextIO) -> None:
    stream.write("bad")
def store(stream: TextIO | None) -> None:
    sys.stdout = stream
store(None)
use(sys.stdout)
""",
    "stream_cache_late_store": """import sys
from typing import TextIO

def use(stream: TextIO) -> None:
    stream.write("bad")
def call() -> None:
    use(sys.stdout)
sys.stdout = None
call()
""",
    "typevar_callback_value": CALLABLE_BOUND.replace("relay(show)", "relay(42)"),
    "typevar_callback_arity": CALLABLE_BOUND.replace("t.Callable[..., t.Any]", "t.Callable[..., t.Any, str]"),
    "typevar_callback_layout": CALLABLE_BOUND.replace("t.Callable[[int], str]", "t.Callable[[str], str]").replace("call(value)", "call(str(value))"),
    "typevar_callback_effect": CALLABLE_BOUND.replace('"t.Callable[..., t.Any]"', 'print("bad") or t.Callable[..., t.Any]'),
    "typevar_callback_missing": CALLABLE_BOUND.replace("t.Callable[..., t.Any]", "other.Callable[..., t.Any]"),
    "typevar_callback_result": CALLABLE_BOUND.replace("t.Callable[..., t.Any]", "t.Callable[..., t.NoReturn]"),
    "typevar_callback_rebound": CALLABLE_BOUND_ALIAS.replace("F = Parameter", "Action = int\nF = Parameter"),
    "typevar_callback_module": CALLABLE_BOUND.replace("F = t.TypeVar", "import os as native\nF = t.TypeVar").replace("t.Callable[..., t.Any]", "native.Callable[..., t.Any]"),
    "typevar_callback_mixed": CALLABLE_BOUND.replace(
        "print(apply(relay(show), 8))",
        'def alternate(x: str) -> str: return x + "!"\nprint(apply(relay(show), 8))\nprint(apply(relay(alternate), 9))',
    ),
    "typevar_callback_runtime": CALLABLE_BOUND + "print(F.__bound__)\n",
    "mapping_callback_wrong_value": MAPPING_CALLBACK.replace('"a": one', '"a": 42'),
    "mapping_callback_wrong_key": MAPPING_CALLBACK.replace('"a": one', '42: one'),
    "mapping_callback_result": MAPPING_CALLBACK.replace("Callable[[], int]", "Callable[[], str]"),
    "mapping_callback_argument": MAPPING_CALLBACK.replace("Callable[[], int]", "Callable[[int], int]"),
    "mapping_callback_assignment": MAPPING_CALLBACK + 'handlers["a"] = plus\n',
    "mapping_callback_delete": MAPPING_CALLBACK + 'del handlers["a"]\n',
    "mapping_callback_bound_alias": """from collections.abc import Callable, Mapping


def one() -> int:
    return 1


def plus(n: int = 3) -> int:
    return n + 10


class Holder:
    def read(self) -> int:
        return 8


def run() -> None:
    holder = Holder()
    owner: dict[str, Callable[[], int]] = {"a": one}
    view: Mapping[str, Callable[[], int]] = owner
    alias = owner
    alias["a"] = holder.read
    print(view["a"]())


run()
""",
    "mapping_callback_capture": """from collections.abc import Callable, Mapping


def one() -> int:
    return 1


def plus(n: int = 3) -> int:
    return n + 10


def run(value: int) -> None:
    def read() -> int:
        return value

    view: Mapping[str, Callable[[], int]] = {"a": read}
    print(view["a"]())


run(8)
""",
    "default_callback_required": DEFAULT_CALLBACK.replace("encoding: str | None = None", "encoding: str | None"),
    "default_callback_keyword": DEFAULT_CALLBACK.replace("encoding: str | None = None", "*, encoding: str | None"),
    "default_callback_argument": DEFAULT_CALLBACK.replace("Callable[[], str]", "Callable[[int], str]").replace("return f()", "return f(1)"),
    "default_callback_result": DEFAULT_CALLBACK.replace("[[], str]) -> str", "[[], int]) -> int"),
    "default_callback_prefix": DEFAULT_CALLBACK.replace("encoding:", "*, encoding:").replace("Callable[[], str]", "Callable[[str | None], str]").replace("return f()", "return f(None)"),
    "default_callback_type": DEFAULT_CALLBACK.replace("encoding: str | None = None", "encoding: str | None = 3"),
    "default_callback_async": DEFAULT_CALLBACK.replace("def both(", "async def both("),
    "default_callback_extra": DEFAULT_CALLBACK.replace("Callable[[], str]", "Callable[[str, str, str], str]").replace("return f()", 'return f("a", "b", "c")'),
    "default_callback_mutable": DEFAULT_CALLBACK.replace("errors: str | None = None", "errors: list[str] = []"),
    "cb_erase_wrong": RESULT_HEADER + """\
    def take(self, fn: Callable[..., V]) -> Any | V:
        g: Callable[[int], int] = fn
        return g(3)
def wrong(s: str) -> str: return s
print(Runner().take(wrong))
""",
    "cb_erase_int": RESULT_HEADER + """\
    def take(self, fn: Callable[..., V]) -> Any | V:
        g: Callable[[int], int] = fn
        return g(3)
print(Runner().take(9))
""",
    "cb_erase_nested": RESULT_HEADER + """\
    def take(self, fn: Callable[..., V]) -> list[V]:
        g: Callable[[int], int] = fn
        return g(3)
""",
    "cb_erase_direct": RESULT_HEADER + """\
    def take(self, fn: Callable[..., V]) -> V:
        g: Callable[[int], int] = fn
        return g(3)
""",
    "cb_erase_unsupported": RESULT_HEADER + """\
    def take(self, fn: Callable[..., V]) -> Any | V:
        return fn(3)
""",
    "cb_erase_bounded": """\
from typing import Any, Callable, TypeVar
V = TypeVar("V", bound=int)
class Step:
    def __init__(self, n: int):
        self.n = n
class Runner:
    def take(self, fn: Callable[..., V]) -> Any | V:
        g: Callable[[int], int] = fn
        return g(3)
""",
    "cb_erase_shadow": RESULT_HEADER + """\
    V = 1
    def take(self, fn: Callable[..., V]) -> Any | V:
        g: Callable[[int], int] = fn
        return g(3)
""",
    "cb_erase_no_var": RESULT_HEADER + """\
    def take(self, fn: Callable[..., Any]) -> Any | V:
        g: Callable[[int], int] = fn
        return g(3)
""",
    "cb_erase_twice": RESULT_HEADER + """\
    def take(self, fn: Callable[..., V], other: Callable[..., V]) -> Any | V:
        g: Callable[[int], int] = fn
        return g(3)
""",
    "cb_erase_late": """\
from typing import Any, Callable, TypeVar
class Step:
    def __init__(self, n: int):
        self.n = n
class Runner:
    def take(self, fn: Callable[..., V]) -> Any | V:
        g: Callable[[int], int] = fn
        return g(3)
V = TypeVar("V")
""",
    "action_bound_shadow": ACTION_DECORATOR.replace("    def wrap", "    F = 7\n    def wrap"),
    "action_bound_param": ACTION_DECORATOR.replace("make()", "make(F: int = 1)", 1),
    "action_bound_expression": ACTION_DECORATOR.replace("Action | Step", "Action | Step(3)"),
    "action_bound_unbound": ACTION_DECORATOR.replace("Action | Step", "Action | Unknown"),
    "action_bound_concrete": ACTION_DECORATOR.replace("Callable[..., Any]", "Callable[[int], int]"),
    "action_bound_repeat": ACTION_DECORATOR.replace("Action | Step", "Step | Step"),
    "action_bound_late": ACTION_DECORATOR.replace("Action = Callable[..., Any]\n", "").replace(
        "def run", "Action = Callable[..., Any]\n\ndef run"
    ),
    "action_bound_mixed": ACTION_DECORATOR + (
        "def other(text: str) -> str:\n    return text\nprint(invoke(relay(other)))\n"
    ),
    "action_bound_integer": ACTION_DECORATOR.replace("relay(run)", "relay(3)"),
    "callback_name_integer": CALLBACK_NAMES.replace("apply(increment)", "apply(5)"),
    "callback_name_bad_return": CALLBACK_NAMES.replace("t.Callable[..., t.Any]", "t.Callable[..., int]"),
    "callback_name_shadow": CALLBACK_NAMES.replace("AnyCallback =", "t = 1\nAnyCallback ="),
    "callback_name_effect": CALLBACK_NAMES.replace("t.Callable[..., t.Any]", 't.Callable[..., print("effect")]'),
    "callback_name_signature": CALLBACK_NAMES.replace("t.Callable[[int], int]", "t.Callable[[str], int]").replace("fn(7)", 'fn("x")'),
    "callback_name_unsafe": CALLBACK_NAMES.replace("if callable(name):", "if name is not None:"),
    "callback_name_unguarded": CALLBACK_NAMES.replace("return len(name)", "return name(1)"),
    "bounded_factory_wrong_class": BOUNDED_FACTORY.replace("make(7, Derived)", "make(7, int)"),
    "bounded_factory_wrong_input": BOUNDED_FACTORY.replace("echo(Derived(2))", "echo(2)"),
    "bounded_factory_wrong_result": BOUNDED_FACTORY.replace("return row", "return 7"),
    "bounded_factory_late": BOUNDED_FACTORY.replace('Row = TypeVar("Row", bound=Record)', "").replace(
        "print(make(", 'Row = TypeVar("Row", bound=Record)\nprint(make('
    ),
    "bounded_factory_name": BOUNDED_FACTORY.replace('TypeVar("Row"', 'TypeVar("Other"'),
    "bounded_factory_bound_effect": BOUNDED_FACTORY.replace("bound=Record", "bound=print(4)"),
    "bounded_factory_rebind": BOUNDED_FACTORY + "Row = int\n",
    "factory_result_wrong_class": FACTORY_RESULT.replace("return item\n", "return 4\n"),
    "factory_result_unguarded": FACTORY_RESULT.replace("if isinstance(item, Record):", "if True:"),
    "factory_result_capture_rebound": FACTORY_RESULT.replace("    return build", "    item = Record(4)\n    return build"),
    "factory_keyword_bad_value": FACTORY_KEYWORDS.replace("x=trace(5)", "x='wrong'"),
    "factory_keyword_extra_positional": FACTORY_KEYWORDS.replace("cls(trace(1),", "cls(8, trace(1),"),
    "factory_keyword_rest_type": FACTORY_KEYWORDS.replace("two=trace(6)", "two='bad'"),
    "factory_keyword_duplicate": FACTORY_KEYWORDS.replace("cls(trace(1),", "cls(trace(1), x=9,"),
    "typed_pack_item": PACK_IDENTITY.replace('forward("alone")', "forward(1)"),
    "typed_pack_element": PACK_IDENTITY.replace("second: tuple[str", "second: tuple[int"),
    "typed_pack_as_list": PACK_CAPTURE.replace("tuple[str, ...]", "list[str]"),
    "typed_pack_rebound": PACK_CAPTURE.replace("    return build", '    args = ("z",)\n    return build'),
    "typed_pack_list": (FIXTURES / "pack_factory.py").read_text().replace("Sequence[str]", "list[int]"),
    "factory_result_bad_tuple": FACTORY_RESULT.replace("return build", "return (build,)"),
    "factory_keyword_override": FACTORY_KEYWORDS.replace(
        "    pass", "    def __init__(self, x: int) -> None:\n        super().__init__(x)"
    ),
    "factory_live_key_type": (FIXTURES / "constructor_mapping.py").read_text().replace(
        "cls: type[Settings], attrs: dict[str", "cls: type[Settings], attrs: dict[int"
    ),
    "factory_boxed_unsupported": (FIXTURES / "boxed_note.py").read_text().replace(", slots=True", ""),
    "function_var_project_bad_guard": (
        PROJECT + "def f(p: type[T] | None = None) -> T | None:\n"
        + "    if p is None: return None\n    return 'bad'\nprint(f(), f(ToInt))\n"
    ),
    "function_var_project_guard_tail": (
        PROJECT + "def f(p: type[T] | None = None) -> T | None:\n"
        + "    if p is None: return None\n    return undefined\nprint(f(), f(ToInt))\n"
    ),
    "function_var_project_binding": CHOOSE + "print(choose(1, ToText()))\n",
    "function_var_project_fixed": CHOOSE + "print(choose(1, WrongInput()))\n",
    "function_var_project_unrelated": CHOOSE + "class Other: pass\nprint(choose(1, Other()))\n",
    "function_var_project_scalar": CHOOSE + "print(choose(1, 4))\n",
    "function_var_project_class": CHOOSE + "print(choose(ToText(), ToInt))\n",
    "function_var_project_result": PROJECT + "def f(p: Converter[T, str]) -> T: return 'no'\nprint(f(ToInt()))\n",
    "function_var_project_not_class": PROJECT + "def f(p: type[T]) -> T: return p\nprint(f(ToInt()))\n",
    "function_var_project_not_parent": PROJECT + "def f(p: Converter[T, str]) -> T: return 1\nprint(f(ToInt))\n",
    "function_var_project_bad_arity": PROJECT + "def f(p: Converter[T]) -> T: return 1\nprint(f(ToInt()))\n",
    "function_var_project_only_absent": PROJECT + "def f(p: type[T] | None = None) -> T: return 1\nprint(f())\n",
    "function_var_project_inverse": PROJECT + "def f(p: Union[type[T], Converter[T, str]]) -> T: return 1\nprint(f(ToText()))\n",
    "function_var_project_shadowed": PROJECT + "type = int\ndef f(p: type[T]) -> T: return 1\nprint(f(ToInt))\n",
    "init_callback_same_stmt": APPLY + "print(apply(1, early), apply(2, safe))\n" + LATE,
    "init_callback_reverse": APPLY + "print(apply(1, safe), apply(2, early))\n" + LATE,
    "init_callback_direct": APPLY + "print(apply(1, late))\n" + LATE,
    "init_callback_keyword": APPLY + "print(apply(fn=early, x=2))\n" + LATE,
    "init_callback_permutation": (
        APPLY
        + "def first(a: Callable[[int], int], b: Callable[[int], int]) -> int: return a(2)\n"
        + "print(first(b=safe, a=early))\n" + LATE
    ),
    "init_callback_assign": (
        INIT_CALLBACKS + "    fn = early\n    return fn(x)\nprint(apply(1, safe))\n" + LATE
    ),
    "init_callback_branch": (
        INIT_CALLBACKS
        + "    if x > 0:\n        fn = early\n    return fn(x)\nprint(apply(1, safe))\n"
        + LATE
    ),
    "function_var_nullable_mismatch": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef f(x: T, other: T | None = None) -> T: return x\nprint(f(2, \"oops\"))\n",
    "function_var_nullable_result": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef f(x: T | None = None) -> T: return 1\nprint(f())\n",
    "function_var_nullable_wrong": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef f(x: Optional[T]) -> Optional[T]: return 1\nprint(f(\"oops\"))\n",
    "function_var_nullable_alternative": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef f(x: T, other: T | str | None = None) -> T: return x\nprint(f(2, b\"oops\"))\n",
    "function_var_nullable_changed": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef f(x: T, other: Optional[T] = None) -> T: return \"bad\"\nprint(f(2, None))\n",
    "function_var_nullable_absence": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef f(x: T, extra: T | None = None) -> T: return None\nprint(f(2))\n",
    "function_var_callback_wrong_input": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef parse(x: int) -> int: return x\ndef f(fn: Callable[[str], T]) -> T: return 1\nprint(f(parse))\n",
    "function_var_callback_wrong_arity": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef parse(x: str, y: str) -> int: return 1\ndef f(fn: Callable[[str], T]) -> T: return 1\nprint(f(parse))\n",
    "function_var_callback_wrong_result": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef parse(x: str) -> int: return 1\ndef f(fn: Callable[[str], T]) -> T: return \"no\"\nprint(f(parse))\n",
    "function_var_callback_wrong_default": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef parse(x: str) -> int: return 1\ndef f(x: T, fn: Callable[[str], T] | None = None) -> T: return x\nprint(f(\"wrong\", parse))\n",
    "function_var_callback_not_callable": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef f(x: T, fn: Callable[[str], T] | None = None) -> T: return x\nprint(f(\"wrong\", 1))\n",
    "function_var_callback_unconstrained": "from typing import TypeVar, Callable, Optional\nT = TypeVar('T')\ndef f(fn: Callable[[str], T] | None = None) -> T: return 1\nprint(f())\n",
    "function_var_alt_wrong": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: T) -> T | str: return 4\nprint(f(b\"bad\"))\n",
    "function_var_alt_union_wrong": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: T) -> Union[str, T]: return b\"wrong\"\nprint(f(3))\n",
    "function_var_alt_inconsistent": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: T, y: T) -> str | T: return \"good\"\nprint(f(1, \"bad\"))\n",
    "function_var_alt_out_only": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: int) -> T | str: return \"good\"\nprint(f(1))\n",
    "function_var_alt_other": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\nS = TypeVar(\"S\")\ndef f(x: T) -> S | str: return x\nprint(f(1))\n",
    "function_var_alt_wrong_nested": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: list[T]) -> T | None: return \"bad\"\nprint(f([1]))\n",
    "function_var_alt_wrong_source": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: list[T]) -> str | T: return \"ok\"\nprint(f((1, 2)))\n",
    "function_var_alt_arms": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: T) -> str | T | bytes: return 0\nprint(f(\"wrong\"))\n",
    "function_var_alt_conflict": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: T) -> T | str: return x\nprint(f(1), f(b'wrong'))\n",
    "function_var_alt_mutable": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\ndef f(x: T) -> T | str: return [x]\nprint(f(\"wrong\"))\n",
    "function_var_alt_late": "from typing import TypeVar\ndef f(x: T) -> T | str: return x\nT = TypeVar(\"T\")\nprint(f(1))\n",
    "function_var_alt_shadow": "from typing import TypeVar, Union\nT = TypeVar(\"T\")\nstr = int\ndef f(x: T) -> T | str: return 'wrong'\nprint(f(2))\n",
    "frame_factory_escape": BARE + "saved = manage\nwith saved(): print('entered')\n",
    "frame_factory_callback": BARE + "def apply(f):\n    with f(): print('entered')\napply(manage)\n",
    "frame_factory_missing": MANAGER + "def manage() -> Iterator[None]: pass\n",
    "frame_factory_double": BARE + "    yield\n",
    "frame_factory_suppress": MANAGER + "def manage() -> Iterator[None]:\n    try: yield\n    except ValueError: pass\n",
    "frame_factory_return": MANAGER + "def manage() -> Iterator[None]:\n    try: yield\n    finally: return\n",
    "frame_factory_handler_yield": MANAGER + "def manage() -> Iterator[None]:\n    try: yield\n    except ValueError:\n        yield\n        raise\n",
    "frame_factory_extra": MANAGER + "def manage() -> Iterator[None]:\n    try: yield\n    except ValueError:\n        return\n        raise\n",
    "frame_factory_wrong_annotation": BARE.replace("Iterator[None]", "Iterator[int]"),
    "frame_factory_value": BARE.replace("yield", "yield 3"),
    "frame_factory_async": BARE.replace("def manage", "async def manage"),
    "frame_factory_repeated": BARE.replace("@contextmanager", "@contextmanager\n@contextmanager"),
    "function_var_repeated": TYPEVAR + "def pair(a: T, b: T) -> T: return a\nprint(pair(1, 'wrong'))\n",
    "function_var_incompatible_return": TYPEVAR + "def wrong(x: T) -> T: return 0\nprint(wrong('text'))\n",
    "function_var_wrong_container": TYPEVAR + "def read(x: list[T]) -> T: return x[0]\nprint(read((1, 2)))\n",
    "function_var_wrong_element": TYPEVAR + "def read(x: list[T]) -> T: return 3\nprint(read(['word']))\n",
    "function_var_nested_wrong": TYPEVAR + "def read(x: list[T]) -> list[tuple[T, ...]]: return [(1,)]\nprint(read(['word']))\n",
    "function_var_nested_shape": TYPEVAR + "def read(x: list[T]) -> list[tuple[T, ...]]: return [1]\nprint(read([2]))\n",
    "function_var_output_only": TYPEVAR + "def create(x: int) -> T: return x\nprint(create(1))\n",
    "function_var_reassigned": TYPEVAR + "T = int\n" + IDENTITY + "print(select('x'))\n",
    "function_var_late": "from typing import TypeVar\n" + IDENTITY + "T = TypeVar('T')\nprint(select(1))\n",
    "function_var_wrong_name": TYPEVAR.replace('"T"', '"Other"') + IDENTITY + "print(select(1))\n",
    "function_var_bound": TYPEVAR.replace('"T"', '"T", bound=str') + IDENTITY + "print(select(1))\n",
    "function_var_live": TYPEVAR + IDENTITY + "print(select(1), T.__name__)\n",
    "function_var_layout_conflict": TYPEVAR + IDENTITY + "print(select(1), select('bad'))\n",
    "partial_noninteger_base": "from functools import partial\nprint(partial(pow, 0.5)(3))\n",
    "partial_early_read": (
        "from functools import partial\n"
        "def add(n: int) -> int: return n + DELTA\n"
        "f = partial(add, 1)\nFIRST = f()\nDELTA = 2\n"
        "def last() -> None: pass\n"
    ),
    "reduce_wrong_seed": "from functools import reduce\nimport operator\nprint(reduce(operator.add, [2], 'x'))\n",
    "bare_tuple_scalar": (
        "def run() -> None:\n"
        "    def key(n: int) -> tuple: return n\n"
        "    print(sorted([2, 1], key=key))\nrun()\n"
    ),
    "bare_tuple_inconsistent": (
        "def run() -> None:\n"
        "    def key(n: int) -> tuple:\n"
        "        if n: return (n,)\n"
        "        return (1, 2)\n"
        "    print(sorted([2, 1], key=key))\nrun()\n"
    ),
    "redefined_first_return": (
        'def f(n: int) -> int:\n    return "bad"\n'
        'old = f\ndef f(n: int) -> int:\n    return n\nprint(old(1), f(1))\n'
    ),
    "redefined_second_return": (
        'def f(n: int) -> int:\n    return n\n'
        'old = f\ndef f(n: int) -> int:\n    return "bad"\nprint(old(1), f(1))\n'
    ),
    "overload_result_annotation": "from typing import get_overloads\nvalues: list[int] = get_overloads(sum)\n",
    "overload_bound_or_plain": (
        "from typing import Callable, overload\n"
        "def register(callback: Callable[[], int]) -> None:\n    overload(callback)\n"
        "def source() -> int: return 1\n"
        "class Reader:\n    def read(self) -> int: return 2\n"
        "register(source)\nregister(Reader().read)\n"
    ),
    "local_callback_rebound_map": "def outer(x: int) -> int:\n    def add(y: int) -> int:\n        return x + y\n    x += 1\n    return sum(map(add, [1]))\n",
    "local_callback_rebound": "from typing import Callable\ndef make(s: str) -> Callable[[], str]:\n    def read() -> str: return s\n    saved = read\n    s = 'later'\n    return saved\nprint(make('first')())\n",
    "number_callback_rebind": """from typing import Callable


def make(v: list[int]) -> Callable[[], int]:
    def read() -> int:
        return v[0]

    saved = read
    v = [33]
    return saved


print(make([1])())
""",
    "number_callback_delete": """from typing import Callable


def make(v: list[int]) -> Callable[[], int]:
    def read() -> int:
        return v[0]

    saved = read
    del v
    return saved


print(make([1])())
""",
    "number_callback_nested": """from typing import Callable


def make(v: list[list[int]]) -> Callable[[], int]:
    def read() -> int:
        return v[0][0]

    return read


print(make([[1]])())
""",
    "number_callback_wrong_value": """def run(x: int) -> None:
    value: float = x
    value = "other"
    print(value)


run(7)
""",
    "number_callback_bad_result": """def run(x: int) -> None:
    def key(n: int) -> tuple[bool, float]:
        priority: float = n
        if n != 0:
            return True, priority
        return False, "string"

    print(sorted([x, 0], key=key))


run(7)
""",
    "number_callback_other_union": """def run() -> None:
    def key(n: int) -> tuple[int | str, int]:
        if n > 0:
            return "positive", n
        return n, n

    print(sorted([1, 2, 0], key=key))


run()
""",
    "number_callback_nullable": """def run() -> None:
    def key(n: int) -> tuple[float | None, int]:
        if n > 0:
            return 1.25, n
        return None, n

    print(sorted([1, 2, 0], key=key))


run()
""",
    "number_callback_wrong_capture": """from typing import Callable


def make(v: list[int]) -> Callable[[], int]:
    def read() -> int:
        v.append("bad")
        return v[0]

    return read


print(make([1])())
""",
    "local_callback_unsupported_nonlocal": "from typing import Callable\ndef make(x: int) -> Callable[[], int]:\n    def read() -> int: return x\n    def write() -> None:\n        nonlocal x\n        x = 9\n    write()\n    return read\nprint(make(4)())\n",
    "local_recursive": "def outer(x: int) -> int:\n    def inner(y: int) -> int:\n        return inner(y)\n    return inner(x)\n",
    "local_forward": "def outer() -> int:\n    value = inner()\n    def inner() -> int:\n        return 1\n    return value\n",
    "local_conditional": "def outer(flag: bool) -> int:\n    if flag:\n        def inner() -> int:\n            return 1\n    return inner()\n",
    "local_uninitialized_capture": "def outer(flag: bool) -> int:\n    x: int\n    def get() -> int:\n        return x\n    if flag:\n        x = 1\n    return get()\n",
    "local_nonlocal": "def outer(x: int) -> int:\n    def inner() -> int:\n        nonlocal x\n        x += 1\n        return x\n    return inner()\n",
    "local_rebound": "def outer() -> int:\n    def f() -> int:\n        return 1\n    f = 1\n    return f\n",
    "ellipsis_call": (
        IMPORT + FUNCTION + "from typing import Any\n"
        + "def use(fn: Callable[..., Any]) -> int:\n    return fn(1)\nprint(use(identity))\n"
    ),
    "ellipsis_wrong_view": (
        IMPORT + FUNCTION + "from typing import Any\n"
        + "def use(fn: Callable[..., Any]) -> str:\n"
        + "    typed: Callable[[int], str] = fn\n    return typed(5)\nprint(use(identity))\n"
    ),
    "ellipsis_mixed": (
        IMPORT + FUNCTION + "from typing import Any\n"
        + "def other(s: str) -> int: return len(s)\n"
        + "def use(fn: Callable[..., Any]) -> int:\n"
        + "    typed: Callable[[int], int] = fn\n    return typed(5)\n"
        + "print(use(identity), use(other))\n"
    ),
    "ellipsis_bound": (
        IMPORT + "from typing import Any\n"
        + "class Owner:\n    cb: Callable[..., Any] | None\n"
        + "    def __init__(self) -> None: self.cb = None\n"
        + "    def run(self, x: int) -> int: return x\n"
        + "obj = Owner()\nobj.cb = obj.run\n"
    ),
    "ellipsis_signature": IMPORT + "def use(fn: Callable[..., int]) -> int:\n    return fn(1)\n",
    "wrong_parameter": IMPORT + FUNCTION + "def run() -> None:\n    fn: Callable[[str], int] = identity\nrun()\n",
    "wrong_return": IMPORT + FUNCTION + "def run() -> None:\n    fn: Callable[[int], str] = identity\nrun()\n",
    "bool_is_not_int": IMPORT + FUNCTION + "def run() -> None:\n    fn: Callable[[int], int] = identity\n    print(fn(True))\nrun()\n",
    "raising_before_declared_argument": (
        IMPORT + FUNCTION
        + 'def stop() -> int:\n    raise ValueError("stop")\n'
        + "def pair(x: int, y: int) -> int:\n    return x + y\n"
        + "def run(f: Callable[[int, int], int]) -> int:\n"
        + "    return f(stop(), identity('x'))\nprint(run(pair))\n"
    ),
    "indirect_keyword": IMPORT + FUNCTION + "def run() -> None:\n    fn: Callable[[int], int] = identity\n    print(fn(value=1))\nrun()\n",
    "indirect_missing": IMPORT + FUNCTION + "def run() -> None:\n    fn: Callable[[int], int] = identity\n    print(fn())\nrun()\n",
    "indirect_extra": IMPORT + FUNCTION + "def run() -> None:\n    fn: Callable[[int], int] = identity\n    print(fn(1, 2))\nrun()\n",
    "indirect_default": IMPORT + "def add(value: int = 1) -> int:\n    return value\ndef run() -> None:\n    fn: Callable[[int], int] = add\n    print(fn())\nrun()\n",
    "keyword_only_value": IMPORT + "def take(*, value: int) -> int:\n    return value\ndef run() -> None:\n    fn: Callable[[int], int] = take\nrun()\n",
    "capturing_parameter": IMPORT + "def make(offset: int) -> Callable[[int], int]:\n    return lambda value: value + offset\n",
    "capturing_local": IMPORT + "def run() -> None:\n    offset = 1\n    fn: Callable[[int], int] = lambda value: value + offset\nrun()\n",
    "capturing_map": "def run(offset: int) -> int:\n    return sum(map(lambda value: value + offset, [1]))\nprint(run(2))\n",
    "lambda_arity": IMPORT + "def run() -> None:\n    fn: Callable[[int], int] = lambda left, right: left + right\nrun()\n",
    "lambda_result": IMPORT + 'def run() -> None:\n    fn: Callable[[int], int] = lambda value: "wrong"\nrun()\n',
    "bound_callable_field": (
        IMPORT + FUNCTION
        + "class Holder:\n    fn: Callable[[int], int]\n"
        + "    def __init__(self) -> None: self.fn = identity\n"
        + "    def read(self, n: int) -> int: return n\n"
        + "holder = Holder()\nholder.fn = holder.read\nprint(holder.fn(3))\n"
    ),
    "bound_callable_list_alias": (
        IMPORT
        + "class Holder:\n    fns: list[Callable[[int], int]]\n"
        + "    def __init__(self) -> None: self.fns = []\n"
        + "    def read(self, n: int) -> int: return n\n"
        + "def run() -> None:\n    h = Holder()\n    alias = h.fns\n"
        + "    alias.append(h.read)\n    print(h.fns[0](8))\nrun()\n"
    ),
    "optional_invoke_bad_argument": (
        IMPORT
        + "def apply(fn: Callable[[int], int] | None) -> int:\n"
        + "    return fn(\"not an integer\")\nprint(apply(None))\n"
    ),
    "optional_invoke_extra": (
        IMPORT
        + "def apply(fn: Callable[[int], int] | None) -> int:\n"
        + "    return fn(1, 2)\nprint(apply(None))\n"
    ),
    "optional_invoke_missing": (
        IMPORT
        + "def apply(fn: Callable[[int], int] | None) -> int:\n"
        + "    return fn()\nprint(apply(None))\n"
    ),
    "optional_invoke_keyword": (
        IMPORT
        + "def apply(fn: Callable[[int], int] | None) -> int:\n"
        + "    return fn(value=1)\nprint(apply(None))\n"
    ),
    "optional_invoke_nested": (
        IMPORT
        + "def apply(fn: Callable[[int], int] | None) -> int:\n"
        + "    return fn(len(1))\nprint(apply(None))\n"
    ),
    "callable_field_wrong_signature": (
        IMPORT
        + "def render(n: int) -> str: return str(n)\n"
        + "class Holder:\n    fn: Callable[[int], int]\n"
        + "    def __init__(self) -> None: self.fn = render\nprint(Holder().fn(1))\n"
    ),
    "incomplete_bound_receiver": IMPORT + "def apply(fn: Callable[[int], int], value: int) -> int:\n    return fn(value)\nclass Item:\n    value: int\n    def __init__(self) -> None:\n        self.value = apply(self.read, 1)\n    def read(self, value: int) -> int:\n        return value\n",
    "callable_list": IMPORT + "def use(values: list[Callable[[int], int]]) -> None:\n    pass\n",
    "callable_tuple": IMPORT + "def use(values: tuple[Callable[[int], int], int]) -> None:\n    pass\n",
    "unselected_callable_storage": (
        IMPORT + FUNCTION
        + "def cold(values: dict[str, Callable[[int], int]]) -> None: pass\n"
        + "handlers = {'id': identity}\nprint(handlers['id'](value=21))\n"
    ),
    "callable_dictionary": IMPORT + "def use(values: dict[str, Callable[[int], int]]) -> None:\n    pass\n",
    "lambda_default": IMPORT + "def run() -> None:\n    fn: Callable[[int], int] = lambda value=1: value\nrun()\n",
    "map_wrong_input": FUNCTION + 'print(sum(map(identity, ["1"])))\n',
    "map_multiple_sources": FUNCTION + "print(sum(map(identity, [1], [2])))\n",
    "filter_wrong_input": FUNCTION + 'print(len(list(filter(identity, ["1"]))))\n',
    "filter_wrong_predicate": "print(len(list(filter(1, [1]))))\n",
    "filter_missing_source": FUNCTION + "print(len(list(filter(identity))))\n",
    "filter_extra_source": FUNCTION + "print(len(list(filter(identity, [1], [2]))))\n",
    "filter_keyword": FUNCTION + "print(len(list(filter(identity, iterable=[1]))))\n",
    "filter_escaping": "def run() -> None:\n    values = filter(None, [1])\nrun()\n",
}

IMPORTED_REJECTIONS = {
    "factory_cross_diagnostic": {
        "types_decl.py": (
            "class Parent:\n    def __init__(self, which: int | complex) -> None:\n"
            "        self.which = which\n"
        ),
        "main.py": (
            "from types_decl import Parent\n"
            "def factory(f: type[Parent]) -> Parent: return f(1)\n"
            "print(factory(Parent).which)\n"
        ),
    },
    "callable_imported_argument": {
        "main.py": "import callbacks\nprint(callbacks.fn('wrong'))\n",
        "callbacks.py": IMPORT + FUNCTION + "fn: Callable[[int], int] = identity\n",
    },
}

ERRORS = {
    # Every missed guard must stop at the lookup, before the final
    # call. Match CPython's message as well as its prior output.
    "global_guard_out": (
        GUARDED + "if saved is not None:\n    print(saved.read())\nprint(missing.read())\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "global_guard_after": (
        GUARDED + "if missing is not None:\n    print(missing.read())\nprint(missing.read())\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "global_guard_other": (
        GUARDED + "if saved is not None:\n    print(missing.read())\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "global_guard_opposite": (
        GUARDED + "if missing is None:\n    print(missing.read())\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "global_guard_conditional": (
        GUARDED + "print(missing.read() if missing is None else -1)\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "global_guard_reassigned": (
        GUARDED + "if saved is not None:\n    saved = None\n    print(saved.read())\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "global_guard_shadow": (
        GUARDED + "def read(saved: A | None) -> int:\n    return saved.read()\n\n\nif saved is not None:\n    print(read(missing))\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "global_guard_call": (
        GUARDED + "if select(True) is not None:\n    print(select(False).read())\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "global_guard_mutation": (
        GUARDED + "def clear() -> None:\n    global saved\n    saved = None\n\n\nif saved is not None:\n    clear()\n    print(saved.read())\n" + LATER,
        "AttributeError: 'NoneType' object has no attribute 'read'",
    ),
    "optional_without_guard": (
        IMPORT
        + "def use(fn: Callable[[int], int] | None) -> int:\n    return fn(1)\n"
        + "print(use(None))\n",
        "TypeError",
    ),
    "optional_callable_field_without_guard": (
        IMPORT
        + "class Holder:\n    fn: Callable[[int], int] | None\n"
        + "    def __init__(self) -> None: self.fn = None\nprint(Holder().fn(1))\n",
        "TypeError",
    ),
    "indirect_cycle": (
        IMPORT + "def apply(fn: Callable[[int], int], value: int) -> int:\n    return fn(value)\ndef again(value: int) -> int:\n    return apply(again, value)\nprint(apply(again, 1))\n",
        "RecursionError",
    ),
    "empty_handler_lookup": (
        IMPORT
        + 'def argument() -> int:\n    print("argument")\n    return 21\n'
        + 'def run() -> None:\n    handlers: dict[str, Callable[[int], int]] = {}\n'
        + '    print("select")\n    print(handlers["missing"](argument()))\nrun()\n',
        "KeyError",
    ),
    "argument_failure": (
        IMPORT
        + "def target(value: int) -> int:\n    print(\"must not call\")\n    return value\n"
        + "def choose() -> Callable[[int], int]:\n    print(\"callee\")\n    return target\n"
        + "def argument() -> int:\n    print(\"argument\")\n    raise ValueError(\"argument failed\")\n"
        + "print(choose()(argument()))\n",
        "ValueError",
    ),
    "callback_failure": (
        "def convert(value: str) -> int:\n    print(value)\n    return int(value)\n"
        + 'print(sum(map(convert, ["1", "bad", "must not run"])))\n',
        "ValueError",
    ),
}


def check_redefinition_error(name: str, stderr: str) -> None:
    if name.startswith("kw_pack_"):
        assert "invalid native IR" not in stderr and "@keyword-tuple:" not in stderr, (name, stderr)
    if name == "factory_cross_diagnostic":
        assert "types_decl.py:2:37: Imre:" in stderr, stderr
    if name.startswith("init_callback_"):
        assert 'may use "late" before the definition' in stderr, (name, stderr)
    if name == "raising_before_declared_argument":
        assert "main.py:9:31: Imre: expected int, got str" in stderr, stderr
    line = {"redefined_first_return": 2, "redefined_second_return": 5}.get(name)
    if line is not None:
        assert f"main.py:{line}:12: Imre: expected int, got str" in stderr, (name, stderr)


if __name__ == "__main__":
    main(
        fixtures=FIXTURES,
        rejections=REJECTED,
        imported_rejections=IMPORTED_REJECTIONS,
        errors=ERRORS,
        check_rejection=check_redefinition_error,
        label="callable value",
        description=__doc__,
    )
