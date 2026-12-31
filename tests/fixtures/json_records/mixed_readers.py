from typing import Any
import json


def read(row: dict[str, Any]) -> str:
    return row["label"]


def run() -> None:
    original: dict[str, Any] = {"label": "source"}
    changed: dict[str, Any] = {"label": "stale"}
    other = changed
    other["label"] = 2
    print(read(original), changed["label"])


run()
print(read(json.loads('{"label": "parsed"}')))
