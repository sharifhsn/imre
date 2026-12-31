def pick(value: bytes | str | None) -> bytes:
    if isinstance(value, str):
        value = None

    def read() -> bytes:
        if value is None:
            return b'missing'
        return value + b'!'

    return read()


print(pick("off"), pick(None), pick(b''), pick(b'\x00a'))
