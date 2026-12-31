def read(line: str) -> None:
    fields = line.rstrip("\n").split("\t")
    tag, left, right = fields[0:3]
    start = int(left)
    end = int(right)
    print(tag, end - start, int(fields[3]))


def destination(key: str) -> int:
    print("destination", key)
    return int(key)


def unpack(line: str) -> None:
    fields = line.split("|")
    key, last = "old", "old"
    result = ["original"]
    try:
        key, result[destination(key)], last = fields[:3]
    except ValueError as error:
        print(error)
    except IndexError as error:
        print(error)
    print(key, result, last)


def mutate(fields: list[str]) -> int:
    fields[1] = "changed"
    return 0


def snapshot(line: str) -> None:
    fields = line.split("|")
    alias = fields
    alias[0] = "new"
    alias[mutate(alias)], second = fields[:2]
    print(fields, second)


for row in [
    "雪\0\t+١_٢\t -3 \t42\textra\n",
    "\t-9223372036854775809\t4611686018427387904\t0",
    "short\tbad",
    "bad\tfirst\tsecond",
    "empty\t0\t\t5",
    "missing\t3\t4",
    "limit\t1\t2\t" + "9" * 4301,
]:
    try:
        read(row)
    except IndexError as error:
        print(error)
    except ValueError as error:
        print(error)

for row in ["0|value|last|extra", "0|short", "2|value|last", "bad||"]:
    unpack(row)
snapshot("first|second|third")

# Slicing clamps both bounds before unpacking checks the number of items.
for n in range(6):
    numbers = [i << 80 for i in range(n)]
    try:
        a, b = numbers[2:4:1]
        print(a, b)
    except ValueError as error:
        print(error)
    try:
        a, b = numbers[1:4]
        print(a, b)
    except ValueError as error:
        print(error)
