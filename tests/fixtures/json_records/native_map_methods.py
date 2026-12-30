from typing import Any


def run() -> None:
    values: dict[str, Any] = {"a": "1", "b": 5, "c": 10}
    other = values
    del other["a"]
    print(other.pop("b"), len(values))
    other.clear()
    print(len(values))


run()
