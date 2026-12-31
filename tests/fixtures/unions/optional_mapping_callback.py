class Index:
    table: dict[str, int] | None

    def __init__(self, table: dict[str, int] | None):
        self.table = table


def key(x: Index) -> str:
    print("key", x.table is None)
    x.table = None
    return "a"


def lookup(x: Index, code: str) -> bool:
    return (
        x.table is not None
        and code in x.table
        and key(x) == code
        and x.table[code] == 1
    )


try:
    print(lookup(Index({"a": 1}), "a"))
except TypeError as exc:
    print(exc)
