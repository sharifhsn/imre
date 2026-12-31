from enum import Enum


class TargetVersion(Enum):
    PY39 = 9
    PY310 = 10
    PY311 = 11


def describe(versions: set[TargetVersion]) -> int:
    return max(versions, key=lambda tv: tv.value).value


print(describe({TargetVersion.PY39, TargetVersion.PY310}))


class Item:
    def __init__(self, n: int, tag: str):
        self.n = n
        self.tag = tag


def winner(values: list[Item]) -> Item:
    return min(values, key=lambda it: it.n)


print(winner([Item(3, "A"), Item(1, "B"), Item(1, "C")]).tag)


def retain(words: list[str], events: list[str]) -> str:
    def rank(word: str) -> int:
        events.append(word)
        return len(word)

    def fallback() -> str:
        events.append("default")
        return "empty"

    return max(words, key=rank, default=fallback())


def length_name(word: str) -> tuple[int, str]:
    return len(word), word


def negative(n: int) -> int:
    return -n


def quotient(n: int) -> int:
    return 10 // n


seen: list[str] = []
print(retain(["one", "two", "me"], seen))
print(retain([], seen))
print(seen)
values = ["β", "abcd", "xyz", "abc"]
print(min(values, key=len), max(values, key=len))
print(min(values, key=lambda text: text))
print(max(values, key=length_name))
print(min((n for n in range(5) if n > 1), key=negative))
try:
    print(max((n for n in range(0)), key=lambda n: n))
except ValueError as exc:
    print(exc)
try:
    print(min([3, 0, 7], key=quotient))
except ZeroDivisionError:
    print("failed key")


def latest(errors: dict[tuple[int, int], str]) -> str:
    return errors[max(errors)]


print(latest({(3, 9): "a", (3, 12): "b", (2, 13): "c"}))
print(min(["Z", "a", "β"]), max(["a", "β", "Z"]))
print(min([True, False]), max([False, True]))
print(max([b"a", b"zz", b"b"]))
print(max([4, 1, 3], key=lambda n: n == 1))
