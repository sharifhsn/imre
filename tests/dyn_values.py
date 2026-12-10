"""Compare dynamic-fallback programs with CPython; --strict must restore each old refusal.

Fixtures live in tests/fixtures/dyn_values. Each one is built, run and compared with
CPython on the same source. STRICT maps a short program to the diagnostic it produced
before the dynamic fallback existed: `imre check --strict` must still report that text,
and the same program must pass `imre check` without the flag.
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile


FIXTURES = Path(__file__).resolve().parent / "fixtures" / "dyn_values"
CLASSES = Path(__file__).resolve().parent / "fixtures" / "classes"

# Programs with no dynamic site: --strict must not change their LLVM.
STATIC = ("class_ids.py", "class_unions.py")

# name -> (source, refusal reported under --strict)
STRICT: dict[str, tuple[str, str]] = {
    # An instance of a class with a base was outside the boxed object view.
    "derived_instance_to_object": (
        """class Base:
    n: int

    def __init__(self) -> None:
        self.n = 1


class Derived(Base):
    pass


def absent(value: object) -> bool:
    return value is None


print(absent(Derived()))
""",
        "operand requires a Python object",
    ),
    # Any was not an annotation a field could carry.
    "any_field": (
        """from typing import Any


class Box:
    content: Any

    def __init__(self, content: Any) -> None:
        self.content = content


print(Box(1).content is None)
""",
        "unsupported exact type annotation",
    ),
    # A boxed value had no identity to compare with a class instance.
    "boxed_identity": (
        """class Base:
    n: int

    def __init__(self) -> None:
        self.n = 1


class Derived(Base):
    pass


def same(values: list[object], other: Base) -> bool:
    return values[0] is other


print(same([1], Derived()))
""",
        "identity comparisons require supported stable object identities",
    ),
    # A list of objects could not hold an instance of a class with a base.
    "derived_instance_in_object_list": (
        """class Base:
    n: int

    def __init__(self) -> None:
        self.n = 1


class Derived(Base):
    pass


values: list[object] = [Derived(), 1]
print(len(values))
""",
        "operand requires a Python object",
    ),
    # A method of a value of unknown class had no fixed operation.
    "dynamic_method_call": (
        """class Dog:
    def legs(self) -> int:
        return 4


class Bird:
    def legs(self) -> int:
        return 2


def legs(value: object) -> int:
    return value.legs()


print(legs(Dog()), legs(Bird()))
""",
        "supported value methods are typed-list append/pop, dict.get, set.add/discard, and str.split()",
    ),
    # A field of a value of unknown class could not be read.
    "dynamic_field_read": (
        """class Point:
    x: int

    def __init__(self) -> None:
        self.x = 1


class Label:
    x: int

    def __init__(self) -> None:
        self.x = 2


def first(value: object) -> int:
    return value.x


print(first(Point()), first(Label()))
""",
        "field access requires a fixed class instance",
    ),
    # Nor written.
    "dynamic_field_write": (
        """class Point:
    x: int

    def __init__(self) -> None:
        self.x = 1


def move(value: object) -> None:
    value.x = 5


point = Point()
move(point)
print(point.x)
""",
        "field access requires a fixed class instance",
    ),
    # hasattr, getattr and setattr took no value of unknown class.
    "dynamic_hasattr": (
        """class Point:
    x: int

    def __init__(self) -> None:
        self.x = 1


def has_x(value: object) -> bool:
    return hasattr(value, "x")


print(has_x(Point()), has_x(1))
""",
        "unknown function or unsupported builtin arguments",
    ),
    "dynamic_getattr": (
        """class Point:
    x: int

    def __init__(self) -> None:
        self.x = 1


def first(value: object) -> int:
    return getattr(value, "x")


print(first(Point()))
""",
        "unknown function or unsupported builtin arguments",
    ),
    "dynamic_setattr": (
        """from typing import Any


class Point:
    x: int

    def __init__(self) -> None:
        self.x = 1


def move(value: Any) -> None:
    setattr(value, "x", 5)


