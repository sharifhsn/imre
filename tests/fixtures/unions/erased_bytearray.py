def show(items: object, owner: bytearray) -> None:
    print(len(items), bool(items))
    for n in items:
        print(n)
        if len(owner) == 1:
            owner.append(228)
            owner.append(255)
    print(len(items), items[-1])
    try:
        print(items[30])
    except IndexError as exc:
        print(exc)


buf = bytearray(b"x")
show(buf, buf)


def compare(data: object, ref: object) -> None:
    print(data == ref, data != ref, ref == data, len(data), bool(data))


compare(bytearray(), b"")
compare(bytearray(b"hi"), b"hi")
compare(bytearray(b"yo"), b"hi")
compare(bytearray(b"ab"), bytearray(b"ab"))
compare(bytearray(b"ab"), [97, 98])
compare(bytearray(b"ab"), "ab")
