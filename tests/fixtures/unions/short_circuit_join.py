import re


def inspect(pattern: str | bytes | re.Pattern | None) -> int:
    regex: re.Pattern | None = None
    if isinstance(pattern, (str, bytes)):
        return 0
    elif pattern is not None and hasattr(pattern, "match"):
        regex = pattern
    elif pattern is None:
        return -1
    else:
        raise TypeError("invalid")
    return 1 if regex is not None else -2


print(inspect("hi"), inspect(b"hi"), inspect(None))
print(inspect(re.compile("hi")), inspect(re.compile(b"hi")))
