"""A failed field allocation must propagate out of the loop."""


# One buffer fits the 128 MiB suite limit. Copying its first field does not.
def check_bytes() -> None:
    data = (1).to_bytes(72 << 20, "big")
    try:
        for field in data.split(b"\x01"):
            print(len(field))
        print("missed bytes allocation failure")
    except MemoryError as error:
        print(repr(error))
    try:
        print(len(data.split(b"\x01", 1)))
    except MemoryError as eager_error:
        print(repr(eager_error))


def check_text() -> None:
    pieces = ["x" * (1 << 20)] * 72
    pieces.append(":")
    text = "".join(pieces)
    try:
        for field in text.split(":"):
            print(len(field))
        print("missed text allocation failure")
    except MemoryError as error:
        print(repr(error))
    try:
        print(len(text.rsplit(":")))
    except MemoryError as eager_error:
        print(repr(eager_error))


check_text()
check_bytes()
print([len(field) for field in b"a/bc/".split(b"/")])
