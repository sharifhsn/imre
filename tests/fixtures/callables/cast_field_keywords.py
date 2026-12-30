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
    if r.text is None:
        return "empty"
    return cast("str", cast(val=r.text, typ="str"))


print(extract(Row("ok")), extract(Row(None)))
