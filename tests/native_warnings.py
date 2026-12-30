"""Pin warning locations and text across the interpreter and uncached native builds."""

import argparse
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parent))
from generalization import one, satisfied
from generalization_cases import Case


# $SOURCE expands to the literal absolute path used by both executables.
# A refusal is only legitimate here if CPython still executes the program.
def examples():
    yield (
        "line", "match",
        r'''import warnings

warnings.warn("hello")
''',
        r'''$SOURCE:3: UserWarning: hello
  warnings.warn("hello")
''',
    )
    yield (
        "category", "match",
        r'''from warnings import warn as note

note("línea", RuntimeWarning)
note(category=UserWarning, message="ordered", stacklevel=1)
note("specified", category=None, source=None)
''',
        r'''$SOURCE:3: RuntimeWarning: línea
  note("línea", RuntimeWarning)
$SOURCE:4: UserWarning: ordered
  note(category=UserWarning, message="ordered", stacklevel=1)
$SOURCE:5: UserWarning: specified
  note("specified", category=None, source=None)
''',
    )
    yield (
        "two", "match",
        r'''import warnings

def emit(note: str) -> None:
    warnings.warn(note, stacklevel=2)


emit("first")
emit("again")
''',
        r'''$SOURCE:7: UserWarning: first
  emit("first")
$SOURCE:8: UserWarning: again
  emit("again")
''',
    )
    yield (
        "three", "match",
        r'''def notify(topic: str) -> None:
    import warnings as journal
    journal.warn(f"Repeated {topic}", stacklevel=3)


def report(name: str) -> None:
    notify(name)


report("name")
report("name")
''',
        r'''$SOURCE:10: UserWarning: Repeated name
  report("name")
$SOURCE:11: UserWarning: Repeated name
  report("name")
''',
    )
    yield (
        "repeat", "match",
        r'''import warnings

def flag() -> None:
    warnings.warn("once per line")


for n in range(3):
    flag()
''',
        r'''$SOURCE:4: UserWarning: once per line
  warnings.warn("once per line")
''',
    )
    yield (
        "module", "match",
        r'''import warnings

warnings.simplefilter("module")
warnings.warn("a")
warnings.warn("a")
warnings.warn("b")
''',
        r'''$SOURCE:4: UserWarning: a
  warnings.warn("a")
$SOURCE:6: UserWarning: b
  warnings.warn("b")
''',
    )
    yield (
        "once", "match",
        r'''import warnings

warnings.simplefilter("once")
warnings.warn("a")
warnings.warn("a")
warnings.warn("a", RuntimeWarning)
''',
        r'''$SOURCE:4: UserWarning: a
  warnings.warn("a")
$SOURCE:6: RuntimeWarning: a
  warnings.warn("a", RuntimeWarning)
''',
    )
    yield (
        "always", "match",
        r'''import warnings

warnings.simplefilter("always")
for n in range(3):
    warnings.warn("three")
''',
        r'''$SOURCE:5: UserWarning: three
  warnings.warn("three")
$SOURCE:5: UserWarning: three
  warnings.warn("three")
$SOURCE:5: UserWarning: three
  warnings.warn("three")
''',
    )
    yield (
        "ignored", "match",
        r'''import warnings

warnings.simplefilter("ignore")
warnings.warn("absent")
print("quiet")
''',
        "",
    )
    yield (
        "error", "match",
        r'''import warnings

def emit(value: str) -> None:
    warnings.warn(value, RuntimeWarning)


with warnings.catch_warnings():
    warnings.simplefilter("error", RuntimeWarning)
    try:
        emit("raised")
    except RuntimeWarning as error:
        print(type(error).__name__, str(error))
print("resumed")
''',
        "",
    )
    yield (
        "nested", "match",
        r'''import warnings

with warnings.catch_warnings():
    warnings.simplefilter("ignore")
    warnings.warn("parent quiet")
    with warnings.catch_warnings():
        warnings.simplefilter("always")
        warnings.warn("child")
    warnings.warn("parent quiet")
warnings.warn("outer")
''',
        r'''$SOURCE:8: UserWarning: child
  warnings.warn("child")
$SOURCE:10: UserWarning: outer
  warnings.warn("outer")
''',
    )
    yield (
        "filter", "match",
        r'''import warnings

warnings.filterwarnings("ignore", message="skip", category=UserWarning)
warnings.warn("SKIP now")
warnings.warn("print")
warnings.warn("SKIP two", SyntaxWarning)
''',
        r'''$SOURCE:5: UserWarning: print
  warnings.warn("print")
$SOURCE:6: SyntaxWarning: SKIP two
  warnings.warn("SKIP two", SyntaxWarning)
''',
    )
    yield (
        "dynamic", "match",
        r'''import warnings

def emit(i: int) -> None:
    warnings.warn("level " + str(i), stacklevel=i)


def wrapper(i: int) -> None:
    emit(i)


for level in [-1, 0, 1, 2, 3, 4, 701]:
    wrapper(level)
''',
        r'''$SOURCE:4: UserWarning: level -1
  warnings.warn("level " + str(i), stacklevel=i)
$SOURCE:4: UserWarning: level 0
  warnings.warn("level " + str(i), stacklevel=i)
$SOURCE:4: UserWarning: level 1
  warnings.warn("level " + str(i), stacklevel=i)
$SOURCE:8: UserWarning: level 2
  emit(i)
$SOURCE:12: UserWarning: level 3
  wrapper(level)
<sys>:0: UserWarning: level 4
<sys>:0: UserWarning: level 701
''',
    )
    yield (
        "value", "match",
        r'''import warnings

def source() -> str:
    print("message")
    return "ordered"


def depth() -> int:
    print("depth")
    return 1


warnings.warn(stacklevel=depth(), message=source())
warnings.warn(source(), UserWarning, depth())
''',
        r'''$SOURCE:13: UserWarning: ordered
  warnings.warn(stacklevel=depth(), message=source())
$SOURCE:14: UserWarning: ordered
  warnings.warn(source(), UserWarning, depth())
''',
    )
    yield (
        "sys", "match",
        r'''import warnings

warnings.filterwarnings("error", module="^sys$")
try:
    warnings.warn("too far", stacklevel=7)
except UserWarning:
    print("system")
''',
        "",
    )
    yield (
        "large", "match",
        r'''import warnings

try:
    warnings.warn("overflow", stacklevel=1 << 77)
except OverflowError as e:
    print(str(e))
''',
        "",
    )
    yield (
        "before", "match",
        r'''import warnings

def message() -> str:
    print("should not run")
    return "never"


def depth() -> int:
    raise ValueError("number")


try:
    warnings.warn(stacklevel=depth(), message=message())
except ValueError:
    print("caught")
''',
        "",
    )
    yield (
        "deprecate", "match",
        r'''import warnings

warnings.warn("old", DeprecationWarning)
warnings.warn("later", PendingDeprecationWarning)
warnings.warn("resource", ResourceWarning)
warnings.resetwarnings()
warnings.warn("resource", ResourceWarning)
''',
        r'''$SOURCE:3: DeprecationWarning: old
  warnings.warn("old", DeprecationWarning)
$SOURCE:7: ResourceWarning: resource
  warnings.warn("resource", ResourceWarning)
''',
    )
    yield (
        "record", "match",
        r'''import warnings

class Monitor:
    def __init__(self, name: str) -> None:
        self.name = name

    def notify(self) -> None:
        warnings.warn(self.name, RuntimeWarning, 2)


Monitor("report").notify()
''',
        r'''$SOURCE:11: RuntimeWarning: report
  Monitor("report").notify()
''',
    )
    yield (
        "recurse", "match",
        r'''import warnings

def report(n: int) -> None:
    if n:
        report(n - 1)
    else:
        warnings.warn("recursive", stacklevel=5)


report(3)
''',
        r'''$SOURCE:10: UserWarning: recursive
  report(3)
''',
    )
    yield (
        "frames", "match",
        r'''import warnings

import sys


def report() -> None:
    print(sys._getframemodulename(0), sys._getframemodulename(1))
    warnings.warn("frame", stacklevel=2)


report()
print(sys._getframemodulename(1))
''',
        r'''$SOURCE:11: UserWarning: frame
  report()
''',
    )
    yield (
        "explicit", "match",
        r'''import warnings

warnings.warn(
    "continued",
    RuntimeWarning,
    stacklevel=1,
)
''',
        r'''$SOURCE:3: RuntimeWarning: continued
  warnings.warn(
''',
    )
    yield (
        "generator", "match",
        r'''import warnings

def ping(n: int) -> int:
    warnings.warn("ping", stacklevel=2)
    return n


print(sum(ping(i) for i in range(3)))
''',
        r'''$SOURCE:8: UserWarning: ping
  print(sum(ping(i) for i in range(3)))
''',
    )
    yield (
        "callback", "match",
        r'''import warnings

from typing import Callable


def emit(n: int) -> None:
    warnings.warn("callback " + str(n), stacklevel=2)


def relay(fn: Callable[[int], None]) -> None:
    fn(7)


relay(emit)
''',
        r'''$SOURCE:11: UserWarning: callback 7
  fn(7)
''',
    )
    yield (
        "raiseagain", "match",
        r'''import warnings

def issue(message: str) -> None:
    warnings.warn(message, stacklevel=2)


with warnings.catch_warnings():
    warnings.simplefilter("error")
    try:
        issue("first")
    except Warning:
        print("ok")
issue("second")
''',
        r'''$SOURCE:13: UserWarning: second
  issue("second")
''',
    )
    yield (
        "named_filter", "match",
        r'''import warnings

warnings.filterwarnings("ignore", module="^__main__$")
warnings.warn("quiet")
warnings.warn("fallback", stacklevel=5)
''',
        r'''<sys>:0: UserWarning: fallback
''',
    )
    yield (
        "empty", "match",
        r'''import warnings

print(warnings.warn("", Warning))
''',
        '''$SOURCE:3: Warning:\x20
  print(warnings.warn("", Warning))
''',
    )
    yield (
        "emptyline", "match",
        r'''import warnings

warnings.warn("hello\nworld", FutureWarning)
''',
        r'''$SOURCE:3: FutureWarning: hello
world
  warnings.warn("hello\nworld", FutureWarning)
''',
    )
    yield (
        "localfrom", "match",
        r'''def report() -> None:
    if __debug__:
        from warnings import warn as display
        display("debug", stacklevel=2)


report()
''',
        r'''$SOURCE:7: UserWarning: debug
  report()
''',
    )
    yield (
        "counter", "match",
        r'''from collections import Counter


def duplicates(names: list[str]) -> None:
    if __debug__:
        import warnings

        bins = Counter(names)
        duplicate = (key for key, count in bins.items() if count > 1)
        for item in duplicate:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                warnings.warn(f"Duplicate name {item}", stacklevel=3)
                print(item)


duplicates(["é", "a", "b", "a", "é"])
duplicates([])
''',
        "",
    )
    yield (
        "pos", "match",
        r'''import warnings

def announce(level: int = 1) -> None:
    warnings.warn("chosen", stacklevel=level)


announce(2)
''',
        r'''$SOURCE:7: UserWarning: chosen
  announce(2)
''',
    )
    yield (
        "truth", "match",
        r'''import warnings

warnings.warn("boolean", stacklevel=True)
''',
        r'''$SOURCE:3: UserWarning: boolean
  warnings.warn("boolean", stacklevel=True)
''',
    )
    yield (
        "nonstring", "reject",
        r'''import warnings

warnings.warn(273)
''',
        r'''$SOURCE:3: UserWarning: 273
  warnings.warn(273)
''',
    )
    yield (
        "object", "reject",
        r'''import warnings

warnings.warn(RuntimeWarning("instance"))
''',
        r'''$SOURCE:3: RuntimeWarning: instance
  warnings.warn(RuntimeWarning("instance"))
''',
    )
    yield (
        "shadow", "reject",
        r'''import warnings

UserWarning = RuntimeWarning
warnings.warn("class", UserWarning)
''',
        r'''$SOURCE:4: RuntimeWarning: class
  warnings.warn("class", UserWarning)
''',
    )
    yield (
        "source", "reject",
        r'''import warnings

warnings.warn("source", source=object())
''',
        r'''$SOURCE:3: UserWarning: source
  warnings.warn("source", source=object())
UserWarning: Enable tracemalloc to get the object allocation traceback
''',
    )
    yield (
        "skip", "reject",
        r'''import warnings

warnings.warn("skip", skip_file_prefixes=("unused",))
''',
        r'''<sys>:0: UserWarning: skip
''',
    )
    yield (
        "recorded", "reject",
        r'''import warnings

with warnings.catch_warnings(record=True) as captured:
    warnings.warn("entry")
    print(len(captured))
''',
        "",
    )
    yield (
        "alias", "reject",
        r'''import warnings

category = RuntimeWarning
warnings.warn("class", category)
''',
        r'''$SOURCE:4: RuntimeWarning: class
  warnings.warn("class", category)
''',
    )
    yield (
        "custom", "reject",
        r'''import warnings

class Detail(UserWarning):
    pass


warnings.warn("custom", Detail)
''',
        r'''$SOURCE:7: Detail: custom
  warnings.warn("custom", Detail)
''',
    )


