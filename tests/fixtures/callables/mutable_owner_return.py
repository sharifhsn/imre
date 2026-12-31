from typing import Any


def title() -> str:
    return "changed"


def make() -> dict[str, Any]:
    return {"label": "made"}


def run() -> None:
    data = make()
    alias = data
    alias["label"] = title
    current = data["label"]
    if callable(current):
        print(current())


run()
