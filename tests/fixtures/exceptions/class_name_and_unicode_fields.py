"""`type(error).__name__` names the class of a caught exception, and a Unicode
error gives its codec, interval and reason. Another exception has no such
attribute."""


def name(kind: int) -> str:
    try:
        if kind == 0:
            b"\xff".decode("utf-8")
        elif kind == 1:
            "€".encode("ascii")
        elif kind == 2:
            int("x")
        else:
            [1][kind]
    except Exception as error:
        return type(error).__name__
    return "none"


def why(data: bytes) -> str:
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as error:
        return f"{error.reason} {error.start} {error.end} {error.encoding}"


def encode(text: str) -> str:
    try:
        return str(text.encode("ascii"))
    except UnicodeEncodeError as error:
        return f"{error.reason} at {error.start}-{error.end} in {error.encoding}"


def missing() -> str:
    try:
        int("x")
    except Exception as error:
        try:
            return str(error.reason)
        except AttributeError as inner:
            return f"{type(inner).__name__}: {inner}"
    return "none"


class Custom(Exception):
    pass


def custom() -> str:
    try:
        raise Custom("x")
    except Exception as error:
        return type(error).__name__


print(name(0), name(1), name(2), name(3))
print(why(b"ok"), "|", why(b"a\xffb"), "|", why(b"\xe2\x82"))
print(encode("ok"), "|", encode("a€b"))
print(missing(), custom())
