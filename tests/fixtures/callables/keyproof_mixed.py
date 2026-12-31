def measure(**items: int) -> bool:
    return items.pop("count", None) is None


print(measure(), measure(count=2), measure())
