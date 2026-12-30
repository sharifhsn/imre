from typing import Any


def write(row: dict[str, Any]) -> None:
    row["field"] = 1


def run() -> None:
    values: dict[str, Any] = {"field": "old"}
    other = values
    write(other)
    print(values["field"])


run()
