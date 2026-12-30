from io import StringIO


def read(value: object | None) -> str:
    if value is not None and isinstance(value, StringIO):
        return value.read()
    return "other"


print(read(None), read(StringIO("grün")), read(3))
