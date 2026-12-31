from collections.abc import MutableMapping
from typing import Any


def count() -> int:
    print("count")
    return 42


def title() -> str:
    print("title")
    return "snow 雪"


def resolve(table: MutableMapping[str, Any], name: str, enabled: bool) -> Any:
    if name not in table:
        return None
    value = table[name]
    if enabled and callable(value):
        return value()
    return value


def main() -> None:
    work: dict[str, Any] = {"a": count, "b": title, "c": 3, "d": None, "e": "words"}
    print(resolve(work, "a", True), resolve(work, "b", True))
    print(resolve(work, "c", True), resolve(work, "d", True), resolve(work, "e", True))
    print(resolve(work, "a", False) is count, title is resolve(work, "b", False))
    print(resolve(work, "e", False) is not count, title is not resolve(work, "a", False))


main()
