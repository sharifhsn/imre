"""A tuple literal fills a variadic tuple of unions, one union per element."""

LABELS: tuple[str | None, ...] = (None, "a", None, "bc")
SIZES: tuple[int | None, ...] = (1, None, 3)
MIXED: tuple[str | bytes, ...] = ("one", b"two", "three")


def label(index: int) -> str:
    value = LABELS[index]
    return value if value else "-"


def total(values: tuple[int | None, ...]) -> int:
    result = 0
    for value in values:
        if value is not None:
            result += value
    return result


def local(flag: bool) -> tuple[str | None, ...]:
    pairs: tuple[str | None, ...] = ("x", None) if flag else (None,)
    return pairs


def show(values: tuple[str | None, ...]) -> str:
    return "(" + ", ".join([repr(value) if value is not None else "None" for value in values]) + ")"


def describe(values: tuple[str | bytes, ...]) -> str:
    parts: list[str] = []
    for value in values:
        if isinstance(value, str):
            parts.append("str:" + value)
        else:
            parts.append("bytes:" + str(len(value)))
    return ",".join(parts)


print(label(0), label(1), label(3))
print(total(SIZES), total((None, 5, None, 7)), len(LABELS))
print(show(local(True)), show(local(False)), show(LABELS))
print([value is None for value in LABELS])
print(describe(MIXED), describe((b"a", "b")))
