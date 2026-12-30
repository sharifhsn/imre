"""Check setup timing, nested throws, exception identity and cleanup order."""
import collections.abc as cabc
from contextlib import contextmanager
from typing import Iterator


@contextmanager
def observe(name: str, change: bool = False) -> cabc.Generator[None]:
    """The handler observes the exception injected at the suspended yield."""
    print("enter", name)
    try:
        yield
    except ValueError as error:
        print(name, "caught", str(error))
        if change:
            raise TypeError("changed")
        raise
    except TypeError as error:
        print(name, "outer", str(error))
        raise
    finally:
        print("exit", name)


@contextmanager
def guard(n: int) -> Iterator[None]:
    if n == 0:
        raise RuntimeError("setup")
    try:
        yield
    finally:
        print("leaving", n)


def early(n: int) -> int:
    with guard(n):
        return n + 1


def run() -> None:
    later = observe("later")
    print("before")
    with later as value:
        print(value)
    try:
        with later:
            print("unexpected reentry")
    except AttributeError as error2:
        print("reentry", str(error2))
    print(early(4))
    error = ValueError("original")
    try:
        with observe("pass"):
            raise error
    except ValueError as caught:
        print("same", error is caught)
    try:
        with observe("outside"), observe("inside", change=True):
            raise ValueError("body")
    except TypeError as changed:
        print("replacement", str(changed))
    try:
        with observe("one"), guard(0):
            print("unreachable")
    except RuntimeError as setup:
        print("setup failed", str(setup))


run()
