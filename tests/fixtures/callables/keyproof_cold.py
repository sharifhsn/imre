def measure(**items: int) -> bool:
    return items.pop("count", None) is None


def cold() -> bool:
    return measure(count=9)


print(measure())
