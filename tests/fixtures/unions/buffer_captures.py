def select(item: object, accept: bool) -> None:
    match item:
        case bytearray() as saved if accept:
            saved.extend(b"\xe2")
            print("saved", repr(saved))
        case bytearray():
            item.extend(b"a")
            print("again", repr(item))
        case (bytes() | str()) as other:
            print("other", repr(other))
        case int():
            print("integer")
        case None:
            print("none")
        case _:
            print("other")


item = bytearray(b"\x01")
select(item, False)
select(item, True)
print(repr(item))
select(None, False)
select(3.0, True)
select(False, True)
select(1, True)
select("ok", False)
select(b"b", False)


def group(x: bytes | bytearray | str | None) -> None:
    match x:
        case bytearray():
            x.append(33)
            print("mutable", repr(x))
        case bytes() | str():
            print("other", repr(x))
        case None:
            print(x)


def choose(x: object) -> None:
    match x:
        case bytearray() as captured if len(captured) > 1:
            print("long", repr(captured))
        case bytearray() as captured:
            print("short", repr(captured))
        case _:
            print("other")


buf = bytearray()
choose(buf)
group(buf)
group(None)
group(b"n")
group("s")
group(buf)
choose(buf)
choose(7)
