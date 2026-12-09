# The complement of a test leaves one member: the word is that exact type there.
class LabelError(Exception):
    pass


def lower(label: str | bytes | bytearray) -> str:
    if len(label) > 20:
        raise LabelError("label too long")
    if not isinstance(label, (bytes, bytearray)):
        try:
            label_bytes = label.encode("ascii")
        except UnicodeEncodeError:
            return label
    else:
        label_bytes = bytes(label)
        if not label_bytes.isascii():
            raise LabelError("invalid ASCII")
    label_bytes = label_bytes.lower()
    return label_bytes.decode("ascii")


print(lower("Text"))
print(lower("Straße"))
print(lower(b"BYTES"))
print(lower(bytearray(b"BUFFER")))
try:
    print(lower(b"\xc3\x9f"))
except LabelError as error:
    print("refused:", error)
try:
    print(lower("x" * 21))
except LabelError as error:
    print("refused:", error)
