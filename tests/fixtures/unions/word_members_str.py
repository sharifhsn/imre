# A built-in call with the word as an argument selects on the members left.
class DomainError(Exception):
    pass


def encode(s: str | bytes | bytearray, strict: bool = False) -> bytes:
    if not isinstance(s, str):
        try:
            s = str(s, "ascii")
        except UnicodeDecodeError as err:
            raise DomainError("pass a string, not a byte string") from err
    if len(s) > 12:
        raise DomainError("domain too long")
    if strict:
        s = s.lower()
    return s.encode("ascii")


def decode(s: str | bytes | bytearray) -> str:
    if not isinstance(s, str):
        try:
            s = str(s, "ascii")
        except UnicodeDecodeError as err:
            raise DomainError("invalid ASCII") from err
    return s.upper()


print(encode("Example"))
print(encode(b"Bytes", True))
print(encode(bytearray(b"Buffer"), strict=True))
print(decode("text"), decode(b"bytes"), decode(bytearray(b"buffer")))
def attempt(bad: bytes | bytearray) -> None:
    try:
        print(encode(bad))
    except DomainError as error:
        print("refused:", error, "from", error.__cause__ is not None)
    try:
        print(decode(bad))
    except DomainError as error:
        print("refused:", error)


attempt(b"\xff")
attempt(bytearray(b"caf\xc3\xa9"))
attempt(b"fine")
try:
    print(encode("a-very-long-domain"))
except DomainError as error:
    print("refused:", error)
