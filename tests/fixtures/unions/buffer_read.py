from typing import IO, BinaryIO, Any


def buffer(stream: IO[Any]) -> BinaryIO | None:
    return getattr(stream, "buffer", None)


with open("data", "wb") as target:
    target.write("abcé猫\r\nmore\rthird".encode())
with open("data", encoding="utf-8") as reader:
    raw = buffer(reader)
    if raw is not None:
        print(raw is buffer(reader))
        print(raw.read(2))
        print(reader.read(3))
        print(raw.read(2))
        print(repr(reader.readline()))
        print(repr(reader.read()))
        print(raw.closed, reader.closed)
        reader.close()
        print(raw.closed, reader.closed, raw is buffer(reader))
        try:
            print(raw.read(1))
        except ValueError as err:
            print(str(err))
