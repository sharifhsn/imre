"""Failed construction must leave the caller's buffer usable."""

from io import BytesIO, TextIOWrapper


def attempt(encoding: str, newline: str | None) -> None:
    raw = BytesIO(b"already here")
    try:
        writer = TextIOWrapper(raw, encoding=encoding, newline=newline)
        print(writer.write("unexpected success"))
    except ValueError as error:
        print("value", str(error))
    except LookupError as error:
        print("lookup", str(error))
    print(raw.closed, raw.getvalue())


attempt("utf-8", "invalid")
attempt("not-a-codec", None)
attempt("utf8\x00", None)

raw = BytesIO()
raw.close()
try:
    TextIOWrapper(raw)
except ValueError as error:
    print(str(error))

bad = BytesIO(b"prefix \xff\n")
text = TextIOWrapper(bad, encoding="utf-8")
try:
    print(text.readline())
except UnicodeDecodeError as error:
    print(str(error))
print(repr(text.read()))
text.close()

data = BytesIO(b"prefix \xff\n")
view = TextIOWrapper(data, errors="replace")
print(repr(view.readline()))
data.close()
print(view.closed)
try:
    view.flush()
except ValueError as error:
    print(str(error))

signature = BytesIO()
wrapper = TextIOWrapper(signature, encoding="utf-8-sig")
wrapper.write("abc")
wrapper.write("é")
wrapper.detach()
print(signature.getvalue())
signature.seek(0)
reader = TextIOWrapper(signature, encoding="utf-8-sig")
print(reader.read())
reader.close()
