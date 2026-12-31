def pick(value: int | str | None) -> int:
    while isinstance(value, str):
        value = None
        break

    def read() -> int:
        if value is None:
            return -1
        return value + 3

    return read()


print(pick("off"), pick(None), pick(0), pick(123456789012345678901234567890))
