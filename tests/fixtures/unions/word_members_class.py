# The same union on a method parameter and on the field that keeps it.
class Match:
    def __init__(self, payload: bytes | bytearray, encoding: str) -> None:
        self._payload: bytes | bytearray = payload
        self._encoding: str = encoding
        self._string: str | None = None

    def __len__(self) -> int:
        return len(self._payload)

    def mutable(self) -> bool:
        return isinstance(self._payload, bytearray)

    def text(self) -> str:
        string = self._string
        if string is None:
            string = str(self._payload, "ascii")
            self._string = string
        return string


def describe(payload: bytes | bytearray) -> str:
    match = Match(payload, "ascii")
    return f"{len(match)} {match.mutable()} {match.text()}"


print(describe(b"plain"))
print(describe(bytearray(b"buffer")))
