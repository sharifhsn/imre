def measure(count: int, /, **items: int) -> bool:
    return items.pop("count", None) is None


print(measure(3), measure(2, count=7))
