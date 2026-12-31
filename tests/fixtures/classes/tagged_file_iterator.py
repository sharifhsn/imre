import io
import typing as t
from collections.abc import Iterator


class Wrapper(io.TextIOWrapper):
    def __init__(self, data: t.BinaryIO) -> None:
        super().__init__(data, "utf-8")


class Proxy:
    def __init__(self, data: t.IO[t.Any]) -> None:
        self.data = data

    def __getattr__(self, name: str) -> t.Any:
        return getattr(self.data, name)


def wrap(data: t.BinaryIO) -> t.TextIO:
    return Wrapper(data)


def select(data: t.BinaryIO, which: int) -> tuple[t.IO[t.Any], bool]:
    if which == 1:
        return wrap(data), True
    if which == 2:
        proxy = Proxy(data)
        return t.cast(t.IO[t.Any], proxy), False
    return data, False


class Reader:
    handle: t.IO[t.Any] | None
    owned: bool

    def __init__(self, data: t.BinaryIO, which: int) -> None:
        if which < 0:
            self.handle = None
            self.owned = False
        else:
            self.handle, self.owned = select(data, which)

    def __iter__(self) -> Iterator[t.AnyStr]:
        print("iter")
        # Exercise the runtime TypeError from iter(None).
        return iter(self.handle)  # ty: ignore[no-matching-overload]


def show(line: str | bytes) -> None:
    if isinstance(line, bytes):
        print("raw", line)
    else:
        print("text", line.strip())


def exercise(which: int) -> None:
    data = io.BytesIO(b"one\ntwo\nthree\n")
    source = Reader(data, which)
    try:
        first = iter(source)
    except TypeError as error:
        print(str(error))
        return
    print(first is source.handle, iter(first) is first)
    show(next(first))
    for line in source:
        show(line)
    print(next(first, "end"))
    data.close()
    try:
        iter(source)
    except ValueError:
        print("closed")
    try:
        next(first)
    except ValueError:
        print("closed on pull")


exercise(-1)
exercise(0)
exercise(1)
exercise(2)
