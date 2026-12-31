from typing import IO, BinaryIO, Any


def buffer(stream: IO[Any]) -> BinaryIO | None:
    return getattr(stream, "buffer", None)


target = open("output", "w", encoding="utf-8")
raw = buffer(target)
if raw is not None:
    target.write("pending")
    raw.write(b"binary")
    raw.close()
    print(target.closed, raw.closed)
    try:
        target.write("more")
    except ValueError as err:
        print(str(err))
    target.close()
with open("output", "rb") as result:
    print(result.read())
reader = open("output", encoding="utf-8")
reader.close()
second = buffer(reader)
if second is not None:
    print(reader.closed, second.closed, second is buffer(reader))
