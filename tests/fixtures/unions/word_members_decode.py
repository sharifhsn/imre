# A parameter declared by a union of built-in types holds one of its members.
# A test filters the members; inside it a method call selects on what is left.
class LabelError(Exception):
    pass


def check(label: str | bytes | bytearray) -> str:
    if isinstance(label, (bytes, bytearray)):
        try:
            label = label.decode("utf-8")
        except UnicodeDecodeError:
            raise LabelError("label is not UTF-8")
    if len(label) == 0:
        raise LabelError("empty label")
    return label.upper()


print(check("text"))
print(check(b"bytes"))
print(check(bytearray(b"buffer")))
for bad in (b"\xff\xfe", b""):
    try:
        print(check(bad))
    except LabelError as error:
        print("refused:", error)
try:
    print(check(""))
except LabelError as error:
    print("refused:", error)
