"""A lazily started module whose own function imports another one."""

from . import data

print("lazy.outer: start")


def describe() -> str:
    from .inner import WORD
    from . import inner

    return WORD + ":" + str(inner.size()) + ":" + str(data.total())
