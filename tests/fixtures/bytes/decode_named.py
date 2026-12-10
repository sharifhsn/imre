"""bytes.decode and str(bytes, ...) with a codec and an error handler named at run time."""


def decode(data: bytes, encoding: str) -> str:
    return data.decode(encoding)


def decode_with(data: bytes, encoding: str, errors: str) -> str:
    return data.decode(encoding, errors)


def decode_named(data: bytes, encoding: str, lenient: bool) -> str:
    return data.decode(encoding=encoding, errors="ignore" if lenient else "strict")


def text_of(data: bytes, encoding: str) -> str:
    return str(data, encoding)


def text_with(data: bytes, encoding: str, errors: str) -> str:
    return str(data, encoding=encoding, errors=errors)


def attempt(data: bytes, encoding: str, errors: str) -> str:
    try:
        return repr(data.decode(encoding, errors))
    except UnicodeDecodeError as error:
        return f"UnicodeDecodeError: {error}"
    except LookupError as error:
        return f"LookupError: {error}"
    except ValueError as error:
        return f"ValueError: {error}"


def main() -> None:
    accented = "héllo wörld".encode("utf-8")
    for encoding in ["utf-8", "utf_8", "UTF8", "latin-1", "iso-8859-1", "cp1252", "ascii"]:
        print(encoding, attempt(accented, encoding, "strict"))
    print(decode(b"plain", "ascii"))
    print(decode("ключ".encode("koi8-r"), "koi8-r"))
    print(decode("hé".encode("utf-16-le"), "utf-16-le"))
    print(decode(b"\xef\xbb\xbfsigned", "utf-8-sig"))
    print(decode_with(b"caf\xe9", "ascii", "ignore"))
    print(decode_with(b"caf\xe9", "ascii", "replace"))
    print(decode_with(b"caf\xe9", "ascii", "backslashreplace"))
    print(decode_with(b"caf\xe9", "latin_1", "strict"))
    print(decode_named(b"caf\xc3\xa9 \xff!", "utf-8", True))
    print(decode_named(b"caf\xc3\xa9", "utf-8", False))
    print(text_of(b"caf\xe9", "cp1252"))
    print(text_of(b"abc", "utf_8"))
    print(text_with(b"abc\x80", "ascii", "ignore"))
    print(str(b"x\xc3\xa9y", errors="strict"))
    print(str(errors="replace", object=b"a\xffb", encoding="utf-8"))
    print(b"literal \xc3\xa9".decode("utf_8"))
    print(b"literal \xe9".decode("latin-1"))
    print(b"keyword \xe9".decode(errors="replace"))

    buffer = bytearray(b"grow")
    buffer.extend(b"ing \xc3\xa9")
    print(buffer.decode())
    print(buffer.decode("utf-8", "strict"))
    print(str(buffer, "latin-1"))
    buffer.append(33)
    print(str(buffer, encoding="utf-8"))

    print(attempt(b"abc", "no-such-codec", "strict"))
    print(attempt(b"abc", "ascii", "no-such-handler"))
    print(attempt(b"ab\xffc", "ascii", "no-such-handler"))
    print(attempt(b"ab\xffc", "ascii", "strict"))
    print(attempt(b"ab\xffc", "utf-8", "strict"))
    print(attempt(b"abc", "as\0cii", "strict"))
    print(attempt(b"", "utf-8", "strict"))


main()
