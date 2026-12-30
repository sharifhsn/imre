"""Class values use the same identity through generic and optional fields."""

import os
import sys
import typing as t


if t.TYPE_CHECKING:
    Item = t.TypeVar("Item")
elif sys.version_info >= (3, 13):
    Item = t.TypeVar("Item", covariant=True, default=str | bytes | os.PathLike[str])
else:
    Item = t.TypeVar("Item", covariant=True)


class Marker(t.Generic[Item]):
    def __init__(self, kind: type[Item] | None = None) -> None:
        self.kind: type[Item] | None = kind

    def check(self) -> None:
        kind: type[t.Any] | None = self.kind
        print(kind is None, kind is str, kind is bytes, kind is int)


Marker().check()
Marker(str).check()
Marker(bytes).check()
entry = Marker(int)
entry.check()
entry.kind = None
entry.check()