point = Point()
move(point)
print(point.x)
""",
        "unknown function or unsupported builtin arguments",
    ),
    # A name computed by the program selected no attribute, of any receiver.
    "computed_getattr": (
        """from typing import Any


class Point:
    x: int

    def __init__(self) -> None:
        self.x = 1


def read(value: Any, name: str) -> Any:
    return getattr(value, name)


print(read(Point(), "x"))
""",
        "unknown function or unsupported builtin arguments",
    ),
    "computed_getattr_of_a_fixed_class": (
        """class Point:
    x: int
    y: int

    def __init__(self) -> None:
        self.x = 1
        self.y = 2


def read(point: Point, name: str) -> int:
    return getattr(point, name)


print(read(Point(), "x"))
""",
        "unknown function or unsupported builtin arguments",
    ),
    # A field assigned a value with no exact type was not part of the class.
    "field_from_an_untyped_expression": (
        """class Reader:
    def __init__(self, stream):
        self.buffer = stream + "!"
        self.pointer = 0


print(Reader("ab").pointer)
""",
        'field "buffer" is not declared in the class',
    ),
    "field_from_a_mapping_pop": (
        """from typing import Any


class Failure:
    def __init__(self, **kwargs: Any) -> None:
        self.response = kwargs.pop("response", None)
        self.count = 0


print(Failure(response=5).count)
""",
        'field "response" is not declared in the class',
    ),
    "field_from_a_default_instance": (
        """class Retry:
    def __init__(self, total: int) -> None:
        self.total = total


DEFAULT = Retry(3)


class Manager:
    def __init__(self, retries: Retry | None = None) -> None:
        self.retries = retries if retries is not None else DEFAULT
        self.pools = 0


print(Manager().pools)
""",
        'field "retries" is not declared in the class',
    ),
    # A field annotation with no exact type refused the class.
    "field_with_an_inexact_annotation": (
        """class Session:
    def __init__(self) -> None:
        self.verify: bool | str = True
        self.closed = False


print(Session().closed)
""",
        "finite unions support str | bytes and nullable exact types",
    ),
    # A union of built-in types with no exact layout refused the parameter.
    "parameter_declared_by_a_union": (
        """def size(label: str | bytes | bytearray) -> int:
    if isinstance(label, str):
        return len(label)
    return len(label.decode("ascii"))


print(size("text"), size(b"bytes"), size(bytearray(b"buffer")))
""",
        "finite unions support str | bytes and nullable exact types",
    ),
    # An object parameter only took None as a default.
    "scalar_default_for_object": (
        """def absent(value: object = 5) -> bool:
    return value is None


print(absent())
""",
        "default requires exact type object value, got int",
    ),
}

# name -> (source, note that `imre check` prints while it accepts the program,
# refusal reported under --strict). An import in a function of a module that cannot
# be found raises where it runs.
NOTED: dict[str, tuple[str, str, str]] = {
    "local_import_of_a_missing_module": (
        """def load() -> int:
    from absent_package.inner import VALUE

    return VALUE


print("loaded")
""",
        ":2:5: note: no module named 'absent_package' was found; "
        "this import raises ModuleNotFoundError if it runs",
        'cannot resolve first-party module "absent_package"',
    ),
}

# name -> (source, refusal that remains without --strict). The boxed view of a word
# does not consult these hooks, so their classes stay outside it.
REFUSED: dict[str, tuple[str, str]] = {
    # A result declared by a union holds only its members: a returned value of
    # another exact type is refused, and so is a result whose members the
    # receiving parameter does not all declare.
    # The loops over the members share the locals they bind, so the members
    # have to yield one type.
    "loop_over_members_that_yield_different_types": (
        """def kinds(data: str | bytes | bytearray) -> list[str]:
    out: list[str] = []
    for item in data:
        out.append(str(item))
    return out


print(kinds("ab"))
""",
        "expected str, got int; annotations are enforced contracts"
        " (when the value declared `str | bytes | bytearray` is `bytes`)",
    ),
    "return_outside_the_union": (
        """def pick(kind: int) -> int | str | bytes:
    if kind:
        return 1.5
    return "x"


