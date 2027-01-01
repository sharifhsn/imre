"""The decimal grammar for bytes is ASCII and the diagnostic quotes bytes."""


def parse(value: bytes) -> None:
    try:
        print(int(value))
    except ValueError as error:
        print(str(error))


def main() -> None:
    parse(b" +1_000\t")
    parse(b" -000_03 ")
    parse(b"184467440737095516160000")
    parse(b"1__0")
    parse(b"-")
    parse(b"\xff")
    parse(b"1\x002")
    parse(b"\xd9\xa2")
    parse(b"\x1c3")
    parse(b"x" * 199 + b"'")
    parse(b"x" * 200 + b"'")
    parse(b"x" * 50 + b"'\\" + b"x" * 149 + b'"')
    parse(b"x" * 205 + b"'")
    parse(b"a'\"\t\r\n")
    parse(b"")
    print(int("٢"))


main()
