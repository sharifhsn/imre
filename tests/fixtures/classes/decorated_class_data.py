from collections import defaultdict
from dataclasses import dataclass
from typing import ClassVar


def marker(cls: type) -> type:
    return cls


@dataclass
class Split:
    forced: bool
    position: int


Key = tuple[int, str]


@marker
class Registry:
    groups: ClassVar[dict[Key, tuple[Split, ...]]] = defaultdict(tuple)

    def put(self, key: Key, values: list[Split]) -> None:
        self.groups[key] = tuple(values)

    def take(self, key: Key) -> int:
        saved = self.groups[key]
        del self.groups[key]
        if len(saved) == 0:
            return -1
        return saved[0].position


def run() -> None:
    left = Registry()
    right = Registry()
    key = (17, "hello")
    print(left.groups is right.groups)
    left.put(key, [Split(True, 11), Split(False, 24)])
    print(key in Registry.groups, right.take(key), key in left.groups)
    print(left.take(key), len(right.groups))


run()
