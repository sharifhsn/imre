"""Dynamic mode validation precedes resource acquisition. Codec lookup follows it."""


def check(
    mode: str, encoding: str | None, errors: str | None, newline: str | None
) -> None:
    try:
        f = open("foo", mode, newline=newline, errors=errors, encoding=encoding)
        print(repr(mode), f.readable(), f.writable(), f.seekable())
        f.close()
    except ValueError as e:
        print(repr(mode), str(e))
    except OSError as e:
        print(repr(mode), str(e))


for m in [
    "r",
    "",
    "b",
    "t",
    "+",
    "w+t",
    "br",
    "a+",
    "x",
    "ar",
    "rr",
    "++",
    "xwb+",
    "rwbt",
    "\x00",
    "ℬ",
    "ab",
    "rb+",
]:
    check(m, None, None, None)
check("rb", "utf-8", None, None)
check("br", None, "strict", None)
check("b", None, None, "")
check("tr", None, None, "x")


def consume(name: str, encoding: str | None, errors: str | None) -> None:
    with open(name, "r", encoding=encoding, errors=errors) as stream:
        print(stream.encoding, stream.errors, repr(stream.read()))


with open("p", "wb") as out:
    out.write(b"\xc3\xa9x\xff\r\ny\n")
consume("p", "latin1", None)
consume("p", "utf-8", "replace")
consume("p", None, "ignore")
try:
    consume("p", "badCodec", "strict")
except LookupError as e:
    print(str(e))


def mark(s: str) -> str:
    print(s)
    return s


def read() -> None:
    f = open(
        errors=mark("replace"),
        mode=mark("r"),
        file=mark("data"),
        encoding=mark("utf-8"),
    )
    print(repr(f.read()))
    f.close()


with open("data", "wb") as sink:
    sink.write(b"a\xff")
read()

with open("p", encoding="latin1") as latin:
    print(repr(latin.read(1)), repr(latin.read()))

codec = "utf-8"
with open("data", "r", encoding=codec, errors="replace") as encoded:
    print(repr(encoded.read()))

try:
    open("p", "rb", encoding="utf-8")
except ValueError as error:
    print(str(error))
try:
    open("p", "r", encoding="utf-8", newline="other")
except ValueError as error:
    print(str(error))
try:
    open("p", "w", closefd=False)
except ValueError as error:
    print(str(error))

with open("p", "a+", encoding="utf-8") as update:
    print(repr(update.read()), update.write("appended"))

with open(b"p", "rb") as raw:
    print(raw.read())
try:
    open(b"missing", "rb")
except OSError as error:
    print(str(error))
