def choose(message: object = None, nl: bool = True) -> str | bytes | bytearray:
    match message:
        case str() | bytes() | bytearray():
            out = message
        case None:
            out = ""
        case _:
            out = str(message)
    if nl:
        if isinstance(out, str):
            out += "\n"
        else:
            out += b"\n"
    return out


def show(value: str | bytes | bytearray) -> None:
    if isinstance(value, str):
        print("text", repr(value))
    elif isinstance(value, bytes):
        print("bytes", repr(value))
    else:
        print("array", repr(value))
        value.append(33)


data = bytearray(b"\xff")
show(choose())
show(choose("héllo"))
show(choose(b"\x00"))
show(choose(data))
print(repr(data))
show(choose(data, False))
show(choose(10**45))
show(choose(False))
