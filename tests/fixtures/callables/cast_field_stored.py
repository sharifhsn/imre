from typing import cast


class Row:
    text: str | None

    def __init__(self, text: str | None):
        self.text = text


def clear(r: Row) -> str:
    r.text = None
    print("cleared")
    return "str"


def extract(r: Row) -> str:
    if r.text is not None:
        old: str = cast("str", r.text)
        clear(r)
        return old
    return "empty"


print(extract(Row("ok")), extract(Row(None)))
