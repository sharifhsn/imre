from contextlib import ExitStack
from types import TracebackType


def first() -> None:
    print("first")


def last() -> None:
    print("last")


def error() -> None:
    print("replacement")
    raise KeyError("callback")


class Scope:
    def __init__(self, suppress: bool):
        self.stack = ExitStack()
        self.depth = 0
        self.suppress = suppress

    def __enter__(self) -> "Scope":
        self.depth += 1
        self.stack.callback(first)
        return self

    def __exit__(
        self,
        typ: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> bool | None:
        self.depth -= 1
        result: bool | None = None
        if self.depth == 0:
            result = self.finish(typ, exc, tb)
        print("result", self.depth, result)
        return result

    def finish(
        self,
        typ: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> bool:
        print(typ is None, exc is None, tb is None)
        if typ is not None:
            print(typ.__name__)
        if exc is not None:
            print(str(exc))
        result = self.stack.__exit__(typ, exc, tb)
        self.stack = ExitStack()
        return result or self.suppress


def main() -> None:
    outer = Scope(False)
    with outer as opened:
        with opened:
            opened.stack.callback(last)
    print(outer.finish(None, None, None))
    try:
        with outer:
            outer.stack.callback(last)
            raise ValueError("keep")
    except ValueError as retained:
        print("caught", str(retained))
    with Scope(True):
        raise RuntimeError("drop")
    print("after suppression")
    try:
        with outer:
            outer.stack.callback(error)
            raise ValueError("lost")
    except KeyError as changed:
        print("caught", str(changed))


main()
