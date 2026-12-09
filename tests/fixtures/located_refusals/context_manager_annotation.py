from __future__ import annotations

import collections.abc as cabc
import contextlib


@contextlib.contextmanager
def scope() -> cabc.Iterator[Command]:
    yield 1


with scope() as value:
    print(value)
