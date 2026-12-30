from typing import Any
import json


def read(row: dict[str, Any]) -> str:
    return row["label"]


def make() -> dict[str, Any]:
    return {"label": "made"}


class Row:
    values: dict[str, Any]

    def __init__(self):
        self.values = {"label": "marked"}


def run() -> None:
    row: dict[str, Any] = {"label": "literal"}
    print(read(row), read(make()), read(Row().values))
    print(read(json.loads('{"label": "parsed"}')))


run()
