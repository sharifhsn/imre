"""A thrown exception resumes a chain of nested generator managers once."""

from contextlib import contextmanager
from typing import Iterator


@contextmanager
def ignored() -> Iterator[None]:
    try:
        yield
    except ValueError:
        pass


class State:
    def __init__(self) -> None:
        self.depth = 0

    @contextmanager
    def enter(self) -> Iterator[None]:
        previous = self.depth
        try:
            self.depth += 1
            yield
        finally:
            print("restore", self.depth)
            self.depth = previous

    @contextmanager
    def protect(self, label: int) -> Iterator[int]:
        with self.enter():
            value = self.depth + label
            try:
                yield value
            except ValueError as exc:
                print("caught", str(exc), label, self.depth)
            else:
                print("success", label)
            finally:
                print("release", label, self.depth)


def returning(state: State) -> int:
    with state.protect(10) as value:
        return value
    return -1


def main() -> None:
    state = State()
    with ignored():
        raise ValueError("ignored")
    print("start", state.depth)
    with state.protect(1) as first:
        with state.protect(first) as second:
            print(first, second, state.depth)
            raise ValueError("inner")
        print("outer", state.depth)
    try:
        with state.protect(4):
            raise RuntimeError("other")
    except RuntimeError as exc:
        print(str(exc), state.depth)
    print("returned", returning(state), state.depth)


main()
