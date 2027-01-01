"""Match a tuple of exception classes through a context manager."""
import contextlib
from contextlib import suppress
from types import TracebackType


class Child(ValueError):
    pass


def fail() -> None:
    raise Child("child")


class Filter:
    allowed: tuple[type[BaseException], ...]

    def __init__(self, *errors: type[BaseException]) -> None:
        self.allowed = errors

    def __enter__(self) -> None:
        pass

    def __exit__(
        self,
        kind: type[BaseException] | None,
        value: BaseException | None,
        trace: TracebackType | None,
    ) -> bool:
        if kind is None:
            return False
        print(kind.__name__)
        return issubclass(kind, self.allowed)


def describe(*errors: type[BaseException]) -> None:
    print(bool(errors), len(errors))
    if errors:
        print("nonempty")


def run(flag: bool) -> None:
    manager = suppress(KeyError, ValueError)
    with manager as target:
        print(target is None)
        if flag:
            fail()
        print("normal")
    with manager:
        raise KeyError("ignored")
    try:
        with manager:
            raise IndexError("not ignored")
    except IndexError as exc:
        print(str(exc))
    with contextlib.suppress(OSError):
        raise FileNotFoundError("missing")
    try:
        with suppress():
            raise ImportError("empty")
    except ImportError as exc:
        print(str(exc))
    with suppress(ImportError), suppress(KeyError):
        raise ModuleNotFoundError("nested")
    with Filter(Child):
        fail()
    try:
        with Filter(Child):
            raise ValueError("base")
    except ValueError as exc:
        print(str(exc))
    print("finished")


describe()
describe(ValueError, KeyError)
run(False)
run(True)
