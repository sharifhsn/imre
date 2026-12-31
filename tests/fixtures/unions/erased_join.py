def join(row: list[object]) -> None:
    try:
        print("result", "/".join(row))
    except TypeError as exc:
        print("bad", str(exc))


join([])
join([""])
join(["a", "", " b "])
join([2.0])
join(["a", None, 2])
join([False, "x", 4])
join([b"bad"])
join(["", "", -4, "after"])
join(["a", [1, 2]])
join(["b", (4, "3")])
join(["c", {"x": "ok"}])
join(["d", bytearray(b"test")])


def separator() -> str:
    print("separator")
    return "::"


def data(valid: bool) -> list[object]:
    print("items")
    if valid:
        return ["猫", "é", "👋"]
    return ["okay", 39, 52]


def test(flag: bool) -> None:
    try:
        print(separator().join(data(flag)))
    except TypeError as err:
        print("oops", err)


test(True)
test(False)


def check() -> None:
    src: list[object] = ["left", "right"]
    other = src
    print(":".join(src))
    other[1] = b"oops"
    try:
        print(":".join(src))
    except TypeError as exc:
        print(exc)
    other[1] = "done"
    print(":".join(src))


check()


def display(row: list[object], original: str) -> None:
    text = ",".join(row)
    print(text, text is original)


def show(value: str) -> None:
    display([value], value)
    display([value, value], value)


show("snow 雪")
