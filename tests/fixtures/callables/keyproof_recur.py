def measure(**items: int) -> bool:
    if not items:
        return measure(count=9)
    return items.pop("count", None) is None


print(measure())
