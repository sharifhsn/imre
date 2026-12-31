from typing import Any


def make() -> dict[str, Any]:
    return {"label": "made", "amount": 7}


class Row:
    values: dict[str, Any]

    def __init__(self):
        self.values = {"label": "present", "amount": 8}


def change(data: dict[str, Any], number: int) -> None:
    data["amount"] = number


def run(flag: bool) -> None:
    r = Row()
    existing = make()
    other = r.values if flag else existing
    change(other, 5)
    print(r.values["amount"], existing["amount"])


run(True)
run(False)
