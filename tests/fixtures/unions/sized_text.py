from typing import TextIO


def read(stream: TextIO) -> None:
    print(repr(stream.read(0)))
    print(repr(stream.read(2)))
    print(repr(stream.readline()))
    print(repr(stream.read(1)))
    print(repr(stream.read(-1)))
    print(repr(stream.read(5)))
    stream.close()
    try:
        print(stream.read(0))
    except ValueError as error:
        print(str(error))


with open("data.bin", "wb") as f:
    f.write("é猫x\r\n🌊\rtail".encode())
with open("data.bin", "r", encoding="utf-8") as source:
    read(source)
with open("data.bin", "r", encoding="utf-8", newline="") as raw:
    read(raw)
with open("out", "w", encoding="utf-8") as target:
    try:
        print(target.read(0))
    except OSError as error:
        print(str(error))
