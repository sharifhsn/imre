class Index:
    table: dict[str, int] | None

    def __init__(self, table: dict[str, int] | None):
        self.table = table


def key(x: Index) -> str:
    print("key", x.table is None)
    x.table = None
    return "a"


def owner(x: Index) -> Index:
    print("owner", x.table is None)
    return x


def test(x: Index) -> None:
    try:
        print("read", owner(x).table[key(x)])
    except TypeError as exc:
        print("absent", exc)
    except KeyError as exc:
        print("missing", exc)
    x.table = {"a": 1}
    try:
        print("present", key(x) in owner(x).table)
    except TypeError as exc:
        print("absent", exc)
    try:
        print("missing", "a" not in x.table)
    except TypeError as exc:
        print("empty", exc)


test(Index({"a": 41}))
test(Index(None))
test(Index({}))
