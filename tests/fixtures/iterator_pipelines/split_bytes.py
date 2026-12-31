from io import BytesIO


def identities(data: bytes) -> None:
    saved = [field for field in data.split(b"\xff")]
    for field in saved:
        print(repr(field), field is data, field is saved[0])


def source(data: bytes) -> bytes:
    print("source")
    return data


def start() -> int:
    print("start")
    return -1


def scan(data: bytes) -> None:
    saved: list[bytes] = []
    i, field = 0, b"before"
    for i, field in enumerate(source(data).split(b"\0"), start()):
        data = b"rebound"
        if not field:
            continue
        if field == b"stop":
            break
        saved.append(field)
    else:
        print("exhausted")
    print(i, repr(field), repr(data))
    for previous in saved:
        print(repr(previous))


def lengths(data: bytes) -> int:
    rows = (
        len(p)
        for row in source(data).decode().split("|")
        for p in source(row.encode()).split(b",")
    )
    return sum(rows, start())


def parse(data: bytes) -> None:
    field = b"before"
    try:
        for field in data.split(b"|"):
            print(field.decode())
    except UnicodeDecodeError:
        print("error in", repr(field))


for data in [b"", b"whole", b"\xff\xff", b"\0\xff\0", b"ab\xffab\xffcd\xff"]:
    identities(data)
scan(b"\0one\0two\0")
scan(b"one\0\0two\0stop\0unread")
parse(b"ok|bad\xff|unread")

record = b"a::bb:c"
print([len(field) for field in record.split(b":", 1)])
print([len(field) for field in record.split(b"::")])

try:
    for i, field in enumerate(source(b"data").split(b""), start()):
        print("unexpected field")
except ValueError as error:
    print(str(error))

print(lengths(b"a,b|c"))
try:
    lengths(b"bad\xff")
except UnicodeDecodeError:
    print("invalid outer input")

# The cursor must keep the original snapshot alive across writes.
buffer = BytesIO(b"first|second|third")
for field in buffer.getvalue().split(b"|"):
    buffer.seek(0)
    buffer.write(b"." * 18)
    print(field)
