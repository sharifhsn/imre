from collections.abc import Sequence
from typing import Callable


class Request:
    def __init__(self, names: Sequence[str] | None = None, **attrs: int) -> None:
        self.names = names
        self.attrs = attrs

    def show(self) -> None:
        names = self.names
        if names is not None:
            for item in names:
                print(item)
        print(len(self.attrs))


def make(*names: str, cls: type[Request] | None = None, **attrs: int) -> Request:
    if cls is None:
        cls = Request
    return cls(names, **attrs)


make().show()
make("one", "two", cls=Request, x=3).show()
make("three", four=4).show()
