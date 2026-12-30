from __future__ import annotations

import collections.abc as abc
from typing import Any, Optional


class Context:
    obj: Any
    extra: Optional[Any]
    data: abc.MutableMapping[str, int]

    def __init__(self, data: abc.MutableMapping[str, int], obj: Any | None = None) -> None:
        self.obj = obj
        self.extra = None
        self.data = data


def show(c: Context) -> None:
    print(c.obj is None, repr(c.obj), c.extra is None, c.data["count"])


data = {"count": 1}
ctx = Context(data)
show(ctx)
ctx.obj = 7
ctx.extra = "x"
ctx.data["count"] = 9
print(data["count"])
show(ctx)
ctx.obj = "text"
show(ctx)
ctx.obj = None
show(ctx)
other = Context(data, 18)
show(other)
values = [1, 2]
other.obj = values
values.append(3)
show(other)
