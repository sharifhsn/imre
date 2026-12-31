from typing import Any


def count() -> int:
    print("count")
    return 42


def title() -> str:
    print("title")
    return "snow 雪"


def mutate(row: dict[str, Any]) -> Any:
    row["x"] = title
    fn = row["x"]
    if callable(fn):
        return fn()
    return 0


print(mutate({"y": 1}))
