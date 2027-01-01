import re


def parse(x: str | bytes | re.Pattern | None) -> int:
    if hasattr(x, "match"):
        return 2
    if hasattr(x, "encode"):
        return len(x)
    if not hasattr(x, "decode"):
        return -1
    return len(x) + 1


def receiver(x: int) -> int:
    print("receiver", x)
    if x < 0:
        raise ValueError("bad")
    return x


def test() -> None:
    print(hasattr(receiver(1), "denominator"), hasattr(receiver(2), "match"))
    try:
        print(hasattr(receiver(-1), "bit_length"))
    except ValueError:
        print("caught")
    print(hasattr(None, "__doc__"), hasattr(False, "bit_count"))
    print(hasattr(b"", "decode"), hasattr("", "decode"))
    print(hasattr(2.5, "hex"), hasattr(range(5), "step"))
    print(hasattr(bytearray(), "append"), hasattr(re.compile(""), "groups"))


def shadow(x: str) -> bool:
    def hasattr(value: str, name: str) -> bool:
        return value == name

    return hasattr(x, "encode")


test()
print(parse(None), parse("€"), parse(b"abc"), parse(re.compile(".")), parse(re.compile(b".")))
print(shadow("x"), shadow("encode"))
