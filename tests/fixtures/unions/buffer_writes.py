import io
import typing as t


def write(stream: t.IO[t.Any], data: str | bytes | bytearray) -> None:
    try:
        print(stream.write(data))
    except TypeError as error:
        print("type", str(error))
    except ValueError as error:
        print("value", str(error))


def check(stream: t.IO[t.Any]) -> None:
    mutable = bytearray(b"\xffa")
    write(stream, "ä")
    write(stream, b"\x00b")
    write(stream, mutable)
    print(repr(mutable))
    stream.close()
    write(stream, "ä")
    write(stream, b"\x00b")
    write(stream, mutable)


check(io.StringIO())
check(io.BytesIO())
with open("sink", "w", encoding="utf-8") as sink:
    check(sink)
