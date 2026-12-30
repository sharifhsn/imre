def display(value: tuple[str, int, bool, bytes]) -> str:
    return "/".join(map(str, value))


print(display(("é", -23, True, b"foo")))


def labels(row: list[object]) -> str:
    return ":".join(map(str, row))


print(labels(["é", 41, True, None, b"raw", ("x", False), ["nested", "list"]]))
print(labels([]), labels([1.25, -2.5]))


def data() -> list[object]:
    print("items")
    return [4, "中文", b"text", True]


def sep() -> str:
    print("separator")
    return " & "


print(sep().join(map(str, data())))
print(next(map(str, data())))


def as_text(data: object) -> None:
    try:
        print(list(map(str, data)))
    except TypeError as exc:
        print(type(exc).__name__, exc)


as_text(None)
as_text(1.5)
as_text(["a", "b"])
