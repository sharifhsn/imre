def describe(value: bytes, parts: list[bytes]) -> None:
    print(value.isascii(), value.lower(), value.upper())
    print(value.startswith(b"xn--"), value.endswith(b"-"), value.startswith(b""))
    print(b".".join(parts), b"".join(parts), len(b", ".join(parts)))


def punycode(label: str) -> None:
    encoded = label.encode("punycode")
    print(encoded, encoded.decode("punycode") == label)


def broken(data: bytes) -> None:
    try:
        print(data.decode("punycode"))
    except UnicodeError:
        print("refused", data)


describe(b"XN--a-", [b"a", b"b"])
describe(b"\xffMixed", [])
describe(b"", [b"only"])
for label in ["bücher", "abc", "", "ü", "München-Ost", "例え"]:
    punycode(label)
broken(b"bcher-kva")
broken(b"abc-!")
