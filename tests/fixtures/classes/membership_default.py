from dataclasses import dataclass


@dataclass
class Range:
    limit: int = 4

    def __contains__(self, needle: int, /) -> bool:
        return 0 <= needle < self.limit


def key(number: int) -> int:
    print("key", number)
    return number


def owner() -> Range:
    print("receiver")
    return Range(6)


print(key(5) in owner(), key(6) not in owner())
print(Range().__contains__(4), 1 in Range(), 4 not in Range())