print(pick(0))
""",
        "expected int | str | bytes, got float; annotations are enforced contracts",
    ),
    "result_outside_the_parameter_union": (
        """def pick(kind: int) -> int | str | bytes:
    if kind:
        return 7
    return "x"


def size(value: str | bytes | bytearray) -> int:
    return len(value)


print(size(pick(0)))
""",
        "expected str | bytes | bytearray, got int; annotations are enforced contracts"
        " (when the value declared `int | str | bytes` is `int`)",
    ),
    "local_result_outside_the_parameter_union": (
        """def pick(kind: int) -> int | str | bytes:
    if kind:
        return 7
    return "x"


def size(value: str | bytes | bytearray) -> int:
    return len(value)


def main() -> None:
    value = pick(0)
    print(size(value))


main()
""",
        "expected str | bytes | bytearray, got int; annotations are enforced contracts"
        " (when the value declared `int | str | bytes` is `int`)",
    ),
    # A word declared by a union holds only the members of the union: a value of
    # another exact type is refused where it is passed or stored.
    "argument_outside_the_union": (
        """def size(label: str | bytes | bytearray) -> int:
    return len(label)


print(size(3))
""",
        "expected str | bytes | bytearray, got int; annotations are enforced contracts",
    ),
    "keyword_argument_outside_the_union": (
        """def size(label: str | bytes | bytearray, extra: int = 0) -> int:
    return len(label) + extra


print(size(label=3.5))
""",
        "expected str | bytes | bytearray, got float; annotations are enforced contracts",
    ),
    "method_argument_outside_the_union": (
        """class Box:
    def __init__(self, payload: bytes | bytearray) -> None:
        self.payload: bytes | bytearray = payload

    def grow(self, more: bytes | bytearray) -> int:
        return len(self.payload) + len(more)


print(Box(b"x").grow("text"))
""",
        "expected bytes | bytearray, got str; annotations are enforced contracts",
    ),
    "store_outside_the_union": (
        """def size(label: str | bytes | bytearray) -> int:
    if isinstance(label, str):
        label = 3.5
    return len(label)


print(size("text"))
""",
        "expected str | bytes | bytearray, got float; annotations are enforced contracts",
    ),
    # An operation that selects among the members names the member that lacks it.
    "member_without_the_method": (
        """def lower(label: str | bytes | int) -> str:
    return label.lower()


print(lower("Text"))
""",
        "(when the value declared `str | bytes | int` is `int`)",
    ),
    # A switch takes at most four members.
    "more_members_than_a_switch_selects": (
        """def text(value: int | float | str | bytes | bytearray) -> str:
    return value.decode("ascii")


print(text(b"bytes"))
""",
        "selects among at most 4 types and this value can be any of 5",
    ),
    "truth_hook_in_a_subclass": (
        """class Base:
    n: int

    def __init__(self) -> None:
        self.n = 1


class Empty(Base):
    def __bool__(self) -> bool:
        return False


def truth(value: object) -> bool:
    return bool(value)


print(truth(Base()))
""",
        "operand requires a Python object",
    ),
    "truth_hook_of_a_dataclass": (
        """from dataclasses import dataclass


@dataclass(slots=True)
class Item:
    value: int

    def __bool__(self) -> bool:
        return False


def hold(value: object) -> object:
    return value


print(bool(hold(Item(2))))
""",
        "operand requires a Python object",
    ),
    "truth_hook_in_an_untyped_field": (
        """class Flag:
    def __init__(self, n: int) -> None:
        self.n = n

    def __bool__(self) -> bool:
        return self.n > 0


DEFAULT = Flag(0)


class Holder:
    def __init__(self, flag: Flag | None = None) -> None:
        self.flag = flag if flag is not None else DEFAULT
        self.uses = 0


print(Holder().uses)
""",
        "operand requires a Python object",
    ),
    "call_hook_in_an_object_list": (
        """class Twice:
    n: int

    def __init__(self) -> None:
        self.n = 2

    def __call__(self, value: int) -> int:
        return value * self.n


