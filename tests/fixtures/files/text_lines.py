from io import StringIO
from typing import TextIO


def partial_write(stream: TextIO) -> None:
    try:
        stream.writelines(("before", 42, "after"))  # ty: ignore[no-matching-overload]
    except TypeError as error:
        print(str(error))


def read_first(stream: TextIO) -> list[str]:
    return stream.readlines(1)


with open("output.txt", "w") as output:
    print(output.writelines(["🙂\r\n", "\n"]))
    output.writelines(line for line in ["é\r", "tail"])
    partial_write(output)
    try:
        output.readlines()
    except OSError as error:
        print(str(error))

with StringIO() as memory:
    partial_write(memory)
    print(memory.getvalue())
    memory.seek(0)
    print(read_first(memory), memory.readlines())

# Hints count decoded characters and stop only after exceeding the hint.
for hint in [-1, 0, 1, 2, 3]:
    with open("output.txt") as reader:
        print(reader.readlines(hint), reader.readlines(None), reader.readlines())

with open("output.txt", newline="") as reader:
    print(reader.writelines([]))
    try:
        reader.writelines([""])
    except OSError as error:
        print(str(error))
    print(reader.readlines(2), repr(reader.readline()), repr(reader.read()))

with open("output.txt") as reader:
    alias = reader
    print(read_first(alias))
    for line in reader:
        print(repr(line))
        break
    rest = alias.readlines()
rest.append("after close")
print(rest)

try:
    reader.readlines(1 << 70)
except OverflowError:
    print("hint checked before closed stream")
try:
    reader.readlines()
except ValueError:
    print("closed reader")
try:
    output.writelines([])
except ValueError:
    print("closed writer")

with open("invalid.txt") as invalid:
    try:
        invalid.readlines()
    except UnicodeDecodeError:
        print("decode error")
