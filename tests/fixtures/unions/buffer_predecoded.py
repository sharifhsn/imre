from typing import IO, BinaryIO, Any


def buffer(stream: IO[Any]) -> BinaryIO | None:
    return getattr(stream, "buffer", None)


with open("data", "wb") as file:
    file.write(("p" * 8191 + "éq\r\nlast").encode())
with open("data", encoding="utf-8") as reader:
    print(reader.read(1))
    raw = buffer(reader)
    if raw is not None:
        print(raw.read(0))
        print(len(reader.read(8190)))
        print(repr(reader.readline()))
        print(reader.read())
