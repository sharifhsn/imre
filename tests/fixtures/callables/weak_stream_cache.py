from collections.abc import Callable, MutableMapping
import io
import sys
from typing import TextIO
from weakref import WeakKeyDictionary


def cached(
    current: Callable[[], TextIO | None],
    factory: Callable[[], TextIO],
) -> Callable[[], TextIO | None]:
    values: MutableMapping[TextIO, TextIO] = WeakKeyDictionary()

    def lookup() -> TextIO | None:
        key = current()
        if key is None:
            return None
        value = values.get(key)
        if value is not None:
            return value
        value = factory()
        values[key] = value
        return value

    return lookup


def new(name: str = "created") -> TextIO:
    return io.StringIO(name)


first = cached(lambda: sys.stdout, new)
other = cached(lambda: sys.stdout, new)
old = first()
print(old is first(), old is other())
sys.stdout = io.StringIO()
changed = first()
same = first() is changed
sys.stdout = None
missing = first() is None
sys.stdout = sys.__stdout__
print(old is first(), same, changed is old, missing)
if changed is not None:
    print(changed.read())
