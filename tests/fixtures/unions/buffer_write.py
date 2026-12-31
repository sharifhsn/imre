from typing import IO, BinaryIO, Any


def buffer(stream: IO[Any]) -> BinaryIO | None:
    return getattr(stream, "buffer", None)


with open("output", "w", encoding="utf-8") as target:
    target.write("one")
    raw = buffer(target)
    if raw is not None:
        print(raw is buffer(target))
        print(raw.write(b"bytes"))
        raw.flush()
        with open("output", "rb") as read:
            print(read.read())
        target.write("two")
        target.flush()
        print(raw.write(b"end"))
        target.write("text")
        target.close()
        print(raw.closed, target.closed, buffer(target) is raw)
with open("output", "rb") as result:
    print(result.read())
