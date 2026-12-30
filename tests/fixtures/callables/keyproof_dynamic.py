def measure(key: str, **items: int) -> bool:
    items[key] = 5
    return items.pop("count", None) is None


print(measure("count"), measure("size"))
