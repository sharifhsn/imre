"""An empty list takes its element type from the first value appended to it, also
when a test has narrowed that value."""


def labels(text: str) -> list[str]:
    result = []
    for label in text.split("."):
        upper = label.upper()
        if upper:
            result.append(upper)
    return result


def encoded(text: str) -> bytes:
    result = []
    for label in text.split("."):
        data = label.encode("ascii")
        if data:
            result.append(data)
        else:
            raise ValueError("empty label")
    result.append(b"")
    return b".".join(result)


def positive(values: list[int]) -> list[int]:
    kept = []
    for value in values:
        if value:
            kept.append(value)
    return kept


def distinct(text: str) -> list[str]:
    seen = set()
    for word in text.split():
        if word != "the":
            seen.add(word)
    return sorted(seen)


print(labels("a..b.c"))
print(encoded("xn--a.b"))
try:
    encoded("a..b")
except ValueError as error:
    print("error:", error)
print(positive([0, 3, 0, 5]))
print(distinct("the cat and the dog"))
