def take(items: list[str]) -> str:
    print("separator", len(items))
    items.pop()
    return "··"


def raw(items: list[str]) -> str:
    print("source")
    return items[0]


def failing() -> str:
    print("argument failed")
    raise RuntimeError("guarded")


def run() -> None:
    parts: list[tuple[str, str, str]] = []
    for n in range(6):
        values = ["another owned receiver··with a second··separator " + str(n)]
        parts.append(raw(values).rpartition(take(values)))
        print(len(values), repr(parts[n]))
        try:
            parts.append(("unused" + str(n)).rpartition(failing()))
        except RuntimeError as exc:
            print("caught", str(exc))
        try:
            parts.append(("pending" + str(n)).rpartition(""))
        except ValueError as exc:
            print("empty", str(exc))
    print(repr(parts))


run()
