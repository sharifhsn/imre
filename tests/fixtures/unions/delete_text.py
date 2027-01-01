from typing import AnyStr


def label(value: str | bytes) -> str:
    if isinstance(value, str):
        text = value
    else:
        text = value.decode("utf-8")
    del value
    return text + "!"


def keep(value: AnyStr) -> int:
    saved = value
    del value
    return len(saved)


def twice(value: str) -> str:
    saved = value
    del value
    value = saved + saved
    return value


print(label("rice"), label(b"beans"), keep("beans"), keep(b"rice"), twice("pea"))
