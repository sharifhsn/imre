from typing import Any


def count() -> int:
    print("count")
    return 42


def title() -> str:
    print("title")
    return "snow 雪"


def select(d: dict[str, Any]) -> Any:
    value = d["x"]
    if callable(value):
        return value()
    return value


def set_title(d: dict[str, Any]) -> None:
    d["x"] = title


def choose(active: bool) -> dict[str, Any]:
    if active:
        return {"x": count}
    return {"x": 9}


print(select(choose(True)), select(choose(False)))