def main():
    if (
        not __debug__
        or sys.implementation.name != "cpython"
        or sys.version_info[:3] != (3, 14, 5)
    ):
        raise RuntimeError("use CPython 3.14.5 with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("compiler", "runtime", "clang", "stdlib-dir"):
        parser.add_argument(
            "--" + option,
            required=option != "stdlib-dir",
            type=lambda path: Path(path).absolute(),
        )
    parser.add_argument(
        "--modes", nargs="+",
        choices=["cp", "check", "O0", "O3", "allO3", "asan"],
        default=["O0", "O3", "allO3", "asan"],
    )
    parser.add_argument("--only", nargs="+")
    args = parser.parse_args()
    env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH") if k in os.environ}
    env.update(
        LANG="C.UTF-8", LC_ALL="C.UTF-8", TZ="UTC", NO_COLOR="1",
        PYTHON_COLORS="0", PYTHONHASHSEED="0", PYTHONDONTWRITEBYTECODE="1",
        ASAN_OPTIONS="detect_leaks=0:halt_on_error=1",
    )
    with TemporaryDirectory() as temp:
        root = Path(temp)
        site = root / "site"
        site.mkdir()
        env.update(HOME=temp, TMPDIR=temp)
        seen = set()
        for name, contract, source, stderr in examples():
            if args.only and name not in args.only:
                continue
            case = Case("warnings", name, source, contract)
            result = one(args, root, site, case, env, expected_stderr=stderr.encode())
            assert satisfied(result, args.modes), result
            assert name not in seen
            seen.add(name)
        assert seen and (not args.only or seen == set(args.only))
        print(len(seen), "warning cases passed", *args.modes)


if __name__ == "__main__":
    main()
