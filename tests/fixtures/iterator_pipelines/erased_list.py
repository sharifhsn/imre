from typing import Any


def process(value: Any, actual: list[str]) -> None:
    it = iter(value)
    print(next(it))
    actual.pop(0)
    actual.append("追加")
    for v in it:
        print(repr(v))
    actual.append("late")
    try:
        print(next(it))
    except StopIteration:
        print("stopped")
    print(actual)


names = ["one", "two", "three"]
process(names, names)
