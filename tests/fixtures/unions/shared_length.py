"""A back edge discards the narrowing but keeps operations shared by both types."""


def drain(value: str | bytes) -> int:
    if isinstance(value, str):
        while len(value) > 0:
            print(len(value))
            value = b""
    return len(value)


print(drain("λx"), drain(b"abc"), drain(""))
