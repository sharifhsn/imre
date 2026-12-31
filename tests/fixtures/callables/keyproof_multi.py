def measure(**items: int) -> bool:
    return items.get("count") is None


print(measure(**{"count": 6}))