values: list[object] = [Twice()]
print(len(values))
""",
        "operand requires a Python object",
    ),
}


def run(command: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        command,
        cwd=cwd,
        input="",
        text=True,
        capture_output=True,
        timeout=120,
        env={**os.environ, "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1"},
    )


def require_success(result: subprocess.CompletedProcess[str]) -> None:
    assert result.returncode == 0 and not result.stderr, (result.args, result.stdout, result.stderr)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--opt-levels", nargs="+", choices=["0", "1", "2", "3"], default=["0", "3"])
    parser.add_argument("--only", nargs="*", help="fixture stems to run")
    args = parser.parse_args()
    compiler = str(args.compiler.resolve())
    runtime = str(args.runtime.resolve())
    python = str(Path(args.python).resolve()) if "/" in args.python else args.python
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-dyn-") as directory:
        temporary = Path(directory)

        # --strict is accepted by check, build and run, and leaves static programs alone.
        for name in STATIC:
            source = CLASSES / name
            require_success(run([compiler, "check", str(source), "--strict"], temporary))
            emitted = []
            for flags in ([], ["--strict"]):
                llvm = temporary / f"{source.stem}{len(flags)}.ll"
                executable = temporary / f"{source.stem}{len(flags)}"
                require_success(run(
                    [compiler, "build", str(source), "-o", str(executable), "--quiet", "--no-cache",
                     "--runtime", runtime, "--clang", args.clang, "--opt-level", "0",
                     "--emit-llvm", str(llvm), *flags],
                    temporary,
                ))
                executable.unlink()
                text = llvm.read_text(encoding="utf-8")
                assert "imre_dyn_" not in text and "imre.sel." not in text, name
                emitted.append(text)
            assert emitted[0] == emitted[1], f"--strict changed the LLVM of {name}"
            checks += 1
        hello = temporary / "hello.py"
        hello.write_text("print('strict run')\n", encoding="utf-8")
        result = run(
            [compiler, "run", str(hello), "--strict", "--quiet", "--no-cache",
             "--runtime", runtime, "--clang", args.clang],
            temporary,
        )
        require_success(result)
        assert result.stdout == "strict run\n", result
        checks += 1

        for name, (source, refusal) in STRICT.items():
            path = temporary / "strict" / f"{name}.py"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(source, encoding="utf-8")
            result = run([compiler, "check", str(path), "--strict"], temporary)
            assert result.returncode == 1 and refusal in result.stderr, (name, result)
            require_success(run([compiler, "check", str(path)], temporary))
            checks += 1

        for name, (source, note, refusal) in NOTED.items():
            path = temporary / "noted" / f"{name}.py"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(source, encoding="utf-8")
            result = run([compiler, "check", str(path)], temporary)
            assert result.returncode == 0 and note in result.stderr, (name, result)
            result = run([compiler, "check", str(path), "--strict"], temporary)
            assert result.returncode == 1 and refusal in result.stderr, (name, result)
            assert "note:" not in result.stderr, (name, result)
            checks += 1

        for name, (source, refusal) in REFUSED.items():
            path = temporary / "refused" / f"{name}.py"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(source, encoding="utf-8")
            result = run([compiler, "check", str(path)], temporary)
            assert result.returncode == 1 and refusal in result.stderr, (name, result)
            checks += 1

        for source in sorted(FIXTURES.glob("*.py")):
            if args.only and source.stem not in args.only:
                continue
            reference = run([python, "-E", str(source)], temporary)
            require_success(run([compiler, "check", str(source)], temporary))
            for level in args.opt_levels:
                executable = temporary / f"{source.stem}-O{level}"
                require_success(run(
                    [compiler, "build", str(source), "-o", str(executable), "--quiet",
                     "--runtime", runtime, "--clang", args.clang, "--opt-level", level],
                    temporary,
                ))
                actual = run([str(executable)], temporary)
                executable.unlink()
                assert actual.stdout == reference.stdout, (source.name, level, actual.stdout, reference.stdout)
                assert actual.returncode == reference.returncode, (source.name, level, actual)
                if reference.returncode:
                    assert actual.stderr.splitlines()[-1:] == reference.stderr.splitlines()[-1:], (actual, reference)
                checks += 1
    print(f"dyn_values: {checks} checks passed")


if __name__ == "__main__":
    main()
