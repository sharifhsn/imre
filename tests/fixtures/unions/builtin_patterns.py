def name(value: object) -> str:
    match value:
        case int():
            return "number"
        case float():
            return "float"
        case list() | tuple():
            return "seq"
        case dict():
            return "dict"
        case bytes() | bytearray():
            return "binary"
        case str():
            return "string"
        case None:
            return "none"
        case _:
            return "other"


print(name(1), name(True), name(3.2), name([0]), name((None,)), name({"a": 1}))
print(name(b""), name(bytearray()), name(""), name(None))
