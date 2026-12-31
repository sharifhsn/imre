"""Cache equality uses the saved hash and the original dataclass owner."""

from dataclasses import dataclass
from functools import lru_cache


@dataclass
class Options:
    size: int
    tags: set[str]

    def __hash__(self) -> int:
        print("hash", self.size)
        if self.size < 0:
            raise ValueError("negative")
        return self.size % 2


@lru_cache(maxsize=3)
def calculate(label: str, *, active: bool, settings: Options) -> int:
    print("miss", label, active, settings.size)
    return settings.size + len(settings.tags)


@lru_cache(maxsize=0)
def uncached(settings: Options) -> int:
    return settings.size


def exercise() -> None:
    item = Options(2, {"green"})
    print(calculate("a", active=True, settings=item))
    print(calculate("a", active=True, settings=Options(2, {"green"})))
    print(calculate("a", active=True, settings=Options(4, {"green"})))
    print(calculate("a", active=True, settings=Options(2, {"other"})))
    item.size = 3
    print(calculate("a", active=True, settings=item))
    print(calculate("a", active=True, settings=Options(3, {"green"})))
    item.size = -1
    try:
        print(calculate("a", active=True, settings=item))
    except ValueError:
        print("bad key")
    print(uncached(item))
    print(calculate.cache_info())
    print(uncached.cache_info())


exercise()
