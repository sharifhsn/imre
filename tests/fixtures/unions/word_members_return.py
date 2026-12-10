"""A function, method or property whose return annotation is a union of built-in
types returns the word. Its result holds the members the annotation declares,
wherever it goes: an operation on it, a local, an argument or a field."""


def pick(kind: int) -> int | str | bytes:
    if kind == 0:
        return 7
    if kind == 1:
        return "seven"
    return b"seven"


def size(value: int | str | bytes) -> int:
    if isinstance(value, int):
        return value
    return len(value)


def describe(kind: int) -> str:
    value = pick(kind)
    if isinstance(value, int):
        return "int " + str(value + 1)
    if isinstance(value, str):
        return "str " + value.upper()
    return "bytes " + value.decode("ascii")


class Payload:
    def __init__(self, data: bytes | bytearray) -> None:
        self._data: bytes | bytearray = data

    @property
    def raw(self) -> bytes | bytearray:
        return self._data

    def data(self) -> bytes | bytearray:
        return self._data

    def copy(self) -> "Payload":
        return Payload(self.raw)


def text(payload: Payload) -> str:
    return payload.raw.decode("ascii")


def shout(payload: Payload) -> str:
    data = payload.data()
    return data.decode("ascii").upper() + str(len(data))


def kind(payload: Payload) -> str:
    data = payload.raw
    if isinstance(data, bytearray):
        return "bytearray"
    return "bytes " + data.hex()


def rebound(kind: int) -> str:
    # A local bound more than once holds the word without a member set.
    value = pick(kind)
    if kind == 2:
        value = pick(1)
    return str(value)


def relay(kind: int) -> int | str | bytes:
    return pick(kind)


def narrow(kind: int) -> str | bytes | bytearray:
    value = pick(kind)
    if isinstance(value, int):
        return str(value)
    return value


def length(value: str | bytes | bytearray) -> int:
    return len(value)


class Box:
    def __init__(self, kind: int) -> None:
        self.value: int | str | bytes = pick(kind)
        self.text: str | bytes | bytearray = narrow(kind)


def flows() -> None:
    print(rebound(0), rebound(1), rebound(2))
    print(relay(0) == 7, relay(1) == "seven", relay(2) == b"seven")
    print(length(narrow(0)), length(narrow(1)), length(narrow(2)))
    box = Box(2)
    print(box.value == b"seven", box.text == b"seven", length(box.text))
    for which in range(3):
        item = pick(which)
        print(type(item).__name__, item)


def main() -> None:
    print(size(pick(0)), size(pick(1)), size(pick(2)))
    print(describe(0), describe(1), describe(2))
    fixed = Payload(b"abc")
    growing = Payload(bytearray(b"xyz"))
    print(len(fixed.raw), len(growing.raw))
    print(text(fixed), text(growing), shout(fixed), shout(growing))
    print(kind(fixed), kind(growing), kind(growing.copy()))
    print(fixed.raw == b"abc", growing.data() == b"xyz")
    flows()


main()
