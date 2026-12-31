from typing import Any


class Row:
    values: dict[str, Any]

    def __init__(self):
        self.values = {"label": "present", "amount": 8}


def run() -> None:
    r = Row()
    alias = r.values
    alias["amount"] = 5
    print(r.values["label"], r.values["amount"])


run()
